//! Hardware SPI backend abstraction for `elan7001-tod`.
//!
//! Keeps `libfprint` / GLib FFI orchestration decoupled from `LinuxSpiTransport`
//! so offline unit tests can run full async `FpDevice` enrollment, verification,
//! identification, and cancellation with synthetic fingerprint frames.

use std::path::Path;

use elan7001_capture::{
    CaptureConfig, CaptureSession, FingerPresence, ProcessedFrame, RawSensorFrame, Rotation,
};
use elan7001_protocol::efsa80sc::EFSA80SC_RAW_FRAME_BYTES;
use elan7001_transport::{
    LinuxHidResetClient, LinuxSpiTransport, SpiTransferOptions, Stage1aTargets, SysfsRoot,
};

/// Hardware-abstracted sensor interface used by `elan7001-tod` worker threads.
pub trait SensorBackend: Send + 'static {
    /// Initializes and calibrates the sensor, returning the empty background pedestal.
    fn initialize_and_calibrate(&mut self) -> Result<RawSensorFrame, String>;

    /// Captures one processed frame and classifies finger presence against `bg`.
    fn capture_frame(
        &mut self,
        bg: &RawSensorFrame,
    ) -> Result<(ProcessedFrame, FingerPresence), String>;
}

pub type BackendFactory =
    Box<dyn Fn(&Path) -> Result<Box<dyn SensorBackend>, String> + Send + Sync>;

/// Production `spidev` backend driving the ELAN7001 `eFSA80SC` over `/dev/spidevN.M`.
pub struct SpidevBackend {
    spi: LinuxSpiTransport,
    cfg: CaptureConfig,
}

impl SpidevBackend {
    /// Validates `sysfs` identity/driver/`bufsiz` before opening `spidev_path`.
    pub fn open(spidev_path: &Path) -> Result<Box<dyn SensorBackend>, String> {
        let sysfs = SysfsRoot::default();
        let targets = Stage1aTargets::default();
        let sysfs_name = spidev_path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(targets.spidev_sysfs_name.as_str())
            .to_owned();

        let spi_sysfs = sysfs
            .read_spi_metadata(
                &sysfs_name,
                &targets.expected_spi_device,
                &targets.expected_acpi_hid,
            )
            .map_err(|e| format!("sysfs preflight failed for {sysfs_name}: {e}"))?;

        if spi_sysfs.driver.as_deref() != Some("spidev") {
            return Err(format!(
                "device {sysfs_name} is bound to {:?}, expected spidev",
                spi_sysfs.driver
            ));
        }

        let bufsiz = spi_sysfs
            .spidev_bufsiz
            .ok_or_else(|| "spidev.bufsiz sysfs attribute missing".to_string())?;
        if bufsiz < EFSA80SC_RAW_FRAME_BYTES {
            return Err(format!(
                "spidev.bufsiz ({bufsiz}) < required frame readout ({EFSA80SC_RAW_FRAME_BYTES})"
            ));
        }

        let spi = LinuxSpiTransport::open(
            spidev_path,
            bufsiz,
            SpiTransferOptions {
                allow_split_cs_fallback: false,
            },
        )
        .map_err(|e| format!("failed to open {}: {e}", spidev_path.display()))?;

        let cfg = CaptureConfig {
            perform_hid_reset: false, // HID reset permanently disabled; /dev/hidraw5 is the touchpad.
            rotation: Rotation::Rotate90Left,
            smooth_output: false,
            ..Default::default()
        };

        Ok(Box::new(Self { spi, cfg }))
    }
}

impl SensorBackend for SpidevBackend {
    fn initialize_and_calibrate(&mut self) -> Result<RawSensorFrame, String> {
        let mut session = CaptureSession::new(&mut self.spi);
        let report = session
            .initialize_and_calibrate::<LinuxHidResetClient>(None, &self.cfg)
            .map_err(|e| format!("sensor calibration failed: {e}"))?;
        Ok(report.background_frame)
    }

    fn capture_frame(
        &mut self,
        bg: &RawSensorFrame,
    ) -> Result<(ProcessedFrame, FingerPresence), String> {
        let mut session = CaptureSession::new(&mut self.spi);
        let (_raw, processed, presence, _stats) = session
            .capture_and_process_frame(&self.cfg, Some(bg))
            .map_err(|e| format!("frame capture failed: {e}"))?;
        Ok((processed, presence))
    }
}
