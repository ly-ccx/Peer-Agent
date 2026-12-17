use super::*;
use peer_protocol::project_matter::WorkerCheckoutFailure;
use peer_protocol::runtime_harness::{RuntimeFrozenIdentity, WorkerEvent};
use peer_runtime::{
    conversation_host::{ConversationAccess, DirectTurnOptions},
    harness::{
        HarnessRole, HarnessTranscript, RuntimePermissionTranslator, admit_worker_instance,
        worker::{
            WorkerBridge, WorkerCompletion, WorkerEpisode, WorkerObservation, WorkerTransport,
        },
    },
    manifest::RuntimeInstanceStore,
};

pub(super) fn external(plan: &Value) -> bool {
    matches!(
        plan["delegationOrigin"]["workerRuntimeSelection"]["binding"]["kind"].as_str(),
        Some("codex" | "claude_code" | "acp")
    )
}

impl SessionSupervisor {
    /// A foreground wake can fail after promotion but before Core receives the
    /// launch list. No external effects have been dispatched before admission.
    pub fn pending_external_worker_launches(&self, workspace: &str) -> Vec<String> {
        self.list_workspace_plans(workspace)
            .into_iter()
            .filter(|plan| {
                external(plan)
                    && derive_session_status(plan) == "running"
                    && crate::session_projection::frozen_runtime_identity(plan).is_none()
            })
            .filter_map(|plan| {
                plan["delegationOrigin"]["sessionId"]
                    .as_str()
                    .map(str::to_owned)
            })
            .collect()
    }

    pub(super) async fn run_external_worker(
        &self,
        plan: &Value,
        binding_ids: (&str, &str),
        held_lease: &mut Option<WorkerRunLease>,
        permission: &mut impl PermissionInput,
        cancel: &CancellationToken,
        owns: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<EpisodeOutcome, ProjectError> {
        let (workspace, session) = binding_ids;
        let origin = &plan["delegationOrigin"];
        let plan_id = plan["planId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?;
        let epoch = origin["followUpEpoch"].as_u64().unwrap_or_default();
        let generation = origin["executionGeneration"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?;
        let host_epoch = self
            .parent_coordination
            .as_ref()
            .and_then(|hub| hub.lease_epoch(workspace))
            .filter(|_| owns())
            .ok_or_else(|| ProjectError::code("LEASE_REQUIRED"))?;
        let binding = &plan["deliveryBinding"];
        let is_worktree = match binding["effectiveIsolation"].as_str() {
            Some("worktree") => true,
            Some("none") => false,
            _ => return Err(ProjectError::code("runtime_checkout_unverified")),
        };
        let cwd_buf = if is_worktree {
            PathBuf::from(
                binding["worktreePath"]
                    .as_str()
                    .ok_or(WorkerCheckoutFailure::WorktreeRootUnmanaged)?,
            )
        } else {
            let raw = binding["executionRoot"]
                .as_str()
                .or_else(|| binding["targetWorkspacePath"].as_str())
                .ok_or(WorkerCheckoutFailure::ScopeMismatch)?;
            let canonical = Path::new(raw)
                .canonicalize()
                .map_err(|_| WorkerCheckoutFailure::ScopeMismatch)?;
            if !canonical.is_dir()
                || !self.workspace_binding_current(workspace, &canonical)
                || !crate::worktree::verify_target(&self.data_home, &canonical, binding)
            {
                return Err(WorkerCheckoutFailure::ScopeMismatch.into());
            }
            canonical
        };
        let cwd = cwd_buf.as_path();
        let worktree_id = if is_worktree {
            let (dev, ino) = peer_store::path_dev_ino(cwd)
                .map_err(|_| WorkerCheckoutFailure::WorktreeIdentityMismatch)?;
            Some(format!("{dev:x}-{ino:x}"))
        } else {
            None
        };
        let verify_checkout = || -> bool {
            if is_worktree {
                crate::worktree::verify_binding(binding)
            } else {
                cwd.is_dir()
                    && self.workspace_binding_current(workspace, cwd)
                    && crate::worktree::verify_target(&self.data_home, cwd, binding)
            }
        };
        let attempt = origin["initialAttemptId"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        if crate::session_projection::frozen_runtime_identity(plan).is_some() {
            return self.retain_external_unknown(plan, workspace, session, owns);
        }
        let matter_id = origin["matterId"].as_str();
        let local_cancel = cancel.child_token();
        let preflight = self.bound_worker_preflight(plan)?;
        let mut selection: super::runtime_identity::WorkerSelection =
            serde_json::from_value(origin["workerRuntimeSelection"].clone())
                .map_err(|_| ProjectError::code("invalid_runtime_binding"))?;
        let instance = RuntimeInstanceStore::new(&self.data_home)
            .freeze(Some(&selection.binding))
            .map_err(|error| ProjectError::code(error.code))?;
        if crate::sha256_json(&json!(instance.instance.settings)) != selection.fingerprint {
            return Err(ProjectError::code("frozen_runtime_unavailable"));
        }
        let read_only = origin["readOnly"] == true;
        let access = ConversationAccess::for_bot(&self.data_home, workspace)?;
        let policy = access.snapshot()?;
        let repair = plan["handoffRepair"]["targetTip"].is_string();
        let permissions = if read_only {
            RuntimePermissionTranslator::ReadOnly
        } else if repair && policy.0 == peer_protocol::LocalAccessLevel::FullLocal {
            RuntimePermissionTranslator::AutoWorkspace
        } else {
            policy.0.into()
        };
        tokio::select! {
            biased;
            _ = local_cancel.cancelled() => return Err(cancelled_start(false)),
            result = admit_worker_instance(&instance, &selection.binding, permissions) =>
                result.map_err(|error| ProjectError::new(error.code, json!(error).to_string()))?,
        }
        if !owns() || access.snapshot()? != policy {
            return Err(ProjectError::code("runtime_authority_changed"));
        }
        let mut frozen = RuntimeFrozenIdentity {
            run_runtime_kind: instance.kind(),
            runtime_instance_id: instance.instance.settings.instance_id.clone(),
            manifest_id: Some(selection.manifest_id),
            instance_config_fingerprint: Some(selection.fingerprint),
            model_provider_id: None,
            model: selection.binding.model.clone(),
            effort: selection.binding.effort.clone(),
            profile_revision: None,
            account_scope: None,
            account_usage_revision: None,
            worktree_id,
            run_id: plan_id.into(),
            turn_id: attempt.clone(),
            attempt_id: attempt,
        };
        let bridge = WorkerBridge::with_access(instance.kind(), permissions.peer_native())
            .map_err(ProjectError::code)?;
        let (allowed, provider) = bridge.projection();
        let capabilities = crate::resolve_work_session_profile(plan, "worker")
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?;
        let mut allowed =
            filter_worker_bridge_capabilities(&allowed, &capabilities.allowlist, read_only);
        let runtime = NativeConversationRuntime::new(&self.data_home, access.clone())
            .with_worker_launch(preflight.clone())
            .with_worker_runtime(frozen.clone(), workspace, origin["matterId"].as_str())
            .with_delegated_contract(DelegatedTaskContract {
                session_id: session.to_owned(),
                plan_id: Some(plan_id.to_owned()),
                read_only,
                follow_up_epoch: epoch,
                matter_id: origin["matterId"].as_str().map(str::to_owned),
                ..Default::default()
            })
            .with_verified_delivery_scope(cwd, plan_id)?;
        let authority =
            || !local_cancel.is_cancelled() && owns() && access.snapshot().ok() == Some(policy);
        let turn = crate::runner::external_launch::ExternalTurn {
            home: &self.data_home,
            workspace,
            root: cwd,
            permission: permissions,
            conversation: session,
            matter: origin["matterId"].as_str(),
            matter_run_id: origin["matterId"].as_str().map(|_| session),
            role: HarnessRole::Worker,
            steward: None,
            matter_host: None,
        };
        let launched = tokio::select! {
            biased;
            _ = local_cancel.cancelled() => return Err(cancelled_start(false)),
            result = turn.launch_resources(&instance, &frozen, &local_cancel) => result?,
        };
        let crate::runner::external_launch::ExternalLaunch {
            resources: launch,
            mut control,
            context_note,
        } = launched;
        let spec = match matter_id
            .map(|matter| {
                crate::matter::spec_files::WorkerSpecification::load(
                    &self.data_home,
                    workspace,
                    matter,
                    origin["matterBriefRevision"].as_u64().unwrap_or(1),
                )
            })
            .transpose()
        {
            Ok(spec) => spec,
            Err(error) => return Ok(outcome("failed", String::new(), 0, Some(error.code))),
        };
        if let Some(model) = launch.model() {
            selection.binding.model = Some(model.to_owned());
            frozen.model = Some(model.to_owned());
        }
        if let (Some(spec), Some(control)) = (&spec, &mut control) {
            control.bind_worker_spec(spec.revision, &spec.artifact.sha256);
        }
        let mut providers = vec![provider];
        crate::runner::external_launch::ControlProjection::include(
            control.as_ref(),
            &mut allowed,
            &mut providers,
        );
        if repair {
            allowed.retain(|cap| !cap.starts_with("local.shell."));
        }
        let tool_host = runtime
            .begin_external_worker_turn(
                DirectTurnOptions {
                    workspace_id: workspace,
                    workspace: cwd,
                    conversation_id: session,
                    turn_id: &frozen.attempt_id,
                    host_epoch: &host_epoch,
                    holds_lease: &authority,
                    allowlist: &allowed,
                },
                permission,
                &local_cancel,
                providers,
            )
            .await;
        let mut tools = tool_host?;
        if !verify_checkout() {
            Box::pin(tools.finish()).await?;
            return Err(WorkerCheckoutFailure::WorktreeIdentityMismatch.into());
        }
        if let Err(error) = tools.reserve_external_worker() {
            Box::pin(tools.finish()).await?;
            if error.0 == "execution_resource_waiting" {
                let _transition = self.transition_lock()?;
                let mut latest = self.read_plan(plan_id)?;
                Self::check_episode_generation(plan, &latest)?;
                if !owns() {
                    return Err(ProjectError::code("LEASE_REQUIRED"));
                }
                latest["delegationOrigin"]["phase"] = json!("queued");
                latest["status"] = json!("accepted");
                self.write_plan(&latest)?;
                return Ok(outcome("queued", String::new(), 0, Some(error.0)));
            }
            return Err(error.into());
        }
        let mut prompt = String::new();
        if let Some(note) = context_note.as_deref() {
            prompt.push_str(note);
            prompt.push_str("\n\n");
        }
        if epoch == 0
            && let Some(pack) = origin.get("contextHandoffPack")
        {
            let pack = serde_json::from_value(pack.clone())
                .map_err(|_| ProjectError::code("HANDOFF_PACK_INVALID"))?;
            prompt.push_str(
                &peer_runtime::context_handoff::context_handoff_prompt(&pack)
                    .map_err(ProjectError::code)?,
            );
            prompt.push_str("\n\n");
        }
        let assignment = origin["followUpPrompt"]
            .as_str()
            .or_else(|| plan["goal"].as_str())
            .unwrap_or_default();
        if spec.is_none() {
            prompt.push_str(assignment);
        } else {
            prompt.push_str(&crate::matter::spec_files::specification_assignment(
                crate::direct_handoff::task_text(assignment),
            ));
        }
        let transcript = || {
            HarnessTranscript::new(
                &self.data_home,
                session,
                workspace,
                origin["matterId"].as_str(),
                HarnessRole::Worker,
            )
        };
        let mut content = String::new();
        let mut report_bytes = 0_usize;
        let mut output_exceeded_limit = false;
        let mut tool_calls = 0_usize;
        let mut last_text = None::<std::time::Instant>;
        let mut denials = Vec::<(Option<String>, Value)>::new();
        let mut cancelled_steps = std::collections::BTreeSet::<String>::new();
        let mut protocol_stop = None;
        selection.binding.instance_id = Some(frozen.runtime_instance_id.clone());
        let resume_choice = matter_id.and_then(|matter| {
            crate::matter::external_resume(&self.data_home, workspace, matter, session).ok()
        });
        if matches!(
            resume_choice,
            Some(crate::matter::ResumeChoice::RefuseUnknown)
        ) {
            return self.retain_external_unknown(plan, workspace, session, owns);
        }
        let resume = match resume_choice {
            Some(crate::matter::ResumeChoice::Continue(session_ref)) => Some(session_ref),
            Some(crate::matter::ResumeChoice::Degrade { events, .. }) => {
                prompt.push_str(if is_worktree {
                    "\n\nThe previous external session is unavailable. Continue in this worktree using the current specification."
                } else {
                    "\n\nThe previous external session is unavailable. Continue in this workspace using the current specification."
                });
                if !events.is_empty() {
                    prompt.push_str("\n\nLatest Matter events:\n");
                    prompt.push_str(&crate::redact_shell_output(&events));
                }
                None
            }
            _ => None,
        };
        if local_cancel.is_cancelled() {
            Box::pin(tools.finish()).await?;
            return Err(cancelled_start(false));
        }
        let without_control = spec.as_ref().map(|spec| {
            spec.inline_prompt_for_binding(&self.data_home, is_worktree)
                .map(|spec| format!("{spec}\n\n{prompt}"))
        });
        let prompt = match (&spec, &control) {
            (Some(spec), Some(control)) => format!(
                "{}\n\n{prompt}",
                spec.mcp_prompt_for_binding(control.has_matter_submit(), is_worktree),
            ),
            (Some(_), None) => match without_control.as_ref().expect("bound specification") {
                Ok(inline) => inline.clone(),
                Err(code) => {
                    Box::pin(tools.finish()).await?;
                    return Ok(outcome("failed", String::new(), 0, Some(code)));
                }
            },
            (None, _) => prompt,
        };
        let observer = self
            .process_group(plan)
            .ok_or_else(|| ProjectError::code("OUTCOME_UNKNOWN"))?;
        if !authority() || !verify_checkout() {
            Box::pin(tools.finish()).await?;
            return Err(ProjectError::code("runtime_authority_changed"));
        }
        let acquire = || {
            let _transition = self.transition_lock()?;
            let latest = self.read_plan(plan_id)?;
            self.authorize_plan(&latest)?;
            Self::check_episode_generation(plan, &latest)?;
            if !owns()
                || local_cancel.is_cancelled()
                || latest["delegationOrigin"]["phase"] != "running"
                || latest["deliveryBinding"] != *binding
                || crate::session_projection::frozen_runtime_identity(&latest).is_some()
            {
                return Err(ProjectError::new(
                    "session_state_changed",
                    "preflight binding changed",
                ));
            }
            matter_id
                .map(|matter| {
                    let token = crate::matter::admit_external_run(
                        &self.data_home,
                        workspace,
                        matter,
                        session,
                        cwd,
                        binding["baselineCommit"].as_str(),
                        preflight.as_ref(),
                    )
                    .map_err(|error| match error {
                        crate::matter::MatterError::Store(
                            peer_store::matter::MatterStoreError::SessionOwned,
                        ) => ProjectError::new("session_state_changed", "launch CAS lost"),
                        _ => WorkerCheckoutFailure::LeaseChanged.into(),
                    })?
                    .ok_or(WorkerCheckoutFailure::LeaseChanged)?;
                    let run = preflight
                        .as_ref()
                        .ok_or(WorkerCheckoutFailure::LeaseChanged)?;
                    Ok::<_, ProjectError>(WorkerRunLease::new(
                        &self.data_home,
                        workspace,
                        matter,
                        &run.run,
                        token,
                        &local_cancel,
                    ))
                })
                .transpose()
        };
        let mut lease = match acquire() {
            Ok(l) => l,
            Err(e) => {
                Box::pin(tools.finish()).await?;
                return Err(e);
            }
        };

        let lost_lease = lease.as_ref().map(|lease| lease.lost.clone());
        let lease_token = lease.as_ref().map(|lease| lease.token);
        let lease_run = lease.as_ref().map(|l| l.run.clone());
        let lease_lost = || {
            lost_lease
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled)
        };
        if let (Some(_), Some(control), Some(token)) = (&spec, &control, lease_token) {
            control.bind_worker_lease(epoch, token)?;
        }
        let publish = |event: WorkerEvent<'_>| {
            if owns() && !local_cancel.is_cancelled() {
                if let (Some(run), Some(token)) = (lease_run.as_deref(), lease_token) {
                    let _ = super::checkpoint::worker_store(&self.data_home)
                        .write(workspace, |tx| {
                            tx.worker_progress(run, epoch, token, &event)
                        });
                    return;
                }
                if matter_id.is_some() {
                    return;
                }
                self.emit_event(workspace, "session_progress", session, json!({
                    "runId":plan_id, "attemptId":frozen.attempt_id, "followUpEpoch":epoch, "workerEvent":event,
                }));
            }
        };
        let mut observe = |event| match event {
            WorkerObservation::Text(text) => {
                if spec.is_some() {
                    let limit = peer_store::MAX_MATTER_ARTIFACT_BYTES as usize;
                    report_bytes = report_bytes.saturating_add(text.len());
                    if report_bytes <= limit {
                        content.push_str(&text);
                    } else {
                        output_exceeded_limit = true;
                        content.clear();
                    }
                } else {
                    content.push_str(crate::runner::clip_utf8_bytes(
                        &crate::redact_shell_output(&text),
                        64_000_usize.saturating_sub(content.len()),
                    ));
                }
                let now = std::time::Instant::now();
                if !text.is_empty()
                    && last_text
                        .is_none_or(|last| now.duration_since(last) >= Duration::from_millis(500))
                {
                    last_text = Some(now);
                    let preview = crate::redact_shell_output(&content);
                    publish(WorkerEvent::Text {
                        preview: crate::runner::clip_utf8_bytes(&preview, 1024),
                    });
                }
            }
            WorkerObservation::Tool { id, name, state } => {
                if state == "running" {
                    tool_calls = tool_calls.saturating_add(1);
                }
                let step = crate::sha256_hex(id.as_bytes());
                let state = match state.as_str() {
                    "running" | "completed" | "failed" | "cancelled" => state.as_str(),
                    _ => "running",
                };
                if state == "cancelled" && cancelled_steps.len() < 128 {
                    cancelled_steps.insert(step.clone());
                }
                if state == "completed" {
                    denials.retain(|(id, _)| id.as_deref() != Some(step.as_str()));
                }
                let name = crate::redact_shell_output(&name);
                publish(WorkerEvent::Tool {
                    step_id: &step,
                    name: crate::runner::clip_utf8_bytes(&name, 120),
                    state,
                });
            }
            WorkerObservation::PermissionDenied { id, denial } => {
                let step = id.map(|id| crate::sha256_hex(id.as_bytes()));
                if denials.len() < 32 && !denials.iter().any(|(id, _)| *id == step) {
                    denials.push((step.clone(), json!({"stepId":step,"denial":denial})));
                }
            }
            WorkerObservation::ProtocolTerminal(reason) => protocol_stop = Some(reason),
            WorkerObservation::Thinking(_) => {}
        };
        let mut last_frozen = None;
        let mut freeze = |identity: &RuntimeFrozenIdentity, session_ref: &str| {
            let _transition = self.transition_lock().map_err(|error| error.code)?;
            let mut latest = self.read_plan(plan_id).map_err(|error| error.code)?;
            if !owns()
                || local_cancel.is_cancelled()
                || access.snapshot().ok() != Some(policy)
                || latest["delegationOrigin"]["phase"] != "running"
                || latest["deliveryBinding"] != *binding
            {
                return Err("runtime_authority_changed");
            }
            Self::check_episode_generation(plan, &latest).map_err(|error| error.code)?;
            if let (Some(matter), Some(token)) = (matter_id, lease_token)
                && crate::matter::beat_external_lease(
                    &self.data_home,
                    workspace,
                    matter,
                    lease_run.as_deref().ok_or("runtime_authority_changed")?,
                    token,
                )
                .is_err()
            {
                if let Some(lost) = &lost_lease {
                    lost.cancel();
                }
                local_cancel.cancel();
                return Err("runtime_checkout_unverified");
            }
            latest["delegationOrigin"]["runtimeAdmission"] = json!({
                "identity":identity,"generation":generation,"epoch":epoch,
            });
            latest["delegationOrigin"]["workerConversationId"] = json!(session);
            self.write_plan(&latest).map_err(|error| error.code)?;
            if let Some(matter) = origin["matterId"].as_str() {
                crate::matter::remember_external_session(
                    &self.data_home,
                    matter,
                    session,
                    session_ref,
                )
                .map_err(|_| "matter_worker_session_record_failed")?;
            }
            last_frozen = Some(identity.clone());
            Ok(())
        };
        let transport = WorkerTransport {
            home: &self.data_home,
            cwd,
            instance: &instance,
            binding: &selection.binding,
            permissions,
            resume,
            unknown_outcome: false,
        };
        tools.retain_worker_checkout_on_drop();
        if let Some(lease) = &mut lease {
            lease.retain();
        }
        let result = observer
            .observe(launch.run(transport.run(
                &bridge,
                WorkerEpisode {
                    tools: Some(&mut tools),
                    identity: frozen.clone(),
                    transcript: transcript(),
                    prompt: &prompt,
                    prompt_without_control:
                        without_control.as_ref().map(|result| {
                            result.as_ref().map(String::as_str).map_err(|error| *error)
                        }),
                    cancel: &local_cancel,
                    authority: &authority,
                    freeze: &mut freeze,
                    observe: &mut observe,
                },
            )))
            .await;
        let receipt = last_frozen
            .as_ref()
            .map(|identity| transcript().receipt(identity))
            .transpose();
        let unconfirmed = match &receipt {
            Ok(Some(Some(row))) => row["phase"] != "terminal" || row["status"] == "effect_unknown",
            Ok(Some(None)) | Err(_) => true,
            Ok(None) => false,
        };
        if unconfirmed
            || lease_lost() && last_frozen.is_some()
            || result
                .as_ref()
                .is_err_and(|error| *error == "runtime_stop_unconfirmed")
        {
            drop(tools);
            return self.retain_external_unknown(plan, workspace, session, owns);
        }
        if Box::pin(tools.finish()).await.is_err() || lease_lost() && last_frozen.is_some() {
            return self.retain_external_unknown(plan, workspace, session, owns);
        }
        if let Some(lease) = &mut lease {
            lease.retain = false;
        }
        if lease_lost() {
            return Err(WorkerCheckoutFailure::LeaseChanged.into());
        }
        self.worker_effects_settled(plan);
        let report_rejected = spec.is_some()
            && (output_exceeded_limit
                || (!content.trim().is_empty()
                    && crate::matter::spec_files::validate_artifact_text(&content, "reportBody")
                        .is_err()));
        if report_rejected {
            content.clear();
        }
        let mut result = match result {
            Ok(WorkerCompletion::Completed) => outcome("completed", content, tool_calls, None),
            Ok(WorkerCompletion::Cancelled) => {
                outcome("cancelled", content, tool_calls, Some("CANCELLED"))
            }
            Ok(WorkerCompletion::Failed) => {
                outcome("failed", content, tool_calls, Some("runtime_turn_failed"))
            }
            Err(error) => {
                let mut result = outcome("failed", content, tool_calls, Some(error));
                if last_frozen.is_none() {
                    result.stop["failureStage"] = json!("launch");
                }
                result
            }
        };
        if !denials.is_empty() || protocol_stop.is_some() {
            result.stop["workerDiagnostic"] = json!({
                "permissionDenials":denials.into_iter().map(|(_, denial)| denial).collect::<Vec<_>>(),
                "cancelledToolSteps":cancelled_steps.len(),
                "stopReason":protocol_stop,
            });
        }
        if result.status == "completed" && matter_id.is_some() {
            result.stop["deliveryReportBytes"] = json!(report_bytes);
            let _transition = self.transition_lock()?;
            let mut latest = self.read_plan(plan_id)?;
            Self::check_episode_generation(plan, &latest)?;
            if !authority() || latest["delegationOrigin"]["phase"] != "running" {
                return Err(ProjectError::code("runtime_authority_changed"));
            }
            latest["deliveryToolCount"] = json!(result.tool_calls);
            let submission = crate::matter::auto_submit_external_bound(
                &self.data_home,
                &latest,
                &result.content,
                lease_token.map(|token| (workspace, token)),
            );
            let reason = match submission {
                Ok(crate::matter::ExternalDelivery::WaitingForReply(event)) => {
                    // Keep the question and run transition under the same
                    // supervisor guard used to queue an incoming reply.
                    latest["delegationOrigin"]["matterWaitEventId"] = json!(event);
                    latest["delegationOrigin"]["phase"] = json!("waiting_agent");
                    latest["delegationOrigin"]["workerConversationId"] = json!(session);
                    latest["delegationOrigin"]["lastWorkerOutput"] = json!(result.content);
                    latest["delegationOrigin"]["workerDiagnostic"] =
                        result.stop["workerDiagnostic"].clone();
                    let turns = latest["delegationOrigin"]["workerTurnsUsed"]
                        .as_u64()
                        .unwrap_or(0)
                        .saturating_add(result.tool_calls as u64);
                    latest["delegationOrigin"]["workerTurnsUsed"] = json!(turns);
                    latest["runner"]["status"] = json!("blocked");
                    latest["runner"]["blockedReason"] = json!("waiting_parent_agent");
                    latest["updatedAt"] = json!(now_iso());
                    if let Err(reason) = crate::matter::spec_files::record_external_worker_diff(
                        &self.data_home,
                        workspace,
                        &mut latest,
                    ) {
                        latest["delegationOrigin"]["diffError"] = json!(reason);
                    }
                    // Only the authoritative native terminal may release this
                    // execution and publish its question to the parent.
                    if !matches!(receipt,Ok(Some(Some(ref row))) if row["phase"]=="terminal" && row["status"]=="completed")
                    {
                        if let Some(held) = &mut lease {
                            held.retain();
                        }
                        return Err(ProjectError::code("OUTCOME_UNKNOWN"));
                    }
                    self.park_question(
                        &mut latest,
                        lease_token.ok_or_else(|| ProjectError::code("LEASE_REQUIRED"))?,
                        &event,
                        &Value::Null,
                    )?;
                    drop(lease);
                    result.status = "waiting_agent";
                    result.stop["status"] = json!("waiting_agent");
                    result.stop["matterWaitEventId"] = json!(event);
                    return Ok(result);
                }
                Ok(crate::matter::ExternalDelivery::Missing) if report_rejected => {
                    Some(if output_exceeded_limit {
                        "matter_delivery_report_too_large"
                    } else {
                        "matter_delivery_report_rejected"
                    })
                }
                Ok(crate::matter::ExternalDelivery::Missing) => Some("missing_delivery"),
                Ok(_) => None,
                Err(crate::matter::MatterError::Rejected(code)) => Some(code),
                Err(_) => Some("matter_delivery_write_failed"),
            };
            if let Some(reason) = reason {
                if matches!(reason, "error_stub_rejected" | "delivery_error_suspected") {
                    latest["deliveryValidity"] = json!(reason);
                    latest.as_object_mut().unwrap().remove("deliveryToolCount");
                    self.write_plan(&latest)?;
                    result.content.clear();
                }
                result.status = "failed";
                result.stop["status"] = json!("failed");
                result.stop["error"] = json!("matter_delivery_persist_failed");
                result.stop["failureReasonCode"] = json!(reason);
                result.failure_detail =
                    Some("The worker's delivery could not be published by the host.".into());
            }
        }
        *held_lease = lease;
        Ok(result)
    }

    fn retain_external_unknown(
        &self,
        plan: &Value,
        workspace: &str,
        session: &str,
        owns: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<EpisodeOutcome, ProjectError> {
        let _transition = self.transition_lock()?;
        let plan_id = plan["planId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?;
        let mut latest = self.read_plan(plan_id)?;
        Self::check_episode_generation(plan, &latest)?;
        if !owns() {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        if latest["delegationOrigin"]["phase"] != "running" {
            return Err(ProjectError::code("session_state_changed"));
        }
        mark_unknown(&mut latest);
        if latest["delegationOrigin"]["matterId"].is_string() {
            self.persist_matter_terminal(&mut latest, None)?;
        } else {
            self.write_plan(&latest)?;
            self.emit_event(
                workspace,
                "worker_runtime_outcome_unknown",
                session,
                json!({"runId":plan_id}),
            );
        }
        Ok(outcome(
            "awaiting_outcome",
            String::new(),
            0,
            Some("execution_outcome_unknown"),
        ))
    }
}

fn cancelled_start(lease_lost: bool) -> ProjectError {
    if lease_lost {
        WorkerCheckoutFailure::LeaseChanged.into()
    } else {
        ProjectError::code("CANCELLED")
    }
}

pub(super) struct WorkerRunLease {
    home: std::path::PathBuf,
    scope: String,
    run: String,
    token: i64,
    lost: CancellationToken,
    heartbeat: tokio::task::JoinHandle<()>,
    retain: bool,
}

impl WorkerRunLease {
    pub(super) fn token(&self) -> Option<i64> {
        (!self.lost.is_cancelled()).then_some(self.token)
    }
    pub(super) fn new(
        home: &Path,
        scope: &str,
        matter: &str,
        run: &str,
        token: i64,
        cancel: &CancellationToken,
    ) -> Self {
        let lost = CancellationToken::new();
        let cancel = cancel.clone();
        let heartbeat_lost = lost.clone();
        let (beat_home, beat_scope, beat_matter, beat_run) = (
            home.to_owned(),
            scope.to_owned(),
            matter.to_owned(),
            run.to_owned(),
        );
        let heartbeat = spawn_lease_heartbeat(heartbeat_lost, cancel, move || {
            crate::matter::beat_external_lease(
                &beat_home,
                &beat_scope,
                &beat_matter,
                &beat_run,
                token,
            )
            .is_ok()
        });
        Self {
            home: home.to_owned(),
            scope: scope.to_owned(),
            run: run.to_owned(),
            token,
            lost,
            heartbeat,
            retain: false,
        }
    }

    fn retain(&mut self) {
        self.retain = true;
    }
}

impl Drop for WorkerRunLease {
    fn drop(&mut self) {
        self.heartbeat.abort();
        if !self.retain {
            let _ = crate::matter::release_external_lease(
                &self.home,
                &self.scope,
                &self.run,
                self.token,
            );
        }
    }
}

fn spawn_lease_heartbeat(
    lost: CancellationToken,
    cancel: CancellationToken,
    mut beat: impl FnMut() -> bool + Send + 'static,
) -> tokio::task::JoinHandle<()> {
    let period = Duration::from_secs(30);
    let first_beat = tokio::time::Instant::now() + period;
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval_at(first_beat, period);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                biased;
                _=cancel.cancelled()=>break,
                _=ticker.tick()=>{}
            }
            if !beat() {
                lost.cancel();
                cancel.cancel();
                break;
            }
        }
    })
}

fn filter_worker_bridge_capabilities(
    capabilities: &[String],
    profile_allowlist: &[String],
    read_only: bool,
) -> Vec<String> {
    capabilities
        .iter()
        .filter(|capability| {
            profile_allowlist.contains(capability)
                && (!read_only || capability.as_str() == "local.file.read")
        })
        .cloned()
        .collect()
}

pub(super) fn mark_unknown(plan: &mut Value) {
    plan["status"] = json!("paused");
    plan["delegationOrigin"]["phase"] = json!("awaiting_outcome");
    plan["delegationOrigin"]["runtimeOutcome"] = json!("unknown");
    plan["runner"]["status"] = json!("blocked");
    plan["runner"]["blockedReason"] = json!("execution_outcome_unknown");
    plan["updatedAt"] = json!(now_iso());
}

fn outcome(
    status: &'static str,
    content: String,
    tool_calls: usize,
    error: Option<&'static str>,
) -> EpisodeOutcome {
    EpisodeOutcome {
        status,
        content,
        tool_calls,
        stop: json!({"status":status,"error":error}),
        failure_detail: None,
        usage: peer_runtime::usage_accounting::RuntimeUsageAccounting::default().snapshot(),
        lifetime_usage: None,
        context_accounting: json!({}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peer_protocol::runtime_harness::RuntimeKind;

    #[tokio::test(start_paused = true)]
    async fn matter_worker_heartbeat_covers_slow_preparation_and_cancels_on_fence_loss() {
        let temp = tempfile::tempdir().unwrap();
        let store = peer_store::matter::MatterStore::new(temp.path());
        let workspace = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(temp.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host.bind_workspace(workspace.path(), None).unwrap();
        let scope = entry.workspace_id;
        host.ensure_lease(&scope).unwrap();
        let parent = host.logical_main(&profile).unwrap();
        let opened=crate::matter::MatterService::new(temp.path()).dispatch_supervised(host.supervisor(),&crate::matter::LiveDispatch{
            scope:&scope,workspace:workspace.path(),conversation_id:&parent,anchors:&["input".into()],holds_lease:true},
            &json!({"operationId":"heartbeat","title":"Lease fixture","goal":"Watch progress","doneMeans":"Report collected","deliveryContract":"research_report","specBody":"Watch progress during execution.","isolation":"none"})).unwrap();
        let run = opened["runId"].as_str().unwrap();
        let matter = opened["matterId"].as_str().unwrap();
        let start = chrono::Utc::now().timestamp_millis();
        assert_eq!(store.reclaim_expired_run_leases(start).unwrap(), 0);
        let lease = store
            .acquire_worker_run_lease(&scope, matter, run, 0, start)
            .unwrap();
        let worker_scope = scope.clone();
        let worker_run = run.to_owned();
        let local_cancel = CancellationToken::new();
        let lost = CancellationToken::new();
        let started = tokio::time::Instant::now();
        let token = lease.fencing_token;
        let data_home = temp.path().to_owned();
        let (beats, mut observed) = tokio::sync::mpsc::unbounded_channel();
        let task = spawn_lease_heartbeat(lost.clone(), local_cancel.clone(), move || {
            let at = start + started.elapsed().as_millis() as i64;
            let beat = peer_store::matter::MatterStore::new(&data_home)
                .heartbeat_run_lease(&worker_scope, &worker_run, token, at)
                .is_ok();
            let _ = beats.send((at, beat));
            beat
        });
        for sec in [start + 30_000, start + 60_000, start + 90_000] {
            tokio::time::advance(Duration::from_secs(30)).await;
            assert_eq!(observed.recv().await, Some((sec, true)));
            assert_eq!(store.reclaim_expired_run_leases(sec).unwrap(), 0);
            assert!(!local_cancel.is_cancelled());
        }
        // A stale fencing token must stop the executor on the first failed beat.
        store
            .release_run_lease(&scope, run, token, start + 90_001)
            .unwrap();
        assert!(
            store
                .acquire_worker_run_lease(&scope, matter, run, 0, start + 90_002)
                .is_err()
        );
        tokio::time::advance(Duration::from_secs(30)).await;
        assert_eq!(observed.recv().await, Some((start + 120_000, false)));
        task.await.unwrap();
        assert!(lost.is_cancelled());
        assert!(local_cancel.is_cancelled());
    }

    #[test]
    fn codex_write_worker_retains_edit_and_shell_capabilities_while_readonly_stays_read_only() {
        let bridge = WorkerBridge::new(RuntimeKind::Codex).unwrap();
        let (projected, _) = bridge.projection();
        let write_allowlist = vec![
            "local.file.read".to_owned(),
            "local.file.edit".to_owned(),
            "local.shell.exec".to_owned(),
        ];
        let write_caps = filter_worker_bridge_capabilities(&projected, &write_allowlist, false);
        assert!(write_caps.iter().any(|cap| cap == "local.file.edit"));
        assert!(write_caps.iter().any(|cap| cap == "local.shell.exec"));

        let readonly_caps = filter_worker_bridge_capabilities(&projected, &write_allowlist, true);
        assert!(readonly_caps.iter().all(|cap| cap == "local.file.read"));
        assert!(readonly_caps.is_empty());
    }
}
