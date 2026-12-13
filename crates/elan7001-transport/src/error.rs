use std::fmt;
use std::io;
use std::path::PathBuf;

/// Errors returned by the Stage 1A zero-traffic transport layer.
#[derive(Debug)]
pub enum TransportError {
    /// Opening or querying a device node failed due to insufficient OS permissions.
    PermissionDenied { path: PathBuf, operation: String },
    /// Expected device node or sysfs entry does not exist.
    NotFound { path: PathBuf },
    /// Resolved sysfs target does not match the expected hardware device.
    UnexpectedTarget {
        path: PathBuf,
        expected: String,
        actual: String,
    },
    /// Failed to parse sysfs text or binary descriptor bytes.
    ParseError { context: String, detail: String },
    /// Underlying OS I/O error.
    Io { path: PathBuf, source: io::Error },
}

impl TransportError {
    /// Constructs a `TransportError` from an `std::io::Error`, preserving
    /// explicit `PermissionDenied` and `NotFound` classifications.
    pub fn from_io(path: impl Into<PathBuf>, operation: impl Into<String>, err: io::Error) -> Self {
        let path = path.into();
        match err.kind() {
            io::ErrorKind::PermissionDenied => Self::PermissionDenied {
                path,
                operation: operation.into(),
            },
            io::ErrorKind::NotFound => Self::NotFound { path },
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
            Self::UnexpectedTarget {
                path,
                expected,
                actual,
            } => write!(
                f,
                "unexpected sysfs target at '{}': expected '{expected}', got '{actual}'",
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
