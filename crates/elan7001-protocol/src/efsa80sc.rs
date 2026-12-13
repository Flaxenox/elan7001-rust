//! Protocol definitions, calibration tables, and frame decoders for the
//! ELAN `eFSA80SC` (`sensor_id = 0x0E`, `80x80` HV two-page protocol) variant.
//!
//! Hardware-confirmed identity on ASUS VivoBook X415EA (`ELAN7001`):
//! - `0x03` SPI status: `0x41`
//! - `0x08` raw height: `0x4F` (source-derived height = `80`)
//! - `0x09` raw width: `0x4F` (source-derived width = `80`)
//! - `0x0A` raw IC version: `0x21` (source-derived `(0x21 & 0x70) >> 4 = 2` -> `eFSA80SC`)
//!
//! Calibration tables, state transitions, and frame decoding below are derived
//! verbatim from upstream `libfprint` (`elanspi.c`/`elanspi.h`) and
//! `mincrmatt12/elan-spi-fingerprint` (`proto/main.cpp`/`regtable.h`).

use crate::{decode_source_dimension_plus_one, decode_source_ic_version_nibble};
use std::fmt;

/// `eFSA80SC` nominal pixel width (`0x50`).
pub const EFSA80SC_WIDTH: usize = 80;
/// `eFSA80SC` nominal pixel height (`0x50`).
pub const EFSA80SC_HEIGHT: usize = 80;
/// `eFSA80SC` total pixels per frame (`80 * 80 = 6400`).
pub const EFSA80SC_PIXEL_COUNT: usize = EFSA80SC_WIDTH * EFSA80SC_HEIGHT;
/// Raw RX byte count for `eFSA80SC` (`80 * (80 * 2 + 48)` = `16640`).
pub const EFSA80SC_RAW_FRAME_BYTES: usize = EFSA80SC_HEIGHT * (EFSA80SC_WIDTH * 2 + 48);
/// Expected byte count after stripping `0xFF` alignment padding bytes (`6400 * 2`).
pub const EFSA80SC_UNPACKED_BYTES: usize = EFSA80SC_PIXEL_COUNT * 2;
/// Fixed HV line stride in raw buffer (`80 * 2 + 48 = 208` bytes per row).
pub const EFSA80SC_RAW_ROW_STRIDE: usize = EFSA80SC_WIDTH * 2 + 48;
/// Leading padding bytes per row in HV raw buffer.
pub const EFSA80SC_RAW_ROW_PADDING: usize = 48;

/// `eFSA80SC` sensor ID in upstream `elanspi_sensor_table`.
pub const EFSA80SC_SENSOR_ID: u8 = 0x0E;
/// Expected `(raw_version & 0x70) >> 4` value for `eFSA80SC`.
pub const EFSA80SC_IC_VERSION: u8 = 2;

/// Delay after HID feature report reset `0x0E` (`mincrmatt12/proto/main.cpp`).
pub const HID_RESET_DELAY_MS: u64 = 20;
/// Delay after SPI software reset `0x31` (`elanspi.c` / `proto/main.cpp`).
pub const SW_RESET_DELAY_MS: u64 = 4;
/// Delay after `0x04` start-calibration command (`proto/main.cpp`).
pub const START_CALIB_DELAY_MS: u64 = 1;
/// HV calibration target background mean intensity (`ELANSPI_HV_CALIBRATION_TARGET_MEAN`).
pub const HV_CALIBRATION_TARGET_MEAN: i64 = 3000;
/// Early-exit tolerance (`diff < 100`) for HV GDAC binary search.
pub const HV_CALIBRATION_TOLERANCE: i64 = 100;
/// Maximum valid 10-bit GDAC register value.
pub const HV_GDAC_MAX: u16 = 0x3FF;
/// Initial GDAC seed (`0x100`) and binary-search step (`0x100`).
pub const HV_GDAC_INITIAL: u16 = 0x100;

/// Register write-protection key written to register `0x00` before calibration writes.
pub const REG_WRITE_PROTECT_REG: u8 = 0x00;
pub const REG_WRITE_UNPROTECT_VALUE: u8 = 0x5A;
pub const REG_WRITE_PROTECT_VALUE: u8 = 0x00;

/// GDAC registers on Page 0 (`reg 0x06` = bits `[9:2]`, `reg 0x07` = bits `[1:0]`).
pub const REG_GDAC_HIGH: u8 = 0x06;
pub const REG_GDAC_LOW: u8 = 0x07;

/// Legacy OTP/variant probe register read during `elanspi_init_ssm_handler`.
pub const REG_SENSOR_VARIANT_FLAG: u8 = 0x17;

/// HID Feature Report payload sent to touchpad `04F3:3128` for hardware reset.
pub const HID_RESET_FEATURE_REPORT: [u8; 5] = [0x0E, 0x00, 0x00, 0x00, 0x00];

/// Errors arising from protocol encoding, parameter bounds, or frame decoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolError {
    /// Register address exceeded valid 6-bit range `0x00..=0x3F`.
    InvalidRegisterAddress { reg: u8 },
    /// Register page exceeded HV valid bank `0..=1`.
    InvalidRegisterPage { page: u8 },
    /// GDAC value exceeded 10-bit limit `0..=0x3FF`.
    InvalidGdacValue { gdac: u16 },
    /// Sensor identity did not match confirmed `eFSA80SC` (`80x80`, `ic_version=2`).
    UnsupportedSensorIdentity {
        width: u16,
        height: u16,
        ic_version: u8,
    },
    /// Raw HV frame buffer length did not match `16,640` bytes.
    InvalidRawFrameLength { expected: usize, actual: usize },
    /// Byte count after `0xFF` stripping did not match `12,800` bytes.
    UnexpectedUnpackedLength { expected: usize, actual: usize },
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRegisterAddress { reg } => {
                write!(f, "register address 0x{reg:02X} exceeds range 0x00..=0x3F")
            }
            Self::InvalidRegisterPage { page } => {
                write!(f, "register page {page} invalid for eFSA80SC (expected 0 or 1)")
            }
            Self::InvalidGdacValue { gdac } => {
                write!(f, "GDAC value 0x{gdac:03X} exceeds 10-bit limit 0x3FF")
            }
            Self::UnsupportedSensorIdentity {
                width,
                height,
                ic_version,
            } => write!(
                f,
                "unsupported sensor identity: {width}x{height} ic_version={ic_version} (expected 80x80 ic_version=2 eFSA80SC)"
            ),
            Self::InvalidRawFrameLength { expected, actual } => write!(
                f,
                "invalid raw HV frame byte count: expected {expected}, got {actual}"
            ),
            Self::UnexpectedUnpackedLength { expected, actual } => write!(
                f,
                "invalid byte count after 0xFF stripping: expected {expected}, got {actual}"
            ),
        }
    }
}

impl std::error::Error for ProtocolError {}

/// Verified identity record derived from `0x08`, `0x09`, and `0x0A` responses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SensorIdentity {
    pub raw_height: u8,
    pub raw_width: u8,
    pub raw_version: u8,
    pub height: u16,
    pub width: u16,
    pub ic_version: u8,
    pub sensor_id: u8,
    pub is_otp_model: bool,
    pub uses_hv_protocol: bool,
}

impl SensorIdentity {
    /// Classifies raw `0x08`/`0x09`/`0x0A` probe bytes into an `eFSA80SC` identity.
    pub fn from_raw_efsa80sc(
        raw_height: u8,
        raw_width: u8,
        raw_version: u8,
    ) -> Result<Self, ProtocolError> {
        let height = decode_source_dimension_plus_one(raw_height);
        let width = decode_source_dimension_plus_one(raw_width);
        let ic_version = decode_source_ic_version_nibble(raw_version);
        if width as usize != EFSA80SC_WIDTH
            || height as usize != EFSA80SC_HEIGHT
            || ic_version != EFSA80SC_IC_VERSION
        {
            return Err(ProtocolError::UnsupportedSensorIdentity {
                width,
                height,
                ic_version,
            });
        }
        Ok(Self {
            raw_height,
            raw_width,
            raw_version,
            height,
            width,
            ic_version,
            sensor_id: EFSA80SC_SENSOR_ID,
            is_otp_model: false,
            uses_hv_protocol: true,
        })
    }
}

/// Strictly read-only register read command (`reg | 0x40`, TX 1 byte -> RX 1 byte).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadRegisterCommand {
    reg: u8,
}

impl ReadRegisterCommand {
    /// Constructs a checked read-only register read for `reg in 0x00..=0x3F`.
    pub const fn new(reg: u8) -> Result<Self, ProtocolError> {
        if reg > 0x3F {
            return Err(ProtocolError::InvalidRegisterAddress { reg });
        }
        Ok(Self { reg })
    }

    pub const fn reg(self) -> u8 {
        self.reg
    }

    /// Encoded SPI wire byte (`reg | 0x40`). Bit 7 (`0x80` write) is guaranteed 0.
    pub const fn tx_byte(self) -> [u8; 1] {
        [self.reg | 0x40]
    }

    pub const fn rx_len(self) -> usize {
        1
    }

    pub const fn expected_messages(self) -> u64 {
        1
    }

    pub const fn expected_transfers(self) -> u64 {
        2
    }

    pub const fn expected_total_bytes(self) -> usize {
        2
    }
}

/// Register addresses explicitly read via `elanspi_read_register` in upstream
/// `libfprint` (`elanspi.c:973`) during non-OTP `eFSA80SC` initialization: `0x17`.
pub const UPSTREAM_EFSA80SC_READ_REGISTERS: &[u8] = &[0x17];

/// All register addresses explicitly read via `elanspi_read_register` across any
/// upstream `libfprint` `elanspi.c` path (`0x07` DAC2, `0x17` version/variant,
/// `0x27`/`0x28` OTP status, `0x3D` VREF trim).
///
/// The remaining 59 addresses in `0x00..=0x3F` are NEVER read in upstream `elanspi.c`
/// (only written in Page 0/Page 1 tables or swept post-reset in `mincrmatt12/proto`)
/// and are excluded from the default read-only register dump due to lack of an
/// official ELAN register datasheet establishing side-effect freedom.
pub const UPSTREAM_READ_VERIFIED_REGISTERS: &[u8] = &[0x07, 0x17, 0x27, 0x28, 0x3D];

/// Returns `true` iff `reg` appears in upstream `libfprint`'s `elanspi_read_register` calls.
pub const fn is_upstream_read_verified(reg: u8) -> bool {
    matches!(reg, 0x07 | 0x17 | 0x27 | 0x28 | 0x3D)
}

/// State-mutating / acquisition SPI commands for `eFSA80SC`.
///
/// Separated from `Stage1bReadCommand` and `ReadRegisterCommand` so read-only
/// diagnostic paths can never accidentally accept mutating operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Efsa80scCommand {
    /// `0x01`: Start frame capture.
    StartCapture,
    /// `0x04`: Start analog/calibration mode (`START_CALIB_DELAY_MS` afterward).
    StartCalibration,
    /// `0x07, page`: Select register bank (`0` or `1`).
    SelectPage(u8),
    /// `0x31`: Software reset (`SW_RESET_DELAY_MS` afterward).
    SoftwareReset,
    /// `reg | 0x80, value`: Write 8-bit register in active page (`reg <= 0x3F`).
    WriteRegister { reg: u8, value: u8 },
    /// `0x10, 0x00` + `16,640`-byte single-CS RX frame read.
    ReadHvImage,
}

impl Efsa80scCommand {
    pub fn select_page(page: u8) -> Result<Self, ProtocolError> {
        if page > 1 {
            return Err(ProtocolError::InvalidRegisterPage { page });
        }
        Ok(Self::SelectPage(page))
    }

    pub fn write_register(reg: u8, value: u8) -> Result<Self, ProtocolError> {
        if reg > 0x3F {
            return Err(ProtocolError::InvalidRegisterAddress { reg });
        }
        Ok(Self::WriteRegister { reg, value })
    }

    /// Serialized TX bytes for this command (`ReadHvImage` returns `[0x10, 0x00]`).
    pub fn tx_bytes(self) -> Vec<u8> {
        match self {
            Self::StartCapture => vec![0x01],
            Self::StartCalibration => vec![0x04],
            Self::SelectPage(page) => vec![0x07, page],
            Self::SoftwareReset => vec![0x31],
            Self::WriteRegister { reg, value } => vec![reg | 0x80, value],
            Self::ReadHvImage => vec![0x10, 0x00],
        }
    }

    /// Expected RX byte count following TX phase.
    pub const fn rx_len(self) -> usize {
        match self {
            Self::ReadHvImage => EFSA80SC_RAW_FRAME_BYTES,
            _ => 0,
        }
    }
}

/// Register `(address, value)` pair inside `eFSA80SC` HV calibration tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegEntry {
    pub reg: u8,
    pub value: u8,
}

/// Page 0 calibration table for `sensor_id == 0x0E` (`eFSA80SC`), 59 entries (`0x00..=0x3A`).
/// Sourced verbatim from `libfprint/drivers/elanspi.h` (`elanspi_calibration_table_page0_id14`).
pub const HV_PAGE0_TABLE: [RegEntry; 59] = [
    RegEntry {
        reg: 0x00,
        value: 0x5A,
    },
    RegEntry {
        reg: 0x01,
        value: 0x00,
    },
    RegEntry {
        reg: 0x02,
        value: 0x4F,
    },
    RegEntry {
        reg: 0x03,
        value: 0x00,
    },
    RegEntry {
        reg: 0x04,
        value: 0x4F,
    },
    RegEntry {
        reg: 0x05,
        value: 0xA0,
    },
    RegEntry {
        reg: 0x06,
        value: 0x00,
    },
    RegEntry {
        reg: 0x07,
        value: 0x00,
    },
    RegEntry {
        reg: 0x08,
        value: 0x00,
    },
    RegEntry {
        reg: 0x09,
        value: 0x04,
    },
    RegEntry {
        reg: 0x0A,
        value: 0x74,
    },
    RegEntry {
        reg: 0x0B,
        value: 0x05,
    },
    RegEntry {
        reg: 0x0C,
        value: 0x08,
    },
    RegEntry {
        reg: 0x0D,
        value: 0x00,
    },
    RegEntry {
        reg: 0x0E,
        value: 0x00,
    },
    RegEntry {
        reg: 0x0F,
        value: 0x14,
    },
    RegEntry {
        reg: 0x10,
        value: 0x3C,
    },
    RegEntry {
        reg: 0x11,
        value: 0x41,
    },
    RegEntry {
        reg: 0x12,
        value: 0x0C,
    },
    RegEntry {
        reg: 0x13,
        value: 0x00,
    },
    RegEntry {
        reg: 0x14,
        value: 0x00,
    },
    RegEntry {
        reg: 0x15,
        value: 0x04,
    },
    RegEntry {
        reg: 0x16,
        value: 0x02,
    },
    RegEntry {
        reg: 0x17,
        value: 0x00,
    },
    RegEntry {
        reg: 0x18,
        value: 0x01,
    },
    RegEntry {
        reg: 0x19,
        value: 0xF4,
    },
    RegEntry {
        reg: 0x1A,
        value: 0x00,
    },
    RegEntry {
        reg: 0x1B,
        value: 0x00,
    },
    RegEntry {
        reg: 0x1C,
        value: 0x00,
    },
    RegEntry {
        reg: 0x1D,
        value: 0x00,
    },
    RegEntry {
        reg: 0x1E,
        value: 0x00,
    },
    RegEntry {
        reg: 0x1F,
        value: 0x00,
    },
    RegEntry {
        reg: 0x20,
        value: 0x00,
    },
    RegEntry {
        reg: 0x21,
        value: 0x80,
    },
    RegEntry {
        reg: 0x22,
        value: 0x06,
    },
    RegEntry {
        reg: 0x23,
        value: 0x00,
    },
    RegEntry {
        reg: 0x24,
        value: 0x00,
    },
    RegEntry {
        reg: 0x25,
        value: 0x00,
    },
    RegEntry {
        reg: 0x26,
        value: 0x00,
    },
    RegEntry {
        reg: 0x27,
        value: 0x00,
    },
    RegEntry {
        reg: 0x28,
        value: 0x00,
    },
    RegEntry {
        reg: 0x29,
        value: 0x04,
    },
    RegEntry {
        reg: 0x2A,
        value: 0x5F,
    },
    RegEntry {
        reg: 0x2B,
        value: 0xE2,
    },
    RegEntry {
        reg: 0x2C,
        value: 0xA0,
    },
    RegEntry {
        reg: 0x2D,
        value: 0x00,
    },
    RegEntry {
        reg: 0x2E,
        value: 0xFF,
    },
    RegEntry {
        reg: 0x2F,
        value: 0x40,
    },
    RegEntry {
        reg: 0x30,
        value: 0x01,
    },
    RegEntry {
        reg: 0x31,
        value: 0x38,
    },
    RegEntry {
        reg: 0x32,
        value: 0x00,
    },
    RegEntry {
        reg: 0x33,
        value: 0x00,
    },
    RegEntry {
        reg: 0x34,
        value: 0x00,
    },
    RegEntry {
        reg: 0x35,
        value: 0x1F,
    },
    RegEntry {
        reg: 0x36,
        value: 0xFF,
    },
    RegEntry {
        reg: 0x37,
        value: 0x00,
    },
    RegEntry {
        reg: 0x38,
        value: 0x00,
    },
    RegEntry {
        reg: 0x39,
        value: 0x00,
    },
    RegEntry {
        reg: 0x3A,
        value: 0x00,
    },
];

/// Page 1 calibration table for `sensor_id == 0x0E` (`eFSA80SC`), 64 entries (`0x00..=0x3F`).
/// Sourced verbatim from `libfprint/drivers/elanspi.h` (`elanspi_calibration_table_page1_id14`).
pub const HV_PAGE1_TABLE: [RegEntry; 64] = [
    RegEntry {
        reg: 0x00,
        value: 0x7B,
    },
    RegEntry {
        reg: 0x01,
        value: 0x7F,
    },
    RegEntry {
        reg: 0x02,
        value: 0x77,
    },
    RegEntry {
        reg: 0x03,
        value: 0xD4,
    },
    RegEntry {
        reg: 0x04,
        value: 0x7D,
    },
    RegEntry {
        reg: 0x05,
        value: 0x19,
    },
    RegEntry {
        reg: 0x06,
        value: 0x80,
    },
    RegEntry {
        reg: 0x07,
        value: 0x40,
    },
    RegEntry {
        reg: 0x08,
        value: 0x11,
    },
    RegEntry {
        reg: 0x09,
        value: 0x00,
    },
    RegEntry {
        reg: 0x0A,
        value: 0x00,
    },
    RegEntry {
        reg: 0x0B,
        value: 0x14,
    },
    RegEntry {
        reg: 0x0C,
        value: 0x00,
    },
    RegEntry {
        reg: 0x0D,
        value: 0x00,
    },
    RegEntry {
        reg: 0x0E,
        value: 0x32,
    },
    RegEntry {
        reg: 0x0F,
        value: 0x02,
    },
    RegEntry {
        reg: 0x10,
        value: 0x08,
    },
    RegEntry {
        reg: 0x11,
        value: 0x6C,
    },
    RegEntry {
        reg: 0x12,
        value: 0x00,
    },
    RegEntry {
        reg: 0x13,
        value: 0x00,
    },
    RegEntry {
        reg: 0x14,
        value: 0x32,
    },
    RegEntry {
        reg: 0x15,
        value: 0x01,
    },
    RegEntry {
        reg: 0x16,
        value: 0x16,
    },
    RegEntry {
        reg: 0x17,
        value: 0x01,
    },
    RegEntry {
        reg: 0x18,
        value: 0x14,
    },
    RegEntry {
        reg: 0x19,
        value: 0x01,
    },
    RegEntry {
        reg: 0x1A,
        value: 0x16,
    },
    RegEntry {
        reg: 0x1B,
        value: 0x01,
    },
    RegEntry {
        reg: 0x1C,
        value: 0x17,
    },
    RegEntry {
        reg: 0x1D,
        value: 0x01,
    },
    RegEntry {
        reg: 0x1E,
        value: 0x0A,
    },
    RegEntry {
        reg: 0x1F,
        value: 0x01,
    },
    RegEntry {
        reg: 0x20,
        value: 0x0A,
    },
    RegEntry {
        reg: 0x21,
        value: 0x02,
    },
    RegEntry {
        reg: 0x22,
        value: 0x08,
    },
    RegEntry {
        reg: 0x23,
        value: 0x29,
    },
    RegEntry {
        reg: 0x24,
        value: 0x00,
    },
    RegEntry {
        reg: 0x25,
        value: 0x0C,
    },
    RegEntry {
        reg: 0x26,
        value: 0x1A,
    },
    RegEntry {
        reg: 0x27,
        value: 0x30,
    },
    RegEntry {
        reg: 0x28,
        value: 0x1A,
    },
    RegEntry {
        reg: 0x29,
        value: 0x30,
    },
    RegEntry {
        reg: 0x2A,
        value: 0x00,
    },
    RegEntry {
        reg: 0x2B,
        value: 0x00,
    },
    RegEntry {
        reg: 0x2C,
        value: 0x01,
    },
    RegEntry {
        reg: 0x2D,
        value: 0x16,
    },
    RegEntry {
        reg: 0x2E,
        value: 0x01,
    },
    RegEntry {
        reg: 0x2F,
        value: 0x17,
    },
    RegEntry {
        reg: 0x30,
        value: 0x03,
    },
    RegEntry {
        reg: 0x31,
        value: 0x2D,
    },
    RegEntry {
        reg: 0x32,
        value: 0x03,
    },
    RegEntry {
        reg: 0x33,
        value: 0x2D,
    },
    RegEntry {
        reg: 0x34,
        value: 0x14,
    },
    RegEntry {
        reg: 0x35,
        value: 0x00,
    },
    RegEntry {
        reg: 0x36,
        value: 0x00,
    },
    RegEntry {
        reg: 0x37,
        value: 0x00,
    },
    RegEntry {
        reg: 0x38,
        value: 0x00,
    },
    RegEntry {
        reg: 0x39,
        value: 0x03,
    },
    RegEntry {
        reg: 0x3A,
        value: 0xFE,
    },
    RegEntry {
        reg: 0x3B,
        value: 0x00,
    },
    RegEntry {
        reg: 0x3C,
        value: 0x00,
    },
    RegEntry {
        reg: 0x3D,
        value: 0x02,
    },
    RegEntry {
        reg: 0x3E,
        value: 0x00,
    },
    RegEntry {
        reg: 0x3F,
        value: 0x00,
    },
];

/// Encodes a 10-bit GDAC value (`0..=0x3FF`) into registers `0x06` (MSB) and `0x07` (LSB).
pub const fn encode_gdac_registers(gdac: u16) -> Result<[RegEntry; 2], ProtocolError> {
    if gdac > HV_GDAC_MAX {
        return Err(ProtocolError::InvalidGdacValue { gdac });
    }
    Ok([
        RegEntry {
            reg: REG_GDAC_HIGH,
            value: ((gdac >> 2) & 0xFF) as u8,
        },
        RegEntry {
            reg: REG_GDAC_LOW,
            value: (gdac & 0x03) as u8,
        },
    ])
}

/// Outcome of a single GDAC calibration search iteration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GdacStepOutcome {
    /// Mean intensity fell within tolerance (`|mean - 3000| < 100`); `gdac` is final.
    Converged { gdac: u16, mean: i64, diff: i64 },
    /// Binary search continues at `next_gdac`.
    Continue {
        next_gdac: u16,
        next_step: u16,
        last_mean: i64,
        best_gdac: u16,
    },
    /// Search reached zero step (`step == 0`); apply `best_gdac`.
    FinishedBest {
        best_gdac: u16,
        best_diff: i64,
        last_mean: i64,
    },
}

/// Pure-Rust 10-bit GDAC binary search state machine (`elanspi_calibrate_hv_handler`).
///
/// Stores search fields cleanly in a dedicated struct, avoiding upstream
/// `libfprint`'s C union aliasing bug where `line_ptr` clobbered `gdac_value`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GdacSearchState {
    gdac: u16,
    step: u16,
    best_gdac: u16,
    best_diff: i64,
    iterations: usize,
}

impl Default for GdacSearchState {
    fn default() -> Self {
        Self::new()
    }
}

impl GdacSearchState {
    pub const fn new() -> Self {
        Self {
            gdac: HV_GDAC_INITIAL,
            step: HV_GDAC_INITIAL,
            best_gdac: HV_GDAC_INITIAL,
            best_diff: i64::MAX,
            iterations: 0,
        }
    }

    pub const fn current_gdac(&self) -> u16 {
        self.gdac
    }

    pub const fn best_gdac(&self) -> u16 {
        self.best_gdac
    }

    pub const fn iterations(&self) -> usize {
        self.iterations
    }

    pub fn current_register_writes(&self) -> [RegEntry; 2] {
        // `self.gdac` is always clamped to `0..=HV_GDAC_MAX`.
        [
            RegEntry {
                reg: REG_GDAC_HIGH,
                value: ((self.gdac >> 2) & 0xFF) as u8,
            },
            RegEntry {
                reg: REG_GDAC_LOW,
                value: (self.gdac & 0x03) as u8,
            },
        ]
    }

    /// Computes frame mean and advances binary search.
    pub fn step_with_pixels(&mut self, pixels: &[u16]) -> GdacStepOutcome {
        let mean = if pixels.is_empty() {
            0
        } else {
            let sum: u64 = pixels.iter().map(|&p| p as u64).sum();
            (sum / pixels.len() as u64) as i64
        };
        self.step_with_mean(mean)
    }

    /// Advances binary search given the observed empty-frame mean intensity.
    pub fn step_with_mean(&mut self, mean: i64) -> GdacStepOutcome {
        self.iterations += 1;
        let diff = (mean - HV_CALIBRATION_TARGET_MEAN).abs();
        if diff < self.best_diff {
            self.best_diff = diff;
            self.best_gdac = self.gdac;
        }

        if diff < HV_CALIBRATION_TOLERANCE {
            return GdacStepOutcome::Converged {
                gdac: self.gdac,
                mean,
                diff,
            };
        }

        // Upstream `elanspi.c:891` and `proto/main.cpp:441` halve `step` BEFORE
        // adjusting `gdac`, keeping the search within `0x001..=0x1FF` from `0x100`.
        self.step >>= 1;
        if self.step == 0 || self.iterations >= 16 {
            return GdacStepOutcome::FinishedBest {
                best_gdac: self.best_gdac,
                best_diff: self.best_diff,
                last_mean: mean,
            };
        }

        let next = if mean > HV_CALIBRATION_TARGET_MEAN {
            self.gdac.saturating_add(self.step).min(HV_GDAC_MAX)
        } else {
            self.gdac.saturating_sub(self.step)
        };
        self.gdac = next;

        GdacStepOutcome::Continue {
            next_gdac: self.gdac,
            next_step: self.step,
            last_mean: mean,
            best_gdac: self.best_gdac,
        }
    }
}

/// Decodes a raw `16,640`-byte HV SPI RX frame using upstream `elanspi.c`
/// `0xFF`-stripping followed by big-endian `u16` pixel reconstruction.
pub fn decode_hv_frame(raw: &[u8]) -> Result<Vec<u16>, ProtocolError> {
    if raw.len() != EFSA80SC_RAW_FRAME_BYTES {
        return Err(ProtocolError::InvalidRawFrameLength {
            expected: EFSA80SC_RAW_FRAME_BYTES,
            actual: raw.len(),
        });
    }

    let mut stripped = Vec::with_capacity(EFSA80SC_UNPACKED_BYTES);
    for &b in raw {
        if b != 0xFF {
            stripped.push(b);
        }
    }

    if stripped.len() != EFSA80SC_UNPACKED_BYTES {
        return Err(ProtocolError::UnexpectedUnpackedLength {
            expected: EFSA80SC_UNPACKED_BYTES,
            actual: stripped.len(),
        });
    }

    let mut pixels = Vec::with_capacity(EFSA80SC_PIXEL_COUNT);
    for pair in stripped.chunks_exact(2) {
        pixels.push(u16::from_be_bytes([pair[0], pair[1]]));
    }
    Ok(pixels)
}

/// Alternative fixed-row-stride HV decoder (`48` header/padding bytes followed by
/// `160` big-endian pixel bytes per `208`-byte row), preserved for diagnostic
/// cross-checking if a real frame ever triggers clipped `0xFFFF` pixel bytes.
pub fn decode_hv_frame_fixed_stride(raw: &[u8]) -> Result<Vec<u16>, ProtocolError> {
    if raw.len() != EFSA80SC_RAW_FRAME_BYTES {
        return Err(ProtocolError::InvalidRawFrameLength {
            expected: EFSA80SC_RAW_FRAME_BYTES,
            actual: raw.len(),
        });
    }
    let mut pixels = Vec::with_capacity(EFSA80SC_PIXEL_COUNT);
    for row in raw.chunks_exact(EFSA80SC_RAW_ROW_STRIDE) {
        let payload = &row[EFSA80SC_RAW_ROW_PADDING..];
        for pair in payload.chunks_exact(2) {
            pixels.push(u16::from_be_bytes([pair[0], pair[1]]));
        }
    }
    Ok(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sensor_identity_accepts_confirmed_efsa80sc_bytes() {
        let id = SensorIdentity::from_raw_efsa80sc(0x4F, 0x4F, 0x21).unwrap();
        assert_eq!(id.width, 80);
        assert_eq!(id.height, 80);
        assert_eq!(id.ic_version, 2);
        assert_eq!(id.sensor_id, 0x0E);
        assert!(!id.is_otp_model);
        assert!(id.uses_hv_protocol);
    }

    #[test]
    fn sensor_identity_rejects_other_variants() {
        let err = SensorIdentity::from_raw_efsa80sc(0x4F, 0x4F, 0x11).unwrap_err();
        assert!(matches!(
            err,
            ProtocolError::UnsupportedSensorIdentity { .. }
        ));
    }

    #[test]
    fn read_register_command_enforces_range_and_read_bit() {
        let cmd = ReadRegisterCommand::new(0x17).unwrap();
        assert_eq!(cmd.tx_byte(), [0x57]);
        assert_eq!(cmd.rx_len(), 1);
        assert_eq!(cmd.tx_byte()[0] & 0x80, 0);
        assert!(ReadRegisterCommand::new(0x40).is_err());
    }

    #[test]
    fn hv_calibration_tables_match_expected_lengths_and_indices() {
        assert_eq!(HV_PAGE0_TABLE.len(), 59);
        assert_eq!(HV_PAGE1_TABLE.len(), 64);
        assert_eq!(
            HV_PAGE0_TABLE[0],
            RegEntry {
                reg: 0x00,
                value: 0x5A
            }
        );
        for (idx, entry) in HV_PAGE0_TABLE.iter().enumerate() {
            assert_eq!(entry.reg as usize, idx);
        }
        for (idx, entry) in HV_PAGE1_TABLE.iter().enumerate() {
            assert_eq!(entry.reg as usize, idx);
        }
    }

    #[test]
    fn gdac_encoding_and_binary_search_converge_without_aliasing() {
        let regs = encode_gdac_registers(0x2A7).unwrap();
        assert_eq!(
            regs[0],
            RegEntry {
                reg: 0x06,
                value: 0xA9
            }
        );
        assert_eq!(
            regs[1],
            RegEntry {
                reg: 0x07,
                value: 0x03
            }
        );
        assert!(encode_gdac_registers(0x400).is_err());

        // Simulated monotonic sensor response matching `elanspi.c` polarity:
        // higher GDAC reduces pixel mean (`mean = 3000 + (target - g) * 16`).
        let target_gdac: i64 = 0x140;
        let mut search = GdacSearchState::new();
        let mut converged = None;
        for _ in 0..12 {
            let g = search.current_gdac() as i64;
            let simulated_mean = 3000 + (target_gdac - g) * 16;
            match search.step_with_mean(simulated_mean) {
                GdacStepOutcome::Converged { gdac, diff, .. } => {
                    assert!(diff < HV_CALIBRATION_TOLERANCE);
                    converged = Some(gdac);
                    break;
                }
                GdacStepOutcome::FinishedBest { best_gdac, .. } => {
                    converged = Some(best_gdac);
                    break;
                }
                GdacStepOutcome::Continue { .. } => {}
            }
        }
        let gdac = converged.expect("binary search must converge");
        assert!((gdac as i64 - target_gdac).abs() <= 6);
    }

    #[test]
    fn decode_hv_frame_strips_ff_padding_and_reconstructs_pixels() {
        let mut raw = Vec::with_capacity(EFSA80SC_RAW_FRAME_BYTES);
        let mut expected = Vec::with_capacity(EFSA80SC_PIXEL_COUNT);
        for r in 0..EFSA80SC_HEIGHT {
            raw.extend(std::iter::repeat_n(0xFFu8, EFSA80SC_RAW_ROW_PADDING));
            for c in 0..EFSA80SC_WIDTH {
                let pixel = (((r as u16) << 8) | (c as u16)) & 0x3FFF;
                let be = pixel.to_be_bytes();
                // Avoid 0xFF in synthetic non-padding test payload.
                let safe_be = [be[0].min(0xFE), be[1].min(0xFE)];
                let decoded_px = u16::from_be_bytes(safe_be);
                expected.push(decoded_px);
                raw.extend_from_slice(&safe_be);
            }
        }
        assert_eq!(raw.len(), EFSA80SC_RAW_FRAME_BYTES);
        assert_eq!(decode_hv_frame(&raw).unwrap(), expected);
        assert_eq!(decode_hv_frame_fixed_stride(&raw).unwrap(), expected);
    }

    #[test]
    fn decode_hv_frame_rejects_short_or_corrupt_frames() {
        assert!(matches!(
            decode_hv_frame(&[0u8; 100]),
            Err(ProtocolError::InvalidRawFrameLength {
                expected: 16_640,
                actual: 100
            })
        ));
        // All 0xFF buffer strips down to 0 bytes -> UnexpectedUnpackedLength.
        let all_ff = vec![0xFFu8; EFSA80SC_RAW_FRAME_BYTES];
        assert!(matches!(
            decode_hv_frame(&all_ff),
            Err(ProtocolError::UnexpectedUnpackedLength {
                expected: 12_800,
                actual: 0
            })
        ));
    }
}
