//! tequila-memory: an owned, bounds-checked range of host address space.
//!
//! [`MappedRegion`] wraps a [`tequila_host::HostMemory`] reservation: it is
//! the only safe way to read, write, or reprotect host memory above the
//! `tequila-host` backends themselves, and it releases the reservation on
//! drop. Everything above this crate works in region-relative offsets, not
//! raw pointers.

mod error;
mod region;

pub use error::MemoryError;
pub use region::MappedRegion;
