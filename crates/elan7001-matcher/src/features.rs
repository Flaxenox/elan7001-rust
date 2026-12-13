//! Rotation-tolerant local ridge keypoint detector and oriented gradient descriptor.

use std::f32::consts::PI;

use elan7001_capture::ProcessedFrame;

use crate::preprocess::{assess_quality, local_ridge_normalize, QualityConfig, QualityError};

pub const DESCRIPTOR_LEN: usize = 72;
pub const MAX_KEYPOINTS_PER_SAMPLE: usize = 64;

/// A single local fingerprint keypoint with an L2-normalized rotation-aligned descriptor
/// (`3x3` spatial grid × `8` orientation bins = `72` floats).
#[derive(Debug, Clone, PartialEq)]
pub struct Keypoint {
    pub x: f32,
    pub y: f32,
    pub orientation: f32,
    pub strength: f32,
    pub descriptor: [f32; DESCRIPTOR_LEN],
}

/// Extracted local feature representation for a single fingerprint capture.
#[derive(Debug, Clone, PartialEq)]
pub struct FingerprintSample {
    pub width: u16,
    pub height: u16,
    pub keypoints: Vec<Keypoint>,
}

/// Extracts quality-checked local keypoints & oriented gradient descriptors.
pub fn extract_sample(
    frame: &ProcessedFrame,
    quality_cfg: QualityConfig,
) -> Result<FingerprintSample, QualityError> {
    let quality = assess_quality(frame, quality_cfg)?;
    if !quality.acceptable {
        return Err(QualityError::LowQuality(quality));
    }

    let w = usize::from(frame.width);
    let h = usize::from(frame.height);
    let norm = local_ridge_normalize(frame, 4);

    // 3x3 binomial smooth before gradient computation to suppress pixel jitter.
    let mut smooth = vec![0.0f32; w * h];
    for y in 0..h {
        let ym = y.saturating_sub(1);
        let yp = (y + 1).min(h - 1);
        for x in 0..w {
            let xm = x.saturating_sub(1);
            let xp = (x + 1).min(w - 1);
            let acc = norm[ym * w + xm]
                + 2.0 * norm[ym * w + x]
                + norm[ym * w + xp]
                + 2.0 * norm[y * w + xm]
                + 4.0 * norm[y * w + x]
                + 2.0 * norm[y * w + xp]
                + norm[yp * w + xm]
                + 2.0 * norm[yp * w + x]
                + norm[yp * w + xp];
            smooth[y * w + x] = acc / 16.0;
        }
    }

    // Sobel gradients (gx, gy), magnitude, and orientation.
    let mut gx = vec![0.0f32; w * h];
    let mut gy = vec![0.0f32; w * h];
    let mut mag = vec![0.0f32; w * h];
    let mut angle = vec![0.0f32; w * h];
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let ix = (smooth[(y - 1) * w + x + 1]
                + 2.0 * smooth[y * w + x + 1]
                + smooth[(y + 1) * w + x + 1])
                - (smooth[(y - 1) * w + x - 1]
                    + 2.0 * smooth[y * w + x - 1]
                    + smooth[(y + 1) * w + x - 1]);
            let iy = (smooth[(y + 1) * w + x - 1]
                + 2.0 * smooth[(y + 1) * w + x]
                + smooth[(y + 1) * w + x + 1])
                - (smooth[(y - 1) * w + x - 1]
                    + 2.0 * smooth[(y - 1) * w + x]
                    + smooth[(y - 1) * w + x + 1]);
            let idx = y * w + x;
            gx[idx] = ix * 0.125;
            gy[idx] = iy * 0.125;
            mag[idx] = (gx[idx] * gx[idx] + gy[idx] * gy[idx]).sqrt();
            angle[idx] = gy[idx].atan2(gx[idx]);
        }
    }

    // Shi-Tomasi minimum-eigenvalue corner response over a 5x5 structure-tensor window.
    let border = 8usize;
    if w <= border * 2 || h <= border * 2 {
        return Ok(FingerprintSample {
            width: frame.width,
            height: frame.height,
            keypoints: Vec::new(),
        });
    }

    let mut response = vec![0.0f32; w * h];
    for y in border..h - border {
        for x in border..w - border {
            let mut sxx = 0.0f32;
            let mut syy = 0.0f32;
            let mut sxy = 0.0f32;
            for yy in y - 2..=y + 2 {
                for xx in x - 2..=x + 2 {
                    let idx = yy * w + xx;
                    sxx += gx[idx] * gx[idx];
                    syy += gy[idx] * gy[idx];
                    sxy += gx[idx] * gy[idx];
                }
            }
            let trace = sxx + syy;
            let disc = ((sxx - syy) * (sxx - syy) + 4.0 * sxy * sxy).sqrt();
            let lambda_min = 0.5 * (trace - disc);
            if lambda_min > 120.0 {
                response[y * w + x] = lambda_min;
            }
        }
    }

    // Non-maximum suppression in 5x5 neighborhood.
    let mut candidates = Vec::new();
    for y in border..h - border {
        for x in border..w - border {
            let val = response[y * w + x];
            if val <= 0.0 {
                continue;
            }
            let mut is_max = true;
            'nms: for yy in y - 2..=y + 2 {
                for xx in x - 2..=x + 2 {
                    if (xx != x || yy != y) && response[yy * w + xx] >= val {
                        is_max = false;
                        break 'nms;
                    }
                }
            }
            if is_max {
                candidates.push((x, y, val));
            }
        }
    }

    candidates.sort_by(|a, b| b.2.total_cmp(&a.2));
    candidates.truncate(MAX_KEYPOINTS_PER_SAMPLE);

    let mut keypoints = Vec::with_capacity(candidates.len());
    for (cx, cy, strength) in candidates {
        let orientation = dominant_orientation(w, h, &mag, &angle, cx, cy);
        let descriptor =
            compute_oriented_descriptor(w, h, &mag, &angle, cx as f32, cy as f32, orientation);
        keypoints.push(Keypoint {
            x: cx as f32,
            y: cy as f32,
            orientation,
            strength,
            descriptor,
        });
    }

    Ok(FingerprintSample {
        width: frame.width,
        height: frame.height,
        keypoints,
    })
}

fn wrap_angle(mut a: f32) -> f32 {
    while a <= -PI {
        a += 2.0 * PI;
    }
    while a > PI {
        a -= 2.0 * PI;
    }
    a
}

fn dominant_orientation(
    w: usize,
    h: usize,
    mag: &[f32],
    angle: &[f32],
    cx: usize,
    cy: usize,
) -> f32 {
    const BINS: usize = 16;
    let mut hist = [0.0f32; BINS];
    let r = 5isize;
    for dy in -r..=r {
        for dx in -r..=r {
            let dist2 = (dx * dx + dy * dy) as f32;
            if dist2 > 25.0 {
                continue;
            }
            let x = (cx as isize + dx).clamp(0, w as isize - 1) as usize;
            let y = (cy as isize + dy).clamp(0, h as isize - 1) as usize;
            let weight = (-dist2 / 12.5).exp() * mag[y * w + x];
            let mut a = angle[y * w + x];
            if a < 0.0 {
                a += 2.0 * PI;
            }
            let bin = (((a / (2.0 * PI)) * BINS as f32) as usize) % BINS;
            hist[bin] += weight;
        }
    }

    let mut best_bin = 0usize;
    let mut best_val = -1.0f32;
    let mut smoothed_hist = [0.0f32; BINS];
    for (idx, &v) in hist.iter().enumerate() {
        let smoothed =
            0.25 * hist[(idx + BINS - 1) % BINS] + 0.5 * v + 0.25 * hist[(idx + 1) % BINS];
        smoothed_hist[idx] = smoothed;
        if smoothed > best_val {
            best_val = smoothed;
            best_bin = idx;
        }
    }
    let left = smoothed_hist[(best_bin + BINS - 1) % BINS];
    let right = smoothed_hist[(best_bin + 1) % BINS];
    let denom = left - 2.0 * best_val + right;
    let offset = if denom.abs() > 1e-6 {
        (0.5 * (left - right) / denom).clamp(-0.5, 0.5)
    } else {
        0.0
    };
    let raw = ((best_bin as f32 + 0.5 + offset) / BINS as f32) * 2.0 * PI;
    wrap_angle(raw)
}

/// Computes a `3x3` spatial × `8` orientation bin (`72`-dim) descriptor rotated by `-orientation`.
fn compute_oriented_descriptor(
    w: usize,
    h: usize,
    mag: &[f32],
    angle: &[f32],
    cx: f32,
    cy: f32,
    orientation: f32,
) -> [f32; DESCRIPTOR_LEN] {
    let mut desc = [0.0f32; DESCRIPTOR_LEN];
    let cos_o = orientation.cos();
    let sin_o = orientation.sin();

    // Sample on a 15x15 local rotated grid (-7.0 .. +7.0), partitioned into a 3x3 cell grid.
    for sy in -7..=7 {
        for sx in -7..=7 {
            let lx = sx as f32;
            let ly = sy as f32;
            let rx = cx + cos_o * lx - sin_o * ly;
            let ry = cy + sin_o * lx + cos_o * ly;
            let ix = rx.round() as isize;
            let iy = ry.round() as isize;
            if ix < 1 || iy < 1 || ix >= (w as isize - 1) || iy >= (h as isize - 1) {
                continue;
            }
            let idx = (iy as usize) * w + (ix as usize);
            let m = mag[idx] * (-(lx * lx + ly * ly) / 49.0).exp();
            let mut rel_angle = wrap_angle(angle[idx] - orientation);
            if rel_angle < 0.0 {
                rel_angle += 2.0 * PI;
            }
            let fbin = (rel_angle / (2.0 * PI)) * 8.0;
            let b0 = (fbin.floor() as usize) % 8;
            let b1 = (b0 + 1) % 8;
            let frac = fbin - fbin.floor();
            let qx = if sx < -2 {
                0
            } else if sx <= 2 {
                1
            } else {
                2
            };
            let qy = if sy < -2 {
                0
            } else if sy <= 2 {
                1
            } else {
                2
            };
            let cell = qy * 3 + qx;
            desc[cell * 8 + b0] += m * (1.0 - frac);
            desc[cell * 8 + b1] += m * frac;
        }
    }

    // L2 normalize + SIFT-style 0.25 cap + re-normalize for illumination robustness.
    l2_normalize(&mut desc);
    for v in &mut desc {
        *v = v.min(0.25);
    }
    l2_normalize(&mut desc);
    desc
}

fn l2_normalize(vec: &mut [f32; DESCRIPTOR_LEN]) {
    let norm = vec.iter().map(|v| v * v).sum::<f32>().sqrt();
    if norm > 1e-6 {
        for v in vec.iter_mut() {
            *v /= norm;
        }
    }
}

pub(crate) fn descriptor_cosine(a: &[f32; DESCRIPTOR_LEN], b: &[f32; DESCRIPTOR_LEN]) -> f32 {
    a.iter().zip(b.iter()).map(|(&x, &y)| x * y).sum()
}

pub(crate) fn angle_diff(a: f32, b: f32) -> f32 {
    wrap_angle(a - b).abs()
}
