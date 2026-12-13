//! Image acquisition, background correction, and calibration module boundary.
//!
//! No frame capture or calibration algorithms are implemented in Stage 1A; this
//! crate establishes the module separation required before Stage 1B/Phase 2.

#![forbid(unsafe_code)]

/// Basic raw sensor frame representation reserved for future capture phases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawSensorFrame {
    pub width: u16,
    pub height: u16,
    pub pixels: Vec<u16>,
}
