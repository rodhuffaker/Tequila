use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Identifies a single recorded [`Event`] within a process's flight recorder.
///
/// IDs are process-local and monotonically increasing; they are not
/// globally unique and are not stable across process restarts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct EventId(pub u64);

/// A single structured observation of a significant Tequila operation.
///
/// Field set matches the minimum event information required by
/// docs/BEHAVIOR_MODEL.md. Internal telemetry is this structured data;
/// human-readable logs are renderings of it, never the source of truth.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    pub event_id: EventId,
    pub parent_event_id: Option<EventId>,
    /// Nanoseconds since the Unix epoch.
    pub timestamp: u128,
    pub process: u32,
    pub thread: u64,
    pub module: String,
    pub caller: Option<String>,
    /// Semantic behavior identifier, e.g. "FILE.OPEN".
    pub behavior: String,
    pub arguments: serde_json::Value,
    pub result: serde_json::Value,
    /// Windows-facing status such as GetLastError, NTSTATUS, or HRESULT.
    pub status: Option<String>,
    pub state_before: Option<serde_json::Value>,
    pub state_after: Option<serde_json::Value>,
    pub host_operation: Option<String>,
    pub duration: Option<Duration>,
}

impl Event {
    pub fn timestamp_now() -> u128 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is before the Unix epoch")
            .as_nanos()
    }
}

/// Constructs an [`Event`] with the required fields set and every optional
/// field defaulted, so call sites only mention what they actually know.
pub struct EventBuilder {
    event: Event,
}

impl EventBuilder {
    pub fn new(
        event_id: EventId,
        process: u32,
        thread: u64,
        module: impl Into<String>,
        behavior: impl Into<String>,
    ) -> Self {
        Self {
            event: Event {
                event_id,
                parent_event_id: None,
                timestamp: Event::timestamp_now(),
                process,
                thread,
                module: module.into(),
                caller: None,
                behavior: behavior.into(),
                arguments: serde_json::Value::Null,
                result: serde_json::Value::Null,
                status: None,
                state_before: None,
                state_after: None,
                host_operation: None,
                duration: None,
            },
        }
    }

    pub fn parent(mut self, parent: EventId) -> Self {
        self.event.parent_event_id = Some(parent);
        self
    }

    pub fn caller(mut self, caller: impl Into<String>) -> Self {
        self.event.caller = Some(caller.into());
        self
    }

    pub fn arguments(mut self, arguments: serde_json::Value) -> Self {
        self.event.arguments = arguments;
        self
    }

    pub fn result(mut self, result: serde_json::Value) -> Self {
        self.event.result = result;
        self
    }

    pub fn status(mut self, status: impl Into<String>) -> Self {
        self.event.status = Some(status.into());
        self
    }

    pub fn state_before(mut self, state: serde_json::Value) -> Self {
        self.event.state_before = Some(state);
        self
    }

    pub fn state_after(mut self, state: serde_json::Value) -> Self {
        self.event.state_after = Some(state);
        self
    }

    pub fn host_operation(mut self, host_operation: impl Into<String>) -> Self {
        self.event.host_operation = Some(host_operation.into());
        self
    }

    pub fn duration(mut self, duration: Duration) -> Self {
        self.event.duration = Some(duration);
        self
    }

    pub fn build(self) -> Event {
        self.event
    }
}
