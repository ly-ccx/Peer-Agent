//! Strongly typed conversation, quiet-rail, approval, decision-gate, handoff,
//! and inline-canvas RPC payloads matching `crates/peer-core-rpc/src/`
//! (`project_bot_read.rs`, `project_bot_live.rs`, `project_attachments_rpc.rs`).

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use serde_json::Value;
pub(crate) mod trace_timing;
use trace_timing::TraceTiming;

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
    #[serde(default, rename = "size", alias = "sizeBytes")]
    pub size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_blob_digest: Option<String>,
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
    Text,
    Image,
    Folder,
    Unsupported,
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
    Responding,
    Received,
    Uncertain,
    Stopped,
    WaitingForTurn,
    Held,
    ModelUnavailable,
    Blocked,
    NeedsRecovery,
}

/// Background tool/step entry rendered inside the ADR 162 quiet orchestration rail.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuietStepItem {
    #[serde(default)]
    pub trace: Value,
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
    Idle,
    Running,
    Done,
    Warning,
    Failed,
}

impl QuietStepStatus {
    pub fn from_status(status: &str) -> Self {
        use crate::ui::theme::StatusTone;
        match StatusTone::from_status(status) {
            StatusTone::Running => Self::Running,
            StatusTone::Success => Self::Done,
            StatusTone::Warning => Self::Warning,
            StatusTone::Error => Self::Failed,
            StatusTone::Idle => Self::Idle,
        }
    }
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
    Cancelled,
    Expired,
    Unknown,
    Pending,
    UnknownPending,
    Staged,
}

/// Native 「需要你拍板」 decision gate card model.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionGateCardModel {
    #[serde(skip)]
    pub binding: String,
    #[serde(skip)]
    pub number: u32,
    #[serde(skip)]
    pub created_at: String,
    #[serde(skip)]
    pub source_turn: Option<String>,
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
    #[serde(skip)]
    pub selected_option_id: Option<String>,
    #[serde(skip)]
    pub rejected: bool,
}

impl DecisionGateCardModel {
    pub fn row_id(&self) -> String {
        format!(
            "decision:{}:{}:{}",
            self.matter_id, self.gate_id, self.question_id
        )
    }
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

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ReplyDetails {
    #[serde(skip)]
    pub created_ms: Option<i64>,
    #[serde(skip)]
    pub(crate) timing: TraceTiming,
    #[serde(default)]
    pub context_used: Option<u64>,
    #[serde(default)]
    pub context_read: Option<u64>,
    #[serde(default)]
    pub context_input: Option<u64>,
    #[serde(default)]
    pub context_output: Option<u64>,
    #[serde(default)]
    pub context_size: Option<u64>,
    pub model: Option<String>,
    pub effort: Option<String>,
    #[serde(skip)]
    pub live_start_ms: Option<i64>,
    pub duration: Option<u64>,
    pub time: Option<String>,
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub read: Option<u64>,
    pub write: Option<u64>,
    pub cost: Option<String>,
    pub cost_source: Option<String>,
    pub cost_unavailable_reason: Option<String>,
}
impl ReplyDetails {
    fn decode(row: &Value) -> Self {
        let meta = &row["meta"];
        let usage = &meta["usage"];
        let context = &meta["runtimeContextUsage"];
        let timing = &meta["diagnosticTiming"];
        let date = row.get("createdAt").unwrap_or(&row["at"]);
        let date = crate::local_time::instant(date.as_str().unwrap_or(&date.to_string()));
        let duration = timing["durationMs"]
            .as_u64()
            .or_else(|| meta["durationMs"].as_u64())
            .or_else(|| row["durationMs"].as_u64())
            .or_else(|| {
                let start = crate::local_time::instant(timing["startedAt"].as_str()?)?;
                (date? - start).num_milliseconds().try_into().ok()
            });
        let cost = usage["estimatedCost"]
            .as_str()
            .zip(usage["currency"].as_str())
            .filter(|(a, c)| {
                a.parse::<f64>().is_ok_and(|n| n.is_finite() && n >= 0.)
                    && c.len() == 3
                    && c.bytes().all(|b| b.is_ascii_uppercase())
            })
            .map(|(a, c)| format!("{c} {a}"))
            .or_else(|| {
                usage["estimatedCostUsd"]
                    .as_f64()
                    .map(|n| format!("USD {n}"))
            });
        Self {
            created_ms: date.map(|d| d.timestamp_millis()),
            timing: TraceTiming::read(row),
            model: meta["modelLabel"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or_else(|| meta["modelId"].as_str())
                .or_else(|| row["runtimeIdentity"]["model"].as_str())
                .map(str::to_owned),
            effort: meta["effort"]
                .as_str()
                .or_else(|| row["runtimeIdentity"]["effort"].as_str())
                .map(str::to_owned),
            live_start_ms: None,
            duration,
            time: date.map(|d| {
                d.with_timezone(&chrono::Local)
                    .format("%Y-%m-%d %H:%M:%S")
                    .to_string()
            }),
            context_used: context["used"].as_u64(),
            context_read: context["cacheReadTokens"]
                .as_u64()
                .or_else(|| context["cachedReadTokens"].as_u64())
                .or_else(|| context["cachedInputTokens"].as_u64()),
            context_input: context["inputTokens"].as_u64(),
            context_output: context["outputTokens"].as_u64(),
            context_size: context["size"].as_u64().filter(|v| *v > 0),
            input: usage["inputTokens"].as_u64(),
            output: usage["outputTokens"].as_u64(),
            read: usage["cacheReadTokens"]
                .as_u64()
                .or_else(|| usage["cachedReadTokens"].as_u64())
                .or_else(|| usage["cachedInputTokens"].as_u64()),
            write: usage["cacheWriteTokens"]
                .as_u64()
                .or_else(|| usage["cachedWriteTokens"].as_u64()),
            cost,
            cost_source: usage["costSource"].as_str().map(str::to_owned),
            cost_unavailable_reason: usage["costUnavailableReason"].as_str().map(str::to_owned),
        }
    }
}

/// Canonical conversation message row rendered by the virtualized message list.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationMessage {
    #[serde(default)]
    pub details: ReplyDetails,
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
    #[serde(default)]
    pub telemetry: Option<ReplyDetails>,
    pub turn_id: String,
    pub conversation_id: String,
    pub revision: u64,
    pub phase: String,
    pub reply_text: String,
    pub received_placeholder_chars: usize,
    pub active_steps: Vec<QuietStepItem>,
    pub reply_to: Vec<String>,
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
    pub delivery_blocker: Option<Value>,
    pub pending_input_ids: Vec<String>,
    pub ok: bool,
    pub logical_conversation_id: Option<String>,
    pub source_version: Option<String>,
    pub delta_cursor: Option<String>,
    pub has_older: bool,
    pub next_before: Option<String>,
    pub messages: Vec<ConversationMessage>,
    pub active_runtime: Option<RuntimeBinding>,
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
    #[serde(skip)]
    pub binding: String,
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
    pub(crate) runtime: Option<RuntimeBinding>,
    pub(crate) timing: TraceTiming,
    pub telemetry: Option<ReplyDetails>,
    pub workspace_id: String,
    pub conversation_id: String,
    pub turn_id: String,
    pub revision: u64,
    pub seq: Option<u64>,
    pub text_delta: Option<String>,
    pub reply_text_base_len: Option<usize>,
    pub phase: String,
    pub reply_text: String,
    pub finished: bool,
    pub reply_to: Vec<String>,
    pub steps: Vec<QuietStepItem>,
}

fn preview_text(v: &Value) -> Option<String> {
    let value = v["text"].as_str()?.trim();
    if value.is_empty() {
        return None;
    }
    let mut text = value.to_owned();
    if v["truncated"] == true {
        text.push('…')
    }
    Some(text)
}
pub(crate) fn process_steps(act: &Value) -> Vec<QuietStepItem> {
    act.get("segments")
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
                    if matches!(tool_name, "post_reply" | "reasoning" | "thinking") {
                        return None;
                    }
                    let args_summary = preview_text(&seg["input"]).unwrap_or_else(|| {
                        seg.get("argsSummary")
                            .or_else(|| seg.get("summary"))
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned()
                    });
                    let result_summary = preview_text(&seg["result"]).unwrap_or_else(|| {
                        seg.get("resultSummary")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned()
                    });
                    let status =
                        QuietStepStatus::from_status(seg["status"].as_str().unwrap_or_default());
                    Some(QuietStepItem {
                        trace: seg["trace"].clone(),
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
        .unwrap_or_default()
}

/// Engine identity is optional on deltas, and distinct from the model vendor.
pub(crate) fn reported_runtime(act: &Value) -> Option<RuntimeBinding> {
    let identity = &act["runtimeIdentity"];
    let runtime = act
        .get("runtime")
        .or_else(|| act.get("runtimeBinding"))
        .unwrap_or(&act["meta"]);
    let first = |values: &[&Value]| {
        values
            .iter()
            .filter_map(|v| v.as_str())
            .find(|v| !v.trim().is_empty())
            .map(str::to_owned)
    };
    let product = first(&[
        &identity["acpProductId"],
        &identity["manifestId"],
        &runtime["acpProductId"],
        &runtime["manifestId"],
        &act["acpProductId"],
        &act["manifestId"],
    ]);
    let kind = first(&[
        &identity["runRuntimeKind"],
        &runtime["kind"],
        &runtime["runtimeKind"],
        &act["runtimeKind"],
        runtime,
    ])
    .or_else(|| product.as_ref().map(|_| "acp".to_string()))?;
    Some(RuntimeBinding {
        kind,
        acp_product_id: product,
        instance_id: first(&[
            &identity["runtimeInstanceId"],
            &runtime["instanceId"],
            &act["runtimeInstanceId"],
        ]),
        ..Default::default()
    })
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
        let seq = act.get("seq").and_then(Value::as_u64);
        let text_delta = act
            .get("textDelta")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let reply_text_base_len = act
            .get("replyTextBaseLen")
            .and_then(Value::as_u64)
            .map(|n| n as usize);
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
                "done"
                    | "completed"
                    | "turnCompleted"
                    | "error"
                    | "stopped"
                    | "disposed"
                    | "cancelled"
                    | "canceled"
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
        let steps = process_steps(act);
        let has_usage = act["runtimeContextUsage"].is_object()
            || act["usage"].is_object()
            || act["reportedUsage"].is_object();
        let telemetry = has_usage.then(|| {
            let start = act["startedAtMs"].as_i64().or_else(|| {
                crate::local_time::instant(act["startedAt"].as_str()?).map(|v|v.timestamp_millis())
            });
            let now=chrono::Utc::now().timestamp_millis();
            let end=act["finishedAt"].as_str().and_then(crate::local_time::instant).map_or(now,|v|v.timestamp_millis());
            let elapsed=act["elapsedMs"].as_u64().or_else(||end.checked_sub(start?)?.try_into().ok());
            let mut details = ReplyDetails::decode(&serde_json::json!({"meta":{
                "runtimeContextUsage":act["runtimeContextUsage"],"usage":act.get("reportedUsage").unwrap_or(&act["usage"]),"durationMs":elapsed
            }}));
            if !finished {
                details.live_start_ms=start.or_else(|| (elapsed==Some(0)).then_some(now));
            }
            details
        });
        Some(Self {
            runtime: reported_runtime(act).or_else(|| reported_runtime(params)),
            timing: TraceTiming::read(act),
            telemetry,
            workspace_id,
            conversation_id,
            turn_id,
            revision,
            seq,
            text_delta,
            reply_text_base_len,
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
        let failure = item["cards"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|c| c["kind"] == "agent_unavailable");
        let unavailable = item["card"] == "agent_unavailable" || failure.is_some();
        if !unavailable && kind_str == "agent_turn" && content.trim().is_empty() {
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
        let role = if unavailable {
            ConversationRole::Assistant
        } else if matches!(kind_str, "user" | "user_input" | "user_message") || role_str == "user" {
            ConversationRole::User
        } else if matches!(kind_str, "system" | "system_card" | "context_boundary")
            || role_str == "system"
        {
            ConversationRole::System
        } else {
            ConversationRole::Assistant
        };
        let timestamp_label = item
            .get("createdAt")
            .or_else(|| item.get("at"))
            .map(crate::local_time::value)
            .unwrap_or_default();
        let turn_id = item
            .get("turnId")
            .or_else(|| failure?.get("refs")?.get("turnId"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let input_id = item
            .get("inputId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let reply_to: Vec<String> = item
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
                            "text" => AttachmentKind::Text,
                            "image" => AttachmentKind::Image,
                            "folder" | "directory" => AttachmentKind::Folder,
                            "file" => AttachmentKind::File,
                            _ => AttachmentKind::Unsupported,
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
                            size_bytes: a
                                .get("size")
                                .or_else(|| a.get("sizeBytes"))
                                .and_then(Value::as_u64)
                                .unwrap_or(0),
                            text: a["text"].as_str().map(str::to_owned),
                            blob_digest: a["blobDigest"].as_str().map(str::to_owned),
                            draft_blob_digest: a["draftBlobDigest"].as_str().map(str::to_owned),
                            // A history record is never authority to open a local path.
                            local_path: None,
                            data_url: a.get("dataUrl").and_then(Value::as_str).map(str::to_owned),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        let pending = item["pending"].as_str().or_else(|| item["state"].as_str());
        let delivery_state = match pending {
            Some("sending") => DeliveryReceiptState::Sending,
            Some("received" | "queued") => DeliveryReceiptState::Queued,
            Some("effect_unknown" | "unknown_effect") => DeliveryReceiptState::Uncertain,
            Some(
                "unknown" | "failed" | "rejected" | "needs_recovery" | "suspended" | "parked"
                | "paused",
            ) => DeliveryReceiptState::NeedsRecovery,
            _ if role == ConversationRole::User && input_id.is_some() => {
                DeliveryReceiptState::Received
            }
            _ => DeliveryReceiptState::Replied,
        };
        let mut cards = Vec::new();
        if role == ConversationRole::User && delivery_state == DeliveryReceiptState::NeedsRecovery {
            let diag = &item["failure"];
            let code = diag["causeCode"]
                .as_str()
                .or_else(|| item["errorCode"].as_str())
                .unwrap_or("UNKNOWN");
            let stage = if matches!(pending, Some("paused" | "suspended" | "parked")) {
                "paused"
            } else if pending == Some("rejected") {
                "submit"
            } else {
                diag["failureStage"].as_str().unwrap_or_default()
            };
            cards.push(ConversationCard::Failure(FailureCardModel {
                cause_code: code.into(),
                stage_label: stage.into(),
                friendly_message: diag["userSafeMessage"].as_str().unwrap_or_default().into(),
                retryable: false,
                ..Default::default()
            }));
        }
        if unavailable {
            let meta = item
                .get("meta")
                .or_else(|| failure?.get("meta"))
                .unwrap_or(&Value::Null);
            let diag = &meta["diagnostic"];
            let code = diag["causeCode"]
                .as_str()
                .or_else(|| meta["errorCode"].as_str())
                .unwrap_or("UNKNOWN");
            let image = messages.iter().any(|m: &ConversationMessage| {
                reply_to.contains(&m.id)
                    && m.attachments
                        .iter()
                        .any(|a| a.kind == AttachmentKind::Image)
            });
            let friendly = match code {
                "MODEL_MISMATCH" => "当前引擎绑定或凭据可能已变化，请核对引擎与模型后重新发送。",
                "config_lock_busy" => "模型配置暂被占用，消息已保存。",
                "model_auth_rejected" | "OAUTH_FAILED" => {
                    "模型服务拒绝了身份验证，请检查账号或密钥。"
                }
                "model_http_rejected" if image => {
                    "模型拒绝了请求，请检查图片格式或切换到支持图片的模型。"
                }
                "model_http_rejected" => "模型服务拒绝了请求，请检查模型与输入。",
                "runtime_protocol_timeout" | "model_timeout" => "等待回复超时，请检查网络后重试。",
                "UNKNOWN" if image => "未能生成回复，请确认模型支持图片，或移除图片后再试。",
                "UNKNOWN" => "未能生成回复，请检查模型连接和账号后重试。",
                _ => diag["userSafeMessage"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("暂时无法回复，请检查当前引擎。"),
            };
            let retryable = code != "MODEL_MISMATCH"
                && diag["retryable"] != false
                && item["cards"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .flat_map(|card| card["actions"].as_array().into_iter().flatten())
                    .any(|action| {
                        action["id"] == "retry"
                            && action["payload"]["turnId"].as_str() == turn_id.as_deref()
                            && turn_id.as_deref().is_some_and(|t| !t.trim().is_empty())
                    });
            cards.push(ConversationCard::Failure(FailureCardModel {
                turn_id: turn_id.clone().unwrap_or_default(),
                friendly_message: friendly.into(),
                stage_label: diag["failureStage"].as_str().unwrap_or_default().into(),
                cause_code: code.into(),
                diagnostic_id: diag["diagnosticId"].as_str().unwrap_or_default().into(),
                retryable,
                duration_label: None,
            }));
            content.clear();
        }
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
            quiet_steps: item["directSteps"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|step| {
                    Some(QuietStepItem {
                        trace: step["trace"].clone(),
                        id: step["toolCallId"].as_str()?.to_owned(),
                        tool_name: step["action"].as_str()?.into(),
                        status: match QuietStepStatus::from_status(step["status"].as_str()?) {
                            QuietStepStatus::Running => QuietStepStatus::Idle,
                            status => status,
                        },
                        args_summary: step["target"].as_str().unwrap_or_default().into(),
                        result_summary: step["resultSummary"].as_str().unwrap_or_default().into(),
                        duration_ms: step["durationMs"].as_u64(),
                    })
                })
                .collect(),
            quiet_elapsed_label: None,
            cards,
            streaming: false,
            details: ReplyDetails::decode(item),
            runtime_kind: item["meta"]["runtimeKind"]
                .as_str()
                .or_else(|| item["runtimeIdentity"]["runRuntimeKind"].as_str())
                .map(str::to_owned),
            runtime_manifest_id: reported_runtime(item).and_then(|r| r.acp_product_id),
            reply_to,
        });
    }

    // The terminal card references the persisted message id, not the client input id.
    let mut receipts = std::collections::HashMap::new();
    for reply in messages
        .iter()
        .filter(|m| m.role == ConversationRole::Assistant)
    {
        let state = if reply
            .cards
            .iter()
            .any(|c| matches!(c, ConversationCard::Failure(_)))
        {
            DeliveryReceiptState::NeedsRecovery
        } else {
            DeliveryReceiptState::Replied
        };
        for id in &reply.reply_to {
            receipts.insert(id.clone(), state);
        }
    }
    for user in messages
        .iter_mut()
        .filter(|m| m.role == ConversationRole::User)
    {
        if let Some(state) = receipts
            .get(&user.id)
            .or_else(|| user.input_id.as_ref().and_then(|id| receipts.get(id)))
        {
            user.delivery_state = *state;
        }
    }
    for input in raw["pendingInputs"].as_array().into_iter().flatten() {
        let Some(id) = input["inputId"].as_str() else {
            continue;
        };
        let delivery_state = match &raw["deliveryBlocker"] {
            b if b["heldByOtherHost"] == true => DeliveryReceiptState::Held,
            b if b["stage"] == "model" => DeliveryReceiptState::ModelUnavailable,
            b if b.is_object() => DeliveryReceiptState::Blocked,
            _ => DeliveryReceiptState::Queued,
        };
        if let Some(existing) = messages
            .iter_mut()
            .find(|m| m.input_id.as_deref() == Some(id) || m.id == id)
        {
            if matches!(
                existing.delivery_state,
                DeliveryReceiptState::Received | DeliveryReceiptState::Queued
            ) {
                existing.delivery_state = delivery_state;
            }
            continue;
        }
        messages.push(ConversationMessage {
            id: id.to_owned(),
            input_id: Some(id.to_owned()),
            role: ConversationRole::User,
            content: input["text"].as_str().unwrap_or_default().into(),
            timestamp_label: crate::local_time::value(&input["createdAt"]),
            delivery_state,
            ..Default::default()
        });
    }
    // PR #775 rule: strip dangling replyTo IDs not present in the timeline.
    prune_dangling_reply_refs(&mut messages);

    ReadConversationResponse {
        delivery_blocker: raw["deliveryBlocker"]
            .is_object()
            .then(|| raw["deliveryBlocker"].clone()),
        pending_input_ids: raw["pendingInputs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|i| i["inputId"].as_str().map(str::to_owned))
            .collect(),
        ok,
        logical_conversation_id,
        source_version,
        delta_cursor,
        has_older,
        next_before,
        messages,
        active_runtime,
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

fn default_true() -> bool {
    true
}

impl ConversationMessage {
    pub(crate) fn render_key(&self) -> (bool, &str) {
        if self.role == ConversationRole::User
            && let Some(id) = self.input_id.as_deref().filter(|id| !id.is_empty())
        {
            (true, id)
        } else {
            (false, &self.id)
        }
    }
}
