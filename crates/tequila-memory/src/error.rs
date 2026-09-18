use std::fmt;

use tequila_host::HostError;

#[derive(Debug)]
pub enum MemoryError {
    /// `offset..offset+len` does not fit within the region's reserved
    /// extent (`region_len`), including the case where `offset + len`
    /// overflows `usize`.
    OutOfRange {
        offset: usize,
        len: usize,
        region_len: usize,
    },
    Host(HostError),
}

impl fmt::Display for MemoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MemoryError::OutOfRange {
                offset,
                len,
                region_len,
            } => write!(
                f,
                "range {offset:#x}..+{len:#x} is outside the mapped region (size {region_len:#x})"
            ),
            MemoryError::Host(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for MemoryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            MemoryError::OutOfRange { .. } => None,
            MemoryError::Host(e) => Some(e),
        }
    }
}

impl From<HostError> for MemoryError {
    fn from(e: HostError) -> Self {
        MemoryError::Host(e)
    }
}
