use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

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
}

impl Dispatcher {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            lock: Mutex::new(()),
            changed: Condvar::new(),
            shutdown: AtomicBool::new(false),
            mutexes: Mutex::new(Vec::new()),
        })
    }

    /// Runs `change` with the dispatcher lock held, then wakes all waiters.
    pub fn locked<R>(&self, change: impl FnOnce() -> R) -> R {
        let guard = self.lock.lock().expect("dispatcher mutex");
        let result = change();
        drop(guard);
        self.changed.notify_all();
        result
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
        let mut guard = self.lock.lock().expect("dispatcher mutex");
        loop {
            if self.shutdown.load(Ordering::SeqCst) {
                return WaitOutcome::Shutdown;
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
                    return abandoned.map_or(WaitOutcome::Signaled(0), WaitOutcome::Abandoned);
                }
            } else {
                for (i, o) in objects.iter().enumerate() {
                    match o.poll(waiter) {
                        Poll::NotSignaled => {}
                        poll => {
                            o.acquire(waiter);
                            return if poll == Poll::Abandoned {
                                WaitOutcome::Abandoned(i)
                            } else {
                                WaitOutcome::Signaled(i)
                            };
                        }
                    }
                }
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
    pub fn release(&self, thread: u32) -> Result<(), NotOwner> {
        self.dispatcher.locked(|| {
            if self.core.owner.load(Ordering::SeqCst) != thread {
                return Err(NotOwner);
            }
            let left = self.core.count.fetch_sub(1, Ordering::SeqCst) - 1;
            if left == 0 {
                self.core.owner.store(0, Ordering::SeqCst);
            }
            Ok(())
        })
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
}

// ---- semaphore -----------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
pub struct TooManyPosts;

pub struct Semaphore {
    count: AtomicU64,
    maximum: u64,
    dispatcher: Arc<Dispatcher>,
}

impl Semaphore {
    /// `None` if `initial` exceeds `maximum` or `maximum` is zero.
    pub fn new(dispatcher: Arc<Dispatcher>, initial: u32, maximum: u32) -> Option<Self> {
        (maximum > 0 && initial <= maximum).then(|| Self {
            count: AtomicU64::new(u64::from(initial)),
            maximum: u64::from(maximum),
            dispatcher,
        })
    }

    pub fn count(&self) -> u64 {
        self.count.load(Ordering::SeqCst)
    }

    /// Adds `n` to the count; returns the count before. Fails, changing
    /// nothing, if that would exceed the maximum.
    pub fn release(&self, n: u32) -> Result<u64, TooManyPosts> {
        self.dispatcher.locked(|| {
            let before = self.count.load(Ordering::SeqCst);
            if before + u64::from(n) > self.maximum {
                return Err(TooManyPosts);
            }
            self.count.store(before + u64::from(n), Ordering::SeqCst);
            Ok(before)
        })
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
