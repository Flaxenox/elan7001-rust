//! Protocol classification and verified reference metadata for `ELAN7001`.
//!
//! Stage 1A deliberately contains **no** SPI wire command encoders, register
//! mutation tables, or reset payloads. Only verification classifications and
//! static hardware identifiers are defined here until Stage 1B and Phase 2
//! hardware verification are approved.

#![forbid(unsafe_code)]

use std::fmt;

/// Provenance classification for every diagnostic observation or protocol fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerificationLevel {
    /// Directly observed from live sysfs, kernel interfaces, or hardware ioctls
    /// during the current run.
    HardwareConfirmed,
    /// Derived from upstream Linux kernel, `libfprint`, or community
    /// reverse-engineering source code, not yet verified live on target silicon.
    SourceCodeDerived,
    /// Not observable in Stage 1A (e.g., blocked by permissions or requiring
    /// Stage 1B read-only SPI traffic).
    Unknown,
}

impl fmt::Display for VerificationLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HardwareConfirmed => f.write_str("HARDWARE-CONFIRMED"),
            Self::SourceCodeDerived => f.write_str("SOURCE-CODE-DERIVED"),
            Self::Unknown => f.write_str("UNKNOWN"),
        }
    }
}

/// Expected ACPI hardware ID for the ELAN SPI fingerprint device.
pub const EXPECTED_ACPI_HID: &str = "ELAN7001";

/// Expected SPI device node name in `/sys/bus/spi/devices`.
pub const EXPECTED_SPI_DEVICE_NAME: &str = "spi-ELAN7001:00";

/// Expected default Linux `spidev` device node path.
pub const EXPECTED_SPIDEV_DEV_NODE: &str = "/dev/spidev0.0";

/// Expected companion touchpad HID node and identifiers on ASUS VivoBook X415EA.
pub const EXPECTED_HIDRAW_DEV_NODE: &str = "/dev/hidraw5";
pub const EXPECTED_HID_DEVICE_NAME: &str = "0018:04F3:3128.0006";
pub const EXPECTED_TOUCHPAD_VID: u16 = 0x04F3;
pub const EXPECTED_TOUCHPAD_PID: u16 = 0x3128;

/// Source-code-derived HID Vendor-Defined Usage Page and Feature Report ID
/// referenced by `libfprint` (`elanspi.c:elanspi_do_hwreset`).
pub const SOURCE_VENDOR_USAGE_PAGE: u16 = 0xFF00;
pub const SOURCE_HID_RESET_REPORT_ID: u8 = 0x0E;
pub const SOURCE_HID_RESET_REPORT_COUNT: u32 = 4;

/// Source-code-derived minimum `spidev.bufsiz` required for a single-CS HV
/// `eFSA80SC` (`80x80`) frame readout (`2` TX bytes + `80 * (80 * 2 + 48)` RX bytes)
/// per `libfprint/drivers/elanspi.c` and `libfprint/fpi-spi-transfer.c`.
pub const SOURCE_MIN_HV_SPIDEV_BUFSIZ: usize = 16_642;

/// Stage 1B gated read-only device-info command set (Phases 1 & 2).
///
/// Only single-byte device-info reads (`0x03`, `0x08`, `0x09`, `0x0A`) are
/// permitted. Register reads (`reg | 0x40`) and all mutating commands
/// (`0x01`, `0x04`, `0x07`, `0x31`, `reg | 0x80`) remain intentionally absent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage1bReadCommand {
    /// Phase 1: Read SPI Status (`0x03`) via `SPI_IOC_MESSAGE(2)` (`[0x03, 0xFF]` -> 1 RX byte).
    ReadSpiStatus,
    /// Phase 2: Read Raw Sensor Height (`0x08`) via `SPI_IOC_MESSAGE(2)` (`[0x08, 0xFF]` -> 1 RX byte).
    ReadRawHeight,
    /// Phase 2: Read Raw Sensor Width (`0x09`) via `SPI_IOC_MESSAGE(2)` (`[0x09, 0xFF]` -> 1 RX byte).
    ReadRawWidth,
    /// Phase 2: Read Raw IC Version (`0x0A`) via `SPI_IOC_MESSAGE(2)` (`[0x0A, 0xFF]` -> 1 RX byte).
    ReadRawVersion,
}

impl Stage1bReadCommand {
    pub const fn opcode(self) -> u8 {
        match self {
            Self::ReadSpiStatus => 0x03,
            Self::ReadRawHeight => 0x08,
            Self::ReadRawWidth => 0x09,
            Self::ReadRawVersion => 0x0A,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::ReadSpiStatus => "SPI Status (0x03)",
            Self::ReadRawHeight => "Raw Sensor Height (0x08)",
            Self::ReadRawWidth => "Raw Sensor Width (0x09)",
            Self::ReadRawVersion => "Raw IC Version (0x0A)",
        }
    }

    pub const fn tx_bytes(self) -> [u8; 2] {
        [self.opcode(), 0xFF]
    }

    pub const fn rx_len(self) -> usize {
        1
    }

    pub const fn expected_total_bytes(self) -> usize {
        self.tx_bytes().len() + self.rx_len()
    }

    pub const fn expected_messages(self) -> u64 {
        1
    }

    pub const fn expected_transfers(self) -> u64 {
        2
    }
}

/// Source-code-derived dimension decoding (`elanspi.c:963,971`): `raw + 1`.
/// Note: some v0 sensors report `height + 1` / `width + 1` directly and require
/// subtracting 1 in `elanspi_determine_sensor`; treat raw bytes as primary.
pub const fn decode_source_dimension_plus_one(raw: u8) -> u16 {
    (raw as u16) + 1
}

/// Source-code-derived IC version nibble extraction (`elanspi.c:370`):
/// `(raw_version & 0x70) >> 4` (for `0x50x0x50` / `0x40x0x58` sensors).
pub const fn decode_source_ic_version_nibble(raw: u8) -> u8 {
    (raw & 0x70) >> 4
}

/// Confirmed bit mask in `0x03` SPI status (`elanspi.c:485,764`):
/// Bit 2 (`0x04`) indicates image/line data is ready to read via `0x10`.
pub const SOURCE_STATUS_BIT_DATA_READY: u8 = 0x04;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verification_level_display_is_explicit() {
        assert_eq!(
            VerificationLevel::HardwareConfirmed.to_string(),
            "HARDWARE-CONFIRMED"
        );
        assert_eq!(
            VerificationLevel::SourceCodeDerived.to_string(),
            "SOURCE-CODE-DERIVED"
        );
        assert_eq!(VerificationLevel::Unknown.to_string(), "UNKNOWN");
    }

    #[test]
    fn stage1b_read_commands_only_expose_allowlisted_info_opcodes() {
        let cases = [
            (Stage1bReadCommand::ReadSpiStatus, 0x03),
            (Stage1bReadCommand::ReadRawHeight, 0x08),
            (Stage1bReadCommand::ReadRawWidth, 0x09),
            (Stage1bReadCommand::ReadRawVersion, 0x0A),
        ];
        for (cmd, opcode) in cases {
            assert_eq!(cmd.opcode(), opcode);
            assert_eq!(cmd.tx_bytes(), [opcode, 0xFF]);
            assert_eq!(cmd.rx_len(), 1);
            assert_eq!(cmd.expected_total_bytes(), 3);
            assert_eq!(cmd.expected_messages(), 1);
            assert_eq!(cmd.expected_transfers(), 2);
        }
    }

    #[test]
    fn source_derived_decoders_match_elanspi_c() {
        // eFSA80SC expected raw values: 0x4F -> 80, version nibble 0x20 -> 2
        assert_eq!(decode_source_dimension_plus_one(0x4F), 80);
        assert_eq!(decode_source_dimension_plus_one(0xFF), 256);
        assert_eq!(decode_source_ic_version_nibble(0x20), 2);
        assert_eq!(decode_source_ic_version_nibble(0xA3), 2);
    }
}
