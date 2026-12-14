//! Raw frame background correction, rotation, normalization, smoothing, and PGM P5 I/O.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::Path;

use elan7001_protocol::efsa80sc::{EFSA80SC_HEIGHT, EFSA80SC_PIXEL_COUNT, EFSA80SC_WIDTH};

/// Raw 16-bit sensor frame returned by `eFSA80SC` readout (`80x80` = `6400` pixels).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawSensorFrame {
    pub width: u16,
    pub height: u16,
    pub pixels: Vec<u16>,
}

/// Contrast-normalized 8-bit grayscale fingerprint image ready for inspection or matching.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessedFrame {
    pub width: u16,
    pub height: u16,
    pub pixels: Vec<u8>,
}

/// Physical mounting rotation (`elanspi.h` constants).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rotation {
    NoRotate,
    /// Configured for `04F3:3128` (`ASUS` laptops) in `elanspi_id_table`.
    Rotate90Left,
    Rotate180,
    Rotate90Right,
}

/// Upstream `elanspi_guess_image` finger-presence classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FingerPresence {
    Empty,
    Fingerprint,
    Unclear,
}

/// Frame statistics computed after optional background subtraction.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameStats {
    pub valid_pixels: usize,
    pub invalid_percent: u8,
    pub mean_valid: f64,
    pub stddev_sq: u64,
    pub min_valid: i32,
    pub max_valid: i32,
}

/// Buffer after `elanspi_correct_with_bg` subtraction (`raw.saturating_sub(bg)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BgCorrectedFrame {
    pub width: u16,
    pub height: u16,
    /// Clamped non-negative background-subtracted pixel intensities (`0` when `raw < bg`).
    pub values: Vec<i32>,
    /// Number of pixels where `raw < bg` (tracked as invalid by `elanspi_correct_with_bg`).
    pub invalid_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageError {
    InvalidDimensions {
        width: u16,
        height: u16,
        pixel_count: usize,
    },
    DimensionMismatch {
        expected: (u16, u16),
        actual: (u16, u16),
    },
    NoValidPixels,
    PgmFormatError(String),
    Io(String),
}

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDimensions {
                width,
                height,
                pixel_count,
            } => write!(
                f,
                "frame pixel count {pixel_count} does not match {width}x{height}"
            ),
            Self::DimensionMismatch { expected, actual } => write!(
                f,
                "frame dimensions mismatch: expected {}x{}, got {}x{}",
                expected.0, expected.1, actual.0, actual.1
            ),
            Self::NoValidPixels => write!(f, "frame contains no valid pixels"),
            Self::PgmFormatError(msg) => write!(f, "PGM error: {msg}"),
            Self::Io(msg) => write!(f, "I/O error: {msg}"),
        }
    }
}

impl std::error::Error for ImageError {}

/// Background subtraction matching `elanspi.c:elanspi_correct_with_bg`:
/// `if raw < bg { invalid_count += 1; 0 } else { raw - bg }`.
pub fn correct_with_bg(
    frame: &RawSensorFrame,
    bg: Option<&RawSensorFrame>,
) -> Result<BgCorrectedFrame, ImageError> {
    let expected_len = (frame.width as usize) * (frame.height as usize);
    if frame.pixels.len() != expected_len || expected_len == 0 {
        return Err(ImageError::InvalidDimensions {
            width: frame.width,
            height: frame.height,
            pixel_count: frame.pixels.len(),
        });
    }
    if let Some(bg_frame) = bg {
        if bg_frame.width != frame.width
            || bg_frame.height != frame.height
            || bg_frame.pixels.len() != expected_len
        {
            return Err(ImageError::DimensionMismatch {
                expected: (frame.width, frame.height),
                actual: (bg_frame.width, bg_frame.height),
            });
        }
    }

    let mut values = Vec::with_capacity(expected_len);
    let mut invalid_count = 0usize;
    for (idx, &raw_px) in frame.pixels.iter().enumerate() {
        let corrected = match bg {
            Some(bg_frame) => {
                let bg_px = bg_frame.pixels[idx];
                if raw_px < bg_px {
                    invalid_count += 1;
                    0
                } else {
                    (raw_px - bg_px) as i32
                }
            }
            None => raw_px as i32,
        };
        values.push(corrected);
    }

    Ok(BgCorrectedFrame {
        width: frame.width,
        height: frame.height,
        values,
        invalid_count,
    })
}

/// Computes variance/validity stats and classifies finger presence using upstream thresholds
/// (`MIN_REAL_STDDEV = 592^2`, `MAX_EMPTY_STDDEV = 350^2` or `100^2` in press mode).
pub fn classify_finger_presence(
    corrected: &BgCorrectedFrame,
    press_mode: bool,
) -> (FingerPresence, FrameStats) {
    let total = corrected.values.len().max(1);
    let invalid_percent = ((corrected.invalid_count * 100) / total) as u8;
    let valid_count = total.saturating_sub(corrected.invalid_count);

    let sum: i64 = corrected.values.iter().map(|&v| v as i64).sum();
    let min_valid = *corrected.values.iter().min().unwrap_or(&0);
    let max_valid = *corrected.values.iter().max().unwrap_or(&0);

    let mean = (sum as f64) / (total as f64);
    let mut sq_acc: f64 = 0.0;
    for &v in &corrected.values {
        let d = (v as f64) - mean;
        sq_acc += d * d;
    }
    let stddev_sq = (sq_acc / (total as f64)) as u64;

    let min_empty_invalid_percent = 6;
    let max_real_invalid_percent = 3;
    let min_real_stddev_sq: u64 = 592 * 592;
    let max_empty_stddev_sq: u64 = if press_mode { 100 * 100 } else { 350 * 350 };

    let mut is_fp = 0i32;
    let mut is_empty = 0i32;
    if invalid_percent < max_real_invalid_percent {
        is_fp += 1;
    }
    if invalid_percent > min_empty_invalid_percent {
        is_empty += 1;
    }
    if stddev_sq > min_real_stddev_sq {
        is_fp += 1;
    }
    if stddev_sq < max_empty_stddev_sq {
        is_empty += 1;
    }

    let presence = if is_fp > is_empty {
        FingerPresence::Fingerprint
    } else if is_empty > is_fp {
        FingerPresence::Empty
    } else {
        FingerPresence::Unclear
    };

    (
        presence,
        FrameStats {
            valid_pixels: valid_count,
            invalid_percent,
            mean_valid: mean,
            stddev_sq,
            min_valid,
            max_valid,
        },
    )
}

/// Rotates a frame buffer using the exact coordinate mapping in `elanspi.c:elanspi_lookup_pixel_with_rotation`.
pub fn rotate_pixels<T: Copy + Default>(
    width: usize,
    height: usize,
    src: &[T],
    rotation: Rotation,
) -> (u16, u16, Vec<T>) {
    match rotation {
        Rotation::NoRotate => (width as u16, height as u16, src.to_vec()),
        Rotation::Rotate180 => {
            let mut out = src.to_vec();
            out.reverse();
            (width as u16, height as u16, out)
        }
        Rotation::Rotate90Left => {
            let out_w = height;
            let out_h = width;
            let mut out = vec![T::default(); out_w * out_h];
            for y in 0..out_h {
                for x in 0..out_w {
                    let src_x = y;
                    let src_y = width - 1 - x;
                    out[y * out_w + x] = src[src_y * width + src_x];
                }
            }
            (out_w as u16, out_h as u16, out)
        }
        Rotation::Rotate90Right => {
            let out_w = height;
            let out_h = width;
            let mut out = vec![T::default(); out_w * out_h];
            for y in 0..out_h {
                for x in 0..out_w {
                    let src_x = height - 1 - y;
                    let src_y = x;
                    out[y * out_w + x] = src[src_y * width + src_x];
                }
            }
            (out_w as u16, out_h as u16, out)
        }
    }
}

/// Piecewise linear quantile stretch matching upstream `elanspi.c:elanspi_process_frame`:
/// `(0%, 30%, 65%, 100%)` mapped to `(0, 99, 155, 255)` with strictly increasing bounds
/// (`lvl1 = max(lvl1, lvl0 + 1)`, `lvl2 = max(lvl2, lvl1 + 1)`, `lvl3 = max(lvl3, lvl2 + 1)`).
pub fn quantile_normalize_u8(values: &[i32]) -> Result<Vec<u8>, ImageError> {
    let mut valid: Vec<i32> = values.iter().copied().filter(|&v| v >= 0).collect();
    if valid.is_empty() {
        return Err(ImageError::NoValidPixels);
    }
    valid.sort_unstable();
    let len = valid.len();
    let lvl0 = valid[0];
    let lvl1 = valid[(len * 3) / 10].max(lvl0 + 1);
    let lvl2 = valid[(len * 65) / 100].max(lvl1 + 1);
    let lvl3 = valid[len - 1].max(lvl2 + 1);

    let mut out = Vec::with_capacity(values.len());
    for &v in values {
        let px = if v < lvl0 {
            0
        } else if v > lvl3 {
            255
        } else if v < lvl1 {
            ((v - lvl0) * 99) / (lvl1 - lvl0)
        } else if v < lvl2 {
            99 + ((v - lvl1) * 56) / (lvl2 - lvl1)
        } else {
            155 + ((v - lvl2) * 100) / (lvl3 - lvl2)
        };
        out.push(px.clamp(0, 255) as u8);
    }
    Ok(out)
}

/// Separable 7-tap Gaussian smooth (`sigma ≈ 1.2`) ported from
/// `LiorMast/libfprint-elan-3104` (`elanspi_smooth_image`: `[34, 111, 218, 298, 218, 111, 34] / 1131`).
pub fn gaussian_smooth_7tap(src: &[u8], width: usize, height: usize) -> Vec<u8> {
    const KERNEL: [u32; 7] = [34, 111, 218, 298, 218, 111, 34];
    const WEIGHT_SUM: u32 = 1131;

    if src.len() != width * height || width == 0 || height == 0 {
        return src.to_vec();
    }

    let mut horiz = vec![0u8; src.len()];
    for y in 0..height {
        let row = &src[y * width..(y + 1) * width];
        for x in 0..width {
            let mut acc = 0u32;
            for (k, &w) in KERNEL.iter().enumerate() {
                let sx = (x as isize + k as isize - 3).clamp(0, width as isize - 1) as usize;
                acc += (row[sx] as u32) * w;
            }
            horiz[y * width + x] = ((acc + WEIGHT_SUM / 2) / WEIGHT_SUM).min(255) as u8;
        }
    }

    let mut out = vec![0u8; src.len()];
    for y in 0..height {
        for x in 0..width {
            let mut acc = 0u32;
            for (k, &w) in KERNEL.iter().enumerate() {
                let sy = (y as isize + k as isize - 3).clamp(0, height as isize - 1) as usize;
                acc += (horiz[sy * width + x] as u32) * w;
            }
            out[y * width + x] = ((acc + WEIGHT_SUM / 2) / WEIGHT_SUM).min(255) as u8;
        }
    }
    out
}

/// Full offline reconstruction pipeline: background subtraction -> finger-presence
/// stats -> quantile stretch -> rotation -> optional 7-tap Gaussian smoothing.
pub fn process_raw_frame(
    raw: &RawSensorFrame,
    bg: Option<&RawSensorFrame>,
    rotation: Rotation,
    smooth: bool,
    press_mode: bool,
) -> Result<(ProcessedFrame, FingerPresence, FrameStats), ImageError> {
    let corrected = correct_with_bg(raw, bg)?;
    let (presence, stats) = classify_finger_presence(&corrected, press_mode);
    let norm = quantile_normalize_u8(&corrected.values)?;
    let (rot_w, rot_h, mut pixels) = rotate_pixels(
        corrected.width as usize,
        corrected.height as usize,
        &norm,
        rotation,
    );
    if smooth {
        pixels = gaussian_smooth_7tap(&pixels, rot_w as usize, rot_h as usize);
    }
    Ok((
        ProcessedFrame {
            width: rot_w,
            height: rot_h,
            pixels,
        },
        presence,
        stats,
    ))
}

/// Convenience constructor validating nominal `80x80` raw pixel count.
pub fn raw_frame_efsa80sc(pixels: Vec<u16>) -> Result<RawSensorFrame, ImageError> {
    if pixels.len() != EFSA80SC_PIXEL_COUNT {
        return Err(ImageError::InvalidDimensions {
            width: EFSA80SC_WIDTH as u16,
            height: EFSA80SC_HEIGHT as u16,
            pixel_count: pixels.len(),
        });
    }
    Ok(RawSensorFrame {
        width: EFSA80SC_WIDTH as u16,
        height: EFSA80SC_HEIGHT as u16,
        pixels,
    })
}

/// Encodes a processed 8-bit image in standard binary PGM (`P5`) format.
pub fn encode_pgm_p5(frame: &ProcessedFrame) -> Result<Vec<u8>, ImageError> {
    let expected = (frame.width as usize) * (frame.height as usize);
    if frame.pixels.len() != expected || expected == 0 {
        return Err(ImageError::InvalidDimensions {
            width: frame.width,
            height: frame.height,
            pixel_count: frame.pixels.len(),
        });
    }
    let header = format!("P5\n{} {}\n255\n", frame.width, frame.height);
    let mut out = Vec::with_capacity(header.len() + expected);
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(&frame.pixels);
    Ok(out)
}

/// Parses a binary PGM (`P5`) file (supporting `#` comments and maxval `255`).
pub fn decode_pgm_p5(bytes: &[u8]) -> Result<ProcessedFrame, ImageError> {
    let mut pos = 0usize;
    let mut next_token = || -> Result<String, ImageError> {
        while pos < bytes.len() {
            if bytes[pos] == b'#' {
                while pos < bytes.len() && bytes[pos] != b'\n' {
                    pos += 1;
                }
            } else if bytes[pos].is_ascii_whitespace() {
                pos += 1;
            } else {
                break;
            }
        }
        let start = pos;
        while pos < bytes.len() && !bytes[pos].is_ascii_whitespace() && bytes[pos] != b'#' {
            pos += 1;
        }
        if start == pos {
            return Err(ImageError::PgmFormatError(
                "unexpected EOF in header".to_string(),
            ));
        }
        Ok(String::from_utf8_lossy(&bytes[start..pos]).to_string())
    };

    let magic = next_token()?;
    if magic != "P5" {
        return Err(ImageError::PgmFormatError(format!(
            "unsupported PGM magic '{magic}', expected 'P5'"
        )));
    }
    let width: u16 = next_token()?
        .parse()
        .map_err(|e| ImageError::PgmFormatError(format!("invalid width: {e}")))?;
    let height: u16 = next_token()?
        .parse()
        .map_err(|e| ImageError::PgmFormatError(format!("invalid height: {e}")))?;
    let maxval: u16 = next_token()?
        .parse()
        .map_err(|e| ImageError::PgmFormatError(format!("invalid maxval: {e}")))?;
    if maxval == 0 || maxval > 255 {
        return Err(ImageError::PgmFormatError(format!(
            "unsupported PGM maxval {maxval} (expected 1..=255)"
        )));
    }
    if pos >= bytes.len() || !bytes[pos].is_ascii_whitespace() {
        return Err(ImageError::PgmFormatError(
            "expected single whitespace separator before pixel data".to_string(),
        ));
    }
    pos += 1;

    let expected_pixels = (width as usize) * (height as usize);
    let remaining = &bytes[pos..];
    if remaining.len() != expected_pixels {
        return Err(ImageError::PgmFormatError(format!(
            "expected {expected_pixels} pixel bytes, got {}",
            remaining.len()
        )));
    }

    Ok(ProcessedFrame {
        width,
        height,
        pixels: remaining.to_vec(),
    })
}

pub fn write_pgm_p5(path: &Path, frame: &ProcessedFrame) -> Result<(), ImageError> {
    write_pgm_p5_with_policy(path, frame, true)
}

/// Writes `bytes` to `path`, refusing existing files unless `overwrite` is `true`
/// (`O_CREAT | O_EXCL` via `OpenOptions::create_new(true)` when `!overwrite`).
pub fn write_bytes_with_policy(
    path: &Path,
    bytes: &[u8],
    overwrite: bool,
) -> Result<(), ImageError> {
    let mut opts = OpenOptions::new();
    opts.write(true);
    if overwrite {
        opts.create(true).truncate(true);
    } else {
        opts.create_new(true);
    }
    let mut file = opts
        .open(path)
        .map_err(|e| ImageError::Io(format!("{}: {e}", path.display())))?;
    file.write_all(bytes)
        .map_err(|e| ImageError::Io(format!("{}: {e}", path.display())))
}

/// Writes a PGM `P5` file, refusing to clobber existing files unless `overwrite == true`.
pub fn write_pgm_p5_with_policy(
    path: &Path,
    frame: &ProcessedFrame,
    overwrite: bool,
) -> Result<(), ImageError> {
    let encoded = encode_pgm_p5(frame)?;
    write_bytes_with_policy(path, &encoded, overwrite)
}

pub fn read_pgm_p5(path: &Path) -> Result<ProcessedFrame, ImageError> {
    let bytes = fs::read(path).map_err(|e| ImageError::Io(format!("{}: {e}", path.display())))?;
    decode_pgm_p5(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_correction_and_finger_presence_separate_empty_vs_ridge_frames() {
        let bg = raw_frame_efsa80sc(vec![3000u16; EFSA80SC_PIXEL_COUNT]).unwrap();
        // Realistic empty frame fluctuates +/-10 around pedestal (~50% < bg -> Empty).
        let empty_pixels: Vec<u16> = (0..EFSA80SC_PIXEL_COUNT)
            .map(|i| if i % 2 == 0 { 2990 } else { 3010 })
            .collect();
        let empty = raw_frame_efsa80sc(empty_pixels).unwrap();
        let corr_empty = correct_with_bg(&empty, Some(&bg)).unwrap();
        let (presence_empty, _) = classify_finger_presence(&corr_empty, true);
        assert_eq!(presence_empty, FingerPresence::Empty);

        // Synthetic striped ridge pattern (+0..+3000 above bg -> stddev ~ 1500 > 592).
        let mut ridge_pixels = Vec::with_capacity(EFSA80SC_PIXEL_COUNT);
        for y in 0..EFSA80SC_HEIGHT {
            for x in 0..EFSA80SC_WIDTH {
                let delta = if ((x + y) / 4) % 2 == 0 { 3000 } else { 0 };
                ridge_pixels.push((3000i32 + delta) as u16);
            }
        }
        let ridge = raw_frame_efsa80sc(ridge_pixels).unwrap();
        let corr_ridge = correct_with_bg(&ridge, Some(&bg)).unwrap();
        let (presence_ridge, stats) = classify_finger_presence(&corr_ridge, true);
        assert_eq!(presence_ridge, FingerPresence::Fingerprint);
        assert!(stats.stddev_sq > 592 * 592);
    }

    #[test]
    fn pgm_p5_roundtrip_and_comments_parse_correctly() {
        let frame = ProcessedFrame {
            width: 4,
            height: 2,
            pixels: vec![10, 20, 30, 40, 200, 210, 220, 250],
        };
        let encoded = encode_pgm_p5(&frame).unwrap();
        assert_eq!(decode_pgm_p5(&encoded).unwrap(), frame);

        let mut commented = b"P5\n# ELAN7001 test\n4 2\n255\n".to_vec();
        commented.extend_from_slice(&frame.pixels);
        assert_eq!(decode_pgm_p5(&commented).unwrap(), frame);
    }

    #[test]
    fn rotate_and_smooth_preserve_geometry_and_bounds() {
        let mut src = vec![0u8; 80 * 80];
        src[0] = 255;
        let (w, h, rot) = rotate_pixels(80, 80, &src, Rotation::Rotate90Left);
        assert_eq!((w, h), (80, 80));
        // `elanspi_lookup_pixel_with_rotation`: src_x = y, src_y = width - 1 - x -> (0,0) lands at (x=79, y=0).
        assert_eq!(rot[79], 255);
        let smoothed = gaussian_smooth_7tap(&rot, 80, 80);
        assert_eq!(smoothed.len(), 6400);
        assert!(smoothed[79] > 0 && smoothed[79] < 255);
    }

    #[test]
    fn write_pgm_p5_with_policy_refuses_overwrite_unless_explicitly_enabled() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("elan7001-noclobber-{nanos}.pgm"));
        fs::write(&path, b"EXISTING").unwrap();

        let frame = ProcessedFrame {
            width: 2,
            height: 2,
            pixels: vec![1, 2, 3, 4],
        };
        let err = write_pgm_p5_with_policy(&path, &frame, false).unwrap_err();
        assert!(matches!(err, ImageError::Io(_)));
        assert_eq!(fs::read(&path).unwrap(), b"EXISTING");

        write_pgm_p5_with_policy(&path, &frame, true).unwrap();
        assert_eq!(decode_pgm_p5(&fs::read(&path).unwrap()).unwrap(), frame);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn quantile_normalize_matches_elanspi_process_frame_on_half_zero_empty_noise() {
        // Reproduce observed empty-frame distribution (~50% clamped 0, positive noise 1..=30, mean ~7).
        let mut vals = vec![0i32; 3200];
        for i in 0..3200 {
            vals.push(1 + (i % 27));
        }
        let norm = quantile_normalize_u8(&vals).unwrap();
        // With lvl0=0 -> lvl1=1, every 0 stays 0 and v=1 starts at 99 (per `elanspi.c:1316`).
        assert!(norm[..3200].iter().all(|&p| p == 0));
        assert_eq!(norm[3200], 99);
        assert_eq!(*norm.iter().max().unwrap(), 255);
    }

    #[test]
    fn contaminated_background_pedestal_causes_unclear_or_empty_classification() {
        // Construct a valid finger frame (~3000 empty baseline + 200..3000 ridge modulation).
        let mut raw_pixels = Vec::with_capacity(EFSA80SC_PIXEL_COUNT);
        let mut empty_bg = Vec::with_capacity(EFSA80SC_PIXEL_COUNT);
        let mut partial_hover_bg = Vec::with_capacity(EFSA80SC_PIXEL_COUNT);
        let mut firm_finger_bg = Vec::with_capacity(EFSA80SC_PIXEL_COUNT);

        for y in 0..EFSA80SC_HEIGHT {
            for x in 0..EFSA80SC_WIDTH {
                let col_ramp = if x < 8 { (8 - x) * 150 } else { 0 };
                let base = 2950 + col_ramp;
                let ridge = if ((x + y) / 4) % 2 == 0 { 3000 } else { 300 };
                let fg_px = (base + ridge) as u16;
                raw_pixels.push(fg_px);
                empty_bg.push(base as u16);
                // ~35% pixels higher than raw valleys (simulates partial hover/shifted pedestal).
                let hover_offset = if x < 28 { 1200 } else { 0 };
                partial_hover_bg.push((base + hover_offset) as u16);
                // Pedestal captured with a firmer finger press than probe.
                firm_finger_bg.push((base + 3500) as u16);
            }
        }

        let fg = raw_frame_efsa80sc(raw_pixels).unwrap();
        let bg_clean = raw_frame_efsa80sc(empty_bg).unwrap();
        let bg_hover = raw_frame_efsa80sc(partial_hover_bg).unwrap();
        let bg_firm = raw_frame_efsa80sc(firm_finger_bg).unwrap();

        let corr_clean = correct_with_bg(&fg, Some(&bg_clean)).unwrap();
        let (pres_clean, stats_clean) = classify_finger_presence(&corr_clean, true);
        assert_eq!(pres_clean, FingerPresence::Fingerprint);
        assert_eq!(stats_clean.invalid_percent, 0);

        let corr_hover = correct_with_bg(&fg, Some(&bg_hover)).unwrap();
        let (pres_hover, stats_hover) = classify_finger_presence(&corr_hover, true);
        assert!(stats_hover.invalid_percent >= 15);
        assert_eq!(pres_hover, FingerPresence::Unclear);

        let corr_firm = correct_with_bg(&fg, Some(&bg_firm)).unwrap();
        let (pres_firm, stats_firm) = classify_finger_presence(&corr_firm, true);
        assert_eq!(stats_firm.invalid_percent, 100);
        assert_eq!(pres_firm, FingerPresence::Empty);
    }
}
