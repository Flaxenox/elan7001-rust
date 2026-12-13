//! High-level `eFSA80SC` initialization, two-page HV calibration, GDAC search,
//! and image acquisition state machine over `SpiTransport` and `HidResetClient`.

use std::fmt;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use elan7001_protocol::efsa80sc::{
    decode_hv_frame, decode_hv_frame_fixed_stride, encode_gdac_registers, Efsa80scCommand,
    GdacSearchState, GdacStepOutcome, ProtocolError, SensorIdentity, EFSA80SC_RAW_FRAME_BYTES,
    HID_RESET_DELAY_MS, HID_RESET_FEATURE_REPORT, HV_PAGE0_TABLE, HV_PAGE1_TABLE,
    REG_SENSOR_VARIANT_FLAG, REG_WRITE_PROTECT_REG, REG_WRITE_PROTECT_VALUE,
    REG_WRITE_UNPROTECT_VALUE, START_CALIB_DELAY_MS, SW_RESET_DELAY_MS,
};
use elan7001_protocol::{
    EXPECTED_TOUCHPAD_PID, EXPECTED_TOUCHPAD_VID, SOURCE_STATUS_BIT_DATA_READY,
};
use elan7001_transport::{HidResetClient, SpiTransport, TransportError};

use crate::image::{
    process_raw_frame, raw_frame_efsa80sc, FingerPresence, FrameStats, ImageError, ProcessedFrame,
    RawSensorFrame, Rotation,
};

/// Configuration parameters for `eFSA80SC` init, calibration, and capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureConfig {
    /// Whether initialization issues `HIDIOCSFEATURE(5)` (`0x0E`) reset to `/dev/hidraw5`.
    pub perform_hid_reset: bool,
    pub hid_reset_delay: Duration,
    pub sw_reset_delay: Duration,
    pub start_calib_delay: Duration,
    pub poll_timeout: Duration,
    pub poll_interval: Duration,
    pub rotation: Rotation,
    pub press_mode: bool,
    pub smooth_output: bool,
    pub use_fixed_row_stride: bool,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            perform_hid_reset: false,
            hid_reset_delay: Duration::from_millis(HID_RESET_DELAY_MS),
            sw_reset_delay: Duration::from_millis(SW_RESET_DELAY_MS),
            start_calib_delay: Duration::from_millis(START_CALIB_DELAY_MS),
            // Deliberately generous compared to `libfprint`'s 50ms timeout.
            poll_timeout: Duration::from_millis(500),
            poll_interval: Duration::from_millis(1),
            rotation: Rotation::Rotate90Left,
            press_mode: true,
            // Avoid pre-blurring 80x80 ridges before matcher local normalization & 3x3 smoothing.
            smooth_output: false,
            use_fixed_row_stride: false,
        }
    }
}

/// Summary returned after sensor initialization, HV calibration, and pedestal capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalibrationReport {
    pub initial_status: u8,
    pub post_reset_status: u8,
    pub reg_0x17: u8,
    pub identity: SensorIdentity,
    pub hid_reset_issued: bool,
    pub gdac_final: u16,
    pub gdac_iterations: usize,
    pub gdac_mean: i64,
    pub background_frame: RawSensorFrame,
}

#[derive(Debug)]
pub enum CaptureError {
    Transport(TransportError),
    Protocol(ProtocolError),
    Image(ImageError),
    DataReadyTimeout {
        last_status: u8,
        waited: Duration,
        polls: usize,
    },
    MissingHidResetTarget,
}

impl fmt::Display for CaptureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(err) => write!(f, "transport error: {err}"),
            Self::Protocol(err) => write!(f, "protocol error: {err}"),
            Self::Image(err) => write!(f, "image error: {err}"),
            Self::DataReadyTimeout {
                last_status,
                waited,
                polls,
            } => write!(
                f,
                "timed out waiting for status bit 0x04 after {waited:?} ({polls} polls, last status=0x{last_status:02X})"
            ),
            Self::MissingHidResetTarget => write!(
                f,
                "perform_hid_reset enabled but no HidResetClient/hidraw target provided"
            ),
        }
    }
}

impl std::error::Error for CaptureError {}

impl From<TransportError> for CaptureError {
    fn from(value: TransportError) -> Self {
        Self::Transport(value)
    }
}

impl From<ProtocolError> for CaptureError {
    fn from(value: ProtocolError) -> Self {
        Self::Protocol(value)
    }
}

impl From<ImageError> for CaptureError {
    fn from(value: ImageError) -> Self {
        Self::Image(value)
    }
}

/// Encapsulates `eFSA80SC` SPI/HID acquisition with injectable sleep hook for unit tests.
pub struct CaptureSession<'a, S: SpiTransport> {
    spi: &'a mut S,
    sleep_fn: fn(Duration),
}

impl<'a, S: SpiTransport> CaptureSession<'a, S> {
    pub fn new(spi: &'a mut S) -> Self {
        Self {
            spi,
            sleep_fn: thread::sleep,
        }
    }

    pub fn with_sleeper(spi: &'a mut S, sleep_fn: fn(Duration)) -> Self {
        Self { spi, sleep_fn }
    }

    fn sleep(&self, dur: Duration) {
        if !dur.is_zero() {
            (self.sleep_fn)(dur);
        }
    }

    fn send_cmd(&mut self, cmd: Efsa80scCommand) -> Result<(), CaptureError> {
        let tx = cmd.tx_bytes();
        self.spi.write_command(&tx)?;
        Ok(())
    }

    fn read_info(&mut self, opcode: u8) -> Result<u8, CaptureError> {
        let mut rx = [0u8; 1];
        self.spi.write_then_read(&[opcode, 0xFF], &mut rx)?;
        Ok(rx[0])
    }

    /// Executes full `eFSA80SC` reset, identity confirmation, 2-page HV table load,
    /// GDAC binary search, write-protect restore, and background pedestal capture.
    pub fn initialize_and_calibrate<H: HidResetClient>(
        &mut self,
        hid: Option<(&H, &Path)>,
        cfg: &CaptureConfig,
    ) -> Result<CalibrationReport, CaptureError> {
        let initial_status = self.read_info(0x03)?;

        let mut hid_reset_issued = false;
        if cfg.perform_hid_reset {
            let (client, hid_path) = hid.ok_or(CaptureError::MissingHidResetTarget)?;
            client.send_feature_reset(
                hid_path,
                EXPECTED_TOUCHPAD_VID,
                EXPECTED_TOUCHPAD_PID,
                &HID_RESET_FEATURE_REPORT,
            )?;
            self.sleep(cfg.hid_reset_delay);
            hid_reset_issued = true;
        }

        // First software reset + sensor discovery.
        self.send_cmd(Efsa80scCommand::SoftwareReset)?;
        self.sleep(cfg.sw_reset_delay);

        let raw_height = self.read_info(0x08)?;
        let raw_width = self.read_info(0x09)?;
        let reg_0x17 = self.spi.read_register_byte(REG_SENSOR_VARIANT_FLAG)?;
        let raw_version = self.read_info(0x0A)?;
        let identity = SensorIdentity::from_raw_efsa80sc(raw_height, raw_width, raw_version)?;

        // Second software reset before calibration tables (matching `elanspi_init_ssm_handler`).
        self.send_cmd(Efsa80scCommand::SoftwareReset)?;
        self.sleep(cfg.sw_reset_delay);
        let post_reset_status = self.read_info(0x03)?;

        // Select Page 0, Start Calibration, unprotect writes, load Page 0 (59 regs) & Page 1 (64 regs).
        self.send_cmd(Efsa80scCommand::select_page(0)?)?;
        self.send_cmd(Efsa80scCommand::StartCalibration)?;
        self.sleep(cfg.start_calib_delay);

        self.send_cmd(Efsa80scCommand::write_register(
            REG_WRITE_PROTECT_REG,
            REG_WRITE_UNPROTECT_VALUE,
        )?)?;
        let calib_result: Result<(u16, i64, usize), CaptureError> = (|| {
            for entry in HV_PAGE0_TABLE {
                self.send_cmd(Efsa80scCommand::write_register(entry.reg, entry.value)?)?;
            }

            self.send_cmd(Efsa80scCommand::select_page(1)?)?;
            for entry in HV_PAGE1_TABLE {
                self.send_cmd(Efsa80scCommand::write_register(entry.reg, entry.value)?)?;
            }

            self.send_cmd(Efsa80scCommand::select_page(0)?)?;

            // 10-bit GDAC binary search targeting background mean = 3000.
            let mut gdac = GdacSearchState::new();
            let (gdac_final, gdac_mean) = loop {
                for entry in gdac.current_register_writes() {
                    self.send_cmd(Efsa80scCommand::write_register(entry.reg, entry.value)?)?;
                }
                let frame = self.capture_raw_frame(cfg)?;
                match gdac.step_with_pixels(&frame.pixels) {
                    GdacStepOutcome::Converged { gdac: g, mean, .. } => break (g, mean),
                    GdacStepOutcome::FinishedBest {
                        best_gdac,
                        last_mean,
                        ..
                    } => {
                        for entry in encode_gdac_registers(best_gdac)? {
                            self.send_cmd(Efsa80scCommand::write_register(
                                entry.reg,
                                entry.value,
                            )?)?;
                        }
                        break (best_gdac, last_mean);
                    }
                    GdacStepOutcome::Continue { .. } => {}
                }
            };
            Ok((gdac_final, gdac_mean, gdac.iterations()))
        })();

        // Always attempt best-effort Page 0 write-protect lock (`0x00 = 0x00`, matching
        // `ELANSPI_CALIBHV_PROTECT` cleanup state) even if calibration aborted mid-way.
        let lock_res = (|| -> Result<(), CaptureError> {
            self.send_cmd(Efsa80scCommand::select_page(0)?)?;
            self.send_cmd(Efsa80scCommand::write_register(
                REG_WRITE_PROTECT_REG,
                REG_WRITE_PROTECT_VALUE,
            )?)?;
            Ok(())
        })();

        let (gdac_final, gdac_mean, gdac_iterations) = calib_result?;
        lock_res?;

        let background_frame = self.capture_raw_frame(cfg)?;

        Ok(CalibrationReport {
            initial_status,
            post_reset_status,
            reg_0x17,
            identity,
            hid_reset_issued,
            gdac_final,
            gdac_iterations,
            gdac_mean,
            background_frame,
        })
    }

    /// Captures a single raw `80x80` 16-bit frame using `0x01`, `0x03 & 0x04` polling,
    /// and a single-CS `0x10 0x00` `16,640`-byte RX readout.
    pub fn capture_raw_frame(
        &mut self,
        cfg: &CaptureConfig,
    ) -> Result<RawSensorFrame, CaptureError> {
        self.send_cmd(Efsa80scCommand::StartCapture)?;

        let started = Instant::now();
        let mut polls = 0usize;
        loop {
            polls += 1;
            let status = self.read_info(0x03)?;
            if (status & SOURCE_STATUS_BIT_DATA_READY) != 0 {
                break;
            }
            let elapsed = started.elapsed();
            if elapsed >= cfg.poll_timeout || (cfg.poll_interval.is_zero() && polls >= 64) {
                return Err(CaptureError::DataReadyTimeout {
                    last_status: status,
                    waited: elapsed,
                    polls,
                });
            }
            self.sleep(cfg.poll_interval);
        }

        let mut raw_buf = vec![0u8; EFSA80SC_RAW_FRAME_BYTES];
        self.spi.write_then_read(&[0x10, 0x00], &mut raw_buf)?;

        let pixels = if cfg.use_fixed_row_stride {
            decode_hv_frame_fixed_stride(&raw_buf)?
        } else {
            decode_hv_frame(&raw_buf)?
        };
        Ok(raw_frame_efsa80sc(pixels)?)
    }

    /// Captures and processes a frame against optional background pedestal.
    pub fn capture_and_process_frame(
        &mut self,
        cfg: &CaptureConfig,
        bg: Option<&RawSensorFrame>,
    ) -> Result<(RawSensorFrame, ProcessedFrame, FingerPresence, FrameStats), CaptureError> {
        let raw = self.capture_raw_frame(cfg)?;
        let (processed, presence, stats) =
            process_raw_frame(&raw, bg, cfg.rotation, cfg.smooth_output, cfg.press_mode)?;
        Ok((raw, processed, presence, stats))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use elan7001_protocol::efsa80sc::{
        EFSA80SC_HEIGHT, EFSA80SC_RAW_ROW_PADDING, EFSA80SC_WIDTH, HV_GDAC_INITIAL,
    };
    use elan7001_transport::SpidevConfig;
    use std::cell::Cell;

    struct MockHidReset {
        calls: Cell<usize>,
    }

    impl HidResetClient for MockHidReset {
        fn send_feature_reset(
            &self,
            _dev_path: &Path,
            _vid: u16,
            _pid: u16,
            _report: &[u8; 5],
        ) -> Result<usize, TransportError> {
            self.calls.set(self.calls.get() + 1);
            Ok(5)
        }
    }

    struct MockEfsa80scDevice {
        page: u8,
        write_unprotected: bool,
        page0_regs: [u8; 64],
        page1_regs: [u8; 64],
        status: u8,
        capture_active: bool,
        ready_after_polls: usize,
        polls_since_capture: usize,
        simulate_timeout: bool,
        target_gdac: i64,
        finger_present: bool,
        sw_resets: usize,
    }

    impl Default for MockEfsa80scDevice {
        fn default() -> Self {
            Self {
                page: 0,
                write_unprotected: false,
                page0_regs: [0; 64],
                page1_regs: [0; 64],
                status: 0x41,
                capture_active: false,
                ready_after_polls: 2,
                polls_since_capture: 0,
                simulate_timeout: false,
                target_gdac: 0x150,
                finger_present: false,
                sw_resets: 0,
            }
        }
    }

    impl MockEfsa80scDevice {
        fn current_gdac(&self) -> u16 {
            ((self.page0_regs[0x06] as u16) << 2) | ((self.page0_regs[0x07] & 0x03) as u16)
        }

        fn build_raw_frame(&self) -> Vec<u8> {
            let g = self.current_gdac() as i64;
            let bg_mean = (3000 + (self.target_gdac - g) * 16).clamp(100, 10000);
            let mut raw = Vec::with_capacity(EFSA80SC_RAW_FRAME_BYTES);
            for y in 0..EFSA80SC_HEIGHT {
                raw.extend(std::iter::repeat_n(0xFFu8, EFSA80SC_RAW_ROW_PADDING));
                for x in 0..EFSA80SC_WIDTH {
                    let delta = if self.finger_present {
                        if ((x + y) / 4) % 2 == 0 {
                            3000
                        } else {
                            200
                        }
                    } else {
                        0
                    };
                    let px = (bg_mean + delta).clamp(1, 0xFEFE) as u16;
                    let be = px.to_be_bytes();
                    // Avoid 0xFF byte in synthetic non-padding pixels.
                    raw.extend_from_slice(&[be[0].min(0xFE), be[1].min(0xFE)]);
                }
            }
            raw
        }
    }

    impl SpiTransport for MockEfsa80scDevice {
        fn device_path(&self) -> &Path {
            Path::new("/dev/spidev0.0")
        }

        fn max_bufsiz(&self) -> usize {
            32768
        }

        fn preflight_config(&self) -> SpidevConfig {
            SpidevConfig {
                mode32: 0,
                bits_per_word: 8,
                lsb_first: false,
                max_speed_hz: 12_000_000,
            }
        }

        fn write_command(&mut self, tx: &[u8]) -> Result<(), TransportError> {
            match tx[0] {
                0x31 => {
                    self.sw_resets += 1;
                    self.capture_active = false;
                    self.status = 0x01;
                }
                0x01 => {
                    self.capture_active = true;
                    self.polls_since_capture = 0;
                    self.status &= !SOURCE_STATUS_BIT_DATA_READY;
                }
                0x04 => {}
                0x07 => self.page = tx[1],
                b if (b & 0x80) != 0 => {
                    let reg = b & 0x3F;
                    let val = tx[1];
                    if self.page == 0 {
                        if reg == 0x00 {
                            self.write_unprotected = val == 0x5A;
                        }
                        if self.write_unprotected || reg == 0x00 {
                            self.page0_regs[reg as usize] = val;
                        }
                    } else if self.write_unprotected {
                        self.page1_regs[reg as usize] = val;
                    }
                }
                _ => unreachable!("unexpected SPI write command: {tx:02x?}"),
            }
            Ok(())
        }

        fn write_then_read(&mut self, tx: &[u8], rx: &mut [u8]) -> Result<(), TransportError> {
            match tx[0] {
                0x03 => {
                    if self.capture_active {
                        self.polls_since_capture += 1;
                        if !self.simulate_timeout
                            && self.polls_since_capture >= self.ready_after_polls
                        {
                            self.status |= SOURCE_STATUS_BIT_DATA_READY;
                        }
                    }
                    rx[0] = self.status;
                }
                0x08 => rx[0] = 0x4F,
                0x09 => rx[0] = 0x4F,
                0x0A => rx[0] = 0x21,
                0x10 => {
                    self.capture_active = false;
                    self.status &= !SOURCE_STATUS_BIT_DATA_READY;
                    let frame = self.build_raw_frame();
                    rx.copy_from_slice(&frame);
                }
                b if (b & 0xC0) == 0x40 => {
                    let reg = b & 0x3F;
                    rx[0] = if self.page == 0 {
                        self.page0_regs[reg as usize]
                    } else {
                        self.page1_regs[reg as usize]
                    };
                }
                _ => unreachable!("unexpected SPI read command: {tx:02x?}"),
            }
            Ok(())
        }
    }

    fn no_sleep(_: Duration) {}

    #[test]
    fn simulated_efsa80sc_init_calib_and_finger_capture_succeed() {
        let mut dev = MockEfsa80scDevice {
            page0_regs: [0; 64],
            ..Default::default()
        };
        dev.page0_regs[0x17] = 0x12;

        let hid = MockHidReset {
            calls: Cell::new(0),
        };
        let cfg = CaptureConfig {
            perform_hid_reset: true,
            poll_interval: Duration::ZERO,
            ..Default::default()
        };

        let report = {
            let mut session = CaptureSession::with_sleeper(&mut dev, no_sleep);
            session
                .initialize_and_calibrate(Some((&hid, Path::new("/dev/hidraw5"))), &cfg)
                .unwrap()
        };

        assert_eq!(hid.calls.get(), 1);
        assert_eq!(report.initial_status, 0x41);
        assert_eq!(report.post_reset_status, 0x01);
        assert_eq!(report.identity.sensor_id, 0x0E);
        assert_eq!(report.reg_0x17, 0x12);
        assert!(report.hid_reset_issued);
        assert_ne!(report.gdac_final, HV_GDAC_INITIAL);
        assert!((report.gdac_mean - 3000).abs() <= 100);
        // Verify write protect re-locked (`0x00 == 0x00`) and Page 1 register loaded (`0x00 == 0x7B`).
        assert_eq!(dev.page0_regs[0x00], 0x00);
        assert_eq!(dev.page1_regs[0x00], 0x7B);

        // Now capture with simulated finger on sensor.
        dev.finger_present = true;
        let mut session = CaptureSession::with_sleeper(&mut dev, no_sleep);
        let (_raw, processed, presence, _stats) = session
            .capture_and_process_frame(&cfg, Some(&report.background_frame))
            .unwrap();
        assert_eq!(presence, FingerPresence::Fingerprint);
        assert_eq!((processed.width, processed.height), (80, 80));
    }

    #[test]
    fn capture_reports_explicit_timeout_when_status_bit_never_sets() {
        let mut dev = MockEfsa80scDevice {
            simulate_timeout: true,
            ..Default::default()
        };
        let cfg = CaptureConfig {
            poll_interval: Duration::ZERO,
            poll_timeout: Duration::from_millis(2),
            ..Default::default()
        };
        let mut session = CaptureSession::with_sleeper(&mut dev, no_sleep);
        let err = session.capture_raw_frame(&cfg).unwrap_err();
        assert!(matches!(err, CaptureError::DataReadyTimeout { .. }));
    }
}
