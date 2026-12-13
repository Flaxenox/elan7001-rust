use std::ffi::{c_int, c_ulong};
use std::path::Path;

use crate::error::TransportError;

#[cfg(target_env = "musl")]
pub(crate) type IoctlRequest = c_int;
#[cfg(not(target_env = "musl"))]
pub(crate) type IoctlRequest = c_ulong;

extern "C" {
    fn ioctl(fd: c_int, request: IoctlRequest, ...) -> c_int;
}

const IOC_WRITE_DIR: u32 = 1 << 30;
const IOC_READ_DIR: u32 = 2 << 30;
const IOC_SIZE_MAX: u32 = (1 << 14) - 1;

pub(crate) const fn ior(magic: u8, nr: u32, size: u32) -> IoctlRequest {
    (IOC_READ_DIR | (size << 16) | ((magic as u32) << 8) | nr) as IoctlRequest
}

pub(crate) const fn iow_checked(magic: u8, nr: u32, size: u32) -> Option<IoctlRequest> {
    if size > IOC_SIZE_MAX {
        return None;
    }
    Some((IOC_WRITE_DIR | (size << 16) | ((magic as u32) << 8) | nr) as IoctlRequest)
}

pub(crate) const fn iowr_checked(magic: u8, nr: u32, size: u32) -> Option<IoctlRequest> {
    if size > IOC_SIZE_MAX {
        return None;
    }
    Some((IOC_WRITE_DIR | IOC_READ_DIR | (size << 16) | ((magic as u32) << 8) | nr) as IoctlRequest)
}

/// Invokes a strictly read-only (`_IOR`) Linux ioctl on an already-open descriptor.
///
/// # Safety
/// `fd` must be a valid open file descriptor, `request` must be an `_IOR` ioctl
/// matching the exact C layout of `T`, and `out` must be a valid initialized pointer.
pub(crate) unsafe fn ioctl_ior<T>(
    fd: c_int,
    dev_path: &Path,
    request: IoctlRequest,
    name: &str,
    out: &mut T,
) -> Result<(), TransportError> {
    let rc = unsafe { ioctl(fd, request, out as *mut T) };
    if rc < 0 {
        return Err(TransportError::from_io(
            dev_path,
            format!("invoking {name}"),
            std::io::Error::last_os_error(),
        ));
    }
    Ok(())
}

/// Invokes an `_IOWR` ioctl (such as `HIDIOCSFEATURE(len)`) on an open descriptor,
/// returning the non-negative byte count reported by the kernel.
///
/// # Safety
/// `fd` must be a valid open descriptor (`O_RDWR` when writing feature reports),
/// `request` must match the exact `_IOWR` encoding and length of `buf`, and
/// `buf` must point to a valid mutable byte slice of at least that length.
pub(crate) unsafe fn ioctl_iowr_bytes(
    fd: c_int,
    dev_path: &Path,
    request: IoctlRequest,
    name: &str,
    buf: &mut [u8],
) -> Result<usize, TransportError> {
    let rc = unsafe { ioctl(fd, request, buf.as_mut_ptr()) };
    if rc < 0 {
        return Err(TransportError::from_io(
            dev_path,
            format!("invoking {name}"),
            std::io::Error::last_os_error(),
        ));
    }
    usize::try_from(rc).map_err(|_| TransportError::ParseError {
        context: name.to_string(),
        detail: format!("negative ioctl return count: {rc}"),
    })
}

/// Invokes an `_IOW` Linux `SPI_IOC_MESSAGE(N)` ioctl, returning the raw
/// non-negative byte count reported by the kernel.
///
/// # Safety
/// `fd` must be a valid open `O_RDWR` `spidev` descriptor, `request` must equal
/// `SPI_IOC_MESSAGE(transfers.len())`, and every `tx_buf`/`rx_buf` pointer
/// inside `transfers` must remain valid for the duration of this synchronous ioctl.
pub(crate) unsafe fn ioctl_iow_slice<T>(
    fd: c_int,
    dev_path: &Path,
    request: IoctlRequest,
    name: &str,
    transfers: &mut [T],
) -> Result<usize, TransportError> {
    let rc = unsafe { ioctl(fd, request, transfers.as_mut_ptr()) };
    if rc < 0 {
        return Err(TransportError::from_io(
            dev_path,
            format!("invoking {name}"),
            std::io::Error::last_os_error(),
        ));
    }
    usize::try_from(rc).map_err(|_| TransportError::ParseError {
        context: name.to_string(),
        detail: format!("negative ioctl return count: {rc}"),
    })
}
