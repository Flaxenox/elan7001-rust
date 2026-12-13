//! CLI entry point for `elan7001-rust`.
//!
//! Stage 1A implements only the zero-traffic `diagnose` subcommand.

#![forbid(unsafe_code)]

use std::fmt::Write as _;
use std::process::ExitCode;

use elan7001_protocol::{
    VerificationLevel, EXPECTED_ACPI_HID, EXPECTED_HIDRAW_DEV_NODE, EXPECTED_SPIDEV_DEV_NODE,
    EXPECTED_SPI_DEVICE_NAME, EXPECTED_TOUCHPAD_PID, EXPECTED_TOUCHPAD_VID,
    SOURCE_HID_RESET_REPORT_COUNT, SOURCE_HID_RESET_REPORT_ID, SOURCE_MIN_HV_SPIDEV_BUFSIZ,
    SOURCE_VENDOR_USAGE_PAGE,
};
use elan7001_transport::{
    run_stage1a_diagnose, LinuxHidrawProbe, LinuxSpidevProbe, Stage1aReport, Stage1aTargets,
    SysfsRoot,
};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse_args(&args) {
        Ok(CliCommand::Diagnose) => {
            let report = run_stage1a_diagnose(
                &SysfsRoot::default(),
                &Stage1aTargets::default(),
                &LinuxSpidevProbe,
                &LinuxHidrawProbe,
            );
            print!("{}", format_stage1a_report(&report));
            ExitCode::SUCCESS
        }
        Ok(CliCommand::Help) => {
            println!("{}", usage_text());
            ExitCode::SUCCESS
        }
        Err(msg) => {
            eprintln!("error: {msg}\n\n{}", usage_text());
            ExitCode::from(2)
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum CliCommand {
    Diagnose,
    Help,
}

fn parse_args(args: &[String]) -> Result<CliCommand, String> {
    match args {
        [] => Err("missing subcommand".to_string()),
        [arg] if arg == "diagnose" => Ok(CliCommand::Diagnose),
        [arg] if arg == "--help" || arg == "-h" || arg == "help" => Ok(CliCommand::Help),
        [other, ..] => Err(format!("unknown or unsupported argument '{other}'")),
    }
}

fn usage_text() -> &'static str {
    "elan7001-cli (Stage 1A — Zero-Traffic Hardware Diagnostics)\n\n\
     USAGE:\n    elan7001-cli diagnose\n    elan7001-cli --help\n\n\
     SUBCOMMANDS:\n    diagnose    Inspect sysfs, spidev, and hidraw without sending SPI/HID traffic"
}

fn format_stage1a_report(report: &Stage1aReport) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "=== ELAN7001 Stage 1A Zero-Traffic Hardware Diagnostic ==="
    );
    let _ = writeln!(
        out,
        "Safety boundary: NO SPI_IOC_MESSAGE, NO SPI writes, NO HIDIOCSFEATURE, NO resets.\n"
    );

    // 1. SPI Inspection
    let _ = writeln!(
        out,
        "--- 1. SPI Device Inspection ({EXPECTED_SPIDEV_DEV_NODE}) ---"
    );
    let _ = writeln!(
        out,
        "  [{}] Device node '{}' exists: {}",
        VerificationLevel::HardwareConfirmed,
        EXPECTED_SPIDEV_DEV_NODE,
        report.spidev_node_exists
    );

    match &report.spi_sysfs {
        Ok(meta) => {
            let _ = writeln!(
                out,
                "  [{}] Sysfs device resolves to: {} ({})",
                VerificationLevel::HardwareConfirmed,
                meta.resolved_spi_name,
                meta.resolved_spi_path.display()
            );
            let _ = writeln!(
                out,
                "  [{}] SPI driver: {} | modalias: {} | driver_override: {}",
                VerificationLevel::HardwareConfirmed,
                meta.driver.as_deref().unwrap_or("<none>"),
                meta.modalias.as_deref().unwrap_or("<none>"),
                meta.driver_override.as_deref().unwrap_or("<none>"),
            );
            if let Some(pci_id) = meta.controller_uevent.get("PCI_ID") {
                let pci_drv = meta
                    .controller_uevent
                    .get("DRIVER")
                    .map(String::as_str)
                    .unwrap_or("<none>");
                let subsys = meta
                    .controller_uevent
                    .get("PCI_SUBSYS_ID")
                    .map(String::as_str)
                    .unwrap_or("<none>");
                let _ = writeln!(
                    out,
                    "  [{}] Host controller: driver={pci_drv}, PCI_ID={pci_id}, PCI_SUBSYS_ID={subsys}",
                    VerificationLevel::HardwareConfirmed
                );
            }
            if let Some(acpi) = &meta.acpi {
                let hid_matches = acpi.hid.as_deref() == Some(EXPECTED_ACPI_HID);
                let node_matches =
                    acpi.physical_node_name.as_deref() == Some(EXPECTED_SPI_DEVICE_NAME);
                let _ = writeln!(
                    out,
                    "  [{}] ACPI {EXPECTED_ACPI_HID}:00: hid={} (expected_match={}), path={}, status={}, physical_node={} (expected_match={})",
                    VerificationLevel::HardwareConfirmed,
                    acpi.hid.as_deref().unwrap_or("<none>"),
                    hid_matches,
                    acpi.acpi_path.as_deref().unwrap_or("<none>"),
                    acpi.status
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| "<none>".to_string()),
                    acpi.physical_node_name.as_deref().unwrap_or("<none>"),
                    node_matches,
                );
            }
            match meta.spidev_bufsiz {
                Some(bufsiz) => {
                    let _ = writeln!(
                        out,
                        "  [{}] spidev.bufsiz: {} bytes",
                        VerificationLevel::HardwareConfirmed,
                        bufsiz
                    );
                    if bufsiz < SOURCE_MIN_HV_SPIDEV_BUFSIZ {
                        let _ = writeln!(
                            out,
                            "  [{}] Note: bufsiz ({}) < {} bytes required for single-CS HV eFSA80SC frame reads",
                            VerificationLevel::SourceCodeDerived,
                            bufsiz,
                            SOURCE_MIN_HV_SPIDEV_BUFSIZ
                        );
                    }
                }
                None => {
                    let _ = writeln!(
                        out,
                        "  [{}] spidev.bufsiz: unreadable or absent",
                        VerificationLevel::Unknown
                    );
                }
            }
        }
        Err(err) => {
            let _ = writeln!(
                out,
                "  [{}] Sysfs SPI metadata unavailable ({EXPECTED_SPI_DEVICE_NAME}): {err}",
                VerificationLevel::Unknown
            );
        }
    }

    match &report.spi_ioctl {
        Ok(cfg) => {
            let _ = writeln!(
                out,
                "  [{}] SPI_IOC_RD_MODE32: 0x{:08x} (mode={}, CPOL={}, CPHA={}, CS_HIGH={})",
                VerificationLevel::HardwareConfirmed,
                cfg.mode32,
                cfg.mode_number(),
                cfg.cpol(),
                cfg.cpha(),
                cfg.cs_high()
            );
            let _ = writeln!(
                out,
                "  [{}] SPI_IOC_RD_BITS_PER_WORD: {}",
                VerificationLevel::HardwareConfirmed,
                cfg.bits_per_word
            );
            let _ = writeln!(
                out,
                "  [{}] SPI_IOC_RD_LSB_FIRST: {}",
                VerificationLevel::HardwareConfirmed,
                cfg.lsb_first
            );
            let _ = writeln!(
                out,
                "  [{}] SPI_IOC_RD_MAX_SPEED_HZ: {} Hz",
                VerificationLevel::HardwareConfirmed,
                cfg.max_speed_hz
            );
        }
        Err(err) => {
            let _ = writeln!(
                out,
                "  [{}] SPI_IOC_RD_* configuration not queried: {err}",
                VerificationLevel::Unknown
            );
        }
    }

    // 2. HID Inspection
    let _ = writeln!(
        out,
        "\n--- 2. Companion HID Inspection ({EXPECTED_HIDRAW_DEV_NODE}) ---"
    );
    let _ = writeln!(
        out,
        "  [{}] Device node '{}' exists: {}",
        VerificationLevel::HardwareConfirmed,
        EXPECTED_HIDRAW_DEV_NODE,
        report.hidraw_node_exists
    );

    match &report.hid_sysfs {
        Ok(meta) => {
            let _ = writeln!(
                out,
                "  [{}] Sysfs device resolves to: {} ({})",
                VerificationLevel::HardwareConfirmed,
                meta.resolved_hid_name,
                meta.resolved_hid_path.display()
            );
            let _ = writeln!(
                out,
                "  [{}] HID driver: {} | HID_ID: {} | HID_NAME: {}",
                VerificationLevel::HardwareConfirmed,
                meta.driver.as_deref().unwrap_or("<none>"),
                meta.hid_id.as_deref().unwrap_or("<none>"),
                meta.hid_name.as_deref().unwrap_or("<none>")
            );
            match meta.matches_vid_pid(EXPECTED_TOUCHPAD_VID, EXPECTED_TOUCHPAD_PID) {
                Some(true) => {
                    let _ = writeln!(
                        out,
                        "  [{}] HID_ID confirms expected touchpad VID:PID {:04X}:{:04X}",
                        VerificationLevel::HardwareConfirmed,
                        EXPECTED_TOUCHPAD_VID,
                        EXPECTED_TOUCHPAD_PID
                    );
                }
                Some(false) => {
                    let _ = writeln!(
                        out,
                        "  [{}] HID_ID mismatch: '{}' does not match expected {:04X}:{:04X}",
                        VerificationLevel::HardwareConfirmed,
                        meta.hid_id.as_deref().unwrap_or("<none>"),
                        EXPECTED_TOUCHPAD_VID,
                        EXPECTED_TOUCHPAD_PID
                    );
                }
                None => {
                    let _ = writeln!(
                        out,
                        "  [{}] Unable to verify touchpad VID:PID from sysfs HID_ID ({})",
                        VerificationLevel::Unknown,
                        meta.hid_id.as_deref().unwrap_or("<missing>")
                    );
                }
            }
        }
        Err(err) => {
            let _ = writeln!(
                out,
                "  [{}] Sysfs HID metadata unavailable: {err}",
                VerificationLevel::Unknown
            );
        }
    }

    match &report.hid_ioctl {
        Ok(details) => {
            let _ = writeln!(
                out,
                "  [{}] HIDIOCGRAWINFO: bustype=0x{:04x}, vendor=0x{:04x}, product=0x{:04x}",
                VerificationLevel::HardwareConfirmed,
                details.bustype,
                details.vendor,
                details.product
            );
            let _ = writeln!(
                out,
                "  [{}] HIDIOCGRDESCSIZE / HIDIOCGRDESC: {} bytes",
                VerificationLevel::HardwareConfirmed,
                details.report_descriptor.len()
            );
        }
        Err(err) => {
            let _ = writeln!(
                out,
                "  [{}] hidraw ioctls (HIDIOCGRAWINFO/HIDIOCGRDESC) not queried: {err}",
                VerificationLevel::Unknown
            );
        }
    }

    match (&report.descriptor_source, &report.parsed_descriptor) {
        (Some(src), Some(Ok(parsed))) => {
            let _ = writeln!(
                out,
                "  [{}] Parsed HID report descriptor ({} bytes via {src}): {} collections, {} report fields",
                VerificationLevel::HardwareConfirmed,
                parsed.raw_len,
                parsed.collections.len(),
                parsed.fields.len()
            );
            match &report.vendor_feature_0e {
                Some(m) => {
                    let _ = writeln!(
                        out,
                        "  [{}] Found Vendor-Defined Feature Report ID 0x{:02X} (UsagePage=0x{:04X}, enclosing_collection={} on UsagePage=0x{:04X}): usages={:?}, report_size={} bits, report_count={}, logical_range={}..={}",
                        VerificationLevel::HardwareConfirmed,
                        m.field.report_id.unwrap_or_default(),
                        m.field.usage_page,
                        m.collection.kind_name,
                        m.collection.usage_page,
                        m.field.usages,
                        m.field.report_size,
                        m.field.report_count,
                        m.field.logical_min,
                        m.field.logical_max,
                    );
                    let _ = writeln!(
                        out,
                        "  [{}] Note: upstream libfprint (elanspi.c) uses Feature Report 0x{:02X} ({} zero bytes) for HID reset; live reset effect on this unit is NOT tested in Stage 1A",
                        VerificationLevel::SourceCodeDerived,
                        SOURCE_HID_RESET_REPORT_ID,
                        SOURCE_HID_RESET_REPORT_COUNT
                    );
                }
                None => {
                    let _ = writeln!(
                        out,
                        "  [{}] Vendor-Defined Feature Report 0x{:02X} on UsagePage 0x{:04X} not found in descriptor",
                        VerificationLevel::HardwareConfirmed,
                        SOURCE_HID_RESET_REPORT_ID,
                        SOURCE_VENDOR_USAGE_PAGE
                    );
                }
            }
        }
        (_, Some(Err(err))) => {
            let _ = writeln!(
                out,
                "  [{}] Failed to parse HID report descriptor: {err}",
                VerificationLevel::Unknown
            );
        }
        _ => {
            let _ = writeln!(
                out,
                "  [{}] HID report descriptor bytes unavailable",
                VerificationLevel::Unknown
            );
        }
    }

    // 3. SPI Statistics & Zero-Traffic Proof
    let _ = writeln!(
        out,
        "\n--- 3. SPI Statistics Snapshot & Zero-Traffic Verification ---"
    );
    match &report.stats_before {
        Ok(before) => {
            let _ = writeln!(
                out,
                "  [{}] Before: messages={}, transfers={}, bytes={} (tx={}, rx={}), errors={}, timedout={}",
                VerificationLevel::HardwareConfirmed,
                before.get("messages"),
                before.get("transfers"),
                before.get("bytes"),
                before.get("bytes_tx"),
                before.get("bytes_rx"),
                before.get("errors"),
                before.get("timedout"),
            );
            let histo = before.non_zero_histogram_buckets();
            if !histo.is_empty() {
                let summary: Vec<String> = histo.iter().map(|(k, v)| format!("{k}={v}")).collect();
                let _ = writeln!(
                    out,
                    "  [{}] Historical transfer histogram: {}",
                    VerificationLevel::HardwareConfirmed,
                    summary.join(", ")
                );
            }
        }
        Err(err) => {
            let _ = writeln!(
                out,
                "  [{}] SPI statistics before unavailable: {err}",
                VerificationLevel::Unknown
            );
        }
    }

    if let Some(delta) = &report.stats_delta {
        let _ = writeln!(
            out,
            "  [{}] Diagnostic delta: messages=+{}, transfers=+{}, bytes=+{} (tx=+{}/rx=+{}), zero_traffic={}",
            VerificationLevel::HardwareConfirmed,
            delta.messages,
            delta.transfers,
            delta.bytes,
            delta.bytes_tx,
            delta.bytes_rx,
            delta.is_zero_traffic()
        );
    } else {
        let _ = writeln!(
            out,
            "  [{}] Could not compute SPI statistics delta",
            VerificationLevel::Unknown
        );
    }

    // 4. Unknown / Pending Items
    let _ = writeln!(
        out,
        "\n--- 4. Remaining Unknowns (Outside Stage 1A Scope) ---"
    );
    if report.spi_ioctl.is_err() {
        let _ = writeln!(
            out,
            "  [{}] Kernel-configured SPI mode, word size, bit order, and clock speed (blocked on {} read permission)",
            VerificationLevel::Unknown,
            EXPECTED_SPIDEV_DEV_NODE
        );
    }
    let _ = writeln!(
        out,
        "  [{}] Live sensor silicon ID, dimensions (0x08/0x09), version (0x0A), and register defaults (requires Stage 1B read-only SPI probe)",
        VerificationLevel::Unknown
    );
    let _ = writeln!(
        out,
        "  [{}] ACPI DSDT SpiSerialBusV2 and GPIO resource declarations (requires root access to /sys/firmware/acpi/tables/DSDT)",
        VerificationLevel::Unknown
    );

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use elan7001_transport::{
        parse_hid_report_descriptor, HidSysfsMetadata, SpiStatisticsDelta, SpiStatisticsSnapshot,
        SpiSysfsMetadata,
    };
    use std::path::PathBuf;

    #[test]
    fn parses_valid_and_invalid_cli_args() {
        assert_eq!(
            parse_args(&["diagnose".to_string()]),
            Ok(CliCommand::Diagnose)
        );
        assert_eq!(parse_args(&["--help".to_string()]), Ok(CliCommand::Help));
        assert!(parse_args(&[]).is_err());
        assert!(parse_args(&["probe".to_string()]).is_err());
    }

    #[test]
    fn formats_report_with_explicit_verification_tags_and_permissions() {
        let desc = vec![
            0x06, 0x00, 0xff, 0x09, 0x01, 0xa1, 0x01, 0x85, 0x0e, 0x09, 0xc5, 0x15, 0x00, 0x26,
            0xff, 0x00, 0x75, 0x08, 0x95, 0x04, 0xb1, 0x02, 0xc0,
        ];
        let parsed = parse_hid_report_descriptor(&desc).unwrap();
        let vendor = parsed.find_vendor_feature_report(0xFF00, 0x0E);

        let report = Stage1aReport {
            spidev_node_exists: true,
            hidraw_node_exists: true,
            stats_before: Ok(SpiStatisticsSnapshot::default()),
            spi_sysfs: Ok(SpiSysfsMetadata {
                spidev_name: "spidev0.0".to_string(),
                resolved_spi_name: "spi-ELAN7001:00".to_string(),
                resolved_spi_path: PathBuf::from("/sys/devices/spi-ELAN7001:00"),
                driver: Some("spidev".to_string()),
                modalias: Some("acpi:ELAN7001:".to_string()),
                driver_override: Some("spidev".to_string()),
                spidev_bufsiz: Some(4096),
                acpi: None,
                controller_uevent: Default::default(),
            }),
            spi_ioctl: Err(
                "permission denied while opening spidev read-only on '/dev/spidev0.0'".to_string(),
            ),
            hid_sysfs: Ok(HidSysfsMetadata {
                hidraw_name: "hidraw5".to_string(),
                resolved_hid_name: "0018:04F3:3128.0006".to_string(),
                resolved_hid_path: PathBuf::from("/sys/devices/0018:04F3:3128.0006"),
                driver: Some("hid-multitouch".to_string()),
                hid_id: Some("0018:000004F3:00003128".to_string()),
                hid_name: Some("ASUE1301:00 04F3:3128".to_string()),
                modalias: None,
                report_descriptor: Some(desc),
            }),
            hid_ioctl: Err(
                "permission denied while opening hidraw read-only on '/dev/hidraw5'".to_string(),
            ),
            descriptor_source: Some("sysfs report_descriptor"),
            parsed_descriptor: Some(Ok(parsed)),
            vendor_feature_0e: vendor,
            stats_after: Ok(SpiStatisticsSnapshot::default()),
            stats_delta: Some(SpiStatisticsDelta {
                messages: 0,
                transfers: 0,
                bytes: 0,
                bytes_tx: 0,
                bytes_rx: 0,
                errors: 0,
                timedout: 0,
                non_zero_deltas: Default::default(),
            }),
        };

        let rendered = format_stage1a_report(&report);
        assert!(rendered.contains("[HARDWARE-CONFIRMED]"));
        assert!(rendered.contains("[SOURCE-CODE-DERIVED]"));
        assert!(rendered.contains("[UNKNOWN]"));
        assert!(rendered.contains("permission denied"));
        assert!(rendered.contains("zero_traffic=true"));
    }
}
