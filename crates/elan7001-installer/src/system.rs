//! Operating-system abstraction for `elan7001-installer`.
//!
//! Keeps filesystem inspection, `sysfs` preflight, package queries, and
//! privileged execution behind a mockable trait so all installer planning,
//! conflict detection, backup, and rollback logic can be tested offline.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use elan7001_protocol::efsa80sc::EFSA80SC_RAW_FRAME_BYTES;
use elan7001_transport::{Stage1aTargets, SysfsRoot};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmdOutput {
    pub success: bool,
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpiPreflight {
    pub spidev_node_exists: bool,
    pub bound_driver: Option<String>,
    pub spidev_bufsiz: Option<usize>,
    pub acpi_matched: bool,
    pub detail: String,
}

pub trait SystemOps {
    fn arch(&self) -> &str;
    fn is_root(&self) -> bool;
    fn current_user(&self) -> Option<String>;
    fn current_dir(&self) -> Option<PathBuf>;
    fn epoch_secs(&self) -> u64;
    fn path_exists(&self, path: &Path) -> bool;
    fn file_len(&self, path: &Path) -> Option<u64>;
    fn read_to_string(&self, path: &Path) -> Result<String, String>;
    fn list_dir(&self, path: &Path) -> Result<Vec<PathBuf>, String>;
    fn read_spi_preflight(&self) -> SpiPreflight;
    fn run_command(&self, prog: &str, args: &[&str]) -> Result<CmdOutput, String>;
    fn run_command_in(
        &self,
        prog: &str,
        args: &[&str],
        cwd: &Path,
        stream_tty: bool,
    ) -> Result<CmdOutput, String>;
    fn run_privileged(
        &self,
        prog: &str,
        args: &[&str],
        inherit_tty: bool,
    ) -> Result<CmdOutput, String>;
    fn write_privileged_file(&self, dest: &Path, contents: &str, mode: &str) -> Result<(), String>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct RealSystem;

impl RealSystem {
    fn exec_cmd(
        prog: &str,
        args: &[&str],
        cwd: Option<&Path>,
        inherit_tty: bool,
    ) -> Result<CmdOutput, String> {
        let mut cmd = Command::new(prog);
        cmd.args(args);
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        if inherit_tty {
            cmd.stdin(Stdio::inherit())
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit());
            let status = cmd
                .status()
                .map_err(|e| format!("failed to execute '{prog}': {e}"))?;
            return Ok(CmdOutput {
                success: status.success(),
                code: status.code().unwrap_or(-1),
                stdout: String::new(),
                stderr: String::new(),
            });
        }
        let out = cmd
            .output()
            .map_err(|e| format!("failed to execute '{prog}': {e}"))?;
        Ok(CmdOutput {
            success: out.status.success(),
            code: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }
}

impl SystemOps for RealSystem {
    fn arch(&self) -> &str {
        std::env::consts::ARCH
    }

    fn is_root(&self) -> bool {
        Command::new("id")
            .arg("-u")
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .is_some_and(|s| s.trim() == "0")
    }

    fn current_user(&self) -> Option<String> {
        std::env::var("SUDO_USER")
            .ok()
            .filter(|s| !s.is_empty() && s != "root")
            .or_else(|| std::env::var("USER").ok().filter(|s| !s.is_empty()))
    }

    fn current_dir(&self) -> Option<PathBuf> {
        std::env::current_dir().ok()
    }

    fn epoch_secs(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    fn path_exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn file_len(&self, path: &Path) -> Option<u64> {
        fs::metadata(path).ok().map(|m| m.len())
    }

    fn read_to_string(&self, path: &Path) -> Result<String, String> {
        fs::read_to_string(path).map_err(|e| format!("failed to read '{}': {e}", path.display()))
    }

    fn list_dir(&self, path: &Path) -> Result<Vec<PathBuf>, String> {
        let entries = fs::read_dir(path)
            .map_err(|e| format!("failed to read directory '{}': {e}", path.display()))?;
        let mut paths = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| format!("directory entry error: {e}"))?;
            paths.push(entry.path());
        }
        paths.sort();
        Ok(paths)
    }

    fn read_spi_preflight(&self) -> SpiPreflight {
        let targets = Stage1aTargets::default();
        let node_exists = targets.spidev_path.exists();
        let sysfs = SysfsRoot::default();
        match sysfs.read_spi_metadata(
            &targets.spidev_sysfs_name,
            &targets.expected_spi_device,
            &targets.expected_acpi_hid,
        ) {
            Ok(meta) => {
                let bufsiz = meta.spidev_bufsiz;
                let ok_buf = bufsiz.is_some_and(|b| b >= EFSA80SC_RAW_FRAME_BYTES);
                let acpi_hid = meta.acpi.as_ref().and_then(|a| a.hid.as_deref());
                let acpi_ok = acpi_hid == Some(targets.expected_acpi_hid.as_str())
                    || meta
                        .modalias
                        .as_deref()
                        .is_some_and(|m| m.contains(&targets.expected_acpi_hid));
                let detail = format!(
                    "device={} driver={:?} bufsiz={:?} acpi={:?} (>= {} bytes: {})",
                    meta.resolved_spi_name,
                    meta.driver,
                    bufsiz,
                    acpi_hid.or(meta.modalias.as_deref()),
                    EFSA80SC_RAW_FRAME_BYTES,
                    ok_buf
                );
                SpiPreflight {
                    spidev_node_exists: node_exists,
                    bound_driver: meta.driver,
                    spidev_bufsiz: bufsiz,
                    acpi_matched: acpi_ok,
                    detail,
                }
            }
            Err(err) => SpiPreflight {
                spidev_node_exists: node_exists,
                bound_driver: None,
                spidev_bufsiz: None,
                acpi_matched: false,
                detail: format!("sysfs inspection failed: {err}"),
            },
        }
    }

    fn run_command(&self, prog: &str, args: &[&str]) -> Result<CmdOutput, String> {
        Self::exec_cmd(prog, args, None, false)
    }

    fn run_command_in(
        &self,
        prog: &str,
        args: &[&str],
        cwd: &Path,
        stream_tty: bool,
    ) -> Result<CmdOutput, String> {
        Self::exec_cmd(prog, args, Some(cwd), stream_tty)
    }

    fn run_privileged(
        &self,
        prog: &str,
        args: &[&str],
        inherit_tty: bool,
    ) -> Result<CmdOutput, String> {
        if self.is_root() {
            Self::exec_cmd(prog, args, None, inherit_tty)
        } else {
            let mut full_args = Vec::with_capacity(args.len() + 1);
            full_args.push(prog);
            full_args.extend_from_slice(args);
            Self::exec_cmd("sudo", &full_args, None, inherit_tty)
        }
    }

    fn write_privileged_file(&self, dest: &Path, contents: &str, mode: &str) -> Result<(), String> {
        let tmp_dir = std::env::temp_dir().join(format!(
            "elan7001-inst-{}-{}",
            std::process::id(),
            self.epoch_secs()
        ));
        fs::create_dir_all(&tmp_dir)
            .map_err(|e| format!("failed to create temp dir '{}': {e}", tmp_dir.display()))?;
        fs::set_permissions(&tmp_dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("failed to set temp dir permissions: {e}"))?;
        let tmp_file = tmp_dir.join("payload");
        fs::write(&tmp_file, contents).map_err(|e| format!("failed to write temp payload: {e}"))?;
        fs::set_permissions(&tmp_file, fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("failed to set temp file permissions: {e}"))?;

        let src_str = tmp_file.to_string_lossy().into_owned();
        let dest_str = dest.to_string_lossy().into_owned();
        let res = self.run_privileged(
            "install",
            &["-o", "0", "-g", "0", "-m", mode, &src_str, &dest_str],
            true,
        );
        let _ = fs::remove_dir_all(&tmp_dir);
        let out = res?;
        if !out.success {
            return Err(format!(
                "failed to install '{}': exit code {} {}",
                dest.display(),
                out.code,
                out.stderr.trim()
            ));
        }
        Ok(())
    }
}
