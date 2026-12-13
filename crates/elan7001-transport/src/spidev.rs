use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::error::TransportError;
use crate::ioctl_raw::{ioctl_ior, ioctl_iow_slice, ior, iow_checked, IoctlRequest};

// Derived from <linux/spi/spidev.h> and <asm-generic/ioctl.h>
pub const SPI_IOC_RD_LSB_FIRST: IoctlRequest = ior(b'k', 2, std::mem::size_of::<u8>() as u32);
pub const SPI_IOC_RD_BITS_PER_WORD: IoctlRequest = ior(b'k', 3, std::mem::size_of::<u8>() as u32);
pub const SPI_IOC_RD_MAX_SPEED_HZ: IoctlRequest = ior(b'k', 4, std::mem::size_of::<u32>() as u32);
pub const SPI_IOC_RD_MODE32: IoctlRequest = ior(b'k', 5, std::mem::size_of::<u32>() as u32);

/// Matches `struct spi_ioc_transfer` in `<linux/spi/spidev.h>` (32 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SpiIocTransfer {
    pub tx_buf: u64,
    pub rx_buf: u64,
    pub len: u32,
    pub speed_hz: u32,
    pub delay_usecs: u16,
    pub bits_per_word: u8,
    pub cs_change: u8,
    pub tx_nbits: u8,
    pub rx_nbits: u8,
    pub word_delay_usecs: u8,
    pub pad: u8,
}

/// Computes `SPI_IOC_MESSAGE(N)` matching `<linux/spi/spidev.h>`.
pub fn spi_ioc_message(n_transfers: usize) -> Result<IoctlRequest, TransportError> {
    if n_transfers == 0 {
        return Err(TransportError::SafetyCheckFailed {
            detail: "SPI_IOC_MESSAGE requires at least 1 transfer".to_string(),
        });
    }
    let msg_size = n_transfers
        .checked_mul(std::mem::size_of::<SpiIocTransfer>())
        .and_then(|s| u32::try_from(s).ok())
        .ok_or_else(|| TransportError::SafetyCheckFailed {
            detail: format!("SPI_IOC_MESSAGE({n_transfers}) size overflow"),
        })?;

    iow_checked(b'k', 0, msg_size).ok_or_else(|| TransportError::SafetyCheckFailed {
        detail: format!("SPI_IOC_MESSAGE({n_transfers}) exceeds 14-bit ioctl size field"),
    })
}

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
#[derive(Debug, Default, Clone, Copy)]
pub struct LinuxSpidevProbe;

impl SpidevConfigProbe for LinuxSpidevProbe {
    fn probe_config(&self, dev_path: &Path) -> Result<SpidevConfig, TransportError> {
        let file = OpenOptions::new()
            .read(true)
            .write(false)
            .open(dev_path)
            .map_err(|e| TransportError::from_io(dev_path, "opening spidev read-only", e))?;
        read_spidev_config_from_fd(file.as_raw_fd(), dev_path)
    }
}

fn read_spidev_config_from_fd(fd: i32, dev_path: &Path) -> Result<SpidevConfig, TransportError> {
    let mut mode32: u32 = 0;
    let mut bits_per_word: u8 = 0;
    let mut lsb_first_raw: u8 = 0;
    let mut max_speed_hz: u32 = 0;

    // SAFETY: `fd` is an open spidev descriptor and each `SPI_IOC_RD_*`
    // request matches the primitive output pointer type (`u32` or `u8`).
    unsafe {
        ioctl_ior(
            fd,
            dev_path,
            SPI_IOC_RD_MODE32,
            "SPI_IOC_RD_MODE32",
            &mut mode32,
        )?;
        ioctl_ior(
            fd,
            dev_path,
            SPI_IOC_RD_BITS_PER_WORD,
            "SPI_IOC_RD_BITS_PER_WORD",
            &mut bits_per_word,
        )?;
        ioctl_ior(
            fd,
            dev_path,
            SPI_IOC_RD_LSB_FIRST,
            "SPI_IOC_RD_LSB_FIRST",
            &mut lsb_first_raw,
        )?;
        ioctl_ior(
            fd,
            dev_path,
            SPI_IOC_RD_MAX_SPEED_HZ,
            "SPI_IOC_RD_MAX_SPEED_HZ",
            &mut max_speed_hz,
        )?;
    }

    Ok(SpidevConfig {
        mode32,
        bits_per_word,
        lsb_first: lsb_first_raw != 0,
        max_speed_hz,
    })
}

/// Result of a gated Stage 1B single-byte SPI device-info transfer (`0x03`, `0x08`, `0x09`, `0x0A`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InfoTransferResult {
    pub opcode: u8,
    pub raw_value: u8,
    pub bytes_transferred: usize,
    pub elapsed: Duration,
    pub preflight_config: SpidevConfig,
}

fn validate_spidev_mode0_config(cfg: &SpidevConfig) -> Result<(), TransportError> {
    if cfg.mode_number() != 0 {
        return Err(TransportError::SafetyCheckFailed {
            detail: format!(
                "unexpected SPI mode {} (expected mode 0)",
                cfg.mode_number()
            ),
        });
    }
    if cfg.bits_per_word != 8 {
        return Err(TransportError::SafetyCheckFailed {
            detail: format!(
                "unexpected bits_per_word {} (expected 8)",
                cfg.bits_per_word
            ),
        });
    }
    if cfg.lsb_first {
        return Err(TransportError::SafetyCheckFailed {
            detail: "unexpected LSB-first SPI bit order (expected MSB-first)".to_string(),
        });
    }
    if cfg.max_speed_hz == 0 {
        return Err(TransportError::SafetyCheckFailed {
            detail: "kernel reported max_speed_hz == 0".to_string(),
        });
    }
    Ok(())
}

/// Validates that a Stage 1B register-read command encodes `(reg | 0x40)` (`reg <= 0x3F`).
pub fn validate_readonly_reg_tx(cmd_byte: u8) -> Result<(), TransportError> {
    if (cmd_byte & 0xC0) != 0x40 {
        return Err(TransportError::SafetyCheckFailed {
            detail: format!(
                "read-only register probe requires bit6=1 and bit7=0 (0x40..=0x7F), got 0x{cmd_byte:02X}"
            ),
        });
    }
    Ok(())
}

/// Options governing multi-kilobyte SPI transfer buffering.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SpiTransferOptions {
    /// If `false` (default, safe), reads exceeding `spidev.bufsiz` fail with
    /// `TransportError::BufferTooSmall` instead of splitting CS mid-frame.
    pub allow_split_cs_fallback: bool,
}

/// Generic half-duplex SPI transport abstraction supporting initialization,
/// register access, status polling, and full-frame image readout.
pub trait SpiTransport {
    fn device_path(&self) -> &Path;
    fn max_bufsiz(&self) -> usize;
    fn preflight_config(&self) -> SpidevConfig;

    /// Executes a single write-only transfer (`SPI_IOC_MESSAGE(1)`, `cs_change = 0`).
    fn write_command(&mut self, tx: &[u8]) -> Result<(), TransportError>;

    /// Executes write-then-read with continuous chip select (`SPI_IOC_MESSAGE(2)`, `cs_change = 0`).
    fn write_then_read(&mut self, tx: &[u8], rx: &mut [u8]) -> Result<(), TransportError>;

    /// Convenience helper for `reg | 0x40` -> 1 RX byte reads.
    fn read_register_byte(&mut self, reg: u8) -> Result<u8, TransportError> {
        if reg > 0x3F {
            return Err(TransportError::SafetyCheckFailed {
                detail: format!("register address 0x{reg:02X} exceeds 0x3F"),
            });
        }
        let mut rx = [0u8; 1];
        self.write_then_read(&[reg | 0x40], &mut rx)?;
        Ok(rx[0])
    }
}

/// Persistent `O_RDWR` Linux `spidev` transport validating `mode=0`, `bpw=8`,
/// `max_speed_hz > 0`, and kernel `spidev.bufsiz` bounds before issuing ioctls.
#[derive(Debug)]
pub struct LinuxSpiTransport {
    dev_path: PathBuf,
    file: File,
    max_bufsiz: usize,
    preflight_config: SpidevConfig,
    options: SpiTransferOptions,
}

impl LinuxSpiTransport {
    pub fn open(
        dev_path: &Path,
        max_bufsiz: usize,
        options: SpiTransferOptions,
    ) -> Result<Self, TransportError> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(dev_path)
            .map_err(|e| TransportError::from_io(dev_path, "opening spidev read-write", e))?;
        let preflight_config = read_spidev_config_from_fd(file.as_raw_fd(), dev_path)?;
        validate_spidev_mode0_config(&preflight_config)?;
        Ok(Self {
            dev_path: dev_path.to_path_buf(),
            file,
            max_bufsiz,
            preflight_config,
            options,
        })
    }

    fn check_bufsiz(&self, len: usize) -> Result<(), TransportError> {
        if len > self.max_bufsiz {
            return Err(TransportError::BufferTooSmall {
                path: self.dev_path.clone(),
                required: len,
                actual: self.max_bufsiz,
                hint: "increase spidev.bufsiz (e.g. `sudo modprobe -r spidev && sudo modprobe spidev bufsiz=32768`, or `/etc/modprobe.d/spidev-elan7001.conf`)".to_string(),
            });
        }
        Ok(())
    }

    fn write_then_read_split(&mut self, tx: &[u8], rx: &mut [u8]) -> Result<(), TransportError> {
        if self.max_bufsiz == 0 || tx.len() > self.max_bufsiz {
            return self.check_bufsiz(tx.len().max(1));
        }
        let mut tx_xfer = [SpiIocTransfer {
            tx_buf: tx.as_ptr() as u64,
            rx_buf: 0,
            len: tx.len() as u32,
            cs_change: 1,
            ..Default::default()
        }];
        let req1 = spi_ioc_message(1)?;
        // SAFETY: `self.file` is open `O_RDWR`, `tx` lives across the ioctl.
        let n_tx = unsafe {
            ioctl_iow_slice(
                self.file.as_raw_fd(),
                &self.dev_path,
                req1,
                "SPI_IOC_MESSAGE(1) split TX",
                &mut tx_xfer,
            )?
        };
        if n_tx != tx.len() {
            return Err(TransportError::TransferLengthMismatch {
                path: self.dev_path.clone(),
                expected: tx.len(),
                actual: n_tx,
            });
        }

        let total = rx.len();
        let mut offset = 0usize;
        while offset < total {
            let chunk_len = (total - offset).min(self.max_bufsiz);
            let is_last = offset + chunk_len == total;
            let mut rx_xfer = [SpiIocTransfer {
                tx_buf: 0,
                rx_buf: rx[offset..offset + chunk_len].as_mut_ptr() as u64,
                len: chunk_len as u32,
                cs_change: u8::from(!is_last),
                ..Default::default()
            }];
            let n_rx = unsafe {
                ioctl_iow_slice(
                    self.file.as_raw_fd(),
                    &self.dev_path,
                    req1,
                    "SPI_IOC_MESSAGE(1) split RX",
                    &mut rx_xfer,
                )?
            };
            if n_rx != chunk_len {
                return Err(TransportError::TransferLengthMismatch {
                    path: self.dev_path.clone(),
                    expected: chunk_len,
                    actual: n_rx,
                });
            }
            offset += chunk_len;
        }
        Ok(())
    }
}

impl SpiTransport for LinuxSpiTransport {
    fn device_path(&self) -> &Path {
        &self.dev_path
    }

    fn max_bufsiz(&self) -> usize {
        self.max_bufsiz
    }

    fn preflight_config(&self) -> SpidevConfig {
        self.preflight_config
    }

    fn write_command(&mut self, tx: &[u8]) -> Result<(), TransportError> {
        if tx.is_empty() {
            return Err(TransportError::SafetyCheckFailed {
                detail: "write_command requires non-empty TX buffer".to_string(),
            });
        }
        self.check_bufsiz(tx.len())?;
        let mut xfers = [SpiIocTransfer {
            tx_buf: tx.as_ptr() as u64,
            rx_buf: 0,
            len: tx.len() as u32,
            cs_change: 0,
            ..Default::default()
        }];
        let req = spi_ioc_message(1)?;
        // SAFETY: `self.file` is open `O_RDWR`, `tx` lives across the ioctl.
        let n = unsafe {
            ioctl_iow_slice(
                self.file.as_raw_fd(),
                &self.dev_path,
                req,
                "SPI_IOC_MESSAGE(1)",
                &mut xfers,
            )?
        };
        if n != tx.len() {
            return Err(TransportError::TransferLengthMismatch {
                path: self.dev_path.clone(),
                expected: tx.len(),
                actual: n,
            });
        }
        Ok(())
    }

    fn write_then_read(&mut self, tx: &[u8], rx: &mut [u8]) -> Result<(), TransportError> {
        if tx.is_empty() || rx.is_empty() {
            return Err(TransportError::SafetyCheckFailed {
                detail: "write_then_read requires non-empty TX and RX buffers".to_string(),
            });
        }
        let max_segment = tx.len().max(rx.len());
        if max_segment > self.max_bufsiz {
            if self.options.allow_split_cs_fallback {
                return self.write_then_read_split(tx, rx);
            }
            self.check_bufsiz(max_segment)?;
        }

        let mut xfers = [
            SpiIocTransfer {
                tx_buf: tx.as_ptr() as u64,
                rx_buf: 0,
                len: tx.len() as u32,
                cs_change: 0,
                ..Default::default()
            },
            SpiIocTransfer {
                tx_buf: 0,
                rx_buf: rx.as_mut_ptr() as u64,
                len: rx.len() as u32,
                cs_change: 0,
                ..Default::default()
            },
        ];
        let req = spi_ioc_message(2)?;
        // SAFETY: `self.file` is open `O_RDWR`, `tx` and `rx` remain alive across ioctl.
        let n = unsafe {
            ioctl_iow_slice(
                self.file.as_raw_fd(),
                &self.dev_path,
                req,
                "SPI_IOC_MESSAGE(2)",
                &mut xfers,
            )?
        };
        let expected_total = tx.len() + rx.len();
        if n != expected_total {
            return Err(TransportError::TransferLengthMismatch {
                path: self.dev_path.clone(),
                expected: expected_total,
                actual: n,
            });
        }
        Ok(())
    }
}

/// Validates that a Stage 1B command matches the strict read-only device-info allowlist.
pub fn validate_stage1b_info_tx(tx: [u8; 2]) -> Result<(), TransportError> {
    if !matches!(tx[0], 0x03 | 0x08 | 0x09 | 0x0A) {
        return Err(TransportError::SafetyCheckFailed {
            detail: format!(
                "Stage 1B permits only allowlisted info opcodes (0x03/0x08/0x09/0x0A), got 0x{:02X}",
                tx[0]
            ),
        });
    }
    if tx[1] != 0xFF {
        return Err(TransportError::SafetyCheckFailed {
            detail: format!(
                "Stage 1B device-info dummy byte must be 0xFF, got 0x{:02X}",
                tx[1]
            ),
        });
    }
    Ok(())
}

/// Shared half-duplex `SPI_IOC_MESSAGE(2)` executor (`TX` slice with `cs_change = 0`,
/// then `RX` 1 byte with `cs_change = 0`) after preflight `mode=0, 8bpw, MSB-first` checks.
fn execute_half_duplex_rx1_probe(
    dev_path: &Path,
    tx: &[u8],
    max_bufsiz: usize,
) -> Result<(u8, usize, Duration, SpidevConfig), TransportError> {
    if max_bufsiz < tx.len().max(1) {
        return Err(TransportError::SafetyCheckFailed {
            detail: format!(
                "spidev.bufsiz ({max_bufsiz}) is smaller than required TX/RX segment length"
            ),
        });
    }

    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(dev_path)
        .map_err(|e| TransportError::from_io(dev_path, "opening spidev for read-only probe", e))?;
    let fd = file.as_raw_fd();

    let preflight_config = read_spidev_config_from_fd(fd, dev_path)?;
    validate_spidev_mode0_config(&preflight_config)?;

    let mut rx_byte: u8 = 0;
    let mut xfers = [
        SpiIocTransfer {
            tx_buf: tx.as_ptr() as u64,
            rx_buf: 0,
            len: tx.len() as u32,
            speed_hz: 0,
            delay_usecs: 0,
            bits_per_word: 0,
            cs_change: 0,
            tx_nbits: 0,
            rx_nbits: 0,
            word_delay_usecs: 0,
            pad: 0,
        },
        SpiIocTransfer {
            tx_buf: 0,
            rx_buf: (&mut rx_byte as *mut u8) as u64,
            len: 1,
            speed_hz: 0,
            delay_usecs: 0,
            bits_per_word: 0,
            cs_change: 0,
            tx_nbits: 0,
            rx_nbits: 0,
            word_delay_usecs: 0,
            pad: 0,
        },
    ];

    let req = spi_ioc_message(xfers.len())?;
    let started = Instant::now();
    // SAFETY: `fd` is an open `O_RDWR` spidev descriptor, `req` matches
    // `SPI_IOC_MESSAGE(2)`, and `tx` and `rx_byte` stay alive and exclusively
    // borrowed for the entire synchronous ioctl call.
    let bytes_transferred =
        unsafe { ioctl_iow_slice(fd, dev_path, req, "SPI_IOC_MESSAGE(2)", &mut xfers)? };
    let elapsed = started.elapsed();

    let expected_total = tx.len() + 1;
    if bytes_transferred != expected_total {
        return Err(TransportError::TransferLengthMismatch {
            path: dev_path.to_path_buf(),
            expected: expected_total,
            actual: bytes_transferred,
        });
    }

    Ok((rx_byte, bytes_transferred, elapsed, preflight_config))
}

/// Trait abstracting gated Stage 1B single-command SPI device-info queries.
pub trait SpiInfoProbe {
    fn read_info_byte(
        &self,
        dev_path: &Path,
        tx: [u8; 2],
        max_bufsiz: usize,
    ) -> Result<InfoTransferResult, TransportError>;
}

/// Linux `spidev` implementation of gated Stage 1B single-command device-info reads.
///
/// Uses a single `SPI_IOC_MESSAGE(2)` ioctl (`xfer[0]` TX 2 bytes with `cs_change = 0`,
/// `xfer[1]` RX 1 byte with `cs_change = 0`) and validates opcode allowlist, preflight
/// configuration, buffer bounds, and returned byte count.
#[derive(Debug, Default, Clone, Copy)]
pub struct LinuxSpiInfoProbe;

impl SpiInfoProbe for LinuxSpiInfoProbe {
    fn read_info_byte(
        &self,
        dev_path: &Path,
        tx: [u8; 2],
        max_bufsiz: usize,
    ) -> Result<InfoTransferResult, TransportError> {
        validate_stage1b_info_tx(tx)?;
        let (raw_value, bytes_transferred, elapsed, preflight_config) =
            execute_half_duplex_rx1_probe(dev_path, &tx, max_bufsiz)?;

        Ok(InfoTransferResult {
            opcode: tx[0],
            raw_value,
            bytes_transferred,
            elapsed,
            preflight_config,
        })
    }
}

/// Result of a single strictly read-only register transfer (`reg | 0x40` -> 1 RX byte).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegisterTransferResult {
    pub reg: u8,
    pub tx_cmd: u8,
    pub raw_value: u8,
    pub bytes_transferred: usize,
    pub elapsed: Duration,
    pub preflight_config: SpidevConfig,
}

/// Strictly read-only register-read trait exposing NO write/reset/calib/capture methods.
pub trait SpiRegisterReadProbe {
    fn read_register_byte(
        &self,
        dev_path: &Path,
        reg: u8,
        max_bufsiz: usize,
    ) -> Result<RegisterTransferResult, TransportError>;
}

/// Linux `spidev` implementation of strictly read-only single-register queries
/// (`SPI_IOC_MESSAGE(2)`: TX `[reg | 0x40]` 1 byte with `cs_change = 0`,
/// RX 1 byte with `cs_change = 0`).
#[derive(Debug, Default, Clone, Copy)]
pub struct LinuxSpiRegisterProbe;

impl SpiRegisterReadProbe for LinuxSpiRegisterProbe {
    fn read_register_byte(
        &self,
        dev_path: &Path,
        reg: u8,
        max_bufsiz: usize,
    ) -> Result<RegisterTransferResult, TransportError> {
        if reg > 0x3F {
            return Err(TransportError::SafetyCheckFailed {
                detail: format!("register address 0x{reg:02X} exceeds 0x00..=0x3F"),
            });
        }
        let tx_cmd = reg | 0x40;
        validate_readonly_reg_tx(tx_cmd)?;
        let (raw_value, bytes_transferred, elapsed, preflight_config) =
            execute_half_duplex_rx1_probe(dev_path, &[tx_cmd], max_bufsiz)?;

        Ok(RegisterTransferResult {
            reg,
            tx_cmd,
            raw_value,
            bytes_transferred,
            elapsed,
            preflight_config,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_spidev_rd_ioctl_encodings_and_transfer_struct() {
        assert_eq!(std::mem::size_of::<SpiIocTransfer>(), 32);
        assert_eq!(SPI_IOC_RD_LSB_FIRST as u32, 0x8001_6b02);
        assert_eq!(SPI_IOC_RD_BITS_PER_WORD as u32, 0x8001_6b03);
        assert_eq!(SPI_IOC_RD_MAX_SPEED_HZ as u32, 0x8004_6b04);
        assert_eq!(SPI_IOC_RD_MODE32 as u32, 0x8004_6b05);
        assert_eq!(spi_ioc_message(1).unwrap() as u32, 0x4020_6b00);
        assert_eq!(spi_ioc_message(2).unwrap() as u32, 0x4040_6b00);
        assert!(spi_ioc_message(0).is_err());
        assert!(spi_ioc_message(1000).is_err());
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

    #[test]
    fn enforces_stage1b_info_opcode_allowlist_and_dummy_byte() {
        for opcode in [0x03, 0x08, 0x09, 0x0A] {
            assert!(validate_stage1b_info_tx([opcode, 0xFF]).is_ok());
        }
        // Reject capture, calib, page select, swreset, reg read/write, and bad dummy byte.
        for bad_opcode in [0x01, 0x04, 0x07, 0x10, 0x31, 0x40, 0x57, 0x80] {
            let err = LinuxSpiInfoProbe
                .read_info_byte(Path::new("/dev/null"), [bad_opcode, 0xFF], 4096)
                .unwrap_err();
            assert!(matches!(err, TransportError::SafetyCheckFailed { .. }));
        }
        let err = validate_stage1b_info_tx([0x08, 0x00]).unwrap_err();
        assert!(matches!(err, TransportError::SafetyCheckFailed { .. }));
    }
}
