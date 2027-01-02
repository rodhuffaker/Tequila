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
//! **Thread-safe for real concurrent 32-bit calls, one real host thread
//! per guest thread.** This was not always true, and nothing about it is
//! hidden: every genuinely shared resource a 32-bit excursion touches
//! was made either per-thread or kernel-synchronized, each with its own
//! concurrency test proving it, rather than left serialized behind a
//! single mutex standing in for "has not been checked yet":
//! - The exit trampoline (`trampoline::singleton_stub`) is one page per
//!   host thread, not one shared process-wide page with a single
//!   resume-address slot two threads could race on.
//! - The guest `FS` base's LDT entry (`tls32::install_ldt_entry`) is one
//!   entry per host thread (the LDT itself is per-process, but
//!   `modify_ldt(2)` is a kernel-synchronized write to *an* entry, and
//!   two threads never share the same one), not the single, fixed entry
//!   `0` every thread used to install over whichever other thread's base
//!   was there first.
//! - A hardware fault's own asynchronous `FS` fixup (`fault32`'s
//!   `FsExcursionState`) is found per-thread, via a pointer carried
//!   through `R13` for the excursion's whole duration and read back out
//!   of the fault's own saved register snapshot — never FS-based access,
//!   which might not be safe yet at that point — not a single
//!   process-wide flag and stashed value two concurrently faulting
//!   threads could stomp on.
//!
//! Still real, and not this crate's to fix: a 32-bit guest's own code
//! running on two threads at once can race on *guest* memory exactly as
//! freely as real hardware would let it — nothing here is a guest-level
//! synchronization primitive, only the CPU-mode transition each thread
//! uses to get there.

#[cfg(not(target_arch = "x86_64"))]
compile_error!("tequila-abi32 supports x86-64 hosts only");

mod asm;
mod fault32;
mod gate;
mod suspend32;
mod terminate32;
mod tls32;
mod trampoline;

pub use fault32::{
    call32_catching_faults, call32_with_fs32_catching_faults, resume32_with_fs32_catching_faults,
    FaultFrame32, FaultKind32, GuestContext32,
};
pub use gate::{current_frame, Continuation, Gate, GateOutcome};
pub use suspend32::{register_current_thread, request_suspend, SuspendToken};
pub use terminate32::request_terminate;
pub use tls32::{call32_with_fs32, fsgsbase_available};
pub use trampoline::{
    mmap32bit, mmap32bit_at, mprotect32, munmap32, PROT_EXEC, PROT_READ, PROT_WRITE,
};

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
    let resume_slot = trampoline::resume_slot_addr();
    let exit32 = trampoline::exit32_addr();
    // Safety: forwarded to the caller; `resume_slot` and `exit32` are this
    // process's own trampoline addresses, always valid once initialized.
    unsafe { asm::tequila_call32(resume_slot, exit32, eip, esp32) }
}

#[cfg(test)]
mod tests;
