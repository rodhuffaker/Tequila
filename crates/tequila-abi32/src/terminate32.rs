//! Real, cross-thread process teardown: one real host thread asking a
//! *different* one, wherever it currently is - running guest code,
//! about to, or just between two excursions - to stop for good.
//!
//! **Why this needs to exist at all:** [`crate::GateOutcome::Exit`]
//! (`gate.rs`) - what `ExitProcess`/`TerminateProcess` already use -
//! only ever abandons the *outermost excursion the gate call itself
//! was reached through*. That is exactly right for the thread that
//! made the call, but real Windows's own documented contract for
//! either import, and for an unhandled exception's own default
//! top-level filter, is that the whole *process* ends - every other
//! thread too, not just the one that asked. Nothing before this module
//! could reach across to a *different* thread's own excursion at all.
//!
//! **The real mechanism:** an ordinary, catchable signal
//! ([`TERMINATE_SIGNAL`]), delivered the same directed way
//! [`crate::request_suspend`] already delivers its own - `pthread_kill`
//! targets exactly one thread, never the whole process, unlike the
//! stop/continue family `suspend32`'s own module doc explains at
//! length. [`tequila_terminate32_entry`] (`asm.rs`) is, line for line,
//! the identical `FS`-safety trampoline `tequila_fault32_entry`/
//! `tequila_suspend_entry` already use - reaching this signal at all
//! can mean the interrupted thread was mid-excursion with `FS`
//! pointing at a guest TEB, the exact hazard `fault32.rs`'s own module
//! doc describes, now faced by a third kind of asynchronous delivery.
//!
//! **What the dispatcher does, and why it is two cases, not one:**
//! unlike a hardware fault, which can only ever arrive mid-excursion,
//! this signal can land at *any* point in the target thread's life,
//! including ordinary host Rust with no excursion in flight at all -
//! `tequila_terminate32_entry`'s own `CS` check (via
//! [`crate::fault32::CSGSFS_GREG_OFFSET`]) tells [`tequila_terminate32_
//! dispatch`] which case it is:
//! - **Mid-excursion** (`CS == 0x23`): reuses `fault32`'s own
//!   redirect-to-[`crate::trampoline::exit32_addr`] trick exactly -
//!   the same real `call32`/`call32_with_fs32` that a guest's own
//!   ordinary `ret` reaches on a normal return, now reached instead
//!   because this thread was asked to stop. [`crate::fault32::
//!   record_fault`] files a real [`crate::FaultKind32::Terminated`]
//!   frame first, so the existing `*_catching_faults` wrapper this
//!   thread is already inside picks it up with no change of its own -
//!   the exact same `LAST_FAULT`-draining path a real hardware fault
//!   already takes.
//! - **Not mid-excursion**: there is no excursion to redirect, so
//!   nothing about this thread's current execution changes at all -
//!   only [`crate::fault32::mark_terminated`] runs, so the *next*
//!   attempt to start one refuses outright instead of racing a window
//!   this signal could otherwise land in between two calls.
//!
//! Either way, [`crate::fault32::mark_terminated`] also makes the
//! mark permanent: once a thread has been asked to stop, it never
//! runs a guest instruction again, not just for the excursion in
//! flight at the moment the request arrived.
//!
//! **Known, honest gap:** a thread parked in `tequila-loader32`'s own
//! `CREATE_SUSPENDED` pre-start gate, or already suspended via
//! `SuspendThread`, is blocked in [`crate::SuspendToken::wait`] - an
//! ordinary, synchronous `sem_wait`, which retries on `EINTR` by
//! design (`suspend32.rs`'s own `RawSem::wait` doc). This signal does
//! reach such a thread and does mark it terminated, but the blocked
//! `sem_wait` itself does not observe that - it keeps waiting for a
//! real [`crate::SuspendToken::resume`] that may never come. A created
//! thread suspended (or never yet resumed past `CREATE_SUSPENDED`) at
//! the exact moment of a real `ExitProcess`/unhandled exception
//! elsewhere can therefore outlive process teardown, parked forever,
//! rather than unwinding promptly - `tequila-loader32`'s own image
//! memory is already unconditionally leaked once any thread has ever
//! been created (see its own doc for why), so this costs nothing
//! beyond one real host thread staying alive longer than ideal, never
//! a use-after-free or a hang anywhere else.

use std::ffi::c_int;
use std::sync::Once;

use crate::fault32::{self, FaultFrame32, FaultKind32};

/// The signal this crate claims for real cross-thread termination -
/// like `suspend32.rs`'s own claim on `SIGUSR1`, an ordinary
/// Windows-compatibility-layer choice to own a signal outright rather
/// than try to share it, documented here so an embedder knows not to
/// also repurpose it once any guest thread exists.
const TERMINATE_SIGNAL: c_int = libc::SIGUSR2;

extern "C" {
    /// The real signal entry point (hand-written, in `asm.rs`) - see
    /// this module's own doc, and that function's own comment, for
    /// why it exists and what it guarantees before tail-jumping into
    /// [`tequila_terminate32_dispatch`].
    fn tequila_terminate32_entry(sig: c_int, info: *mut libc::siginfo_t, ctx: *mut libc::c_void);
}

/// The real termination logic: mark this thread terminated, and, if
/// it was genuinely mid-excursion at the instant this signal arrived,
/// file a real [`FaultKind32::Terminated`] frame and redirect it out -
/// see this module's own doc for the full reasoning. Safe to run as
/// ordinary compiled Rust only because [`tequila_terminate32_entry`]
/// already guaranteed `FS` is this thread's own real value before this
/// ever runs. `#[no_mangle]` so that entry trampoline can reach it by
/// a plain, unmangled symbol with a tail `jmp`, not a `call` - no
/// return address is pushed, so this function's own eventual `ret`
/// still reaches the *kernel's* restorer, exactly as if the kernel had
/// called it directly.
#[no_mangle]
extern "C" fn tequila_terminate32_dispatch(
    sig: c_int,
    info: *mut libc::siginfo_t,
    ctx: *mut libc::c_void,
) {
    let _ = (sig, info);
    // Safety: the kernel passes a valid `ucontext_t` for this real
    // signal; every field read below is one it always fills in. `FS`
    // is already safe for this function's own compiled code to run -
    // see `tequila_terminate32_entry`'s own comment in `asm.rs`.
    unsafe {
        let uc = ctx as *mut libc::ucontext_t;
        let gregs = &mut (*uc).uc_mcontext.gregs;
        let cs = gregs[libc::REG_CSGSFS as usize] as u64 & 0xFFFF;
        fault32::mark_terminated();
        if cs != u64::from(crate::USER_CS32) {
            // Not mid-excursion right now - nothing to redirect; the
            // mark above is enough to stop the next one from ever
            // starting.
            return;
        }

        let frame = FaultFrame32 {
            kind: FaultKind32::Terminated,
            address: 0,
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
        fault32::record_fault(frame);

        // Same single-step hazard `tequila_fault32_dispatch` already
        // documents and clears for the same reason: real hardware
        // never clears the trap flag on its own for a redirect like
        // this one, and nothing is installed to catch a trap in the
        // unrelated 64-bit cleanup code this redirect lands in next.
        gregs[libc::REG_EFL as usize] &= !0x100;

        // The same exit stub a guest's own `ret` already reaches on a
        // normal return - see `tequila_fault32_dispatch`'s own doc for
        // why nothing else needs to change.
        gregs[libc::REG_RIP as usize] = crate::trampoline::exit32_addr() as i64;
    }
}

static INSTALL: Once = Once::new();

fn install() {
    INSTALL.call_once(|| {
        // Safety: installing this crate's own signal handler, once,
        // for this process - the same pattern `fault32.rs`'s/
        // `suspend32.rs`'s own `install` already use, for the signals
        // each claims instead.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = tequila_terminate32_entry as *const () as usize;
            action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
            libc::sigemptyset(&mut action.sa_mask);
            libc::sigaction(TERMINATE_SIGNAL, &action, std::ptr::null_mut());
        }
    });
}

/// Delivers a real, asynchronous termination request to `pthread`, a
/// value from `std::thread::JoinHandle::as_pthread_t()` - see this
/// module's own doc for exactly what happens on the receiving end,
/// whether it is mid-excursion or not, and the one honest gap for a
/// thread blocked elsewhere entirely. Idempotent to call more than
/// once on the same thread (a second delivery mid-excursion still just
/// redirects it again, costing nothing; after the thread has already
/// stopped running guest code at all, delivering this signal again is
/// a real, harmless no-op).
pub fn request_terminate(pthread: libc::pthread_t) {
    install();
    // Safety: delivering an ordinary signal to a specific thread via
    // its own, still-valid `pthread_t` - the standard, safe use of
    // `pthread_kill`, the same as `request_suspend`'s own.
    unsafe {
        libc::pthread_kill(pthread, TERMINATE_SIGNAL);
    }
}
