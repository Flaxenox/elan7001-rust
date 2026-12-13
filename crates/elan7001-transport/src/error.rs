use std::fmt;
use std::io;
use std::path::PathBuf;

/// Errors returned by the `elan7001-transport` layer.
#[derive(Debug)]
pub enum TransportError {
    /// Opening or querying a device node failed due to insufficient OS permissions.
    PermissionDenied { path: PathBuf, operation: String },
    /// Expected device node or sysfs entry does not exist.
    NotFound { path: PathBuf },
    /// Kernel SPI transfer or operation timed out.
    TimedOut { path: PathBuf, operation: String },
    /// Resolved sysfs target does not match the expected hardware device.
    UnexpectedTarget {
        path: PathBuf,
        expected: String,
        actual: String,
    },
    /// Preflight safety invariant failed before issuing an ioctl.
    SafetyCheckFailed { detail: String },
    /// Kernel SPI ioctl returned an unexpected transferred byte count.
    TransferLengthMismatch {
        path: PathBuf,
        expected: usize,
        actual: usize,
    },
    /// Kernel `spidev.bufsiz` is too small for single-CS frame transfer.
    BufferTooSmall {
        path: PathBuf,
        required: usize,
        actual: usize,
        hint: String,
    },
    /// Failed to parse sysfs text or binary descriptor bytes.
    ParseError { context: String, detail: String },
    /// Underlying OS I/O error.
    Io { path: PathBuf, source: io::Error },
}

impl TransportError {
    /// Constructs a `TransportError` from an `std::io::Error`, preserving
    /// explicit `PermissionDenied`, `NotFound`, and `TimedOut` classifications.
    pub fn from_io(path: impl Into<PathBuf>, operation: impl Into<String>, err: io::Error) -> Self {
        let path = path.into();
        match err.kind() {
            io::ErrorKind::PermissionDenied => Self::PermissionDenied {
                path,
                operation: operation.into(),
            },
            io::ErrorKind::NotFound => Self::NotFound { path },
            io::ErrorKind::TimedOut => Self::TimedOut {
                path,
                operation: operation.into(),
            },
            _ => Self::Io { path, source: err },
        }
    }
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PermissionDenied { path, operation } => write!(
                f,
                "permission denied while {operation} on '{}' (missing OS privilege/ACL)",
                path.display()
            ),
            Self::NotFound { path } => write!(f, "path not found: '{}'", path.display()),
            Self::TimedOut { path, operation } => {
                write!(f, "timed out while {operation} on '{}'", path.display())
            }
            Self::UnexpectedTarget {
                path,
                expected,
                actual,
            } => write!(
                f,
                "unexpected sysfs target at '{}': expected '{expected}', got '{actual}'",
                path.display()
            ),
            Self::SafetyCheckFailed { detail } => {
                write!(f, "preflight safety check failed: {detail}")
            }
            Self::TransferLengthMismatch {
                path,
                expected,
                actual,
            } => write!(
                f,
                "SPI transfer length mismatch on '{}': expected {expected} bytes, kernel reported {actual}",
                path.display()
            ),
            Self::BufferTooSmall {
                path,
                required,
                actual,
                hint,
            } => write!(
                f,
                "spidev buffer too small for '{}': need >= {required} bytes, kernel bufsiz is {actual} ({hint})",
                path.display()
            ),
            Self::ParseError { context, detail } => {
                write!(f, "failed to parse {context}: {detail}")
            }
            Self::Io { path, source } => {
                write!(f, "I/O error on '{}': {source}", path.display())
            }
        }
    }
}

impl std::error::Error for TransportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}
