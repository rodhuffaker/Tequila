//! tequila-host: the host-neutral memory abstraction Tequila's loader and
//! runtime map Windows images and allocations onto.
//!
//! Only the primitives that real requirements have produced so far are
//! defined here (see TEQUILA_DEVELOPMENT_PLAN_v0.1.md, "Unsafe Rule" in
//! Phase 4): reserving address space, changing its protection, discarding
//! its contents, releasing it, and reading and writing it without faulting;
//! in [`files`], opening, reading, writing and listing host files; and, in
//! [`display`], showing windows' pixels.
//! Concrete backends (`tequila-host-linux`, eventually a DivergentOS
//! backend) implement [`HostMemory`] and [`HostFiles`]; display hosts
//! (`tequila-display-headless`, `tequila-display-linux`) implement
//! [`DisplayHost`] separately, since which display a process uses is chosen
//! independently of the rest of the host. Nothing above this crate should
//! depend on a specific host.

pub mod display;
mod error;
mod faults;
mod files;
mod protection;

pub use display::{
    DisplayError, DisplayEvent, DisplayHost, EventHandler, Frame, Key, PointerButton, SurfaceId,
    SurfaceRect, SurfaceSpec,
};
pub use error::HostError;
pub use faults::{FaultFrame, FaultKind, HostFaults, ACCESS_EXECUTE, ACCESS_READ, ACCESS_WRITE};
pub use files::{
    EntryKind, FileDialogFilter, FileDialogRequest, FileDialogSelection, FileError, FileErrorKind,
    FileKind, HostFile, HostFiles, Metadata, OpenMode, Stdio,
};
pub use protection::Protection;

/// Raw address-space primitives a host backend provides. Addresses are
/// plain `usize` host virtual addresses rather than pointers: Tequila runs
/// Windows code directly in the host process (see docs/ARCHITECTURE.md),
/// so a mapped guest address and its host address are the same number.
pub trait HostMemory {
    /// Reserves `len` bytes of address space with no access permissions.
    /// `preferred_base` is a hint (e.g. a PE's `ImageBase`); a backend that
    /// cannot honor it must still succeed at another address rather than
    /// fail, since callers detect a mismatch via the returned address.
    fn reserve(&self, len: usize, preferred_base: Option<usize>) -> Result<usize, HostError>;

    /// Changes protection for `[base, base + len)`, which must lie fully
    /// within a single still-live reservation from this backend.
    fn protect(&self, base: usize, len: usize, protection: Protection) -> Result<(), HostError>;

    /// Discards the contents of `[base, base + len)` and makes it
    /// inaccessible again, keeping the range reserved: what it held is
    /// gone, and when it is next made accessible it reads as zeros. The
    /// range must lie fully within a single still-live reservation.
    fn decommit(&self, base: usize, len: usize) -> Result<(), HostError>;

    /// Copies `out.len()` bytes from `addr` into `out`, or fails without
    /// side effects if any of that range is unmapped or unreadable.
    ///
    /// Guest code hands Tequila arbitrary pointers; this is the way to
    /// look at what they point to. A bad pointer is an ordinary error here,
    /// never a fault in Tequila itself.
    fn read(&self, addr: usize, out: &mut [u8]) -> Result<(), HostError>;

    /// Copies `data` to `addr`, or fails if any of that range is unmapped or
    /// not writable. A failed write may have written a prefix.
    fn write(&self, addr: usize, data: &[u8]) -> Result<(), HostError>;

    /// Checks that the first and last byte of a range are writable while
    /// preserving their contents. Backends can batch the endpoint checks.
    fn probe_writable(&self, addr: usize, len: usize) -> Result<(), HostError> {
        if len == 0 {
            return Ok(());
        }
        let last = addr
            .checked_add(len - 1)
            .ok_or_else(|| HostError::AccessFailed {
                addr,
                len,
                write: true,
                source: std::io::Error::from(std::io::ErrorKind::InvalidInput),
            })?;
        let mut first_byte = [0u8; 1];
        self.read(addr, &mut first_byte)?;
        let mut last_byte = first_byte;
        if last != addr {
            self.read(last, &mut last_byte)?;
        }
        self.write(addr, &first_byte)?;
        if last != addr {
            self.write(last, &last_byte)?;
        }
        Ok(())
    }

    /// Releases a previously reserved range.
    ///
    /// # Safety
    /// `base`/`len` must exactly match a still-live reservation returned by
    /// [`HostMemory::reserve`] on this same backend, and the caller must not
    /// use any address within that range afterward.
    unsafe fn release(&self, base: usize, len: usize) -> Result<(), HostError>;
}

/// A complete host: memory and files. The runtime is written against this so
/// a backend is one type.
pub trait Host: HostMemory + HostFiles + HostClock + HostFaults {}

impl<T: HostMemory + HostFiles + HostClock + HostFaults> Host for T {}

/// The host's wall clock and time zone: what `GetLocalTime` needs beyond
/// the seconds since the epoch, which the standard library gives.
pub trait HostClock {
    /// Seconds the local time is east of UTC at `unix_seconds` (negative
    /// west of it), daylight saving included. A host with no zone is UTC.
    fn utc_offset_seconds(&self, _unix_seconds: i64) -> i32 {
        0
    }
}
