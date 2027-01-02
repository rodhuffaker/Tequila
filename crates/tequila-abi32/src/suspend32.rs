//! Real, preemptive per-thread suspend/resume for a host thread that
//! may be anywhere - including mid `call32`/`call32_with_fs32`
//! excursion, even mid-instruction from the guest's own point of
//! view.
//!
//! **Why not just `SIGSTOP`/`SIGCONT`:** they look like the obvious
//! tool (`pthread_kill` already delivers a signal to exactly one
//! thread, never the whole process) but Linux's stop/continue signals
//! are special-cased at the kernel level: delivering `SIGSTOP` to *any*
//! thread of a multithreaded process puts the *entire thread group*
//! into a group-stop, not just the targeted thread - there is no way
//! to make them thread-only. `tequila-loader32`'s first version of
//! `SuspendThread` used exactly this, and its own first test proved
//! the bug immediately: suspending a worker thread stopped the whole
//! test process, including the thread that was about to call
//! `ResumeThread` - guaranteed deadlock, not a rare race.
//!
//! **The real mechanism, instead:** an ordinary, catchable signal
//! ([`SUSPEND_SIGNAL`]) whose handler blocks the *interrupted thread
//! itself* on a private semaphore until a matching post - the standard
//! userspace technique for real per-thread suspend on POSIX, also used
//! (in spirit) by several VMs' older stop-the-world implementations.
//! `sem_wait`/`sem_post` are the two operations POSIX actually
//! documents as async-signal-safe for exactly this reason; `Mutex`/
//! `Condvar` are not, which is why this module uses a raw
//! [`libc::sem_t`] rather than `std::sync::Condvar` the way most of
//! this crate's own thread-facing code otherwise would.
//!
//! **The `FS` hazard, again:** the handler that calls `sem_wait` is
//! ordinary compiled Rust, and reaching it at all can mean the
//! interrupted thread was mid-excursion with `FS` pointing at a guest
//! TEB - the exact hazard `fault32.rs`'s own module doc describes at
//! length, now faced by an *asynchronous* suspend instead of an
//! asynchronous fault. [`tequila_suspend_entry`] (`asm.rs`) is the
//! real signal entry point, reusing the identical `R13`-based
//! `FsExcursionState` check and `FS_BASE` fixup `tequila_fault32_
//! entry` already uses, for the same reason - see that function's own
//! comment in `asm.rs` for why no explicit restore is needed on the
//! way back out, unlike the fault handler, which never returns to the
//! interrupted context at all.
//!
//! **Why one semaphore, not a counter:** each real signal delivery
//! blocks in exactly one more `sem_wait`; each [`SuspendToken::resume`]
//! wakes exactly one. A second `SuspendThread` while the first is
//! still outstanding either nests (if the signal is re-enterable) or,
//! more commonly, stays pending until the first is resolved (plain
//! signals are blocked within their own handler by default) - either
//! way, it still takes two matching resumes before the thread actually
//! continues, which is real Windows's own suspend-count contract,
//! achieved here for free from ordinary POSIX signal-masking semantics
//! rather than anything this module tracks itself. Suspend-count
//! *bookkeeping* (the integer `SuspendThread`/`ResumeThread` report
//! back) is `tequila-loader32`'s own job, not this module's.
//!
//! **Why this also replaces `CREATE_SUSPENDED`'s own pre-start gate:**
//! a brand-new thread has nothing running yet for a signal to
//! interrupt, but the exact same [`SuspendToken::wait`] - an ordinary,
//! synchronous, non-signal blocking call, safe long before the thread
//! has touched `FS` or anything guest-related at all - serves just as
//! well there, letting `tequila-loader32` use one single mechanism for
//! both cases instead of two.

use std::cell::RefCell;
use std::ffi::c_int;
use std::sync::{Arc, Once};

/// The signal this crate claims for real per-thread suspend, the
/// moment any thread first calls [`register_current_thread`] - like
/// `fault32.rs`'s own claim on `SIGSEGV`/`SIGBUS`/`SIGFPE`/`SIGILL`/
/// `SIGTRAP`, an ordinary Windows-compatibility-layer choice to own a
/// signal outright rather than try to share it, documented here so an
/// embedder knows not to also repurpose it once any guest thread
/// exists.
const SUSPEND_SIGNAL: c_int = libc::SIGUSR1;

/// A `Send`+`Sync` wrapper around one raw POSIX semaphore - the only
/// synchronization primitive this module uses from inside the signal
/// handler itself, since `sem_wait`/`sem_post` (unlike `Mutex`/
/// `Condvar`) are async-signal-safe by POSIX's own definition.
struct RawSem(std::cell::UnsafeCell<libc::sem_t>);

// Safety: every access goes through `sem_wait`/`sem_post`/`sem_destroy`,
// each of which is safe to call from any thread on a `sem_t` shared
// this way - that is the entire point of a POSIX unnamed semaphore.
unsafe impl Send for RawSem {}
unsafe impl Sync for RawSem {}

impl RawSem {
    fn new() -> Self {
        let mut sem = std::mem::MaybeUninit::<libc::sem_t>::uninit();
        // Safety: `sem_init` on a just-allocated, otherwise
        // uninitialized `sem_t`, shared only within this process
        // (`pshared = 0`), starting at count `0` - exactly the state
        // [`SuspendToken::wait`]'s first caller needs.
        unsafe {
            libc::sem_init(sem.as_mut_ptr(), 0, 0);
            RawSem(std::cell::UnsafeCell::new(sem.assume_init()))
        }
    }

    /// Blocks until a matching [`RawSem::post`] - safe to call either
    /// as an ordinary synchronous wait (before any signal is in play
    /// at all) or from inside [`tequila_suspend_dispatch`] itself,
    /// where `EINTR` is retried rather than treated as a real wakeup,
    /// since nothing about this module's own signal delivery should
    /// ever surface as a spurious return here.
    fn wait(&self) {
        loop {
            // Safety: `self.0` is a live, initialized `sem_t` for as
            // long as this `RawSem` exists.
            let rc = unsafe { libc::sem_wait(self.0.get()) };
            if rc == 0 {
                return;
            }
            // Safety: reading `errno` right after a failing libc call,
            // the ordinary contract.
            if unsafe { *libc::__errno_location() } != libc::EINTR {
                return;
            }
        }
    }

    fn post(&self) {
        // Safety: as `wait` above.
        unsafe {
            libc::sem_post(self.0.get());
        }
    }
}

impl Drop for RawSem {
    fn drop(&mut self) {
        // Safety: no other reference to this semaphore can still be
        // live - `RawSem` is only ever reached through the `Arc`
        // [`SuspendToken`]/this module's own thread-local share, both
        // gone by the time `Drop` runs.
        unsafe {
            libc::sem_destroy(self.0.get());
        }
    }
}

thread_local! {
    /// This thread's own registered semaphore, if any - set once by
    /// [`register_current_thread`], read by [`tequila_suspend_dispatch`]
    /// when *this exact thread* is the one the suspend signal
    /// interrupted. A `thread_local`, not a process-wide table keyed
    /// by tid, because the only code that ever needs to find "my own"
    /// semaphore is code already running on that same thread - the
    /// signal handler runs on the interrupted thread itself, not a
    /// separate one - and a `thread_local` needs no lock at all,
    /// async-signal-safety included, unlike a `Mutex`-guarded map
    /// would.
    static MY_SEM: RefCell<Option<Arc<RawSem>>> = const { RefCell::new(None) };
}

/// A handle a *different* thread uses to suspend/resume the thread
/// that created it, via [`request_suspend`] (which needs that
/// thread's own `libc::pthread_t`, not part of this token - callers
/// already have it from `std::thread::JoinHandle::as_pthread_t`) and
/// [`SuspendToken::resume`]. `Clone` just clones the underlying `Arc`,
/// so every clone shares the same real semaphore - the thread that
/// created it can freely keep one clone for its own
/// [`SuspendToken::wait`] (its `CREATE_SUSPENDED` pre-start gate)
/// while handing another to whoever will later suspend/resume it.
#[derive(Clone)]
pub struct SuspendToken {
    sem: Arc<RawSem>,
}

impl SuspendToken {
    /// Blocks the calling thread - ordinary and synchronous, no signal
    /// involved - until a matching [`SuspendToken::resume`]. Meant for
    /// a thread's own pre-start `CREATE_SUSPENDED` gate: safe to call
    /// before that thread has touched `FS` or anything guest-related
    /// at all, since nothing here depends on either.
    pub fn wait(&self) {
        self.sem.wait();
    }

    /// Wakes exactly one blocked wait on this token - whichever is
    /// currently outstanding, [`SuspendToken::wait`]'s own synchronous
    /// block or one real, signal-delivered invocation of
    /// [`tequila_suspend_dispatch`] - matching this module's own doc
    /// for why a plain semaphore already gives the right suspend-count
    /// semantics with no counter of its own.
    pub fn resume(&self) {
        self.sem.post();
    }
}

/// Registers the *calling* thread as suspendable: from this point on,
/// [`request_suspend`] with this thread's own `pthread_t` preemptively
/// blocks it - anywhere, including mid-guest-excursion - until matched
/// by a [`SuspendToken::resume`] on the handle this returns. Must be
/// called once, by the thread itself, before anything else ever tries
/// to suspend it - a suspend signal delivered before this runs finds
/// nothing in [`MY_SEM`] and is silently a no-op (documented, not
/// hidden: `tequila-loader32`'s own `CreateThread` already serializes
/// with this exact call before it ever hands the new thread's handle
/// back to its own caller, closing that race in practice).
pub fn register_current_thread() -> SuspendToken {
    install();
    crate::fault32::ensure_alt_stack();
    let sem = Arc::new(RawSem::new());
    MY_SEM.with(|slot| *slot.borrow_mut() = Some(Arc::clone(&sem)));
    SuspendToken { sem }
}

/// Delivers the real suspend signal to `pthread`, a value from
/// `std::thread::JoinHandle::as_pthread_t()` on a thread that has
/// already called [`register_current_thread`] - `pthread_kill`
/// targets that one thread and no other, the ordinary behavior every
/// signal *except* the stop/continue family already has (see this
/// module's own doc for why those specifically are the exception).
pub fn request_suspend(pthread: libc::pthread_t) {
    // Safety: delivering an ordinary signal to a specific thread via
    // its own, still-valid `pthread_t` - the standard, safe use of
    // `pthread_kill`.
    unsafe {
        libc::pthread_kill(pthread, SUSPEND_SIGNAL);
    }
}

extern "C" {
    /// The real signal entry point (hand-written, in `asm.rs`) - see
    /// this module's own doc, and that function's own comment, for why
    /// it exists and what it guarantees before tail-jumping into
    /// [`tequila_suspend_dispatch`].
    fn tequila_suspend_entry(sig: c_int, info: *mut libc::siginfo_t, ctx: *mut libc::c_void);
}

/// The real suspend logic: block on this thread's own registered
/// semaphore, if it has one, then return normally. Safe to run as
/// ordinary compiled Rust only because [`tequila_suspend_entry`]
/// already guaranteed `FS` is this thread's own real value before this
/// ever runs - see this module's doc. `#[no_mangle]` so that entry
/// trampoline can reach it by a plain, unmangled symbol with a tail
/// `jmp`, not a `call` - no return address is pushed, so this
/// function's own eventual `ret` still reaches the *kernel's*
/// restorer, exactly as if the kernel had called it directly.
#[no_mangle]
extern "C" fn tequila_suspend_dispatch(
    _sig: c_int,
    _info: *mut libc::siginfo_t,
    _ctx: *mut libc::c_void,
) {
    let sem = MY_SEM.with(|slot| slot.borrow().clone());
    if let Some(sem) = sem {
        sem.wait();
    }
}

static INSTALL: Once = Once::new();

fn install() {
    INSTALL.call_once(|| {
        // Safety: installing this crate's own signal handler, once,
        // for this process - the same pattern `fault32.rs`'s own
        // `install` already uses, for the signals it claims instead.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = tequila_suspend_entry as *const () as usize;
            action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
            libc::sigemptyset(&mut action.sa_mask);
            libc::sigaction(SUSPEND_SIGNAL, &action, std::ptr::null_mut());
        }
    });
}
