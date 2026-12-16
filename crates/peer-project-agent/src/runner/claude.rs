//! Ordinary project chat through the selected, frozen Claude account.
use super::{
    codex::{ExternalActivityGuard, MAX_REPLY_BYTES, TurnContent},
    external_model_trace::OutputVisibility,
    *,
};
use peer_protocol::runtime_harness::{RuntimeFrozenIdentity, RuntimeKind};
use peer_runtime::harness::{
    ClaudeApprovalBridge, ClaudeObservation, ClaudeStreamJsonDriver, HarnessRole,
    HarnessTranscript, admit_claude_instance,
};
use std::time::Duration;

fn classify_claude_failure(detail: Option<&str>) -> ProjectError {
    let Some(detail) = detail.map(str::trim).filter(|s| !s.is_empty()) else {
        return ProjectError::new(
            "claude_turn_failed",
            "Claude Code 回合失败。 / Claude Code reported a failed turn.",
        );
    };
    let lower = detail.to_ascii_lowercase();
    let code = if lower.contains("unauthorized")
        || lower.contains("invalid api key")
        || lower.contains("not logged in")
        || lower.contains("authentication")
        || lower.contains("401")
        || lower.contains("login")
    {
        "claude_unauthorized"
    } else if lower.contains("usage limit")
        || lower.contains("credit")
        || lower.contains("billing")
        || lower.contains("quota")
        || lower.contains("spending limit")
    {
        "claude_usage_limit"
    } else if lower.contains("rate limit") || lower.contains("429") || lower.contains("overloaded")
    {
        "claude_rate_limit"
    } else if lower.contains("no conversation found")
        || lower.contains("session not found")
        || lower.contains("invalid session")
        || lower.contains("could not resume")
        || lower.contains("failed to resume")
        || lower.contains("unable to resume")
    {
        "claude_session_missing"
    } else {
        "claude_turn_failed"
    };
    ProjectError::new(code, detail.to_owned())
}

fn claude_resume_recoverable(error: &ProjectError) -> bool {
    matches!(
        error.code,
        "claude_session_missing"
            | "claude_turn_failed"
            | "runtime_disconnected"
            | "runtime_handshake_failed"
            | "runtime_probe_timeout"
            | "runtime_spawn_failed"
    )
}

impl ProjectAgentRunner {
    pub(super) async fn run_claude_turn(
        &self,
        opts: &RunTurnOptions<'_>,
        selection: &crate::host::DirectRuntimeSelection,
        admission: &super::TurnAdmission<'_>,
        cancel: &CancellationToken,
    ) -> Result<AgentTurnOutcome, ProjectError> {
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
        let matter = if let Some(t) = &logical {
            t.check()?;
            None
        } else {
            let meta = store
                .read_metadata(opts.conversation_id)?
                .metadata
                .ok_or_else(|| ProjectError::code("CONVERSATION_REQUIRED"))?;
            if !crate::runtime_binding::external_conversation_owned(
                &profile,
                opts.conversation_id,
                &meta,
            ) {
                return Err(ProjectError::code("runtime_scope_mismatch"));
            }
            (meta["role"] == "matter_thread").then_some(opts.conversation_id)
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
        let reply_id = format!("{turn_id}-reply");
        let transcript = || {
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
        let settings = &selection.instance.instance.settings;
        let legacy = settings.instance_id == "claude-code-default"
            && settings.binary_path.is_none()
            && settings.config_dir.is_none();
        let runtime_id = if legacy {
            "local:claude"
        } else {
            &settings.instance_id
        };
        let fingerprint =
            crate::runtime_binding::instance_account_fingerprint(&selection.instance, &workspace);
        let same_instance = |identity: &RuntimeFrozenIdentity| {
            identity.run_runtime_kind == RuntimeKind::ClaudeCode
                && identity.runtime_instance_id == runtime_id
                && identity.instance_config_fingerprint.as_deref() == Some(&fingerprint)
        };
        let previous = if logical.is_some() {
            None
        } else {
            let intake = store.read_committed_message(
                opts.conversation_id,
                &direct_recovery::intake_id(&turn_id),
            )?;
            intake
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
        let mut frozen = previous.clone().unwrap_or_else(|| RuntimeFrozenIdentity {
            run_runtime_kind: RuntimeKind::ClaudeCode,
            runtime_instance_id: runtime_id.into(),
            manifest_id: Some(selection.instance.manifest().id.clone()),
            instance_config_fingerprint: Some(fingerprint.clone()),
            model: selection.binding.model.clone(),
            effort: selection.binding.effort.clone(),
            profile_revision: Some(crate::sha256_json(&json!(profile))),
            model_provider_id: None,
            account_scope: None,
            account_usage_revision: None,
            worktree_id: None,
            run_id: turn_id.clone(),
            turn_id: turn_id.clone(),
            attempt_id: turn_id.clone(),
        });
        self.init_activity_with_priority(
            ProjectAgentActivity {
                workspace_id: opts.workspace_id.into(),
                conversation_id: opts.conversation_id.into(),
                turn_id: turn_id.clone(),
                work_id: None,
                revision: 1,
                started_at: now_iso(),
                prior_work_trace: None,
                finished_at: None,
                reply_to: prepared_input.reply_to.clone(),
                phase: "thinking".into(),
                reply_text: String::new(),
                segments: vec![],
                model_spans: vec![],
            },
            !prepared_input.is_wake,
        );
        let mut activity_guard = ExternalActivityGuard::new(self, opts.workspace_id, cancel);
        let mut content = TurnContent::default();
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
            matter,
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
            if let Some(previous) = &previous
                && transcript()
                    .receipt(previous)
                    .map_err(ProjectError::code)?
                    .is_some()
            {
                let saved = store.read_committed_message(opts.conversation_id, &reply_id)?;
                if let Some(text) = saved
                    .history
                    .messages
                    .iter()
                    .find_map(|row| row["content"].as_str())
                {
                    content.reply = text.into();
                    return Ok(());
                }
                return Err(ProjectError::code("runtime_attempt_effect_unknown"));
            }
            let prepared_attachments = crate::attachments::validate_external_input_attachments(
                RuntimeKind::ClaudeCode,
                &self.data_home,
                opts.workspace_id,
                input.attachments.as_deref(),
                &input.attachment_refs,
            )?;
            if !same_instance(&frozen) {
                return Err(ProjectError::code("frozen_runtime_unavailable"));
            }
            let prepared = crate::runtime_binding::prepare_external_direct_turn(
                &store,
                &workspace,
                opts.conversation_id,
                input,
                &selection.instance.manifest().id,
                same_instance,
                crate::runtime_binding::ExternalResumeMode::CompletedUuidSession,
            )?;
            let mut prompt = crate::attachments::append_external_text_attachments(
                external_launch::with_context_note(context_note.as_deref(), prepared.prompt),
                &prepared_attachments.text_blocks,
            );
            let mut fallback_prompt = prepared.fallback_bridge_prompt.map(|bridged| {
                crate::attachments::append_external_text_attachments(
                    external_launch::with_context_note(context_note.as_deref(), bridged),
                    &prepared_attachments.text_blocks,
                )
            });
            let mut resume = prepared
                .resume_session_id
                .as_deref()
                .and_then(|id| uuid::Uuid::parse_str(id).ok());
            let requested_model = gateway_model.clone().or_else(|| frozen.model.clone());
            let requested_effort = frozen.effort.clone();

            for attempt in 0..2 {
                let admitted = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(ProjectError::code("CANCELLED")),
                    result = admit_claude_instance(&selection.instance, &selection.binding) => result
                        .map_err(|denial| ProjectError::new(denial.code, json!(denial).to_string()))?,
                };
                let mut driver = match ClaudeStreamJsonDriver::connect_configured(
                    admitted,
                    &selection.instance,
                    &workspace,
                    &self.data_home,
                    policy.0.into(),
                    resume,
                    requested_model.as_deref(),
                    requested_effort.as_deref(),
                )
                .await
                {
                    Ok(driver) => driver,
                    Err(code) => {
                        let err = ProjectError::code(code);
                        if attempt == 0
                            && resume.is_some()
                            && claude_resume_recoverable(&err)
                            && !cancel.is_cancelled()
                            && still_admitted()
                        {
                            resume = None;
                            content.resume_diagnostic = Some("runtime_claude_resume_fallback");
                            if let Some(bridged) = fallback_prompt.take() {
                                prompt = bridged;
                            }
                            continue;
                        }
                        return Err(err);
                    }
                };
                let bridge = ClaudeApprovalBridge::default();
                let mut allowlist: Vec<String> = ClaudeApprovalBridge::capabilities().into();
                let mut providers: Vec<Box<dyn CapabilityProvider>> = vec![Box::new(bridge.clone())];
                external_launch::ControlProjection::include(
                    control.as_ref(),
                    &mut allowlist,
                    &mut providers,
                );
                let runtime = NativeConversationRuntime::new(&self.data_home, access.clone()).with_foreground_session(logical.as_ref().map(|t|t.session.clone()));
                let approval_cancel = cancel.child_token();
                let done = CancellationToken::new();
                let mut port = self
                    .direct_permission_factory
                    .lock()
                    .ok()
                    .and_then(|slot| slot.clone())
                    .map_or_else(
                        || Box::new(UnavailablePermission) as Box<dyn PermissionInput>,
                        |factory| factory(opts.workspace_id),
                    );
                let attempt_turn_id = frozen.attempt_id.clone();
                let mut host = None;
                let run = async {
                    if attempt == 0 {
                        direct_recovery::record_intake(
                            &store,
                            opts,
                            &turn_id,
                            &prepared_input.intake_digest,
                            None,
                            &frozen,
                        )?;
                    }
                    if cancel.is_cancelled() || !still_admitted() {
                        return Err(ProjectError::code("CANCELLED"));
                    }
                    host = Some(
                        runtime
                            .begin_direct_turn_with_providers(
                                peer_runtime::conversation_host::DirectTurnOptions {
                                    workspace_id: opts.workspace_id,
                                    workspace: &workspace,
                                    conversation_id: opts.conversation_id,
                                    turn_id: &attempt_turn_id,
                                    host_epoch: &epoch,
                                    holds_lease: &still_admitted,
                                    allowlist: &allowlist,
                                },
                                port.as_mut(),
                                None,
                                &approval_cancel,
                                providers,
                            )
                            .await
                            .map_err(|err| ProjectError::code(err.0))?,
                    );
                    if let Some(executor) = host.as_mut() {
                        external_launch::admit_external_direct_turn(
                            executor,
                            global_bot,
                            remote_turn,
                        );
                    }
                    tokio::select! {
                        biased;
                        _ = approval_cancel.cancelled() => return Err(ProjectError::code("CANCELLED")),
                        res = driver.start(
                            frozen.clone(),
                            transcript(),
                            &prompt,
                            &prepared_attachments.images,
                        ) => res.map_err(ProjectError::code)?,
                    }
                    self.begin_external_trace(opts.workspace_id, &mut content);
                    loop {
                        let observation = peer_runtime::harness::drive_managed_engine(
                            host.as_mut().expect("direct host opened"),
                            driver.next(&approval_cancel),
                        )
                        .await
                        .map_err(ProjectError::code)?;
                        if let Some(model) = driver.observed_model() {
                            frozen.model = Some(model.to_owned());
                        }
                        if let Some(usage) = driver.observed_usage() {
                            content.context_usage = Some(json!({
                                "used": usage.total_tokens,
                                "inputTokens": usage.input_tokens,
                                "outputTokens": usage.output_tokens,
                                "cacheReadTokens": usage.cache_read_tokens,
                                "cacheWriteTokens": usage.cache_write_tokens,
                            }));
                        }
                        match observation {
                            ClaudeObservation::Completed {
                                success: true,
                                result,
                            } => {
                                if let Some(text) = result {
                                    content.engine_progress = true;
                                    content.model_trace.observe_output(OutputVisibility::Public, &text);
                                    content.reply = clip_utf8_bytes(&text, MAX_REPLY_BYTES).into();
                                }
                                return Ok(());
                            }
                            ClaudeObservation::Completed { .. } => {
                                return Err(classify_claude_failure(driver.last_error_detail()));
                            }
                            ClaudeObservation::Approval(request) => {
                                self.project_external_approval(opts.workspace_id, &mut content, true);
                                let mut observe = |event| {
                                    self.project_claude_observation(
                                        opts.workspace_id,
                                        &mut content,
                                        event,
                                        None,
                                    )
                                };
                                bridge
                                    .review(
                                        &mut driver,
                                        host.as_mut().expect("direct host opened"),
                                        *request,
                                        &approval_cancel,
                                        &still_admitted,
                                        &mut observe,
                                    )
                                    .await
                                    .map_err(ProjectError::code)?;
                                self.project_external_approval(opts.workspace_id, &mut content, false);
                            }
                            ClaudeObservation::ToolProposed { id, name } => {
                                let tool_input = driver.take_tool_input(&id);
                                self.project_claude_observation(
                                    opts.workspace_id,
                                    &mut content,
                                    ClaudeObservation::ToolProposed { id, name },
                                    tool_input,
                                );
                            }
                            observation => self.project_claude_observation(
                                opts.workspace_id,
                                &mut content,
                                observation,
                                None,
                            ),
                        }
                    }
                };
                let monitor = async {
                    let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
                    let mut interval = tokio::time::interval(Duration::from_millis(100));
                    loop {
                        tokio::select! {
                            biased;
                            _ = done.cancelled() => return None,
                            _ = cancel.cancelled() => {
                                peer_runtime::harness::revoke_managed_launch();
                                approval_cancel.cancel();
                                return Some("CANCELLED");
                            }
                            _ = tokio::time::sleep_until(deadline) => {
                                peer_runtime::harness::revoke_managed_launch();
                                approval_cancel.cancel();
                                return Some("runtime_turn_timeout");
                            }
                            _ = interval.tick() => {
                                if !still_admitted() {
                                    peer_runtime::harness::revoke_managed_launch();
                                    approval_cancel.cancel();
                                    return Some("runtime_authority_changed");
                                }
                            }
                        }
                    }
                };
                let (result, interrupted) = tokio::join!(
                    async {
                        let result = run.await;
                        done.cancel();
                        result
                    },
                    monitor
                );
                self.freeze_external_trace(opts.workspace_id, &mut content);
                peer_runtime::harness::revoke_managed_launch();
                let cancelled = cancel.is_cancelled()
                    || interrupted == Some("CANCELLED")
                    || result.as_ref().is_err_and(|e| e.code == "CANCELLED");
                let stop_res = driver.stop().await;
                drop(driver);
                if let Some(host) = host {
                    let host_res = host.finish().await;
                    if !cancelled {
                        host_res.map_err(|err| ProjectError::code(err.0))?;
                    }
                }
                if cancelled {
                    return Err(ProjectError::code("CANCELLED"));
                }
                let attempt_outcome = match interrupted {
                    Some(code) => Err(ProjectError::code(code)),
                    None => match result {
                        Ok(()) => stop_res.map_err(ProjectError::code),
                        Err(err) => Err(err),
                    },
                };
                if attempt == 0
                    && resume.is_some()
                    && content.reply.is_empty()
                    && content.streamed.is_empty()
                    && content.visible_count == 0
                    && let Err(err) = &attempt_outcome
                    && claude_resume_recoverable(err)
                    && still_admitted()
                {
                    resume = None;
                    frozen.attempt_id = format!("{turn_id}-resume-fallback");
                    content = TurnContent {
                        resume_diagnostic: Some("runtime_claude_resume_fallback"),
                        ..TurnContent::default()
                    };
                    if let Some(bridged) = fallback_prompt.take() {
                        prompt = bridged;
                    }
                    continue;
                }
                return attempt_outcome;
            }
            Err(ProjectError::code("claude_turn_failed"))
        })
        .await;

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

    fn project_claude_observation(
        &self,
        workspace: &str,
        content: &mut TurnContent,
        event: ClaudeObservation,
        tool_input: Option<Value>,
    ) {
        match event {
            ClaudeObservation::Text(delta) => {
                self.project_external_text(workspace, content, &delta)
            }
            ClaudeObservation::Thinking { text, .. } => {
                self.project_external_thought(workspace, content, &text)
            }
            ClaudeObservation::ToolProposed { id, name } => {
                self.record_external_tool_start(
                    workspace,
                    content,
                    &id,
                    &format!("claude.{name}"),
                    tool_input.unwrap_or_else(|| json!({})),
                );
            }
            ClaudeObservation::ToolResult {
                id,
                name,
                succeeded,
            } => {
                let status = if succeeded { "success" } else { "failed" };
                let result = json!({"status": status});
                self.record_external_tool_finish(
                    workspace,
                    content,
                    &id,
                    &format!("claude.{name}"),
                    succeeded,
                    result,
                );
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_claude_failure_maps_auth_usage_rate_session_and_fallback_codes() {
        let auth = classify_claude_failure(Some("401 Unauthorized: invalid api key"));
        assert_eq!(auth.code, "claude_unauthorized");
        assert!(auth.detail.contains("401 Unauthorized"));

        let usage =
            classify_claude_failure(Some("Credit balance too low / spending limit reached"));
        assert_eq!(usage.code, "claude_usage_limit");
        assert!(usage.detail.contains("Credit balance"));

        let rate = classify_claude_failure(Some("HTTP 429 rate limit exceeded"));
        assert_eq!(rate.code, "claude_rate_limit");

        let missing = classify_claude_failure(Some("No conversation found with session ID abc"));
        assert_eq!(missing.code, "claude_session_missing");
        assert!(claude_resume_recoverable(&missing));

        let failed_resume = classify_claude_failure(Some("Failed to resume session abc"));
        assert_eq!(failed_resume.code, "claude_session_missing");
        let unable_resume = classify_claude_failure(Some("Unable to resume conversation"));
        assert_eq!(unable_resume.code, "claude_session_missing");
        let incidental_resume =
            classify_claude_failure(Some("Please resume normal operation after fixing network"));
        assert_eq!(incidental_resume.code, "claude_turn_failed");

        let generic = classify_claude_failure(Some("unexpected tool failure"));
        assert_eq!(generic.code, "claude_turn_failed");
        assert_eq!(generic.detail, "unexpected tool failure");
        assert!(!claude_resume_recoverable(&auth));
        assert!(!claude_resume_recoverable(&usage));
    }

    #[test]
    fn project_claude_observation_records_thought_tool_input_timing_and_reply() {
        let home = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, _) = host
            .bind_workspace(ws.path(), Some("Claude Telemetry"))
            .unwrap();
        let runner = host.runner();
        let mut content = TurnContent::default();

        runner.project_claude_observation(
            &entry.workspace_id,
            &mut content,
            ClaudeObservation::Thinking {
                index: 0,
                text: "Checking repository files.".into(),
            },
            None,
        );
        runner.project_claude_observation(
            &entry.workspace_id,
            &mut content,
            ClaudeObservation::ToolProposed {
                id: "toolu_1".into(),
                name: "Read",
            },
            Some(json!({"file_path": "README.md"})),
        );
        runner.project_claude_observation(
            &entry.workspace_id,
            &mut content,
            ClaudeObservation::ToolResult {
                id: "toolu_1".into(),
                name: "Read",
                succeeded: true,
            },
            None,
        );
        runner.project_claude_observation(
            &entry.workspace_id,
            &mut content,
            ClaudeObservation::Text("Done reading README.".into()),
            None,
        );

        assert!(content.engine_progress);
        assert_eq!(content.streamed, "Done reading README.");
        assert_eq!(content.steps.len(), 1);
        assert_eq!(content.steps[0]["name"], "claude.Read");
        assert_eq!(content.steps[0]["input"]["file_path"], "README.md");
        assert!(content.steps[0]["startedAtMs"].as_i64().is_some());
        assert!(content.steps[0]["endedAtMs"].as_i64().is_some());
        assert!(content.steps[0]["durationMs"].as_u64().is_some());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn claude_resume_fallback_injects_context_bridge_and_stop_preserves_cancelled() {
        use peer_protocol::{
            runtime_harness::RuntimeBinding, runtime_manifest::RuntimeInstanceUpsertInput,
        };
        use peer_runtime::manifest::{ManifestCatalog, RuntimeInstanceStore, preset};
        use std::os::unix::fs::PermissionsExt;

        let home = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let log_path = home.path().join("fake-claude.log");
        let bin_path = home.path().join("fake-claude");
        let script = format!(
            r#"#!/usr/bin/env python3
import json, os, sys, time

args = sys.argv[1:]
if "--version" in args:
    print("2.1.300 (Claude Code)", flush=True)
    sys.exit(0)

with open({log_path:?}, "a", encoding="utf-8") as log:
    log.write("ARGS:" + json.dumps(args) + "\n")

sid = None
for flag in ("--resume", "--session-id"):
    if flag in args:
        idx = args.index(flag)
        if idx + 1 < len(args):
            sid = args[idx + 1]
            break

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    if msg.get("type") == "control_request":
        req_id = msg.get("request_id")
        print(json.dumps({{
            "type": "control_response",
            "response": {{
                "subtype": "success",
                "request_id": req_id,
                "response": {{
                    "models": [{{"value": "claude-sonnet-4-5", "supportedEffortLevels": ["low", "high"]}}]
                }}
            }}
        }}), flush=True)
        continue
    if msg.get("type") == "user":
        content = msg.get("message", {{}}).get("content", "")
        with open({log_path:?}, "a", encoding="utf-8") as log:
            log.write("USER:" + json.dumps(content) + "\n")
        if isinstance(content, str) and "HANG_FOR_STOP" in content:
            time.sleep(30)
            sys.exit(0)
        if "--resume" in args and "11111111-2222-3333-4444-555555555555" in args:
            print(json.dumps({{
                "type": "result",
                "subtype": "error_during_execution",
                "is_error": True,
                "result": "No conversation found with session ID 11111111-2222-3333-4444-555555555555"
            }}), flush=True)
            sys.exit(0)
        print(json.dumps({{
            "type": "system",
            "subtype": "init",
            "session_id": sid,
            "model": "claude-sonnet-4-5"
        }}), flush=True)
        print(json.dumps({{
            "type": "assistant",
            "session_id": sid,
            "message": {{
                "id": "msg_1",
                "content": [{{"type": "text", "text": "Recovered on fresh Claude session."}}],
                "usage": {{"input_tokens": 120, "output_tokens": 30}}
            }}
        }}), flush=True)
        print(json.dumps({{
            "type": "result",
            "session_id": sid,
            "subtype": "success",
            "is_error": False,
            "result": "Recovered on fresh Claude session.",
            "usage": {{"input_tokens": 120, "output_tokens": 30}}
        }}), flush=True)
        sys.exit(0)
"#,
        );
        std::fs::write(&bin_path, script).unwrap();
        let mut perms = std::fs::metadata(&bin_path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&bin_path, perms).unwrap();

        let store = RuntimeInstanceStore::new(home.path());
        let mut settings = preset(ManifestCatalog::get("claude_code").unwrap()).settings;
        settings.binary_path = Some(bin_path.to_string_lossy().into_owned());
        let config = home.path().join("offline-claude-config");
        std::fs::create_dir(&config).unwrap();
        settings.config_dir = Some(config.to_string_lossy().into_owned());
        store
            .upsert(RuntimeInstanceUpsertInput {
                expected_revision: Some(store.list().unwrap().revision),
                instance: settings,
            })
            .unwrap();

        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host.bind_workspace(ws.path(), Some("Claude Bot")).unwrap();
        let workspace_id = entry.workspace_id;
        let conversation_id = profile.agent_conversation_id.unwrap();
        let binding = RuntimeBinding {
            kind: RuntimeKind::ClaudeCode,
            instance_id: Some("claude-code-default".into()),
            model: Some("claude-sonnet-4-5".into()),
            effort: Some("high".into()),
            ..Default::default()
        };
        host.profiles()
            .set_runtime_binding(&workspace_id, Some(binding.clone()))
            .unwrap();
        let selection = crate::host::DirectRuntimeSelection::explicit(
            home.path(),
            "claude-code-default",
            binding.model.clone(),
            binding.effort.clone(),
        )
        .unwrap();
        let fp = crate::runtime_binding::instance_account_fingerprint(
            &selection.instance,
            &ws.path().canonicalize().unwrap(),
        );
        let at = "2026-12-10T00:00:00.000Z";
        let prior_identity = RuntimeFrozenIdentity {
            run_runtime_kind: RuntimeKind::ClaudeCode,
            runtime_instance_id: "claude-code-default".into(),
            manifest_id: Some("claude_code".into()),
            instance_config_fingerprint: Some(fp),
            model: Some("claude-sonnet-4-5".into()),
            effort: Some("high".into()),
            profile_revision: None,
            model_provider_id: None,
            account_scope: None,
            account_usage_revision: None,
            worktree_id: None,
            run_id: "turn-old".into(),
            turn_id: "turn-old".into(),
            attempt_id: "turn-old".into(),
        };
        let conv_store = ConversationStore::new(home.path());
        conv_store
            .append_message_idempotent(
                &conversation_id,
                &json!({
                    "id": "input-old",
                    "role": "user",
                    "kind": "user_input",
                    "inputId": "old",
                    "content": "Previous user decision: keep API backward compatible.",
                    "createdAt": at,
                }),
                at,
                None,
            )
            .unwrap();
        conv_store
            .append_message_idempotent(
                &conversation_id,
                &json!({
                    "id": "dispatch-old",
                    "role": "assistant",
                    "kind": "direct_tool_step",
                    "content": "",
                    "turnId": "turn-old",
                    "runtimeIdentity": prior_identity,
                    "runtimeProtocol": {
                        "phase": "terminal",
                        "status": "completed",
                        "sessionId": "11111111-2222-3333-4444-555555555555",
                    },
                    "createdAt": at,
                }),
                at,
                None,
            )
            .unwrap();

        host.ensure_lease(&workspace_id).unwrap();
        let input = ProjectInput {
            input_id: "heal-1".into(),
            runtime_override: None,
            locked_runtime: None,
            workspace_id: workspace_id.clone(),
            thread_target: crate::matter::ConversationThreadTarget::MainChat,
            memory_proposal_epoch: None,
            memory_source_origin: Default::default(),
            surface: "test".into(),
            text: "Please continue now.".into(),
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
        let cancel = CancellationToken::new();
        let outcome = host
            .runner()
            .run_claude_turn(&opts, &selection, &Default::default(), &cancel)
            .await
            .unwrap();
        assert!(
            matches!(outcome.end, TurnEndKind::ReplyCommitted { .. }),
            "expected resume fallback recovery, got {:?}",
            outcome.end
        );
        let history = conv_store
            .read_committed(&conversation_id, None, 1024 * 1024)
            .unwrap()
            .history
            .messages;
        let reply = history
            .iter()
            .find(|row| row["kind"] == "agent_reply" && row["turnId"] == outcome.turn_id)
            .unwrap();
        assert_eq!(reply["content"], "Recovered on fresh Claude session.");
        assert_eq!(
            reply["meta"]["runtimeResumeDiagnostic"],
            "runtime_claude_resume_fallback"
        );
        assert_eq!(reply["meta"]["runtimeContextUsage"]["inputTokens"], 120);
        let log = std::fs::read_to_string(&log_path).unwrap();
        assert!(log.contains("\"--model\", \"claude-sonnet-4-5\""), "{log}");
        assert!(log.contains("\"--effort\", \"high\""), "{log}");
        assert!(log.contains("[Previous conversation context"), "{log}");

        // Part B: Stop mid-turn preserves TurnEndKind::UserStopped and finishes activity cleanly
        let stop_input = ProjectInput {
            input_id: "stop-1".into(),
            runtime_override: None,
            locked_runtime: None,
            workspace_id: workspace_id.clone(),
            thread_target: crate::matter::ConversationThreadTarget::MainChat,
            memory_proposal_epoch: None,
            memory_source_origin: Default::default(),
            surface: "test".into(),
            text: "HANG_FOR_STOP".into(),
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
        let stop_opts = RunTurnOptions {
            workspace_id: &workspace_id,
            workspace_path: ws.path(),
            conversation_id: &conversation_id,
            kind: "user",
            user_inputs: std::slice::from_ref(&stop_input),
            wake_events: &[],
            holds_lease: true,
            manual_trial: false,
            worker_model_selection: Value::Null,
        };
        let stop_cancel = CancellationToken::new();
        let trigger = stop_cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(250)).await;
            trigger.cancel();
        });
        let stopped = host
            .runner()
            .run_claude_turn(&stop_opts, &selection, &Default::default(), &stop_cancel)
            .await
            .unwrap();
        assert!(
            matches!(stopped.end, TurnEndKind::UserStopped),
            "expected UserStopped, got {:?}",
            stopped.end
        );
        let activity = host.runner().activity_for(&workspace_id).unwrap();
        assert_eq!(activity.phase, "stopped");
        assert!(activity.finished_at.is_some());
    }
}
