use std::any::Any;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use std::sync::Arc;

use crate::dispatcher::{Dispatcher, Poll, Waitable};
use crate::object::{KernelObject, ObjectType};

/// `STILL_ACTIVE`: the exit code reported for a thread or process that has
/// not ended.
pub const STILL_ACTIVE: u32 = 259;

/// The running process as an object a handle can refer to. It is signaled
/// when the process ends, so waiting on it from inside the process blocks
/// until then.
pub struct Process {
    id: u32,
    exited: AtomicBool,
    exit_code: AtomicU32,
    dispatcher: Arc<Dispatcher>,
}

impl Process {
    pub fn new(id: u32, dispatcher: Arc<Dispatcher>) -> Self {
        Self {
            id,
            exited: AtomicBool::new(false),
            exit_code: AtomicU32::new(STILL_ACTIVE),
            dispatcher,
        }
    }

    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn exit(&self, code: u32) {
        self.dispatcher.locked(|| {
            self.exit_code.store(code, Ordering::SeqCst);
            self.exited.store(true, Ordering::SeqCst);
        });
    }

    pub fn exit_code(&self) -> u32 {
        self.exit_code.load(Ordering::SeqCst)
    }
}

impl Waitable for Process {
    fn poll(&self, _waiter: u32) -> Poll {
        if self.exited.load(Ordering::SeqCst) {
            Poll::Signaled
        } else {
            Poll::NotSignaled
        }
    }

    fn acquire(&self, _waiter: u32) {}
}

impl KernelObject for Process {
    fn object_type(&self) -> ObjectType {
        ObjectType::Process
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_waitable(&self) -> Option<&dyn Waitable> {
        Some(self)
    }
}

/// A thread of the process. It is signaled when it ends; its exit code is
/// `STILL_ACTIVE` until then.
pub struct Thread {
    id: u32,
    exited: AtomicBool,
    exit_code: AtomicU32,
    priority: AtomicI32,
    /// How many times it has been suspended; a thread created suspended
    /// starts at one and does not run until resumed back to zero.
    suspend_count: AtomicU32,
    dispatcher: Arc<Dispatcher>,
}

impl Thread {
    pub fn new(id: u32, dispatcher: Arc<Dispatcher>) -> Self {
        Self::with_suspend_count(id, dispatcher, 0)
    }

    pub fn with_suspend_count(id: u32, dispatcher: Arc<Dispatcher>, suspend_count: u32) -> Self {
        Self {
            id,
            exited: AtomicBool::new(false),
            exit_code: AtomicU32::new(STILL_ACTIVE),
            priority: AtomicI32::new(0),
            suspend_count: AtomicU32::new(suspend_count),
            dispatcher,
        }
    }

    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn is_exited(&self) -> bool {
        self.exited.load(Ordering::SeqCst)
    }

    /// The exit code, or [`STILL_ACTIVE`] while it runs.
    pub fn exit_code(&self) -> u32 {
        self.exit_code.load(Ordering::SeqCst)
    }

    /// The Windows thread priority value. Tequila does not alter host
    /// scheduling, but retains the guest-visible value for GetThreadPriority.
    pub fn priority(&self) -> i32 {
        self.priority.load(Ordering::SeqCst)
    }

    pub fn set_priority(&self, priority: i32) {
        self.priority.store(priority, Ordering::SeqCst);
    }

    /// The thread has ended with `code`: it becomes signaled.
    pub fn exit(&self, code: u32) {
        self.dispatcher.locked(|| {
            self.exit_code.store(code, Ordering::SeqCst);
            self.exited.store(true, Ordering::SeqCst);
        });
    }

    /// Undoes one suspension; returns the count before. Zero means the
    /// thread was not suspended.
    pub fn resume(&self) -> u32 {
        self.dispatcher.locked(|| {
            let before = self.suspend_count.load(Ordering::SeqCst);
            if before > 0 {
                self.suspend_count.store(before - 1, Ordering::SeqCst);
            }
            before
        })
    }

    /// Blocks the calling (host) thread until this thread is not suspended.
    /// `false` if the process shut down first.
    pub fn wait_until_running(&self) -> bool {
        self.dispatcher
            .wait_for(|| self.suspend_count.load(Ordering::SeqCst) == 0)
    }
}

impl Waitable for Thread {
    fn poll(&self, _waiter: u32) -> Poll {
        if self.exited.load(Ordering::SeqCst) {
            Poll::Signaled
        } else {
            Poll::NotSignaled
        }
    }

    fn acquire(&self, _waiter: u32) {}
}

impl KernelObject for Thread {
    fn object_type(&self) -> ObjectType {
        ObjectType::Thread
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_waitable(&self) -> Option<&dyn Waitable> {
        Some(self)
    }
}
