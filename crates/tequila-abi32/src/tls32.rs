//! A 32-bit guest's own `FS`-based TLS/TEB access — [`call32_with_fs32`],
//! the sibling of [`crate::call32`] that also gives the guest a real,
//! usable `FS` segment for the call's duration.
//!
//! Real Windows 32-bit code reaches its own TEB (and, through it, its
//! per-module TLS blocks) via `fs:[offset]` — `fs:[0x18]` for the TEB's
//! own self-pointer, `fs:[0x2C]` for `ThreadLocalStoragePointer`, and so
//! on. Getting that working here turned out to need real research, not
//! just "set a register": on this CPU, `FS` is not an ordinary segment
//! register once the host's own 64-bit code is involved. Two empirical
//! findings, both confirmed with a throwaway probe before any of this
//! was written (not taken on faith from documentation alone):
//!
//! - `set_thread_area` (the usual way native 32-bit code gets a TLS
//!   segment) returns `ENOSYS` for a 64-bit task on this kernel. Its
//!   older sibling, `modify_ldt`, still works — a real, present, 32-bit
//!   data-segment LDT entry, loadable into `FS` with an ordinary
//!   `mov fs, selector`, with a base this crate fully controls.
//! - Loading that selector into `FS` is *not* the end of the story.
//!   The 64-bit host's own code (every function's stack-protector
//!   canary read, at a minimum — `fs:0x28` on this platform, checked on
//!   both entry and exit of virtually every compiled function) depends
//!   on `FS`'s hidden base pointing at the *host's* real per-thread TLS
//!   block. The instant it points anywhere else, the very next compiled
//!   instruction that touches `fs:` — which can be one this crate did
//!   not write, like an ordinary function's own prologue — reads or
//!   writes through a dangling pointer. This was reproduced directly: a
//!   probe that loaded a guest-style `FS` selector and then called an
//!   ordinary helper function before restoring it crashed with a page
//!   fault inside that function, for exactly this reason.
//!
//! The second finding is why this is a new function
//! ([`call32_with_fs32`]) and new assembly (`tequila_call32_with_fs` in
//! `asm.rs`), not a flag on [`crate::call32`]: the entire window between
//! setting `FS` to the guest's value and restoring it to the host's real
//! one has to be hand-written assembly with no compiled-code call in
//! between — not even a one-line helper — so there is no path through
//! this crate's existing, already-proven `call32` where that window
//! could accidentally grow. `wrfsbase`/`rdfsbase` (needing `FSGSBASE`,
//! see [`fsgsbase_available`]) restore the exact original value with a
//! single instruction, no syscall, which is what makes keeping that
//! window to "one instruction before, one instruction after" possible
//! at all.
//!
//! What this module does *not* do: build a guest TEB, parse a PE32
//! image's TLS directory, or decide what `fs_base` should point at —
//! that is `tequila-loader32`'s job, once it exists. This is purely the
//! CPU-transition primitive those pieces will be built on, the same
//! relationship [`crate::call32`] already has with the loader above it.

use crate::asm;
use crate::trampoline;

extern "C" {
    fn syscall(number: i64, ...) -> i64;
}

const SYS_MODIFY_LDT: i64 = 154;
/// `modify_ldt`'s newer sub-function: write one entry, with a
/// bytecount check against the real `struct user_desc` size (16 bytes
/// on x86-64) — the older `func = 1` writes an 8-byte legacy format
/// instead, which is not what this module builds.
const MODIFY_LDT_WRITE: i32 = 0x11;

/// The kernel's own `struct user_desc` (`asm/ldt.h`), field-for-field:
/// four `u32`s, the last one a packed bitfield Rust can build by hand
/// (`seg_32bit` bit 0, `contents` bits 1-2, `read_exec_only` bit 3,
/// `limit_in_pages` bit 4, `seg_not_present` bit 5, `useable` bit 6,
/// `lm` bit 7 — confirmed against this exact layout with `strace`
/// while building the probe above; getting a bit wrong here is a
/// `modify_ldt` call that succeeds but writes a different descriptor
/// than intended, not a visible error).
#[repr(C)]
struct UserDesc {
    entry_number: u32,
    base_addr: u32,
    limit: u32,
    flags: u32,
}

/// The real LDT's own fixed capacity (`LDT_ENTRIES`, `asm/ldt.h`) —
/// every Linux x86-64 kernel's own hard limit on `entry_number`,
/// confirmed against the kernel header rather than assumed, and this
/// module's own ceiling on how many distinct host threads can ever
/// hold their own LDT entry at once.
const LDT_ENTRIES: u32 = 8192;

/// This host thread's own, never-shared LDT entry number — lazily
/// claimed, once, from a process-wide counter the first time this
/// thread ever calls [`install_ldt_entry`], and cached for the rest of
/// this thread's life. Before this existed, every thread shared entry
/// `0` unconditionally, safe only because `CALL_LOCK` serialized every
/// `call32`-family call process-wide; giving each real host thread its
/// own entry is what lets two genuinely concurrent guest threads each
/// keep their own, different `FS` base (their own TEB) without one
/// overwriting the other's.
fn this_threads_ldt_entry() -> u32 {
    thread_local! {
        static ENTRY: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
    }
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    ENTRY.with(|cell| {
        if let Some(entry) = cell.get() {
            return entry;
        }
        let entry = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        assert!(
            entry < LDT_ENTRIES,
            "more real host threads have called into 32-bit mode than the LDT has entries for"
        );
        cell.set(Some(entry));
        entry
    })
}

/// The real selector that addresses `entry_number` once installed:
/// `TI = 1` (LDT, not GDT), `RPL = 3` (user) — `(entry_number << 3) |
/// 0x4 | 3`, the same real encoding every x86 segment selector uses,
/// just no longer fixed at entry `0` for every thread.
fn ldt_selector(entry_number: u32) -> u16 {
    ((entry_number << 3) | 0x4 | 3) as u16
}

/// Installs (or updates — the same call either way) *this host
/// thread's own* LDT entry (see [`this_threads_ldt_entry`]) —
/// [`call32_with_fs32`] loads the matching selector into `FS` — as a
/// 32-bit, present, writable, 4 GiB-limit data segment based at
/// `base`. Every call through [`call32_with_fs32`] does this fresh,
/// right before it, so there is nothing stale to invalidate between
/// calls with different guests — simpler than caching whether the
/// right base is already installed, and cheap next to the far jump
/// itself. Returns the real selector this thread's own entry now
/// answers to.
fn install_ldt_entry(base: u32) -> u16 {
    const SEG_32BIT: u32 = 1 << 0;
    const CONTENTS_DATA: u32 = 0 << 1;
    const READ_EXEC_ONLY_NO: u32 = 0 << 3;
    const LIMIT_IN_PAGES: u32 = 1 << 4;
    const PRESENT: u32 = 0 << 5; // seg_not_present = 0
    const USEABLE: u32 = 1 << 6;
    let flags = SEG_32BIT | CONTENTS_DATA | READ_EXEC_ONLY_NO | LIMIT_IN_PAGES | PRESENT | USEABLE;

    let entry_number = this_threads_ldt_entry();
    let mut desc = UserDesc {
        entry_number,
        base_addr: base,
        limit: 0xFFFFF, // with LIMIT_IN_PAGES, 0xFFFFF * 4 KiB = 4 GiB.
        flags,
    };
    // Safety: a real `modify_ldt(2)` write of exactly one, fully
    // initialized `user_desc`, whose size matches the `bytecount` this
    // passes, into this process's own LDT (shared by every thread,
    // same as the trampoline page — but, unlike that page before its
    // own per-thread fix, this was always written to a *different*
    // `entry_number` per real host thread, never the same slot two
    // threads could actually race on).
    let ret = unsafe {
        syscall(
            SYS_MODIFY_LDT,
            MODIFY_LDT_WRITE,
            &mut desc as *mut UserDesc,
            std::mem::size_of::<UserDesc>(),
        )
    };
    assert_eq!(ret, 0, "modify_ldt(2) failed to install the guest FS segment");
    ldt_selector(entry_number)
}

/// Whether `RDFSBASE`/`WRFSBASE` are usable on this CPU — `CPUID.(EAX=7,
/// ECX=0):EBX.FSGSBASE[bit 0]`, the real precondition the kernel itself
/// checks before it will let these instructions run without faulting
/// (`CR4.FSGSBASE`, which the kernel sets to match whenever the CPU
/// supports it, on every x86-64 Linux kernel since 5.9 on hardware from
/// Ivy Bridge on). [`call32_with_fs32`] depends on this being `true`;
/// callers (and this crate's own tests) should check it first rather
/// than find out by faulting.
pub fn fsgsbase_available() -> bool {
    let result = std::arch::x86_64::__cpuid_count(7, 0);
    result.ebx & 1 != 0
}

/// As [`crate::call32`], but with a real, usable `FS` segment for the
/// guest's duration, based at `fs_base` — low enough to be a valid
/// 32-bit segment base (any value is; a real guest TEB address, built
/// by whatever loader calls this, will already be under 4 GiB like
/// everything else this crate maps there).
///
/// # Safety
/// Every precondition [`crate::call32`] documents, plus:
/// - [`fsgsbase_available`] must be `true` — this is not checked here
///   (consistent with how little else `call32` checks), and calling
///   this when it is `false` is an illegal instruction fault, not a
///   graceful error.
/// - `fs_base` need not point at anything in particular as far as this
///   function is concerned (it builds no TEB of its own), but the
///   32-bit code this runs is free to read/write anywhere
///   `fs:[0 .. 0xFFFF_FFFF]` reaches, i.e. anywhere in this process's
///   low 4 GiB — the same trust this crate already places in guest code
///   generally, just reachable through one more addressing mode now.
pub unsafe fn call32_with_fs32(eip: u32, esp32: u32, fs_base: u32) -> u32 {
    let selector = install_ldt_entry(fs_base);
    let resume_slot = trampoline::resume_slot_addr();
    let exit32 = trampoline::exit32_addr();
    // This thread's own excursion bookkeeping — `asm.rs`'s hand-written
    // body loads this address into `R13` and writes both of its fields
    // itself, for the whole excursion's duration; see `fault32.rs`'s
    // own doc on `FsExcursionState` for why a per-thread address, not a
    // flag this function sets, is what lets `tequila_fault32_entry`
    // find the right state with nothing shared to race on.
    let state_ptr = crate::fault32::excursion_state_ptr();
    // Safety: forwarded to the caller; `resume_slot`/`exit32` are this
    // process's own trampoline addresses, always valid once
    // initialized, exactly as in `call32` itself; `state_ptr` is this
    // thread's own, valid for as long as this call runs.
    unsafe { asm::tequila_call32_with_fs(resume_slot, exit32, eip, esp32, selector, state_ptr) }
}

/// As [`call32_with_fs32`], but resumes the guest with every register
/// set exactly from `context` instead of starting a fresh call at
/// `(eip, esp32)` — the real meaning of a guest SEH handler returning
/// `ExceptionContinueExecution`, not a new entry point. See
/// `asm.rs`'s own doc on `tequila_resume32_with_context` for the
/// far-return mechanism this uses (the guest's own stack, just below
/// `context.esp`, not a synthetic return address the way a fresh call
/// gets one).
///
/// # Safety
/// Every precondition [`call32_with_fs32`] documents, plus:
/// `context.esp` must have at least 16 real, writable bytes mapped
/// below it.
pub(crate) unsafe fn resume32_with_context(
    context: &crate::fault32::GuestContext32,
    fs_base: u32,
) -> u32 {
    let selector = install_ldt_entry(fs_base);
    let resume_slot = trampoline::resume_slot_addr();
    let state_ptr = crate::fault32::excursion_state_ptr();
    // Safety: forwarded to the caller; `resume_slot` is this process's
    // own trampoline address, always valid once initialized; `state_ptr`
    // is this thread's own, valid for as long as this call runs.
    unsafe { asm::tequila_resume32_with_context(resume_slot, context, selector, state_ptr) }
}
