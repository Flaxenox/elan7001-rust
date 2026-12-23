//! Standalone Linux PAM authentication module (`pam_elan7001.so`) for `ELAN7001`.
//!
//! Safety & fallback semantics:
//! - Never invokes external shells or modifies `/etc/pam.d`.
//! - Never enables HID reset (`perform_hid_reset: false` permanently).
//! - Always preserves password fallback: returns `PAM_IGNORE` for missing/root users
//!   or users without enrolled templates (without touching SPI), `PAM_AUTHINFO_UNAVAIL`
//!   if the sensor/bufsiz/permission is unavailable, `PAM_AUTH_ERR` on non-match, and
//!   `PAM_SUCCESS` only on verified match against `/var/lib/elan7001/templates/<user>/`.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::ptr;
use std::time::{Duration, Instant};

use elan7001_capture::{
    CaptureConfig, CaptureSession, FingerPresence, FrameStats, ProcessedFrame, RawSensorFrame,
    Rotation,
};
use elan7001_matcher::{
    extract_sample, verify_probe, EnrollmentTemplate, MatchOutcome, MatcherConfig, QualityConfig,
    TemplateStore,
};
use elan7001_protocol::efsa80sc::EFSA80SC_RAW_FRAME_BYTES;
use elan7001_transport::{
    LinuxHidResetClient, LinuxSpiTransport, SpiTransferOptions, Stage1aTargets, SysfsRoot,
};

const PAM_SUCCESS: c_int = 0;
const PAM_AUTH_ERR: c_int = 7;
const PAM_AUTHINFO_UNAVAIL: c_int = 9;
const PAM_IGNORE: c_int = 25;

const PAM_CONV: c_int = 5;
const PAM_ERROR_MSG: c_int = 3;
const PAM_TEXT_INFO: c_int = 4;

/// Conversation message style emitted to the host PAM application (`sudo`, `gdm`, etc.).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PamNoticeKind {
    Info,
    Error,
}

type PamHandleT = c_void;

#[repr(C)]
struct PamMessage {
    msg_style: c_int,
    msg: *const c_char,
}

#[repr(C)]
struct PamResponse {
    resp: *mut c_char,
    resp_retcode: c_int,
}

#[repr(C)]
struct PamConv {
    conv: Option<
        unsafe extern "C" fn(
            num_msg: c_int,
            msg: *mut *const PamMessage,
            resp: *mut *mut PamResponse,
            appdata_ptr: *mut c_void,
        ) -> c_int,
    >,
    appdata_ptr: *mut c_void,
}

extern "C" {
    fn pam_get_user(
        pamh: *mut PamHandleT,
        user: *mut *const c_char,
        prompt: *const c_char,
    ) -> c_int;
    fn pam_get_item(pamh: *const PamHandleT, item_type: c_int, item: *mut *const c_void) -> c_int;
    fn free(ptr: *mut c_void);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PamModuleConfig {
    pub store_dir: PathBuf,
    pub timeout_secs: u64,
    pub max_tries: usize,
    pub min_inliers: usize,
    pub allow_root: bool,
    pub smooth: bool,
}

impl Default for PamModuleConfig {
    fn default() -> Self {
        Self {
            store_dir: TemplateStore::default_system_dir(),
            timeout_secs: 15,
            max_tries: 3,
            min_inliers: MatcherConfig::default().min_inliers,
            allow_root: false,
            smooth: false,
        }
    }
}

impl PamModuleConfig {
    pub fn from_args<'a>(args: impl IntoIterator<Item = &'a str>) -> Self {
        let mut cfg = Self::default();
        for arg in args {
            if let Some(v) = arg.strip_prefix("timeout=") {
                if let Ok(sec) = v.parse::<u64>() {
                    cfg.timeout_secs = sec.clamp(1, 30);
                }
            } else if let Some(v) = arg.strip_prefix("tries=") {
                if let Ok(n) = v.parse::<usize>() {
                    cfg.max_tries = n.clamp(3, 5);
                }
            } else if let Some(v) = arg.strip_prefix("min_inliers=") {
                if let Ok(n) = v.parse::<usize>() {
                    cfg.min_inliers = n.clamp(4, 32);
                }
            } else if let Some(v) = arg.strip_prefix("store=") {
                if !v.is_empty() {
                    cfg.store_dir = PathBuf::from(v);
                }
            } else if arg == "allow_root" {
                cfg.allow_root = true;
            } else if arg == "smooth" {
                cfg.smooth = true;
            } else if arg == "no_smooth" {
                cfg.smooth = false;
            }
        }
        cfg
    }
}

/// Pure PAM authentication return codes modeled safely for unit testing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum PamStatus {
    Success = PAM_SUCCESS,
    AuthErr = PAM_AUTH_ERR,
    AuthInfoUnavail = PAM_AUTHINFO_UNAVAIL,
    Ignore = PAM_IGNORE,
}

/// Abstract frame source for testing PAM auth decisions offline.
pub trait FingerFrameSource {
    fn next_frame(
        &mut self,
    ) -> Result<(RawSensorFrame, ProcessedFrame, FingerPresence, FrameStats), String>;
}

struct LiveHardwareFrameSource {
    spi: LinuxSpiTransport,
    cfg: CaptureConfig,
    bg: RawSensorFrame,
}

impl LiveHardwareFrameSource {
    fn open(smooth: bool) -> Result<Self, String> {
        let sysfs = SysfsRoot::default();
        let targets = Stage1aTargets::discover(&sysfs);
        let spi_sysfs = sysfs
            .read_spi_metadata(
                &targets.spidev_sysfs_name,
                &targets.expected_spi_device,
                &targets.expected_acpi_hid,
            )
            .map_err(|e| format!("sysfs preflight failed: {e}"))?;
        if spi_sysfs.driver.as_deref() != Some("spidev") {
            return Err("device not bound to spidev".to_string());
        }
        let bufsiz = spi_sysfs
            .spidev_bufsiz
            .ok_or_else(|| "spidev.bufsiz missing".to_string())?;
        if bufsiz < EFSA80SC_RAW_FRAME_BYTES {
            return Err(format!(
                "spidev.bufsiz {bufsiz} < {EFSA80SC_RAW_FRAME_BYTES}"
            ));
        }

        let mut spi = LinuxSpiTransport::open(
            &targets.spidev_path,
            bufsiz,
            SpiTransferOptions {
                allow_split_cs_fallback: false,
            },
        )
        .map_err(|e| format!("open spidev failed: {e}"))?;

        let cfg = CaptureConfig {
            perform_hid_reset: false, // HID reset permanently disabled in PAM.
            rotation: Rotation::Rotate90Left,
            smooth_output: smooth,
            ..Default::default()
        };

        let report = {
            let mut session = CaptureSession::new(&mut spi);
            session.initialize_and_calibrate::<LinuxHidResetClient>(None, &cfg)
        }
        .map_err(|e| format!("calib failed: {e}"))?;

        Ok(Self {
            spi,
            cfg,
            bg: report.background_frame,
        })
    }
}

impl FingerFrameSource for LiveHardwareFrameSource {
    fn next_frame(
        &mut self,
    ) -> Result<(RawSensorFrame, ProcessedFrame, FingerPresence, FrameStats), String> {
        let mut session = CaptureSession::new(&mut self.spi);
        session
            .capture_and_process_frame(&self.cfg, Some(&self.bg))
            .map_err(|e| format!("capture failed: {e}"))
    }
}

fn fp_cancel_requested(user: &str) -> bool {
    let Ok(passwd) = std::fs::read_to_string("/etc/passwd") else {
        return false;
    };
    for line in passwd.lines() {
        let mut parts = line.split(':');
        if parts.next() == Some(user) {
            if let Some(uid) = parts.nth(1) {
                if !uid.is_empty() && uid.bytes().all(|b| b.is_ascii_digit()) {
                    return Path::new(&format!("/run/user/{uid}/qs-fp-cancel")).exists();
                }
            }
            break;
        }
    }
    false
}

/// Checks template presence and executes authentication via a caller-supplied frame source factory.
pub fn authenticate_user_with_source<F, S>(
    user: &str,
    cfg: &PamModuleConfig,
    open_source: F,
    mut prompt_fn: impl FnMut(PamNoticeKind, &str),
    sleep_fn: fn(Duration),
) -> PamStatus
where
    F: FnOnce() -> Result<S, String>,
    S: FingerFrameSource,
{
    if user.is_empty() || (user == "root" && !cfg.allow_root) {
        return PamStatus::Ignore;
    }

    if fp_cancel_requested(user) {
        return PamStatus::AuthInfoUnavail;
    }

    let store = TemplateStore::new(&cfg.store_dir);
    let templates: Vec<EnrollmentTemplate> = match store.load_all_for_user(user) {
        Ok(list) if !list.is_empty() => list,
        _ => return PamStatus::Ignore,
    };

    let mut source = match open_source() {
        Ok(s) => s,
        Err(_) => return PamStatus::AuthInfoUnavail,
    };

    prompt_fn(
        PamNoticeKind::Info,
        &format!("Place finger on ELAN7001 sensor for {user} (or wait for password)..."),
    );

    let mcfg = MatcherConfig {
        min_inliers: cfg.min_inliers,
        ..Default::default()
    };
    let deadline = Instant::now() + Duration::from_secs(cfg.timeout_secs);
    let mut attempts = 0usize;

    while Instant::now() < deadline && attempts < cfg.max_tries {
        if fp_cancel_requested(user) {
            return PamStatus::AuthInfoUnavail;
        }
        let Ok((_raw, _processed, presence, _stats)) = source.next_frame() else {
            prompt_fn(
                PamNoticeKind::Error,
                "Fingerprint sensor error; use your password.",
            );
            return PamStatus::AuthInfoUnavail;
        };
        if presence == FingerPresence::Fingerprint {
            // Brief settle pause avoids grading the blurry initial skin-contact frame.
            sleep_fn(Duration::from_millis(120));
            let Ok((_sraw, settled_processed, settled_presence, _sstats)) = source.next_frame()
            else {
                prompt_fn(
                    PamNoticeKind::Error,
                    "Fingerprint sensor error; use your password.",
                );
                return PamStatus::AuthInfoUnavail;
            };
            if settled_presence != FingerPresence::Fingerprint {
                sleep_fn(Duration::from_millis(80));
                continue;
            }

            attempts += 1;
            if let Ok(probe) = extract_sample(&settled_processed, QualityConfig::default()) {
                for tpl in &templates {
                    if matches!(
                        verify_probe(&probe, tpl, mcfg).outcome,
                        MatchOutcome::Match { .. }
                    ) {
                        return PamStatus::Success;
                    }
                }
            }
            if attempts < cfg.max_tries {
                prompt_fn(
                    PamNoticeKind::Error,
                    "Fingerprint didn't match. Try again or use your password.",
                );
            } else {
                const FINAL_FAIL_LINES: &[&str] = &[
                    "Alright, just use your password.",
                    "Come on man... well, just use your password for now.",
                    "Okay maybe the driver is having a moment — use your password.",
                    "Three strikes! Guess it's password time.",
                    "Sensor says nah. Password it is.",
                ];
                let idx = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| (d.subsec_nanos() as usize) % FINAL_FAIL_LINES.len())
                    .unwrap_or(0);
                prompt_fn(PamNoticeKind::Error, FINAL_FAIL_LINES[idx]);
            }
            if attempts < cfg.max_tries && Instant::now() < deadline {
                // Wait for finger lift so a single held press doesn't consume all retries.
                while Instant::now() < deadline {
                    if fp_cancel_requested(user) {
                        return PamStatus::AuthInfoUnavail;
                    }
                    sleep_fn(Duration::from_millis(80));
                    match source.next_frame() {
                        Ok((_lraw, _lproc, lift_presence, _lstats)) => {
                            if lift_presence != FingerPresence::Fingerprint {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
            }
        } else {
            sleep_fn(Duration::from_millis(80));
        }
    }

    if attempts > 0 {
        PamStatus::AuthErr
    } else {
        prompt_fn(
            PamNoticeKind::Info,
            "No fingerprint detected; use your password.",
        );
        PamStatus::AuthInfoUnavail
    }
}

fn send_pam_notice(pamh: *mut PamHandleT, kind: PamNoticeKind, text: &str) {
    let Ok(c_msg) = CString::new(text) else {
        return;
    };
    let mut item: *const c_void = ptr::null();
    // SAFETY: `pamh` is valid during `pam_sm_authenticate`.
    if unsafe { pam_get_item(pamh, PAM_CONV, &mut item) } != PAM_SUCCESS || item.is_null() {
        return;
    }
    // SAFETY: `PAM_CONV` yields `const struct pam_conv *`.
    let conv = unsafe { &*(item as *const PamConv) };
    let Some(conv_fn) = conv.conv else {
        return;
    };

    let msg_style = match kind {
        PamNoticeKind::Info => PAM_TEXT_INFO,
        PamNoticeKind::Error => PAM_ERROR_MSG,
    };
    let msg = PamMessage {
        msg_style,
        msg: c_msg.as_ptr(),
    };
    let mut msg_ptr: *const PamMessage = &msg;
    let mut resp: *mut PamResponse = ptr::null_mut();
    // SAFETY: Standard PAM conversation call passing one `PAM_TEXT_INFO` message.
    let rc = unsafe { conv_fn(1, &mut msg_ptr, &mut resp, conv.appdata_ptr) };
    if rc == PAM_SUCCESS && !resp.is_null() {
        // SAFETY: Application allocated single `PamResponse` via `malloc`.
        unsafe {
            if !(*resp).resp.is_null() {
                free((*resp).resp as *mut c_void);
            }
            free(resp as *mut c_void);
        }
    }
}

/// PAM service module authentication entry point.
///
/// # Safety
/// Must be called by a compliant PAM host (`pamh` valid for the duration of
/// the call, `argv` containing `argc` valid NUL-terminated C strings when
/// `argc > 0` and `argv` is non-null).
#[no_mangle]
pub unsafe extern "C" fn pam_sm_authenticate(
    pamh: *mut PamHandleT,
    _flags: c_int,
    argc: c_int,
    argv: *mut *const c_char,
) -> c_int {
    let res = std::panic::catch_unwind(|| {
        if pamh.is_null() {
            return PAM_IGNORE;
        }
        let mut raw_user: *const c_char = ptr::null();
        // SAFETY: `pamh` checked non-null; `pam_get_user` resolves target PAM user.
        if unsafe { pam_get_user(pamh, &mut raw_user, ptr::null()) } != PAM_SUCCESS
            || raw_user.is_null()
        {
            return PAM_IGNORE;
        }
        // SAFETY: `pam_get_user` returns a valid NUL-terminated C string on `PAM_SUCCESS`.
        let Ok(user) = (unsafe { CStr::from_ptr(raw_user) }).to_str() else {
            return PAM_IGNORE;
        };

        let mut arg_strs = Vec::new();
        if argc > 0 && !argv.is_null() {
            for idx in 0..(argc as isize) {
                // SAFETY: `argv[0..argc]` are valid C string pointers per PAM ABI.
                let p = unsafe { *argv.offset(idx) };
                if !p.is_null() {
                    if let Ok(s) = (unsafe { CStr::from_ptr(p) }).to_str() {
                        arg_strs.push(s);
                    }
                }
            }
        }
        let cfg = PamModuleConfig::from_args(arg_strs);
        let smooth = cfg.smooth;

        let status = authenticate_user_with_source(
            user,
            &cfg,
            || LiveHardwareFrameSource::open(smooth),
            |kind, msg| send_pam_notice(pamh, kind, msg),
            std::thread::sleep,
        );
        status as c_int
    });

    res.unwrap_or(PAM_IGNORE)
}

#[no_mangle]
pub extern "C" fn pam_sm_setcred(
    _pamh: *mut PamHandleT,
    _flags: c_int,
    _argc: c_int,
    _argv: *mut *const c_char,
) -> c_int {
    PAM_SUCCESS
}

/// Resolves a PAM/system path cleanly without relying on `$HOME` (helper for CLI checks).
pub fn default_pam_store_dir() -> PathBuf {
    Path::new("/var/lib/elan7001/templates").to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct MockFrameSource {
        frames: Vec<ProcessedFrame>,
        presences: Vec<FingerPresence>,
        idx: usize,
    }

    impl FingerFrameSource for MockFrameSource {
        fn next_frame(
            &mut self,
        ) -> Result<(RawSensorFrame, ProcessedFrame, FingerPresence, FrameStats), String> {
            let i = self.idx.min(self.frames.len() - 1);
            self.idx += 1;
            Ok((
                RawSensorFrame {
                    width: 80,
                    height: 80,
                    pixels: vec![5000; 6400],
                },
                self.frames[i].clone(),
                self.presences[i],
                FrameStats {
                    valid_pixels: 6400,
                    invalid_percent: 0,
                    mean_valid: 3000.0,
                    stddev_sq: 800 * 800,
                    min_valid: 0,
                    max_valid: 6000,
                },
            ))
        }
    }

    fn synth_whorl(seed: u32, dx: f32, dy: f32, rot_deg: f32, ridge_freq: f32) -> ProcessedFrame {
        let rot = rot_deg.to_radians();
        let cos_r = rot.cos();
        let sin_r = rot.sin();
        let cx1 = 32.0 + ((seed % 7) as f32) * 2.5;
        let cy1 = 34.0 + (((seed / 7) % 7) as f32) * 2.0;
        let cx2 = 52.0 - ((seed % 5) as f32) * 2.2;
        let cy2 = 46.0 + (((seed / 3) % 5) as f32) * 2.0;
        let mut pixels = vec![0u8; 6400];
        for y in 0..80 {
            for x in 0..80 {
                let lx = (x as f32) - 40.0 - dx;
                let ly = (y as f32) - 40.0 - dy;
                let rx = cos_r * lx + sin_r * ly + 40.0;
                let ry = -sin_r * lx + cos_r * ly + 40.0;
                let r1 = ((rx - cx1).powi(2) + (ry - cy1).powi(2)).sqrt();
                let a1 = (ry - cy1).atan2(rx - cx1);
                let r2 = ((rx - cx2).powi(2) + (ry - cy2).powi(2)).sqrt();
                let a2 = (ry - cy2).atan2(rx - cx2);
                let warp = 3.0 * (a1 * 2.0 + (seed as f32) * 1.1).sin()
                    + 2.4 * (a2 * 3.0 + (seed as f32) * 1.7).cos()
                    + 1.5 * ((rx * 0.19) + (seed as f32) * 0.9).sin();
                let signal = (ridge_freq * (r1 + 0.35 * r2) + warp).cos()
                    + 0.32 * (0.45 * rx + 0.25 * ry + (seed as f32) * 1.3).sin();
                let hash = ((x as u32).wrapping_mul(73856093)
                    ^ (y as u32).wrapping_mul(19349663)
                    ^ seed.wrapping_mul(83492791))
                    & 0xFF;
                let noise = ((hash as f32) / 255.0 - 0.5) * 14.0;
                pixels[y * 80 + x] = (128.0 + 92.0 * signal + noise).clamp(0.0, 255.0) as u8;
            }
        }
        ProcessedFrame {
            width: 80,
            height: 80,
            pixels,
        }
    }

    fn no_sleep(_: Duration) {}

    #[test]
    fn pam_auth_semantics_enforce_ignore_unavail_match_and_auth_err() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!("elan7001-pam-test-{nanos}"));
        let store = TemplateStore::new(&tmp);

        let cfg = PamModuleConfig::from_args([
            &format!("store={}", tmp.display()),
            "timeout=2",
            "tries=2",
        ]);
        assert_eq!(cfg.max_tries, 3, "tries must enforce a minimum of 3 attempts");

        // 1. Root & unenrolled user return PAM_IGNORE without calling open_source.
        let mut opened = false;
        assert_eq!(
            authenticate_user_with_source::<_, MockFrameSource>(
                "root",
                &cfg,
                || {
                    opened = true;
                    Err("should not open".into())
                },
                |_, _| {},
                no_sleep,
            ),
            PamStatus::Ignore
        );
        assert!(!opened);

        assert_eq!(
            authenticate_user_with_source::<_, MockFrameSource>(
                "alice",
                &cfg,
                || Err("should not open".into()),
                |_, _| {},
                no_sleep,
            ),
            PamStatus::Ignore
        );

        // Enroll genuine template for alice.
        let mut tpl = EnrollmentTemplate::new("alice", "right-index");
        tpl.push_sample(
            extract_sample(
                &synth_whorl(21, 0.0, 0.0, 0.0, 0.78),
                QualityConfig::default(),
            )
            .unwrap(),
        );
        tpl.push_sample(
            extract_sample(
                &synth_whorl(21, -2.0, 2.0, -5.0, 0.78),
                QualityConfig::default(),
            )
            .unwrap(),
        );
        store.save(&tpl).unwrap();

        // 2. Hardware open error -> PAM_AUTHINFO_UNAVAIL (falls back to password).
        assert_eq!(
            authenticate_user_with_source::<_, MockFrameSource>(
                "alice",
                &cfg,
                || Err("spidev missing".into()),
                |_, _| {},
                no_sleep,
            ),
            PamStatus::AuthInfoUnavail
        );

        // 3. Empty then transient graze then settled genuine match -> PAM_SUCCESS.
        let mut notices = Vec::new();
        let st_ok = authenticate_user_with_source(
            "alice",
            &cfg,
            || {
                Ok(MockFrameSource {
                    frames: vec![
                        synth_whorl(99, 0.0, 0.0, 0.0, 0.92),
                        synth_whorl(21, 0.0, 0.0, 0.0, 0.78),
                        synth_whorl(99, 0.0, 0.0, 0.0, 0.92),
                        synth_whorl(21, 3.0, -2.0, 10.0, 0.78),
                    ],
                    presences: vec![
                        FingerPresence::Empty,
                        FingerPresence::Fingerprint,
                        FingerPresence::Empty,
                        FingerPresence::Fingerprint,
                    ],
                    idx: 0,
                })
            },
            |k, m| notices.push((k, m.to_string())),
            no_sleep,
        );
        assert_eq!(st_ok, PamStatus::Success);
        assert!(!notices.is_empty());

        // 4. Impostor presses across max_tries -> PAM_AUTH_ERR + required prompt.
        let mut bad_notices = Vec::new();
        let st_bad = authenticate_user_with_source(
            "alice",
            &cfg,
            || {
                Ok(MockFrameSource {
                    frames: vec![
                        synth_whorl(42, 0.0, 0.0, 0.0, 0.92),
                        synth_whorl(42, 0.0, 0.0, 0.0, 0.92),
                        synth_whorl(42, 0.0, 0.0, 0.0, 0.0),
                        synth_whorl(66, 1.0, 1.0, 2.0, 0.92),
                        synth_whorl(66, 1.0, 1.0, 2.0, 0.92),
                        synth_whorl(66, 1.0, 1.0, 2.0, 0.0),
                        synth_whorl(42, 0.0, 0.0, 0.0, 0.92),
                        synth_whorl(42, 0.0, 0.0, 0.0, 0.92),
                    ],
                    presences: vec![
                        FingerPresence::Fingerprint,
                        FingerPresence::Fingerprint,
                        FingerPresence::Empty,
                        FingerPresence::Fingerprint,
                        FingerPresence::Fingerprint,
                        FingerPresence::Empty,
                        FingerPresence::Fingerprint,
                        FingerPresence::Fingerprint,
                    ],
                    idx: 0,
                })
            },
            |k, m| bad_notices.push((k, m.to_string())),
            no_sleep,
        );
        assert_eq!(st_bad, PamStatus::AuthErr);
        assert!(
            bad_notices.iter().any(|(k, m)| {
                *k == PamNoticeKind::Error
                    && m == "Fingerprint didn't match. Try again or use your password."
            }),
            "expected required mismatch message, got {bad_notices:?}"
        );

        // 5. Capture error -> PAM_AUTHINFO_UNAVAIL with password fallback message.
        struct ErrorFrameSource;
        impl FingerFrameSource for ErrorFrameSource {
            fn next_frame(
                &mut self,
            ) -> Result<(RawSensorFrame, ProcessedFrame, FingerPresence, FrameStats), String>
            {
                Err("spi read timeout".into())
            }
        }
        let mut err_notices = Vec::new();
        let st_err = authenticate_user_with_source(
            "alice",
            &cfg,
            || Ok(ErrorFrameSource),
            |k, m| err_notices.push((k, m.to_string())),
            no_sleep,
        );
        assert_eq!(st_err, PamStatus::AuthInfoUnavail);
        assert!(err_notices.iter().any(|(k, _)| *k == PamNoticeKind::Error));

        // 6. Timeout with no finger detected -> PAM_AUTHINFO_UNAVAIL.
        let mut empty_notices = Vec::new();
        let mut to_cfg = cfg.clone();
        to_cfg.timeout_secs = 0;
        let st_timeout = authenticate_user_with_source(
            "alice",
            &to_cfg,
            || {
                Ok(MockFrameSource {
                    frames: vec![synth_whorl(99, 0.0, 0.0, 0.0, 0.92)],
                    presences: vec![FingerPresence::Empty],
                    idx: 0,
                })
            },
            |k, m| empty_notices.push((k, m.to_string())),
            no_sleep,
        );
        assert_eq!(st_timeout, PamStatus::AuthInfoUnavail);
        assert!(empty_notices
            .iter()
            .any(|(k, m)| *k == PamNoticeKind::Info && m.contains("password")));

        let _ = fs::remove_dir_all(&tmp);
    }
}
