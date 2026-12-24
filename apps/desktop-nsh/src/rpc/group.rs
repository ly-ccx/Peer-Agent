//! Strongly typed multi-Bot Group Chat RPC payloads aligned 1:1 with
//! `crates/peer-protocol/src/group_chat.rs` and `crates/peer-core-rpc/src/group_chat.rs`.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};

/// Minimum and maximum member counts enforced by Peer Core & GroupEditor.
pub const GROUP_MIN_MEMBERS: usize = 2;
pub const GROUP_MAX_MEMBERS: usize = 6;

pub use peer_contract::common::{
    ArchiveGroupChatRequest, CancelGroupTurnRequest, CreateGroupChatRequest, GroupAnswer,
    GroupBotReceipt, GroupChatPatch, GroupImage, GroupMentionSpan, GroupMutationResponse,
    SendGroupChatRequest, UpdateGroupChatRequest,
};
pub use peer_contract::wire::{GroupEventAuthorKind, GroupEventKind};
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

pub fn decode_group_window(win: peer_contract::wire::GroupWindow) -> GroupWindowResponse {
    GroupWindowResponse {
        ok: win.ok,
        snapshot_seq: win.snapshot_seq,
        latest_seq: win.latest_seq,
        next_before_cursor: win.next_before_cursor,
        events: win
            .events
            .into_iter()
            .map(|e| {
                let p = e.payload;
                let creator = (e.seq == 1 && e.kind == GroupEventKind::MemberChanged)
                    .then(|| {
                        p.meta
                            .filter(|m| m.created_by_bot_id.is_some())
                            .and_then(|m| m.created_by_name)
                    })
                    .flatten();
                let question_id = p.question.as_ref().and_then(|q| q.question_id.clone());
                let question_text = p.question.and_then(|q| q.text);
                GroupChatEventItem {
                    author_name: p.author_name,
                    departed: p.author_status.as_deref() == Some("archived_member"),
                    creator,
                    attachments: p.attachments.unwrap_or_default(),
                    turn_state: p.state,
                    question_id,
                    approval_id: p.approval_id,
                    group_id: e.group_chat_id,
                    seq: e.seq,
                    event_id: e.event_id,
                    turn_id: e.turn_id,
                    author_kind: e.author_kind,
                    author_bot_id: e.author_bot_id,
                    message_id: e.message_id,
                    at: e.at,
                    kind: e.kind,
                    text: question_text.or(p.text).or(p.summary).unwrap_or_default(),
                    mentions: p.mentions.unwrap_or_default(),
                    streaming: p.streaming.unwrap_or_default(),
                }
            })
            .collect(),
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
