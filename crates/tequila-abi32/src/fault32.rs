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
//! declining any fault during such an excursion ([`IN_FS_EXCURSION`]
//! true), leaving it exactly as fatal as before. This version instead
//! does the same thing `tequila_gate_glue` does, for the same reason:
//! [`tequila_fault32_entry`] (new, in `asm.rs` — hand-written, not
//! compiled, so it is the *actual* signal entry point registered with
//! `sigaction`, not [`tequila_fault32_dispatch`] below) checks
//! [`IN_FS_EXCURSION`] itself — a plain byte read, nothing that touches
//! `FS` — and if set, restores `FS_BASE` to the host's own real value
//! (read from [`TEQUILA_HOST_FS_BASE`], which `tequila_call32_with_fs`
//! stashes there the moment it captures it for its own, synchronous
//! restore — the value is already sitting in a register with nothing
//! extra to compute) *before* tail-jumping into
//! [`tequila_fault32_dispatch`], the ordinary compiled Rust that was this
//! whole module's logic before. By the time any Rust instruction runs,
//! `FS` is guaranteed safe, exactly the same guarantee a gate call's own
//! `tequila_gate_glue` already gives `tequila_gate_dispatch`.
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
use std::sync::atomic::{AtomicBool, AtomicU64};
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
fn ensure_alt_stack() {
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

/// Set for the whole duration of a [`crate::call32_with_fs32`] excursion
/// (by that function itself): [`tequila_fault32_entry`] reads this,
/// directly, before any compiled Rust runs — see this module's own doc.
/// `#[no_mangle]` so that hand-written `asm.rs` can name it by a plain,
/// unmangled symbol.
#[no_mangle]
pub(crate) static IN_FS_EXCURSION: AtomicBool = AtomicBool::new(false);

/// The host's own real `FS_BASE`, stashed by `tequila_call32_with_fs`
/// the moment it reads it (for its own, synchronous restore) so
/// [`tequila_fault32_entry`] can restore it too, asynchronously, without
/// computing anything itself. Meaningless whenever [`IN_FS_EXCURSION`]
/// is `false`. `#[no_mangle]` for the same reason as that flag.
#[no_mangle]
pub(crate) static TEQUILA_HOST_FS_BASE: AtomicU64 = AtomicU64::new(0);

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
    LAST_FAULT.with(|f| f.set(None));
    // Safety: forwarded to the caller.
    let result = unsafe { crate::tls32::resume32_with_context(context, fs_base) };
    match LAST_FAULT.with(Cell::take) {
        Some(frame) => Err(frame),
        None => Ok(result),
    }
}
