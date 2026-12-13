//! Independent fingerprint processing and matching module boundary.
//!
//! Intentionally decoupled from `libfprint` and `fprintd`. Implementation will
//! begin only after verified raw frames are captured in later phases.

#![forbid(unsafe_code)]

use elan7001_capture::RawSensorFrame;

/// Placeholder match outcome type for future matching pipeline integration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchOutcome {
    Match { score: u32 },
    NoMatch { score: u32 },
}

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
