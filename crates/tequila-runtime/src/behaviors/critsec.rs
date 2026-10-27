//! Critical sections (TQ69): `InitializeCriticalSection`, `EnterCriticalSection`,
//! `TryEnterCriticalSection`, `LeaveCriticalSection`, `DeleteCriticalSection`.
//!
//! A critical section is Windows' unnamed, process-local, recursive lock: it
//! has no `HANDLE` and is identified only by the guest address of the
//! `CRITICAL_SECTION` structure the guest itself allocated (typically a
//! global or a heap block). Tequila does not reproduce that structure's own
//! layout (`DebugInfo`/`LockCount`/`RecursionCount`/`OwningThread`/
//! `LockSemaphore`/`SpinCount`) since no ordinary program reads those
//! fields; the address is only ever used as a key into
//! `ProcessState::critical_sections`.
//!
//! The lock itself reuses `tequila_objects::KernelMutex`, the same recursive,
//! thread-owned lock a kernel `Mutex` object uses (`behaviors/sync.rs`):
//! owned by one thread at a time, a recursion count, released at zero. A
//! blocking `EnterCriticalSection` goes through the dispatcher the same way
//! any other wait does, so it is woken like every other wait when the
//! process shuts down. See `docs/BEHAVIOR_LEDGER.md` for the one
//! simplification reusing `KernelMutex` brings with it: a thread that exits
//! while still holding a critical section releases it (as an abandoned
//! kernel mutex would) rather than leaving every other waiter deadlocked
//! forever, which is what real Windows does for this specific misuse.

use std::sync::Arc;

use tequila_host::Host;
use tequila_objects::{KernelMutex, WaitOutcome, Waitable};

use super::state::ProcessState;
use crate::evidence::Evidence;
use crate::guest_thread;
use crate::registry::Registry;

pub const CRITSEC_INIT: &str = "CRITSEC.INIT";
pub const CRITSEC_ENTER: &str = "CRITSEC.ENTER";
pub const CRITSEC_TRY_ENTER: &str = "CRITSEC.TRY_ENTER";
pub const CRITSEC_LEAVE: &str = "CRITSEC.LEAVE";
pub const CRITSEC_DELETE: &str = "CRITSEC.DELETE";

const DLLS: &[&str] = &["kernel32.dll", "kernelbase.dll"];

/// The critical section at `address`, creating it the first time any
/// function here names it. Windows only ever expects `Initialize` to be the
/// first call, but nothing observable distinguishes that from creating it
/// lazily, and every other function here assumes the guest already
/// initialized it (as Windows does; using one that was never initialized is
/// undefined there too).
fn get_or_create<H: Host>(s: &ProcessState<'_, H>, address: u64) -> Arc<KernelMutex> {
    if let Some(section) = s
        .critical_sections
        .read()
        .expect("critical sections mutex")
        .get(&address)
        .cloned()
    {
        return section;
    }
    s.critical_sections
        .write()
        .expect("critical sections mutex")
        .entry(address)
        .or_insert_with(|| Arc::new(KernelMutex::new(s.dispatcher.clone(), None)))
        .clone()
}

pub(super) fn get_or_create_srw<H: Host>(
    s: &ProcessState<'_, H>,
    address: u64,
) -> Arc<KernelMutex> {
    if let Some(lock) = s
        .srw_locks
        .read()
        .expect("SRW locks mutex")
        .get(&address)
        .cloned()
    {
        return lock;
    }
    s.srw_locks
        .write()
        .expect("SRW locks mutex")
        .entry(address)
        .or_insert_with(|| Arc::new(KernelMutex::new(s.dispatcher.clone(), None)))
        .clone()
}

// `release_for_condition`/`reacquire_after_condition` back
// `SleepConditionVariableCS`'s temporary release-and-reacquire of its
// associated critical section. Both go through the same fast/self-contained
// protocol as `EnterCriticalSection`/`LeaveCriticalSection` (see
// `KernelMutex::enter_blocking`'s doc comment for why every blocking path on
// a `critical_sections` object must agree on one protocol).
pub(super) fn release_for_condition<H: Host>(
    state: &ProcessState<'_, H>,
    address: u64,
    thread: u32,
) -> bool {
    let section = state
        .critical_sections
        .read()
        .expect("critical sections mutex")
        .get(&address)
        .cloned();
    let Some(section) = section else {
        return false;
    };
    match section.try_leave_fast_recursive(thread) {
        Ok(true) => true,
        Ok(false) => section.leave_freeing(thread).is_ok(),
        Err(_) => false,
    }
}

pub(super) fn reacquire_after_condition<H: Host>(
    state: &ProcessState<'_, H>,
    address: u64,
    thread: u32,
) -> WaitOutcome {
    get_or_create(state, address).enter_blocking(thread)
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    // void InitializeCriticalSection(LPCRITICAL_SECTION lpCriticalSection)
    let s = state.clone();
    registry.register(
        CRITSEC_INIT,
        Evidence::Documented,
        DLLS,
        "InitializeCriticalSection",
        1,
        move |call| {
            get_or_create(&s, call.u64(0));
        },
    );
    for (name, arity, returns_bool) in [
        ("InitializeCriticalSectionEx", 3, true),
        ("InitializeCriticalSectionAndSpinCount", 2, true),
    ] {
        let s = state.clone();
        registry.register(
            CRITSEC_INIT,
            Evidence::Documented,
            DLLS,
            name,
            arity,
            move |call| {
                get_or_create(&s, call.u64(0));
                if returns_bool {
                    call.set_return_u64(1);
                }
            },
        );
    }

    // void EnterCriticalSection(LPCRITICAL_SECTION lpCriticalSection):
    // documented to never fail on modern Windows, blocking until the calling
    // thread owns it (immediately, recursively, if it already does).
    let s = state.clone();
    registry.register(
        CRITSEC_ENTER,
        Evidence::Documented,
        DLLS,
        "EnterCriticalSection",
        1,
        move |call| {
            let section = get_or_create(&s, call.u64(0));
            let tid = guest_thread::current_id();
            // Entirely self-contained to this object -- see
            // `KernelMutex::enter_blocking`'s doc comment. Every blocking
            // entry point for a `critical_sections` object must go through
            // this, not the generic `Dispatcher::wait`, or the two
            // protocols can race (same doc comment explains why).
            if section.enter_blocking(tid) == WaitOutcome::Shutdown {
                call.request_exit(u64::from(s.exiting().unwrap_or(0)));
            }
        },
    );

    // BOOL TryEnterCriticalSection(LPCRITICAL_SECTION lpCriticalSection):
    // the non-blocking form, nonzero (and owning it) if unowned or already
    // owned by the calling thread, zero (unchanged) if another thread owns
    // it.
    let s = state.clone();
    registry.register(
        CRITSEC_TRY_ENTER,
        Evidence::Documented,
        DLLS,
        "TryEnterCriticalSection",
        1,
        move |call| {
            let section = get_or_create(&s, call.u64(0));
            let tid = guest_thread::current_id();
            let waitable: &dyn Waitable = &*section;
            let acquired = s.dispatcher.try_wait(waitable, tid);
            call.set_return_u64(u64::from(acquired));
        },
    );

    // void LeaveCriticalSection(LPCRITICAL_SECTION lpCriticalSection):
    // releases one level of ownership; only actually unlocks at zero.
    let s = state.clone();
    registry.register(
        CRITSEC_LEAVE,
        Evidence::Documented,
        DLLS,
        "LeaveCriticalSection",
        1,
        move |call| {
            let section = s
                .critical_sections
                .read()
                .expect("critical sections mutex")
                .get(&call.u64(0))
                .cloned();
            if let Some(section) = section {
                let tid = guest_thread::current_id();
                // A recursive leave (still held afterward) needs no lock at
                // all; a leave that actually frees the object uses
                // `leave_freeing`, safe here specifically because
                // `EnterCriticalSection` (this object's only other blocking
                // entry point, alongside the condition-variable reacquire
                // in this same file) goes through the matching
                // `enter_blocking` protocol -- see that method's doc
                // comment.
                if section.try_leave_fast_recursive(tid) != Ok(true) {
                    let _ = section.leave_freeing(tid);
                }
            }
        },
    );

    // void DeleteCriticalSection(LPCRITICAL_SECTION lpCriticalSection)
    let s = state.clone();
    registry.register(
        CRITSEC_DELETE,
        Evidence::Documented,
        DLLS,
        "DeleteCriticalSection",
        1,
        move |call| {
            s.critical_sections
                .write()
                .expect("critical sections mutex")
                .remove(&call.u64(0));
        },
    );

    // SRW locks are modeled as process-local locks keyed by the guest's
    // opaque lock address. Exclusive and shared modes serialize together;
    // this preserves exclusion while keeping the implementation compact.
    for (name, mode) in [
        ("AcquireSRWLockExclusive", "acquire"),
        ("AcquireSRWLockShared", "acquire"),
        ("ReleaseSRWLockExclusive", "release"),
        ("ReleaseSRWLockShared", "release"),
    ] {
        let s = state.clone();
        registry.register(
            "SYNC.SRWLOCK",
            Evidence::Documented,
            DLLS,
            name,
            1,
            move |call| {
                let lock = get_or_create_srw(&s, call.u64(0));
                let tid = guest_thread::current_id();
                match mode {
                    // Same fast/self-contained protocol as critical
                    // sections (`KernelMutex::try_enter_fast`/
                    // `enter_blocking`'s doc comments explain why this is
                    // safe without the dispatcher's global lock) -- a live
                    // capture found this specific call the single hottest
                    // site of that lock's contention in the whole process
                    // (~39% of all dispatcher-lock acquisitions during a
                    // RootsMagic 12 maximize burst), well above critical
                    // sections themselves.
                    "acquire" => {
                        if lock.enter_blocking(tid) == WaitOutcome::Shutdown {
                            call.request_exit(u64::from(s.exiting().unwrap_or(0)));
                        }
                    }
                    _ => {
                        if lock.try_leave_fast_recursive(tid) != Ok(true) {
                            let _ = lock.leave_freeing(tid);
                        }
                    }
                }
            },
        );
    }
    for name in ["TryAcquireSRWLockExclusive", "TryAcquireSRWLockShared"] {
        let s = state.clone();
        registry.register(
            "SYNC.SRWLOCK.TRY",
            Evidence::Documented,
            DLLS,
            name,
            1,
            move |call| {
                let lock = get_or_create_srw(&s, call.u64(0));
                let tid = guest_thread::current_id();
                call.set_return_u64(u64::from(lock.try_enter_fast(tid)));
            },
        );
    }
    let s = state.clone();
    registry.register(
        "SYNC.SRWLOCK.INIT",
        Evidence::Documented,
        DLLS,
        "InitializeSRWLock",
        1,
        move |call| {
            get_or_create_srw(&s, call.u64(0));
        },
    );
}
