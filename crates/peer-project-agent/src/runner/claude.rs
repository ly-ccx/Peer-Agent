//! Ordinary project chat through the selected, frozen Claude account.
use super::{
    codex::{MAX_REPLY_BYTES, TurnContent, append_external_summary},
    *,
};
use peer_protocol::runtime_harness::{RuntimeFrozenIdentity, RuntimeKind};
use peer_runtime::harness::{
    ClaudeApprovalBridge, ClaudeObservation, ClaudeStreamJsonDriver, HarnessRole,
    HarnessTranscript, admit_claude_instance,
};
use std::time::Duration;

impl ProjectAgentRunner {
    pub(super) async fn run_claude_turn(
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
        let reply_id = format!("{turn_id}-reply");
        let transcript = || {
            HarnessTranscript::new(
                &self.data_home,
                opts.conversation_id,
                opts.workspace_id,
                None,
                HarnessRole::Direct,
            )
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
        let intake = store
            .read_committed_message(opts.conversation_id, &direct_recovery::intake_id(&turn_id))?;
        let previous = intake
            .history
            .messages
            .iter()
            .find_map(|row| row.get("runtimeIdentity"))
            .cloned()
            .map(serde_json::from_value::<RuntimeFrozenIdentity>)
            .transpose()
            .map_err(|_| ProjectError::code("invalid_runtime_identity"))?;
        let frozen = previous.clone().unwrap_or_else(|| RuntimeFrozenIdentity {
            run_runtime_kind: RuntimeKind::ClaudeCode,
            runtime_instance_id: runtime_id.into(),
            manifest_id: Some(selection.instance.manifest().id.clone()),
            instance_config_fingerprint: Some(fingerprint.clone()),
            model: None,
            effort: None,
            profile_revision: Some(crate::sha256_json(&json!(profile))),
            model_provider_id: None,
            account_scope: None,
            account_usage_revision: None,
            worktree_id: None,
            run_id: turn_id.clone(),
            turn_id: turn_id.clone(),
            attempt_id: turn_id.clone(),
        });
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
            segments: vec![],
            model_spans: vec![],
        });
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
            let prompt = crate::attachments::append_external_text_attachments(
                external_launch::with_context_note(context_note.as_deref(), prepared.prompt),
                &prepared_attachments.text_blocks,
            );
            let resume = prepared
                .resume_session_id
                .as_deref()
                .and_then(|id| uuid::Uuid::parse_str(id).ok());
            let admitted = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(ProjectError::code("CANCELLED")),
                result = admit_claude_instance(&selection.instance, &selection.binding) => result
                    .map_err(|denial| ProjectError::new(denial.code, json!(denial).to_string()))?,
            };
            let mut driver = ClaudeStreamJsonDriver::connect(
                admitted,
                &selection.instance,
                &workspace,
                &self.data_home,
                policy.0.into(),
                resume,
            )
            .await
            .map_err(ProjectError::code)?;
            let bridge = ClaudeApprovalBridge::default();
            let mut allowlist: Vec<String> = ClaudeApprovalBridge::capabilities().into();
            let mut providers: Vec<Box<dyn CapabilityProvider>> = vec![Box::new(bridge.clone())];
            external_launch::ControlProjection::include(control.as_ref(), &mut allowlist, &mut providers);
            let runtime = NativeConversationRuntime::new(&self.data_home, access.clone());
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
            let mut host = None;
            let run = async {
                let digest =
                    crate::sha256_json(&json!({"kind":"user","anchors":[anchor],"events":[]}));
                direct_recovery::record_intake(&store, opts, &turn_id, &digest, None, &frozen)?;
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
                                turn_id: &turn_id,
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
                    external_launch::admit_external_direct_turn(executor, global_bot, remote_turn);
                }
                driver
                    .start(
                        frozen.clone(),
                        transcript(),
                        &prompt,
                        &prepared_attachments.images,
                    )
                    .await
                    .map_err(ProjectError::code)?;
                loop {
                    let observation = peer_runtime::harness::drive_managed_engine(
                        host.as_mut().expect("direct host opened"), driver.next(&approval_cancel),
                    ).await
                        .map_err(ProjectError::code)?;
                    match observation {
                        ClaudeObservation::Completed {
                            success: true,
                            result,
                        } => {
                            if let Some(text) = result {
                                content.reply = clip_utf8_bytes(&text, MAX_REPLY_BYTES).into();
                            }
                            return Ok(());
                        }
                        ClaudeObservation::Completed { .. } => {
                            return Err(ProjectError::code("claude_turn_failed"));
                        }
                        ClaudeObservation::Approval(request) => {
                            let mut observe = |event| {
                                self.project_claude_observation(
                                    opts.workspace_id,
                                    &mut content,
                                    event,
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
                        }
                        observation => self.project_claude_observation(
                            opts.workspace_id,
                            &mut content,
                            observation,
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
                        _ = cancel.cancelled() => return Some("CANCELLED"),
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
            peer_runtime::harness::revoke_managed_launch();
            driver.stop().await.map_err(ProjectError::code)?;
            drop(driver);
            if let Some(host) = host {
                host.finish()
                    .await
                    .map_err(|err| ProjectError::code(err.0))?;
            }
            match interrupted {
                Some(code) => Err(ProjectError::code(code)),
                None => result,
            }
        }
        ).await;

        self.settle_external_turn(opts, &frozen, &anchor, &reply_id, &mut content, turn)
    }

    fn project_claude_observation(
        &self,
        workspace: &str,
        content: &mut TurnContent,
        event: ClaudeObservation,
    ) {
        match event {
            ClaudeObservation::Text(delta) => {
                let available = MAX_REPLY_BYTES.saturating_sub(content.streamed.len());
                content
                    .streamed
                    .push_str(clip_utf8_bytes(&delta, available));
                self.set_activity_phase(workspace, "responding", Some(&content.streamed), false);
            }
            ClaudeObservation::Thinking { index, text } => {
                let id = format!("claude-thinking-{index}");
                self.update_activity(workspace, |activity| {
                    append_external_summary(&mut activity.segments, &id, &text)
                });
            }
            ClaudeObservation::ToolProposed { id, name } => {
                content.visible_count += 1;
                self.record_activity_tool_start(
                    workspace,
                    &id,
                    &format!("claude.{name}"),
                    None,
                    &now_iso(),
                    json!({}),
                    None,
                );
            }
            ClaudeObservation::ToolResult {
                id,
                name,
                succeeded,
            } => {
                let status = if succeeded { "success" } else { "failed" };
                let result = json!({"status":status});
                self.record_activity_tool_finish(
                    workspace,
                    &id,
                    succeeded,
                    &now_iso(),
                    result.clone(),
                    None,
                    None,
                );
                if content.steps.len() < 100 {
                    content.steps.push(
                        json!({"toolCallId":id,"name":format!("claude.{name}"),"result":result}),
                    );
                }
            }
            _ => {}
        }
    }
}
