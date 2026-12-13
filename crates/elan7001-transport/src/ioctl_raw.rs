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

const IOC_READ_DIR: u32 = 2 << 30;

pub(crate) const fn ior(magic: u8, nr: u32, size: u32) -> IoctlRequest {
    (IOC_READ_DIR | (size << 16) | ((magic as u32) << 8) | nr) as IoctlRequest
}

/// Invokes a strictly read-only (`_IOR`) Linux ioctl on an already-open `O_RDONLY` fd.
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
