use std::collections::VecDeque;
use std::io::{self, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::event::{Event, EventId};

/// Always-on, bounded in-memory recorder for structured [`Event`]s.
///
/// Oldest events are evicted once `capacity` is exceeded, so steady-state
/// memory use is bounded regardless of run length. On crash, anomaly, or
/// explicit diagnostic request, callers freeze the current contents with
/// [`FlightRecorder::freeze_to_writer`].
///
/// Cloning is cheap and yields another handle to the *same* recorder, so a
/// thread that outlives the call that started it can keep recording.
#[derive(Clone)]
pub struct FlightRecorder {
    inner: Arc<Inner>,
}

struct Inner {
    capacity: usize,
    events: Mutex<VecDeque<Event>>,
    next_id: AtomicU64,
}

impl FlightRecorder {
    pub fn new(capacity: usize) -> Self {
        assert!(capacity > 0, "flight recorder capacity must be positive");
        Self {
            inner: Arc::new(Inner {
                capacity,
                events: Mutex::new(VecDeque::with_capacity(capacity)),
                next_id: AtomicU64::new(0),
            }),
        }
    }

    /// Allocates the next process-local, monotonically increasing event ID.
    pub fn next_event_id(&self) -> EventId {
        EventId(self.inner.next_id.fetch_add(1, Ordering::Relaxed))
    }

    /// Records an event, evicting the oldest recorded event if at capacity.
    pub fn record(&self, event: Event) {
        let mut events = self
            .inner
            .events
            .lock()
            .expect("flight recorder mutex poisoned");
        if events.len() == self.inner.capacity {
            events.pop_front();
        }
        events.push_back(event);
    }

    /// Returns the currently recorded event matching `id`, if it has not
    /// yet been evicted.
    pub fn explain(&self, id: EventId) -> Option<Event> {
        let events = self
            .inner
            .events
            .lock()
            .expect("flight recorder mutex poisoned");
        events.iter().find(|event| event.event_id == id).cloned()
    }

    /// Returns every currently recorded event, oldest first.
    pub fn snapshot(&self) -> Vec<Event> {
        let events = self
            .inner
            .events
            .lock()
            .expect("flight recorder mutex poisoned");
        events.iter().cloned().collect()
    }

    /// Freezes the current contents and persists them as newline-delimited
    /// JSON, one event per line, oldest first.
    pub fn freeze_to_writer<W: Write>(&self, mut writer: W) -> io::Result<()> {
        for event in self.snapshot() {
            serde_json::to_writer(&mut writer, &event)?;
            writer.write_all(b"\n")?;
        }
        Ok(())
    }
}
