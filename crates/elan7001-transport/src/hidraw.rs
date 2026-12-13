use std::ffi::{c_int, c_ulong};
use std::fs::OpenOptions;
use std::os::fd::AsRawFd;
use std::path::Path;

use crate::error::TransportError;

#[cfg(target_env = "musl")]
type IoctlRequest = c_int;
#[cfg(not(target_env = "musl"))]
type IoctlRequest = c_ulong;

extern "C" {
    fn ioctl(fd: c_int, request: IoctlRequest, ...) -> c_int;
}

const HID_MAX_DESCRIPTOR_SIZE: usize = 4096;
const HID_IOC_MAGIC: u32 = b'H' as u32;
const IOC_READ_DIR: u32 = 2 << 30;

const fn hid_ior(nr: u32, size: u32) -> IoctlRequest {
    (IOC_READ_DIR | (size << 16) | (HID_IOC_MAGIC << 8) | nr) as IoctlRequest
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct LinuxHidrawDevinfo {
    bustype: u32,
    vendor: i16,
    product: i16,
}

#[repr(C)]
struct LinuxHidrawReportDescriptor {
    size: u32,
    value: [u8; HID_MAX_DESCRIPTOR_SIZE],
}

pub const HIDIOCGRDESCSIZE: IoctlRequest = hid_ior(0x01, std::mem::size_of::<c_int>() as u32);
pub const HIDIOCGRDESC: IoctlRequest = hid_ior(
    0x02,
    std::mem::size_of::<LinuxHidrawReportDescriptor>() as u32,
);
pub const HIDIOCGRAWINFO: IoctlRequest =
    hid_ior(0x03, std::mem::size_of::<LinuxHidrawDevinfo>() as u32);

/// Read-only `hidraw` metadata retrieved via `HIDIOCGRAWINFO` and `HIDIOCGRDESC`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HidrawDeviceDetails {
    pub bustype: u32,
    pub vendor: u16,
    pub product: u16,
    pub report_descriptor: Vec<u8>,
}

/// Trait abstracting read-only `hidraw` ioctl probing for tests.
pub trait HidrawProbe {
    fn probe_hidraw(&self, dev_path: &Path) -> Result<HidrawDeviceDetails, TransportError>;
}

/// Linux `hidraw` probe issuing ONLY `O_RDONLY` `HIDIOCGRAWINFO`,
/// `HIDIOCGRDESCSIZE`, and `HIDIOCGRDESC` ioctls.
///
/// Stage 1A safety guarantee: `HIDIOCSFEATURE` and write operations are not
/// defined or invoked anywhere in this module.
#[derive(Debug, Default, Clone, Copy)]
pub struct LinuxHidrawProbe;

impl HidrawProbe for LinuxHidrawProbe {
    fn probe_hidraw(&self, dev_path: &Path) -> Result<HidrawDeviceDetails, TransportError> {
        let file = OpenOptions::new()
            .read(true)
            .write(false)
            .open(dev_path)
            .map_err(|e| TransportError::from_io(dev_path, "opening hidraw read-only", e))?;
        let fd = file.as_raw_fd();

        let mut raw_info = LinuxHidrawDevinfo {
            bustype: 0,
            vendor: 0,
            product: 0,
        };
        // SAFETY: `fd` is an open read-only hidraw descriptor and `raw_info` is
        // a properly aligned `#[repr(C)]` struct matching `struct hidraw_devinfo`.
        let rc = unsafe { ioctl(fd, HIDIOCGRAWINFO, &mut raw_info as *mut LinuxHidrawDevinfo) };
        if rc < 0 {
            return Err(TransportError::from_io(
                dev_path,
                "invoking HIDIOCGRAWINFO",
                std::io::Error::last_os_error(),
            ));
        }

        let mut desc_size: c_int = 0;
        // SAFETY: `desc_size` matches `_IOR('H', 0x01, int)`.
        let rc = unsafe { ioctl(fd, HIDIOCGRDESCSIZE, &mut desc_size as *mut c_int) };
        if rc < 0 {
            return Err(TransportError::from_io(
                dev_path,
                "invoking HIDIOCGRDESCSIZE",
                std::io::Error::last_os_error(),
            ));
        }

        let desc_len = usize::try_from(desc_size)
            .map_err(|_| TransportError::ParseError {
                context: "HIDIOCGRDESCSIZE".to_string(),
                detail: format!("negative descriptor size: {desc_size}"),
            })?
            .min(HID_MAX_DESCRIPTOR_SIZE);

        let mut desc = LinuxHidrawReportDescriptor {
            size: desc_len as u32,
            value: [0u8; HID_MAX_DESCRIPTOR_SIZE],
        };
        // SAFETY: `desc` matches `struct hidraw_report_descriptor` with `size` initialized.
        let rc = unsafe {
            ioctl(
                fd,
                HIDIOCGRDESC,
                &mut desc as *mut LinuxHidrawReportDescriptor,
            )
        };
        if rc < 0 {
            return Err(TransportError::from_io(
                dev_path,
                "invoking HIDIOCGRDESC",
                std::io::Error::last_os_error(),
            ));
        }

        let actual_len = (desc.size as usize).min(HID_MAX_DESCRIPTOR_SIZE);
        Ok(HidrawDeviceDetails {
            bustype: raw_info.bustype,
            vendor: raw_info.vendor as u16,
            product: raw_info.product as u16,
            report_descriptor: desc.value[..actual_len].to_vec(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_hidraw_ioctl_encodings_and_struct_sizes() {
        assert_eq!(std::mem::size_of::<LinuxHidrawDevinfo>(), 8);
        assert_eq!(std::mem::size_of::<LinuxHidrawReportDescriptor>(), 4100);
        assert_eq!(HIDIOCGRDESCSIZE as u32, 0x8004_4801);
        assert_eq!(HIDIOCGRDESC as u32, 0x9004_4802);
        assert_eq!(HIDIOCGRAWINFO as u32, 0x8008_4803);
    }
}
