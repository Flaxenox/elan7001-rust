//! CLI entry point for `elan7001-rust`.
//!
//! Preserves zero-traffic `diagnose` and read-only Stage 1B probes (`probe-*`,
//! `dump-regs`) cleanly isolated from `--confirm-hardware-write`-gated capture
//! and enrollment operations, plus pure-offline PGM/template subcommands.

#![forbid(unsafe_code)]

mod commands;

use std::fmt::Write as _;
use std::process::ExitCode;
use std::time::Duration;

use commands::{
    default_dump_registers, extended_usage_text, parse_extended_args, run_capture_raw,
    run_delete_template, run_enroll_hw, run_list_templates, run_offline_enroll_pgm,
    run_offline_inspect_pgm, run_offline_verify_pgm, run_probe_reg_gated, run_readonly_reg_command,
    run_verify_hw, CaptureRawOptions, ExtendedCommand,
};
use elan7001_protocol::{
    decode_source_dimension_plus_one, decode_source_ic_version_nibble, Stage1bReadCommand,
    VerificationLevel, EXPECTED_ACPI_HID, EXPECTED_HIDRAW_DEV_NODE, EXPECTED_SPIDEV_DEV_NODE,
    EXPECTED_SPI_DEVICE_NAME, EXPECTED_TOUCHPAD_PID, EXPECTED_TOUCHPAD_VID,
    SOURCE_HID_RESET_REPORT_COUNT, SOURCE_HID_RESET_REPORT_ID, SOURCE_MIN_HV_SPIDEV_BUFSIZ,
    SOURCE_STATUS_BIT_DATA_READY, SOURCE_VENDOR_USAGE_PAGE,
};
use elan7001_transport::{
    run_stage1a_diagnose, run_stage1b_info_probe, LinuxHidrawProbe, LinuxSpiInfoProbe,
    LinuxSpidevProbe, Stage1aReport, Stage1aTargets, Stage1bInfoReport, SysfsRoot,
};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse_extended_args(&args) {
        Ok(ExtendedCommand::Diagnose) => {
            let sysfs = SysfsRoot::default();
            let report = run_stage1a_diagnose(
                &sysfs,
                &Stage1aTargets::discover(&sysfs),
                &LinuxSpidevProbe,
                &LinuxHidrawProbe,
            );
            print!("{}", format_stage1a_report(&report));
            ExitCode::SUCCESS
        }
        Ok(ExtendedCommand::Probe(cmd)) => {
            let sysfs = SysfsRoot::default();
            match run_stage1b_info_probe(
                &sysfs,
                &Stage1aTargets::discover(&sysfs),
                &LinuxSpiInfoProbe,
                cmd.tx_bytes(),
                Duration::from_millis(50),
            ) {
            Ok(report) => {
                print!("{}", format_stage1b_info_report(cmd, &report));
                if report.delta_verification.exact_match {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::from(1)
                }
            }
            Err(err) => {
                eprintln!("error: Stage 1B probe '{}' failed: {err}", cmd.label());
                ExitCode::from(1)
            }
        }
        }
        Ok(ExtendedCommand::ProbeReg {
            reg,
            allow_unverified,
        }) => run_probe_reg_gated(reg, allow_unverified),
        Ok(ExtendedCommand::DumpRegs {
            include_unverified_all,
        }) => {
            let regs = default_dump_registers(include_unverified_all);
            run_readonly_reg_command(&regs)
        }
        Ok(ExtendedCommand::CaptureRaw {
            out_pgm,
            raw_out,
            bg_out,
            confirm_write,
            allow_hid_reset,
            single_frame,
            overwrite,
            timeout_ms,
            no_smooth,
        }) => run_capture_raw(&CaptureRawOptions {
            out_pgm: &out_pgm,
            raw_out: raw_out.as_deref(),
            bg_out: bg_out.as_deref(),
            confirm_write,
            allow_hid_reset,
            single_frame,
            overwrite,
            timeout_ms,
            no_smooth,
        }),
        Ok(ExtendedCommand::EnrollHw {
            user,
            finger,
            samples,
            store_dir,
            replace,
            confirm_write,
            allow_hid_reset,
        }) => run_enroll_hw(
            &user,
            &finger,
            samples,
            store_dir.as_deref(),
            replace,
            confirm_write,
            allow_hid_reset,
        ),
        Ok(ExtendedCommand::VerifyHw {
            user,
            finger,
            store_dir,
            confirm_write,
            allow_hid_reset,
            min_inliers,
        }) => run_verify_hw(
            &user,
            finger.as_deref(),
            store_dir.as_deref(),
            confirm_write,
            allow_hid_reset,
            min_inliers,
        ),
        Ok(ExtendedCommand::InspectPgm { path }) => run_offline_inspect_pgm(&path),
        Ok(ExtendedCommand::EnrollPgm {
            user,
            finger,
            store_dir,
            system_store,
            replace,
            files,
        }) => run_offline_enroll_pgm(
            &user,
            &finger,
            store_dir.as_deref(),
            system_store,
            replace,
            &files,
        ),
        Ok(ExtendedCommand::VerifyPgm {
            user,
            finger,
            store_dir,
            system_store,
            probe,
            min_inliers,
        }) => run_offline_verify_pgm(
            &user,
            &finger,
            store_dir.as_deref(),
            system_store,
            &probe,
            min_inliers,
        ),
        Ok(ExtendedCommand::ListTemplates {
            user,
            store_dir,
            system_store,
        }) => run_list_templates(user.as_deref(), store_dir.as_deref(), system_store),
        Ok(ExtendedCommand::DeleteTemplate {
            user,
            finger,
            store_dir,
            system_store,
        }) => run_delete_template(&user, &finger, store_dir.as_deref(), system_store),
        Ok(ExtendedCommand::Help) => {
            println!("{}", extended_usage_text());
            ExitCode::SUCCESS
        }
        Err(msg) => {
            eprintln!("error: {msg}\n\n{}", extended_usage_text());
            ExitCode::from(2)
        }
    }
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
    let spidev_label = report
        .spi_sysfs
        .as_ref()
        .map(|m| format!("/dev/{}", m.spidev_name))
        .unwrap_or_else(|_| EXPECTED_SPIDEV_DEV_NODE.to_string());
    let _ = writeln!(out, "--- 1. SPI Device Inspection ({spidev_label}) ---");
    let _ = writeln!(
        out,
        "  [{}] Device node '{spidev_label}' exists: {}",
        VerificationLevel::HardwareConfirmed,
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
    let hidraw_label = report
        .hid_sysfs
        .as_ref()
        .map(|m| format!("/dev/{}", m.hidraw_name))
        .unwrap_or_else(|_| EXPECTED_HIDRAW_DEV_NODE.to_string());
    let _ = writeln!(
        out,
        "\n--- 2. Companion HID Inspection ({hidraw_label}) ---"
    );
    let _ = writeln!(
        out,
        "  [{}] Device node '{hidraw_label}' exists: {}",
        VerificationLevel::HardwareConfirmed,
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

fn format_stage1b_info_report(cmd: Stage1bReadCommand, report: &Stage1bInfoReport) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "=== ELAN7001 Stage 1B Gated Single-Command Probe: {} ===",
        cmd.label()
    );
    let _ = writeln!(
        out,
        "Safety boundary: SINGLE SPI_IOC_MESSAGE(2) opcode 0x{:02X} ONLY; reg/reset/calib/HID/capture disabled.\n",
        cmd.opcode()
    );

    let _ = writeln!(out, "--- 1. Preflight Verification ---");
    let _ = writeln!(
        out,
        "  [{}] Device node '{}' -> {} (driver={}, bufsiz={})",
        VerificationLevel::HardwareConfirmed,
        report.spidev_path.display(),
        report.spi_sysfs.resolved_spi_name,
        report.spi_sysfs.driver.as_deref().unwrap_or("<none>"),
        report
            .spi_sysfs
            .spidev_bufsiz
            .map(|b| b.to_string())
            .unwrap_or_else(|| "<none>".to_string())
    );
    let _ = writeln!(
        out,
        "  [{}] Kernel SPI setup: mode={}, bits_per_word={}, lsb_first={}, max_speed_hz={}",
        VerificationLevel::HardwareConfirmed,
        report.transfer.preflight_config.mode_number(),
        report.transfer.preflight_config.bits_per_word,
        report.transfer.preflight_config.lsb_first,
        report.transfer.preflight_config.max_speed_hz,
    );

    let _ = writeln!(out, "\n--- 2. Raw 0x{:02X} Response ---", cmd.opcode());
    let _ = writeln!(
        out,
        "  [{}] Framing: SPI_IOC_MESSAGE(2) TX=[0x{:02X}, 0xFF] (cs_change=0) -> RX 1 byte",
        VerificationLevel::SourceCodeDerived,
        cmd.opcode()
    );
    let _ = writeln!(
        out,
        "  [{}] Raw response byte: 0x{:02X} (binary 0b{:08b}, dec {})",
        VerificationLevel::HardwareConfirmed,
        report.transfer.raw_value,
        report.transfer.raw_value,
        report.transfer.raw_value
    );
    match cmd {
        Stage1bReadCommand::ReadSpiStatus => {
            let ready = (report.transfer.raw_value & SOURCE_STATUS_BIT_DATA_READY) != 0;
            let _ = writeln!(
                out,
                "  [{}] elanspi.c interpretation: bit2 (0x04 data-ready) = {ready}; other bits unverified on target hardware",
                VerificationLevel::SourceCodeDerived
            );
        }
        Stage1bReadCommand::ReadRawHeight => {
            let _ = writeln!(
                out,
                "  [{}] elanspi.c interpretation: raw + 1 = {} (0x{:02X}) [note: v0 sensors may omit +1]",
                VerificationLevel::SourceCodeDerived,
                decode_source_dimension_plus_one(report.transfer.raw_value),
                decode_source_dimension_plus_one(report.transfer.raw_value)
            );
        }
        Stage1bReadCommand::ReadRawWidth => {
            let _ = writeln!(
                out,
                "  [{}] elanspi.c interpretation: raw + 1 = {} (0x{:02X}) [note: v0 sensors may omit +1]",
                VerificationLevel::SourceCodeDerived,
                decode_source_dimension_plus_one(report.transfer.raw_value),
                decode_source_dimension_plus_one(report.transfer.raw_value)
            );
        }
        Stage1bReadCommand::ReadRawVersion => {
            let _ = writeln!(
                out,
                "  [{}] elanspi.c interpretation: (raw & 0x70) >> 4 = {} (applies to 80x80 / 64x88 sensors)",
                VerificationLevel::SourceCodeDerived,
                decode_source_ic_version_nibble(report.transfer.raw_value)
            );
        }
    }
    let _ = writeln!(
        out,
        "  [{}] Kernel bytes transferred: {} | elapsed: {:?}",
        VerificationLevel::HardwareConfirmed,
        report.transfer.bytes_transferred,
        report.transfer.elapsed
    );

    let _ = writeln!(out, "\n--- 3. SPI Statistics Delta Verification ---");
    let _ = writeln!(
        out,
        "  [{}] Before: messages={}, transfers={}, bytes={} (tx={}, rx={}), errors={}, timedout={}",
        VerificationLevel::HardwareConfirmed,
        report.stats_before.get("messages"),
        report.stats_before.get("transfers"),
        report.stats_before.get("bytes"),
        report.stats_before.get("bytes_tx"),
        report.stats_before.get("bytes_rx"),
        report.stats_before.get("errors"),
        report.stats_before.get("timedout"),
    );
    let _ = writeln!(
        out,
        "  [{}] After:  messages={}, transfers={}, bytes={} (tx={}, rx={}), errors={}, timedout={}",
        VerificationLevel::HardwareConfirmed,
        report.stats_after.get("messages"),
        report.stats_after.get("transfers"),
        report.stats_after.get("bytes"),
        report.stats_after.get("bytes_tx"),
        report.stats_after.get("bytes_rx"),
        report.stats_after.get("errors"),
        report.stats_after.get("timedout"),
    );
    let _ = writeln!(
        out,
        "  [{}] Delta:  messages=+{}, transfers=+{}, bytes=+{} (tx=+{}/rx=+{}), errors=+{}, timedout=+{}, exact_match={}",
        VerificationLevel::HardwareConfirmed,
        report.stats_delta.messages,
        report.stats_delta.transfers,
        report.stats_delta.bytes,
        report.stats_delta.bytes_tx,
        report.stats_delta.bytes_rx,
        report.stats_delta.errors,
        report.stats_delta.timedout,
        report.delta_verification.exact_match,
    );
    if !report.delta_verification.mismatches.is_empty() {
        let _ = writeln!(
            out,
            "  [{}] Delta mismatches: {}",
            VerificationLevel::HardwareConfirmed,
            report.delta_verification.mismatches.join("; ")
        );
    }
    for warn in &report.warnings {
        let _ = writeln!(
            out,
            "  [{}] Warning: {warn}",
            VerificationLevel::HardwareConfirmed
        );
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use elan7001_transport::{
        parse_hid_report_descriptor, HidSysfsMetadata, InfoDeltaVerification, InfoTransferResult,
        SpiStatisticsDelta, SpiStatisticsSnapshot, SpiSysfsMetadata, SpidevConfig,
    };
    use std::path::PathBuf;

    #[test]
    fn parses_valid_and_invalid_cli_args() {
        assert_eq!(
            parse_extended_args(&["diagnose".to_string()]),
            Ok(ExtendedCommand::Diagnose)
        );
        assert_eq!(
            parse_extended_args(&["probe-status".to_string()]),
            Ok(ExtendedCommand::Probe(Stage1bReadCommand::ReadSpiStatus))
        );
        assert_eq!(
            parse_extended_args(&["probe-height".to_string()]),
            Ok(ExtendedCommand::Probe(Stage1bReadCommand::ReadRawHeight))
        );
        assert_eq!(
            parse_extended_args(&["probe-width".to_string()]),
            Ok(ExtendedCommand::Probe(Stage1bReadCommand::ReadRawWidth))
        );
        assert_eq!(
            parse_extended_args(&["probe-version".to_string()]),
            Ok(ExtendedCommand::Probe(Stage1bReadCommand::ReadRawVersion))
        );
        assert_eq!(
            parse_extended_args(&["--help".to_string()]),
            Ok(ExtendedCommand::Help)
        );
        assert!(parse_extended_args(&[]).is_err());
        assert!(parse_extended_args(&["probe".to_string()]).is_err());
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

    #[test]
    fn formats_stage1b_info_reports_with_raw_bytes_and_source_notes() {
        let report = Stage1bInfoReport {
            spidev_path: PathBuf::from("/dev/spidev0.0"),
            spi_sysfs: SpiSysfsMetadata {
                spidev_name: "spidev0.0".to_string(),
                resolved_spi_name: "spi-ELAN7001:00".to_string(),
                resolved_spi_path: PathBuf::from("/sys/devices/spi-ELAN7001:00"),
                driver: Some("spidev".to_string()),
                modalias: Some("acpi:ELAN7001:".to_string()),
                driver_override: Some("spidev".to_string()),
                spidev_bufsiz: Some(4096),
                acpi: None,
                controller_uevent: Default::default(),
            },
            stats_before: SpiStatisticsSnapshot::default(),
            transfer: InfoTransferResult {
                opcode: 0x08,
                raw_value: 0x4F,
                bytes_transferred: 3,
                elapsed: Duration::from_micros(95),
                preflight_config: SpidevConfig {
                    mode32: 0,
                    bits_per_word: 8,
                    lsb_first: false,
                    max_speed_hz: 12_000_000,
                },
            },
            stats_after: SpiStatisticsSnapshot::default(),
            stats_delta: SpiStatisticsDelta {
                messages: 1,
                transfers: 2,
                bytes: 3,
                bytes_tx: 2,
                bytes_rx: 1,
                errors: 0,
                timedout: 0,
                non_zero_deltas: Default::default(),
            },
            delta_verification: InfoDeltaVerification {
                expected_messages: 1,
                expected_transfers: 2,
                expected_bytes: 3,
                expected_tx: 2,
                expected_rx: 1,
                exact_match: true,
                mismatches: Vec::new(),
            },
            warnings: Vec::new(),
        };

        let rendered = format_stage1b_info_report(Stage1bReadCommand::ReadRawHeight, &report);
        assert!(rendered.contains("Raw Sensor Height (0x08)"));
        assert!(rendered.contains("TX=[0x08, 0xFF]"));
        assert!(rendered.contains("0x4F (binary 0b01001111, dec 79)"));
        assert!(rendered.contains("[SOURCE-CODE-DERIVED] elanspi.c interpretation: raw + 1 = 80"));
        assert!(rendered.contains("messages=+1, transfers=+2, bytes=+3 (tx=+2/rx=+1)"));
        assert!(rendered.contains("exact_match=true"));

        let mut width_report = report.clone();
        width_report.transfer.opcode = 0x09;
        let rendered_width =
            format_stage1b_info_report(Stage1bReadCommand::ReadRawWidth, &width_report);
        assert!(rendered_width.contains("Raw Sensor Width (0x09)"));
        assert!(rendered_width.contains("TX=[0x09, 0xFF]"));
        assert!(rendered_width.contains("0x4F (binary 0b01001111, dec 79)"));
        assert!(
            rendered_width.contains("[SOURCE-CODE-DERIVED] elanspi.c interpretation: raw + 1 = 80")
        );

        let mut version_report = report;
        version_report.transfer.opcode = 0x0A;
        version_report.transfer.raw_value = 0x20;
        let rendered_version =
            format_stage1b_info_report(Stage1bReadCommand::ReadRawVersion, &version_report);
        assert!(rendered_version.contains("Raw IC Version (0x0A)"));
        assert!(rendered_version.contains("TX=[0x0A, 0xFF]"));
        assert!(rendered_version.contains("0x20 (binary 0b00100000, dec 32)"));
        assert!(rendered_version
            .contains("[SOURCE-CODE-DERIVED] elanspi.c interpretation: (raw & 0x70) >> 4 = 2"));
    }
}
