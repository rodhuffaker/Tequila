use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::handles::HandleAttributes;
use crate::object::{ObjectId, ObjectType};

/// Something the object layer did that is worth explaining afterwards.
/// Events are typed data; the runtime turns them into flight-recorder
/// events, parented to the guest call that caused them. `handle` values are
/// the guest-visible ones; `object` ids are the supervisor's and are shown
/// only in traces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KernelEvent {
    ObjectCreated {
        object: ObjectId,
        ty: ObjectType,
        name: Option<String>,
    },
    /// The last reference went away and the object was dropped.
    ObjectDestroyed {
        object: ObjectId,
        ty: ObjectType,
        name: Option<String>,
    },
    HandleInserted {
        handle: u64,
        object: ObjectId,
        ty: ObjectType,
        access: u32,
        attributes: HandleAttributes,
    },
    HandleDuplicated {
        from: u64,
        to: u64,
        object: ObjectId,
        ty: ObjectType,
        access: u32,
        closed_source: bool,
    },
    HandleClosed {
        handle: u64,
        object: ObjectId,
        ty: ObjectType,
        /// References to the object that remain after this close.
        remaining_references: usize,
    },
    /// A handle was used to reach its object.
    HandleUsed {
        handle: u64,
        object: ObjectId,
        ty: ObjectType,
        access: u32,
    },
    /// A handle value that does not name an open handle was presented.
    HandleInvalid {
        handle: u64,
        operation: &'static str,
    },
}

/// A bounded buffer of [`KernelEvent`]s, shared by the object manager and
/// the handle tables. The runtime drains it after each guest call. Each
/// event is remembered with the host thread that caused it, and a drain
/// returns only the calling thread's, so with several guest threads an
/// event is never attributed to another thread's call.
#[derive(Clone)]
pub struct KernelLog {
    events: Arc<Mutex<Vec<(std::thread::ThreadId, KernelEvent)>>>,
    enabled: Arc<AtomicBool>,
}

impl Default for KernelLog {
    fn default() -> Self {
        Self {
            events: Arc::default(),
            enabled: Arc::new(AtomicBool::new(true)),
        }
    }
}

/// Events beyond this many undrained are dropped, oldest first, so a
/// process that is never drained cannot grow the log without bound.
const MAX_UNDRAINED: usize = 10_000;

impl KernelLog {
    pub fn new() -> Self {
        Self::default()
    }

    /// Enables or disables event collection. Disabling also drops pending
    /// diagnostics, which are not needed when a run has no flight recorder.
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Release);
        if !enabled {
            self.events.lock().expect("kernel log mutex").clear();
        }
    }

    pub(crate) fn push(&self, event: KernelEvent) {
        if !self.enabled.load(Ordering::Acquire) {
            return;
        }
        let mut events = self.events.lock().expect("kernel log mutex");
        if !self.enabled.load(Ordering::Acquire) {
            return;
        }
        if events.len() >= MAX_UNDRAINED {
            events.remove(0);
        }
        events.push((std::thread::current().id(), event));
    }

    /// Takes the calling thread's events since its last drain, in order.
    pub fn drain(&self) -> Vec<KernelEvent> {
        if !self.enabled.load(Ordering::Acquire) {
            return Vec::new();
        }
        let me = std::thread::current().id();
        let mut events = self.events.lock().expect("kernel log mutex");
        let (mine, others): (Vec<_>, Vec<_>) = events.drain(..).partition(|(t, _)| *t == me);
        *events = others;
        mine.into_iter().map(|(_, e)| e).collect()
    }
}
