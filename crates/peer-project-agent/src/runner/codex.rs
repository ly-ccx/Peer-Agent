//! Project conversation adapter for the admitted Codex App Server.
use super::{
    external_model_trace::{ExternalModelTrace, OutputVisibility, wall_time_iso},
    *,
};
use peer_protocol::runtime_harness::{RuntimeFrozenIdentity, RuntimeKind};
use peer_runtime::harness::{
    CodexApprovalBridge, CodexLease, CodexObservation, CodexOperation, CodexTurnFailure,
    HarnessRole, HarnessRuntime, HarnessTranscript,
};
use std::collections::HashMap;

impl TurnContent {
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
            "runtime_authority_changed" | "CANCELLED" => C::ExecutionInterrupted,
            c if c.contains("timeout") => C::ProtocolTimeout,
            c if c.contains("approval") => C::ApprovalUnreconciled,
            _ => C::EngineError,
        };
        let mut facts = FailureFacts::new(
            match engine {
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
pub(super) const MAX_REPLY_BYTES: usize = 256 * 1024;

#[derive(Default)]
pub(super) struct TurnContent {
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
    pub(super) acp_denial: Option<peer_runtime::harness::AcpPermissionDenial>,
    pub(super) acp_setup_timing: Option<(i64, i64)>,
    pub(super) acp_timeout: Option<peer_runtime::harness::AcpTimeout>,
    pub(super) acp_restore_timeout: Option<peer_runtime::harness::AcpTimeout>,
    pub(super) acp_rpc_error_code: Option<i64>,
    pub(super) model_trace: ExternalModelTrace,
    pub(super) tools: HashMap<String, AcpToolRecord>,
    pub(super) matter_effects: Arc<Mutex<external_control::ExternalMatterEffects>>,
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

fn sanitize_external_value(value: &Value, max_bytes: usize) -> Value {
    match value {
        Value::String(s) => {
            let redacted = crate::redact_shell_output(s);
            json!(clip_utf8_bytes(&redacted, max_bytes))
        }
        Value::Number(_) | Value::Bool(_) | Value::Null => value.clone(),
        other => {
            let redacted = crate::redact_shell_output(&other.to_string());
            json!(clip_utf8_bytes(&redacted, max_bytes))
        }
    }
}

fn codex_item_tool_info(item: &Value) -> Option<(String, Value)> {
    match item["type"].as_str()? {
        "commandExecution" => {
            let mut input = serde_json::Map::new();
            if let Some(cmd) = item.get("command").filter(|v| !v.is_null()) {
                input.insert("command".into(), sanitize_external_value(cmd, 512));
            }
            if let Some(cwd) = item.get("cwd").filter(|v| !v.is_null()) {
                input.insert("cwd".into(), sanitize_external_value(cwd, 256));
            }
            Some(("codex.commandExecution".into(), Value::Object(input)))
        }
        "fileChange" => {
            let mut input = serde_json::Map::new();
            if let Some(changes) = item.get("changes").and_then(Value::as_array) {
                let paths: Vec<Value> = changes
                    .iter()
                    .take(16)
                    .filter_map(|c| {
                        c.get("path")
                            .or_else(|| c.get("filePath"))
                            .map(|p| sanitize_external_value(p, 256))
                    })
                    .collect();
                if !paths.is_empty() {
                    input.insert("paths".into(), Value::Array(paths));
                }
            } else if let Some(path) = item.get("path").filter(|v| !v.is_null()) {
                input.insert("path".into(), sanitize_external_value(path, 256));
            }
            Some(("codex.fileChange".into(), Value::Object(input)))
        }
        "mcpToolCall" => {
            let tool = item["tool"]
                .as_str()
                .or_else(|| item["name"].as_str())
                .unwrap_or("tool");
            let server = item["server"].as_str().unwrap_or("");
            let name = if server.is_empty() {
                format!("codex.mcp.{tool}")
            } else {
                format!("codex.mcp.{server}.{tool}")
            };
            let mut input = serde_json::Map::new();
            if !server.is_empty() {
                input.insert("server".into(), json!(clip_utf8_bytes(server, 128)));
            }
            input.insert("tool".into(), json!(clip_utf8_bytes(tool, 128)));
            if let Some(args) = item.get("arguments").filter(|v| !v.is_null()) {
                input.insert("arguments".into(), sanitize_external_value(args, 512));
            }
            Some((name, Value::Object(input)))
        }
        "webSearch" => {
            let mut input = serde_json::Map::new();
            if let Some(query) = item.get("query").filter(|v| !v.is_null()) {
                input.insert("query".into(), sanitize_external_value(query, 256));
            }
            Some(("codex.webSearch".into(), Value::Object(input)))
        }
        _ => None,
    }
}

fn codex_context_usage(usage: &Value) -> Option<Value> {
    let last = usage.get("last").unwrap_or(usage);
    let total = usage.get("total").unwrap_or(usage);
    let used = last["totalTokens"]
        .as_u64()
        .or_else(|| total["totalTokens"].as_u64())
        .or_else(|| {
            let input = last["inputTokens"]
                .as_u64()
                .or_else(|| last["input_tokens"].as_u64())
                .or_else(|| total["inputTokens"].as_u64())?;
            let output = last["outputTokens"]
                .as_u64()
                .or_else(|| last["output_tokens"].as_u64())
                .or_else(|| total["outputTokens"].as_u64())
                .unwrap_or(0);
            input.checked_add(output)
        })?;
    let mut out = json!({ "used": used });
    if let Some(size) = usage["modelContextWindow"]
        .as_u64()
        .or_else(|| last["modelContextWindow"].as_u64())
    {
        out["size"] = json!(size);
    }
    if let Some(input) = total["inputTokens"].as_u64() {
        out["inputTokens"] = json!(input);
    }
    if let Some(cached) = total["cachedInputTokens"]
        .as_u64()
        .or_else(|| total["cacheReadTokens"].as_u64())
    {
        out["cacheReadTokens"] = json!(cached);
    }
    if let Some(output) = total["outputTokens"].as_u64() {
        out["outputTokens"] = json!(output);
    }
    Some(out)
}

fn same_instance(
    identity: &RuntimeFrozenIdentity,
    runtime_id: &str,
    fingerprint: &str,
    legacy_account: bool,
) -> bool {
    identity.run_runtime_kind == RuntimeKind::Codex
        && identity.runtime_instance_id == runtime_id
        && identity
            .instance_config_fingerprint
            .as_deref()
            .map_or(legacy_account, |previous| previous == fingerprint)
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

    pub(super) fn project_external_text(
        &self,
        workspace: &str,
        content: &mut TurnContent,
        delta: &str,
    ) {
        content.engine_progress = true;
        content
            .model_trace
            .observe_output(OutputVisibility::Public, delta);
        let available = MAX_REPLY_BYTES.saturating_sub(content.streamed.len());
        content.streamed.push_str(clip_utf8_bytes(delta, available));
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
        let started_ms = content.model_trace.now_ms();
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

    pub(super) async fn run_codex_turn(
        &self,
        opts: &RunTurnOptions<'_>,
        selection: &crate::host::DirectRuntimeSelection,
        admission: &super::TurnAdmission<'_>,
        cancel: &CancellationToken,
    ) -> Result<AgentTurnOutcome, ProjectError> {
        let binding = &selection.binding;
        let instance = &selection.instance;
        let prepared_input = self.prepare_external_turn_input(opts, admission.retry_turn)?;
        let input = &prepared_input.input;
        let epoch = self
            .coordination
            .lease_epoch(opts.workspace_id)
            .filter(|_| opts.holds_lease)
            .ok_or_else(|| ProjectError::code("LEASE_REQUIRED"))?;
        let profile = BotProfileStore::new(&self.data_home)
            .read_strict(opts.workspace_id)?
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        let store = ConversationStore::new(&self.data_home);
        let logical = super::logical::current(opts.conversation_id);
        if let Some(t) = &logical {
            t.check()?;
        } else {
            let meta = store
                .read_metadata(opts.conversation_id)?
                .metadata
                .ok_or_else(|| ProjectError::code("CONVERSATION_REQUIRED"))?;
            if !crate::runtime_binding::direct_conversation_owned(
                &profile,
                opts.conversation_id,
                &meta,
            ) {
                return Err(ProjectError::code("runtime_scope_mismatch"));
            }
        };
        let workspace = opts
            .workspace_path
            .canonicalize()
            .map_err(|_| ProjectError::code("invalid_workspace"))?;
        let access = crate::verifier::delegated_access(&self.data_home, opts.workspace_id)?;
        let policy = access.snapshot().map_err(|err| ProjectError::code(err.0))?;
        let still_admitted = || {
            logical.as_ref().is_none_or(|t| t.check().is_ok())
                && self
                    .coordination
                    .holds_generation(opts.workspace_id, &epoch)
                && !self.coordination.takeover_requested(opts.workspace_id)
                && access.snapshot().is_ok_and(|current| current == policy)
        };
        let turn_id = prepared_input.turn_id.clone();
        let transcript = {
            let transcript = HarnessTranscript::new(
                &self.data_home,
                opts.conversation_id,
                opts.workspace_id,
                None,
                HarnessRole::Direct,
            );
            if let Some(t) = logical.clone() {
                transcript.with_foreground(move |m| t.transport(m))
            } else {
                transcript
            }
        };
        let previous = if logical.is_some() {
            None
        } else {
            let existing_intake = store.read_committed_message(
                opts.conversation_id,
                &direct_recovery::intake_id(&turn_id),
            )?;
            existing_intake
                .history
                .messages
                .iter()
                .find_map(|row| row.get("runtimeIdentity"))
                .cloned()
                .map(serde_json::from_value::<RuntimeFrozenIdentity>)
                .transpose()
                .map_err(|_| ProjectError::code("invalid_runtime_identity"))?
        };
        if previous.is_some()
            && let Some(outcome) = Self::persisted_external_failure(&store, opts, &prepared_input)?
        {
            return Ok(outcome);
        }
        let reply_id = format!("{turn_id}-reply");
        let mut content = TurnContent::default();
        self.init_activity_with_priority(
            ProjectAgentActivity {
                runtime_context_usage: None,
                reported_usage: None,
                usage: None,
                workspace_id: opts.workspace_id.into(),
                conversation_id: opts.conversation_id.into(),
                turn_id: turn_id.clone(),
                work_id: None,
                revision: 1,
                started_at: now_iso(),
                prior_work_trace: None,
                finished_at: None,
                reply_to: if matches!(
                    prepared_input.input.surface.as_str(),
                    "decision_gate" | "autonomous_wake"
                ) {
                    Vec::new()
                } else {
                    prepared_input.reply_to.clone()
                },
                phase: "thinking".into(),
                reply_text: String::new(),
                segments: Vec::new(),
                model_spans: Vec::new(),
            },
            !prepared_input.is_wake,
        );
        let mut activity_guard = ExternalActivityGuard::new(self, opts.workspace_id, cancel);

        // Bind recovery and thread resume to the executable and account
        // selection. Changes to labels, idle policy or other instances do
        // not invalidate a previously opened Codex thread.
        let settings = &instance.instance.settings;
        let config_fingerprint =
            crate::runtime_binding::registered_account_fingerprint(instance, &workspace);
        let instance_id = &settings.instance_id;
        let legacy_account = instance_id == "codex-default"
            && settings.binary_path.is_none()
            && settings.config_dir.is_none();
        let runtime_id = if legacy_account {
            "local:codex"
        } else {
            instance_id.as_str()
        };
        let mut frozen = previous.clone().unwrap_or_else(|| RuntimeFrozenIdentity {
            control_fingerprint: None,
            run_runtime_kind: RuntimeKind::Codex,
            runtime_instance_id: runtime_id.into(),
            manifest_id: Some(selection.instance.manifest().id.clone()),
            instance_config_fingerprint: Some(config_fingerprint.clone()),
            model: binding.model.clone(),
            effort: binding.effort.clone(),
            fast_mode: binding.fast_mode,
            profile_revision: Some(crate::sha256_json(&json!(profile))),
            model_provider_id: None,
            account_scope: None,
            account_usage_revision: None,
            worktree_id: None,
            run_id: turn_id.clone(),
            turn_id: turn_id.clone(),
            attempt_id: turn_id.clone(),
        });
        let global_bot = profile.is_global();
        let remote_turn = opts
            .user_inputs
            .iter()
            .any(|input| input.surface == "remote");
        let launched = external_launch::ExternalTurn {
            home: &self.data_home,
            workspace: opts.workspace_id,
            root: &workspace,
            permission: policy.0.into(),
            conversation: opts.conversation_id,
            matter: None,
            matter_run_id: None,
            role: HarnessRole::Direct,
            steward: profile
                .is_global()
                .then(|| self.global_steward(opts.workspace_id, &epoch)),
            matter_host: Some(external_control::MatterControlHost {
                supervisor: Arc::clone(&self.supervisor),
                coordination: Arc::clone(&self.coordination),
                epoch: epoch.clone(),
                holds_lease: opts.holds_lease,
                bus_parent: admission
                    .isolated
                    .and_then(|ctx| ctx.bus_origin.as_ref().map(|(_, id)| id.clone())),
                anchors: prepared_input.reply_to.clone(),
                control: external_control::LeadControl::for_turn(opts, remote_turn),
                effects: Arc::clone(&content.matter_effects),
            }),
            task_commit: None,
        }
        .launch_resources(&selection.instance, &frozen, cancel)
        .await?;
        let external_launch::ExternalLaunch {
            resources: launch,
            control,
            context_note,
        } = launched;
        frozen.control_fingerprint = control.as_ref().and_then(|c| c.fingerprint.clone());
        let gateway_model = launch.model().map(str::to_owned);
        content.gateway = gateway_model.is_some();
        let mut authority = peer_runtime::harness::AuthorityGuard::subscribe(
            &self.data_home,
            opts.workspace_id,
            &still_admitted,
        )
        .map_err(ProjectError::code)?;
        let turn = launch.run(async {
            if let Some(previous) = previous.as_ref()
                && transcript.receipt(previous).map_err(ProjectError::code)?.is_some() {
                    let saved = store.read_committed_message(opts.conversation_id, &reply_id)?;
                    if let Some(text) = saved.history.messages.iter().find_map(|row| row["content"].as_str()) {
                        content.reply = text.to_owned();
                        return Ok(());
                    }
                    return Err(ProjectError::code("runtime_attempt_effect_unknown"));
            }
            let prepared_attachments = crate::attachments::validate_external_input_attachments(
                RuntimeKind::Codex,
                &self.data_home,
                opts.workspace_id,
                input.attachments.as_deref(),
                &input.attachment_refs,
            )?;
            if previous.as_ref().is_some_and(|identity| !same_instance(
                identity, runtime_id, &config_fingerprint, legacy_account,
            )) {
                return Err(ProjectError::code("frozen_runtime_unavailable"));
            }
            let prepared = crate::runtime_binding::prepare_external_direct_turn(
                &store,
                &workspace,
                opts.conversation_id,
                input,
                &selection.instance.manifest().id,
                |identity| same_instance(identity, runtime_id, &config_fingerprint, legacy_account) && crate::runtime_binding::same_control(identity,&frozen),
                crate::runtime_binding::ExternalResumeMode::DispatchSession,
            )?;
            let mut prompt = crate::attachments::append_external_text_attachments(
                external_launch::with_context_note(context_note.as_deref(), prepared.prompt),
                &prepared_attachments.text_blocks,
            );
            let fallback_prompt = prepared.fallback_bridge_prompt.map(|bridged| {
                crate::attachments::append_external_text_attachments(
                    external_launch::with_context_note(context_note.as_deref(), bridged),
                    &prepared_attachments.text_blocks,
                )
            });
            let resume = prepared.resume_session_id;
            // Only a Worker has the frozen checkout claim required by ADR 154 D5.
            // Keep the direct Ask sandbox read-only. Host command review still
            // uses the live policy, never this sandbox ceiling.
            let sandbox_ceiling = match policy.0 {
                peer_protocol::LocalAccessLevel::AskBeforeLocal => peer_protocol::LocalAccessLevel::RestrictedLocal,
                level => level,
            };
            let mut lease = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(ProjectError::code("CANCELLED")),
                _ = authority.revoked(&still_admitted) => return Err(ProjectError::code("runtime_authority_changed")),
                result = CodexLease::acquire(&self.data_home, &workspace, instance, binding, sandbox_ceiling) => result,
            }.map_err(|denial| ProjectError::new(denial.code, json!(denial).to_string()))?;
            let harness = lease.driver();
            let bridge = CodexApprovalBridge::default();
            let mut allowlist: Vec<String> = CodexApprovalBridge::capabilities().into();
            let mut providers: Vec<Box<dyn CapabilityProvider>> = vec![Box::new(bridge.clone())];
            external_launch::ControlProjection::include(control.as_ref(), &mut allowlist, &mut providers);
            let runtime = NativeConversationRuntime::new(&self.data_home, access.clone()).with_foreground_session(logical.as_ref().map(|t|t.session.clone()));
            let approval_cancel = cancel.child_token();
            let mut port = self.direct_permission_factory.lock().ok().and_then(|slot| slot.clone())
                .map_or_else(|| Box::new(UnavailablePermission) as Box<dyn PermissionInput>,
                    |factory| factory(opts.workspace_id));
            if let Some(t)=logical.as_ref().filter(|t|!t.input_ref.is_empty()){
                port=Box::new(direct_recovery::ExternalPermissionPort{logical:t.clone(),port});
            }
            let mut direct = None;
            let run = async {
                let opened = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(ProjectError::code("CANCELLED")),
                    _ = authority.revoked(&still_admitted) => return Err(ProjectError::code("runtime_authority_changed")),
                    result = harness.drive(CodexOperation::Open { model: gateway_model.or_else(|| binding.model.clone()), resume }) => result,
                }.map_err(ProjectError::code)?;
                let CodexObservation::Thread { model, effort, replaced_thread, .. } = opened else {
                    return Err(ProjectError::code("runtime_invalid_frame"));
                };
                if replaced_thread.is_some() {
                    content.resume_diagnostic = Some("runtime_codex_resume_fallback");
                    if let Some(bridged) = fallback_prompt {
                        prompt = bridged;
                    }
                }
                frozen.model = Some(model);
                frozen.effort = binding.effort.clone().or(effort);
                direct_recovery::record_intake(
                    &store,
                    opts,
                    &turn_id,
                    &prepared_input.intake_digest,
                    None,
                    &frozen,
                )?;
                if !still_admitted() || cancel.is_cancelled() {
                    return Err(ProjectError::code("CANCELLED"));
                }
                direct = Some(runtime.begin_direct_turn_with_providers(
                    peer_runtime::conversation_host::DirectTurnOptions {
                        workspace_id: opts.workspace_id, workspace: &workspace,
                        conversation_id: opts.conversation_id, turn_id: &turn_id,
                        host_epoch: &epoch, holds_lease: &still_admitted, allowlist: &allowlist,
                    },
                    port.as_mut(), None, &approval_cancel, providers,
                ).await.map_err(|err| ProjectError::code(err.0))?);
                if let Some(executor) = direct.as_mut() {
                    external_launch::admit_external_direct_turn(executor, global_bot, remote_turn);
                }
                let mut on_dispatched = || self.begin_external_trace(opts.workspace_id, &mut content);
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(ProjectError::code("CANCELLED")),
                    _ = authority.revoked(&still_admitted) => return Err(ProjectError::code("runtime_authority_changed")),
                    result = harness.drive_with_dispatch(CodexOperation::Start {
                        identity: Box::new(frozen.clone()),
                        transcript: Box::new(transcript),
                        input: prompt,
                        images: prepared_attachments.images,
                    }, Some(&mut on_dispatched)) => result.map_err(ProjectError::code)?,
                };

                loop {
                    let observation = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return Err(ProjectError::code("CANCELLED")),
                        _ = authority.revoked(&still_admitted) => return Err(ProjectError::code("runtime_authority_changed")),
                        observation = peer_runtime::harness::drive_managed_engine(direct.as_mut().expect("direct host opened"), harness.drive(CodexOperation::Next)) => observation.map_err(ProjectError::code)?,
                    };
                    match observation {
                        CodexObservation::Completed { status, failure,usage, .. } => {
                            if let Some(usage)=usage{self.project_codex_observation(opts.workspace_id,&mut content,CodexObservation::Usage(usage))}
                            match status.as_str() {
                            "interrupted" => return Err(ProjectError::code("CANCELLED")),
                            "completed" => return Ok(()),
                            _ => return Err(codex_failure(failure)),
                        }},
                        CodexObservation::Approval { ticket, item, .. } => {
                            authority.revalidate(&still_admitted).map_err(ProjectError::code)?;
                            self.project_external_approval(opts.workspace_id, &mut content, true);
                            if let Some(host) = direct.as_mut() {
                                let observed = {
                                    let mut observe = |observed| self.project_codex_observation(opts.workspace_id, &mut content, observed);
                                    let review = bridge.review_observed(harness, host, ticket, item, &approval_cancel, &mut observe);
                                    tokio::pin!(review);
                                    tokio::select! {
                                        biased;
                                        _ = authority.revoked(&still_admitted) => {
                                            // Let the bridge decline the ticket and drain the effect.
                                            approval_cancel.cancel();
                                            let _ = review.await;
                                            return Err(ProjectError::code("runtime_authority_changed"));
                                        }
                                        result = &mut review => result.map_err(ProjectError::code)?,
                                    }
                                };
                                if let Some(observed) = observed {
                                    self.project_codex_observation(opts.workspace_id, &mut content, observed);
                                }
                            }
                            self.project_external_approval(opts.workspace_id, &mut content, false);
                        }
                        observed => self.project_codex_observation(opts.workspace_id, &mut content, observed),
                    }
                }
            }.await;
            self.freeze_external_trace(opts.workspace_id, &mut content);
            if let Err(error)=&run && error.code!="CANCELLED" && let Some(ctx)=super::logical::current(opts.conversation_id) {
                use peer_protocol::projection::{CauseCode, FailureFacts, FailureStage, FailureSubjectV1};
                let (cause,phase,gap,stopped)=harness.interruption().unwrap_or_else(||{
                    let cause=match error.code{
                        "runtime_stop_unconfirmed"=>CauseCode::StopUnconfirmed,
                        "codex_turn_failed"|"codex_rate_limit"|"codex_unauthorized"|"codex_usage_limit"=>CauseCode::EngineError,
                        _=>CauseCode::ExecutionInterrupted
                    };
                    (cause,"turn",0,false)
                });
                let mut facts=FailureFacts::new(FailureStage::CodexTurn,cause);
                if let Some((start,end))=content.model_trace.bounds() {facts.duration_ms=end.saturating_sub(start).max(0) as u64;}
                if let Ok(failure)=facts.bind(FailureSubjectV1::Attempt{attempt_id:ctx.attempt.clone()},None,false,true) {
                    content.interruption=Some(json!({"engine":"codex","phase":phase,"lastObservationAgeMs":harness.interruption().map(|_|gap),"stopConfirmed":stopped,"failure":failure}));
                    if let Ok(mut slot)=ctx.interruption.lock(){*slot=Some(failure);}
                }
            }
            peer_runtime::harness::revoke_managed_launch();
            let cancelled =
                cancel.is_cancelled() || run.as_ref().is_err_and(|e| e.code == "CANCELLED");
            if run.as_ref().is_err_and(|e| matches!(e.code, "CANCELLED" | "runtime_authority_changed")) {
                let stop_res = harness.cancel_turn().await;
                if !cancelled {
                    stop_res.map_err(ProjectError::code)?;
                }
            }
            let finish_res = lease.finish(run.is_ok()).await;
            if let Some(host) = direct {
                let host_res = host.finish().await;
                if !cancelled {
                    host_res.map_err(|err| ProjectError::code(err.0))?;
                }
            }
            if cancelled {
                return Err(ProjectError::code("CANCELLED"));
            }
            finish_res.map_err(ProjectError::code)?;
            run
        }).await;

        let turn = turn.and_then(|()| {
            if cancel.is_cancelled() {
                return Err(ProjectError::code("CANCELLED"));
            }
            authority
                .revalidate(&still_admitted)
                .map_err(ProjectError::code)
        });
        if let Err(error) = &turn
            && error.code.starts_with("runtime_control_")
        {
            content.record_interruption(opts.conversation_id, "codex", error.code, None, None);
        }
        let end = self.settle_external_turn(
            opts,
            &frozen,
            &prepared_input,
            &reply_id,
            &mut content,
            turn,
        );
        if end.is_ok() {
            activity_guard.disarm();
        }
        end
    }

    fn project_codex_observation(
        &self,
        workspace: &str,
        content: &mut TurnContent,
        event: CodexObservation,
    ) {
        match event {
            CodexObservation::Delta(delta) => {
                self.project_external_text(workspace, content, &delta);
            }
            CodexObservation::ReasoningSummaryDelta {
                item_id,
                summary_index,
                delta,
            } => {
                content.engine_progress = true;
                content
                    .model_trace
                    .observe_output(OutputVisibility::Public, &delta);
                let id = format!("codex-summary-{item_id}-{summary_index}");
                self.update_activity(workspace, |activity| {
                    append_external_summary(
                        &mut activity.segments,
                        &id,
                        &crate::redact_shell_output(&delta),
                    );
                    activity.model_spans = content.model_trace.live_spans();
                });
            }
            CodexObservation::WorkOutputDelta { item_id, delta, .. } => {
                content.engine_progress = true;
                self.update_activity(workspace, |activity| {
                    if let Some(step) = activity.segments.iter_mut().find(|s| s["id"] == item_id) {
                        let previous = step["receivedChars"].as_u64().unwrap_or_default();
                        step["receivedChars"] =
                            json!(previous.saturating_add(delta.chars().count() as u64));
                    }
                });
            }
            CodexObservation::Usage(usage) => {
                content.engine_progress = true;
                if let Some(mut parsed) = codex_context_usage(&usage) {
                    if parsed["size"].is_null()
                        && let Some(size) = content
                            .context_usage
                            .as_ref()
                            .and_then(|v| v["size"].as_u64())
                    {
                        parsed["size"] = json!(size)
                    }
                    if let Ok(amounts) = serde_json::from_value(usage["turnAmounts"].clone()) {
                        content.turn_amounts = Some(amounts);
                    }
                    self.update_activity(workspace, |a| {
                        a.runtime_context_usage = serde_json::from_value(parsed.clone()).ok();
                        if !content.gateway {
                            a.usage = content.turn_amounts.clone();
                        }
                    });
                    content.context_usage = Some(parsed);
                }
            }
            CodexObservation::Item { completed, item } => {
                content.engine_progress = true;
                if item["type"] == "agentMessage" && completed {
                    if let Some(text) = item["text"].as_str() {
                        content.reply = clip_utf8_bytes(text, MAX_REPLY_BYTES).into();
                        content
                            .model_trace
                            .observe_output(OutputVisibility::Public, text);
                    }
                    content.streamed.clear();
                    return;
                }
                let Some(id) = item["id"].as_str() else {
                    return;
                };
                let Some((name, input)) = codex_item_tool_info(&item) else {
                    return;
                };
                if completed {
                    let status = item["status"].as_str().unwrap_or("completed");
                    let succeeded = matches!(status, "completed" | "success");
                    let mut result = json!({
                        "status": if succeeded { "success" } else { status },
                    });
                    if let Some(code) = item.get("exitCode").filter(|v| !v.is_null()) {
                        result["exitCode"] = code.clone();
                    }
                    if let Some(err) = item.get("error").filter(|v| !v.is_null()) {
                        result["error"] = sanitize_external_value(err, 512);
                    }
                    self.record_external_tool_finish(
                        workspace, content, id, &name, succeeded, result,
                    );
                } else {
                    self.record_external_tool_start(workspace, content, id, &name, input);
                }
            }
            _ => {}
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

pub(super) fn classify_acp_interruption(
    error: ProjectError,
    content: &TurnContent,
    reply_empty: bool,
) -> ProjectError {
    if matches!(error.code, "CANCELLED" | "runtime_turn_timeout") || acp_engine_down(error.code) {
        return error;
    }
    let connected = content.engine_progress || error.code == "empty_model_response";
    if !connected {
        return error;
    }
    if content.permission_denied {
        return ProjectError::new(
            "acp_permission_interrupted",
            "工具未获权限，这一轮被中断。已完成的步骤已保留，可以继续尝试。 / A tool was not permitted, so this turn stopped. Completed steps were kept; you can continue.",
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

fn codex_failure(failure: Option<CodexTurnFailure>) -> ProjectError {
    let (code, message) = match failure {
        Some(CodexTurnFailure::Unauthorized) => (
            "codex_unauthorized",
            "Codex CLI 尚未登录或登录已过期，请在终端执行 codex login 后重试。 / Run codex login in your terminal, then retry.",
        ),
        Some(CodexTurnFailure::UsageLimit) => (
            "codex_usage_limit",
            "Codex CLI 用量已达上限。 / Codex CLI usage limit reached.",
        ),
        Some(CodexTurnFailure::RateLimit) => (
            "codex_rate_limit",
            "Codex CLI 请求过于频繁，请稍后重试。 / Codex CLI is rate limited. Try again shortly.",
        ),
        _ => (
            "codex_turn_failed",
            "Codex CLI 回合失败。 / Codex CLI reported a failed turn.",
        ),
    };
    ProjectError::new(code, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_activity_guard_closes_activity_on_early_drop_and_respects_disarm() {
        let home = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host.bind_workspace(ws.path(), Some("Guard Bot")).unwrap();
        let workspace_id = entry.workspace_id;
        let conversation_id = profile.agent_conversation_id.unwrap();
        let runner = host.runner();

        let seed = |turn_id: &str| {
            runner.init_activity(ProjectAgentActivity {
                runtime_context_usage: None,
                reported_usage: None,
                usage: None,
                workspace_id: workspace_id.clone(),
                conversation_id: conversation_id.clone(),
                turn_id: turn_id.into(),
                work_id: None,
                revision: 1,
                started_at: now_iso(),
                prior_work_trace: None,
                finished_at: None,
                reply_to: vec![],
                phase: "thinking".into(),
                reply_text: String::new(),
                segments: Vec::new(),
                model_spans: Vec::new(),
            });
        };

        // Early drop after cancellation -> phase "stopped" with finished_at set
        seed("turn-cancelled");
        let cancel = CancellationToken::new();
        {
            let _guard = ExternalActivityGuard::new(runner, &workspace_id, &cancel);
            cancel.cancel();
        }
        let stopped = runner.activity_for(&workspace_id).unwrap();
        assert_eq!(stopped.phase, "stopped");
        assert!(stopped.finished_at.is_some());

        // Early drop on error (not cancelled) -> phase "error" with finished_at set
        seed("turn-errored");
        let active_cancel = CancellationToken::new();
        {
            let _guard = ExternalActivityGuard::new(runner, &workspace_id, &active_cancel);
        }
        let errored = runner.activity_for(&workspace_id).unwrap();
        assert_eq!(errored.phase, "error");
        assert!(errored.finished_at.is_some());

        // Disarmed guard leaves settled phase untouched
        seed("turn-settled");
        {
            let mut guard = ExternalActivityGuard::new(runner, &workspace_id, &active_cancel);
            runner.set_activity_phase(&workspace_id, "done", Some("ok"), true);
            guard.disarm();
        }
        let done = runner.activity_for(&workspace_id).unwrap();
        assert_eq!(done.phase, "done");
        assert!(done.finished_at.is_some());
    }

    #[test]
    fn codex_telemetry_projects_tools_mcp_websearch_usage_and_non_halting_failure() {
        let home = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host.bind_workspace(ws.path(), Some("Codex Bot")).unwrap();
        let workspace_id = entry.workspace_id;
        let conversation_id = host.logical_main(&profile).unwrap();
        let runner = host.runner();

        let mut content = TurnContent::default();
        runner.begin_external_trace(&workspace_id, &mut content);
        runner.project_codex_observation(
            &workspace_id,
            &mut content,
            CodexObservation::ReasoningSummaryDelta {
                item_id: "sum-1".into(),
                summary_index: 0,
                delta: "Inspect workspace and check MCP tools.".into(),
            },
        );
        runner.project_codex_observation(
            &workspace_id,
            &mut content,
            CodexObservation::Item {
                completed: false,
                item: json!({"id": "cmd-1", "type": "commandExecution", "command": "git status"}),
            },
        );
        runner.project_codex_observation(
            &workspace_id,
            &mut content,
            CodexObservation::Item {
                completed: true,
                item: json!({"id": "cmd-1", "type": "commandExecution", "command": "git status", "status": "completed", "exitCode": 0}),
            },
        );
        runner.project_codex_observation(
            &workspace_id,
            &mut content,
            CodexObservation::Item {
                completed: false,
                item: json!({
                    "id": "mcp-1",
                    "type": "mcpToolCall",
                    "server": "peer_control",
                    "tool": "matter_list",
                    "arguments": {"status": "open"},
                }),
            },
        );
        runner.project_codex_observation(
            &workspace_id,
            &mut content,
            CodexObservation::Item {
                completed: true,
                item: json!({
                    "id": "mcp-1",
                    "type": "mcpToolCall",
                    "server": "peer_control",
                    "tool": "matter_list",
                    "status": "completed",
                }),
            },
        );
        runner.project_codex_observation(
            &workspace_id,
            &mut content,
            CodexObservation::Item {
                completed: false,
                item: json!({"id": "web-1", "type": "webSearch", "query": "rust tokio select"}),
            },
        );
        runner.project_codex_observation(
            &workspace_id,
            &mut content,
            CodexObservation::Item {
                completed: true,
                item: json!({"id": "web-1", "type": "webSearch", "query": "rust tokio select", "status": "completed"}),
            },
        );
        runner.project_codex_observation(
            &workspace_id,
            &mut content,
            CodexObservation::Usage(json!({"inputTokens": 420, "outputTokens": 85})),
        );
        runner.project_codex_observation(
            &workspace_id,
            &mut content,
            CodexObservation::Delta("All checks look clean.".into()),
        );
        content
            .model_trace
            .settle(content.model_trace.now_ms() + 50);

        let input = ProjectInput {
            input_id: "in-1".into(),
            runtime_override: None,
            locked_runtime: None,
            workspace_id: workspace_id.clone(),
            thread_target: crate::matter::ConversationThreadTarget::MainChat,
            memory_proposal_epoch: None,
            memory_source_origin: Default::default(),
            surface: "test".into(),
            text: "Check status".into(),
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
        let opts = RunTurnOptions {
            workspace_id: &workspace_id,
            workspace_path: ws.path(),
            conversation_id: &conversation_id,
            kind: "user",
            user_inputs: std::slice::from_ref(&input),
            wake_events: &[],
            holds_lease: true,
            manual_trial: false,
            worker_model_selection: Value::Null,
        };
        let ctx = crate::runner::logical::LogicalTurn::fixture_for(
            &host,
            &workspace_id,
            "in-1",
            Some(RuntimeKind::Codex),
        );
        ctx.external_launch().unwrap();
        let prepared = ctx
            .clone()
            .scoped(|| runner.prepare_external_turn_input(&opts, None))
            .unwrap();
        let frozen = RuntimeFrozenIdentity {
            control_fingerprint: None,
            fast_mode: None,
            run_runtime_kind: RuntimeKind::Codex,
            runtime_instance_id: "local:codex".into(),
            manifest_id: Some("codex".into()),
            instance_config_fingerprint: None,
            model: Some("gpt-5.4".into()),
            effort: Some("high".into()),
            profile_revision: None,
            model_provider_id: None,
            account_scope: None,
            account_usage_revision: None,
            worktree_id: None,
            run_id: prepared.turn_id.clone(),
            turn_id: prepared.turn_id.clone(),
            attempt_id: prepared.turn_id.clone(),
        };
        let outcome = ctx
            .clone()
            .scoped(|| {
                runner.settle_external_turn(
                    &opts,
                    &frozen,
                    &prepared,
                    "reply-1",
                    &mut content,
                    Ok(()),
                )
            })
            .unwrap();
        assert!(matches!(outcome.end, TurnEndKind::ReplyCommitted { .. }));
        assert_eq!(outcome.tool_calls, 3);
        assert!(!outcome.halt_foreground);

        let turn_row = ctx.saved_fixture();
        assert!(
            turn_row["meta"]["diagnosticTiming"]["durationMs"]
                .as_u64()
                .unwrap_or(0)
                > 0
        );
        let spans = turn_row["meta"]["diagnosticTiming"]["modelSpans"]
            .as_array()
            .unwrap();
        assert!(!spans.is_empty());
        assert!(spans.iter().all(|span| span.get("text").is_none()));
        assert_eq!(spans[0]["timingSource"], "engine_events");
        assert_eq!(turn_row["meta"]["runtimeContextUsage"]["inputTokens"], 420);
        let tools = turn_row["rounds"][0]["toolCalls"].as_array().unwrap();
        assert_eq!(tools.len(), 3);
        assert_eq!(tools[0]["name"], "codex.commandExecution");
        assert_eq!(tools[0]["input"]["command"], "git status");
        assert!(tools[0]["startedAtMs"].as_i64().is_some());
        assert!(tools[0]["durationMs"].as_u64().is_some());
        assert_eq!(tools[1]["name"], "codex.mcp.peer_control.matter_list");
        assert_eq!(tools[2]["name"], "codex.webSearch");
        assert_eq!(tools[2]["input"]["query"], "rust tokio select");

        // Ordinary external failure must NOT halt subsequent foreground inputs
        let mut fail_input = input.clone();
        fail_input.input_id = "in-2".into();
        let fail_opts = RunTurnOptions {
            workspace_id: &workspace_id,
            workspace_path: ws.path(),
            conversation_id: &conversation_id,
            kind: "user",
            user_inputs: std::slice::from_ref(&fail_input),
            wake_events: &[],
            holds_lease: true,
            manual_trial: false,
            worker_model_selection: Value::Null,
        };
        let mut fail_content = TurnContent::default();
        let ctx = crate::runner::logical::LogicalTurn::fixture_for(
            &host,
            &workspace_id,
            "in-2",
            Some(RuntimeKind::Codex),
        );
        ctx.external_launch().unwrap();
        let fail_prepared = ctx
            .clone()
            .scoped(|| runner.prepare_external_turn_input(&fail_opts, None))
            .unwrap();
        let fail_frozen = RuntimeFrozenIdentity {
            control_fingerprint: None,
            run_id: fail_prepared.turn_id.clone(),
            turn_id: fail_prepared.turn_id.clone(),
            attempt_id: fail_prepared.turn_id.clone(),
            ..frozen.clone()
        };
        let failed = ctx
            .clone()
            .scoped(|| {
                runner.settle_external_turn(
                    &fail_opts,
                    &fail_frozen,
                    &fail_prepared,
                    "reply-fail",
                    &mut fail_content,
                    Err(ProjectError::code("codex_turn_failed")),
                )
            })
            .unwrap();
        ctx.end_external(peer_store::matter::v10::ExternalExit::Unconfirmed(None))
            .unwrap();
        assert!(matches!(failed.end, TurnEndKind::Failed { .. }));
        assert!(failed.failure_hold.is_none());
        assert!(
            !failed.halt_foreground,
            "ordinary non-hold external failure must not halt queued inputs"
        );

        // The unconfirmed exit fences this conversation. Test the independent
        // AuthRejected signal on a fresh Bot with no unresolved effects.
        let ws = tempfile::tempdir().unwrap();
        let (entry, profile) = host.bind_workspace(ws.path(), Some("Auth Bot")).unwrap();
        let workspace_id = entry.workspace_id;
        let conversation_id = host.logical_main(&profile).unwrap();
        let mut auth_input = input.clone();
        auth_input.input_id = "in-3".into();
        auth_input.workspace_id = workspace_id.clone();
        let auth_opts = RunTurnOptions {
            workspace_id: &workspace_id,
            workspace_path: ws.path(),
            conversation_id: &conversation_id,
            kind: "user",
            user_inputs: std::slice::from_ref(&auth_input),
            wake_events: &[],
            holds_lease: true,
            manual_trial: false,
            worker_model_selection: Value::Null,
        };
        let mut auth_content = TurnContent::default();
        let ctx = crate::runner::logical::LogicalTurn::fixture_for(
            &host,
            &workspace_id,
            "in-3",
            Some(RuntimeKind::Codex),
        );
        ctx.external_launch().unwrap();
        let auth_prepared = ctx
            .clone()
            .scoped(|| runner.prepare_external_turn_input(&auth_opts, None))
            .unwrap();
        let auth_frozen = RuntimeFrozenIdentity {
            control_fingerprint: None,
            run_id: auth_prepared.turn_id.clone(),
            turn_id: auth_prepared.turn_id.clone(),
            attempt_id: auth_prepared.turn_id.clone(),
            ..frozen
        };
        let auth_failed = ctx
            .clone()
            .scoped(|| {
                runner.settle_external_turn(
                    &auth_opts,
                    &auth_frozen,
                    &auth_prepared,
                    "reply-auth",
                    &mut auth_content,
                    Err(ProjectError::code("codex_unauthorized")),
                )
            })
            .unwrap();
        assert!(matches!(
            auth_failed.failure_hold,
            Some(FailureHoldSignal::AuthRejected)
        ));
        assert!(auth_failed.halt_foreground);
    }

    #[test]
    fn only_successful_external_turns_commit_bot_wake_ids() {
        for (phase, result) in [
            ("error", Err(ProjectError::code("codex_rate_limit"))),
            ("stopped", Err(ProjectError::code("CANCELLED"))),
            ("done", Ok(())),
        ] {
            let home = tempfile::tempdir().unwrap();
            let ws = tempfile::tempdir().unwrap();
            let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
            let (entry, profile) = host.bind_workspace(ws.path(), Some("Wake Bot")).unwrap();
            let conversation = host.logical_main(&profile).unwrap();
            let runner = host.runner();
            let events = [
                json!({"eventId":"wait-wake-w","botWaitId":"w","kind":"wait_expired"}),
                json!({"eventId":"notice","kind":"session_ended"}),
            ];
            let opts = RunTurnOptions {
                workspace_id: &entry.workspace_id,
                workspace_path: ws.path(),
                conversation_id: &conversation,
                kind: "wake",
                user_inputs: &[],
                wake_events: &events,
                holds_lease: true,
                manual_trial: false,
                worker_model_selection: Value::Null,
            };
            use peer_store::matter::v10 as db;
            host.ensure_lease(&entry.workspace_id).unwrap();
            let mut k = db::MatterKernelV10::open_live(home.path()).unwrap();
            let writer = k
                .workspace_writer_state(&entry.workspace_id)
                .unwrap()
                .unwrap();
            let fence = db::Fence {
                workspace: &entry.workspace_id,
                owner: host.host_id(),
                generation: writer.generation,
                now: chrono::Utc::now().timestamp_millis(),
            };
            let bot = profile.registration_id.as_deref().unwrap();
            let db::BackgroundClaim::New { attempt, turn } = k
                .claim_background(
                    fence,
                    bot,
                    &conversation,
                    0,
                    &["wait-wake-w".into(), "notice".into()],
                    &"a".repeat(64),
                    None,
                )
                .unwrap()
            else {
                panic!()
            };
            let ctx = crate::runner::logical::LogicalTurn::for_background(
                home.path(),
                fence,
                bot,
                &conversation,
                0,
                attempt,
                turn,
            )
            .unwrap();
            let prepared = ctx
                .clone()
                .scoped(|| runner.prepare_external_turn_input(&opts, Some(phase)))
                .unwrap();
            let frozen = serde_json::from_value(json!({
                "runRuntimeKind":RuntimeKind::Codex,"runtimeInstanceId":"local:codex",
                "runId":prepared.turn_id,"turnId":prepared.turn_id,"attemptId":prepared.turn_id
            }))
            .unwrap();
            let mut content = TurnContent {
                reply: "ready".into(),
                ..Default::default()
            };
            ctx.clone()
                .scoped(|| {
                    runner.settle_external_turn(
                        &opts,
                        &frozen,
                        &prepared,
                        "wake-reply",
                        &mut content,
                        result,
                    )
                })
                .unwrap();
            let turn = ctx.saved_fixture();
            assert_eq!(turn["meta"]["diagnosticTiming"]["outcome"], phase);
            if phase == "done" {
                assert_eq!(turn["meta"]["wakeEventIds"], json!(prepared.wake_event_ids));
            } else {
                assert!(turn["meta"].get("wakeEventIds").is_none());
            }
        }
    }

    #[test]
    fn prepare_external_turn_input_formats_wake_events_and_redacts_secrets() {
        let home = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host.bind_workspace(ws.path(), Some("Wake Bot")).unwrap();
        let workspace_id = entry.workspace_id;
        let conversation_id = profile.agent_conversation_id.unwrap();
        let runner = host.runner();

        let wake_events = vec![
            json!({
                "eventId": "ev-worker-1",
                "kind": "session_ended",
                "sessionId": "sess-worker-1",
                "payload": {
                    "summary": "Done with Authorization: Bearer sk-proj-supersecret1234567890abcdef"
                }
            }),
            json!({
                "eventId": "notice-2",
                "kind": "session_ended",
                "payload": {
                    "summary": "Review completed."
                }
            }),
        ];
        let opts = RunTurnOptions {
            workspace_id: &workspace_id,
            workspace_path: ws.path(),
            conversation_id: &conversation_id,
            kind: "wake",
            user_inputs: &[],
            wake_events: &wake_events,
            holds_lease: true,
            manual_trial: false,
            worker_model_selection: Value::Null,
        };
        let prepared = runner.prepare_external_turn_input(&opts, None).unwrap();
        assert!(prepared.is_wake);
        assert!(prepared.reply_to.is_empty());
        assert_eq!(prepared.wake_event_ids, vec!["ev-worker-1", "notice-2"]);
        assert!(prepared.input.text.contains("sess-worker-1"));
        assert!(
            !prepared
                .input
                .text
                .contains("sk-proj-supersecret1234567890abcdef"),
            "wake prompt must redact secrets: {}",
            prepared.input.text
        );
    }
}
