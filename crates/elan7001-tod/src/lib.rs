//! `libfprint-2-tod` shared driver plugin (`fpi_tod_shared_driver_get_type`) for ELAN7001.
//!
//! Integrates the `eFSA80SC` `CaptureSession` (`elan7001-capture`) and keypoint/RANSAC
//! matcher (`elan7001-matcher`) into system `libfprint-2` / `fprintd` as a host-stored
//! (`FPI_PRINT_RAW`) press sensor driver targeting `acpi:ELAN7001:` via `/dev/spidev0.0`.
//!
//! Hardware safety invariants:
//! - Only matches `FPI_DEVICE_UDEV_SUBTYPE_SPIDEV` with `spi_acpi_id = "ELAN7001"`.
//! - Leaves `/dev/hidraw5` (ASUS touchpad) completely untouched (`perform_hid_reset: false`).
//! - Enforces `spidev.bufsiz >= 16640` and `allow_split_cs_fallback: false`.

pub mod backend;
pub mod ffi;

use std::ffi::{c_char, c_void, CStr, CString};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use backend::{BackendFactory, SensorBackend, SpidevBackend};
use elan7001_capture::{FingerPresence, RawSensorFrame};
use elan7001_matcher::{
    deserialize_template, extract_sample, serialize_template, verify_probe, EnrollmentTemplate,
    FingerprintSample, MatchOutcome, MatcherConfig, QualityConfig,
};
use ffi::{
    fp_device_get_type, fpi_device_class_auto_initialize_features, fpi_device_close_complete,
    fpi_device_enroll_complete, fpi_device_enroll_progress, fpi_device_error_new_msg,
    fpi_device_get_enroll_data, fpi_device_get_identify_data, fpi_device_get_udev_data,
    fpi_device_get_verify_data, fpi_device_identify_complete, fpi_device_identify_report,
    fpi_device_open_complete, fpi_device_report_finger_status_changes, fpi_device_retry_new_msg,
    fpi_device_verify_complete, fpi_device_verify_report, fpi_print_set_device_stored,
    fpi_print_set_type, g_error_new_literal, g_io_error_quark, g_main_context_invoke_full,
    g_main_context_ref_thread_default, g_main_context_unref, g_object_get, g_object_get_qdata,
    g_object_ref, g_object_set, g_object_set_qdata_full, g_object_unref,
    g_quark_from_static_string, g_type_query, g_type_register_static_simple,
    g_variant_get_fixed_array, g_variant_is_of_type, g_variant_new_fixed_array, g_variant_unref,
    gboolean, gpointer, FpDevice, FpDeviceClass, FpIdEntry, FpPrint, GError, GMainContext,
    GPtrArray, GQuark, GType, GTypeQuery, GVariant, GVariantType, FPI_DEVICE_UDEV_SUBTYPE_SPIDEV,
    FPI_MATCH_ERROR, FPI_MATCH_FAIL, FPI_MATCH_SUCCESS, FPI_PRINT_RAW,
    FP_DEVICE_ERROR_DATA_INVALID, FP_DEVICE_ERROR_GENERAL, FP_DEVICE_ERROR_NOT_OPEN,
    FP_DEVICE_RETRY_CENTER_FINGER, FP_DEVICE_TYPE_UDEV, FP_FINGER_STATUS_NEEDED,
    FP_FINGER_STATUS_NONE, FP_FINGER_STATUS_PRESENT, FP_SCAN_TYPE_PRESS, GFALSE,
    G_IO_ERROR_CANCELLED, G_PRIORITY_DEFAULT, G_SOURCE_REMOVE,
};

const DRIVER_ID: &[u8] = b"elan7001\0";
const DRIVER_NAME: &[u8] = b"ELAN7001 Rust Fingerprint Driver (TOD)\0";
const GTYPE_NAME: &[u8] = b"FpiDeviceElan7001Tod\0";
const ACPI_ELAN7001: &[u8] = b"ELAN7001\0";
const STATE_QUARK_NAME: &[u8] = b"elan7001-tod-device-state\0";
const FPI_DATA_PROP: &[u8] = b"fpi-data\0";
const USERNAME_PROP: &[u8] = b"username\0";
const FINGER_PROP: &[u8] = b"finger\0";

pub const DEFAULT_NR_ENROLL_STAGES: i32 = 5;
const DEFAULT_POLL_DELAY: Duration = Duration::from_millis(35);
const DEFAULT_SETTLE_DELAY: Duration = Duration::from_millis(120);
const LIFT_WAIT_POLLS: usize = 2;
const MISMATCH_COOLDOWN: Duration = Duration::from_millis(450);

static ID_TABLE: [FpIdEntry; 2] = [
    FpIdEntry::spidev(ACPI_ELAN7001.as_ptr().cast::<c_char>(), 0),
    FpIdEntry::sentinel(),
];

static DRIVER_GTYPE: OnceLock<GType> = OnceLock::new();
static STATE_QUARK: OnceLock<GQuark> = OnceLock::new();

struct CalibratedDevice {
    backend: Box<dyn SensorBackend>,
    bg: RawSensorFrame,
}

#[derive(Clone)]
struct DriverTimings {
    poll_delay: Duration,
    settle_delay: Duration,
    mismatch_cooldown: Duration,
}

impl Default for DriverTimings {
    fn default() -> Self {
        Self {
            poll_delay: DEFAULT_POLL_DELAY,
            settle_delay: DEFAULT_SETTLE_DELAY,
            mismatch_cooldown: MISMATCH_COOLDOWN,
        }
    }
}

struct TodDeviceState {
    backend_factory: Mutex<Arc<BackendFactory>>,
    timings: Mutex<DriverTimings>,
    device_slot: Arc<Mutex<Option<CalibratedDevice>>>,
    active_cancel: Mutex<Option<Arc<AtomicBool>>>,
    active_worker: Mutex<Option<JoinHandle<()>>>,
}

impl Default for TodDeviceState {
    fn default() -> Self {
        let default_factory: BackendFactory = Box::new(SpidevBackend::open);
        Self {
            backend_factory: Mutex::new(Arc::new(default_factory)),
            timings: Mutex::new(DriverTimings::default()),
            device_slot: Arc::new(Mutex::new(None)),
            active_cancel: Mutex::new(None),
            active_worker: Mutex::new(None),
        }
    }
}

/// Thread-safe handle to a caller `GMainContext` (`g_main_context_invoke_full` is thread-safe).
struct MainContextHandle(*mut GMainContext);
unsafe impl Send for MainContextHandle {}

impl MainContextHandle {
    unsafe fn capture_current() -> Self {
        Self(g_main_context_ref_thread_default())
    }

    fn dispatch(&self, func: impl FnOnce() + Send + 'static) {
        type Payload = Option<Box<dyn FnOnce() + Send>>;

        unsafe extern "C" fn trampoline(user_data: gpointer) -> gboolean {
            if !user_data.is_null() {
                let payload = &mut *user_data.cast::<Payload>();
                if let Some(f) = payload.take() {
                    f();
                }
            }
            G_SOURCE_REMOVE
        }

        unsafe extern "C" fn destroy(user_data: gpointer) {
            if !user_data.is_null() {
                drop(Box::from_raw(user_data.cast::<Payload>()));
            }
        }

        let boxed: Payload = Some(Box::new(func));
        let raw = Box::into_raw(Box::new(boxed)).cast::<c_void>();
        unsafe {
            g_main_context_invoke_full(
                self.0,
                G_PRIORITY_DEFAULT,
                Some(trampoline),
                raw,
                Some(destroy),
            );
        }
    }
}

impl Drop for MainContextHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { g_main_context_unref(self.0) };
        }
    }
}

/// Owned `FpDevice` reference passed to main-loop completion closures.
struct DeviceRef(*mut FpDevice);
unsafe impl Send for DeviceRef {}

impl DeviceRef {
    unsafe fn new_ref(device: *mut FpDevice) -> Self {
        if !device.is_null() {
            g_object_ref(device.cast::<c_void>());
        }
        Self(device)
    }

    fn as_ptr(&self) -> *mut FpDevice {
        self.0
    }
}

impl Drop for DeviceRef {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { g_object_unref(self.0.cast::<c_void>()) };
        }
    }
}

fn state_quark() -> GQuark {
    *STATE_QUARK.get_or_init(|| unsafe {
        g_quark_from_static_string(STATE_QUARK_NAME.as_ptr().cast::<c_char>())
    })
}

unsafe extern "C" fn drop_device_state(ptr: gpointer) {
    if !ptr.is_null() {
        let state = Box::from_raw(ptr.cast::<TodDeviceState>());
        if let Some(flag) = state.active_cancel.lock().ok().and_then(|mut g| g.take()) {
            flag.store(true, Ordering::SeqCst);
        }
        if let Some(handle) = state.active_worker.lock().ok().and_then(|mut g| g.take()) {
            let _ = handle.join();
        }
        drop(state);
    }
}

unsafe extern "C" fn elan7001_instance_init(instance: gpointer, _g_class: gpointer) {
    if instance.is_null() {
        return;
    }
    let state = Box::into_raw(Box::new(TodDeviceState::default())).cast::<c_void>();
    g_object_set_qdata_full(instance, state_quark(), state, Some(drop_device_state));
}

unsafe fn get_state<'a>(device: *mut FpDevice) -> Option<&'a TodDeviceState> {
    if device.is_null() {
        return None;
    }
    let ptr = g_object_get_qdata(device.cast::<c_void>(), state_quark()).cast::<TodDeviceState>();
    ptr.as_ref()
}

unsafe fn make_device_error(code: i32, detail: &str) -> *mut GError {
    let fmt = b"%s\0".as_ptr().cast::<c_char>();
    let c_detail = CString::new(detail.replace('\0', " "))
        .unwrap_or_else(|_| CString::new("ELAN7001 driver error").expect("static cstr"));
    fpi_device_error_new_msg(code, fmt, c_detail.as_ptr())
}

unsafe fn make_retry_error(code: i32, detail: &str) -> *mut GError {
    let fmt = b"%s\0".as_ptr().cast::<c_char>();
    let c_detail = CString::new(detail.replace('\0', " "))
        .unwrap_or_else(|_| CString::new("Retry scan").expect("static cstr"));
    fpi_device_retry_new_msg(code, fmt, c_detail.as_ptr())
}

unsafe fn make_cancelled_error() -> *mut GError {
    let msg = b"Operation cancelled\0".as_ptr().cast::<c_char>();
    g_error_new_literal(g_io_error_quark(), G_IO_ERROR_CANCELLED, msg)
}

fn sleep_cancellable(total: Duration, step: Duration, cancel: &AtomicBool) -> bool {
    if total.is_zero() {
        return cancel.load(Ordering::SeqCst);
    }
    let step = if step.is_zero() {
        Duration::from_millis(5)
    } else {
        step
    };
    let deadline = Instant::now() + total;
    while !cancel.load(Ordering::SeqCst) {
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        thread::sleep((deadline - now).min(step));
    }
    true
}

fn capture_settled_sample(
    dev: &mut CalibratedDevice,
    timings: &DriverTimings,
    cancel: &AtomicBool,
) -> Result<Option<Result<FingerprintSample, String>>, String> {
    if sleep_cancellable(timings.settle_delay, Duration::from_millis(15), cancel) {
        return Ok(None);
    }
    let (processed, presence) = dev.backend.capture_frame(&dev.bg)?;
    if presence != FingerPresence::Fingerprint {
        return Ok(Some(Err(
            "Finger lifted before settled scan completed; center finger and hold steady"
                .to_string(),
        )));
    }
    Ok(Some(
        extract_sample(&processed, QualityConfig::default())
            .map_err(|e| format!("Poor scan quality ({e}); press finger flat on sensor")),
    ))
}

unsafe fn extract_template_from_print(print: *mut FpPrint) -> Result<EnrollmentTemplate, String> {
    if print.is_null() {
        return Err("null FpPrint".to_string());
    }
    let mut variant: *mut GVariant = std::ptr::null_mut();
    g_object_get(
        print.cast::<c_void>(),
        FPI_DATA_PROP.as_ptr().cast::<c_char>(),
        &mut variant,
        std::ptr::null::<c_char>(),
    );
    if variant.is_null() {
        return Err("FpPrint has no stored fpi-data payload".to_string());
    }

    let ay_type = b"ay\0".as_ptr().cast::<GVariantType>();
    if g_variant_is_of_type(variant, ay_type) == GFALSE {
        g_variant_unref(variant);
        return Err("FpPrint fpi-data payload is not an 'ay' byte array".to_string());
    }

    let mut len: usize = 0;
    let ptr = g_variant_get_fixed_array(variant, &mut len, 1).cast::<u8>();
    let res = if ptr.is_null() || len == 0 {
        Err("FpPrint fpi-data byte array is empty".to_string())
    } else {
        let bytes = std::slice::from_raw_parts(ptr, len);
        match std::str::from_utf8(bytes) {
            Ok(text) => deserialize_template(text).map_err(|e| e.to_string()),
            Err(e) => Err(format!("fpi-data is not valid UTF-8 template text: {e}")),
        }
    };
    g_variant_unref(variant);
    res
}

unsafe fn enroll_print_metadata(print: *mut FpPrint) -> (String, String) {
    let mut username_ptr: *mut c_char = std::ptr::null_mut();
    let mut finger_val: i32 = 0;
    if !print.is_null() {
        g_object_get(
            print.cast::<c_void>(),
            USERNAME_PROP.as_ptr().cast::<c_char>(),
            &mut username_ptr,
            FINGER_PROP.as_ptr().cast::<c_char>(),
            &mut finger_val,
            std::ptr::null::<c_char>(),
        );
    }
    let user = if username_ptr.is_null() {
        "fprintd".to_string()
    } else {
        let raw = CStr::from_ptr(username_ptr).to_string_lossy().into_owned();
        ffi_free_cstr(username_ptr);
        sanitize_id(&raw, "fprintd")
    };
    let finger = format!("finger-{finger_val}");
    (user, finger)
}

unsafe fn ffi_free_cstr(ptr: *mut c_char) {
    extern "C" {
        fn g_free(mem: gpointer);
    }
    if !ptr.is_null() {
        g_free(ptr.cast::<c_void>());
    }
}

fn sanitize_id(input: &str, fallback: &str) -> String {
    let filtered: String = input
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        .collect();
    if filtered.is_empty() {
        fallback.to_string()
    } else {
        filtered
    }
}

unsafe fn spawn_worker(state: &TodDeviceState, f: impl FnOnce() + Send + 'static) {
    let prev = state.active_worker.lock().ok().and_then(|mut g| g.take());
    let handle = thread::spawn(move || {
        if let Some(prev_handle) = prev {
            let _ = prev_handle.join();
        }
        f();
    });
    if let Ok(mut guard) = state.active_worker.lock() {
        *guard = Some(handle);
    }
}

unsafe extern "C" fn elan7001_open(device: *mut FpDevice) {
    let Some(state) = get_state(device) else {
        fpi_device_open_complete(
            device,
            make_device_error(FP_DEVICE_ERROR_GENERAL, "missing device state"),
        );
        return;
    };

    let raw_udev =
        fpi_device_get_udev_data(device, FPI_DEVICE_UDEV_SUBTYPE_SPIDEV).cast::<c_char>();
    let spidev_path = if raw_udev.is_null() {
        PathBuf::from("/dev/spidev0.0")
    } else {
        PathBuf::from(CStr::from_ptr(raw_udev).to_string_lossy().into_owned())
    };

    let factory = match state.backend_factory.lock() {
        Ok(g) => Arc::clone(&g),
        Err(_) => {
            fpi_device_open_complete(
                device,
                make_device_error(FP_DEVICE_ERROR_GENERAL, "state lock poisoned"),
            );
            return;
        }
    };
    let slot = Arc::clone(&state.device_slot);
    let ctx = MainContextHandle::capture_current();
    let dev_ref = DeviceRef::new_ref(device);

    spawn_worker(state, move || {
        let init_res = (|| -> Result<CalibratedDevice, String> {
            let mut backend = factory(&spidev_path)?;
            let bg = backend.initialize_and_calibrate()?;
            Ok(CalibratedDevice { backend, bg })
        })();

        match init_res {
            Ok(calibrated) => {
                if let Ok(mut guard) = slot.lock() {
                    *guard = Some(calibrated);
                }
                ctx.dispatch(move || {
                    fpi_device_open_complete(dev_ref.as_ptr(), std::ptr::null_mut());
                });
            }
            Err(err_msg) => {
                ctx.dispatch(move || {
                    let err = make_device_error(FP_DEVICE_ERROR_GENERAL, &err_msg);
                    fpi_device_open_complete(dev_ref.as_ptr(), err);
                });
            }
        }
    });
}

unsafe extern "C" fn elan7001_close(device: *mut FpDevice) {
    let Some(state) = get_state(device) else {
        fpi_device_close_complete(device, std::ptr::null_mut());
        return;
    };
    if let Some(flag) = state.active_cancel.lock().ok().and_then(|mut g| g.take()) {
        flag.store(true, Ordering::SeqCst);
    }
    let prev = state.active_worker.lock().ok().and_then(|mut g| g.take());
    let slot = Arc::clone(&state.device_slot);
    let ctx = MainContextHandle::capture_current();
    let dev_ref = DeviceRef::new_ref(device);

    thread::spawn(move || {
        if let Some(handle) = prev {
            let _ = handle.join();
        }
        if let Ok(mut guard) = slot.lock() {
            *guard = None;
        }
        ctx.dispatch(move || {
            fpi_device_close_complete(dev_ref.as_ptr(), std::ptr::null_mut());
        });
    });
}

unsafe extern "C" fn elan7001_enroll(device: *mut FpDevice) {
    let Some(state) = get_state(device) else {
        fpi_device_enroll_complete(
            device,
            std::ptr::null_mut(),
            make_device_error(FP_DEVICE_ERROR_GENERAL, "missing device state"),
        );
        return;
    };

    let calibrated = match state.device_slot.lock().ok().and_then(|mut g| g.take()) {
        Some(c) => c,
        None => {
            fpi_device_enroll_complete(
                device,
                std::ptr::null_mut(),
                make_device_error(FP_DEVICE_ERROR_NOT_OPEN, "device is not open/calibrated"),
            );
            return;
        }
    };

    let mut enroll_print: *mut FpPrint = std::ptr::null_mut();
    fpi_device_get_enroll_data(device, &mut enroll_print);
    let (user, finger) = enroll_print_metadata(enroll_print);

    let cancel = Arc::new(AtomicBool::new(false));
    if let Ok(mut guard) = state.active_cancel.lock() {
        *guard = Some(Arc::clone(&cancel));
    }
    let timings = state.timings.lock().map(|g| g.clone()).unwrap_or_default();
    let slot = Arc::clone(&state.device_slot);
    let ctx = MainContextHandle::capture_current();
    let dev_ref = DeviceRef::new_ref(device);

    spawn_worker(state, move || {
        let mut dev = calibrated;
        let mut tpl = EnrollmentTemplate::new(user, finger);
        let mut completed: i32 = 0;

        let enroll_res: Result<Option<String>, String> = (|| {
            let mut need_lift = false;
            while completed < DEFAULT_NR_ENROLL_STAGES {
                if cancel.load(Ordering::SeqCst) {
                    return Ok(None);
                }

                if need_lift {
                    let mut clean_empty = 0usize;
                    while clean_empty < LIFT_WAIT_POLLS {
                        if cancel.load(Ordering::SeqCst) {
                            return Ok(None);
                        }
                        let (_proc, presence) = dev.backend.capture_frame(&dev.bg)?;
                        if presence == FingerPresence::Empty {
                            clean_empty += 1;
                        } else {
                            clean_empty = 0;
                        }
                        if sleep_cancellable(timings.poll_delay, Duration::from_millis(10), &cancel)
                        {
                            return Ok(None);
                        }
                    }
                }

                // Signal libfprint/GNOME that sensor is ready for the next touch.
                let dev_need = DeviceRef::new_ref(dev_ref.as_ptr());
                ctx.dispatch(move || {
                    fpi_device_report_finger_status_changes(
                        dev_need.as_ptr(),
                        FP_FINGER_STATUS_NEEDED,
                        FP_FINGER_STATUS_PRESENT,
                    );
                });

                // Poll for finger touch.
                loop {
                    if cancel.load(Ordering::SeqCst) {
                        return Ok(None);
                    }
                    let (_proc, presence) = dev.backend.capture_frame(&dev.bg)?;
                    if presence == FingerPresence::Fingerprint {
                        break;
                    }
                    if sleep_cancellable(timings.poll_delay, Duration::from_millis(10), &cancel) {
                        return Ok(None);
                    }
                }

                let dev_pres = DeviceRef::new_ref(dev_ref.as_ptr());
                ctx.dispatch(move || {
                    fpi_device_report_finger_status_changes(
                        dev_pres.as_ptr(),
                        FP_FINGER_STATUS_PRESENT,
                        FP_FINGER_STATUS_NEEDED,
                    );
                });

                match capture_settled_sample(&mut dev, &timings, &cancel)? {
                    None => return Ok(None),
                    Some(Ok(sample)) => {
                        tpl.push_sample(sample);
                        completed += 1;
                        let stage_now = completed;
                        let dev_prog = DeviceRef::new_ref(dev_ref.as_ptr());
                        ctx.dispatch(move || {
                            fpi_device_enroll_progress(
                                dev_prog.as_ptr(),
                                stage_now,
                                std::ptr::null_mut(),
                                std::ptr::null_mut(),
                            );
                        });
                        need_lift = completed < DEFAULT_NR_ENROLL_STAGES;
                    }
                    Some(Err(retry_msg)) => {
                        let stage_now = completed;
                        let dev_retry = DeviceRef::new_ref(dev_ref.as_ptr());
                        ctx.dispatch(move || {
                            let retry = make_retry_error(FP_DEVICE_RETRY_CENTER_FINGER, &retry_msg);
                            fpi_device_enroll_progress(
                                dev_retry.as_ptr(),
                                stage_now,
                                std::ptr::null_mut(),
                                retry,
                            );
                        });
                        need_lift = true;
                    }
                }
            }
            Ok(Some(serialize_template(&tpl)))
        })();

        if let Ok(mut guard) = slot.lock() {
            *guard = Some(dev);
        }

        ctx.dispatch(move || {
            let d = dev_ref.as_ptr();
            if let Some(st) = get_state(d) {
                if let Ok(mut g) = st.active_cancel.lock() {
                    *g = None;
                }
            }
            match enroll_res {
                Ok(Some(serialized)) => {
                    let mut out_print: *mut FpPrint = std::ptr::null_mut();
                    fpi_device_get_enroll_data(d, &mut out_print);
                    if out_print.is_null() {
                        fpi_device_enroll_complete(
                            d,
                            std::ptr::null_mut(),
                            make_device_error(
                                FP_DEVICE_ERROR_GENERAL,
                                "missing target FpPrint during enroll completion",
                            ),
                        );
                        return;
                    }
                    let bytes = serialized.as_bytes();
                    let variant = g_variant_new_fixed_array(
                        b"y\0".as_ptr().cast::<GVariantType>(),
                        bytes.as_ptr().cast::<c_void>(),
                        bytes.len(),
                        1,
                    );
                    fpi_print_set_type(out_print, FPI_PRINT_RAW);
                    fpi_print_set_device_stored(out_print, GFALSE);
                    g_object_set(
                        out_print.cast::<c_void>(),
                        FPI_DATA_PROP.as_ptr().cast::<c_char>(),
                        variant,
                        std::ptr::null::<c_char>(),
                    );
                    g_object_ref(out_print.cast::<c_void>());
                    fpi_device_enroll_complete(d, out_print, std::ptr::null_mut());
                }
                Ok(None) => {
                    fpi_device_enroll_complete(d, std::ptr::null_mut(), make_cancelled_error());
                }
                Err(msg) => {
                    fpi_device_enroll_complete(
                        d,
                        std::ptr::null_mut(),
                        make_device_error(FP_DEVICE_ERROR_GENERAL, &msg),
                    );
                }
            }
        });
    });
}

enum VerifyOutcome {
    Matched,
    Mismatch,
    Retry(String),
    Cancelled,
}

unsafe extern "C" fn elan7001_verify(device: *mut FpDevice) {
    let Some(state) = get_state(device) else {
        fpi_device_verify_complete(
            device,
            make_device_error(FP_DEVICE_ERROR_GENERAL, "missing device state"),
        );
        return;
    };

    let mut enrolled_print: *mut FpPrint = std::ptr::null_mut();
    fpi_device_get_verify_data(device, &mut enrolled_print);
    let template = match extract_template_from_print(enrolled_print) {
        Ok(t) => t,
        Err(msg) => {
            fpi_device_verify_complete(
                device,
                make_device_error(FP_DEVICE_ERROR_DATA_INVALID, &msg),
            );
            return;
        }
    };

    let calibrated = match state.device_slot.lock().ok().and_then(|mut g| g.take()) {
        Some(c) => c,
        None => {
            fpi_device_verify_complete(
                device,
                make_device_error(FP_DEVICE_ERROR_NOT_OPEN, "device is not open/calibrated"),
            );
            return;
        }
    };

    let cancel = Arc::new(AtomicBool::new(false));
    if let Ok(mut guard) = state.active_cancel.lock() {
        *guard = Some(Arc::clone(&cancel));
    }
    let timings = state.timings.lock().map(|g| g.clone()).unwrap_or_default();
    let slot = Arc::clone(&state.device_slot);
    let ctx = MainContextHandle::capture_current();
    let dev_ref = DeviceRef::new_ref(device);

    spawn_worker(state, move || {
        let mut dev = calibrated;
        let mcfg = MatcherConfig::default();

        let res: Result<VerifyOutcome, String> = (|| {
            let dev_need = DeviceRef::new_ref(dev_ref.as_ptr());
            ctx.dispatch(move || {
                fpi_device_report_finger_status_changes(
                    dev_need.as_ptr(),
                    FP_FINGER_STATUS_NEEDED,
                    FP_FINGER_STATUS_PRESENT,
                );
            });

            loop {
                if cancel.load(Ordering::SeqCst) {
                    return Ok(VerifyOutcome::Cancelled);
                }
                let (_proc, presence) = dev.backend.capture_frame(&dev.bg)?;
                if presence == FingerPresence::Fingerprint {
                    break;
                }
                if sleep_cancellable(timings.poll_delay, Duration::from_millis(10), &cancel) {
                    return Ok(VerifyOutcome::Cancelled);
                }
            }

            let dev_pres = DeviceRef::new_ref(dev_ref.as_ptr());
            ctx.dispatch(move || {
                fpi_device_report_finger_status_changes(
                    dev_pres.as_ptr(),
                    FP_FINGER_STATUS_PRESENT,
                    FP_FINGER_STATUS_NEEDED,
                );
            });

            // Capture settled sample (allowing one quick retry if initial press is blurry).
            let mut last_err = None;
            for _ in 0..2 {
                match capture_settled_sample(&mut dev, &timings, &cancel)? {
                    None => return Ok(VerifyOutcome::Cancelled),
                    Some(Ok(probe)) => {
                        let matched = matches!(
                            verify_probe(&probe, &template, mcfg).outcome,
                            MatchOutcome::Match { .. }
                        );
                        if !matched && !timings.mismatch_cooldown.is_zero() {
                            let dev_fail = DeviceRef::new_ref(dev_ref.as_ptr());
                            ctx.dispatch(move || {
                                fpi_device_verify_report(
                                    dev_fail.as_ptr(),
                                    FPI_MATCH_FAIL,
                                    std::ptr::null_mut(),
                                    std::ptr::null_mut(),
                                );
                            });
                            let _ = sleep_cancellable(
                                timings.mismatch_cooldown,
                                Duration::from_millis(20),
                                &cancel,
                            );
                        }
                        return Ok(if matched {
                            VerifyOutcome::Matched
                        } else {
                            VerifyOutcome::Mismatch
                        });
                    }
                    Some(Err(err_msg)) => {
                        last_err = Some(err_msg);
                    }
                }
            }
            Ok(VerifyOutcome::Retry(
                last_err.unwrap_or_else(|| "Scan quality too low".to_string()),
            ))
        })();

        if let Ok(mut guard) = slot.lock() {
            *guard = Some(dev);
        }

        let cooldown_already_reported =
            matches!(res, Ok(VerifyOutcome::Mismatch)) && !timings.mismatch_cooldown.is_zero();

        ctx.dispatch(move || {
            let d = dev_ref.as_ptr();
            if let Some(st) = get_state(d) {
                if let Ok(mut g) = st.active_cancel.lock() {
                    *g = None;
                }
            }
            fpi_device_report_finger_status_changes(
                d,
                FP_FINGER_STATUS_NONE,
                FP_FINGER_STATUS_PRESENT | FP_FINGER_STATUS_NEEDED,
            );
            match res {
                Ok(VerifyOutcome::Matched) => {
                    fpi_device_verify_report(
                        d,
                        FPI_MATCH_SUCCESS,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    );
                    fpi_device_verify_complete(d, std::ptr::null_mut());
                }
                Ok(VerifyOutcome::Mismatch) => {
                    if !cooldown_already_reported {
                        fpi_device_verify_report(
                            d,
                            FPI_MATCH_FAIL,
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                        );
                    }
                    fpi_device_verify_complete(d, std::ptr::null_mut());
                }
                Ok(VerifyOutcome::Retry(msg)) => {
                    let retry = make_retry_error(FP_DEVICE_RETRY_CENTER_FINGER, &msg);
                    fpi_device_verify_report(d, FPI_MATCH_ERROR, std::ptr::null_mut(), retry);
                    fpi_device_verify_complete(d, std::ptr::null_mut());
                }
                Ok(VerifyOutcome::Cancelled) => {
                    fpi_device_verify_complete(d, make_cancelled_error());
                }
                Err(msg) => {
                    fpi_device_verify_complete(d, make_device_error(FP_DEVICE_ERROR_GENERAL, &msg));
                }
            }
        });
    });
}

enum IdentifyOutcome {
    Matched(usize),
    NoMatch,
    Retry(String),
    Cancelled,
}

unsafe extern "C" fn elan7001_identify(device: *mut FpDevice) {
    let Some(state) = get_state(device) else {
        fpi_device_identify_complete(
            device,
            make_device_error(FP_DEVICE_ERROR_GENERAL, "missing device state"),
        );
        return;
    };

    let mut prints_arr: *mut GPtrArray = std::ptr::null_mut();
    fpi_device_get_identify_data(device, &mut prints_arr);
    let mut gallery: Vec<(usize, EnrollmentTemplate)> = Vec::new();
    if !prints_arr.is_null() {
        let len = (*prints_arr).len as usize;
        let slice = if len == 0 || (*prints_arr).pdata.is_null() {
            &[]
        } else {
            std::slice::from_raw_parts((*prints_arr).pdata, len)
        };
        for (idx, &raw_print) in slice.iter().enumerate() {
            if let Ok(tpl) = extract_template_from_print(raw_print.cast::<FpPrint>()) {
                gallery.push((idx, tpl));
            }
        }
    }

    let calibrated = match state.device_slot.lock().ok().and_then(|mut g| g.take()) {
        Some(c) => c,
        None => {
            fpi_device_identify_complete(
                device,
                make_device_error(FP_DEVICE_ERROR_NOT_OPEN, "device is not open/calibrated"),
            );
            return;
        }
    };

    let cancel = Arc::new(AtomicBool::new(false));
    if let Ok(mut guard) = state.active_cancel.lock() {
        *guard = Some(Arc::clone(&cancel));
    }
    let timings = state.timings.lock().map(|g| g.clone()).unwrap_or_default();
    let slot = Arc::clone(&state.device_slot);
    let ctx = MainContextHandle::capture_current();
    let dev_ref = DeviceRef::new_ref(device);

    spawn_worker(state, move || {
        let mut dev = calibrated;
        let mcfg = MatcherConfig::default();

        let res: Result<IdentifyOutcome, String> = (|| {
            let dev_need = DeviceRef::new_ref(dev_ref.as_ptr());
            ctx.dispatch(move || {
                fpi_device_report_finger_status_changes(
                    dev_need.as_ptr(),
                    FP_FINGER_STATUS_NEEDED,
                    FP_FINGER_STATUS_PRESENT,
                );
            });

            loop {
                if cancel.load(Ordering::SeqCst) {
                    return Ok(IdentifyOutcome::Cancelled);
                }
                let (_proc, presence) = dev.backend.capture_frame(&dev.bg)?;
                if presence == FingerPresence::Fingerprint {
                    break;
                }
                if sleep_cancellable(timings.poll_delay, Duration::from_millis(10), &cancel) {
                    return Ok(IdentifyOutcome::Cancelled);
                }
            }

            let dev_pres = DeviceRef::new_ref(dev_ref.as_ptr());
            ctx.dispatch(move || {
                fpi_device_report_finger_status_changes(
                    dev_pres.as_ptr(),
                    FP_FINGER_STATUS_PRESENT,
                    FP_FINGER_STATUS_NEEDED,
                );
            });

            let mut last_err = None;
            for _ in 0..2 {
                match capture_settled_sample(&mut dev, &timings, &cancel)? {
                    None => return Ok(IdentifyOutcome::Cancelled),
                    Some(Ok(probe)) => {
                        let mut best: Option<(usize, u32)> = None;
                        for (idx, tpl) in &gallery {
                            let detail = verify_probe(&probe, tpl, mcfg);
                            if let MatchOutcome::Match { score, .. } = detail.outcome {
                                if best.map_or(true, |(_, best_score)| score > best_score) {
                                    best = Some((*idx, score));
                                }
                            }
                        }
                        if let Some((best_idx, _)) = best {
                            return Ok(IdentifyOutcome::Matched(best_idx));
                        }
                        let _ = sleep_cancellable(
                            timings.mismatch_cooldown,
                            Duration::from_millis(20),
                            &cancel,
                        );
                        return Ok(IdentifyOutcome::NoMatch);
                    }
                    Some(Err(err_msg)) => {
                        last_err = Some(err_msg);
                    }
                }
            }
            Ok(IdentifyOutcome::Retry(
                last_err.unwrap_or_else(|| "Scan quality too low".to_string()),
            ))
        })();

        if let Ok(mut guard) = slot.lock() {
            *guard = Some(dev);
        }

        ctx.dispatch(move || {
            let d = dev_ref.as_ptr();
            if let Some(st) = get_state(d) {
                if let Ok(mut g) = st.active_cancel.lock() {
                    *g = None;
                }
            }
            fpi_device_report_finger_status_changes(
                d,
                FP_FINGER_STATUS_NONE,
                FP_FINGER_STATUS_PRESENT | FP_FINGER_STATUS_NEEDED,
            );
            match res {
                Ok(IdentifyOutcome::Matched(idx)) => {
                    let mut arr: *mut GPtrArray = std::ptr::null_mut();
                    fpi_device_get_identify_data(d, &mut arr);
                    let match_print = if !arr.is_null() && idx < (*arr).len as usize {
                        (*(*arr).pdata.add(idx)).cast::<FpPrint>()
                    } else {
                        std::ptr::null_mut()
                    };
                    fpi_device_identify_report(
                        d,
                        match_print,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    );
                    fpi_device_identify_complete(d, std::ptr::null_mut());
                }
                Ok(IdentifyOutcome::NoMatch) => {
                    fpi_device_identify_report(
                        d,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    );
                    fpi_device_identify_complete(d, std::ptr::null_mut());
                }
                Ok(IdentifyOutcome::Retry(msg)) => {
                    let retry = make_retry_error(FP_DEVICE_RETRY_CENTER_FINGER, &msg);
                    fpi_device_identify_report(
                        d,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        retry,
                    );
                    fpi_device_identify_complete(d, std::ptr::null_mut());
                }
                Ok(IdentifyOutcome::Cancelled) => {
                    fpi_device_identify_complete(d, make_cancelled_error());
                }
                Err(msg) => {
                    fpi_device_identify_complete(
                        d,
                        make_device_error(FP_DEVICE_ERROR_GENERAL, &msg),
                    );
                }
            }
        });
    });
}

unsafe extern "C" fn elan7001_cancel(device: *mut FpDevice) {
    if let Some(state) = get_state(device) {
        if let Some(flag) = state.active_cancel.lock().ok().and_then(|g| g.clone()) {
            flag.store(true, Ordering::SeqCst);
        }
    }
}

unsafe extern "C" fn elan7001_class_init(g_class: gpointer, _class_data: gpointer) {
    let dev_class = &mut *g_class.cast::<FpDeviceClass>();
    dev_class.id = DRIVER_ID.as_ptr().cast::<c_char>();
    dev_class.full_name = DRIVER_NAME.as_ptr().cast::<c_char>();
    dev_class.device_type = FP_DEVICE_TYPE_UDEV;
    dev_class.id_table = ID_TABLE.as_ptr();
    dev_class.nr_enroll_stages = DEFAULT_NR_ENROLL_STAGES;
    dev_class.scan_type = FP_SCAN_TYPE_PRESS;
    dev_class.temp_hot_seconds = -1;

    dev_class.open = Some(elan7001_open);
    dev_class.close = Some(elan7001_close);
    dev_class.enroll = Some(elan7001_enroll);
    dev_class.verify = Some(elan7001_verify);
    dev_class.identify = Some(elan7001_identify);
    dev_class.cancel = Some(elan7001_cancel);

    fpi_device_class_auto_initialize_features(dev_class);
}

/// Entry point resolved by `libfprint-2` TOD loader (`tod-shared-loader.c`).
#[no_mangle]
pub extern "C" fn fpi_tod_shared_driver_get_type() -> GType {
    *DRIVER_GTYPE.get_or_init(|| unsafe {
        let parent = fp_device_get_type();
        let mut query = GTypeQuery::default();
        g_type_query(parent, &mut query);

        let class_size = if query.class_size != 0 {
            query.class_size
        } else {
            std::mem::size_of::<FpDeviceClass>() as u32
        };
        let instance_size = if query.instance_size != 0 {
            query.instance_size
        } else {
            24
        };

        g_type_register_static_simple(
            parent,
            GTYPE_NAME.as_ptr().cast::<c_char>(),
            class_size,
            Some(elan7001_class_init),
            instance_size,
            Some(elan7001_instance_init),
            0,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use elan7001_capture::ProcessedFrame;
    use ffi::{
        fp_device_get_driver, fp_device_get_features, fp_device_get_name,
        fp_device_get_nr_enroll_stages, fp_device_get_scan_type, g_error_free, g_object_new,
        g_object_unref, g_type_is_a, GCancellable, FP_DEVICE_FEATURE_IDENTIFY,
        FP_DEVICE_FEATURE_VERIFY, FP_FINGER_RIGHT_INDEX,
    };
    use std::collections::VecDeque;
    use std::path::Path;
    use std::sync::atomic::AtomicUsize;

    extern "C" {
        fn fp_print_new(device: *mut FpDevice) -> *mut FpPrint;
        fn fp_print_set_finger(print: *mut FpPrint, finger: i32);
        fn fp_print_set_username(print: *mut FpPrint, username: *const c_char);
        fn fp_print_serialize(
            print: *mut FpPrint,
            data: *mut *mut u8,
            length: *mut usize,
            error: *mut *mut GError,
        ) -> gboolean;
        fn fp_print_deserialize(
            data: *const u8,
            length: usize,
            error: *mut *mut GError,
        ) -> *mut FpPrint;
        fn fp_device_open_sync(
            device: *mut FpDevice,
            cancellable: *mut GCancellable,
            error: *mut *mut GError,
        ) -> gboolean;
        fn fp_device_close_sync(
            device: *mut FpDevice,
            cancellable: *mut GCancellable,
            error: *mut *mut GError,
        ) -> gboolean;
        fn fp_device_enroll_sync(
            device: *mut FpDevice,
            template_print: *mut FpPrint,
            cancellable: *mut GCancellable,
            progress_cb: Option<
                unsafe extern "C" fn(*mut FpDevice, i32, *mut FpPrint, gpointer, *mut GError),
            >,
            progress_data: gpointer,
            error: *mut *mut GError,
        ) -> *mut FpPrint;
        fn fp_device_verify_sync(
            device: *mut FpDevice,
            enrolled_print: *mut FpPrint,
            cancellable: *mut GCancellable,
            match_cb: Option<
                unsafe extern "C" fn(
                    *mut FpDevice,
                    *mut FpPrint,
                    *mut FpPrint,
                    gpointer,
                    *mut GError,
                ),
            >,
            match_data: gpointer,
            matched: *mut gboolean,
            print: *mut *mut FpPrint,
            error: *mut *mut GError,
        ) -> gboolean;
        fn fp_device_identify_sync(
            device: *mut FpDevice,
            prints: *mut GPtrArray,
            cancellable: *mut GCancellable,
            match_cb: Option<
                unsafe extern "C" fn(
                    *mut FpDevice,
                    *mut FpPrint,
                    *mut FpPrint,
                    gpointer,
                    *mut GError,
                ),
            >,
            match_data: gpointer,
            matched_print: *mut *mut FpPrint,
            print: *mut *mut FpPrint,
            error: *mut *mut GError,
        ) -> gboolean;
        fn g_ptr_array_new_with_free_func(notify: ffi::GDestroyNotify) -> *mut GPtrArray;
        fn g_ptr_array_add(array: *mut GPtrArray, data: gpointer);
        fn g_ptr_array_unref(array: *mut GPtrArray);
        fn g_cancellable_new() -> *mut GCancellable;
        fn g_cancellable_cancel(cancellable: *mut GCancellable);
        fn g_free(mem: gpointer);
    }

    fn make_synthetic_ridge_frame(seed: u32, dx: f32, dy: f32) -> ProcessedFrame {
        let w = 80usize;
        let h = 80usize;
        let cx1 = 32.0 + ((seed % 7) as f32) * 2.5;
        let cy1 = 34.0 + (((seed / 7) % 7) as f32) * 2.0;
        let cx2 = 52.0 - ((seed % 5) as f32) * 2.2;
        let cy2 = 46.0 + (((seed / 3) % 5) as f32) * 2.0;
        let ridge_freq = if seed == 11 { 0.78 } else { 0.92 };
        let mut pixels = vec![0u8; w * h];
        for y in 0..h {
            for x in 0..w {
                let rx = (x as f32) - dx;
                let ry = (y as f32) - dy;
                let r1 = ((rx - cx1).powi(2) + (ry - cy1).powi(2)).sqrt();
                let a1 = (ry - cy1).atan2(rx - cx1);
                let r2 = ((rx - cx2).powi(2) + (ry - cy2).powi(2)).sqrt();
                let a2 = (ry - cy2).atan2(rx - cx2);
                let warp = 3.0 * (a1 * 2.0 + (seed as f32) * 1.1).sin()
                    + 2.4 * (a2 * 3.0 + (seed as f32) * 1.7).cos()
                    + 1.5 * ((rx * 0.19) + (seed as f32) * 0.9).sin();
                let signal = (ridge_freq * (r1 + 0.35 * r2) + warp).cos()
                    + 0.32 * (0.45 * rx + 0.25 * ry + (seed as f32) * 1.3).sin();
                let val = 128.0 + 92.0 * signal;
                pixels[y * w + x] = val.clamp(0.0, 255.0) as u8;
            }
        }
        ProcessedFrame {
            width: 80,
            height: 80,
            pixels,
        }
    }

    fn make_flat_poor_frame() -> ProcessedFrame {
        ProcessedFrame {
            width: 80,
            height: 80,
            pixels: vec![120; 80 * 80],
        }
    }

    struct ScriptedMockBackend {
        queue: Arc<Mutex<VecDeque<(ProcessedFrame, FingerPresence)>>>,
    }

    impl SensorBackend for ScriptedMockBackend {
        fn initialize_and_calibrate(&mut self) -> Result<RawSensorFrame, String> {
            Ok(RawSensorFrame {
                width: 80,
                height: 80,
                pixels: vec![3000; 80 * 80],
            })
        }

        fn capture_frame(
            &mut self,
            _bg: &RawSensorFrame,
        ) -> Result<(ProcessedFrame, FingerPresence), String> {
            let mut q = self.queue.lock().expect("queue");
            Ok(q.pop_front()
                .unwrap_or_else(|| (make_flat_poor_frame(), FingerPresence::Empty)))
        }
    }

    fn attach_mock_backend(
        device: *mut FpDevice,
        queue: Arc<Mutex<VecDeque<(ProcessedFrame, FingerPresence)>>>,
    ) {
        unsafe {
            let state = get_state(device).expect("state");
            let factory: BackendFactory = Box::new(move |_path: &Path| {
                Ok(Box::new(ScriptedMockBackend {
                    queue: Arc::clone(&queue),
                }))
            });
            *state.backend_factory.lock().unwrap() = Arc::new(factory);
            *state.timings.lock().unwrap() = DriverTimings {
                poll_delay: Duration::from_millis(1),
                settle_delay: Duration::from_millis(0),
                mismatch_cooldown: Duration::from_millis(0),
            };
        }
    }

    #[test]
    fn fp_device_class_exact_field_offsets_match_libfprint_headers() {
        let uninit = std::mem::MaybeUninit::<FpDeviceClass>::uninit();
        let base = uninit.as_ptr() as usize;
        unsafe {
            let p = uninit.as_ptr();
            assert_eq!(std::ptr::addr_of!((*p).id) as usize - base, 136);
            assert_eq!(std::ptr::addr_of!((*p).full_name) as usize - base, 144);
            assert_eq!(std::ptr::addr_of!((*p).device_type) as usize - base, 152);
            assert_eq!(std::ptr::addr_of!((*p).id_table) as usize - base, 160);
            assert_eq!(
                std::ptr::addr_of!((*p).nr_enroll_stages) as usize - base,
                168
            );
            assert_eq!(std::ptr::addr_of!((*p).scan_type) as usize - base, 172);
            assert_eq!(std::ptr::addr_of!((*p).open) as usize - base, 192);
            assert_eq!(std::ptr::addr_of!((*p).close) as usize - base, 200);
            assert_eq!(std::ptr::addr_of!((*p).enroll) as usize - base, 208);
            assert_eq!(std::ptr::addr_of!((*p).verify) as usize - base, 216);
            assert_eq!(std::ptr::addr_of!((*p).identify) as usize - base, 224);
            assert_eq!(std::ptr::addr_of!((*p).cancel) as usize - base, 256);
            assert_eq!(std::ptr::addr_of!((*p).features) as usize - base, 264);
            assert_eq!(std::ptr::addr_of!((*p).suspend) as usize - base, 288);
            assert_eq!(std::ptr::addr_of!((*p).resume) as usize - base, 296);
        }

        let mut query = GTypeQuery::default();
        unsafe { g_type_query(fp_device_get_type(), &mut query) };
        assert_eq!(
            query.class_size as usize,
            std::mem::size_of::<FpDeviceClass>()
        );
        assert_eq!(query.instance_size, 24);
    }

    #[test]
    fn tod_driver_type_registers_and_instantiates_safely_without_hardware_io() {
        let gtype = fpi_tod_shared_driver_get_type();
        assert_ne!(gtype, 0);
        unsafe {
            assert_ne!(g_type_is_a(gtype, fp_device_get_type()), 0);
            let dev = g_object_new(gtype, std::ptr::null::<c_char>()).cast::<FpDevice>();
            assert!(!dev.is_null());
            let drv = CStr::from_ptr(fp_device_get_driver(dev)).to_string_lossy();
            let name = CStr::from_ptr(fp_device_get_name(dev)).to_string_lossy();
            assert_eq!(drv, "elan7001");
            assert!(name.contains("ELAN7001"));
            assert_eq!(fp_device_get_scan_type(dev), FP_SCAN_TYPE_PRESS);
            assert_eq!(
                fp_device_get_nr_enroll_stages(dev),
                DEFAULT_NR_ENROLL_STAGES
            );
            let features = fp_device_get_features(dev);
            assert_ne!(features & FP_DEVICE_FEATURE_VERIFY, 0);
            assert_ne!(features & FP_DEVICE_FEATURE_IDENTIFY, 0);
            g_object_unref(dev.cast::<c_void>());
        }
    }

    #[test]
    fn id_table_targets_spidev_elan7001_only_and_is_null_terminated() {
        assert_eq!(ID_TABLE[0].udev_types, FPI_DEVICE_UDEV_SUBTYPE_SPIDEV);
        let acpi = unsafe { CStr::from_ptr(ID_TABLE[0].spi_acpi_id) };
        assert_eq!(acpi.to_str().unwrap(), "ELAN7001");
        assert_eq!(ID_TABLE[0].hid_id.vid, 0);
        assert_eq!(ID_TABLE[0].hid_id.pid, 0);
        assert!(ID_TABLE[1].spi_acpi_id.is_null());
    }

    unsafe extern "C" fn enroll_progress_counter(
        _dev: *mut FpDevice,
        completed: i32,
        _print: *mut FpPrint,
        user_data: gpointer,
        error: *mut GError,
    ) {
        let (ok_count, retry_count) = &*(user_data as *const (AtomicUsize, AtomicUsize));
        if error.is_null() {
            ok_count.store(completed as usize, Ordering::SeqCst);
        } else {
            retry_count.fetch_add(1, Ordering::SeqCst);
        }
    }

    unsafe extern "C" fn verify_retry_recorder(
        _dev: *mut FpDevice,
        _match_print: *mut FpPrint,
        _scanned_print: *mut FpPrint,
        user_data: gpointer,
        error: *mut GError,
    ) {
        if !error.is_null() {
            let code_out = &*(user_data as *const AtomicUsize);
            code_out.store((*error).code as usize, Ordering::SeqCst);
        }
    }

    #[test]
    fn full_async_libfprint_open_enroll_verify_identify_cancel_close_lifecycle() {
        let gtype = fpi_tod_shared_driver_get_type();
        let queue: Arc<Mutex<VecDeque<(ProcessedFrame, FingerPresence)>>> =
            Arc::new(Mutex::new(VecDeque::new()));

        let f_genuine_a = make_synthetic_ridge_frame(11, 0.0, 0.0);
        let f_genuine_b = make_synthetic_ridge_frame(11, 1.5, -1.0);
        let f_impostor = make_synthetic_ridge_frame(42, 0.0, 0.0);
        let f_empty = make_flat_poor_frame();

        {
            let mut q = queue.lock().unwrap();
            // Stage 1: poor quality retry -> lift (2 empties) -> touch -> settled genuine
            q.push_back((f_genuine_a.clone(), FingerPresence::Fingerprint)); // triggers touch
            q.push_back((f_empty.clone(), FingerPresence::Fingerprint)); // fails quality -> retry!
            q.push_back((f_empty.clone(), FingerPresence::Empty));
            q.push_back((f_empty.clone(), FingerPresence::Empty));
            for i in 0..DEFAULT_NR_ENROLL_STAGES {
                q.push_back((f_empty.clone(), FingerPresence::Empty));
                q.push_back((f_genuine_a.clone(), FingerPresence::Fingerprint));
                q.push_back((f_genuine_a.clone(), FingerPresence::Fingerprint));
                if i + 1 < DEFAULT_NR_ENROLL_STAGES {
                    q.push_back((f_empty.clone(), FingerPresence::Empty));
                    q.push_back((f_empty.clone(), FingerPresence::Empty));
                }
            }
            // Verify #1 (genuine)
            q.push_back((f_empty.clone(), FingerPresence::Empty));
            q.push_back((f_genuine_b.clone(), FingerPresence::Fingerprint));
            q.push_back((f_genuine_b.clone(), FingerPresence::Fingerprint));
            // Verify #2 (impostor)
            q.push_back((f_impostor.clone(), FingerPresence::Fingerprint));
            q.push_back((f_impostor.clone(), FingerPresence::Fingerprint));
            // Verify #3 (poor scan twice -> FP_DEVICE_RETRY)
            q.push_back((f_impostor.clone(), FingerPresence::Fingerprint));
            q.push_back((f_empty.clone(), FingerPresence::Fingerprint));
            q.push_back((f_empty.clone(), FingerPresence::Fingerprint));
            // Identify (matches enrolled genuine in 2-print gallery)
            q.push_back((f_genuine_b.clone(), FingerPresence::Fingerprint));
            q.push_back((f_genuine_b.clone(), FingerPresence::Fingerprint));
        }

        unsafe {
            let dev = g_object_new(gtype, std::ptr::null::<c_char>()).cast::<FpDevice>();
            assert!(!dev.is_null());
            attach_mock_backend(dev, Arc::clone(&queue));

            let mut err: *mut GError = std::ptr::null_mut();
            assert_ne!(fp_device_open_sync(dev, std::ptr::null_mut(), &mut err), 0);
            assert!(err.is_null());

            // 1. Enroll 5 stages + serialization roundtrip
            let tpl_print = fp_print_new(dev);
            fp_print_set_finger(tpl_print, FP_FINGER_RIGHT_INDEX);
            fp_print_set_username(tpl_print, b"flaxenox\0".as_ptr().cast::<c_char>());

            let counters = Box::new((AtomicUsize::new(0), AtomicUsize::new(0)));
            let enrolled = fp_device_enroll_sync(
                dev,
                tpl_print,
                std::ptr::null_mut(),
                Some(enroll_progress_counter),
                (&*counters as *const (AtomicUsize, AtomicUsize)) as *mut c_void,
                &mut err,
            );
            assert!(err.is_null());
            assert!(!enrolled.is_null());
            assert_eq!(counters.0.load(Ordering::SeqCst), 5);
            assert_eq!(counters.1.load(Ordering::SeqCst), 1);

            let mut ser_ptr: *mut u8 = std::ptr::null_mut();
            let mut ser_len: usize = 0;
            assert_ne!(
                fp_print_serialize(enrolled, &mut ser_ptr, &mut ser_len, &mut err),
                0
            );
            assert!(err.is_null());
            assert!(ser_len > 100);
            let reloaded = fp_print_deserialize(ser_ptr, ser_len, &mut err);
            assert!(err.is_null());
            assert!(!reloaded.is_null());
            g_free(ser_ptr.cast::<c_void>());

            // 2. Verify genuine print
            let mut matched: gboolean = 0;
            assert_ne!(
                fp_device_verify_sync(
                    dev,
                    reloaded,
                    std::ptr::null_mut(),
                    None,
                    std::ptr::null_mut(),
                    &mut matched,
                    std::ptr::null_mut(),
                    &mut err,
                ),
                0
            );
            assert!(err.is_null());
            assert_ne!(matched, 0);

            // 3. Verify rejects impostor
            matched = 1;
            assert_ne!(
                fp_device_verify_sync(
                    dev,
                    reloaded,
                    std::ptr::null_mut(),
                    None,
                    std::ptr::null_mut(),
                    &mut matched,
                    std::ptr::null_mut(),
                    &mut err,
                ),
                0
            );
            assert!(err.is_null());
            assert_eq!(matched, 0);

            // 3b. Verify poor quality -> FP_DEVICE_RETRY error delivered to match_cb and finish error
            let retry_code = Box::new(AtomicUsize::new(usize::MAX));
            assert_eq!(
                fp_device_verify_sync(
                    dev,
                    reloaded,
                    std::ptr::null_mut(),
                    Some(verify_retry_recorder),
                    (&*retry_code as *const AtomicUsize) as *mut c_void,
                    &mut matched,
                    std::ptr::null_mut(),
                    &mut err,
                ),
                0
            );
            assert!(!err.is_null());
            assert_eq!((*err).code, FP_DEVICE_RETRY_CENTER_FINGER);
            g_error_free(err);
            err = std::ptr::null_mut();
            assert_eq!(
                retry_code.load(Ordering::SeqCst),
                FP_DEVICE_RETRY_CENTER_FINGER as usize
            );

            // 4. Identify against 2-print gallery (impostor + genuine)
            let mut imp_tpl = EnrollmentTemplate::new("flaxenox", "finger-1");
            imp_tpl.push_sample(extract_sample(&f_impostor, QualityConfig::default()).unwrap());
            let imp_bytes = serialize_template(&imp_tpl);
            let imp_print = fp_print_new(dev);
            fpi_print_set_type(imp_print, FPI_PRINT_RAW);
            fpi_print_set_device_stored(imp_print, GFALSE);
            let imp_var = g_variant_new_fixed_array(
                b"y\0".as_ptr().cast::<GVariantType>(),
                imp_bytes.as_ptr().cast::<c_void>(),
                imp_bytes.len(),
                1,
            );
            g_object_set(
                imp_print.cast::<c_void>(),
                FPI_DATA_PROP.as_ptr().cast::<c_char>(),
                imp_var,
                std::ptr::null::<c_char>(),
            );

            let gallery = g_ptr_array_new_with_free_func(Some(g_object_unref));
            g_ptr_array_add(gallery, g_object_ref(imp_print.cast::<c_void>()));
            g_ptr_array_add(gallery, g_object_ref(reloaded.cast::<c_void>()));

            let mut id_match: *mut FpPrint = std::ptr::null_mut();
            assert_ne!(
                fp_device_identify_sync(
                    dev,
                    gallery,
                    std::ptr::null_mut(),
                    None,
                    std::ptr::null_mut(),
                    &mut id_match,
                    std::ptr::null_mut(),
                    &mut err,
                ),
                0
            );
            assert!(err.is_null());
            assert_eq!(id_match, reloaded);
            g_ptr_array_unref(gallery);
            g_object_unref(imp_print.cast::<c_void>());

            // 5. Cancellation check while waiting on empty sensor
            let cancellable = g_cancellable_new();
            let c_cancel = cancellable as usize;
            let cancel_thread = thread::spawn(move || {
                thread::sleep(Duration::from_millis(25));
                g_cancellable_cancel(c_cancel as *mut GCancellable);
            });
            let ok_after_cancel = fp_device_verify_sync(
                dev,
                reloaded,
                cancellable,
                None,
                std::ptr::null_mut(),
                &mut matched,
                std::ptr::null_mut(),
                &mut err,
            );
            cancel_thread.join().unwrap();
            assert_eq!(ok_after_cancel, 0);
            assert!(!err.is_null());
            assert_eq!((*err).domain, g_io_error_quark());
            assert_eq!((*err).code, G_IO_ERROR_CANCELLED);
            g_error_free(err);
            err = std::ptr::null_mut();
            g_object_unref(cancellable.cast::<c_void>());

            // 6. Close device
            assert_ne!(fp_device_close_sync(dev, std::ptr::null_mut(), &mut err), 0);
            assert!(err.is_null());

            g_object_unref(reloaded.cast::<c_void>());
            g_object_unref(enrolled.cast::<c_void>());
            g_object_unref(dev.cast::<c_void>());
        }
    }
}
