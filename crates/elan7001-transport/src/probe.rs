use std::path::PathBuf;
use std::time::Duration;

use crate::diagnose::Stage1aTargets;
use crate::error::TransportError;
use crate::spidev::{SpiStatusProbe, StatusTransferResult};
use crate::sysfs::{SpiStatisticsDelta, SpiStatisticsSnapshot, SpiSysfsMetadata, SysfsRoot};

/// Expected vs. observed SPI statistics delta verification for Stage 1B Phase 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusDeltaVerification {
    pub expected_messages: u64,
    pub expected_transfers: u64,
    pub expected_bytes: u64,
    pub expected_tx: u64,
    pub expected_rx: u64,
    pub exact_match: bool,
    pub mismatches: Vec<String>,
}

impl StatusDeltaVerification {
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

/// Complete report of a gated Stage 1B Phase 1 `0x03` SPI status probe.
#[derive(Debug, Clone)]
pub struct Stage1bStatusReport {
    pub spidev_path: PathBuf,
    pub spi_sysfs: SpiSysfsMetadata,
    pub stats_before: SpiStatisticsSnapshot,
    pub transfer: StatusTransferResult,
    pub stats_after: SpiStatisticsSnapshot,
    pub stats_delta: SpiStatisticsDelta,
    pub delta_verification: StatusDeltaVerification,
    pub warnings: Vec<String>,
}

/// Runs **only** the Stage 1B Phase 1 `0x03` SPI status probe after validating
/// sysfs topology, `spidev` driver binding, and `spidev.bufsiz`.
pub fn run_stage1b_status_probe<P: SpiStatusProbe>(
    sysfs: &SysfsRoot,
    targets: &Stage1aTargets,
    probe: &P,
    tx: [u8; 2],
    timeout_warn_threshold: Duration,
) -> Result<Stage1bStatusReport, TransportError> {
    if tx[0] != 0x03 {
        return Err(TransportError::SafetyCheckFailed {
            detail: format!(
                "Stage 1B Phase 1 permits only 0x03 status opcode, got 0x{:02X}",
                tx[0]
            ),
        });
    }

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

    let stats_before = sysfs.read_spi_statistics(&targets.expected_spi_device)?;

    let transfer = probe.read_status_0x03(&targets.spidev_path, tx, bufsiz)?;

    let stats_after = sysfs.read_spi_statistics(&targets.expected_spi_device)?;
    let stats_delta = stats_before.diff(&stats_after);
    let delta_verification =
        StatusDeltaVerification::verify(1, 2, tx.len() as u64, 1, &stats_delta);

    let mut warnings = Vec::new();
    if transfer.elapsed > timeout_warn_threshold {
        warnings.push(format!(
            "SPI_IOC_MESSAGE(2) took {:?} (exceeded {:?} threshold)",
            transfer.elapsed, timeout_warn_threshold
        ));
    }

    Ok(Stage1bStatusReport {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spidev::SpidevConfig;
    use std::cell::RefCell;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::Path;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct MockStatusProbe {
        stats_dir: PathBuf,
        result: Result<StatusTransferResult, TransportError>,
        delta_messages: u64,
        delta_transfers: u64,
        delta_bytes: u64,
        delta_tx: u64,
        delta_rx: u64,
        delta_errors: u64,
        observed_tx: RefCell<Option<[u8; 2]>>,
    }

    impl SpiStatusProbe for MockStatusProbe {
        fn read_status_0x03(
            &self,
            _dev_path: &Path,
            tx: [u8; 2],
            _max_bufsiz: usize,
        ) -> Result<StatusTransferResult, TransportError> {
            *self.observed_tx.borrow_mut() = Some(tx);
            if let Ok(res) = &self.result {
                bump_counter(&self.stats_dir.join("messages"), self.delta_messages);
                bump_counter(&self.stats_dir.join("transfers"), self.delta_transfers);
                bump_counter(&self.stats_dir.join("bytes"), self.delta_bytes);
                bump_counter(&self.stats_dir.join("bytes_tx"), self.delta_tx);
                bump_counter(&self.stats_dir.join("bytes_rx"), self.delta_rx);
                bump_counter(&self.stats_dir.join("errors"), self.delta_errors);
                return Ok(*res);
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
    fn verifies_exact_0x03_status_probe_and_delta() {
        let root = setup_mock_sysfs("ok", Some("spidev"), Some("4096"));
        let sys = root.join("sys");
        let stats_dir = sys.join("devices/spi-ELAN7001:00/statistics");
        let probe = MockStatusProbe {
            stats_dir,
            result: Ok(StatusTransferResult {
                raw_status: 0x81,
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

        let report = run_stage1b_status_probe(
            &SysfsRoot::new(&sys),
            &Stage1aTargets::default(),
            &probe,
            [0x03, 0xFF],
            Duration::from_millis(50),
        )
        .expect("probe should succeed");

        assert_eq!(*probe.observed_tx.borrow(), Some([0x03, 0xFF]));
        assert_eq!(report.transfer.raw_status, 0x81);
        assert_eq!(report.transfer.bytes_transferred, 3);
        assert!(report.delta_verification.exact_match);
        assert!(report.warnings.is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn flags_delta_mismatch_and_slow_transfer_warning() {
        let root = setup_mock_sysfs("mismatch", Some("spidev"), Some("4096"));
        let sys = root.join("sys");
        let stats_dir = sys.join("devices/spi-ELAN7001:00/statistics");
        let probe = MockStatusProbe {
            stats_dir,
            result: Ok(StatusTransferResult {
                raw_status: 0x00,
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

        let report = run_stage1b_status_probe(
            &SysfsRoot::new(&sys),
            &Stage1aTargets::default(),
            &probe,
            [0x03, 0xFF],
            Duration::from_millis(50),
        )
        .expect("report returns mismatch diagnostics");

        assert!(!report.delta_verification.exact_match);
        assert_eq!(report.delta_verification.mismatches.len(), 2);
        assert_eq!(report.warnings.len(), 1);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_wrong_driver_and_propagates_timeout() {
        let root_wrong = setup_mock_sysfs("wrongdrv", Some("otherdrv"), Some("4096"));
        let probe_dummy = MockStatusProbe {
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
        let err = run_stage1b_status_probe(
            &SysfsRoot::new(root_wrong.join("sys")),
            &Stage1aTargets::default(),
            &probe_dummy,
            [0x03, 0xFF],
            Duration::from_millis(50),
        )
        .unwrap_err();
        assert!(matches!(err, TransportError::SafetyCheckFailed { .. }));
        let _ = fs::remove_dir_all(&root_wrong);

        let root_ok = setup_mock_sysfs("timeout", Some("spidev"), Some("4096"));
        let err = run_stage1b_status_probe(
            &SysfsRoot::new(root_ok.join("sys")),
            &Stage1aTargets::default(),
            &probe_dummy,
            [0x03, 0xFF],
            Duration::from_millis(50),
        )
        .unwrap_err();
        assert!(matches!(err, TransportError::TimedOut { .. }));
        let _ = fs::remove_dir_all(&root_ok);
    }
}
