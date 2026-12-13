//! Multi-sample fingerprint enrollment and rigid geometric RANSAC verification.

use std::f32::consts::PI;

use crate::features::{angle_diff, descriptor_cosine, FingerprintSample};

/// Backward-compatible coarse match outcome enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchOutcome {
    Match { score: u32 },
    NoMatch { score: u32 },
}

/// Detailed verification metrics returned by [`verify_probe`].
#[derive(Debug, Clone, PartialEq)]
pub struct DetailedMatchResult {
    pub outcome: MatchOutcome,
    pub inliers: usize,
    pub putative_pairs: usize,
    pub mean_inlier_cosine: f32,
    pub best_sample_index: usize,
    pub estimated_rotation_deg: f32,
}

/// Configurable matcher parameters tuned for `80x80` local keypoint verification.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MatcherConfig {
    /// Minimum cosine similarity for a descriptor correspondence (`-1.0..=1.0`).
    pub min_descriptor_cosine: f32,
    /// Minimum number of geometrically consistent inliers (`ELANSPI_MATCH_THRESHOLD_DEFAULT = 8`).
    pub min_inliers: usize,
    /// Spatial reprojection tolerance in pixels (`<= max_spatial_error_px`).
    pub max_spatial_error_px: f32,
    /// Keypoint dominant-orientation consistency tolerance in radians.
    pub max_angle_error_rad: f32,
    /// Maximum allowed rigid rotation relative to enrolled orientation in radians.
    pub max_rotation_rad: f32,
    /// Minimum bounding diameter of matched inlier points in pixels (prevents degenerate clusters).
    pub min_inlier_spread_px: f32,
}

impl Default for MatcherConfig {
    fn default() -> Self {
        Self {
            min_descriptor_cosine: 0.80,
            min_inliers: 8,
            max_spatial_error_px: 2.5,
            max_angle_error_rad: 25.0_f32.to_radians(),
            max_rotation_rad: 45.0_f32.to_radians(),
            min_inlier_spread_px: 12.0,
        }
    }
}

/// Multi-sample enrollment gallery for one `(user, finger)` pair.
#[derive(Debug, Clone, PartialEq)]
pub struct EnrollmentTemplate {
    pub user: String,
    pub finger: String,
    pub samples: Vec<FingerprintSample>,
}

impl EnrollmentTemplate {
    pub fn new(user: impl Into<String>, finger: impl Into<String>) -> Self {
        Self {
            user: user.into(),
            finger: finger.into(),
            samples: Vec::new(),
        }
    }

    pub fn push_sample(&mut self, sample: FingerprintSample) {
        self.samples.push(sample);
    }
}

/// Verifies a probe `FingerprintSample` against all enrolled samples in `template`.
pub fn verify_probe(
    probe: &FingerprintSample,
    template: &EnrollmentTemplate,
    cfg: MatcherConfig,
) -> DetailedMatchResult {
    let mut best = DetailedMatchResult {
        outcome: MatchOutcome::NoMatch { score: 0 },
        inliers: 0,
        putative_pairs: 0,
        mean_inlier_cosine: 0.0,
        best_sample_index: 0,
        estimated_rotation_deg: 0.0,
    };

    for (idx, enrolled) in template.samples.iter().enumerate() {
        let cand = match_single_pair(probe, enrolled, cfg);
        if cand.inliers > best.inliers
            || (cand.inliers == best.inliers && cand.mean_inlier_cosine > best.mean_inlier_cosine)
        {
            best = DetailedMatchResult {
                best_sample_index: idx,
                ..cand
            };
        }
    }

    best
}

fn match_single_pair(
    probe: &FingerprintSample,
    enrolled: &FingerprintSample,
    cfg: MatcherConfig,
) -> DetailedMatchResult {
    if probe.keypoints.is_empty() || enrolled.keypoints.is_empty() {
        return DetailedMatchResult {
            outcome: MatchOutcome::NoMatch { score: 0 },
            inliers: 0,
            putative_pairs: 0,
            mean_inlier_cosine: 0.0,
            best_sample_index: 0,
            estimated_rotation_deg: 0.0,
        };
    }

    // Collect mutual-nearest-neighbor candidate pairs above `min_descriptor_cosine`
    // to reject repetitive background texture matches.
    let mut best_for_enrolled = vec![(0usize, -1.0f32); enrolled.keypoints.len()];
    for (pi, pk) in probe.keypoints.iter().enumerate() {
        for (si, sk) in enrolled.keypoints.iter().enumerate() {
            let c = descriptor_cosine(&pk.descriptor, &sk.descriptor);
            if c > best_for_enrolled[si].1 {
                best_for_enrolled[si] = (pi, c);
            }
        }
    }

    let mut putative: Vec<(usize, usize, f32)> = Vec::new();
    for (pi, pk) in probe.keypoints.iter().enumerate() {
        let mut best_si = 0usize;
        let mut best_cos = -1.0f32;
        for (si, sk) in enrolled.keypoints.iter().enumerate() {
            let c = descriptor_cosine(&pk.descriptor, &sk.descriptor);
            if c > best_cos {
                best_cos = c;
                best_si = si;
            }
        }
        if best_cos >= cfg.min_descriptor_cosine && best_for_enrolled[best_si].0 == pi {
            putative.push((pi, best_si, best_cos));
        }
    }

    let putative_len = putative.len();
    if putative_len < 2 {
        return DetailedMatchResult {
            outcome: MatchOutcome::NoMatch { score: 0 },
            inliers: 0,
            putative_pairs: putative_len,
            mean_inlier_cosine: 0.0,
            best_sample_index: 0,
            estimated_rotation_deg: 0.0,
        };
    }

    let mut best_inliers = 0usize;
    let mut best_cos_sum = 0.0f32;
    let mut best_theta = 0.0f32;

    // Deterministic all-pairs 2-point RANSAC over top putative pairs (`<= 64` keypoints -> fast).
    for i in 0..putative.len() {
        let (p1i, s1i, _) = putative[i];
        let p1 = &probe.keypoints[p1i];
        let s1 = &enrolled.keypoints[s1i];

        for j in (i + 1)..putative.len() {
            let (p2i, s2i, _) = putative[j];
            if p1i == p2i || s1i == s2i {
                continue;
            }
            let p2 = &probe.keypoints[p2i];
            let s2 = &enrolled.keypoints[s2i];

            let dpx = p2.x - p1.x;
            let dpy = p2.y - p1.y;
            let dsx = s2.x - s1.x;
            let dsy = s2.y - s1.y;

            let lp = (dpx * dpx + dpy * dpy).sqrt();
            let ls = (dsx * dsx + dsy * dsy).sqrt();
            if lp < 6.0 || ls < 6.0 || (lp - ls).abs() > cfg.max_spatial_error_px {
                continue;
            }

            let theta_p = dpy.atan2(dpx);
            let theta_s = dsy.atan2(dsx);
            let mut theta = theta_p - theta_s;
            while theta <= -PI {
                theta += 2.0 * PI;
            }
            while theta > PI {
                theta -= 2.0 * PI;
            }
            if theta.abs() > cfg.max_rotation_rad {
                continue;
            }

            let cos_t = theta.cos();
            let sin_t = theta.sin();
            let tx = p1.x - (cos_t * s1.x - sin_t * s1.y);
            let ty = p1.y - (sin_t * s1.x + cos_t * s1.y);

            // Count distinct one-to-one spatial + orientation inliers.
            let mut inlier_pts: Vec<(f32, f32)> = Vec::new();
            let mut used_probe = vec![false; probe.keypoints.len()];
            let mut used_enrolled = vec![false; enrolled.keypoints.len()];
            let mut cos_acc = 0.0f32;

            for &(pi, si, cos_sim) in &putative {
                if used_probe[pi] || used_enrolled[si] {
                    continue;
                }
                let pk = &probe.keypoints[pi];
                let sk = &enrolled.keypoints[si];

                let rx = cos_t * sk.x - sin_t * sk.y + tx;
                let ry = sin_t * sk.x + cos_t * sk.y + ty;
                let err = ((rx - pk.x).powi(2) + (ry - pk.y).powi(2)).sqrt();
                if err <= cfg.max_spatial_error_px
                    && angle_diff(sk.orientation + theta, pk.orientation) <= cfg.max_angle_error_rad
                {
                    used_probe[pi] = true;
                    used_enrolled[si] = true;
                    inlier_pts.push((pk.x, pk.y));
                    cos_acc += cos_sim;
                }
            }

            if inlier_pts.len() > best_inliers
                && max_point_spread(&inlier_pts) >= cfg.min_inlier_spread_px
            {
                best_inliers = inlier_pts.len();
                best_cos_sum = cos_acc;
                best_theta = theta;
            }
        }
    }

    let mean_inlier_cosine = if best_inliers > 0 {
        best_cos_sum / (best_inliers as f32)
    } else {
        0.0
    };
    let score = best_inliers as u32;
    let outcome = if best_inliers >= cfg.min_inliers {
        MatchOutcome::Match { score }
    } else {
        MatchOutcome::NoMatch { score }
    };

    DetailedMatchResult {
        outcome,
        inliers: best_inliers,
        putative_pairs: putative_len,
        mean_inlier_cosine,
        best_sample_index: 0,
        estimated_rotation_deg: best_theta.to_degrees(),
    }
}

fn max_point_spread(pts: &[(f32, f32)]) -> f32 {
    let mut max_d2 = 0.0f32;
    for i in 0..pts.len() {
        for j in (i + 1)..pts.len() {
            let dx = pts[i].0 - pts[j].0;
            let dy = pts[i].1 - pts[j].1;
            max_d2 = max_d2.max(dx * dx + dy * dy);
        }
    }
    max_d2.sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::extract_sample;
    use crate::preprocess::QualityConfig;
    use elan7001_capture::ProcessedFrame;

    /// Generates synthetic realistic fingerprint-like ridge patterns with warped
    /// whorl singularities, spatial shift, rotation, and additive contrast/noise.
    fn synthetic_finger_whorl(
        seed: u32,
        dx: f32,
        dy: f32,
        rot_deg: f32,
        ridge_freq: f32,
        brightness_bias: f32,
    ) -> ProcessedFrame {
        let w = 80usize;
        let h = 80usize;
        let rot = rot_deg.to_radians();
        let cos_r = rot.cos();
        let sin_r = rot.sin();

        let cx1 = 32.0 + ((seed % 7) as f32) * 2.5;
        let cy1 = 34.0 + (((seed / 7) % 7) as f32) * 2.0;
        let cx2 = 52.0 - ((seed % 5) as f32) * 2.2;
        let cy2 = 46.0 + (((seed / 3) % 5) as f32) * 2.0;

        let mut pixels = vec![0u8; w * h];
        for y in 0..h {
            for x in 0..w {
                let lx = (x as f32) - 40.0 - dx;
                let ly = (y as f32) - 40.0 - dy;
                let rx = cos_r * lx + sin_r * ly + 40.0;
                let ry = -sin_r * lx + cos_r * ly + 40.0;

                let r1 = ((rx - cx1).powi(2) + (ry - cy1).powi(2)).sqrt();
                let a1 = (ry - cy1).atan2(rx - cx1);
                let r2 = ((rx - cx2).powi(2) + (ry - cy2).powi(2)).sqrt();
                let a2 = (ry - cy2).atan2(rx - cx2);

                // Multi-singularity warped ridge phase creating distinctive pores/corners.
                let warp = 3.0 * (a1 * 2.0 + (seed as f32) * 1.1).sin()
                    + 2.4 * (a2 * 3.0 + (seed as f32) * 1.7).cos()
                    + 1.5 * ((rx * 0.19) + (seed as f32) * 0.9).sin();
                let signal = (ridge_freq * (r1 + 0.35 * r2) + warp).cos()
                    + 0.32 * (0.45 * rx + 0.25 * ry + (seed as f32) * 1.3).sin();

                // Deterministic pseudo-noise.
                let hash = ((x as u32).wrapping_mul(73856093)
                    ^ (y as u32).wrapping_mul(19349663)
                    ^ seed.wrapping_mul(83492791))
                    & 0xFF;
                let noise = ((hash as f32) / 255.0 - 0.5) * 14.0;
                let val = 128.0 + brightness_bias + 92.0 * signal + noise;
                pixels[y * w + x] = val.clamp(0.0, 255.0) as u8;
            }
        }
        ProcessedFrame {
            width: w as u16,
            height: h as u16,
            pixels,
        }
    }

    #[test]
    fn genuine_shifted_and_rotated_fingerprint_matches_while_impostors_reject() {
        let enroll_1 = extract_sample(
            &synthetic_finger_whorl(11, 0.0, 0.0, 0.0, 0.78, 0.0),
            QualityConfig::default(),
        )
        .unwrap();
        let enroll_2 = extract_sample(
            &synthetic_finger_whorl(11, -3.0, 2.0, -7.0, 0.78, 8.0),
            QualityConfig::default(),
        )
        .unwrap();

        let mut tpl = EnrollmentTemplate::new("flaxenox", "right-index");
        tpl.push_sample(enroll_1);
        tpl.push_sample(enroll_2);

        // Genuine probe shifted (+4, -3), rotated (+14 deg), dimmer skin contrast (-12 bias).
        let probe_genuine = extract_sample(
            &synthetic_finger_whorl(11, 4.0, -3.0, 14.0, 0.78, -12.0),
            QualityConfig::default(),
        )
        .unwrap();
        let res_ok = verify_probe(&probe_genuine, &tpl, MatcherConfig::default());
        assert!(
            matches!(res_ok.outcome, MatchOutcome::Match { .. }),
            "expected genuine match, got {res_ok:?}"
        );

        // Impostor fingers with distinct singularity placement & ridge frequency.
        for impostor_seed in [42u32, 99u32, 123u32] {
            let probe_imp = extract_sample(
                &synthetic_finger_whorl(impostor_seed, 1.0, -1.0, 3.0, 0.92, 0.0),
                QualityConfig::default(),
            )
            .unwrap();
            let res_imp = verify_probe(&probe_imp, &tpl, MatcherConfig::default());
            assert!(
                matches!(res_imp.outcome, MatchOutcome::NoMatch { .. }),
                "impostor seed {impostor_seed} matched unexpectedly: {res_imp:?}"
            );
        }
    }

    #[test]
    fn partial_coverage_smoothed_finger_enrolls_and_rejects_impostors() {
        // Reproduce partial-coverage (~60% finger, ~40% uncovered hover margin) + 7-tap smooth.
        let mut base = synthetic_finger_whorl(17, 0.0, 0.0, 0.0, 0.78, 0.0);
        for y in 0..80usize {
            for x in 0..80usize {
                if x + y < 65 {
                    base.pixels[y * 80 + x] = (15 + x / 2 + y / 2).min(90) as u8;
                }
            }
        }
        let smoothed_px = elan7001_capture::gaussian_smooth_7tap(&base.pixels, 80, 80);
        let partial_smoothed = ProcessedFrame {
            width: 80,
            height: 80,
            pixels: smoothed_px,
        };
        let s1 = extract_sample(
            &synthetic_finger_whorl(17, 0.0, 0.0, 0.0, 0.78, 0.0),
            QualityConfig::default(),
        )
        .expect("full finger must pass quality");
        let s2 = extract_sample(&partial_smoothed, QualityConfig::default())
            .expect("partial smoothed finger must pass quality");
        assert!(s2.keypoints.len() >= 12);

        let mut tpl = EnrollmentTemplate::new("flaxenox", "right-index");
        tpl.push_sample(s1);
        tpl.push_sample(s2);

        let probe_genuine = extract_sample(
            &synthetic_finger_whorl(17, 2.0, -2.0, 8.0, 0.78, 0.0),
            QualityConfig::default(),
        )
        .unwrap();
        let res_ok = verify_probe(&probe_genuine, &tpl, MatcherConfig::default());
        assert!(matches!(res_ok.outcome, MatchOutcome::Match { .. }));

        let probe_imp = extract_sample(
            &synthetic_finger_whorl(88, 0.0, 0.0, 0.0, 0.90, 0.0),
            QualityConfig::default(),
        )
        .unwrap();
        let res_imp = verify_probe(&probe_imp, &tpl, MatcherConfig::default());
        assert!(matches!(res_imp.outcome, MatchOutcome::NoMatch { .. }));
    }

    #[test]
    fn real_captured_pgms_regression_when_present_in_tmp() {
        use std::path::Path;
        let finger_p = Path::new("/tmp/elan7001-finger.pgm");
        let f1_2_p = Path::new("/tmp/f1_2.pgm");
        let f2_2_p = Path::new("/tmp/f2_2.pgm");
        let empty_p = Path::new("/tmp/elan7001-empty.pgm");
        let f1_4_p = Path::new("/tmp/f1_4.pgm");
        if !(finger_p.exists() && f1_2_p.exists() && f2_2_p.exists()) {
            return;
        }

        let fr_finger = elan7001_capture::read_pgm_p5(finger_p).unwrap();
        let fr_f1_2 = elan7001_capture::read_pgm_p5(f1_2_p).unwrap();
        let fr_f2_2 = elan7001_capture::read_pgm_p5(f2_2_p).unwrap();

        let s_finger = extract_sample(&fr_finger, QualityConfig::default())
            .expect("/tmp/elan7001-finger.pgm must pass quality");
        let s_f1_2 = extract_sample(&fr_f1_2, QualityConfig::default())
            .expect("/tmp/f1_2.pgm must pass quality");
        let s_f2_2 = extract_sample(&fr_f2_2, QualityConfig::default())
            .expect("/tmp/f2_2.pgm must pass quality");

        assert!(s_finger.keypoints.len() >= 32);
        assert!(s_f1_2.keypoints.len() >= 16);
        assert!(s_f2_2.keypoints.len() >= 32);

        let mut tpl = EnrollmentTemplate::new("regression", "right-index");
        tpl.push_sample(s_finger.clone());
        tpl.push_sample(s_f1_2.clone());

        let imp = verify_probe(&s_f2_2, &tpl, MatcherConfig::default());
        assert!(
            matches!(imp.outcome, MatchOutcome::NoMatch { .. }),
            "impostor f2_2 matched unexpectedly: {imp:?}"
        );

        if empty_p.exists() {
            let fr_empty = elan7001_capture::read_pgm_p5(empty_p).unwrap();
            assert!(
                extract_sample(&fr_empty, QualityConfig::default()).is_err(),
                "empty noise frame must be rejected by quality gate"
            );
        }
        if f1_4_p.exists() {
            let fr_f1_4 = elan7001_capture::read_pgm_p5(f1_4_p).unwrap();
            assert!(
                extract_sample(&fr_f1_4, QualityConfig::default()).is_err(),
                "weak hover-graze frame f1_4 must be rejected by quality gate"
            );
        }
    }
}
