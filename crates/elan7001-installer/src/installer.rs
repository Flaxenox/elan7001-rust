//! Core preflight, conflict detection, backup, install, repair, uninstall, and
//! rollback logic for the native `ELAN7001` `libfprint-2` TOD driver.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use elan7001_protocol::efsa80sc::EFSA80SC_RAW_FRAME_BYTES;

use crate::system::{CmdOutput, SpiPreflight, SystemOps};

pub const TOD_PLUGIN_DIR: &str = "/usr/lib/x86_64-linux-gnu/libfprint-2/tod-1";
pub const TOD_PLUGIN_FILENAME: &str = "libfprint-2-tod-elan7001.so";
pub const TOD_PLUGIN_DEST: &str =
    "/usr/lib/x86_64-linux-gnu/libfprint-2/tod-1/libfprint-2-tod-elan7001.so";
pub const FPRINTD_CONF_PATH: &str = "/etc/fprintd.conf";
pub const MODPROBE_CONF_DIR: &str = "/etc/modprobe.d";
pub const MODPROBE_CONF_PATH: &str = "/etc/modprobe.d/elan7001.conf";
pub const RECOMMENDED_SPI_BUFSIZ: usize = 32768;
pub const MODPROBE_CONF_CONTENT: &str = "# Managed by elan7001-installer: ELAN7001 80x80 SPI readout requires >= 16640 bytes\noptions spidev bufsiz=32768\n";
pub const SPIDEV_BUFSIZ_PARAM_PATH: &str = "/sys/module/spidev/parameters/bufsiz";
pub const SPIDEV_REFCNT_PATH: &str = "/sys/module/spidev/refcnt";
pub const BACKUP_BASE_DIR: &str = "/var/lib/elan7001-installer/backups";
pub const WORKSPACE_SO_REL: &str = "target/release/libfprint_2_tod_elan7001.so";
pub const EXPECTED_DRIVER_SYMBOL: &str = "fpi_tod_shared_driver_get_type";
pub const EXPECTED_FPRINTD_DEVICE_NAME: &str = "ELAN7001 Rust Fingerprint Driver (TOD)";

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
pub struct PackageStatus {
    pub name: String,
    pub installed: bool,
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FprintdDiscovery {
    pub service_active: bool,
    pub device_name: Option<String>,
    pub scan_type: Option<String>,
    pub enroll_stages: Option<String>,
    pub fprintd_list_ok: bool,
    pub fprintd_list_output: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorReport {
    pub os_pretty: String,
    pub os_id: String,
    pub os_version: String,
    pub arch: String,
    pub repo_root: Option<PathBuf>,
    pub built_so_path: Option<PathBuf>,
    pub built_so_exists: bool,
    pub built_so_symbol_ok: bool,
    pub packages: Vec<PackageStatus>,
    pub spi: SpiPreflight,
    pub modprobe_conf_exists: bool,
    pub modprobe_conf_ok: bool,
    pub other_spidev_modprobe_confs: Vec<PathBuf>,
    pub tod_dir_exists: bool,
    pub driver_installed: bool,
    pub conflicting_elan_plugins: Vec<PathBuf>,
    pub fprintd: FprintdDiscovery,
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
    pub installed_dest: String,
    pub had_previous_dest: bool,
    pub had_fprintd_conf: bool,
    pub had_previous_modprobe_conf: bool,
    pub conflict_filenames: Vec<String>,
}

impl BackupManifest {
    pub fn serialize(&self) -> String {
        format!(
            "timestamp={}\naction={}\ninstalled_dest={}\nhad_previous_dest={}\nhad_fprintd_conf={}\nhad_previous_modprobe_conf={}\nconflict_filenames={}\npam_modified=false\nhid_reset=false\n",
            self.timestamp,
            self.action,
            self.installed_dest,
            self.had_previous_dest,
            self.had_fprintd_conf,
            self.had_previous_modprobe_conf,
            self.conflict_filenames.join(",")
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
        let installed_dest = map
            .get("installed_dest")
            .copied()
            .unwrap_or(TOD_PLUGIN_DEST)
            .to_string();
        let had_previous_dest = map.get("had_previous_dest").copied() == Some("true");
        let had_fprintd_conf = map.get("had_fprintd_conf").copied() == Some("true");
        let had_previous_modprobe_conf =
            map.get("had_previous_modprobe_conf").copied() == Some("true");
        let conflict_filenames = map
            .get("conflict_filenames")
            .copied()
            .unwrap_or("")
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect();
        Ok(Self {
            timestamp,
            action,
            installed_dest,
            had_previous_dest,
            had_fprintd_conf,
            had_previous_modprobe_conf,
            conflict_filenames,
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

/// Locates the workspace root containing `crates/elan7001-tod/Cargo.toml`.
pub fn detect_repo_root(sys: &dyn SystemOps, explicit_root: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = explicit_root {
        if sys.path_exists(&p.join("crates/elan7001-tod/Cargo.toml")) {
            return Some(p.to_path_buf());
        }
        return None;
    }

    if let Some(cwd) = sys.current_dir() {
        for ancestor in cwd.ancestors() {
            if sys.path_exists(&ancestor.join("crates/elan7001-tod/Cargo.toml")) {
                return Some(ancestor.to_path_buf());
            }
        }
    }

    let compile_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .to_path_buf();
    if sys.path_exists(&compile_root.join("crates/elan7001-tod/Cargo.toml")) {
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

fn query_package(sys: &dyn SystemOps, pkg: &str) -> PackageStatus {
    let Ok(out) = sys.run_command("dpkg-query", &["-W", "-f=${Status}\t${Version}", pkg]) else {
        return PackageStatus {
            name: pkg.to_string(),
            installed: false,
            version: None,
        };
    };
    if !out.success {
        return PackageStatus {
            name: pkg.to_string(),
            installed: false,
            version: None,
        };
    }
    let parts: Vec<&str> = out.stdout.trim().split('\t').collect();
    let installed = parts
        .first()
        .is_some_and(|s| s.contains("install ok installed"));
    let version = parts
        .get(1)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    PackageStatus {
        name: pkg.to_string(),
        installed,
        version,
    }
}

fn verify_so_symbol(sys: &dyn SystemOps, so_path: &Path) -> bool {
    if !sys.path_exists(so_path) {
        return false;
    }
    let path_str = so_path.to_string_lossy();
    match sys.run_command("nm", &["-D", "--defined-only", &path_str]) {
        Ok(out) if out.success => out.stdout.contains(EXPECTED_DRIVER_SYMBOL),
        // If `nm` is not installed, fall back to verifying non-empty binary exists.
        _ => sys.file_len(so_path).is_some_and(|n| n > 4096),
    }
}

fn parse_busctl_string(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("s ") {
        Some(rest.trim_matches('"').to_string())
    } else if !trimmed.is_empty() {
        Some(trimmed.to_string())
    } else {
        None
    }
}

pub fn inspect_fprintd_discovery(sys: &dyn SystemOps) -> FprintdDiscovery {
    let service_active = sys
        .run_command("systemctl", &["is-active", "--quiet", "fprintd"])
        .is_ok_and(|o| o.success);

    let user = sys.current_user().unwrap_or_else(|| "root".to_string());
    let fprintd_list = sys.run_command("fprintd-list", &[&user]);
    let (fprintd_list_ok, fprintd_list_output) = match fprintd_list {
        Ok(out) => (
            out.success,
            format!("{}{}", out.stdout.trim(), {
                if out.stderr.trim().is_empty() {
                    String::new()
                } else {
                    format!(" ({})", out.stderr.trim())
                }
            }),
        ),
        Err(e) => (false, e),
    };

    let dev_path = "/net/reactivated/Fprint/Device/0";
    let iface = "net.reactivated.Fprint.Device";
    let device_name = sys
        .run_command(
            "busctl",
            &[
                "--system",
                "get-property",
                "net.reactivated.Fprint",
                dev_path,
                iface,
                "name",
            ],
        )
        .ok()
        .filter(|o| o.success)
        .and_then(|o| parse_busctl_string(&o.stdout));

    let scan_type = sys
        .run_command(
            "busctl",
            &[
                "--system",
                "get-property",
                "net.reactivated.Fprint",
                dev_path,
                iface,
                "scan-type",
            ],
        )
        .ok()
        .filter(|o| o.success)
        .and_then(|o| parse_busctl_string(&o.stdout));

    let enroll_stages = sys
        .run_command(
            "busctl",
            &[
                "--system",
                "get-property",
                "net.reactivated.Fprint",
                dev_path,
                iface,
                "num-enroll-stages",
            ],
        )
        .ok()
        .filter(|o| o.success)
        .map(|o| o.stdout.trim().to_string())
        .filter(|s| !s.is_empty());

    FprintdDiscovery {
        service_active,
        device_name,
        scan_type,
        enroll_stages,
        fprintd_list_ok,
        fprintd_list_output,
    }
}

/// Runs all read-only compatibility, dependency, hardware, and conflict checks.
pub fn run_doctor(sys: &dyn SystemOps, explicit_repo_root: Option<&Path>) -> DoctorReport {
    let mut checks = Vec::new();
    let mut compatible = true;

    let arch = sys.arch().to_string();
    if arch == "x86_64" {
        checks.push(CheckItem {
            name: "Architecture".to_string(),
            severity: CheckSeverity::Ok,
            detail: "x86_64 matches multiarch TOD plugin directory".to_string(),
        });
    } else {
        compatible = false;
        checks.push(CheckItem {
            name: "Architecture".to_string(),
            severity: CheckSeverity::Error,
            detail: format!("unsupported architecture '{arch}'; TOD offsets target x86_64"),
        });
    }

    let os_raw = sys
        .read_to_string(Path::new("/etc/os-release"))
        .unwrap_or_default();
    let (os_id, os_version, os_pretty) = parse_os_release(&os_raw);
    if os_id == "ubuntu" {
        checks.push(CheckItem {
            name: "Ubuntu OS".to_string(),
            severity: CheckSeverity::Ok,
            detail: if os_pretty.is_empty() {
                format!("Ubuntu {os_version}")
            } else {
                os_pretty.clone()
            },
        });
    } else {
        checks.push(CheckItem {
            name: "Ubuntu OS".to_string(),
            severity: CheckSeverity::Warn,
            detail: format!("detected '{os_id}' '{os_version}'; verified on Ubuntu"),
        });
    }

    let required_pkgs = ["libfprint-2-2", "libfprint-2-tod1", "fprintd"];
    let mut packages = Vec::new();
    for pkg in required_pkgs {
        let st = query_package(sys, pkg);
        if st.installed {
            checks.push(CheckItem {
                name: format!("Package {pkg}"),
                severity: CheckSeverity::Ok,
                detail: st
                    .version
                    .clone()
                    .unwrap_or_else(|| "installed".to_string()),
            });
        } else {
            compatible = false;
            checks.push(CheckItem {
                name: format!("Package {pkg}"),
                severity: CheckSeverity::Error,
                detail: "missing required system package".to_string(),
            });
        }
        packages.push(st);
    }
    let pam_pkg = query_package(sys, "libpam-fprintd");
    checks.push(CheckItem {
        name: "Package libpam-fprintd (optional)".to_string(),
        severity: if pam_pkg.installed {
            CheckSeverity::Ok
        } else {
            CheckSeverity::Warn
        },
        detail: if pam_pkg.installed {
            format!(
                "{} (installer never modifies /etc/pam.d)",
                pam_pkg.version.as_deref().unwrap_or("installed")
            )
        } else {
            "not installed (PAM stays password-only until user runs pam-auth-update)".to_string()
        },
    });
    packages.push(pam_pkg);

    for tool in [
        "systemctl",
        "busctl",
        "fprintd-list",
        "fprintd-enroll",
        "install",
        "cargo",
    ] {
        let ok = sys
            .run_command("which", &[tool])
            .is_ok_and(|o| o.success && !o.stdout.trim().is_empty());
        let severity = if ok {
            CheckSeverity::Ok
        } else if tool == "cargo" {
            CheckSeverity::Warn
        } else {
            if matches!(tool, "systemctl" | "install" | "fprintd-list") {
                compatible = false;
                CheckSeverity::Error
            } else {
                CheckSeverity::Warn
            }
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

    let spi = sys.read_spi_preflight();
    if spi.spidev_node_exists && spi.acpi_matched && spi.bound_driver.as_deref() == Some("spidev") {
        checks.push(CheckItem {
            name: "ELAN7001 SPI device".to_string(),
            severity: CheckSeverity::Ok,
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

    let tod_dir = Path::new(TOD_PLUGIN_DIR);
    let tod_dir_exists = sys.path_exists(tod_dir);
    let mut conflicting_elan_plugins = Vec::new();
    let driver_installed = sys.path_exists(Path::new(TOD_PLUGIN_DEST));
    if let Ok(entries) = sys.list_dir(tod_dir) {
        for p in entries {
            let name = p
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            if name.ends_with(".so") && name != TOD_PLUGIN_FILENAME && name.contains("elan") {
                conflicting_elan_plugins.push(p);
            }
        }
    }
    if conflicting_elan_plugins.is_empty() {
        checks.push(CheckItem {
            name: "TOD plugin directory".to_string(),
            severity: CheckSeverity::Ok,
            detail: if driver_installed {
                format!("installed at {TOD_PLUGIN_DEST} (shadows built-in elanspi)")
            } else {
                "clean (no conflicting ELAN TOD plugins; built-in elanspi active until install)"
                    .to_string()
            },
        });
    } else {
        checks.push(CheckItem {
            name: "Conflicting TOD plugins".to_string(),
            severity: CheckSeverity::Warn,
            detail: format!(
                "{} conflicting ELAN .so plugin(s) will be backed up and moved before install",
                conflicting_elan_plugins.len()
            ),
        });
    }

    let repo_root = detect_repo_root(sys, explicit_repo_root);
    let built_so_path = repo_root.as_ref().map(|r| r.join(WORKSPACE_SO_REL));
    let built_so_exists = built_so_path.as_ref().is_some_and(|p| sys.path_exists(p));
    let built_so_symbol_ok = built_so_path
        .as_ref()
        .is_some_and(|p| verify_so_symbol(sys, p));
    checks.push(CheckItem {
        name: "Release TOD shared library".to_string(),
        severity: if built_so_exists && built_so_symbol_ok {
            CheckSeverity::Ok
        } else {
            CheckSeverity::Warn
        },
        detail: match (&built_so_path, built_so_exists, built_so_symbol_ok) {
            (Some(p), true, true) => {
                format!("{} (exports {EXPECTED_DRIVER_SYMBOL})", p.display())
            }
            (Some(p), true, false) => {
                format!(
                    "{} missing symbol {EXPECTED_DRIVER_SYMBOL}; rebuild needed",
                    p.display()
                )
            }
            (Some(p), false, _) => format!(
                "not built yet ({}); installer can run cargo build --release",
                p.display()
            ),
            (None, _, _) => {
                "repository root not detected; run inside elan7001-rust or pass --so".to_string()
            }
        },
    });

    let fprintd = inspect_fprintd_discovery(sys);
    checks.push(CheckItem {
        name: "fprintd discovery".to_string(),
        severity: if fprintd.device_name.as_deref() == Some(EXPECTED_FPRINTD_DEVICE_NAME) {
            CheckSeverity::Ok
        } else {
            CheckSeverity::Warn
        },
        detail: format!(
            "active={} device={:?} scan_type={:?} stages={:?}",
            fprintd.service_active, fprintd.device_name, fprintd.scan_type, fprintd.enroll_stages
        ),
    });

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
        built_so_path,
        built_so_exists,
        built_so_symbol_ok,
        packages,
        spi,
        modprobe_conf_exists,
        modprobe_conf_ok,
        other_spidev_modprobe_confs,
        tod_dir_exists,
        driver_installed,
        conflicting_elan_plugins,
        fprintd,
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
            if !report.built_so_exists || !report.built_so_symbol_ok || force_rebuild {
                let root_disp = report
                    .repo_root
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .ok_or_else(|| {
                        "cannot build TOD driver: workspace root not found".to_string()
                    })?;
                steps.push(format!(
                    "Run unprivileged `cargo build --release -p elan7001-tod` in {root_disp}"
                ));
            }
            steps.push(format!(
                "Create root-owned backup manifest at {}",
                backup_dir.join("manifest.txt").display()
            ));
            if report.driver_installed {
                steps.push(format!(
                    "Back up existing {TOD_PLUGIN_DEST} to {}",
                    backup_dir.join("previous_plugin.so").display()
                ));
            }
            for c in &report.conflicting_elan_plugins {
                let fname = c
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("conflict.so");
                steps.push(format!(
                    "Back up and remove conflicting ELAN TOD plugin {} -> {}",
                    c.display(),
                    backup_dir.join("conflicts").join(fname).display()
                ));
            }
            steps.push(format!(
                "Install {} -> {TOD_PLUGIN_DEST} (owner root:root, mode 0644; directory mode 0755)",
                report
                    .built_so_path
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| WORKSPACE_SO_REL.to_string())
            ));
            if !report.modprobe_conf_ok {
                if report.modprobe_conf_exists {
                    steps.push(format!(
                        "Back up existing {MODPROBE_CONF_PATH} to {}",
                        backup_dir.join("elan7001.conf.bak").display()
                    ));
                }
                steps.push(format!(
                    "Write {MODPROBE_CONF_PATH} (`options spidev bufsiz={RECOMMENDED_SPI_BUFSIZ}`, root:root 0644)"
                ));
                steps.push(
                    "Run `update-initramfs -u` so spidev.bufsiz persists across reboots"
                        .to_string(),
                );
            }
            if !report
                .spi
                .spidev_bufsiz
                .is_some_and(|b| b >= EFSA80SC_RAW_FRAME_BYTES)
            {
                steps.push(format!(
                    "Stop `fprintd`, reload `spidev` safely (only if refcnt == 0) with bufsiz={RECOMMENDED_SPI_BUFSIZ}, and run `udevadm trigger --subsystem-match=spi --action=change`"
                ));
            }
            steps.push(
                "Shadow built-in libfprint `elanspi` automatically via TOD ACPI ELAN7001 match"
                    .to_string(),
            );
            steps.push("Run `systemctl restart fprintd`".to_string());
            steps.push(
                "Verify `fprintd` / `busctl` reports ELAN7001 Rust Fingerprint Driver (TOD)"
                    .to_string(),
            );

            Ok(ActionPlan {
                kind,
                summary: if kind == PlanKind::Repair {
                    "Repair/reinstall native ELAN7001 libfprint TOD driver".to_string()
                } else {
                    "Install native ELAN7001 libfprint TOD driver".to_string()
                },
                backup_dir: Some(backup_dir),
                steps,
                safety_guarantees: default_safety_guarantees(),
            })
        }
        PlanKind::Uninstall => {
            let backup_dir = report.available_backups.last().cloned();
            let mut steps = Vec::new();
            if let Some(b) = &backup_dir {
                steps.push(format!(
                    "Inspect latest backup manifest at {} to restore any displaced ELAN TOD plugins",
                    b.join("manifest.txt").display()
                ));
            }
            steps.push(format!("Remove {TOD_PLUGIN_DEST} (if present)"));
            steps.push(format!(
                "Restore or remove {MODPROBE_CONF_PATH} per backup manifest and run `update-initramfs -u` if changed"
            ));
            steps.push(
                "Run `systemctl restart fprintd` to restore built-in `elanspi` driver".to_string(),
            );
            steps.push("Verify `fprintd` / `busctl` cleanly reloads".to_string());
            Ok(ActionPlan {
                kind,
                summary: "Uninstall ELAN7001 TOD driver and restore previous driver state"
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
                format!("Restore prior plugin or remove {TOD_PLUGIN_DEST}"),
                format!("Restore or remove {MODPROBE_CONF_PATH} per backup manifest"),
                format!(
                    "Restore any conflicting plugins backed up in {}",
                    backup_dir.join("conflicts").display()
                ),
                "Run `update-initramfs -u` (if modprobe config changed), restart `fprintd`, and verify discovery".to_string(),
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
        "HID reset (/dev/hidraw5) stays permanently disabled; touchpad untouched.".to_string(),
        "Existing /var/lib/fprint templates remain under fprintd ownership.".to_string(),
    ]
}

/// Builds `elan7001-tod` in release mode unprivileged if needed and checks exported TOD symbol.
pub fn ensure_release_so(
    sys: &dyn SystemOps,
    repo_root: &Path,
    force_rebuild: bool,
    log: &mut Vec<String>,
) -> Result<PathBuf, String> {
    let so_path = repo_root.join(WORKSPACE_SO_REL);
    if force_rebuild || !sys.path_exists(&so_path) || !verify_so_symbol(sys, &so_path) {
        log.push(
            "Building `elan7001-tod` in release mode (`cargo build --release -p elan7001-tod`)..."
                .to_string(),
        );
        let out = sys.run_command_in(
            "cargo",
            &["build", "--release", "-p", "elan7001-tod"],
            repo_root,
            true,
        )?;
        if !out.success {
            return Err(format!(
                "`cargo build --release -p elan7001-tod` failed with exit code {}",
                out.code
            ));
        }
    }
    if !verify_so_symbol(sys, &so_path) {
        return Err(format!(
            "built artifact '{}' is missing symbol {EXPECTED_DRIVER_SYMBOL}",
            so_path.display()
        ));
    }
    log.push(format!(
        "Verified release driver artifact: {}",
        so_path.display()
    ));
    Ok(so_path)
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

/// Executes an approved Install or Repair plan.
pub fn execute_install_or_repair(
    sys: &dyn SystemOps,
    report: &DoctorReport,
    plan: &ActionPlan,
    explicit_so: Option<&Path>,
    force_rebuild: bool,
    dry_run: bool,
) -> Result<Vec<String>, String> {
    let mut log = Vec::new();
    let so_path = if let Some(p) = explicit_so {
        if !verify_so_symbol(sys, p) {
            return Err(format!(
                "explicit driver '{}' missing or lacks {EXPECTED_DRIVER_SYMBOL}",
                p.display()
            ));
        }
        p.to_path_buf()
    } else if dry_run {
        report
            .built_so_path
            .clone()
            .unwrap_or_else(|| PathBuf::from(WORKSPACE_SO_REL))
    } else {
        let root = report
            .repo_root
            .as_deref()
            .ok_or_else(|| "workspace root not found for release build".to_string())?;
        ensure_release_so(sys, root, force_rebuild, &mut log)?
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
    let conflicts_dir = backup_dir.join("conflicts");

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

    let mut backed_up_conflicts = Vec::new();
    if !report.conflicting_elan_plugins.is_empty() {
        let cdir_s = conflicts_dir.to_string_lossy().into_owned();
        must_priv(
            sys,
            "install",
            &["-d", "-o", "0", "-g", "0", "-m", "755", &cdir_s],
        )?;
        for c in &report.conflicting_elan_plugins {
            if let Some(fname) = c.file_name().and_then(|s| s.to_str()) {
                let c_src = c.to_string_lossy().into_owned();
                let c_dst = conflicts_dir.join(fname).to_string_lossy().into_owned();
                must_priv(sys, "cp", &["-p", &c_src, &c_dst])?;
                must_priv(sys, "rm", &["-f", &c_src])?;
                backed_up_conflicts.push(fname.to_string());
                log.push(format!(
                    "Moved conflicting plugin {} -> {}",
                    c.display(),
                    c_dst
                ));
            }
        }
    }

    let had_previous_dest = sys.path_exists(Path::new(TOD_PLUGIN_DEST));
    if had_previous_dest {
        let prev_dst = backup_dir
            .join("previous_plugin.so")
            .to_string_lossy()
            .into_owned();
        must_priv(sys, "cp", &["-p", TOD_PLUGIN_DEST, &prev_dst])?;
        log.push(format!("Backed up previous driver -> {prev_dst}"));
    }

    let had_fprintd_conf = sys.path_exists(Path::new(FPRINTD_CONF_PATH));
    if had_fprintd_conf {
        let conf_dst = backup_dir
            .join("fprintd.conf.bak")
            .to_string_lossy()
            .into_owned();
        must_priv(sys, "cp", &["-p", FPRINTD_CONF_PATH, &conf_dst])?;
    }

    let had_previous_modprobe_conf = sys.path_exists(Path::new(MODPROBE_CONF_PATH));
    if had_previous_modprobe_conf {
        let mp_dst = backup_dir
            .join("elan7001.conf.bak")
            .to_string_lossy()
            .into_owned();
        must_priv(sys, "cp", &["-p", MODPROBE_CONF_PATH, &mp_dst])?;
        log.push(format!("Backed up {MODPROBE_CONF_PATH} -> {mp_dst}"));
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
        installed_dest: TOD_PLUGIN_DEST.to_string(),
        had_previous_dest,
        had_fprintd_conf,
        had_previous_modprobe_conf,
        conflict_filenames: backed_up_conflicts,
    };
    sys.write_privileged_file(
        &backup_dir.join("manifest.txt"),
        &manifest.serialize(),
        "644",
    )?;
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
        if sys
            .run_command("which", &["update-initramfs"])
            .is_ok_and(|o| o.success && !o.stdout.trim().is_empty())
        {
            must_priv(sys, "update-initramfs", &["-u"])?;
            log.push("Updated initramfs (`update-initramfs -u`).".to_string());
        } else {
            log.push(
                "Warning: `update-initramfs` not found; skipped initramfs refresh.".to_string(),
            );
        }
    }

    must_priv(
        sys,
        "install",
        &["-d", "-o", "0", "-g", "0", "-m", "755", TOD_PLUGIN_DIR],
    )?;
    let so_str = so_path.to_string_lossy().into_owned();
    must_priv(
        sys,
        "install",
        &["-o", "0", "-g", "0", "-m", "644", &so_str, TOD_PLUGIN_DEST],
    )?;
    log.push(format!(
        "Installed {} -> {TOD_PLUGIN_DEST} (root:root, 0644)",
        so_path.display()
    ));

    let live_bufsiz_ok = sys
        .read_to_string(Path::new(SPIDEV_BUFSIZ_PARAM_PATH))
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .or(report.spi.spidev_bufsiz)
        .is_some_and(|b| b >= EFSA80SC_RAW_FRAME_BYTES);
    if !live_bufsiz_ok {
        let _ = sys.run_privileged("systemctl", &["stop", "fprintd"], true);
        let refcnt = sys
            .read_to_string(Path::new(SPIDEV_REFCNT_PATH))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        if refcnt > 0 {
            log.push(format!(
                "Warning: `spidev` module is still in use (refcnt={refcnt}); skipped runtime unload. Reboot to apply bufsiz={RECOMMENDED_SPI_BUFSIZ}."
            ));
        } else {
            let bufsiz_arg = format!("bufsiz={RECOMMENDED_SPI_BUFSIZ}");
            must_priv(sys, "modprobe", &["-r", "spidev"])?;
            must_priv(sys, "modprobe", &["spidev", &bufsiz_arg])?;
            let _ = sys.run_privileged(
                "udevadm",
                &["trigger", "--subsystem-match=spi", "--action=change"],
                true,
            );
            let _ = sys.run_privileged("udevadm", &["settle"], true);
            log.push(format!(
                "Reloaded `spidev` safely with {bufsiz_arg} and re-triggered SPI udev binding."
            ));
        }
    }

    must_priv(sys, "systemctl", &["restart", "fprintd"])?;
    log.push("Restarted systemd service `fprintd`.".to_string());

    let discovery = inspect_fprintd_discovery(sys);
    if discovery.device_name.as_deref() == Some(EXPECTED_FPRINTD_DEVICE_NAME) {
        log.push(format!(
            "Verified fprintd device discovery: {:?} (scan_type={:?}, stages={:?})",
            discovery.device_name, discovery.scan_type, discovery.enroll_stages
        ));
    } else {
        log.push(format!(
            "Warning: fprintd restarted, observed device={:?}; check `journalctl -u fprintd -n 30`.",
            discovery.device_name
        ));
    }

    Ok(log)
}

/// Executes an approved Uninstall or Rollback plan.
pub fn execute_uninstall_or_rollback(
    sys: &dyn SystemOps,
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
        if m.had_previous_dest && sys.path_exists(&bdir.join("previous_plugin.so")) {
            let prev = bdir
                .join("previous_plugin.so")
                .to_string_lossy()
                .into_owned();
            must_priv(
                sys,
                "install",
                &["-o", "0", "-g", "0", "-m", "644", &prev, TOD_PLUGIN_DEST],
            )?;
            log.push(format!("Restored previous plugin from {prev}"));
        } else {
            must_priv(sys, "rm", &["-f", TOD_PLUGIN_DEST])?;
            log.push(format!("Removed {TOD_PLUGIN_DEST}"));
        }
    } else {
        must_priv(sys, "rm", &["-f", TOD_PLUGIN_DEST])?;
        log.push(format!("Removed {TOD_PLUGIN_DEST}"));
    }

    let mut modprobe_changed = false;
    if let Some((bdir, m)) = manifest {
        for fname in &m.conflict_filenames {
            let src = bdir.join("conflicts").join(fname);
            if sys.path_exists(&src) {
                let dst = Path::new(TOD_PLUGIN_DIR).join(fname);
                let src_s = src.to_string_lossy().into_owned();
                let dst_s = dst.to_string_lossy().into_owned();
                must_priv(
                    sys,
                    "install",
                    &["-o", "0", "-g", "0", "-m", "644", &src_s, &dst_s],
                )?;
                log.push(format!("Restored backed-up plugin -> {dst_s}"));
            }
        }
        let bak_mp = bdir.join("elan7001.conf.bak");
        if m.had_previous_modprobe_conf && sys.path_exists(&bak_mp) {
            let src_s = bak_mp.to_string_lossy().into_owned();
            must_priv(
                sys,
                "install",
                &[
                    "-o",
                    "0",
                    "-g",
                    "0",
                    "-m",
                    "644",
                    &src_s,
                    MODPROBE_CONF_PATH,
                ],
            )?;
            log.push(format!(
                "Restored previous {MODPROBE_CONF_PATH} from {src_s}"
            ));
            modprobe_changed = true;
        } else if sys.path_exists(Path::new(MODPROBE_CONF_PATH)) {
            must_priv(sys, "rm", &["-f", MODPROBE_CONF_PATH])?;
            log.push(format!("Removed {MODPROBE_CONF_PATH}"));
            modprobe_changed = true;
        }
    } else if sys.path_exists(Path::new(MODPROBE_CONF_PATH)) {
        must_priv(sys, "rm", &["-f", MODPROBE_CONF_PATH])?;
        log.push(format!("Removed {MODPROBE_CONF_PATH}"));
        modprobe_changed = true;
    }

    if modprobe_changed
        && sys
            .run_command("which", &["update-initramfs"])
            .is_ok_and(|o| o.success && !o.stdout.trim().is_empty())
    {
        must_priv(sys, "update-initramfs", &["-u"])?;
        log.push("Updated initramfs (`update-initramfs -u`).".to_string());
    }

    must_priv(sys, "systemctl", &["restart", "fprintd"])?;
    log.push("Restarted systemd service `fprintd`.".to_string());

    let discovery = inspect_fprintd_discovery(sys);
    log.push(format!(
        "Post-restore fprintd state: active={} device={:?}",
        discovery.service_active, discovery.device_name
    ));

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
        tod_installed_after_restart: RefCell<bool>,
    }

    impl MockSystem {
        fn healthy_ubuntu() -> Self {
            let mut files = BTreeMap::new();
            files.insert(
                PathBuf::from("/etc/os-release"),
                "ID=ubuntu\nVERSION_ID=\"26.04\"\nPRETTY_NAME=\"Ubuntu 26.04\"\n".to_string(),
            );
            files.insert(
                PathBuf::from("/repo/crates/elan7001-tod/Cargo.toml"),
                "[package]\nname = \"elan7001-tod\"\n".to_string(),
            );
            files.insert(
                PathBuf::from("/repo/target/release/libfprint_2_tod_elan7001.so"),
                "ELF_MOCK".to_string(),
            );
            let mut dirs = BTreeMap::new();
            dirs.insert(PathBuf::from(TOD_PLUGIN_DIR), vec![]);
            dirs.insert(PathBuf::from(MODPROBE_CONF_DIR), vec![]);
            dirs.insert(PathBuf::from(BACKUP_BASE_DIR), vec![]);
            files.insert(
                PathBuf::from(SPIDEV_BUFSIZ_PARAM_PATH),
                "32768\n".to_string(),
            );
            files.insert(PathBuf::from(SPIDEV_REFCNT_PATH), "0\n".to_string());
            Self {
                arch: "x86_64".to_string(),
                files: RefCell::new(files),
                dirs: RefCell::new(dirs),
                spi: SpiPreflight {
                    spidev_node_exists: true,
                    bound_driver: Some("spidev".to_string()),
                    spidev_bufsiz: Some(32768),
                    acpi_matched: true,
                    detail: "device=spi-ELAN7001:00 driver=spidev bufsiz=32768".to_string(),
                },
                priv_calls: RefCell::new(Vec::new()),
                tod_installed_after_restart: RefCell::new(false),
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
        fn current_user(&self) -> Option<String> {
            Some("flaxenox".to_string())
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
            let stdout = match prog {
                "dpkg-query" => match args.last().copied().unwrap_or("") {
                    "libfprint-2-2" => "install ok installed\t1:1.95.2+tod1-1ubuntu2\n",
                    "libfprint-2-tod1" => "install ok installed\t1:1.95.2+tod1-1ubuntu2\n",
                    "fprintd" => "install ok installed\t1.94.5-4\n",
                    "libpam-fprintd" => "install ok installed\t1.94.5-4\n",
                    _ => "",
                },
                "which" => "/usr/bin/ok\n",
                "nm" => "00000000000145e0 T fpi_tod_shared_driver_get_type\n",
                "systemctl" => "",
                "fprintd-list" => "found 1 devices\n",
                "busctl" => {
                    if args.contains(&"name") {
                        if *self.tod_installed_after_restart.borrow() {
                            "s \"ELAN7001 Rust Fingerprint Driver (TOD)\"\n"
                        } else {
                            "s \"ElanTech Embedded Fingerprint Sensor\"\n"
                        }
                    } else if args.contains(&"scan-type") {
                        "s \"press\"\n"
                    } else {
                        "i 5\n"
                    }
                }
                _ => "",
            };
            Ok(CmdOutput {
                success: !stdout.is_empty() || matches!(prog, "systemctl"),
                code: 0,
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

            if prog == "install" && args.last().copied() == Some(TOD_PLUGIN_DEST) {
                self.files
                    .borrow_mut()
                    .insert(PathBuf::from(TOD_PLUGIN_DEST), "INSTALLED".to_string());
                *self.tod_installed_after_restart.borrow_mut() = true;
            } else if prog == "install" && args.last().copied() == Some(MODPROBE_CONF_PATH) {
                if let Some(src) = args.iter().rev().nth(1) {
                    let prev = self.files.borrow().get(Path::new(src)).cloned();
                    if let Some(prev) = prev {
                        self.files
                            .borrow_mut()
                            .insert(PathBuf::from(MODPROBE_CONF_PATH), prev);
                    }
                }
            } else if prog == "modprobe" && args.contains(&"bufsiz=32768") {
                self.files.borrow_mut().insert(
                    PathBuf::from(SPIDEV_BUFSIZ_PARAM_PATH),
                    "32768\n".to_string(),
                );
            } else if prog == "rm" && args.last().copied() == Some(TOD_PLUGIN_DEST) {
                self.files.borrow_mut().remove(Path::new(TOD_PLUGIN_DEST));
                *self.tod_installed_after_restart.borrow_mut() = false;
            } else if prog == "rm" && args.len() >= 2 {
                self.files.borrow_mut().remove(Path::new(args[1]));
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
                self.dirs.borrow_mut().insert(parent.to_path_buf(), vec![]);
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
    fn manifest_roundtrip_preserves_conflicts_and_flags() {
        let m = BackupManifest {
            timestamp: 123456,
            action: "install".to_string(),
            installed_dest: TOD_PLUGIN_DEST.to_string(),
            had_previous_dest: true,
            had_fprintd_conf: false,
            had_previous_modprobe_conf: true,
            conflict_filenames: vec!["libfprint-2-tod-elan-old.so".to_string()],
        };
        let parsed = BackupManifest::parse(&m.serialize()).unwrap();
        assert_eq!(parsed, m);
    }

    #[test]
    fn doctor_detects_conflicts_and_install_uninstall_restores_cleanly() {
        let sys = MockSystem::healthy_ubuntu();
        let conflict = PathBuf::from(TOD_PLUGIN_DIR).join("libfprint-2-tod-elan-old.so");
        sys.files
            .borrow_mut()
            .insert(conflict.clone(), "OLD".to_string());
        sys.dirs
            .borrow_mut()
            .get_mut(Path::new(TOD_PLUGIN_DIR))
            .unwrap()
            .push(conflict.clone());

        let report = run_doctor(&sys, Some(Path::new("/repo")));
        assert!(report.compatible);
        assert_eq!(report.conflicting_elan_plugins, vec![conflict]);

        let plan = build_install_plan(&report, PlanKind::Install, sys.epoch_secs(), false).unwrap();
        assert!(plan
            .steps
            .iter()
            .any(|s| s.contains("conflicting ELAN TOD")));
        assert!(plan
            .safety_guarantees
            .iter()
            .any(|g| g.contains("PAM (/etc/pam.d/*) will NOT be modified")));

        let log = execute_install_or_repair(&sys, &report, &plan, None, false, false).unwrap();
        assert!(log
            .iter()
            .any(|l| l.contains("Verified fprintd device discovery")));
        assert!(sys.path_exists(Path::new(TOD_PLUGIN_DEST)));

        // Ensure zero PAM writes happened across all privileged calls.
        for call in sys.priv_calls.borrow().iter() {
            assert!(!call.iter().any(|a| a.contains("/etc/pam.d")));
        }

        // Now test uninstall restores cleanly and restarts fprintd.
        let report_after = run_doctor(&sys, Some(Path::new("/repo")));
        let uplan = build_install_plan(&report_after, PlanKind::Uninstall, 0, false).unwrap();
        let ulog = execute_uninstall_or_rollback(&sys, &uplan, false).unwrap();
        assert!(ulog.iter().any(|l| l.contains("Removed")));
        assert!(!sys.path_exists(Path::new(TOD_PLUGIN_DEST)));
        assert!(!sys.path_exists(Path::new(MODPROBE_CONF_PATH)));
    }

    #[test]
    fn doctor_blocks_missing_spi_device_and_persists_bufsiz_4096_with_safe_reload() {
        let mut sys = MockSystem::healthy_ubuntu();
        sys.spi.acpi_matched = false;
        let blocked = run_doctor(&sys, Some(Path::new("/repo")));
        assert!(!blocked.compatible);
        assert!(build_install_plan(&blocked, PlanKind::Install, 1, false).is_err());

        // Hardware present, but post-reboot bufsiz=4096 and spidev refcnt=0 -> install fixes & persists.
        sys.spi.acpi_matched = true;
        sys.spi.spidev_bufsiz = Some(4096);
        sys.files.borrow_mut().insert(
            PathBuf::from(SPIDEV_BUFSIZ_PARAM_PATH),
            "4096\n".to_string(),
        );

        let report = run_doctor(&sys, Some(Path::new("/repo")));
        assert!(report.compatible);
        assert!(!report.modprobe_conf_ok);
        let plan = build_install_plan(&report, PlanKind::Install, sys.epoch_secs(), false).unwrap();
        assert!(plan.steps.iter().any(|s| s.contains("update-initramfs -u")));
        assert!(plan.steps.iter().any(|s| s.contains("reload `spidev`")));

        let log = execute_install_or_repair(&sys, &report, &plan, None, false, false).unwrap();
        assert!(log
            .iter()
            .any(|l| l.contains("Wrote persistent SPI buffer config")));
        assert!(log.iter().any(|l| l.contains("Reloaded `spidev` safely")));
        assert_eq!(
            sys.read_to_string(Path::new(SPIDEV_BUFSIZ_PARAM_PATH))
                .unwrap()
                .trim(),
            "32768"
        );
        assert!(modprobe_conf_has_valid_bufsiz(
            &sys.read_to_string(Path::new(MODPROBE_CONF_PATH)).unwrap()
        ));

        // When spidev is busy (refcnt > 0), never run `modprobe -r spidev`.
        let sys_busy = MockSystem::healthy_ubuntu();
        sys_busy.files.borrow_mut().insert(
            PathBuf::from(SPIDEV_BUFSIZ_PARAM_PATH),
            "4096\n".to_string(),
        );
        sys_busy
            .files
            .borrow_mut()
            .insert(PathBuf::from(SPIDEV_REFCNT_PATH), "1\n".to_string());
        let rep_busy = run_doctor(&sys_busy, Some(Path::new("/repo")));
        let plan_busy =
            build_install_plan(&rep_busy, PlanKind::Install, sys_busy.epoch_secs(), false).unwrap();
        let log_busy =
            execute_install_or_repair(&sys_busy, &rep_busy, &plan_busy, None, false, false)
                .unwrap();
        assert!(log_busy
            .iter()
            .any(|l| l.contains("skipped runtime unload")));
        assert!(!sys_busy
            .priv_calls
            .borrow()
            .iter()
            .any(|c| c.first().map(String::as_str) == Some("modprobe")));
    }

    #[test]
    fn rollback_restores_previous_plugin_modprobe_and_displaced_conflicts() {
        let sys = MockSystem::healthy_ubuntu();
        let conflict = PathBuf::from(TOD_PLUGIN_DIR).join("libfprint-2-tod-elan-old.so");
        sys.files
            .borrow_mut()
            .insert(conflict.clone(), "CONFLICT".to_string());
        sys.files
            .borrow_mut()
            .insert(PathBuf::from(TOD_PLUGIN_DEST), "PREV_SO".to_string());
        sys.files.borrow_mut().insert(
            PathBuf::from(MODPROBE_CONF_PATH),
            "options spidev bufsiz=8192\n".to_string(),
        );
        sys.dirs
            .borrow_mut()
            .get_mut(Path::new(TOD_PLUGIN_DIR))
            .unwrap()
            .push(conflict.clone());

        let report = run_doctor(&sys, Some(Path::new("/repo")));
        let plan = build_install_plan(&report, PlanKind::Install, sys.epoch_secs(), false).unwrap();
        execute_install_or_repair(&sys, &report, &plan, None, false, false).unwrap();

        let backup_dir = plan.backup_dir.clone().unwrap();
        sys.files
            .borrow_mut()
            .insert(backup_dir.join("previous_plugin.so"), "PREV_SO".to_string());
        sys.files.borrow_mut().insert(
            backup_dir.join("elan7001.conf.bak"),
            "options spidev bufsiz=8192\n".to_string(),
        );
        sys.files.borrow_mut().insert(
            backup_dir.join("conflicts/libfprint-2-tod-elan-old.so"),
            "CONFLICT".to_string(),
        );

        let after_install = run_doctor(&sys, Some(Path::new("/repo")));
        assert_eq!(after_install.available_backups, vec![backup_dir.clone()]);

        let rplan = build_install_plan(&after_install, PlanKind::Rollback, 0, false).unwrap();
        let rlog = execute_uninstall_or_rollback(&sys, &rplan, false).unwrap();
        assert!(rlog.iter().any(|l| l.contains("Restored previous plugin")));
        assert!(rlog
            .iter()
            .any(|l| l.contains("Restored previous /etc/modprobe.d/elan7001.conf")));
        assert!(rlog.iter().any(|l| l.contains("Restored backed-up plugin")));
        assert_eq!(
            sys.read_to_string(Path::new(MODPROBE_CONF_PATH)).unwrap(),
            "options spidev bufsiz=8192\n"
        );
    }
}
