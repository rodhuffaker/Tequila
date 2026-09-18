use std::fmt;

use tequila_memory::MemoryError;
use tequila_pe::PeError;

/// Every failure mode image mapping can report. Distinguishes malformed
/// input (the PE file itself, or a structurally valid-but-unmappable
/// layout) from host failures (the reservation/mapping calls themselves),
/// since the two call for different diagnostics.
#[derive(Debug)]
pub enum LoaderError {
    Pe(PeError),
    Memory(MemoryError),
    Malformed(&'static str),
}

impl fmt::Display for LoaderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoaderError::Pe(e) => write!(f, "{e}"),
            LoaderError::Memory(e) => write!(f, "{e}"),
            LoaderError::Malformed(reason) => write!(f, "image cannot be mapped: {reason}"),
        }
    }
}

impl std::error::Error for LoaderError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            LoaderError::Pe(e) => Some(e),
            LoaderError::Memory(e) => Some(e),
            LoaderError::Malformed(_) => None,
        }
    }
}

impl From<PeError> for LoaderError {
    fn from(e: PeError) -> Self {
        LoaderError::Pe(e)
    }
}

impl From<MemoryError> for LoaderError {
    fn from(e: MemoryError) -> Self {
        LoaderError::Memory(e)
    }
}
