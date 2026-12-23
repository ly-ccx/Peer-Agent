use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupChatMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by_bot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by_name: Option<String>,
    pub id: String,
    pub title: String,
    pub description: String,
    pub member_bot_ids: Vec<String>,
    pub coordinator_bot_id: String,
    pub pinned_page_ids: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
    pub archived: bool,
    pub revision: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupEventKind {
    MemberChanged,
    ContextBoundary,
    UserInput,
    BotMessage,
    Handoff,
    ApprovalRef,
    MatterRef,
    PageRef,
    TurnState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupAuthorKind {
    User,
    Bot,
    System,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupEvent {
    pub group_id: String,
    pub seq: u64,
    pub event_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub author_kind: GroupAuthorKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author_bot_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    pub at: String,
    #[serde(rename = "type")]
    pub kind: GroupEventKind,
    pub payload: Value,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupWindow {
    pub events: Vec<GroupEvent>,
    pub snapshot_seq: u64,
    pub next_before_cursor: Option<String>,
    pub latest_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GroupMention {
    pub bot_id: String,
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GroupAttachmentRef {
    pub workspace_id: String,
    pub message_id: String,
    pub attachment_id: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateGroupChat {
    pub operation_id: String,
    pub title: String,
    pub description: Option<String>,
    pub member_bot_ids: Vec<String>,
    pub coordinator_bot_id: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GroupPatch {
    pub title: Option<String>,
    pub description: Option<String>,
    pub member_bot_ids: Option<Vec<String>>,
    pub coordinator_bot_id: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateGroupChat {
    pub group_chat_id: String,
    pub operation_id: String,
    pub expected_revision: u64,
    pub patch: GroupPatch,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReviseGroupChat {
    pub group_chat_id: String,
    pub operation_id: String,
    pub expected_revision: u64,
}

/// Appends one boundary against the journal head and replays its original receipt.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AppendGroupBoundary {
    pub group_chat_id: String,
    pub operation_id: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupBusyPolicy {
    #[default]
    Reject,
    Queue,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SendGroupChat {
    pub group_chat_id: String,
    pub operation_id: String,
    pub input_id: String,
    pub text: String,
    #[serde(default)]
    pub mentions: Vec<GroupMention>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<GroupAttachmentRef>,
    #[serde(default)]
    pub on_busy: GroupBusyPolicy,
    pub correction: Option<GroupApprovalCorrection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer_to: Option<GroupAnswerRef>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GroupApprovalCorrection {
    pub turn_id: String,
    pub approval_id: String,
    #[serde(default)]
    pub cancel_pending: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GroupAnswerRef {
    pub turn_id: String,
    pub question_id: String,
}
