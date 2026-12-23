//! Core preflight, backup, install, repair, uninstall, and rollback logic for
//! the standalone `ELAN7001` Rust fingerprint driver (`elan7001-cli` +
//! `pam_elan7001.so`), with **no** `libfprint` or `fprintd` requirement.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use elan7001_protocol::efsa80sc::EFSA80SC_RAW_FRAME_BYTES;

use crate::system::{CmdOutput, SpiPreflight, SystemOps};

pub const CLI_INSTALL_DIR: &str = "/usr/local/bin";
pub const CLI_INSTALL_DEST: &str = "/usr/local/bin/elan7001-cli";
pub const PAM_MODULE_FILENAME: &str = "pam_elan7001.so";
pub const PAM_DIR_DEBIAN: &str = "/lib/x86_64-linux-gnu/security";
pub const PAM_DIR_STANDARD: &str = "/usr/lib/security";
pub const LIBPAM_SEARCH_PATHS: &[&str] = &[
    "/usr/lib/libpam.so.0",
    "/lib/libpam.so.0",
    "/usr/lib64/libpam.so.0",
    "/lib/x86_64-linux-gnu/libpam.so.0",
    "/usr/lib/x86_64-linux-gnu/libpam.so.0",
];
pub const MODPROBE_CONF_DIR: &str = "/etc/modprobe.d";
pub const MODPROBE_CONF_PATH: &str = "/etc/modprobe.d/elan7001.conf";
pub const MODULES_LOAD_DIR: &str = "/etc/modules-load.d";
pub const MODULES_LOAD_PATH: &str = "/etc/modules-load.d/elan7001.conf";
pub const MODULES_LOAD_CONTENT: &str =
    "# Managed by elan7001-installer: load spidev for ELAN7001 fingerprint sensor\nspidev\n";
pub const UDEV_RULES_DIR: &str = "/etc/udev/rules.d";
pub const UDEV_RULE_PATH: &str = "/etc/udev/rules.d/70-elan7001-spidev.rules";
pub const UDEV_RULE_CONTENT: &str = "# Managed by elan7001-installer: bind ELAN7001 SPI fingerprint sensor to spidev (no libfprint required)\n\
ACTION==\"add|change\", SUBSYSTEM==\"spi\", ENV{MODALIAS}==\"acpi:ELAN7001:*\", ATTR{driver_override}=\"spidev\"\n\
ACTION==\"add|change\", SUBSYSTEM==\"spi\", ENV{MODALIAS}==\"acpi:ELAN7001:*\", RUN+=\"/bin/sh -c 'modprobe spidev && echo %k > /sys/bus/spi/drivers/spidev/bind 2>/dev/null || true'\"\n";
pub const RECOMMENDED_SPI_BUFSIZ: usize = 32768;
pub const MODPROBE_CONF_CONTENT: &str = "# Managed by elan7001-installer: ELAN7001 80x80 SPI readout requires >= 16640 bytes\noptions spidev bufsiz=32768\n";
pub const SPIDEV_BUFSIZ_PARAM_PATH: &str = "/sys/module/spidev/parameters/bufsiz";
pub const SPIDEV_REFCNT_PATH: &str = "/sys/module/spidev/refcnt";
pub const TEMPLATE_STORE_DIR: &str = "/var/lib/elan7001/templates";
pub const BACKUP_BASE_DIR: &str = "/var/lib/elan7001-installer/backups";
pub const WORKSPACE_CLI_REL: &str = "target/release/elan7001-cli";
pub const WORKSPACE_PAM_REL: &str = "target/release/libpam_elan7001.so";
pub const EXPECTED_PAM_SYMBOL: &str = "pam_sm_authenticate";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckSeverity {
    Ok,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckItem {
    pub name: String,
    pub severity: CheckSeverity,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorReport {
    pub os_pretty: String,
    pub os_id: String,
    pub os_version: String,
    pub arch: String,
    pub repo_root: Option<PathBuf>,
    pub pam_dir: PathBuf,
    pub pam_dest: PathBuf,
    pub libpam_found: Option<PathBuf>,
    pub built_cli_path: Option<PathBuf>,
    pub built_cli_exists: bool,
    pub built_pam_path: Option<PathBuf>,
    pub built_pam_exists: bool,
    pub built_pam_symbol_ok: bool,
    pub cli_installed: bool,
    pub pam_installed: bool,
    pub spi: SpiPreflight,
    pub modprobe_conf_exists: bool,
    pub modprobe_conf_ok: bool,
    pub modules_load_ok: bool,
    pub udev_rule_ok: bool,
    pub other_spidev_modprobe_confs: Vec<PathBuf>,
    pub initramfs_tool: Option<String>,
    pub available_backups: Vec<PathBuf>,
    pub checks: Vec<CheckItem>,
    pub compatible: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanKind {
    Install,
    Repair,
    Uninstall,
    Rollback,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionPlan {
    pub kind: PlanKind,
    pub summary: String,
    pub backup_dir: Option<PathBuf>,
    pub steps: Vec<String>,
    pub safety_guarantees: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupManifest {
    pub timestamp: u64,
    pub action: String,
    pub cli_dest: String,
    pub pam_dest: String,
    pub had_previous_cli: bool,
    pub had_previous_pam: bool,
    pub had_previous_modprobe_conf: bool,
    pub had_previous_modules_load: bool,
    pub had_previous_udev_rule: bool,
}

impl BackupManifest {
    pub fn serialize(&self) -> String {
        format!(
            "timestamp={}\naction={}\ncli_dest={}\npam_dest={}\nhad_previous_cli={}\nhad_previous_pam={}\nhad_previous_modprobe_conf={}\nhad_previous_modules_load={}\nhad_previous_udev_rule={}\npam_config_modified=false\nhid_reset=false\nlibfprint_required=false\n",
            self.timestamp,
            self.action,
            self.cli_dest,
            self.pam_dest,
            self.had_previous_cli,
            self.had_previous_pam,
            self.had_previous_modprobe_conf,
            self.had_previous_modules_load,
            self.had_previous_udev_rule
        )
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let mut map = BTreeMap::new();
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some((k, v)) = trimmed.split_once('=') {
                map.insert(k.trim(), v.trim());
            }
        }
        let timestamp = map
            .get("timestamp")
            .ok_or_else(|| "manifest missing timestamp".to_string())?
            .parse::<u64>()
            .map_err(|e| format!("invalid manifest timestamp: {e}"))?;
        let action = map
            .get("action")
            .ok_or_else(|| "manifest missing action".to_string())?
            .to_string();
        let cli_dest = map
            .get("cli_dest")
            .copied()
            .unwrap_or(CLI_INSTALL_DEST)
            .to_string();
        let pam_dest = map
            .get("pam_dest")
            .copied()
            .unwrap_or("/usr/lib/security/pam_elan7001.so")
            .to_string();
        let had_previous_cli = map.get("had_previous_cli").copied() == Some("true");
        let had_previous_pam = map.get("had_previous_pam").copied() == Some("true");
        let had_previous_modprobe_conf =
            map.get("had_previous_modprobe_conf").copied() == Some("true");
        let had_previous_modules_load =
            map.get("had_previous_modules_load").copied() == Some("true");
        let had_previous_udev_rule = map.get("had_previous_udev_rule").copied() == Some("true");
        Ok(Self {
            timestamp,
            action,
            cli_dest,
            pam_dest,
            had_previous_cli,
            had_previous_pam,
            had_previous_modprobe_conf,
            had_previous_modules_load,
            had_previous_udev_rule,
        })
    }
}

pub fn modprobe_conf_has_valid_bufsiz(content: &str) -> bool {
    let mut configured = None;
    for raw_line in content.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() >= 3 && tokens[0] == "options" && tokens[1] == "spidev" {
            for tok in &tokens[2..] {
                if let Some(val) = tok.strip_prefix("bufsiz=") {
                    if let Ok(n) = val.parse::<usize>() {
                        configured = Some(n);
                    }
                }
            }
        }
    }
    configured.is_some_and(|n| n >= EFSA80SC_RAW_FRAME_BYTES)
}

/// Detects the distribution's PAM module directory (Debian/Ubuntu multiarch or FHS `/usr/lib/security`).
pub fn detect_pam_dir(sys: &dyn SystemOps) -> PathBuf {
    let deb = Path::new(PAM_DIR_DEBIAN);
    if sys.path_exists(deb) {
        deb.to_path_buf()
    } else {
        PathBuf::from(PAM_DIR_STANDARD)
    }
}

/// Locates the workspace root containing `crates/elan7001-cli/Cargo.toml`.
pub fn detect_repo_root(sys: &dyn SystemOps, explicit_root: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = explicit_root {
        if sys.path_exists(&p.join("crates/elan7001-cli/Cargo.toml")) {
            return Some(p.to_path_buf());
        }
        return None;
    }

    if let Some(cwd) = sys.current_dir() {
        for ancestor in cwd.ancestors() {
            if sys.path_exists(&ancestor.join("crates/elan7001-cli/Cargo.toml")) {
                return Some(ancestor.to_path_buf());
            }
        }
    }

    let compile_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .to_path_buf();
    if sys.path_exists(&compile_root.join("crates/elan7001-cli/Cargo.toml")) {
        return Some(compile_root);
    }

    None
}

fn parse_os_release(content: &str) -> (String, String, String) {
    let mut id = String::new();
    let mut ver = String::new();
    let mut pretty = String::new();
    for line in content.lines() {
        if let Some((k, v)) = line.split_once('=') {
            let val = v.trim().trim_matches('"').to_string();
            match k.trim() {
                "ID" => id = val,
                "VERSION_ID" => ver = val,
                "PRETTY_NAME" => pretty = val,
                _ => {}
            }
        }
    }
    (id, ver, pretty)
}

fn has_tool(sys: &dyn SystemOps, tool: &str) -> bool {
    sys.run_command("which", &[tool])
        .is_ok_and(|o| o.success && !o.stdout.trim().is_empty())
}

fn detect_initramfs_tool(sys: &dyn SystemOps) -> Option<String> {
    if has_tool(sys, "update-initramfs") {
        Some("update-initramfs".to_string())
    } else if has_tool(sys, "mkinitcpio") {
        Some("mkinitcpio".to_string())
    } else {
        None
    }
}

fn verify_pam_symbol(sys: &dyn SystemOps, so_path: &Path) -> bool {
    if !sys.path_exists(so_path) {
        return false;
    }
    let path_str = so_path.to_string_lossy();
    match sys.run_command("nm", &["-D", "--defined-only", &path_str]) {
        Ok(out) if out.success => out.stdout.contains(EXPECTED_PAM_SYMBOL),
        // If `nm` is not installed, fall back to verifying non-empty binary exists.
        _ => sys.file_len(so_path).is_some_and(|n| n > 4096),
    }
}

/// Runs all read-only compatibility, hardware, and config checks.
/// Requires neither `libfprint` nor `fprintd`.
pub fn run_doctor(sys: &dyn SystemOps, explicit_repo_root: Option<&Path>) -> DoctorReport {
    let mut checks = Vec::new();
    let mut compatible = true;

    let arch = sys.arch().to_string();
    checks.push(CheckItem {
        name: "Architecture".to_string(),
        severity: if arch == "x86_64" {
            CheckSeverity::Ok
        } else {
            CheckSeverity::Warn
        },
        detail: if arch == "x86_64" {
            "x86_64 supported".to_string()
        } else {
            format!("detected '{arch}'; standalone driver primarily tested on x86_64")
        },
    });

    let os_raw = sys
        .read_to_string(Path::new("/etc/os-release"))
        .unwrap_or_default();
    let (os_id, os_version, os_pretty) = parse_os_release(&os_raw);
    checks.push(CheckItem {
        name: "Operating System".to_string(),
        severity: CheckSeverity::Ok,
        detail: format!(
            "{} (standalone mode — no libfprint/fprintd required)",
            if os_pretty.is_empty() {
                if os_id.is_empty() {
                    "Linux"
                } else {
                    os_id.as_str()
                }
            } else {
                os_pretty.as_str()
            }
        ),
    });

    let libpam_found = LIBPAM_SEARCH_PATHS
        .iter()
        .map(Path::new)
        .find(|p| sys.path_exists(p))
        .map(Path::to_path_buf);
    if let Some(ref p) = libpam_found {
        checks.push(CheckItem {
            name: "Runtime libpam.so.0".to_string(),
            severity: CheckSeverity::Ok,
            detail: format!("found at {}", p.display()),
        });
    } else {
        compatible = false;
        checks.push(CheckItem {
            name: "Runtime libpam.so.0".to_string(),
            severity: CheckSeverity::Error,
            detail: "missing runtime libpam.so.0 (needed to link pam_elan7001.so)".to_string(),
        });
    }

    let pam_dir = detect_pam_dir(sys);
    let pam_dest = pam_dir.join(PAM_MODULE_FILENAME);
    checks.push(CheckItem {
        name: "PAM module directory".to_string(),
        severity: CheckSeverity::Ok,
        detail: pam_dir.display().to_string(),
    });

    for tool in ["install", "modprobe", "udevadm", "cargo", "nm"] {
        let ok = has_tool(sys, tool);
        let severity = if ok {
            CheckSeverity::Ok
        } else if matches!(tool, "install" | "modprobe" | "udevadm") {
            compatible = false;
            CheckSeverity::Error
        } else {
            CheckSeverity::Warn
        };
        checks.push(CheckItem {
            name: format!("Tool '{tool}'"),
            severity,
            detail: if ok {
                "available in PATH".to_string()
            } else {
                "not found in PATH".to_string()
            },
        });
    }

    let initramfs_tool = detect_initramfs_tool(sys);
    checks.push(CheckItem {
        name: "Initramfs tool".to_string(),
        severity: if initramfs_tool.is_some() {
            CheckSeverity::Ok
        } else {
            CheckSeverity::Warn
        },
        detail: initramfs_tool
            .as_deref()
            .map(|t| format!("detected '{t}' for reboot persistence"))
            .unwrap_or_else(|| "neither update-initramfs nor mkinitcpio found".to_string()),
    });

    let spi = sys.read_spi_preflight();
    if spi.spi_device_present && spi.acpi_matched && spi.bound_driver.as_deref() == Some("spidev")
    {
        checks.push(CheckItem {
            name: "ELAN7001 SPI device".to_string(),
            severity: CheckSeverity::Ok,
            detail: spi.detail.clone(),
        });
    } else if spi.spi_device_present && spi.acpi_matched {
        checks.push(CheckItem {
            name: "ELAN7001 SPI device".to_string(),
            severity: CheckSeverity::Warn,
            detail: spi.detail.clone(),
        });
    } else {
        compatible = false;
        checks.push(CheckItem {
            name: "ELAN7001 SPI device".to_string(),
            severity: CheckSeverity::Error,
            detail: spi.detail.clone(),
        });
    }

    if spi
        .spidev_bufsiz
        .is_some_and(|b| b >= EFSA80SC_RAW_FRAME_BYTES)
    {
        checks.push(CheckItem {
            name: "SPI buffer size (live)".to_string(),
            severity: CheckSeverity::Ok,
            detail: format!(
                "spidev.bufsiz={} (>= {EFSA80SC_RAW_FRAME_BYTES} required)",
                spi.spidev_bufsiz.unwrap_or(0)
            ),
        });
    } else {
        checks.push(CheckItem {
            name: "SPI buffer size (live)".to_string(),
            severity: CheckSeverity::Warn,
            detail: format!(
                "spidev.bufsiz={:?} (< {EFSA80SC_RAW_FRAME_BYTES}); install/repair configures {MODPROBE_CONF_PATH} (bufsiz={RECOMMENDED_SPI_BUFSIZ}) and reloads spidev when idle",
                spi.spidev_bufsiz
            ),
        });
    }

    let modprobe_path = Path::new(MODPROBE_CONF_PATH);
    let modprobe_conf_exists = sys.path_exists(modprobe_path);
    let modprobe_conf_ok = modprobe_conf_exists
        && sys
            .read_to_string(modprobe_path)
            .is_ok_and(|c| modprobe_conf_has_valid_bufsiz(&c));
    let mut other_spidev_modprobe_confs = Vec::new();
    if let Ok(entries) = sys.list_dir(Path::new(MODPROBE_CONF_DIR)) {
        for p in entries {
            if p != modprobe_path
                && p.extension().and_then(|s| s.to_str()) == Some("conf")
                && sys.read_to_string(&p).is_ok_and(|c| {
                    c.lines().any(|l| {
                        let t = l.split('#').next().unwrap_or("");
                        t.contains("spidev") && t.contains("bufsiz")
                    })
                })
            {
                other_spidev_modprobe_confs.push(p);
            }
        }
    }
    checks.push(CheckItem {
        name: "Persistent spidev modprobe".to_string(),
        severity: if modprobe_conf_ok {
            CheckSeverity::Ok
        } else {
            CheckSeverity::Warn
        },
        detail: if modprobe_conf_ok {
            format!("{MODPROBE_CONF_PATH} configures bufsiz >= {EFSA80SC_RAW_FRAME_BYTES}")
        } else if modprobe_conf_exists {
            format!("{MODPROBE_CONF_PATH} lacks valid spidev bufsiz >= {EFSA80SC_RAW_FRAME_BYTES}")
        } else {
            format!("{MODPROBE_CONF_PATH} not present (needed for reboot persistence)")
        },
    });
    if !other_spidev_modprobe_confs.is_empty() {
        checks.push(CheckItem {
            name: "Other spidev modprobe configs".to_string(),
            severity: CheckSeverity::Warn,
            detail: format!(
                "{} other config(s) reference spidev bufsiz: {}",
                other_spidev_modprobe_confs.len(),
                other_spidev_modprobe_confs
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        });
    }

    let modules_load_ok = sys.path_exists(Path::new(MODULES_LOAD_PATH))
        && sys
            .read_to_string(Path::new(MODULES_LOAD_PATH))
            .is_ok_and(|c| {
                c.lines()
                    .any(|l| l.split('#').next().unwrap_or("").trim() == "spidev")
            });
    checks.push(CheckItem {
        name: "Boot spidev module load".to_string(),
        severity: if modules_load_ok {
            CheckSeverity::Ok
        } else {
            CheckSeverity::Warn
        },
        detail: if modules_load_ok {
            format!("{MODULES_LOAD_PATH} loads spidev at boot")
        } else {
            format!("{MODULES_LOAD_PATH} not present (needed when libfprint is absent)")
        },
    });

    let udev_rule_ok = sys.path_exists(Path::new(UDEV_RULE_PATH))
        && sys
            .read_to_string(Path::new(UDEV_RULE_PATH))
            .is_ok_and(|c| c.contains("ELAN7001") && c.contains("driver_override"));
    checks.push(CheckItem {
        name: "ELAN7001 udev bind rule".to_string(),
        severity: if udev_rule_ok {
            CheckSeverity::Ok
        } else {
            CheckSeverity::Warn
        },
        detail: if udev_rule_ok {
            format!("{UDEV_RULE_PATH} binds spi-ELAN7001:00 to spidev")
        } else {
            format!("{UDEV_RULE_PATH} not present (needed to bind spidev without libfprint)")
        },
    });

    let repo_root = detect_repo_root(sys, explicit_repo_root);
    let built_cli_path = repo_root.as_ref().map(|r| r.join(WORKSPACE_CLI_REL));
    let built_cli_exists = built_cli_path.as_ref().is_some_and(|p| sys.path_exists(p));
    let built_pam_path = repo_root.as_ref().map(|r| r.join(WORKSPACE_PAM_REL));
    let built_pam_exists = built_pam_path.as_ref().is_some_and(|p| sys.path_exists(p));
    let built_pam_symbol_ok = built_pam_path
        .as_ref()
        .is_some_and(|p| verify_pam_symbol(sys, p));
    checks.push(CheckItem {
        name: "Release CLI binary".to_string(),
        severity: if built_cli_exists {
            CheckSeverity::Ok
        } else {
            CheckSeverity::Warn
        },
        detail: match (&built_cli_path, built_cli_exists) {
            (Some(p), true) => p.display().to_string(),
            (Some(p), false) => format!("not built yet ({})", p.display()),
            (None, _) => "repository root not detected; run inside repo or pass --repo".to_string(),
        },
    });
    checks.push(CheckItem {
        name: "Release PAM module".to_string(),
        severity: if built_pam_exists && built_pam_symbol_ok {
            CheckSeverity::Ok
        } else {
            CheckSeverity::Warn
        },
        detail: match (&built_pam_path, built_pam_exists, built_pam_symbol_ok) {
            (Some(p), true, true) => {
                format!("{} (exports {EXPECTED_PAM_SYMBOL})", p.display())
            }
            (Some(p), true, false) => {
                format!("{} missing symbol {EXPECTED_PAM_SYMBOL}", p.display())
            }
            (Some(p), false, _) => format!("not built yet ({})", p.display()),
            (None, _, _) => "repository root not detected; run inside repo or pass --repo".to_string(),
        },
    });

    let cli_installed = sys.path_exists(Path::new(CLI_INSTALL_DEST));
    let pam_installed = sys.path_exists(&pam_dest);
    let available_backups = sys
        .list_dir(Path::new(BACKUP_BASE_DIR))
        .unwrap_or_default()
        .into_iter()
        .filter(|p| sys.path_exists(&p.join("manifest.txt")))
        .collect();

    DoctorReport {
        os_pretty,
        os_id,
        os_version,
        arch,
        repo_root,
        pam_dir,
        pam_dest,
        libpam_found,
        built_cli_path,
        built_cli_exists,
        built_pam_path,
        built_pam_exists,
        built_pam_symbol_ok,
        cli_installed,
        pam_installed,
        spi,
        modprobe_conf_exists,
        modprobe_conf_ok,
        modules_load_ok,
        udev_rule_ok,
        other_spidev_modprobe_confs,
        initramfs_tool,
        available_backups,
        checks,
        compatible,
    }
}

pub fn build_install_plan(
    report: &DoctorReport,
    kind: PlanKind,
    timestamp: u64,
    force_rebuild: bool,
) -> Result<ActionPlan, String> {
    match kind {
        PlanKind::Install | PlanKind::Repair => {
            if !report.compatible {
                let errs: Vec<String> = report
                    .checks
                    .iter()
                    .filter(|c| c.severity == CheckSeverity::Error)
                    .map(|c| format!("{}: {}", c.name, c.detail))
                    .collect();
                return Err(format!(
                    "preflight blocked installation: {}",
                    errs.join("; ")
                ));
            }
            let backup_dir = PathBuf::from(BACKUP_BASE_DIR).join(timestamp.to_string());
            let mut steps = Vec::new();
            let need_build = force_rebuild
                || !report.built_cli_exists
                || !report.built_pam_exists
                || !report.built_pam_symbol_ok;
            if need_build {
                let root_disp = report
                    .repo_root
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .ok_or_else(|| {
                        "cannot build standalone driver: workspace root not found".to_string()
                    })?;
                steps.push(format!(
                    "Run unprivileged `cargo build --release -p elan7001-cli -p elan7001-pam` in {root_disp}"
                ));
            }
            steps.push(format!(
                "Create root-owned backup manifest at {}",
                backup_dir.join("manifest.txt").display()
            ));
            steps.push(format!(
                "Install {} -> {CLI_INSTALL_DEST} (root:root, 0755)",
                report
                    .built_cli_path
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| WORKSPACE_CLI_REL.to_string())
            ));
            steps.push(format!(
                "Install {} -> {} (root:root, 0755)",
                report
                    .built_pam_path
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| WORKSPACE_PAM_REL.to_string()),
                report.pam_dest.display()
            ));
            if !report.modprobe_conf_ok {
                steps.push(format!(
                    "Write {MODPROBE_CONF_PATH} (`options spidev bufsiz={RECOMMENDED_SPI_BUFSIZ}`, root:root 0644)"
                ));
                if let Some(ref tool) = report.initramfs_tool {
                    let args = if tool == "mkinitcpio" { "-P" } else { "-u" };
                    steps.push(format!(
                        "Run `{tool} {args}` so spidev.bufsiz persists across reboots"
                    ));
                }
            }
            if !report.modules_load_ok {
                steps.push(format!(
                    "Write {MODULES_LOAD_PATH} (`spidev`, root:root 0644)"
                ));
            }
            if !report.udev_rule_ok {
                steps.push(format!(
                    "Write {UDEV_RULE_PATH} to bind ELAN7001 to spidev without libfprint (root:root 0644)"
                ));
            }
            if !report
                .spi
                .spidev_bufsiz
                .is_some_and(|b| b >= EFSA80SC_RAW_FRAME_BYTES)
                || report.spi.bound_driver.as_deref() != Some("spidev")
            {
                steps.push(format!(
                    "Load/reload `spidev` safely (only if refcnt == 0) with bufsiz={RECOMMENDED_SPI_BUFSIZ} and reload/trigger udev rules for SPI"
                ));
            }

            Ok(ActionPlan {
                kind,
                summary: if kind == PlanKind::Repair {
                    "Repair/reinstall standalone ELAN7001 Rust driver (no libfprint)".to_string()
                } else {
                    "Install standalone ELAN7001 Rust driver (no libfprint)".to_string()
                },
                backup_dir: Some(backup_dir),
                steps,
                safety_guarantees: default_safety_guarantees(),
            })
        }
        PlanKind::Uninstall => {
            let backup_dir = report.available_backups.last().cloned();
            let steps = vec![
                format!("Remove {CLI_INSTALL_DEST} (if present)"),
                format!("Remove {} (if present)", report.pam_dest.display()),
                format!("Restore or remove {MODPROBE_CONF_PATH}, {MODULES_LOAD_PATH}, and {UDEV_RULE_PATH}"),
                "Reload udev rules (`udevadm control --reload-rules`) and refresh initramfs if modprobe config changed".to_string(),
            ];
            Ok(ActionPlan {
                kind,
                summary: "Uninstall standalone ELAN7001 Rust driver and restore config files"
                    .to_string(),
                backup_dir,
                steps,
                safety_guarantees: default_safety_guarantees(),
            })
        }
        PlanKind::Rollback => {
            let backup_dir = report
                .available_backups
                .last()
                .cloned()
                .ok_or_else(|| format!("no backup manifests found in {BACKUP_BASE_DIR}"))?;
            let steps = vec![
                format!(
                    "Read backup manifest {}",
                    backup_dir.join("manifest.txt").display()
                ),
                format!("Restore or remove {CLI_INSTALL_DEST} and {}", report.pam_dest.display()),
                format!("Restore or remove {MODPROBE_CONF_PATH}, {MODULES_LOAD_PATH}, and {UDEV_RULE_PATH}"),
                "Reload udev rules and refresh initramfs if modprobe config changed".to_string(),
            ];
            Ok(ActionPlan {
                kind,
                summary: format!("Roll back driver state from {}", backup_dir.display()),
                backup_dir: Some(backup_dir),
                steps,
                safety_guarantees: default_safety_guarantees(),
            })
        }
    }
}

fn default_safety_guarantees() -> Vec<String> {
    vec![
        "PAM (/etc/pam.d/*) will NOT be modified; password login stays active.".to_string(),
        "HID reset (/dev/hidraw*) stays permanently disabled; touchpad untouched.".to_string(),
        "Zero libfprint or fprintd dependency is required or installed.".to_string(),
        format!("Existing templates in {TEMPLATE_STORE_DIR} remain untouched."),
    ]
}

/// Builds `elan7001-cli` and `elan7001-pam` in release mode unprivileged if needed.
pub fn ensure_release_artifacts(
    sys: &dyn SystemOps,
    repo_root: &Path,
    force_rebuild: bool,
    log: &mut Vec<String>,
) -> Result<(PathBuf, PathBuf), String> {
    let cli_path = repo_root.join(WORKSPACE_CLI_REL);
    let pam_path = repo_root.join(WORKSPACE_PAM_REL);
    if force_rebuild
        || !sys.path_exists(&cli_path)
        || !sys.path_exists(&pam_path)
        || !verify_pam_symbol(sys, &pam_path)
    {
        log.push(
            "Building standalone driver (`cargo build --release -p elan7001-cli -p elan7001-pam`)..."
                .to_string(),
        );
        let out = sys.run_command_in(
            "cargo",
            &["build", "--release", "-p", "elan7001-cli", "-p", "elan7001-pam"],
            repo_root,
            true,
        )?;
        if !out.success {
            return Err(format!(
                "`cargo build --release -p elan7001-cli -p elan7001-pam` failed with exit code {}",
                out.code
            ));
        }
    }
    if !sys.path_exists(&cli_path) {
        return Err(format!("missing built CLI binary '{}'", cli_path.display()));
    }
    if !verify_pam_symbol(sys, &pam_path) {
        return Err(format!(
            "built PAM artifact '{}' is missing symbol {EXPECTED_PAM_SYMBOL}",
            pam_path.display()
        ));
    }
    log.push(format!("Verified CLI binary: {}", cli_path.display()));
    log.push(format!("Verified PAM module: {}", pam_path.display()));
    Ok((cli_path, pam_path))
}

fn must_priv(sys: &dyn SystemOps, prog: &str, args: &[&str]) -> Result<(), String> {
    let out: CmdOutput = sys.run_privileged(prog, args, true)?;
    if !out.success {
        return Err(format!(
            "privileged command `{prog} {}` failed (exit {})",
            args.join(" "),
            out.code
        ));
    }
    Ok(())
}

fn refresh_initramfs(sys: &dyn SystemOps, log: &mut Vec<String>) -> Result<(), String> {
    match detect_initramfs_tool(sys).as_deref() {
        Some("update-initramfs") => {
            must_priv(sys, "update-initramfs", &["-u"])?;
            log.push("Updated initramfs (`update-initramfs -u`).".to_string());
        }
        Some("mkinitcpio") => {
            must_priv(sys, "mkinitcpio", &["-P"])?;
            log.push("Updated initramfs (`mkinitcpio -P`).".to_string());
        }
        _ => {
            log.push(
                "Warning: neither `update-initramfs` nor `mkinitcpio` found; skipped initramfs refresh."
                    .to_string(),
            );
        }
    }
    Ok(())
}

/// Executes an approved Install or Repair plan.
pub fn execute_install_or_repair(
    sys: &dyn SystemOps,
    report: &DoctorReport,
    plan: &ActionPlan,
    force_rebuild: bool,
    dry_run: bool,
) -> Result<Vec<String>, String> {
    let mut log = Vec::new();
    let (cli_path, pam_path) = if dry_run {
        (
            report
                .built_cli_path
                .clone()
                .unwrap_or_else(|| PathBuf::from(WORKSPACE_CLI_REL)),
            report
                .built_pam_path
                .clone()
                .unwrap_or_else(|| PathBuf::from(WORKSPACE_PAM_REL)),
        )
    } else {
        let root = report
            .repo_root
            .as_deref()
            .ok_or_else(|| "workspace root not found for release build".to_string())?;
        ensure_release_artifacts(sys, root, force_rebuild, &mut log)?
    };

    if dry_run {
        log.push(format!("[dry-run] Would execute: {}", plan.summary));
        for step in &plan.steps {
            log.push(format!("[dry-run] {step}"));
        }
        return Ok(log);
    }

    let backup_dir = plan
        .backup_dir
        .as_ref()
        .ok_or_else(|| "missing backup directory in install plan".to_string())?;
    let backup_dir_s = backup_dir.to_string_lossy().into_owned();
    must_priv(
        sys,
        "install",
        &["-d", "-o", "0", "-g", "0", "-m", "755", BACKUP_BASE_DIR],
    )?;
    must_priv(
        sys,
        "install",
        &["-d", "-o", "0", "-g", "0", "-m", "755", &backup_dir_s],
    )?;

    let had_previous_cli = sys.path_exists(Path::new(CLI_INSTALL_DEST));
    if had_previous_cli {
        let dst = backup_dir.join("elan7001-cli.bak").to_string_lossy().into_owned();
        must_priv(sys, "cp", &["-p", CLI_INSTALL_DEST, &dst])?;
    }
    let had_previous_pam = sys.path_exists(&report.pam_dest);
    if had_previous_pam {
        let pam_src = report.pam_dest.to_string_lossy().into_owned();
        let dst = backup_dir.join("pam_elan7001.so.bak").to_string_lossy().into_owned();
        must_priv(sys, "cp", &["-p", &pam_src, &dst])?;
    }
    let had_previous_modprobe_conf = sys.path_exists(Path::new(MODPROBE_CONF_PATH));
    if had_previous_modprobe_conf {
        let dst = backup_dir.join("elan7001.conf.bak").to_string_lossy().into_owned();
        must_priv(sys, "cp", &["-p", MODPROBE_CONF_PATH, &dst])?;
    }
    let had_previous_modules_load = sys.path_exists(Path::new(MODULES_LOAD_PATH));
    if had_previous_modules_load {
        let dst = backup_dir
            .join("modules-load-elan7001.conf.bak")
            .to_string_lossy()
            .into_owned();
        must_priv(sys, "cp", &["-p", MODULES_LOAD_PATH, &dst])?;
    }
    let had_previous_udev_rule = sys.path_exists(Path::new(UDEV_RULE_PATH));
    if had_previous_udev_rule {
        let dst = backup_dir
            .join("70-elan7001-spidev.rules.bak")
            .to_string_lossy()
            .into_owned();
        must_priv(sys, "cp", &["-p", UDEV_RULE_PATH, &dst])?;
    }

    let manifest = BackupManifest {
        timestamp: backup_dir
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| sys.epoch_secs()),
        action: if plan.kind == PlanKind::Repair {
            "repair".to_string()
        } else {
            "install".to_string()
        },
        cli_dest: CLI_INSTALL_DEST.to_string(),
        pam_dest: report.pam_dest.to_string_lossy().into_owned(),
        had_previous_cli,
        had_previous_pam,
        had_previous_modprobe_conf,
        had_previous_modules_load,
        had_previous_udev_rule,
    };
    sys.write_privileged_file(&backup_dir.join("manifest.txt"), &manifest.serialize(), "644")?;
    log.push(format!(
        "Saved backup manifest: {}",
        backup_dir.join("manifest.txt").display()
    ));

    if !report.modprobe_conf_ok {
        must_priv(
            sys,
            "install",
            &["-d", "-o", "0", "-g", "0", "-m", "755", MODPROBE_CONF_DIR],
        )?;
        sys.write_privileged_file(Path::new(MODPROBE_CONF_PATH), MODPROBE_CONF_CONTENT, "644")?;
        log.push(format!(
            "Wrote persistent SPI buffer config: {MODPROBE_CONF_PATH} (bufsiz={RECOMMENDED_SPI_BUFSIZ})"
        ));
        refresh_initramfs(sys, &mut log)?;
    }

    if !report.modules_load_ok {
        must_priv(
            sys,
            "install",
            &["-d", "-o", "0", "-g", "0", "-m", "755", MODULES_LOAD_DIR],
        )?;
        sys.write_privileged_file(Path::new(MODULES_LOAD_PATH), MODULES_LOAD_CONTENT, "644")?;
        log.push(format!("Wrote boot module config: {MODULES_LOAD_PATH}"));
    }

    if !report.udev_rule_ok {
        must_priv(
            sys,
            "install",
            &["-d", "-o", "0", "-g", "0", "-m", "755", UDEV_RULES_DIR],
        )?;
        sys.write_privileged_file(Path::new(UDEV_RULE_PATH), UDEV_RULE_CONTENT, "644")?;
        log.push(format!("Wrote ELAN7001 udev bind rule: {UDEV_RULE_PATH}"));
    }

    must_priv(
        sys,
        "install",
        &["-d", "-o", "0", "-g", "0", "-m", "755", CLI_INSTALL_DIR],
    )?;
    let cli_str = cli_path.to_string_lossy().into_owned();
    must_priv(
        sys,
        "install",
        &["-o", "0", "-g", "0", "-m", "755", &cli_str, CLI_INSTALL_DEST],
    )?;
    log.push(format!(
        "Installed {} -> {CLI_INSTALL_DEST} (root:root, 0755)",
        cli_path.display()
    ));

    let pam_dir_s = report.pam_dir.to_string_lossy().into_owned();
    must_priv(
        sys,
        "install",
        &["-d", "-o", "0", "-g", "0", "-m", "755", &pam_dir_s],
    )?;
    let pam_src = pam_path.to_string_lossy().into_owned();
    let pam_dst = report.pam_dest.to_string_lossy().into_owned();
    must_priv(
        sys,
        "install",
        &["-o", "0", "-g", "0", "-m", "755", &pam_src, &pam_dst],
    )?;
    log.push(format!(
        "Installed {} -> {} (root:root, 0755)",
        pam_path.display(),
        report.pam_dest.display()
    ));

    let live_bufsiz = sys
        .read_to_string(Path::new(SPIDEV_BUFSIZ_PARAM_PATH))
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok());
    let live_bufsiz_ok = live_bufsiz.is_some_and(|b| b >= EFSA80SC_RAW_FRAME_BYTES);
    let spidev_loaded = live_bufsiz.is_some();

    if !live_bufsiz_ok {
        let refcnt = sys
            .read_to_string(Path::new(SPIDEV_REFCNT_PATH))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        if spidev_loaded && refcnt > 0 {
            log.push(format!(
                "Warning: `spidev` module is still in use (refcnt={refcnt}); skipped runtime unload. Reboot to apply bufsiz={RECOMMENDED_SPI_BUFSIZ}."
            ));
        } else {
            let bufsiz_arg = format!("bufsiz={RECOMMENDED_SPI_BUFSIZ}");
            if spidev_loaded {
                must_priv(sys, "modprobe", &["-r", "spidev"])?;
            }
            must_priv(sys, "modprobe", &["spidev", &bufsiz_arg])?;
            log.push(format!("Loaded `spidev` safely with {bufsiz_arg}."));
        }
    }

    let _ = sys.run_privileged("udevadm", &["control", "--reload-rules"], true);
    let _ = sys.run_privileged(
        "udevadm",
        &["trigger", "--subsystem-match=spi", "--action=change"],
        true,
    );
    let _ = sys.run_privileged("udevadm", &["settle"], true);
    log.push("Reloaded udev rules and triggered SPI device binding.".to_string());

    Ok(log)
}

fn restore_or_remove(
    sys: &dyn SystemOps,
    had_prev: bool,
    backup_file: &Path,
    dest: &Path,
    mode: &str,
    log: &mut Vec<String>,
) -> Result<bool, String> {
    let dest_s = dest.to_string_lossy().into_owned();
    if had_prev && sys.path_exists(backup_file) {
        let src_s = backup_file.to_string_lossy().into_owned();
        must_priv(
            sys,
            "install",
            &["-o", "0", "-g", "0", "-m", mode, &src_s, &dest_s],
        )?;
        log.push(format!("Restored {} from {}", dest.display(), backup_file.display()));
        Ok(true)
    } else if sys.path_exists(dest) {
        must_priv(sys, "rm", &["-f", &dest_s])?;
        log.push(format!("Removed {}", dest.display()));
        Ok(true)
    } else {
        Ok(false)
    }
}

/// Executes an approved Uninstall or Rollback plan.
pub fn execute_uninstall_or_rollback(
    sys: &dyn SystemOps,
    report: &DoctorReport,
    plan: &ActionPlan,
    dry_run: bool,
) -> Result<Vec<String>, String> {
    let mut log = Vec::new();
    if dry_run {
        log.push(format!("[dry-run] Would execute: {}", plan.summary));
        for step in &plan.steps {
            log.push(format!("[dry-run] {step}"));
        }
        return Ok(log);
    }

    let manifest = if let Some(bdir) = &plan.backup_dir {
        let mpath = bdir.join("manifest.txt");
        if sys.path_exists(&mpath) {
            let content = sys.read_to_string(&mpath)?;
            Some((bdir.clone(), BackupManifest::parse(&content)?))
        } else {
            None
        }
    } else {
        None
    };

    if plan.kind == PlanKind::Rollback {
        let (bdir, m) = manifest
            .as_ref()
            .ok_or_else(|| "cannot roll back without a readable backup manifest".to_string())?;
        restore_or_remove(
            sys,
            m.had_previous_cli,
            &bdir.join("elan7001-cli.bak"),
            Path::new(&m.cli_dest),
            "755",
            &mut log,
        )?;
        restore_or_remove(
            sys,
            m.had_previous_pam,
            &bdir.join("pam_elan7001.so.bak"),
            Path::new(&m.pam_dest),
            "755",
            &mut log,
        )?;
    } else {
        let _ = restore_or_remove(sys, false, Path::new(""), Path::new(CLI_INSTALL_DEST), "755", &mut log)?;
        let _ = restore_or_remove(sys, false, Path::new(""), &report.pam_dest, "755", &mut log)?;
    }

    let modprobe_changed = if let Some((bdir, m)) = manifest {
        let changed = restore_or_remove(
            sys,
            m.had_previous_modprobe_conf,
            &bdir.join("elan7001.conf.bak"),
            Path::new(MODPROBE_CONF_PATH),
            "644",
            &mut log,
        )?;
        let _ = restore_or_remove(
            sys,
            m.had_previous_modules_load,
            &bdir.join("modules-load-elan7001.conf.bak"),
            Path::new(MODULES_LOAD_PATH),
            "644",
            &mut log,
        )?;
        let _ = restore_or_remove(
            sys,
            m.had_previous_udev_rule,
            &bdir.join("70-elan7001-spidev.rules.bak"),
            Path::new(UDEV_RULE_PATH),
            "644",
            &mut log,
        )?;
        changed
    } else {
        let changed = restore_or_remove(
            sys,
            false,
            Path::new(""),
            Path::new(MODPROBE_CONF_PATH),
            "644",
            &mut log,
        )?;
        let _ = restore_or_remove(
            sys,
            false,
            Path::new(""),
            Path::new(MODULES_LOAD_PATH),
            "644",
            &mut log,
        )?;
        let _ = restore_or_remove(
            sys,
            false,
            Path::new(""),
            Path::new(UDEV_RULE_PATH),
            "644",
            &mut log,
        )?;
        changed
    };

    if modprobe_changed {
        refresh_initramfs(sys, &mut log)?;
    }
    let _ = sys.run_privileged("udevadm", &["control", "--reload-rules"], true);
    log.push("Reloaded udev rules.".to_string());
    Ok(log)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct MockSystem {
        arch: String,
        files: RefCell<BTreeMap<PathBuf, String>>,
        dirs: RefCell<BTreeMap<PathBuf, Vec<PathBuf>>>,
        spi: SpiPreflight,
        priv_calls: RefCell<Vec<Vec<String>>>,
        has_mkinitcpio: bool,
    }

    impl MockSystem {
        fn healthy_arch_unbound() -> Self {
            let mut files = BTreeMap::new();
            files.insert(
                PathBuf::from("/etc/os-release"),
                "ID=arch\nPRETTY_NAME=\"Arch Linux\"\n".to_string(),
            );
            files.insert(
                PathBuf::from("/usr/lib/libpam.so.0"),
                "PAM_RUNTIME".to_string(),
            );
            files.insert(
                PathBuf::from("/repo/crates/elan7001-cli/Cargo.toml"),
                "[package]\nname = \"elan7001-cli\"\n".to_string(),
            );
            files.insert(
                PathBuf::from("/repo/target/release/elan7001-cli"),
                "ELF_CLI".to_string(),
            );
            files.insert(
                PathBuf::from("/repo/target/release/libpam_elan7001.so"),
                "ELF_PAM".to_string(),
            );
            let mut dirs = BTreeMap::new();
            dirs.insert(PathBuf::from(PAM_DIR_STANDARD), vec![]);
            dirs.insert(PathBuf::from(MODPROBE_CONF_DIR), vec![]);
            dirs.insert(PathBuf::from(MODULES_LOAD_DIR), vec![]);
            dirs.insert(PathBuf::from(UDEV_RULES_DIR), vec![]);
            dirs.insert(PathBuf::from(BACKUP_BASE_DIR), vec![]);
            Self {
                arch: "x86_64".to_string(),
                files: RefCell::new(files),
                dirs: RefCell::new(dirs),
                spi: SpiPreflight {
                    spi_device_present: true,
                    spidev_node: None,
                    spidev_node_exists: false,
                    bound_driver: None,
                    spidev_bufsiz: None,
                    acpi_matched: true,
                    detail: "device=spi-ELAN7001:00 node=<unbound> acpi=ELAN7001".to_string(),
                },
                priv_calls: RefCell::new(Vec::new()),
                has_mkinitcpio: true,
            }
        }
    }

    impl SystemOps for MockSystem {
        fn arch(&self) -> &str {
            &self.arch
        }
        fn is_root(&self) -> bool {
            false
        }
        fn current_dir(&self) -> Option<PathBuf> {
            Some(PathBuf::from("/repo"))
        }
        fn epoch_secs(&self) -> u64 {
            1797210000
        }
        fn path_exists(&self, path: &Path) -> bool {
            self.files.borrow().contains_key(path) || self.dirs.borrow().contains_key(path)
        }
        fn file_len(&self, path: &Path) -> Option<u64> {
            self.files.borrow().get(path).map(|s| s.len() as u64)
        }
        fn read_to_string(&self, path: &Path) -> Result<String, String> {
            self.files
                .borrow()
                .get(path)
                .cloned()
                .ok_or_else(|| format!("missing {}", path.display()))
        }
        fn list_dir(&self, path: &Path) -> Result<Vec<PathBuf>, String> {
            self.dirs
                .borrow()
                .get(path)
                .cloned()
                .ok_or_else(|| format!("missing dir {}", path.display()))
        }
        fn read_spi_preflight(&self) -> SpiPreflight {
            self.spi.clone()
        }
        fn run_command(&self, prog: &str, args: &[&str]) -> Result<CmdOutput, String> {
            let (ok, stdout) = match prog {
                "which" => match args.first().copied().unwrap_or("") {
                    "update-initramfs" => (!self.has_mkinitcpio, "/usr/sbin/update-initramfs\n"),
                    "mkinitcpio" => (self.has_mkinitcpio, "/usr/bin/mkinitcpio\n"),
                    _ => (true, "/usr/bin/ok\n"),
                },
                "nm" => (true, "00000000000145e0 T pam_sm_authenticate\n"),
                _ => (false, ""),
            };
            Ok(CmdOutput {
                success: ok,
                code: if ok { 0 } else { 1 },
                stdout: stdout.to_string(),
                stderr: String::new(),
            })
        }
        fn run_command_in(
            &self,
            _prog: &str,
            _args: &[&str],
            _cwd: &Path,
            _stream_tty: bool,
        ) -> Result<CmdOutput, String> {
            Ok(CmdOutput {
                success: true,
                code: 0,
                stdout: String::new(),
                stderr: String::new(),
            })
        }
        fn run_privileged(
            &self,
            prog: &str,
            args: &[&str],
            _inherit_tty: bool,
        ) -> Result<CmdOutput, String> {
            let mut row = vec![prog.to_string()];
            row.extend(args.iter().map(|s| s.to_string()));
            self.priv_calls.borrow_mut().push(row);

            if prog == "install" && args.len() >= 2 {
                let dst = PathBuf::from(args[args.len() - 1]);
                if args.contains(&"-d") {
                    self.dirs.borrow_mut().entry(dst).or_default();
                } else {
                    self.files.borrow_mut().insert(dst, "INSTALLED".to_string());
                }
            } else if prog == "modprobe" && args.contains(&"bufsiz=32768") {
                self.files
                    .borrow_mut()
                    .insert(PathBuf::from(SPIDEV_BUFSIZ_PARAM_PATH), "32768\n".to_string());
            } else if prog == "rm" && args.len() >= 2 {
                self.files.borrow_mut().remove(Path::new(args[args.len() - 1]));
            }
            Ok(CmdOutput {
                success: true,
                code: 0,
                stdout: String::new(),
                stderr: String::new(),
            })
        }
        fn write_privileged_file(
            &self,
            dest: &Path,
            contents: &str,
            _mode: &str,
        ) -> Result<(), String> {
            self.files
                .borrow_mut()
                .insert(dest.to_path_buf(), contents.to_string());
            if let Some(parent) = dest.parent() {
                self.dirs.borrow_mut().entry(parent.to_path_buf()).or_default();
                if parent.parent() == Some(Path::new(BACKUP_BASE_DIR)) {
                    self.dirs
                        .borrow_mut()
                        .entry(PathBuf::from(BACKUP_BASE_DIR))
                        .or_default()
                        .push(parent.to_path_buf());
                }
            }
            Ok(())
        }
    }

    #[test]
    fn manifest_roundtrip_preserves_standalone_flags() {
        let m = BackupManifest {
            timestamp: 123456,
            action: "install".to_string(),
            cli_dest: CLI_INSTALL_DEST.to_string(),
            pam_dest: "/usr/lib/security/pam_elan7001.so".to_string(),
            had_previous_cli: true,
            had_previous_pam: false,
            had_previous_modprobe_conf: true,
            had_previous_modules_load: false,
            had_previous_udev_rule: false,
        };
        let parsed = BackupManifest::parse(&m.serialize()).unwrap();
        assert_eq!(parsed, m);
    }

    #[test]
    fn arch_unbound_spidev_installs_without_libfprint_and_uninstalls_cleanly() {
        let sys = MockSystem::healthy_arch_unbound();
        let report = run_doctor(&sys, Some(Path::new("/repo")));
        assert!(report.compatible);
        assert_eq!(report.pam_dest, PathBuf::from("/usr/lib/security/pam_elan7001.so"));
        assert_eq!(report.initramfs_tool.as_deref(), Some("mkinitcpio"));

        let plan = build_install_plan(&report, PlanKind::Install, sys.epoch_secs(), false).unwrap();
        assert!(plan.steps.iter().any(|s| s.contains("mkinitcpio -P")));
        assert!(plan.steps.iter().any(|s| s.contains(UDEV_RULE_PATH)));
        assert!(plan.steps.iter().any(|s| s.contains("elan7001-cli")));
        assert!(!plan.steps.iter().any(|s| s.contains("fprintd")));

        let log = execute_install_or_repair(&sys, &report, &plan, false, false).unwrap();
        assert!(log.iter().any(|l| l.contains("mkinitcpio -P")));
        assert!(sys.path_exists(Path::new(CLI_INSTALL_DEST)));
        assert!(sys.path_exists(&report.pam_dest));
        assert!(sys.path_exists(Path::new(MODPROBE_CONF_PATH)));
        assert!(sys.path_exists(Path::new(MODULES_LOAD_PATH)));
        assert!(sys.path_exists(Path::new(UDEV_RULE_PATH)));
        for call in sys.priv_calls.borrow().iter() {
            assert!(!call.iter().any(|a| a.contains("/etc/pam.d")));
        }

        let after = run_doctor(&sys, Some(Path::new("/repo")));
        let uplan = build_install_plan(&after, PlanKind::Uninstall, 0, false).unwrap();
        execute_uninstall_or_rollback(&sys, &after, &uplan, false).unwrap();
        assert!(!sys.path_exists(Path::new(CLI_INSTALL_DEST)));
        assert!(!sys.path_exists(&report.pam_dest));
        assert!(!sys.path_exists(Path::new(MODPROBE_CONF_PATH)));
        assert!(!sys.path_exists(Path::new(MODULES_LOAD_PATH)));
        assert!(!sys.path_exists(Path::new(UDEV_RULE_PATH)));
    }
}
