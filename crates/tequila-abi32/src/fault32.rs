//! Hardware faults in 32-bit guest code, survived.
//!
//! Without this, a 32-bit guest's own bug — a null write, a bad jump, an
//! `int 3` it never meant to hit — is a real `SIGSEGV`/`SIGBUS`/`SIGFPE`/
//! `SIGILL` delivered to *this process*, which by default kills it: one
//! guest mistake takes the whole host down with it, including every other
//! guest it might be running. [`call32_catching_faults`] /
//! [`call32_with_fs32_catching_faults`] are [`crate::call32`] /
//! [`crate::call32_with_fs32`] with that fault turned into an `Err`
//! instead.
//!
//! **The FS hazard, and how this handles it (part two):** reaching this
//! handler at all means `CS` is still `0x23` — a genuinely reliable
//! signal, since nothing else in this process ever sets it — but the
//! signal handler's *own* code is ordinary compiled Rust, and Rust's own
//! thread-local machinery (the allocator, panic bookkeeping, anything a
//! called function happens to touch) reaches through `FS` the same way
//! the host's own code always does. If `FS` were still pointing at a
//! guest TEB (an active [`crate::call32_with_fs32`] excursion) when
//! ordinary Rust code ran, the very first such access would read through
//! a dangling pointer — the exact hazard `asm.rs`'s own module doc
//! describes `tequila_gate_glue` fixing for a *synchronous* gate call, by
//! flipping `FS` back in hand-written assembly before any compiled Rust
//! runs at all.
//!
//! An earlier version of this module sidestepped the question by simply
//! declining any fault during such an excursion (a process-wide
//! `IN_FS_EXCURSION` flag), leaving it exactly as fatal as before. A
//! later version used that same flag, made to work, before this crate
//! supported more than one host thread at once: a single process-wide
//! flag and a single stashed `FS_BASE` were safe only because
//! `CALL_LOCK` (`lib.rs`) serialized every excursion, so only one
//! thread's own state was ever live in them at a time. This version
//! instead does the same thing `tequila_gate_glue` does, for the same
//! reason, with one more twist for real concurrency: [`tequila_fault32_
//! entry`] (in `asm.rs` — hand-written, not compiled, so it is the
//! *actual* signal entry point registered with `sigaction`, not
//! [`tequila_fault32_dispatch`] below) reads `R13` out of the *signal's
//! own saved register snapshot* (`ucontext_t`'s `gregs`, via
//! [`R13_GREG_OFFSET`] below) — not a live register of its own, since a
//! signal handler's registers are whatever the kernel's delivery left
//! them as, but the *faulting* thread's own `R13` at the instant it
//! faulted, exactly as real as `RIP`/`RAX`/every other field this
//! module already reads out of the same structure. `R13` is *this
//! thread's own* pointer to a private [`FsExcursionState`] — every
//! `call32`-family function that touches `FS` loads it there, from a
//! new parameter, for the excursion's whole duration, the same
//! established-by-precedent way `R12`/`R15` already carry this thread's
//! own `FS_BASE`/guest selector through an excursion unperturbed (32-bit
//! guest code cannot address `r8`-`r15` at all) — so reading it back
//! from the fault context needs nothing from `FS` and nothing
//! process-wide: two real host threads each mid-excursion at once each
//! have their own `R13`, hence their own [`FsExcursionState`], with
//! nothing shared to race on. If its `active` field is set, the entry
//! trampoline restores `FS_BASE` to the host's own real value (its
//! `host_fs_base` field, stashed there by the same function that loaded
//! `R13`, the moment it captured that value for its own, synchronous
//! restore) *before* tail-jumping into [`tequila_fault32_dispatch`], the
//! ordinary compiled Rust that was this whole module's logic before. By
//! the time any Rust instruction runs, `FS` is guaranteed safe, exactly
//! the same guarantee a gate call's own `tequila_gate_glue` already
//! gives `tequila_gate_dispatch`.
//!
//! This is also why [`tequila_fault32_dispatch`] must never be
//! registered as the signal entry point directly — only
//! [`tequila_fault32_entry`] gives it the precondition it depends on.
//!
//! **The alternate-stack question, and SEH:** this signal is delivered
//! on each calling thread's own alternate signal stack
//! ([`ensure_alt_stack`], `SA_ONSTACK`), the same discipline
//! `tequila-host-linux`'s equivalent already uses for the 64-bit case —
//! a guest already at the edge of a near-exhausted stack, or a resumed
//! guest that keeps re-faulting
//! ([`resume32_with_fs32_catching_faults`]'s own doc, and
//! `tequila-loader32`'s `dispatch_seh`), no longer races the signal
//! frame itself against that same stack. `SIGTRAP` (`int3`, or the trap
//! flag single-stepping — [`FaultKind32::Breakpoint`]/
//! [`FaultKind32::SingleStep`]) is caught the same as every other kind
//! here. And, since `dispatch_seh` lives in `tequila-loader32`, not
//! here: real, guest-visible structured exception handling itself
//! (walking `fs:[0]`, calling the guest's own handler with real data,
//! and resuming on `ExceptionContinueExecution` via
//! [`resume32_with_fs32_catching_faults`]) is built on top of what this
//! module provides, not inside it.
//!
//! [`FaultKind32::Terminated`], [`is_terminated`], [`mark_terminated`]
//! and [`record_fault`] exist for `terminate32`'s sake, not a real
//! hardware fault at all: that module's own dispatch reuses this
//! one's redirect-to-`exit32_addr` trick (a *different* real host
//! thread's own request, not a signal this thread's own execution
//! ever raises itself) to make `ExitProcess`/an unhandled exception on
//! one thread really stop every other one too, not just the thread
//! that reached it.
//!
//! The redirect itself needs no new assembly beyond the entry trampoline
//! above: it retargets the faulting context's `RIP` to
//! [`trampoline::exit32_addr`] — the same stub a guest's own ordinary
//! `ret` already reaches on a normal return, still 32-bit (`CS` stays
//! `0x23`, exactly what it already is) and touching no register this
//! function depends on, so it needs nothing else set up first. From
//! there the already-proven two-hop path (far jump to 64-bit, then the
//! indirect jump through the resume slot) takes over exactly as it does
//! for a real guest return — including, for the FS-excursion case, that
//! path's own `wrfsbase` restore at `tequila_call32_with_fs`'s own label
//! `2:`, using the value saved *there*, independent of and redundant
//! with (but not in conflict with) the entry trampoline's own temporary
//! fixup above — landing back in [`crate::call32`]/
//! [`crate::call32_with_fs32`]'s own cleanup with the guest's registers
//! at the moment of the fault left for [`call32_catching_faults`]/
//! [`call32_with_fs32_catching_faults`] to read back out of
//! [`LAST_FAULT`], not in `EAX` the way a real return value would be.

use std::cell::Cell;
use std::ffi::c_int;
use std::sync::Once;

use crate::trampoline;

/// What the guest was doing when it faulted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultKind32 {
    /// An access the memory did not allow; see [`FaultFrame32::address`].
    AccessViolation,
    IntegerDivideByZero,
    IntegerOverflow,
    FloatException,
    IllegalInstruction,
    /// A misaligned or otherwise impossible access (`SIGBUS`).
    DataMisaligned,
    /// `int3` (`SIGTRAP`, any `si_code` other than [`TRAP_TRACE`]) —
    /// real Windows's own `STATUS_BREAKPOINT`, continuable the same
    /// way every other kind here already is (a debugger moves `Eip`
    /// past the one-byte `0xCC` and resumes).
    Breakpoint,
    /// The trap flag stepped one instruction (`SIGTRAP`,
    /// [`TRAP_TRACE`]) — real Windows's own `STATUS_SINGLE_STEP`.
    SingleStep,
    /// Not a hardware fault at all: a *different* real host thread's
    /// own [`crate::request_terminate`] reached this thread - see
    /// `terminate32`'s own module doc for the real process-wide
    /// teardown this makes possible. `address` is always `0`; the
    /// register fields are the real guest state at the instant of
    /// interruption when this thread actually was mid-excursion,
    /// or all `0` when it was not (nothing to capture at all - see
    /// [`is_terminated`]'s own doc for why every subsequent call
    /// still reports this instead of ever trying to run again).
    Terminated,
}

/// The guest's own 32-bit register state at the moment of the fault —
/// the low 32 bits of each host GPR at that instant are exactly the
/// guest's real registers, zero-extended by the CPU itself on every
/// 32-bit write while in compatibility mode, so no masking is needed
/// beyond the `u32` truncation already applied when this was built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FaultFrame32 {
    pub kind: FaultKind32,
    /// For `AccessViolation`/`DataMisaligned`, the address that was
    /// touched; `0` for every other kind.
    pub address: u32,
    pub eip: u32,
    pub eax: u32,
    pub ebx: u32,
    pub ecx: u32,
    pub edx: u32,
    pub esi: u32,
    pub edi: u32,
    pub ebp: u32,
    pub esp: u32,
    pub eflags: u32,
}

/// A guest's full 32-bit register state to resume *with* — not a
/// fresh call's `(eip, esp32)`, but every GPR a guest SEH handler may
/// have modified before asking to resume
/// (`EXCEPTION_CONTINUE_EXECUTION`'s real meaning). Field order is
/// load-bearing: `tequila_resume32_with_context` (`asm.rs`) reads
/// every field by this exact offset (`eax` at `0`, each following
/// `u32` field four bytes after the last, `eflags` at `36`) — see that
/// function's own doc.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct GuestContext32 {
    pub eax: u32,
    pub ebx: u32,
    pub ecx: u32,
    pub edx: u32,
    pub esi: u32,
    pub edi: u32,
    pub ebp: u32,
    pub eip: u32,
    pub esp: u32,
    pub eflags: u32,
}

impl From<FaultFrame32> for GuestContext32 {
    /// A fault's own register state is already a valid (if unmodified)
    /// context to "resume" with — useful on its own for testing the
    /// resume primitive against a fault that never actually happened,
    /// and the natural starting point a real caller patches before
    /// handing a *modified* context to
    /// [`resume32_with_fs32_catching_faults`].
    fn from(fault: FaultFrame32) -> Self {
        GuestContext32 {
            eax: fault.eax,
            ebx: fault.ebx,
            ecx: fault.ecx,
            edx: fault.edx,
            esi: fault.esi,
            edi: fault.edi,
            ebp: fault.ebp,
            eip: fault.eip,
            esp: fault.esp,
            eflags: fault.eflags,
        }
    }
}

thread_local! {
    static LAST_FAULT: Cell<Option<FaultFrame32>> = const { Cell::new(None) };
}

thread_local! {
    /// Set once this thread has received a real termination request
    /// ([`crate::request_terminate`]) and never cleared again - unlike
    /// [`LAST_FAULT`], which each `*_catching_faults` call resets for
    /// itself, this must outlive any single call: real Windows's own
    /// "the process is gone" is permanent, so once a thread has been
    /// asked to stop, every later attempt on it to run any more guest
    /// code must keep refusing, not just the one in flight at the
    /// moment the request arrived.
    static TERMINATED: Cell<bool> = const { Cell::new(false) };
}

/// Whether this thread has ever received a real termination request -
/// checked by every `*_catching_faults`/`resume32_with_fs32_catching_
/// faults` entry point *before* it ever runs a guest instruction, so a
/// request that lands between two excursions (this thread not
/// currently mid-excursion at all, so `terminate32`'s own dispatch had
/// nothing to redirect) still reliably stops the next one from ever
/// starting - the narrow race [`mark_terminated`]'s own doc names.
pub(crate) fn is_terminated() -> bool {
    TERMINATED.with(Cell::get)
}

/// Marks this thread permanently terminated - see [`TERMINATED`]'s own
/// doc. Called by `terminate32`'s own dispatch unconditionally,
/// whether or not this thread was mid-excursion at the moment the
/// request arrived: mid-excursion, [`record_fault`] also runs, so the
/// excursion in flight right now reports `Terminated` too, not just
/// every one after it.
pub(crate) fn mark_terminated() {
    TERMINATED.with(|t| t.set(true));
}

/// Records `frame` as this thread's own pending fault - exactly what
/// [`tequila_fault32_dispatch`] already does for a real hardware
/// fault, reused by `terminate32`'s own dispatch for the mid-excursion
/// case so the existing `*_catching_faults` wrappers below pick either
/// up with no further change of their own: both ultimately just drain
/// [`LAST_FAULT`] once their own `call32`-family call returns.
pub(crate) fn record_fault(frame: FaultFrame32) {
    LAST_FAULT.with(|f| f.set(Some(frame)));
}

/// A [`FaultFrame32`] naming only that this thread was terminated
/// before ever starting the excursion `eip`/`esp32` would have been -
/// every register field but `eip`/`esp` is `0`: there is no real guest
/// state to report for an excursion that never actually ran.
fn terminated_before_starting(eip: u32, esp32: u32) -> FaultFrame32 {
    FaultFrame32 {
        kind: FaultKind32::Terminated,
        address: 0,
        eip,
        eax: 0,
        ebx: 0,
        ecx: 0,
        edx: 0,
        esi: 0,
        edi: 0,
        ebp: 0,
        esp: esp32,
        eflags: 0,
    }
}

/// This handler's own alternate signal stack, one per thread — not the
/// guest's own stack the way delivery used to work (see this module's
/// doc's "Also not yet done" note, now done): a guest already near the
/// bottom of a near-exhausted stack, or a resumed guest that keeps
/// re-faulting (`tequila-loader32`'s own `dispatch_seh`, bounded but
/// real), no longer races the signal frame itself against that same
/// stack. Much smaller than `tequila-host-linux`'s own 1 MiB
/// equivalent: this handler never runs compiled unwind machinery or
/// calls back into arbitrary host code, it only builds a
/// [`FaultFrame32`] and redirects `RIP` — a few hundred bytes of real
/// stack at most, so this leaves generous headroom without the bigger
/// reservation that case actually needs.
pub(crate) const ALT_STACK_BYTES: usize = 256 * 1024;

thread_local! {
    static ALT_STACK: Cell<*mut libc::c_void> = const { Cell::new(std::ptr::null_mut()) };
}

struct AltStack;
impl Drop for AltStack {
    fn drop(&mut self) {
        ALT_STACK.with(|s| {
            let p = s.replace(std::ptr::null_mut());
            if !p.is_null() {
                let disable = libc::stack_t {
                    ss_sp: std::ptr::null_mut(),
                    ss_flags: libc::SS_DISABLE,
                    ss_size: 0,
                };
                // Safety: disabling this thread's alternate stack, then
                // releasing the memory that was its stack — mirrors
                // `tequila-host-linux`'s own `AltStack` guard exactly.
                unsafe {
                    libc::sigaltstack(&disable, std::ptr::null_mut());
                    libc::munmap(p, ALT_STACK_BYTES);
                }
            }
        });
    }
}
thread_local! {
    static ALT_STACK_GUARD: AltStack = const { AltStack };
}

/// Gives the calling thread its own alternate signal stack, once — a
/// thread-local, idempotent check, not the process-wide [`Once`]
/// `install()` uses, since `sigaltstack` is itself per-thread: every
/// thread that might call into a `*_catching_faults` function needs
/// its own.
pub(crate) fn ensure_alt_stack() {
    ALT_STACK.with(|slot| {
        if !slot.get().is_null() {
            return;
        }
        // Safety: a private anonymous mapping becomes this thread's
        // alternate signal stack, released by `ALT_STACK_GUARD`'s own
        // `Drop` when the thread ends.
        unsafe {
            let p = libc::mmap(
                std::ptr::null_mut(),
                ALT_STACK_BYTES,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            );
            if p == libc::MAP_FAILED {
                return;
            }
            let stack = libc::stack_t {
                ss_sp: p,
                ss_flags: 0,
                ss_size: ALT_STACK_BYTES,
            };
            if libc::sigaltstack(&stack, std::ptr::null_mut()) != 0 {
                libc::munmap(p, ALT_STACK_BYTES);
                return;
            }
            slot.set(p);
        }
    });
    ALT_STACK_GUARD.with(|_| {});
}

/// One real host thread's own bookkeeping for an active `FS`-based
/// excursion — never shared with any other thread, unlike the single
/// process-wide pair this replaced (see this module's own doc). `R13`
/// (see [`R13_GREG_OFFSET`]) points at one of these for the whole
/// duration of a [`crate::call32_with_fs32`]/[`crate::tls32::resume32_
/// with_context`] excursion; `asm.rs`'s hand-written bodies for both
/// read and write it directly (raw `qword ptr` loads/stores, not
/// through Rust's own atomic instructions — safe because only the one
/// thread that owns a given instance, plus that same thread's own
/// signal handler, ever touches it, never a second thread), which is
/// also why plain `u64` fields serve here and `Atomic` ones do not:
/// nothing genuinely concurrent ever reads or writes the same instance,
/// so there is no data race to give a memory ordering to in the first
/// place, only Rust's usual requirement that shared (`&`) access come
/// through *some* interior-mutable type — [`Cell`] already says that
/// with no extra machinery `Atomic` would only add for nothing.
#[repr(C)]
struct FsExcursionState {
    /// Nonzero while an excursion using this state is in flight;
    /// [`tequila_fault32_entry`] checks this before trusting
    /// `host_fs_base` at all — without it, a fault on a thread that has
    /// never entered an `FS` excursion (so this struct's fields are
    /// still their initial zero) would read a meaningless `host_fs_base`
    /// of `0` and `wrfsbase` it, corrupting this thread's own `FS_BASE`
    /// for everything that runs right after.
    active: Cell<u64>,
    /// The host's own real `FS_BASE`, stashed the moment the excursion
    /// reads it (for its own, synchronous restore) so [`tequila_fault32_
    /// entry`] can restore it too, asynchronously, without computing
    /// anything itself. Meaningless whenever `active` is `0`.
    host_fs_base: Cell<u64>,
}

thread_local! {
    static FS_EXCURSION_STATE: FsExcursionState = const {
        FsExcursionState { active: Cell::new(0), host_fs_base: Cell::new(0) }
    };
}

/// This thread's own [`FsExcursionState`], as a raw address for
/// `asm.rs` to load into `R13` — not a reference, since it must survive
/// past this function's own return, for as long as the excursion that
/// receives it runs. Sound because a `thread_local`'s storage does not
/// move once initialized, for as long as the thread that owns it is
/// still running, which every caller of this function — always that
/// same thread, always still inside the very call that asked for this
/// address — trivially still is.
pub(crate) fn excursion_state_ptr() -> u64 {
    FS_EXCURSION_STATE.with(|s| std::ptr::from_ref(s) as u64)
}

/// The real, exact byte offset of `gregs[REG_R13]` within `libc::
/// ucontext_t` — computed once, by the compiler, from the real struct
/// layout `libc::ucontext_t`/`mcontext_t` actually have on this target,
/// rather than hand-counted and hard-coded, so this stays correct
/// automatically even if a future glibc/`libc`-crate version changed
/// either struct's layout. `#[no_mangle]` so `tequila_fault32_entry`
/// (hand-written, in `asm.rs`) can load it by a plain, unmangled symbol
/// — reading a numeric offset out of memory needs nothing from `FS`,
/// the same reasoning [`FsExcursionState`]'s own doc gives for reading
/// `R13` itself directly out of the signal's saved register snapshot.
#[no_mangle]
pub(crate) static R13_GREG_OFFSET: u64 = (std::mem::offset_of!(libc::ucontext_t, uc_mcontext)
    + std::mem::offset_of!(libc::mcontext_t, gregs)
    + (libc::REG_R13 as usize) * std::mem::size_of::<libc::greg_t>())
    as u64;

/// As [`R13_GREG_OFFSET`], but for `gregs[REG_CSGSFS]` - a single
/// packed qword whose low 16 bits are the real `CS` selector at the
/// instant of interruption (`tequila_fault32_dispatch`'s own Rust
/// already reads it the same way, `& 0xFFFF`). `R13` is only ever a
/// valid [`FsExcursionState`] pointer - or the documented `0` meaning
/// "none" - for the duration of a real `call32`-family excursion;
/// outside one (an entirely ordinary host thread the suspend signal
/// this offset was added for can interrupt at any time, never only
/// mid-excursion the way a guest fault implicitly is) it is just
/// whatever the compiler happened to leave there, unrelated and
/// unsafe to dereference. `CS` has no such gap: the kernel's own
/// signal delivery always reports the segment register actually live
/// at interruption, and nothing in this process ever sets it to
/// [`crate::USER_CS32`] except a real guest excursion - found the hard
/// way, as a real, reproduced `SIGSEGV` inside `tequila_suspend_entry`
/// (`asm.rs`): its first version read and trusted `R13` unconditionally,
/// exactly as `tequila_fault32_entry` already (and still, as of this
/// fix) does, and a background host thread doing ordinary Rust work -
/// no excursion at all - left a value in `R13` that, blindly
/// dereferenced and `wrfsbase`'d, corrupted `FS_BASE` for the rest of
/// that thread's life. Both entry trampolines now check this offset's
/// `CS` bits first and skip `R13` entirely unless it reads `0x23`.
#[no_mangle]
pub(crate) static CSGSFS_GREG_OFFSET: u64 = (std::mem::offset_of!(libc::ucontext_t, uc_mcontext)
    + std::mem::offset_of!(libc::mcontext_t, gregs)
    + (libc::REG_CSGSFS as usize) * std::mem::size_of::<libc::greg_t>())
    as u64;

const SIGNALS: [c_int; 5] = [
    libc::SIGSEGV,
    libc::SIGBUS,
    libc::SIGFPE,
    libc::SIGILL,
    libc::SIGTRAP,
];
const FPE_INTOVF: c_int = 2;
/// `si_code` for a single-step `SIGTRAP` — the trap flag stepped one
/// instruction, as opposed to an `int3` breakpoint; the `libc` crate
/// does not name it (same reasoning as [`FPE_INTOVF`]). Matches
/// `tequila-host-linux`'s own `TRAP_TRACE` constant for the 64-bit
/// case.
const TRAP_TRACE: c_int = 2;

static mut PREVIOUS: [std::mem::MaybeUninit<libc::sigaction>; 5] =
    [const { std::mem::MaybeUninit::zeroed() }; 5];
static INSTALL: Once = Once::new();

extern "C" {
    /// The real signal entry point (hand-written, in `asm.rs`) — see
    /// this module's own doc for why it exists and what it guarantees
    /// before tail-jumping into [`tequila_fault32_dispatch`].
    fn tequila_fault32_entry(sig: c_int, info: *mut libc::siginfo_t, ctx: *mut libc::c_void);
}

/// Hands the signal to whoever had it installed before this module did —
/// a fault outside any of our own excursions is not ours to intercept.
///
/// # Safety
/// Called from the signal handler with its own arguments.
unsafe fn chain(index: usize, sig: c_int, info: *mut libc::siginfo_t, ctx: *mut libc::c_void) {
    // Safety: PREVIOUS[index] was filled before the handler was
    // installed and is not written again.
    let previous = unsafe { (*std::ptr::addr_of!(PREVIOUS))[index].assume_init_ref() };
    let handler = previous.sa_sigaction;
    if handler == libc::SIG_DFL || handler == libc::SIG_IGN {
        unsafe { libc::signal(sig, libc::SIG_DFL) };
    } else if previous.sa_flags & libc::SA_SIGINFO != 0 {
        let f: extern "C" fn(c_int, *mut libc::siginfo_t, *mut libc::c_void) =
            unsafe { std::mem::transmute(handler) };
        f(sig, info, ctx);
    } else {
        let f: extern "C" fn(c_int) = unsafe { std::mem::transmute(handler) };
        f(sig);
    }
}

/// The real fault-handling logic, as ordinary compiled Rust — safe to
/// run only because [`tequila_fault32_entry`] already guaranteed `FS`
/// is the host's own real value before this ever runs; see this
/// module's doc. `#[no_mangle]` so that entry trampoline can reach it
/// by a plain, unmangled symbol with a tail `jmp`, not a `call` — no
/// return address is pushed, so this function's own eventual `ret`
/// still reaches the *kernel's* restorer, exactly as if the kernel had
/// called it directly.
#[no_mangle]
extern "C" fn tequila_fault32_dispatch(
    sig: c_int,
    info: *mut libc::siginfo_t,
    ctx: *mut libc::c_void,
) {
    let index = SIGNALS.iter().position(|s| *s == sig).unwrap_or(0);
    // Safety: the kernel passes a valid `siginfo_t` and `ucontext_t`;
    // every field read below is one the kernel always fills in for
    // these signals. `FS` is already safe for this function's own
    // compiled code - see this module's doc.
    unsafe {
        let uc = ctx as *mut libc::ucontext_t;
        let gregs = &mut (*uc).uc_mcontext.gregs;
        let cs = gregs[libc::REG_CSGSFS as usize] as u64 & 0xFFFF;
        // Not one of our own 32-bit excursions — CS is the one thing
        // nothing else in this process ever sets to 0x23 — so not
        // ours to handle.
        if cs != u64::from(crate::USER_CS32) {
            return chain(index, sig, info, ctx);
        }

        let kind = match sig {
            libc::SIGSEGV => FaultKind32::AccessViolation,
            libc::SIGBUS => FaultKind32::DataMisaligned,
            libc::SIGILL => FaultKind32::IllegalInstruction,
            libc::SIGFPE => {
                if (*info).si_code == FPE_INTOVF {
                    FaultKind32::IntegerOverflow
                } else {
                    FaultKind32::IntegerDivideByZero
                }
            }
            libc::SIGTRAP => {
                if (*info).si_code == TRAP_TRACE {
                    FaultKind32::SingleStep
                } else {
                    FaultKind32::Breakpoint
                }
            }
            _ => FaultKind32::AccessViolation,
        };
        let address = match kind {
            FaultKind32::AccessViolation | FaultKind32::DataMisaligned => {
                (*info).si_addr() as u64 as u32
            }
            _ => 0,
        };
        let frame = FaultFrame32 {
            kind,
            address,
            eip: gregs[libc::REG_RIP as usize] as u32,
            eax: gregs[libc::REG_RAX as usize] as u32,
            ebx: gregs[libc::REG_RBX as usize] as u32,
            ecx: gregs[libc::REG_RCX as usize] as u32,
            edx: gregs[libc::REG_RDX as usize] as u32,
            esi: gregs[libc::REG_RSI as usize] as u32,
            edi: gregs[libc::REG_RDI as usize] as u32,
            ebp: gregs[libc::REG_RBP as usize] as u32,
            esp: gregs[libc::REG_RSP as usize] as u32,
            eflags: gregs[libc::REG_EFL as usize] as u32,
        };
        LAST_FAULT.with(|f| f.set(Some(frame)));

        // A `SingleStep` fault's own trap flag (`EFLAGS` bit 8) is
        // still live in this context — real hardware does not clear
        // it on trap delivery, only on entry to a real interrupt
        // *gate*, which this redirect is not. Left alone, the very
        // next instruction after redirecting below (unrelated 64-bit
        // host cleanup code, not the guest) would trap again too, and
        // keep doing so with nothing installed to catch it there —
        // found the hard way, as a real, reproduced crash landing
        // several traps later inside `tequila_call32`'s own cleanup.
        // `frame.eflags` above already captured the real value for
        // the caller to inspect; clearing it here only affects what
        // runs *after* this fault is reported, never what was
        // reported.
        gregs[libc::REG_EFL as usize] &= !0x100;

        // Redirect to the same exit stub a guest's own `ret` already
        // reaches on a normal return — see this module's doc for why
        // nothing else needs to change (R8/R9/R10, which that path's
        // own cleanup depends on, were never touched by compat-mode
        // guest code in the first place, so they're still exactly
        // right).
        gregs[libc::REG_RIP as usize] = trampoline::exit32_addr() as i64;
    }
}

fn install() {
    INSTALL.call_once(|| {
        // Safety: installing signal handlers, once, for this process.
        unsafe {
            for (i, sig) in SIGNALS.iter().enumerate() {
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = tequila_fault32_entry as *const () as usize;
                action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
                libc::sigemptyset(&mut action.sa_mask);
                let mut previous: libc::sigaction = std::mem::zeroed();
                libc::sigaction(*sig, std::ptr::null(), &mut previous);
                (*std::ptr::addr_of_mut!(PREVIOUS))[i] = std::mem::MaybeUninit::new(previous);
                libc::sigaction(*sig, &action, std::ptr::null_mut());
            }
        }
    });
}

/// As [`crate::call32`], but a hardware fault in the guest comes back as
/// `Err(FaultFrame32)` instead of killing the process.
///
/// # Safety
/// Every precondition [`crate::call32`] documents.
pub unsafe fn call32_catching_faults(eip: u32, esp32: u32) -> Result<u32, FaultFrame32> {
    install();
    ensure_alt_stack();
    if is_terminated() {
        return Err(terminated_before_starting(eip, esp32));
    }
    LAST_FAULT.with(|f| f.set(None));
    // Safety: forwarded to the caller.
    let result = unsafe { crate::call32(eip, esp32) };
    match LAST_FAULT.with(Cell::take) {
        Some(frame) => Err(frame),
        None => Ok(result),
    }
}

/// As [`crate::call32_with_fs32`], but a hardware fault in the guest
/// comes back as `Err(FaultFrame32)` instead of killing the process —
/// including one that happens with `FS` pointing at `fs_base`; see this
/// module's own doc for how that is made safe for this handler's own
/// code to run.
///
/// # Safety
/// Every precondition [`crate::call32_with_fs32`] documents.
pub unsafe fn call32_with_fs32_catching_faults(
    eip: u32,
    esp32: u32,
    fs_base: u32,
) -> Result<u32, FaultFrame32> {
    install();
    ensure_alt_stack();
    if is_terminated() {
        return Err(terminated_before_starting(eip, esp32));
    }
    LAST_FAULT.with(|f| f.set(None));
    // Safety: forwarded to the caller.
    let result = unsafe { crate::call32_with_fs32(eip, esp32, fs_base) };
    match LAST_FAULT.with(Cell::take) {
        Some(frame) => Err(frame),
        None => Ok(result),
    }
}

/// Resumes a 32-bit guest with every register set exactly from
/// `context` — not a fresh call, a genuine mid-function resume, the
/// real meaning of a guest SEH handler returning
/// `ExceptionContinueExecution` — with `FS` real and usable for the
/// duration (based at `fs_base`), and a fault during the resumed
/// execution coming back as `Err(FaultFrame32)` instead of killing
/// the process, exactly like [`call32_with_fs32_catching_faults`].
///
/// # Safety
/// Every precondition [`crate::call32_with_fs32`] documents, plus:
/// `context.esp` must have at least 16 real, writable bytes mapped
/// below it — the far-return frame this builds lands there, the same
/// real convention hardware interrupt/exception delivery itself
/// relies on, not a `tequila`-specific requirement.
pub unsafe fn resume32_with_fs32_catching_faults(
    context: &GuestContext32,
    fs_base: u32,
) -> Result<u32, FaultFrame32> {
    install();
    ensure_alt_stack();
    if is_terminated() {
        return Err(terminated_before_starting(context.eip, context.esp));
    }
    LAST_FAULT.with(|f| f.set(None));
    // Safety: forwarded to the caller.
    let result = unsafe { crate::tls32::resume32_with_context(context, fs_base) };
    match LAST_FAULT.with(Cell::take) {
        Some(frame) => Err(frame),
        None => Ok(result),
    }
}
