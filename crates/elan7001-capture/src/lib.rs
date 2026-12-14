//! Image acquisition, HV calibration, background correction, and PGM export for `ELAN7001`.

#![forbid(unsafe_code)]

pub mod image;
pub mod session;

pub use image::{
    classify_finger_presence, correct_with_bg, decode_pgm_p5, encode_pgm_p5, gaussian_smooth_7tap,
    process_raw_frame, quantile_normalize_u8, raw_frame_efsa80sc, read_pgm_p5, rotate_pixels,
    write_bytes_with_policy, write_pgm_p5, write_pgm_p5_with_policy, BgCorrectedFrame,
    FingerPresence, FrameStats, ImageError, ProcessedFrame, RawSensorFrame, Rotation,
};
pub use session::{
    BackgroundPedestalStats, CalibrationReport, CaptureConfig, CaptureError, CaptureSession,
};
