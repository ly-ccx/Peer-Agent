//! Stateless protocol adapters. The caller owns the sequence and transport lease.
use super::{AcpEvent, ClaudeObservation, CodexObservation, ExternalImageAttachment};
use crate::{
    CancellationToken,
    model::{ModelDelta, ModelError, ModelTurn, PreparedRequest},
};
use peer_protocol::{
    driver_ir::*,
    runtime_harness::{RuntimeFrozenIdentity, RuntimeKind},
    runtime_manifest::RuntimeManifest,
};
use std::time::{SystemTime, UNIX_EPOCH};

pub type FrozenTurn = RuntimeFrozenIdentity;
pub enum ContextPlan<'a> {
    Native(&'a PreparedRequest<'a>),
    External {
        prompt: &'a str,
        images: &'a [ExternalImageAttachment],
    },
}
pub struct DriverTurnRequest<'a, 'ctx> {
    pub frozen: &'a FrozenTurn,
    pub manifest: &'a RuntimeManifest,
    pub workspace: &'a str,
    pub context: ContextPlan<'ctx>,
    pub projection: &'a [String],
    pub admitted: &'a (dyn Fn() -> bool + Send + Sync),
    pub cancel: &'ctx CancellationToken,
}
pub trait RuntimeDriver {
    const KIND: RuntimeKind;
    type Frame<'a>;
    fn translate(frame: &Self::Frame<'_>) -> Option<DriverEvent>;
    fn begin(
        request: &DriverTurnRequest<'_, '_>,
        session: Option<String>,
        resumed: bool,
    ) -> Result<DriverEvent, &'static str> {
        let f = request.frozen;
        if request.cancel.is_cancelled() {
            return Err("CANCELLED");
        }
        if !(request.admitted)() {
            return Err("runtime_authority_changed");
        }
        if request.manifest.kind() != Self::KIND
            || f.run_runtime_kind != Self::KIND
            || f.manifest_id
                .as_deref()
                .is_some_and(|id| id != request.manifest.id)
            || f.attempt_id.is_empty()
            || request.workspace.is_empty()
            || matches!(request.context, ContextPlan::Native(_))
                != (Self::KIND == RuntimeKind::Peer)
        {
            return Err("frozen_runtime_unavailable");
        }
        Ok(DriverEvent::Started {
            native_session_id: session,
            resumed,
            runtime_kind: Self::KIND,
            manifest_id: request.manifest.id.clone(),
            instance_id: f.runtime_instance_id.clone(),
            effective_model: f.model.clone(),
            effective_effort: f.effort.clone(),
        })
    }
}
pub struct DriverStream {
    attempt_id: String,
    turn_id: String,
    seq: u64,
}
impl DriverStream {
    pub fn new(f: &FrozenTurn) -> Self {
        Self {
            attempt_id: f.attempt_id.clone(),
            turn_id: f.turn_id.clone(),
            seq: 0,
        }
    }
    pub fn envelope(&mut self, event: DriverEvent) -> DriverEventEnvelope {
        self.seq = self.seq.saturating_add(1);
        DriverEventEnvelope {
            attempt_id: self.attempt_id.clone(),
            turn_id: Some(self.turn_id.clone()),
            seq: self.seq,
            occurred_at_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            event,
        }
    }
}
pub struct PeerNativeDriver;
/// A borrowed physical dispatch. The host retains the compiled request for
/// cache-stable retries and revalidates its policy gate at the actual send.
pub struct NativeSession<'a> {
    prepared: &'a PreparedRequest<'a>,
    cancel: &'a CancellationToken,
}
impl PeerNativeDriver {
    pub fn open<'a>(
        req: &DriverTurnRequest<'_, 'a>,
    ) -> Result<(DriverEvent, NativeSession<'a>), ModelError> {
        let event = Self::begin(req, None, false).map_err(ModelError::new)?;
        let ContextPlan::Native(prepared) = req.context else {
            return Err(ModelError::new("runtime_invalid_transition"));
        };
        Ok((
            event,
            NativeSession {
                prepared,
                cancel: req.cancel,
            },
        ))
    }
}
impl NativeSession<'_> {
    pub async fn drive<G>(
        self,
        deadline: Option<tokio::time::Instant>,
        admit: impl Fn() -> Result<G, ModelError> + Sync,
        mut publish: impl std::ops::AsyncFnMut(Option<DriverEvent>) -> Result<(), ModelError>,
        observed: impl FnOnce(i64, u64, bool),
    ) -> Result<ModelTurn, ModelError> {
        self.prepared
            .send_observed(
                self.cancel,
                deadline,
                admit,
                async |delta| publish(PeerNativeDriver::translate(&delta)).await,
                observed,
            )
            .await
    }
}
pub struct CodexDriver;
pub struct ClaudeDriver;
pub struct AcpDriver;

fn delta(channel: ContentChannel, text: &str, item_id: Option<String>) -> Option<DriverEvent> {
    Some(DriverEvent::ContentDelta {
        channel,
        text: text.into(),
        item_id,
    })
}
use ContentChannel::{Reasoning, Text};
impl RuntimeDriver for PeerNativeDriver {
    const KIND: RuntimeKind = RuntimeKind::Peer;
    type Frame<'a> = ModelDelta<'a>;
    fn translate(frame: &ModelDelta<'_>) -> Option<DriverEvent> {
        match frame {
            ModelDelta::Text(s) => delta(Text, s, None),
            ModelDelta::Thinking(s) => delta(Reasoning, s, None),
            ModelDelta::ReplyDraft(s) => delta(Text, s, Some("reply_draft".into())),
            ModelDelta::ToolIntent => None,
        }
    }
}
impl RuntimeDriver for CodexDriver {
    const KIND: RuntimeKind = RuntimeKind::Codex;
    type Frame<'a> = CodexObservation;
    fn translate(frame: &CodexObservation) -> Option<DriverEvent> {
        match frame {
            CodexObservation::Delta(s) => delta(Text, s, None),
            CodexObservation::ReasoningSummaryDelta {
                item_id,
                summary_index,
                delta: s,
            } => delta(
                Reasoning,
                s,
                Some(format!("codex-summary-{item_id}-{summary_index}")),
            ),
            CodexObservation::Usage(u) => {
                let total = u.get("total").unwrap_or(u);
                let last = u.get("last").unwrap_or(u);
                let used = last["totalTokens"]
                    .as_u64()
                    .or_else(|| total["totalTokens"].as_u64())
                    .or_else(|| {
                        last["inputTokens"]
                            .as_u64()
                            .or_else(|| total["inputTokens"].as_u64())?
                            .checked_add(
                                last["outputTokens"]
                                    .as_u64()
                                    .or_else(|| total["outputTokens"].as_u64())
                                    .unwrap_or(0),
                            )
                    });
                Some(DriverEvent::UsageReported {
                    uncached_input_tokens: total["inputTokens"].as_u64(),
                    cache_read_tokens: total["cachedInputTokens"].as_u64(),
                    cache_write_tokens: total["cacheWriteInputTokens"].as_u64(),
                    output_tokens: total["outputTokens"].as_u64(),
                    accounting_mode: UsageAccountingMode::InclusiveCache,
                    context_used: used,
                    context_window: u["modelContextWindow"]
                        .as_u64()
                        .or_else(|| last["modelContextWindow"].as_u64()),
                    is_final: false,
                })
            }
            _ => None,
        }
    }
}
impl RuntimeDriver for ClaudeDriver {
    const KIND: RuntimeKind = RuntimeKind::ClaudeCode;
    type Frame<'a> = ClaudeObservation;
    fn translate(frame: &ClaudeObservation) -> Option<DriverEvent> {
        match frame {
            ClaudeObservation::Text(s) => delta(Text, s, None),
            ClaudeObservation::Thinking { text, .. } => delta(Reasoning, text, None),
            _ => None,
        }
    }
}
impl RuntimeDriver for AcpDriver {
    const KIND: RuntimeKind = RuntimeKind::Acp;
    type Frame<'a> = AcpEvent;
    fn translate(frame: &AcpEvent) -> Option<DriverEvent> {
        match frame {
            AcpEvent::Text(s) => delta(Text, s, None),
            AcpEvent::Thought(s) => delta(Reasoning, s, None),
            AcpEvent::Usage { used, size } => Some(DriverEvent::UsageReported {
                uncached_input_tokens: None,
                cache_read_tokens: None,
                cache_write_tokens: None,
                output_tokens: None,
                accounting_mode: UsageAccountingMode::SeparateCache,
                context_used: Some(*used),
                context_window: Some(*size),
                is_final: false,
            }),
            _ => None,
        }
    }
}
pub fn separate_usage(u: &peer_protocol::UsageAmounts, is_final: bool) -> DriverEvent {
    DriverEvent::UsageReported {
        uncached_input_tokens: Some(u.input_tokens),
        cache_read_tokens: Some(u.cache_read_tokens),
        cache_write_tokens: Some(u.cache_write_tokens),
        output_tokens: Some(u.output_tokens),
        accounting_mode: UsageAccountingMode::SeparateCache,
        context_used: Some(u.total_tokens),
        context_window: None,
        is_final,
    }
}

use super::{
    AcpLease, ClaudeStreamJsonDriver, CodexLease, CodexOperation, HarnessRuntime, HarnessTranscript,
};

/// Linear transport ownership, separate from the four stateless adapters.
pub enum Session {
    Codex(CodexLease, String, super::CodexApprovalBridge),
    Claude(Box<ClaudeStreamJsonDriver>, super::ClaudeApprovalBridge),
    Acp(AcpLease, super::AcpApprovalBridge),
}
pub enum Observation {
    Codex(CodexObservation),
    Claude(ClaudeObservation),
    Acp(AcpEvent),
}
impl Session {
    pub fn identity(&mut self) -> DriverStopProof {
        let pid = match self {
            Self::Codex(l, _, _) => l.driver().pid(),
            Self::Claude(d, _) => d.process_id(),
            Self::Acp(l, _) => l.driver().pid(),
        };
        DriverStopProof {
            pid: Some(pid),
            start_identity: super::worker_process_identity(pid).map(|(start, _)| start.to_string()),
            exit_code: None,
            stopped: false,
        }
    }
    pub async fn start(
        &mut self,
        req: DriverTurnRequest<'_, '_>,
        transcript: HarnessTranscript,
        resumed: bool,
        dispatched: &mut (dyn FnMut(DriverEvent) + Send),
    ) -> Result<(), &'static str> {
        let ContextPlan::External { prompt, images } = req.context else {
            return Err("runtime_invalid_transition");
        };
        let frozen = req.frozen.clone();
        let event = match self {
            Self::Codex(lease, id, _) => {
                let mut started = Some(CodexDriver::begin(&req, Some(id.clone()), resumed)?);
                lease
                    .driver()
                    .drive_with_dispatch(
                        CodexOperation::Start {
                            identity: Box::new(frozen),
                            transcript: Box::new(transcript),
                            input: prompt.into(),
                            images: images.to_vec(),
                        },
                        Some(&mut || {
                            if let Some(e) = started.take() {
                                dispatched(e)
                            }
                        }),
                    )
                    .await?;
                return Ok(());
            }
            Self::Claude(driver, _) => {
                let e = ClaudeDriver::begin(&req, Some(driver.session_id().into()), resumed)?;
                driver.start(frozen, transcript, prompt, images).await?;
                e
            }
            Self::Acp(lease, _) => {
                let driver = lease.driver();
                let e = AcpDriver::begin(&req, driver.session_id().map(str::to_owned), resumed)?;
                driver.start(frozen, transcript, prompt, images).await?;
                e
            }
        };
        dispatched(event);
        Ok(())
    }
    pub async fn next(&mut self, cancel: &CancellationToken) -> Result<Observation, &'static str> {
        match self {
            Self::Codex(l, _, _) => l
                .driver()
                .drive(CodexOperation::Next)
                .await
                .map(Observation::Codex),
            Self::Claude(d, _) => d.next(cancel).await.map(Observation::Claude),
            Self::Acp(l, _) => l.driver().next().await.map(Observation::Acp),
        }
    }
    /// Route an approval to the same admitted tool host as the prompt. No
    /// permission is inferred from the incoming observation or the UI.
    pub async fn review(
        &mut self,
        frame: Observation,
        host: &mut crate::conversation_host::DirectTurnToolExecutor<'_>,
        permissions: super::AcpPermissions,
        cancel: &CancellationToken,
        admitted: &(dyn Fn() -> bool + Sync),
        observe: &mut (dyn FnMut(Observation) + Send),
    ) -> Result<(), &'static str> {
        match (self, frame) {
            (
                Self::Codex(l, _, bridge),
                Observation::Codex(CodexObservation::Approval { ticket, item, .. }),
            ) => {
                if let Some(event) = bridge
                    .review_observed(l.driver(), host, ticket, item, cancel, &mut |e| {
                        observe(Observation::Codex(e))
                    })
                    .await?
                {
                    observe(Observation::Codex(event));
                }
                Ok(())
            }
            (Self::Claude(d, bridge), Observation::Claude(ClaudeObservation::Approval(req))) => {
                bridge
                    .review(d, host, *req, cancel, admitted, &mut |e| {
                        observe(Observation::Claude(e))
                    })
                    .await
            }
            (Self::Acp(l, bridge), Observation::Acp(AcpEvent::Permission(req))) => {
                bridge
                    .review_observed(l.driver(), host, req, permissions, cancel, &mut |e| {
                        observe(Observation::Acp(e))
                    })
                    .await
            }
            _ => Err("runtime_invalid_transition"),
        }
    }
    pub async fn close(self, interrupt: bool, reuse: bool) -> Result<(), &'static str> {
        match self {
            Self::Claude(mut d, _) => d.stop().await,
            Self::Codex(mut l, _, _) => {
                if interrupt {
                    let interrupted = l.driver().cancel_turn().await;
                    return l.finish(false).await.and(interrupted);
                }
                l.finish(reuse).await
            }
            Self::Acp(mut l, _) => {
                if interrupt {
                    let interrupted = l.driver().cancel().await;
                    return l.finish(false).await.and(interrupted);
                }
                l.finish(reuse).await
            }
        }
    }
}

/// Preserve the vendor's cache convention through to the single accounting
/// rule used by the transcript and the live consumer.
pub(super) fn amounts(
    mode: UsageAccountingMode,
    input: u64,
    output: u64,
    read: u64,
    write: u64,
) -> Option<peer_protocol::UsageAmounts> {
    let input = mode.uncached(Some(input), Some(read), Some(write))?;
    Some(peer_protocol::UsageAmounts {
        input_tokens: input,
        output_tokens: output,
        cache_read_tokens: read,
        cache_write_tokens: write,
        total_tokens: input
            .checked_add(read)?
            .checked_add(write)?
            .checked_add(output)?,
    })
}

impl Observation {
    pub fn approval(&self) -> Option<DriverEvent> {
        let (id, name) = match self {
            Self::Codex(CodexObservation::Approval { item, .. }) => {
                (item["id"].as_str()?, item["type"].as_str()?)
            }
            Self::Claude(ClaudeObservation::Approval(request)) => {
                (request.id.as_str(), request.tool)
            }
            Self::Acp(AcpEvent::Permission(request)) => (
                request.tool["toolCallId"].as_str()?,
                request.tool["kind"].as_str().unwrap_or("tool"),
            ),
            _ => return None,
        };
        if id.is_empty() || id.len() > 256 {
            return None;
        }
        Some(DriverEvent::ToolCallRequested {
            call_id: id.into(),
            tool_name: name.into(),
            arguments_preview: None,
            approval_needed: Some(DriverApprovalPrompt {
                request_id: id.into(),
                summary: "".into(),
            }),
        })
    }
}
