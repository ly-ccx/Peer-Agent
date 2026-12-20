//! Strongly typed conversation, quiet-rail, approval, decision-gate, handoff,
//! and inline-canvas RPC payloads matching `crates/peer-core-rpc/src/`
//! (`project_bot_read.rs`, `project_bot_live.rs`, `project_attachments_rpc.rs`).

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::rpc::RuntimeBinding;

/// Request payload for `project.bot.readConversation`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadConversationRequest {
    pub workspace_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_quiet_feed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delta_cursor: Option<String>,
}

/// Outbound attachment entry accepted by `project.bot.submitInput`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposerAttachmentPayload {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub mime_type: String,
    #[serde(default)]
    pub size_bytes: u64,
    #[serde(default)]
    pub kind: AttachmentKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_url: Option<String>,
}

/// Logical category of an attachment chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentKind {
    #[default]
    File,
    Image,
    Folder,
}

/// Quoted message metadata shown in `UserBubble` and Composer `QuoteChip`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuoteReference {
    pub message_id: String,
    pub sender_name: String,
    pub excerpt: String,
}

/// Honest delivery receipt status for a human message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryReceiptState {
    #[default]
    Replied,
    Sending,
    Queued,
    NeedsRecovery,
}

/// Background tool/step entry rendered inside the ADR 162 quiet orchestration rail.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuietStepItem {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub tool_name: String,
    #[serde(default)]
    pub args_summary: String,
    #[serde(default)]
    pub result_summary: String,
    #[serde(default)]
    pub status: QuietStepStatus,
    #[serde(default)]
    pub duration_ms: Option<u64>,
}

/// Status of an individual quiet-rail background step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuietStepStatus {
    #[default]
    Running,
    Done,
    Warning,
    Failed,
}

/// Single option inside a 「需要你拍板」 decision gate card.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionGateOption {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub recommended: bool,
}

/// Resolution status of a decision gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionGateStatus {
    #[default]
    Open,
    Answered,
}

/// Native 「需要你拍板」 decision gate card model.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionGateCardModel {
    pub gate_id: String,
    pub matter_id: String,
    #[serde(default)]
    pub question_id: String,
    pub prompt: String,
    #[serde(default)]
    pub context_md: Option<String>,
    #[serde(default)]
    pub options: Vec<DecisionGateOption>,
    #[serde(default = "default_true")]
    pub allow_free_text: bool,
    #[serde(default)]
    pub status: DecisionGateStatus,
    #[serde(default)]
    pub answered_summary: Option<String>,
    #[serde(default)]
    pub answered_time: Option<String>,
}

/// Approval resolution state for tool/obligation authorization cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecisionState {
    #[default]
    Pending,
    ApprovedOnce,
    ApprovedSession,
    Denied,
}

/// Direct tool approval or obligation grant card model.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolApprovalCardModel {
    pub approval_id: String,
    #[serde(default)]
    pub is_obligation: bool,
    pub action_title: String,
    pub target_summary: String,
    #[serde(default)]
    pub capability_id: String,
    #[serde(default)]
    pub state: ApprovalDecisionState,
}

/// Embedded Matter anchor card inside main chat (ADR 163).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterAnchorModel {
    pub matter_id: String,
    #[serde(default)]
    pub number: Option<u32>,
    pub title: String,
    pub status_label: String,
    #[serde(default)]
    pub tone: String,
    #[serde(default)]
    pub duration_label: String,
}

/// Handoff card model inside main chat.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffCardModel {
    pub handoff_id: String,
    pub title: String,
    pub summary: String,
    pub branch_name: Option<String>,
    #[serde(default)]
    pub resolved: bool,
    #[serde(default)]
    pub resolved_label: Option<String>,
}

/// In-place turn failure card model with redacted diagnostics (ADR 163).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FailureCardModel {
    pub turn_id: String,
    pub friendly_message: String,
    pub stage_label: String,
    pub cause_code: String,
    pub diagnostic_id: String,
    #[serde(default)]
    pub duration_label: Option<String>,
    #[serde(default = "default_true")]
    pub retryable: bool,
}

/// Structured interactive card embedded under a Bot reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConversationCard {
    DecisionGate(DecisionGateCardModel),
    ToolApproval(ToolApprovalCardModel),
    MatterAnchor(MatterAnchorModel),
    Handoff(HandoffCardModel),
    Failure(FailureCardModel),
}

/// Role of a message row inside a single-Bot conversation timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConversationRole {
    User,
    #[default]
    Assistant,
    System,
}

/// Canonical conversation message row rendered by the virtualized message list.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationMessage {
    pub id: String,
    #[serde(default)]
    pub turn_id: Option<String>,
    #[serde(default)]
    pub input_id: Option<String>,
    #[serde(default)]
    pub role: ConversationRole,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub timestamp_label: String,
    /// Optional natural timeline divider shown immediately above this row (ADR 164).
    #[serde(default)]
    pub time_divider: Option<String>,
    #[serde(default)]
    pub quote: Option<QuoteReference>,
    #[serde(default)]
    pub attachments: Vec<ComposerAttachmentPayload>,
    #[serde(default)]
    pub delivery_state: DeliveryReceiptState,
    #[serde(default)]
    pub quiet_steps: Vec<QuietStepItem>,
    #[serde(default)]
    pub quiet_elapsed_label: Option<String>,
    #[serde(default)]
    pub cards: Vec<ConversationCard>,
    #[serde(default)]
    pub streaming: bool,
    /// Optional runtime badge override captured when the turn ran.
    #[serde(default)]
    pub runtime_kind: Option<String>,
    #[serde(default)]
    pub runtime_manifest_id: Option<String>,
    /// Dangling reply target cleaned per PR #775 when absent from visible timeline.
    #[serde(default)]
    pub reply_to: Vec<String>,
}

/// Bottom single-line blocked Matter notice above the Composer (ADR 163).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NeedsYouBanner {
    pub matter_id: String,
    pub action_id: String,
    pub summary: String,
    #[serde(default)]
    pub focus_decision: bool,
}

/// Live streaming turn state maintained for seamless reattach across Bot switches.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveTurnStreamState {
    pub turn_id: String,
    pub conversation_id: String,
    pub revision: u64,
    pub phase: String,
    pub reply_text: String,
    pub received_placeholder_chars: usize,
    pub active_steps: Vec<QuietStepItem>,
    pub elapsed_label: Option<String>,
    pub finished: bool,
}

impl LiveTurnStreamState {
    /// Returns true once real live streaming text characters have started arriving,
    /// which automatically hides the bottom 「已接收 X 字」 placeholder counter.
    pub fn has_live_text(&self) -> bool {
        !self.reply_text.trim().is_empty()
    }

    /// Returns the placeholder character count only while streaming has NOT yet
    /// started outputting real visible reply text.
    pub fn visible_placeholder_chars(&self) -> Option<usize> {
        if self.finished || self.has_live_text() || self.received_placeholder_chars == 0 {
            None
        } else {
            Some(self.received_placeholder_chars)
        }
    }
}

/// Decoded response from `project.bot.readConversation`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReadConversationResponse {
    pub ok: bool,
    pub logical_conversation_id: Option<String>,
    pub source_version: Option<String>,
    pub delta_cursor: Option<String>,
    pub has_older: bool,
    pub next_before: Option<String>,
    pub messages: Vec<ConversationMessage>,
    pub active_runtime: Option<RuntimeBinding>,
    pub needs_you_banner: Option<NeedsYouBanner>,
}

/// Request payload for `project.bot.submitInput`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmitInputRequest {
    pub workspace_id: String,
    pub input_id: String,
    pub surface: String,
    pub text: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub quote_refs: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<ComposerAttachmentPayload>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_override: Option<RuntimeBinding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer_to: Option<String>,
}

/// Response from `project.bot.submitInput`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmitInputResponse {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub input_id: Option<String>,
    #[serde(default)]
    pub turn_id: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
}

/// Request for `project.bot.decideApproval`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DecideApprovalRequest {
    pub workspace_id: String,
    pub approval_id: String,
    /// `"allow_once"`, `"allow_always"`, `"deny"`, or `"cancel"`.
    pub decision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<String>,
}

/// Request for `project.bot.decideObligation`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DecideObligationRequest {
    pub workspace_id: String,
    pub grant_id: String,
    /// `"confirm"` or `"revoke"`.
    pub decision: String,
}

/// Request for `project.matter.answer_decision` / `project.bot.answerDecisionGate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnswerDecisionRequest {
    pub workspace_id: String,
    pub matter_id: String,
    pub gate_id: String,
    pub question_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub option_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// Request for `project.inline_canvas.read`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadInlineCanvasRequest {
    pub workspace_id: String,
    pub file: String,
}

/// Response from `project.inline_canvas.read`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadInlineCanvasResponse {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub html: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub code: Option<String>,
}

/// Decoded `project.bot.activity` push notification from Peer Core.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BotActivityNotification {
    pub workspace_id: String,
    pub conversation_id: String,
    pub turn_id: String,
    pub revision: u64,
    pub phase: String,
    pub reply_text: String,
    pub finished: bool,
    pub reply_to: Vec<String>,
    pub steps: Vec<QuietStepItem>,
}

impl BotActivityNotification {
    pub fn from_params(params: &Value) -> Option<Self> {
        let act = params.get("activity").unwrap_or(params);
        let workspace_id = act
            .get("workspaceId")
            .or_else(|| params.get("workspaceId"))
            .and_then(Value::as_str)?
            .to_owned();
        let turn_id = act.get("turnId").and_then(Value::as_str)?.to_owned();
        let conversation_id = act
            .get("conversationId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let revision = act.get("revision").and_then(Value::as_u64).unwrap_or(0);
        let phase = act
            .get("phase")
            .and_then(Value::as_str)
            .unwrap_or("thinking")
            .to_owned();
        let reply_text = act
            .get("replyText")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let finished = act.get("finishedAt").is_some_and(|v| !v.is_null())
            || matches!(
                phase.as_str(),
                "done" | "error" | "stopped" | "disposed" | "cancelled" | "canceled"
            );
        let reply_to = act
            .get("replyTo")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let steps = act
            .get("segments")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .enumerate()
                    .filter_map(|(idx, seg)| {
                        let tool_name = seg
                            .get("toolName")
                            .or_else(|| seg.get("name"))
                            .or_else(|| seg.get("label"))
                            .and_then(Value::as_str)?;
                        let args_summary = seg
                            .get("argsSummary")
                            .or_else(|| seg.get("summary"))
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        let result_summary = seg
                            .get("resultSummary")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        let status = match seg.get("status").and_then(Value::as_str).unwrap_or("") {
                            "done" | "ok" | "completed" => QuietStepStatus::Done,
                            "error" | "failed" => QuietStepStatus::Failed,
                            "warning" | "warn" => QuietStepStatus::Warning,
                            _ => QuietStepStatus::Running,
                        };
                        Some(QuietStepItem {
                            id: seg
                                .get("id")
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                                .unwrap_or_else(|| format!("step-{idx}")),
                            tool_name: tool_name.to_owned(),
                            args_summary,
                            result_summary,
                            status,
                            duration_ms: seg.get("durationMs").and_then(Value::as_u64),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        Some(Self {
            workspace_id,
            conversation_id,
            turn_id,
            revision,
            phase,
            reply_text,
            finished,
            reply_to,
            steps,
        })
    }
}

/// Decodes `project.bot.readConversation` JSON tolerantly across both rich
/// interaction envelopes and legacy raw message arrays.
pub fn decode_read_conversation(raw: &Value) -> ReadConversationResponse {
    let ok = raw.get("ok").and_then(Value::as_bool).unwrap_or(true);
    let logical_conversation_id = raw
        .get("logicalConversationId")
        .or_else(|| raw.get("conversationId"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let source_version = raw
        .get("sourceVersion")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let delta_cursor = raw
        .get("deltaCursor")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let next_before = raw
        .get("nextCursor")
        .or_else(|| raw.get("nextBefore"))
        .or_else(|| raw.get("before"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned);
    let has_older = raw
        .get("hasMore")
        .or_else(|| raw.get("hasOlder"))
        .and_then(Value::as_bool)
        .unwrap_or_else(|| next_before.is_some());
    let active_runtime = raw
        .get("threadRuntime")
        .and_then(|tr| {
            tr.get("runtimeCandidate")
                .filter(|v| v.is_object())
                .or_else(|| tr.get("runtimeBinding").filter(|v| v.is_object()))
                .or_else(|| tr.get("lockedRuntime").filter(|v| v.is_object()))
                .or(Some(tr))
        })
        .and_then(|v| serde_json::from_value::<RuntimeBinding>(v.clone()).ok())
        .filter(|b| !b.kind.trim().is_empty());

    let raw_items = raw
        .get("messages")
        .or_else(|| raw.get("items"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut messages = Vec::with_capacity(raw_items.len());
    for (idx, item) in raw_items.iter().enumerate() {
        let kind_str = item.get("kind").and_then(Value::as_str).unwrap_or("");
        let role_str = item.get("role").and_then(Value::as_str).unwrap_or("");
        // Skip purely empty `agent_turn` narration wrappers that have no body text and no cards.
        let mut content = item
            .get("content")
            .or_else(|| item.get("text"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if kind_str == "agent_turn" && content.trim().is_empty() {
            let has_updates = item
                .get("publicUpdates")
                .and_then(Value::as_array)
                .is_some_and(|arr| !arr.is_empty());
            if !has_updates {
                continue;
            }
            if let Some(arr) = item.get("publicUpdates").and_then(Value::as_array) {
                content = arr
                    .iter()
                    .filter_map(|u| {
                        u.get("text")
                            .or_else(|| u.get("summary"))
                            .and_then(Value::as_str)
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
            }
            if content.trim().is_empty() {
                continue;
            }
        }
        let id = item
            .get("id")
            .or_else(|| item.get("messageId"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("msg-{idx}"));
        let role =
            if matches!(kind_str, "user" | "user_input" | "user_message") || role_str == "user" {
                ConversationRole::User
            } else if matches!(kind_str, "system" | "context_boundary") || role_str == "system" {
                ConversationRole::System
            } else {
                ConversationRole::Assistant
            };
        let timestamp_label = item
            .get("createdAt")
            .or_else(|| item.get("at"))
            .and_then(Value::as_str)
            .map(format_hhmm_from_iso)
            .unwrap_or_default();
        let turn_id = item
            .get("turnId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let input_id = item
            .get("inputId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let reply_to = item
            .get("replyTo")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let quote = item
            .get("quoteRefs")
            .and_then(Value::as_array)
            .and_then(|q| {
                let first = q.first()?;
                if let Some(target_id) = first.as_str() {
                    let excerpt = q
                        .get(1)
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    if excerpt.is_empty() {
                        None
                    } else {
                        Some(QuoteReference {
                            message_id: target_id.to_owned(),
                            sender_name: String::new(),
                            excerpt,
                        })
                    }
                } else if let Some(obj) = first.as_object() {
                    let target_id = obj
                        .get("messageId")
                        .or_else(|| obj.get("id"))
                        .and_then(Value::as_str)?
                        .to_owned();
                    let excerpt = obj
                        .get("excerpt")
                        .or_else(|| obj.get("text"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    if excerpt.is_empty() {
                        None
                    } else {
                        Some(QuoteReference {
                            message_id: target_id,
                            sender_name: obj
                                .get("senderName")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned(),
                            excerpt,
                        })
                    }
                } else {
                    None
                }
            });
        let attachments = item
            .get("attachments")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .enumerate()
                    .map(|(a_idx, a)| {
                        let kind = match a.get("kind").and_then(Value::as_str).unwrap_or("file") {
                            "image" => AttachmentKind::Image,
                            "folder" | "directory" => AttachmentKind::Folder,
                            _ => AttachmentKind::File,
                        };
                        ComposerAttachmentPayload {
                            id: a
                                .get("id")
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                                .unwrap_or_else(|| format!("att-{idx}-{a_idx}")),
                            kind,
                            name: a
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("附件")
                                .to_owned(),
                            mime_type: a
                                .get("mimeType")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned(),
                            size_bytes: a.get("sizeBytes").and_then(Value::as_u64).unwrap_or(0),
                            local_path: a
                                .get("path")
                                .or_else(|| a.get("localPath"))
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            data_url: a.get("dataUrl").and_then(Value::as_str).map(str::to_owned),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        let delivery_state = match item.get("pending").and_then(Value::as_str) {
            Some("sending") => DeliveryReceiptState::Sending,
            Some("received" | "queued") => DeliveryReceiptState::Queued,
            Some("unknown" | "failed" | "rejected") => DeliveryReceiptState::NeedsRecovery,
            _ => DeliveryReceiptState::Replied,
        };
        messages.push(ConversationMessage {
            id,
            turn_id,
            input_id,
            role,
            content,
            timestamp_label,
            time_divider: None,
            quote,
            attachments,
            delivery_state,
            quiet_steps: Vec::new(),
            quiet_elapsed_label: None,
            cards: Vec::new(),
            streaming: false,
            runtime_kind: None,
            runtime_manifest_id: None,
            reply_to,
        });
    }

    // PR #775 rule: strip dangling replyTo IDs not present in the timeline.
    prune_dangling_reply_refs(&mut messages);

    ReadConversationResponse {
        ok,
        logical_conversation_id,
        source_version,
        delta_cursor,
        has_older,
        next_before,
        messages,
        active_runtime,
        needs_you_banner: None,
    }
}

/// Strips any `reply_to` entries pointing to message IDs that do not exist in
/// `messages` (PR #775 dangling `replyTo` hygiene).
pub fn prune_dangling_reply_refs(messages: &mut [ConversationMessage]) {
    let valid: std::collections::HashSet<&str> = messages
        .iter()
        .map(|m| m.id.as_str())
        .chain(messages.iter().filter_map(|m| m.input_id.as_deref()))
        .collect();
    let valid_owned: std::collections::HashSet<String> =
        valid.into_iter().map(str::to_owned).collect();
    for msg in messages.iter_mut() {
        msg.reply_to.retain(|id| valid_owned.contains(id));
    }
}

fn format_hhmm_from_iso(iso: &str) -> String {
    if let Some((_, time_part)) = iso.split_once('T')
        && time_part.len() >= 5
    {
        return time_part[..5].to_owned();
    }
    if iso.len() <= 8 {
        return iso.to_owned();
    }
    String::new()
}

fn default_true() -> bool {
    true
}
