//! tequila-memory: address space and what is built on it.
//!
//! [`VirtualSpace`] is reserve/commit/decommit/release bookkeeping with
//! Windows' semantics (64 KiB reservation granularity, zero-filled commits),
//! [`Heaps`] are allocators over it, and [`MappedRegion`] is an owned,
//! bounds-checked range for the loader.
//!
//! [`MappedRegion`] wraps a [`tequila_host::HostMemory`] reservation the
//! loader owns outright: bounds-checked, region-relative access, released
//! on drop. Memory the guest owns is reached through
//! [`tequila_host::HostMemory::read`] and `write` instead, which report a
//! bad pointer as an error rather than faulting.

mod error;
mod fast;
mod heap;
mod region;
mod space;

pub use error::MemoryError;
pub use fast::FastMemory;
pub use heap::{HeapError, HeapId, Heaps, HEAP_ALIGNMENT};
pub use region::MappedRegion;
pub use space::{Reservation, SpaceError, VirtualSpace, ALLOCATION_GRANULARITY, PAGE_SIZE};

#[cfg(test)]
mod test_support {
    use std::sync::{Mutex, MutexGuard};

    /// Tests here assert things like "this address is inaccessible after
    /// release", which only holds if no other thread in the process is
    /// mapping memory that could land on it. Every test that touches host
    /// memory therefore runs one at a time.
    static SERIAL: Mutex<()> = Mutex::new(());

    pub(crate) fn serial() -> MutexGuard<'static, ()> {
        SERIAL
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}
