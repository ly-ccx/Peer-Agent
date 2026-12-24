pub use peer_contract::reply_trace::*;
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn provisional_external_span_round_trips_without_a_finished_timestamp() {
        let raw = json!({
            "id": 3,
            "timingSource": "engine_events",
            "startedAtMs": 200,
            "durationMs": 0,
            "inProgress": true,
        });
        let span = serde_json::from_value::<ReplyTraceModelSpan>(raw.clone()).unwrap();
        assert_eq!(
            span.timing_source,
            Some(ReplyTraceTimingSource::EngineEvents)
        );
        assert_eq!(span.ended_at_ms, None);
        assert_eq!(serde_json::to_value(span).unwrap(), raw);
    }

    #[test]
    fn optional_trace_fields_round_trip_without_expanding_old_records() {
        let bare = json!({"verb":"read"});
        let tool = serde_json::from_value::<ReplyTraceTool>(bare.clone()).unwrap();
        assert_eq!(serde_json::to_value(tool).unwrap(), bare);
        let bare = json!({"startedAtMs":20,"endedAtMs":45,"durationMs":25});
        let span = serde_json::from_value::<ReplyTraceModelSpan>(bare.clone()).unwrap();
        assert!(!span.failed && span.text.is_none());
        assert_eq!(serde_json::to_value(span).unwrap(), bare);
    }
}
