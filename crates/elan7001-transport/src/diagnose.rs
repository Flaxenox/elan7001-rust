use std::path::PathBuf;

use crate::hid_descriptor::{parse_hid_report_descriptor, ParsedHidDescriptor, VendorFeatureMatch};
use crate::hidraw::{HidrawDeviceDetails, HidrawProbe};
use crate::spidev::{SpidevConfig, SpidevConfigProbe};
use crate::sysfs::{
    HidSysfsMetadata, SpiStatisticsDelta, SpiStatisticsSnapshot, SpiSysfsMetadata, SysfsRoot,
};

/// Targets inspected during Stage 1A zero-traffic diagnostics.
#[derive(Debug, Clone)]
pub struct Stage1aTargets {
    pub spidev_path: PathBuf,
    pub spidev_sysfs_name: String,
    pub expected_spi_device: String,
    pub expected_acpi_hid: String,
    pub hidraw_path: PathBuf,
    pub hidraw_sysfs_name: String,
    pub expected_hid_device: String,
    pub expected_vendor_usage_page: u16,
    pub expected_feature_report_id: u8,
}

impl Default for Stage1aTargets {
    fn default() -> Self {
        Self {
            spidev_path: PathBuf::from("/dev/spidev0.0"),
            spidev_sysfs_name: "spidev0.0".to_string(),
            expected_spi_device: "spi-ELAN7001:00".to_string(),
            expected_acpi_hid: "ELAN7001".to_string(),
            hidraw_path: PathBuf::from("/dev/hidraw5"),
            hidraw_sysfs_name: "hidraw5".to_string(),
            expected_hid_device: "0018:04F3:3128.0006".to_string(),
            expected_vendor_usage_page: 0xFF00,
            expected_feature_report_id: 0x0E,
        }
    }
}

impl Stage1aTargets {
    /// Discovers live `spidevX.Y` (e.g. `spidev1.0` on Arch when `spi0` is `spi-nor`)
    /// and companion `hidrawN` device nodes from `sysfs`, falling back to `default()`
    /// if a node is not currently bound.
    pub fn discover(sysfs: &SysfsRoot) -> Self {
        let mut targets = Self::default();
        if let Some(spidev_name) = sysfs.discover_spidev_for_spi_device(&targets.expected_spi_device)
        {
            targets.spidev_path = PathBuf::from("/dev").join(&spidev_name);
            targets.spidev_sysfs_name = spidev_name;
        }
        if let Some((hidraw_name, hid_device_name)) =
            sysfs.discover_hidraw_for_vid_pid(0x04F3, 0x3128)
        {
            targets.hidraw_path = PathBuf::from("/dev").join(&hidraw_name);
            targets.hidraw_sysfs_name = hidraw_name;
            targets.expected_hid_device = hid_device_name;
        }
        targets
    }
}

/// Complete structured output of a Stage 1A zero-traffic hardware diagnostic.
#[derive(Debug, Clone)]
pub struct Stage1aReport {
    pub spidev_node_exists: bool,
    pub hidraw_node_exists: bool,
    pub stats_before: Result<SpiStatisticsSnapshot, String>,
    pub spi_sysfs: Result<SpiSysfsMetadata, String>,
    pub spi_ioctl: Result<SpidevConfig, String>,
    pub hid_sysfs: Result<HidSysfsMetadata, String>,
    pub hid_ioctl: Result<HidrawDeviceDetails, String>,
    pub descriptor_source: Option<&'static str>,
    pub parsed_descriptor: Option<Result<ParsedHidDescriptor, String>>,
    pub vendor_feature_0e: Option<VendorFeatureMatch>,
    pub stats_after: Result<SpiStatisticsSnapshot, String>,
    pub stats_delta: Option<SpiStatisticsDelta>,
}

/// Runs Stage 1A zero-traffic inspection across sysfs, `spidev`, and `hidraw`.
pub fn run_stage1a_diagnose<S, H>(
    sysfs: &SysfsRoot,
    targets: &Stage1aTargets,
    spidev_probe: &S,
    hidraw_probe: &H,
) -> Stage1aReport
where
    S: SpidevConfigProbe,
    H: HidrawProbe,
{
    let spidev_node_exists = std::fs::symlink_metadata(&targets.spidev_path).is_ok();
    let hidraw_node_exists = std::fs::symlink_metadata(&targets.hidraw_path).is_ok();

    let stats_before = sysfs
        .read_spi_statistics(&targets.expected_spi_device)
        .map_err(|e| e.to_string());

    let spi_sysfs = sysfs
        .read_spi_metadata(
            &targets.spidev_sysfs_name,
            &targets.expected_spi_device,
            &targets.expected_acpi_hid,
        )
        .map_err(|e| e.to_string());

    let spi_ioctl = spidev_probe
        .probe_config(&targets.spidev_path)
        .map_err(|e| e.to_string());

    let hid_sysfs = sysfs
        .read_hid_metadata(&targets.hidraw_sysfs_name, &targets.expected_hid_device)
        .map_err(|e| e.to_string());

    let hid_ioctl = hidraw_probe
        .probe_hidraw(&targets.hidraw_path)
        .map_err(|e| e.to_string());

    // Prefer live HIDIOCGRDESC bytes if accessible; otherwise fall back to
    // read-only sysfs `report_descriptor` bytes.
    let (descriptor_source, raw_desc_bytes): (Option<&'static str>, Option<&[u8]>) =
        match &hid_ioctl {
            Ok(details) if !details.report_descriptor.is_empty() => (
                Some("hidraw ioctl (HIDIOCGRDESC)"),
                Some(&details.report_descriptor),
            ),
            _ => match &hid_sysfs {
                Ok(meta) => match &meta.report_descriptor {
                    Some(bytes) => (Some("sysfs report_descriptor"), Some(bytes.as_slice())),
                    None => (None, None),
                },
                Err(_) => (None, None),
            },
        };

    let parsed_descriptor =
        raw_desc_bytes.map(|b| parse_hid_report_descriptor(b).map_err(|e| e.to_string()));
    let vendor_feature_0e = parsed_descriptor
        .as_ref()
        .and_then(|res| res.as_ref().ok())
        .and_then(|parsed| {
            parsed.find_vendor_feature_report(
                targets.expected_vendor_usage_page,
                targets.expected_feature_report_id,
            )
        });

    let stats_after = sysfs
        .read_spi_statistics(&targets.expected_spi_device)
        .map_err(|e| e.to_string());

    let stats_delta = match (&stats_before, &stats_after) {
        (Ok(before), Ok(after)) => Some(before.diff(after)),
        _ => None,
    };

    Stage1aReport {
        spidev_node_exists,
        hidraw_node_exists,
        stats_before,
        spi_sysfs,
        spi_ioctl,
        hid_sysfs,
        hid_ioctl,
        descriptor_source,
        parsed_descriptor,
        vendor_feature_0e,
        stats_after,
        stats_delta,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::TransportError;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::Path;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct MockSpidevProbe(Result<SpidevConfig, TransportError>);
    impl SpidevConfigProbe for MockSpidevProbe {
        fn probe_config(&self, _dev_path: &Path) -> Result<SpidevConfig, TransportError> {
            match &self.0 {
                Ok(c) => Ok(*c),
                Err(TransportError::PermissionDenied { path, operation }) => {
                    Err(TransportError::PermissionDenied {
                        path: path.clone(),
                        operation: operation.clone(),
                    })
                }
                Err(_) => unreachable!(),
            }
        }
    }

    struct MockHidrawProbe(Result<HidrawDeviceDetails, TransportError>);
    impl HidrawProbe for MockHidrawProbe {
        fn probe_hidraw(&self, _dev_path: &Path) -> Result<HidrawDeviceDetails, TransportError> {
            match &self.0 {
                Ok(d) => Ok(d.clone()),
                Err(TransportError::PermissionDenied { path, operation }) => {
                    Err(TransportError::PermissionDenied {
                        path: path.clone(),
                        operation: operation.clone(),
                    })
                }
                Err(_) => unreachable!(),
            }
        }
    }

    #[test]
    fn runs_full_stage1a_diagnose_with_mocked_hardware() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("elan7001_diag_test_{nonce}"));
        let sys = root.join("sys");
        let dev = root.join("dev");
        fs::create_dir_all(&dev).unwrap();
        let spidev_node = dev.join("spidev0.0");
        let hidraw_node = dev.join("hidraw5");
        fs::write(&spidev_node, b"").unwrap();
        fs::write(&hidraw_node, b"").unwrap();

        let spi_real = sys.join("devices/spi-ELAN7001:00");
        fs::create_dir_all(spi_real.join("statistics")).unwrap();
        fs::write(spi_real.join("statistics/messages"), "10\n").unwrap();
        fs::write(spi_real.join("statistics/transfers"), "20\n").unwrap();
        fs::write(spi_real.join("statistics/bytes"), "100\n").unwrap();
        fs::write(spi_real.join("statistics/bytes_tx"), "40\n").unwrap();
        fs::write(spi_real.join("statistics/bytes_rx"), "60\n").unwrap();
        fs::write(spi_real.join("statistics/errors"), "0\n").unwrap();
        fs::write(spi_real.join("statistics/timedout"), "0\n").unwrap();
        fs::create_dir_all(sys.join("bus/spi/devices")).unwrap();
        symlink(&spi_real, sys.join("bus/spi/devices/spi-ELAN7001:00")).unwrap();
        fs::create_dir_all(sys.join("class/spidev/spidev0.0")).unwrap();
        symlink(&spi_real, sys.join("class/spidev/spidev0.0/device")).unwrap();

        let hid_real = sys.join("devices/0018:04F3:3128.0006");
        fs::create_dir_all(&hid_real).unwrap();
        fs::write(
            hid_real.join("uevent"),
            "HID_ID=0018:000004F3:00003128\nHID_NAME=ASUE1301:00 04F3:3128\n",
        )
        .unwrap();
        fs::create_dir_all(sys.join("bus/hid/devices")).unwrap();
        symlink(&hid_real, sys.join("bus/hid/devices/0018:04F3:3128.0006")).unwrap();
        fs::create_dir_all(sys.join("class/hidraw/hidraw5")).unwrap();
        symlink(&hid_real, sys.join("class/hidraw/hidraw5/device")).unwrap();

        let desc_bytes = vec![
            0x06, 0x00, 0xff, 0x09, 0x01, 0xa1, 0x01, 0x85, 0x0e, 0x09, 0xc5, 0x15, 0x00, 0x26,
            0xff, 0x00, 0x75, 0x08, 0x95, 0x04, 0xb1, 0x02, 0xc0,
        ];

        let targets = Stage1aTargets {
            spidev_path: spidev_node,
            hidraw_path: hidraw_node,
            ..Stage1aTargets::default()
        };

        let report = run_stage1a_diagnose(
            &SysfsRoot::new(&sys),
            &targets,
            &MockSpidevProbe(Ok(SpidevConfig {
                mode32: 0,
                bits_per_word: 8,
                lsb_first: false,
                max_speed_hz: 8_000_000,
            })),
            &MockHidrawProbe(Ok(HidrawDeviceDetails {
                bustype: 0x18,
                vendor: 0x04F3,
                product: 0x3128,
                report_descriptor: desc_bytes,
            })),
        );

        assert!(report.spidev_node_exists);
        assert!(report.hidraw_node_exists);
        assert!(report.spi_ioctl.is_ok());
        assert!(report.hid_ioctl.is_ok());
        assert!(report.vendor_feature_0e.is_some());
        assert!(report.stats_delta.unwrap().is_zero_traffic());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn preserves_permission_denied_and_not_found_errors_without_masking() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("elan7001_diag_perm_{nonce}"));
        let sys = root.join("sys");
        fs::create_dir_all(&sys).unwrap();

        let targets = Stage1aTargets {
            spidev_path: root.join("dev/missing_spidev"),
            hidraw_path: root.join("dev/missing_hidraw"),
            ..Stage1aTargets::default()
        };

        let report = run_stage1a_diagnose(
            &SysfsRoot::new(&sys),
            &targets,
            &MockSpidevProbe(Err(TransportError::PermissionDenied {
                path: targets.spidev_path.clone(),
                operation: "opening spidev read-only".to_string(),
            })),
            &MockHidrawProbe(Err(TransportError::PermissionDenied {
                path: targets.hidraw_path.clone(),
                operation: "opening hidraw read-only".to_string(),
            })),
        );

        assert!(!report.spidev_node_exists);
        assert!(!report.hidraw_node_exists);
        assert!(report.spi_ioctl.unwrap_err().contains("permission denied"));
        assert!(report.hid_ioctl.unwrap_err().contains("permission denied"));

        let _ = fs::remove_dir_all(&root);
    }
}
