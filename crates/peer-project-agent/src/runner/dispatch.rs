//! Common admission, recovery, host projection and dispatch for external sessions.
use super::driver_kernel::DriverTurnKernel;
use super::external_model_trace::OutputVisibility;
use super::{
    acp::check_open_authority,
    claude::{classify_claude_failure, claude_resume_recoverable},
    codex::codex_failure,
    external_settlement::*,
    *,
};
use peer_protocol::runtime_harness::{RuntimeFrozenIdentity, RuntimeKind};
use peer_runtime::conversation_host::DirectTurnToolExecutor;
use peer_runtime::harness::turn::*;
use peer_runtime::harness::{
    AcpApprovalBridge, AcpEvent, AcpLease, ClaudeApprovalBridge, ClaudeObservation,
    ClaudeStreamJsonDriver, CodexApprovalBridge, CodexLease, CodexObservation, CodexOperation,
    HarnessRole, HarnessRuntime, HarnessTranscript, RuntimePermissionTranslator,
    admit_claude_instance,
};
use std::time::Duration;

// Borrow the admitted host only until the turn closes. A driver never sees the
// permission input, nor can it elect to renew an expired generation.
async fn begin_host<'a>(
    runtime: &NativeConversationRuntime,
    options: DirectTurnOptions<'a>,
    port: &'a mut dyn PermissionInput,
    cancel: &CancellationToken,
    providers: Vec<Box<dyn CapabilityProvider>>,
    global: bool,
    remote: bool,
) -> Result<DirectTurnToolExecutor<'a>, &'static str> {
    if cancel.is_cancelled() || !(options.holds_lease)() {
        return Err("CANCELLED");
    }
    let mut host = runtime
        .begin_direct_turn_with_providers(options, port, None, cancel, providers)
        .await
        .map_err(|e| e.0)?;
    external_launch::admit_external_direct_turn(&mut host, global, remote);
    Ok(host)
}

// The approval clock is paused only where the protocol permits it.
pub(super) struct TurnWatch<'a> {
    guard: peer_runtime::harness::AuthorityGuard,
    cancel: &'a CancellationToken,
    pub(super) admitted: &'a (dyn Fn() -> bool + Sync),
    pub(super) deadline: Option<tokio::time::Instant>,
}
impl<'a> TurnWatch<'a> {
    pub(super) fn new(
        guard: peer_runtime::harness::AuthorityGuard,
        cancel: &'a CancellationToken,
        admitted: &'a (dyn Fn() -> bool + Sync),
        deadline: Option<tokio::time::Instant>,
    ) -> Self {
        Self {
            cancel,
            admitted,
            deadline,
            guard,
        }
    }
    pub(super) async fn drive<T>(
        &mut self,
        operation: impl std::future::Future<Output = Result<T, &'static str>>,
        limit: Option<tokio::time::Instant>,
    ) -> Result<T, &'static str> {
        let timeout = async {
            match limit {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => Err("CANCELLED"),
            _ = self.guard.revoked(self.admitted) => Err("runtime_authority_changed"),
            _ = timeout => Err("runtime_turn_timeout"),
            result = operation => result,
        }
    }
}

impl ProjectAgentRunner {
    pub(super) async fn run_driver_turn(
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
        let turn_id = prepared_input.turn_id.clone();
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

        let kind = instance.kind();
        if kind != binding.kind {
            return Err(ProjectError::code("frozen_runtime_unavailable"));
        }
        let settings = &instance.instance.settings;
        let config_fingerprint =
            crate::runtime_binding::registered_account_fingerprint(instance, &workspace);
        let runtime_id = match (
            kind,
            settings.instance_id.as_str(),
            settings.binary_path.is_none() && settings.config_dir.is_none(),
        ) {
            (RuntimeKind::Codex, "codex-default", true) => "local:codex",
            (RuntimeKind::ClaudeCode, "claude-code-default", true) => "local:claude",
            _ => settings.instance_id.as_str(),
        };
        let same_instance = |id: &RuntimeFrozenIdentity| {
            id.run_runtime_kind == kind
                && id.runtime_instance_id == runtime_id
                && id.instance_config_fingerprint.as_deref().map_or(
                    kind == RuntimeKind::Codex && runtime_id == "local:codex",
                    |f| f == config_fingerprint,
                )
        };
        let reply_id = format!("{turn_id}-reply");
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
            run_runtime_kind: kind,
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
        let mut content = TurnContent {
            journal: logical.clone().filter(|t| !t.input_ref.is_empty()),
            ..Default::default()
        };
        let mut last_observation = None;
        let mut observation_age = None;
        let mut interruption_code = None;
        let mut stop_confirmed = None;
        let mut codex_interruption = None;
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
        let read_roots = self
            .lead_read_roots(
                opts,
                Some(&profile),
                admission.isolated,
                logical.as_ref(),
                policy.0,
            )
            .await;
        let has_task_reads = !read_roots.is_empty();
        let still_admitted = || {
            logical.as_ref().is_none_or(|t| t.check().is_ok())
                && self
                    .coordination
                    .holds_generation(opts.workspace_id, &epoch)
                && !self.coordination.takeover_requested(opts.workspace_id)
                && access.snapshot().is_ok_and(|current| current == policy)
                && (!has_task_reads
                    || BotProfileStore::new(&self.data_home)
                        .read(opts.workspace_id)
                        .is_some_and(|current| {
                            super::context_build::local_project_owner(&current, opts.workspace_id)
                                == profile.registration_id.as_deref()
                        }))
        };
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
            verified_read_roots: read_roots.clone(),
        }
        .launch_resources(&selection.instance, &frozen, cancel)
        .await;
        let run = async {
            let external_launch::ExternalLaunch { resources: launch, control, context_note } = launched?;
            frozen.control_fingerprint = control.as_ref().and_then(|c| c.fingerprint.clone());
            let gateway_model = launch.model().map(str::to_owned);
            content.gateway = gateway_model.is_some();
            let dispatch = async {
                if let Some(previous) = previous.as_ref()
                    && transcript().receipt(previous).map_err(ProjectError::code)?.is_some()
                {
                    let saved = store.read_committed_message(opts.conversation_id, &reply_id)?;
                    if let Some(text) = saved.history.messages.iter().find_map(|row| row["content"].as_str()) {
                        content.reply = text.to_owned();
                        return Ok(());
                    }
                    return Err(ProjectError::code("runtime_attempt_effect_unknown"));
                }
                let model_input = super::direct_quote::for_model(logical.as_ref(), &self.data_home, opts.workspace_id, input)?;
                let prepared_attachments = crate::attachments::validate_external_input_attachments(
                    kind,
                    &self.data_home,
                    opts.workspace_id,
                    model_input.attachments.as_deref(),
                    &model_input.attachment_refs,
                )?;
                if previous.as_ref().is_some_and(|identity| !same_instance(identity)) {
                    return Err(ProjectError::code("frozen_runtime_unavailable"));
                }
                let prepared = crate::runtime_binding::prepare_external_direct_turn(
                    &store,
                    &workspace,
                    opts.conversation_id,
                    &model_input,
                    &selection.instance.manifest().id,
                    |id| same_instance(id) && crate::runtime_binding::same_control(id, &frozen),
                    if kind == RuntimeKind::ClaudeCode {
                        crate::runtime_binding::ExternalResumeMode::CompletedUuidSession
                    } else {
                        crate::runtime_binding::ExternalResumeMode::DispatchSession
                    },
                )?;
                let has_initial_context = prepared.prompt != model_input.text;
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
                let runtime = NativeConversationRuntime::new(&self.data_home, access.clone())
                    .with_direct_read_roots(read_roots.clone())
                    .with_foreground_session(logical.as_ref().map(|t| t.session.clone()));
                let approval_cancel = cancel.child_token();
                let mut port =
                    self.direct_permission_factory.lock().ok().and_then(|slot| slot.clone()).map_or_else(
                        || Box::new(UnavailablePermission) as Box<dyn PermissionInput>,
                        |factory| factory(opts.workspace_id),
                    );
                if let Some(t) = logical.as_ref().filter(|t| !t.input_ref.is_empty()) {
                    port = Box::new(direct_recovery::ExternalPermissionPort { logical: t.clone(), port });
                }

                let record = |frozen: &RuntimeFrozenIdentity| {
                    direct_recovery::record_intake(
                        &store,
                        opts,
                        &turn_id,
                        &prepared_input.intake_digest,
                        None,
                        frozen,
                    )
                };
                let mut guard = peer_runtime::harness::AuthorityGuard::subscribe(
                    &self.data_home, opts.workspace_id, &still_admitted,
                ).map_err(ProjectError::code)?;
                let did_resume = resume.is_some();

                let (usage_tx, mut usage_rx) = tokio::sync::mpsc::channel(1);
                let transport = transcript().with_usage(usage_tx);
                let permissions = RuntimePermissionTranslator::from(policy.0).generic_acp();
                let (mut session, mut allowlist, provider): (
                    Session,
                    Vec<String>,
                    Box<dyn CapabilityProvider>,
                ) = match kind {
                    RuntimeKind::Peer => return Err(ProjectError::code("runtime_scope_mismatch")),
                    RuntimeKind::Codex => {
                        // Only a Worker has the frozen checkout claim required by ADR 154 D5.
                        // Keep the direct Ask sandbox read-only. Host command review still
                        // uses the live policy, never this sandbox ceiling.
                        let sandbox_ceiling = match policy.0 {
                            peer_protocol::LocalAccessLevel::AskBeforeLocal => {
                                peer_protocol::LocalAccessLevel::RestrictedLocal
                            }
                            level => level,
                        };
                        let mut lease = tokio::select! {
                            biased;
                            _ = cancel.cancelled() => return Err(ProjectError::code("CANCELLED")),
                            _ = guard.revoked(&still_admitted) => return Err(ProjectError::code("runtime_authority_changed")),
                            result = CodexLease::acquire(&self.data_home, &workspace, instance, binding, sandbox_ceiling) => result,
                        }.map_err(|denial| ProjectError::new(denial.code, json!(denial).to_string()))?;
                        let harness = lease.driver();
                        harness.set_verified_read_roots(read_roots.clone());
                        let bridge = CodexApprovalBridge::with_access(policy.0)
                            .with_managed_bot_sandbox(profile.managed);
                        bridge.set_verified_read_roots(read_roots.clone());
                        guard.revalidate(&still_admitted).map_err(ProjectError::code)?;
                        let opened = tokio::select! {
                            biased;
                            _ = cancel.cancelled() => return Err(ProjectError::code("CANCELLED")),
                            _ = guard.revoked(&still_admitted) => return Err(ProjectError::code("runtime_authority_changed")),
                            result = harness.drive(CodexOperation::Open { model: gateway_model.or_else(|| binding.model.clone()), resume }) => result,
                        }.map_err(ProjectError::code)?;
                        let CodexObservation::Thread { id, model, effort, replaced_thread } = opened else {
                            return Err(ProjectError::code("runtime_invalid_frame"));
                        };
                        if replaced_thread.is_some() {
                            content.resume_diagnostic = Some("runtime_codex_resume_fallback");
                        }
                        frozen.model = Some(model);
                        frozen.effort = binding.effort.clone().or(effort);

                        (
                            Session::Codex(lease, id, bridge.clone()),
                            CodexApprovalBridge::capabilities().into(),
                            Box::new(bridge.clone()),
                        )
                    }
                    RuntimeKind::ClaudeCode => {
                        let mut resume = resume.as_deref().and_then(|id| uuid::Uuid::parse_str(id).ok());
                        let requested_model = gateway_model.clone().or_else(|| frozen.model.clone());
                        let requested_effort = frozen.effort.clone();

                        let bridge = ClaudeApprovalBridge::default().with_managed_bot_sandbox(profile.managed);
                        let mut driver = loop {
                            let admitted = tokio::select! {
                                biased;
                                _ = cancel.cancelled() => return Err(ProjectError::code("CANCELLED")),
                                _ = guard.revoked(&still_admitted) => return Err(ProjectError::code("runtime_authority_changed")),
                                result = admit_claude_instance(&selection.instance, &selection.binding) => result
                                .map_err(|denial| ProjectError::new(denial.code, json!(denial).to_string()))?,
                            };
                            guard.revalidate(&still_admitted).map_err(ProjectError::code)?;
                            let connection = ClaudeStreamJsonDriver::connect_configured(
                                admitted.with_approval_bridge(&bridge),
                                &selection.instance,
                                &workspace,
                                &self.data_home,
                                policy.0.into(),
                                resume,
                                requested_model.as_deref(),
                                requested_effort.as_deref(),
                            );
                            let connected = tokio::select! {
                                biased;
                                _ = cancel.cancelled() => Err("CANCELLED"),
                                _ = guard.revoked(&still_admitted) => Err("runtime_authority_changed"),
                                result = connection => result,
                            };
                            match connected {
                                Ok(mut driver) => {
                                    if let Some(att_root) =
                                        peer_runtime::providers::canonical_attachment_files_root(
                                            &self.data_home,
                                            opts.workspace_id,
                                        )
                                    {
                                        driver.set_attachment_read_root(att_root);
                                    }
                                    break driver;
                                }
                                Err(code) => {
                                    let err = ProjectError::code(code);
                                    if content.resume_diagnostic.is_none()
                                        && resume.is_some()
                                        && claude_resume_recoverable(&err)
                                        && !cancel.is_cancelled()
                                        && still_admitted()
                                    {
                                        resume = None;
                                        content.resume_diagnostic = Some("runtime_claude_resume_fallback");
                                        continue;
                                    }
                                    return Err(err);
                                }
                            };
                        };
                        driver.set_verified_read_roots(read_roots.clone());
                        (
                            Session::Claude(Box::new(driver), bridge.clone()),
                            ClaudeApprovalBridge::capabilities().into(),
                            Box::new(bridge.clone()),
                        )
                    }
                    RuntimeKind::Acp => {
                        let acquire = async |guard: &mut peer_runtime::harness::AuthorityGuard, fresh, timeout: &mut Option<peer_runtime::harness::AcpTimeout>| {
                            tokio::select! {
                                biased;
                                _ = cancel.cancelled() => Err("CANCELLED"),
                                _ = guard.revoked(&still_admitted) => Err("runtime_authority_changed"),
                                result = AcpLease::acquire_observed(&self.data_home, &workspace, &selection.instance, &selection.binding, fresh, timeout) => result,
                            }
                        };
                        let mut lease =
                            Some(acquire(&mut guard, false, &mut content.acp_timeout).await.map_err(ProjectError::code)?);
                        if control.is_some()
                            && !lease
                                .as_mut()
                                .is_some_and(|l| l.driver().has_managed_control())
                        {
                            return Err(ProjectError::new(
                                "runtime_control_http_unavailable",
                                "此引擎未提供受控工具连接，尚未发送消息。请检查引擎的 HTTP MCP 支持。",
                            ));
                        }
                        let validate = |lease: &mut AcpLease| {
                            check_open_authority(cancel, still_admitted)?;
                            let supports_images = lease.driver().supports_image_prompt();
                            peer_runtime::harness::record_image_input_support(
                                &selection.instance,
                                Some(supports_images),
                            );
                            if !prepared_attachments.images.is_empty() && !supports_images {
                                return Err("CONVERSATION_RUNTIME_IMAGE_UNSUPPORTED");
                            }
                            Ok(())
                        };
                        let setup = async {
                            let open = async |guard: &mut peer_runtime::harness::AuthorityGuard, lease: &mut AcpLease, session: Option<&str>| {
                                validate(lease)?;
                                guard.revalidate(&still_admitted)?;
                                tokio::select! {
                                    biased;
                                    _ = cancel.cancelled() => Err("CANCELLED"),
                                    _ = guard.revoked(&still_admitted) => Err("runtime_authority_changed"),
                                    opened = lease.driver().open(session, gateway_model.as_deref().or(frozen.model.as_deref()), frozen.effort.as_deref()) => opened,
                                }
                            };
                            let active = lease.as_mut().ok_or("runtime_invalid_transition")?;
                            let first = open(&mut guard, active, resume.as_deref()).await;
                            // Only a cold restore before intake is replay-safe. A late reply
                            // must never share the stream used for the replacement session.
                            let opened = if matches!(first, Err("runtime_protocol_timeout"))
                                && intake_empty
                                && resume.is_some()
                                && let Some(timeout) =
                                    active.driver().timeout().filter(|t| t.is_resume_response())
                            {
                                content.acp_restore_timeout = Some(timeout);
                                lease.take().ok_or("runtime_invalid_transition")?.finish(false).await?;
                                let revalidate = || {
                                    check_open_authority(cancel, still_admitted)?;
                                    if let Some(t) = logical.as_ref() {
                                        t.acp_before_intake()?;
                                    } else if transport.receipt(&frozen)?.is_some() {
                                        return Err("runtime_attempt_effect_unknown");
                                    }
                                    let current =
                                        peer_runtime::manifest::RuntimeInstanceStore::new(&self.data_home)
                                            .freeze(Some(&selection.exact_binding()))
                                            .map_err(|_| "frozen_runtime_unavailable")?;
                                    if current.instance.settings != selection.instance.instance.settings
                                        || crate::runtime_binding::registered_account_fingerprint(
                                            &current, &workspace,
                                        ) != config_fingerprint
                                    {
                                        return Err("frozen_runtime_unavailable");
                                    }
                                    Ok(())
                                };
                                revalidate()?;
                                let fresh = lease.insert(acquire(&mut guard, true, &mut content.acp_timeout).await?);
                                revalidate()?;
                                let mut opened = open(&mut guard, fresh, None).await?;
                                revalidate()?;
                                content.acp_restore_timeout = None;
                                opened.resume_diagnostic =
                                    Some(if fallback_prompt.is_some() || has_initial_context {
                                        "runtime_protocol_timeout"
                                    } else {
                                        "runtime_acp_continuity_unavailable"
                                    });
                                opened
                            } else {
                                first?
                            };
                            check_open_authority(cancel, still_admitted)?;
                            content.resume_diagnostic = opened.resume_diagnostic;
                            frozen.model = opened.model;
                            if opened.effort.is_some() {
                                frozen.effort = opened.effort;
                            }

                            Ok::<(), &'static str>(())
                        }.await;
                        if let Err(code) = setup {
                            if let Some(mut l) = lease {
                                content.acp_timeout = l.driver().timeout();
                                l.finish(false).await.map_err(ProjectError::code)?;
                            }
                            return Err(ProjectError::code(code));
                        }
                        let bridge = AcpApprovalBridge::for_workspace(&self.data_home, opts.workspace_id)
                            .with_managed_bot_sandbox(profile.managed);
                        bridge.set_verified_read_roots(read_roots.clone());
                        (
                            Session::Acp(
                                lease.ok_or_else(|| ProjectError::code("runtime_invalid_transition"))?,
                                bridge.clone(),
                            ),
                            AcpApprovalBridge::capabilities().into(),
                            bridge.provider(),
                        )
                    }
                };
                if content.resume_diagnostic.is_some()
                    && let Some(bridged) = fallback_prompt
                {
                    prompt = bridged;
                }
                let mut providers = vec![provider];
                external_launch::ControlProjection::include(control.as_ref(), &mut allowlist, &mut providers);
                let mut direct = None;
                let mut proof = session.identity();
                let mut seen = HashSet::new();
                let mut dispatched = false;
                let budgets = match kind {
                    RuntimeKind::Acp => Some(self.acp_turn_budgets(prepared_input.is_wake)),
                    RuntimeKind::ClaudeCode => {
                        Some((Duration::from_secs(6 * 60 * 60), Duration::from_secs(6 * 60 * 60)))
                    }
                    _ => None,
                };
                let mut watch = TurnWatch::new(
                    guard,
                    cancel,
                    &still_admitted,
                    budgets.map(|(turn, _)| tokio::time::Instant::now() + turn),
                );
                let execute = async {
                    watch.guard.revalidate(&still_admitted).map_err(ProjectError::code)?;
                    record(&frozen)?;
                    let options = DirectTurnOptions {
                        workspace_id: opts.workspace_id,
                        workspace: &workspace,
                        conversation_id: opts.conversation_id,
                        turn_id: &turn_id,
                        host_epoch: &epoch,
                        holds_lease: &still_admitted,
                        allowlist: &allowlist,
                    };
                    let host = direct.insert(
                        begin_host(
                            &runtime,
                            options,
                            port.as_mut(),
                            &approval_cancel,
                            providers,
                            global_bot,
                            remote_turn,
                        )
                        .await
                        .map_err(ProjectError::code)?,
                    );
                    let request = DriverTurnRequest {
                        frozen: &frozen,
                        manifest: instance.manifest(),
                        workspace: opts.workspace_id,
                        context: ContextPlan::External {
                            prompt: &prompt,
                            images: &prepared_attachments.images,
                        },
                        projection: &allowlist,
                        admitted: &still_admitted,
                        cancel: &approval_cancel,
                    };
                    let resumed = did_resume && content.resume_diagnostic.is_none();
                    let mut on_dispatch = |event| {
                        let mut kernel = DriverTurnKernel::new(&frozen, Some(&workspace));
                        kernel.emit(event);
                        content.kernel = Some(kernel);
                        dispatched = true;
                        last_observation = Some(std::time::Instant::now());
                        self.begin_external_trace(opts.workspace_id, &mut content);
                    };
                    watch.guard.revalidate(&still_admitted).map_err(ProjectError::code)?;
                    watch.drive(
                        session.start(request, transport, resumed, &mut on_dispatch),
                        watch.deadline,
                    )
                        .await.map_err(ProjectError::code)?;
                    loop {
                        let wait = watch.deadline.zip(budgets).map(|(end, (_, idle))| {
                            end.min(tokio::time::Instant::now() + idle)
                        });
                        let next = peer_runtime::harness::drive_managed_engine(
                            host, session.next(&approval_cancel),
                        );
                        let frame = watch.drive(next, wait).await.map_err(ProjectError::code)?;
                        last_observation = Some(std::time::Instant::now());
                        match &mut session {
                            Session::Claude(d, _) => {
                                if let Some(model) = d.observed_model() {
                                    frozen.model = Some(model.to_owned());
                                }
                                if let Some(usage) = d.observed_usage() {
                                    if let Some(value) = d.observed_reference {
                                        let mut fields = json!(usage);
                                        fields["estimatedCost"] = json!(value.to_string());
                                        fields["currency"] = json!("USD");
                                        content.reported_usage = Some(fields);
                                    }
                                    if content.turn_amounts.as_ref() != Some(&usage) {
                                        content.turn_amounts = Some(usage.clone());
                                        self.update_activity(opts.workspace_id, |a| {
                                            a.runtime_context_usage = Some(super::ContextWindow {
                                                used: usage.total_tokens,
                                                size: None,
                                            });
                                            if !content.gateway {
                                                a.usage = Some(usage.clone());
                                            }
                                        });
                                    }
                                }
                            }
                            Session::Acp(l, _) => {
                                let driver = l.driver();
                                if !content.gateway
                                    && driver
                                        .usage_fields()
                                        .as_object()
                                        .is_some_and(|m| !m.is_empty())
                                    && content.reported_usage.as_ref() != Some(driver.usage_fields())
                                {
                                    content.reported_usage = Some(driver.usage_fields().clone());
                                    content.turn_amounts = driver.observed_usage();
                                    self.update_activity(opts.workspace_id, |a| {
                                        a.reported_usage.clone_from(&content.reported_usage);
                                        a.usage.clone_from(&content.turn_amounts);
                                    });
                                }
                            }
                            _ => {}
                        }
                        let ws = opts.workspace_id;
                        match frame {
                            Observation::Codex(CodexObservation::Completed { status, failure, usage, .. }) => {
                                if let Some(usage) = usage {
                                    self.project_codex_observation(ws, &mut content, CodexObservation::Usage(usage));
                                }
                                return match status.as_str() {
                                    "completed" => Ok(()),
                                    "interrupted" => Err(ProjectError::code("CANCELLED")),
                                    _ => Err(codex_failure(failure)),
                                };
                            }
                            Observation::Acp(AcpEvent::Completed { reason }) => {
                                return match reason.as_str() {
                                    "end_turn" => Ok(()),
                                    "cancelled" if !content.permission_denied => {
                                        Err(ProjectError::code("CANCELLED"))
                                    }
                                    "max_tokens" | "max_turn_requests" => {
                                        Err(ProjectError::code("runtime_acp_turn_limit"))
                                    }
                                    _ => Err(ProjectError::code("runtime_acp_turn_failed")),
                                };
                            }
                            Observation::Claude(ClaudeObservation::Completed { success, result }) => {
                                let Session::Claude(d, _) = &session else { unreachable!() };
                                if !success {
                                    return Err(classify_claude_failure(d.last_error_detail()));
                                }
                                if let Some(text) = result {
                                    content.engine_progress = true;
                                    content.model_trace.observe_output(OutputVisibility::Public, &text);
                                    content.reply = clip_utf8_bytes(&text, MAX_REPLY_BYTES).into();
                                }
                                return Ok(());
                            }
                            Observation::Codex(CodexObservation::Approval { .. })
                            | Observation::Claude(ClaudeObservation::Approval(_))
                            | Observation::Acp(AcpEvent::Permission(_)) => {
                                if let Some(event) = frame.approval()
                                    && let Some(kernel) = &mut content.kernel
                                {
                                    kernel.emit(event);
                                }
                                watch.guard.revalidate(&still_admitted).map_err(ProjectError::code)?;
                                let start = tokio::time::Instant::now();
                                self.project_external_approval(ws, &mut content, true);
                                let mut observe = |event| match event {
                                    Observation::Codex(e) => self.project_codex_observation(ws, &mut content, e),
                                    Observation::Claude(e) => self.project_claude_observation(ws, &mut content, e, None),
                                    Observation::Acp(e) => self.project_acp_event(ws, &mut content, &mut seen, e),
                                };
                                let review = session.review(
                                    frame, host, permissions, &approval_cancel, &still_admitted, &mut observe,
                                );
                                let pause = kind == RuntimeKind::Acp;
                                let limit = if pause { None } else { watch.deadline };
                                let reviewed = watch.drive(review, limit).await;
                                self.project_external_approval(ws, &mut content, false);
                                reviewed.map_err(ProjectError::code)?;
                                if pause && let Some(end) = &mut watch.deadline {
                                    *end += start.elapsed();
                                }
                            }
                            Observation::Codex(e) => self.project_codex_observation(ws, &mut content, e),
                            Observation::Claude(e) => {
                                let input = match (&mut session, &e) {
                                    (Session::Claude(d, _), ClaudeObservation::ToolProposed { id, .. }) => {
                                        d.take_tool_input(id)
                                    }
                                    _ => None,
                                };
                                self.project_claude_observation(ws, &mut content, e, input);
                            }
                            Observation::Acp(e) => self.project_acp_event(ws, &mut content, &mut seen, e),
                        }
                    }
                }.await;
                observation_age = last_observation.map(|t| t.elapsed().as_millis() as u64);
                interruption_code = execute.as_ref().err().map(|e| e.code);
                self.freeze_external_trace(opts.workspace_id, &mut content);
                peer_runtime::harness::revoke_managed_launch();
                if let Session::Acp(l, _) = &mut session {
                    content.acp_rpc_error_code = l.driver().prompt_rpc_error_code();
                    content.acp_timeout = l.driver().timeout();
                } else if let Session::Codex(l, _, _) = &mut session {
                    codex_interruption = l.driver().interruption();
                }
                let cancelled = cancel.is_cancelled() || execute.as_ref().is_err_and(|e| e.code == "CANCELLED");
                let refusal = execute.is_ok()
                    && dispatched
                    && !cancelled
                    && content.acp_denial.is_some()
                    && content.acp_timeout.is_none()
                    && content.acp_restore_timeout.is_none()
                    && content.reply.is_empty()
                    && content.streamed.is_empty();
                let interrupt = cancelled || execute.is_err();
                if interrupt {
                    approval_cancel.cancel();
                }
                let closed = session.close(interrupt, !refusal).await;
                stop_confirmed = Some(closed.is_ok());
                let finished =
                    if let Some(host) = direct { host.finish().await.map_err(|e| e.0) } else { Ok(()) };
                if interrupt || refusal || kind == RuntimeKind::ClaudeCode {
                    proof.stopped = closed.is_ok();
                    if let Some(kernel) = &mut content.kernel {
                        kernel.proof = Some(proof);
                    }
                }
                closed.and(finished).map_err(|_| ProjectError::code("runtime_attempt_effect_unknown"))?;
                if let Ok(receipt) = usage_rx.try_recv() {
                    let event = receipt.event(&frozen).map_err(ProjectError::code)?;
                    let kernel = content.kernel.as_mut().ok_or_else(|| ProjectError::code("runtime_invalid_transition"))?;
                    if kernel.emit(event).is_some() {
                        content.context_usage.clone_from(&kernel.usage);
                        transcript().accept_usage(receipt).map_err(ProjectError::code)?;
                    }
                }
                if cancelled {
                    return Err(ProjectError::code("CANCELLED"));
                }
                execute?;
                // Shutdown and host drainage can outlive a heartbeat deadline.
                watch.guard.revalidate(&still_admitted).map_err(ProjectError::code)?;
                if refusal
                    && let Some(t) = super::logical::current(opts.conversation_id)
                    && t.task.is_none()
                    && !t.input_ref.is_empty()
                {
                    t.private(&json!({"kind":"execution_progress","turnId":t.turn,"id":format!("acp-closed:{}",t.turn),
                        "processStopped":true,"transportClosed":true,"denial":content.acp_denial}))?;
                }
                Ok(())
            };
            launch.run(dispatch).await
        }.await;
        if content.journal_failed
            && let Some(t) = &content.journal
        {
            t.private(&json!({"id":format!("effect:{}:gap",t.turn),"kind":"execution_progress","turnId":t.turn,"observationGap":true}))?;
        }
        if kind == RuntimeKind::Acp {
            content.acp_setup_timing = Some((started_ms, started.elapsed().as_millis() as i64));
        }
        let run = run.and_then(|()| {
            check_open_authority(cancel, still_admitted).map_err(ProjectError::code)?;
            Ok(())
        });
        // History assembly precedes any vendor-specific transport. Keep the
        // same typed, non-retryable timeline diagnosis for all three drivers.
        if run
            .as_ref()
            .is_err_and(|e| e.code == "HistoricalSourceUnavailable")
        {
            content.record_interruption(
                opts.conversation_id,
                match kind {
                    RuntimeKind::Codex => "codex",
                    RuntimeKind::Acp => "acp",
                    _ => "claude",
                },
                "HistoricalSourceUnavailable",
                None,
                None,
            );
        } else if kind == RuntimeKind::Codex {
            if let Err(error) = &run
                && error.code != "CANCELLED"
                && let Some(ctx) = super::logical::current(opts.conversation_id)
            {
                use peer_protocol::projection::{
                    CauseCode, FailureFacts, FailureStage, FailureSubjectV1,
                };
                let (cause, phase, gap, stopped) = codex_interruption.unwrap_or_else(|| {
                    let cause = match error.code {
                        "runtime_stop_unconfirmed" => CauseCode::StopUnconfirmed,
                        "codex_turn_failed" | "codex_rate_limit" | "codex_unauthorized"
                        | "codex_usage_limit" => CauseCode::EngineError,
                        _ if error.code.starts_with("runtime_control_") => match error.code {
                            "runtime_control_http_unavailable" => {
                                CauseCode::RuntimeControlHttpUnavailable
                            }
                            "runtime_control_discovery_timeout" => {
                                CauseCode::RuntimeControlDiscoveryTimeout
                            }
                            _ => CauseCode::RuntimeControlUnavailable,
                        },
                        _ => CauseCode::ExecutionInterrupted,
                    };
                    (cause, "turn", 0, stop_confirmed.unwrap_or(false))
                });
                let mut facts = FailureFacts::new(FailureStage::CodexTurn, cause);
                if let Some((start, end)) = content.model_trace.bounds() {
                    facts.duration_ms = end.saturating_sub(start).max(0) as u64;
                }
                if let Ok(failure) = facts.bind(
                    FailureSubjectV1::Attempt {
                        attempt_id: ctx.attempt.clone(),
                    },
                    None,
                    false,
                    true,
                ) {
                    content.interruption = Some(json!({
                        "engine": "codex",
                        "phase": phase,
                        "lastObservationAgeMs": codex_interruption.map(|_| gap).or(observation_age),
                        "stopConfirmed": stopped,
                        "failure": failure,
                    }));
                    if let Ok(mut slot) = ctx.interruption.lock() {
                        *slot = Some(failure);
                    }
                }
            }
        } else if let Some(code) = interruption_code
            .or_else(|| run.as_ref().err().map(|err| err.code))
            .or_else(|| {
                (content.reply.trim().is_empty() && content.streamed.trim().is_empty())
                    .then_some("empty_model_response")
            })
        {
            content.record_interruption(
                opts.conversation_id,
                if kind == RuntimeKind::Acp {
                    "acp"
                } else {
                    "claude"
                },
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
}
