//! Project direct-chat projection of the ACP wire. The conversation owns
//! durable session and dispatch receipts independently of process leases.
use super::codex::{AcpToolRecord, ExternalActivityGuard, TurnContent};
use super::*;
use peer_protocol::runtime_harness::{RuntimeFrozenIdentity, RuntimeKind};
use peer_runtime::harness::{
    AcpApprovalBridge, AcpEvent, AcpLease, AcpPermissionDenial, HarnessRole, HarnessTranscript,
    RuntimePermissionTranslator, acp_permission_denied_text, acp_tool_error, acp_tool_input,
    acp_tool_name, acp_tool_terminal,
};

const ACP_WAKE_TURN_TIMEOUT: Duration = Duration::from_secs(6 * 60 * 60);
const ACP_DIRECT_TURN_TIMEOUT: Duration = Duration::from_secs(6 * 60 * 60);
const ACP_WAKE_IDLE_TIMEOUT: Duration = Duration::from_secs(6 * 60 * 60);
const ACP_DIRECT_IDLE_TIMEOUT: Duration = Duration::from_secs(6 * 60 * 60);

fn acp_env_timeout_ms(key: &str) -> Option<Duration> {
    std::env::var(key)
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|&ms| ms > 0)
        .map(Duration::from_millis)
}

pub(super) fn check_open_authority(
    cancel: &CancellationToken,
    admitted: impl FnOnce() -> bool,
) -> Result<(), &'static str> {
    if cancel.is_cancelled() {
        return Err("CANCELLED");
    }
    if !admitted() {
        return Err("runtime_authority_changed");
    }
    Ok(())
}

impl ProjectAgentRunner {
    fn acp_turn_budgets(&self, is_wake: bool) -> (Duration, Duration) {
        let turn_override = self.acp_turn_timeout.lock().ok().and_then(|v| *v);
        let idle_override = self.acp_idle_timeout.lock().ok().and_then(|v| *v);
        let turn_budget = turn_override.unwrap_or_else(|| {
            if is_wake {
                acp_env_timeout_ms("PEER_ACP_WAKE_TURN_TIMEOUT_MS").unwrap_or(ACP_WAKE_TURN_TIMEOUT)
            } else {
                acp_env_timeout_ms("PEER_ACP_DIRECT_TURN_TIMEOUT_MS")
                    .unwrap_or(ACP_DIRECT_TURN_TIMEOUT)
            }
        });
        let idle_budget = idle_override.unwrap_or_else(|| {
            if is_wake {
                acp_env_timeout_ms("PEER_ACP_WAKE_IDLE_TIMEOUT_MS").unwrap_or(ACP_WAKE_IDLE_TIMEOUT)
            } else {
                acp_env_timeout_ms("PEER_ACP_DIRECT_IDLE_TIMEOUT_MS")
                    .unwrap_or(ACP_DIRECT_IDLE_TIMEOUT)
            }
        });
        (turn_budget, idle_budget)
    }

    pub(super) async fn run_acp_turn(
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
        let policy = access
            .snapshot()
            .map_err(|error| ProjectError::code(error.0))?;
        let permissions = RuntimePermissionTranslator::from(policy.0).generic_acp();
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
        let settings = &selection.instance.instance.settings;
        let config_fingerprint =
            crate::runtime_binding::registered_account_fingerprint(&selection.instance, &workspace);
        let same_instance = |identity: &RuntimeFrozenIdentity| {
            identity.run_runtime_kind == RuntimeKind::Acp
                && identity.runtime_instance_id == settings.instance_id
                && identity.instance_config_fingerprint.as_deref()
                    == Some(config_fingerprint.as_str())
        };
        let mut intake_empty = true;
        let previous = if logical.is_some() {
            None
        } else {
            let existing = store.read_committed_message(
                opts.conversation_id,
                &direct_recovery::intake_id(&turn_id),
            )?;
            intake_empty = existing.history.messages.is_empty();
            existing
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
            run_runtime_kind: RuntimeKind::Acp,
            runtime_instance_id: settings.instance_id.clone(),
            manifest_id: Some(selection.instance.manifest().id.clone()),
            instance_config_fingerprint: Some(config_fingerprint.clone()),
            model: selection.binding.model.clone(),
            effort: selection.binding.effort.clone(),
            fast_mode: selection.binding.fast_mode,
            profile_revision: Some(crate::sha256_json(&json!(profile))),
            model_provider_id: None,
            account_scope: None,
            account_usage_revision: None,
            worktree_id: None,
            run_id: turn_id.clone(),
            turn_id: turn_id.clone(),
            attempt_id: turn_id.clone(),
        });
        let mut content = TurnContent::default();
        let mut last_observation = None;
        let mut observation_age = None;
        let mut interruption_code = None;
        let mut stop_confirmed = None;
        let started_ms = content.model_trace.now_ms();
        let started = std::time::Instant::now();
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
                started_at: super::external_model_trace::wall_time_iso(started_ms),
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
                prior_work_trace: None,
            },
            !prepared_input.is_wake,
        );
        let mut activity_guard = ExternalActivityGuard::new(self, opts.workspace_id, cancel);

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
        .await;
        let mut authority = peer_runtime::harness::AuthorityGuard::subscribe(
            &self.data_home,
            opts.workspace_id,
            &still_admitted,
        )
        .map_err(ProjectError::code)?;
        let run = async {
            let external_launch::ExternalLaunch { resources: launch, control, context_note } = launched?;
            frozen.control_fingerprint=control.as_ref().and_then(|c|c.fingerprint.clone());
            let gateway_model = launch.model().map(str::to_owned);
            content.gateway = gateway_model.is_some();
            launch.run(async {
                if let Some(previous) = previous.as_ref()
                    && transcript.receipt(previous).map_err(ProjectError::code)?.is_some()
                {
                    let saved = store.read_committed_message(opts.conversation_id, &reply_id)?;
                    if let Some(text) = saved.history.messages.iter().find_map(|row| row["content"].as_str()) {
                        content.reply = text.to_owned();
                        return Ok(());
                    }
                    return Err(ProjectError::code("runtime_attempt_effect_unknown"));
                }
                let prepared_attachments = crate::attachments::validate_external_input_attachments(
                    RuntimeKind::Acp,
                    &self.data_home,
                    opts.workspace_id,
                    input.attachments.as_deref(),
                    &input.attachment_refs,
                )?;
                if previous.as_ref().is_some_and(|identity| !same_instance(identity)) {
                    return Err(ProjectError::code("frozen_runtime_unavailable"));
                }
                let prepared = crate::runtime_binding::prepare_external_direct_turn(
                    &store,
                    &workspace,
                    opts.conversation_id,
                    input,
                    &selection.instance.manifest().id,
                    |id| same_instance(id) && crate::runtime_binding::same_control(id,&frozen),
                    crate::runtime_binding::ExternalResumeMode::DispatchSession,
                )?;
                let has_initial_context = prepared.prompt != input.text;
                let resume = prepared.resume_session_id;
                let acquire = async |fresh, timeout: &mut Option<peer_runtime::harness::AcpTimeout>| {
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => Err("CANCELLED"),
                        result = AcpLease::acquire_observed(&self.data_home, &workspace, &selection.instance, &selection.binding, fresh, timeout) => result,
                    }
                };
                let mut lease = Some(acquire(false, &mut content.acp_timeout).await.map_err(ProjectError::code)?);
                if control.is_some() && !lease.as_mut().is_some_and(|l|l.driver().has_managed_control()) {
                    return Err(ProjectError::new("runtime_control_http_unavailable","此引擎未提供受控工具连接，尚未发送消息。请检查引擎的 HTTP MCP 支持。"));
                }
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
                let validate = |lease: &mut AcpLease| {
                    check_open_authority(cancel, still_admitted)?;
                    let supports_images = lease.driver().supports_image_prompt();
                    peer_runtime::harness::record_image_input_support(&selection.instance, Some(supports_images));
                    if !prepared_attachments.images.is_empty() && !supports_images {
                        return Err("CONVERSATION_RUNTIME_IMAGE_UNSUPPORTED");
                    }
                    Ok(())
                };
                let bridge = AcpApprovalBridge::for_workspace(&self.data_home, opts.workspace_id);
                let mut allowlist: Vec<String> = AcpApprovalBridge::capabilities().into();
                let mut providers: Vec<Box<dyn CapabilityProvider>> = vec![bridge.provider()];
                external_launch::ControlProjection::include(control.as_ref(), &mut allowlist, &mut providers);
                let runtime = NativeConversationRuntime::new(&self.data_home, access.clone()).with_foreground_session(logical.as_ref().map(|t|t.session.clone()));
                let approval_cancel = cancel.child_token();
                let mut port = self.direct_permission_factory.lock().ok().and_then(|slot| slot.clone())
                    .map_or_else(|| Box::new(UnavailablePermission) as Box<dyn PermissionInput>, |factory| factory(opts.workspace_id));
                if let Some(t)=logical.as_ref().filter(|t|!t.input_ref.is_empty()){
                    port=Box::new(direct_recovery::ExternalPermissionPort{logical:t.clone(),port});
                }
                let mut direct = None;
                let mut seen = std::collections::HashSet::new();
                let mut dispatched = false;
                let turn = async {
                    let open = async |lease: &mut AcpLease, session: Option<&str>| {
                        validate(lease)?;
                        tokio::select! {
                            biased;
                            _ = cancel.cancelled() => Err("CANCELLED"),
                            opened = lease.driver().open(session, gateway_model.as_deref().or(frozen.model.as_deref()), frozen.effort.as_deref()) => opened,
                        }
                    };
                    let active = lease.as_mut().ok_or("runtime_invalid_transition")?;
                    let first = open(active, resume.as_deref()).await;
                    // Only a cold restore before intake is replay-safe. A late reply
                    // must never share the stream used for the replacement session.
                    let opened = if matches!(first, Err("runtime_protocol_timeout"))
                        && intake_empty
                        && resume.is_some()
                        && let Some(timeout) = active.driver().timeout().filter(|t| t.is_resume_response())
                    {
                        content.acp_restore_timeout = Some(timeout);
                        lease.take().ok_or("runtime_invalid_transition")?.finish(false).await?;
                        let revalidate = || {
                            check_open_authority(cancel, still_admitted)?;
                            if let Some(t)=logical.as_ref(){
                                t.acp_before_intake()?;
                            }else if transcript.receipt(&frozen)?.is_some() {
                                return Err("runtime_attempt_effect_unknown");
                            }
                            let current = peer_runtime::manifest::RuntimeInstanceStore::new(&self.data_home)
                                .freeze(Some(&selection.exact_binding()))
                                .map_err(|_| "frozen_runtime_unavailable")?;
                            if current.instance.settings != selection.instance.instance.settings
                                || crate::runtime_binding::registered_account_fingerprint(&current, &workspace) != config_fingerprint
                            {
                                return Err("frozen_runtime_unavailable");
                            }
                            Ok(())
                        };
                        revalidate()?;
                        let fresh = lease.insert(acquire(true, &mut content.acp_timeout).await?);
                        revalidate()?;
                        let mut opened = open(fresh, None).await?;
                        revalidate()?;
                        content.acp_restore_timeout = None;
                        opened.resume_diagnostic = Some(if fallback_prompt.is_some() || has_initial_context {
                            "runtime_protocol_timeout"
                        } else {
                            "runtime_acp_continuity_unavailable"
                        });
                        opened
                    } else { first? };
                    let driver = lease.as_mut().ok_or("runtime_invalid_transition")?.driver();
                    check_open_authority(cancel, still_admitted)?;
                    content.resume_diagnostic = opened.resume_diagnostic;
                    if opened.resume_diagnostic.is_some()
                        && let Some(bridged) = fallback_prompt
                    {
                        prompt = bridged;
                    }
                    frozen.model = opened.model;
                    if opened.effort.is_some() {
                        frozen.effort = opened.effort;
                    }
                    direct_recovery::record_intake(
                        &store,
                        opts,
                        &turn_id,
                        &prepared_input.intake_digest,
                        None,
                        &frozen,
                    )
                    .map_err(|error| error.code)?;
                    if !still_admitted() || cancel.is_cancelled() {
                        return Err("CANCELLED");
                    }
                    let host = direct.insert(runtime.begin_direct_turn_with_providers(
                        peer_runtime::conversation_host::DirectTurnOptions {
                            workspace_id: opts.workspace_id, workspace: &workspace, conversation_id: opts.conversation_id,
                            turn_id: &turn_id, host_epoch: &epoch, holds_lease: &still_admitted, allowlist: &allowlist,
                        },
                        port.as_mut(), None, &approval_cancel, providers,
                    ).await.map_err(|error| error.0)?);
                    external_launch::admit_external_direct_turn(host, global_bot, remote_turn);

                    let (turn_budget, idle_budget) = self.acp_turn_budgets(prepared_input.is_wake);
                    let mut turn_deadline = tokio::time::Instant::now() + turn_budget;
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return Err("CANCELLED"),
                        _ = authority.revoked(&still_admitted) => return Err("runtime_authority_changed"),
                        dispatch = driver.start(frozen.clone(), transcript, &prompt, &prepared_attachments.images) => dispatch?,
                        _ = tokio::time::sleep_until(turn_deadline) => return Err("runtime_turn_timeout"),
                    }
                    dispatched = true;
                    self.begin_external_trace(opts.workspace_id, &mut content); last_observation=Some(std::time::Instant::now());
                    let mut idle_deadline = tokio::time::Instant::now() + idle_budget;
                    loop {
                        if tokio::time::Instant::now() >= turn_deadline {
                            return Err("runtime_turn_timeout");
                        }
                        let wait_deadline = turn_deadline.min(idle_deadline);
                        let event = tokio::select! {
                            biased;
                            _ = cancel.cancelled() => return Err("CANCELLED"),
                            _ = authority.revoked(&still_admitted) => return Err("runtime_authority_changed"),
                            event = peer_runtime::harness::drive_managed_engine(host, driver.next()) => event?,
                            _ = tokio::time::sleep_until(wait_deadline) => return Err("runtime_turn_timeout"),
                        };
                        last_observation=Some(std::time::Instant::now()); if !content.gateway && driver.usage_fields().as_object().is_some_and(|m|!m.is_empty()) && content.reported_usage.as_ref()!=Some(driver.usage_fields()){
                            content.reported_usage=Some(driver.usage_fields().clone());
                            content.turn_amounts=driver.observed_usage();
                            self.update_activity(opts.workspace_id,|a|{a.reported_usage.clone_from(&content.reported_usage);a.usage.clone_from(&content.turn_amounts);});
                        }
                        match event {
                            AcpEvent::Completed { reason } => return match reason.as_str() {
                                "end_turn" => Ok(()),
                                "cancelled" if !content.permission_denied => Err("CANCELLED"),
                                "max_tokens" | "max_turn_requests" => Err("runtime_acp_turn_limit"),
                                _ => Err("runtime_acp_turn_failed"),
                            },
                            AcpEvent::Permission(request) => {
                                authority.revalidate(&still_admitted)?;
                                let approval_started = tokio::time::Instant::now();
                                self.project_external_approval(opts.workspace_id, &mut content, true);
                                let mut observe = |event| self.project_acp_event(opts.workspace_id, &mut content, &mut seen, event);
                                tokio::select! {
                                    biased;
                                    _ = authority.revoked(&still_admitted) => {
                                        approval_cancel.cancel();
                                        return Err("runtime_authority_changed");
                                    }
                                    review = bridge.review_observed(driver, host, request, permissions, &approval_cancel, &mut observe) => review?,
                                }
                                self.project_external_approval(opts.workspace_id, &mut content, false);
                                let now = tokio::time::Instant::now();
                                turn_deadline += now.saturating_duration_since(approval_started);
                                idle_deadline = now + idle_budget;
                            }
                            event => {
                                idle_deadline = tokio::time::Instant::now() + idle_budget;
                                self.project_acp_event(opts.workspace_id, &mut content, &mut seen, event);
                            }
                        }
                    }
                }.await;
                observation_age = last_observation.map(|t| t.elapsed().as_millis() as u64);
                interruption_code = turn.as_ref().err().copied();
                self.freeze_external_trace(opts.workspace_id, &mut content);
                if let Some(active) = lease.as_mut() {
                    content.acp_rpc_error_code = active.driver().prompt_rpc_error_code();
                    content.acp_timeout = active.driver().timeout();
                }
                peer_runtime::harness::revoke_managed_launch();
                let cancelled = cancel.is_cancelled() || matches!(turn, Err("CANCELLED"));
                let explicitly_stopped = matches!(turn, Err("CANCELLED" | "runtime_authority_changed"));
                let stopped = if explicitly_stopped || matches!(turn, Err("runtime_turn_timeout" | "runtime_approval_cancelled" | "runtime_approval_expired")) {
                    match lease.as_mut() {
                        Some(active) => active.driver().cancel().await,
                        None => Ok(()),
                    }
                } else {
                    Ok(())
                };
                let refusal=turn.is_ok() && dispatched && !cancelled && content.acp_denial.is_some()
                    && content.acp_timeout.is_none() && content.acp_restore_timeout.is_none()
                    && content.reply.is_empty() && content.streamed.is_empty() && lease.is_some();
                let closed = match lease {
                    Some(active) => active.finish(!refusal && (turn.is_ok() || explicitly_stopped && dispatched && stopped.is_ok())).await,
                    None => Ok(()),
                };
                stop_confirmed=Some(stopped.is_ok() && closed.is_ok());if let Some(host) = direct {
                    let host_res = host.finish().await;
                    if !cancelled {
                        host_res.map_err(|error| ProjectError::code(error.0))?;
                    }
                }
                if cancelled {
                    return Err(ProjectError::code("CANCELLED"));
                }
                stopped.and(closed).and(turn).map_err(ProjectError::code)?;
                if refusal && let Some(t)=super::logical::current(opts.conversation_id)
                    && t.task.is_none() && !t.input_ref.is_empty() {
                    t.private(&json!({"kind":"execution_progress","turnId":t.turn,"id":format!("acp-closed:{}",t.turn),
                        "processStopped":true,"transportClosed":true,"denial":content.acp_denial}))?;
                }
                Ok(())
            }).await
        }.await;
        content.acp_setup_timing = Some((started_ms, started.elapsed().as_millis() as i64));

        let run = run.and_then(|()| {
            if cancel.is_cancelled() {
                return Err(ProjectError::code("CANCELLED"));
            }
            authority
                .revalidate(&still_admitted)
                .map_err(ProjectError::code)
        });
        if let Some(code) = interruption_code
            .or_else(|| run.as_ref().err().map(|err| err.code))
            .or_else(|| {
                (content.reply.trim().is_empty() && content.streamed.trim().is_empty())
                    .then_some("empty_model_response")
            })
        {
            content.record_interruption(
                opts.conversation_id,
                "acp",
                code,
                observation_age,
                stop_confirmed,
            );
        }
        let end =
            self.settle_external_turn(opts, &frozen, &prepared_input, &reply_id, &mut content, run);
        if end.is_ok() {
            activity_guard.disarm();
        }
        end
    }

    fn project_acp_event(
        &self,
        workspace: &str,
        content: &mut TurnContent,
        seen: &mut std::collections::HashSet<String>,
        event: AcpEvent,
    ) {
        match event {
            AcpEvent::Text(text) => self.project_external_text(workspace, content, &text),
            AcpEvent::Usage { used, size } => {
                content.engine_progress = true;
                content.context_usage = Some(json!({"used":used,"size":size}));
                self.update_activity(workspace, |a| {
                    a.runtime_context_usage = Some(super::ContextWindow {
                        used,
                        size: Some(size),
                    })
                });
            }
            AcpEvent::Thought(text) => self.project_external_thought(workspace, content, &text),
            AcpEvent::PermissionDenied { id, denial } => {
                content.engine_progress = true;
                content.permission_denied = true;
                if let Some(id) = id {
                    self.project_acp_tool(
                        workspace,
                        content,
                        seen,
                        &id,
                        &json!({"status":"denied"}),
                        Some(&denial),
                    );
                }
                content.acp_denial = Some(denial);
            }
            AcpEvent::Tool { id, update } => {
                self.project_acp_tool(workspace, content, seen, &id, &update, None);
            }
            _ => {}
        }
    }

    fn project_acp_tool(
        &self,
        workspace: &str,
        content: &mut TurnContent,
        seen: &mut std::collections::HashSet<String>,
        id: &str,
        update: &Value,
        denial: Option<&AcpPermissionDenial>,
    ) {
        content.engine_progress = true;
        let now_ms = content.model_trace.now_ms();
        if seen.len() >= MAX_ACP_TOOL_STEPS && !seen.contains(id) {
            // The detail view is bounded, but unlisted tools still block model timing.
            if update["status"]
                .as_str()
                .and_then(acp_tool_terminal)
                .is_some()
            {
                content.model_trace.tool_finished(id, now_ms);
            } else {
                content.model_trace.tool_started(id, now_ms);
            }
            self.update_activity(workspace, |activity| {
                activity.model_spans = content.model_trace.live_spans();
            });
            return;
        }
        let now = super::external_model_trace::wall_time_iso(now_ms);
        for activity in fold_acp_tool(content, seen, id, update, now_ms, denial) {
            match activity {
                AcpActivity::Start { name } => {
                    content.model_trace.tool_started(id, now_ms);
                    self.record_activity_tool_start(
                        workspace,
                        id,
                        &name,
                        None,
                        &now,
                        if denial.is_some() {
                            json!({"text":"","truncated":false,"redacted":true})
                        } else {
                            PreviewBudget::default()
                                .project(&ToolPreview::new(&acp_tool_input(update)), INPUT_LIMIT)
                        },
                        None,
                        Some(content.model_trace.live_spans()),
                    );
                }
                AcpActivity::Finish {
                    success,
                    name,
                    input,
                    result,
                    start,
                    end,
                    duration,
                } => {
                    content.model_trace.tool_finished(id, end);
                    let result =
                        PreviewBudget::default().project(&ToolPreview::new(&result), RESULT_LIMIT);
                    self.record_activity_tool_finish(
                        workspace,
                        id,
                        success,
                        &now,
                        result,
                        None,
                        Some((start, end, duration)),
                        Some(content.model_trace.live_spans()),
                        Some((&name, json!({"text": input.to_string(), "truncated": false, "redacted": input.to_string().contains("[redacted]")}))),
                    );
                }
            }
        }
    }
}

fn acp_name_fallback(name: &str) -> bool {
    name.is_empty() || name == "acp.tool" || name.starts_with("acp.")
}

fn acp_trace_verb(name: &str) -> String {
    match name {
        "run_command" | "exec_command" | "shell" | "bash" => "bash".into(),
        "read_file" | "read_files" => "read".into(),
        "search" | "search_files" | "search_text" => "grep".into(),
        "edit_file" | "write_file" => "edit".into(),
        other => other.to_owned(),
    }
}

enum AcpActivity {
    Start {
        name: String,
    },
    Finish {
        success: bool,
        name: String,
        input: Value,
        result: Value,
        start: i64,
        end: i64,
        duration: u64,
    },
}

const MAX_ACP_TOOL_STEPS: usize = 100;

fn fold_acp_tool(
    content: &mut TurnContent,
    seen: &mut std::collections::HashSet<String>,
    id: &str,
    update: &Value,
    now_ms: i64,
    denial: Option<&AcpPermissionDenial>,
) -> Vec<AcpActivity> {
    if !seen.contains(id) && seen.len() >= MAX_ACP_TOOL_STEPS {
        return Vec::new();
    }
    let first = seen.insert(id.to_owned());
    if first {
        content.visible_count += 1;
    }
    if content.steps.iter().any(|step| step["toolCallId"] == id) {
        return vec![];
    }
    let name = acp_tool_name(update);
    let input = acp_tool_input(update);
    let slot = content
        .tools
        .entry(id.to_owned())
        .or_insert_with(|| AcpToolRecord {
            name: name.clone(),
            input: input.clone(),
            started_ms: now_ms,
            error: None,
        });
    if acp_name_fallback(&slot.name) && !acp_name_fallback(&name) {
        slot.name = name;
    }
    if input.as_object().is_some_and(|fields| !fields.is_empty()) {
        slot.input = input;
    }
    if let Some(error) = acp_tool_error(update) {
        slot.error = Some(error);
    }
    let mut activity = Vec::new();
    if first {
        activity.push(AcpActivity::Start {
            name: denial
                .map(|facts| {
                    facts
                        .denied_tool_name
                        .as_deref()
                        .unwrap_or(facts.denied_tool)
                })
                .unwrap_or(&slot.name)
                .to_owned(),
        });
    }
    let Some(success) = update["status"].as_str().and_then(acp_tool_terminal) else {
        return activity;
    };
    let started_ms = slot.started_ms;
    let name = slot.name.clone();
    let input = slot.input.clone();
    let success = success && slot.error.is_none();
    let error = slot.error.clone();
    let ended_ms = now_ms.max(started_ms);
    let duration = ended_ms.saturating_sub(started_ms).max(0) as u64;
    let denied = !success
        && (error.as_deref().is_some_and(acp_permission_denied_text)
            || update["status"] == "denied");
    if denied {
        content.permission_denied = true;
    }
    let effect = if success {
        "success"
    } else if denied {
        "denied"
    } else {
        "failed"
    };
    let (name, input, error) = if let Some(facts) = denial {
        (
            facts
                .denied_tool_name
                .as_deref()
                .unwrap_or(facts.denied_tool)
                .to_owned(),
            json!({}),
            None,
        )
    } else if denied {
        let identifier = name.strip_prefix("peer_control/").unwrap_or(&name);
        let name = if identifier
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
        {
            name
        } else {
            "external_tool".to_owned()
        };
        (
            name,
            json!({}),
            Some("The tool was denied permission.".to_owned()),
        )
    } else {
        (name, input, error)
    };
    let trace = json!({
        "verb": if denial.is_some() { name.clone() } else { acp_trace_verb(&name) },
        "status": if success { "done" } else { "failed" },
        "commandPreview": input.get("command").or(input.get("cmd")),
        "targetSummary": match denial {
            Some(facts) => json!(facts.denied_target_summary),
            None => json!(input.get("path").or(input.get("file")).or(input.get("url"))),
        },
        "errorCode": denial.map(|facts| facts.denial_reason_code),
        "errorSummary": error,
    });
    let result = if let Some(facts) = denial {
        json!({"ok": false, "status": "denied", "denial": facts})
    } else if success {
        json!({"ok": true, "status": "success"})
    } else {
        json!({"ok": false, "status": if denied { "denied" } else { "failed" }, "error": error})
    };
    content.steps.push(json!({
        "toolCallId": id,
        "name": name,
        "input": input,
        "result": result.clone(),
        "startedAtMs": started_ms,
        "endedAtMs": ended_ms,
        "durationMs": duration,
        "effectStatus": effect,
        "trace": trace,
    }));
    activity.push(AcpActivity::Finish {
        success,
        name,
        input,
        result,
        start: started_ms,
        end: ended_ms,
        duration,
    });
    activity
}

#[cfg(test)]
mod tests {
    use super::super::codex::classify_acp_interruption;
    use super::*;

    #[test]
    fn replacement_authority_denies_revocation_and_cancellation() {
        let cancel = CancellationToken::new();
        assert_eq!(
            check_open_authority(&cancel, || false),
            Err("runtime_authority_changed")
        );
        cancel.cancel();
        assert_eq!(check_open_authority(&cancel, || true), Err("CANCELLED"));
    }

    fn tool_update(
        id: &str,
        title: &str,
        kind: &str,
        input: Value,
        status: Option<&str>,
        error: Option<&str>,
    ) -> Value {
        let mut update = json!({"toolCallId": id, "title": title, "kind": kind, "rawInput": input});
        if let Some(status) = status {
            update["status"] = json!(status);
        }
        if let Some(error) = error {
            update["rawOutput"] = json!({"error": error});
        }
        update
    }

    #[test]
    fn stream_frame_copy_budget_for_ten_bursts() {
        let home = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host.bind_workspace(ws.path(), Some("ACP Bot")).unwrap();
        let workspace = &entry.workspace_id;
        let runner = host.runner();
        runner.init_activity(ProjectAgentActivity {
            runtime_context_usage: None,
            reported_usage: None,
            usage: None,
            workspace_id: workspace.clone(),
            conversation_id: profile.agent_conversation_id.unwrap(),
            turn_id: "acp-trace".into(),
            work_id: None,
            revision: 1,
            started_at: now_iso(),
            prior_work_trace: None,
            finished_at: None,
            reply_to: Vec::new(),
            phase: "thinking".into(),
            reply_text: String::new(),
            segments: Vec::new(),
            model_spans: Vec::new(),
        });
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let bytes = Arc::new(AtomicUsize::new(0));
        let counted = bytes.clone();
        runner.set_activity_listener(Some(Arc::new(move |activity, _| {
            counted.fetch_add(activity.reply_text.len(), Ordering::Relaxed);
        })));
        let mut baseline = 0;
        let start = std::time::Instant::now();
        for _ in 0..10 {
            let mut content = TurnContent::default();
            runner.begin_external_trace(workspace, &mut content);
            for _ in 0..2000 {
                runner.project_external_text(workspace, &mut content, "0123456789abcdef");
                baseline += content.streamed.len();
            }
            runner.freeze_external_trace(workspace, &mut content);
            assert_eq!(
                runner.activity_for(workspace).unwrap().reply_text,
                content.streamed
            );
        }
        let actual = bytes.load(Ordering::Relaxed);
        eprintln!(
            "stream benchmark: eager={baseline} published={actual} elapsed={:?}",
            start.elapsed()
        );
        assert!(actual * 10 < baseline);
    }

    #[test]
    fn acp_activity_projects_spans_without_private_thought() {
        let home = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host.bind_workspace(ws.path(), Some("ACP Bot")).unwrap();
        let workspace = &entry.workspace_id;
        let runner = host.runner();
        runner.init_activity(ProjectAgentActivity {
            runtime_context_usage: None,
            reported_usage: None,
            usage: None,
            workspace_id: workspace.clone(),
            conversation_id: profile.agent_conversation_id.unwrap(),
            turn_id: "acp-trace".into(),
            work_id: None,
            revision: 1,
            started_at: now_iso(),
            prior_work_trace: None,
            finished_at: None,
            reply_to: Vec::new(),
            phase: "thinking".into(),
            reply_text: String::new(),
            segments: Vec::new(),
            model_spans: Vec::new(),
        });
        let mut content = TurnContent::default();
        let mut seen = std::collections::HashSet::new();
        runner.begin_external_trace(workspace, &mut content);
        let dispatched = runner.activity_for(workspace).unwrap();
        assert!(dispatched.model_spans[0].in_progress);

        runner.project_acp_event(
            workspace,
            &mut content,
            &mut seen,
            AcpEvent::Thought("PRIVATE_ACP_THOUGHT".into()),
        );
        runner.project_acp_event(
            workspace,
            &mut content,
            &mut seen,
            AcpEvent::Text("Public progress".into()),
        );
        runner.project_acp_event(
            workspace,
            &mut content,
            &mut seen,
            AcpEvent::Tool {
                id: "read".into(),
                update: json!({"title":"read_file","kind":"read","status":"in_progress"}),
            },
        );
        let running_tool = runner.activity_for(workspace).unwrap();
        let closed = &running_tool.model_spans[0];
        assert_eq!(closed.id, dispatched.model_spans[0].id);
        assert_eq!(
            closed.ended_at_ms,
            running_tool.segments[0]["startedAtMs"].as_i64()
        );
        assert!(
            !json!(running_tool)
                .to_string()
                .contains("PRIVATE_ACP_THOUGHT")
        );

        runner.project_external_approval(workspace, &mut content, true);
        runner.project_acp_event(
            workspace,
            &mut content,
            &mut seen,
            AcpEvent::Tool {
                id: "read".into(),
                update: json!({"status":"completed"}),
            },
        );
        assert_eq!(runner.activity_for(workspace).unwrap().model_spans.len(), 1);
        runner.project_external_approval(workspace, &mut content, false);
        let resumed = runner.activity_for(workspace).unwrap();
        assert!(resumed.model_spans[1].in_progress);
        runner.project_acp_event(
            workspace,
            &mut content,
            &mut seen,
            AcpEvent::Text("Finished".into()),
        );
        runner.freeze_external_trace(workspace, &mut content);
        let finished = runner.activity_for(workspace).unwrap();
        assert_eq!(finished.model_spans, content.model_trace.settled_spans());
        assert_eq!(finished.model_spans[1].id, resumed.model_spans[1].id);
        assert!(!finished.model_spans[1].in_progress);
    }

    #[test]
    fn completed_mcp_error_is_a_failed_step() {
        let mut content = TurnContent::default();
        let mut seen = std::collections::HashSet::new();
        fold_acp_tool(
            &mut content,
            &mut seen,
            "mcp",
            &json!({"title":"matter_dispatch","status":"completed","rawOutput":{"isError":true,"content":[{"type":"text","text":"Correct done_means"}],"structuredContent":{"ok":false,"error":"INVALID_INPUT"}}}),
            1100,
            None,
        );
        assert_eq!(content.steps[0]["effectStatus"], "failed");
        assert_eq!(
            content.steps[0]["trace"]["errorSummary"],
            "Correct done_means"
        );
    }

    #[test]
    fn acp_tool_updates_keep_identity_input_error_and_timing() {
        let mut content = TurnContent::default();
        let mut seen = std::collections::HashSet::new();
        content.engine_progress = true;
        for (index, id) in ["read-1", "read-2", "read-3", "read-4"]
            .into_iter()
            .enumerate()
        {
            let start = 1_100 + index as i64 * 100;
            fold_acp_tool(
                &mut content,
                &mut seen,
                id,
                &tool_update(
                    id,
                    "read_file",
                    "read",
                    json!({"path": format!("file-{index}.txt")}),
                    None,
                    None,
                ),
                start,
                None,
            );
            fold_acp_tool(
                &mut content,
                &mut seen,
                id,
                &tool_update(id, "", "read", json!({}), Some("completed"), None),
                start + 40,
                None,
            );
        }
        fold_acp_tool(
            &mut content,
            &mut seen,
            "mem-1",
            &tool_update(
                "mem-1",
                "peer_control/memory_read",
                "other",
                json!({"serverName": "peer_control", "toolName": "memory_read"}),
                None,
                None,
            ),
            1_600,
            None,
        );
        fold_acp_tool(
            &mut content,
            &mut seen,
            "mem-1",
            &tool_update(
                "mem-1",
                "",
                "other",
                json!({}),
                Some("failed"),
                Some("user denied permission for mcp(peer_control/memory_read)"),
            ),
            1_680,
            None,
        );
        assert_eq!(content.steps.len(), 5);
        assert!(
            content
                .steps
                .iter()
                .take(4)
                .all(|step| step["name"] == "read_file"
                    && step["effectStatus"] == "success"
                    && step["result"]["status"] == "success")
        );
        assert_eq!(content.steps[0]["input"]["path"], "file-0.txt");
        assert_eq!(content.steps[0]["startedAtMs"], 1_100);
        assert_eq!(content.steps[0]["durationMs"], 40);
        assert_eq!(content.steps[4]["name"], "peer_control/memory_read");
        assert_eq!(content.steps[4]["effectStatus"], "denied");
        assert!(
            content.steps[4]["result"]["error"]
                .as_str()
                .unwrap()
                .contains("denied permission")
        );
        assert!(content.permission_denied);
        assert!(content.steps.iter().all(|step| step["name"] != "acp.tool"));
        let failure =
            classify_acp_interruption(ProjectError::code("empty_model_response"), &content, true);
        assert_eq!(failure.code, "acp_permission_interrupted");
        assert!(!failure.detail.contains("暂时不可用"));
        assert!(!failure.detail.contains("empty_model_response"));
        content.permission_denied = false;
        let empty =
            classify_acp_interruption(ProjectError::code("empty_model_response"), &content, true);
        assert_eq!(empty.code, "acp_empty_reply");
        assert!(empty.detail.contains("未返回正文"));
        assert!(!empty.detail.contains("暂时不可用"));
        let down = classify_acp_interruption(
            ProjectError::code("runtime_acp_auth_required"),
            &content,
            true,
        );
        assert_eq!(down.code, "runtime_acp_auth_required");
        assert_eq!(down.detail, down.code);
    }

    #[test]
    fn acp_bridge_denial_replaces_raw_result_and_input_with_safe_facts() {
        let mut content = TurnContent::default();
        let mut seen = std::collections::HashSet::new();
        let id = "write-doc";
        let start = fold_acp_tool(
            &mut content,
            &mut seen,
            id,
            &tool_update(
                id,
                "Writing /tmp/private.md",
                "edit",
                json!({"path":"/tmp/private.md"}),
                None,
                None,
            ),
            100,
            None,
        );
        assert!(
            matches!(start.as_slice(), [AcpActivity::Start { name }] if name == "Writing /tmp/private.md")
        );
        let denial = AcpPermissionDenial {
            denial_reason_code: "protected_payload_denied",
            denied_tool: "file_edit",
            denied_tool_name: Some("write_file".into()),
            denied_target_category: Some(
                peer_runtime::harness::AcpDeniedTargetCategory::CredentialPayload,
            ),
            denied_target_summary: Some("docs/architecture.md".into()),
        };
        fold_acp_tool(
            &mut content,
            &mut seen,
            id,
            &json!({"status":"denied","error":"original error","rawInput":{"path":"/tmp/private.md"}}),
            122,
            Some(&denial),
        );
        let step = &content.steps[0];
        assert_eq!(step["name"], "write_file");
        assert_eq!(step["durationMs"], 22);
        assert_eq!(step["input"], json!({}));
        assert_eq!(step["trace"]["errorCode"], "protected_payload_denied");
        assert_eq!(step["trace"]["targetSummary"], "docs/architecture.md");
        assert_eq!(
            step["result"]["denial"],
            serde_json::to_value(&denial).unwrap()
        );
        assert!(!step.to_string().contains("/tmp/private.md"));
        assert!(!step.to_string().contains("original error"));
    }

    #[test]
    fn successful_read_file_content_with_denied_text_never_triggers_permission_denied() {
        let mut content = TurnContent::default();
        let mut seen = std::collections::HashSet::new();
        // In-progress update with normal content mentioning "user denied permission"
        fold_acp_tool(
            &mut content,
            &mut seen,
            "read-src",
            &json!({
                "toolCallId": "read-src",
                "title": "read_file",
                "kind": "read",
                "status": "in_progress",
                "rawInput": {"path": "crates/peer-runtime/src/harness/acp_approval.rs"},
                "content": [{"type": "text", "text": "const MSG = \"user denied permission / 未获权限\";"}],
            }),
            2_000,
            None,
        );
        assert!(!content.permission_denied);

        // Completed update carrying source text with "user denied permission" and rawOutput.message
        fold_acp_tool(
            &mut content,
            &mut seen,
            "read-src",
            &json!({
                "toolCallId": "read-src",
                "title": "read_file",
                "kind": "read",
                "status": "completed",
                "rawOutput": {"message": "user denied permission"},
                "content": [{"type": "text", "text": "if error.contains(\"user denied permission\") { ... }"}],
            }),
            2_050,
            None,
        );
        assert_eq!(content.steps.len(), 1);
        let step = &content.steps[0];
        assert_eq!(step["effectStatus"], "success");
        assert_eq!(step["result"]["status"], "success");
        assert!(step["trace"]["errorSummary"].is_null());
        assert!(!content.permission_denied);

        // Contrast: a failed update carrying content text with "user denied permission" still marks denied.
        fold_acp_tool(
            &mut content,
            &mut seen,
            "mcp-denied",
            &json!({
                "toolCallId": "mcp-denied",
                "title": "peer_control/memory_write",
                "kind": "mcp",
                "status": "failed",
                "content": [{"type": "text", "text": "user denied permission for mcp tool"}],
            }),
            2_100,
            None,
        );
        assert_eq!(content.steps.len(), 2);
        let failed = &content.steps[1];
        assert_eq!(failed["effectStatus"], "denied");
        assert_eq!(
            failed["trace"]["errorSummary"],
            "The tool was denied permission."
        );
        assert_eq!(failed["input"], json!({}));
        assert!(content.permission_denied);
    }

    #[test]
    fn acp_turn_timeout_code_is_preserved_after_engine_progress() {
        let content = TurnContent {
            engine_progress: true,
            streamed: "Partial review output".into(),
            ..TurnContent::default()
        };
        let preserved =
            classify_acp_interruption(ProjectError::code("runtime_turn_timeout"), &content, false);
        assert_eq!(preserved.code, "runtime_turn_timeout");
        let preserved_empty =
            classify_acp_interruption(ProjectError::code("runtime_turn_timeout"), &content, true);
        assert_eq!(preserved_empty.code, "runtime_turn_timeout");
    }

    #[cfg(unix)]
    fn install_acp_fixture(home: &Path, name: &str, script: &str) -> String {
        use peer_protocol::runtime_manifest::RuntimeInstanceUpsertInput;
        use peer_runtime::manifest::{ManifestCatalog, RuntimeInstanceStore, preset};
        use std::{fs, os::unix::fs::PermissionsExt};

        let binary = home.join(name);
        fs::write(
            &binary,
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
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        let store = RuntimeInstanceStore::new(home);
        let mut settings = preset(ManifestCatalog::get("opencode").unwrap()).settings;
        settings.binary_path = Some(binary.to_str().unwrap().into());
        let instance_id = settings.instance_id.clone();
        store
            .upsert(RuntimeInstanceUpsertInput {
                expected_revision: Some(store.list().unwrap().revision),
                instance: settings,
            })
            .unwrap();
        instance_id
    }

    // The live scoped timeout and next-Matter scheduling regression runs
    // in peer-core-rpc's acp_hung_candidate_review test.
    #[cfg(unix)]
    #[tokio::test]
    async fn acp_wall_clock_timeout_stops_continuously_streaming_hung_turn() {
        run_wire_case("timeout", "PROTOCOL_TIMEOUT").await;
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn acp_wire_interruption_and_silence() {
        for (mode, cause) in [
            ("bad", "INVALID_FRAME"),
            ("exit", "PROCESS_EXITED"),
            ("eof", "STREAM_DISCONNECTED"),
            ("quiet", ""),
            ("window", ""),
            ("neon", ""),
        ] {
            run_wire_case(mode, cause).await;
        }
    }
    #[cfg(unix)]
    async fn run_wire_case(mode: &str, cause: &str) {
        use peer_protocol::runtime_harness::{RuntimeBinding, RuntimeKind};
        use std::time::Duration;

        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let script = r#"#!/usr/bin/env python3
import json, sys, time

if "--version" in sys.argv:
    print("fixture v2.4.5")
    sys.exit(0)

session = "session-stream-hang"

def emit(**fields):
    print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)

def reply(id_, **result):
    emit(id=id_, result=result)

def update(variant, **fields):
    emit(method="session/update", params={
        "sessionId": session, "update": {"sessionUpdate": variant, **fields}
    })

for raw in sys.stdin:
    frame = json.loads(raw)
    method, id_ = frame.get("method"), frame.get("id")
    if method == "initialize":
        reply(id_, protocolVersion=1, agentCapabilities={"loadSession": True,"mcpCapabilities":{"http":True}},
              agentInfo={"name": "fixture", "version": "2.4.5"})
    elif method in ("session/new", "session/load"):
        discover_control(frame["params"]["mcpServers"])
        reply(id_, sessionId=session, models={"currentModelId": "fixture-model",
              "availableModels": [{"modelId": "fixture-model", "name": "Fixture"}]})
    elif method == "session/prompt":
        mode="FIXTURE_MODE"
        if mode=="bad": print("SECRET /private",flush=True);time.sleep(2)
        if mode=="exit":sys.exit(8)
        if mode=="eof":
            import os
            os.close(1);time.sleep(2)
        if mode in ("quiet","window","neon"):
            update("usage_update",used=200,size=500)
            if mode=="quiet":time.sleep(36)
            update("agent_message_chunk", content={"type":"text","text":"ready"})
            reply(id_,stopReason="end_turn",**({"usage":{"inputTokens":40,"outputTokens":6,"cachedReadTokens":60}} if mode=="quiet" else {"usage":{"inputTokens":600000,"outputTokens":72300,"cachedReadTokens":7500000,"cacheWriteTokens":0}} if mode=="neon" else {}))
            continue
        for i in range(200):
            update("agent_message_chunk", content={"type": "text", "text": f"chunk-{i} "})
            time.sleep(0.03)
    elif id_ is not None:
        reply(id_)
"#;
        let instance_id = install_acp_fixture(
            home.path(),
            "acp-wall-timeout-fixture",
            &script.replace("FIXTURE_MODE", mode).replace(
                "fixture-model",
                if mode == "neon" {
                    "gemini-4-neon-high"
                } else {
                    "fixture-model"
                },
            ),
        );
        let mut host = crate::NativeProjectHost::new(home.path(), "0.1.0-test", Some(1)).unwrap();
        host.short_input_lease = mode == "quiet";
        let (entry, _) = host
            .bind_workspace(workspace.path(), Some("ACP Wall Timeout"))
            .unwrap();
        let scope = &entry.workspace_id;
        host.profiles()
            .set_runtime_binding(
                scope,
                Some(RuntimeBinding {
                    kind: RuntimeKind::Acp,
                    instance_id: Some(instance_id),
                    acp_product_id: Some("opencode".into()),
                    model: Some(
                        if mode == "neon" {
                            "gemini-4-neon-high"
                        } else {
                            "fixture-model"
                        }
                        .into(),
                    ),
                    ..Default::default()
                }),
            )
            .unwrap();
        if mode == "timeout" {
            // Idle timeout is long (2s), wall-clock timeout is tight (220ms).
            host.runner().set_acp_turn_timeouts(
                Some(Duration::from_millis(220)),
                Some(Duration::from_secs(2)),
            );
        }
        host.ensure_lease(scope).unwrap();
        host.submit_user_input(scope, "wall-timeout-input", "Keep streaming", None)
            .unwrap();
        let cancel = CancellationToken::new();
        let report = super::super::external_failure_tests::with_reclaimer(
            &host,
            scope,
            host.tick_foreground_after_delivery(scope, (None, None), Value::Null, &cancel, None),
        )
        .await
        .unwrap();
        super::super::external_failure_tests::assert_external_end(
            home.path(),
            "wall-timeout-input",
            "acp_turn",
            cause,
        );
        if cause.is_empty() {
            let rows = host
                .directory()
                .read_interactions(scope, 100, None)
                .unwrap()
                .messages;
            let r = rows.iter().find(|r| r["kind"] == "agent_reply").unwrap();
            assert_eq!(r["meta"]["runtimeContextUsage"]["used"], 200);
            if mode == "quiet" {
                assert_eq!(r["meta"]["usage"]["cacheReadTokens"], 60)
            } else if mode == "neon" {
                let usage = &r["meta"]["usage"];
                assert_eq!(usage["estimatedCost"], "4.0095", "{usage}");
                assert_eq!(usage["costSource"], "subscription_equivalent");
                assert_eq!(usage["currency"], "USD");
                let reopened =
                    crate::NativeProjectHost::new(home.path(), "0.1.0-test", Some(1)).unwrap();
                let page = reopened
                    .directory()
                    .read_interactions(scope, 100, None)
                    .unwrap();
                assert_eq!(
                    page.messages
                        .iter()
                        .find(|r| r["kind"] == "agent_reply")
                        .unwrap()["meta"]["usage"],
                    *usage
                );
            } else {
                assert_eq!(
                    r["meta"]["usage"],
                    json!({"costUnavailableReason":"missing_token_breakdown"})
                );
            }
        }
        if mode != "timeout" {
            return;
        }
        assert_eq!(
            report.last_turn.unwrap().end,
            TurnEndKind::Failed {
                code: "runtime_turn_timeout".into()
            }
        );
        assert!(
            peer_runtime::harness::RuntimePool::global()
                .status(home.path())
                .slots
                .is_empty()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn acp_idle_timeout_does_not_kill_turn_waiting_for_permission_approval() {
        use peer_protocol::runtime_harness::{RuntimeBinding, RuntimeKind};
        use peer_runtime::session_host::LocalPermissionDecision;
        use std::{future::Future, pin::Pin, time::Duration};

        struct DelayedApprovePermission(Duration);
        impl PermissionInput for DelayedApprovePermission {
            fn decide<'a>(
                &'a mut self,
                _prompt: Value,
                _cancel: &'a CancellationToken,
            ) -> Pin<Box<dyn Future<Output = LocalPermissionDecision> + 'a>> {
                let delay = self.0;
                Box::pin(async move {
                    tokio::time::sleep(delay).await;
                    LocalPermissionDecision::Approve
                })
            }
        }

        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let target_file = workspace.path().join("notes.txt");
        let script = format!(
            r#"#!/usr/bin/env python3
import json, sys

if "--version" in sys.argv:
    print("fixture v2.4.5")
    sys.exit(0)

target = {target_file:?}
session = "session-perm-wait"
prompt_id = None

def emit(**fields):
    print(json.dumps({{"jsonrpc": "2.0", **fields}}), flush=True)

def reply(id_, **result):
    emit(id=id_, result=result)

def update(variant, **fields):
    emit(method="session/update", params={{
        "sessionId": session, "update": {{"sessionUpdate": variant, **fields}}
    }})

for raw in sys.stdin:
    frame = json.loads(raw)
    method, id_ = frame.get("method"), frame.get("id")
    if method == "initialize":
        reply(id_, protocolVersion=1, agentCapabilities={{"loadSession": True,"mcpCapabilities":{{"http":True}}}},
              agentInfo={{"name": "fixture", "version": "2.4.5"}})
    elif method in ("session/new", "session/load"):
        discover_control(frame["params"]["mcpServers"])
        reply(id_, sessionId=session, models={{"currentModelId": "fixture-model",
              "availableModels": [{{"modelId": "fixture-model", "name": "Fixture"}}]}})
    elif method == "session/prompt":
        prompt_id = id_
        call = {{"toolCallId": "edit-1", "kind": "edit", "title": "Edit notes.txt",
                "locations": [{{"path": target}}],
                "rawInput": {{"toolName": "edit_file", "path": target}},
                "status": "pending"}}
        update("tool_call", **call)
        emit(id="perm-1", method="session/request_permission", params={{
            "sessionId": session, "toolCall": call, "options": [
                {{"optionId": "accept", "name": "Accept", "kind": "allow_once"}},
                {{"optionId": "deny", "name": "Deny", "kind": "reject_once"}},
            ]
        }})
    elif id_ == "perm-1":
        update("tool_call_update", toolCallId="edit-1", status="completed")
        update("agent_message_chunk", content={{"type": "text", "text": "Approved edit finished."}})
        reply(prompt_id, stopReason="end_turn")
    elif id_ is not None:
        reply(id_)
"#
        );
        let instance_id = install_acp_fixture(home.path(), "acp-perm-wait-fixture", &script);
        let host = crate::NativeProjectHost::new(home.path(), "0.1.0-test", Some(1)).unwrap();
        let (entry, _) = host
            .bind_workspace(workspace.path(), Some("ACP Perm Wait"))
            .unwrap();
        let scope = &entry.workspace_id;
        host.profiles()
            .set_runtime_binding(
                scope,
                Some(RuntimeBinding {
                    kind: RuntimeKind::Acp,
                    instance_id: Some(instance_id),
                    acp_product_id: Some("opencode".into()),
                    model: Some("fixture-model".into()),
                    ..Default::default()
                }),
            )
            .unwrap();
        // Approval waits 700ms, longer than both the 250ms idle timeout and the 550ms turn budget if unpaused.
        host.runner().set_direct_permission_factory(Arc::new(|_| {
            Box::new(DelayedApprovePermission(Duration::from_millis(700)))
        }));
        host.runner().set_acp_turn_timeouts(
            Some(Duration::from_millis(550)),
            Some(Duration::from_millis(250)),
        );
        host.ensure_lease(scope).unwrap();
        host.submit_user_input(scope, "perm-wait-input", "Edit notes.txt", None)
            .unwrap();
        let cancel = CancellationToken::new();
        let report = host
            .tick_foreground_after_delivery(scope, (None, None), Value::Null, &cancel, None)
            .await
            .unwrap();
        let outcome = report.last_turn.unwrap();
        assert!(
            matches!(outcome.end, TurnEndKind::ReplyCommitted { .. }),
            "permission wait must not trigger runtime_turn_timeout: {:?}",
            outcome.end
        );
    }
}
