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

// Derived from <linux/spi/spidev.h> and <asm-generic/ioctl.h>:
// _IOR('k', nr, type) = (2 << 30) | (sizeof(type) << 16) | (b'k' << 8) | nr
const SPI_IOC_MAGIC: u32 = b'k' as u32;
const IOC_READ_DIR: u32 = 2 << 30;

const fn spi_ior(nr: u32, size: u32) -> IoctlRequest {
    (IOC_READ_DIR | (size << 16) | (SPI_IOC_MAGIC << 8) | nr) as IoctlRequest
}

pub const SPI_IOC_RD_LSB_FIRST: IoctlRequest = spi_ior(2, std::mem::size_of::<u8>() as u32);
pub const SPI_IOC_RD_BITS_PER_WORD: IoctlRequest = spi_ior(3, std::mem::size_of::<u8>() as u32);
pub const SPI_IOC_RD_MAX_SPEED_HZ: IoctlRequest = spi_ior(4, std::mem::size_of::<u32>() as u32);
pub const SPI_IOC_RD_MODE32: IoctlRequest = spi_ior(5, std::mem::size_of::<u32>() as u32);

/// Read-only SPI controller/device settings queried via `SPI_IOC_RD_*` ioctls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpidevConfig {
    pub mode32: u32,
    pub bits_per_word: u8,
    pub lsb_first: bool,
    pub max_speed_hz: u32,
}

impl SpidevConfig {
    pub fn cpha(self) -> bool {
        (self.mode32 & 0x01) != 0
    }

    pub fn cpol(self) -> bool {
        (self.mode32 & 0x02) != 0
    }

    pub fn mode_number(self) -> u32 {
        self.mode32 & 0x03
    }

    pub fn cs_high(self) -> bool {
        (self.mode32 & 0x04) != 0
    }
}

/// Trait abstracting read-only `spidev` ioctl probing for testable diagnostics.
pub trait SpidevConfigProbe {
    fn probe_config(&self, dev_path: &Path) -> Result<SpidevConfig, TransportError>;
}

/// Linux `spidev` probe issuing ONLY `O_RDONLY` `SPI_IOC_RD_*` ioctls.
///
/// Stage 1A safety guarantee: `SPI_IOC_MESSAGE` and write operations are not
/// defined or invoked anywhere in this module.
#[derive(Debug, Default, Clone, Copy)]
pub struct LinuxSpidevProbe;

impl SpidevConfigProbe for LinuxSpidevProbe {
    fn probe_config(&self, dev_path: &Path) -> Result<SpidevConfig, TransportError> {
        let file = OpenOptions::new()
            .read(true)
            .write(false)
            .open(dev_path)
            .map_err(|e| TransportError::from_io(dev_path, "opening spidev read-only", e))?;
        let fd = file.as_raw_fd();

        let mut mode32: u32 = 0;
        let mut bits_per_word: u8 = 0;
        let mut lsb_first_raw: u8 = 0;
        let mut max_speed_hz: u32 = 0;

        read_ioctl_value(
            fd,
            dev_path,
            SPI_IOC_RD_MODE32,
            "SPI_IOC_RD_MODE32",
            &mut mode32,
        )?;
        read_ioctl_value(
            fd,
            dev_path,
            SPI_IOC_RD_BITS_PER_WORD,
            "SPI_IOC_RD_BITS_PER_WORD",
            &mut bits_per_word,
        )?;
        read_ioctl_value(
            fd,
            dev_path,
            SPI_IOC_RD_LSB_FIRST,
            "SPI_IOC_RD_LSB_FIRST",
            &mut lsb_first_raw,
        )?;
        read_ioctl_value(
            fd,
            dev_path,
            SPI_IOC_RD_MAX_SPEED_HZ,
            "SPI_IOC_RD_MAX_SPEED_HZ",
            &mut max_speed_hz,
        )?;

        Ok(SpidevConfig {
            mode32,
            bits_per_word,
            lsb_first: lsb_first_raw != 0,
            max_speed_hz,
        })
    }
}

fn read_ioctl_value<T>(
    fd: i32,
    dev_path: &Path,
    request: IoctlRequest,
    name: &str,
    out: &mut T,
) -> Result<(), TransportError> {
    // SAFETY: `fd` is an open file descriptor to `dev_path`, `request` is a
    // strictly read-only `_IOR` spidev ioctl, and `out` points to initialized `T`.
    let rc = unsafe { ioctl(fd, request, out as *mut T) };
    if rc < 0 {
        let err = std::io::Error::last_os_error();
        return Err(TransportError::from_io(
            dev_path,
            format!("invoking {name}"),
            err,
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_spidev_rd_ioctl_encodings() {
        assert_eq!(SPI_IOC_RD_LSB_FIRST as u32, 0x8001_6b02);
        assert_eq!(SPI_IOC_RD_BITS_PER_WORD as u32, 0x8001_6b03);
        assert_eq!(SPI_IOC_RD_MAX_SPEED_HZ as u32, 0x8004_6b04);
        assert_eq!(SPI_IOC_RD_MODE32 as u32, 0x8004_6b05);
    }

    #[test]
    fn decodes_spi_mode_bits() {
        let cfg = SpidevConfig {
            mode32: 0x03,
            bits_per_word: 8,
            lsb_first: false,
            max_speed_hz: 8_000_000,
        };
        assert!(cfg.cpha());
        assert!(cfg.cpol());
        assert_eq!(cfg.mode_number(), 3);
        assert!(!cfg.cs_high());
    }
}
