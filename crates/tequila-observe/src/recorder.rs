use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
    trace_file: Option<Mutex<BufWriter<File>>>,
    trace_file_failed: AtomicBool,
}

impl FlightRecorder {
    pub fn new(capacity: usize) -> Self {
        assert!(capacity > 0, "flight recorder capacity must be positive");
        Self {
            inner: Arc::new(Inner {
                capacity,
                events: Mutex::new(VecDeque::with_capacity(capacity)),
                next_id: AtomicU64::new(0),
                trace_file: None,
                trace_file_failed: AtomicBool::new(false),
            }),
        }
    }

    /// Creates a bounded flight recorder that also writes every event to a
    /// JSONL file as it is recorded. The file is flushed when requested by
    /// the runner, so long-running traces do not lose events to ring eviction.
    pub fn with_trace_file(capacity: usize, file: File) -> Self {
        assert!(capacity > 0, "flight recorder capacity must be positive");
        Self {
            inner: Arc::new(Inner {
                capacity,
                events: Mutex::new(VecDeque::with_capacity(capacity)),
                next_id: AtomicU64::new(0),
                trace_file: Some(Mutex::new(BufWriter::new(file))),
                trace_file_failed: AtomicBool::new(false),
            }),
        }
    }

    /// Allocates the next process-local, monotonically increasing event ID.
    pub fn next_event_id(&self) -> EventId {
        EventId(self.inner.next_id.fetch_add(1, Ordering::Relaxed))
    }

    /// Records an event, evicting the oldest recorded event if at capacity.
    pub fn record(&self, event: Event) {
        if !self.inner.trace_file_failed.load(Ordering::Relaxed) {
            if let Some(writer) = &self.inner.trace_file {
                let mut writer = writer.lock().expect("trace file mutex poisoned");
                if let Err(error) = serde_json::to_writer(&mut *writer, &event)
                    .map_err(io::Error::other)
                    .and_then(|()| writer.write_all(b"\n"))
                {
                    self.inner.trace_file_failed.store(true, Ordering::Relaxed);
                    eprintln!("tequila: trace file write failed: {error}");
                }
            }
        }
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

    /// Flushes the live JSONL trace, if configured.
    pub fn flush_trace_file(&self) -> io::Result<()> {
        if let Some(writer) = &self.inner.trace_file {
            let result = writer.lock().expect("trace file mutex poisoned").flush()?;
            if self.inner.trace_file_failed.load(Ordering::Relaxed) {
                return Err(io::Error::other("an earlier trace file write failed"));
            }
            return Ok(result);
        }
        Ok(())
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
