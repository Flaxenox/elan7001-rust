use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::error::TransportError;

/// Provides read-only access to Linux `/sys` metadata (overridable for tests).
#[derive(Debug, Clone)]
pub struct SysfsRoot {
    root: PathBuf,
}

impl Default for SysfsRoot {
    fn default() -> Self {
        Self::new("/sys")
    }
}

impl SysfsRoot {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Reads SPI topology and ACPI/PCI metadata for the given `spidev` node name
    /// (for example `"spidev0.0"`).
    pub fn read_spi_metadata(
        &self,
        spidev_name: &str,
        expected_spi_device: &str,
        expected_acpi_hid: &str,
    ) -> Result<SpiSysfsMetadata, TransportError> {
        let class_dir = self.root.join("class/spidev").join(spidev_name);
        if !class_dir.exists() {
            return Err(TransportError::NotFound { path: class_dir });
        }

        let dev_link = class_dir.join("device");
        let resolved_spi_path = resolve_symlink_target(&dev_link)?;
        let resolved_spi_name = basename_string(&resolved_spi_path)?;

        if resolved_spi_name != expected_spi_device {
            return Err(TransportError::UnexpectedTarget {
                path: dev_link,
                expected: expected_spi_device.to_string(),
                actual: resolved_spi_name,
            });
        }

        let spi_bus_dir = self.root.join("bus/spi/devices").join(expected_spi_device);
        let spi_dir = if spi_bus_dir.exists() {
            spi_bus_dir
        } else {
            resolved_spi_path.clone()
        };

        let driver = read_optional_symlink_basename(&spi_dir.join("driver"))?;
        let modalias = read_optional_trimmed(&spi_dir.join("modalias"))?;
        let driver_override = read_optional_trimmed(&spi_dir.join("driver_override"))?;

        let bufsiz_path = self.root.join("module/spidev/parameters/bufsiz");
        let bufsiz = read_optional_trimmed(&bufsiz_path)?
            .map(|s| {
                s.parse::<usize>().map_err(|e| TransportError::ParseError {
                    context: bufsiz_path.display().to_string(),
                    detail: e.to_string(),
                })
            })
            .transpose()?;

        let acpi_dir = self
            .root
            .join("bus/acpi/devices")
            .join(format!("{expected_acpi_hid}:00"));
        let acpi = if acpi_dir.exists() {
            Some(AcpiDeviceMetadata {
                sysfs_dir: acpi_dir.clone(),
                hid: read_optional_trimmed(&acpi_dir.join("hid"))?,
                modalias: read_optional_trimmed(&acpi_dir.join("modalias"))?,
                acpi_path: read_optional_trimmed(&acpi_dir.join("path"))?,
                status: read_optional_trimmed(&acpi_dir.join("status"))?
                    .map(|s| {
                        s.parse::<u32>().map_err(|e| TransportError::ParseError {
                            context: acpi_dir.join("status").display().to_string(),
                            detail: e.to_string(),
                        })
                    })
                    .transpose()?,
                physical_node_name: read_optional_symlink_basename(
                    &acpi_dir.join("physical_node"),
                )?,
            })
        } else {
            None
        };

        let controller_uevent = read_pci_controller_uevent(&resolved_spi_path)?;

        Ok(SpiSysfsMetadata {
            spidev_name: spidev_name.to_string(),
            resolved_spi_name,
            resolved_spi_path,
            driver,
            modalias,
            driver_override,
            spidev_bufsiz: bufsiz,
            acpi,
            controller_uevent,
        })
    }

    /// Snapshots counters from `<sys>/bus/spi/devices/<spi_device>/statistics/`.
    pub fn read_spi_statistics(
        &self,
        spi_device_name: &str,
    ) -> Result<SpiStatisticsSnapshot, TransportError> {
        let stats_dir = self
            .root
            .join("bus/spi/devices")
            .join(spi_device_name)
            .join("statistics");
        if !stats_dir.exists() {
            return Err(TransportError::NotFound { path: stats_dir });
        }

        let mut counters = BTreeMap::new();
        let entries = fs::read_dir(&stats_dir)
            .map_err(|e| TransportError::from_io(&stats_dir, "reading SPI statistics dir", e))?;
        for entry in entries {
            let entry = entry.map_err(|e| {
                TransportError::from_io(&stats_dir, "iterating SPI statistics dir", e)
            })?;
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let raw = fs::read_to_string(&path)
                .map_err(|e| TransportError::from_io(&path, "reading SPI statistic", e))?;
            let val = raw
                .trim()
                .parse::<u64>()
                .map_err(|e| TransportError::ParseError {
                    context: path.display().to_string(),
                    detail: e.to_string(),
                })?;
            counters.insert(name.to_string(), val);
        }

        Ok(SpiStatisticsSnapshot { counters })
    }

    /// Reads HID topology and raw descriptor bytes from sysfs for `<hidraw_name>`
    /// (for example `"hidraw5"`).
    pub fn read_hid_metadata(
        &self,
        hidraw_name: &str,
        expected_hid_device: &str,
    ) -> Result<HidSysfsMetadata, TransportError> {
        let class_dir = self.root.join("class/hidraw").join(hidraw_name);
        if !class_dir.exists() {
            return Err(TransportError::NotFound { path: class_dir });
        }

        let dev_link = class_dir.join("device");
        let resolved_hid_path = resolve_symlink_target(&dev_link)?;
        let resolved_hid_name = basename_string(&resolved_hid_path)?;

        if resolved_hid_name != expected_hid_device {
            return Err(TransportError::UnexpectedTarget {
                path: dev_link,
                expected: expected_hid_device.to_string(),
                actual: resolved_hid_name,
            });
        }

        let hid_bus_dir = self.root.join("bus/hid/devices").join(expected_hid_device);
        let hid_dir = if hid_bus_dir.exists() {
            hid_bus_dir
        } else {
            resolved_hid_path.clone()
        };

        let driver = read_optional_symlink_basename(&hid_dir.join("driver"))?;
        let uevent_raw = read_optional_trimmed(&hid_dir.join("uevent"))?.unwrap_or_default();
        let uevent = parse_uevent(&uevent_raw);

        let report_descriptor_path = hid_dir.join("report_descriptor");
        let report_descriptor = if report_descriptor_path.exists() {
            Some(fs::read(&report_descriptor_path).map_err(|e| {
                TransportError::from_io(
                    &report_descriptor_path,
                    "reading sysfs HID report_descriptor",
                    e,
                )
            })?)
        } else {
            None
        };

        Ok(HidSysfsMetadata {
            hidraw_name: hidraw_name.to_string(),
            resolved_hid_name,
            resolved_hid_path,
            driver,
            hid_id: uevent.get("HID_ID").cloned(),
            hid_name: uevent.get("HID_NAME").cloned(),
            modalias: uevent.get("MODALIAS").cloned(),
            report_descriptor,
        })
    }

    /// Discovers the `spidev` node name (e.g. `"spidev1.0"`) currently bound to
    /// `expected_spi_device` (e.g. `"spi-ELAN7001:00"`) by inspecting
    /// `<sys>/class/spidev/*/device`.
    pub fn discover_spidev_for_spi_device(&self, expected_spi_device: &str) -> Option<String> {
        let class_root = self.root.join("class/spidev");
        let entries = fs::read_dir(class_root).ok()?;
        let mut candidates: Vec<String> = entries
            .filter_map(|e| e.ok())
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        candidates.sort();
        for name in candidates {
            let dev_link = self.root.join("class/spidev").join(&name).join("device");
            if let Ok(target) = resolve_symlink_target(&dev_link) {
                if basename_string(&target).ok().as_deref() == Some(expected_spi_device) {
                    return Some(name);
                }
            }
        }
        None
    }

    /// Discovers `(hidraw_name, resolved_hid_device_name)` (e.g.
    /// `("hidraw5", "0018:04F3:3128.0006")`) matching `expected_vid:expected_pid`
    /// by inspecting `<sys>/class/hidraw/*/device/uevent`.
    pub fn discover_hidraw_for_vid_pid(
        &self,
        expected_vid: u16,
        expected_pid: u16,
    ) -> Option<(String, String)> {
        let class_root = self.root.join("class/hidraw");
        let entries = fs::read_dir(class_root).ok()?;
        let mut candidates: Vec<String> = entries
            .filter_map(|e| e.ok())
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        candidates.sort();
        for name in candidates {
            let dev_link = self.root.join("class/hidraw").join(&name).join("device");
            let Ok(target) = resolve_symlink_target(&dev_link) else {
                continue;
            };
            let Ok(resolved_name) = basename_string(&target) else {
                continue;
            };
            let Ok(Some(uevent_raw)) = read_optional_trimmed(&target.join("uevent")) else {
                continue;
            };
            let uevent = parse_uevent(&uevent_raw);
            if let Some(hid_id) = uevent.get("HID_ID") {
                if let Some((_bus, vid, pid)) = parse_hid_id(hid_id) {
                    if vid == expected_vid && pid == expected_pid {
                        return Some((name, resolved_name));
                    }
                }
            }
        }
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpiDeviceMetadata {
    pub sysfs_dir: PathBuf,
    pub hid: Option<String>,
    pub modalias: Option<String>,
    pub acpi_path: Option<String>,
    pub status: Option<u32>,
    pub physical_node_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpiSysfsMetadata {
    pub spidev_name: String,
    pub resolved_spi_name: String,
    pub resolved_spi_path: PathBuf,
    pub driver: Option<String>,
    pub modalias: Option<String>,
    pub driver_override: Option<String>,
    pub spidev_bufsiz: Option<usize>,
    pub acpi: Option<AcpiDeviceMetadata>,
    pub controller_uevent: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HidSysfsMetadata {
    pub hidraw_name: String,
    pub resolved_hid_name: String,
    pub resolved_hid_path: PathBuf,
    pub driver: Option<String>,
    pub hid_id: Option<String>,
    pub hid_name: Option<String>,
    pub modalias: Option<String>,
    pub report_descriptor: Option<Vec<u8>>,
}

impl HidSysfsMetadata {
    /// Parses `HID_ID` (format `BBBB:VVVVVVVV:PPPPPPPP`) and checks whether it
    /// matches `expected_vid` and `expected_pid`.
    pub fn matches_vid_pid(&self, expected_vid: u16, expected_pid: u16) -> Option<bool> {
        let (_, vid, pid) = parse_hid_id(self.hid_id.as_deref()?)?;
        Some(vid == expected_vid && pid == expected_pid)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SpiStatisticsSnapshot {
    pub counters: BTreeMap<String, u64>,
}

impl SpiStatisticsSnapshot {
    pub fn get(&self, key: &str) -> u64 {
        self.counters.get(key).copied().unwrap_or(0)
    }

    pub fn non_zero_histogram_buckets(&self) -> Vec<(&str, u64)> {
        self.counters
            .iter()
            .filter(|(k, v)| k.starts_with("transfer_bytes_histo_") && **v > 0)
            .map(|(k, v)| (k.as_str(), *v))
            .collect()
    }

    /// Computes counter deltas between `self` (before) and `after`.
    pub fn diff(&self, after: &Self) -> SpiStatisticsDelta {
        let mut deltas = BTreeMap::new();
        for (k, after_val) in &after.counters {
            let before_val = self.get(k);
            let delta = after_val.saturating_sub(before_val);
            if delta > 0 {
                deltas.insert(k.clone(), delta);
            }
        }
        SpiStatisticsDelta {
            messages: after.get("messages").saturating_sub(self.get("messages")),
            transfers: after.get("transfers").saturating_sub(self.get("transfers")),
            bytes: after.get("bytes").saturating_sub(self.get("bytes")),
            bytes_tx: after.get("bytes_tx").saturating_sub(self.get("bytes_tx")),
            bytes_rx: after.get("bytes_rx").saturating_sub(self.get("bytes_rx")),
            errors: after.get("errors").saturating_sub(self.get("errors")),
            timedout: after.get("timedout").saturating_sub(self.get("timedout")),
            non_zero_deltas: deltas,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpiStatisticsDelta {
    pub messages: u64,
    pub transfers: u64,
    pub bytes: u64,
    pub bytes_tx: u64,
    pub bytes_rx: u64,
    pub errors: u64,
    pub timedout: u64,
    pub non_zero_deltas: BTreeMap<String, u64>,
}

impl SpiStatisticsDelta {
    pub fn is_zero_traffic(&self) -> bool {
        self.messages == 0
            && self.transfers == 0
            && self.bytes == 0
            && self.bytes_tx == 0
            && self.bytes_rx == 0
            && self.errors == 0
            && self.timedout == 0
            && self.non_zero_deltas.is_empty()
    }
}

/// Parses a Linux sysfs `HID_ID` string (`BBBB:VVVVVVVV:PPPPPPPP`) into `(bustype, vid, pid)`.
pub fn parse_hid_id(raw: &str) -> Option<(u32, u16, u16)> {
    let mut parts = raw.trim().split(':');
    let bus_str = parts.next()?;
    let vid_str = parts.next()?;
    let pid_str = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let bus = u32::from_str_radix(bus_str, 16).ok()?;
    let vid = u32::from_str_radix(vid_str, 16).ok()?;
    let pid = u32::from_str_radix(pid_str, 16).ok()?;
    Some((bus, u16::try_from(vid).ok()?, u16::try_from(pid).ok()?))
}

/// Parses `KEY=VALUE` lines from a Linux sysfs `uevent` file.
pub fn parse_uevent(raw: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            map.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    map
}

fn resolve_symlink_target(link_path: &Path) -> Result<PathBuf, TransportError> {
    match fs::canonicalize(link_path) {
        Ok(canonical) => Ok(canonical),
        Err(err) => Err(TransportError::from_io(
            link_path,
            "resolving sysfs symlink",
            err,
        )),
    }
}

fn basename_string(path: &Path) -> Result<String, TransportError> {
    path.file_name()
        .and_then(|n| n.to_str())
        .map(ToOwned::to_owned)
        .ok_or_else(|| TransportError::ParseError {
            context: path.display().to_string(),
            detail: "path has no valid UTF-8 filename".to_string(),
        })
}

fn read_optional_symlink_basename(link_path: &Path) -> Result<Option<String>, TransportError> {
    if !link_path.exists() && fs::symlink_metadata(link_path).is_err() {
        return Ok(None);
    }
    let target = fs::read_link(link_path)
        .map_err(|e| TransportError::from_io(link_path, "reading sysfs symlink", e))?;
    Ok(Some(basename_string(&target)?))
}

fn read_optional_trimmed(path: &Path) -> Result<Option<String>, TransportError> {
    if !path.exists() {
        return Ok(None);
    }
    let content = fs::read_to_string(path)
        .map_err(|e| TransportError::from_io(path, "reading sysfs attribute", e))?;
    Ok(Some(content.trim().to_string()))
}

fn read_pci_controller_uevent(
    resolved_spi_path: &Path,
) -> Result<BTreeMap<String, String>, TransportError> {
    // Typical path: .../pxa2xx-spi.3/spi_master/spi0/spi-ELAN7001:00
    // Ancestor 4 levels up is the PCI device directory (0000:00:1e.2).
    for ancestor in resolved_spi_path.ancestors().skip(1).take(6) {
        let uevent_path = ancestor.join("uevent");
        if let Some(raw) = read_optional_trimmed(&uevent_path)? {
            let parsed = parse_uevent(&raw);
            if parsed.contains_key("PCI_ID")
                || parsed.get("DRIVER").is_some_and(|d| d == "intel-lpss")
            {
                return Ok(parsed);
            }
        }
    }
    Ok(BTreeMap::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!("elan7001_test_{label}_{nonce}"));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn parses_mocked_spi_and_hid_sysfs_tree() {
        let tmp = TempDir::new("sysfs");
        let sys = &tmp.path;

        // Build mocked PCI/SPI hierarchy
        let pci_dir = sys.join("devices/pci0000:00/0000:00:1e.2");
        let spi_dev_real = pci_dir.join("pxa2xx-spi.3/spi_master/spi0/spi-ELAN7001:00");
        let stats_dir = spi_dev_real.join("statistics");
        fs::create_dir_all(&stats_dir).unwrap();
        fs::write(
            pci_dir.join("uevent"),
            "DRIVER=intel-lpss\nPCI_ID=8086:A0AA\nPCI_SUBSYS_ID=1043:17D2\n",
        )
        .unwrap();

        let spidev_driver = sys.join("bus/spi/drivers/spidev");
        fs::create_dir_all(&spidev_driver).unwrap();
        symlink(&spidev_driver, spi_dev_real.join("driver")).unwrap();
        fs::write(spi_dev_real.join("modalias"), "acpi:ELAN7001:\n").unwrap();
        fs::write(spi_dev_real.join("driver_override"), "spidev\n").unwrap();
        fs::write(stats_dir.join("messages"), "775\n").unwrap();
        fs::write(stats_dir.join("transfers"), "1268\n").unwrap();
        fs::write(stats_dir.join("bytes"), "35293\n").unwrap();
        fs::write(stats_dir.join("bytes_tx"), "1522\n").unwrap();
        fs::write(stats_dir.join("bytes_rx"), "33771\n").unwrap();
        fs::write(stats_dir.join("errors"), "0\n").unwrap();
        fs::write(stats_dir.join("timedout"), "0\n").unwrap();
        fs::write(stats_dir.join("transfer_bytes_histo_4096-8191"), "8\n").unwrap();

        fs::create_dir_all(sys.join("bus/spi/devices")).unwrap();
        symlink(&spi_dev_real, sys.join("bus/spi/devices/spi-ELAN7001:00")).unwrap();

        fs::create_dir_all(sys.join("class/spidev/spidev0.0")).unwrap();
        symlink(&spi_dev_real, sys.join("class/spidev/spidev0.0/device")).unwrap();

        fs::create_dir_all(sys.join("module/spidev/parameters")).unwrap();
        fs::write(sys.join("module/spidev/parameters/bufsiz"), "4096\n").unwrap();

        let acpi_dir = sys.join("bus/acpi/devices/ELAN7001:00");
        fs::create_dir_all(&acpi_dir).unwrap();
        fs::write(acpi_dir.join("hid"), "ELAN7001\n").unwrap();
        fs::write(acpi_dir.join("modalias"), "acpi:ELAN7001:\n").unwrap();
        fs::write(acpi_dir.join("path"), "\\_SB_.PC00.SPI0.FPRT\n").unwrap();
        fs::write(acpi_dir.join("status"), "15\n").unwrap();
        symlink(&spi_dev_real, acpi_dir.join("physical_node")).unwrap();

        // Build mocked HID hierarchy
        let hid_real = sys.join("devices/i2c/0018:04F3:3128.0006");
        let hid_driver = sys.join("bus/hid/drivers/hid-multitouch");
        fs::create_dir_all(&hid_real).unwrap();
        fs::create_dir_all(&hid_driver).unwrap();
        symlink(&hid_driver, hid_real.join("driver")).unwrap();
        fs::write(
            hid_real.join("uevent"),
            "DRIVER=hid-multitouch\nHID_ID=0018:000004F3:00003128\nHID_NAME=ASUE1301:00 04F3:3128\nMODALIAS=hid:b0018g0004v000004F3p00003128\n",
        )
        .unwrap();
        fs::write(hid_real.join("report_descriptor"), [0x06, 0x00, 0xff]).unwrap();
        fs::create_dir_all(sys.join("bus/hid/devices")).unwrap();
        symlink(&hid_real, sys.join("bus/hid/devices/0018:04F3:3128.0006")).unwrap();
        fs::create_dir_all(sys.join("class/hidraw/hidraw5")).unwrap();
        symlink(&hid_real, sys.join("class/hidraw/hidraw5/device")).unwrap();

        let root = SysfsRoot::new(sys);
        let spi_meta = root
            .read_spi_metadata("spidev0.0", "spi-ELAN7001:00", "ELAN7001")
            .expect("spi metadata");
        assert_eq!(spi_meta.resolved_spi_name, "spi-ELAN7001:00");
        assert_eq!(spi_meta.driver.as_deref(), Some("spidev"));
        assert_eq!(spi_meta.spidev_bufsiz, Some(4096));
        assert_eq!(
            spi_meta.controller_uevent.get("PCI_ID").map(String::as_str),
            Some("8086:A0AA")
        );
        let acpi = spi_meta.acpi.expect("acpi");
        assert_eq!(acpi.status, Some(15));
        assert_eq!(acpi.acpi_path.as_deref(), Some("\\_SB_.PC00.SPI0.FPRT"));

        let stats_before = root.read_spi_statistics("spi-ELAN7001:00").unwrap();
        let stats_after = root.read_spi_statistics("spi-ELAN7001:00").unwrap();
        let delta = stats_before.diff(&stats_after);
        assert!(delta.is_zero_traffic());
        assert_eq!(
            stats_before.non_zero_histogram_buckets(),
            vec![("transfer_bytes_histo_4096-8191", 8)]
        );

        let hid_meta = root
            .read_hid_metadata("hidraw5", "0018:04F3:3128.0006")
            .expect("hid metadata");
        assert_eq!(hid_meta.driver.as_deref(), Some("hid-multitouch"));
        assert_eq!(hid_meta.hid_id.as_deref(), Some("0018:000004F3:00003128"));
        assert_eq!(hid_meta.report_descriptor, Some(vec![0x06, 0x00, 0xff]));
    }

    #[test]
    fn detects_unexpected_target_and_non_zero_stats_delta() {
        let tmp = TempDir::new("mismatch");
        let sys = &tmp.path;
        let other = sys.join("devices/spi9.0");
        fs::create_dir_all(&other).unwrap();
        fs::create_dir_all(sys.join("class/spidev/spidev0.0")).unwrap();
        symlink(&other, sys.join("class/spidev/spidev0.0/device")).unwrap();

        let root = SysfsRoot::new(sys);
        let err = root
            .read_spi_metadata("spidev0.0", "spi-ELAN7001:00", "ELAN7001")
            .unwrap_err();
        assert!(matches!(err, TransportError::UnexpectedTarget { .. }));

        let mut before = SpiStatisticsSnapshot::default();
        before.counters.insert("messages".to_string(), 10);
        let mut after = SpiStatisticsSnapshot::default();
        after.counters.insert("messages".to_string(), 11);
        after.counters.insert("bytes".to_string(), 3);
        let delta = before.diff(&after);
        assert!(!delta.is_zero_traffic());
        assert_eq!(delta.messages, 1);
        assert_eq!(delta.bytes, 3);

        // Even with bytes == 0, non-byte counter changes must fail is_zero_traffic().
        let mut before_sync = SpiStatisticsSnapshot::default();
        before_sync.counters.insert("spi_sync".to_string(), 5);
        let mut after_sync = SpiStatisticsSnapshot::default();
        after_sync.counters.insert("spi_sync".to_string(), 6);
        assert!(!before_sync.diff(&after_sync).is_zero_traffic());
    }

    #[test]
    fn parses_hid_id_and_rejects_malformed_values() {
        assert_eq!(
            parse_hid_id("0018:000004F3:00003128"),
            Some((0x18, 0x04F3, 0x3128))
        );
        assert_eq!(parse_hid_id("0018:04F3:3128:extra"), None);
        assert_eq!(parse_hid_id("0018:00010000:00003128"), None);
        assert_eq!(parse_hid_id("not_hex:04F3:3128"), None);
    }

    #[test]
    fn discovers_dynamic_spidev_bus_number_and_hidraw_node() {
        let tmp = TempDir::new("discover");
        let sys = &tmp.path;

        let spi_real = sys.join("devices/pci0000:00/0000:00:1e.2/pxa2xx-spi.3/spi_master/spi1/spi-ELAN7001:00");
        fs::create_dir_all(&spi_real).unwrap();
        fs::create_dir_all(sys.join("class/spidev/spidev1.0")).unwrap();
        symlink(&spi_real, sys.join("class/spidev/spidev1.0/device")).unwrap();

        let hid_real = sys.join("devices/i2c/0018:04F3:3128.0009");
        fs::create_dir_all(&hid_real).unwrap();
        fs::write(
            hid_real.join("uevent"),
            "HID_ID=0018:000004F3:00003128\nHID_NAME=ASUE1301:00 04F3:3128\n",
        )
        .unwrap();
        fs::create_dir_all(sys.join("class/hidraw/hidraw7")).unwrap();
        symlink(&hid_real, sys.join("class/hidraw/hidraw7/device")).unwrap();

        let root = SysfsRoot::new(sys);
        assert_eq!(
            root.discover_spidev_for_spi_device("spi-ELAN7001:00"),
            Some("spidev1.0".to_string())
        );
        assert_eq!(
            root.discover_spidev_for_spi_device("spi-MISSING:00"),
            None
        );
        assert_eq!(
            root.discover_hidraw_for_vid_pid(0x04F3, 0x3128),
            Some(("hidraw7".to_string(), "0018:04F3:3128.0009".to_string()))
        );
    }
}
