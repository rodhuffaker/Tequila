//! tequila-host: the host-neutral memory abstraction Tequila's loader and
//! runtime map Windows images and allocations onto.
//!
//! Only the primitives that real requirements have produced so far are
//! defined here (see TEQUILA_DEVELOPMENT_PLAN_v0.1.md, "Unsafe Rule" in
//! Phase 4): reserving address space, changing its protection, and
//! releasing it. Concrete backends (`tequila-host-linux`, eventually a
//! DivergentOS backend) implement [`HostMemory`]; nothing above this
//! crate should depend on a specific host.

mod error;
mod protection;

pub use error::HostError;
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

    /// Releases a previously reserved range.
    ///
    /// # Safety
    /// `base`/`len` must exactly match a still-live reservation returned by
    /// [`HostMemory::reserve`] on this same backend, and the caller must not
    /// use any address within that range afterward.
    unsafe fn release(&self, base: usize, len: usize) -> Result<(), HostError>;
}
