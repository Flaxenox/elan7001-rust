//! Minimal FFI bindings to the system `libfprint-2` + `libfprint-2-tod` + `GLib`/`GObject` ABI.
//!
//! All struct sizes and field offsets correspond to Ubuntu 24.04/26.04 `x86_64`
//! `libfprint-2-tod1` (`1:1.95.2+tod1-1ubuntu2`) headers and are checked at compile
//! time and in unit tests via `g_type_query(fp_device_get_type())` and field offsets.

#![allow(non_camel_case_types)]
#![allow(dead_code)]

use std::ffi::{c_char, c_int, c_uint, c_void};

pub type GType = usize;
pub type GQuark = u32;
pub type gboolean = c_int;
pub type gpointer = *mut c_void;
pub type gconstpointer = *const c_void;
pub type guint = c_uint;
pub type gint = c_int;
pub type guint64 = u64;
pub type gsize = usize;
pub type guchar = u8;

pub const GFALSE: gboolean = 0;
pub const GTRUE: gboolean = 1;
pub const G_PRIORITY_DEFAULT: gint = 0;
pub const G_SOURCE_REMOVE: gboolean = 0;
pub const G_IO_ERROR_CANCELLED: gint = 19;

#[repr(C)]
pub struct GError {
    pub domain: GQuark,
    pub code: gint,
    pub message: *mut c_char,
}

#[repr(C)]
pub struct GPtrArray {
    pub pdata: *mut gpointer,
    pub len: guint,
}

#[repr(C)]
pub struct GMainContext {
    _opaque: [u8; 0],
}

#[repr(C)]
pub struct GMainLoop {
    _opaque: [u8; 0],
}

#[repr(C)]
pub struct GCancellable {
    _opaque: [u8; 0],
}

#[repr(C)]
pub struct GVariant {
    _opaque: [u8; 0],
}

#[repr(C)]
pub struct GVariantType {
    _opaque: [u8; 0],
}

#[repr(C)]
pub struct FpDevice {
    _opaque: [u8; 0],
}

#[repr(C)]
pub struct FpPrint {
    _opaque: [u8; 0],
}

#[repr(C)]
pub struct FpImage {
    _opaque: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct GTypeQuery {
    pub type_id: GType,
    pub type_name: *const c_char,
    pub class_size: guint,
    pub instance_size: guint,
}

impl Default for GTypeQuery {
    fn default() -> Self {
        Self {
            type_id: 0,
            type_name: std::ptr::null(),
            class_size: 0,
            instance_size: 0,
        }
    }
}

pub const FP_DEVICE_TYPE_VIRTUAL: gint = 0;
pub const FP_DEVICE_TYPE_USB: gint = 1;
pub const FP_DEVICE_TYPE_UDEV: gint = 2;

pub const FPI_DEVICE_UDEV_SUBTYPE_SPIDEV: gint = 1 << 0;
pub const FPI_DEVICE_UDEV_SUBTYPE_HIDRAW: gint = 1 << 1;

pub const FP_SCAN_TYPE_SWIPE: gint = 0;
pub const FP_SCAN_TYPE_PRESS: gint = 1;

pub const FP_DEVICE_FEATURE_NONE: guint = 0;
pub const FP_DEVICE_FEATURE_CAPTURE: guint = 1 << 0;
pub const FP_DEVICE_FEATURE_IDENTIFY: guint = 1 << 1;
pub const FP_DEVICE_FEATURE_VERIFY: guint = 1 << 2;

pub const FP_DEVICE_ERROR_GENERAL: gint = 0;
pub const FP_DEVICE_ERROR_NOT_SUPPORTED: gint = 1;
pub const FP_DEVICE_ERROR_NOT_OPEN: gint = 2;
pub const FP_DEVICE_ERROR_PROTO: gint = 5;
pub const FP_DEVICE_ERROR_DATA_INVALID: gint = 6;

pub const FP_DEVICE_RETRY_GENERAL: gint = 0;
pub const FP_DEVICE_RETRY_CENTER_FINGER: gint = 2;
pub const FP_DEVICE_RETRY_REMOVE_FINGER: gint = 3;

pub const FPI_PRINT_UNDEFINED: gint = 0;
pub const FPI_PRINT_RAW: gint = 1;

pub const FPI_MATCH_ERROR: gint = -1;
pub const FPI_MATCH_FAIL: gint = 0;
pub const FPI_MATCH_SUCCESS: gint = 1;

pub const FP_FINGER_STATUS_NONE: guint = 0;
pub const FP_FINGER_STATUS_NEEDED: guint = 1 << 0;
pub const FP_FINGER_STATUS_PRESENT: guint = 1 << 1;

pub const FP_FINGER_RIGHT_INDEX: gint = 7;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FpIdEntryUsbPidVid {
    pub pid: guint,
    pub vid: guint,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union FpIdEntryTarget {
    pub usb: FpIdEntryUsbPidVid,
    pub virtual_envvar: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FpIdEntryHidId {
    pub pid: guint,
    pub vid: guint,
}

/// Binary-compatible `FpIdEntry` (`144` bytes on x86_64 with TOD padding).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FpIdEntry {
    pub target: FpIdEntryTarget,
    pub driver_data: guint64,
    pub udev_types: gint,
    pub spi_acpi_id: *const c_char,
    pub hid_id: FpIdEntryHidId,
    pub _tod_padding: [u8; 104],
}

// `FpIdEntryTarget` contains a raw pointer; read-only static descriptor tables are immutable.
unsafe impl Sync for FpIdEntry {}

impl FpIdEntry {
    pub const fn spidev(spi_acpi_id: *const c_char, driver_data: u64) -> Self {
        Self {
            target: FpIdEntryTarget {
                usb: FpIdEntryUsbPidVid { pid: 0, vid: 0 },
            },
            driver_data,
            udev_types: FPI_DEVICE_UDEV_SUBTYPE_SPIDEV,
            spi_acpi_id,
            hid_id: FpIdEntryHidId { pid: 0, vid: 0 },
            _tod_padding: [0; 104],
        }
    }

    pub const fn sentinel() -> Self {
        Self {
            target: FpIdEntryTarget {
                usb: FpIdEntryUsbPidVid { pid: 0, vid: 0 },
            },
            driver_data: 0,
            udev_types: 0,
            spi_acpi_id: std::ptr::null(),
            hid_id: FpIdEntryHidId { pid: 0, vid: 0 },
            _tod_padding: [0; 104],
        }
    }
}

pub type GClassInitFunc = Option<unsafe extern "C" fn(g_class: gpointer, class_data: gpointer)>;
pub type GInstanceInitFunc = Option<unsafe extern "C" fn(instance: gpointer, g_class: gpointer)>;
pub type GDestroyNotify = Option<unsafe extern "C" fn(data: gpointer)>;
pub type GSourceFunc = Option<unsafe extern "C" fn(user_data: gpointer) -> gboolean>;

pub type FpDeviceUsbDiscover = Option<unsafe extern "C" fn(*mut c_void) -> gint>;
pub type FpDeviceVoidFn = Option<unsafe extern "C" fn(*mut FpDevice)>;

/// Opaque storage matching `GObjectClass` (`136` bytes, 8-byte aligned on x86_64).
#[repr(C, align(8))]
pub struct GObjectClassStorage {
    _bytes: [u8; 136],
}

/// Binary-compatible `FpDeviceClass` (`520` bytes on x86_64 with TOD padding).
#[repr(C)]
pub struct FpDeviceClass {
    pub parent_class: GObjectClassStorage,
    pub id: *const c_char,
    pub full_name: *const c_char,
    pub device_type: gint,
    pub id_table: *const FpIdEntry,
    pub nr_enroll_stages: gint,
    pub scan_type: gint,
    pub usb_discover: FpDeviceUsbDiscover,
    pub probe: FpDeviceVoidFn,
    pub open: FpDeviceVoidFn,
    pub close: FpDeviceVoidFn,
    pub enroll: FpDeviceVoidFn,
    pub verify: FpDeviceVoidFn,
    pub identify: FpDeviceVoidFn,
    pub capture: FpDeviceVoidFn,
    pub list: FpDeviceVoidFn,
    pub delete: FpDeviceVoidFn,
    pub cancel: FpDeviceVoidFn,
    pub features: guint,
    pub temp_hot_seconds: gint,
    pub temp_cold_seconds: gint,
    pub clear_storage: FpDeviceVoidFn,
    pub suspend: FpDeviceVoidFn,
    pub resume: FpDeviceVoidFn,
    pub _tod_padding: [u8; 216],
}

const _: () = assert!(std::mem::size_of::<GObjectClassStorage>() == 136);
const _: () = assert!(std::mem::size_of::<FpIdEntry>() == 144);
const _: () = assert!(std::mem::size_of::<FpDeviceClass>() == 520);

extern "C" {
    pub fn g_type_register_static_simple(
        parent_type: GType,
        type_name: *const c_char,
        class_size: guint,
        class_init: GClassInitFunc,
        instance_size: guint,
        instance_init: GInstanceInitFunc,
        flags: gint,
    ) -> GType;
    pub fn g_type_query(type_id: GType, query: *mut GTypeQuery);
    pub fn g_type_is_a(type_id: GType, is_a_type: GType) -> gboolean;
    pub fn g_object_new(object_type: GType, first_property_name: *const c_char, ...) -> gpointer;
    pub fn g_object_ref(object: gpointer) -> gpointer;
    pub fn g_object_unref(object: gpointer);
    pub fn g_object_set(object: gpointer, first_property_name: *const c_char, ...);
    pub fn g_object_get(object: gpointer, first_property_name: *const c_char, ...);
    pub fn g_quark_from_static_string(string: *const c_char) -> GQuark;
    pub fn g_object_set_qdata_full(
        object: gpointer,
        quark: GQuark,
        data: gpointer,
        destroy: GDestroyNotify,
    );
    pub fn g_object_get_qdata(object: gpointer, quark: GQuark) -> gpointer;

    pub fn g_error_free(error: *mut GError);
    pub fn g_error_new_literal(domain: GQuark, code: gint, message: *const c_char) -> *mut GError;
    pub fn g_io_error_quark() -> GQuark;

    pub fn g_main_context_ref_thread_default() -> *mut GMainContext;
    pub fn g_main_context_unref(context: *mut GMainContext);
    pub fn g_main_context_invoke_full(
        context: *mut GMainContext,
        priority: gint,
        function: GSourceFunc,
        data: gpointer,
        notify: GDestroyNotify,
    );

    pub fn g_variant_new_fixed_array(
        element_type: *const GVariantType,
        elements: gconstpointer,
        n_elements: gsize,
        element_size: gsize,
    ) -> *mut GVariant;
    pub fn g_variant_get_fixed_array(
        value: *mut GVariant,
        n_elements: *mut gsize,
        element_size: gsize,
    ) -> gconstpointer;
    pub fn g_variant_is_of_type(
        value: *mut GVariant,
        variant_type: *const GVariantType,
    ) -> gboolean;
    pub fn g_variant_unref(value: *mut GVariant);

    pub fn fp_device_get_type() -> GType;
    pub fn fp_device_get_driver(device: *mut FpDevice) -> *const c_char;
    pub fn fp_device_get_name(device: *mut FpDevice) -> *const c_char;
    pub fn fp_device_get_scan_type(device: *mut FpDevice) -> gint;
    pub fn fp_device_get_nr_enroll_stages(device: *mut FpDevice) -> gint;
    pub fn fp_device_get_features(device: *mut FpDevice) -> guint;

    pub fn fpi_device_class_auto_initialize_features(device_class: *mut FpDeviceClass);
    pub fn fpi_device_get_udev_data(device: *mut FpDevice, subtype: gint) -> gpointer;
    pub fn fpi_device_action_is_cancelled(device: *mut FpDevice) -> gboolean;
    pub fn fpi_device_get_enroll_data(device: *mut FpDevice, print: *mut *mut FpPrint);
    pub fn fpi_device_get_verify_data(device: *mut FpDevice, print: *mut *mut FpPrint);
    pub fn fpi_device_get_identify_data(device: *mut FpDevice, prints: *mut *mut GPtrArray);

    pub fn fpi_device_error_new_msg(error: gint, msg: *const c_char, ...) -> *mut GError;
    pub fn fpi_device_retry_new_msg(error: gint, msg: *const c_char, ...) -> *mut GError;

    pub fn fpi_device_open_complete(device: *mut FpDevice, error: *mut GError);
    pub fn fpi_device_close_complete(device: *mut FpDevice, error: *mut GError);
    pub fn fpi_device_enroll_progress(
        device: *mut FpDevice,
        completed_stages: gint,
        print: *mut FpPrint,
        error: *mut GError,
    );
    pub fn fpi_device_enroll_complete(
        device: *mut FpDevice,
        print: *mut FpPrint,
        error: *mut GError,
    );
    pub fn fpi_device_verify_report(
        device: *mut FpDevice,
        result: gint,
        print: *mut FpPrint,
        error: *mut GError,
    );
    pub fn fpi_device_verify_complete(device: *mut FpDevice, error: *mut GError);
    pub fn fpi_device_identify_report(
        device: *mut FpDevice,
        match_print: *mut FpPrint,
        print: *mut FpPrint,
        error: *mut GError,
    );
    pub fn fpi_device_identify_complete(device: *mut FpDevice, error: *mut GError);
    pub fn fpi_device_report_finger_status_changes(
        device: *mut FpDevice,
        added_status: guint,
        removed_status: guint,
    ) -> gboolean;

    pub fn fpi_print_set_type(print: *mut FpPrint, print_type: gint);
    pub fn fpi_print_set_device_stored(print: *mut FpPrint, device_stored: gboolean);
}
