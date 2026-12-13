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
}
