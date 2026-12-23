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
            crate::runtime_binding::registered_account_fingerprint(&selection.instance, &workspace);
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
            control_fingerprint: None,
            fast_mode: None,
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
                segments: vec![],
                model_spans: vec![],
            },
            !prepared_input.is_wake,
        );
        let mut activity_guard = ExternalActivityGuard::new(self, opts.workspace_id, cancel);
        let mut content = TurnContent::default();
        let mut last_observation = None;
        let mut observation_age = None;
        let mut interruption_code = None;
        let mut stop_confirmed = None;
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
                |id| same_instance(id) && crate::runtime_binding::same_control(id,&frozen),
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
                if let Some(att_root) = peer_runtime::providers::canonical_attachment_files_root(
                    &self.data_home,
                    opts.workspace_id,
                ) {
                    driver.set_attachment_read_root(att_root);
                }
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
                if let Some(t) = logical.as_ref().filter(|t| !t.input_ref.is_empty()) {
                    port = Box::new(direct_recovery::ExternalPermissionPort { logical:t.clone(), port });
                }
                let attempt_turn_id = frozen.attempt_id.clone();
                let mut host = None;
                let run = async {
                    {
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
                    self.begin_external_trace(opts.workspace_id, &mut content); last_observation=Some(std::time::Instant::now());
                    loop {
                        let observation = peer_runtime::harness::drive_managed_engine(
                            host.as_mut().expect("direct host opened"),
                            driver.next(&approval_cancel),
                        )
                        .await
                        .map_err(ProjectError::code)?;
                        last_observation=Some(std::time::Instant::now()); if let Some(model) = driver.observed_model() {
                            frozen.model = Some(model.to_owned());
                        }
                        if let Some(usage) = driver.observed_usage() {
                            if let Some(value)=driver.observed_reference {
                                let mut fields=json!(usage);
                                fields["estimatedCost"]=json!(value.to_string());
                                fields["currency"]=json!("USD");
                                content.reported_usage=Some(fields);
                            }
                            if content.turn_amounts.as_ref()!=Some(&usage){
                                content.turn_amounts=Some(usage.clone());
                                self.update_activity(opts.workspace_id,|a|{
                                    a.runtime_context_usage=Some(super::ContextWindow{used:usage.total_tokens,size:None});
                                    if !content.gateway{a.usage=Some(usage.clone());}
                                });
                            }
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
                                if !still_admitted() { return Err(ProjectError::code("runtime_authority_changed")); }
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
                    let deadline = tokio::time::Instant::now() + Duration::from_secs(6 * 60 * 60);
                        tokio::select! {
                            biased;
                            _ = done.cancelled() => None,
                            _ = cancel.cancelled() => {
                                peer_runtime::harness::revoke_managed_launch();
                                approval_cancel.cancel();
                                Some("CANCELLED")
                            }
                            _ = tokio::time::sleep_until(deadline) => {
                                peer_runtime::harness::revoke_managed_launch();
                                approval_cancel.cancel();
                                Some("runtime_turn_timeout")
                            }
                            _ = authority.revoked(&still_admitted) => {
                                peer_runtime::harness::revoke_managed_launch();
                                approval_cancel.cancel();
                                Some("runtime_authority_changed")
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
                observation_age = last_observation.map(|t| t.elapsed().as_millis() as u64);
                interruption_code = interrupted.or_else(|| result.as_ref().err().map(|e| e.code));
                self.freeze_external_trace(opts.workspace_id, &mut content);
                peer_runtime::harness::revoke_managed_launch();
                let cancelled = cancel.is_cancelled()
                    || interrupted == Some("CANCELLED")
                    || (interrupted.is_none() && result.as_ref().is_err_and(|e| e.code == "CANCELLED"));
                let stop_res = driver.stop().await;
                stop_confirmed=Some(stop_res.is_ok());drop(driver);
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
                // A result naming a missing session is still an untrusted response
                // to a dispatched prompt. Only connection setup above may fall back.
                return attempt_outcome;
            }
            Err(ProjectError::code("claude_turn_failed"))
        })
        .await;

        let turn = turn.and_then(|()| {
            if cancel.is_cancelled() {
                return Err(ProjectError::code("CANCELLED"));
            }
            authority
                .revalidate(&still_admitted)
                .map_err(ProjectError::code)
        });
        if let Some(code) = interruption_code
            .or_else(|| turn.as_ref().err().map(|err| err.code))
            .or_else(|| {
                (content.reply.trim().is_empty() && content.streamed.trim().is_empty())
                    .then_some("empty_model_response")
            })
        {
            content.record_interruption(
                opts.conversation_id,
                "claude",
                code,
                observation_age,
                stop_confirmed,
            );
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
                output_preview,
                exit_code,
                ..
            } => {
                let status = if succeeded { "success" } else { "failed" };
                let mut result = json!({"status": status});
                if let Some(code) = exit_code {
                    result["exitCode"] = json!(code);
                }
                if let Some(preview) = output_preview {
                    result["outputPreview"] = json!(preview);
                }
                self.record_external_tool_finish(
                    workspace,
                    content,
                    &id,
                    &format!("claude.{name}"),
                    succeeded,
                    result,
                );
            }
            ClaudeObservation::ToolDenied {
                id, name, reason, ..
            } => {
                let result = json!({"status": "denied", "reason": reason});
                self.record_external_tool_finish(
                    workspace,
                    content,
                    &id,
                    &format!("claude.{name}"),
                    false,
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
                input: Some(json!({"file_path": "README.md"})),
                output_preview: Some("README contents".into()),
                exit_code: None,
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
    async fn claude_resume_fallback_never_replays_dispatched_input_and_stop_preserves_cancelled() {
        run_wire_case("resume", "ENGINE_ERROR").await;
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn claude_wire_interruption_and_silence() {
        for (mode, cause) in [
            ("bad", "INVALID_FRAME"),
            ("exit", "PROCESS_EXITED"),
            ("eof", "STREAM_DISCONNECTED"),
            ("quiet", ""),
        ] {
            run_wire_case(mode, cause).await;
        }
    }
    #[cfg(unix)]
    async fn run_wire_case(mode: &str, cause: &str) {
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
        mode="{mode}"
        if mode=="bad": print("SECRET /private",flush=True);time.sleep(2)
        if mode=="exit":sys.exit(8)
        if mode=="eof":os.close(1);time.sleep(2)
        if mode=="quiet":time.sleep(36)
        if "--resume" in args:
            print(json.dumps({{
                "type": "result",
                "subtype": "error_during_execution",
                "is_error": True,
                "result": "No conversation found with session ID "+sid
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
        std::fs::write(
            &bin_path,
            script.replacen(
                "\n",
                concat!(
                    "\n",
                    include_str!("../../../peer-runtime/tests/fixtures/control-discovery.py"),
                    "\n"
                ),
                1,
            ),
        )
        .unwrap();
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

        let mut host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        host.short_input_lease = mode == "quiet";
        let (entry, profile) = host.bind_workspace(ws.path(), Some("Claude Bot")).unwrap();
        let workspace_id = entry.workspace_id;
        let conversation_id = host.logical_main(&profile).unwrap();
        let binding = RuntimeBinding {
            kind: RuntimeKind::ClaudeCode,
            instance_id: Some("claude-code-default".into()),
            model: Some("claude-sonnet-4-5".into()),
            effort: Some("high".into()),
            ..Default::default()
        };
        host.ensure_lease(&workspace_id).unwrap();
        host.set_direct_thread_runtime(&workspace_id, None, &binding)
            .unwrap();
        let model = crate::test_model::mock_model("http://127.0.0.1:1");
        let cancel = CancellationToken::new();
        host.submit_user_input(
            &workspace_id,
            "old",
            "Previous user decision: keep API backward compatible.",
            None,
        )
        .unwrap();
        let prior = super::super::external_failure_tests::with_reclaimer(
            &host,
            &workspace_id,
            host.tick_foreground(&workspace_id, &model, json!({}), &cancel),
        )
        .await
        .unwrap();
        super::super::external_failure_tests::assert_external_end(
            home.path(),
            "old",
            "claude_turn",
            if mode == "resume" { "" } else { cause },
        );
        if mode != "resume" {
            return;
        }
        assert!(
            matches!(
                prior.last_turn.as_ref().map(|o| &o.end),
                Some(TurnEndKind::ReplyCommitted { .. })
            ),
            "{:?}",
            prior.last_turn
        );
        host.submit_user_input(&workspace_id, "heal-1", "Please continue now.", None)
            .unwrap();
        let outcome = host
            .tick_foreground(&workspace_id, &model, json!({}), &cancel)
            .await
            .unwrap()
            .last_turn
            .unwrap();
        assert!(matches!(outcome.end, TurnEndKind::Failed { .. }));
        super::super::external_failure_tests::assert_external_end(
            home.path(),
            "heal-1",
            "claude_turn",
            cause,
        );
        let history = host
            .directory()
            .read_interactions(&workspace_id, 100, None)
            .unwrap()
            .messages;
        let reply = history
            .iter()
            .find(|row| {
                row["kind"] == "agent_reply"
                    && row["turnId"] == prior.last_turn.as_ref().unwrap().turn_id
            })
            .unwrap();
        assert_eq!(reply["content"], "Recovered on fresh Claude session.");
        assert_eq!(reply["meta"]["runtimeContextUsage"]["inputTokens"], 120);
        assert!(
            !history
                .iter()
                .any(|row| row["kind"] == "agent_reply" && row["turnId"] == outcome.turn_id)
        );
        assert!(
            !serde_json::to_string(&history)
                .unwrap()
                .contains("No conversation found")
        );
        let log = std::fs::read_to_string(&log_path).unwrap();
        assert!(log.contains("\"--model\", \"claude-sonnet-4-5\""), "{log}");
        assert!(log.contains("\"--effort\", \"high\""), "{log}");
        assert!(log.contains("\"--resume\""), "{log}");
        assert_eq!(log.matches("Please continue now.").count(), 1);
        let db = rusqlite::Connection::open_with_flags(
            home.path().join(peer_store::matter::MATTER_DATABASE),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        assert!(db.prepare("SELECT 1 FROM turn_attempts WHERE logical_conversation_id=? AND input_id='heal-1' AND retryable=0 AND state='effect_unknown'").unwrap().exists([&conversation_id]).unwrap());

        // An unknown attempt fences this L. Exercise stop on a clean registration.
        let stop_ws = tempfile::tempdir().unwrap();
        let (entry, profile) = host
            .bind_workspace(stop_ws.path(), Some("Stop Bot"))
            .unwrap();
        let workspace_id = entry.workspace_id;
        let conversation_id = host.logical_main(&profile).unwrap();
        host.ensure_lease(&workspace_id).unwrap();
        host.set_direct_thread_runtime(&workspace_id, None, &binding)
            .unwrap();
        host.submit_user_input(&workspace_id, "stop-1", "HANG_FOR_STOP", None)
            .unwrap();
        let stop_cancel = CancellationToken::new();
        let trigger = stop_cancel.clone();
        // Only a dispatched input has an unknown effect. Wait for the fake
        // engine to record receipt, even on slow or loaded build hosts.
        let dispatch = tokio::spawn(async move {
            let observed = tokio::time::timeout(Duration::from_secs(20), async {
                loop {
                    if std::fs::read_to_string(&log_path).is_ok_and(|lines| {
                        lines
                            .lines()
                            .any(|line| line.starts_with("USER:") && line.contains("HANG_FOR_STOP"))
                    }) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await;
            trigger.cancel();
            observed.expect("fake Claude did not receive the stop input");
        });
        let stopped = host
            .tick_foreground(&workspace_id, &model, json!({}), &stop_cancel)
            .await
            .unwrap()
            .last_turn
            .unwrap();
        dispatch.await.unwrap();
        assert!(!host.retry_stopped_input(&workspace_id, "stop-1").unwrap());
        let db = rusqlite::Connection::open_with_flags(
            home.path().join(peer_store::matter::MATTER_DATABASE),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let state:String=db.query_row("SELECT state FROM turn_attempts WHERE logical_conversation_id=? AND input_id='stop-1' AND retryable=0 AND NOT EXISTS(SELECT 1 FROM foreground_user_stops)",[&conversation_id],|r|r.get(0)).unwrap();
        assert_eq!(state, "effect_unknown");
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
