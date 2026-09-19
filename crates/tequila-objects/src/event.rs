use std::any::Any;
use std::sync::{Condvar, Mutex};

use crate::object::{KernelObject, ObjectType};

/// An event: a flag that is signaled or not. A manual-reset event stays
/// signaled until reset; an auto-reset one is consumed by the wait it
/// releases (waiting arrives with threads).
pub struct Event {
    manual_reset: bool,
    signaled: Mutex<bool>,
    changed: Condvar,
}

impl Event {
    pub fn new(manual_reset: bool, initially_signaled: bool) -> Self {
        Self {
            manual_reset,
            signaled: Mutex::new(initially_signaled),
            changed: Condvar::new(),
        }
    }

    pub fn is_manual_reset(&self) -> bool {
        self.manual_reset
    }

    pub fn is_signaled(&self) -> bool {
        *self.signaled.lock().expect("event mutex")
    }

    pub fn set(&self) {
        *self.signaled.lock().expect("event mutex") = true;
        self.changed.notify_all();
    }

    pub fn reset(&self) {
        *self.signaled.lock().expect("event mutex") = false;
    }
}

impl KernelObject for Event {
    fn object_type(&self) -> ObjectType {
        ObjectType::Event
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
