use std::ffi::c_int;
use std::fs::OpenOptions;
use std::os::fd::AsRawFd;
use std::path::Path;

use crate::error::TransportError;
use crate::ioctl_raw::{ioctl_ior, ior, IoctlRequest};

const HID_MAX_DESCRIPTOR_SIZE: usize = 4096;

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

pub const HIDIOCGRDESCSIZE: IoctlRequest = ior(b'H', 0x01, std::mem::size_of::<c_int>() as u32);
pub const HIDIOCGRDESC: IoctlRequest = ior(
    b'H',
    0x02,
    std::mem::size_of::<LinuxHidrawReportDescriptor>() as u32,
);
pub const HIDIOCGRAWINFO: IoctlRequest =
    ior(b'H', 0x03, std::mem::size_of::<LinuxHidrawDevinfo>() as u32);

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
        let mut desc_size: c_int = 0;
        // SAFETY: `fd` is an open read-only hidraw descriptor and `raw_info` /
        // `desc_size` match `struct hidraw_devinfo` and `int`.
        unsafe {
            ioctl_ior(
                fd,
                dev_path,
                HIDIOCGRAWINFO,
                "HIDIOCGRAWINFO",
                &mut raw_info,
            )?;
            ioctl_ior(
                fd,
                dev_path,
                HIDIOCGRDESCSIZE,
                "HIDIOCGRDESCSIZE",
                &mut desc_size,
            )?;
        }

        if desc_size <= 0 {
            return Err(TransportError::ParseError {
                context: "HIDIOCGRDESCSIZE".to_string(),
                detail: format!("non-positive descriptor size: {desc_size}"),
            });
        }
        let desc_len = (desc_size as usize).min(HID_MAX_DESCRIPTOR_SIZE);

        let mut desc = LinuxHidrawReportDescriptor {
            size: desc_len as u32,
            value: [0u8; HID_MAX_DESCRIPTOR_SIZE],
        };
        // SAFETY: `desc` matches `struct hidraw_report_descriptor` with `size` initialized.
        unsafe {
            ioctl_ior(fd, dev_path, HIDIOCGRDESC, "HIDIOCGRDESC", &mut desc)?;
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
