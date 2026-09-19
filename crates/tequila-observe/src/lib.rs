//! Structured observability for Tequila (Phase 1 / TQ1).
//!
//! Every significant Tequila operation is expected to produce a structured
//! [`Event`], recorded into a bounded, always-on [`FlightRecorder`]. See
//! docs/BEHAVIOR_MODEL.md for the design rationale.

mod event;
mod recorder;

pub use event::{Event, EventBuilder, EventId};
pub use recorder::FlightRecorder;

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_event(recorder: &FlightRecorder, behavior: &str) -> Event {
        let id = recorder.next_event_id();
        EventBuilder::new(id, std::process::id(), 1, "KERNEL32.dll", behavior).build()
    }

    #[test]
    fn records_and_explains_events() {
        let recorder = FlightRecorder::new(16);
        let event = sample_event(&recorder, "FILE.OPEN");
        let id = event.event_id;
        recorder.record(event);

        let found = recorder.explain(id).expect("event should be recorded");
        assert_eq!(found.behavior, "FILE.OPEN");
    }

    #[test]
    fn explain_returns_none_for_unknown_id() {
        let recorder = FlightRecorder::new(16);
        assert!(recorder.explain(EventId(9999)).is_none());
    }

    #[test]
    fn evicts_oldest_event_once_over_capacity() {
        let recorder = FlightRecorder::new(2);
        let first = sample_event(&recorder, "FILE.OPEN");
        let first_id = first.event_id;
        recorder.record(first);
        recorder.record(sample_event(&recorder, "FILE.READ"));
        recorder.record(sample_event(&recorder, "FILE.WRITE"));

        assert!(
            recorder.explain(first_id).is_none(),
            "oldest event should have been evicted"
        );
        assert_eq!(recorder.snapshot().len(), 2);
    }

    #[test]
    fn clones_share_one_recorder() {
        let recorder = FlightRecorder::new(16);
        let clone = recorder.clone();
        clone.record(sample_event(&recorder, "FILE.OPEN"));
        assert_eq!(recorder.snapshot().len(), 1);
        let (a, b) = (recorder.next_event_id(), clone.next_event_id());
        assert_ne!(a, b, "ids come from one counter");
    }

    #[test]
    fn event_ids_are_monotonically_increasing() {
        let recorder = FlightRecorder::new(16);
        let a = recorder.next_event_id();
        let b = recorder.next_event_id();
        assert!(b.0 > a.0);
    }

    #[test]
    fn freeze_persists_events_as_newline_delimited_json() {
        let recorder = FlightRecorder::new(16);
        recorder.record(sample_event(&recorder, "FILE.OPEN"));
        recorder.record(sample_event(&recorder, "FILE.CLOSE"));

        let mut buffer = Vec::new();
        recorder
            .freeze_to_writer(&mut buffer)
            .expect("freeze should succeed");

        let text = String::from_utf8(buffer).expect("output should be valid utf-8");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);

        let first: Event = serde_json::from_str(lines[0]).expect("line should be valid JSON");
        assert_eq!(first.behavior, "FILE.OPEN");
    }
}
