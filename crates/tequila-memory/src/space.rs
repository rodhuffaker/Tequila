use std::collections::BTreeMap;
use std::sync::RwLock;

use tequila_host::{HostError, HostMemory, Protection};

pub const PAGE_SIZE: usize = 0x1000;
/// The granularity of a reservation's base address, as on Windows.
pub const ALLOCATION_GRANULARITY: usize = 0x1_0000;

/// Why an address-space operation failed. Deliberately not phrased in
/// Windows error codes: the adapters that expose these operations to
/// Windows code decide which code each one becomes.
#[derive(Debug)]
pub enum SpaceError {
    /// The request itself is malformed: zero size, overflowing range, or
    /// an address that is not the base of a reservation where it must be.
    InvalidParameter,
    /// The address range is not where the operation needs it: already
    /// reserved, not within one reservation, or not committed.
    InvalidAddress,
    /// The host had no address space or memory to give.
    OutOfMemory,
    Host(HostError),
}

impl std::fmt::Display for SpaceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SpaceError::InvalidParameter => write!(f, "invalid parameter"),
            SpaceError::InvalidAddress => write!(f, "invalid address"),
            SpaceError::OutOfMemory => write!(f, "out of memory"),
            SpaceError::Host(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for SpaceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            SpaceError::Host(e) => Some(e),
            _ => None,
        }
    }
}

impl From<HostError> for SpaceError {
    fn from(e: HostError) -> Self {
        SpaceError::Host(e)
    }
}

/// A reservation: what [`VirtualSpace::reserve`] hands back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reservation {
    pub base: usize,
    pub size: usize,
}

/// A run of committed pages sharing one protection and one caller-chosen
/// `tag` (opaque here; the Windows adapter keeps its `PAGE_*` constant in
/// it so it can be reported back exactly).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Run {
    end: usize,
    protection: Protection,
    tag: u32,
}

struct Allocation {
    base: usize,
    size: usize,
    /// The host reservation backing this allocation, which may be larger
    /// than `[base, base + size)` when the base had to be aligned up.
    raw_base: usize,
    raw_len: usize,
    /// Committed runs by start address: page aligned, non-overlapping,
    /// adjacent identical runs merged. Everything else is reserved only.
    committed: BTreeMap<usize, Run>,
}

impl Allocation {
    fn end(&self) -> usize {
        self.base + self.size
    }

    /// Sets `[start, end)` to `run` (or, with `None`, to uncommitted),
    /// splitting and merging whatever it overlaps.
    fn set(&mut self, start: usize, end: usize, run: Option<(Protection, u32)>) {
        // Trim or split every run that overlaps.
        let overlapping: Vec<usize> = self
            .committed
            .range(..end)
            .filter(|(_, r)| r.end > start)
            .map(|(&s, _)| s)
            .collect();
        for s in overlapping {
            let r = self.committed.remove(&s).expect("listed above");
            if s < start {
                self.committed.insert(s, Run { end: start, ..r });
            }
            if r.end > end {
                self.committed.insert(end, Run { end: r.end, ..r });
            }
        }
        if let Some((protection, tag)) = run {
            self.committed.insert(
                start,
                Run {
                    end,
                    protection,
                    tag,
                },
            );
            self.merge_around(start);
        }
    }

    fn merge_around(&mut self, start: usize) {
        let mut start = start;
        // Merge with the run before.
        if let Some((&prev_start, &prev)) = self.committed.range(..start).next_back() {
            let this = self.committed[&start];
            if prev.end == start && prev.protection == this.protection && prev.tag == this.tag {
                self.committed.remove(&start);
                self.committed.insert(
                    prev_start,
                    Run {
                        end: this.end,
                        ..prev
                    },
                );
                start = prev_start;
            }
        }
        // Merge with the run after.
        let this = self.committed[&start];
        if let Some(&next) = self.committed.get(&this.end) {
            if next.protection == this.protection && next.tag == this.tag {
                self.committed.remove(&this.end);
                self.committed.insert(
                    start,
                    Run {
                        end: next.end,
                        ..this
                    },
                );
            }
        }
    }

    /// The run containing `addr`, if that page is committed.
    fn run_at(&self, addr: usize) -> Option<(usize, Run)> {
        self.committed
            .range(..=addr)
            .next_back()
            .filter(|(_, r)| r.end > addr)
            .map(|(&s, &r)| (s, r))
    }

    /// Whether every page of `[start, end)` is committed.
    fn fully_committed(&self, start: usize, end: usize) -> bool {
        let mut at = start;
        while at < end {
            match self.run_at(at) {
                Some((_, run)) => at = run.end,
                None => return false,
            }
        }
        true
    }

    /// Whether every page of `[start, end)` is committed with at least
    /// `required`'s permissions.
    fn fully_covered(&self, start: usize, end: usize, required: Protection) -> bool {
        let mut at = start;
        while at < end {
            match self.run_at(at) {
                Some((_, run)) if has_permissions(run.protection, required) => at = run.end,
                _ => return false,
            }
        }
        true
    }
}

/// Whether `have` grants at least every permission `need` asks for.
fn has_permissions(have: Protection, need: Protection) -> bool {
    (!need.read || have.read) && (!need.write || have.write) && (!need.execute || have.execute)
}

/// Reserved and committed address space, with Windows' semantics: a
/// reservation claims addresses (aligned to 64 KiB) without backing them;
/// committing makes pages usable, zero-filled, with a protection;
/// decommitting takes them back and discards their contents; releasing
/// gives the whole reservation up.
///
/// Everything is expressed in host addresses and [`Protection`]; nothing
/// here knows Windows constants.
pub struct VirtualSpace<'h, H: HostMemory> {
    host: &'h H,
    // A reader/writer lock, not a plain mutex: `try_read`/`try_write` only
    // ever read this bookkeeping (the actual guest-memory copy is a raw
    // pointer access elsewhere, not a mutation of this map), and they run
    // on every fast-pathed guest memory access -- far more often than the
    // `commit`/`decommit`/`protect`/`release` writers. A plain mutex would
    // serialize those frequent readers against each other for no reason;
    // under a guest with several threads doing memory-heavy work, that
    // contention was worse than the syscalls the fast path exists to
    // avoid.
    inner: RwLock<BTreeMap<usize, Allocation>>,
}

fn round_up(value: usize, to: usize) -> Option<usize> {
    value.checked_add(to - 1).map(|v| v & !(to - 1))
}

fn round_down(value: usize, to: usize) -> usize {
    value & !(to - 1)
}

/// Page-aligned `[start, end)` covering `addr..addr+size`.
fn page_span(addr: usize, size: usize) -> Result<(usize, usize), SpaceError> {
    if size == 0 {
        return Err(SpaceError::InvalidParameter);
    }
    let end = addr
        .checked_add(size)
        .and_then(|e| round_up(e, PAGE_SIZE))
        .ok_or(SpaceError::InvalidParameter)?;
    Ok((round_down(addr, PAGE_SIZE), end))
}

impl<'h, H: HostMemory> VirtualSpace<'h, H> {
    pub fn new(host: &'h H) -> Self {
        Self {
            host,
            inner: RwLock::new(BTreeMap::new()),
        }
    }

    /// Reserves address space. With `at`, the reservation starts at `at`
    /// rounded down to the allocation granularity and ends at `at + size`
    /// rounded up to a page; it fails with [`SpaceError::InvalidAddress`]
    /// if any of that is already reserved or otherwise unavailable.
    /// Without, the host picks a granularity-aligned base for `size`
    /// rounded up to a page.
    pub fn reserve(&self, at: Option<usize>, size: usize) -> Result<Reservation, SpaceError> {
        if size == 0 {
            return Err(SpaceError::InvalidParameter);
        }
        let mut allocations = self.inner.write().expect("space lock");

        let (base, len, raw_base, raw_len) = match at {
            Some(at) => {
                let base = round_down(at, ALLOCATION_GRANULARITY);
                let end = at
                    .checked_add(size)
                    .and_then(|e| round_up(e, PAGE_SIZE))
                    .ok_or(SpaceError::InvalidParameter)?;
                let len = end - base;
                if overlaps(&allocations, base, end) {
                    return Err(SpaceError::InvalidAddress);
                }
                let got = self
                    .host
                    .reserve(len, Some(base))
                    .map_err(|_| SpaceError::InvalidAddress)?;
                if got != base {
                    // The host put it elsewhere: that address is taken.
                    // Safety: `got`/`len` is the reservation just made.
                    let _ = unsafe { self.host.release(got, len) };
                    return Err(SpaceError::InvalidAddress);
                }
                (base, len, base, len)
            }
            None => {
                let len = round_up(size, PAGE_SIZE).ok_or(SpaceError::InvalidParameter)?;
                // The host aligns to a page; over-reserve so a
                // granularity-aligned base fits inside.
                let raw_len = len
                    .checked_add(ALLOCATION_GRANULARITY)
                    .ok_or(SpaceError::InvalidParameter)?;
                let raw = self
                    .host
                    .reserve(raw_len, None)
                    .map_err(|_| SpaceError::OutOfMemory)?;
                let base = round_up(raw, ALLOCATION_GRANULARITY).expect("fits in the reserve");
                (base, len, raw, raw_len)
            }
        };

        allocations.insert(
            base,
            Allocation {
                base,
                size: len,
                raw_base,
                raw_len,
                committed: BTreeMap::new(),
            },
        );
        Ok(Reservation { base, size: len })
    }

    /// Commits the pages covering `addr..addr+size`, which must lie within
    /// one reservation. Newly committed pages read as zero; pages that
    /// were already committed keep their contents and take the new
    /// protection.
    pub fn commit(
        &self,
        addr: usize,
        size: usize,
        protection: Protection,
        tag: u32,
    ) -> Result<(), SpaceError> {
        let (start, end) = page_span(addr, size)?;
        let mut allocations = self.inner.write().expect("space lock");
        let allocation = containing(&mut allocations, start, end)?;
        self.host.protect(start, end - start, protection)?;
        allocation.set(start, end, Some((protection, tag)));
        Ok(())
    }

    /// Takes back the pages covering `addr..addr+size` (within one
    /// reservation): their contents are discarded and they become
    /// reserved-only. Pages not committed are left as they are.
    pub fn decommit(&self, addr: usize, size: usize) -> Result<(), SpaceError> {
        let (start, end) = page_span(addr, size)?;
        let mut allocations = self.inner.write().expect("space lock");
        let allocation = containing(&mut allocations, start, end)?;
        self.host.decommit(start, end - start)?;
        allocation.set(start, end, None);
        Ok(())
    }

    /// Releases the whole reservation whose base is `base`.
    /// [`SpaceError::InvalidAddress`] if `base` is in no reservation;
    /// [`SpaceError::InvalidParameter`] if it is inside one but is not its
    /// base.
    pub fn release(&self, base: usize) -> Result<(), SpaceError> {
        let mut allocations = self.inner.write().expect("space lock");
        let owner = allocations
            .range(..=base)
            .next_back()
            .filter(|(_, a)| base < a.end())
            .map(|(&b, _)| b)
            .ok_or(SpaceError::InvalidAddress)?;
        if owner != base {
            return Err(SpaceError::InvalidParameter);
        }
        let allocation = allocations.remove(&base).expect("found above");
        // Safety: `raw_base`/`raw_len` are exactly the host reservation
        // this allocation made, released once, and it is unreachable now.
        unsafe { self.host.release(allocation.raw_base, allocation.raw_len) }?;
        Ok(())
    }

    /// Changes the protection of `addr..addr+size`, every page of which
    /// must be committed. Returns the tag the first page had.
    pub fn protect(
        &self,
        addr: usize,
        size: usize,
        protection: Protection,
        tag: u32,
    ) -> Result<u32, SpaceError> {
        let (start, end) = page_span(addr, size)?;
        let mut allocations = self.inner.write().expect("space lock");
        let allocation = containing(&mut allocations, start, end)?;
        if !allocation.fully_committed(start, end) {
            return Err(SpaceError::InvalidAddress);
        }
        let old = allocation.run_at(start).expect("checked committed").1.tag;
        self.host.protect(start, end - start, protection)?;
        allocation.set(start, end, Some((protection, tag)));
        Ok(old)
    }

    /// The reservation containing `addr`.
    pub fn reservation_at(&self, addr: usize) -> Option<Reservation> {
        let allocations = self.inner.read().expect("space lock");
        allocations
            .range(..=addr)
            .next_back()
            .filter(|(_, a)| addr < a.end())
            .map(|(_, a)| Reservation {
                base: a.base,
                size: a.size,
            })
    }

    /// Copies `out.len()` bytes from `addr` directly, with no syscall, if
    /// this space's own bookkeeping can vouch for the whole range being
    /// committed with at least read permission. Returns `false` (`out`
    /// left untouched) for anything it can't vouch for: unmapped,
    /// insufficient protection, or simply not reserved through this
    /// space at all -- notably the main PE image, which `MappedImage`
    /// owns instead (see `behaviors::memory`'s `protect_image_pages`).
    /// Callers fall back to the always-safe syscall-based host read for
    /// a `false` result.
    pub fn try_read(&self, addr: usize, out: &mut [u8]) -> bool {
        if out.is_empty() {
            return true;
        }
        let Some(end) = addr.checked_add(out.len()) else {
            return false;
        };
        let allocations = self.inner.read().expect("space lock");
        let covered = allocations
            .range(..=addr)
            .next_back()
            .map(|(_, a)| a)
            .filter(|a| end <= a.end())
            .is_some_and(|a| a.fully_covered(addr, end, Protection::READ));
        if !covered {
            return false;
        }
        // Safety: `fully_covered` just confirmed every page of
        // `addr..end` is committed with read permission in this space's
        // bookkeeping, and `allocations` is still locked -- the same
        // lock `commit`/`decommit`/`protect`/`release` hold across their
        // own host-level syscalls -- so no concurrent change to this
        // range can race the copy below.
        unsafe {
            std::ptr::copy_nonoverlapping(addr as *const u8, out.as_mut_ptr(), out.len());
        }
        true
    }

    /// Checks whether `addr..addr + len` is fully committed and writable
    /// according to this space's bookkeeping. Returns `false` for ranges
    /// owned by another mapper so callers can use their safe host fallback.
    pub fn try_probe_writable(&self, addr: usize, len: usize) -> bool {
        if len == 0 {
            return true;
        }
        let Some(end) = addr.checked_add(len) else {
            return false;
        };
        let allocations = self.inner.read().expect("space lock");
        allocations
            .range(..=addr)
            .next_back()
            .map(|(_, allocation)| allocation)
            .filter(|allocation| end <= allocation.end())
            .is_some_and(|allocation| {
                allocation.fully_covered(
                    addr,
                    end,
                    Protection {
                        read: false,
                        write: true,
                        execute: false,
                    },
                )
            })
    }

    /// Copies `data` to `addr` directly, with no syscall, under the same
    /// conditions and locking as [`VirtualSpace::try_read`], but
    /// requiring write permission instead of read.
    pub fn try_write(&self, addr: usize, data: &[u8]) -> bool {
        if data.is_empty() {
            return true;
        }
        let Some(end) = addr.checked_add(data.len()) else {
            return false;
        };
        let allocations = self.inner.read().expect("space lock");
        let covered = allocations
            .range(..=addr)
            .next_back()
            .map(|(_, a)| a)
            .filter(|a| end <= a.end())
            .is_some_and(|a| {
                a.fully_covered(
                    addr,
                    end,
                    Protection {
                        read: false,
                        write: true,
                        execute: false,
                    },
                )
            });
        if !covered {
            return false;
        }
        // Safety: see `try_read`.
        unsafe {
            std::ptr::copy_nonoverlapping(data.as_ptr(), addr as *mut u8, data.len());
        }
        true
    }

    /// The committed runs of the reservation based at `base`, as
    /// `(start, end, protection, tag)`; empty if there is none.
    pub fn committed_runs(&self, base: usize) -> Vec<(usize, usize, Protection, u32)> {
        let allocations = self.inner.read().expect("space lock");
        allocations
            .get(&base)
            .map(|a| {
                a.committed
                    .iter()
                    .map(|(&s, r)| (s, r.end, r.protection, r.tag))
                    .collect()
            })
            .unwrap_or_default()
    }
}

impl<H: HostMemory> Drop for VirtualSpace<'_, H> {
    fn drop(&mut self) {
        let allocations = std::mem::take(self.inner.get_mut().expect("space mutex"));
        for allocation in allocations.into_values() {
            // Safety: each is a host reservation this space made and has
            // not released.
            let _ = unsafe { self.host.release(allocation.raw_base, allocation.raw_len) };
        }
    }
}

fn overlaps(allocations: &BTreeMap<usize, Allocation>, start: usize, end: usize) -> bool {
    allocations
        .range(..end)
        .next_back()
        .is_some_and(|(_, a)| a.end() > start)
}

/// The allocation that wholly contains `[start, end)`.
fn containing(
    allocations: &mut BTreeMap<usize, Allocation>,
    start: usize,
    end: usize,
) -> Result<&mut Allocation, SpaceError> {
    allocations
        .range_mut(..=start)
        .next_back()
        .map(|(_, a)| a)
        .filter(|a| end <= a.end())
        .ok_or(SpaceError::InvalidAddress)
}

#[cfg(test)]
mod tests {
    use tequila_host_linux::LinuxHostMemory;

    use super::*;
    use crate::test_support::serial;

    const RW: Protection = Protection::READ_WRITE;
    const RO: Protection = Protection::READ;

    fn readable(host: &LinuxHostMemory, addr: usize) -> bool {
        host.read(addr, &mut [0u8; 1]).is_ok()
    }

    fn writable(host: &LinuxHostMemory, addr: usize) -> bool {
        // Writing is destructive; probe with the byte already there.
        let mut byte = [0u8; 1];
        host.read(addr, &mut byte).is_ok() && host.write(addr, &byte).is_ok()
    }

    #[test]
    fn a_reservation_is_granularity_aligned_and_inaccessible_until_committed() {
        let _guard = serial();
        let host = LinuxHostMemory::new();
        let space = VirtualSpace::new(&host);
        for size in [1, 0x1000, 0x1001, 0x12345] {
            let r = space.reserve(None, size).unwrap();
            assert_eq!(r.base % ALLOCATION_GRANULARITY, 0);
            assert_eq!(r.size, size.next_multiple_of(PAGE_SIZE));
            assert!(!readable(&host, r.base));
        }
        assert!(matches!(
            space.reserve(None, 0),
            Err(SpaceError::InvalidParameter)
        ));
    }

    #[test]
    fn committed_pages_are_zero_and_usable() {
        let _guard = serial();
        let host = LinuxHostMemory::new();
        let space = VirtualSpace::new(&host);
        let r = space.reserve(None, 0x4000).unwrap();
        // An address in the middle of a page commits the whole page.
        space.commit(r.base + 0x1800, 0x100, RW, 4).unwrap();
        assert!(!readable(&host, r.base + 0xfff));
        let mut page = vec![0xffu8; 0x1000];
        host.read(r.base + 0x1000, &mut page).unwrap();
        assert!(page.iter().all(|&b| b == 0));
        assert!(!readable(&host, r.base + 0x2000));
        assert_eq!(
            space.committed_runs(r.base),
            [(r.base + 0x1000, r.base + 0x2000, RW, 4)]
        );
    }

    #[test]
    fn reserving_at_an_address_rounds_the_base_down_to_the_granularity() {
        let _guard = serial();
        let host = LinuxHostMemory::new();
        let space = VirtualSpace::new(&host);
        // A fixed address of this test's own, far from where the host puts
        // ordinary mappings (46 TiB): releasing a reservation and asking for
        // the same address back would race with other threads.
        const BASE: usize = 0x2A00_0000_0000;

        // Ask for an unaligned address inside the 64 KiB slot.
        let r = space.reserve(Some(BASE + 0x3000), 0x2000).unwrap();
        assert_eq!(r.base, BASE);
        assert_eq!(
            r.size, 0x5000,
            "from the rounded-down base to the end of the request"
        );
        assert_eq!(space.reservation_at(BASE + 0x4fff), Some(r));
        assert_eq!(space.reservation_at(BASE + 0x5000), None);
    }

    #[test]
    fn reserving_what_is_already_reserved_or_mapped_elsewhere_fails() {
        let _guard = serial();
        let host = LinuxHostMemory::new();
        let space = VirtualSpace::new(&host);
        let r = space.reserve(None, 0x20000).unwrap();
        for at in [r.base, r.base + 0x1000, r.base + 0x1f000] {
            assert!(
                matches!(
                    space.reserve(Some(at), 0x1000),
                    Err(SpaceError::InvalidAddress)
                ),
                "{at:#x}"
            );
        }
        // A request that starts before and runs into it.
        assert!(matches!(
            space.reserve(Some(r.base - 0x10000), 0x20000),
            Err(SpaceError::InvalidAddress)
        ));
        // An address the host has mapped for something else entirely.
        let other = VirtualSpace::new(&host);
        let taken = other.reserve(None, 0x10000).unwrap();
        assert!(matches!(
            space.reserve(Some(taken.base), 0x1000),
            Err(SpaceError::InvalidAddress)
        ));
    }

    #[test]
    fn adjacent_identical_commits_merge_and_different_ones_do_not() {
        let _guard = serial();
        let host = LinuxHostMemory::new();
        let space = VirtualSpace::new(&host);
        let r = space.reserve(None, 0x8000).unwrap();
        let b = r.base;
        space.commit(b, 0x1000, RW, 1).unwrap();
        space.commit(b + 0x1000, 0x1000, RW, 1).unwrap();
        assert_eq!(space.committed_runs(b), [(b, b + 0x2000, RW, 1)]);
        space.commit(b + 0x2000, 0x1000, RW, 2).unwrap(); // same protection, other tag
        space.commit(b + 0x3000, 0x1000, RO, 1).unwrap();
        assert_eq!(space.committed_runs(b).len(), 3);
        // Filling the gap with the matching attributes merges across it.
        space.commit(b + 0x2000, 0x1000, RW, 1).unwrap();
        assert_eq!(
            space.committed_runs(b),
            [(b, b + 0x3000, RW, 1), (b + 0x3000, b + 0x4000, RO, 1)]
        );
    }

    #[test]
    fn protect_splits_runs_reports_the_old_tag_and_needs_committed_pages() {
        let _guard = serial();
        let host = LinuxHostMemory::new();
        let space = VirtualSpace::new(&host);
        let r = space.reserve(None, 0x8000).unwrap();
        let b = r.base;
        space.commit(b, 0x4000, RW, 4).unwrap();
        host.write(b + 0x1000, &[7]).unwrap();

        let old = space.protect(b + 0x1000, 0x2000, RO, 2).unwrap();
        assert_eq!(old, 4);
        assert_eq!(
            space.committed_runs(b),
            [
                (b, b + 0x1000, RW, 4),
                (b + 0x1000, b + 0x3000, RO, 2),
                (b + 0x3000, b + 0x4000, RW, 4)
            ]
        );
        assert!(writable(&host, b) && !writable(&host, b + 0x1000) && writable(&host, b + 0x3000));
        let mut kept = [0u8; 1];
        host.read(b + 0x1000, &mut kept).unwrap();
        assert_eq!(kept, [7], "protecting keeps contents");

        // Any uncommitted page in the range fails the whole call, changing nothing.
        assert!(matches!(
            space.protect(b + 0x3000, 0x2000, RO, 2),
            Err(SpaceError::InvalidAddress)
        ));
        assert!(writable(&host, b + 0x3000));
    }

    #[test]
    fn decommit_discards_contents_and_can_split_a_run() {
        let _guard = serial();
        let host = LinuxHostMemory::new();
        let space = VirtualSpace::new(&host);
        let r = space.reserve(None, 0x4000).unwrap();
        let b = r.base;
        space.commit(b, 0x4000, RW, 4).unwrap();
        host.write(b + 0x1000, &[9; 8]).unwrap();

        space.decommit(b + 0x1000, 0x1000).unwrap();
        assert_eq!(
            space.committed_runs(b),
            [(b, b + 0x1000, RW, 4), (b + 0x2000, b + 0x4000, RW, 4)]
        );
        assert!(!readable(&host, b + 0x1000));

        space.commit(b + 0x1000, 0x1000, RW, 4).unwrap();
        let mut bytes = [1u8; 8];
        host.read(b + 0x1000, &mut bytes).unwrap();
        assert_eq!(
            bytes, [0; 8],
            "recommitted pages are zero, not the old data"
        );
        assert_eq!(space.committed_runs(b), [(b, b + 0x4000, RW, 4)]);
        // Decommitting what was never committed is fine.
        let fresh = space.reserve(None, 0x2000).unwrap();
        space.decommit(fresh.base, 0x2000).unwrap();
    }

    #[test]
    fn operations_must_stay_inside_one_reservation() {
        let _guard = serial();
        let host = LinuxHostMemory::new();
        let space = VirtualSpace::new(&host);
        let a = space.reserve(None, 0x2000).unwrap();
        // Past the end of the reservation (the rest of its 64 KiB slot is
        // not part of it).
        assert!(matches!(
            space.commit(a.base, 0x3000, RW, 4),
            Err(SpaceError::InvalidAddress)
        ));
        assert!(matches!(
            space.commit(a.base + 0x2000, 0x1000, RW, 4),
            Err(SpaceError::InvalidAddress)
        ));
        assert!(matches!(
            space.commit(0x1000, 0x1000, RW, 4),
            Err(SpaceError::InvalidAddress)
        ));
        assert!(matches!(
            space.decommit(a.base, 0x3000),
            Err(SpaceError::InvalidAddress)
        ));
        assert!(matches!(
            space.commit(a.base, 0, RW, 4),
            Err(SpaceError::InvalidParameter)
        ));
        assert!(matches!(
            space.commit(usize::MAX - 8, 0x100, RW, 4),
            Err(SpaceError::InvalidParameter)
        ));
    }

    #[test]
    fn release_takes_only_an_exact_base_and_frees_the_address() {
        let _guard = serial();
        let host = LinuxHostMemory::new();
        let space = VirtualSpace::new(&host);
        let r = space.reserve(None, 0x4000).unwrap();
        space.commit(r.base, 0x1000, RW, 4).unwrap();

        assert!(matches!(
            space.release(r.base + 0x1000),
            Err(SpaceError::InvalidParameter)
        ));
        assert!(matches!(
            space.release(r.base + 0x10000),
            Err(SpaceError::InvalidAddress)
        ));
        assert!(
            space.reservation_at(r.base).is_some(),
            "failed releases change nothing"
        );

        space.release(r.base).unwrap();
        assert!(space.reservation_at(r.base).is_none());
        assert!(!readable(&host, r.base));
        assert!(matches!(
            space.release(r.base),
            Err(SpaceError::InvalidAddress)
        ));
        // The address is free again as far as this space is concerned. (Whether
        // the host would hand the same address to *us* is not something a
        // parallel test can rely on, so this only checks our own bookkeeping.)
        assert!(space.reservation_at(r.base).is_none());
    }

    #[test]
    fn a_huge_reservation_costs_nothing_until_committed() {
        let _guard = serial();
        let host = LinuxHostMemory::new();
        let space = VirtualSpace::new(&host);
        let r = space.reserve(None, 64 << 30).unwrap(); // 64 GiB
        space.commit(r.base + (32 << 30), 0x1000, RW, 4).unwrap();
        host.write(r.base + (32 << 30), &[1]).unwrap();
        assert_eq!(space.committed_runs(r.base).len(), 1);
    }

    #[test]
    fn dropping_the_space_releases_what_it_still_holds() {
        let _guard = serial();
        let host = LinuxHostMemory::new();
        let base = {
            let space = VirtualSpace::new(&host);
            let r = space.reserve(None, 0x4000).unwrap();
            space.commit(r.base, 0x1000, RW, 4).unwrap();
            r.base
        };
        assert!(!readable(&host, base));
    }

    /// Random operations against a model that is one entry per page. After
    /// every step the runs must equal the model's, and what the host lets
    /// us read and write must match it page for page.
    #[test]
    fn random_operations_agree_with_a_page_by_page_model() {
        let _guard = serial();
        const PAGES: usize = 48;
        let host = LinuxHostMemory::new();
        let space = VirtualSpace::new(&host);
        let r = space.reserve(None, PAGES * PAGE_SIZE).unwrap();
        let base = r.base;
        // model[page] = None (reserved) or Some((writable, tag))
        let mut model: Vec<Option<(bool, u32)>> = vec![None; PAGES];

        let mut seed: u64 = 0x9E3779B97F4A7C15;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        for step in 0..3000 {
            let first = (next() % PAGES as u64) as usize;
            let count = 1 + (next() % (PAGES - first) as u64) as usize;
            let (addr, size) = (base + first * PAGE_SIZE, count * PAGE_SIZE);
            let tag = (next() % 3) as u32;
            let writable_page = next() % 2 == 0;
            let prot = if writable_page { RW } else { RO };
            let range = first..first + count;

            match next() % 3 {
                0 => {
                    space.commit(addr, size, prot, tag).unwrap();
                    for m in &mut model[range] {
                        *m = Some((writable_page, tag));
                    }
                }
                1 => {
                    space.decommit(addr, size).unwrap();
                    for m in &mut model[range] {
                        *m = None;
                    }
                }
                _ => {
                    let all_committed = model[range.clone()].iter().all(|m| m.is_some());
                    match space.protect(addr, size, prot, tag) {
                        Ok(old) => {
                            assert!(
                                all_committed,
                                "step {step}: protect succeeded on uncommitted pages"
                            );
                            assert_eq!(Some(old), model[first].map(|(_, t)| t), "step {step}");
                            for m in &mut model[range] {
                                *m = Some((writable_page, tag));
                            }
                        }
                        Err(SpaceError::InvalidAddress) => assert!(!all_committed, "step {step}"),
                        Err(e) => panic!("step {step}: {e}"),
                    }
                }
            }

            // Runs equal the model, merged maximally.
            let mut expected: Vec<(usize, usize, bool, u32)> = Vec::new();
            for (i, m) in model.iter().enumerate() {
                if let Some((w, t)) = m {
                    match expected.last_mut() {
                        Some(last) if last.1 == i && last.2 == *w && last.3 == *t => last.1 = i + 1,
                        _ => expected.push((i, i + 1, *w, *t)),
                    }
                }
            }
            let actual: Vec<_> = space
                .committed_runs(base)
                .into_iter()
                .map(|(s, e, p, t)| ((s - base) / PAGE_SIZE, (e - base) / PAGE_SIZE, p.write, t))
                .collect();
            assert_eq!(actual, expected, "step {step}");

            // The host agrees, every few steps (it is the slow part).
            if step % 25 == 0 {
                for (i, m) in model.iter().enumerate() {
                    let a = base + i * PAGE_SIZE;
                    assert_eq!(
                        readable(&host, a),
                        m.is_some(),
                        "step {step} page {i} readable"
                    );
                    assert_eq!(
                        writable(&host, a),
                        m.is_some_and(|(w, _)| w),
                        "step {step} page {i} writable"
                    );
                }
            }
        }
    }

    #[test]
    fn try_read_and_try_write_round_trip_on_committed_pages() {
        let _guard = serial();
        let host = LinuxHostMemory::new();
        let space = VirtualSpace::new(&host);
        let r = space.reserve(None, 0x2000).unwrap();
        space.commit(r.base, 0x2000, RW, 0).unwrap();

        assert!(space.try_write(r.base + 10, b"hello"));
        let mut out = [0u8; 5];
        assert!(space.try_read(r.base + 10, &mut out));
        assert_eq!(&out, b"hello");
        // The syscall-based path agrees with what the fast path wrote.
        let mut via_host = [0u8; 5];
        host.read(r.base + 10, &mut via_host).unwrap();
        assert_eq!(via_host, out);

        // An empty access is trivially satisfied without even a lookup.
        assert!(space.try_read(r.base, &mut []));
        assert!(space.try_write(r.base, &[]));
    }

    #[test]
    fn try_read_and_try_write_refuse_anything_they_cannot_vouch_for() {
        let _guard = serial();
        let host = LinuxHostMemory::new();
        let space = VirtualSpace::new(&host);
        let r = space.reserve(None, 0x3000).unwrap();
        // Committed read-only, not read-write.
        space.commit(r.base, 0x1000, RO, 0).unwrap();

        // Entirely uncommitted (within a real reservation).
        assert!(!space.try_read(r.base + 0x1000, &mut [0u8; 4]));
        assert!(!space.try_write(r.base + 0x1000, &[0u8; 4]));
        // Committed, but not writable.
        let mut out = [0u8; 4];
        assert!(space.try_read(r.base, &mut out));
        assert!(!space.try_write(r.base, b"hack"));
        // Straddling the committed/uncommitted boundary: refused, not
        // partially applied.
        assert!(!space.try_read(r.base + 0xffc, &mut [0u8; 8]));
        // Not reserved through this space at all (the main PE image's
        // own pages, for instance): refused, never a host page fault.
        assert!(!space.try_read(0x1, &mut [0u8; 1]));
        assert!(!space.try_write(0x1, &[0u8; 1]));
        // Address arithmetic cannot overflow its way into "covered".
        assert!(!space.try_read(usize::MAX - 1, &mut [0u8; 4]));
    }
}
