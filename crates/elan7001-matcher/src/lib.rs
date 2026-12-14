//! Independent pure-Rust fingerprint preprocessing, local keypoint extraction,
//! rigid RANSAC matching, and template store for `ELAN7001` (`80x80`).

#![forbid(unsafe_code)]

pub mod features;
pub mod matcher;
pub mod preprocess;
pub mod store;

use elan7001_capture::RawSensorFrame;

pub use features::{extract_sample, FingerprintSample, Keypoint, DESCRIPTOR_LEN};
pub use matcher::{
    verify_probe, DetailedMatchResult, EnrollmentTemplate, MatchOutcome, MatcherConfig,
};
pub use preprocess::{
    assess_quality, local_ridge_normalize, QualityConfig, QualityError, QualityReport,
};
pub use store::{deserialize_template, serialize_template, StoreError, TemplateStore};

/// Validates basic frame geometry invariants without assuming sensor model.
pub fn validate_frame_geometry(frame: &RawSensorFrame) -> bool {
    let expected = usize::from(frame.width) * usize::from(frame.height);
    expected > 0 && frame.pixels.len() == expected
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_non_empty_rectangular_frame() {
        let frame = RawSensorFrame {
            width: 4,
            height: 4,
            pixels: vec![0; 16],
        };
        assert!(validate_frame_geometry(&frame));
    }
}
