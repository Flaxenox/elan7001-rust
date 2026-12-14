//! Rotation-tolerant local ridge keypoint detector and oriented gradient descriptor.

use std::f32::consts::PI;

use elan7001_capture::ProcessedFrame;

use crate::preprocess::{assess_quality, local_ridge_normalize, QualityConfig, QualityError};

pub const DESCRIPTOR_LEN: usize = 72;
pub const MAX_KEYPOINTS_PER_SAMPLE: usize = 96;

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
    let border = 5usize;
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
                let mut fx = x as f32;
                let mut fy = y as f32;
                if x > border && x + 1 < w - border && y > border && y + 1 < h - border {
                    let left = response[y * w + x - 1];
                    let right = response[y * w + x + 1];
                    let up = response[(y - 1) * w + x];
                    let down = response[(y + 1) * w + x];
                    let dx_den = left - 2.0 * val + right;
                    if dx_den.abs() > 1e-6 {
                        fx += (0.5 * (left - right) / dx_den).clamp(-0.5, 0.5);
                    }
                    let dy_den = up - 2.0 * val + down;
                    if dy_den.abs() > 1e-6 {
                        fy += (0.5 * (up - down) / dy_den).clamp(-0.5, 0.5);
                    }
                }
                candidates.push((fx, fy, x, y, val));
            }
        }
    }

    candidates.sort_by(|a, b| b.4.total_cmp(&a.4));
    candidates.truncate(MAX_KEYPOINTS_PER_SAMPLE);

    let mut keypoints = Vec::with_capacity(candidates.len());
    for (fx, fy, cx, cy, strength) in candidates {
        let orientation = dominant_orientation(w, h, &gx, &gy, cx, cy);
        let descriptor = compute_oriented_descriptor(w, h, &mag, &angle, fx, fy, orientation);
        keypoints.push(Keypoint {
            x: fx,
            y: fy,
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

fn dominant_orientation(w: usize, h: usize, gx: &[f32], gy: &[f32], cx: usize, cy: usize) -> f32 {
    // Structure-tensor orientation is an axis, not a signed direction:
    // theta and theta + PI represent the same ridge orientation.
    let mut sxx = 0.0f32;
    let mut syy = 0.0f32;
    let mut sxy = 0.0f32;

    for dy in -5isize..=5 {
        for dx in -5isize..=5 {
            let dist2 = (dx * dx + dy * dy) as f32;
            if dist2 > 25.0 {
                continue;
            }
            let x = (cx as isize + dx).clamp(0, w as isize - 1) as usize;
            let y = (cy as isize + dy).clamp(0, h as isize - 1) as usize;
            let idx = y * w + x;
            let weight = (-dist2 / 12.5).exp();
            let xg = gx[idx];
            let yg = gy[idx];
            sxx += weight * xg * xg;
            syy += weight * yg * yg;
            sxy += weight * xg * yg;
        }
    }

    let mut angle = 0.5 * (2.0 * sxy).atan2(sxx - syy);
    if angle < 0.0 {
        angle += PI;
    }
    angle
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
            let fx = (lx + 5.0) / 5.0;
            let fy = (ly + 5.0) / 5.0;
            let qx0 = fx.floor() as isize;
            let qy0 = fy.floor() as isize;
            let wx1 = fx - (qx0 as f32);
            let wy1 = fy - (qy0 as f32);
            for (dqx, wx) in [(0isize, 1.0 - wx1), (1isize, wx1)] {
                let qx = qx0 + dqx;
                if !(0..=2).contains(&qx) || wx <= 0.0 {
                    continue;
                }
                for (dqy, wy) in [(0isize, 1.0 - wy1), (1isize, wy1)] {
                    let qy = qy0 + dqy;
                    if !(0..=2).contains(&qy) || wy <= 0.0 {
                        continue;
                    }
                    let wt = m * wx * wy;
                    let cell = (qy as usize) * 3 + (qx as usize);
                    desc[cell * 8 + b0] += wt * (1.0 - frac);
                    desc[cell * 8 + b1] += wt * frac;
                }
            }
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

/// Rotates a `3x3` × `8`-bin oriented descriptor by `π` radians (`180°`) without
/// requiring image re-extraction.
pub(crate) fn flip_descriptor_180(desc: &[f32; DESCRIPTOR_LEN]) -> [f32; DESCRIPTOR_LEN] {
    let mut out = [0.0f32; DESCRIPTOR_LEN];
    for cell in 0..9 {
        let flipped_cell = 8 - cell;
        for bin in 0..8 {
            let flipped_bin = (bin + 4) % 8;
            out[flipped_cell * 8 + flipped_bin] = desc[cell * 8 + bin];
        }
    }
    out
}

pub(crate) fn oriented_angle_diff_2pi(a: f32, b: f32) -> f32 {
    wrap_angle(a - b).abs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flip_descriptor_180_matches_pi_rotated_extraction_exact_symmetry() {
        let w = 48usize;
        let h = 48usize;
        let mut norm = vec![0.0f32; w * h];
        for y in 0..h {
            for x in 0..w {
                let fx = x as f32 - 24.0;
                let fy = y as f32 - 24.0;
                norm[y * w + x] =
                    (128.0 + 70.0 * (0.45 * fx + 0.15 * fy).sin() + 35.0 * (0.3 * fy).cos())
                        .clamp(0.0, 255.0);
            }
        }
        let mut mag = vec![0.0f32; w * h];
        let mut angle = vec![0.0f32; w * h];
        for y in 1..h - 1 {
            for x in 1..w - 1 {
                let gx = 0.5 * (norm[y * w + x + 1] - norm[y * w + x - 1]);
                let gy = 0.5 * (norm[(y + 1) * w + x] - norm[(y - 1) * w + x]);
                mag[y * w + x] = gx.hypot(gy);
                angle[y * w + x] = gy.atan2(gx);
            }
        }

        let ori = 0.72f32;
        let d0 = compute_oriented_descriptor(w, h, &mag, &angle, 24.0, 24.0, ori);
        let d_pi = compute_oriented_descriptor(w, h, &mag, &angle, 24.0, 24.0, ori + PI);
        let d0_flipped = flip_descriptor_180(&d0);
        let cos = descriptor_cosine(&d0_flipped, &d_pi);
        assert!(
            cos > 0.995,
            "180-deg descriptor flip should match ori+PI extraction closely (got cos={cos})"
        );
    }
}
