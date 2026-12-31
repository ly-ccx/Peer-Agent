//! Host-owned projection, wake input and durable settlement.
use super::{
    external_model_trace::{ExternalModelTrace, OutputVisibility, wall_time_iso},
    *,
};

use peer_protocol::runtime_harness::{RuntimeFrozenIdentity, RuntimeKind};
use std::collections::HashMap;

pub(super) const MAX_REPLY_BYTES: usize = 256 * 1024;

#[derive(Default)]
pub(super) struct TurnContent {
    pub(super) journal: Option<super::logical::LogicalTurn>,
    pub(super) journal_failed: bool,
    pub(super) kernel: Option<super::driver_kernel::DriverTurnKernel>,
    pub(super) reply: String,
    pub(super) streamed: String,
    pub(super) last_stream_frame: Option<std::time::Instant>,
    pub(super) steps: Vec<Value>,
    pub(super) visible_count: usize,
    pub(super) interruption: Option<Value>,
    pub(super) resume_diagnostic: Option<&'static str>,
    pub(super) context_usage: Option<Value>,
    pub(super) reported_usage: Option<Value>,
    pub(super) gateway: bool,
    pub(super) turn_amounts: Option<peer_protocol::UsageAmounts>,
    pub(super) engine_progress: bool,
    pub(super) permission_denied: bool,
    pub(super) acp_boundary: peer_runtime::harness::AcpReplyBoundary,
    pub(super) acp_denial: Option<peer_runtime::harness::AcpPermissionDenial>,
    pub(super) acp_setup_timing: Option<(i64, i64)>,
    pub(super) acp_timeout: Option<peer_runtime::harness::AcpTimeout>,
    pub(super) acp_restore_timeout: Option<peer_runtime::harness::AcpTimeout>,
    pub(super) acp_rpc_error_code: Option<i64>,
    pub(super) model_trace: ExternalModelTrace,
    pub(super) tools: HashMap<String, AcpToolRecord>,
    pub(super) matter_effects: Arc<Mutex<external_control::ExternalMatterEffects>>,
}

impl TurnContent {
    /// Persist only the identity and lifecycle, never tool arguments or output.
    pub(super) fn observe_tool(&mut self, id: &str, name: &str, terminal: bool) {
        let Some(t) = &self.journal else { return };
        let key = crate::sha256_json(&json!([t.turn, id]));
        let kind = if terminal { "end" } else { "start" };
        let cap = match name {
            "claude.Read" | "claude.Grep" | "claude.Glob" | "codex.webSearch" | "acp.read"
            | "acp.search" | "acp.read_file" => name,
            _ => "external",
        };
        self.journal_failed |= t.transport(&json!({"kind":"execution_progress","turnId":t.turn,
            "id":format!("effect:{key}:{kind}"),"externalToolKey":key,"capabilityId":if terminal {""}else{cap},"terminal":terminal})).is_err();
    }

    // Keep the signed no-output command and managed worktree recovery
    // records compatible with existing databases. No successful prior step.
    pub(super) fn has_legacy_denial_receipt(&self) -> bool {
        self.reply.is_empty()
            && self.streamed.is_empty()
            && self.acp_denial.as_ref().is_some_and(|d| {
                matches!(
                    d.denial_reason_code,
                    "protected_command_denied" | "managed_worktree_write_denied"
                ) && matches!(self.steps.as_slice(),[step] if step["result"]["status"]=="denied"
                    && step["result"]["denial"]==json!(d))
            })
    }

    pub(super) fn record_interruption(
        &mut self,
        id: &str,
        engine: &str,
        code: &str,
        age: Option<u64>,
        stopped: Option<bool>,
    ) {
        use peer_protocol::projection::{
            CauseCode as C, FailureFacts, FailureStage as S, FailureSubjectV1,
        };
        let Some(ctx) = super::logical::current(id) else {
            return;
        };
        let cause = match code {
            "HistoricalSourceUnavailable" => C::TimelineFailed,
            "acp_permission_interrupted" if engine == "acp" && stopped == Some(true) => {
                C::AdmissionDenied
            }
            "runtime_control_http_unavailable" => C::RuntimeControlHttpUnavailable,
            "runtime_control_discovery_timeout" => C::RuntimeControlDiscoveryTimeout,
            "runtime_control_empty"
            | "runtime_control_approval_unavailable"
            | "runtime_control_mcp_unavailable"
            | "runtime_control_unavailable" => C::RuntimeControlUnavailable,
            "runtime_process_exited" => C::ProcessExited,
            "runtime_disconnected" => C::StreamDisconnected,
            "runtime_frame_limit" => C::FrameLimit,
            "runtime_invalid_frame" => C::InvalidFrame,
            "runtime_stop_unconfirmed" => C::StopUnconfirmed,
            "CANCELLED" => C::ExecutionInterrupted,
            code if is_authority_interruption(code) => C::ExecutionInterrupted,
            c if c.contains("timeout") => C::ProtocolTimeout,
            c if c.contains("approval") => C::ApprovalUnreconciled,
            _ => C::EngineError,
        };
        let mut facts = FailureFacts::new(
            match engine {
                _ if cause == C::TimelineFailed => S::Timeline,
                "acp" => S::AcpTurn,
                "codex" => S::CodexTurn,
                _ => S::ClaudeTurn,
            },
            cause,
        );
        if let Some((start, end)) = self.model_trace.bounds() {
            facts.duration_ms = end.saturating_sub(start).max(0) as u64;
        }
        if let Ok(f) = facts.bind(
            FailureSubjectV1::Attempt {
                attempt_id: ctx.attempt.clone(),
            },
            None,
            false,
            true,
        ) {
            let failure = f.with_observation(age, stopped);
            self.interruption = Some(
                json!({"engine":engine,"phase":if age.is_some(){"turn"}else{"setup"},"lastObservationAgeMs":age,"stopConfirmed":stopped,"failure":failure}),
            );
            if let Ok(mut slot) = ctx.interruption.lock() {
                *slot = Some(failure);
            }
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct AcpToolRecord {
    pub(super) name: String,
    pub(super) input: Value,
    pub(super) started_ms: i64,
    pub(super) error: Option<String>,
}

pub(super) struct ExternalActivityGuard<'a> {
    runner: &'a ProjectAgentRunner,
    workspace_id: &'a str,
    cancel: &'a CancellationToken,
    settled: bool,
}

impl<'a> ExternalActivityGuard<'a> {
    pub(super) fn new(
        runner: &'a ProjectAgentRunner,
        workspace_id: &'a str,
        cancel: &'a CancellationToken,
    ) -> Self {
        Self {
            runner,
            workspace_id,
            cancel,
            settled: false,
        }
    }

    pub(super) fn disarm(&mut self) {
        self.settled = true;
    }
}

impl Drop for ExternalActivityGuard<'_> {
    fn drop(&mut self) {
        if !self.settled {
            let phase = if self.cancel.is_cancelled() {
                "stopped"
            } else {
                "error"
            };
            self.runner
                .set_activity_phase(self.workspace_id, phase, None, true);
        }
    }
}

pub(super) struct ExternalTurnInput {
    pub(super) input: ProjectInput,
    pub(super) turn_id: String,
    pub(super) reply_to: Vec<String>,
    pub(super) intake_digest: String,
    pub(super) wake_event_ids: Vec<String>,
    pub(super) is_wake: bool,
}

impl ProjectAgentRunner {
    pub(super) fn prepare_external_turn_input(
        &self,
        opts: &RunTurnOptions<'_>,
        retry: Option<&str>,
    ) -> Result<ExternalTurnInput, ProjectError> {
        if opts.kind == "wake" && opts.user_inputs.is_empty() {
            if opts.wake_events.is_empty() {
                return Err(ProjectError::code("invalid_runtime_input"));
            }
            let wake_event_ids: Vec<String> = opts
                .wake_events
                .iter()
                .filter_map(|event| event["eventId"].as_str().map(str::to_owned))
                .collect();
            let wake_hash = crate::sha256_json(&json!([
                "wake",
                opts.conversation_id,
                &wake_event_ids,
                retry
            ]));
            let turn_id = super::logical::current(opts.conversation_id)
                .map(|t| t.turn)
                .unwrap_or_else(|| format!("turn-{wake_hash}"));
            let intake_digest = crate::sha256_json(&json!({
                "kind": "wake",
                "anchors": [],
                "events": &wake_event_ids,
            }));
            let mut lines = vec![
                "[Host background wake notification — summarize the factual outcome concisely for the user and state any required next step. Never fabricate tool results or credentials.]".to_owned(),
            ];
            for event in opts.wake_events.iter().take(12) {
                let kind = event["kind"].as_str().unwrap_or("event");
                let session_id = crate::wake_envelope::wake_event_session_id(event);
                let mut parts = vec![format!("event={kind}")];
                if matches!(kind, "wait_fired" | "wait_expired")
                    && let Some(id) = event["payload"]["waitId"].as_str()
                {
                    parts.push(format!("waitId={id}"));
                    parts.push(format!("outcome={}", event["payload"]["outcome"]));
                }
                if let Some(sid) = session_id {
                    parts.push(format!("sessionId={sid}"));
                    if super::logical::current(opts.conversation_id)
                        .is_some_and(|t| t.isolated_wake)
                    {
                        parts.push(format!("status={}", event["payload"]["status"]));
                    } else if let Ok(report) = self.supervisor.read_report(opts.workspace_id, sid) {
                        parts.push(format!("title={}", report.summary.title));
                        parts.push(format!("status={}", report.summary.status));
                        parts.push(format!("verdict={}", report.verdict_outcome));
                        if let Some(path) = report.report_path.as_deref() {
                            parts.push(format!("reportPath={path}"));
                        }
                        if let Some(question) = report.pending_agent_question.as_deref() {
                            let clean = crate::redact_shell_output(question.trim());
                            if !clean.is_empty() {
                                parts.push(format!("question={}", clip_utf8_bytes(&clean, 600)));
                            }
                        }
                        if let Some(code) = report.failure_code.as_deref() {
                            parts.push(format!("failureCode={code}"));
                        }
                        let summary = crate::redact_shell_output(report.worker_output.trim());
                        if !summary.is_empty() {
                            parts.push(format!("report={}", clip_utf8_bytes(&summary, 1200)));
                        }
                    } else if let Some(status) = event["payload"]["status"].as_str() {
                        parts.push(format!("status={status}"));
                    }
                }
                if let Some(question) = event["payload"]["question"]
                    .as_str()
                    .or_else(|| event["payload"]["summary"].as_str())
                    .or_else(|| event["payload"]["message"].as_str())
                    .filter(|s| !s.trim().is_empty())
                {
                    let clean = crate::redact_shell_output(question.trim());
                    parts.push(format!("detail={}", clip_utf8_bytes(&clean, 600)));
                }
                lines.push(format!("- {}", parts.join(" | ")));
            }
            if let Some(guidance) =
                crate::wake_envelope::candidate_review_guidance(opts.wake_events)
            {
                lines.push(guidance);
            }
            let prompt = lines.join("\n");
            let virtual_input = ProjectInput {
                input_id: format!("wake-{}", &wake_hash[..wake_hash.len().min(32)]),
                runtime_override: None,
                locked_runtime: None,
                workspace_id: opts.workspace_id.to_owned(),
                thread_target: crate::matter::ConversationThreadTarget::MainChat,
                memory_proposal_epoch: None,
                memory_source_origin: Default::default(),
                surface: "wake".to_owned(),
                text: prompt,
                anchor_refs: Vec::new(),
                quote_refs: Vec::new(),
                task_refs: Vec::new(),
                attachment_refs: Vec::new(),
                attachments: None,
                resource_feedback: None,
                created_at: now_iso(),
                memory_source_admission: None,
                answer_to: None,
                history_ref: None,
                history_snapshot_id: None,
                history_confirmed: None,
            };
            return Ok(ExternalTurnInput {
                input: virtual_input,
                turn_id,
                reply_to: Vec::new(),
                intake_digest,
                wake_event_ids,
                is_wake: true,
            });
        }
        let input = opts
            .user_inputs
            .first()
            .ok_or_else(|| ProjectError::code("invalid_runtime_input"))?
            .clone();
        let (turn_id, anchor) = if let Some(t) = super::logical::current(opts.conversation_id) {
            t.check()?;
            (t.turn, t.input_ref)
        } else {
            (
                super::user_attempt_turn_id(opts.conversation_id, &input.input_id, retry),
                format!("input-{}", input.input_id),
            )
        };
        let intake_digest =
            crate::sha256_json(&json!({"kind": "user", "anchors": [&anchor], "events": []}));
        Ok(ExternalTurnInput {
            input,
            turn_id,
            reply_to: vec![anchor],
            intake_digest,
            wake_event_ids: Vec::new(),
            is_wake: false,
        })
    }

    pub(super) fn begin_external_trace(&self, workspace: &str, content: &mut TurnContent) {
        let started = wall_time_iso(content.model_trace.dispatch());
        self.update_activity(workspace, |activity| {
            activity.phase = "thinking".into();
            activity.started_at = started;
            activity.finished_at = None;
            activity.model_spans = content.model_trace.live_spans();
        });
    }

    pub(super) fn freeze_external_trace(&self, workspace: &str, content: &mut TurnContent) {
        content.model_trace.settle(content.model_trace.now_ms());
        if let Some((_, ended)) = content.model_trace.bounds() {
            self.update_activity(workspace, |activity| {
                activity.reply_text =
                    clip_utf8_bytes(&content.streamed, MAX_STREAM_TEXT_BYTES).into();
                activity.finished_at = Some(wall_time_iso(ended));
                activity.model_spans = content.model_trace.live_spans();
            });
        }
    }

    pub(super) fn project_external_approval(
        &self,
        workspace: &str,
        content: &mut TurnContent,
        waiting: bool,
    ) {
        let at = content.model_trace.now_ms();
        if waiting {
            content.model_trace.approval_started(at);
        } else {
            content.model_trace.approval_finished(at);
        }
        self.update_activity(workspace, |activity| {
            activity.model_spans = content.model_trace.live_spans();
        });
    }

    pub(super) fn project_driver_event(
        &self,
        workspace: &str,
        content: &mut TurnContent,
        event: peer_protocol::driver_ir::DriverEvent,
    ) {
        use peer_protocol::driver_ir::{ContentChannel, DriverEvent};
        let event = match content.kernel.as_mut() {
            Some(k) => {
                let Some(event) = k.emit(event) else { return };
                event
            }
            None => event,
        };
        match event {
            DriverEvent::ContentDelta {
                channel: ContentChannel::Text,
                text,
                ..
            } => self.project_external_text(workspace, content, &text),
            DriverEvent::ContentDelta {
                channel: ContentChannel::Reasoning,
                text,
                item_id,
            } => {
                if let Some(id) = item_id {
                    content.engine_progress = true;
                    content
                        .model_trace
                        .observe_output(OutputVisibility::Public, &text);
                    self.update_activity(workspace, |a| {
                        append_external_summary(
                            &mut a.segments,
                            &id,
                            &crate::redact_shell_output(&text),
                        );
                        a.model_spans = content.model_trace.live_spans();
                    });
                } else {
                    self.project_external_thought(workspace, content, &text)
                }
            }
            DriverEvent::UsageReported { .. } => {
                content.engine_progress = true;
                let mut usage = match &content.kernel {
                    Some(k) => k.usage.clone(),
                    None => super::driver_kernel::DriverTurnKernel::context_usage(&event),
                };
                if let Some(parsed) = usage.as_mut()
                    && parsed["size"].is_null()
                    && let Some(size) = content
                        .context_usage
                        .as_ref()
                        .and_then(|v| v["size"].as_u64())
                {
                    parsed["size"] = json!(size);
                }
                if let Some(parsed) = &usage {
                    self.update_activity(workspace, |a| {
                        a.runtime_context_usage = serde_json::from_value(parsed.clone()).ok();
                    });
                }
                content.context_usage = usage;
            }
            _ => {}
        }
    }
    fn project_external_text(&self, workspace: &str, content: &mut TurnContent, delta: &str) {
        content.engine_progress = true;
        content
            .model_trace
            .observe_output(OutputVisibility::Public, delta);
        let available = MAX_REPLY_BYTES.saturating_sub(content.streamed.len());
        let admitted = clip_utf8_bytes(delta, available);
        content.acp_boundary.public_text(admitted);
        content.streamed.push_str(admitted);
        self.publish_stream_frame(workspace, content);
    }

    pub(super) fn project_external_thought(
        &self,
        workspace: &str,
        content: &mut TurnContent,
        delta: &str,
    ) {
        content.engine_progress = true;
        content
            .model_trace
            .observe_output(OutputVisibility::Private, delta);
        self.publish_stream_frame(workspace, content);
    }

    fn publish_stream_frame(&self, workspace: &str, content: &mut TurnContent) {
        let now = std::time::Instant::now();
        if content
            .last_stream_frame
            .is_some_and(|last| now.duration_since(last) < std::time::Duration::from_millis(32))
        {
            return;
        }
        content.last_stream_frame = Some(now);
        let spans = content.model_trace.live_spans();
        let reply = clip_utf8_bytes(&content.streamed, MAX_STREAM_TEXT_BYTES).to_owned();
        self.update_activity(workspace, |activity| {
            if !reply.is_empty() {
                activity.phase = "responding".into();
            }
            activity.reply_text = reply;
            activity.model_spans = spans;
        });
    }

    pub(super) fn record_external_tool_start(
        &self,
        workspace: &str,
        content: &mut TurnContent,
        id: &str,
        name: &str,
        input: Value,
    ) {
        if content.tools.contains_key(id)
            || content.steps.iter().any(|step| step["toolCallId"] == id)
        {
            return;
        }
        content.engine_progress = true;
        if let Some(k) = &mut content.kernel {
            k.request(id, name, None);
        }
        let started_ms = content.model_trace.now_ms();
        content.observe_tool(id, name, false);
        content.model_trace.tool_started(id, started_ms);
        content.visible_count += 1;
        content.tools.insert(
            id.to_owned(),
            AcpToolRecord {
                name: name.to_owned(),
                input: input.clone(),
                started_ms,
                error: None,
            },
        );
        let input_text = input.to_string();
        let preview = json!({
            "text": clip_utf8_bytes(&input_text, 1024),
            "truncated": input_text.len() > 1024,
            "redacted": input_text.contains("[redacted]"),
        });
        self.record_activity_tool_start(
            workspace,
            id,
            name,
            None,
            &wall_time_iso(started_ms),
            preview,
            None,
            Some(content.model_trace.live_spans()),
        );
    }

    pub(super) fn record_external_tool_finish(
        &self,
        workspace: &str,
        content: &mut TurnContent,
        id: &str,
        fallback_name: &str,
        succeeded: bool,
        result: Value,
    ) {
        if content.steps.iter().any(|step| step["toolCallId"] == id) {
            return;
        }
        content.engine_progress = true;
        let ended_ms = content.model_trace.now_ms();
        content.model_trace.tool_finished(id, ended_ms);
        content.observe_tool(id, fallback_name, true);
        let record = content.tools.remove(id);
        let name = record
            .as_ref()
            .map(|r| r.name.clone())
            .unwrap_or_else(|| fallback_name.to_owned());
        let input = record
            .as_ref()
            .map(|r| r.input.clone())
            .unwrap_or_else(|| json!({}));
        let started_ms = record
            .as_ref()
            .map(|r| r.started_ms)
            .unwrap_or(ended_ms)
            .min(ended_ms);
        let duration_ms = ended_ms.saturating_sub(started_ms).max(0) as u64;
        if let Some(k) = &mut content.kernel {
            if record.is_none() {
                k.request(id, &name, None);
            }
            if !k.complete(id, &name, succeeded, &result, duration_ms) {
                return;
            }
        }
        self.record_activity_tool_finish(
            workspace,
            id,
            succeeded,
            &wall_time_iso(ended_ms),
            result.clone(),
            None,
            Some((started_ms, ended_ms, duration_ms)),
            Some(content.model_trace.live_spans()),
            None,
        );
        if content.steps.len() < 100 {
            content.steps.push(json!({
                "toolCallId": id,
                "name": name,
                "input": input,
                "result": result,
                "startedAtMs": started_ms,
                "endedAtMs": ended_ms,
                "durationMs": duration_ms,
            }));
        }
    }

    /// A terminal card is a committed outcome even when the engine produced no reply.
    pub(super) fn persisted_external_failure(
        store: &ConversationStore,
        opts: &RunTurnOptions<'_>,
        prepared: &ExternalTurnInput,
    ) -> Result<Option<AgentTurnOutcome>, ProjectError> {
        let turn_id = &prepared.turn_id;
        let saved =
            store.read_committed_message(opts.conversation_id, &format!("{turn_id}-card"))?;
        let Some(card) = saved.history.messages.first().filter(|row| {
            row["kind"] == "system_card"
                && row["card"] == "agent_unavailable"
                && row["turnId"] == turn_id.as_str()
                && row["meta"]["runtimeIdentity"]["turnId"] == turn_id.as_str()
                && row["replyTo"] == json!(prepared.reply_to)
        }) else {
            return Ok(None);
        };
        let Some(code) = card["meta"]["errorCode"].as_str() else {
            return Ok(None);
        };
        let failure_hold = external_failure_hold(code, card["content"].as_str().unwrap_or(code));
        let halt_foreground = failure_hold.is_some();
        Ok(Some(AgentTurnOutcome {
            turn_id: turn_id.clone(),
            end: TurnEndKind::Failed {
                code: code.to_owned(),
            },
            spawned_session_ids: vec![],
            messaged_session_ids: vec![],
            coordination_event_ids: prepared.wake_event_ids.clone(),
            matter_changes: vec![],
            tool_calls: 0,
            evidenced_results: vec![],
            question: None,
            failure_hold,
            failure_card_in_thread: true,
            delivery_commit_failed: false,
            halt_foreground,
        }))
    }

    pub(super) fn settle_external_turn(
        &self,
        opts: &RunTurnOptions<'_>,
        frozen: &RuntimeFrozenIdentity,
        prepared: &ExternalTurnInput,
        reply_id: &str,
        content: &mut TurnContent,
        result: Result<(), ProjectError>,
    ) -> Result<AgentTurnOutcome, ProjectError> {
        let store = ConversationStore::new(&self.data_home);
        let engine = match frozen.run_runtime_kind {
            RuntimeKind::ClaudeCode => "Claude Code",
            RuntimeKind::Acp => "ACP",
            _ => "Codex CLI",
        };
        let turn = &frozen.turn_id;
        let turn_kind = if prepared.is_wake { "wake" } else { "user" };
        let at = now_iso();
        content.reported_usage = Some(super::reply_usage::external(frozen, content, &at));
        let allow_quiet = prepared.input.surface == "autonomous_wake";
        let reply = if content.reply.trim().is_empty() {
            &content.streamed
        } else {
            &content.reply
        };
        let parsed_quiet = allow_quiet.then(|| super::parse_quiet_reply(reply.trim()));
        let quiet_settled = parsed_quiet.as_ref().is_some_and(|p| p.is_pure_quiet);
        let visible_reply: &str = match &parsed_quiet {
            Some(p) => p.leading_text.trim(),
            None => reply,
        };
        let result = result.and_then(|()| {
            if !quiet_settled && visible_reply.trim().is_empty() {
                Err(ProjectError::code("empty_model_response"))
            } else {
                Ok(())
            }
        });
        let result = match result {
            Err(error) if frozen.run_runtime_kind == RuntimeKind::Acp => {
                Err(classify_acp_interruption(
                    error,
                    content,
                    !quiet_settled && visible_reply.trim().is_empty(),
                ))
            }
            other => other,
        };
        if let Some(kernel) = &mut content.kernel {
            kernel.close(result.as_ref().err().map(|e| e.code))?;
        }
        let diagnostic = (result.is_err() && frozen.run_runtime_kind == RuntimeKind::Acp)
            .then(|| {
                let mut facts = content
                    .acp_denial
                    .as_ref()
                    .map_or_else(|| json!({}), |denial| json!(denial));
                if let Some(timeout) = content.acp_timeout {
                    facts["timeout"] = json!(timeout);
                }
                if let Some(timeout) = content.acp_restore_timeout {
                    facts["restoreTimeout"] = json!(timeout);
                }
                if let Some(code) = content.acp_rpc_error_code {
                    facts["upstreamRpcCode"] = json!(code);
                }
                facts
            })
            .filter(|facts| facts.as_object().is_some_and(|fields| !fields.is_empty()));
        let mut private_diagnostic = None;
        let (phase, end, hold) = match result {
            Ok(()) if quiet_settled => (
                "done",
                TurnEndKind::QuietSettled {
                    reason: "autonomous_step_quiet".into(),
                },
                None,
            ),
            Ok(()) => {
                let mut meta = json!({
                    "model": frozen.model,
                    "runtimeIdentity": frozen,
                    "runtimeResumeDiagnostic": content.resume_diagnostic,
                    "runtimeContextUsage": content.context_usage,
                });
                if let Some(fields) = &content.reported_usage {
                    meta["usage"] = fields.clone();
                } else if let Some(amounts) = &content.turn_amounts {
                    meta["usage"] = json!(amounts);
                }
                if !prepared.wake_event_ids.is_empty() {
                    meta["wakeEventIds"] = json!(prepared.wake_event_ids);
                }
                super::logical::record(
                    &store,
                    opts.conversation_id,
                    &json!({
                        "id": reply_id,
                        "role": "assistant",
                        "kind": "agent_reply",
                        "content": visible_reply,
                        "replyTo": prepared.reply_to,
                        "turnId": turn,
                        "turnKind": turn_kind,
                        "proactive": prepared.is_wake,
                        "createdAt": at,
                        "runtimeIdentity": frozen,
                        "meta": meta,
                    }),
                    &at,
                    None,
                )?;
                (
                    "done",
                    TurnEndKind::ReplyCommitted {
                        message_id: reply_id.into(),
                    },
                    None,
                )
            }
            Err(error) => {
                let stopped = error.code == "CANCELLED";
                let (phase, card, end) = if stopped {
                    ("stopped", "agent_stopped", TurnEndKind::UserStopped)
                } else {
                    (
                        "error",
                        "agent_unavailable",
                        TurnEndKind::Failed {
                            code: error.code.into(),
                        },
                    )
                };
                let message =
                    if frozen.run_runtime_kind == RuntimeKind::Acp && error.detail == error.code {
                        error.code.to_string()
                    } else if stopped {
                        format!("已停止 {engine} 回合。 / {engine} turn stopped.")
                    } else if error.detail == error.code
                        || frozen.run_runtime_kind == RuntimeKind::ClaudeCode
                    {
                        content
                            .interruption
                            .as_ref()
                            .and_then(|d| d["failure"]["userSafeMessage"].as_str())
                            .unwrap_or("执行中断，结果待核对")
                            .to_owned()
                    } else {
                        error.detail.clone()
                    };
                let mut meta = json!({"errorCode":error.code,"runtimeIdentity":frozen});
                let hold = external_failure_hold(error.code, &message);
                if hold.is_some() {
                    meta["inputAutoRetryHeld"] = json!(true);
                }
                if let Some(facts) = &diagnostic {
                    meta["diagnostic"] = facts.clone();
                }
                if super::logical::current(opts.conversation_id).is_some() {
                    private_diagnostic = Some(message.clone());
                }
                super::logical::record(
                    &store,
                    opts.conversation_id,
                    &json!({
                        "id":format!("{turn}-card"),"role":"assistant","kind":"system_card","card":card,
                        "turnId":turn,"turnKind":turn_kind,"replyTo":prepared.reply_to,"content":message,"createdAt":at,
                        "meta":meta,
                        "actions":["retry"],"cards":[{"cardId":format!("card:{card}:{turn}"),"kind":card,"content":message,
                            "actions":[{"id":"retry","channel":"project-agent:retry","payload":{"workspaceId":opts.workspace_id,"turnId":turn}}]}],
                    }),
                    &at,
                    None,
                )?;
                (phase, end, hold)
            }
        };
        let mut activity_end = at.clone();
        let mut diagnostic_timing = json!({"outcome":phase});
        if let Some((started_ms, ended_ms)) = content.model_trace.bounds() {
            diagnostic_timing["startedAt"] = json!(wall_time_iso(started_ms));
            diagnostic_timing["finishedAt"] = json!(wall_time_iso(ended_ms));
            diagnostic_timing["durationMs"] = json!(ended_ms.saturating_sub(started_ms));
            let spans = content.model_trace.settled_spans();
            if !spans.is_empty() {
                diagnostic_timing["modelSpans"] = json!(spans);
            }
        } else if phase != "done"
            && let Some((start, duration)) = content.acp_setup_timing
        {
            activity_end = wall_time_iso(start.saturating_add(duration));
            diagnostic_timing = json!({"outcome":phase,"startedAt":wall_time_iso(start),"finishedAt":activity_end,"durationMs":duration,"modelSpans":[]});
        }
        let mut turn_meta = json!({
            "diagnosticTiming": diagnostic_timing,
            "externalFailureCode": match &end {TurnEndKind::Failed{code}=>Some(code),_=>None},
            "runtimeIdentity": frozen,
            "runtimeResumeDiagnostic": content.resume_diagnostic,
            "runtimeContextUsage": content.context_usage,
        });
        if let Some(fields) = &content.reported_usage {
            turn_meta["usage"] = fields.clone();
        } else if let Some(amounts) = &content.turn_amounts {
            turn_meta["usage"] = json!(amounts);
        }
        if let Some(info) = &content.interruption {
            turn_meta[if info["engine"] == "codex" {
                "codexInterruption"
            } else {
                "externalInterruption"
            }] = info.clone();
        }
        if let Some(k) = &content.kernel {
            if !k.artifacts.is_empty() && phase == "done" {
                turn_meta["driverArtifacts"] = json!(k.artifacts);
            }
            if let Some(proof) = &k.proof {
                turn_meta["driverStopProof"] = json!(proof);
            }
            if k.diagnostics > 0 {
                turn_meta["ignoredDriverFrames"] = json!(k.diagnostics);
            }
        }
        if let Some(detail) = private_diagnostic {
            turn_meta["externalFailureDetail"] = json!(detail);
        }
        if let Some(facts) = diagnostic {
            turn_meta["diagnostic"] = facts;
        }
        if phase == "done" && !prepared.wake_event_ids.is_empty() {
            turn_meta["wakeEventIds"] = json!(prepared.wake_event_ids);
        }
        super::logical::record(
            &store,
            opts.conversation_id,
            &json!({
                "id":turn,"turnId":turn,"turnKind":turn_kind,"kind":"agent_turn","role":"assistant","content":"",
                "createdAt":at,"replyTo":prepared.reply_to,"runtimeIdentity":frozen,
                "meta":turn_meta,
                "rounds":[{"toolCalls":content.steps}],
            }),
            &at,
            None,
        )?;
        if matches!(end, TurnEndKind::QuietSettled { .. }) {
            self.dispose_activity(opts.workspace_id);
        } else {
            self.update_activity(opts.workspace_id, |activity| {
                activity.phase = phase.into();
                activity.reply_text = clip_utf8_bytes(visible_reply, MAX_STREAM_TEXT_BYTES).into();
                activity.finished_at.get_or_insert(activity_end);
                activity.model_spans = content.model_trace.settled_spans().to_vec();
            });
        }
        let failure_card_in_thread = matches!(end, TurnEndKind::Failed { .. });
        let halt_foreground = hold.is_some() || matches!(end, TurnEndKind::CircuitOpen);
        let matter_effects = external_control::ExternalMatterEffects::take(&content.matter_effects);
        Ok(AgentTurnOutcome {
            turn_id: turn.clone(),
            end,
            spawned_session_ids: matter_effects.spawned_session_ids,
            messaged_session_ids: matter_effects.messaged_session_ids,
            coordination_event_ids: prepared.wake_event_ids.clone(),
            matter_changes: matter_effects.matter_changes,
            tool_calls: content.visible_count,
            evidenced_results: vec![],
            question: None,
            failure_hold: hold,
            failure_card_in_thread,
            delivery_commit_failed: false,
            halt_foreground,
        })
    }
}

fn external_failure_hold(code: &str, message: &str) -> Option<FailureHoldSignal> {
    match code {
        "codex_unauthorized" | "claude_unauthorized" | "runtime_acp_auth_required" => {
            Some(FailureHoldSignal::AuthRejected)
        }
        "codex_usage_limit" | "claude_usage_limit" => Some(FailureHoldSignal::UsageLimit {
            retry_after_seconds: None,
            last_error: message.to_owned(),
        }),
        _ => None,
    }
}

fn is_authority_interruption(code: &str) -> bool {
    matches!(
        code,
        "runtime_authority_changed"
            | "authority_check_unavailable"
            | "host_lease_takeover"
            | "policy_revoked"
            | "watcher_lost"
    )
}

pub(super) fn classify_acp_interruption(
    error: ProjectError,
    content: &TurnContent,
    reply_empty: bool,
) -> ProjectError {
    if matches!(
        error.code,
        "CANCELLED" | "runtime_turn_timeout" | "runtime_attempt_effect_unknown"
    ) || is_authority_interruption(error.code)
        || acp_engine_down(error.code)
    {
        return error;
    }
    let connected = content.engine_progress || error.code == "empty_model_response";
    if !connected {
        return error;
    }
    if content.permission_denied {
        // A denial is a tool outcome, not evidence of why a later request,
        // process or connection failed. Keep the independent terminal cause.
        if !matches!(
            error.code,
            "acp_permission_interrupted" | "empty_model_response"
        ) {
            return error;
        }
        return ProjectError::new(
            "acp_permission_interrupted",
            "工具未获授权，回复中断。已完成的操作可能已生效。 / A tool was denied. Earlier actions may have taken effect.",
        );
    }
    if reply_empty || error.code == "empty_model_response" {
        return ProjectError::new(
            "acp_empty_reply",
            "模型本轮未返回正文。已有进展已保留，可以继续尝试。 / The model returned no reply text this turn. Progress so far was kept; you can continue.",
        );
    }
    ProjectError::new(
        "acp_turn_incomplete",
        "这一轮没有完成。已有进展已保留，可以继续尝试。 / This turn did not finish. Progress so far was kept; you can continue.",
    )
}

#[cfg(test)]
#[test]
fn acp_stop_remains_cancelled_after_streaming_text() {
    let content = TurnContent {
        engine_progress: true,
        streamed: "Partial reply".into(),
        ..TurnContent::default()
    };
    let error = classify_acp_interruption(ProjectError::code("CANCELLED"), &content, false);
    assert_eq!(error.code, "CANCELLED");
}

fn acp_engine_down(code: &str) -> bool {
    matches!(
        code,
        "runtime_acp_transport_unavailable"
            | "runtime_acp_version_unsupported"
            | "runtime_acp_auth_required"
            | "runtime_protocol_timeout"
            | "runtime_acp_policy_unverified"
            | "runtime_process_tree_containment_unavailable"
            | "runtime_instance_manifest_mismatch"
            | "runtime_launch_changed"
            | "runtime_acp_method_unsupported"
            | "runtime_acp_session_missing"
            | "runtime_acp_request_failed"
            | "runtime_model_unavailable"
            | "runtime_invalid_identity"
            | "runtime_scope_mismatch"
    )
}

pub(super) fn append_external_summary(segments: &mut Vec<Value>, id: &str, delta: &str) {
    if let Some(segment) = segments.iter_mut().find(|row| row["id"] == id) {
        let mut text = segment["text"].as_str().unwrap_or("").to_owned();
        text.push_str(clip_utf8_bytes(
            delta,
            8000_usize.saturating_sub(text.len()),
        ));
        segment["text"] = json!(text);
    } else if segments.len() < 100 {
        segments
            .push(json!({"kind":"reasoning_summary","id":id,"text":clip_utf8_bytes(delta, 8000)}));
    }
}

#[cfg(test)]
#[test]
fn earlier_denial_does_not_replace_independent_terminal_causes() {
    let content = TurnContent {
        permission_denied: true,
        engine_progress: true,
        ..TurnContent::default()
    };
    for reason in [
        "CANCELLED",
        "runtime_acp_turn_limit",
        "runtime_turn_timeout",
        "runtime_protocol_timeout",
        "runtime_attempt_effect_unknown",
        "runtime_invalid_frame",
        "runtime_disconnected",
        "runtime_process_exited",
        "runtime_frame_limit",
        "runtime_approval_cancelled",
        "runtime_stop_unconfirmed",
        "runtime_acp_turn_failed",
        "runtime_acp_auth_required",
        "runtime_authority_changed",
    ] {
        for empty in [true, false] {
            assert_eq!(
                classify_acp_interruption(ProjectError::code(reason), &content, empty).code,
                reason
            );
        }
    }
    for reason in ["empty_model_response", "acp_permission_interrupted"] {
        assert_eq!(
            classify_acp_interruption(ProjectError::code(reason), &content, true).code,
            "acp_permission_interrupted"
        );
    }
}
