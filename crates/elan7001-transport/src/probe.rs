use std::path::PathBuf;
use std::time::Duration;

use crate::diagnose::Stage1aTargets;
use crate::error::TransportError;
use crate::spidev::{
    validate_readonly_reg_tx, validate_stage1b_info_tx, InfoTransferResult, SpiInfoProbe,
    SpiRegisterReadProbe,
};
use crate::sysfs::{SpiStatisticsDelta, SpiStatisticsSnapshot, SpiSysfsMetadata, SysfsRoot};

/// Expected vs. observed SPI statistics delta verification for Stage 1B single-command probes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InfoDeltaVerification {
    pub expected_messages: u64,
    pub expected_transfers: u64,
    pub expected_bytes: u64,
    pub expected_tx: u64,
    pub expected_rx: u64,
    pub exact_match: bool,
    pub mismatches: Vec<String>,
}

impl InfoDeltaVerification {
    pub fn verify(
        expected_messages: u64,
        expected_transfers: u64,
        expected_tx: u64,
        expected_rx: u64,
        delta: &SpiStatisticsDelta,
    ) -> Self {
        let expected_bytes = expected_tx + expected_rx;

        let mut mismatches = Vec::new();
        if delta.messages != expected_messages {
            mismatches.push(format!(
                "messages: expected +{expected_messages}, got +{}",
                delta.messages
            ));
        }
        if delta.transfers != expected_transfers {
            mismatches.push(format!(
                "transfers: expected +{expected_transfers}, got +{}",
                delta.transfers
            ));
        }
        if delta.bytes != expected_bytes {
            mismatches.push(format!(
                "bytes: expected +{expected_bytes}, got +{}",
                delta.bytes
            ));
        }
        if delta.bytes_tx != expected_tx {
            mismatches.push(format!(
                "bytes_tx: expected +{expected_tx}, got +{}",
                delta.bytes_tx
            ));
        }
        if delta.bytes_rx != expected_rx {
            mismatches.push(format!(
                "bytes_rx: expected +{expected_rx}, got +{}",
                delta.bytes_rx
            ));
        }
        if delta.errors != 0 {
            mismatches.push(format!("errors: expected +0, got +{}", delta.errors));
        }
        if delta.timedout != 0 {
            mismatches.push(format!("timedout: expected +0, got +{}", delta.timedout));
        }

        Self {
            expected_messages,
            expected_transfers,
            expected_bytes,
            expected_tx,
            expected_rx,
            exact_match: mismatches.is_empty(),
            mismatches,
        }
    }
}

/// Complete report of a gated Stage 1B single-command device-info probe.
#[derive(Debug, Clone)]
pub struct Stage1bInfoReport {
    pub spidev_path: PathBuf,
    pub spi_sysfs: SpiSysfsMetadata,
    pub stats_before: SpiStatisticsSnapshot,
    pub transfer: InfoTransferResult,
    pub stats_after: SpiStatisticsSnapshot,
    pub stats_delta: SpiStatisticsDelta,
    pub delta_verification: InfoDeltaVerification,
    pub warnings: Vec<String>,
}

fn validate_sysfs_spidev_binding(
    sysfs: &SysfsRoot,
    targets: &Stage1aTargets,
) -> Result<(SpiSysfsMetadata, usize), TransportError> {
    let spi_sysfs = sysfs.read_spi_metadata(
        &targets.spidev_sysfs_name,
        &targets.expected_spi_device,
        &targets.expected_acpi_hid,
    )?;

    if spi_sysfs.driver.as_deref() != Some("spidev") {
        return Err(TransportError::SafetyCheckFailed {
            detail: format!(
                "SPI device '{}' is bound to '{}', expected 'spidev'",
                spi_sysfs.resolved_spi_name,
                spi_sysfs.driver.as_deref().unwrap_or("<none>")
            ),
        });
    }

    let bufsiz = spi_sysfs
        .spidev_bufsiz
        .ok_or_else(|| TransportError::SafetyCheckFailed {
            detail: "spidev.bufsiz is unavailable in sysfs".to_string(),
        })?;
    Ok((spi_sysfs, bufsiz))
}

/// Runs a single gated Stage 1B read-only info probe (`0x03`, `0x08`, `0x09`, or `0x0A`)
/// after validating sysfs topology, `spidev` driver binding, and `spidev.bufsiz`.
pub fn run_stage1b_info_probe<P: SpiInfoProbe>(
    sysfs: &SysfsRoot,
    targets: &Stage1aTargets,
    probe: &P,
    tx: [u8; 2],
    timeout_warn_threshold: Duration,
) -> Result<Stage1bInfoReport, TransportError> {
    validate_stage1b_info_tx(tx)?;
    let (spi_sysfs, bufsiz) = validate_sysfs_spidev_binding(sysfs, targets)?;

    let stats_before = sysfs.read_spi_statistics(&targets.expected_spi_device)?;

    let transfer = probe.read_info_byte(&targets.spidev_path, tx, bufsiz)?;

    let stats_after = sysfs.read_spi_statistics(&targets.expected_spi_device)?;
    let stats_delta = stats_before.diff(&stats_after);
    let delta_verification = InfoDeltaVerification::verify(1, 2, tx.len() as u64, 1, &stats_delta);

    let mut warnings = Vec::new();
    if transfer.elapsed > timeout_warn_threshold {
        warnings.push(format!(
            "SPI_IOC_MESSAGE(2) took {:?} (exceeded {:?} threshold)",
            transfer.elapsed, timeout_warn_threshold
        ));
    }

    Ok(Stage1bInfoReport {
        spidev_path: targets.spidev_path.clone(),
        spi_sysfs,
        stats_before,
        transfer,
        stats_after,
        stats_delta,
        delta_verification,
        warnings,
    })
}

/// Details of an error that aborted a multi-register read probe partway through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisterReadAbort {
    pub reg: u8,
    pub attempted_index: usize,
    pub error: String,
}

/// Result of a strictly read-only `reg | 0x40` register probe/dump.
#[derive(Debug, Clone)]
pub struct Stage1bRegisterDumpReport {
    pub spidev_path: PathBuf,
    pub spi_sysfs: SpiSysfsMetadata,
    pub requested_count: usize,
    pub values: Vec<(u8, u8)>,
    pub aborted: Option<RegisterReadAbort>,
    pub warnings: Vec<String>,
    pub stats_before: SpiStatisticsSnapshot,
    pub stats_after: SpiStatisticsSnapshot,
    pub stats_delta: SpiStatisticsDelta,
    pub delta_verification: InfoDeltaVerification,
}

/// Reads one or more sensor registers (`0x00..=0x3F`) strictly via `reg | 0x40`
/// without changing active register page (`0x07`) or issuing any writes.
///
/// If an error or timeout occurs mid-dump, `stats_after` is still snapshotted and
/// partial values + exact sysfs delta + abort details are preserved in the report.
pub fn run_stage1b_register_reads<P: SpiRegisterReadProbe>(
    sysfs: &SysfsRoot,
    targets: &Stage1aTargets,
    probe: &P,
    regs: &[u8],
    timeout_warn_threshold: Duration,
) -> Result<Stage1bRegisterDumpReport, TransportError> {
    if regs.is_empty() {
        return Err(TransportError::SafetyCheckFailed {
            detail: "register probe requires at least one register address".to_string(),
        });
    }
    for &reg in regs {
        if reg > 0x3F {
            return Err(TransportError::SafetyCheckFailed {
                detail: format!("register address 0x{reg:02X} exceeds read-only range 0x00..=0x3F"),
            });
        }
        validate_readonly_reg_tx(reg | 0x40)?;
    }

    let (spi_sysfs, bufsiz) = validate_sysfs_spidev_binding(sysfs, targets)?;
    let stats_before = sysfs.read_spi_statistics(&targets.expected_spi_device)?;

    let mut values = Vec::with_capacity(regs.len());
    let mut warnings = Vec::new();
    let mut aborted = None;

    for (idx, &reg) in regs.iter().enumerate() {
        match probe.read_register_byte(&targets.spidev_path, reg, bufsiz) {
            Ok(xfer) => {
                if xfer.elapsed > timeout_warn_threshold {
                    warnings.push(format!(
                        "reg 0x{reg:02X} transfer took {:?} (exceeded {:?} threshold)",
                        xfer.elapsed, timeout_warn_threshold
                    ));
                }
                values.push((reg, xfer.raw_value));
            }
            Err(err) => {
                aborted = Some(RegisterReadAbort {
                    reg,
                    attempted_index: idx,
                    error: err.to_string(),
                });
                break;
            }
        }
    }

    let stats_after = sysfs.read_spi_statistics(&targets.expected_spi_device)?;
    let stats_delta = stats_before.diff(&stats_after);
    let completed = values.len() as u64;
    let delta_verification =
        InfoDeltaVerification::verify(completed, completed * 2, completed, completed, &stats_delta);

    Ok(Stage1bRegisterDumpReport {
        spidev_path: targets.spidev_path.clone(),
        spi_sysfs,
        requested_count: regs.len(),
        values,
        aborted,
        warnings,
        stats_before,
        stats_after,
        stats_delta,
        delta_verification,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spidev::SpidevConfig;
    use std::cell::RefCell;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::Path;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct MockInfoProbe {
        stats_dir: PathBuf,
        result: Result<InfoTransferResult, TransportError>,
        delta_messages: u64,
        delta_transfers: u64,
        delta_bytes: u64,
        delta_tx: u64,
        delta_rx: u64,
        delta_errors: u64,
        observed_tx: RefCell<Option<[u8; 2]>>,
    }

    impl SpiInfoProbe for MockInfoProbe {
        fn read_info_byte(
            &self,
            _dev_path: &Path,
            tx: [u8; 2],
            _max_bufsiz: usize,
        ) -> Result<InfoTransferResult, TransportError> {
            *self.observed_tx.borrow_mut() = Some(tx);
            if let Ok(res) = &self.result {
                bump_counter(&self.stats_dir.join("messages"), self.delta_messages);
                bump_counter(&self.stats_dir.join("transfers"), self.delta_transfers);
                bump_counter(&self.stats_dir.join("bytes"), self.delta_bytes);
                bump_counter(&self.stats_dir.join("bytes_tx"), self.delta_tx);
                bump_counter(&self.stats_dir.join("bytes_rx"), self.delta_rx);
                bump_counter(&self.stats_dir.join("errors"), self.delta_errors);
                let mut out = *res;
                out.opcode = tx[0];
                return Ok(out);
            }
            match &self.result {
                Err(TransportError::TimedOut { path, operation }) => {
                    Err(TransportError::TimedOut {
                        path: path.clone(),
                        operation: operation.clone(),
                    })
                }
                Err(TransportError::TransferLengthMismatch {
                    path,
                    expected,
                    actual,
                }) => Err(TransportError::TransferLengthMismatch {
                    path: path.clone(),
                    expected: *expected,
                    actual: *actual,
                }),
                _ => unreachable!(),
            }
        }
    }

    fn bump_counter(path: &Path, add: u64) {
        let cur: u64 = fs::read_to_string(path).unwrap().trim().parse().unwrap();
        fs::write(path, format!("{}\n", cur + add)).unwrap();
    }

    fn setup_mock_sysfs(label: &str, driver_name: Option<&str>, bufsiz: Option<&str>) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("elan7001_probe_test_{label}_{nonce}"));
        let sys = root.join("sys");
        let spi_real = sys.join("devices/spi-ELAN7001:00");
        let stats_dir = spi_real.join("statistics");
        fs::create_dir_all(&stats_dir).unwrap();
        fs::write(stats_dir.join("messages"), "775\n").unwrap();
        fs::write(stats_dir.join("transfers"), "1268\n").unwrap();
        fs::write(stats_dir.join("bytes"), "35293\n").unwrap();
        fs::write(stats_dir.join("bytes_tx"), "1522\n").unwrap();
        fs::write(stats_dir.join("bytes_rx"), "33771\n").unwrap();
        fs::write(stats_dir.join("errors"), "0\n").unwrap();
        fs::write(stats_dir.join("timedout"), "0\n").unwrap();

        if let Some(drv) = driver_name {
            let drv_dir = sys.join("bus/spi/drivers").join(drv);
            fs::create_dir_all(&drv_dir).unwrap();
            symlink(&drv_dir, spi_real.join("driver")).unwrap();
        }
        fs::create_dir_all(sys.join("bus/spi/devices")).unwrap();
        symlink(&spi_real, sys.join("bus/spi/devices/spi-ELAN7001:00")).unwrap();
        fs::create_dir_all(sys.join("class/spidev/spidev0.0")).unwrap();
        symlink(&spi_real, sys.join("class/spidev/spidev0.0/device")).unwrap();

        if let Some(b) = bufsiz {
            fs::create_dir_all(sys.join("module/spidev/parameters")).unwrap();
            fs::write(
                sys.join("module/spidev/parameters/bufsiz"),
                format!("{b}\n"),
            )
            .unwrap();
        }
        root
    }

    #[test]
    fn verifies_exact_info_probes_independently_for_0x03_0x08_0x09_0x0a() {
        for (opcode, raw_value) in [(0x03, 0x41), (0x08, 0x4F), (0x09, 0x4F), (0x0A, 0x20)] {
            let root = setup_mock_sysfs(&format!("ok_{opcode:02x}"), Some("spidev"), Some("4096"));
            let sys = root.join("sys");
            let stats_dir = sys.join("devices/spi-ELAN7001:00/statistics");
            let probe = MockInfoProbe {
                stats_dir,
                result: Ok(InfoTransferResult {
                    opcode,
                    raw_value,
                    bytes_transferred: 3,
                    elapsed: Duration::from_micros(120),
                    preflight_config: SpidevConfig {
                        mode32: 0,
                        bits_per_word: 8,
                        lsb_first: false,
                        max_speed_hz: 12_000_000,
                    },
                }),
                delta_messages: 1,
                delta_transfers: 2,
                delta_bytes: 3,
                delta_tx: 2,
                delta_rx: 1,
                delta_errors: 0,
                observed_tx: RefCell::new(None),
            };

            let report = run_stage1b_info_probe(
                &SysfsRoot::new(&sys),
                &Stage1aTargets::default(),
                &probe,
                [opcode, 0xFF],
                Duration::from_millis(50),
            )
            .expect("probe should succeed");

            assert_eq!(*probe.observed_tx.borrow(), Some([opcode, 0xFF]));
            assert_eq!(report.transfer.opcode, opcode);
            assert_eq!(report.transfer.raw_value, raw_value);
            assert_eq!(report.transfer.bytes_transferred, 3);
            assert!(report.delta_verification.exact_match);
            assert!(report.warnings.is_empty());

            let _ = fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn flags_delta_mismatch_and_slow_transfer_warning() {
        let root = setup_mock_sysfs("mismatch", Some("spidev"), Some("4096"));
        let sys = root.join("sys");
        let stats_dir = sys.join("devices/spi-ELAN7001:00/statistics");
        let probe = MockInfoProbe {
            stats_dir,
            result: Ok(InfoTransferResult {
                opcode: 0x08,
                raw_value: 0x00,
                bytes_transferred: 3,
                elapsed: Duration::from_millis(100),
                preflight_config: SpidevConfig {
                    mode32: 0,
                    bits_per_word: 8,
                    lsb_first: false,
                    max_speed_hz: 12_000_000,
                },
            }),
            delta_messages: 2,
            delta_transfers: 2,
            delta_bytes: 3,
            delta_tx: 2,
            delta_rx: 1,
            delta_errors: 1,
            observed_tx: RefCell::new(None),
        };

        let report = run_stage1b_info_probe(
            &SysfsRoot::new(&sys),
            &Stage1aTargets::default(),
            &probe,
            [0x08, 0xFF],
            Duration::from_millis(50),
        )
        .expect("report returns mismatch diagnostics");

        assert!(!report.delta_verification.exact_match);
        assert_eq!(report.delta_verification.mismatches.len(), 2);
        assert_eq!(report.warnings.len(), 1);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_wrong_driver_disallowed_opcode_and_propagates_timeout() {
        let root_wrong = setup_mock_sysfs("wrongdrv", Some("otherdrv"), Some("4096"));
        let probe_dummy = MockInfoProbe {
            stats_dir: root_wrong.join("sys/devices/spi-ELAN7001:00/statistics"),
            result: Err(TransportError::TimedOut {
                path: PathBuf::from("/dev/spidev0.0"),
                operation: "invoking SPI_IOC_MESSAGE(2)".to_string(),
            }),
            delta_messages: 0,
            delta_transfers: 0,
            delta_bytes: 0,
            delta_tx: 0,
            delta_rx: 0,
            delta_errors: 0,
            observed_tx: RefCell::new(None),
        };
        let err = run_stage1b_info_probe(
            &SysfsRoot::new(root_wrong.join("sys")),
            &Stage1aTargets::default(),
            &probe_dummy,
            [0x09, 0xFF],
            Duration::from_millis(50),
        )
        .unwrap_err();
        assert!(matches!(err, TransportError::SafetyCheckFailed { .. }));
        let _ = fs::remove_dir_all(&root_wrong);

        let root_ok = setup_mock_sysfs("timeout", Some("spidev"), Some("4096"));
        let err = run_stage1b_info_probe(
            &SysfsRoot::new(root_ok.join("sys")),
            &Stage1aTargets::default(),
            &probe_dummy,
            [0x0A, 0xFF],
            Duration::from_millis(50),
        )
        .unwrap_err();
        assert!(matches!(err, TransportError::TimedOut { .. }));

        // Disallowed opcode fails before touching sysfs or probe.
        *probe_dummy.observed_tx.borrow_mut() = None;
        let err = run_stage1b_info_probe(
            &SysfsRoot::new(root_ok.join("sys")),
            &Stage1aTargets::default(),
            &probe_dummy,
            [0x40, 0xFF],
            Duration::from_millis(50),
        )
        .unwrap_err();
        assert!(matches!(err, TransportError::SafetyCheckFailed { .. }));
        assert_eq!(*probe_dummy.observed_tx.borrow(), None);
        let _ = fs::remove_dir_all(&root_ok);
    }

    struct MockRegReadProbe {
        stats_dir: PathBuf,
        observed_cmds: RefCell<Vec<u8>>,
        response_map: [u8; 64],
        fail_on_reg: Option<u8>,
        elapsed: Duration,
    }

    impl SpiRegisterReadProbe for MockRegReadProbe {
        fn read_register_byte(
            &self,
            dev_path: &Path,
            reg: u8,
            _max_bufsiz: usize,
        ) -> Result<crate::spidev::RegisterTransferResult, TransportError> {
            let tx_cmd = reg | 0x40;
            self.observed_cmds.borrow_mut().push(tx_cmd);
            if self.fail_on_reg == Some(reg) {
                return Err(TransportError::TimedOut {
                    path: dev_path.to_path_buf(),
                    operation: format!("reading reg 0x{reg:02X}"),
                });
            }
            bump_counter(&self.stats_dir.join("messages"), 1);
            bump_counter(&self.stats_dir.join("transfers"), 2);
            bump_counter(&self.stats_dir.join("bytes"), 2);
            bump_counter(&self.stats_dir.join("bytes_tx"), 1);
            bump_counter(&self.stats_dir.join("bytes_rx"), 1);
            Ok(crate::spidev::RegisterTransferResult {
                reg,
                tx_cmd,
                raw_value: self.response_map[reg as usize],
                bytes_transferred: 2,
                elapsed: self.elapsed,
                preflight_config: SpidevConfig {
                    mode32: 0,
                    bits_per_word: 8,
                    lsb_first: false,
                    max_speed_hz: 12_000_000,
                },
            })
        }
    }

    #[test]
    fn stage1b_register_reads_enforce_readonly_address_and_exact_stats_delta() {
        let root = setup_mock_sysfs("regdump", Some("spidev"), Some("4096"));
        let stats_dir = root.join("sys/bus/spi/devices/spi-ELAN7001:00/statistics");
        let mut resp = [0u8; 64];
        resp[0x07] = 0x00;
        resp[0x17] = 0x12;

        let probe = MockRegReadProbe {
            stats_dir,
            observed_cmds: RefCell::new(Vec::new()),
            response_map: resp,
            fail_on_reg: None,
            elapsed: Duration::from_micros(90),
        };

        let report = run_stage1b_register_reads(
            &SysfsRoot::new(root.join("sys")),
            &Stage1aTargets::default(),
            &probe,
            &[0x07, 0x17],
            Duration::from_millis(50),
        )
        .unwrap();

        assert!(report.aborted.is_none());
        assert_eq!(report.requested_count, 2);
        assert_eq!(report.values, vec![(0x07, 0x00), (0x17, 0x12)]);
        assert_eq!(*probe.observed_cmds.borrow(), vec![0x47, 0x57]);
        assert!(report.delta_verification.exact_match);
        assert_eq!(report.stats_delta.messages, 2);
        assert_eq!(report.stats_delta.transfers, 4);
        assert_eq!(report.stats_delta.bytes_tx, 2);
        assert_eq!(report.stats_delta.bytes_rx, 2);

        let err = run_stage1b_register_reads(
            &SysfsRoot::new(root.join("sys")),
            &Stage1aTargets::default(),
            &probe,
            &[0x40],
            Duration::from_millis(50),
        )
        .unwrap_err();
        assert!(matches!(err, TransportError::SafetyCheckFailed { .. }));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn stage1b_register_reads_preserve_partial_values_and_stats_on_mid_dump_failure() {
        let root = setup_mock_sysfs("regdump_partial", Some("spidev"), Some("4096"));
        let stats_dir = root.join("sys/bus/spi/devices/spi-ELAN7001:00/statistics");
        let mut resp = [0u8; 64];
        resp[0x07] = 0xAA;
        resp[0x17] = 0xBB;

        let probe = MockRegReadProbe {
            stats_dir,
            observed_cmds: RefCell::new(Vec::new()),
            response_map: resp,
            fail_on_reg: Some(0x27),
            elapsed: Duration::from_millis(60),
        };

        let report = run_stage1b_register_reads(
            &SysfsRoot::new(root.join("sys")),
            &Stage1aTargets::default(),
            &probe,
            &[0x07, 0x17, 0x27, 0x28],
            Duration::from_millis(50),
        )
        .unwrap();

        assert_eq!(report.requested_count, 4);
        assert_eq!(report.values, vec![(0x07, 0xAA), (0x17, 0xBB)]);
        assert_eq!(report.warnings.len(), 2);
        assert!(report.delta_verification.exact_match);
        let abort = report.aborted.expect("expected mid-dump abort");
        assert_eq!(abort.reg, 0x27);
        assert_eq!(abort.attempted_index, 2);
        let _ = fs::remove_dir_all(&root);
    }
}
