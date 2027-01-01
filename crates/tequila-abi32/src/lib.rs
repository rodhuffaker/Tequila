//! tequila-abi32: the 32-bit (compatibility-mode) CPU transition.
//!
//! Tequila's PE32+ guest code runs directly on the host CPU, with no
//! instruction-level emulation at all (see `tequila-abi`). 32-bit (`PE32`)
//! guest code needs that same property — not a CPU emulator, and not
//! `modify_ldt` or any special privilege — by switching the CPU into real
//! 32-bit (compatibility) mode for the duration of the call and back,
//! exactly the mechanism real 64-bit Windows's own WoW64 uses internally
//! (`wow64cpu.dll`'s "Heaven's Gate" transition): a far jump reloads the
//! code segment to Linux's existing, always-present 32-bit user code
//! segment (fixed selector `0x23`), the same CPU core then decodes and
//! executes genuine 32-bit machine code natively, and a second far jump
//! (through a low-memory trampoline, since a far transfer executed *while
//! in 32-bit mode* can only encode a 32-bit target address — see
//! `trampoline.rs`) returns to 64-bit mode.
//!
//! This crate is deliberately narrow: it is the CPU-mode transition,
//! verified end to end by this crate's own tests, plus the low-memory
//! allocator ([`mmap32bit`], [`mmap32bit_at`], [`mprotect32`]) that
//! [`call32`]'s caller needs to give it a valid `eip`/`esp32` in the
//! first place. It does not parse PE32 images and does not implement
//! the 32-bit Win32 calling convention (stdcall's stack-based argument
//! passing) — see `tequila-loader32` for the PE32 loader built on top of
//! this.
//!
//! Development plan reference: Phase 2/3's PE32+-only scope ("32-bit
//! Windows applications: out of scope initially") left this door open on
//! purpose; see `next_step.md` for the feasibility probe this crate turns
//! into real, tested code.
//!
//! **Not yet thread-safe for concurrent 32-bit calls.** The exit
//! trampoline (`trampoline.rs`) is one shared, process-wide page with a
//! single resume-address slot; two threads calling [`call32`] at once
//! would race on it. [`call32`] serializes every call process-wide with a
//! mutex rather than leave that race in place, which is correct but means
//! only one 32-bit call runs at a time regardless of how many guest
//! threads Tequila has — a real limitation to fix (most naturally, a
//! trampoline page per host thread) before this backs real concurrent
//! 32-bit guest execution, not something to work around silently.

#[cfg(not(target_arch = "x86_64"))]
compile_error!("tequila-abi32 supports x86-64 hosts only");

mod asm;
mod fault32;
mod gate;
mod tls32;
mod trampoline;

pub use fault32::{
    call32_catching_faults, call32_with_fs32_catching_faults, resume32_with_fs32_catching_faults,
    FaultFrame32, FaultKind32, GuestContext32,
};
pub use gate::{current_frame, Continuation, Gate, GateOutcome};
pub use tls32::{call32_with_fs32, fsgsbase_available};
pub use trampoline::{
    mmap32bit, mmap32bit_at, mprotect32, munmap32, PROT_EXEC, PROT_READ, PROT_WRITE,
};

use std::sync::Mutex;

// `pub(crate)`: `tls32.rs`'s `call32_with_fs32` shares this same lock
// rather than its own — both ultimately drive the same process-wide
// trampoline page (`trampoline::resume_slot_addr`/`exit32_addr`), so
// one call of either kind in flight at a time, process-wide, is the
// same invariant this already existed to enforce, not a new one.
pub(crate) static CALL_LOCK: Mutex<()> = Mutex::new(());

/// Linux's fixed, always-present 32-bit (IA-32 compatibility mode) user
/// code segment selector. Present on every x86-64 Linux kernel that can
/// run 32-bit binaries at all (`CONFIG_IA32_EMULATION`).
pub const USER_CS32: u16 = 0x23;
/// The matching 64-bit user code segment selector.
pub const USER_CS64: u16 = 0x33;
/// A flat data segment selector valid as `DS`/`ES` from either mode.
pub const USER_DS_FLAT: u16 = 0x2b;

/// Switches the CPU into 32-bit (compatibility) mode, starts executing at
/// `eip` with `esp32` as the top of its stack, and returns once that code
/// reaches [`trampoline::exit32_addr`] by an ordinary near `ret` (i.e. its
/// ordinary stdcall/cdecl return) — returning whatever it left in `EAX`.
///
/// `esp32` is the stack pointer *as the guest will see it on entry*: the
/// return address (an internal exit-trampoline address, opaque to the
/// guest) is written at `esp32 - 4`, matching how a normal 32-bit `call`
/// leaves its callee's stack. The 16 bytes below that (`esp32 - 20` to
/// `esp32 - 4`) are used to build the entry's own far-return frame and
/// must also be valid, writable guest memory.
///
/// # Safety
/// - `eip`, and every address from `esp32 - 20` through `esp32` (exclusive),
///   must be valid, mapped addresses under 4 GiB in this process — the
///   32-bit code this enters cannot address anything above 4 GiB at all.
/// - The memory at `eip` must hold valid, executable 32-bit machine code
///   that eventually reaches [`trampoline::exit32_addr`] by a plain near
///   `ret` (not a fault, not a far transfer of its own, not `esp32` left
///   pointing somewhere this crate did not set up).
/// - Nothing on the current host thread may assume `DS`/`ES` keep their
///   original selector values *during* the call (they are set to
///   [`USER_DS_FLAT`] for its duration and restored before this returns);
///   in practice this means the call must not be interrupted by a signal
///   handler that itself depends on `DS`/`ES`.
pub unsafe fn call32(eip: u32, esp32: u32) -> u32 {
    let _guard = CALL_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let resume_slot = trampoline::resume_slot_addr();
    let exit32 = trampoline::exit32_addr();
    // Safety: forwarded to the caller; `resume_slot` and `exit32` are this
    // process's own trampoline addresses, always valid once initialized.
    unsafe { asm::tequila_call32(resume_slot, exit32, eip, esp32) }
}

#[cfg(test)]
mod tests;
