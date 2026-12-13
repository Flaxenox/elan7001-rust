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
    /// Mean gradient across the stronger 50% of interior pixels (prevents partial-sensor
    /// uncovered margins from dragging down otherwise sharp ridge captures).
    pub active_gradient: f32,
    /// Top-quartile `16x16` high-pass structure-tensor coherence `(λ1 - λ2)/(λ1 + λ2)`
    /// distinguishing oriented ridges from isotropic noise and smooth ramps.
    pub ridge_coherence: f32,
    pub acceptable: bool,
    pub reason: Option<String>,
}

/// Minimum thresholds calibrated for `0..=255` `80x80` fingerprint images.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QualityConfig {
    pub min_width: u16,
    pub min_height: u16,
    pub min_contrast_range: u8,
    pub min_std_dev: f32,
    pub min_mean_gradient: f32,
    pub min_ridge_coherence: f32,
}

impl Default for QualityConfig {
    fn default() -> Self {
        Self {
            min_width: 32,
            min_height: 32,
            min_contrast_range: 50,
            min_std_dev: 24.0,
            min_mean_gradient: 5.0,
            min_ridge_coherence: 0.35,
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
                "low fingerprint image quality (range={}, std={:.1}, grad={:.1}, active_grad={:.1}, coh={:.2}): {}",
                report.contrast_range,
                report.std_dev,
                report.mean_gradient,
                report.active_gradient,
                report.ridge_coherence,
                report.reason.as_deref().unwrap_or("below threshold")
            ),
        }
    }
}

impl std::error::Error for QualityError {}

/// Assesses whether an 8-bit frame has sufficient contrast, variance, active ridge
/// gradient, and oriented ridge coherence (rejecting both blank ramps and random noise).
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

    let mut grads = Vec::new();
    let mut grad_sum = 0.0f64;
    if w >= 3 && h >= 3 {
        grads.reserve((w - 2) * (h - 2));
        for y in 1..h - 1 {
            for x in 1..w - 1 {
                let gx =
                    (frame.pixels[y * w + x + 1] as f64) - (frame.pixels[y * w + x - 1] as f64);
                let gy =
                    (frame.pixels[(y + 1) * w + x] as f64) - (frame.pixels[(y - 1) * w + x] as f64);
                let g = ((gx * gx + gy * gy).sqrt() * 0.5) as f32;
                grad_sum += g as f64;
                grads.push(g);
            }
        }
    }
    let mean_gradient = if !grads.is_empty() {
        (grad_sum / (grads.len() as f64)) as f32
    } else {
        0.0
    };
    let active_gradient = if !grads.is_empty() {
        grads.sort_by(|a, b| a.total_cmp(b));
        let start = grads.len() / 2;
        let top_slice = &grads[start..];
        let top_sum: f64 = top_slice.iter().map(|&g| g as f64).sum();
        (top_sum / (top_slice.len().max(1) as f64)) as f32
    } else {
        0.0
    };
    let ridge_coherence = compute_highpass_ridge_coherence(&frame.pixels, w, h);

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
    if active_gradient < cfg.min_mean_gradient {
        reasons.push(format!(
            "active gradient {active_gradient:.1} (mean {mean_gradient:.1}) < {:.1}",
            cfg.min_mean_gradient
        ));
    }
    if ridge_coherence < cfg.min_ridge_coherence {
        reasons.push(format!(
            "ridge coherence {ridge_coherence:.2} < {:.2}",
            cfg.min_ridge_coherence
        ));
    }

    let acceptable = reasons.is_empty();
    let report = QualityReport {
        width: frame.width,
        height: frame.height,
        contrast_range,
        std_dev,
        mean_gradient,
        active_gradient,
        ridge_coherence,
        acceptable,
        reason: if acceptable {
            None
        } else {
            Some(reasons.join("; "))
        },
    };
    Ok(report)
}

/// Computes top-quartile block orientation coherence `(λ1 - λ2)/(λ1 + λ2)` after removing
/// a `9x9` local mean so featureless shading ramps score `0` and isotropic noise scores low.
fn compute_highpass_ridge_coherence(pixels: &[u8], w: usize, h: usize) -> f32 {
    if w < 16 || h < 16 || pixels.len() != w * h {
        return 0.0;
    }
    let r = 4isize;
    let mut hp = vec![0.0f32; w * h];
    for y in 0..h {
        let y0 = (y as isize - r).max(0) as usize;
        let y1 = (y as isize + r).min(h as isize - 1) as usize;
        for x in 0..w {
            let x0 = (x as isize - r).max(0) as usize;
            let x1 = (x as isize + r).min(w as isize - 1) as usize;
            let mut sum = 0.0f32;
            let mut count = 0.0f32;
            for yy in y0..=y1 {
                for xx in x0..=x1 {
                    sum += pixels[yy * w + xx] as f32;
                    count += 1.0;
                }
            }
            hp[y * w + x] = (pixels[y * w + x] as f32) - (sum / count);
        }
    }

    let mut gx = vec![0.0f32; w * h];
    let mut gy = vec![0.0f32; w * h];
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let idx = y * w + x;
            gx[idx] = 0.5 * (hp[idx + 1] - hp[idx - 1]);
            gy[idx] = 0.5 * (hp[(y + 1) * w + x] - hp[(y - 1) * w + x]);
        }
    }

    let margin_x = if w >= 32 { 8 } else { 2 };
    let margin_y = if h >= 32 { 8 } else { 2 };
    let blk_w = 16usize.min(w - 2 * margin_x).max(4);
    let blk_h = 16usize.min(h - 2 * margin_y).max(4);
    let mut block_cohs = Vec::new();
    let mut by = margin_y;
    while by + blk_h <= h - margin_y {
        let mut bx = margin_x;
        while bx + blk_w <= w - margin_x {
            let mut sxx = 0.0f64;
            let mut syy = 0.0f64;
            let mut sxy = 0.0f64;
            for yy in by..by + blk_h {
                for xx in bx..bx + blk_w {
                    let idx = yy * w + xx;
                    let ix = gx[idx] as f64;
                    let iy = gy[idx] as f64;
                    sxx += ix * ix;
                    syy += iy * iy;
                    sxy += ix * iy;
                }
            }
            let trace = sxx + syy;
            let coh = if trace > 1e-3 {
                let disc = ((sxx - syy) * (sxx - syy) + 4.0 * sxy * sxy).sqrt();
                (disc / trace) as f32
            } else {
                0.0
            };
            block_cohs.push(coh);
            bx += blk_w;
        }
        by += blk_h;
    }

    if block_cohs.is_empty() {
        return 0.0;
    }
    block_cohs.sort_by(|a, b| b.total_cmp(a));
    let top_n = (block_cohs.len() / 4).max(1);
    let sum: f32 = block_cohs[..top_n].iter().sum();
    sum / (top_n as f32)
}

/// Local `(2r+1)x(2r+1)` Tikhonov-damped Z-score normalization stabilizing ridge valleys
/// across dry/wet finger presses without over-amplifying flat uncovered sensor margins.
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
            // Additive damping keeps low-variance uncovered margins near neutral gray.
            let var = (sum_sq / n - mean * mean).max(0.0) + 20.0;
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

    #[test]
    fn rejects_isotropic_noise_and_hover_ramp_while_accepting_partial_coverage_ridges() {
        // 1. High-contrast isotropic white noise (high gradient, near-zero coherence) -> reject.
        let mut noise = vec![0u8; 6400];
        let mut s = 0x1234_5678u32;
        for px in &mut noise {
            s = s.wrapping_mul(1664525).wrapping_add(1013904223);
            *px = 40 + ((s >> 24) % 160) as u8;
        }
        let rep_noise = assess_quality(
            &ProcessedFrame {
                width: 80,
                height: 80,
                pixels: noise,
            },
            QualityConfig::default(),
        )
        .unwrap();
        assert!(
            !rep_noise.acceptable,
            "white noise unexpectedly accepted: {rep_noise:?}"
        );

        // 2. Smooth featureless hover ramp -> reject.
        let mut ramp = vec![0u8; 6400];
        for y in 0..80usize {
            for x in 0..80usize {
                ramp[y * 80 + x] = (20 + (x * 2)).min(255) as u8;
            }
        }
        let rep_ramp = assess_quality(
            &ProcessedFrame {
                width: 80,
                height: 80,
                pixels: ramp,
            },
            QualityConfig::default(),
        )
        .unwrap();
        assert!(
            !rep_ramp.acceptable,
            "smooth ramp unexpectedly accepted: {rep_ramp:?}"
        );

        // 3. Partial-coverage smoothed finger (~40% blank top-left hover, ~60% ridges):
        //    mean_gradient < 5.0 globally, but active_gradient >= 5.0 and coherent -> accept.
        let mut partial = vec![0u8; 6400];
        for y in 0..80usize {
            for x in 0..80usize {
                let ramp_bg = 10.0 + ((x + y) as f32) * 0.7;
                if x + y >= 70 {
                    let ridge = 24.0 * ((x as f32) * 0.72 + (y as f32) * 0.28).sin();
                    partial[y * 80 + x] = (ramp_bg + ridge).clamp(0.0, 255.0) as u8;
                } else {
                    partial[y * 80 + x] = ramp_bg.clamp(0.0, 255.0) as u8;
                }
            }
        }
        let rep_partial = assess_quality(
            &ProcessedFrame {
                width: 80,
                height: 80,
                pixels: partial,
            },
            QualityConfig::default(),
        )
        .unwrap();
        assert!(
            rep_partial.acceptable,
            "partial-coverage finger rejected unexpectedly: {rep_partial:?}"
        );
    }
}
