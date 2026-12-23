//! Extended CLI command parsing, gated hardware acquisition/matching workflows,
//! and zero-hardware offline PGM/template operations.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use elan7001_capture::{
    read_pgm_p5, write_bytes_with_policy, write_pgm_p5_with_policy, CaptureConfig, CaptureSession,
    FingerPresence, Rotation,
};
use elan7001_matcher::{
    assess_quality, extract_sample, verify_probe, EnrollmentTemplate, MatchOutcome, MatcherConfig,
    QualityConfig, TemplateStore,
};
use elan7001_protocol::efsa80sc::{
    is_upstream_read_verified, EFSA80SC_RAW_FRAME_BYTES, UPSTREAM_READ_VERIFIED_REGISTERS,
};
use elan7001_protocol::Stage1bReadCommand;
use elan7001_transport::{
    run_stage1b_register_reads, LinuxHidResetClient, LinuxSpiRegisterProbe, LinuxSpiTransport,
    SpiStatisticsSnapshot, SpiTransferOptions, Stage1aTargets, Stage1bRegisterDumpReport,
    SysfsRoot,
};

#[derive(Debug, PartialEq, Eq)]
pub enum ExtendedCommand {
    Diagnose,
    Probe(Stage1bReadCommand),
    ProbeReg {
        reg: u8,
        allow_unverified: bool,
    },
    DumpRegs {
        include_unverified_all: bool,
    },
    CaptureRaw {
        out_pgm: PathBuf,
        raw_out: Option<PathBuf>,
        bg_out: Option<PathBuf>,
        confirm_write: bool,
        allow_hid_reset: bool,
        single_frame: bool,
        overwrite: bool,
        timeout_ms: u64,
        no_smooth: bool,
    },
    EnrollHw {
        user: String,
        finger: String,
        samples: usize,
        store_dir: Option<PathBuf>,
        replace: bool,
        confirm_write: bool,
        allow_hid_reset: bool,
    },
    VerifyHw {
        user: String,
        finger: Option<String>,
        store_dir: Option<PathBuf>,
        confirm_write: bool,
        allow_hid_reset: bool,
        min_inliers: usize,
    },
    InspectPgm {
        path: PathBuf,
    },
    EnrollPgm {
        user: String,
        finger: String,
        store_dir: Option<PathBuf>,
        system_store: bool,
        replace: bool,
        files: Vec<PathBuf>,
    },
    VerifyPgm {
        user: String,
        finger: String,
        store_dir: Option<PathBuf>,
        system_store: bool,
        probe: PathBuf,
        min_inliers: usize,
    },
    ListTemplates {
        user: Option<String>,
        store_dir: Option<PathBuf>,
        system_store: bool,
    },
    DeleteTemplate {
        user: String,
        finger: String,
        store_dir: Option<PathBuf>,
        system_store: bool,
    },
    Help,
}

pub fn extended_usage_text() -> &'static str {
    "elan7001-cli — Standalone ELAN7001 (eFSA80SC) Fingerprint Driver & Diagnostics\n\n\
     READ-ONLY DIAGNOSTICS (zero hardware writes):\n    \
       elan7001-cli diagnose\n    \
       elan7001-cli probe-status\n    \
       elan7001-cli probe-height\n    \
       elan7001-cli probe-width\n    \
       elan7001-cli probe-version\n    \
       elan7001-cli probe-reg <0x00..0x3F> [--allow-unverified]\n    \
       elan7001-cli dump-regs [--include-unverified-0x00-0x3f]\n\n\
     STATE-CHANGING HARDWARE OPERATIONS (require --confirm-hardware-write & spidev.bufsiz >= 16640):\n    \
       elan7001-cli capture-raw --out <img.pgm> [--raw-out <fg.bin>] [--bg-out <bg.bin>] [--single-frame] [--overwrite] --confirm-hardware-write [--allow-hid-reset] [--timeout-ms 5000] [--no-smooth]\n    \
       elan7001-cli enroll --user <user> --finger <finger> [--samples 5] [--replace] [--store <dir>] --confirm-hardware-write [--allow-hid-reset]\n    \
       elan7001-cli verify --user <user> [--finger <finger>] [--store <dir>] [--min-inliers 8] --confirm-hardware-write [--allow-hid-reset]\n\n\
     OFFLINE PGM & TEMPLATE MANAGEMENT (no hardware access):\n    \
       elan7001-cli inspect-pgm <img.pgm>\n    \
       elan7001-cli enroll-pgm <user> <finger> [--replace] [--system|--store <dir>] <img1.pgm> [img2.pgm ...]\n    \
       elan7001-cli verify-pgm <user> <finger> [--system|--store <dir>] [--min-inliers 8] <probe.pgm>\n    \
       elan7001-cli list-templates [--user <user>] [--system|--store <dir>]\n    \
       elan7001-cli delete-template <user> <finger> [--system|--store <dir>]\n    \
       elan7001-cli --help"
}

pub fn parse_extended_args(args: &[String]) -> Result<ExtendedCommand, String> {
    let Some(cmd) = args.first().map(String::as_str) else {
        return Err("missing subcommand".to_string());
    };
    let rest = &args[1..];
    match cmd {
        "diagnose" if rest.is_empty() => Ok(ExtendedCommand::Diagnose),
        "probe-status" if rest.is_empty() => {
            Ok(ExtendedCommand::Probe(Stage1bReadCommand::ReadSpiStatus))
        }
        "probe-height" if rest.is_empty() => {
            Ok(ExtendedCommand::Probe(Stage1bReadCommand::ReadRawHeight))
        }
        "probe-width" if rest.is_empty() => {
            Ok(ExtendedCommand::Probe(Stage1bReadCommand::ReadRawWidth))
        }
        "probe-version" if rest.is_empty() => {
            Ok(ExtendedCommand::Probe(Stage1bReadCommand::ReadRawVersion))
        }
        "dump-regs" => match rest {
            [] => Ok(ExtendedCommand::DumpRegs {
                include_unverified_all: false,
            }),
            [flag] if flag == "--include-unverified-0x00-0x3f" => Ok(ExtendedCommand::DumpRegs {
                include_unverified_all: true,
            }),
            _ => Err(
                "dump-regs accepts no positional args (optional --include-unverified-0x00-0x3f)"
                    .to_string(),
            ),
        },
        "probe-reg" => parse_probe_reg(rest),
        "capture-raw" => parse_capture_raw(rest),
        "enroll" => parse_enroll_hw(rest),
        "verify" => parse_verify_hw(rest),
        "inspect-pgm" => match rest {
            [path] => Ok(ExtendedCommand::InspectPgm {
                path: PathBuf::from(path),
            }),
            _ => Err("inspect-pgm requires exactly one <img.pgm> argument".to_string()),
        },
        "enroll-pgm" => parse_enroll_pgm(rest),
        "verify-pgm" => parse_verify_pgm(rest),
        "list-templates" => parse_list_templates(rest),
        "delete-template" => parse_delete_template(rest),
        "--help" | "-h" | "help" if rest.is_empty() => Ok(ExtendedCommand::Help),
        _ => Err(format!("unknown or malformed command '{cmd}'")),
    }
}

fn parse_reg_addr(s: &str) -> Result<u8, String> {
    let val = if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u8::from_str_radix(hex, 16)
    } else {
        s.parse::<u8>()
    }
    .map_err(|e| format!("invalid register address '{s}': {e}"))?;
    if val > 0x3F {
        return Err(format!("register address 0x{val:02X} exceeds 0x00..=0x3F"));
    }
    Ok(val)
}

fn parse_probe_reg(args: &[String]) -> Result<ExtendedCommand, String> {
    match args {
        [addr] => Ok(ExtendedCommand::ProbeReg {
            reg: parse_reg_addr(addr)?,
            allow_unverified: false,
        }),
        [addr, flag] if flag == "--allow-unverified" => Ok(ExtendedCommand::ProbeReg {
            reg: parse_reg_addr(addr)?,
            allow_unverified: true,
        }),
        _ => Err("probe-reg requires <0x00..0x3F> [--allow-unverified]".to_string()),
    }
}

fn take_opt_val(args: &[String], i: &mut usize, flag: &str) -> Result<String, String> {
    *i += 1;
    args.get(*i)
        .cloned()
        .ok_or_else(|| format!("missing value after {flag}"))
}

fn parse_capture_raw(args: &[String]) -> Result<ExtendedCommand, String> {
    let mut out_pgm: Option<PathBuf> = None;
    let mut raw_out: Option<PathBuf> = None;
    let mut bg_out: Option<PathBuf> = None;
    let mut confirm_write = false;
    let mut allow_hid_reset = false;
    let mut single_frame = false;
    let mut overwrite = false;
    let mut no_smooth = false;
    let mut timeout_ms = 5000u64;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--out" => out_pgm = Some(PathBuf::from(take_opt_val(args, &mut i, "--out")?)),
            "--raw-out" => raw_out = Some(PathBuf::from(take_opt_val(args, &mut i, "--raw-out")?)),
            "--bg-out" => bg_out = Some(PathBuf::from(take_opt_val(args, &mut i, "--bg-out")?)),
            "--confirm-hardware-write" => confirm_write = true,
            "--allow-hid-reset" => allow_hid_reset = true,
            "--allow-split-cs" => {
                return Err("--allow-split-cs is disabled for hardware capture: eFSA80SC requires a single continuous CS transfer (raise spidev.bufsiz >= 16640)".to_string());
            }
            "--single-frame" => single_frame = true,
            "--overwrite" => overwrite = true,
            "--no-smooth" => no_smooth = true,
            "--timeout-ms" => {
                timeout_ms = take_opt_val(args, &mut i, "--timeout-ms")?
                    .parse()
                    .map_err(|e| format!("invalid --timeout-ms: {e}"))?;
            }
            other => return Err(format!("unknown flag for capture-raw: '{other}'")),
        }
        i += 1;
    }

    let out_pgm = out_pgm.ok_or_else(|| "capture-raw requires --out <img.pgm>".to_string())?;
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
    })
}

fn parse_enroll_hw(args: &[String]) -> Result<ExtendedCommand, String> {
    let mut user: Option<String> = None;
    let mut finger: Option<String> = None;
    let mut samples = 5usize;
    let mut store_dir: Option<PathBuf> = None;
    let mut replace = false;
    let mut confirm_write = false;
    let mut allow_hid_reset = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--user" => user = Some(take_opt_val(args, &mut i, "--user")?),
            "--finger" => finger = Some(take_opt_val(args, &mut i, "--finger")?),
            "--samples" => {
                samples = take_opt_val(args, &mut i, "--samples")?
                    .parse()
                    .map_err(|e| format!("invalid --samples: {e}"))?;
            }
            "--store" => store_dir = Some(PathBuf::from(take_opt_val(args, &mut i, "--store")?)),
            "--replace" => replace = true,
            "--confirm-hardware-write" => confirm_write = true,
            "--allow-hid-reset" => allow_hid_reset = true,
            "--allow-split-cs" => {
                return Err("--allow-split-cs is disabled for hardware enroll: single-CS spidev.bufsiz >= 16640 required".to_string());
            }
            other => return Err(format!("unknown flag for enroll: '{other}'")),
        }
        i += 1;
    }

    Ok(ExtendedCommand::EnrollHw {
        user: user.ok_or("enroll requires --user <user>")?,
        finger: finger.ok_or("enroll requires --finger <finger>")?,
        samples: samples.max(1),
        store_dir,
        replace,
        confirm_write,
        allow_hid_reset,
    })
}

fn parse_verify_hw(args: &[String]) -> Result<ExtendedCommand, String> {
    let mut user: Option<String> = None;
    let mut finger: Option<String> = None;
    let mut store_dir: Option<PathBuf> = None;
    let mut confirm_write = false;
    let mut allow_hid_reset = false;
    let mut min_inliers = MatcherConfig::default().min_inliers;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--user" => user = Some(take_opt_val(args, &mut i, "--user")?),
            "--finger" => finger = Some(take_opt_val(args, &mut i, "--finger")?),
            "--store" => store_dir = Some(PathBuf::from(take_opt_val(args, &mut i, "--store")?)),
            "--confirm-hardware-write" => confirm_write = true,
            "--allow-hid-reset" => allow_hid_reset = true,
            "--allow-split-cs" => {
                return Err("--allow-split-cs is disabled for hardware verify: single-CS spidev.bufsiz >= 16640 required".to_string());
            }
            "--min-inliers" => {
                min_inliers = take_opt_val(args, &mut i, "--min-inliers")?
                    .parse()
                    .map_err(|e| format!("invalid --min-inliers: {e}"))?;
            }
            other => return Err(format!("unknown flag for verify: '{other}'")),
        }
        i += 1;
    }

    Ok(ExtendedCommand::VerifyHw {
        user: user.ok_or("verify requires --user <user>")?,
        finger,
        store_dir,
        confirm_write,
        allow_hid_reset,
        min_inliers,
    })
}

fn parse_enroll_pgm(args: &[String]) -> Result<ExtendedCommand, String> {
    let mut positionals = Vec::new();
    let mut store_dir: Option<PathBuf> = None;
    let mut system_store = false;
    let mut replace = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--store" => store_dir = Some(PathBuf::from(take_opt_val(args, &mut i, "--store")?)),
            "--system" => system_store = true,
            "--replace" => replace = true,
            other if other.starts_with('-') => {
                return Err(format!("unknown flag for enroll-pgm: '{other}'"));
            }
            val => positionals.push(val.to_string()),
        }
        i += 1;
    }
    if positionals.len() < 3 {
        return Err("enroll-pgm requires <user> <finger> <img1.pgm> [img2.pgm ...]".to_string());
    }
    Ok(ExtendedCommand::EnrollPgm {
        user: positionals[0].clone(),
        finger: positionals[1].clone(),
        store_dir,
        system_store,
        replace,
        files: positionals[2..].iter().map(PathBuf::from).collect(),
    })
}

fn parse_verify_pgm(args: &[String]) -> Result<ExtendedCommand, String> {
    let mut positionals = Vec::new();
    let mut store_dir: Option<PathBuf> = None;
    let mut system_store = false;
    let mut min_inliers = MatcherConfig::default().min_inliers;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--store" => store_dir = Some(PathBuf::from(take_opt_val(args, &mut i, "--store")?)),
            "--system" => system_store = true,
            "--min-inliers" => {
                min_inliers = take_opt_val(args, &mut i, "--min-inliers")?
                    .parse()
                    .map_err(|e| format!("invalid --min-inliers: {e}"))?;
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown flag for verify-pgm: '{other}'"));
            }
            val => positionals.push(val.to_string()),
        }
        i += 1;
    }
    if positionals.len() != 3 {
        return Err("verify-pgm requires <user> <finger> <probe.pgm>".to_string());
    }
    Ok(ExtendedCommand::VerifyPgm {
        user: positionals[0].clone(),
        finger: positionals[1].clone(),
        store_dir,
        system_store,
        probe: PathBuf::from(&positionals[2]),
        min_inliers,
    })
}

fn parse_list_templates(args: &[String]) -> Result<ExtendedCommand, String> {
    let mut user: Option<String> = None;
    let mut store_dir: Option<PathBuf> = None;
    let mut system_store = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--user" => user = Some(take_opt_val(args, &mut i, "--user")?),
            "--store" => store_dir = Some(PathBuf::from(take_opt_val(args, &mut i, "--store")?)),
            "--system" => system_store = true,
            other => return Err(format!("unknown flag for list-templates: '{other}'")),
        }
        i += 1;
    }
    Ok(ExtendedCommand::ListTemplates {
        user,
        store_dir,
        system_store,
    })
}

fn parse_delete_template(args: &[String]) -> Result<ExtendedCommand, String> {
    let mut positionals = Vec::new();
    let mut store_dir: Option<PathBuf> = None;
    let mut system_store = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--store" => store_dir = Some(PathBuf::from(take_opt_val(args, &mut i, "--store")?)),
            "--system" => system_store = true,
            other if other.starts_with('-') => {
                return Err(format!("unknown flag for delete-template: '{other}'"));
            }
            val => positionals.push(val.to_string()),
        }
        i += 1;
    }
    if positionals.len() != 2 {
        return Err("delete-template requires <user> <finger>".to_string());
    }
    Ok(ExtendedCommand::DeleteTemplate {
        user: positionals[0].clone(),
        finger: positionals[1].clone(),
        store_dir,
        system_store,
    })
}

pub fn format_register_dump_report(report: &Stage1bRegisterDumpReport) -> String {
    let mut out = String::new();
    out.push_str("=== ELAN7001 Stage 1B Read-Only Register Dump (reg | 0x40) ===\n");
    out.push_str(&format!(
        "Device: '{}' -> {} (bufsiz={})\n",
        report.spidev_path.display(),
        report.spi_sysfs.resolved_spi_name,
        report
            .spi_sysfs
            .spidev_bufsiz
            .map_or_else(|| "<none>".to_string(), |v| v.to_string())
    ));
    out.push_str(
        "Safety: strictly reg | 0x40 reads (SPI_IOC_MESSAGE(2), TX 1B -> RX 1B) on active page; \
         no 0x07 page select, reset, calib, capture, register write, or HID access.\n",
    );
    if report.values.len() <= UPSTREAM_READ_VERIFIED_REGISTERS.len() && report.aborted.is_none() {
        out.push_str(
            "Scope: upstream libfprint read-verified set only ([0x07, 0x17, 0x27, 0x28, 0x3D]); \
             59 unread/undocumented registers excluded (0x00..=0x06, 0x08..=0x16, 0x18..=0x26, 0x29..=0x3C, 0x3E..=0x3F).\n",
        );
    }
    out.push('\n');

    for &(reg, val) in &report.values {
        let provenance = match reg {
            0x17 => "upstream elanspi.c eFSA80SC init read",
            0x07 | 0x27 | 0x28 | 0x3D => "upstream elanspi.c OTP init read",
            _ => "UNVERIFIED-IN-UPSTREAM (experimental)",
        };
        out.push_str(&format!(
            "  reg 0x{reg:02X} (cmd 0x{:02X}) = 0x{val:02X} (0b{val:08b}, dec {val}) [{provenance}]\n",
            reg | 0x40
        ));
    }

    if let Some(abort) = &report.aborted {
        out.push_str(&format!(
            "\nABORTED at reg 0x{:02X} (attempt {}/{}): {}\n",
            abort.reg,
            abort.attempted_index + 1,
            report.requested_count,
            abort.error
        ));
    }
    for warn in &report.warnings {
        out.push_str(&format!("WARNING: {warn}\n"));
    }

    out.push_str(&format!(
        "\nSPI statistics delta ({}/{} completed): messages=+{}, transfers=+{}, bytes=+{} (tx=+{}/rx=+{}), errors=+{}, timedout=+{}, exact_match={}\n",
        report.values.len(),
        report.requested_count,
        report.stats_delta.messages,
        report.stats_delta.transfers,
        report.stats_delta.bytes,
        report.stats_delta.bytes_tx,
        report.stats_delta.bytes_rx,
        report.stats_delta.errors,
        report.stats_delta.timedout,
        report.delta_verification.exact_match,
    ));
    if !report.delta_verification.mismatches.is_empty() {
        out.push_str(&format!(
            "Delta mismatches: {}\n",
            report.delta_verification.mismatches.join("; ")
        ));
    }
    out
}

pub fn validate_reg_probe_safety(reg: u8, allow_unverified: bool) -> Result<(), String> {
    if !allow_unverified && !is_upstream_read_verified(reg) {
        return Err(format!(
            "REFUSED: reg 0x{reg:02X} is never read by upstream libfprint (elanspi.c only reads 0x07, 0x17, 0x27, 0x28, 0x3D) and lacks datasheet proof against side effects.\n\
             Pass `--allow-unverified` explicitly if you want to probe this single address."
        ));
    }
    Ok(())
}

pub fn run_readonly_reg_command(regs: &[u8]) -> ExitCode {
    let sysfs = SysfsRoot::default();
    match run_stage1b_register_reads(
        &sysfs,
        &Stage1aTargets::discover(&sysfs),
        &LinuxSpiRegisterProbe,
        regs,
        Duration::from_millis(50),
    ) {
        Ok(report) => {
            print!("{}", format_register_dump_report(&report));
            if report.aborted.is_none() && report.delta_verification.exact_match {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(err) => {
            eprintln!("error: read-only register probe failed: {err}");
            ExitCode::from(1)
        }
    }
}

pub fn run_probe_reg_gated(reg: u8, allow_unverified: bool) -> ExitCode {
    if let Err(msg) = validate_reg_probe_safety(reg, allow_unverified) {
        eprintln!("{msg}");
        return ExitCode::from(2);
    }
    run_readonly_reg_command(&[reg])
}

pub fn default_dump_registers(include_unverified_all: bool) -> Vec<u8> {
    if include_unverified_all {
        (0x00u8..=0x3Fu8).collect()
    } else {
        UPSTREAM_READ_VERIFIED_REGISTERS.to_vec()
    }
}

fn require_hardware_write_confirmation(confirm: bool, action: &str) -> Result<(), ExitCode> {
    if confirm {
        return Ok(());
    }
    eprintln!(
        "REFUSED: '{action}' mutates hardware sensor state (0x31 reset, 0x07 page select, 0x04 calib, Page0/1 writes, 0x01/0x10 capture).\n\
         Re-run explicitly with `--confirm-hardware-write` (and optionally `--allow-hid-reset`) after verifying spidev.bufsiz >= {EFSA80SC_RAW_FRAME_BYTES}."
    );
    Err(ExitCode::from(2))
}

fn validate_output_target(path: &Path, overwrite: bool) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && !parent.is_dir() {
            return Err(format!(
                "output directory does not exist: '{}'",
                parent.display()
            ));
        }
    }
    if !overwrite && fs::symlink_metadata(path).is_ok() {
        return Err(format!(
            "refusing to overwrite existing file '{}' (pass --overwrite explicitly to replace)",
            path.display()
        ));
    }
    Ok(())
}

fn print_hw_spi_stats_delta(stats_before: Option<&SpiStatisticsSnapshot>) {
    let Some(before) = stats_before else {
        return;
    };
    let sysfs = SysfsRoot::default();
    let targets = Stage1aTargets::discover(&sysfs);
    if let Ok(after) = sysfs.read_spi_statistics(&targets.expected_spi_device) {
        let delta = before.diff(&after);
        println!(
            "SPI statistics delta: messages=+{}, transfers=+{}, bytes=+{} (tx=+{}/rx=+{}), errors=+{}, timedout=+{}",
            delta.messages,
            delta.transfers,
            delta.bytes,
            delta.bytes_tx,
            delta.bytes_rx,
            delta.errors,
            delta.timedout,
        );
    }
}

fn open_calibrated_session(
    allow_hid_reset: bool,
    smooth: bool,
) -> Result<
    (
        LinuxSpiTransport,
        CaptureConfig,
        elan7001_capture::CalibrationReport,
    ),
    String,
> {
    let sysfs = SysfsRoot::default();
    let targets = Stage1aTargets::discover(&sysfs);
    let spi_sysfs = sysfs
        .read_spi_metadata(
            &targets.spidev_sysfs_name,
            &targets.expected_spi_device,
            &targets.expected_acpi_hid,
        )
        .map_err(|e| format!("sysfs preflight failed: {e}"))?;
    if spi_sysfs.driver.as_deref() != Some("spidev") {
        return Err(format!(
            "SPI device '{}' is bound to '{}', expected 'spidev'",
            spi_sysfs.resolved_spi_name,
            spi_sysfs.driver.as_deref().unwrap_or("<none>")
        ));
    }
    let bufsiz = spi_sysfs
        .spidev_bufsiz
        .ok_or_else(|| "spidev.bufsiz is unavailable in sysfs".to_string())?;

    if bufsiz < EFSA80SC_RAW_FRAME_BYTES {
        return Err(format!(
            "spidev.bufsiz is {bufsiz}, need >= {EFSA80SC_RAW_FRAME_BYTES} bytes for single-CS eFSA80SC frame reads. \
             Run: `sudo modprobe -r spidev && sudo modprobe spidev bufsiz=32768`"
        ));
    }

    let mut spi = LinuxSpiTransport::open(
        &targets.spidev_path,
        bufsiz,
        SpiTransferOptions {
            allow_split_cs_fallback: false,
        },
    )
    .map_err(|e| format!("open spidev failed: {e}"))?;

    let cfg = CaptureConfig {
        perform_hid_reset: allow_hid_reset,
        rotation: Rotation::Rotate90Left,
        smooth_output: smooth,
        ..Default::default()
    };

    let hid_client = LinuxHidResetClient;
    let report = {
        let mut session = CaptureSession::new(&mut spi);
        if allow_hid_reset {
            session.initialize_and_calibrate(Some((&hid_client, &targets.hidraw_path)), &cfg)
        } else {
            session.initialize_and_calibrate::<LinuxHidResetClient>(None, &cfg)
        }
    }
    .map_err(|e| format!("initialization/calibration failed: {e}"))?;

    Ok((spi, cfg, report))
}

fn print_calibration_summary(cal: &elan7001_capture::CalibrationReport) {
    println!(
        "Sensor calibrated: identity=0x{:02X} ({}x{}), init_status=0x{:02X}, post_reset=0x{:02X}, hid_reset={}, gdac=0x{:03X} (iters={}, search_mean={}, bg_mean={}, bg_std={:.1}, bg_inter_std={:.1}, frame_spread={}, bg_range={}..{}, bg_frames={})",
        cal.identity.sensor_id,
        cal.identity.width,
        cal.identity.height,
        cal.initial_status,
        cal.post_reset_status,
        cal.hid_reset_issued,
        cal.gdac_final,
        cal.gdac_iterations,
        cal.gdac_search_mean,
        cal.bg_stats.mean,
        cal.bg_stats.std_dev,
        cal.bg_stats.interior_std_dev,
        cal.bg_stats.frame_mean_spread,
        cal.bg_stats.min,
        cal.bg_stats.max,
        cal.bg_stats.frames_averaged
    );
}

fn write_u16_le_dump(path: &Path, pixels: &[u16], overwrite: bool) -> Result<(), String> {
    let mut bytes = Vec::with_capacity(pixels.len() * 2);
    for px in pixels {
        bytes.extend_from_slice(&px.to_le_bytes());
    }
    write_bytes_with_policy(path, &bytes, overwrite).map_err(|e| e.to_string())
}

/// Parameters controlling a `--confirm-hardware-write`-gated `capture-raw` run.
pub struct CaptureRawOptions<'a> {
    pub out_pgm: &'a Path,
    pub raw_out: Option<&'a Path>,
    pub bg_out: Option<&'a Path>,
    pub confirm_write: bool,
    pub allow_hid_reset: bool,
    pub single_frame: bool,
    pub overwrite: bool,
    pub timeout_ms: u64,
    pub no_smooth: bool,
}

pub fn run_capture_raw(opts: &CaptureRawOptions<'_>) -> ExitCode {
    if let Err(code) = require_hardware_write_confirmation(opts.confirm_write, "capture-raw") {
        return code;
    }

    if let Err(msg) = validate_output_target(opts.out_pgm, opts.overwrite) {
        eprintln!("error: {msg}");
        return ExitCode::from(2);
    }
    if let Some(raw_path) = opts.raw_out {
        if let Err(msg) = validate_output_target(raw_path, opts.overwrite) {
            eprintln!("error: {msg}");
            return ExitCode::from(2);
        }
    }
    if let Some(bg_path) = opts.bg_out {
        if let Err(msg) = validate_output_target(bg_path, opts.overwrite) {
            eprintln!("error: {msg}");
            return ExitCode::from(2);
        }
    }

    let stats_before = SysfsRoot::default()
        .read_spi_statistics(&Stage1aTargets::default().expected_spi_device)
        .ok();

    let _ = opts.no_smooth; // Retained as CLI flag for backwards compatibility; default is unsmoothed.
    eprintln!("Calibrating ELAN7001 sensor — keep finger OFF sensor...");
    let (mut spi, cfg, cal) = match open_calibrated_session(opts.allow_hid_reset, false) {
        Ok(res) => res,
        Err(msg) => {
            eprintln!("error: {msg}");
            print_hw_spi_stats_delta(stats_before.as_ref());
            return ExitCode::from(1);
        }
    };

    print_calibration_summary(&cal);

    if let Some(bg_path) = opts.bg_out {
        if let Err(err) = write_u16_le_dump(bg_path, &cal.background_frame.pixels, opts.overwrite) {
            eprintln!("error: failed to write '{}': {err}", bg_path.display());
            print_hw_spi_stats_delta(stats_before.as_ref());
            return ExitCode::from(1);
        }
    }

    if !opts.single_frame {
        eprintln!(
            "Place finger on ELAN7001 sensor now (waiting up to {} ms)...",
            opts.timeout_ms
        );
    }

    let deadline = Instant::now() + Duration::from_millis(opts.timeout_ms);
    let mut session = CaptureSession::new(&mut spi);
    loop {
        match session.capture_and_process_frame(&cfg, Some(&cal.background_frame)) {
            Ok((raw, processed, presence, stats)) => {
                if opts.single_frame || presence == FingerPresence::Fingerprint {
                    if let Err(err) =
                        write_pgm_p5_with_policy(opts.out_pgm, &processed, opts.overwrite)
                    {
                        eprintln!("error: failed to write '{}': {err}", opts.out_pgm.display());
                        print_hw_spi_stats_delta(stats_before.as_ref());
                        return ExitCode::from(1);
                    }
                    if let Some(raw_path) = opts.raw_out {
                        if let Err(err) = write_u16_le_dump(raw_path, &raw.pixels, opts.overwrite) {
                            eprintln!("error: failed to write '{}': {err}", raw_path.display());
                            print_hw_spi_stats_delta(stats_before.as_ref());
                            return ExitCode::from(1);
                        }
                    }
                    println!(
                        "Saved {} ({}x{}), presence={presence:?}, valid={}, invalid={}%, stddev_sq={}, mean={:.1}",
                        opts.out_pgm.display(),
                        processed.width,
                        processed.height,
                        stats.valid_pixels,
                        stats.invalid_percent,
                        stats.stddev_sq,
                        stats.mean_valid
                    );
                    print_hw_spi_stats_delta(stats_before.as_ref());
                    return ExitCode::SUCCESS;
                }
                if Instant::now() >= deadline {
                    eprintln!(
                        "error: timed out waiting for finger placement after {} ms (last presence={presence:?}, stddev_sq={}, invalid={}%)",
                        opts.timeout_ms,
                        stats.stddev_sq,
                        stats.invalid_percent
                    );
                    print_hw_spi_stats_delta(stats_before.as_ref());
                    return ExitCode::from(1);
                }
                std::thread::sleep(Duration::from_millis(80));
            }
            Err(err) => {
                eprintln!("error: frame capture failed: {err}");
                print_hw_spi_stats_delta(stats_before.as_ref());
                return ExitCode::from(1);
            }
        }
    }
}

fn resolve_store(store_dir: Option<&Path>, system_store: bool) -> TemplateStore {
    TemplateStore::new(match store_dir {
        Some(dir) => dir.to_path_buf(),
        None if system_store => TemplateStore::default_system_dir(),
        None => TemplateStore::default_user_dir(),
    })
}

pub fn run_enroll_hw(
    user: &str,
    finger: &str,
    samples_target: usize,
    store_dir: Option<&Path>,
    replace: bool,
    confirm_write: bool,
    allow_hid_reset: bool,
) -> ExitCode {
    if let Err(code) = require_hardware_write_confirmation(confirm_write, "enroll") {
        return code;
    }

    let store = resolve_store(store_dir, true);
    match store.exists(user, finger) {
        Ok(true) if !replace => {
            eprintln!(
                "error: enrollment for {user}/{finger} already exists in '{}'. Pass --replace explicitly to overwrite.",
                store.root().display()
            );
            return ExitCode::from(2);
        }
        Err(err) => {
            eprintln!("error: invalid target identifier: {err}");
            return ExitCode::from(2);
        }
        _ => {}
    }

    eprintln!("Calibrating ELAN7001 sensor — keep finger OFF sensor...");
    let (mut spi, cfg, cal) = match open_calibrated_session(allow_hid_reset, false) {
        Ok(res) => res,
        Err(msg) => {
            eprintln!("error: {msg}");
            return ExitCode::from(1);
        }
    };
    print_calibration_summary(&cal);

    let mut tpl = EnrollmentTemplate::new(user, finger);
    let mut session = CaptureSession::new(&mut spi);

    for idx in 1..=samples_target {
        eprintln!("[{idx}/{samples_target}] Place finger '{finger}' cleanly on ELAN7001 sensor...");
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            match session.capture_and_process_frame(&cfg, Some(&cal.background_frame)) {
                Ok((_raw, _processed, presence, _stats)) => {
                    if presence == FingerPresence::Fingerprint {
                        std::thread::sleep(Duration::from_millis(120));
                        let settled = match session
                            .capture_and_process_frame(&cfg, Some(&cal.background_frame))
                        {
                            Ok(frame) => frame,
                            Err(err) => {
                                eprintln!("error: settling capture failed during enroll: {err}");
                                return ExitCode::from(1);
                            }
                        };

                        if settled.2 != FingerPresence::Fingerprint {
                            continue;
                        }

                        match extract_sample(&settled.1, QualityConfig::default()) {
                            Ok(sample) => {
                                println!(
                                    "  Captured sample {idx}/{samples_target}: {} keypoints",
                                    sample.keypoints.len()
                                );
                                tpl.push_sample(sample);
                                if idx < samples_target {
                                    eprintln!("  Lift finger off sensor before next sample...");
                                    let lift_deadline = Instant::now() + Duration::from_secs(4);
                                    while Instant::now() < lift_deadline {
                                        match session.capture_and_process_frame(
                                            &cfg,
                                            Some(&cal.background_frame),
                                        ) {
                                            Ok((_r, _p, FingerPresence::Empty, _s)) => break,
                                            Ok(_) => std::thread::sleep(Duration::from_millis(80)),
                                            Err(_) => break,
                                        }
                                    }
                                    std::thread::sleep(Duration::from_millis(200));
                                }
                                break;
                            }
                            Err(err) => {
                                eprintln!("  Low quality frame ({err}); keep finger steady...");
                            }
                        }
                    }
                    if Instant::now() >= deadline {
                        eprintln!("error: timed out waiting for quality sample {idx}");
                        return ExitCode::from(1);
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(err) => {
                    eprintln!("error: capture failed during enroll: {err}");
                    return ExitCode::from(1);
                }
            }
        }
    }

    match store.save_with_policy(&tpl, replace) {
        Ok(path) => {
            println!(
                "Enrolled template saved to '{}' (mode 0600)",
                path.display()
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: failed to save template: {err}");
            ExitCode::from(1)
        }
    }
}

pub fn run_verify_hw(
    user: &str,
    finger: Option<&str>,
    store_dir: Option<&Path>,
    confirm_write: bool,
    allow_hid_reset: bool,
    min_inliers: usize,
) -> ExitCode {
    if let Err(code) = require_hardware_write_confirmation(confirm_write, "verify") {
        return code;
    }

    let store = resolve_store(store_dir, true);
    let templates = match finger {
        Some(f) if f != "any" && f != "all" => match store.load(user, f) {
            Ok(t) => vec![t],
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::from(1);
            }
        },
        _ => match store.load_all_for_user(user) {
            Ok(list) if !list.is_empty() => list,
            Ok(_) => {
                eprintln!(
                    "error: no enrolled templates found for user '{user}' in '{}'",
                    store.root().display()
                );
                return ExitCode::from(1);
            }
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::from(1);
            }
        },
    };

    eprintln!("Calibrating ELAN7001 sensor — keep finger OFF sensor...");
    let (mut spi, cfg, cal) = match open_calibrated_session(allow_hid_reset, false) {
        Ok(res) => res,
        Err(msg) => {
            eprintln!("error: {msg}");
            return ExitCode::from(1);
        }
    };
    print_calibration_summary(&cal);

    eprintln!(
        "Place enrolled finger ({}) for user '{user}' on ELAN7001 sensor...",
        finger.unwrap_or("any enrolled finger")
    );
    const MAX_PRESSES: usize = 3;
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut presses = 0usize;
    let mut session = CaptureSession::new(&mut spi);
    loop {
        match session.capture_and_process_frame(&cfg, Some(&cal.background_frame)) {
            Ok((_raw, _processed, presence, _stats)) => {
                if presence == FingerPresence::Fingerprint {
                    let mcfg = MatcherConfig {
                        min_inliers,
                        ..Default::default()
                    };
                    let mut best_overall: Option<(String, elan7001_matcher::DetailedMatchResult)> =
                        None;

                    for attempt in 1..=3 {
                        std::thread::sleep(Duration::from_millis(120));

                        let settled = match session
                            .capture_and_process_frame(&cfg, Some(&cal.background_frame))
                        {
                            Ok(frame) => frame,
                            Err(err) => {
                                eprintln!("error: settling capture failed during verify: {err}");
                                return ExitCode::from(1);
                            }
                        };

                        if settled.2 != FingerPresence::Fingerprint {
                            break;
                        }

                        let probe = match extract_sample(&settled.1, QualityConfig::default()) {
                            Ok(sample) => sample,
                            Err(err) => {
                                eprintln!("  Unusable verification frame {attempt}/3 ({err})");
                                continue;
                            }
                        };

                        for tpl in &templates {
                            let res = verify_probe(&probe, tpl, mcfg);

                            let is_match = matches!(res.outcome, MatchOutcome::Match { .. });

                            let replace_best = match &best_overall {
                                None => true,
                                Some((_, prev)) => res.inliers > prev.inliers,
                            };

                            if replace_best {
                                best_overall = Some((tpl.finger.clone(), res.clone()));
                            }

                            if is_match {
                                println!(
                                    "Verify {user}/{}: {:?} (inliers={}, putative={}, mean_cos={:.3}, rot={:.1} deg, best_sample={})",
                                    tpl.finger,
                                    res.outcome,
                                    res.inliers,
                                    res.putative_pairs,
                                    res.mean_inlier_cosine,
                                    res.estimated_rotation_deg,
                                    res.best_sample_index
                                );
                                return ExitCode::SUCCESS;
                            }
                        }
                    }

                    if let Some((best_finger, res)) = best_overall {
                        presses += 1;
                        if presses >= MAX_PRESSES || Instant::now() >= deadline {
                            println!(
                                "Verify {user}/{best_finger}: {:?} (inliers={}, putative={}, mean_cos={:.3}, rot={:.1} deg, best_sample={})",
                                res.outcome,
                                res.inliers,
                                res.putative_pairs,
                                res.mean_inlier_cosine,
                                res.estimated_rotation_deg,
                                res.best_sample_index
                            );
                            return ExitCode::from(1);
                        }
                        eprintln!(
                            "Fingerprint didn't match ({presses}/{MAX_PRESSES}). Lift finger and try again..."
                        );
                        // Wait for finger lift so one held press doesn't burn all 3 tries.
                        while Instant::now() < deadline {
                            std::thread::sleep(Duration::from_millis(80));
                            match session.capture_and_process_frame(&cfg, Some(&cal.background_frame)) {
                                Ok((_r, _p, lift_presence, _s)) => {
                                    if lift_presence != FingerPresence::Fingerprint {
                                        break;
                                    }
                                }
                                Err(_) => break,
                            }
                        }
                        continue;
                    }
                }
                if Instant::now() >= deadline {
                    eprintln!("error: timed out waiting for finger during verify");
                    return ExitCode::from(1);
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(err) => {
                eprintln!("error: capture failed during verify: {err}");
                return ExitCode::from(1);
            }
        }
    }
}

pub fn run_offline_inspect_pgm(path: &Path) -> ExitCode {
    let frame = match read_pgm_p5(path) {
        Ok(f) => f,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::from(1);
        }
    };
    let q = match assess_quality(&frame, QualityConfig::default()) {
        Ok(q) => q,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::from(1);
        }
    };
    println!(
        "PGM '{}': {}x{}, range={}, std_dev={:.2}, mean_grad={:.2}, active_grad={:.2}, coh={:.2}, quality_acceptable={}{}",
        path.display(),
        q.width,
        q.height,
        q.contrast_range,
        q.std_dev,
        q.mean_gradient,
        q.active_gradient,
        q.ridge_coherence,
        q.acceptable,
        q.reason
            .as_ref()
            .map(|r| format!(" ({r})"))
            .unwrap_or_default()
    );
    match extract_sample(&frame, QualityConfig::default()) {
        Ok(sample) => {
            println!("Extracted keypoints: {}", sample.keypoints.len());
            for (idx, kp) in sample.keypoints.iter().take(5).enumerate() {
                println!(
                    "  kp[{idx}]: ({:.1}, {:.1}) ori={:.1} deg strength={:.1}",
                    kp.x,
                    kp.y,
                    kp.orientation.to_degrees(),
                    kp.strength
                );
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            println!("Feature extraction skipped: {err}");
            ExitCode::from(1)
        }
    }
}

pub fn run_offline_enroll_pgm(
    user: &str,
    finger: &str,
    store_dir: Option<&Path>,
    system_store: bool,
    replace: bool,
    files: &[PathBuf],
) -> ExitCode {
    let store = resolve_store(store_dir, system_store);
    match store.exists(user, finger) {
        Ok(true) if !replace => {
            eprintln!(
                "error: template for {user}/{finger} already exists in '{}'. Pass --replace explicitly to overwrite.",
                store.root().display()
            );
            return ExitCode::from(2);
        }
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::from(2);
        }
        _ => {}
    }

    let mut tpl = EnrollmentTemplate::new(user, finger);
    for file in files {
        let frame = match read_pgm_p5(file) {
            Ok(f) => f,
            Err(err) => {
                eprintln!("error reading '{}': {err}", file.display());
                return ExitCode::from(1);
            }
        };
        let sample = match extract_sample(&frame, QualityConfig::default()) {
            Ok(s) => s,
            Err(err) => {
                eprintln!("error extracting features from '{}': {err}", file.display());
                return ExitCode::from(1);
            }
        };
        println!(
            "  + '{}' -> {} keypoints",
            file.display(),
            sample.keypoints.len()
        );
        tpl.push_sample(sample);
    }
    match store.save_with_policy(&tpl, replace) {
        Ok(saved) => {
            println!(
                "Enrolled {} sample(s) for {user}/{finger} -> '{}'",
                tpl.samples.len(),
                saved.display()
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error saving template: {err}");
            ExitCode::from(1)
        }
    }
}

pub fn run_offline_verify_pgm(
    user: &str,
    finger: &str,
    store_dir: Option<&Path>,
    system_store: bool,
    probe_path: &Path,
    min_inliers: usize,
) -> ExitCode {
    let store = resolve_store(store_dir, system_store);
    let tpl = match store.load(user, finger) {
        Ok(t) => t,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::from(1);
        }
    };
    let frame = match read_pgm_p5(probe_path) {
        Ok(f) => f,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::from(1);
        }
    };
    let probe = match extract_sample(&frame, QualityConfig::default()) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::from(1);
        }
    };
    let cfg = MatcherConfig {
        min_inliers,
        ..Default::default()
    };
    let res = verify_probe(&probe, &tpl, cfg);
    println!(
        "Verify {user}/{finger} against '{}': {:?} (inliers={}, putative={}, mean_cos={:.3}, rot={:.1} deg, best_sample={})",
        probe_path.display(),
        res.outcome,
        res.inliers,
        res.putative_pairs,
        res.mean_inlier_cosine,
        res.estimated_rotation_deg,
        res.best_sample_index
    );
    match res.outcome {
        MatchOutcome::Match { .. } => ExitCode::SUCCESS,
        MatchOutcome::NoMatch { .. } => ExitCode::from(1),
    }
}

pub fn run_list_templates(
    user: Option<&str>,
    store_dir: Option<&Path>,
    system_store: bool,
) -> ExitCode {
    let store = resolve_store(store_dir, system_store);
    match store.list(user) {
        Ok(items) => {
            if items.is_empty() {
                println!("No templates stored in '{}'.", store.root().display());
            } else {
                for (u, f, n) in items {
                    println!("{u}/{f}: {n} sample(s)");
                }
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(1)
        }
    }
}

pub fn run_delete_template(
    user: &str,
    finger: &str,
    store_dir: Option<&Path>,
    system_store: bool,
) -> ExitCode {
    let store = resolve_store(store_dir, system_store);
    match store.delete(user, finger) {
        Ok(()) => {
            println!("Deleted template {user}/{finger}.");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use elan7001_capture::ProcessedFrame;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_synthetic_pgm_file(path: &Path, seed: u32, dx: f32, dy: f32, rot_deg: f32) {
        let rot = rot_deg.to_radians();
        let cos_r = rot.cos();
        let sin_r = rot.sin();
        let cx1 = 32.0 + ((seed % 7) as f32) * 2.5;
        let cy1 = 34.0 + (((seed / 7) % 7) as f32) * 2.0;
        let cx2 = 52.0 - ((seed % 5) as f32) * 2.2;
        let cy2 = 46.0 + (((seed / 3) % 5) as f32) * 2.0;
        let mut pixels = vec![0u8; 6400];
        for y in 0..80 {
            for x in 0..80 {
                let lx = (x as f32) - 40.0 - dx;
                let ly = (y as f32) - 40.0 - dy;
                let rx = cos_r * lx + sin_r * ly + 40.0;
                let ry = -sin_r * lx + cos_r * ly + 40.0;
                let r1 = ((rx - cx1).powi(2) + (ry - cy1).powi(2)).sqrt();
                let a1 = (ry - cy1).atan2(rx - cx1);
                let r2 = ((rx - cx2).powi(2) + (ry - cy2).powi(2)).sqrt();
                let a2 = (ry - cy2).atan2(rx - cx2);
                let warp = 3.0 * (a1 * 2.0 + (seed as f32) * 1.1).sin()
                    + 2.4 * (a2 * 3.0 + (seed as f32) * 1.7).cos()
                    + 1.5 * ((rx * 0.19) + (seed as f32) * 0.9).sin();
                let signal = (0.78 * (r1 + 0.35 * r2) + warp).cos()
                    + 0.32 * (0.45 * rx + 0.25 * ry + (seed as f32) * 1.3).sin();
                pixels[y * 80 + x] = (128.0 + 95.0 * signal).clamp(0.0, 255.0) as u8;
            }
        }
        write_pgm_p5_with_policy(
            path,
            &ProcessedFrame {
                width: 80,
                height: 80,
                pixels,
            },
            true,
        )
        .unwrap();
    }

    #[test]
    fn parses_new_readonly_and_gated_write_commands() {
        assert_eq!(
            parse_extended_args(&["probe-reg".into(), "0x17".into()]),
            Ok(ExtendedCommand::ProbeReg {
                reg: 0x17,
                allow_unverified: false
            })
        );
        assert_eq!(
            parse_extended_args(&["dump-regs".into()]),
            Ok(ExtendedCommand::DumpRegs {
                include_unverified_all: false
            })
        );
        assert_eq!(
            default_dump_registers(false),
            vec![0x07, 0x17, 0x27, 0x28, 0x3D]
        );
        assert_eq!(default_dump_registers(true).len(), 64);
        assert!(validate_reg_probe_safety(0x17, false).is_ok());
        assert!(validate_reg_probe_safety(0x3F, false).is_err());
        assert!(validate_reg_probe_safety(0x3F, true).is_ok());
        assert!(parse_extended_args(&["probe-reg".into(), "0x40".into()]).is_err());

        let cap = parse_extended_args(&[
            "capture-raw".into(),
            "--out".into(),
            "test.pgm".into(),
            "--single-frame".into(),
        ])
        .unwrap();
        assert!(matches!(
            cap,
            ExtendedCommand::CaptureRaw {
                confirm_write: false,
                allow_hid_reset: false,
                single_frame: true,
                overwrite: false,
                ..
            }
        ));
        assert!(parse_extended_args(&[
            "capture-raw".into(),
            "--out".into(),
            "test.pgm".into(),
            "--allow-split-cs".into(),
        ])
        .is_err());
    }

    #[test]
    fn hardware_write_confirmation_gate_and_no_clobber_preflight_block_unsafe_runs() {
        assert!(require_hardware_write_confirmation(false, "capture-raw").is_err());
        assert!(require_hardware_write_confirmation(true, "capture-raw").is_ok());

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let existing = std::env::temp_dir().join(format!("elan7001-existing-{nanos}.pgm"));
        fs::write(&existing, b"keep-me").unwrap();

        let code = run_capture_raw(&CaptureRawOptions {
            out_pgm: &existing,
            raw_out: None,
            bg_out: None,
            confirm_write: true,
            allow_hid_reset: false,
            single_frame: true,
            overwrite: false,
            timeout_ms: 5000,
            no_smooth: false,
        });
        assert_eq!(code, ExitCode::from(2));
        assert_eq!(fs::read(&existing).unwrap(), b"keep-me");
        assert!(validate_output_target(&existing, true).is_ok());
        let _ = fs::remove_file(&existing);
    }

    #[test]
    fn offline_pgm_enroll_list_verify_and_delete_workflow_succeeds() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!("elan7001-cli-e2e-{nanos}"));
        fs::create_dir_all(&tmp).unwrap();

        let store_dir = tmp.join("store");
        let e1 = tmp.join("e1.pgm");
        let e2 = tmp.join("e2.pgm");
        let probe_ok = tmp.join("probe_ok.pgm");
        let probe_bad = tmp.join("probe_bad.pgm");

        make_synthetic_pgm_file(&e1, 17, 0.0, 0.0, 0.0);
        make_synthetic_pgm_file(&e2, 17, -2.0, 2.0, -5.0);
        make_synthetic_pgm_file(&probe_ok, 17, 3.0, -2.0, 10.0);
        make_synthetic_pgm_file(&probe_bad, 99, 0.0, 0.0, 0.0);

        assert_eq!(run_offline_inspect_pgm(&e1), ExitCode::SUCCESS);
        assert_eq!(
            run_offline_enroll_pgm(
                "alice",
                "right-thumb",
                Some(&store_dir),
                false,
                false,
                std::slice::from_ref(&e1),
            ),
            ExitCode::SUCCESS
        );
        // Refuses silent overwrite without `--replace`.
        assert_eq!(
            run_offline_enroll_pgm(
                "alice",
                "right-thumb",
                Some(&store_dir),
                false,
                false,
                std::slice::from_ref(&e2),
            ),
            ExitCode::from(2)
        );
        // Replacing explicitly updates template cleanly.
        assert_eq!(
            run_offline_enroll_pgm(
                "alice",
                "right-thumb",
                Some(&store_dir),
                false,
                true,
                &[e1, e2],
            ),
            ExitCode::SUCCESS
        );
        assert_eq!(
            run_list_templates(Some("alice"), Some(&store_dir), false),
            ExitCode::SUCCESS
        );
        assert_eq!(
            run_offline_verify_pgm(
                "alice",
                "right-thumb",
                Some(&store_dir),
                false,
                &probe_ok,
                8
            ),
            ExitCode::SUCCESS
        );
        assert_ne!(
            run_offline_verify_pgm(
                "alice",
                "right-thumb",
                Some(&store_dir),
                false,
                &probe_bad,
                8
            ),
            ExitCode::SUCCESS
        );
        assert_eq!(
            run_delete_template("alice", "right-thumb", Some(&store_dir), false),
            ExitCode::SUCCESS
        );

        let _ = fs::remove_dir_all(&tmp);
    }
}
