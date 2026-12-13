//! Linux userspace SPI (`spidev`), HID (`hidraw`), and `sysfs` transport layer.
//!
//! Stage 1A strictly prohibits `SPI_IOC_MESSAGE`, `HIDIOCSFEATURE`, and write
//! operations. Only read-only `sysfs` inspection and `SPI_IOC_RD_*` /
//! `HIDIOCG*` ioctls are implemented.

pub mod diagnose;
pub mod error;
pub mod hid_descriptor;
pub mod hidraw;
mod ioctl_raw;
pub mod spidev;
pub mod sysfs;

pub use diagnose::{run_stage1a_diagnose, Stage1aReport, Stage1aTargets};
pub use error::TransportError;
pub use hid_descriptor::{
    parse_hid_report_descriptor, HidCollectionInfo, HidReportField, HidReportKind,
    ParsedHidDescriptor, VendorFeatureMatch,
};
pub use hidraw::{HidrawDeviceDetails, HidrawProbe, LinuxHidrawProbe};
pub use spidev::{LinuxSpidevProbe, SpidevConfig, SpidevConfigProbe};
pub use sysfs::{
    AcpiDeviceMetadata, HidSysfsMetadata, SpiStatisticsDelta, SpiStatisticsSnapshot,
    SpiSysfsMetadata, SysfsRoot,
};
