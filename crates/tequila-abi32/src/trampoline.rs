//! The low-memory exit trampoline every [`crate::call32`] uses to get back
//! from 32-bit (compatibility) mode to 64-bit mode.
//!
//! A far jump or far return executed *while the CPU is in 32-bit mode* can
//! only encode a 32-bit target offset — that is a hardware property of
//! compatibility mode, not a choice Tequila makes, so there is no way to
//! far-jump directly from 32-bit code to an arbitrary (possibly far above
//! 4 GiB) 64-bit address. The standard way around it, the same one real
//! Windows's own WoW64 (`wow64cpu.dll`) uses, is two hops: far-jump from
//! 32-bit mode to a *low* address that is still reachable with a 32-bit
//! offset, which reloads CS to a 64-bit segment; once there, the CPU is
//! back in full 64-bit mode (operand/address sizes included) and an
//! ordinary 64-bit indirect jump through a memory pointer can reach
//! anywhere, including the real, possibly-high resume address.
//!
//! This module owns that low, two-instruction stub: one allocation (via
//! `MAP_32BIT`, which guarantees the whole mapping lands under 4 GiB),
//! written once and reused by every call.
pub const PROT_READ: i32 = 0x1;
pub const PROT_WRITE: i32 = 0x2;
pub const PROT_EXEC: i32 = 0x4;
const MAP_PRIVATE: i32 = 0x02;
const MAP_ANONYMOUS: i32 = 0x20;
const MAP_32BIT: i32 = 0x40;

extern "C" {
    fn mmap(
        addr: *mut core::ffi::c_void,
        len: usize,
        prot: i32,
        flags: i32,
        fd: i32,
        offset: i64,
    ) -> *mut core::ffi::c_void;
    fn mprotect(addr: *mut core::ffi::c_void, len: usize, prot: i32) -> i32;
    fn munmap(addr: *mut core::ffi::c_void, len: usize) -> i32;
}

/// An anonymous mapping of `len` bytes, guaranteed entirely under 4 GiB
/// (`MAP_32BIT`), for 32-bit-addressable guest code or stack. Used by the
/// trampoline page itself, by this crate's own tests, and by
/// `tequila-loader32`'s PE32 loader.
pub fn mmap32bit(len: usize, prot: i32) -> usize {
    mmap32bit_at(0, len, prot)
}

/// As [`mmap32bit`], but with `hint` (a guest-visible RVA-style address,
/// e.g. a PE's preferred `ImageBase`) passed to `mmap` as a placement
/// hint — honored whenever that range is free, which it reliably is this
/// low in a 64-bit process's address space, but never forced (no
/// `MAP_FIXED`): a hint that cannot be honored is not an error, `mmap`
/// just picks elsewhere. `hint == 0` means no preference.
pub fn mmap32bit_at(hint: usize, len: usize, prot: i32) -> usize {
    // Safety: a fixed-size anonymous, non-file-backed mapping; the
    // returned pointer is checked against failure below before use.
    let ptr = unsafe {
        mmap(
            hint as *mut core::ffi::c_void,
            len,
            prot,
            MAP_PRIVATE | MAP_ANONYMOUS | MAP_32BIT,
            -1,
            0,
        )
    };
    assert!(
        !ptr.is_null() && ptr as isize != -1,
        "mmap(MAP_32BIT) failed"
    );
    let base = ptr as usize;
    assert!(
        base + len <= 0xFFFF_FFFF,
        "MAP_32BIT mapping was not under 4 GiB"
    );
    base
}

/// Changes protection on an existing mapping obtained from [`mmap32bit`]
/// or [`mmap32bit_at`]. `false` means the host `mprotect(2)` call failed
/// (e.g. `addr`/`len` do not exactly cover a page-aligned mapped range).
#[must_use]
pub fn mprotect32(addr: usize, len: usize, prot: i32) -> bool {
    // Safety: the caller is changing protection on memory it owns from
    // this module's own allocator; a bad range fails rather than faults.
    unsafe { mprotect(addr as *mut core::ffi::c_void, len, prot) == 0 }
}

/// Releases a mapping obtained from [`mmap32bit`] or [`mmap32bit_at`].
///
/// # Safety
/// `addr`/`len` must exactly match a still-live mapping from this
/// module's allocator, and nothing may use any address within that
/// range afterward.
pub unsafe fn munmap32(addr: usize, len: usize) -> bool {
    unsafe { munmap(addr as *mut core::ffi::c_void, len) == 0 }
}

/// Byte offset, within the trampoline page, of the 32-bit entry point: the
/// address [`crate::call32`] leaves on the guest stack as the "return
/// address" 32-bit code reaches with an ordinary near `ret`.
const EXIT32_OFFSET: u32 = 0;
/// Byte offset of the 64-bit continuation the far jump at `EXIT32_OFFSET`
/// lands at.
const LABEL64_OFFSET: u32 = 7;
/// Byte offset of the 8-byte resume-address slot: written fresh before
/// every call with the real (possibly high) 64-bit address to jump to.
/// Naturally 8-byte aligned (`LABEL64_OFFSET + 6 = 13`, rounded up).
const RESUME_SLOT_OFFSET: u32 = 16;
const PAGE_LEN: usize = 4096;

/// Builds one fresh two-hop stub (the pattern documented above: a 32-bit
/// entry point, reachable by a near `ret` or `call`, that far-jumps to a
/// 64-bit continuation and then indirect-jumps through its own 8-byte
/// resume slot) in a dedicated, freshly allocated page, and returns
/// `(entry_address, resume_slot_address)`.
///
/// [`page_base`] uses this for the one, shared, process-wide stub
/// [`crate::call32`]'s own entry/exit uses; `gate.rs` uses it again, one
/// fresh page per [`crate::Gate`], since a gate's resume slot must be its
/// own (two excursions in flight — an outer `call32` and a nested gate
/// call it made — must not clobber each other's resume address).
pub(crate) fn build_two_hop_stub() -> (u32, u64) {
    let base = mmap32bit(PAGE_LEN, PROT_READ | PROT_WRITE | PROT_EXEC);

    let mut code = [0u8; PAGE_LEN];
    // EA <imm32 target offset> <imm16 selector>: direct far jump to
    // 0x33:LABEL64_OFFSET (an absolute operand, not relative, so it must
    // be computed with the real base address now, not at a fixed page
    // offset).
    let label64_addr = (base as u32).wrapping_add(LABEL64_OFFSET);
    code[0] = 0xEA;
    code[1..5].copy_from_slice(&label64_addr.to_le_bytes());
    code[5..7].copy_from_slice(&0x0033u16.to_le_bytes());

    // FF 25 <rel32>: jmp qword ptr [rip + rel32], indirect through the
    // resume slot. rel32 is relative to the address of the *next*
    // instruction, i.e. right after this 6-byte encoding.
    let next_insn = LABEL64_OFFSET + 6;
    let rel32 = (RESUME_SLOT_OFFSET as i64 - next_insn as i64) as i32;
    let l64 = LABEL64_OFFSET as usize;
    code[l64] = 0xFF;
    code[l64 + 1] = 0x25;
    code[l64 + 2..l64 + 6].copy_from_slice(&rel32.to_le_bytes());

    // Safety: `base` is this mapping's own address, `PAGE_LEN` bytes long,
    // mapped read/write/exec; `code` is fully initialized.
    unsafe {
        std::ptr::copy_nonoverlapping(code.as_ptr(), base as *mut u8, PAGE_LEN);
    }
    (
        base as u32 + EXIT32_OFFSET,
        (base + RESUME_SLOT_OFFSET as usize) as u64,
    )
}

/// This excursion's own trampoline page, guaranteed under 4 GiB by
/// `MAP_32BIT`. Built once per *host thread* (a `thread_local`, not a
/// process-wide singleton: the module doc's own "not yet thread-safe"
/// warning names this exact page as the reason — two threads each
/// mid-excursion would otherwise both write their own resume address
/// into the one shared slot, and whichever write lost would send the
/// other's guest back to the wrong place — and reused forever after for
/// that one thread, since its own two instructions never change, only
/// the resume-slot value does, per call) made by [`crate::call32`]/
/// [`crate::call32_with_fs32`] on it.
fn singleton_stub() -> (u32, u64) {
    thread_local! {
        static STUB: std::cell::Cell<Option<(u32, u64)>> = const { std::cell::Cell::new(None) };
    }
    STUB.with(|cell| {
        if let Some(stub) = cell.get() {
            return stub;
        }
        let stub = build_two_hop_stub();
        cell.set(Some(stub));
        stub
    })
}

/// The address 32-bit code should find as its "return address" to leave
/// via the trampoline (what [`crate::call32`] writes onto the guest
/// stack).
pub(crate) fn exit32_addr() -> u32 {
    singleton_stub().0
}

/// The address of the resume-slot: an 8-byte pointer, written fresh by
/// every call, that the trampoline's 64-bit half jumps through.
pub(crate) fn resume_slot_addr() -> u64 {
    singleton_stub().1
}

/// A fixed, low (`MAP_32BIT`) 4-byte scratch slot, one per *host thread*
/// (see [`resume32_stub`] for why): where [`resume32_addr`]'s own stub
/// now reads the real target `ESP` from, instead of through `EDX` as an
/// earlier version of this stub did. Freeing `EDX` this way is what lets
/// a genuinely 64-bit-returning stdcall function
/// ([`crate::gate::GateOutcome::ReturnWide`] - real Win32 functions like
/// `VerSetConditionMask`) resume with its own real high dword in `EDX`,
/// the value the overwhelmingly common real calling convention for that
/// return type reads immediately after the call - not whatever
/// `ESP`-transport value happened to be passing through that register at
/// the time. [`crate::gate::tequila_gate_dispatch`] writes this slot
/// fresh immediately before every resume; this stub reads it back
/// moments later, always on the same host thread that is about to
/// resume, since a gate call is always dispatched synchronously on the
/// very thread whose excursion reached it.
pub(crate) fn esp_scratch_addr() -> u32 {
    resume32_stub().1
}

/// A stub 32-bit code lands at (via a far return from 64-bit mode, done
/// by [`crate::gate`]'s dispatch glue once it is ready to resume the
/// guest) with [`esp_scratch_addr`]'s slot already holding the real
/// target `ESP`, `ECX` holding the real target `EIP`, and `EAX`/`EDX`
/// already holding the guest-visible result (left alone on purpose —
/// this stub has no reason to touch either): `mov esp,
/// [esp_scratch_addr]; jmp ecx`. This exists so a gate's resume path
/// never has to write a far-return frame into *guest* memory (which, for
/// a callee with few enough stdcall arguments, could overlap memory the
/// guest's caller is still actively using) — the far-return's own frame
/// lives on the host stack instead, landing here first, with the real
/// guest `EIP` passed through a register and `ESP` through this fixed
/// memory slot, rather than through a register that a real 64-bit return
/// value needs for something else.
pub(crate) fn resume32_addr() -> u32 {
    resume32_stub().0
}

/// Built once per *host thread*, not once process-wide — a real,
/// reproduced regression (an earlier version used one shared
/// `OnceLock`-backed scratch slot and stub for every thread, and
/// `tests::concurrency`'s own real-concurrent-threads tests started
/// failing intermittently: one thread's in-flight resume legitimately
/// raced another's write to that one shared scratch slot, each
/// corrupting the other's real target `ESP`) found this during exactly
/// the same session that added [`esp_scratch_addr`] - fixed the same way
/// [`singleton_stub`] already handles the analogous case for
/// `exit32_addr`/`resume_slot_addr`: one stub (and now one scratch slot)
/// per host thread, built lazily and reused forever after for that
/// thread, since a gate call is always dispatched on, and only ever
/// resumes, the one thread whose own excursion reached it.
fn resume32_stub() -> (u32, u32) {
    thread_local! {
        static STUB: std::cell::Cell<Option<(u32, u32)>> = const { std::cell::Cell::new(None) };
    }
    STUB.with(|cell| {
        if let Some(stub) = cell.get() {
            return stub;
        }
        let scratch = mmap32bit(PAGE_LEN, PROT_READ | PROT_WRITE) as u32;
        let base = mmap32bit(PAGE_LEN, PROT_READ | PROT_WRITE | PROT_EXEC);
        let mut code = Vec::with_capacity(8);
        // 8B 25 <imm32>: mov esp, dword ptr [scratch] (ModRM 0x25 =
        // mod=00,reg=100(esp),rm=101 -> disp32-only addressing).
        code.push(0x8B);
        code.push(0x25);
        code.extend_from_slice(&scratch.to_le_bytes());
        code.push(0xFF); // FF E1: jmp ecx.
        code.push(0xE1);
        debug_assert_eq!(code.len(), 8);
        // Safety: `base` is a fresh mapping, read/write/exec, at least
        // `code.len()` bytes long.
        unsafe {
            std::ptr::copy_nonoverlapping(code.as_ptr(), base as *mut u8, code.len());
        }
        let stub = (base as u32, scratch);
        cell.set(Some(stub));
        stub
    })
}

/// Test-only allocation tracking: this crate's available `MAP_32BIT`
/// address space turned out to be small and layout-sensitive enough
/// (observed directly: a few dozen kilobytes in some release-mode test
/// runs, over a gigabyte in others, on the same machine — apparently
/// from what else a given build happens to place low, not from
/// anything this is written to depend on) that 11 tests' worth of
/// 4 KiB pages, never freed, were enough to make later tests fail with
/// `mmap(MAP_32BIT) failed` in some but not all runs — `cargo test`'s
/// default harness runs every test in the same process, so leaks do
/// accumulate across them. [`Cleanup`], held for a test's duration,
/// frees every [`tracked_mmap32bit`] allocation that test made.
#[cfg(test)]
pub(crate) mod test_support {
    use super::{mmap32bit, munmap32};
    use std::cell::RefCell;

    thread_local! {
        static ALLOCATIONS: RefCell<Vec<(usize, usize)>> = const { RefCell::new(Vec::new()) };
    }

    /// As [`super::mmap32bit`], but recorded so [`Cleanup`] can free it.
    pub(crate) fn tracked_mmap32bit(len: usize, prot: i32) -> usize {
        let addr = mmap32bit(len, prot);
        ALLOCATIONS.with(|a| a.borrow_mut().push((addr, len)));
        addr
    }

    /// Frees every [`tracked_mmap32bit`] allocation made on the current
    /// thread since the last `Cleanup`, when dropped. `cargo test` runs
    /// each test in its own fresh thread by default, so one declared at
    /// the top of a test and left to drop at its end cleans up exactly
    /// that test's own allocations and nothing from any other test.
    #[must_use]
    pub(crate) struct Cleanup;

    impl Cleanup {
        pub(crate) fn new() -> Self {
            Cleanup
        }
    }

    impl Drop for Cleanup {
        fn drop(&mut self) {
            ALLOCATIONS.with(|a| {
                for (addr, len) in a.borrow_mut().drain(..) {
                    // Safety: recorded by `tracked_mmap32bit` at the
                    // moment of allocation; the test that made it is
                    // ending, so nothing still needs it.
                    unsafe {
                        munmap32(addr, len);
                    }
                }
            });
        }
    }
}
