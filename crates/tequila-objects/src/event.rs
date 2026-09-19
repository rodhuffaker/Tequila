use std::any::Any;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::dispatcher::{Dispatcher, Poll, Waitable};
use crate::object::{KernelObject, ObjectType};

/// An event: a flag that is signaled or not. A manual-reset event stays
/// signaled until reset; an auto-reset one is consumed by the single wait it
/// releases.
pub struct Event {
    manual_reset: bool,
    signaled: AtomicBool,
    dispatcher: Arc<Dispatcher>,
}

impl Event {
    pub fn new(dispatcher: Arc<Dispatcher>, manual_reset: bool, initially_signaled: bool) -> Self {
        Self {
            manual_reset,
            signaled: AtomicBool::new(initially_signaled),
            dispatcher,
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
            .locked(|| self.signaled.store(true, Ordering::SeqCst));
    }

    pub fn reset(&self) {
        self.dispatcher
            .locked(|| self.signaled.store(false, Ordering::SeqCst));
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
