pub use peer_contract::routine::*;
use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineRun {
    pub id: String,
    pub routine_id: String,
    pub definition_revision: u64,
    /// Captured display facts. Older rows may predate capture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<serde_json::Value>,
    pub scheduled_for: String,
    pub status: RoutineRunStatus,
    pub reason: Option<String>,
    pub summary: Option<String>,
    pub approval_id: Option<String>,
    pub conversation_id: Option<String>,
    pub message_id: Option<String>,
    pub page_id: Option<String>,
    pub page_revision: Option<u64>,
    pub retry_of: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::RoutineTrigger;
    use serde_json::Value;

    #[test]
    fn routine_interval_anchor_wire_round_trip() {
        let fixtures: Vec<Value> = serde_json::from_str(include_str!(
            "../tests/fixtures/routine-interval-anchors.json"
        ))
        .unwrap();
        for fixture in fixtures {
            let trigger: RoutineTrigger = serde_json::from_value(fixture["input"].clone()).unwrap();
            assert_eq!(serde_json::to_value(trigger).unwrap(), fixture["canonical"]);
        }
    }
}
