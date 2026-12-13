//! Quality checks and local ridge contrast normalization for `80x80` frames.

use std::fmt;

use elan7001_capture::ProcessedFrame;

/// Frame quality metrics inspected prior to feature extraction.
#[derive(Debug, Clone, PartialEq)]
pub struct QualityReport {
    pub width: u16,
    pub height: u16,
    pub contrast_range: u8,
    pub std_dev: f32,
    pub mean_gradient: f32,
    pub acceptable: bool,
    pub reason: Option<String>,
}

/// Minimum thresholds calibrated for normalized `0..=255` `80x80` fingerprint images.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QualityConfig {
    pub min_width: u16,
    pub min_height: u16,
    pub min_contrast_range: u8,
    pub min_std_dev: f32,
    pub min_mean_gradient: f32,
}

impl Default for QualityConfig {
    fn default() -> Self {
        Self {
            min_width: 32,
            min_height: 32,
            min_contrast_range: 50,
            min_std_dev: 20.0,
            min_mean_gradient: 5.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum QualityError {
    InvalidGeometry { width: u16, height: u16, len: usize },
    LowQuality(QualityReport),
}

impl fmt::Display for QualityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidGeometry { width, height, len } => {
                write!(f, "invalid image geometry {width}x{height} for {len} bytes")
            }
            Self::LowQuality(report) => write!(
                f,
                "low fingerprint image quality (range={}, std={:.1}, grad={:.1}): {}",
                report.contrast_range,
                report.std_dev,
                report.mean_gradient,
                report.reason.as_deref().unwrap_or("below threshold")
            ),
        }
    }
}

impl std::error::Error for QualityError {}

/// Assesses whether an 8-bit frame has sufficient contrast, variance, and ridge edge energy.
pub fn assess_quality(
    frame: &ProcessedFrame,
    cfg: QualityConfig,
) -> Result<QualityReport, QualityError> {
    let w = usize::from(frame.width);
    let h = usize::from(frame.height);
    if w == 0 || h == 0 || frame.pixels.len() != w * h {
        return Err(QualityError::InvalidGeometry {
            width: frame.width,
            height: frame.height,
            len: frame.pixels.len(),
        });
    }

    let min_v = *frame.pixels.iter().min().unwrap_or(&0);
    let max_v = *frame.pixels.iter().max().unwrap_or(&0);
    let contrast_range = max_v.saturating_sub(min_v);

    let sum: f64 = frame.pixels.iter().map(|&p| p as f64).sum();
    let mean = sum / (frame.pixels.len() as f64);
    let var = frame
        .pixels
        .iter()
        .map(|&p| {
            let d = (p as f64) - mean;
            d * d
        })
        .sum::<f64>()
        / (frame.pixels.len() as f64);
    let std_dev = var.sqrt() as f32;

    let mut grad_sum = 0.0f64;
    let mut grad_cnt = 0usize;
    if w >= 3 && h >= 3 {
        for y in 1..h - 1 {
            for x in 1..w - 1 {
                let gx =
                    (frame.pixels[y * w + x + 1] as f64) - (frame.pixels[y * w + x - 1] as f64);
                let gy =
                    (frame.pixels[(y + 1) * w + x] as f64) - (frame.pixels[(y - 1) * w + x] as f64);
                grad_sum += (gx * gx + gy * gy).sqrt() * 0.5;
                grad_cnt += 1;
            }
        }
    }
    let mean_gradient = if grad_cnt > 0 {
        (grad_sum / (grad_cnt as f64)) as f32
    } else {
        0.0
    };

    let mut reasons = Vec::new();
    if frame.width < cfg.min_width || frame.height < cfg.min_height {
        reasons.push(format!(
            "dimensions {}x{} smaller than minimum {}x{}",
            frame.width, frame.height, cfg.min_width, cfg.min_height
        ));
    }
    if contrast_range < cfg.min_contrast_range {
        reasons.push(format!(
            "contrast range {contrast_range} < {}",
            cfg.min_contrast_range
        ));
    }
    if std_dev < cfg.min_std_dev {
        reasons.push(format!("std_dev {std_dev:.1} < {:.1}", cfg.min_std_dev));
    }
    if mean_gradient < cfg.min_mean_gradient {
        reasons.push(format!(
            "mean gradient {mean_gradient:.1} < {:.1}",
            cfg.min_mean_gradient
        ));
    }

    let acceptable = reasons.is_empty();
    let report = QualityReport {
        width: frame.width,
        height: frame.height,
        contrast_range,
        std_dev,
        mean_gradient,
        acceptable,
        reason: if acceptable {
            None
        } else {
            Some(reasons.join("; "))
        },
    };
    Ok(report)
}

/// Local `(2r+1)x(2r+1)` Z-score normalization stabilizing ridge valleys across
/// dry/wet finger presses and illumination gradients.
pub fn local_ridge_normalize(frame: &ProcessedFrame, radius: usize) -> Vec<f32> {
    let w = usize::from(frame.width);
    let h = usize::from(frame.height);
    if w == 0 || h == 0 || frame.pixels.len() != w * h {
        return Vec::new();
    }

    let mut out = vec![0.0f32; w * h];
    let r = radius as isize;
    for y in 0..h {
        let y0 = (y as isize - r).max(0) as usize;
        let y1 = (y as isize + r).min(h as isize - 1) as usize;
        for x in 0..w {
            let x0 = (x as isize - r).max(0) as usize;
            let x1 = (x as isize + r).min(w as isize - 1) as usize;
            let mut sum = 0.0f32;
            let mut sum_sq = 0.0f32;
            let mut count = 0usize;
            for yy in y0..=y1 {
                for xx in x0..=x1 {
                    let v = frame.pixels[yy * w + xx] as f32;
                    sum += v;
                    sum_sq += v * v;
                    count += 1;
                }
            }
            let n = count.max(1) as f32;
            let mean = sum / n;
            let var = ((sum_sq / n) - mean * mean).max(16.0);
            let z = (frame.pixels[y * w + x] as f32 - mean) / var.sqrt();
            out[y * w + x] = (128.0 + z * 42.0).clamp(0.0, 255.0);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_blank_image_fails_quality_while_ridge_image_passes() {
        let flat = ProcessedFrame {
            width: 80,
            height: 80,
            pixels: vec![120; 6400],
        };
        let rep_flat = assess_quality(&flat, QualityConfig::default()).unwrap();
        assert!(!rep_flat.acceptable);

        let mut ridge = vec![0u8; 6400];
        for y in 0..80usize {
            for x in 0..80usize {
                let phase = ((x as f32) * 0.65 + (y as f32) * 0.2).sin();
                ridge[y * 80 + x] = (128.0 + 110.0 * phase).clamp(0.0, 255.0) as u8;
            }
        }
        let ok_frame = ProcessedFrame {
            width: 80,
            height: 80,
            pixels: ridge,
        };
        let rep_ok = assess_quality(&ok_frame, QualityConfig::default()).unwrap();
        assert!(rep_ok.acceptable, "reason: {:?}", rep_ok.reason);
    }
}
