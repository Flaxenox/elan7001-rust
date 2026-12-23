//! CLI and TUI entry point for `elan7001-installer` (standalone, no libfprint).
//!
//! Commands:
//! - `tui` (default when invoked without subcommand)
//! - `status`
//! - `doctor`
//! - `install [--yes] [--dry-run] [--rebuild]`
//! - `repair [--yes] [--dry-run]`
//! - `uninstall [--yes] [--dry-run]`
//! - `rollback [--backup <dir>] [--yes] [--dry-run]`

mod installer;
mod system;
mod tui;

use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use installer::{
    build_install_plan, execute_install_or_repair, execute_uninstall_or_rollback, run_doctor,
    ActionPlan, CheckSeverity, DoctorReport, PlanKind, BACKUP_BASE_DIR, CLI_INSTALL_DEST,
    MODPROBE_CONF_PATH, MODULES_LOAD_PATH, UDEV_RULE_PATH,
};
use system::{RealSystem, SystemOps};

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Tui {
        repo_root: Option<PathBuf>,
    },
    Status {
        repo_root: Option<PathBuf>,
    },
    Doctor {
        repo_root: Option<PathBuf>,
    },
    Install {
        repo_root: Option<PathBuf>,
        rebuild: bool,
        yes: bool,
        dry_run: bool,
    },
    Repair {
        repo_root: Option<PathBuf>,
        yes: bool,
        dry_run: bool,
    },
    Uninstall {
        repo_root: Option<PathBuf>,
        yes: bool,
        dry_run: bool,
    },
    Rollback {
        repo_root: Option<PathBuf>,
        backup_dir: Option<PathBuf>,
        yes: bool,
        dry_run: bool,
    },
    Help,
}

fn parse_args(args: &[String]) -> Result<Command, String> {
    let mut repo_root = None;
    let mut backup_dir = None;
    let mut rebuild = false;
    let mut yes = false;
    let mut dry_run = false;

    let sub = args.first().map(String::as_str);
    let (mode, rest) = match sub {
        None => ("tui", args),
        Some("-h" | "--help" | "help") => return Ok(Command::Help),
        Some(s) if s.starts_with('-') => ("tui", args),
        Some(
            s @ ("tui" | "status" | "doctor" | "install" | "repair" | "uninstall" | "rollback"),
        ) => (s, &args[1..]),
        Some(other) => return Err(format!("unknown subcommand '{other}' (try --help)")),
    };

    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "--yes" | "-y" => yes = true,
            "--dry-run" => dry_run = true,
            "--rebuild" => rebuild = true,
            "--repo" => {
                i += 1;
                let v = rest.get(i).ok_or("--repo requires a path")?;
                repo_root = Some(PathBuf::from(v));
            }
            "--backup" => {
                i += 1;
                let v = rest.get(i).ok_or("--backup requires a path")?;
                backup_dir = Some(PathBuf::from(v));
            }
            other => return Err(format!("unexpected argument '{other}'")),
        }
        i += 1;
    }

    Ok(match mode {
        "tui" => Command::Tui { repo_root },
        "status" => Command::Status { repo_root },
        "doctor" => Command::Doctor { repo_root },
        "install" => Command::Install {
            repo_root,
            rebuild,
            yes,
            dry_run,
        },
        "repair" => Command::Repair {
            repo_root,
            yes,
            dry_run,
        },
        "uninstall" => Command::Uninstall {
            repo_root,
            yes,
            dry_run,
        },
        "rollback" => Command::Rollback {
            repo_root,
            backup_dir,
            yes,
            dry_run,
        },
        _ => Command::Help,
    })
}

fn print_usage() {
    println!(
        "elan7001-installer — Standalone ELAN7001 Rust Driver Installer (no libfprint required)\n\
         \n\
         USAGE:\n\
           elan7001-installer [SUBCOMMAND] [OPTIONS]\n\
         \n\
         SUBCOMMANDS:\n\
           tui         Launch interactive terminal UI (default)\n\
           status      Show installed binaries, SPI binding, and backups (read-only)\n\
           doctor      Run full compatibility, libpam, SPI, and persistence checks (read-only)\n\
           install     Build elan7001-cli + pam_elan7001.so, persist spidev/udev, install\n\
           repair      Rebuild and reinstall standalone CLI + PAM module cleanly\n\
           uninstall   Remove CLI, PAM module, and managed spidev/udev configs\n\
           rollback    Restore files from the latest (or --backup <dir>) backup manifest\n\
         \n\
         OPTIONS:\n\
           --repo <dir>     Workspace root containing crates/elan7001-cli\n\
           --backup <dir>   Specific backup directory in {BACKUP_BASE_DIR} (for rollback)\n\
           --rebuild        Force `cargo build --release -p elan7001-cli -p elan7001-pam`\n\
           --dry-run        Print exact plan without making privileged changes\n\
           --yes, -y        Confirm the displayed privileged action plan non-interactively\n"
    );
}

fn print_status(report: &DoctorReport) {
    println!("ELAN7001 Standalone Driver Status (no libfprint/fprintd required)");
    println!(
        "  OS / Arch       : {} ({})",
        if report.os_pretty.is_empty() {
            &report.os_id
        } else {
            &report.os_pretty
        },
        report.arch
    );
    println!("  Compatible      : {}", report.compatible);
    println!(
        "  CLI Target      : {CLI_INSTALL_DEST} (installed={})",
        report.cli_installed
    );
    println!(
        "  PAM Target      : {} (installed={})",
        report.pam_dest.display(),
        report.pam_installed
    );
    println!("  SPI Preflight   : {}", report.spi.detail);
    println!(
        "  Modprobe Config : {MODPROBE_CONF_PATH} (valid={})",
        report.modprobe_conf_ok
    );
    println!(
        "  Modules-Load    : {MODULES_LOAD_PATH} (ok={})",
        report.modules_load_ok
    );
    println!(
        "  Udev Bind Rule  : {UDEV_RULE_PATH} (ok={})",
        report.udev_rule_ok
    );
    println!("  Saved Backups   : {}", report.available_backups.len());
    println!("  PAM Policy      : Untouched (/etc/pam.d/* never modified automatically)");
}

fn print_doctor(report: &DoctorReport) {
    print_status(report);
    println!("\nChecks:");
    for c in &report.checks {
        let label = match c.severity {
            CheckSeverity::Ok => "OK ",
            CheckSeverity::Warn => "WARN",
            CheckSeverity::Error => "ERR ",
        };
        println!("  [{label}] {}: {}", c.name, c.detail);
    }
}

fn confirm_plan(plan: &ActionPlan, auto_yes: bool, dry_run: bool) -> Result<bool, String> {
    println!("\nPlan: {}", plan.summary);
    for (i, step) in plan.steps.iter().enumerate() {
        println!("  {}. {step}", i + 1);
    }
    println!("\nSafety guarantees:");
    for g in &plan.safety_guarantees {
        println!("  - {g}");
    }
    if dry_run || auto_yes {
        return Ok(true);
    }
    print!("\nProceed with privileged changes? [y/N]: ");
    io::stdout().flush().map_err(|e| e.to_string())?;
    let mut line = String::new();
    io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    let ans = line.trim().to_ascii_lowercase();
    Ok(ans == "y" || ans == "yes")
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = match parse_args(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };

    let sys = RealSystem;
    let res: Result<ExitCode, String> = match cmd {
        Command::Help => {
            print_usage();
            Ok(ExitCode::SUCCESS)
        }
        Command::Tui { repo_root } => {
            tui::run_tui(&sys, repo_root.as_deref()).map(|_| ExitCode::SUCCESS)
        }
        Command::Status { repo_root } => {
            let report = run_doctor(&sys, repo_root.as_deref());
            print_status(&report);
            Ok(ExitCode::SUCCESS)
        }
        Command::Doctor { repo_root } => {
            let report = run_doctor(&sys, repo_root.as_deref());
            print_doctor(&report);
            if report.compatible {
                Ok(ExitCode::SUCCESS)
            } else {
                Ok(ExitCode::from(1))
            }
        }
        Command::Install {
            repo_root,
            rebuild,
            yes,
            dry_run,
        } => {
            let report = run_doctor(&sys, repo_root.as_deref());
            let plan = build_install_plan(&report, PlanKind::Install, sys.epoch_secs(), rebuild);
            match plan {
                Ok(plan) => match confirm_plan(&plan, yes, dry_run) {
                    Ok(true) => execute_install_or_repair(&sys, &report, &plan, rebuild, dry_run)
                        .map(|entries| {
                            for line in entries {
                                println!("  * {line}");
                            }
                            if !dry_run {
                                println!("\nNext: run `sudo elan7001-cli diagnose`, then enroll with `sudo elan7001-cli enroll <user> <finger> --confirm-hardware-write`.");
                            }
                            ExitCode::SUCCESS
                        }),
                    Ok(false) => {
                        println!("Aborted; no changes applied.");
                        Ok(ExitCode::SUCCESS)
                    }
                    Err(e) => Err(e),
                },
                Err(e) => Err(e),
            }
        }
        Command::Repair {
            repo_root,
            yes,
            dry_run,
        } => {
            let report = run_doctor(&sys, repo_root.as_deref());
            let plan = build_install_plan(&report, PlanKind::Repair, sys.epoch_secs(), true);
            match plan {
                Ok(plan) => match confirm_plan(&plan, yes, dry_run) {
                    Ok(true) => execute_install_or_repair(&sys, &report, &plan, true, dry_run)
                        .map(|entries| {
                            for line in entries {
                                println!("  * {line}");
                            }
                            ExitCode::SUCCESS
                        }),
                    Ok(false) => {
                        println!("Aborted; no changes applied.");
                        Ok(ExitCode::SUCCESS)
                    }
                    Err(e) => Err(e),
                },
                Err(e) => Err(e),
            }
        }
        Command::Uninstall {
            repo_root,
            yes,
            dry_run,
        } => {
            let report = run_doctor(&sys, repo_root.as_deref());
            let plan = build_install_plan(&report, PlanKind::Uninstall, 0, false);
            match plan {
                Ok(plan) => match confirm_plan(&plan, yes, dry_run) {
                    Ok(true) => {
                        execute_uninstall_or_rollback(&sys, &report, &plan, dry_run).map(|lines| {
                            for line in lines {
                                println!("  * {line}");
                            }
                            ExitCode::SUCCESS
                        })
                    }
                    Ok(false) => {
                        println!("Aborted; no changes applied.");
                        Ok(ExitCode::SUCCESS)
                    }
                    Err(e) => Err(e),
                },
                Err(e) => Err(e),
            }
        }
        Command::Rollback {
            repo_root,
            backup_dir,
            yes,
            dry_run,
        } => {
            let report = run_doctor(&sys, repo_root.as_deref());
            let mut plan = build_install_plan(&report, PlanKind::Rollback, 0, false);
            if let (Ok(ref mut p), Some(bdir)) = (&mut plan, backup_dir) {
                p.backup_dir = Some(bdir);
            }
            match plan {
                Ok(plan) => match confirm_plan(&plan, yes, dry_run) {
                    Ok(true) => {
                        execute_uninstall_or_rollback(&sys, &report, &plan, dry_run).map(|lines| {
                            for line in lines {
                                println!("  * {line}");
                            }
                            ExitCode::SUCCESS
                        })
                    }
                    Ok(false) => {
                        println!("Aborted; no changes applied.");
                        Ok(ExitCode::SUCCESS)
                    }
                    Err(e) => Err(e),
                },
                Err(e) => Err(e),
            }
        }
    };

    match res {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standalone_installer_subcommands() {
        assert_eq!(parse_args(&[]).unwrap(), Command::Tui { repo_root: None });
        assert_eq!(
            parse_args(&["doctor".into()]).unwrap(),
            Command::Doctor { repo_root: None }
        );
        assert_eq!(
            parse_args(&["status".into()]).unwrap(),
            Command::Status { repo_root: None }
        );
        assert_eq!(
            parse_args(&["install".into(), "--dry-run".into(), "--yes".into()]).unwrap(),
            Command::Install {
                repo_root: None,
                rebuild: false,
                yes: true,
                dry_run: true,
            }
        );
        assert_eq!(
            parse_args(&["uninstall".into(), "--dry-run".into()]).unwrap(),
            Command::Uninstall {
                repo_root: None,
                yes: false,
                dry_run: true,
            }
        );
        assert_eq!(
            parse_args(&[
                "rollback".into(),
                "--backup".into(),
                "/tmp/bak".into(),
                "--yes".into()
            ])
            .unwrap(),
            Command::Rollback {
                repo_root: None,
                backup_dir: Some(PathBuf::from("/tmp/bak")),
                yes: true,
                dry_run: false,
            }
        );
    }
}
