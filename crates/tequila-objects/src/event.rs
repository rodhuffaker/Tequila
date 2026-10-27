use std::any::Any;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{Thread, ThreadId};

use crate::dispatcher::{Dispatcher, Poll, Waitable, WaiterSet};
use crate::object::{KernelObject, ObjectType};

/// An event: a flag that is signaled or not. A manual-reset event stays
/// signaled until reset; an auto-reset one is consumed by the single wait it
/// releases.
pub struct Event {
    manual_reset: bool,
    signaled: AtomicBool,
    dispatcher: Arc<Dispatcher>,
    /// Threads specifically waiting on this event, for `set`'s targeted
    /// wake (see `Dispatcher::locked_quiet`'s doc comment) -- `SetEvent` is
    /// one of the most frequently called Windows synchronization APIs in a
    /// real multi-threaded worker-pool pattern, and the dispatcher's
    /// generic process-wide wake used to unpark *every* parked thread in
    /// the whole process on every single call, regardless of what they
    /// were each actually waiting on: a thundering herd where one signal
    /// wakes, say, 20 threads, each of which re-takes the dispatcher lock
    /// just to find its own condition still unmet and park again. The
    /// state change itself still happens under the dispatcher lock
    /// (`locked_quiet`), preserving full correctness for a concurrent
    /// `WaitForMultipleObjects`-style wait that mixes this event with
    /// other object types -- only the *wake* is narrowed.
    waiters: WaiterSet,
}

impl Event {
    pub fn new(dispatcher: Arc<Dispatcher>, manual_reset: bool, initially_signaled: bool) -> Self {
        Self {
            manual_reset,
            signaled: AtomicBool::new(initially_signaled),
            dispatcher,
            waiters: WaiterSet::default(),
        }
    }

    pub fn is_manual_reset(&self) -> bool {
        self.manual_reset
    }

    pub fn is_signaled(&self) -> bool {
        self.signaled.load(Ordering::SeqCst)
    }

    pub fn set(&self) {
        self.dispatcher
            .locked_quiet(|| self.signaled.store(true, Ordering::SeqCst));
        self.waiters.wake();
    }

    pub fn reset(&self) {
        // Nothing can be waiting *for* a reset (going signaled -> not), so
        // this never needs to wake anyone, unlike `set`.
        self.dispatcher
            .locked_quiet(|| self.signaled.store(false, Ordering::SeqCst));
    }
}

impl Waitable for Event {
    fn poll(&self, _waiter: u32) -> Poll {
        if self.signaled.load(Ordering::SeqCst) {
            Poll::Signaled
        } else {
            Poll::NotSignaled
        }
    }

    fn acquire(&self, _waiter: u32) {
        if !self.manual_reset {
            self.signaled.store(false, Ordering::SeqCst);
        }
    }

    fn subscribe(&self, thread: Thread) {
        self.waiters.subscribe(thread);
    }

    fn unsubscribe(&self, thread: ThreadId) {
        self.waiters.unsubscribe(thread);
    }
}

impl KernelObject for Event {
    fn object_type(&self) -> ObjectType {
        ObjectType::Event
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_waitable(&self) -> Option<&dyn Waitable> {
        Some(self)
    }
}
