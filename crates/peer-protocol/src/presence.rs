use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PresenceEntityKind {
    Bot,
    Group,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PresenceState {
    Idle,
    Working,
    NeedsYou,
    Blocked,
    DoneRecent,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PresenceSnapshot {
    pub entity_id: String,
    pub entity_kind: PresenceEntityKind,
    pub state: PresenceState,
    pub activity_summary: String,
    pub active_matter_count: u64,
    pub pending_approval_count: u64,
    pub active_run_count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completion_id: Option<String>,
    pub updated_at: String,
    pub revision: u64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SnapshotPresence {
    pub entity_ids: Option<Vec<String>>,
    pub entity_kind: Option<PresenceEntityKind>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MarkPresenceRead {
    pub entity_id: String,
    pub entity_kind: Option<PresenceEntityKind>,
    pub completion_id: String,
    pub operation_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresenceChanged {
    pub server_generation: String,
    pub entity_id: String,
    pub entity_kind: PresenceEntityKind,
    pub revision: u64,
    pub state: PresenceState,
}
