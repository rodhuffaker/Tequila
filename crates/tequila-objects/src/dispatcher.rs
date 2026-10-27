use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::thread::{self, Thread, ThreadId};
use std::time::{Duration, Instant};

/// A small set of threads to wake directly with `unpark()` instead of a
/// process-wide broadcast. Used by the objects whose waits dominate real
/// workloads (critical sections, mutexes, semaphores) so a release only
/// wakes threads actually waiting on *that* object, not every thread the
/// dispatcher currently has parked.
#[derive(Default)]
pub(crate) struct WaiterSet(Mutex<Vec<Thread>>);

impl WaiterSet {
    pub(crate) fn subscribe(&self, thread: Thread) {
        self.0.lock().expect("waiter set").push(thread);
    }

    pub(crate) fn unsubscribe(&self, thread: ThreadId) {
        self.0
            .lock()
            .expect("waiter set")
            .retain(|t| t.id() != thread);
    }

    /// Wakes and un-registers every currently subscribed thread.
    pub(crate) fn wake(&self) {
        for thread in std::mem::take(&mut *self.0.lock().expect("waiter set")) {
            thread.unpark();
        }
    }
}

/// Whether a waitable object would satisfy a wait right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Poll {
    NotSignaled,
    Signaled,
    /// A mutex whose owner ended without releasing it. A wait on it
    /// succeeds (and takes ownership) but says so.
    Abandoned,
}

/// An object a thread can wait on. Both methods are called with the
/// dispatcher lock held; state is stored in atomics that are only ever
/// changed under that lock, so a poll and the acquire that follows it see
/// one consistent state.
pub trait Waitable: Send + Sync {
    fn poll(&self, waiter: u32) -> Poll;
    /// Takes the object's signal for `waiter`: clears an auto-reset event,
    /// consumes a semaphore count, takes a mutex. Called only after `poll`
    /// returned something other than `NotSignaled`.
    fn acquire(&self, waiter: u32);
    /// Registers `thread` to be woken (via `unpark`) if this object's own
    /// state changes in a way that targets just its waiters, rather than
    /// every thread the dispatcher has parked. Default: not supported — a
    /// wait on this object instead relies on `Dispatcher::locked`'s
    /// process-wide wake, which every waiter is also registered for.
    fn subscribe(&self, _thread: Thread) {}
    /// Undoes a `subscribe`. Idempotent; safe to call even if never
    /// subscribed.
    fn unsubscribe(&self, _thread: ThreadId) {}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitOutcome {
    /// The object at this index satisfied the wait.
    Signaled(usize),
    /// Like `Signaled`, for an abandoned mutex.
    Abandoned(usize),
    Timeout,
    /// The process is ending: the caller must stop.
    Shutdown,
}

/// The kernel dispatcher: one lock and one condition variable behind every
/// wait. All waitable state is changed with [`Dispatcher::locked`], which
/// wakes every waiter afterwards; waiters re-examine what they wait for.
/// This is Windows' own model (a single dispatcher database), chosen because
/// it makes the hard cases (wait-for-all, mutex abandonment, shutdown)
/// correct by construction. Its cost is waking waiters that then go back to
/// sleep; fine for the number of threads a program has.
pub struct Dispatcher {
    lock: Mutex<()>,
    changed: Condvar,
    shutdown: AtomicBool,
    /// Every live mutex, so one whose owner exits can be marked abandoned.
    mutexes: Mutex<Vec<Weak<MutexCore>>>,
    /// Every thread currently parked in `wait`, regardless of what it is
    /// waiting on. `locked` wakes all of them (in addition to `changed`,
    /// kept for `sleep`/`wait_for_until`'s own blocking), so any caller that
    /// changes state through it keeps waking every waiter exactly as
    /// before. Objects whose own waits dominate real workloads (mutexes,
    /// semaphores) additionally support a narrower, targeted wake (see
    /// `WaiterSet`) that only reaches threads actually waiting on them.
    parked: Mutex<Vec<Thread>>,
}

impl Dispatcher {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            lock: Mutex::new(()),
            changed: Condvar::new(),
            shutdown: AtomicBool::new(false),
            mutexes: Mutex::new(Vec::new()),
            parked: Mutex::new(Vec::new()),
        })
    }

    /// Runs `change` with the dispatcher lock held, then wakes all waiters.
    pub fn locked<R>(&self, change: impl FnOnce() -> R) -> R {
        let guard = self.lock.lock().expect("dispatcher mutex");
        let result = change();
        drop(guard);
        self.changed.notify_all();
        self.wake_parked();
        result
    }

    /// Like [`Dispatcher::locked`], but without the broad, process-wide
    /// wake: the state change still happens under the dispatcher lock (so
    /// it stays atomic with any concurrent multi-object
    /// `wait`/`try_wait`'s own poll-then-subscribe sequence, exactly as
    /// `locked` provides), but nothing is woken here -- the caller does
    /// its own targeted wake afterward (e.g. a `WaiterSet` naming only the
    /// threads actually waiting on the one object that changed). This is
    /// the same shape [`KernelMutex::release`]'s "freed" case already
    /// uses directly against this struct's private `lock` field; exposed
    /// here so other waitable types in different modules (e.g. `Event`)
    /// can use it too, instead of waking every parked thread in the
    /// process for a change only a handful of them could possibly care
    /// about.
    pub(crate) fn locked_quiet<R>(&self, change: impl FnOnce() -> R) -> R {
        let guard = self.lock.lock().expect("dispatcher mutex");
        let result = change();
        drop(guard);
        result
    }

    /// Attempts to acquire one waitable while preserving the same lock order
    /// as `wait`, without waking unrelated parked threads on failure or
    /// success. This is used by non-blocking lock APIs whose state change is
    /// invisible to other waiters.
    pub fn try_wait(&self, object: &dyn Waitable, waiter: u32) -> bool {
        let _guard = self.lock.lock().expect("dispatcher mutex");
        if object.poll(waiter) == Poll::NotSignaled {
            false
        } else {
            object.acquire(waiter);
            true
        }
    }

    /// Unparks every thread `wait` currently has parked, regardless of what
    /// it is waiting on. The process-wide fallback wake every caller of
    /// `locked` gets; narrower callers (see `WaiterSet`) skip this.
    fn wake_parked(&self) {
        for thread in std::mem::take(&mut *self.parked.lock().expect("parked list")) {
            thread.unpark();
        }
    }

    /// Waits until `objects` satisfy the wait, `timeout` passes, or the
    /// process shuts down. With `all`, every object must be signaled at
    /// once and all are acquired together; otherwise the first signaled in
    /// list order is the one acquired. A `timeout` of `None` waits forever.
    pub fn wait(
        &self,
        objects: &[&dyn Waitable],
        all: bool,
        timeout: Option<Duration>,
        waiter: u32,
    ) -> WaitOutcome {
        let deadline = timeout.map(|t| Instant::now() + t);
        let me = thread::current();
        let mut guard = self.lock.lock().expect("dispatcher mutex");
        // `wake`/`wake_parked` each drain the whole subscriber list they
        // wake, so a thread that wakes, loses the race to acquire (another
        // woken waiter got there first), and loops back around must
        // register again before parking once more — `subscribed` only
        // tracks whether cleanup is needed at the end, not whether a
        // registration from an earlier loop iteration is still live.
        let mut subscribed = false;
        let outcome = loop {
            if self.shutdown.load(Ordering::SeqCst) {
                break WaitOutcome::Shutdown;
            }
            if all {
                if objects.iter().all(|o| o.poll(waiter) != Poll::NotSignaled) {
                    let mut abandoned = None;
                    for (i, o) in objects.iter().enumerate() {
                        if o.poll(waiter) == Poll::Abandoned && abandoned.is_none() {
                            abandoned = Some(i);
                        }
                        o.acquire(waiter);
                    }
                    break abandoned.map_or(WaitOutcome::Signaled(0), WaitOutcome::Abandoned);
                }
            } else {
                let mut hit = None;
                for (i, o) in objects.iter().enumerate() {
                    match o.poll(waiter) {
                        Poll::NotSignaled => {}
                        poll => {
                            o.acquire(waiter);
                            hit = Some(if poll == Poll::Abandoned {
                                WaitOutcome::Abandoned(i)
                            } else {
                                WaitOutcome::Signaled(i)
                            });
                            break;
                        }
                    }
                }
                if let Some(outcome) = hit {
                    break outcome;
                }
            }
            let remaining = match deadline {
                None => None,
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        break WaitOutcome::Timeout;
                    }
                    Some(deadline - now)
                }
            };
            for o in objects {
                o.subscribe(me.clone());
            }
            self.parked.lock().expect("parked list").push(me.clone());
            subscribed = true;
            drop(guard);
            match remaining {
                None => thread::park(),
                Some(remaining) => thread::park_timeout(remaining),
            }
            guard = self.lock.lock().expect("dispatcher mutex");
        };
        if subscribed {
            for o in objects {
                o.unsubscribe(me.id());
            }
            self.parked
                .lock()
                .expect("parked list")
                .retain(|t| t.id() != me.id());
        }
        outcome
    }

    /// Blocks for `duration`, or until shutdown. `false` means the process
    /// is ending.
    pub fn sleep(&self, duration: Duration) -> bool {
        let deadline = Instant::now() + duration;
        let mut guard = self.lock.lock().expect("dispatcher mutex");
        loop {
            if self.shutdown.load(Ordering::SeqCst) {
                return false;
            }
            let now = Instant::now();
            if now >= deadline {
                return true;
            }
            guard = self
                .changed
                .wait_timeout(guard, deadline - now)
                .expect("dispatcher mutex")
                .0;
        }
    }

    /// Blocks until `condition` holds (re-checked whenever anything
    /// changes). `false` means the process shut down first.
    pub fn wait_for(&self, condition: impl Fn() -> bool) -> bool {
        self.wait_for_until(condition, None) != WaitOutcome::Shutdown
    }

    /// Like [`Dispatcher::wait_for`], giving up at `deadline` (never, for
    /// `None`): `Signaled(0)` once `condition` holds, else `Timeout` or
    /// `Shutdown`. `condition` runs with the dispatcher lock held.
    pub fn wait_for_until(
        &self,
        condition: impl Fn() -> bool,
        deadline: Option<Instant>,
    ) -> WaitOutcome {
        let mut guard: MutexGuard<'_, ()> = self.lock.lock().expect("dispatcher mutex");
        loop {
            if self.shutdown.load(Ordering::SeqCst) {
                return WaitOutcome::Shutdown;
            }
            if condition() {
                return WaitOutcome::Signaled(0);
            }
            guard = match deadline {
                None => self.changed.wait(guard).expect("dispatcher mutex"),
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        return WaitOutcome::Timeout;
                    }
                    self.changed
                        .wait_timeout(guard, deadline - now)
                        .expect("dispatcher mutex")
                        .0
                }
            };
        }
    }

    /// The process is ending: every wait and sleep returns `Shutdown` /
    /// `false`, now and from here on.
    pub fn shutdown(&self) {
        let guard = self.lock.lock().expect("dispatcher mutex");
        self.shutdown.store(true, Ordering::SeqCst);
        drop(guard);
        self.changed.notify_all();
        self.wake_parked();
    }

    /// Undoes [`Dispatcher::shutdown`], for a process that is starting
    /// again.
    pub fn restart(&self) {
        self.locked(|| self.shutdown.store(false, Ordering::SeqCst));
    }

    pub fn is_shutdown(&self) -> bool {
        self.shutdown.load(Ordering::SeqCst)
    }

    /// Thread `tid` has ended: every mutex it still owned becomes abandoned.
    pub fn thread_exited(&self, tid: u32) {
        self.locked(|| {
            let mut mutexes = self.mutexes.lock().expect("mutex list");
            mutexes.retain(|weak| match weak.upgrade() {
                Some(core) => {
                    if core.owner.load(Ordering::SeqCst) == tid {
                        core.owner.store(0, Ordering::SeqCst);
                        core.count.store(0, Ordering::SeqCst);
                        core.abandoned.store(true, Ordering::SeqCst);
                    }
                    true
                }
                None => false,
            });
        });
    }
}

// ---- mutex ---------------------------------------------------------------

/// A mutex's state, shared with the dispatcher so it can be abandoned.
pub struct MutexCore {
    /// The owning thread's id, or 0.
    owner: AtomicU32,
    /// How many times the owner has acquired it.
    count: AtomicU32,
    abandoned: AtomicBool,
    waiters: WaiterSet,
}

#[derive(Debug, PartialEq, Eq)]
pub struct NotOwner;

/// A recursive mutex owned by a thread.
pub struct KernelMutex {
    core: Arc<MutexCore>,
    dispatcher: Arc<Dispatcher>,
}

impl KernelMutex {
    pub fn new(dispatcher: Arc<Dispatcher>, initial_owner: Option<u32>) -> Self {
        let core = Arc::new(MutexCore {
            owner: AtomicU32::new(initial_owner.unwrap_or(0)),
            count: AtomicU32::new(u32::from(initial_owner.is_some())),
            abandoned: AtomicBool::new(false),
            waiters: WaiterSet::default(),
        });
        dispatcher
            .mutexes
            .lock()
            .expect("mutex list")
            .push(Arc::downgrade(&core));
        Self { core, dispatcher }
    }

    /// The owning thread's id, if any.
    pub fn owner(&self) -> Option<u32> {
        match self.core.owner.load(Ordering::SeqCst) {
            0 => None,
            id => Some(id),
        }
    }

    pub fn recursion_count(&self) -> u32 {
        self.core.count.load(Ordering::SeqCst)
    }

    /// Releases one level of ownership. Only the owner may.
    ///
    /// Wakes only this mutex's own waiters (via its `WaiterSet`), not every
    /// thread the dispatcher has parked, and only when the release actually
    /// frees it: a still-owned recursive release (`EnterCriticalSection`
    /// nested within itself) changes nothing another thread could act on,
    /// so it does not wake anyone. This is the hot path `EnterCriticalSection`/
    /// `LeaveCriticalSection`/`ReleaseMutex`/`ReleaseSemaphore` go through;
    /// see `Dispatcher::locked`'s doc comment for why every other waitable
    /// keeps the broader, process-wide wake instead.
    pub fn release(&self, thread: u32) -> Result<(), NotOwner> {
        let guard = self.dispatcher.lock.lock().expect("dispatcher mutex");
        if self.core.owner.load(Ordering::SeqCst) != thread {
            return Err(NotOwner);
        }
        let left = self.core.count.fetch_sub(1, Ordering::SeqCst) - 1;
        let freed = left == 0;
        if freed {
            self.core.owner.store(0, Ordering::SeqCst);
        }
        drop(guard);
        if freed {
            self.core.waiters.wake();
        }
        Ok(())
    }

    /// Lock-free fast path for `EnterCriticalSection`/`LeaveCriticalSection`
    /// specifically -- not used by `TryEnterCriticalSection`, SRW locks, or
    /// any real kernel `Mutex` object's `WaitForSingleObject`/
    /// `ReleaseMutex`, which keep the slow, dispatcher-locked path
    /// unconditionally (see below for why the scope stays this narrow).
    ///
    /// Perf background: the dispatcher's single process-wide lock, taken by
    /// every `Enter`/`Leave` regardless of which `CRITICAL_SECTION`,
    /// serializes completely unrelated critical sections against each
    /// other. A live capture of a RootsMagic 12 maximize/relayout burst
    /// (its own allocator wraps very frequent operations in critical
    /// sections) showed `futex` at 78% of total syscall time, ~212,000
    /// calls in 16 seconds -- this pair is that bottleneck's fix.
    ///
    /// Why only part of this is fast-pathed: `Dispatcher::wait`'s
    /// poll-then-subscribe sequence for a blocked waiter relies on holding
    /// the dispatcher lock across both steps to avoid a lost wakeup (a
    /// releaser freeing and waking between the waiter's poll-check and its
    /// subscription would wake no one, since the waiter isn't registered
    /// yet). An *acquire* has no such race: a CAS either succeeds (an
    /// uncontested transition, nothing to coordinate with anyone) or fails
    /// (another thread holds it, falling through to the correctly-locked
    /// slow path untouched). A *recursive* release (one that doesn't reach
    /// zero) also has no such race: nothing another thread can observe
    /// changes. Only the release that actually frees the object (count
    /// reaches zero) keeps the lock -- that's the one case neither of
    /// these covers, deliberately.
    pub fn try_enter_fast(&self, thread: u32) -> bool {
        match self
            .core
            .owner
            .compare_exchange(0, thread, Ordering::Acquire, Ordering::Relaxed)
        {
            Ok(_) => {
                self.core.count.store(1, Ordering::Relaxed);
                self.core.abandoned.store(false, Ordering::Relaxed);
                true
            }
            Err(owner) if owner == thread => {
                self.core.count.fetch_add(1, Ordering::Relaxed);
                true
            }
            Err(_) => false,
        }
    }

    /// The release counterpart to [`KernelMutex::try_enter_fast`]: handles
    /// a recursive release (one that leaves the object still held) without
    /// the dispatcher lock. Returns `Ok(false)` when this release would
    /// actually free the object -- the caller falls back to
    /// [`KernelMutex::release`] (general-purpose: any waiter might still
    /// be blocked in the slow, dispatcher-locked `Dispatcher::wait`) or to
    /// [`KernelMutex::leave_freeing`] (only safe when every possible
    /// waiter on this exact object is known to use
    /// [`KernelMutex::enter_blocking`] instead -- see that method's doc
    /// comment).
    pub fn try_leave_fast_recursive(&self, thread: u32) -> Result<bool, NotOwner> {
        if self.core.owner.load(Ordering::Relaxed) != thread {
            return Err(NotOwner);
        }
        if self.core.count.load(Ordering::Relaxed) <= 1 {
            return Ok(false);
        }
        self.core.count.fetch_sub(1, Ordering::Relaxed);
        Ok(true)
    }

    /// Releases this object for good, waking its waiters, **without** the
    /// dispatcher's global lock -- safe only when every thread that might
    /// block on this exact object uses [`KernelMutex::enter_blocking`]
    /// (never the generic `Dispatcher::wait`/`try_wait`) to do so. Mixing
    /// this with the generic blocking path on the same object reintroduces
    /// the lost-wakeup race [`KernelMutex::try_enter_fast`]'s doc comment
    /// describes: the generic path's poll-then-subscribe sequence relies on
    /// a releaser holding the dispatcher lock across both of a waiter's
    /// steps, which this does not do. Currently used only by critical
    /// sections (`behaviors/critsec.rs`), whose every blocking entry point
    /// (`EnterCriticalSection`, and the reacquire step of
    /// `SleepConditionVariableCS`) goes through `enter_blocking`.
    pub fn leave_freeing(&self, thread: u32) -> Result<(), NotOwner> {
        if self.core.owner.load(Ordering::Acquire) != thread {
            return Err(NotOwner);
        }
        self.core.count.store(0, Ordering::Relaxed);
        self.core.owner.store(0, Ordering::Release);
        self.core.waiters.wake();
        Ok(())
    }

    /// A blocking enter entirely self-contained to this object -- never
    /// takes the dispatcher's global lock, so unrelated objects never
    /// serialize against this one (the actual fix for the contention
    /// `try_enter_fast`'s doc comment measures). Avoids the lost-wakeup
    /// race the global lock otherwise prevents by subscribing to this
    /// object's own waiter set *before* its own final re-check, rather
    /// than relying on a lock held across both steps: any release that
    /// completes before the re-check is directly visible to it, and any
    /// release from the point of subscription onward is guaranteed to find
    /// this thread already registered and wake it (an `unpark` that
    /// arrives before this thread actually calls `park` still returns
    /// immediately, per `std::thread`'s own park/unpark permit semantics,
    /// so there is no window where a wake can be issued and then missed).
    ///
    /// Still registers in the dispatcher's own shared `parked` list (its
    /// own small, dedicated lock -- not the big one) purely so
    /// `Dispatcher::shutdown`'s process-wide wake still reaches a blocked
    /// waiter here, and still checks `Dispatcher::is_shutdown` each time
    /// around its loop.
    ///
    /// Every thread that might block on this exact object must go through
    /// this method, not the generic `Dispatcher::wait`/`try_wait` (see
    /// [`KernelMutex::leave_freeing`]'s doc comment for why mixing the two
    /// protocols on the same object is unsafe). `TryEnterCriticalSection`
    /// is the one exception: it never blocks or parks, so it has no
    /// poll-then-subscribe sequence to race, and stays on the generic,
    /// lock-protected `Dispatcher::try_wait` unmodified.
    pub fn enter_blocking(&self, thread: u32) -> WaitOutcome {
        if self.try_enter_fast(thread) {
            return WaitOutcome::Signaled(0);
        }
        let me = thread::current();
        loop {
            if self.dispatcher.is_shutdown() {
                return WaitOutcome::Shutdown;
            }
            self.core.waiters.subscribe(me.clone());
            self.dispatcher
                .parked
                .lock()
                .expect("parked list")
                .push(me.clone());
            let unsubscribe = || {
                self.core.waiters.unsubscribe(me.id());
                self.dispatcher
                    .parked
                    .lock()
                    .expect("parked list")
                    .retain(|t| t.id() != me.id());
            };
            if self.try_enter_fast(thread) {
                unsubscribe();
                return WaitOutcome::Signaled(0);
            }
            if self.dispatcher.is_shutdown() {
                unsubscribe();
                return WaitOutcome::Shutdown;
            }
            thread::park();
            unsubscribe();
        }
    }
}

impl Waitable for KernelMutex {
    fn poll(&self, waiter: u32) -> Poll {
        match self.core.owner.load(Ordering::SeqCst) {
            0 if self.core.abandoned.load(Ordering::SeqCst) => Poll::Abandoned,
            0 => Poll::Signaled,
            owner if owner == waiter => Poll::Signaled,
            _ => Poll::NotSignaled,
        }
    }

    fn acquire(&self, waiter: u32) {
        if self.core.owner.load(Ordering::SeqCst) == 0 {
            self.core.owner.store(waiter, Ordering::SeqCst);
            self.core.count.store(1, Ordering::SeqCst);
            self.core.abandoned.store(false, Ordering::SeqCst);
        } else {
            self.core.count.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn subscribe(&self, thread: Thread) {
        self.core.waiters.subscribe(thread);
    }

    fn unsubscribe(&self, thread: ThreadId) {
        self.core.waiters.unsubscribe(thread);
    }
}

// ---- semaphore -----------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
pub struct TooManyPosts;

pub struct Semaphore {
    count: AtomicU64,
    maximum: u64,
    dispatcher: Arc<Dispatcher>,
    waiters: WaiterSet,
}

impl Semaphore {
    /// `None` if `initial` exceeds `maximum` or `maximum` is zero.
    pub fn new(dispatcher: Arc<Dispatcher>, initial: u32, maximum: u32) -> Option<Self> {
        (maximum > 0 && initial <= maximum).then(|| Self {
            count: AtomicU64::new(u64::from(initial)),
            maximum: u64::from(maximum),
            dispatcher,
            waiters: WaiterSet::default(),
        })
    }

    pub fn count(&self) -> u64 {
        self.count.load(Ordering::SeqCst)
    }

    /// Adds `n` to the count; returns the count before. Fails, changing
    /// nothing, if that would exceed the maximum.
    ///
    /// Wakes only this semaphore's own waiters, same reasoning as
    /// `KernelMutex::release`.
    pub fn release(&self, n: u32) -> Result<u64, TooManyPosts> {
        let guard = self.dispatcher.lock.lock().expect("dispatcher mutex");
        let before = self.count.load(Ordering::SeqCst);
        if before + u64::from(n) > self.maximum {
            return Err(TooManyPosts);
        }
        self.count.store(before + u64::from(n), Ordering::SeqCst);
        drop(guard);
        if n > 0 {
            self.waiters.wake();
        }
        Ok(before)
    }
}

impl Waitable for Semaphore {
    fn poll(&self, _waiter: u32) -> Poll {
        if self.count.load(Ordering::SeqCst) > 0 {
            Poll::Signaled
        } else {
            Poll::NotSignaled
        }
    }

    fn acquire(&self, _waiter: u32) {
        self.count.fetch_sub(1, Ordering::SeqCst);
    }

    fn subscribe(&self, thread: Thread) {
        self.waiters.subscribe(thread);
    }

    fn unsubscribe(&self, thread: ThreadId) {
        self.waiters.unsubscribe(thread);
    }
}

use std::any::Any;

use crate::object::{KernelObject, ObjectType};

impl KernelObject for KernelMutex {
    fn object_type(&self) -> ObjectType {
        ObjectType::Mutex
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_waitable(&self) -> Option<&dyn Waitable> {
        Some(self)
    }
}

impl KernelObject for Semaphore {
    fn object_type(&self) -> ObjectType {
        ObjectType::Semaphore
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_waitable(&self) -> Option<&dyn Waitable> {
        Some(self)
    }
}

#[cfg(test)]
mod tests;
