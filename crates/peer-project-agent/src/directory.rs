//! Bot directory, attention projection, reply-question lifecycle, and bounded interaction pages.
//!
//! Matches `packages/protocol/src/project.ts`, `packages/runtime-node/src/project-agent/bot-directory.mjs`,
//! and `packages/runtime-node/src/project-agent/attention.mjs` (ADR 84, ADR 100).

mod search;
pub(crate) use search::DirectorySearch;

use crate::{
    BotProfile, BotProfileStore, FollowUpProjection, InputQueue, ProjectError, ProjectRegistry,
    QueuedInputMeta, SessionSupervisor, atomic_write, cards, is_valid_workspace_id,
    matter::ConversationThreadTarget, now_iso, parse_iso_ms,
};
use peer_runtime::tool_markup::strip_literal_tool_call_blocks;
use peer_store::{ApprovalStore, ConversationStore, SourceRevision, StoreError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const PREVIEW_MAX: usize = 80;
type LogicalBotMapCell =
    std::cell::OnceCell<Option<std::sync::Arc<HashMap<(String, String), String>>>>;
use peer_protocol::CONTEXT_BOUNDARY_KIND;
use peer_protocol::project_matter::{MatterFailureStage, MatterFailureTransition};
use peer_protocol::runtime_harness::{LockedConversationRuntime, RuntimeBinding, RuntimeKind};

const VISIBLE_KINDS: [&str; 5] = [
    "user_input",
    "agent_reply",
    "system_card",
    "agent_activity",
    CONTEXT_BOUNDARY_KIND,
];
const RUNNING_STATUSES: [&str; 3] = ["starting", "running", "verifying"];
const TERMINAL_SESSION_STATUSES: [&str; 4] = ["accepted", "cancelled", "failed", "superseded"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotListSession {
    pub session_id: String,
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub matter_owner: Option<peer_protocol::project_matter::MatterOwner>,
    pub title: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_confirmation_required: Option<bool>,
    #[serde(default)]
    pub completion_review_required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow_up: Option<FollowUpProjection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<String>,
}

/// Small presentation facts from an already visible, committed card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum BotPreviewCard {
    AgentUnavailable {
        error_code: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        timeout: Option<PreviewTimeout>,
        #[serde(skip_serializing_if = "Option::is_none")]
        restore_timeout: Option<PreviewTimeout>,
    },
    MatterRunFailure {
        number: u64,
        title: String,
        transition: MatterFailureTransition,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        failure_stage: Option<MatterFailureStage>,
    },
    MatterDelivery,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotListMessage {
    pub role: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_card: Option<BotPreviewCard>,
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count_unread: Option<bool>,
    #[serde(skip)]
    activity_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRowState {
    pub needs_you: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention_expires_at: Option<String>,
    pub unread: usize,
    pub running: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_status: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotListItem {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logical_conversation_id: Option<String>,
    pub workspace_id: String,
    pub profile: BotProfile,
    pub preview: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_preview_card: Option<BotPreviewCard>,
    pub last_active_at: String,
    pub state: BotRowState,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_sessions: Vec<BotListSession>,
    #[serde(default)]
    pub active_session_total: usize,
    #[serde(default)]
    pub history_session_total: usize,
    /// Engine of the live direct thread. The profile binding stays the default
    /// for a new thread; this one follows the thread the sidebar is showing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_runtime_binding: Option<RuntimeBinding>,
}

#[derive(Debug, Clone, Default)]
pub struct BotListFilter {
    pub query: Option<String>,
    pub needs_you_only: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttentionKind {
    Question,
    Confirmation,
    Approval,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttentionItem {
    pub id: String,
    pub workspace_id: String,
    pub bot_name: String,
    pub kind: AttentionKind,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuestionState {
    Open,
    Answered,
    Expired,
    Superseded,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyQuestionStatus {
    pub message_id: String,
    pub state: QuestionState,
    pub answered_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FamiliarizeOffer {
    pub kind: String,
    pub text: String,
    pub action: String,
}

pub fn default_familiarize_offer() -> FamiliarizeOffer {
    FamiliarizeOffer {
        kind: "familiarize".to_owned(),
        text: "要我先熟悉一下这个项目吗？".to_owned(),
        action: "先熟悉一下".to_owned(),
    }
}

#[derive(Debug, Clone)]
pub struct InteractionPage {
    quiet: peer_store::QuietWindow,
    pub messages: Vec<Value>,
    pub next_cursor: Option<String>,
    pub source_version: String,
    window_source_version: String,
    change: peer_store::InteractionChange,
    pub familiarize_offer: Option<FamiliarizeOffer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReadConversationOptions {
    pub include_quiet_feed: bool,
    pub conversation_id: Option<String>,
    pub limit: Option<usize>,
    pub before: Option<String>,
    pub kinds: Option<Vec<String>>,
    pub latest: bool,
    pub presentation_only: bool,
    pub process_for: Option<String>,
    pub view: Option<String>,
    pub source_version: Option<String>,
    pub delta_cursor: Option<String>,
    pub accept_fragments: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarkReadResult {
    pub at: String,
    pub message_id: Option<String>,
    pub changed: bool,
}

fn clip(value: &str, limit: usize) -> String {
    let collapsed = value.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(limit).collect()
}

pub(crate) fn message_kind(message: &Value) -> &str {
    message["kind"]
        .as_str()
        .or_else(|| message["type"].as_str())
        .or_else(|| message["messageKind"].as_str())
        .unwrap_or("")
}

fn message_text(message: &Value) -> String {
    let raw = message["content"]
        .as_str()
        .or_else(|| message["text"].as_str())
        .unwrap_or("");
    let text = if !raw.trim().is_empty()
        && (message["role"].as_str() == Some("assistant")
            || matches!(message_kind(message), "agent_reply" | "agent_activity"))
    {
        strip_literal_tool_call_blocks(raw)
    } else {
        raw.to_owned()
    };
    if !text.trim().is_empty() {
        return text;
    }
    message["attachments"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item["name"].as_str())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

fn message_at(message: &Value) -> &str {
    message["createdAt"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| message["at"].as_str().filter(|s| !s.is_empty()))
        .unwrap_or("")
}

pub(crate) fn present_interactions(
    selected: &[Value],
    turns: &HashMap<String, Value>,
) -> Vec<Value> {
    let mut page = Vec::with_capacity(selected.len() + turns.len());
    let mut included = HashSet::new();
    for message in selected {
        let mut presentation = message.clone();
        let turn = message["turnId"].as_str().and_then(|id| turns.get(id));
        if let Some(turn) = turn {
            crate::bot_interactions::attach_direct_steps(&mut presentation, turn);
            for key in ["traceSummary", "workTrace"] {
                if turn["meta"][key].is_object()
                    && (presentation["meta"].is_null() || presentation["meta"].is_object())
                {
                    presentation["meta"][key] = turn["meta"][key].clone();
                }
            }
            if let Some(kind) = turn["turnKind"].as_str() {
                presentation["turnKind"] = json!(kind);
            }
            if let Some(started_at) = turn["meta"]["diagnosticTiming"]["startedAt"].as_str()
                && (presentation["meta"].is_null() || presentation["meta"].is_object())
                && (presentation["meta"]["diagnosticTiming"].is_null()
                    || presentation["meta"]["diagnosticTiming"].is_object())
            {
                presentation["meta"]["diagnosticTiming"]["startedAt"] = json!(started_at);
            }
        }
        page.push(presentation);
        let Some(turn_id) = message["turnId"].as_str().filter(|id| included.insert(*id)) else {
            continue;
        };
        let Some(turn) = turns.get(turn_id) else {
            continue;
        };
        if !turn["publicUpdates"]
            .as_array()
            .is_some_and(|updates| !updates.is_empty())
        {
            continue;
        }
        // Keep the linked public narration in the interaction page while
        // tool diagnostics remain available through processFor only.
        page.push(json!({
            "id": turn_id,
            "role": "assistant",
            "kind": "agent_turn",
            "content": "",
            "turnId": turn_id,
            "turnKind": turn["turnKind"],
            "createdAt": turn["createdAt"],
            "replyTo": turn["replyTo"],
            "displayContract": turn["displayContract"],
            "publicUpdates": turn["publicUpdates"],
            "meta": { "workId": turn["meta"]["workId"] },
        }));
    }
    page
}

pub fn is_visible_bot_message(message: &Value) -> bool {
    if message.get("_compaction").is_some_and(Value::is_object)
        || message.get("compaction").is_some_and(Value::is_object)
    {
        return false;
    }
    let kind = message_kind(message);
    if kind == "agent_reply"
        && let Some(text) = message["content"]
            .as_str()
            .or_else(|| message["text"].as_str())
        && text.contains(crate::quiet_reply::QUIET_REPLY_MARKER)
        && crate::quiet_reply::parse_quiet_reply(text).is_pure_quiet
    {
        return false;
    }
    if kind == "agent_activity"
        && matches!(
            message["agentActivity"]["state"].as_str(),
            Some("verifying" | "verified")
        )
    {
        return false;
    }
    if kind == "system_card"
        && let Some(cards) = message["cards"].as_array()
        && !cards.is_empty()
        && cards.iter().all(|c| c["kind"] == "verdict")
    {
        return false;
    }
    if VISIBLE_KINDS.contains(&kind) {
        return true;
    }
    kind.is_empty() && matches!(message["role"].as_str(), Some("user" | "assistant"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewTimeout {
    method: String,
    phase: String,
    budget_ms: u64,
    elapsed_ms: u64,
}

fn preview_timeout(value: &Value) -> Option<PreviewTimeout> {
    let method = value["method"].as_str()?;
    let phase = value["phase"].as_str()?;
    let budget_ms = value["budget_ms"].as_u64()?;
    let elapsed_ms = value["elapsed_ms"].as_u64()?;
    const MAX_SAFE: u64 = 9_007_199_254_740_991;
    if !matches!(
        method,
        "initialize"
            | "session/load"
            | "session/resume"
            | "session/new"
            | "session/set_model"
            | "session/set_config_option"
            | "session/close"
            | "session/prompt"
    ) || !matches!(phase, "write" | "response")
        || !(1..=MAX_SAFE).contains(&budget_ms)
        || elapsed_ms > MAX_SAFE
    {
        return None;
    }
    Some(PreviewTimeout {
        method: method.to_owned(),
        phase: phase.to_owned(),
        budget_ms,
        elapsed_ms,
    })
}

fn preview_card(message: &Value) -> Option<BotPreviewCard> {
    if message_kind(message) != "system_card" {
        return None;
    }
    let unavailable = message["cards"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|card| card["kind"] == "agent_unavailable");
    if message["card"] == "agent_unavailable" || unavailable.is_some() {
        let meta = message
            .get("meta")
            .or_else(|| unavailable?.get("meta"))
            .unwrap_or(&Value::Null);
        let error_code = meta["errorCode"]
            .as_str()
            .filter(|code| {
                (1..=64).contains(&code.len())
                    && code
                        .bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
            })
            .unwrap_or("agent_unavailable");
        let diagnostic = &meta["diagnostic"];
        return Some(BotPreviewCard::AgentUnavailable {
            error_code: error_code.to_owned(),
            timeout: (error_code == "runtime_protocol_timeout")
                .then(|| preview_timeout(&diagnostic["timeout"]))
                .flatten(),
            restore_timeout: preview_timeout(&diagnostic["restoreTimeout"]),
        });
    }
    for card in message["cards"].as_array().into_iter().flatten() {
        match card["kind"].as_str() {
            Some("matter_run_failure") => {
                let Some(number) = card["number"]
                    .as_u64()
                    .filter(|number| *number > 0 && *number <= 9_007_199_254_740_991)
                else {
                    continue;
                };
                let Ok(transition) = serde_json::from_value(card["transition"].clone()) else {
                    continue;
                };
                let mut failure_stage = serde_json::from_value(card["failureStage"].clone()).ok();
                if failure_stage.is_none() && card["failureCode"] == "runtime_checkout_unverified" {
                    failure_stage = Some(MatterFailureStage::Preflight);
                }
                return Some(BotPreviewCard::MatterRunFailure {
                    number,
                    title: crate::runner::redact_continuity_text(
                        card["title"].as_str().unwrap_or(""),
                        PREVIEW_MAX,
                    ),
                    transition,
                    failure_stage,
                });
            }
            Some("matter_delivery")
                if card["matterId"].is_string() && card["activityId"].is_string() =>
            {
                return Some(BotPreviewCard::MatterDelivery);
            }
            _ => {}
        }
    }
    None
}

pub(crate) fn is_directory_summary(message: &Value) -> bool {
    is_visible_bot_message(message)
        && !matches!(
            message_kind(message),
            "agent_activity" | CONTEXT_BOUNDARY_KIND
        )
}

pub(crate) fn has_directory_preview(message: &Value) -> bool {
    !message_text(message).trim().is_empty() || preview_card(message).is_some()
}

pub fn project_bot_list_message(message: &Value) -> BotListMessage {
    let kind = message_kind(message);
    let role = if kind == "user_input" || message["role"] == "user" {
        "user"
    } else {
        "assistant"
    };
    let surfacing = if kind == "agent_activity" {
        Some("silent")
    } else {
        message["meta"]["surfacing"]
            .as_str()
            .or_else(|| message["surfacing"].as_str())
    };
    let count_unread =
        if surfacing == Some("silent") || message["meta"]["unread"].as_bool() == Some(false) {
            Some(false)
        } else {
            None
        };
    let mut text = clip(&message_text(message), PREVIEW_MAX);
    // Unavailable cards may contain legacy bilingual copy or raw runtime codes.
    let preview_card = preview_card(message)
        .filter(|card| text.is_empty() || matches!(card, BotPreviewCard::AgentUnavailable { .. }));
    if let Some(card) = &preview_card {
        text = match card {
            BotPreviewCard::AgentUnavailable { .. } => "Agent unavailable".to_owned(),
            BotPreviewCard::MatterRunFailure {
                number,
                title,
                transition,
                failure_stage,
            } => {
                use MatterFailureStage::{Launch, OutcomeUnknown, Preflight, Verification};
                let label = match (transition, failure_stage) {
                    (MatterFailureTransition::OutcomeUnknown, _) | (_, Some(OutcomeUnknown)) => {
                        "Execution outcome unknown"
                    }
                    (_, Some(Preflight | Launch)) => "Execution failed to start",
                    (_, Some(Verification)) => "Verification failed",
                    (MatterFailureTransition::Blocked, _) => "Execution blocked",
                    _ => "Execution failed",
                };
                clip(&format!("{label} · #{number} {title}"), PREVIEW_MAX)
            }
            BotPreviewCard::MatterDelivery => "Matter delivered".to_owned(),
        };
    }
    BotListMessage {
        role: role.to_owned(),
        text,
        preview_card,
        at: message_at(message).to_owned(),
        count_unread,
        activity_at: message["meta"]["collapsedDuplicates"]["firstAt"]
            .as_str()
            .map(str::to_owned),
    }
}

/// Computes open/answered/expired/superseded state for reply questions (ADR 100).
pub fn project_reply_questions(
    messages: &[Value],
    now_ms: i64,
) -> HashMap<String, ReplyQuestionStatus> {
    let mut out: HashMap<String, ReplyQuestionStatus> = HashMap::new();
    let mut open_ids: Vec<String> = Vec::new();
    for msg in messages {
        if msg.get("_compaction").is_some_and(Value::is_object)
            || msg.get("compaction").is_some_and(Value::is_object)
        {
            continue;
        }
        let kind = message_kind(msg);
        if kind == "user_input" || (kind.is_empty() && msg["role"] == "user") {
            let user_id = msg["id"].as_str().map(str::to_owned);
            if let Some(raw_target) = msg["answerTo"].as_str() {
                let target = raw_target
                    .strip_prefix("card:question:reply:")
                    .unwrap_or(raw_target);
                if let Some(status) = out.get_mut(target) {
                    status.state = QuestionState::Answered;
                    status.answered_by = user_id.clone();
                }
                open_ids.retain(|id| id != target);
            } else {
                // Ordinary subsequent user message supersedes any older open conversational question.
                for id in open_ids.drain(..) {
                    if let Some(status) = out.get_mut(&id)
                        && status.state == QuestionState::Open
                    {
                        status.state = QuestionState::Superseded;
                    }
                }
            }
            continue;
        }
        if kind == "agent_reply" || (kind.is_empty() && msg["role"] == "assistant") {
            for id in open_ids.drain(..) {
                if let Some(status) = out.get_mut(&id)
                    && status.state == QuestionState::Open
                {
                    status.state = QuestionState::Superseded;
                }
            }
            if msg["question"].is_object() {
                let Some(id) = msg["id"].as_str().filter(|s| !s.is_empty()) else {
                    continue;
                };
                let explicitly_answered = msg["question"]["answered"].as_bool() == Some(true);
                let expired = msg["question"]["expiresAt"]
                    .as_str()
                    .and_then(parse_iso_ms)
                    .is_some_and(|exp| exp <= now_ms);
                let state = if explicitly_answered {
                    QuestionState::Answered
                } else if expired {
                    QuestionState::Expired
                } else {
                    QuestionState::Open
                };
                out.insert(
                    id.to_owned(),
                    ReplyQuestionStatus {
                        message_id: id.to_owned(),
                        state,
                        answered_by: None,
                    },
                );
                if state == QuestionState::Open {
                    open_ids.push(id.to_owned());
                }
            }
        }
    }
    out
}

/// Extends [`project_reply_questions`] with durably queued (not yet consumed)
/// `InputQueue` items so attention badges, cards, and submit validation share one
/// authoritative view of question closure even while a workspace tick holds the lock.
pub fn project_reply_questions_with_queued(
    messages: &[Value],
    queued: &[QueuedInputMeta],
    now_ms: i64,
) -> HashMap<String, ReplyQuestionStatus> {
    let mut out = project_reply_questions(messages, now_ms);
    if queued.is_empty() || !out.values().any(|s| s.state == QuestionState::Open) {
        return out;
    }
    let mut present_input_ids: HashSet<&str> = HashSet::new();
    let mut open_created_at: HashMap<&str, Option<i64>> = HashMap::new();
    for msg in messages {
        if let Some(iid) = msg["inputId"].as_str().filter(|s| !s.is_empty()) {
            present_input_ids.insert(iid);
        }
        if let Some(id) = msg["id"].as_str().filter(|s| !s.is_empty()) {
            if let Some(stripped) = id.strip_prefix("input-")
                && !stripped.is_empty()
            {
                present_input_ids.insert(stripped);
            }
            if out
                .get(id)
                .is_some_and(|st| st.state == QuestionState::Open)
            {
                open_created_at.insert(id, msg["createdAt"].as_str().and_then(parse_iso_ms));
            }
        }
    }
    for item in queued {
        if present_input_ids.contains(item.input_id.as_str()) {
            continue;
        }
        if let Some(raw_target) = item
            .answer_to
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let target = raw_target
                .strip_prefix("card:question:reply:")
                .unwrap_or(raw_target);
            if let Some(status) = out.get_mut(target)
                && status.state == QuestionState::Open
            {
                status.state = QuestionState::Answered;
                status.answered_by = Some(format!("input-{}", item.input_id));
            }
        } else {
            let input_ms = parse_iso_ms(&item.created_at);
            for (qid, status) in &mut out {
                if status.state != QuestionState::Open {
                    continue;
                }
                let q_ms = open_created_at.get(qid.as_str()).copied().flatten();
                let supersedes = match (q_ms, input_ms) {
                    (Some(q), Some(i)) => q <= i,
                    _ => true,
                };
                if supersedes {
                    status.state = QuestionState::Superseded;
                }
            }
        }
    }
    out
}

/// True when `answer_to` is already answered in either canonical parent messages
/// or durably queued unconsumed inputs.
pub fn is_answer_recorded(messages: &[Value], queued: &[QueuedInputMeta], answer_to: &str) -> bool {
    messages
        .iter()
        .any(|m| m["answerTo"].as_str() == Some(answer_to))
        || queued
            .iter()
            .any(|q| q.answer_to.as_deref().map(str::trim) == Some(answer_to))
}

pub fn project_bot_attention(
    profile: &BotProfile,
    messages: &[Value],
    sessions: &[BotListSession],
    approvals: &[Value],
    now_ms: i64,
) -> Vec<AttentionItem> {
    project_bot_attention_with_cards(profile, messages, sessions, approvals, &[], &[], now_ms)
}

pub fn project_bot_attention_with_cards(
    profile: &BotProfile,
    messages: &[Value],
    sessions: &[BotListSession],
    approvals: &[Value],
    task_question_cards: &[Value],
    card_resolutions: &[cards::CardResolution],
    now_ms: i64,
) -> Vec<AttentionItem> {
    project_bot_attention_with_cards_and_queued(
        profile,
        messages,
        &[],
        sessions,
        approvals,
        task_question_cards,
        card_resolutions,
        now_ms,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn project_bot_attention_with_cards_and_queued(
    profile: &BotProfile,
    messages: &[Value],
    queued: &[QueuedInputMeta],
    sessions: &[BotListSession],
    approvals: &[Value],
    task_question_cards: &[Value],
    card_resolutions: &[cards::CardResolution],
    now_ms: i64,
) -> Vec<AttentionItem> {
    let sessions_by_id: HashMap<&str, &BotListSession> = sessions
        .iter()
        .map(|s| (s.session_id.as_str(), s))
        .collect();
    let question_states = project_reply_questions_with_queued(messages, queued, now_ms);
    let replies: Vec<&Value> = messages
        .iter()
        .filter(|msg| {
            msg["id"]
                .as_str()
                .and_then(|id| question_states.get(id))
                .is_some_and(|st| st.state == QuestionState::Open)
        })
        .collect();

    let mut pending_approvals: Vec<&Value> = Vec::new();
    let mut pending_sessions = HashSet::new();
    for approval in approvals {
        let state = approval["state"].as_str().unwrap_or("");
        if !matches!(state, "open" | "stale") {
            continue;
        }
        if approval["kind"] == "image_read_grant" || ApprovalStore::is_project_turn(approval) {
            continue;
        }
        let session_id = approval["sessionId"].as_str();
        if let Some(sid) = session_id
            && let Some(sess) = sessions_by_id.get(sid)
            && TERMINAL_SESSION_STATUSES.contains(&sess.status.as_str())
        {
            continue;
        }
        if approval["deadlineAt"]
            .as_str()
            .and_then(parse_iso_ms)
            .is_some_and(|dl| dl <= now_ms)
        {
            continue;
        }
        if approval["approvalId"].as_str().is_none_or(|s| s.is_empty()) {
            continue;
        }
        if let Some(sid) = session_id.filter(|s| !s.is_empty()) {
            pending_sessions.insert(sid.to_owned());
        }
        pending_approvals.push(approval);
    }

    let mut pending_confirmations: Vec<cards::ConfirmCardInput> = Vec::new();
    for session in sessions {
        if session.matter_owner.is_some() || pending_sessions.contains(&session.session_id) {
            continue;
        }
        let needs_confirm = session.status == "result_ready"
            && session
                .result_confirmation_required
                .unwrap_or_else(|| profile.acceptance_policy_str() == "confirm");
        if needs_confirm {
            pending_confirmations.push(cards::ConfirmCardInput {
                session_id: session.session_id.clone(),
                summary: session.title.clone(),
                accepted: false,
                needs_confirm: None,
            });
        }
    }

    let mut all_cards = cards::project_cards(
        &profile.workspace_id,
        &replies,
        &pending_approvals,
        &pending_confirmations,
        &[],
        card_resolutions,
    )
    .unwrap_or_default();

    for card in task_question_cards {
        if card["kind"].as_str() != Some("question") {
            continue;
        }
        let Some(sid) = card["refs"]["sessionId"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        if card["refs"]["replyMessageId"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
        {
            continue;
        }
        if let Some(sess) = sessions_by_id.get(sid)
            && TERMINAL_SESSION_STATUSES.contains(&sess.status.as_str())
        {
            continue;
        }
        all_cards.push(card.clone());
    }

    let mut items = Vec::new();
    for card in all_cards {
        if card["resolvedState"].as_str() == Some("resolved") {
            continue;
        }
        let Some(actions) = card["actions"].as_array() else {
            continue;
        };
        if actions.is_empty() {
            continue;
        }
        let Some(card_id) = card["cardId"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        let reply_msg_id = card["refs"]["replyMessageId"].as_str();
        let message = reply_msg_id.and_then(|rid| {
            replies
                .iter()
                .copied()
                .find(|m| m["id"].as_str().or_else(|| m["messageId"].as_str()) == Some(rid))
        });
        let card_approval_id = card["refs"]["approvalId"].as_str();
        let approval = card_approval_id.and_then(|aid| {
            pending_approvals
                .iter()
                .copied()
                .find(|a| a["approvalId"].as_str() == Some(aid))
        });

        let kind = match card["kind"].as_str().unwrap_or("") {
            "question" => AttentionKind::Question,
            "confirm_result" => AttentionKind::Confirmation,
            _ => AttentionKind::Approval,
        };
        let raw_title = message
            .and_then(|m| {
                m["question"]["prompt"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .or_else(|| m["questionContext"].as_str().filter(|s| !s.is_empty()))
                    .or_else(|| m["content"].as_str().filter(|s| !s.is_empty()))
            })
            .or_else(|| card["content"].as_str().filter(|s| !s.is_empty()))
            .unwrap_or("");
        let title: String = raw_title.chars().take(2000).collect();

        let created_at = message
            .and_then(|m| m["createdAt"].as_str().filter(|s| !s.is_empty()))
            .or_else(|| approval.and_then(|a| a["createdAt"].as_str().filter(|s| !s.is_empty())))
            .map(str::to_owned);
        let expires_at = message
            .and_then(|m| {
                m["question"]["expiresAt"]
                    .as_str()
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| approval.and_then(|a| a["deadlineAt"].as_str().filter(|s| !s.is_empty())))
            .map(str::to_owned);
        let message_id = message
            .and_then(|m| m["id"].as_str().filter(|s| !s.is_empty()))
            .map(str::to_owned);
        let session_id = card["refs"]["sessionId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        items.push(AttentionItem {
            id: card_id.to_owned(),
            workspace_id: profile.workspace_id.clone(),
            bot_name: profile.display_name.clone(),
            kind,
            title,
            created_at,
            expires_at,
            message_id,
            session_id,
            card: Some(card),
        });
    }

    for session in sessions {
        if session.matter_owner.is_none()
            && session.completion_review_required
            && !pending_sessions.contains(&session.session_id)
        {
            items.push(AttentionItem {
                id: format!("completion:{}", session.session_id),
                workspace_id: profile.workspace_id.clone(),
                bot_name: profile.display_name.clone(),
                kind: AttentionKind::Confirmation,
                title: session.title.clone(),
                created_at: None,
                expires_at: None,
                message_id: None,
                session_id: Some(session.session_id.clone()),
                card: None,
            });
        }
    }

    // Deduplicate preserving last entry for each `id`, matching JS `Map` insertion.
    let mut index_by_id: HashMap<String, usize> = HashMap::new();
    let mut deduped: Vec<AttentionItem> = Vec::with_capacity(items.len());
    for item in items {
        if let Some(&pos) = index_by_id.get(&item.id) {
            deduped[pos] = item;
        } else {
            index_by_id.insert(item.id.clone(), deduped.len());
            deduped.push(item);
        }
    }
    deduped
}

fn session_in_current_list(session: &BotListSession) -> Option<bool> {
    if let Some(ref follow_up) = session.follow_up {
        if follow_up.reason == "obligation_indexed" {
            return None;
        }
        return Some(follow_up.in_current_list);
    }
    Some(
        !TERMINAL_SESSION_STATUSES.contains(&session.status.as_str()) && session.status != "paused",
    )
}

fn active_session_rank(session: &BotListSession) -> u8 {
    if let Some(ref follow_up) = session.follow_up {
        if follow_up.owner == "user" {
            return 0;
        }
        if follow_up.reason == "verification_failed" {
            return 1;
        }
    }
    match session.status.as_str() {
        "waiting_user" => 0,
        "failed" => 1,
        "result_ready" => 2,
        "verifying" => 3,
        "running" | "starting" => 4,
        "waiting_agent" | "stopping" | "awaiting_outcome" => 5,
        "queued" => 6,
        _ => 7,
    }
}

pub fn project_bot_list_item(
    profile: BotProfile,
    last_message: Option<&BotListMessage>,
    sessions: &[BotListSession],
    attention: &[AttentionItem],
    read_cursor: Option<&str>,
) -> BotListItem {
    let owner_key = |s: &BotListSession| {
        (
            s.matter_owner.is_some(),
            s.matter_owner
                .as_ref()
                .map_or_else(|| s.session_id.clone(), |owner| owner.matter_id.clone()),
        )
    };
    let running = sessions
        .iter()
        .filter(|s| RUNNING_STATUSES.contains(&s.status.as_str()))
        .map(owner_key)
        .collect::<HashSet<_>>()
        .len();
    let mut active_sessions: Vec<BotListSession> = Vec::new();
    let mut history = HashSet::new();
    for session in sessions {
        match session_in_current_list(session) {
            Some(true) => active_sessions.push(session.clone()),
            Some(false) => {
                history.insert(owner_key(session));
            }
            None => {}
        }
    }
    active_sessions.sort_by(|a, b| {
        active_session_rank(a)
            .cmp(&active_session_rank(b))
            .then_with(|| {
                let ta = a.updated_at.as_deref().and_then(parse_iso_ms).unwrap_or(0);
                let tb = b.updated_at.as_deref().and_then(parse_iso_ms).unwrap_or(0);
                tb.cmp(&ta)
            })
    });
    let mut active_owners = HashSet::new();
    active_sessions.retain(|session| active_owners.insert(owner_key(session)));
    let active_session_total = active_sessions.len();
    let history_session_total = history.difference(&active_owners).count();
    active_sessions.truncate(20);
    let unread = match last_message {
        Some(msg)
            if msg.role == "assistant"
                && msg.count_unread != Some(false)
                && read_cursor.is_none_or(|c| msg.at.as_str() > c) =>
        {
            1
        }
        _ => 0,
    };
    let mut latest = String::new();
    for candidate in
        std::iter::once(last_message.map(|m| m.activity_at.as_deref().unwrap_or(&m.at)))
            .chain(std::iter::once(profile.updated_at.as_deref()))
            .chain(sessions.iter().map(|s| s.updated_at.as_deref()))
            .flatten()
    {
        if !candidate.is_empty() && (latest.is_empty() || candidate > latest.as_str()) {
            latest = candidate.to_owned();
        }
    }
    let attention_expires_at = attention
        .iter()
        .filter_map(|a| {
            a.expires_at
                .as_deref()
                .and_then(|s| parse_iso_ms(s).map(|ms| (ms, s)))
        })
        .min_by_key(|(ms, _)| *ms)
        .map(|(_, s)| s.to_owned());
    BotListItem {
        bot_id: profile.registration_id.clone(),
        logical_conversation_id: None,
        workspace_id: profile.workspace_id.clone(),
        profile,
        preview: last_message.map(|m| m.text.clone()).unwrap_or_default(),
        last_preview_card: last_message.and_then(|m| m.preview_card.clone()),
        last_active_at: latest,
        state: BotRowState {
            needs_you: attention.len(),
            attention_expires_at,
            unread,
            running,
            agent_status: None,
        },
        active_sessions,
        active_session_total,
        history_session_total,
        active_runtime_binding: None,
    }
}

pub fn sort_bot_list(mut items: Vec<BotListItem>) -> Vec<BotListItem> {
    items.sort_by(|a, b| {
        let ta = parse_iso_ms(&a.last_active_at).unwrap_or(0);
        let tb = parse_iso_ms(&b.last_active_at).unwrap_or(0);
        tb.cmp(&ta)
    });
    items
}

pub fn filter_bot_list(items: Vec<BotListItem>, filter: &BotListFilter) -> Vec<BotListItem> {
    let query = filter
        .query
        .as_deref()
        .map(|s| s.trim().to_lowercase())
        .unwrap_or_default();
    items
        .into_iter()
        .filter(|item| {
            if filter.needs_you_only && item.state.needs_you == 0 {
                return false;
            }
            if query.is_empty() {
                return true;
            }
            let hay = format!("{}\n{}", item.profile.display_name, item.preview).to_lowercase();
            hay.contains(&query)
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct BotRowProjection {
    pub item: BotListItem,
    pub attention: Vec<AttentionItem>,
    pub titles: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct BotDetail {
    pub item: BotListItem,
    pub path: String,
    pub profile: BotProfile,
}

fn last_summary_message(messages: &[Value]) -> Option<BotListMessage> {
    let latest = messages.iter().rposition(is_directory_summary)?;
    let message = &messages[latest];
    let mut summary = project_bot_list_message(message);
    if let Some(key) = crate::bot_interactions::host_failure_window_key(message) {
        for previous in messages[..latest].iter().rev() {
            if crate::bot_interactions::breaks_host_failure_run(previous) {
                break;
            }
            if !is_visible_bot_message(previous) {
                continue;
            }
            if crate::bot_interactions::host_failure_window_key(previous).as_ref() != Some(&key) {
                break;
            }
            summary.activity_at = Some(message_at(previous).to_owned());
        }
    }
    if summary.text.is_empty()
        && let Some(previous) = messages[..latest]
            .iter()
            .rev()
            .find(|row| is_directory_summary(row) && has_directory_preview(row))
    {
        let previous = project_bot_list_message(previous);
        summary.text = previous.text;
        summary.preview_card = previous.preview_card;
    }
    Some(summary)
}

fn binding_from_thread_metadata(metadata: &Value) -> Option<RuntimeBinding> {
    if let Some(locked) = metadata
        .get("lockedRuntime")
        .filter(|value| !value.is_null())
    {
        let locked = serde_json::from_value::<LockedConversationRuntime>(locked.clone()).ok()?;
        return Some(binding_from_locked(&locked));
    }
    let candidate = metadata.get("runtimeCandidate")?;
    serde_json::from_value(candidate.clone()).ok()
}

fn binding_from_locked(locked: &LockedConversationRuntime) -> RuntimeBinding {
    RuntimeBinding {
        kind: locked.kind,
        instance_id: Some(locked.instance_id.clone()).filter(|id| !id.is_empty()),
        acp_product_id: (locked.kind == RuntimeKind::Acp)
            .then(|| locked.manifest_id.clone())
            .filter(|id| !id.is_empty()),
        ..RuntimeBinding::default()
    }
}

#[cfg(test)]
thread_local! { static DIRECTORY_BODY_ROWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

// This state belongs to one verified history generation. Live approval, queue,
// resolution, child-session and time projections are compared on every read.
struct CachedBotRow {
    sessions: Vec<BotListSession>,
    cursor: Option<String>,
    row: BotRowProjection,
}

const ROW_INPUT_BUDGET: usize = 8 * 1024;

struct DirectoryFacts {
    row: Mutex<Option<CachedBotRow>>,
    head: Option<BotListMessage>,
    cards: Vec<Value>,
}

impl DirectoryFacts {
    // Evaluate expiry, queued answers and sessions on every call. Only the
    // canonical message inputs and the last visible preview are reusable.
    fn from_history(home: &Path, workspace: &str, messages: Vec<Value>) -> Self {
        #[cfg(test)]
        DIRECTORY_BODY_ROWS.set(DIRECTORY_BODY_ROWS.get() + messages.len());
        let head = last_summary_message(&messages);
        let has_cards = messages
            .iter()
            .any(|row| row["question"].is_object() || row["answerTo"].is_string());
        let cards = if has_cards {
            messages
                .into_iter()
                .map(|row| {
                    // Full-history attention additionally uses the legacy
                    // questionContext fallback, absent from a detail card.
                    if row["question"].is_object() {
                        return row;
                    }
                    // Preserve input identities even on legacy non-card rows.
                    let input = json!({
                        "id": row["id"],
                        "inputId": row["inputId"],
                        "answerTo": row["answerTo"],
                    });
                    if !matches!(message_kind(&row), "" | "agent_reply" | "user_input") {
                        return input;
                    }
                    crate::bot_interactions::project(home, workspace, row)
                        .card_fact
                        .unwrap_or(input)
                })
                .collect()
        } else {
            Vec::new()
        };
        Self {
            head,
            cards,
            row: Mutex::default(),
        }
    }
}

type DirectoryHistories =
    crate::search_cache::SearchSourceCache<(String, String), [SourceRevision; 2], DirectoryFacts>;

#[derive(Default)]
struct LogicalSummary {
    logical: Option<String>,
    runtime: Option<RuntimeBinding>,
    messages: Vec<Value>,
}

pub struct BotDirectory {
    data_home: PathBuf,
    profiles: BotProfileStore,
    registry: ProjectRegistry,
    conversations: ConversationStore,
    approvals: ApprovalStore,
    histories: Mutex<DirectoryHistories>,
}

const REBUILD_WAIT: Duration = Duration::from_millis(120);
const VERSION_BACKOFF_MS: [u64; 4] = [8, 16, 32, 64];

fn retry_version_changed<T>(
    mut read: impl FnMut() -> Result<T, ProjectError>,
) -> Result<T, ProjectError> {
    for delay in VERSION_BACKOFF_MS {
        match read() {
            Err(error) if error.code == StoreError::VersionChanged.code() => {
                // Give an atomic writer time to finish publishing its sources.
                // 8+16+32+64 ms stays inside one interactive budget.
                std::thread::sleep(Duration::from_millis(delay));
            }
            result => return result,
        }
    }
    read()
}

/// Interactive reads wait out a rebuild that is already running. The budget is
/// the whole call, and a finished build is observed at once instead of spinning.
fn read_settling<T>(
    deadline: Instant,
    mut read: impl FnMut() -> Result<T, ProjectError>,
) -> Result<T, ProjectError> {
    loop {
        let seen = peer_store::interaction_model_epoch();
        match read() {
            Err(error) if error.code == StoreError::ReadModelRebuilding.code() => {
                let now = Instant::now();
                let epoch = peer_store::interaction_model_epoch();
                if now >= deadline && epoch == seen {
                    return Err(error);
                }
                if now >= deadline {
                    return read();
                }
                if epoch == seen {
                    peer_store::wait_for_interaction_model(
                        seen,
                        deadline.saturating_duration_since(now),
                    );
                }
            }
            other => return other,
        }
    }
}

fn interaction_availability(code: &str) -> &'static str {
    match code {
        "INTERACTION_MODEL_REBUILDING" => "rebuilding",
        "BACKGROUND_VERSION_CHANGED" | "VERSION_CHANGED" => "version_changed",
        _ => "damaged",
    }
}

fn pending_availability(code: &str) -> Option<&'static str> {
    match code {
        "INTERACTION_MODEL_REBUILDING" => Some("rebuilding"),
        "BACKGROUND_VERSION_CHANGED" | "VERSION_CHANGED" => Some("version_changed"),
        _ => None,
    }
}

fn pending_inputs_failure(error: &ProjectError) -> Value {
    let mut payload = json!({
        "pendingInputsErrorCode": crate::input_delivery::InputDeliveryBlocker::new(
            crate::input_delivery::InputDeliveryStage::Queue, error.code, None,
        ).error_code,
    });
    if let Some(state) = pending_availability(error.code) {
        payload["pendingInputsAvailability"] = json!(state);
    }
    payload
}

struct ProfileSnapshot {
    profile: BotProfile,
    path: PathBuf,
    revision: SourceRevision,
}

impl ProfileSnapshot {
    fn check(&self) -> Result<(), ProjectError> {
        if SourceRevision::read(&self.path)? != self.revision {
            return Err(StoreError::VersionChanged.into());
        }
        Ok(())
    }
}

impl BotDirectory {
    pub fn new(data_home: impl AsRef<Path>) -> Self {
        let home = data_home.as_ref().to_path_buf();
        Self {
            profiles: BotProfileStore::new(&home),
            registry: ProjectRegistry::new(&home),
            conversations: ConversationStore::new(&home),
            approvals: ApprovalStore::new(&home),
            histories: Mutex::new(DirectoryHistories::new(32 * 1024 * 1024)),
            data_home: home,
        }
    }

    fn profile_snapshot(&self, workspace_id: &str) -> Result<ProfileSnapshot, ProjectError> {
        if !is_valid_workspace_id(workspace_id)
            || crate::global_bot::bootstrap_incomplete(&self.data_home, workspace_id)
        {
            return Err(ProjectError::code("NOT_FOUND"));
        }
        let path = self.profiles.profile_file(workspace_id);
        // Bracket the profile read as well as the interaction read. The reader
        // captures its own scope only after the conversation ID is known.
        let revision = SourceRevision::read(&path)?;
        let Some(profile) = self.profiles.read(workspace_id) else {
            if SourceRevision::read(&path)? != revision {
                return Err(StoreError::VersionChanged.into());
            }
            return Err(ProjectError::code("NOT_FOUND"));
        };
        Ok(ProfileSnapshot {
            profile,
            path,
            revision,
        })
    }

    fn active_profile_snapshot(&self, workspace_id: &str) -> Result<ProfileSnapshot, ProjectError> {
        let snapshot = self.profile_snapshot(workspace_id)?;
        if !snapshot.profile.is_active() {
            snapshot.check()?;
            return Err(ProjectError::code("NOT_FOUND"));
        }
        Ok(snapshot)
    }

    fn presented_profile(&self, mut profile: BotProfile) -> BotProfile {
        let resolved = self.resolve_summary_conversation(&profile);
        crate::runtime_binding::assign_resolved_active_conversation(
            &mut profile,
            resolved.as_deref(),
        );
        profile
    }

    fn presented_profile_with_map(
        &self,
        mut profile: BotProfile,
        logical_map: &LogicalBotMapCell,
    ) -> BotProfile {
        let resolved = if let Some(bot) = profile.registration_id.as_deref() {
            logical_map
                .get()
                .and_then(Option::as_ref)
                .and_then(|map| map.get(&(profile.workspace_id.clone(), bot.to_owned())))
                .cloned()
        } else {
            self.resolve_summary_conversation(&profile)
        };
        crate::runtime_binding::assign_resolved_active_conversation(
            &mut profile,
            resolved.as_deref(),
        );
        profile
    }

    /// Only the registered L and a verified current-main compatibility request may aggregate.
    pub fn quiet_feed_allowed(&self, profile: &BotProfile, requested: Option<&str>) -> bool {
        if !profile.is_active() {
            return false;
        }
        let Some(bot) = profile.registration_id.as_deref() else {
            return false;
        };
        let Ok(k) = peer_store::matter::v10::MatterKernelV10::open_live(&self.data_home) else {
            return false;
        };
        let Ok(Some(l)) = k.logical_for_bot(&profile.workspace_id, bot) else {
            return false;
        };
        if requested.is_none_or(|id| id == l) {
            return true;
        }
        requested == profile.agent_conversation_id.as_deref()
            && profile
                .active_conversation_id
                .as_deref()
                .is_none_or(|id| Some(id) == requested)
            && requested.is_some_and(|id| {
                self.conversations
                    .read_metadata(id)
                    .ok()
                    .and_then(|r| r.metadata)
                    .is_some_and(|meta| {
                        crate::runtime_binding::direct_conversation_owned(profile, id, &meta)
                            && meta["handoffDestinationId"].is_null()
                    })
            })
    }

    fn resolve_summary_conversation(&self, profile: &BotProfile) -> Option<String> {
        if let Some(bot) = profile.registration_id.as_deref() {
            return peer_store::matter::v10::MatterKernelV10::open_live(&self.data_home)
                .ok()?
                .logical_for_bot(&profile.workspace_id, bot)
                .ok()?;
        }
        crate::runtime_binding::resolve_active_direct_conversation_id(profile, |id| {
            self.conversations
                .read_metadata(id)
                .ok()
                .and_then(|snapshot| snapshot.metadata)
        })
    }

    fn summary_conversation_id(profile: &BotProfile) -> Option<&str> {
        profile
            .active_conversation_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .or(profile.agent_conversation_id.as_deref())
            .filter(|id| !id.is_empty())
    }

    /// The engine the live thread is actually using. A lock wins over a
    /// candidate. Peer is returned as peer so the sidebar does not fall back
    /// to the bot's default engine.
    fn active_runtime_binding(&self, profile: &BotProfile) -> Option<RuntimeBinding> {
        if profile.registration_id.is_some() {
            return None;
        }
        let id = Self::summary_conversation_id(profile)?;
        let metadata = self.conversations.read_metadata(id).ok()?.metadata?;
        binding_from_thread_metadata(&metadata)
    }

    /// Read the resolved live thread through the root-id reader without moving
    /// the ownership anchor on the profile returned to callers.
    fn profile_for_summary_read(presented: &BotProfile) -> BotProfile {
        let mut profile = presented.clone();
        if let Some(id) = Self::summary_conversation_id(presented) {
            profile.agent_conversation_id = Some(id.to_owned());
        }
        profile.active_conversation_id = None;
        profile
    }

    fn interaction_reader<'a>(
        &self,
        profile: &'a BotProfile,
    ) -> Result<Option<peer_store::InteractionReader<'a>>, ProjectError> {
        let Some(id) = profile.agent_conversation_id.as_deref() else {
            return Ok(None);
        };
        match self.conversations.interaction_reader(
            &profile.workspace_id,
            id,
            crate::bot_interactions::project,
        ) {
            Ok(reader) => {
                #[cfg(test)]
                interleave_read();
                Ok(Some(reader))
            }
            Err(StoreError::NotFound) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn read_cursor_file(&self, workspace_id: &str) -> Result<PathBuf, ProjectError> {
        if !is_valid_workspace_id(workspace_id) {
            return Err(ProjectError::code("INVALID_WORKSPACE"));
        }
        Ok(self
            .data_home
            .join("project-runtime")
            .join(workspace_id)
            .join("read-cursor.json"))
    }

    pub fn read_cursor(&self, workspace_id: &str) -> Option<String> {
        let file = self.read_cursor_file(workspace_id).ok()?;
        let raw = fs::read_to_string(file).ok()?;
        let parsed: Value = serde_json::from_str(&raw).ok()?;
        parsed["at"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    }

    pub fn read_cursor_record(&self, workspace_id: &str) -> Option<(String, Option<String>)> {
        let file = self.read_cursor_file(workspace_id).ok()?;
        let raw = fs::read_to_string(file).ok()?;
        let parsed: Value = serde_json::from_str(&raw).ok()?;
        let at = parsed["at"].as_str().filter(|s| !s.is_empty())?.to_owned();
        let message_id = parsed["messageId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        Some((at, message_id))
    }

    pub fn mark_read(&self, workspace_id: &str, at: Option<&str>) -> Result<String, ProjectError> {
        let file = self.read_cursor_file(workspace_id)?;
        let stamp = at
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(now_iso);
        let body = serde_json::to_string(&json!({ "at": stamp }))
            .map_err(|e| ProjectError::new("SERIALIZE_ERROR", e.to_string()))?;
        atomic_write(&file, body.as_bytes())?;
        Ok(stamp)
    }

    fn logical_summary(&self, profile: &BotProfile) -> Result<Option<Vec<Value>>, ProjectError> {
        if profile.registration_id.is_none() {
            return Ok(None);
        }
        let k = peer_store::matter::v10::MatterKernelV10::open_live(&self.data_home)
            .map_err(|_| ProjectError::code("MATTER_STORE_UNAVAILABLE"))?;
        Self::read_summary(&k, profile).map(|r| Some(r.messages))
    }
    fn read_summary(
        k: &peer_store::matter::v10::MatterKernelV10,
        profile: &BotProfile,
    ) -> Result<LogicalSummary, ProjectError> {
        let unavailable = || ProjectError::code("MATTER_STORE_UNAVAILABLE");
        let bot = profile.registration_id.as_deref().ok_or_else(unavailable)?;
        let w = &profile.workspace_id;
        let l = k
            .logical_for_bot(w, bot)
            .map_err(|_| unavailable())?
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        // The directory only needs the tail. Historical pages are loaded
        // through an explicit cursor, never by walking every sealed segment.
        let (page, head) = k
            .directory_snapshot(w, bot, &l)
            .map_err(|_| unavailable())?;
        #[cfg(test)]
        interleave_read();
        let mut messages = Vec::with_capacity(page.messages.len());
        for m in page.messages {
            match crate::vnext::conversation::decode(w, m) {
                crate::vnext::conversation::Decoded::Message(msg) => messages.push(msg),
                crate::vnext::conversation::Decoded::Skip => {}
                crate::vnext::conversation::Decoded::Unsupported => {
                    return Err(ProjectError::code("INCOMPATIBLE_PROJECTION"));
                }
            }
        }
        Ok(LogicalSummary {
            logical: Some(l),
            runtime: head.runtime.map(|f| f.binding),
            messages,
        })
    }
    fn summary_messages_for_profile(&self, profile: &BotProfile) -> Vec<Value> {
        self.summary_messages(profile, self.conversations.indexed_full_message_reader())
    }

    fn summary_messages(
        &self,
        profile: &BotProfile,
        read: impl FnOnce(&str) -> Result<Option<Vec<Value>>, StoreError>,
    ) -> Vec<Value> {
        match self.logical_summary(profile) {
            Ok(Some(messages)) => return messages,
            Err(_) => return Vec::new(),
            Ok(None) => {}
        }
        let presented = self.presented_profile(profile.clone());
        let Some(conv_id) = Self::summary_conversation_id(&presented) else {
            return Vec::new();
        };
        if let Ok(Some(messages)) = read(conv_id) {
            messages
        } else {
            self.conversations
                .read_committed(conv_id, None, 8 * 1024 * 1024)
                .map(|snap| snap.history.messages)
                .unwrap_or_default()
        }
    }

    fn workspace_path(&self, workspace_id: &str) -> String {
        self.registry
            .paths()
            .ok()
            .and_then(|paths| paths.get(workspace_id).cloned())
            .unwrap_or_default()
    }

    // One guarded connection per catalog pass. Every row gets its own
    // authorized snapshot covering preview, attention and frozen runtime.
    fn catalog_row(
        &self,
        kernel: &std::cell::OnceCell<Option<peer_store::matter::v10::MatterKernelV10>>,
        profile: BotProfile,
        sessions: &HashMap<String, Vec<BotListSession>>,
        now: i64,
    ) -> (BotRowProjection, Vec<Value>) {
        let facts = kernel
            .get_or_init(|| {
                peer_store::matter::v10::MatterKernelV10::open_live(&self.data_home).ok()
            })
            .as_ref()
            .and_then(|k| Self::read_summary(k, &profile).ok())
            .unwrap_or_default();
        self.summary_row(profile, facts, sessions, now)
    }

    fn summary_row(
        &self,
        mut profile: BotProfile,
        facts: LogicalSummary,
        sessions: &HashMap<String, Vec<BotListSession>>,
        now: i64,
    ) -> (BotRowProjection, Vec<Value>) {
        profile.active_conversation_id = facts.logical.clone();
        let preview = last_summary_message(&facts.messages);
        let mut row = self.project_row_with_preview(
            profile,
            &facts.messages,
            preview.as_ref(),
            sessions,
            now,
        );
        row.item.active_runtime_binding = facts.runtime;
        row.item.logical_conversation_id = facts.logical;
        (row, facts.messages)
    }
    fn project_row(
        &self,
        profile: BotProfile,
        messages: &[Value],
        sessions_by_workspace: &HashMap<String, Vec<BotListSession>>,
        now_ms: i64,
    ) -> BotRowProjection {
        let profile = self.presented_profile(profile);
        let last_msg = last_summary_message(messages);
        self.project_row_with_preview(
            profile,
            messages,
            last_msg.as_ref(),
            sessions_by_workspace,
            now_ms,
        )
    }

    fn project_row_with_preview(
        &self,
        profile: BotProfile,
        messages: &[Value],
        last_msg: Option<&BotListMessage>,
        sessions_by_workspace: &HashMap<String, Vec<BotListSession>>,
        now_ms: i64,
    ) -> BotRowProjection {
        self.project_row_inputs(
            profile,
            messages,
            last_msg,
            sessions_by_workspace,
            now_ms,
            None,
        )
    }

    fn project_attention_runtime_identities(
        &self,
        workspace_id: &str,
        attention: &mut [AttentionItem],
        approvals: &[Value],
        sessions: &[BotListSession],
    ) {
        let mut supervisor = None;
        let mut plans = HashMap::new();
        for item in attention
            .iter_mut()
            .filter(|item| item.kind == AttentionKind::Approval)
        {
            let Some(card) = item.card.as_mut() else {
                continue;
            };
            let Some(id) = card["refs"]["approvalId"].as_str() else {
                continue;
            };
            let Some(approval) = approvals.iter().find(|row| row["approvalId"] == id) else {
                continue;
            };
            let plan_id = sessions
                .iter()
                .find(|session| {
                    item.session_id.as_deref().map_or_else(
                        || {
                            session
                                .plan_id
                                .as_deref()
                                .is_some_and(|id| approval["planId"] == id)
                        },
                        |id| session.session_id == id,
                    )
                })
                .and_then(|session| session.plan_id.as_deref());
            let Some(plan_id) = plan_id else { continue };
            let plan = plans.entry(plan_id).or_insert_with(|| {
                supervisor
                    .get_or_insert_with(|| SessionSupervisor::new(&self.data_home, None))
                    .read_projection_plan(plan_id)
                    .ok()
            });
            if let Some(plan) = plan
                && plan["delegationOrigin"]["workspaceId"] == workspace_id
                && let Some(identity) =
                    crate::session_projection::approval_runtime_identity(plan, approval)
            {
                card["runtimeIdentity"] = identity.clone();
            }
        }
    }

    fn project_row_inputs(
        &self,
        profile: BotProfile,
        messages: &[Value],
        last_msg: Option<&BotListMessage>,
        sessions_by_workspace: &HashMap<String, Vec<BotListSession>>,
        now_ms: i64,
        row_cache: Option<&Mutex<Option<CachedBotRow>>>,
    ) -> BotRowProjection {
        let workspace_id = profile.workspace_id.clone();
        let sessions = sessions_by_workspace
            .get(&workspace_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let approvals = self
            .approvals
            .list(Some(&workspace_id), None)
            .unwrap_or_default();
        let resolutions =
            cards::read_card_resolutions(&self.data_home, &workspace_id).unwrap_or_default();
        let waiting_sessions: Vec<&BotListSession> = sessions
            .iter()
            .filter(|s| s.status == "waiting_user")
            .collect();
        let has_open_reply_question = project_reply_questions(messages, now_ms)
            .values()
            .any(|st| st.state == QuestionState::Open);
        let queued = if profile.registration_id.is_none()
            && (has_open_reply_question || !waiting_sessions.is_empty())
        {
            InputQueue::new(&self.data_home)
                .list_unconsumed_meta(&workspace_id)
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let task_question_cards = cards::project_waiting_user_question_cards_with_queued(
            &self.data_home,
            &workspace_id,
            messages,
            &queued,
            &waiting_sessions,
            &resolutions,
        );
        let mut attention = project_bot_attention_with_cards_and_queued(
            &profile,
            messages,
            &queued,
            sessions,
            &approvals,
            &task_question_cards,
            &resolutions,
            now_ms,
        );
        self.project_attention_runtime_identities(
            &workspace_id,
            &mut attention,
            &approvals,
            sessions,
        );
        let cursor = self.read_cursor(&workspace_id);
        let active_runtime_binding = self.active_runtime_binding(&profile);
        let logical = profile
            .registration_id
            .as_ref()
            .and(profile.active_conversation_id.clone());
        let mut cache = row_cache.map(|slot| slot.lock().unwrap_or_else(|e| e.into_inner()));
        if let Some(previous) = cache.as_deref().and_then(Option::as_ref)
            && logical.is_none()
            && previous.row.item.logical_conversation_id.is_none()
            && previous.row.item.profile == profile
            && previous.sessions == sessions
            && previous.cursor == cursor
            && previous.row.attention == attention
        {
            let mut row = previous.row.clone();
            row.item.active_runtime_binding = active_runtime_binding;
            return row;
        }
        let mut item =
            project_bot_list_item(profile, last_msg, sessions, &attention, cursor.as_deref());
        item.active_runtime_binding = active_runtime_binding;
        item.logical_conversation_id = logical;
        let titles = sessions
            .iter()
            .filter(|s| !s.title.is_empty())
            .map(|s| s.title.clone())
            .collect();
        let row = BotRowProjection {
            item,
            attention,
            titles,
        };
        if let Some(slot) = cache.as_deref_mut() {
            *slot = None;
            if serde_json::to_vec(&(&row.item.profile, sessions, &row.attention, &cursor))
                .is_ok_and(|bytes| bytes.len() <= ROW_INPUT_BUDGET)
            {
                *slot = Some(CachedBotRow {
                    sessions: sessions.to_vec(),
                    cursor,
                    row: row.clone(),
                });
            }
        }
        row
    }

    /// Parity `markRead` for Bot conversations: tracks `{ at, messageId }` idempotently
    /// based on the latest visible bot message, avoiding disk writes when unchanged.
    pub fn mark_read_bot(&self, workspace_id: &str) -> Result<MarkReadResult, ProjectError> {
        retry_version_changed(|| self.mark_read_bot_once(workspace_id))
    }

    fn mark_read_bot_once(&self, workspace_id: &str) -> Result<MarkReadResult, ProjectError> {
        let snapshot = self.active_profile_snapshot(workspace_id)?;
        let presented = self.presented_profile(snapshot.profile.clone());
        let read_profile = Self::profile_for_summary_read(&presented);
        let logical = self.logical_summary(&read_profile)?;
        let reader = if logical.is_none() {
            self.interaction_reader(&read_profile)?
        } else {
            None
        };
        let latest = match logical {
            Some(messages) => messages.into_iter().rev().find(is_directory_summary),
            None => reader
                .as_ref()
                .map(|r| r.latest_visible())
                .transpose()?
                .flatten(),
        };
        snapshot.check()?;
        let last = latest.as_ref();
        let message_id = last
            .and_then(|m| m["id"].as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let last_at = last
            .and_then(|m| m["createdAt"].as_str().or_else(|| m["at"].as_str()))
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let from_cursor = |current: Option<(String, Option<String>)>| {
            let at = last_at
                .clone()
                .or_else(|| {
                    current
                        .as_ref()
                        .and_then(|(at, id)| (id == &message_id).then(|| at.clone()))
                })
                .unwrap_or_else(now_iso);
            let changed = current
                .as_ref()
                .is_none_or(|(old_at, old_id)| old_at != &at || old_id != &message_id);
            MarkReadResult {
                at,
                message_id: message_id.clone(),
                changed,
            }
        };
        let observed = from_cursor(self.read_cursor_record(workspace_id));
        if !observed.changed {
            return Ok(observed);
        }
        let file = self.read_cursor_file(workspace_id)?;
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| ProjectError::new("IO_ERROR", error.to_string()))?;
        }
        let _lock =
            peer_store::DirectoryLock::acquire(&file, std::time::Duration::from_secs(2), None)?;
        let receipt = from_cursor(self.read_cursor_record(workspace_id));
        if !receipt.changed {
            return Ok(receipt);
        }
        if let Some(reader) = &reader {
            reader.check()?;
        }
        snapshot.check()?;
        let body = format!(
            "{}\n",
            json!({"at":receipt.at,"messageId":receipt.message_id})
        );
        atomic_write(&file, body.as_bytes())?;
        Ok(receipt)
    }

    /// Bounded paginated read of visible bot conversation messages (newest-tail pagination).
    pub fn read_interactions(
        &self,
        workspace_id: &str,
        limit: usize,
        before_message_id: Option<&str>,
    ) -> Result<InteractionPage, ProjectError> {
        self.read_interaction_window(
            workspace_id,
            limit,
            before_message_id,
            &ReadConversationOptions::default(),
            true,
        )
    }

    /// Use the same owned direct thread as the live status and unread badge.
    pub(crate) fn recent_steward_messages<T>(
        &self,
        workspace_id: &str,
        limit: usize,
        before_seq: Option<u64>,
        project: impl Fn(&Value) -> Option<T>,
    ) -> Result<(Vec<(u64, T)>, bool), ProjectError> {
        read_settling(Instant::now() + REBUILD_WAIT, || {
            retry_version_changed(|| {
                let snapshot = self.active_profile_snapshot(workspace_id)?;
                let conversation = self.resolve_summary_conversation(&snapshot.profile);
                if let Some(bot) = snapshot.profile.registration_id.as_deref() {
                    if !(1..=200).contains(&limit) {
                        return Err(StoreError::InvalidInput.into());
                    }
                    let missing = || ProjectError::code("HistoricalSourceUnavailable");
                    let l = conversation.as_deref().ok_or_else(missing)?;
                    let k = peer_store::matter::v10::MatterKernelV10::open_live(&self.data_home)
                        .map_err(|_| missing())?;
                    let mut tx = k
                        .interaction_snapshot(workspace_id, bot, l, None)
                        .map_err(|_| missing())?;
                    if let Some(seq) = before_seq {
                        tx.seek_before(seq).map_err(|_| StoreError::InvalidInput)?;
                    }
                    let mut items = Vec::new();
                    let mut more = false;
                    while let Some(row) = tx.previous_raw().map_err(|_| missing())? {
                        let seq = row["seq"].as_u64().ok_or_else(missing)?;
                        let m = match crate::vnext::conversation::decode(workspace_id, row) {
                            crate::vnext::conversation::Decoded::Message(m) => m,
                            crate::vnext::conversation::Decoded::Skip => continue,
                            crate::vnext::conversation::Decoded::Unsupported => {
                                return Err(missing());
                            }
                        };
                        if is_visible_bot_message(&m)
                            && let Some(item) = project(&m)
                        {
                            if items.len() == limit {
                                more = true;
                                break;
                            }
                            items.push((seq, item));
                        }
                    }
                    items.reverse();
                    snapshot.check()?;
                    return Ok((items, more));
                }
                let profile = BotProfile {
                    agent_conversation_id: conversation.clone(),
                    ..snapshot.profile.clone()
                };
                let page = self
                    .interaction_reader(&profile)?
                    .map(|reader| reader.recent_visible(limit, before_seq, &project))
                    .transpose()?
                    .unwrap_or_default();
                if self.resolve_summary_conversation(&snapshot.profile) != conversation {
                    return Err(StoreError::VersionChanged.into());
                }
                snapshot.check()?;
                Ok(page)
            })
        })
    }

    fn read_interaction_window(
        &self,
        workspace_id: &str,
        limit: usize,
        before: Option<&str>,
        opts: &ReadConversationOptions,
        verify_on_miss: bool,
    ) -> Result<InteractionPage, ProjectError> {
        self.read_interaction_window_until(
            workspace_id,
            limit,
            before,
            opts,
            verify_on_miss,
            Instant::now() + REBUILD_WAIT,
        )
    }

    fn read_interaction_window_until(
        &self,
        workspace_id: &str,
        limit: usize,
        before: Option<&str>,
        opts: &ReadConversationOptions,
        verify_on_miss: bool,
        deadline: Instant,
    ) -> Result<InteractionPage, ProjectError> {
        read_settling(deadline, || {
            retry_version_changed(|| {
                let mut snapshot = self.active_profile_snapshot(workspace_id)?;
                if let Some(id) = opts.conversation_id.as_deref() {
                    self.scope_direct_snapshot(&mut snapshot, id)?;
                }
                self.read_interaction_window_once(&snapshot, limit, before, opts, verify_on_miss)
            })
        })
    }

    fn scope_direct_snapshot(
        &self,
        snapshot: &mut ProfileSnapshot,
        id: &str,
    ) -> Result<(), ProjectError> {
        self.conversations
            .read_metadata(id)?
            .metadata
            .filter(|meta| {
                crate::runtime_binding::direct_conversation_owned(&snapshot.profile, id, meta)
            })
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        snapshot.profile.agent_conversation_id = Some(id.to_owned());
        Ok(())
    }

    fn read_interaction_window_once(
        &self,
        snapshot: &ProfileSnapshot,
        limit: usize,
        before: Option<&str>,
        opts: &ReadConversationOptions,
        verify_on_miss: bool,
    ) -> Result<InteractionPage, ProjectError> {
        use peer_store::InteractionChange;
        let profile = &snapshot.profile;
        let familiarize_offer = (before.is_none()
            && (!profile.is_global() && profile.familiarize.is_none()))
        .then(default_familiarize_offer);
        if let Some(bot) = profile.registration_id.as_deref() {
            let k = peer_store::matter::v10::MatterKernelV10::open_live(&self.data_home)
                .map_err(|_| ProjectError::code("MATTER_STORE_UNAVAILABLE"))?;
            let w = &profile.workspace_id;
            let l = k
                .logical_for_bot(w, bot)
                .map_err(|_| ProjectError::code("MATTER_STORE_UNAVAILABLE"))?
                .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
            let mut quiet = Default::default();
            let mut page = crate::vnext::conversation::interactions(
                &self.data_home,
                &k,
                crate::vnext::projection::Main {
                    workspace: w,
                    bot,
                    logical: &l,
                },
                &ReadConversationOptions {
                    limit: Some(limit),
                    before: before.map(str::to_owned),
                    ..opts.clone()
                },
                &mut quiet,
            );
            #[cfg(test)]
            interleave_read();
            snapshot.check()?;
            let window_source_version = page["sourceVersion"]
                .as_str()
                .ok_or_else(|| ProjectError::code("HistoricalSourceUnavailable"))?
                .to_owned();
            let change = if page["status"] == "unchanged" {
                InteractionChange::Unchanged
            } else if opts.source_version.is_some() {
                InteractionChange::Refresh
            } else {
                InteractionChange::Window
            };
            return Ok(InteractionPage {
                quiet,
                messages: page["messages"]
                    .as_array_mut()
                    .map(std::mem::take)
                    .unwrap_or_default(),
                next_cursor: page["nextCursor"].as_str().map(str::to_owned),
                source_version: page["sourceRevision"]
                    .as_str()
                    .ok_or_else(|| ProjectError::code("HistoricalSourceUnavailable"))?
                    .to_owned(),
                window_source_version,
                change,
                familiarize_offer,
            });
        }
        let cap = limit.clamp(1, 200);
        let query = json!([
            cap,
            before,
            opts.presentation_only,
            (!profile.is_global() && profile.familiarize.is_none()),
            opts.accept_fragments,
        ])
        .to_string();
        let empty = || {
            let source_version =
                crate::bot_interactions::empty_source_version(&self.data_home, profile, &query);
            let change = match opts.source_version.as_deref() {
                Some(offered) if offered == source_version => InteractionChange::Unchanged,
                Some(_) => InteractionChange::Refresh,
                None => InteractionChange::Window,
            };
            InteractionPage {
                quiet: Default::default(),
                messages: Vec::new(),
                next_cursor: None,
                window_source_version: source_version.clone(),
                source_version,
                change,
                familiarize_offer: familiarize_offer.clone(),
            }
        };
        let Some(reader) = self.interaction_reader(profile)? else {
            snapshot.check()?;
            return Ok(empty());
        };
        let mut quiet = peer_store::QuietWindow::default();
        let window = reader.window_with_quiet(
            peer_store::InteractionQuery {
                limit: cap,
                before,
                scope_key: &query,
                source_version: opts.source_version.as_deref(),
                delta_cursor: opts.delta_cursor.as_deref(),
                accept_fragments: opts.accept_fragments,
                verify_on_miss,
            },
            opts.include_quiet_feed.then_some(&mut quiet),
        )?;
        snapshot.check()?;
        let selected = window.messages;
        let turns = window.turns;
        let page = present_interactions(&selected, &turns);
        let next_cursor = if let InteractionChange::Delta { continuation, .. } = &window.change {
            continuation.clone()
        } else if window.has_more {
            selected
                .first()
                .and_then(|m| m["id"].as_str())
                .map(str::to_owned)
        } else {
            None
        };
        Ok(InteractionPage {
            quiet,
            messages: page,
            next_cursor,
            source_version: reader.source_revision().to_owned(),
            window_source_version: window.source_version,
            change: window.change,
            familiarize_offer,
        })
    }

    /// Public, committed anchors only. The current registration must still own the segment.
    pub fn committed_bot_message(
        &self,
        workspace: &str,
        logical: Option<&str>,
        message: &str,
    ) -> Result<Value, ProjectError> {
        let snapshot = self.active_profile_snapshot(workspace)?;
        let missing = || ProjectError::code("NOT_FOUND");
        let bot = snapshot
            .profile
            .registration_id
            .as_deref()
            .ok_or_else(missing)?;
        let k = peer_store::matter::v10::MatterKernelV10::open_live(&self.data_home)
            .map_err(|_| missing())?;
        let l = k
            .logical_for_bot(workspace, bot)
            .map_err(|_| missing())?
            .ok_or_else(missing)?;
        if logical.is_some_and(|id| id != l) {
            return Err(missing());
        }
        let tx = k
            .interaction_snapshot(workspace, bot, &l, None)
            .map_err(|_| missing())?;
        let row = tx.message(message).map_err(|_| missing())?;
        let result = crate::vnext::conversation::message(workspace, row)
            .filter(is_visible_bot_message)
            .ok_or_else(missing)?;
        snapshot.check()?;
        Ok(result)
    }

    pub fn read_interaction_fragment(
        &self,
        workspace_id: &str,
        message: &str,
        attachment: Option<&str>,
        field: Option<&str>,
        offset: usize,
    ) -> Result<Value, ProjectError> {
        self.read_scoped_interaction_fragment(
            workspace_id,
            None,
            message,
            attachment,
            field,
            offset,
        )
    }

    pub fn read_scoped_interaction_fragment(
        &self,
        workspace_id: &str,
        conversation: Option<&str>,
        message: &str,
        attachment: Option<&str>,
        field: Option<&str>,
        offset: usize,
    ) -> Result<Value, ProjectError> {
        retry_version_changed(|| {
            let mut snapshot = self.active_profile_snapshot(workspace_id)?;
            if let Some(bot) = snapshot.profile.registration_id.as_deref() {
                let missing = || ProjectError::code("NOT_FOUND");
                let k = peer_store::matter::v10::MatterKernelV10::open_live(&self.data_home)
                    .map_err(|_| missing())?;
                let l = k
                    .logical_for_bot(workspace_id, bot)
                    .map_err(|_| missing())?
                    .ok_or_else(missing)?;
                if conversation.is_some_and(|id| {
                    id != l && Some(id) != snapshot.profile.agent_conversation_id.as_deref()
                }) {
                    return Err(missing());
                }
                let tx = k
                    .interaction_snapshot(workspace_id, bot, &l, None)
                    .map_err(|_| missing())?;
                let row = tx.message(message).map_err(|_| missing())?;
                let m = crate::vnext::conversation::message(workspace_id, row)
                    .filter(is_visible_bot_message)
                    .ok_or_else(missing)?;
                snapshot.check()?;
                return peer_store::public_content_fragment(
                    &m, message, attachment, field, offset,
                )?
                .ok_or_else(missing);
            }
            if let Some(id) = conversation {
                self.scope_direct_snapshot(&mut snapshot, id)?;
            }
            let id = snapshot
                .profile
                .agent_conversation_id
                .as_deref()
                .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
            let fragment = self
                .conversations
                .interaction_reader(workspace_id, id, crate::bot_interactions::project)?
                .content_fragment(message, attachment, field, offset)?;
            snapshot.check()?;
            fragment.ok_or_else(|| ProjectError::code("NOT_FOUND"))
        })
    }

    fn interaction_card_facts(&self, workspace_id: &str) -> Result<Vec<Value>, ProjectError> {
        retry_version_changed(|| {
            let snapshot = self.active_profile_snapshot(workspace_id)?;
            if let Some(messages) = self.logical_summary(&snapshot.profile)? {
                snapshot.check()?;
                return Ok(messages);
            }
            let reader = self.interaction_reader(&snapshot.profile)?;
            let facts = reader
                .map(|reader| reader.card_facts())
                .transpose()?
                .unwrap_or_default();
            snapshot.check()?;
            Ok(facts)
        })
    }

    fn read_parent_messages(&self, conv_id: Option<&str>) -> Result<Vec<Value>, ProjectError> {
        let Some(cid) = conv_id.filter(|s| !s.is_empty()) else {
            return Ok(Vec::new());
        };
        match self
            .conversations
            .read_committed(cid, None, 8 * 1024 * 1024)
        {
            Ok(s) => Ok(s.history.messages),
            Err(peer_store::StoreError::NotFound) => Ok(Vec::new()),
            Err(peer_store::StoreError::HistoryLimit) => {
                match self
                    .conversations
                    .read_conversation_window(cid, None, None, true)
                {
                    Ok(Some(page)) => Ok(page["window"].as_array().cloned().unwrap_or_default()),
                    Ok(None) => Ok(Vec::new()),
                    Err(e) => Err(e.into()),
                }
            }
            Err(e) => Err(e.into()),
        }
    }

    fn resolve_process_messages(
        messages: Vec<Value>,
        cards: &[Value],
        process_for: &str,
    ) -> (Vec<Value>, Option<String>) {
        let card = cards
            .iter()
            .find(|c| c["cardId"].as_str() == Some(process_for));
        let card_turn_id = card
            .and_then(|c| c["refs"]["turnId"].as_str())
            .filter(|s| !s.is_empty());
        let card_kind = card.and_then(|c| c["kind"].as_str());

        let target_idx = messages
            .iter()
            .position(|m| m["id"].as_str() == Some(process_for) && message_kind(m) != "agent_turn")
            .or_else(|| {
                card_turn_id.and_then(|tid| {
                    messages.iter().position(|m| {
                        m["turnId"].as_str() == Some(tid)
                            && m["card"].as_str().is_some()
                            && m["card"].as_str() == card_kind
                    })
                })
            })
            .or_else(|| {
                messages.iter().rposition(|m| {
                    m["turnId"].as_str() == Some(process_for) && message_kind(m) != "agent_turn"
                })
            })
            .or_else(|| {
                messages
                    .iter()
                    .position(|m| m["id"].as_str() == Some(process_for))
            });

        let mut turn_idx = target_idx.and_then(|ti| {
            messages[ti]["turnId"]
                .as_str()
                .filter(|s| !s.is_empty())
                .and_then(|tid| {
                    messages.iter().position(|m| {
                        m["id"].as_str() == Some(tid) && message_kind(m) == "agent_turn"
                    })
                })
        });

        if let Some(ti) = target_idx
            && message_kind(&messages[ti]) == "agent_reply"
            && messages[ti]["turnId"].as_str().is_none_or(str::is_empty)
        {
            turn_idx = None;
            for (idx, m) in messages.iter().enumerate() {
                if idx == ti {
                    break;
                }
                let k = message_kind(m);
                if k == "user_input" {
                    turn_idx = None;
                } else if k == "agent_turn" {
                    turn_idx = Some(idx);
                }
            }
        }

        let process_message_id =
            target_idx.and_then(|ti| messages[ti]["id"].as_str().map(str::to_owned));
        let narrowed = messages
            .into_iter()
            .enumerate()
            .filter(|(idx, _)| Some(*idx) == target_idx || Some(*idx) == turn_idx)
            .map(|(_, m)| m)
            .collect();
        (narrowed, process_message_id)
    }

    fn decorate_page_message(
        &self,
        message: &Value,
        workspace_id: &str,
        by_card: &HashMap<&str, &Value>,
        by_reply: &HashMap<&str, Vec<&Value>>,
        sessions_cache: &mut Option<HashMap<String, Value>>,
    ) -> Value {
        let mut out = message.clone();
        let kind = message_kind(message);
        if kind == "agent_turn" {
            crate::runner::hydrate_agent_turn_record(&self.data_home, workspace_id, &mut out);
        }
        let Some(obj) = out.as_object_mut() else {
            return out;
        };
        let msg_id = message["id"].as_str().unwrap_or("");

        let has_sources = message["sources"].as_array().is_some_and(|a| !a.is_empty());
        let has_states = message["meta"]
            .get("sessionStates")
            .is_some_and(|v| !v.is_null() && v != false);
        if kind == "agent_reply" && (has_sources || has_states) {
            let map = sessions_cache.get_or_insert_with(|| {
                crate::session_projection::list_sessions_projected(
                    &self.data_home,
                    Some(workspace_id),
                    None,
                    None,
                    None,
                    None,
                )
                .into_iter()
                .filter_map(|s| {
                    let id = s["sessionId"]
                        .as_str()
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned)?;
                    Some((id, s))
                })
                .collect()
            });
            let src_arr = message["sources"]
                .as_array()
                .or_else(|| message["meta"]["sources"].as_array());
            let mut seen_sids = HashSet::new();
            let mut refreshed_states = Vec::new();
            if let Some(arr) = src_arr {
                for sid in arr
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    if !seen_sids.insert(sid) {
                        continue;
                    }
                    if refreshed_states.len() >= 20 {
                        break;
                    }
                    if let Some(session) = map.get(sid) {
                        let mut st = serde_json::Map::new();
                        st.insert("sessionId".into(), json!(sid));
                        st.insert("status".into(), session["status"].clone());
                        if let Some(sr) =
                            session["sourceRevision"].as_str().filter(|s| !s.is_empty())
                        {
                            st.insert("sourceRevision".into(), json!(sr));
                        }
                        if let Some(orv) = session["observationRevision"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                        {
                            st.insert("observationRevision".into(), json!(orv));
                        }
                        refreshed_states.push(Value::Object(st));
                    }
                }
            }
            let mut meta_obj = message["meta"].as_object().cloned().unwrap_or_default();
            meta_obj.insert("sessionStates".into(), Value::Array(refreshed_states));
            obj.insert("meta".into(), Value::Object(meta_obj));
        }

        let has_cards = message
            .get("cards")
            .is_some_and(|v| !v.is_null() && v != false);
        let reply_cards = if kind == "agent_reply" {
            by_reply.get(msg_id)
        } else {
            None
        };
        if has_cards || reply_cards.is_some() {
            let mut merged: Vec<Value> = Vec::new();
            let mut index_by_id: HashMap<String, usize> = HashMap::new();
            if let Some(existing) = message["cards"].as_array() {
                for c in existing {
                    let Some(cid) = c["cardId"].as_str() else {
                        continue;
                    };
                    let val = by_card.get(cid).copied().unwrap_or(c).clone();
                    if let Some(&pos) = index_by_id.get(cid) {
                        merged[pos] = val;
                    } else {
                        index_by_id.insert(cid.to_owned(), merged.len());
                        merged.push(val);
                    }
                }
            }
            if let Some(rcs) = reply_cards {
                for &rc in rcs {
                    let Some(cid) = rc["cardId"].as_str() else {
                        continue;
                    };
                    if let Some(&pos) = index_by_id.get(cid) {
                        merged[pos] = rc.clone();
                    } else {
                        index_by_id.insert(cid.to_owned(), merged.len());
                        merged.push(rc.clone());
                    }
                }
            }
            obj.insert("cards".into(), Value::Array(merged));
        }

        out
    }

    /// Only the conversations read path may project this payload.
    pub fn pending_input_projection(
        &self,
        workspace_id: &str,
        thread: &ConversationThreadTarget,
    ) -> Value {
        self.project_pending_inputs(workspace_id, thread, true)
    }

    fn project_pending_inputs(
        &self,
        workspace_id: &str,
        thread: &ConversationThreadTarget,
        verify_on_miss: bool,
    ) -> Value {
        self.project_pending_inputs_until(
            workspace_id,
            thread,
            verify_on_miss,
            Instant::now() + REBUILD_WAIT,
        )
    }

    fn project_pending_inputs_until(
        &self,
        workspace_id: &str,
        thread: &ConversationThreadTarget,
        verify_on_miss: bool,
        deadline: Instant,
    ) -> Value {
        match self.read_pending_inputs_until(workspace_id, thread, verify_on_miss, deadline) {
            Ok((rows, total)) => json!({
                "pendingInputsTruncated": total > rows.len(),
                "pendingInputs": rows,
                "pendingInputsTotal": total,
            }),
            Err(error) => pending_inputs_failure(&error),
        }
    }

    fn read_pending_inputs_until(
        &self,
        workspace_id: &str,
        thread: &ConversationThreadTarget,
        verify_on_miss: bool,
        deadline: Instant,
    ) -> Result<(Vec<Value>, usize), ProjectError> {
        read_settling(deadline, || {
            retry_version_changed(|| {
                self.read_pending_inputs_once(workspace_id, thread, verify_on_miss)
            })
        })
    }

    fn read_pending_inputs_once(
        &self,
        workspace_id: &str,
        thread: &ConversationThreadTarget,
        verify_on_miss: bool,
    ) -> Result<(Vec<Value>, usize), ProjectError> {
        const LIMIT: usize = 50;
        const PREVIEW_CHARS: usize = 4_096;
        let snapshot = self.active_profile_snapshot(workspace_id)?;
        let mut queued: Vec<_> = InputQueue::new(&self.data_home)
            .display_unread(workspace_id)?
            .into_iter()
            .filter(|row| &row.thread_target == thread)
            .collect();
        if queued.is_empty() {
            snapshot.check()?;
            return Ok((Vec::new(), 0));
        }
        if let Some(parent) = &snapshot.profile.agent_conversation_id {
            let ids: HashSet<_> = queued.iter().map(|row| row.input_id.as_str()).collect();
            let reader = self.conversations.interaction_reader(
                workspace_id,
                thread.conversation(parent),
                crate::bot_interactions::project,
            );
            match reader {
                Ok(reader) => {
                    let present = reader.delivered(&ids, verify_on_miss)?;
                    queued.retain(|row| !present.contains(&row.input_id));
                }
                Err(StoreError::NotFound) => {}
                Err(error) => return Err(error.into()),
            }
        }
        snapshot.check()?;
        let total = queued.len();
        let rows = queued
            .into_iter()
            .skip(total.saturating_sub(LIMIT))
            .map(|row| {
                let mut chars = row.conversation_text().chars();
                let mut text: String = chars.by_ref().take(PREVIEW_CHARS).collect();
                if chars.next().is_some() {
                    text.push('…');
                }
                json!({
                    "inputId": row.input_id,
                    "createdAt": row.created_at,
                    "text": text,
                    "threadTarget": thread,
                    "surface": row.surface,
                })
            })
            .collect();
        Ok((rows, total))
    }

    /// Canonical readConversation entry point serving default paginated view, `view: "cards"`,
    /// `view: "interactions"` (coordination-isolated), and `processFor` trace drilldown.
    pub fn read_conversation(&self, workspace_id: &str, opts: &ReadConversationOptions) -> Value {
        self.read_conversation_with_turns(workspace_id, opts, &mut Default::default())
    }
    pub fn read_conversation_with_turns(
        &self,
        workspace_id: &str,
        opts: &ReadConversationOptions,
        quiet: &mut peer_store::QuietWindow,
    ) -> Value {
        if let Some(pf) = opts.process_for.as_deref()
            && (pf.trim().is_empty() || pf.encode_utf16().count() > 500 || opts.presentation_only)
        {
            return json!({"ok":false,"code":"INVALID_INPUT"});
        }
        let mut logical_page = None;
        if let Some(profile) = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            && let Some(bot) = profile.registration_id.as_deref()
        {
            use peer_store::matter::v10::MatterKernelV10;
            let Ok(k) = MatterKernelV10::open_live(&self.data_home) else {
                return json!({"ok":false,"code":"MATTER_STORE_UNAVAILABLE"});
            };
            let Ok(Some(l)) = k.logical_for_bot(workspace_id, bot) else {
                return json!({"ok":false,"code":"NOT_FOUND"});
            };
            let requested = opts.conversation_id.as_deref();
            if requested == Some(&l)
                || requested.is_none()
                || requested == profile.agent_conversation_id.as_deref()
            {
                if opts.view.as_deref() == Some("interactions") && opts.process_for.is_none() {
                    let mut page = crate::vnext::conversation::interactions(
                        &self.data_home,
                        &k,
                        crate::vnext::projection::Main {
                            workspace: workspace_id,
                            bot,
                            logical: &l,
                        },
                        opts,
                        quiet,
                    );
                    if page["ok"] == true
                        && opts.before.is_none()
                        && !profile.is_global()
                        && profile.familiarize.is_none()
                    {
                        page["familiarizeOffer"] = json!(default_familiarize_offer());
                    }
                    return page;
                }
                if opts.view.as_deref() != Some("cards") || opts.process_for.is_some() {
                    let page = crate::vnext::conversation::window(
                        &k,
                        crate::vnext::projection::Main {
                            workspace: workspace_id,
                            bot,
                            logical: &l,
                        },
                        opts,
                        quiet,
                    );
                    if page["ok"] != true
                        || opts.process_for.is_some()
                        || page["status"] == "unchanged"
                    {
                        return page;
                    }
                    logical_page = Some(page);
                }
            }
        }
        let before = opts.before.as_deref().filter(|s| !s.is_empty());

        if opts.process_for.is_none() && opts.view.as_deref() == Some("interactions") {
            let size = opts.limit.filter(|&l| l > 0).unwrap_or(50).min(100);
            let thread = opts
                .conversation_id
                .as_deref()
                .and_then(|id| {
                    self.profiles.read(workspace_id).map(|profile| {
                        crate::host::conversation_runtime::thread_target(&profile, id)
                    })
                })
                .unwrap_or(ConversationThreadTarget::MainChat);
            let deadline = Instant::now() + REBUILD_WAIT;
            let pending = before
                .is_none()
                .then(|| self.project_pending_inputs_until(workspace_id, &thread, false, deadline));
            let mut result = match self.read_interaction_window_until(
                workspace_id,
                size,
                before,
                opts,
                false,
                deadline,
            ) {
                Ok(page) => {
                    *quiet = page.quiet;
                    use peer_store::InteractionChange;
                    match page.change {
                        InteractionChange::Unchanged => json!({
                            "ok": true, "status": "unchanged", "sourceVersion": page.window_source_version,
                        }),
                        InteractionChange::Window
                        | InteractionChange::Refresh
                        | InteractionChange::Delta { .. } => {
                            let mut out = json!({
                                "ok": true,
                                "messages": page.messages,
                                "nextCursor": page.next_cursor,
                                "sourceVersion": page.window_source_version,
                            });
                            if let Some(offer) = page.familiarize_offer {
                                out["familiarizeOffer"] = json!(offer);
                            }
                            match page.change {
                                InteractionChange::Refresh => out["status"] = json!("refresh"),
                                InteractionChange::Delta {
                                    base_source_version,
                                    ..
                                } => {
                                    out["status"] = json!("delta");
                                    out["baseSourceVersion"] = json!(base_source_version);
                                    out["hasMore"] = json!(!out["nextCursor"].is_null());
                                }
                                _ => {}
                            }
                            out
                        }
                    }
                }
                Err(err) if err.code == "NOT_FOUND" => {
                    return json!({ "ok": false, "code": err.code });
                }
                Err(err) => {
                    json!({
                        "ok": false,
                        "code": err.code,
                        "availability": interaction_availability(err.code),
                    })
                }
            };
            if let Some(Value::Object(pending)) = pending {
                result.as_object_mut().unwrap().extend(pending);
            }
            return result;
        }

        if opts.process_for.is_none() && opts.view.as_deref() == Some("cards") {
            let parent_messages = match self.interaction_card_facts(workspace_id) {
                Ok(rows) => rows,
                Err(err) if err.code == "NOT_FOUND" => {
                    return json!({ "ok": false, "code": err.code });
                }
                Err(err) => return json!({ "ok": false, "cards": [], "code": err.code }),
            };
            return match cards::project_workspace_cards(
                &self.data_home,
                workspace_id,
                &parent_messages,
                &now_iso(),
            ) {
                Ok(projected) => json!({ "ok": true, "cards": projected }),
                Err(err) => json!({ "ok": false, "cards": [], "code": err.code }),
            };
        }

        let Some(profile) = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
        else {
            return json!({ "ok": false, "code": "NOT_FOUND" });
        };
        if let Some(pf) = opts.process_for.as_deref()
            && (pf.trim().is_empty() || pf.encode_utf16().count() > 500 || opts.presentation_only)
        {
            return json!({ "ok": false, "code": "INVALID_INPUT" });
        }

        let parent_messages = if let Some(page) = logical_page.as_mut() {
            page["messages"]
                .as_array_mut()
                .map(std::mem::take)
                .unwrap_or_default()
        } else {
            let conversation = if let Some(id) = opts.conversation_id.as_deref() {
                match self.conversations.read_metadata(id) {
                    Ok(snapshot)
                        if snapshot.metadata.as_ref().is_some_and(|meta| {
                            crate::runtime_binding::direct_conversation_owned(&profile, id, meta)
                        }) =>
                    {
                        Some(id)
                    }
                    _ => return json!({"ok":false,"code":"NOT_FOUND"}),
                }
            } else {
                profile.agent_conversation_id.as_deref()
            };
            match self.read_parent_messages(conversation) {
                Ok(msgs) => msgs,
                Err(err) => return json!({ "ok": false, "code": err.code }),
            }
        };

        let projected_cards = match cards::project_workspace_cards(
            &self.data_home,
            workspace_id,
            &parent_messages,
            &now_iso(),
        ) {
            Ok(c) => c,
            Err(err) => return json!({ "ok": false, "code": err.code }),
        };

        let mut process_message_id: Option<String> = None;
        let filtered: Vec<Value> = if let Some(pf) = opts.process_for.as_deref() {
            let (narrowed, pmid) =
                Self::resolve_process_messages(parent_messages, &projected_cards, pf);
            process_message_id = pmid;
            narrowed
        } else {
            let allowed: Option<HashSet<&str>> = opts
                .kinds
                .as_ref()
                .map(|ks| ks.iter().map(String::as_str).collect());
            parent_messages
                .into_iter()
                .filter(|m| {
                    if let Some(set) = allowed.as_ref() {
                        set.contains(message_kind(m))
                    } else {
                        is_visible_bot_message(m) || message_kind(m) == "agent_turn"
                    }
                })
                .collect()
        };

        let size = opts.limit.filter(|&l| l > 0).unwrap_or(50).min(100);
        let mut start = 0usize;
        let mut end = filtered.len();
        if let Some(cursor) = before.filter(|_| logical_page.is_none()) {
            let idx = filtered
                .iter()
                .position(|m| m["id"].as_str() == Some(cursor));
            if opts.latest {
                end = idx.unwrap_or(filtered.len());
            } else {
                start = idx.map_or(0, |i| i + 1);
            }
        }
        if opts.latest {
            start = end.saturating_sub(size);
        }

        let mut by_card: HashMap<&str, &Value> = HashMap::new();
        let mut by_reply: HashMap<&str, Vec<&Value>> = HashMap::new();
        for card in &projected_cards {
            if let Some(cid) = card["cardId"].as_str().filter(|s| !s.is_empty()) {
                by_card.insert(cid, card);
            }
            if let Some(rid) = card["refs"]["replyMessageId"]
                .as_str()
                .filter(|s| !s.is_empty())
            {
                by_reply.entry(rid).or_default().push(card);
            }
        }

        let slice_end = if opts.latest {
            end
        } else {
            (start + size).min(filtered.len())
        };
        let mut sessions_cache: Option<HashMap<String, Value>> = None;
        let mut page: Vec<Value> = filtered[start..slice_end]
            .iter()
            .map(|m| {
                self.decorate_page_message(
                    m,
                    workspace_id,
                    &by_card,
                    &by_reply,
                    &mut sessions_cache,
                )
            })
            .collect();

        let next_cursor: Value = if opts.latest {
            if start > 0 {
                page.first()
                    .and_then(|m| m["id"].as_str())
                    .map(|s| json!(s))
                    .unwrap_or(Value::Null)
            } else {
                Value::Null
            }
        } else if start + size < filtered.len() {
            page.last()
                .and_then(|m| m["id"].as_str())
                .map(|s| json!(s))
                .unwrap_or(Value::Null)
        } else {
            Value::Null
        };

        if before.is_none() && opts.process_for.is_none() {
            let mut present: HashSet<&str> = HashSet::new();
            for m in &filtered {
                if let Some(arr) = m["cards"].as_array() {
                    for c in arr {
                        if let Some(cid) = c["cardId"].as_str() {
                            present.insert(cid);
                        }
                    }
                }
            }
            for card in &projected_cards {
                let cid = card["cardId"].as_str().unwrap_or("");
                let has_reply = card["refs"]["replyMessageId"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty());
                if !has_reply
                    && !present.contains(cid)
                    && card["resolvedState"].as_str() != Some("resolved")
                {
                    page.push(json!({
                        "id": cid,
                        "role": "assistant",
                        "kind": "system_card",
                        "content": "",
                        "cards": [card],
                    }));
                }
            }
        }

        let active_reply_question_id = projected_cards
            .iter()
            .find(|c| {
                c["kind"].as_str() == Some("question")
                    && c["resolvedState"].as_str() != Some("resolved")
                    && c["refs"]["replyMessageId"]
                        .as_str()
                        .is_some_and(|s| !s.is_empty())
            })
            .and_then(|c| c["refs"]["replyMessageId"].as_str())
            .map(|s| json!(s))
            .unwrap_or(Value::Null);

        let mut out = json!({
            "ok": true,
            "messages": page,
            "nextCursor": next_cursor,
            "activeReplyQuestionId": active_reply_question_id,
        });
        if let Some(original) = logical_page {
            for key in [
                "nextCursor",
                "hasMore",
                "sourceVersion",
                "conversationId",
                "logicalConversationId",
            ] {
                out[key] = original[key].clone();
            }
        }
        if let Some(map) = out.as_object_mut() {
            if opts.process_for.is_some() {
                map.insert("processMessageId".into(), json!(process_message_id));
            } else if before.is_none() && (!profile.is_global() && profile.familiarize.is_none()) {
                map.insert(
                    "familiarizeOffer".into(),
                    json!(default_familiarize_offer()),
                );
            }
        }
        out
    }

    // Never infer an identity from a directory name. Recheck the source after
    // joining registration facts so a concurrent profile swap cannot mix eras.
    fn roster_candidate_with_map(
        &self,
        id: &str,
        logical_map: &LogicalBotMapCell,
    ) -> Result<Option<BotProfile>, ProjectError> {
        retry_version_changed(|| {
            if crate::global_bot::bootstrap_incomplete(&self.data_home, id) {
                return Ok(None);
            }
            let Some(profile) = self.profiles.read_strict_cached(id)? else {
                if self.registry.get(id)?.is_some() {
                    return Err(ProjectError::code("PROFILE_MISSING"));
                }
                return Ok(None);
            };
            if !profile.is_active() {
                return Ok(None);
            }
            if let Some(bot) = &profile.registration_id {
                let map = logical_map
                    .get_or_init(|| {
                        peer_store::matter::v10::MatterKernelV10::logical_for_bots_all_cached(
                            &self.data_home,
                        )
                        .ok()
                    })
                    .as_ref()
                    .ok_or_else(|| ProjectError::code("MATTER_STORE_UNAVAILABLE"))?;
                if !map.contains_key(&(id.to_owned(), bot.clone())) {
                    return Err(ProjectError::code("REGISTRATION_CONFLICT"));
                }
            }
            Ok(Some(profile))
        })
    }

    fn roster_candidate(
        &self,
        id: &str,
        kernel: &std::cell::OnceCell<Option<peer_store::matter::v10::MatterKernelV10>>,
    ) -> Result<Option<BotProfile>, ProjectError> {
        retry_version_changed(|| {
            if crate::global_bot::bootstrap_incomplete(&self.data_home, id) {
                return Ok(None);
            }
            let Some((profile, revision)) = self.profiles.read_strict_with_revision(id)? else {
                if self.registry.get(id)?.is_some() {
                    return Err(ProjectError::code("PROFILE_MISSING"));
                }
                return Ok(None);
            };
            if !profile.is_active() {
                return Ok(None);
            }
            if let Some(bot) = &profile.registration_id {
                kernel
                    .get_or_init(|| {
                        peer_store::matter::v10::MatterKernelV10::open_live_readonly(
                            &self.data_home,
                        )
                        .ok()
                    })
                    .as_ref()
                    .ok_or_else(|| ProjectError::code("MATTER_STORE_UNAVAILABLE"))?
                    .logical_for_bot(id, bot)
                    .map_err(|_| ProjectError::code("MATTER_STORE_UNAVAILABLE"))?
                    .ok_or_else(|| ProjectError::code("REGISTRATION_CONFLICT"))?;
                let path = self.profiles.profile_file(id);
                let snapshot = ProfileSnapshot {
                    profile,
                    path,
                    revision,
                };
                snapshot.check()?;
                return Ok(Some(snapshot.profile));
            }
            Ok(Some(profile))
        })
    }

    pub fn initial_roster(&self) -> Result<(Vec<BotListItem>, usize), ProjectError> {
        let mut items = Vec::new();
        let mut isolated = 0;
        let logical_map = std::cell::OnceCell::new();
        for id in self.profiles.list_workspace_ids() {
            match self.roster_candidate_with_map(&id, &logical_map) {
                Ok(Some(profile)) => items.push(project_bot_list_item(
                    self.presented_profile_with_map(profile, &logical_map),
                    None,
                    &[],
                    &[],
                    None,
                )),
                Ok(None) => (),
                Err(error) => {
                    isolated += 1;
                    eprintln!("initial_roster isolated project code={}", error.code);
                }
            }
        }
        if items.is_empty() {
            return Err(ProjectError::code("ROSTER_UNAVAILABLE"));
        }
        Ok((sort_bot_list(items), isolated))
    }
    pub fn project_rows(
        &self,
        sessions_by_workspace: &HashMap<String, Vec<BotListSession>>,
    ) -> Vec<BotRowProjection> {
        let cache = || self.histories.lock().unwrap_or_else(|e| e.into_inner());
        let history_index = std::cell::OnceCell::new();
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        let kernel = std::cell::OnceCell::new();
        let mut rows = Vec::new();
        for workspace in self.profiles.list_workspace_ids() {
            let Ok(Some(profile)) = self.roster_candidate(&workspace, &kernel) else {
                continue;
            };
            if profile.registration_id.is_some() {
                rows.push(
                    self.catalog_row(&kernel, profile, sessions_by_workspace, now_ms)
                        .0,
                );
                continue;
            }
            let profile = self.presented_profile(profile);
            let id = Self::summary_conversation_id(&profile).unwrap_or("");
            let key = (workspace.clone(), id.to_owned());
            let index = history_index.get_or_init(|| self.conversations.full_history_index().ok());
            let stamp = index
                .as_ref()
                .filter(|i| i.contains(id))
                .and_then(|_| self.conversations.history_body_revision(id).ok());
            let cached = stamp.as_ref().and_then(|s| cache().get(&key, s, |_| true));
            let facts = cached.unwrap_or_else(|| {
                let indexed = index
                    .as_ref()
                    .and_then(|i| i.read(&self.conversations, id).ok().flatten());
                let complete = indexed.as_ref().is_some_and(|h| h.read_complete);
                let messages = indexed
                    .map(|h| h.messages)
                    .unwrap_or_else(|| self.summary_messages(&profile, |_| Ok(None)));
                let facts = Arc::new(DirectoryFacts::from_history(
                    &self.data_home,
                    &workspace,
                    messages,
                ));
                if complete
                    && let Some(stamp) = stamp
                    && self.conversations.history_body_revision(id).as_ref() == Ok(&stamp)
                {
                    let bytes = if facts.cards.is_empty() {
                        512
                    } else {
                        stamp
                            .iter()
                            .map(|f| f.size() as usize)
                            .sum::<usize>()
                            .saturating_mul(16)
                    };
                    cache().insert(
                        key,
                        stamp,
                        Arc::clone(&facts),
                        bytes.saturating_add(ROW_INPUT_BUDGET * 8),
                    );
                }
                facts
            });
            rows.push(self.project_row_inputs(
                profile,
                &facts.cards,
                facts.head.as_ref(),
                sessions_by_workspace,
                now_ms,
                Some(&facts.row),
            ));
        }
        cache().finish_pass();
        rows
    }

    /// Let search reuse the same authorized history that was read for each row.
    pub fn project_rows_with_history(
        &self,
        sessions_by_workspace: &HashMap<String, Vec<BotListSession>>,
        mut observe: impl FnMut(&str, Vec<Value>),
    ) -> Vec<BotRowProjection> {
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        let reader = self.conversations.indexed_full_message_reader();
        let kernel = std::cell::OnceCell::new();
        let mut out = Vec::new();
        for workspace_id in self.profiles.list_workspace_ids() {
            let Some(profile) = self.profiles.read(&workspace_id) else {
                continue;
            };
            if !profile.is_active()
                || crate::global_bot::bootstrap_incomplete(&self.data_home, &workspace_id)
            {
                continue;
            }
            if profile.registration_id.is_some() {
                let (row, messages) =
                    self.catalog_row(&kernel, profile, sessions_by_workspace, now_ms);
                out.push(row);
                observe(&workspace_id, messages);
                continue;
            }
            let messages = self.summary_messages(&profile, &reader);
            out.push(self.project_row(profile, &messages, sessions_by_workspace, now_ms));
            observe(&workspace_id, messages);
        }
        out
    }

    pub fn filter_projected_rows(
        rows: Vec<BotRowProjection>,
        query: Option<&str>,
        needs_you_only: bool,
    ) -> (Vec<BotListItem>, Vec<BotListItem>) {
        let q = query
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty());
        let mut catalog = Vec::with_capacity(rows.len());
        let mut matched = Vec::new();
        for row in rows {
            let needs_you_ok = !needs_you_only || row.item.state.needs_you > 0;
            let text_ok = match q.as_ref() {
                None => true,
                Some(text) => {
                    row.item.profile.display_name.to_lowercase().contains(text)
                        || row.item.preview.to_lowercase().contains(text)
                        || row.titles.iter().any(|t| t.to_lowercase().contains(text))
                }
            };
            if needs_you_ok && text_ok {
                matched.push(row.item.clone());
            }
            catalog.push(row.item);
        }
        (sort_bot_list(matched), sort_bot_list(catalog))
    }

    pub fn query_items(
        &self,
        sessions_by_workspace: &HashMap<String, Vec<BotListSession>>,
        query: Option<&str>,
        needs_you_only: bool,
    ) -> Vec<BotListItem> {
        let rows = self.project_rows(sessions_by_workspace);
        Self::filter_projected_rows(rows, query, needs_you_only).0
    }

    pub fn list(
        &self,
        sessions_by_workspace: &HashMap<String, Vec<BotListSession>>,
    ) -> Vec<BotListItem> {
        self.query_items(sessions_by_workspace, None, false)
    }

    pub fn get_bot(
        &self,
        workspace_id: &str,
        sessions_by_workspace: &HashMap<String, Vec<BotListSession>>,
    ) -> Result<BotDetail, ProjectError> {
        if !is_valid_workspace_id(workspace_id) {
            return Err(ProjectError::code("INVALID_WORKSPACE"));
        }
        retry_version_changed(|| self.get_bot_once(workspace_id, sessions_by_workspace))
    }

    fn get_bot_once(
        &self,
        workspace_id: &str,
        sessions_by_workspace: &HashMap<String, Vec<BotListSession>>,
    ) -> Result<BotDetail, ProjectError> {
        let snapshot = self.profile_snapshot(workspace_id)?;
        if !snapshot.profile.is_active() {
            snapshot.check()?;
            return Err(ProjectError::code("ARCHIVED"));
        }
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        if snapshot.profile.registration_id.is_some() {
            let k = peer_store::matter::v10::MatterKernelV10::open_live(&self.data_home)
                .map_err(|_| ProjectError::code("MATTER_STORE_UNAVAILABLE"))?;
            let facts = Self::read_summary(&k, &snapshot.profile)?;
            let (row, _) = self.summary_row(
                snapshot.profile.clone(),
                facts,
                sessions_by_workspace,
                now_ms,
            );
            snapshot.check()?;
            return Ok(BotDetail {
                profile: row.item.profile.clone(),
                item: row.item,
                path: self.workspace_path(workspace_id),
            });
        }
        let presented = self.presented_profile(snapshot.profile.clone());
        let read_profile = Self::profile_for_summary_read(&presented);
        let reader = self.interaction_reader(&read_profile)?;
        let facts = reader
            .as_ref()
            .map(|reader| reader.directory_facts())
            .transpose()?
            .unwrap_or_default();
        snapshot.check()?;
        let last_message = facts.activity.as_ref().map(|head| {
            let mut activity = project_bot_list_message(head);
            if activity.text.is_empty()
                && let Some(preview) = &facts.preview
            {
                let preview = project_bot_list_message(preview);
                activity.text = preview.text;
                activity.preview_card = preview.preview_card;
            }
            activity
        });
        let row = self.project_row_with_preview(
            presented.clone(),
            &facts.cards,
            last_message.as_ref(),
            sessions_by_workspace,
            now_ms,
        );
        Ok(BotDetail {
            item: row.item,
            path: self.workspace_path(workspace_id),
            profile: presented,
        })
    }

    pub fn list_attention(
        &self,
        workspace_id: Option<&str>,
        sessions_by_workspace: &HashMap<String, Vec<BotListSession>>,
    ) -> Result<Vec<AttentionItem>, ProjectError> {
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        if let Some(ws) = workspace_id {
            if !is_valid_workspace_id(ws) {
                return Err(ProjectError::code("NOT_FOUND"));
            }
            let Some(profile) = self.profiles.read(ws).filter(BotProfile::is_active) else {
                return Err(ProjectError::code("NOT_FOUND"));
            };
            if profile.registration_id.is_some() {
                let k = peer_store::matter::v10::MatterKernelV10::open_live(&self.data_home)
                    .map_err(|_| ProjectError::code("MATTER_STORE_UNAVAILABLE"))?;
                let facts = Self::read_summary(&k, &profile)?;
                return Ok(self
                    .summary_row(profile, facts, sessions_by_workspace, now_ms)
                    .0
                    .attention);
            }
            let messages = self.summary_messages_for_profile(&profile);
            return Ok(self
                .project_row(profile, &messages, sessions_by_workspace, now_ms)
                .attention);
        }
        Ok(self
            .project_rows(sessions_by_workspace)
            .into_iter()
            .flat_map(|row| row.attention)
            .collect())
    }

    pub fn find_active_bot_for_path(&self, workspace_path: &str) -> Option<BotProfile> {
        let entry = self.registry.find_by_path(workspace_path).ok()??;
        let profile = self.profiles.read(&entry.workspace_id)?;
        profile.is_active().then_some(profile)
    }

    pub fn question_state(&self, workspace_id: &str, question_id: &str) -> Option<QuestionState> {
        let profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)?;
        let bot = profile.registration_id?;
        let k = peer_store::matter::v10::MatterKernelV10::open_live(&self.data_home).ok()?;
        let l = k.logical_for_bot(workspace_id, &bot).ok()??;
        let facts = k
            .read_question_facts(workspace_id, &bot, &l, question_id)
            .ok()?
            .into_iter()
            .map(|row| crate::vnext::conversation::message(workspace_id, row))
            .collect::<Option<Vec<_>>>()?;
        project_reply_questions(&facts, parse_iso_ms(&now_iso())?)
            .get(question_id)
            .map(|s| s.state)
    }
}

#[cfg(test)]
fn interleave_read() {
    INTERACTION_READ_INTERLEAVE.with(|slot| {
        if let Some(write) = slot.borrow_mut().take() {
            write();
        }
    });
}

#[cfg(test)]
thread_local! {
    static INTERACTION_READ_INTERLEAVE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CreateBotProfile;
    use peer_store::NewProjectConversation;
    use std::io::Write;
    use tempfile::tempdir;

    #[test]
    fn unavailable_preview_replaces_raw_and_legacy_text_with_bounded_facts() {
        use serde_json::json;
        let mut msg = json!({"kind":"system_card","card":"agent_unavailable","content":"runtime_protocol_timeout",
        "meta":{"errorCode":"runtime_protocol_timeout","diagnostic":{
            "timeout":{"method":"session/load","phase":"response","budget_ms":15000,"elapsed_ms":15002,"stderr":"secret"},
            "restoreTimeout":{"method":"stderr secret","phase":"write","budget_ms":1,"elapsed_ms":1}
        }}});
        let row = project_bot_list_message(&msg);
        assert_eq!(row.text, "Agent unavailable");
        assert_eq!(
            json!(row.preview_card),
            json!({"kind":"agent_unavailable","errorCode":"runtime_protocol_timeout",
            "timeout":{"method":"session/load","phase":"response","budgetMs":15000,"elapsedMs":15002}})
        );
        msg["meta"]["diagnostic"]["restoreTimeout"]["method"] = json!("session/resume");
        assert_eq!(
            json!(project_bot_list_message(&msg).preview_card)["restoreTimeout"],
            json!({"method":"session/resume","phase":"write","budgetMs":1,"elapsedMs":1})
        );
        msg["card"] = Value::Null;
        msg["cards"] = json!([{"kind":"agent_unavailable"}]);
        msg["content"] = json!("ACP 暂时不可用。 / ACP is unavailable");
        msg["meta"]["diagnostic"] = Value::Null;
        let old = project_bot_list_message(&msg);
        assert_eq!(old.text, row.text);
        assert_eq!(
            json!(old.preview_card),
            json!({"kind":"agent_unavailable","errorCode":"runtime_protocol_timeout"})
        );
        msg["meta"]["errorCode"] = json!("stderr secret");
        assert_eq!(
            json!(project_bot_list_message(&msg).preview_card),
            json!({"kind":"agent_unavailable","errorCode":"agent_unavailable"})
        );
    }

    #[test]
    fn structured_preview_and_empty_card_fallback_match_list_and_get() {
        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", None).unwrap();
        let (entry, _) = host
            .bind_workspace(workspace.path(), Some("Preview"))
            .unwrap();
        let scope = &entry.workspace_id;
        let directory = BotDirectory::new(home.path());
        let inputs = [
            (
                json!({"role":"user","kind":"user_input","content":"original"}),
                "original",
                0,
                1,
            ),
            (
                json!({"kind":"system_card","cards":[{"kind":"unknown"}],"content":" "}),
                "original",
                1,
                2,
            ),
            (
                json!({"kind":"system_card","cards":[{"kind":"matter_run_failure","title":"Repair","number":10,"transition":"failed","failureStage":"preflight","failureSummary":"sensitive detail"}]}),
                "Execution failed to start · #10 Repair",
                1,
                3,
            ),
            (
                json!({"kind":"system_card","cards":[{"kind":"verdict"}]}),
                "Execution failed to start · #10 Repair",
                1,
                3,
            ),
            (
                json!({"kind":"system_card","cards":[{"kind":"matter_delivery","matterId":"m","activityId":"a"}],"content":""}),
                "Matter delivered",
                1,
                5,
            ),
            (
                json!({"kind":"system_card","content":"","attachments":[{"name":"report.md"}]}),
                "report.md",
                1,
                6,
            ),
            (
                json!({"kind":"system_card","content":" "}),
                "report.md",
                1,
                7,
            ),
        ];
        let empty = directory.get_bot(scope, &HashMap::new()).unwrap().item;
        assert!(empty.preview.is_empty());
        let mut history = Vec::new();
        for (index, (mut row, expected, unread, last)) in inputs.into_iter().enumerate() {
            let at = format!("2026-12-11T00:00:0{}.000Z", index + 1);
            row["createdAt"] = json!(at);
            row["id"] = json!(format!("preview-{index}"));
            if row["role"].is_null() {
                row["role"] = json!("assistant");
            }
            history.push(row);
            let snapshot = tempdir().unwrap();
            let profile = legacy_history(snapshot.path(), scope, &history);
            let directory = BotDirectory::new(snapshot.path());
            let list = directory
                .list(&HashMap::new())
                .into_iter()
                .find(|item| item.workspace_id == *scope)
                .unwrap();
            let get = directory.get_bot(scope, &HashMap::new()).unwrap().item;
            assert_eq!(list.preview, expected);
            assert_eq!(get.preview, expected);
            assert_eq!(list.last_preview_card, get.last_preview_card);
            assert_eq!(get.state.unread, unread);
            assert_eq!(
                get.last_active_at,
                format!("2026-12-11T00:00:0{last}.000Z")
                    .max(profile.updated_at.clone().unwrap_or_default())
            );
            assert!(
                !serde_json::to_string(&get.last_preview_card)
                    .unwrap()
                    .contains("sensitive detail")
            );
        }
    }

    #[test]
    fn repeated_host_failure_keeps_one_sidebar_activity_time_but_reads_the_latest_receipt() {
        let mut first = json!({
            "id": "failure-1", "kind": "system_card", "role": "assistant",
            "card": "agent_unavailable", "cards": [{"kind":"agent_unavailable"}],
            "replyTo": ["input-a"], "meta": {"errorCode":"BACKGROUND_VERSION_CHANGED"},
            "content": "Host failed", "createdAt": "2026-12-11T00:21:00.000Z",
        });
        let mut repeated = first.clone();
        repeated["id"] = json!("failure-2");
        repeated["createdAt"] = json!("2026-12-11T08:12:00.000Z");
        let summary = last_summary_message(&[first.clone(), repeated.clone()]).unwrap();
        assert_eq!(summary.activity_at.as_deref(), first["createdAt"].as_str());
        assert_eq!(summary.at, repeated["createdAt"].as_str().unwrap());
        assert_eq!(summary.count_unread, None);
        first["turnKind"] = json!("user");
        let separate = last_summary_message(&[first, repeated.clone()]).unwrap();
        assert_eq!(separate.activity_at, None);
        let reply = json!({"id":"reply","kind":"agent_reply","role":"assistant",
            "createdAt":"2026-12-11T08:49:00.000Z","content":"Delivered"});
        let newer = last_summary_message(&[repeated, reply]).unwrap();
        assert_eq!(newer.text, "Delivered");
        assert_eq!(newer.activity_at, None);
    }

    #[test]
    fn historical_host_failure_storm_fits_in_one_interaction_window() {
        let home = tempdir().unwrap();
        let ws = "storm";
        seed_root(home.path(), ws);
        let conversation = "root".to_owned();
        let store = ConversationStore::new(home.path());
        let directory = BotDirectory::new(home.path());
        let at = "2026-12-11T00:21:00.000Z";
        let body = home
            .path()
            .join("conversations")
            .join(format!("{conversation}.jsonl"));
        let index = home.path().join("conversations/index.jsonl");
        let mut metadata = store
            .read_metadata(&conversation)
            .unwrap()
            .metadata
            .unwrap();
        let report = |id: &str, turn: &str, code: &str| {
            json!({
                "kind": "system_card", "card": "agent_unavailable", "id": id, "turnId": turn,
                "role": "assistant", "replyTo": ["input-24"], "meta": {"errorCode": code},
                "cards": [{"kind": "agent_unavailable", "cardId": id}],
                "content": "Temporary host failure", "createdAt": at
            })
        };
        let mut file = std::io::BufWriter::new(fs::File::create(&body).unwrap());
        for i in 0..25 {
            let (role, kind) = if i % 2 == 0 {
                ("user", "user_input")
            } else {
                ("assistant", "agent_reply")
            };
            writeln!(
                file,
                "{}",
                json!({
                    "id": format!("input-{i}"), "kind": kind, "role": role,
                    "content": format!("fixture {i}"), "createdAt": at,
                })
            )
            .unwrap();
        }
        let mut acp = report("acp-denial", "real-attempt", "acp_permission_interrupted");
        acp["turnKind"] = json!("user");
        writeln!(file, "{acp}").unwrap();
        for i in 1..=5652 {
            let turn = format!("historical-turn-{i}");
            let card = report(
                &format!("historical-card-{i}"),
                &turn,
                "BACKGROUND_VERSION_CHANGED",
            );
            writeln!(file, "{card}").unwrap();
            writeln!(
                file,
                "{}",
                json!({
                    "id": turn, "turnId": turn, "kind": "agent_turn", "turnKind": "user",
                    "role": "assistant", "replyTo": ["input-24"], "createdAt": at,
                    "meta": {"diagnosticTiming": {"durationMs": 0, "outcome": "error"}},
                })
            )
            .unwrap();
        }
        file.flush().unwrap();
        drop(file);
        assert!(body.metadata().unwrap().len() > 1024 * 1024);
        metadata["messageCount"] = json!(11330);
        metadata["contentRevision"] = json!(11330);
        // The isolated fixture has exactly the one workspace conversation.
        fs::write(&index, format!("{metadata}\n")).unwrap();
        let original = fs::read(&body).unwrap();
        assert!(!home.path().join("cache/read-models/interactions").exists());
        let (bot, l, _) = import_history(home.path(), ws);
        let anchor = |id: &str| history_anchor(home.path(), ws, id);
        let mut opts = ReadConversationOptions {
            conversation_id: Some(conversation.clone()),
            view: Some("interactions".into()),
            limit: Some(50),
            presentation_only: true,
            ..Default::default()
        };
        let cold = directory.read_conversation(ws, &opts);
        assert_eq!(cold["ok"], true, "{cold}");
        let rows = cold["messages"].as_array().unwrap();
        assert_eq!(rows.len(), 27);
        for (i, row) in rows[..25].iter().enumerate() {
            assert_eq!(row["id"], anchor(&format!("input-{i}")));
        }
        assert_eq!(rows[25]["id"], anchor("acp-denial"));
        assert_eq!(rows[26]["id"], anchor("historical-card-5652"));
        assert_eq!(
            rows[26]["meta"]["collapsedDuplicates"],
            json!({
                "count": 5652, "firstAt": at, "lastAt": at, "firstId": anchor("historical-card-1")
            })
        );
        assert_eq!(cold["nextCursor"], Value::Null);

        assert_eq!(
            directory.read_conversation(ws, &opts)["messages"],
            cold["messages"]
        );
        assert_eq!(
            store
                .read_committed_message(&conversation, "historical-card-1")
                .unwrap()
                .history
                .messages,
            vec![report(
                "historical-card-1",
                "historical-turn-1",
                "BACKGROUND_VERSION_CHANGED"
            )]
        );
        let recent = directory
            .recent_steward_messages(ws, 2, None, |row| row["id"].as_str().map(str::to_owned))
            .unwrap();
        assert_eq!(
            recent.0.into_iter().map(|(_, id)| id).collect::<Vec<_>>(),
            [
                anchor("historical-card-5651"),
                anchor("historical-card-5652")
            ]
        );
        let appended = append_digest(home.path(), ws, &bot, &l);
        let after = directory.read_conversation(ws, &opts);
        let after_rows = after["messages"].as_array().unwrap();
        assert_eq!(&after_rows[..27], rows);
        assert_eq!(after_rows[27]["id"], appended);
        assert_eq!(directory.list(&HashMap::new())[0].preview, "Second reply");
        assert_eq!(fs::read(&body).unwrap(), original);
        assert!(!home.path().join("cache/read-models/interactions").exists());
        opts.limit = Some(2);
        let after = directory.read_conversation(ws, &opts);
        assert_eq!(after["nextCursor"], anchor("historical-card-5652"));
        for old in [
            "historical-card-1",
            "historical-card-2152",
            "historical-card-5652",
        ] {
            opts.before = Some(anchor(old));
            let older = directory.read_conversation(ws, &opts);
            assert_eq!(older["messages"][0]["id"], anchor("input-24"));
            assert_eq!(older["messages"][1]["id"], anchor("acp-denial"));
            assert_eq!(older["nextCursor"], anchor("input-24"));
        }
        let mut ids = after["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].clone())
            .collect::<Vec<_>>();
        let mut next = after["nextCursor"].as_str().map(str::to_owned);
        while next.is_some() {
            opts.before = next;
            let page = directory.read_conversation(ws, &opts);
            assert_eq!(page["ok"], true, "{page}");
            ids.splice(
                0..0,
                page["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|row| row["id"].clone()),
            );
            next = page["nextCursor"].as_str().map(str::to_owned);
        }
        assert_eq!(
            ids,
            after_rows
                .iter()
                .map(|row| row["id"].clone())
                .collect::<Vec<_>>()
        );
        let db = rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE))
            .unwrap();
        assert_eq!(
            db.execute(
                "UPDATE legacy_map SET source_digest='corrupt' WHERE kind='failure_range'",
                []
            )
            .unwrap(),
            1
        );
        opts.before = None;
        assert_eq!(
            directory.read_conversation(ws, &opts)["code"],
            "HistoricalSourceUnavailable"
        );
    }

    #[test]
    fn bot_directory_reads_consistent_snapshots_during_profile_saves_and_appends() {
        const WRITES: usize = 60;
        let home = tempdir().unwrap();
        let checkout = tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", None).unwrap();
        let (workspace, mut profile) = host.bind_workspace(checkout.path(), Some("Bot 0")).unwrap();
        let workspace_id = workspace.workspace_id;
        let conversation = profile.agent_conversation_id.clone().unwrap();
        let profiles = BotProfileStore::new(home.path());
        let directory = BotDirectory::new(home.path());
        let bot = profile.registration_id.clone().unwrap();
        let logical = host.logical_main(&profile).unwrap();
        let append = |generation| {
            use peer_store::matter::v10 as db;
            let mut k = db::MatterKernelV10::open_live(home.path()).unwrap();
            let main = crate::vnext::projection::Main {
                workspace: &workspace_id,
                bot: &bot,
                logical: &logical,
            };
            let f = crate::vnext::actions::acquire_fence(&host, &mut k, main, None).unwrap();
            let date = format!("2026-{:02}-{:02}", 1 + generation / 28, 1 + generation % 28);
            let msg = json!({"id":format!("digest:{workspace_id}:{date}"),"kind":"agent_reply","role":"assistant","content":format!("Reply {generation}"),"createdAt":format!("{date}T02:00:00.000Z"),"meta":{"surfacing":"digest","digestDate":date}});
            k.enqueue_digest(f, &bot, &logical, &msg).unwrap();
            k.commit_next_timeline_item(f, &logical).unwrap().unwrap();
        };
        append(0);

        std::thread::scope(|scope| {
            let (request, writes) = std::sync::mpsc::channel::<std::sync::mpsc::Sender<()>>();
            scope.spawn(move || {
                for generation in 1..=WRITES {
                    let done = writes
                        .recv_timeout(std::time::Duration::from_secs(10))
                        .expect("reader stopped before completing the scheduled interleave");
                    profile.display_name = format!("Bot {generation}");
                    profile = profiles.save(profile.clone()).unwrap();
                    append(generation);
                    done.send(()).unwrap();
                }
            });
            let interleave_write = || {
                let request = request.clone();
                INTERACTION_READ_INTERLEAVE.with(|slot| {
                    *slot.borrow_mut() = Some(Box::new(move || {
                        let (done, saved) = std::sync::mpsc::channel();
                        request.send(done).unwrap();
                        saved
                            .recv_timeout(std::time::Duration::from_secs(5))
                            .unwrap();
                    }));
                });
            };
            let sessions = HashMap::new();
            for generation in (1..=WRITES).step_by(2) {
                // Publish both sources after the reader captures its first scope.
                interleave_write();
                let detail = directory.get_bot(&workspace_id, &sessions).unwrap();
                assert_eq!(detail.item.profile, detail.profile);
                assert_eq!(detail.profile.display_name, format!("Bot {generation}"));
                assert_eq!(detail.item.preview, format!("Reply {generation}"));
                assert_eq!(
                    detail.profile.agent_conversation_id.as_deref(),
                    Some(conversation.as_str())
                );

                interleave_write();
                let page = directory.read_interactions(&workspace_id, 3, None).unwrap();
                assert_eq!(page.messages.len(), 3);
                for (row, generation) in page.messages.iter().zip(generation - 1..=generation + 1) {
                    let date =
                        format!("2026-{:02}-{:02}", 1 + generation / 28, 1 + generation % 28);
                    assert_eq!(
                        row["id"],
                        peer_store::matter::v10::deterministic_message_id(
                            &workspace_id,
                            &bot,
                            &logical,
                            "digest",
                            &format!("{logical}:digest:{workspace_id}:{date}"),
                            "summary"
                        )
                    );
                    assert_eq!(row["content"], format!("Reply {generation}"));
                }
            }
        });
        let detail = directory.get_bot(&workspace_id, &HashMap::new()).unwrap();
        assert_eq!(detail.profile.display_name, format!("Bot {WRITES}"));
        assert_eq!(detail.item.preview, format!("Reply {WRITES}"));
    }

    #[test]
    fn directory_retries_only_version_changes_up_to_five_attempts() {
        let mut attempts = 0;
        let result = retry_version_changed(|| {
            attempts += 1;
            Err::<(), _>(StoreError::VersionChanged.into())
        });
        assert_eq!(result.unwrap_err().code, StoreError::VersionChanged.code());
        assert_eq!(attempts, 5);

        for error in [
            StoreError::HistoryCorrupt,
            StoreError::HistoryMissing,
            StoreError::NotFound,
            StoreError::ReadModelRebuilding,
        ] {
            let mut attempts = 0;
            let result = retry_version_changed(|| {
                attempts += 1;
                Err::<(), _>(error.into())
            });
            assert_eq!(result.unwrap_err().code, error.code());
            assert_eq!(attempts, 1);
        }
    }

    #[test]
    fn pending_inputs_failure_keeps_the_blocker_code_and_marks_transient_reads() {
        let rebuilding = pending_inputs_failure(&StoreError::ReadModelRebuilding.into());
        assert_eq!(
            rebuilding["pendingInputsErrorCode"],
            "INPUT_QUEUE_UNAVAILABLE"
        );
        assert_eq!(rebuilding["pendingInputsAvailability"], "rebuilding");

        let changed = pending_inputs_failure(&StoreError::VersionChanged.into());
        assert_eq!(
            changed["pendingInputsErrorCode"],
            "BACKGROUND_VERSION_CHANGED"
        );
        assert_eq!(changed["pendingInputsAvailability"], "version_changed");

        let damaged = pending_inputs_failure(&StoreError::HistoryCorrupt.into());
        assert_eq!(
            damaged["pendingInputsErrorCode"],
            "BACKGROUND_HISTORY_CORRUPT"
        );
        assert!(damaged.get("pendingInputsAvailability").is_none());
    }

    #[test]
    fn long_conversation_snapshot_is_stable_while_a_new_tail_is_published() {
        let home = tempdir().unwrap();
        let ws = "stream";
        let rows:Vec<_>=(0..150).map(|i|json!({"id":format!("r-{i}"),"createdAt":"2026-11-19T01:00:00.000Z","kind":"agent_reply","role":"assistant","content":"界".repeat(3000)})).collect();
        let profile = legacy_history(home.path(), ws, &rows);
        let bot = profile.registration_id.unwrap();
        let k = peer_store::matter::v10::MatterKernelV10::open_live(home.path()).unwrap();
        let l = k.logical_for_bot(ws, &bot).unwrap().unwrap();
        let mut snapshot = k.interaction_snapshot(ws, &bot, &l, None).unwrap();
        let directory = BotDirectory::new(home.path());
        let original = directory.read_interactions(ws, 50, None).unwrap();
        let appended = append_digest(home.path(), ws, &bot, &l);
        assert_eq!(
            snapshot.previous().unwrap().unwrap()["id"],
            original.messages.last().unwrap()["id"]
        );
        drop(snapshot);
        let updated = directory.read_interactions(ws, 50, None).unwrap();
        assert_eq!(updated.messages.last().unwrap()["id"], appended);
        let prev = directory
            .read_interactions(ws, 50, original.next_cursor.as_deref())
            .unwrap();
        assert_eq!(prev.messages.len(), 50);
        assert_eq!(
            prev.messages[0]["id"],
            history_anchor(home.path(), ws, "r-50")
        );
        assert!(!home.path().join("cache/read-models/interactions").exists());
    }

    fn history_anchor(home: &std::path::Path, w: &str, id: &str) -> String {
        use peer_store::matter::v10::{LegacyAnchorResolution, MatterKernelV10};
        let k = MatterKernelV10::open_live(home).unwrap();
        let b = BotProfileStore::new(home)
            .read(w)
            .unwrap()
            .registration_id
            .unwrap();
        let LegacyAnchorResolution::Resolved {
            deterministic_message_id,
            ..
        } = k.resolve_legacy_anchor(w, &b, "root", id, None).unwrap()
        else {
            panic!("missing {id}")
        };
        deterministic_message_id
    }

    fn seed_root(home: &std::path::Path, w: &str) {
        let store = ConversationStore::new(home);
        store
            .create_project_conversation(
                &NewProjectConversation {
                    id: Some("root"),
                    title: "History",
                    workspace_id: w,
                    workspace_path: Some("/tmp/history"),
                    role: "project_agent",
                    parent_conversation_id: None,
                    mode: "project_agent",
                    created_at: "2026-11-19T01:00:00.000Z",
                },
                None,
                None,
            )
            .unwrap();
        let profiles = BotProfileStore::new(home);
        profiles
            .create(&CreateBotProfile {
                workspace_id: w,
                display_name: "Preview",
                managed: false,
                agent_conversation_id: "root",
                avatar_salt: "",
            })
            .unwrap();
    }
    fn legacy_history(home: &std::path::Path, w: &str, messages: &[Value]) -> BotProfile {
        seed_root(home, w);
        let profiles = BotProfileStore::new(home);
        let mut writer = std::io::BufWriter::new(
            fs::File::create(home.join("conversations/root.jsonl")).unwrap(),
        );
        for m in messages {
            writeln!(writer, "{m}").unwrap();
        }
        writer.flush().unwrap();
        drop(writer);
        import_history(home, w);
        profiles.read(w).unwrap()
    }

    pub(super) fn import_history(home: &std::path::Path, w: &str) -> (String, String, String) {
        use peer_store::matter::{
            MatterStore,
            v10::{MatterKernelV10, cutover::OfflineIsolation},
        };
        MatterStore::new(home).create_legacy_fixture().unwrap();
        let offline = OfflineIsolation::acquire(home, true, true, true).unwrap();
        crate::vnext::offline::migrate(&offline).unwrap();
        drop(offline);
        let k = MatterKernelV10::open_live(home).unwrap();
        let bot = BotProfileStore::new(home)
            .read(w)
            .unwrap()
            .registration_id
            .unwrap();
        let l = k.logical_for_bot(w, &bot).unwrap().unwrap();
        let page = k.read_conversation_window(w, &bot, &l, None, 100).unwrap();
        (
            bot,
            l,
            page.messages.last().unwrap()["id"]
                .as_str()
                .unwrap()
                .to_owned(),
        )
    }

    pub(super) fn append_digest(home: &std::path::Path, w: &str, bot: &str, l: &str) -> String {
        let host = crate::NativeProjectHost::new(home, "test", None).unwrap();
        let mut k = peer_store::matter::v10::MatterKernelV10::open_live(home).unwrap();
        let f = crate::vnext::actions::acquire_fence(
            &host,
            &mut k,
            crate::vnext::projection::Main {
                workspace: w,
                bot,
                logical: l,
            },
            None,
        )
        .unwrap();
        let date = "2026-11-19";
        k.enqueue_digest(f,bot,l,&json!({"id":format!("digest:{w}:{date}"),"kind":"agent_reply","role":"assistant","content":"Second reply","createdAt":"2026-11-19T02:02:00.000Z","meta":{"surfacing":"digest","digestDate":date}})).unwrap();
        k.commit_next_timeline_item(f, l).unwrap().unwrap();
        k.read_conversation_window(w, bot, l, None, 1)
            .unwrap()
            .messages[0]["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn bot_directory_lists_active_bots_with_unread_and_attention() {
        let dir = tempdir().unwrap();
        let profiles = BotProfileStore::new(dir.path());
        let convs = ConversationStore::new(dir.path());
        let at = "2026-11-19T01:00:00.000Z";
        let conv = convs
            .create_project_conversation(
                &NewProjectConversation {
                    id: None,
                    title: "Alpha",
                    workspace_id: "ws-alpha",
                    workspace_path: Some("/tmp/alpha"),
                    role: "project_agent",
                    parent_conversation_id: None,
                    mode: "project_agent",
                    created_at: at,
                },
                None,
                None,
            )
            .unwrap();
        let conv_id = conv["id"].as_str().unwrap();
        profiles
            .create(&CreateBotProfile {
                workspace_id: "ws-alpha",
                display_name: "Alpha",
                managed: false,
                agent_conversation_id: conv_id,
                avatar_salt: "",
            })
            .unwrap();
        convs
            .append_message_idempotent(
                conv_id,
                &json!({
                    "id": "reply-1",
                    "role": "assistant",
                    "kind": "agent_reply",
                    "content": "Choose option A or B?",
                    "createdAt": "2026-11-19T01:05:00.000Z",
                    "question": {"options": ["A", "B"]}
                }),
                "2026-11-19T01:05:00.000Z",
                None,
            )
            .unwrap();

        let (_, _, reply) = import_history(dir.path(), "ws-alpha");
        let directory = BotDirectory::new(dir.path());
        let listed = directory.list(&HashMap::new());
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].state.unread, 1);
        assert_eq!(listed[0].state.needs_you, 1);
        let mut histories = Vec::new();
        let rows = directory.project_rows_with_history(&HashMap::new(), |id, messages| {
            histories.push((id.to_owned(), messages));
        });
        assert_eq!(
            rows[0].item,
            directory.get_bot("ws-alpha", &HashMap::new()).unwrap().item
        );
        assert_eq!(rows[0].attention.len(), 1);
        assert_eq!(histories[0].0, "ws-alpha");
        assert_eq!(histories[0].1[0]["id"], reply);

        directory
            .mark_read("ws-alpha", Some("2026-11-19T01:06:00.000Z"))
            .unwrap();
        let listed2 = directory.list(&HashMap::new());
        assert_eq!(listed2[0].state.unread, 0);
        assert_eq!(listed2[0].state.needs_you, 1);
    }

    #[test]
    fn list_and_get_follow_the_live_thread_engine() {
        let dir = tempdir().unwrap();
        let profiles = BotProfileStore::new(dir.path());
        let convs = ConversationStore::new(dir.path());
        let at = "2026-12-08T00:00:00.000Z";
        let seed = |workspace: &str, root: &str| {
            convs
                .create_project_conversation(
                    &NewProjectConversation {
                        id: Some(root),
                        title: workspace,
                        workspace_id: workspace,
                        workspace_path: None,
                        role: "project_agent",
                        parent_conversation_id: None,
                        mode: "project_agent",
                        created_at: at,
                    },
                    None,
                    None,
                )
                .unwrap();
            profiles
                .create(&CreateBotProfile {
                    workspace_id: workspace,
                    display_name: workspace,
                    managed: false,
                    agent_conversation_id: root,
                    avatar_salt: "",
                })
                .unwrap();
        };
        let open_tail = |workspace: &str, root: &str, id: &str, candidate: &RuntimeBinding| {
            convs
                .create_direct_conversation(
                    &NewProjectConversation {
                        id: Some(id),
                        title: id,
                        workspace_id: workspace,
                        workspace_path: None,
                        role: "project_agent",
                        parent_conversation_id: None,
                        mode: "project_agent",
                        created_at: at,
                    },
                    root,
                    candidate,
                    None,
                )
                .unwrap();
        };

        seed("ws-engine-codex", "conv-codex-root");
        open_tail(
            "ws-engine-codex",
            "conv-codex-root",
            "conv-codex-tail",
            &RuntimeBinding::default(),
        );
        patch_conversation(dir.path(), "conv-codex-root", |row| {
            row["handoffDestinationId"] = json!("conv-codex-tail");
        });
        patch_conversation(dir.path(), "conv-codex-tail", |row| {
            row["lockedRuntime"] = json!({
                "kind": "codex",
                "instanceId": "codex-default",
                "manifestId": "codex",
                "accountScopeFingerprint": "abc",
                "lockedAt": at
            });
        });
        profiles
            .set_runtime_binding("ws-engine-codex", Some(RuntimeBinding::default()))
            .unwrap();

        seed("ws-engine-peer", "conv-peer-root");
        patch_conversation(dir.path(), "conv-peer-root", |row| {
            row["lockedRuntime"] = json!({
                "kind": "peer",
                "instanceId": "peer-builtin",
                "manifestId": "peer",
                "accountScopeFingerprint": "abc",
                "lockedAt": at
            });
        });
        profiles
            .set_runtime_binding(
                "ws-engine-peer",
                Some(RuntimeBinding {
                    kind: RuntimeKind::Codex,
                    ..RuntimeBinding::default()
                }),
            )
            .unwrap();

        seed("ws-engine-cursor", "conv-cursor-root");
        let cursor = RuntimeBinding {
            kind: RuntimeKind::Acp,
            instance_id: Some("cursor-default".to_owned()),
            acp_product_id: Some("cursor".to_owned()),
            ..RuntimeBinding::default()
        };
        cursor.validate().unwrap();
        open_tail(
            "ws-engine-cursor",
            "conv-cursor-root",
            "conv-cursor-live",
            &cursor,
        );
        let mut cursor_profile = profiles.read("ws-engine-cursor").unwrap();
        cursor_profile.active_conversation_id = Some("conv-cursor-live".to_owned());
        profiles.save(cursor_profile).unwrap();

        use peer_store::matter::v10::{Fence, FrozenRuntime, MatterKernelV10, Operation};
        let mut k = MatterKernelV10::open_live(dir.path()).unwrap();
        let mut bind = |workspace: &str,
                        kind: RuntimeKind,
                        instance: &str,
                        manifest: &str,
                        binding: RuntimeBinding| {
            let bot = profiles.read(workspace).unwrap().registration_id.unwrap();
            let fence = Fence {
                workspace,
                owner: "test",
                generation: 1,
                now: 100,
            };
            let l = k.initialize_workspace(fence, 10000, &bot).unwrap();
            let h = k.foreground_head(workspace, &bot, &l).unwrap();
            let locked=serde_json::from_value(json!({"kind":kind,"instanceId":instance,"manifestId":manifest,"accountScopeFingerprint":"abc","lockedAt":at})).unwrap();
            k.rotate_foreground(
                Operation { key: "set", fence },
                &bot,
                &l,
                h.revision,
                "binding",
                Some(&FrozenRuntime {
                    locked,
                    binding,
                    pack: None,
                }),
            )
            .unwrap();
            l
        };
        let codex_l = bind(
            "ws-engine-codex",
            RuntimeKind::Codex,
            "codex-default",
            "codex",
            RuntimeBinding {
                kind: RuntimeKind::Codex,
                instance_id: Some("codex-default".into()),
                ..Default::default()
            },
        );
        bind(
            "ws-engine-peer",
            RuntimeKind::Peer,
            "peer-builtin",
            "peer",
            RuntimeBinding::default(),
        );
        bind(
            "ws-engine-cursor",
            RuntimeKind::Acp,
            "cursor-default",
            "cursor",
            cursor,
        );
        let directory = BotDirectory::new(dir.path());
        let sessions = HashMap::new();
        let listed = directory.list(&sessions);
        let item = |id: &str| {
            listed
                .iter()
                .find(|item| item.workspace_id == id)
                .unwrap_or_else(|| panic!("missing {id}"))
        };

        let codex = item("ws-engine-codex");
        assert_eq!(
            codex.profile.active_conversation_id.as_deref(),
            Some(codex_l.as_str())
        );
        assert_eq!(
            codex
                .profile
                .runtime_binding
                .as_ref()
                .map(|binding| binding.kind),
            Some(RuntimeKind::Peer)
        );
        let codex_engine = codex.active_runtime_binding.clone().unwrap();
        assert_eq!(codex_engine.kind, RuntimeKind::Codex);
        assert_eq!(codex_engine.instance_id.as_deref(), Some("codex-default"));
        assert_eq!(
            directory
                .get_bot("ws-engine-codex", &sessions)
                .unwrap()
                .item,
            *codex
        );

        let peer = item("ws-engine-peer");
        assert_eq!(
            peer.profile
                .runtime_binding
                .as_ref()
                .map(|binding| binding.kind),
            Some(RuntimeKind::Codex)
        );
        assert_eq!(
            peer.active_runtime_binding
                .as_ref()
                .map(|binding| binding.kind),
            Some(RuntimeKind::Peer)
        );
        assert_eq!(
            directory.get_bot("ws-engine-peer", &sessions).unwrap().item,
            *peer
        );

        let cursor_item = item("ws-engine-cursor");
        let cursor_engine = cursor_item.active_runtime_binding.clone().unwrap();
        assert_eq!(cursor_engine.kind, RuntimeKind::Acp);
        assert_eq!(cursor_engine.acp_product_id.as_deref(), Some("cursor"));
        assert_eq!(
            directory
                .get_bot("ws-engine-cursor", &sessions)
                .unwrap()
                .item,
            *cursor_item
        );
    }

    fn patch_conversation(home: &std::path::Path, id: &str, mut patch: impl FnMut(&mut Value)) {
        let path = home.join("conversations/index.jsonl");
        let raw = std::fs::read_to_string(&path).unwrap();
        let mut lines = Vec::new();
        for line in raw.lines().filter(|line| !line.trim().is_empty()) {
            let mut value: Value = serde_json::from_str(line).unwrap();
            if value["id"] == id {
                patch(&mut value);
            }
            lines.push(value.to_string());
        }
        std::fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();
    }

    #[test]
    fn interaction_page_retains_linked_public_progress_without_tool_diagnostics() {
        let home = tempdir().unwrap();
        let ws = "history";
        let anchor = |id: &str| history_anchor(home.path(), ws, id);
        let at = "2026-11-19T01:00:00.000Z";
        legacy_history(
            home.path(),
            ws,
            &[
                json!({ "id": "input-1", "role": "user", "kind": "user_input", "content": "Check the result", "createdAt": at }),
                json!({ "id": "turn-1", "role": "assistant", "kind": "agent_turn", "turnKind": "user", "content": "", "createdAt": at,
                "publicUpdates": [{ "id": "progress", "text": "Checking the repository" }],
                "meta": { "diagnosticTiming": { "startedAt": "2026-11-19T00:59:58.000Z", "outcome": "error" } },
                "rounds": [{ "text": "internal tool diagnostic" }] }),
                json!({ "id": "failed-1", "role": "assistant", "kind": "system_card", "turnId": "turn-1", "content": "Disconnected", "createdAt": at }),
                json!({ "id": "quiet-1", "role": "assistant", "kind": "agent_reply", "content": "**NO_REPLY**.", "createdAt": at }),
            ],
        );
        let page = BotDirectory::new(home.path())
            .read_interactions(ws, 1, None)
            .unwrap();
        assert_eq!(
            page.next_cursor.as_deref(),
            Some(anchor("failed-1").as_str())
        );
        assert_eq!(page.messages.len(), 2);
        assert_eq!(page.messages[0]["turnKind"], "user");
        assert_eq!(
            page.messages[0]["meta"]["diagnosticTiming"],
            json!({
                "startedAt": "2026-11-19T00:59:58.000Z"
            })
        );
        assert_eq!(
            page.messages[1]["publicUpdates"][0]["text"],
            "Checking the repository"
        );
        assert!(page.messages[1].get("rounds").is_none());
        let older = BotDirectory::new(home.path())
            .read_interactions(ws, 1, page.next_cursor.as_deref())
            .unwrap();
        assert_eq!(older.messages.len(), 1);
        assert_eq!(older.messages[0]["id"], anchor("input-1"));
    }

    #[test]
    fn legacy_windows_keep_large_text_and_inline_images_with_opt_in_fragments() {
        let home = tempdir().unwrap();
        let ws = "history";
        let anchor = |id: &str| history_anchor(home.path(), ws, id);
        let at = "2026-11-19T01:00:00.000Z";
        let body = "界".repeat(20_000);
        let file_text = "attachment ".repeat(32_000);
        let image_url = "data:image/png;base64,QUJD";
        let prior = json!({"id":"prior", "role":"assistant","kind":"agent_reply","content":"older","createdAt":at});
        let large = json!({
            "id":"large","role":"user","kind":"user_input","content":body,"createdAt":at,
            "attachments":[
                {"id":"large-text","kind":"text","text":file_text,"name":"text.txt"},
                {"id":"small-image","kind":"image","dataUrl":image_url,"name":"image.png"},
            ],
        });
        legacy_history(home.path(), ws, &[prior, large]);
        let directory = BotDirectory::new(home.path());
        let legacy = directory.read_interactions(ws, 1, None).unwrap();
        assert_eq!(
            legacy.next_cursor.as_deref(),
            Some(anchor("large").as_str())
        );
        assert_eq!(legacy.messages[0]["content"], body);
        assert_eq!(legacy.messages[0]["attachments"][0]["text"], file_text);
        assert_eq!(legacy.messages[0]["attachments"][1]["dataUrl"], image_url);
        let older = directory
            .read_interactions(ws, 1, legacy.next_cursor.as_deref())
            .unwrap();
        assert_eq!(older.messages[0]["id"], anchor("prior"));

        let page = directory.read_conversation(
            ws,
            &ReadConversationOptions {
                view: Some("interactions".into()),
                limit: Some(1),
                accept_fragments: true,
                ..Default::default()
            },
        );
        assert_eq!(page["ok"], true);
        assert_eq!(page["nextCursor"], anchor("large"));
        assert_eq!(page["messages"][0]["contentFragment"]["field"], "content");
        assert!(page["messages"][0]["attachments"][0]["text"].is_null());
        assert!(page["messages"][0]["attachments"][1]["dataUrl"].is_null());
        assert_eq!(
            page["messages"][0]["attachments"][0]["contentFragment"]["byteLength"],
            file_text.len()
        );

        let image = (0..1000)
            .find_map(|_| {
                match directory.read_interaction_fragment(
                    ws,
                    &anchor("large"),
                    Some("small-image"),
                    Some("dataUrl"),
                    0,
                ) {
                    Ok(fragment) => Some(fragment),
                    Err(error) if error.code == "INTERACTION_MODEL_REBUILDING" => {
                        std::thread::sleep(std::time::Duration::from_millis(4));
                        None
                    }
                    Err(error) => panic!("fragment: {error}"),
                }
            })
            .expect("published model");
        assert_eq!(image["text"], image_url);
        let file = directory
            .read_interaction_fragment(ws, &anchor("large"), Some("large-text"), Some("text"), 0)
            .unwrap();
        assert_eq!(file["text"], &file_text[..32 * 1024]);
        assert_eq!(file["nextByte"], 32 * 1024);
        let again = directory.read_interactions(ws, 1, None).unwrap();
        assert_eq!(again.messages, legacy.messages);
    }

    #[test]
    fn read_interactions_emits_familiarize_offer_until_started_even_without_conv_file() {
        let dir = tempdir().unwrap();
        let profiles = BotProfileStore::new(dir.path());
        profiles
            .create(&CreateBotProfile {
                workspace_id: "ws-fresh",
                display_name: "FreshBot",
                managed: false,
                agent_conversation_id: "conv-missing-on-disk",
                avatar_salt: "",
            })
            .unwrap();

        use peer_store::matter::v10::{Fence, MatterKernelV10};
        let bot = profiles.read("ws-fresh").unwrap().registration_id.unwrap();
        let l = MatterKernelV10::open_live(dir.path())
            .unwrap()
            .initialize_workspace(
                Fence {
                    workspace: "ws-fresh",
                    owner: "host",
                    generation: 1,
                    now: 100,
                },
                10000,
                &bot,
            )
            .unwrap();
        let directory = BotDirectory::new(dir.path());
        let first_page = directory.read_interactions("ws-fresh", 50, None).unwrap();
        assert_eq!(
            first_page.familiarize_offer,
            Some(default_familiarize_offer())
        );

        let cursor = append_digest(dir.path(), "ws-fresh", &bot, &l);
        let paged = directory
            .read_interactions("ws-fresh", 50, Some(&cursor))
            .unwrap();
        assert_eq!(paged.familiarize_offer, None);

        let mut prof = profiles.read("ws-fresh").unwrap();
        prof.familiarize = Some(json!({ "kind": "research", "dispatched": true }));
        profiles.save(prof).unwrap();

        let after_started = directory.read_interactions("ws-fresh", 50, None).unwrap();
        assert_eq!(after_started.familiarize_offer, None);
    }

    #[test]
    fn compaction_is_hidden_and_question_lifecycle_handles_card_ids_and_reply_superseding() {
        let now_ms = 1_700_000_000_000i64;
        let messages = vec![
            json!({
                "id": "compact-1",
                "role": "user",
                "content": "Summary",
                "_compaction": {"method": "structured", "summary": "Summary"}
            }),
            json!({
                "id": "turn-1",
                "role": "assistant",
                "kind": "agent_turn",
                "content": "",
                "rounds": []
            }),
            json!({
                "id": "reply-q1",
                "role": "assistant",
                "kind": "agent_reply",
                "content": "Pick A or B?",
                "question": {"options": ["A", "B"]}
            }),
            json!({
                "id": "in-1",
                "role": "user",
                "kind": "user_input",
                "content": "A",
                "answerTo": "card:question:reply:reply-q1"
            }),
            json!({
                "id": "reply-q2",
                "role": "assistant",
                "kind": "agent_reply",
                "content": "Pick C or D?",
                "question": {"options": ["C", "D"]}
            }),
            json!({
                "id": "reply-later",
                "role": "assistant",
                "kind": "agent_reply",
                "content": "Never mind, proceeding."
            }),
            json!({
                "id": "reply-q3",
                "role": "assistant",
                "kind": "agent_reply",
                "content": "Already flagged answered",
                "question": {"options": ["X"], "answered": true}
            }),
            json!({
                "id": "reply-q4",
                "role": "assistant",
                "kind": "agent_reply",
                "content": "Raw target test",
                "question": {"options": ["Y"]}
            }),
            json!({
                "id": "in-2",
                "role": "user",
                "kind": "user_input",
                "content": "Y",
                "answerTo": "reply-q4"
            }),
        ];

        assert!(!is_visible_bot_message(&messages[0]));
        assert!(!is_visible_bot_message(&messages[1]));
        assert!(is_visible_bot_message(&messages[2]));

        let states = project_reply_questions(&messages, now_ms);
        assert_eq!(states["reply-q1"].state, QuestionState::Answered);
        assert_eq!(states["reply-q2"].state, QuestionState::Superseded);
        assert_eq!(states["reply-q3"].state, QuestionState::Answered);
        assert_eq!(states["reply-q4"].state, QuestionState::Answered);
    }

    #[test]
    fn mark_read_bot_is_idempotent_and_tracks_latest_visible_message() {
        let dir = tempdir().unwrap();
        let profiles = BotProfileStore::new(dir.path());
        let convs = ConversationStore::new(dir.path());
        let created_at = "2026-11-19T02:00:00.000Z";
        let conv = convs
            .create_project_conversation(
                &NewProjectConversation {
                    id: Some("conv-mark-read"),
                    title: "Reader",
                    workspace_id: "ws-mr",
                    workspace_path: Some("/tmp/mr"),
                    role: "project_agent",
                    parent_conversation_id: None,
                    mode: "project_agent",
                    created_at,
                },
                None,
                None,
            )
            .unwrap();
        let conv_id = conv["id"].as_str().unwrap();
        profiles
            .create(&CreateBotProfile {
                workspace_id: "ws-mr",
                display_name: "Reader",
                managed: false,
                agent_conversation_id: conv_id,
                avatar_salt: "",
            })
            .unwrap();
        convs
            .append_classic_message(
                conv_id,
                &json!({
                    "id": "msg-1",
                    "role": "assistant",
                    "kind": "agent_reply",
                    "content": "First reply",
                    "createdAt": "2026-11-19T02:01:00.000Z"
                }),
            )
            .unwrap();

        let (bot, l, first_id) = import_history(dir.path(), "ws-mr");
        let directory = BotDirectory::new(dir.path());
        let first = directory.mark_read_bot("ws-mr").unwrap();
        assert_eq!(
            first,
            MarkReadResult {
                at: "2026-11-19T02:01:00.000Z".into(),
                message_id: Some(first_id.clone()),
                changed: true,
            }
        );

        let second = directory.mark_read_bot("ws-mr").unwrap();
        assert!(!second.changed);
        assert_eq!(second.at, "2026-11-19T02:01:00.000Z");
        assert_eq!(second.message_id, Some(first_id));

        let second_id = append_digest(dir.path(), "ws-mr", &bot, &l);
        let third = directory.mark_read_bot("ws-mr").unwrap();
        assert!(third.changed);
        assert_eq!(third.at, "2026-11-19T02:02:00.000Z");
        assert_eq!(third.message_id, Some(second_id));

        assert_eq!(
            directory.mark_read_bot("missing").unwrap_err().code,
            "NOT_FOUND"
        );
        profiles.archive("ws-mr").unwrap();
        assert_eq!(
            directory.mark_read_bot("ws-mr").unwrap_err().code,
            "NOT_FOUND"
        );
    }

    #[test]
    fn query_get_and_list_attention_project_cards_session_titles_and_errors() {
        let dir = tempdir().unwrap();
        let profiles = BotProfileStore::new(dir.path());
        let convs = ConversationStore::new(dir.path());
        let reg = ProjectRegistry::new(dir.path());
        let ws_dir = dir.path().join("repo-q");
        fs::create_dir_all(&ws_dir).unwrap();
        let entry = reg.register(ws_dir.to_str().unwrap(), None).unwrap();
        let ws_id = entry.workspace_id.clone();

        let at = "2026-11-22T01:00:00.000Z";
        let conv = convs
            .create_project_conversation(
                &NewProjectConversation {
                    id: None,
                    title: "QueryBot",
                    workspace_id: &ws_id,
                    workspace_path: Some(&entry.path),
                    role: "project_agent",
                    parent_conversation_id: None,
                    mode: "project_agent",
                    created_at: at,
                },
                None,
                None,
            )
            .unwrap();
        let conv_id = conv["id"].as_str().unwrap().to_owned();
        profiles
            .create(&CreateBotProfile {
                workspace_id: &ws_id,
                display_name: "AlphaBot",
                managed: false,
                agent_conversation_id: &conv_id,
                avatar_salt: "",
            })
            .unwrap();

        let child_conv = convs
            .create_project_conversation(
                &NewProjectConversation {
                    id: None,
                    title: "ChildTask",
                    workspace_id: &ws_id,
                    workspace_path: Some(&entry.path),
                    role: "work_session",
                    parent_conversation_id: Some(&conv_id),
                    mode: "goal",
                    created_at: at,
                },
                None,
                None,
            )
            .unwrap();
        let child_conv_id = child_conv["id"].as_str().unwrap().to_owned();
        convs
            .append_classic_message(
                &child_conv_id,
                &json!({
                    "id": "m-child-q",
                    "role": "assistant",
                    "segments": [{
                        "tool": "request_user_input",
                        "toolCallId": "q-1",
                        "args": { "question": "Deploy now?", "options": ["Yes", "Hold"] }
                    }]
                }),
            )
            .unwrap();

        convs
            .append_classic_message(
                &conv_id,
                &json!({
                    "id": "m-reply-q",
                    "role": "assistant",
                    "kind": "agent_reply",
                    "content": "Choose env",
                    "createdAt": "2026-11-22T01:05:00.000Z",
                    "question": { "prompt": "Env?", "options": ["Prod", "Staging"], "expiresAt": "2099-01-01T00:00:00.000Z" }
                }),
            )
            .unwrap();

        let mut sessions_by_ws = HashMap::new();
        sessions_by_ws.insert(
            ws_id.clone(),
            vec![
                BotListSession {
                    matter_owner: None,
                    session_id: "sess-wait".into(),
                    title: "UniqueMigrations".into(),
                    status: "waiting_user".into(),
                    updated_at: Some("2026-11-22T01:06:00.000Z".into()),
                    started_at: None,
                    ended_at: None,
                    result_confirmation_required: None,
                    completion_review_required: false,
                    conversation_id: Some(child_conv_id),
                    queue_reason: None,
                    follow_up: None,
                    phase_label: None,
                    anchor_message_id: None,
                    plan_id: None,
                },
                BotListSession {
                    matter_owner: None,
                    session_id: "sess-dep".into(),
                    title: "BlockedDeploy".into(),
                    status: "waiting_user".into(),
                    updated_at: Some("2026-11-22T01:04:00.000Z".into()),
                    started_at: None,
                    ended_at: None,
                    result_confirmation_required: None,
                    completion_review_required: false,
                    conversation_id: None,
                    queue_reason: Some("dependency_failed".into()),
                    follow_up: None,
                    phase_label: None,
                    anchor_message_id: None,
                    plan_id: None,
                },
                BotListSession {
                    matter_owner: None,
                    session_id: "sess-comp".into(),
                    title: "ManualReviewTask".into(),
                    status: "waiting_user".into(),
                    updated_at: Some("2026-11-22T01:03:00.000Z".into()),
                    started_at: None,
                    ended_at: None,
                    result_confirmation_required: None,
                    completion_review_required: true,
                    conversation_id: None,
                    queue_reason: None,
                    follow_up: None,
                    phase_label: None,
                    anchor_message_id: None,
                    plan_id: None,
                },
            ],
        );

        let (_, _, reply) = import_history(dir.path(), &ws_id);
        let card_id = format!("card:question:reply:{reply}");
        let directory = BotDirectory::new(dir.path());
        // Session title matching in `query_items`
        let matched = directory.query_items(&sessions_by_ws, Some("uniquemig"), false);
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].workspace_id, ws_id);
        assert_eq!(
            matched[0].state.attention_expires_at.as_deref(),
            Some("2099-01-01T00:00:00.000Z")
        );

        let detail = directory.get_bot(&ws_id, &sessions_by_ws).unwrap();
        assert_eq!(detail.path, entry.path);
        assert_eq!(
            directory
                .get_bot("../bad", &sessions_by_ws)
                .unwrap_err()
                .code,
            "INVALID_WORKSPACE"
        );
        assert_eq!(
            directory
                .get_bot("missing-id", &sessions_by_ws)
                .unwrap_err()
                .code,
            "NOT_FOUND"
        );

        let attn = directory
            .list_attention(Some(&ws_id), &sessions_by_ws)
            .unwrap();
        assert_eq!(attn.len(), 4);
        assert!(attn.iter().any(|a| a.id == card_id && a.card.is_some()));
        assert!(
            attn.iter()
                .any(|a| a.id == "card:question:sess-wait:q-1" && a.card.is_some())
        );
        assert!(
            attn.iter()
                .any(|a| a.id == "card:question:sess-dep:dependency" && a.card.is_some())
        );
        assert!(
            attn.iter()
                .any(|a| a.id == "completion:sess-comp" && a.card.is_none())
        );

        // Dismiss reply question via cards.jsonl -> disappears from attention.
        let rt_dir = dir.path().join("project-runtime").join(&ws_id);
        fs::create_dir_all(&rt_dir).unwrap();
        fs::write(
            rt_dir.join("cards.jsonl"),
            "{\"cardId\":\"card:question:reply:m-reply-q\",\"resolvedState\":\"resolved\",\"at\":\"2026-11-22T01:07:00.000Z\"}\n".replace("card:question:reply:m-reply-q",&card_id),
        )
        .unwrap();
        let attn_after = directory
            .list_attention(Some(&ws_id), &sessions_by_ws)
            .unwrap();
        assert_eq!(attn_after.len(), 3);
        assert!(!attn_after.iter().any(|a| a.id == card_id));

        assert_eq!(
            directory
                .list_attention(Some("missing"), &sessions_by_ws)
                .unwrap_err()
                .code,
            "NOT_FOUND"
        );

        profiles.archive(&ws_id).unwrap();
        assert_eq!(
            directory.get_bot(&ws_id, &sessions_by_ws).unwrap_err().code,
            "ARCHIVED"
        );
    }

    #[test]
    fn read_conversation_covers_default_cards_interactions_isolation_and_process_for() {
        let dir = tempdir().unwrap();
        let data_home = dir.path();
        let ws = "ws-read-conv";
        let convs = ConversationStore::new(data_home);
        let at = "2026-11-22T01:00:00.000Z";
        let conv = convs
            .create_project_conversation(
                &NewProjectConversation {
                    id: Some("conv-read-parent"),
                    title: "Read Conv Bot",
                    workspace_id: ws,
                    workspace_path: Some("/tmp/read-conv"),
                    role: "project_agent",
                    parent_conversation_id: None,
                    mode: "project_agent",
                    created_at: at,
                },
                None,
                None,
            )
            .unwrap();
        let conv_id = conv["id"].as_str().unwrap().to_owned();

        let profiles = BotProfileStore::new(data_home);
        let (mut profile, _) = profiles
            .create(&CreateBotProfile {
                workspace_id: ws,
                display_name: "ReadConvBot",
                managed: false,
                agent_conversation_id: &conv_id,
                avatar_salt: "",
            })
            .unwrap();
        profile.readme_offer = Some(json!({ "offered": true }));
        profiles.save(profile).unwrap();

        convs
            .append_classic_message(
                &conv_id,
                &json!({
                    "id": "u-1",
                    "role": "user",
                    "kind": "user_input",
                    "content": "Check status",
                    "createdAt": "2026-11-22T01:01:00.000Z",
                }),
            )
            .unwrap();
        convs
            .append_classic_message(
                &conv_id,
                &json!({
                    "id": "turn-1",
                    "role": "assistant",
                    "kind": "agent_turn",
                    "content": "",
                    "rounds": [{ "idx": 1 }],
                    "createdAt": "2026-11-22T01:02:00.000Z",
                }),
            )
            .unwrap();
        convs
            .append_classic_message(
                &conv_id,
                &json!({
                    "id": "r-1",
                    "role": "assistant",
                    "kind": "agent_reply",
                    "turnId": "turn-1",
                    "content": "Choose env",
                    "sources": ["sess-live"],
                    "question": { "options": ["Prod", "Dev"], "prompt": "Which?" },
                    "cards": [{ "cardId": "card:question:reply:r-1", "resolvedState": "open" }],
                    "createdAt": "2026-11-22T01:03:00.000Z",
                }),
            )
            .unwrap();

        let (bot, l, reply) = import_history(data_home, ws);
        let k = peer_store::matter::v10::MatterKernelV10::open_live(data_home).unwrap();
        let page = k.read_conversation_window(ws, &bot, &l, None, 10).unwrap();
        let user = page.messages[0]["id"].as_str().unwrap();
        let turn = page.messages[1]["id"].as_str().unwrap();
        let directory = BotDirectory::new(data_home);

        // Missing/archived workspace check
        assert_eq!(
            directory.read_conversation("missing-ws", &ReadConversationOptions::default()),
            json!({ "ok": false, "code": "NOT_FOUND" })
        );

        // processFor invalid input checks
        assert_eq!(
            directory.read_conversation(
                ws,
                &ReadConversationOptions {
                    process_for: Some("   ".to_owned()),
                    ..Default::default()
                }
            ),
            json!({ "ok": false, "code": "INVALID_INPUT" })
        );
        assert_eq!(
            directory.read_conversation(
                ws,
                &ReadConversationOptions {
                    process_for: Some(reply.clone()),
                    presentation_only: true,
                    ..Default::default()
                }
            ),
            json!({ "ok": false, "code": "INVALID_INPUT" })
        );

        // Default view (without coordination-v2 dir -> empty coordination snapshot ok)
        let def = directory.read_conversation(ws, &ReadConversationOptions::default());
        assert_eq!(def["ok"], true);
        assert_eq!(def["activeReplyQuestionId"], reply);
        assert!(def["familiarizeOffer"].is_object());
        let msgs = def["messages"].as_array().unwrap();
        // u-1, turn-1 (kept in default view for client disposition), r-1, plus standalone readme_offer card
        assert_eq!(msgs.len(), 4);
        let r1 = msgs.iter().find(|m| m["id"] == reply).unwrap();
        assert_eq!(r1["meta"]["sessionStates"], json!([]));
        assert_eq!(
            r1["cards"][0]["cardId"],
            format!("card:question:reply:{reply}")
        );
        let sys_card = msgs.last().unwrap();
        assert_eq!(sys_card["kind"], "system_card");
        assert_eq!(
            sys_card["cards"][0]["cardId"],
            format!("card:readme_offer:{ws}")
        );

        // view: "cards"
        let cards_res = directory.read_conversation(
            ws,
            &ReadConversationOptions {
                view: Some("cards".to_owned()),
                ..Default::default()
            },
        );
        assert_eq!(cards_res["ok"], true);
        assert_eq!(cards_res["cards"].as_array().unwrap().len(), 2);

        // processFor trace drilldown
        let proc_res = directory.read_conversation(
            ws,
            &ReadConversationOptions {
                process_for: Some(reply.clone()),
                ..Default::default()
            },
        );
        assert_eq!(proc_res["ok"], true);
        assert_eq!(proc_res["processMessageId"], reply);
        let proc_ids: Vec<&str> = proc_res["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|m| m["id"].as_str())
            .collect();
        assert_eq!(proc_ids, vec![turn, reply.as_str()]);

        // Simulate missing SQLite coordination read-model pointer while coordination-v2 exists
        fs::create_dir_all(
            data_home
                .join("project-runtime")
                .join(ws)
                .join("coordination-v2"),
        )
        .unwrap();
        let def_err = directory.read_conversation(ws, &ReadConversationOptions::default());
        assert_eq!(
            def_err,
            json!({ "ok": false, "code": "coordination_index_missing" })
        );
        let cards_err = directory.read_conversation(
            ws,
            &ReadConversationOptions {
                view: Some("cards".to_owned()),
                ..Default::default()
            },
        );
        assert_eq!(
            cards_err,
            json!({ "ok": false, "cards": [], "code": "coordination_index_missing" })
        );

        // view: "interactions" MUST stay isolated from coordination SQLite failure!
        let inter_res = directory.read_conversation(
            ws,
            &ReadConversationOptions {
                view: Some("interactions".to_owned()),
                ..Default::default()
            },
        );
        assert_eq!(inter_res["ok"], true);
        assert!(
            inter_res["sourceVersion"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
        );
        assert!(inter_res["familiarizeOffer"].is_object());
        let inter_ids: Vec<&str> = inter_res["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|m| m["id"].as_str())
            .collect();
        assert_eq!(inter_ids, vec![user, reply.as_str()]);
    }

    #[test]
    fn project_bot_list_message_strips_dsml_and_xml_tool_markup_from_preview() {
        let pure_dsml = json!({
            "id": "r-dsml",
            "role": "assistant",
            "kind": "agent_reply",
            "content": "<｜DSML｜ calls>\n<｜DSML｜ invoke name=\"read_file\">\n<｜DSML｜ parameter name=\"path\" string=\"true\">foo.css</｜DSML｜ parameter>\n</｜DSML｜ invoke>\n</｜DSML｜ calls>",
            "createdAt": "2026-11-22T14:12:00.000Z"
        });
        assert_eq!(project_bot_list_message(&pure_dsml).text, "");

        let mixed = json!({
            "id": "r-mixed",
            "role": "assistant",
            "kind": "agent_reply",
            "content": "已经查完前半段。\n\n<｜DSML｜ calls>\n<｜DSML｜ invoke name=\"read_file\"></｜DSML｜ invoke>\n</｜DSML｜ calls>",
            "createdAt": "2026-11-22T14:12:05.000Z"
        });
        assert_eq!(project_bot_list_message(&mixed).text, "已经查完前半段。");

        let user_msg = json!({
            "id": "u-raw",
            "role": "user",
            "kind": "user_input",
            "content": "为什么会出现 <｜DSML｜ calls> 这种乱码？",
            "createdAt": "2026-11-22T14:12:10.000Z"
        });
        assert!(
            project_bot_list_message(&user_msg)
                .text
                .contains("<｜DSML｜ calls>"),
            "user questions quoting DSML stay visible"
        );
    }

    #[test]
    fn project_bot_list_item_separates_active_history_and_hides_obligation_indexed() {
        let dir = tempdir().unwrap();
        let profiles = BotProfileStore::new(dir.path());
        let (profile, _) = profiles
            .create(&CreateBotProfile {
                workspace_id: "ws-1",
                display_name: "Peer-Agent",
                managed: false,
                agent_conversation_id: "conv-1",
                avatar_salt: "",
            })
            .unwrap();
        let make_sess =
            |id: &str, status: &str, title: &str, updated: &str, fu: FollowUpProjection| {
                BotListSession {
                    matter_owner: None,
                    session_id: id.into(),
                    title: title.into(),
                    status: status.into(),
                    updated_at: Some(updated.into()),
                    started_at: None,
                    ended_at: None,
                    result_confirmation_required: None,
                    completion_review_required: false,
                    conversation_id: None,
                    queue_reason: None,
                    follow_up: Some(fu),
                    phase_label: None,
                    anchor_message_id: None,
                    plan_id: Some(format!("p-{id}")),
                }
            };
        let sessions = vec![
            make_sess(
                "s-run",
                "running",
                "Running Task",
                "2026-11-23T09:10:00.000Z",
                FollowUpProjection {
                    in_current_list: true,
                    owner: "bot".into(),
                    reason: "live_execution".into(),
                },
            ),
            make_sess(
                "s-obl",
                "running",
                "Hidden Obligation",
                "2026-11-23T09:20:00.000Z",
                FollowUpProjection {
                    in_current_list: false,
                    owner: "none".into(),
                    reason: "obligation_indexed".into(),
                },
            ),
            make_sess(
                "s-vf",
                "result_ready",
                "Verification Failed",
                "2026-11-23T09:05:00.000Z",
                FollowUpProjection {
                    in_current_list: true,
                    owner: "bot".into(),
                    reason: "verification_failed".into(),
                },
            ),
            make_sess(
                "s-wait",
                "waiting_user",
                "Needs Approval",
                "2026-11-23T09:00:00.000Z",
                FollowUpProjection {
                    in_current_list: true,
                    owner: "user".into(),
                    reason: "human_request".into(),
                },
            ),
            make_sess(
                "s-done",
                "accepted",
                "Settled Task",
                "2026-11-23T08:30:00.000Z",
                FollowUpProjection {
                    in_current_list: false,
                    owner: "none".into(),
                    reason: "settled".into(),
                },
            ),
        ];

        let item = project_bot_list_item(profile, None, &sessions, &[], None);
        assert_eq!(item.active_session_total, 3);
        assert_eq!(item.history_session_total, 1);
        let ids: Vec<&str> = item
            .active_sessions
            .iter()
            .map(|s| s.session_id.as_str())
            .collect();
        assert_eq!(ids, vec!["s-wait", "s-vf", "s-run"]);
    }

    #[test]
    fn queued_reply_answer_clears_needs_you_and_attention_before_consume() {
        let dir = tempdir().unwrap();
        let profiles = BotProfileStore::new(dir.path());
        let convs = ConversationStore::new(dir.path());
        let at = "2026-11-27T03:01:34.048Z";
        let conv = convs
            .create_project_conversation(
                &NewProjectConversation {
                    id: None,
                    title: "peer-dev",
                    workspace_id: "ws-queued",
                    workspace_path: Some("/tmp/peer-dev"),
                    role: "project_agent",
                    parent_conversation_id: None,
                    mode: "project_agent",
                    created_at: at,
                },
                None,
                None,
            )
            .unwrap();
        let conv_id = conv["id"].as_str().unwrap();
        profiles
            .create(&CreateBotProfile {
                workspace_id: "ws-queued",
                display_name: "peer-dev",
                managed: false,
                agent_conversation_id: conv_id,
                avatar_salt: "",
            })
            .unwrap();
        convs
            .append_message_idempotent(
                conv_id,
                &json!({
                    "id": "reply-q-open",
                    "role": "assistant",
                    "kind": "agent_reply",
                    "content": "Choose option A or B?",
                    "createdAt": at,
                    "question": { "options": ["Option A", "Option B"] }
                }),
                at,
                None,
            )
            .unwrap();

        let (bot, l, reply) = import_history(dir.path(), "ws-queued");
        let directory = BotDirectory::new(dir.path());
        assert_eq!(directory.list(&HashMap::new())[0].state.needs_you, 1);
        assert_eq!(
            directory
                .list_attention(Some("ws-queued"), &HashMap::new())
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            directory.question_state("ws-queued", &reply),
            Some(QuestionState::Open)
        );

        use peer_store::matter::v10::{ForegroundSubmission, MatterKernelV10};
        MatterKernelV10::open_live(dir.path())
            .unwrap()
            .admit_foreground(ForegroundSubmission {
                workspace: "ws-queued",
                bot: &bot,
                logical: &l,
                generation: 0,
                input: "in-queued-ans-1",
                text: "Option A",
                question: Some(&reply),
                admission: None,
                now: 1000,
            })
            .unwrap();

        let listed = directory.list(&HashMap::new());
        assert_eq!(listed[0].state.needs_you, 0);
        // Unread/preview still come from committed messages only.
        assert_eq!(listed[0].state.unread, 1);
        assert!(
            directory
                .list_attention(Some("ws-queued"), &HashMap::new())
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            directory.question_state("ws-queued", &reply),
            Some(QuestionState::Answered)
        );
    }

    #[test]
    fn queued_freeform_input_respects_timestamps_and_skips_already_consumed_inputs() {
        let now_ms = parse_iso_ms("2026-11-27T03:10:00.000Z").unwrap();
        let messages = vec![
            json!({
                "id": "reply-q1",
                "role": "assistant",
                "kind": "agent_reply",
                "content": "Earlier question",
                "createdAt": "2026-11-27T03:01:00.000Z",
                "question": { "options": ["A"] }
            }),
            json!({
                "id": "input-already-in-conv",
                "inputId": "already-in-conv",
                "role": "user",
                "kind": "user_input",
                "content": "Already consumed",
                "createdAt": "2026-11-27T03:02:00.000Z"
            }),
            json!({
                "id": "reply-q2",
                "role": "assistant",
                "kind": "agent_reply",
                "content": "Newer question",
                "createdAt": "2026-11-27T03:05:00.000Z",
                "question": { "options": ["B"] }
            }),
        ];

        // 1. An already-consumed input (crash before cursor advance) must NOT supersede reply-q2.
        // 2. An older freeform queued input (03:04) must NOT supersede reply-q2 (03:05).
        let stale_queued = vec![
            QueuedInputMeta {
                input_id: "already-in-conv".into(),
                created_at: "2026-11-27T03:02:00.000Z".into(),
                answer_to: None,
            },
            QueuedInputMeta {
                input_id: "older-freeform".into(),
                created_at: "2026-11-27T03:04:00.000Z".into(),
                answer_to: None,
            },
        ];
        let states_keep = project_reply_questions_with_queued(&messages, &stale_queued, now_ms);
        assert_eq!(states_keep["reply-q1"].state, QuestionState::Superseded);
        assert_eq!(states_keep["reply-q2"].state, QuestionState::Open);

        // 3. A newer freeform queued input (03:06 >= 03:05) supersedes reply-q2 immediately.
        let newer_queued = vec![QueuedInputMeta {
            input_id: "newer-freeform".into(),
            created_at: "2026-11-27T03:06:00.000Z".into(),
            answer_to: None,
        }];
        let states_superseded =
            project_reply_questions_with_queued(&messages, &newer_queued, now_ms);
        assert_eq!(
            states_superseded["reply-q2"].state,
            QuestionState::Superseded
        );
    }

    #[test]
    fn project_bot_attention_excludes_matter_owned_confirmations_and_completion_reviews() {
        let dir = tempdir().unwrap();
        let profiles = BotProfileStore::new(dir.path());
        let (mut profile, _) = profiles
            .create(&crate::CreateBotProfile {
                workspace_id: "ws-matter-attn",
                display_name: "MatterAttnBot",
                managed: false,
                agent_conversation_id: "p-conv",
                avatar_salt: "",
            })
            .unwrap();
        profile.acceptance_policy = Some("confirm".into());
        let profile = profiles.save(profile).unwrap();

        let owner = |id: &str| {
            Some(peer_protocol::project_matter::MatterOwner {
                matter_id: id.into(),
                matter_number: Some(31),
                follow_up_epoch: 0,
                run_available: true,
            })
        };
        let make_session =
            |sid: &str,
             status: &str,
             matter_owner: Option<peer_protocol::project_matter::MatterOwner>,
             result_confirmation_required: Option<bool>,
             completion_review_required: bool| BotListSession {
                session_id: sid.into(),
                matter_owner,
                title: sid.into(),
                status: status.into(),
                updated_at: Some("2026-12-14T00:01:00.000Z".into()),
                started_at: None,
                ended_at: None,
                result_confirmation_required,
                completion_review_required,
                conversation_id: None,
                queue_reason: None,
                follow_up: None,
                phase_label: None,
                anchor_message_id: None,
                plan_id: None,
            };

        let sessions = vec![
            make_session(
                "sess-m-ready-none",
                "result_ready",
                owner("m-1"),
                None,
                false,
            ),
            make_session(
                "sess-m-ready-true",
                "result_ready",
                owner("m-2"),
                Some(true),
                false,
            ),
            make_session("sess-m-dod", "waiting_user", owner("m-3"), None, true),
            make_session("sess-p-ready", "result_ready", None, Some(true), false),
            make_session("sess-p-dod", "waiting_user", None, None, true),
        ];

        let now_ms = parse_iso_ms("2026-12-14T00:05:00.000Z").unwrap();
        let attention = project_bot_attention(&profile, &[], &sessions, &[], now_ms);
        let ids: Vec<&str> = attention.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["card:confirm_result:sess-p-ready", "completion:sess-p-dod"]
        );
        assert!(
            attention
                .iter()
                .all(|item| item.kind == AttentionKind::Confirmation)
        );

        let item = project_bot_list_item(profile, None, &sessions, &attention, None);
        assert_eq!(item.state.needs_you, 2);
    }

    #[test]
    fn r43_initial_roster_16_bots_and_orphan_isolation_bench() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let profiles = crate::BotProfileStore::new(home);
        let mut k = peer_store::matter::v10::MatterKernelV10::open_live(home).unwrap();
        for i in 0..16usize {
            let ws = format!("ws-roster-{i:02}");
            let (profile, _) = profiles
                .create(&crate::profile::CreateBotProfile {
                    workspace_id: &ws,
                    display_name: &format!("Bot {i}"),
                    managed: false,
                    agent_conversation_id: &uuid::Uuid::new_v4().to_string(),
                    avatar_salt: &format!("salt-{i}"),
                })
                .unwrap();
            k.register_bot(&ws, profile.registration_id.as_deref().unwrap())
                .unwrap();
        }
        drop(k);
        // Orphan empty directory must never poison the global roster.
        std::fs::create_dir_all(home.join("projects/orphan")).unwrap();

        let directory = BotDirectory::new(home);
        // Warm once for DB page cache, then measure repeated calls.
        let (first, isolated) = directory.initial_roster().unwrap();
        assert_eq!(first.len(), 16);
        assert_eq!(isolated, 0);

        let mut samples = Vec::with_capacity(20);
        for _ in 0..20 {
            let t0 = std::time::Instant::now();
            let (items, iso) = directory.initial_roster().unwrap();
            samples.push(t0.elapsed().as_secs_f64() * 1_000.0);
            assert_eq!(items.len(), 16);
            assert_eq!(iso, 0);
        }
        samples.sort_by(f64::total_cmp);
        let p50 = samples[samples.len() / 2];
        let p99 = samples[samples.len() * 99 / 100];
        eprintln!("BENCH initial_roster_16_bots_plus_orphan: p50={p50:.3}ms p99={p99:.3}ms");
    }
}

#[cfg(test)]
mod shadow_catalog;
