//! Bounded presentation facts for the existing Project Agent reply process.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyTraceTool {
    pub verb: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub match_count: Option<u64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplyTraceTimingSource {
    Measured,
    EngineEvents,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyTraceModelSpan {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timing_source: Option<ReplyTraceTimingSource>,
    pub started_at_ms: i64,
    /// Omitted only for a provisional span in the live Activity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub in_progress: bool,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub failed: bool,
    /// Text from the public assistant channel, never provider reasoning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyTraceSummary {
    pub steps: usize,
    pub failures: usize,
    pub total_duration_ms: i64,
    pub tool_duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_duration_ms: Option<u64>,
}

/// Public aggregate over an explicitly linked chain of settled scheduling slices.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkReplyTrace {
    pub started_at: String,
    pub summary: ReplyTraceSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_turn_id: Option<String>,
}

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
