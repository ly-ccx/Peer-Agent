//! Strongly typed conversation, quiet-rail, approval, decision-gate, handoff,
//! and inline-canvas RPC payloads matching `crates/peer-core-rpc/src/`
//! (`project_bot_read.rs`, `project_bot_live.rs`, `project_attachments_rpc.rs`).

#![forbid(unsafe_code)]

pub(crate) mod trace_timing;
use trace_timing::TraceTiming;

use crate::rpc::RuntimeBinding;
pub use peer_contract::conversation::{
    AnswerDecisionRequest, ApprovalDecisionState, AttachmentKind, ComposerAttachmentPayload,
    ConversationRole, DecideApprovalRequest, DecideObligationRequest, DecisionGateCardModel,
    DecisionGateOption, DecisionGateStatus, DeliveryReceiptState, FailureCardModel,
    HandoffCardModel, MatterAnchorModel, NeedsYouBanner, QuietStepStatus, QuoteReference,
    ReadConversationRequest, ReadInlineCanvasRequest, ReadInlineCanvasResponse, SubmitInputRequest,
    SubmitInputResponse, ToolApprovalCardModel,
};
pub use peer_contract::events::DeliveryBlockerWire as DeliveryBlocker;
pub use peer_contract::reply_trace::ReplyTraceTool as ToolTrace;
use peer_contract::{
    events::{
        Activity, ActivityRuntimeBinding, ActivityRuntimeIdentity, Segment, UsageTelemetryWire,
    },
    wire::{ConversationPage, Interaction, Quote},
};
use serde::{Deserialize, Serialize};

pub trait QuietStepStatusExt {
    fn from_status(status: &str) -> QuietStepStatus;
}

impl QuietStepStatusExt for QuietStepStatus {
    fn from_status(status: &str) -> QuietStepStatus {
        use crate::ui::theme::StatusTone;
        match StatusTone::from_status(status) {
            StatusTone::Running => QuietStepStatus::Running,
            StatusTone::Success => QuietStepStatus::Done,
            StatusTone::Warning => QuietStepStatus::Warning,
            StatusTone::Error => QuietStepStatus::Failed,
            StatusTone::Idle => QuietStepStatus::Idle,
        }
    }
}

pub fn step_status_from_str(status: &str) -> QuietStepStatus {
    QuietStepStatus::from_status(status)
}

/// Background tool/step entry rendered inside the ADR 162 quiet orchestration rail.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuietStepItem {
    #[serde(default)]
    pub trace: ToolTrace,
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

fn format_cost(usage: &UsageTelemetryWire) -> Option<String> {
    usage
        .estimated_cost
        .as_deref()
        .zip(usage.currency.as_deref())
        .filter(|(a, c)| {
            a.parse::<f64>().is_ok_and(|n| n.is_finite() && n >= 0.)
                && c.len() == 3
                && c.bytes().all(|b| b.is_ascii_uppercase())
        })
        .map(|(a, c)| format!("{c} {a}"))
        .or_else(|| {
            usage
                .estimated_cost_usd
                .as_ref()
                .map(|n| format!("USD {n}"))
        })
}

impl ReplyDetails {
    fn from_telemetry(
        context: Option<&peer_contract::events::ContextUsageWire>,
        usage: Option<&UsageTelemetryWire>,
        duration: Option<u64>,
    ) -> Self {
        Self {
            duration,
            context_used: context.and_then(|c| c.used),
            context_read: context.and_then(|c| {
                c.cache_read_tokens
                    .or(c.cached_read_tokens)
                    .or(c.cached_input_tokens)
            }),
            context_input: context.and_then(|c| c.input_tokens),
            context_output: context.and_then(|c| c.output_tokens),
            context_size: context.and_then(|c| c.size).filter(|v| *v > 0),
            input: usage.and_then(|u| u.input_tokens),
            output: usage.and_then(|u| u.output_tokens),
            read: usage.and_then(|u| {
                u.cache_read_tokens
                    .or(u.cached_read_tokens)
                    .or(u.cached_input_tokens)
            }),
            write: usage.and_then(|u| u.cache_write_tokens.or(u.cached_write_tokens)),
            cost: usage.and_then(format_cost),
            cost_source: usage.and_then(|u| u.cost_source.clone()),
            cost_unavailable_reason: usage.and_then(|u| u.cost_unavailable_reason.clone()),
            ..Default::default()
        }
    }

    fn decode_interaction(row: &Interaction) -> Self {
        let meta = row.meta.as_ref();
        let usage = meta.and_then(|m| m.usage.as_ref());
        let context = meta.and_then(|m| m.runtime_context_usage.as_ref());
        let timing_meta = meta.and_then(|m| m.diagnostic_timing.as_ref());
        let date = row
            .created_at
            .as_deref()
            .or(row.at.as_deref())
            .and_then(crate::local_time::instant);
        let duration = timing_meta
            .and_then(|t| t.duration_ms)
            .or_else(|| meta.and_then(|m| m.duration_ms))
            .or(row.duration_ms)
            .or_else(|| {
                let start = crate::local_time::instant(timing_meta?.started_at.as_deref()?)?;
                (date? - start).num_milliseconds().try_into().ok()
            });
        let mut details = Self::from_telemetry(context, usage, duration);
        details.created_ms = date.map(|d| d.timestamp_millis());
        details.timing = TraceTiming::read_interaction(row);
        details.model = meta
            .and_then(|m| m.model_label.as_deref())
            .filter(|s| !s.is_empty())
            .or_else(|| meta.and_then(|m| m.model_id.as_deref()))
            .or_else(|| {
                row.runtime_identity
                    .as_ref()
                    .and_then(|r| r.model.as_deref())
            })
            .map(str::to_owned);
        details.effort = meta
            .and_then(|m| m.effort.as_deref())
            .or_else(|| {
                row.runtime_identity
                    .as_ref()
                    .and_then(|r| r.effort.as_deref())
            })
            .map(str::to_owned);
        details.time = date.map(|d| {
            d.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        });
        details
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProtectedCommandDiagnostic {
    pub id: String,
    pub steps: Option<peer_contract::projection::ToolStepCounts>,
    pub block: Option<peer_contract::projection::CommandBlockDetail>,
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
    #[serde(default)]
    pub time_divider: Option<String>,
    #[serde(default)]
    pub quote: Option<QuoteReference>,
    /// A lossy display reference is never suitable for retiring a sent draft.
    #[serde(skip)]
    pub(crate) incomplete_quote: bool,
    /// Presentation only. The attempt projection owns failure and retry authority.
    #[serde(skip)]
    pub(crate) protected_command_diagnostic: Option<ProtectedCommandDiagnostic>,
    #[serde(skip)]
    pub(crate) handoff_issue: Option<(String, peer_contract::projection::HandoffIssue)>,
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
    #[serde(default)]
    pub runtime_kind: Option<String>,
    #[serde(default)]
    pub runtime_manifest_id: Option<String>,
    #[serde(default)]
    pub reply_to: Vec<String>,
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
    pub fn has_live_text(&self) -> bool {
        !self.reply_text.trim().is_empty()
    }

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
    pub delivery_blocker: Option<DeliveryBlocker>,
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

fn preview_text(v: Option<&peer_contract::events::ToolPreview>) -> Option<String> {
    let v = v?;
    let value = v.text.as_deref()?.trim();
    if value.is_empty() {
        return None;
    }
    let mut text = value.to_owned();
    if v.truncated == Some(true) {
        text.push('…');
    }
    Some(text)
}

pub(crate) fn process_steps(segments: Option<&[Segment]>) -> Vec<QuietStepItem> {
    segments
        .unwrap_or_default()
        .iter()
        .enumerate()
        .filter_map(|(idx, seg)| {
            let tool_name = seg
                .tool_name
                .as_deref()
                .or(seg.name.as_deref())
                .or(seg.label.as_deref())?;
            if matches!(tool_name, "post_reply" | "reasoning" | "thinking") {
                return None;
            }
            let args_summary = preview_text(seg.input.as_ref()).unwrap_or_else(|| {
                seg.args_summary
                    .as_deref()
                    .or(seg.summary.as_deref())
                    .unwrap_or_default()
                    .to_owned()
            });
            let result_summary = preview_text(seg.result.as_ref())
                .unwrap_or_else(|| seg.result_summary.clone().unwrap_or_default());
            let status = step_status_from_str(seg.status.as_deref().unwrap_or_default());
            Some(QuietStepItem {
                trace: seg.trace.clone().unwrap_or_default(),
                id: seg.id.clone().unwrap_or_else(|| format!("step-{idx}")),
                tool_name: tool_name.to_owned(),
                args_summary,
                result_summary,
                status,
                duration_ms: seg.duration_ms,
            })
        })
        .collect()
}

pub(crate) fn reported_runtime_fields(
    identity: Option<&ActivityRuntimeIdentity>,
    runtime: Option<&ActivityRuntimeBinding>,
    runtime_kind: Option<&str>,
    acp_product_id: Option<&str>,
    manifest_id: Option<&str>,
    runtime_instance_id: Option<&str>,
) -> Option<RuntimeBinding> {
    let first = |items: &[Option<&str>]| {
        items
            .iter()
            .copied()
            .flatten()
            .find(|v| !v.trim().is_empty())
            .map(str::to_owned)
    };
    let product = first(&[
        identity.and_then(|i| i.acp_product_id.as_deref()),
        identity.and_then(|i| i.manifest_id.as_deref()),
        runtime.and_then(|r| r.acp_product_id.as_deref()),
        runtime.and_then(|r| r.manifest_id.as_deref()),
        acp_product_id,
        manifest_id,
    ]);
    let kind = first(&[
        identity.and_then(|i| i.run_runtime_kind.as_deref()),
        runtime.and_then(|r| r.kind.as_deref()),
        runtime.and_then(|r| r.runtime_kind.as_deref()),
        runtime_kind,
    ])
    .or_else(|| product.as_ref().map(|_| "acp".to_owned()))?;
    Some(RuntimeBinding {
        kind,
        acp_product_id: product,
        instance_id: first(&[
            identity.and_then(|i| i.runtime_instance_id.as_deref()),
            runtime.and_then(|r| r.instance_id.as_deref()),
            runtime_instance_id,
        ]),
        ..Default::default()
    })
}

impl BotActivityNotification {
    pub fn from_envelope(envelope: peer_contract::events::ActivityEnvelope) -> Self {
        let act: Activity = envelope.activity;
        let finished = act.finished_at.is_some()
            || matches!(
                act.phase.as_str(),
                "done"
                    | "completed"
                    | "turnCompleted"
                    | "error"
                    | "stopped"
                    | "disposed"
                    | "cancelled"
                    | "canceled"
            );
        let has_usage = act.runtime_context_usage.is_some()
            || act.usage.is_some()
            || act.reported_usage.is_some();
        let telemetry = has_usage.then(|| {
            let start = act.started_at_ms.or_else(|| {
                crate::local_time::instant(act.started_at.as_deref()?).map(|v| v.timestamp_millis())
            });
            let now = chrono::Utc::now().timestamp_millis();
            let end = act
                .finished_at
                .as_deref()
                .and_then(crate::local_time::instant)
                .map_or(now, |v| v.timestamp_millis());
            let elapsed = act
                .elapsed_ms
                .and_then(|n| u64::try_from(n).ok())
                .or_else(|| end.checked_sub(start?)?.try_into().ok());
            let mut details = ReplyDetails::from_telemetry(
                act.runtime_context_usage.as_ref(),
                act.reported_usage.as_ref().or(act.usage.as_ref()),
                elapsed,
            );
            if !finished {
                details.live_start_ms = start.or_else(|| (elapsed == Some(0)).then_some(now));
            }
            details
        });
        let steps = process_steps(act.segments.as_deref());
        let runtime = reported_runtime_fields(
            act.runtime_identity.as_ref(),
            act.runtime.as_ref().or(act.runtime_binding.as_ref()),
            act.runtime_kind.as_deref(),
            act.acp_product_id.as_deref(),
            act.manifest_id.as_deref(),
            act.runtime_instance_id.as_deref(),
        );
        let timing = TraceTiming::read_activity(&act);
        Self {
            runtime,
            timing,
            telemetry,
            workspace_id: envelope.workspace_id,
            conversation_id: act.conversation_id,
            turn_id: act.turn_id,
            revision: act.revision,
            seq: act.seq,
            text_delta: act.text_delta,
            reply_text_base_len: act.reply_text_base_len,
            phase: act.phase,
            reply_text: act.reply_text,
            finished,
            reply_to: act.reply_to,
            steps,
        }
    }

    pub fn from_params(params: &serde_json::Value) -> Option<Self> {
        let envelope =
            peer_contract::decode_notification::<peer_contract::registry::ProjectBotActivity>(
                peer_contract::registry::PROJECT_BOT_ACTIVITY,
                params.clone(),
            )
            .ok()?;
        Some(Self::from_envelope(envelope))
    }
}

pub fn decode_read_conversation(page: ConversationPage) -> ReadConversationResponse {
    let next_before = page
        .next_cursor
        .or(page.next_before)
        .or(page.before)
        .filter(|x| !x.is_empty());
    let active_runtime = page
        .thread_runtime
        .and_then(|t| {
            t.runtime_candidate
                .or(t.runtime_binding)
                .or(t.locked_runtime)
                .or_else(|| {
                    Some(RuntimeBinding {
                        kind: t.kind?,
                        model: t.model,
                        effort: t.effort,
                        instance_id: t.instance_id,
                        acp_product_id: t.acp_product_id,
                        fast_mode: None,
                    })
                })
        })
        .filter(|b| !b.kind.trim().is_empty());
    let mut messages = Vec::new();
    for (idx, item) in page
        .messages
        .or(page.items)
        .unwrap_or_default()
        .into_iter()
        .enumerate()
    {
        if let Some(msg) = message(idx, item, &messages) {
            messages.push(msg);
        }
    }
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
    let blocker = page.delivery_blocker.clone();
    let mut pending_input_ids = Vec::new();
    for input in page.pending_inputs.unwrap_or_default() {
        let id = input.input_id;
        pending_input_ids.push(id.clone());
        let delivery_state = match blocker.as_ref() {
            Some(b) if b.held_by_other_host == Some(true) => DeliveryReceiptState::Held,
            Some(b) if b.stage.as_deref() == Some("model") => {
                DeliveryReceiptState::ModelUnavailable
            }
            Some(_) => DeliveryReceiptState::Blocked,
            None => DeliveryReceiptState::Queued,
        };
        if let Some(existing) = messages
            .iter_mut()
            .find(|m| m.input_id.as_deref() == Some(id.as_str()) || m.id == id)
        {
            if matches!(
                existing.delivery_state,
                DeliveryReceiptState::Received | DeliveryReceiptState::Queued
            ) {
                existing.delivery_state = delivery_state;
            }
            continue;
        }
        let timestamp_label = input
            .created_at
            .map(|t| match t {
                peer_contract::events::TimeStamp::Iso(s) => crate::local_time::display(&s),
                other => crate::local_time::display(&other.as_display_string()),
            })
            .unwrap_or_default();
        messages.push(ConversationMessage {
            id: id.clone(),
            input_id: Some(id),
            role: ConversationRole::User,
            content: input.text.unwrap_or_default(),
            timestamp_label,
            delivery_state,
            ..Default::default()
        });
    }
    prune_dangling_reply_refs(&mut messages);
    ReadConversationResponse {
        delivery_blocker: blocker,
        pending_input_ids,
        ok: page.ok,
        logical_conversation_id: page.logical_conversation_id.or(page.conversation_id),
        source_version: page.source_version,
        delta_cursor: page.delta_cursor,
        has_older: page
            .has_more
            .or(page.has_older)
            .unwrap_or(next_before.is_some()),
        next_before,
        messages,
        active_runtime,
    }
}

pub(crate) fn message(
    idx: usize,
    item: Interaction,
    _prior: &[ConversationMessage],
) -> Option<ConversationMessage> {
    let kind = item.kind.as_deref().unwrap_or_default();
    let failure_card = item
        .cards
        .as_deref()
        .unwrap_or_default()
        .iter()
        .find(|c| c.kind.as_deref() == Some("agent_unavailable"));
    let unavailable = item.card.as_deref() == Some("agent_unavailable") || failure_card.is_some();
    let mut content = item
        .content
        .clone()
        .or_else(|| item.text.clone())
        .unwrap_or_default();
    if kind == "context_boundary" && content.trim().is_empty() {
        return None;
    }
    if !unavailable && kind == "agent_turn" && content.trim().is_empty() {
        content = item
            .public_updates
            .as_deref()
            .unwrap_or_default()
            .iter()
            .filter_map(|u| u.text.as_deref().or(u.summary.as_deref()))
            .collect::<Vec<_>>()
            .join("\n");
        if content.trim().is_empty() {
            return None;
        }
    }
    let role = if unavailable {
        ConversationRole::Assistant
    } else {
        match (kind, item.role.as_deref()) {
            ("user" | "user_input" | "user_message", _) | (_, Some("user")) => {
                ConversationRole::User
            }
            ("system" | "system_card" | "context_boundary", _) | (_, Some("system")) => {
                ConversationRole::System
            }
            _ => ConversationRole::Assistant,
        }
    };
    let turn_id = item
        .turn_id
        .clone()
        .or_else(|| failure_card.and_then(|c| c.refs.as_ref()?.turn_id.clone()));
    let input_id = item.input_id.clone();
    let reply_to = item.reply_to.clone().unwrap_or_default();
    let quote = item
        .quote_refs
        .as_ref()
        .and_then(|q| {
            let mut iter = q.iter();
            match iter.next()? {
                Quote::Id(message_id) => match iter.next()? {
                    Quote::Id(excerpt) => Some(QuoteReference {
                        message_id: message_id.clone(),
                        excerpt: excerpt.clone(),
                        sender_name: String::new(),
                    }),
                    _ => None,
                },
                Quote::Other(_) => None,
                Quote::Object(o) => Some(QuoteReference {
                    message_id: o.message_id.clone().or_else(|| o.id.clone())?,
                    excerpt: o.excerpt.clone().or_else(|| o.text.clone())?,
                    sender_name: o.sender_name.clone().unwrap_or_default(),
                }),
            }
        })
        .filter(|q| !q.excerpt.is_empty());
    let attachments: Vec<ComposerAttachmentPayload> = item
        .attachments
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(|a| ComposerAttachmentPayload {
            id: a.id.clone(),
            name: a.name.clone(),
            mime_type: a.mime_type.clone().unwrap_or_default(),
            size_bytes: a.size_bytes,
            text: a.text.clone(),
            blob_digest: a.blob_digest.clone(),
            draft_blob_digest: a.draft_blob_digest.clone(),
            kind: match a.kind.as_deref().unwrap_or("file") {
                "text" => AttachmentKind::Text,
                "image" => AttachmentKind::Image,
                "folder" | "directory" => AttachmentKind::Folder,
                "file" => AttachmentKind::File,
                _ => AttachmentKind::Unsupported,
            },
            // A history record is never authority to open a local path.
            local_path: None,
            data_url: a.data_url.clone(),
        })
        .collect();
    let pending = item.pending.as_deref().or(item.state.as_deref());
    let delivery_state = match pending {
        Some("sending") => DeliveryReceiptState::Sending,
        Some("received" | "queued") => DeliveryReceiptState::Queued,
        Some("effect_unknown" | "unknown_effect") => DeliveryReceiptState::Uncertain,
        Some(
            "unknown" | "failed" | "rejected" | "needs_recovery" | "suspended" | "parked"
            | "paused",
        ) => DeliveryReceiptState::NeedsRecovery,
        _ if role == ConversationRole::User && input_id.is_some() => DeliveryReceiptState::Received,
        _ => DeliveryReceiptState::Replied,
    };
    let mut cards = Vec::new();
    if role == ConversationRole::User && delivery_state == DeliveryReceiptState::NeedsRecovery {
        let diag = item.failure.as_ref();
        let code = diag
            .and_then(|d| d.cause_code.as_deref())
            .or(item.error_code.as_deref())
            .unwrap_or("UNKNOWN");
        let stage = if matches!(pending, Some("paused" | "suspended" | "parked")) {
            "paused"
        } else if pending == Some("rejected") {
            "submit"
        } else {
            diag.and_then(|d| d.failure_stage.as_deref())
                .unwrap_or_default()
        };
        cards.push(ConversationCard::Failure(FailureCardModel {
            cause_code: code.into(),
            stage_label: stage.into(),
            friendly_message: diag
                .and_then(|d| d.user_safe_message.clone())
                .unwrap_or_default(),
            retryable: false,
            ..Default::default()
        }));
    }
    if unavailable {
        let meta = item
            .meta
            .as_ref()
            .or_else(|| failure_card.and_then(|c| c.meta.as_ref()));
        let diag = meta.and_then(|m| m.diagnostic.as_ref());
        let code = diag
            .and_then(|d| d.cause_code.as_deref())
            .or_else(|| meta.and_then(|m| m.error_code.as_deref()))
            .unwrap_or("UNKNOWN");
        let friendly = match code {
            "MODEL_MISMATCH" => "当前引擎绑定或凭据可能已变化，请核对引擎与模型后重新发送。",
            "config_lock_busy" => "模型配置暂被占用，消息已保存。",
            "model_auth_rejected" | "OAUTH_FAILED" => "模型服务拒绝了身份验证，请检查账号或密钥。",
            "model_http_rejected" => "模型服务拒绝了请求，请检查模型与输入。",
            "runtime_protocol_timeout" | "model_timeout" | "UNKNOWN" => {
                "还不能确认是否已发送，请先核对记录。"
            }
            "timeline_failed" | "TIMELINE_FAILED" => "暂时读不到会话记录，消息已保留。",
            _ => diag
                .and_then(|d| d.user_safe_message.as_deref())
                .filter(|s| !s.is_empty())
                .unwrap_or("这次没能完成回复，请核对记录。"),
        };
        let retryable = code != "MODEL_MISMATCH"
            && diag.and_then(|d| d.retryable) != Some(false)
            && item
                .cards
                .as_deref()
                .unwrap_or_default()
                .iter()
                .flat_map(|c| c.actions.as_deref().unwrap_or_default())
                .any(|a| {
                    a.id.as_deref() == Some("retry")
                        && a.payload.as_ref().and_then(|p| p.turn_id.as_deref())
                            == turn_id.as_deref()
                        && turn_id.as_deref().is_some_and(|t| !t.trim().is_empty())
                });
        cards.push(ConversationCard::Failure(FailureCardModel {
            turn_id: turn_id.clone().unwrap_or_default(),
            friendly_message: friendly.into(),
            stage_label: diag
                .and_then(|d| d.failure_stage.clone())
                .unwrap_or_default(),
            cause_code: code.into(),
            diagnostic_id: diag
                .and_then(|d| d.diagnostic_id.clone())
                .unwrap_or_default(),
            retryable,
            duration_label: None,
        }));
        content.clear();
    }
    let quiet_steps = item
        .direct_steps
        .as_deref()
        .unwrap_or_default()
        .iter()
        .filter_map(|step| {
            let status = match step_status_from_str(step.status.as_deref()?) {
                QuietStepStatus::Running => QuietStepStatus::Idle,
                other => other,
            };
            Some(QuietStepItem {
                trace: step.trace.clone().unwrap_or_default(),
                id: step.tool_call_id.clone()?,
                tool_name: step.action.clone()?,
                status,
                args_summary: step.target.clone().unwrap_or_default(),
                result_summary: step.result_summary.clone().unwrap_or_default(),
                duration_ms: step.duration_ms,
            })
        })
        .collect();
    let details = ReplyDetails::decode_interaction(&item);
    let runtime_kind = item
        .meta
        .as_ref()
        .and_then(|m| m.runtime_kind.clone())
        .or_else(|| {
            item.runtime_identity
                .as_ref()
                .and_then(|r| r.run_runtime_kind.clone())
        });
    let runtime_manifest_id =
        reported_runtime_fields(item.runtime_identity.as_ref(), None, None, None, None, None)
            .and_then(|r| r.acp_product_id);
    let timestamp_label = item
        .created_at
        .as_deref()
        .or(item.at.as_deref())
        .map(crate::local_time::display)
        .unwrap_or_default();
    let protected_command_diagnostic = item
        .failure
        .as_ref()
        .filter(|d| {
            role == ConversationRole::User
                && kind == "user_input"
                && pending.is_none()
                && input_id.is_some()
                && d.failure_stage.as_deref() == Some("acp_turn")
                && d.cause_code.as_deref() == Some("protected_command_denied")
                && d.retryable == Some(false)
        })
        .and_then(|d| {
            Some(ProtectedCommandDiagnostic {
                id: d.diagnostic_id.clone().filter(|id| !id.is_empty())?,
                steps: d.tool_steps.filter(|steps| steps.denied > 0),
                block: d.command_block,
            })
        });
    let handoff_issue = item
        .failure
        .as_ref()
        .filter(|d| {
            role == ConversationRole::User
                && kind == "user_input"
                && pending.is_none()
                && input_id.is_some()
                && d.failure_stage.as_deref() == Some("model_handoff")
                && d.cause_code.as_deref() == Some("model_handoff_interrupted")
        })
        .and_then(|d| {
            Some((
                d.diagnostic_id.clone().filter(|id| !id.is_empty())?,
                d.handoff_issue?,
            ))
        });
    Some(ConversationMessage {
        handoff_issue,
        protected_command_diagnostic,
        details,
        id: item
            .id
            .or(item.message_id)
            .unwrap_or_else(|| format!("msg-{idx}")),
        turn_id,
        input_id,
        role,
        content,
        timestamp_label,
        time_divider: None,
        incomplete_quote: item.quote_refs.as_deref().is_some_and(|refs| match refs {
            [] => false,
            [Quote::Id(_), Quote::Id(_)] => quote.is_none(),
            _ => true,
        }),
        quote,
        attachments,
        delivery_state,
        quiet_steps,
        quiet_elapsed_label: None,
        cards,
        streaming: false,
        runtime_kind,
        runtime_manifest_id,
        reply_to,
    })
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

#[test]
fn r46_internal_boundary_never_allocates_a_visible_row() {
    for i in 0..50 {
        for generation in [i, i, i + 1, i] {
            let item=serde_json::from_value(serde_json::json!({"id":format!("m-{i}"),"kind":"context_boundary","content":"","nativeSessionGeneration":generation})).unwrap();
            assert!(message(i, item, &[]).is_none());
        }
    }
    let reset = serde_json::from_value(
        serde_json::json!({"id":"reset","kind":"context_boundary","content":"新对话"}),
    )
    .unwrap();
    assert_eq!(message(0, reset, &[]).unwrap().content, "新对话");
}
