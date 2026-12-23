use super::*;
use peer_protocol::project_matter::WorkerCheckoutFailure;
use peer_protocol::projection::OverflowArtifactRef;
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
use std::collections::{HashSet, VecDeque};

pub(super) fn external(plan: &Value) -> bool {
    matches!(
        plan["delegationOrigin"]["workerRuntimeSelection"]["binding"]["kind"].as_str(),
        Some("codex" | "claude_code" | "acp")
    )
}

/// Shared cancellation/interruption taxonomy for both built-in Peer Core and
/// external workers. Unknown causes are never fabricated as `user_cancelled`.
pub(super) fn classify_worker_cancel_cause(raw: Option<&str>) -> &'static str {
    match raw.map(str::trim) {
        Some("user_cancelled" | "user_cancel") => "user_cancelled",
        Some("matter handoff" | "host_handoff_replaced") => "host_handoff_replaced",
        Some("host_shutdown") => "host_shutdown",
        Some("host_lease_takeover") => "host_lease_takeover",
        Some("lease_lost") => "lease_lost",
        Some("authority_changed" | "runtime_authority_changed") => "authority_changed",
        Some("policy_revoked") => "policy_revoked",
        Some("watcher_lost") => "watcher_lost",
        Some("authority_check_unavailable") => "authority_check_unavailable",
        Some("approval_interleaved" | "runtime_approval_interleaved") => "approval_interleaved",
        Some("approval_expired" | "runtime_approval_expired") => "approval_expired",
        Some("engine_interrupted") => "engine_interrupted",
        _ => "engine_interrupted",
    }
}

pub(super) fn resolve_worker_cancel_cause(
    lease_lost: bool,
    plan_reason: Option<&str>,
) -> &'static str {
    if lease_lost {
        "lease_lost"
    } else {
        classify_worker_cancel_cause(
            peer_runtime::harness::worker::current_worker_cancel_cause().or(plan_reason),
        )
    }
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

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run_external_worker(
        &self,
        plan: &Value,
        binding_ids: (&str, &str),
        held_lease: &mut Option<WorkerRunLease>,
        permission: &mut impl PermissionInput,
        output: Option<&mut dyn peer_runtime::conversation_host::ConversationOutput>,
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
        if !read_only && policy.0 == peer_protocol::LocalAccessLevel::RestrictedLocal {
            return Err(ProjectError::code("write_not_authorized"));
        }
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
            control_fingerprint: None,
            run_runtime_kind: instance.kind(),
            runtime_instance_id: instance.instance.settings.instance_id.clone(),
            manifest_id: Some(selection.manifest_id),
            instance_config_fingerprint: Some(selection.fingerprint),
            model_provider_id: None,
            model: selection.binding.model.clone(),
            effort: selection.binding.effort.clone(),
            fast_mode: selection.binding.fast_mode,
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
        let mut runtime = NativeConversationRuntime::new(&self.data_home, access.clone())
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
        if let Some(origin_ws) = plan["originWorkspacePath"].as_str() {
            runtime = runtime.with_verified_read_root(Path::new(origin_ws));
        }
        if !read_only
            && permissions == RuntimePermissionTranslator::FullAccess
            && !self.is_managed_bot_workspace(
                workspace,
                plan["originWorkspacePath"]
                    .as_str()
                    .map(Path::new)
                    .or(Some(cwd)),
            )
        {
            runtime = runtime.with_external_non_protected_reads(true);
        }
        let owns_check = || -> peer_runtime::harness::AuthorityCheck {
            use peer_runtime::harness::AuthorityCheck;
            if let Some(hub) = self.parent_coordination.as_ref() {
                hub.check_generation(workspace, &host_epoch)
            } else if owns() {
                AuthorityCheck::Valid
            } else {
                AuthorityCheck::DowngradedOrReplaced("host_lease_takeover")
            }
        };
        let check_bot_authority = || -> peer_runtime::harness::AuthorityCheck {
            use peer_runtime::harness::AuthorityCheck;
            match owns_check() {
                AuthorityCheck::Valid => {}
                other => return other,
            }
            match access.snapshot() {
                Ok((current_level, _)) => {
                    if peer_runtime::conversation_host::access_level_rank(current_level)
                        < peer_runtime::conversation_host::access_level_rank(policy.0)
                    {
                        AuthorityCheck::DowngradedOrReplaced("policy_revoked")
                    } else {
                        AuthorityCheck::Valid
                    }
                }
                Err(err) if err.0 == "access_identity_invalid" => {
                    AuthorityCheck::DowngradedOrReplaced("policy_revoked")
                }
                Err(_) => AuthorityCheck::TransientError("authority_check_unavailable"),
            }
        };
        // Never include `!local_cancel.is_cancelled()` in `authority`: external
        // cancellation causes (`host_shutdown`, `lease_lost`, `user_cancelled`,
        // `host_handoff_replaced`) must exit via `episode.cancel` without being
        // hijacked as `authority_changed`.
        let authority = || {
            !matches!(
                check_bot_authority(),
                peer_runtime::harness::AuthorityCheck::DowngradedOrReplaced(_)
            )
        };
        let task_commit = (!read_only
            && is_worktree
            && plan["deliveryBinding"]["executionIsolation"] == "worktree"
            && capabilities.allowlist.iter().any(|capability| {
                matches!(capability.as_str(), "local.file.write" | "local.file.edit")
            }))
        .then(|| {
            crate::worktree::TaskCommitProvider::new(
                self.worktrees.clone(),
                plan["deliveryBinding"].clone(),
                &frozen,
            )
        });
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
            task_commit,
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
        frozen.control_fingerprint = control.as_ref().and_then(|c| c.fingerprint.clone());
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
        let canonical_run_id = crate::matter::spec_files::canonical_matter_run_id(plan)
            .unwrap_or(session)
            .to_owned();
        let mut report_accumulator = spec.is_some().then(|| {
            ExternalReportAccumulator::new(
                &self.data_home,
                matter_id,
                &canonical_run_id,
                epoch,
                peer_store::MAX_MATTER_ARTIFACT_BYTES as usize,
            )
        });
        let mut non_spec_content = String::new();
        let mut tool_calls = 0_usize;
        let mut observed_tool_ids = HashSet::<String>::new();
        let mut last_text = None::<std::time::Instant>;
        let mut denials = Vec::<(Option<String>, Value)>::new();
        let mut cancelled_steps = std::collections::BTreeSet::<String>::new();
        let mut protocol_stop = None;
        selection.binding.instance_id = Some(frozen.runtime_instance_id.clone());
        let resume_choice = matter_id.and_then(|matter| {
            crate::matter::external_resume(
                &self.data_home,
                workspace,
                matter,
                session,
                frozen.control_fingerprint.as_deref(),
            )
            .ok()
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
                    prompt.push_str(&crate::runtime_binding::sanitize_bridge_field(
                        &crate::redact_shell_output(&events),
                    ));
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
                if control.mode == peer_runtime::harness::ControlSurfaceMode::CliFirst
                    && control.has_matter_submit()
                {
                    spec.cli_prompt_for_binding(is_worktree)
                } else {
                    spec.mcp_prompt_for_binding(control.has_matter_submit(), is_worktree)
                },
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
        let mut output = output;
        if let Some(out) = output.as_deref_mut() {
            out.bind_message(
                &format!("external-worker-{}", frozen.attempt_id),
                Some(frozen.turn_id.as_str()),
            );
            let _ = out
                .publish(
                    peer_runtime::conversation_host::ConversationEvent::Started {
                        conversation_id: session,
                    },
                )
                .await;
        }
        let stream_started_at = std::time::Instant::now();
        let mut streamed_chars = 0_usize;
        let mut last_phase_notify = None::<std::time::Instant>;
        let (stream_tx, mut stream_rx) =
            tokio::sync::mpsc::unbounded_channel::<ExternalStreamEvent>();
        let mut stream_prepared_tools = HashSet::<String>::new();
        let mut transcript_builder = ExternalTranscriptBuilder::new();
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
        let mut last_frozen = None;
        let mut freeze = |identity: &RuntimeFrozenIdentity, session_ref: &str| {
            let _transition = self.transition_lock().map_err(|error| error.code)?;
            let mut latest = self.read_plan(plan_id).map_err(|error| error.code)?;
            if local_cancel.is_cancelled() {
                return Err("CANCELLED");
            }
            if matches!(
                check_bot_authority(),
                peer_runtime::harness::AuthorityCheck::DowngradedOrReplaced(_)
            ) || latest["delegationOrigin"]["phase"] != "running"
                || latest["deliveryBinding"] != *binding
            {
                return Err("policy_revoked");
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
                    identity.control_fingerprint.as_deref(),
                )
                .map_err(|_| "matter_worker_session_record_failed")?;
            }
            last_frozen = Some(identity.clone());
            Ok(())
        };
        let transport = WorkerTransport {
            home: &self.data_home,
            cwd,
            primary: binding["repoRoot"]
                .as_str()
                .or_else(|| binding["targetWorkspacePath"].as_str())
                .map(Path::new),
            instance: &instance,
            binding: &selection.binding,
            permissions,
            resume,
            unknown_outcome: false,
            attachment_root: peer_runtime::providers::canonical_attachment_files_root(
                &self.data_home,
                workspace,
            ),
        };
        tools.retain_worker_checkout_on_drop();
        if let Some(lease) = &mut lease {
            lease.retain();
        }
        let attempt_id = frozen.attempt_id.clone();
        let (result, ()) = tokio::join!(
            async {
                let mut observe = |event| match event {
                    WorkerObservation::Text(text) => {
                        if let Some(accumulator) = report_accumulator.as_mut() {
                            accumulator.push(&text);
                        } else {
                            non_spec_content.push_str(crate::runner::clip_utf8_bytes(
                                &crate::redact_shell_output(&text),
                                64_000_usize.saturating_sub(non_spec_content.len()),
                            ));
                        }
                        if !text.is_empty() {
                            let redacted =
                                peer_store::memory_markdown::redact_credential_text(&text);
                            if !redacted.is_empty() {
                                transcript_builder.push_text(&redacted);
                                let _ = stream_tx.send(ExternalStreamEvent::Text(redacted));
                            }
                            streamed_chars = streamed_chars.saturating_add(text.chars().count());
                            let now = std::time::Instant::now();
                            if last_phase_notify.is_none_or(|last| {
                                now.duration_since(last) >= Duration::from_millis(250)
                            }) {
                                last_phase_notify = Some(now);
                                peer_runtime::model::notify_phase(
                                    peer_runtime::model::RequestPhase::Streaming {
                                        chars: streamed_chars,
                                        elapsed_ms: stream_started_at.elapsed().as_millis() as u64,
                                    },
                                );
                            }
                            if last_text.is_none_or(|last| {
                                now.duration_since(last) >= Duration::from_millis(500)
                            }) {
                                last_text = Some(now);
                                let preview_source = report_accumulator.as_ref().map_or(
                                    non_spec_content.as_str(),
                                    ExternalReportAccumulator::live_preview_text,
                                );
                                let preview = crate::redact_shell_output(preview_source);
                                publish(WorkerEvent::Text {
                                    preview: crate::runner::clip_utf8_bytes(&preview, 1024),
                                });
                            }
                        }
                    }
                    WorkerObservation::Thinking(thinking) => {
                        if !thinking.is_empty() {
                            let redacted =
                                peer_store::memory_markdown::redact_credential_text(&thinking);
                            if !redacted.is_empty() {
                                transcript_builder.push_thinking(&redacted);
                                let _ = stream_tx.send(ExternalStreamEvent::Thinking(redacted));
                            }
                            streamed_chars =
                                streamed_chars.saturating_add(thinking.chars().count());
                            let now = std::time::Instant::now();
                            if last_phase_notify.is_none_or(|last| {
                                now.duration_since(last) >= Duration::from_millis(250)
                            }) {
                                last_phase_notify = Some(now);
                                peer_runtime::model::notify_phase(
                                    peer_runtime::model::RequestPhase::Streaming {
                                        chars: streamed_chars,
                                        elapsed_ms: stream_started_at.elapsed().as_millis() as u64,
                                    },
                                );
                            }
                        }
                    }
                    WorkerObservation::Tool {
                        id,
                        name,
                        state,
                        summary,
                    } => {
                        if state == "running" && observed_tool_ids.insert(id.clone()) {
                            tool_calls = tool_calls.saturating_add(1);
                        }
                        let step = crate::sha256_hex(id.as_bytes());
                        let raw_state = state.as_str();
                        let event_state = match raw_state {
                            "running" | "completed" | "failed" | "cancelled" => raw_state,
                            "denied" => "failed",
                            _ => "running",
                        };
                        if event_state == "cancelled" && cancelled_steps.len() < 128 {
                            cancelled_steps.insert(step.clone());
                        }
                        if event_state == "completed" {
                            denials.retain(|(id, _)| id.as_deref() != Some(step.as_str()));
                        }
                        let redacted_name = crate::redact_shell_output(&name);
                        let clipped_name =
                            crate::runner::clip_utf8_bytes(&redacted_name, 120).to_owned();
                        let redacted_summary = summary
                            .as_deref()
                            .map(crate::redact_shell_output)
                            .map(|s| crate::runner::clip_utf8_bytes(&s, 240).to_owned())
                            .filter(|s| !s.is_empty());
                        let args = redacted_summary
                            .as_deref()
                            .map(|s| json!({ "summary": s }))
                            .unwrap_or_else(|| json!({}));
                        if event_state == "running" {
                            last_phase_notify = None;
                            peer_runtime::model::notify_phase(
                                peer_runtime::model::RequestPhase::ExecutingTool,
                            );
                            if stream_prepared_tools.insert(id.clone()) {
                                transcript_builder.tool_prepared(&id, &clipped_name, &args);
                                let _ = stream_tx.send(ExternalStreamEvent::ToolPrepared {
                                    id: id.clone(),
                                    tool: clipped_name.clone(),
                                    args,
                                });
                            }
                        } else {
                            if stream_prepared_tools.insert(id.clone()) {
                                transcript_builder.tool_prepared(&id, &clipped_name, &args);
                                let _ = stream_tx.send(ExternalStreamEvent::ToolPrepared {
                                    id: id.clone(),
                                    tool: clipped_name.clone(),
                                    args,
                                });
                            }
                            let mut settled = json!({
                                "status": raw_state,
                                "tool": clipped_name,
                            });
                            if let Some(ref s) = redacted_summary {
                                settled["summary"] = json!(s);
                            }
                            transcript_builder.tool_settled(&id, &settled);
                            let _ = stream_tx.send(ExternalStreamEvent::ToolSettled {
                                id: id.clone(),
                                result: settled,
                            });
                            last_phase_notify = Some(std::time::Instant::now());
                            peer_runtime::model::notify_phase(
                                peer_runtime::model::RequestPhase::Streaming {
                                    chars: streamed_chars,
                                    elapsed_ms: stream_started_at.elapsed().as_millis() as u64,
                                },
                            );
                        }
                        publish(WorkerEvent::Tool {
                            step_id: &step,
                            name: &clipped_name,
                            state: event_state,
                        });
                    }
                    WorkerObservation::ToolFact(fact) => {
                        if observed_tool_ids.insert(fact.tool_call_id.clone()) {
                            tool_calls = tool_calls.saturating_add(1);
                        }
                        let redacted_tool = crate::redact_shell_output(&fact.tool_name);
                        let clipped_tool =
                            crate::runner::clip_utf8_bytes(&redacted_tool, 120).to_owned();
                        let summary = crate::redact_shell_output(&fact.summary);
                        let preview = fact
                            .output_preview
                            .as_deref()
                            .map(crate::redact_shell_output);
                        let redacted_paths: Vec<String> = fact
                            .touched_paths
                            .iter()
                            .map(|p| crate::redact_shell_output(p))
                            .collect();
                        let _ = peer_store::ToolProvenance::new(&self.data_home).append_external(
                            &peer_store::ExternalToolProvenanceRecord {
                                conversation_id: session,
                                plan_id: Some(plan_id),
                                stream_id: Some(&attempt_id),
                                tool_call_id: &fact.tool_call_id,
                                tool_name: &clipped_tool,
                                capability_id: &fact.capability_id,
                                status: fact.status.as_str(),
                                summary: &summary,
                                exit_code: fact.exit_code,
                                body_preview: preview.as_deref(),
                                touched_paths: &redacted_paths,
                            },
                        );
                        if stream_prepared_tools.insert(fact.tool_call_id.clone()) {
                            let args = if summary.is_empty() {
                                json!({})
                            } else {
                                json!({ "summary": crate::runner::clip_utf8_bytes(&summary, 240) })
                            };
                            transcript_builder.tool_prepared(
                                &fact.tool_call_id,
                                &clipped_tool,
                                &args,
                            );
                            let _ = stream_tx.send(ExternalStreamEvent::ToolPrepared {
                                id: fact.tool_call_id.clone(),
                                tool: clipped_tool.clone(),
                                args,
                            });
                        }
                        let mut settled = json!({
                            "status": fact.status.as_str(),
                            "tool": clipped_tool,
                            "summary": crate::runner::clip_utf8_bytes(&summary, 240),
                        });
                        if let Some(code) = fact.exit_code {
                            settled["exitCode"] = json!(code);
                        }
                        if let Some(ref preview_text) = preview {
                            settled["outputPreview"] =
                                json!(crate::runner::clip_utf8_bytes(preview_text, 1024));
                        }
                        if !redacted_paths.is_empty() {
                            settled["touchedPaths"] = json!(redacted_paths);
                        }
                        transcript_builder.tool_settled(&fact.tool_call_id, &settled);
                        let _ = stream_tx.send(ExternalStreamEvent::ToolSettled {
                            id: fact.tool_call_id,
                            result: settled,
                        });
                        last_phase_notify = Some(std::time::Instant::now());
                        peer_runtime::model::notify_phase(
                            peer_runtime::model::RequestPhase::Streaming {
                                chars: streamed_chars,
                                elapsed_ms: stream_started_at.elapsed().as_millis() as u64,
                            },
                        );
                    }
                    WorkerObservation::PermissionDenied { id, denial } => {
                        let step = id.map(|id| crate::sha256_hex(id.as_bytes()));
                        if denials.len() < 32 && !denials.iter().any(|(id, _)| *id == step) {
                            denials.push((step.clone(), json!({"stepId":step,"denial":denial})));
                        }
                    }
                    WorkerObservation::ProtocolTerminal(reason) => protocol_stop = Some(reason),
                };
                let res = observer
                    .observe(launch.run(transport.run(
                        &bridge,
                        WorkerEpisode {
                            tools: Some(&mut tools),
                            identity: frozen.clone(),
                            transcript: transcript(),
                            prompt: &prompt,
                            prompt_without_control: without_control.as_ref().map(|result| {
                                result.as_ref().map(String::as_str).map_err(|error| *error)
                            }),
                            cancel: &local_cancel,
                            authority: &authority,
                            authority_check: Some(&check_bot_authority),
                            freeze: &mut freeze,
                            observe: &mut observe,
                        },
                    )))
                    .await;
                drop(stream_tx);
                res
            },
            async {
                while let Some(event) = stream_rx.recv().await {
                    if let Some(out) = output.as_deref_mut() {
                        match event {
                            ExternalStreamEvent::Text(delta) => {
                                let _ = out
                                    .publish(
                                        peer_runtime::conversation_host::ConversationEvent::AssistantDelta(&delta),
                                    )
                                    .await;
                            }
                            ExternalStreamEvent::Thinking(delta) => {
                                let _ = out
                                    .publish(
                                        peer_runtime::conversation_host::ConversationEvent::ThinkingDelta(&delta),
                                    )
                                    .await;
                            }
                            ExternalStreamEvent::ToolPrepared { id, tool, args } => {
                                let _ = out
                                    .publish(
                                        peer_runtime::conversation_host::ConversationEvent::ToolPrepared {
                                            call_id: &id,
                                            tool: &tool,
                                            arguments: &args,
                                        },
                                    )
                                    .await;
                            }
                            ExternalStreamEvent::ToolSettled { id, result } => {
                                let _ = out
                                    .publish(
                                        peer_runtime::conversation_host::ConversationEvent::ToolSettled {
                                            call_id: &id,
                                            result: &result,
                                            evidence_ref: None,
                                        },
                                    )
                                    .await;
                            }
                        }
                    }
                }
            }
        );
        peer_runtime::model::notify_phase(peer_runtime::model::RequestPhase::Settling);
        let receipt = last_frozen
            .as_ref()
            .map(|identity| transcript().receipt(identity))
            .transpose();
        let unconfirmed = match &receipt {
            Ok(Some(Some(row))) => row["phase"] != "terminal" || row["status"] == "effect_unknown",
            Ok(Some(None)) | Err(_) => true,
            Ok(None) => false,
        };
        let persist_external_transcript =
            |builder: &ExternalTranscriptBuilder,
             interrupted_note: Option<&str>,
             failure_code: Option<&str>| {
                if let Some(msg) =
                    builder.to_assistant_message(&frozen, interrupted_note, failure_code)
                {
                    let at = msg["createdAt"].as_str().unwrap_or("").to_owned();
                    let _ = self
                        .conversations
                        .append_message_idempotent(session, &msg, &at, None);
                }
            };
        if unconfirmed
            || lease_lost() && last_frozen.is_some()
            || result
                .as_ref()
                .is_err_and(|error| *error == "runtime_stop_unconfirmed")
        {
            persist_external_transcript(
                &transcript_builder,
                Some("工具调用已中断（连接出错）"),
                Some("execution_outcome_unknown"),
            );
            drop(tools);
            return self.retain_external_unknown(plan, workspace, session, owns);
        }
        if Box::pin(tools.finish()).await.is_err() || lease_lost() && last_frozen.is_some() {
            persist_external_transcript(
                &transcript_builder,
                Some("工具调用已中断（连接出错）"),
                Some("execution_outcome_unknown"),
            );
            return self.retain_external_unknown(plan, workspace, session, owns);
        }
        if let Some(lease) = &mut lease {
            lease.retain = false;
        }
        if lease_lost() {
            return Err(WorkerCheckoutFailure::LeaseChanged.into());
        }
        self.worker_effects_settled(plan);
        let (mut content, report_bytes, output_exceeded_limit, written_overflow) =
            if let Some(accumulator) = report_accumulator {
                let finalized = accumulator.finalize();
                (
                    finalized.body,
                    finalized.total_bytes,
                    finalized.overflowed,
                    finalized.written_overflow,
                )
            } else {
                let bytes = non_spec_content.len() as u64;
                (non_spec_content, bytes, false, None)
            };
        let report_rejected = spec.is_some()
            && !content.trim().is_empty()
            && crate::matter::spec_files::validate_artifact_text(&content, "reportBody").is_err();
        if report_rejected {
            content.clear();
        }
        let mut result = match result {
            Ok(WorkerCompletion::Completed) => outcome("completed", content, tool_calls, None),
            Ok(WorkerCompletion::Interrupted(code)) => {
                let mut res = outcome("interrupted", content, tool_calls, Some(code));
                res.stop["failureReasonCode"] = json!(code);
                res
            }
            Ok(WorkerCompletion::Cancelled) => {
                let latest_cancel_reason = self
                    .read_plan(plan_id)
                    .ok()
                    .and_then(|p| {
                        p["delegationOrigin"]["cancellation"]["reason"]
                            .as_str()
                            .map(str::to_owned)
                    })
                    .or_else(|| {
                        plan["delegationOrigin"]["cancellation"]["reason"]
                            .as_str()
                            .map(str::to_owned)
                    });
                let raw_cause = peer_runtime::harness::worker::current_worker_cancel_cause()
                    .or(latest_cancel_reason.as_deref());
                let cause = if lease_lost() {
                    "lease_lost"
                } else {
                    classify_worker_cancel_cause(raw_cause)
                };
                let status = if cause == "user_cancelled" {
                    "cancelled"
                } else {
                    "interrupted"
                };
                let mut res = outcome(status, content, tool_calls, Some(cause));
                res.stop["failureReasonCode"] = json!(cause);
                res
            }
            Ok(WorkerCompletion::Failed) => {
                outcome("failed", content, tool_calls, Some("runtime_turn_failed"))
            }
            Err(error) => {
                let reason_code = match error {
                    "runtime_authority_changed" => "authority_changed",
                    "policy_revoked" => "policy_revoked",
                    "host_lease_takeover" => "host_lease_takeover",
                    "watcher_lost" => "watcher_lost",
                    "authority_check_unavailable" => "authority_check_unavailable",
                    "runtime_approval_interleaved" => "approval_interleaved",
                    "runtime_approval_expired" => "approval_expired",
                    "lease_lost" => "lease_lost",
                    other => other,
                };
                let interrupted = matches!(
                    reason_code,
                    "authority_changed"
                        | "policy_revoked"
                        | "host_lease_takeover"
                        | "watcher_lost"
                        | "authority_check_unavailable"
                        | "approval_interleaved"
                        | "approval_expired"
                        | "lease_lost"
                );
                let status = if interrupted { "interrupted" } else { "failed" };
                let mut result = outcome(status, content, tool_calls, Some(error));
                result.stop["failureReasonCode"] = json!(reason_code);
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
        if result.status == "completed"
            && let Some(matter) = matter_id
        {
            result.stop["deliveryReportBytes"] = json!(report_bytes);
            if output_exceeded_limit {
                result.stop["outputExceededLimit"] = json!(true);
            }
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
                    persist_external_transcript(&transcript_builder, None, None);
                    result.status = "waiting_agent";
                    result.stop["status"] = json!("waiting_agent");
                    result.stop["matterWaitEventId"] = json!(event);
                    return Ok(result);
                }
                Ok(crate::matter::ExternalDelivery::Missing) if report_rejected => {
                    Some("matter_delivery_report_rejected")
                }
                Ok(crate::matter::ExternalDelivery::Missing) => Some("missing_delivery"),
                Ok(_) => {
                    if output_exceeded_limit {
                        latest["delegationOrigin"]["outputExceededLimit"] = json!(true);
                        if let Some(written) = written_overflow {
                            let version = (epoch as i64).saturating_add(1).max(1);
                            let _ = peer_store::matter::MatterStore::new(&self.data_home)
                                .register_matter_artifact(
                                    workspace,
                                    peer_store::matter::MatterArtifactRecord {
                                        matter_id: matter.to_owned(),
                                        kind: "report_overflow".to_owned(),
                                        run_id: canonical_run_id.clone(),
                                        version,
                                        relative_path: written.relative_path.clone(),
                                        sha256: written.sha256.clone(),
                                        bytes: written.written_bytes as i64,
                                        created_at: now_iso(),
                                    },
                                );
                            let overflow_ref = OverflowArtifactRef {
                                path: written.relative_path,
                                sha256: written.sha256,
                                total_bytes: written.total_bytes,
                            };
                            latest["delegationOrigin"]["overflowArtifactRef"] =
                                json!(&overflow_ref);
                            result.stop["overflowArtifactRef"] = json!(overflow_ref);
                        }
                        let _ = self.write_plan(&latest);
                    }
                    None
                }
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
        let delivery_error_stub = matches!(
            result.stop["failureReasonCode"].as_str(),
            Some("error_stub_rejected" | "delivery_error_suspected")
        );
        if !delivery_error_stub {
            let (interrupted_note, failure_code) = match result.status {
                "completed" | "waiting_agent" => (None, None),
                "cancelled" => (
                    Some("工具调用已中断（生成停止）"),
                    result.stop["failureReasonCode"]
                        .as_str()
                        .or(Some("user_cancelled")),
                ),
                "interrupted" => (
                    Some("工具调用已中断"),
                    result.stop["failureReasonCode"]
                        .as_str()
                        .or_else(|| result.stop["error"].as_str())
                        .or(Some("engine_interrupted")),
                ),
                _ => (
                    Some("工具调用已中断（连接出错）"),
                    result.stop["failureReasonCode"]
                        .as_str()
                        .or_else(|| result.stop["error"].as_str())
                        .or(Some("execution_failed")),
                ),
            };
            persist_external_transcript(&transcript_builder, interrupted_note, failure_code);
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

enum ExternalStreamEvent {
    Text(String),
    Thinking(String),
    ToolPrepared {
        id: String,
        tool: String,
        args: Value,
    },
    ToolSettled {
        id: String,
        result: Value,
    },
}

const MAX_TRANSCRIPT_TEXT_BYTES: usize = 2 * 1024 * 1024;
const MAX_TRANSCRIPT_THINKING_BYTES: usize = 1024 * 1024;
const MAX_TRANSCRIPT_SEGMENTS: usize = 1024;
const TRANSCRIPT_TRUNCATION_MARKER: &str = "\n… [实时预览已达上限 / Stream preview truncated]";

struct ExternalTranscriptBuilder {
    text: String,
    thinking_bytes: usize,
    text_truncated: bool,
    thinking_truncated: bool,
    segments: Vec<Value>,
}

impl ExternalTranscriptBuilder {
    fn new() -> Self {
        Self {
            text: String::new(),
            thinking_bytes: 0,
            text_truncated: false,
            thinking_truncated: false,
            segments: Vec::new(),
        }
    }

    fn push_text(&mut self, delta: &str) {
        if delta.is_empty() || self.text_truncated {
            return;
        }
        let can_extend = self.segments.last().is_some_and(|seg| {
            seg["type"] == "text" && seg.get("content").is_some_and(Value::is_string)
        });
        if !can_extend && self.segments.len() >= MAX_TRANSCRIPT_SEGMENTS {
            self.text_truncated = true;
            return;
        }
        let remaining = MAX_TRANSCRIPT_TEXT_BYTES.saturating_sub(self.text.len());
        let accepted = if delta.len() <= remaining {
            delta.to_owned()
        } else {
            self.text_truncated = true;
            format!(
                "{}{TRANSCRIPT_TRUNCATION_MARKER}",
                crate::runner::clip_utf8_bytes(delta, remaining)
            )
        };
        self.text.push_str(&accepted);
        if let Some(last) = self.segments.last_mut()
            && last["type"] == "text"
            && let Some(Value::String(content)) = last.get_mut("content")
        {
            content.push_str(&accepted);
        } else {
            self.segments
                .push(json!({ "type": "text", "content": accepted }));
        }
    }

    fn push_thinking(&mut self, delta: &str) {
        if delta.is_empty() || self.thinking_truncated {
            return;
        }
        let can_extend = self.segments.last().is_some_and(|seg| {
            seg["type"] == "thinking"
                && seg["kind"].as_str() == Some("reasoning")
                && seg.get("content").is_some_and(Value::is_string)
        });
        if !can_extend && self.segments.len() >= MAX_TRANSCRIPT_SEGMENTS {
            self.thinking_truncated = true;
            return;
        }
        let remaining = MAX_TRANSCRIPT_THINKING_BYTES.saturating_sub(self.thinking_bytes);
        let accepted = if delta.len() <= remaining {
            delta.to_owned()
        } else {
            self.thinking_truncated = true;
            format!(
                "{}{TRANSCRIPT_TRUNCATION_MARKER}",
                crate::runner::clip_utf8_bytes(delta, remaining)
            )
        };
        self.thinking_bytes = self.thinking_bytes.saturating_add(accepted.len());
        if let Some(last) = self.segments.last_mut()
            && last["type"] == "thinking"
            && last["kind"].as_str() == Some("reasoning")
            && let Some(Value::String(content)) = last.get_mut("content")
        {
            content.push_str(&accepted);
        } else {
            self.segments
                .push(json!({ "type": "thinking", "content": accepted, "kind": "reasoning" }));
        }
    }

    fn tool_prepared(&mut self, call_id: &str, tool: &str, args: &Value) {
        if let Some(existing) =
            self.segments.iter_mut().rev().find(|seg| {
                seg["type"] == "tool-call" && seg["toolCallId"].as_str() == Some(call_id)
            })
        {
            if args.as_object().is_some_and(|map| !map.is_empty()) {
                existing["args"] = args.clone();
            }
            return;
        }
        if self.segments.len() >= MAX_TRANSCRIPT_SEGMENTS {
            return;
        }
        self.segments.push(json!({
            "type": "tool-call",
            "tool": tool,
            "displayName": tool,
            "args": args,
            "toolCallId": call_id,
            "startedAtMs": chrono::Utc::now().timestamp_millis(),
        }));
    }

    fn tool_settled(&mut self, call_id: &str, result: &Value) {
        let serialized = serde_json::to_string(result).unwrap_or_else(|_| "{}".to_owned());
        let clipped = crate::runner::clip_utf8_bytes(&serialized, 16 * 1024);
        let ended_at = chrono::Utc::now().timestamp_millis();
        if let Some(seg) =
            self.segments.iter_mut().rev().find(|seg| {
                seg["type"] == "tool-call" && seg["toolCallId"].as_str() == Some(call_id)
            })
        {
            seg["result"] = json!(clipped);
            seg["endedAtMs"] = json!(ended_at);
            if let Some(start) = seg["startedAtMs"].as_i64() {
                seg["durationMs"] = json!((ended_at - start).max(0));
            }
        }
    }

    fn to_assistant_message(
        &self,
        frozen: &RuntimeFrozenIdentity,
        interrupted_note: Option<&str>,
        failure_code: Option<&str>,
    ) -> Option<Value> {
        if self.segments.is_empty() && self.text.is_empty() {
            return None;
        }
        let mut segments = self.segments.clone();
        if let Some(note) = interrupted_note {
            for seg in &mut segments {
                if seg["type"] == "tool-call" && seg.get("result").is_none() {
                    seg["result"] = json!(note);
                }
            }
        }
        let at = now_iso();
        let mut msg = json!({
            "id": format!("external-worker-{}", frozen.attempt_id),
            "role": "assistant",
            "content": self.text,
            "segments": segments,
            "turnId": frozen.turn_id,
            "runtimeIdentity": frozen,
            "createdAt": at,
        });
        if interrupted_note.is_some() || failure_code.is_some() {
            msg["interrupted"] = json!(true);
            if let Some(code) = failure_code.filter(|c| !c.trim().is_empty()) {
                msg["streamFailure"] = json!({
                    "code": code,
                    "causeCode": code,
                });
            }
        }
        Some(msg)
    }
}

pub(crate) struct FinalizedExternalReport {
    pub(crate) body: String,
    pub(crate) total_bytes: u64,
    pub(crate) overflowed: bool,
    pub(crate) written_overflow: Option<peer_store::WrittenOverflowArtifact>,
}

/// Bounded streaming accumulator for external worker output (ADR 164 Wave C).
/// Keeps up to `max_report_bytes` directly in memory; once exceeded, never calls
/// `content.clear()` — instead freezes a 60% UTF-8 head, maintains a rolling 35%
/// UTF-8 tail, and streams the complete raw output into a managed read-only
/// overflow artifact file (up to `MAX_OVERFLOW_ARTIFACT_BYTES`).
pub(crate) struct ExternalReportAccumulator {
    data_home: PathBuf,
    matter_id: Option<String>,
    run_id: String,
    epoch: u64,
    max_report_bytes: usize,
    head_budget: usize,
    tail_budget: usize,
    total_bytes: u64,
    overflowed: bool,
    raw_buffer: String,
    head: String,
    tail_ring: VecDeque<u8>,
    overflow_writer: Option<peer_store::OverflowArtifactWriter>,
}

impl ExternalReportAccumulator {
    pub(crate) fn new(
        data_home: &Path,
        matter_id: Option<&str>,
        run_id: &str,
        epoch: u64,
        max_report_bytes: usize,
    ) -> Self {
        let head_budget = (max_report_bytes * 60) / 100;
        let tail_budget = (max_report_bytes * 35) / 100;
        Self {
            data_home: data_home.to_path_buf(),
            matter_id: matter_id.map(str::to_owned),
            run_id: run_id.to_owned(),
            epoch,
            max_report_bytes,
            head_budget,
            tail_budget,
            total_bytes: 0,
            overflowed: false,
            raw_buffer: String::new(),
            head: String::new(),
            tail_ring: VecDeque::new(),
            overflow_writer: None,
        }
    }

    pub(crate) fn push(&mut self, chunk: &str) {
        if chunk.is_empty() {
            return;
        }
        self.total_bytes = self.total_bytes.saturating_add(chunk.len() as u64);
        if !self.overflowed {
            if self.raw_buffer.len().saturating_add(chunk.len()) <= self.max_report_bytes {
                self.raw_buffer.push_str(chunk);
                return;
            }
            self.overflowed = true;
            if let Some(matter) = self.matter_id.as_deref()
                && let Ok(mut writer) = peer_store::MatterFiles::new(&self.data_home)
                    .open_run_overflow_writer(matter, &self.run_id, self.epoch)
                && writer.write_chunk(self.raw_buffer.as_bytes()).is_ok()
                && writer.write_chunk(chunk.as_bytes()).is_ok()
            {
                self.overflow_writer = Some(writer);
            }
            let raw = std::mem::take(&mut self.raw_buffer);
            if raw.len() >= self.head_budget {
                self.head = crate::runner::clip_utf8_bytes(&raw, self.head_budget).to_owned();
            } else {
                self.head = raw.clone();
                let remaining = self.head_budget.saturating_sub(self.head.len());
                self.head
                    .push_str(crate::runner::clip_utf8_bytes(chunk, remaining));
            }
            self.push_tail_bytes(raw.as_bytes());
            self.push_tail_bytes(chunk.as_bytes());
            return;
        }
        if let Some(writer) = self.overflow_writer.as_mut()
            && writer.write_chunk(chunk.as_bytes()).is_err()
        {
            self.overflow_writer = None;
        }
        self.push_tail_bytes(chunk.as_bytes());
    }

    fn push_tail_bytes(&mut self, bytes: &[u8]) {
        let cap = self.tail_budget.saturating_add(4);
        if cap == 0 || bytes.is_empty() {
            return;
        }
        if bytes.len() >= cap {
            self.tail_ring.clear();
            self.tail_ring.extend(&bytes[bytes.len() - cap..]);
            return;
        }
        let overflow = self
            .tail_ring
            .len()
            .saturating_add(bytes.len())
            .saturating_sub(cap);
        if overflow > 0 {
            self.tail_ring.drain(..overflow);
        }
        self.tail_ring.extend(bytes);
    }

    fn live_preview_text(&self) -> &str {
        if self.overflowed {
            &self.head
        } else {
            &self.raw_buffer
        }
    }

    pub(crate) fn finalize(mut self) -> FinalizedExternalReport {
        if !self.overflowed {
            return FinalizedExternalReport {
                body: self.raw_buffer,
                total_bytes: self.total_bytes,
                overflowed: false,
                written_overflow: None,
            };
        }
        let written_overflow = self
            .overflow_writer
            .take()
            .and_then(|writer| writer.finish().ok());
        let mut tail = utf8_tail_from_ring(&self.tail_ring, self.tail_budget);
        let omitted_bytes = self
            .total_bytes
            .saturating_sub((self.head.len() + tail.len()) as u64);
        let separator = format!(
            "\n\n---\n\n> [报告超限已截断 / Report Truncated: total {total} bytes, omitted ~{omitted} bytes; 完整原始输出已保存至受管只读溢出附件 / Full raw output preserved in managed read-only overflow artifact.]\n\n---\n\n",
            total = self.total_bytes,
            omitted = omitted_bytes,
        );
        let max_combined = self.max_report_bytes.saturating_sub(separator.len());
        if self.head.len().saturating_add(tail.len()) > max_combined {
            let allowed_tail = max_combined.saturating_sub(self.head.len());
            tail = utf8_tail_from_ring(&self.tail_ring, allowed_tail);
        }
        if self.head.len().saturating_add(tail.len()) > max_combined {
            self.head = crate::runner::clip_utf8_bytes(&self.head, max_combined).to_owned();
            tail.clear();
        }
        let body = format!("{}{separator}{tail}", self.head);
        FinalizedExternalReport {
            body,
            total_bytes: self.total_bytes,
            overflowed: true,
            written_overflow,
        }
    }
}

fn utf8_tail_from_ring(ring: &VecDeque<u8>, max_bytes: usize) -> String {
    if max_bytes == 0 || ring.is_empty() {
        return String::new();
    }
    let raw: Vec<u8> = ring.iter().copied().collect();
    let mut start = raw.len().saturating_sub(max_bytes);
    while start < raw.len() {
        if let Ok(valid) = std::str::from_utf8(&raw[start..]) {
            return valid.to_owned();
        }
        start += 1;
    }
    String::new()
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
            crate::matter::beat_external_lease_status(
                &beat_home,
                &beat_scope,
                &beat_matter,
                &beat_run,
                token,
            )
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

const LEASE_HEARTBEAT_PERIOD: Duration = Duration::from_secs(15);
const LEASE_TTL_WINDOW: Duration = Duration::from_secs(60);
const LEASE_SAFETY_MARGIN: Duration = Duration::from_secs(5);
const LEASE_BUSY_BACKOFFS: [Duration; 3] = [
    Duration::from_secs(3),
    Duration::from_secs(6),
    Duration::from_secs(10),
];

fn spawn_lease_heartbeat(
    lost: CancellationToken,
    cancel: CancellationToken,
    mut beat: impl FnMut() -> peer_store::matter::LeaseBeatStatus + Send + 'static,
) -> tokio::task::JoinHandle<()> {
    use peer_store::matter::LeaseBeatStatus;
    let mut last_ok = tokio::time::Instant::now();
    tokio::spawn(async move {
        let mut wait = LEASE_HEARTBEAT_PERIOD;
        let mut busy_attempt = 0usize;
        let mut next_tick = last_ok + wait;
        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                _ = tokio::time::sleep_until(next_tick) => {}
            }
            if cancel.is_cancelled() {
                break;
            }
            match beat() {
                LeaseBeatStatus::Ok => {
                    last_ok = tokio::time::Instant::now();
                    busy_attempt = 0;
                    wait = LEASE_HEARTBEAT_PERIOD;
                    next_tick = last_ok + wait;
                }
                LeaseBeatStatus::TransientBusy => {
                    let deadline = last_ok + LEASE_TTL_WINDOW.saturating_sub(LEASE_SAFETY_MARGIN);
                    let now = tokio::time::Instant::now();
                    if now >= deadline {
                        lost.cancel();
                        cancel.cancel();
                        break;
                    }
                    let backoff =
                        LEASE_BUSY_BACKOFFS[busy_attempt.min(LEASE_BUSY_BACKOFFS.len() - 1)];
                    busy_attempt = busy_attempt.saturating_add(1);
                    let remaining = deadline.saturating_duration_since(now);
                    wait = backoff.min(remaining);
                    next_tick = now + wait;
                }
                LeaseBeatStatus::FenceLost => {
                    lost.cancel();
                    cancel.cancel();
                    break;
                }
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
                && (!read_only
                    || peer_policy::UNIFIED_READONLY_TOOLS.contains(&capability.as_str()))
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
            let status = peer_store::matter::MatterStore::new(&data_home)
                .heartbeat_run_lease_status(&worker_scope, &worker_run, token, at);
            let _ = beats.send((at, status == peer_store::matter::LeaseBeatStatus::Ok));
            status
        });
        for sec in [
            start + 15_000,
            start + 30_000,
            start + 45_000,
            start + 60_000,
            start + 75_000,
            start + 90_000,
        ] {
            tokio::time::advance(Duration::from_secs(15)).await;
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
        tokio::time::advance(Duration::from_secs(15)).await;
        assert_eq!(observed.recv().await, Some((start + 105_000, false)));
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
            "local.file.list".to_owned(),
            "local.file.search".to_owned(),
            "local.git.query".to_owned(),
            "local.image.read".to_owned(),
            "local.file.edit".to_owned(),
            "local.shell.exec".to_owned(),
        ];
        let write_caps = filter_worker_bridge_capabilities(&projected, &write_allowlist, false);
        assert!(write_caps.iter().any(|cap| cap == "local.file.edit"));
        assert!(write_caps.iter().any(|cap| cap == "local.shell.exec"));

        let readonly_caps = filter_worker_bridge_capabilities(&projected, &write_allowlist, true);
        assert!(
            readonly_caps
                .iter()
                .all(|cap| peer_policy::UNIFIED_READONLY_TOOLS.contains(&cap.as_str()))
        );
        assert!(!readonly_caps.iter().any(|cap| cap == "local.file.edit"));
        assert!(!readonly_caps.iter().any(|cap| cap == "local.shell.exec"));
    }

    #[tokio::test(start_paused = true)]
    async fn r42_heartbeat_retries_transient_busy_without_cancelling_and_fails_closed_on_fence_loss()
     {
        use peer_store::matter::LeaseBeatStatus;
        let lost = CancellationToken::new();
        let cancel = CancellationToken::new();
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls_ref = calls.clone();
        let task = spawn_lease_heartbeat(lost.clone(), cancel.clone(), move || {
            match calls_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                0 | 1 => LeaseBeatStatus::TransientBusy,
                2 => LeaseBeatStatus::Ok,
                _ => LeaseBeatStatus::FenceLost,
            }
        });

        // 1st beat at 15s -> TransientBusy (retries after 3s, NOT cancelled)
        tokio::time::advance(Duration::from_secs(15)).await;
        tokio::task::yield_now().await;
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(!lost.is_cancelled());
        assert!(!cancel.is_cancelled());

        // 2nd beat at +3s -> TransientBusy (retries after 6s, NOT cancelled)
        tokio::time::advance(Duration::from_secs(3)).await;
        tokio::task::yield_now().await;
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(!lost.is_cancelled());
        assert!(!cancel.is_cancelled());

        // 3rd beat at +6s -> Ok (resets period back to 15s)
        tokio::time::advance(Duration::from_secs(6)).await;
        tokio::task::yield_now().await;
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
        assert!(!lost.is_cancelled());

        // 4th beat at +15s -> FenceLost (immediately fails closed!)
        tokio::time::advance(Duration::from_secs(15)).await;
        task.await.unwrap();
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 4);
        assert!(lost.is_cancelled());
        assert!(cancel.is_cancelled());
    }

    #[test]
    fn r43_cancel_cause_classifier_never_defaults_unknown_to_user_cancelled() {
        assert_eq!(
            classify_worker_cancel_cause(Some("user_cancelled")),
            "user_cancelled"
        );
        assert_eq!(
            classify_worker_cancel_cause(Some("user_cancel")),
            "user_cancelled"
        );
        assert_eq!(
            classify_worker_cancel_cause(Some("matter handoff")),
            "host_handoff_replaced"
        );
        assert_eq!(
            classify_worker_cancel_cause(Some("host_shutdown")),
            "host_shutdown"
        );
        assert_eq!(
            classify_worker_cancel_cause(Some("host_lease_takeover")),
            "host_lease_takeover"
        );
        assert_eq!(
            classify_worker_cancel_cause(Some("lease_lost")),
            "lease_lost"
        );
        assert_eq!(
            classify_worker_cancel_cause(Some("policy_revoked")),
            "policy_revoked"
        );
        assert_eq!(
            classify_worker_cancel_cause(Some("watcher_lost")),
            "watcher_lost"
        );
        assert_eq!(
            classify_worker_cancel_cause(Some("authority_check_unavailable")),
            "authority_check_unavailable"
        );
        assert_eq!(
            classify_worker_cancel_cause(Some("aborted")),
            "engine_interrupted"
        );
        assert_eq!(classify_worker_cancel_cause(Some("")), "engine_interrupted");
        assert_eq!(classify_worker_cancel_cause(None), "engine_interrupted");
    }
}
