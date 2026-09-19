use std::fmt;
use std::io;

/// Every failure mode a [`crate::HostMemory`] backend can report. Host
/// address-space operations are backed by fallible OS calls (`mmap`,
/// `mprotect`, ...); this type has no panic-shaped variants.
#[derive(Debug)]
pub enum HostError {
    ReserveFailed {
        len: usize,
        source: io::Error,
    },
    ProtectFailed {
        base: usize,
        len: usize,
        source: io::Error,
    },
    ReleaseFailed {
        base: usize,
        len: usize,
        source: io::Error,
    },
    DecommitFailed {
        base: usize,
        len: usize,
        source: io::Error,
    },
    /// A read or write of guest memory did not complete: some of
    /// `addr..addr+len` is unmapped or lacks the needed permission.
    AccessFailed {
        addr: usize,
        len: usize,
        write: bool,
        source: io::Error,
    },
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HostError::ReserveFailed { len, source } => {
                write!(
                    f,
                    "failed to reserve {len} bytes of address space: {source}"
                )
            }
            HostError::ProtectFailed { base, len, source } => {
                write!(
                    f,
                    "failed to change protection of {len} bytes at {base:#x}: {source}"
                )
            }
            HostError::ReleaseFailed { base, len, source } => {
                write!(f, "failed to release {len} bytes at {base:#x}: {source}")
            }
            HostError::DecommitFailed { base, len, source } => {
                write!(f, "failed to decommit {len} bytes at {base:#x}: {source}")
            }
            HostError::AccessFailed {
                addr,
                len,
                write,
                source,
            } => {
                let verb = if *write { "write" } else { "read" };
                write!(f, "cannot {verb} {len} bytes at {addr:#x}: {source}")
            }
        }
    }
}

impl std::error::Error for HostError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            HostError::ReserveFailed { source, .. } => Some(source),
            HostError::ProtectFailed { source, .. } => Some(source),
            HostError::ReleaseFailed { source, .. } => Some(source),
            HostError::DecommitFailed { source, .. } => Some(source),
            HostError::AccessFailed { source, .. } => Some(source),
        }
    }
}
