//! ADR 143 wire types. Coordination sequence numbers are decimal strings.
use serde::{Deserialize, Serialize};

pub const PARENT_COORDINATION_WRITER_FLOOR: u64 = 16;
pub const PARENT_COORDINATION_VERSION: u32 = 1;
pub const MAX_PARENT_QA_ROUNDS: u64 = 6;
pub const HARD_MAX_PARENT_QA_ROUNDS: u64 = 12;
pub const MAX_PARENT_NOTICES_PER_EPOCH: usize = 12;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ParentQuestionKind {
    #[default]
    Clarification,
    Decision,
    Blocker,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ParentNoticeKind {
    Progress,
    AdvisoryBlocker,
    EscalationNotice,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CoordinationOption {
    pub id: String,
    pub label: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CoordinationArtifactRef {
    WorkspacePath { path: String },
    Evidence { r#ref: String },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ParentQuestionPayload {
    pub question: String,
    #[serde(default)]
    pub kind: ParentQuestionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocking_impact: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<CoordinationOption>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifact_refs: Vec<CoordinationArtifactRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_path: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ParentNoticePayload {
    pub kind: ParentNoticeKind,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default)]
    pub needs_parent_action: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<CoordinationOption>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifact_refs: Vec<CoordinationArtifactRef>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ParentNoticeReceipt {
    pub notice_id: String,
    pub seq: String,
    pub coalesced: bool,
    pub wake_scheduled: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CoordinationEscalationReason {
    ProductAmbiguity,
    ScopeOrGateChange,
    PriorityConflict,
    CoordinationLoopGuard,
    CoordinationWakeFailed,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EscalateWorkerQuestion {
    pub request_id: Option<String>,
    pub source_notice_id: Option<String>,
    pub expected_revision: u64,
    pub reason: CoordinationEscalationReason,
    pub parent_rationale: String,
    pub recommended_option_id: Option<String>,
    pub question: Option<String>,
    pub options: Option<Vec<CoordinationOption>>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CoordinationDecisionAction {
    Answer,
    Cancel,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubmitCoordinationDecision {
    pub workspace_id: String,
    pub request_id: String,
    pub expected_revision: u64,
    pub chosen_option_id: Option<String>,
    pub free_text: Option<String>,
    pub action_kind: CoordinationDecisionAction,
    pub actor_ref: String,
    pub input_id: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UserDecisionReceipt {
    pub receipt_id: String,
    pub request_id: String,
    pub action_kind: CoordinationDecisionAction,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chosen_option: Option<CoordinationOption>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub free_text: Option<String>,
    pub answered_at: String,
    pub actor_ref: String,
    pub input_id: String,
    pub request_revision: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CoordinationExchangeKind {
    Notice,
    Question,
    ParentAnswer,
    ParentSteer,
    ParentDispatch,
    ParentAcknowledged,
    Escalated,
    UserDecision,
    Delivery,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CoordinationActorRole {
    Worker,
    Parent,
    User,
    Host,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinationExchangeItem {
    pub seq: String,
    pub item_id: String,
    pub kind: CoordinationExchangeKind,
    pub actor_role: CoordinationActorRole,
    pub occurred_at: String,
    pub session_id: String,
    pub follow_up_epoch: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matter_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notice_id: Option<String>,
    pub related_item_ids: Vec<String>,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<CoordinationOption>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifact_refs: Vec<CoordinationArtifactRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disposition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub erased: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub erasure_generation: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CoordinationLogQuery {
    pub workspace_id: String,
    pub session_id: Option<String>,
    pub follow_up_epoch: Option<u64>,
    pub matter_id: Option<String>,
    pub before_cursor: Option<String>,
    pub limit: Option<u8>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinationLogPage {
    pub items: Vec<CoordinationExchangeItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub high_watermark: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn coordination_watermarks_and_items_preserve_u64_precision_on_the_wire() {
        let wire = json!({
            "highWatermark":"18446744073709551615",
            "items":[{
                "seq":"18446744073709551614","itemId":"notice-1","kind":"notice",
                "actorRole":"worker","occurredAt":"2026-11-30T12:00:00Z","sessionId":"session-1",
                "followUpEpoch":2,"relatedItemIds":[],"summary":"Progress",
            }]
        });
        let page: CoordinationLogPage = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(page).unwrap(), wire);
    }
}
