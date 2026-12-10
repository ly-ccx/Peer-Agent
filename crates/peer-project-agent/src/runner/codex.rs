//! Project conversation adapter for the admitted Codex App Server.
use super::*;
use peer_protocol::runtime_harness::{RuntimeFrozenIdentity, RuntimeKind};
use peer_runtime::harness::{
    CodexApprovalBridge, CodexLease, CodexObservation, CodexOperation, CodexTurnFailure,
    HarnessRole, HarnessRuntime, HarnessTranscript,
};
use std::collections::HashMap;

pub(super) const MAX_REPLY_BYTES: usize = 256 * 1024;

#[derive(Default)]
pub(super) struct TurnContent {
    pub(super) reply: String,
    pub(super) streamed: String,
    pub(super) steps: Vec<Value>,
    pub(super) visible_count: usize,
    pub(super) resume_diagnostic: Option<&'static str>,
    pub(super) context_usage: Option<Value>,
    pub(super) engine_progress: bool,
    pub(super) permission_denied: bool,
    pub(super) started_at: Option<String>,
    pub(super) started_ms: Option<i64>,
    pub(super) thought: String,
    pub(super) model_spans: Vec<peer_protocol::reply_trace::ReplyTraceModelSpan>,
    pub(super) tool_intervals: Vec<(i64, i64)>,
    pub(super) tools: HashMap<String, AcpToolRecord>,
}

#[derive(Clone, Default)]
pub(super) struct AcpToolRecord {
    pub(super) name: String,
    pub(super) input: Value,
    pub(super) started_ms: i64,
    pub(super) error: Option<String>,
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
    pub(super) async fn run_codex_turn(
        &self,
        opts: &RunTurnOptions<'_>,
        selection: &crate::host::DirectRuntimeSelection,
        retry: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<AgentTurnOutcome, ProjectError> {
        let binding = &selection.binding;
        let instance = &selection.instance;
        let input = opts
            .user_inputs
            .first()
            .ok_or_else(|| ProjectError::code("invalid_runtime_input"))?;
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
        let meta = store
            .read_metadata(opts.conversation_id)?
            .metadata
            .ok_or_else(|| ProjectError::code("CONVERSATION_REQUIRED"))?;
        if !crate::runtime_binding::direct_conversation_owned(&profile, opts.conversation_id, &meta)
        {
            return Err(ProjectError::code("runtime_scope_mismatch"));
        }
        let workspace = opts
            .workspace_path
            .canonicalize()
            .map_err(|_| ProjectError::code("invalid_workspace"))?;
        let access = crate::verifier::delegated_access(&self.data_home, opts.workspace_id)?;
        let policy = access.snapshot().map_err(|err| ProjectError::code(err.0))?;
        let still_admitted = || {
            self.coordination
                .holds_generation(opts.workspace_id, &epoch)
                && !self.coordination.takeover_requested(opts.workspace_id)
                && access.snapshot().is_ok_and(|current| current == policy)
        };
        let turn_id = format!(
            "turn-{}",
            crate::sha256_json(&json!([opts.conversation_id, input.input_id, retry]))
        );
        let anchor = format!("input-{}", input.input_id);
        let transcript = HarnessTranscript::new(
            &self.data_home,
            opts.conversation_id,
            opts.workspace_id,
            None,
            HarnessRole::Direct,
        );
        let existing_intake = store
            .read_committed_message(opts.conversation_id, &direct_recovery::intake_id(&turn_id))?;
        let previous = existing_intake
            .history
            .messages
            .iter()
            .find_map(|row| row.get("runtimeIdentity"))
            .cloned()
            .map(serde_json::from_value::<RuntimeFrozenIdentity>)
            .transpose()
            .map_err(|_| ProjectError::code("invalid_runtime_identity"))?;
        let reply_id = format!("{turn_id}-reply");
        let mut content = TurnContent::default();
        self.init_activity(ProjectAgentActivity {
            workspace_id: opts.workspace_id.into(),
            conversation_id: opts.conversation_id.into(),
            turn_id: turn_id.clone(),
            work_id: None,
            revision: 1,
            started_at: now_iso(),
            prior_work_trace: None,
            finished_at: None,
            reply_to: vec![anchor.clone()],
            phase: "thinking".into(),
            reply_text: String::new(),
            segments: Vec::new(),
            model_spans: Vec::new(),
        });

        // Bind recovery and thread resume to the executable and account
        // selection. Changes to labels, idle policy or other instances do
        // not invalidate a previously opened Codex thread.
        let settings = &instance.instance.settings;
        let config_fingerprint =
            crate::runtime_binding::instance_account_fingerprint(instance, &workspace);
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
            run_runtime_kind: RuntimeKind::Codex,
            runtime_instance_id: runtime_id.into(),
            manifest_id: Some(selection.instance.manifest().id.clone()),
            instance_config_fingerprint: Some(config_fingerprint.clone()),
            model: binding.model.clone(),
            effort: binding.effort.clone(),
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
            matter: (meta["role"] == "matter_thread").then_some(opts.conversation_id),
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
                anchors: vec![anchor.clone()],
            }),
        }
        .launch_resources(&selection.instance, &frozen, cancel)
        .await?;
        let external_launch::ExternalLaunch {
            resources: launch,
            control,
            context_note,
        } = launched;
        let gateway_model = launch.model().map(str::to_owned);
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
                |identity| same_instance(identity, runtime_id, &config_fingerprint, legacy_account),
                crate::runtime_binding::ExternalResumeMode::DispatchSession,
            )?;
            let prompt = crate::attachments::append_external_text_attachments(
                external_launch::with_context_note(context_note.as_deref(), prepared.prompt),
                &prepared_attachments.text_blocks,
            );
            let resume = prepared.resume_session_id;
            let mut lease = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(ProjectError::code("CANCELLED")),
                result = CodexLease::acquire(&self.data_home, &workspace, instance, binding, policy.0) => result,
            }.map_err(|denial| ProjectError::new(denial.code, json!(denial).to_string()))?;
            let harness = lease.driver();
            let bridge = CodexApprovalBridge::default();
            let mut allowlist: Vec<String> = CodexApprovalBridge::capabilities().into();
            let mut providers: Vec<Box<dyn CapabilityProvider>> = vec![Box::new(bridge.clone())];
            external_launch::ControlProjection::include(control.as_ref(), &mut allowlist, &mut providers);
            let runtime = NativeConversationRuntime::new(&self.data_home, access.clone());
            let approval_cancel = cancel.child_token();
            let mut port = self.direct_permission_factory.lock().ok().and_then(|slot| slot.clone())
                .map_or_else(|| Box::new(UnavailablePermission) as Box<dyn PermissionInput>,
                    |factory| factory(opts.workspace_id));
            let mut direct = None;
            let run = async {
                let opened = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(ProjectError::code("CANCELLED")),
                    result = harness.drive(CodexOperation::Open { model: gateway_model.or_else(|| binding.model.clone()), resume }) => result,
                }.map_err(ProjectError::code)?;
                let CodexObservation::Thread { model, effort, .. } = opened else {
                    return Err(ProjectError::code("runtime_invalid_frame"));
                };
                frozen.model = Some(model);
                frozen.effort = binding.effort.clone().or(effort);
                let digest = crate::sha256_json(&json!({"kind":"user", "anchors":[anchor], "events":[]}));
                direct_recovery::record_intake(&store, opts, &turn_id, &digest, None, &frozen)?;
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
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(ProjectError::code("CANCELLED")),
                    result = harness.drive(CodexOperation::Start {
                        identity: Box::new(frozen.clone()),
                        transcript: Box::new(transcript),
                        input: prompt,
                        images: prepared_attachments.images,
                    }) => result.map_err(ProjectError::code)?,
                };
                let mut guard = tokio::time::interval(std::time::Duration::from_millis(100));
                let revoked = async {
                    loop {
                        guard.tick().await;
                        if !still_admitted() { return; }
                    }
                };
                tokio::pin!(revoked);
                loop {
                    let observation = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return Err(ProjectError::code("CANCELLED")),
                        _ = &mut revoked => return Err(ProjectError::code("runtime_authority_changed")),
                        observation = peer_runtime::harness::drive_managed_engine(direct.as_mut().expect("direct host opened"), harness.drive(CodexOperation::Next)) => observation.map_err(ProjectError::code)?,
                    };
                    match observation {
                        CodexObservation::Completed { status, failure, .. } => match status.as_str() {
                            "interrupted" => return Err(ProjectError::code("CANCELLED")),
                            "completed" => return Ok(()),
                            _ => return Err(codex_failure(failure)),
                        },
                        CodexObservation::Approval { ticket, item, .. } => {
                            if let Some(host) = direct.as_mut()
                                && let Some(observed) = bridge.review(
                                    harness, host, ticket, item, &approval_cancel,
                                ).await.map_err(ProjectError::code)?
                            {
                                self.project_codex_observation(opts.workspace_id, &mut content, observed);
                            }
                        }
                        observed => self.project_codex_observation(opts.workspace_id, &mut content, observed),
                    }
                }
            }.await;
            peer_runtime::harness::revoke_managed_launch();
            if run.as_ref().is_err_and(|e| matches!(e.code, "CANCELLED" | "runtime_authority_changed")) {
                harness.cancel_turn().await.map_err(ProjectError::code)?;
            }
            lease.finish(run.is_ok()).await.map_err(ProjectError::code)?;
            if let Some(host) = direct {
                host.finish().await.map_err(|err| ProjectError::code(err.0))?;
            }
            run
        }).await;

        let end = self.settle_external_turn(opts, &frozen, &anchor, &reply_id, &mut content, turn);
        if end.is_err() {
            self.set_activity_phase(opts.workspace_id, "error", None, true);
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
                let available = MAX_REPLY_BYTES.saturating_sub(content.streamed.len());
                content
                    .streamed
                    .push_str(clip_utf8_bytes(&delta, available));
                self.set_activity_phase(workspace, "responding", Some(&content.streamed), false);
            }
            CodexObservation::ReasoningSummaryDelta {
                item_id,
                summary_index,
                delta,
            } => {
                let id = format!("codex-summary-{item_id}-{summary_index}");
                self.update_activity(workspace, |activity| {
                    append_external_summary(&mut activity.segments, &id, &delta);
                });
            }
            CodexObservation::WorkOutputDelta { item_id, delta, .. } => {
                self.update_activity(workspace, |activity| {
                    if let Some(step) = activity.segments.iter_mut().find(|s| s["id"] == item_id) {
                        let previous = step["receivedChars"].as_u64().unwrap_or_default();
                        step["receivedChars"] =
                            json!(previous.saturating_add(delta.chars().count() as u64));
                    }
                });
            }
            CodexObservation::Item { completed, item } => {
                if item["type"] == "agentMessage" && completed {
                    if let Some(text) = item["text"].as_str() {
                        content.reply = clip_utf8_bytes(text, MAX_REPLY_BYTES).into();
                    }
                    content.streamed.clear();
                    return;
                }
                let Some(id) = item["id"].as_str() else {
                    return;
                };
                let name = match item["type"].as_str() {
                    Some("commandExecution") => "codex.commandExecution",
                    Some("fileChange") => "codex.fileChange",
                    _ => return,
                };
                if completed {
                    let status = item["status"].as_str().unwrap_or("unknown");
                    self.record_activity_tool_finish(
                        workspace,
                        id,
                        status == "completed",
                        &now_iso(),
                        json!({"status":status, "exitCode":item["exitCode"]}),
                        None,
                        None,
                    );
                    if content.steps.len() < 100 {
                        content.steps.push(json!({"toolCallId":id,"name":name,
                            "result":{"status":if status == "completed" { "success" } else { status },
                                "exitCode":item["exitCode"]}}));
                    }
                } else {
                    content.visible_count += 1;
                    self.record_activity_tool_start(
                        workspace,
                        id,
                        name,
                        None,
                        &now_iso(),
                        json!({}),
                        None,
                    );
                }
            }
            _ => {}
        }
    }

    pub(super) fn settle_external_turn(
        &self,
        opts: &RunTurnOptions<'_>,
        frozen: &RuntimeFrozenIdentity,
        anchor: &str,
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
        let at = now_iso();
        let reply = if content.reply.trim().is_empty() {
            &content.streamed
        } else {
            &content.reply
        };
        let result = result.and_then(|()| {
            if reply.trim().is_empty() {
                Err(ProjectError::code("empty_model_response"))
            } else {
                Ok(())
            }
        });
        let result = match result {
            Err(error) if frozen.run_runtime_kind == RuntimeKind::Acp => Err(
                classify_acp_interruption(error, content, reply.trim().is_empty()),
            ),
            other => other,
        };
        let (phase, end, hold) = match result {
            Ok(()) => {
                store.append_message_idempotent(
                    opts.conversation_id,
                    &json!({
                        "id":reply_id,"role":"assistant","kind":"agent_reply","content":reply,"replyTo":[anchor],
                        "turnId":turn,"turnKind":"user","createdAt":at,"runtimeIdentity":frozen,
                        "meta":{"model":frozen.model,"runtimeIdentity":frozen,"runtimeResumeDiagnostic":content.resume_diagnostic,"runtimeContextUsage":content.context_usage},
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
                let message = if stopped {
                    format!("已停止 {engine} 回合。 / {engine} turn stopped.")
                } else if error.detail == error.code {
                    format!(
                        "{engine} 暂时不可用。 / {engine} is unavailable ({})",
                        error.code
                    )
                } else {
                    error.detail.clone()
                };
                store.append_message_idempotent(opts.conversation_id, &json!({
                    "id":format!("{turn}-card"),"role":"assistant","kind":"system_card","card":card,
                    "turnId":turn,"turnKind":"user","replyTo":[anchor],"content":message,"createdAt":at,
                    "meta":{"errorCode":error.code,"runtimeIdentity":frozen},
                    "actions":["retry"],"cards":[{"cardId":format!("card:{card}:{turn}"),"kind":card,"content":message,
                        "actions":[{"id":"retry","channel":"project-agent:retry","payload":{"workspaceId":opts.workspace_id,"turnId":turn}}]}],
                }), &at, None)?;
                let hold = match error.code {
                    "codex_unauthorized" => Some(FailureHoldSignal::AuthRejected),
                    "codex_usage_limit" => Some(FailureHoldSignal::UsageLimit {
                        retry_after_seconds: None,
                        last_error: message,
                    }),
                    _ => None,
                };
                (phase, end, hold)
            }
        };
        let finished_ms = parse_iso_ms(&at).unwrap_or(0);
        let started_ms = content.started_ms.unwrap_or(finished_ms);
        if content.engine_progress {
            content.model_spans = acp_model_spans(
                started_ms,
                finished_ms,
                &content.tool_intervals,
                &content.thought,
            );
        }
        let mut diagnostic_timing = json!({"outcome":phase});
        if content.engine_progress {
            if let Some(started_at) = &content.started_at {
                diagnostic_timing["startedAt"] = json!(started_at);
            }
            diagnostic_timing["finishedAt"] = json!(at);
            diagnostic_timing["durationMs"] = json!(finished_ms.saturating_sub(started_ms).max(0));
            if !content.model_spans.is_empty() {
                diagnostic_timing["modelSpans"] = json!(content.model_spans);
            }
        }
        store.append_message_idempotent(opts.conversation_id, &json!({
            "id":turn,"turnId":turn,"turnKind":"user","kind":"agent_turn","role":"assistant","content":"",
            "createdAt":at,"replyTo":[anchor],"runtimeIdentity":frozen,
            "meta":{"diagnosticTiming":diagnostic_timing,"runtimeIdentity":frozen,"runtimeResumeDiagnostic":content.resume_diagnostic,"runtimeContextUsage":content.context_usage},
            "rounds":[{"toolCalls":content.steps}],
        }), &at, None)?;
        self.set_activity_phase(opts.workspace_id, phase, Some(reply), true);
        let failure_card_in_thread = matches!(end, TurnEndKind::Failed { .. });
        let halt_foreground =
            hold.is_some() || matches!(end, TurnEndKind::Failed { .. } | TurnEndKind::CircuitOpen);
        Ok(AgentTurnOutcome {
            turn_id: turn.clone(),
            end,
            spawned_session_ids: vec![],
            messaged_session_ids: vec![],
            coordination_event_ids: vec![],
            matter_wake_pending: false,
            matter_changes: vec![],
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

pub(super) fn classify_acp_interruption(
    error: ProjectError,
    content: &TurnContent,
    reply_empty: bool,
) -> ProjectError {
    if acp_engine_down(error.code) {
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

pub(super) fn acp_model_spans(
    start_ms: i64,
    end_ms: i64,
    tools: &[(i64, i64)],
    thought: &str,
) -> Vec<peer_protocol::reply_trace::ReplyTraceModelSpan> {
    if end_ms < start_ms {
        return Vec::new();
    }
    let mut spans = Vec::new();
    let mut cursor = start_ms;
    let mut thought_used = false;
    let text = thought.trim();
    for (tool_start, tool_end) in tools {
        let tool_start = (*tool_start).max(cursor);
        if tool_start > cursor {
            spans.push(model_span(cursor, tool_start, text, &mut thought_used));
        }
        cursor = cursor.max(*tool_end);
    }
    if end_ms > cursor {
        spans.push(model_span(cursor, end_ms, text, &mut thought_used));
    }
    if spans.is_empty() {
        spans.push(model_span(start_ms, start_ms, text, &mut thought_used));
    }
    spans
}

fn model_span(
    start: i64,
    end: i64,
    thought: &str,
    thought_used: &mut bool,
) -> peer_protocol::reply_trace::ReplyTraceModelSpan {
    let text = if !*thought_used && !thought.is_empty() {
        *thought_used = true;
        Some(super::clip_utf8_bytes(thought, 800).to_owned())
    } else {
        None
    };
    peer_protocol::reply_trace::ReplyTraceModelSpan {
        started_at_ms: start,
        ended_at_ms: end,
        duration_ms: end.saturating_sub(start).max(0) as u64,
        failed: false,
        text,
    }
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
