//! Linux userspace SPI (`spidev`), HID (`hidraw`), and `sysfs` transport layer.
//!
//! Stage 1A implements zero-traffic `sysfs` inspection and `SPI_IOC_RD_*` /
//! `HIDIOCG*` ioctls. Stage 1B Phases 1 & 2 add strictly gated single-command
//! read probes (`0x03`, `0x08`, `0x09`, `0x0A`) via `SPI_IOC_MESSAGE(2)`, with
//! register accesses and mutating opcodes disabled.

pub mod diagnose;
pub mod error;
pub mod hid_descriptor;
pub mod hidraw;
mod ioctl_raw;
pub mod probe;
pub mod spidev;
pub mod sysfs;

pub use diagnose::{run_stage1a_diagnose, Stage1aReport, Stage1aTargets};
pub use error::TransportError;
pub use hid_descriptor::{
    parse_hid_report_descriptor, HidCollectionInfo, HidReportField, HidReportKind,
    ParsedHidDescriptor, VendorFeatureMatch,
};
pub use hidraw::{
    hidiocsfeature, HidResetClient, HidrawDeviceDetails, HidrawProbe, LinuxHidResetClient,
    LinuxHidrawProbe,
};
pub use probe::{
    run_stage1b_info_probe, run_stage1b_register_reads, InfoDeltaVerification, RegisterReadAbort,
    Stage1bInfoReport, Stage1bRegisterDumpReport,
};
pub use spidev::{
    spi_ioc_message, validate_readonly_reg_tx, validate_stage1b_info_tx, InfoTransferResult,
    LinuxSpiInfoProbe, LinuxSpiRegisterProbe, LinuxSpiTransport, LinuxSpidevProbe,
    RegisterTransferResult, SpiInfoProbe, SpiIocTransfer, SpiRegisterReadProbe, SpiTransferOptions,
    SpiTransport, SpidevConfig, SpidevConfigProbe,
};
pub use sysfs::{
    AcpiDeviceMetadata, HidSysfsMetadata, SpiStatisticsDelta, SpiStatisticsSnapshot,
    SpiSysfsMetadata, SysfsRoot,
};
