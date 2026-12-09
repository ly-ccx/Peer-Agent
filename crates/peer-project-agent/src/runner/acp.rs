//! Project direct-chat projection of the ACP wire. The conversation owns
//! durable session and dispatch receipts independently of process leases.
use super::codex::{TurnContent, append_external_summary, is_external_text_input};
use super::*;
use peer_protocol::runtime_harness::{RuntimeFrozenIdentity, RuntimeKind};
use peer_runtime::harness::{
    AcpApprovalBridge, AcpEvent, AcpLease, HarnessRole, HarnessTranscript,
    RuntimePermissionTranslator,
};

impl ProjectAgentRunner {
    pub(super) async fn run_acp_turn(
        &self,
        opts: &RunTurnOptions<'_>,
        selection: &crate::host::DirectRuntimeSelection,
        retry: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<AgentTurnOutcome, ProjectError> {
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
        let policy = access
            .snapshot()
            .map_err(|error| ProjectError::code(error.0))?;
        let permissions = RuntimePermissionTranslator::from(policy.0).generic_acp();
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
        let reply_id = format!("{turn_id}-reply");
        let transcript = HarnessTranscript::new(
            &self.data_home,
            opts.conversation_id,
            opts.workspace_id,
            None,
            HarnessRole::Direct,
        );
        let settings = &selection.instance.instance.settings;
        let config_fingerprint =
            crate::runtime_binding::instance_account_fingerprint(&selection.instance, &workspace);
        let same_instance = |identity: &RuntimeFrozenIdentity| {
            identity.run_runtime_kind == RuntimeKind::Acp
                && identity.runtime_instance_id == settings.instance_id
                && identity.instance_config_fingerprint.as_deref()
                    == Some(config_fingerprint.as_str())
        };
        let existing = store
            .read_committed_message(opts.conversation_id, &direct_recovery::intake_id(&turn_id))?;
        let previous = existing
            .history
            .messages
            .iter()
            .find_map(|row| row.get("runtimeIdentity"))
            .cloned()
            .map(serde_json::from_value::<RuntimeFrozenIdentity>)
            .transpose()
            .map_err(|_| ProjectError::code("invalid_runtime_identity"))?;
        let mut frozen = previous.clone().unwrap_or_else(|| RuntimeFrozenIdentity {
            run_runtime_kind: RuntimeKind::Acp,
            runtime_instance_id: settings.instance_id.clone(),
            manifest_id: Some(selection.instance.manifest().id.clone()),
            instance_config_fingerprint: Some(config_fingerprint.clone()),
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
        let mut content = TurnContent::default();
        self.init_activity(ProjectAgentActivity {
            workspace_id: opts.workspace_id.into(),
            conversation_id: opts.conversation_id.into(),
            turn_id: turn_id.clone(),
            work_id: None,
            revision: 1,
            started_at: now_iso(),
            finished_at: None,
            reply_to: vec![anchor.clone()],
            phase: "thinking".into(),
            reply_text: String::new(),
            segments: Vec::new(),
            model_spans: Vec::new(),
            prior_work_trace: None,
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
        }
        .launch_resources(&selection.instance, &frozen, cancel)
        .await?;
        let external_launch::ExternalLaunch {
            resources: launch,
            control,
            context_note,
        } = launched;
        let gateway_model = launch.model().map(str::to_owned);
        let run = launch.run(async {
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
            if !is_external_text_input(input) {
                return Err(ProjectError::code("runtime_attachment_unsupported"));
            }
            let prompt = external_launch::with_context_note(
                context_note,
                crate::runtime_binding::external_direct_prompt(&store, opts.conversation_id, input)?,
            );
            if previous.as_ref().is_some_and(|identity| !same_instance(identity)) {
                return Err(ProjectError::code("frozen_runtime_unavailable"));
            }
            let (resume, _) = store.fold_committed(opts.conversation_id, || None, |latest, row, _| {
                if row["runtimeProtocol"]["phase"] == "dispatch"
                    && row.get("runtimeIdentity").and_then(|identity| serde_json::from_value(identity.clone()).ok())
                        .is_some_and(|identity| same_instance(&identity))
                    && let Some(session) = row["runtimeProtocol"]["sessionId"].as_str()
                {
                    *latest = Some(session.to_owned());
                }
                Ok(())
            })?;
            let mut lease = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(ProjectError::code("CANCELLED")),
                result = AcpLease::acquire(&self.data_home, &workspace, &selection.instance, &selection.binding) => result,
            }.map_err(ProjectError::code)?;
            let driver = lease.driver();
            let bridge = AcpApprovalBridge::default();
            let mut allowlist: Vec<String> = AcpApprovalBridge::capabilities().into();
            let mut providers: Vec<Box<dyn CapabilityProvider>> = vec![bridge.provider()];
            external_launch::ControlProjection::include(control.as_ref(), &mut allowlist, &mut providers);
            let runtime = NativeConversationRuntime::new(&self.data_home, access.clone());
            let approval_cancel = cancel.child_token();
            let mut port = self.direct_permission_factory.lock().ok().and_then(|slot| slot.clone())
                .map_or_else(|| Box::new(UnavailablePermission) as Box<dyn PermissionInput>, |factory| factory(opts.workspace_id));
            let mut direct = None;
            let mut seen = std::collections::HashSet::new();
            let mut dispatched = false;
            let turn = async {
                let opened = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err("CANCELLED"),
                    opened = driver.open(resume.as_deref(), gateway_model.as_deref().or(frozen.model.as_deref()), frozen.effort.as_deref()) => opened,
                }?;
                content.resume_diagnostic = opened.resume_diagnostic;
                frozen.model = opened.model;
                if opened.effort.is_some() {
                    frozen.effort = opened.effort;
                }
                let digest = crate::sha256_json(&json!({"kind":"user", "anchors":[anchor], "events":[]}));
                direct_recovery::record_intake(&store, opts, &turn_id, &digest, None, &frozen)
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
                let mut interval = tokio::time::interval(std::time::Duration::from_millis(100));
                let revoked = async {
                    loop {
                        interval.tick().await;
                        if !still_admitted() { return; }
                    }
                };
                tokio::pin!(revoked);
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err("CANCELLED"),
                    _ = &mut revoked => return Err("runtime_authority_changed"),
                    dispatch = driver.start(frozen.clone(), transcript, &prompt) => dispatch?,
                }
                dispatched = true;
                loop {
                    let event = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return Err("CANCELLED"),
                        _ = &mut revoked => return Err("runtime_authority_changed"),
                        event = peer_runtime::harness::drive_managed_engine(host, driver.next()) => event?,
                    };
                    match event {
                        AcpEvent::Completed { reason } => return match reason.as_str() {
                            "end_turn" => Ok(()),
                            "cancelled" => Err("CANCELLED"),
                            "max_tokens" | "max_turn_requests" => Err("runtime_acp_turn_limit"),
                            _ => Err("runtime_acp_turn_failed"),
                        },
                        AcpEvent::Permission(request) => {
                            let events = tokio::select! {
                                biased;
                                _ = &mut revoked => {
                                    approval_cancel.cancel();
                                    return Err("runtime_authority_changed");
                                }
                                events = bridge.review(driver, host, request, permissions, &approval_cancel) => events?,
                            };
                            for event in events {
                                self.project_acp_event(opts.workspace_id, &mut content, &mut seen, event);
                            }
                        }
                        event => self.project_acp_event(opts.workspace_id, &mut content, &mut seen, event),
                    }
                }
            }.await;
            peer_runtime::harness::revoke_managed_launch();
            let explicitly_stopped = matches!(turn, Err("CANCELLED" | "runtime_authority_changed"));
            let stopped = if explicitly_stopped || matches!(turn, Err("runtime_approval_cancelled" | "runtime_approval_expired")) {
                driver.cancel().await
            } else {
                Ok(())
            };
            let closed = lease.finish(turn.is_ok() || explicitly_stopped && dispatched && stopped.is_ok()).await;
            if let Some(host) = direct {
                host.finish().await.map_err(|error| ProjectError::code(error.0))?;
            }
            stopped.and(closed).and(turn).map_err(ProjectError::code)
        }).await;

        let end = self.settle_external_turn(opts, &frozen, &anchor, &reply_id, &mut content, run);
        if end.is_err() {
            self.set_activity_phase(opts.workspace_id, "error", None, true);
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
            AcpEvent::Text(text) => {
                content.streamed.push_str(clip_utf8_bytes(
                    &text,
                    (256_usize * 1024).saturating_sub(content.streamed.len()),
                ));
                self.set_activity_phase(workspace, "responding", Some(&content.streamed), false);
            }
            AcpEvent::Usage { used, size } => {
                content.context_usage = Some(json!({"used":used,"size":size}));
            }
            AcpEvent::Thought(text) => {
                self.update_activity(workspace, |activity| {
                    append_external_summary(&mut activity.segments, "acp-thought", &text)
                });
            }
            AcpEvent::Tool { id, update } => {
                if seen.len() < 100 && seen.insert(id.clone()) {
                    content.visible_count += 1;
                    self.record_activity_tool_start(
                        workspace,
                        &id,
                        "acp.tool",
                        None,
                        &now_iso(),
                        json!({}),
                        None,
                    );
                }
                if !seen.contains(&id) {
                    return;
                }
                if let Some(status @ ("completed" | "failed")) = update["status"].as_str()
                    && content.steps.len() < 100
                    && !content.steps.iter().any(|step| step["toolCallId"] == id)
                {
                    let success = status == "completed";
                    self.record_activity_tool_finish(
                        workspace,
                        &id,
                        success,
                        &now_iso(),
                        json!({"status":status}),
                        None,
                        None,
                    );
                    content.steps.push(json!({"toolCallId":id,"name":"acp.tool","result":{"status":if success {"success"} else {status}}}));
                }
            }
            _ => {}
        }
    }
}
