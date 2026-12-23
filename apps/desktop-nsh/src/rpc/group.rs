//! Strongly typed multi-Bot Group Chat RPC payloads aligned 1:1 with
//! `crates/peer-protocol/src/group_chat.rs` and `crates/peer-core-rpc/src/group_chat.rs`.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::rpc::GroupChatMeta;

/// Minimum and maximum member counts enforced by Peer Core & GroupEditor.
pub const GROUP_MIN_MEMBERS: usize = 2;
pub const GROUP_MAX_MEMBERS: usize = 6;

/// Structured `@mention` span inside a group chat message (`GroupMention` 1:1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupMentionSpan {
    pub bot_id: String,
    pub start: usize,
    pub end: usize,
}

/// Group event author kind (`GroupAuthorKind` 1:1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupEventAuthorKind {
    User,
    #[default]
    Bot,
    System,
}

/// Group event discriminator (`GroupEventKind` 1:1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupEventKind {
    MemberChanged,
    ContextBoundary,
    UserInput,
    #[default]
    BotMessage,
    Handoff,
    ApprovalRef,
    MatterRef,
    PageRef,
    TurnState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupImage {
    pub workspace_id: String,
    pub message_id: String,
    pub attachment_id: String,
}

/// Single event entry rendered in a multi-Bot group conversation stream.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupChatEventItem {
    #[serde(default)]
    pub author_name: Option<String>,
    #[serde(default)]
    pub departed: bool,
    #[serde(default)]
    pub creator: Option<String>,
    #[serde(default)]
    pub attachments: Vec<GroupImage>,
    #[serde(default)]
    pub turn_state: Option<String>,
    #[serde(default)]
    pub question_id: Option<String>,
    #[serde(default)]
    pub approval_id: Option<String>,
    #[serde(default)]
    pub group_id: String,
    #[serde(default)]
    pub seq: u64,
    #[serde(default)]
    pub event_id: String,
    #[serde(default)]
    pub turn_id: Option<String>,
    #[serde(default)]
    pub author_kind: GroupEventAuthorKind,
    #[serde(default)]
    pub author_bot_id: Option<String>,
    #[serde(default)]
    pub message_id: Option<String>,
    #[serde(default)]
    pub at: String,
    #[serde(rename = "type", default)]
    pub kind: GroupEventKind,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub mentions: Vec<GroupMentionSpan>,
    #[serde(default)]
    pub streaming: bool,
}

/// Paginated window returned by `group.chat.window`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GroupWindowResponse {
    pub ok: bool,
    pub events: Vec<GroupChatEventItem>,
    pub snapshot_seq: u64,
    pub next_before_cursor: Option<String>,
    pub latest_seq: u64,
}

/// Request payload for `group.chat.create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateGroupChatRequest {
    pub operation_id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub member_bot_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coordinator_bot_id: Option<String>,
}

/// Patch object inside `group.chat.update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupChatPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub member_bot_ids: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coordinator_bot_id: Option<String>,
}

/// Request payload for `group.chat.update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateGroupChatRequest {
    pub group_chat_id: String,
    pub operation_id: String,
    pub expected_revision: u64,
    pub patch: GroupChatPatch,
}

/// Request payload for `group.chat.archive`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveGroupChatRequest {
    pub group_chat_id: String,
    pub operation_id: String,
    pub expected_revision: u64,
}

/// Request payload for `group.chat.send`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendGroupChatRequest {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<GroupImage>,
    pub group_chat_id: String,
    pub operation_id: String,
    pub input_id: String,
    pub text: String,
    #[serde(default)]
    pub mentions: Vec<GroupMentionSpan>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer_to: Option<GroupAnswer>,
    pub on_busy: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupAnswer {
    pub turn_id: String,
    pub question_id: String,
}

/// Request payload for `group.chat.cancel` (high-priority stop).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelGroupTurnRequest {
    pub group_chat_id: String,
    pub turn_id: String,
    pub scope: String,
}

/// Response from `group.chat.create` / `update` / `archive`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupMutationResponse {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub meta: Option<GroupChatMeta>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
}

/// Decodes `group.chat.window` JSON into [`GroupWindowResponse`].
pub fn decode_group_window(raw: &Value) -> GroupWindowResponse {
    let ok = raw.get("ok").and_then(Value::as_bool).unwrap_or(true);
    let snapshot_seq = raw.get("snapshotSeq").and_then(Value::as_u64).unwrap_or(0);
    let latest_seq = raw.get("latestSeq").and_then(Value::as_u64).unwrap_or(0);
    let next_before_cursor = raw
        .get("nextBeforeCursor")
        .and_then(Value::as_str)
        .map(str::to_owned);

    let events = raw
        .get("events")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|ev| {
                    let event_id = ev
                        .get("eventId")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let group_id = ev
                        .get("groupId")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let seq = ev.get("seq").and_then(Value::as_u64).unwrap_or(0);
                    let turn_id = ev.get("turnId").and_then(Value::as_str).map(str::to_owned);
                    let author_kind = match ev.get("authorKind").and_then(Value::as_str) {
                        Some("user") => GroupEventAuthorKind::User,
                        Some("system") => GroupEventAuthorKind::System,
                        _ => GroupEventAuthorKind::Bot,
                    };
                    let author_bot_id = ev
                        .get("authorBotId")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let message_id = ev
                        .get("messageId")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let at = ev
                        .get("at")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let kind = ev
                        .get("type")
                        .and_then(|v| serde_json::from_value::<GroupEventKind>(v.clone()).ok())
                        .unwrap_or(GroupEventKind::BotMessage);
                    let payload = ev.get("payload").unwrap_or(&Value::Null);
                    let text = payload["question"]
                        .get("text")
                        .or_else(|| payload.get("text"))
                        .or_else(|| payload.get("summary"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let mentions = payload
                        .get("mentions")
                        .and_then(|v| {
                            serde_json::from_value::<Vec<GroupMentionSpan>>(v.clone()).ok()
                        })
                        .unwrap_or_default();
                    let streaming = payload
                        .get("streaming")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    GroupChatEventItem {
                        author_name: payload["authorName"].as_str().map(str::to_owned),
                        departed: payload["authorStatus"] == "archived_member",
                        creator: if seq == 1
                            && kind == GroupEventKind::MemberChanged
                            && payload["meta"]["createdByBotId"].is_string()
                        {
                            payload["meta"]["createdByName"].as_str().map(str::to_owned)
                        } else {
                            None
                        },
                        attachments: serde_json::from_value(payload["attachments"].clone())
                            .unwrap_or_default(),
                        turn_state: payload["state"].as_str().map(str::to_owned),
                        question_id: payload["question"]["questionId"]
                            .as_str()
                            .map(str::to_owned),
                        approval_id: payload["approvalId"].as_str().map(str::to_owned),
                        group_id,
                        seq,
                        event_id,
                        turn_id,
                        author_kind,
                        author_bot_id,
                        message_id,
                        at,
                        kind,
                        text,
                        mentions,
                        streaming,
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    GroupWindowResponse {
        ok,
        events,
        snapshot_seq,
        next_before_cursor,
        latest_seq,
    }
}

/// Validates group creation/edit constraints: title non-empty and 2..=6 unique members.
pub fn validate_group_editor_input(title: &str, member_ids: &[String]) -> Result<(), &'static str> {
    if title.trim().is_empty() {
        return Err("GROUP_TITLE_REQUIRED");
    }
    let unique: std::collections::HashSet<&str> = member_ids.iter().map(String::as_str).collect();
    if unique.len() < GROUP_MIN_MEMBERS || unique.len() > GROUP_MAX_MEMBERS {
        return Err("GROUP_MEMBERS_OUT_OF_RANGE");
    }
    Ok(())
}
