//! External `RuntimeDriver` worker transport adapter (Codex / ClaudeCode / Acp)
//! running on top of the unified Layer 2-B `worker_kernel` and
//! `worker_transcript` modules (ADR 167 D7/D8, ADR 173 §5).

use super::worker_kernel::{
    WorkerExecutionPlan, WorkerTurnKernel, cancel_outcome, error_outcome, outcome,
};
use super::worker_lease::WorkerRunLease;
#[cfg(test)]
use super::worker_lease::spawn_lease_heartbeat;
use super::worker_transcript::{ExternalTranscriptBuilder, WorkerStreamEvent, drain_worker_stream};
use super::*;
use peer_protocol::project_matter::WorkerCheckoutFailure;
use peer_protocol::projection::OverflowArtifactRef;
use peer_protocol::runtime_harness::{RuntimeFrozenIdentity, WorkerEvent};
use peer_runtime::{
    conversation_host::DirectTurnOptions,
    harness::{
        HarnessRole, HarnessTranscript, admit_worker_instance,
        worker::{
            WorkerBridge, WorkerClockEvent, WorkerCompletion, WorkerEpisode, WorkerObservation,
            WorkerTransport,
        },
    },
    manifest::RuntimeInstanceStore,
};
use std::collections::HashSet;

pub(super) use super::worker_kernel::{
    classify_worker_cancel_cause, mark_unknown, resolve_worker_cancel_cause,
};
pub(crate) use super::worker_transcript::ExternalReportAccumulator;

#[cfg(test)]
std::thread_local! {
    pub(crate) static BREAK_PUBLICATION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) fn external(plan: &Value) -> bool {
    super::worker_kernel::WorkerDriverKind::from_plan(plan).is_external()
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
        start: Option<&peer_runtime::manifest::WorkerStart>,
        held_lease: &mut Option<WorkerRunLease>,
        permission: &mut impl PermissionInput,
        output: Option<&mut dyn peer_runtime::conversation_host::ConversationOutput>,
        cancel: &CancellationToken,
        owns: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<EpisodeOutcome, ProjectError> {
        let (workspace, session) = binding_ids;
        let origin = &plan["delegationOrigin"];
        let binding = &plan["deliveryBinding"];
        let host_epoch = self
            .parent_coordination
            .as_ref()
            .and_then(|hub| hub.lease_epoch(workspace))
            .filter(|_| owns())
            .ok_or_else(|| ProjectError::code("LEASE_REQUIRED"))?;
        if crate::session_projection::frozen_runtime_identity(plan).is_some() {
            return self.retain_external_unknown(plan, workspace, session, owns);
        }
        let exec: WorkerExecutionPlan =
            self.prepare_worker_execution_plan(plan, workspace, session, None, None, None)?;
        let plan_id = exec.plan_id.as_str();
        let epoch = exec.epoch;
        let generation = exec.generation.as_str();
        let cwd = exec.execution_root.as_path();
        let matter_id = exec.matter_id.as_deref();
        let read_only = exec.read_only;
        let is_worktree = exec.is_worktree;
        let repair = exec.repair;
        let permissions = exec.permissions;
        let attempt = origin["initialAttemptId"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let local_cancel = cancel.child_token();
        let preflight = self.bound_worker_preflight(plan)?;
        let mut selection: super::runtime_identity::WorkerSelection =
            serde_json::from_value(origin["workerRuntimeSelection"].clone())
                .map_err(|_| ProjectError::code("invalid_runtime_binding"))?;
        if let Some(effort) = self.continuation_effort(plan)? {
            selection.binding.effort = Some(effort);
        }
        let instance = RuntimeInstanceStore::new(&self.data_home)
            .freeze(Some(&selection.binding))
            .map_err(|error| ProjectError::code(error.code))?;
        self.recheck_worker_start(start, workspace, &instance.instance.settings.instance_id)?;
        if crate::sha256_json(&json!(instance.instance.settings)) != selection.fingerprint {
            return Err(ProjectError::code("frozen_runtime_unavailable"));
        }
        tokio::select! {
            biased;
            _ = local_cancel.cancelled() => return Err(cancelled_start(false)),
            result = admit_worker_instance(&instance, &selection.binding, permissions) =>
                result.map_err(|error| ProjectError::new(error.code, json!(error).to_string()))?,
        }
        if !owns() || exec.access.snapshot()? != exec.policy {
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
            worktree_id: exec.worktree_id.clone(),
            run_id: plan_id.into(),
            turn_id: attempt.clone(),
            attempt_id: attempt,
        };
        let bridge = WorkerBridge::with_access_and_mode(
            instance.kind(),
            permissions.peer_native(),
            read_only,
        )
        .map_err(ProjectError::code)?
        .with_managed_bot_sandbox(exec.managed_bot_sandbox);
        let (bridge_caps, provider) = bridge.projection();
        let mut allowed = filter_worker_bridge_capabilities_for_kind(
            instance.kind(),
            &bridge_caps,
            &exec.allowlist,
            read_only,
        );
        bridge.set_verified_read_roots(exec.verified_read_roots.clone());
        let runtime = NativeConversationRuntime::new(&self.data_home, exec.access.clone())
            .with_worker_launch(preflight.clone())
            .with_worker_runtime(frozen.clone(), workspace, matter_id)
            .with_delegated_contract(DelegatedTaskContract {
                session_id: session.to_owned(),
                plan_id: Some(plan_id.to_owned()),
                read_only,
                follow_up_epoch: epoch,
                matter_id: matter_id.map(str::to_owned),
                ..Default::default()
            });
        let runtime = exec.apply_scope_and_read_roots(runtime, binding)?;
        let check_bot_authority = || {
            let verdict = exec.check_authority(self, Some(host_epoch.as_str()), owns);
            if matches!(verdict, peer_runtime::harness::AuthorityCheck::Valid)
                && let Err(error) = self.recheck_worker_start(
                    start,
                    workspace,
                    &instance.instance.settings.instance_id,
                )
            {
                use peer_runtime::harness::AuthorityCheck;
                return match error.code {
                    "RUNTIME_INSTANCE_CONTINUITY_UNKNOWN" | "runtime_authority_changed" => {
                        AuthorityCheck::DowngradedOrReplaced("runtime_authority_changed")
                    }
                    _ => AuthorityCheck::TransientError("authority_check_unavailable"),
                };
            }
            verdict
        };
        let authority = || {
            !matches!(
                check_bot_authority(),
                peer_runtime::harness::AuthorityCheck::DowngradedOrReplaced(_)
            )
        };
        let task_commit = exec.build_task_commit(self, binding, &frozen);
        let turn = crate::runner::external_launch::ExternalTurn {
            home: &self.data_home,
            workspace,
            root: cwd,
            permission: permissions,
            conversation: session,
            matter: matter_id,
            matter_run_id: matter_id.map(|_| session),
            role: HarnessRole::Worker,
            steward: None,
            matter_host: None,
            task_commit,
            verified_read_roots: exec.verified_read_roots.clone(),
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
        let mut tools = runtime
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
            .await?;
        if !exec.verify_checkout(self, binding) {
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
                matter_id,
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
        if start.is_some()
            && matter_id.is_some()
            && !matches!(resume_choice, Some(crate::matter::ResumeChoice::Fresh))
        {
            return Err(ProjectError::code("worker_delivery_unconfirmed"));
        }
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
        if !authority() || !exec.verify_checkout(self, binding) {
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
        let (stream_tx, stream_rx) = tokio::sync::mpsc::unbounded_channel::<WorkerStreamEvent>();
        let mut stream_prepared_tools = HashSet::<String>::new();
        let run_start = lease_run
            .as_deref()
            .filter(|id| Some(*id) == plan["checkpointRun"].as_str())
            .and_then(|_| plan["sessionExecution"]["startedAt"].as_str())
            .and_then(crate::parse_iso_ms);
        let mut transcript_builder = ExternalTranscriptBuilder::new(run_start);
        let ir_kernel = std::sync::Mutex::new(WorkerTurnKernel::new(&frozen, Some(cwd)));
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
            let mut admission = json!({
                "identity": identity, "generation": generation, "epoch": epoch,
            });
            if let Some(start) = start {
                if !owns()
                    || session_ref.trim().is_empty()
                    || latest["delegationOrigin"]["workerRuntimeSelection"]
                        != origin["workerRuntimeSelection"]
                    || crate::session_projection::frozen_runtime_identity(&latest).is_some()
                    || identity.attempt_id != frozen.attempt_id
                    || identity.turn_id != frozen.turn_id
                    || identity.run_id != frozen.run_id
                    || identity.run_runtime_kind != frozen.run_runtime_kind
                    || identity.runtime_instance_id != frozen.runtime_instance_id
                    || identity.instance_config_fingerprint != frozen.instance_config_fingerprint
                    || identity.control_fingerprint != frozen.control_fingerprint
                    || (frozen.model.is_some() && identity.model != frozen.model)
                    || (frozen.effort.is_some() && identity.effort != frozen.effort)
                {
                    return Err("frozen_runtime_unavailable");
                }
                self.recheck_worker_start(Some(start), workspace, &identity.runtime_instance_id)
                    .map_err(|error| error.code)?;
                let pipe = observer
                    .live_worker_pipe()
                    .ok_or("runtime_checkout_unverified")?;
                admission["launchRef"] = json!(start.execution_ref());
                admission["localPipeRef"] = json!(crate::sha256_json(&json!([
                    start.execution_ref(),
                    pipe,
                    identity,
                    session_ref
                ]),));
            }
            latest["delegationOrigin"]["runtimeAdmission"] = admission;
            latest["delegationOrigin"]["workerConversationId"] = json!(session);
            self.write_plan(&latest).map_err(|error| error.code)?;
            if let Some(matter) = matter_id {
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
            if let Ok(mut k) = ir_kernel.lock() {
                k.mark_started(identity, resume.is_some());
            }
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
            resume: resume.clone(),
            unknown_outcome: false,
            attachment_root: peer_runtime::providers::canonical_attachment_files_root(
                &self.data_home,
                workspace,
            ),
            verified_read_roots: exec.verified_read_roots.clone(),
        };
        tools.retain_worker_checkout_on_drop();
        if let Some(lease) = &mut lease {
            lease.retain();
        }
        let attempt_id = frozen.attempt_id.clone();
        let mut journal = transcript();
        let committed = journal.watch_terminal();
        let (mut result, ()) = tokio::join!(
            async {
                let mut observe = |event| match event {
                    WorkerObservation::Timing(event) => {
                        transcript_builder.clock(event);
                        transcript_builder.publish_clock(&stream_tx, None);
                    }
                    WorkerObservation::Text(text) => {
                        if let Ok(mut k) = ir_kernel.lock() {
                            k.text(&text);
                        }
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
                                let _ = stream_tx.send(WorkerStreamEvent::Text(redacted));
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
                        if let Ok(mut k) = ir_kernel.lock() {
                            k.thinking(&thinking);
                        }
                        if !thinking.is_empty() {
                            let redacted =
                                peer_store::memory_markdown::redact_credential_text(&thinking);
                            if !redacted.is_empty() {
                                transcript_builder.push_thinking(&redacted);
                                let _ = stream_tx.send(WorkerStreamEvent::Thinking(redacted));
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
                            if let Ok(mut k) = ir_kernel.lock() {
                                k.tool_started(&id, &clipped_name);
                            }
                            last_phase_notify = None;
                            peer_runtime::model::notify_phase(
                                peer_runtime::model::RequestPhase::ExecutingTool,
                            );
                            if stream_prepared_tools.insert(id.clone()) {
                                transcript_builder.tool_prepared(&id, &clipped_name, &args, true);
                                let _ = stream_tx.send(WorkerStreamEvent::ToolPrepared {
                                    id: id.clone(),
                                    tool: clipped_name.clone(),
                                    args,
                                });
                            }
                        } else {
                            if let Ok(mut k) = ir_kernel.lock() {
                                k.tool_finished(&id, &clipped_name, raw_state);
                            }
                            if stream_prepared_tools.insert(id.clone()) {
                                transcript_builder.tool_prepared(&id, &clipped_name, &args, false);
                                let _ = stream_tx.send(WorkerStreamEvent::ToolPrepared {
                                    id: id.clone(),
                                    tool: clipped_name.clone(),
                                    args,
                                });
                            }
                            let mut settled = json!({ "status": raw_state, "tool": clipped_name });
                            if let Some(ref s) = redacted_summary {
                                settled["summary"] = json!(s);
                            }
                            transcript_builder.tool_settled(&id, &settled);
                            let _ = stream_tx.send(WorkerStreamEvent::ToolSettled {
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
                        transcript_builder.publish_clock(&stream_tx, Some(&id));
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
                        if let Ok(mut k) = ir_kernel.lock() {
                            k.tool_finished(
                                &fact.tool_call_id,
                                &clipped_tool,
                                fact.status.as_str(),
                            );
                        }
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
                                false,
                            );
                            let _ = stream_tx.send(WorkerStreamEvent::ToolPrepared {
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
                        let _ = stream_tx.send(WorkerStreamEvent::ToolSettled {
                            id: fact.tool_call_id.clone(),
                            result: settled,
                        });
                        transcript_builder.publish_clock(&stream_tx, Some(&fact.tool_call_id));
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
                // The legacy sender has no per-command ownership proof. Do
                // not attach it to the live or deferred engine consumer.
                let res = observer
                    .observe(launch.run(transport.run_with_steer(
                        &bridge,
                        WorkerEpisode {
                            tools: Some(&mut tools),
                            identity: frozen.clone(),
                            transcript: journal,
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
                        None,
                    )))
                    .await;
                // A cancellation or lease failure can drop a driver before its
                // normal teardown path. Close once; never replay the driver.
                transcript_builder.clock(WorkerClockEvent::Settled);
                transcript_builder.publish_clock(&stream_tx, None);
                drop(stream_tx);
                res
            },
            drain_worker_stream(stream_rx, output),
        );
        peer_runtime::model::notify_phase(peer_runtime::model::RequestPhase::Settling);
        let receipt = last_frozen
            .as_ref()
            .map(|identity| match committed(identity) {
                Some(status) => Ok(Some(json!({"phase":"terminal","status":status}))),
                None => transcript().receipt(identity),
            })
            .transpose();
        let unconfirmed = match &receipt {
            Ok(Some(Some(row))) => row["phase"] != "terminal" || row["status"] == "effect_unknown",
            Ok(Some(None)) | Err(_) => true,
            Ok(None) => false,
        };
        let persist_external_transcript = |note, code| {
            transcript_builder.persist(
                &self.conversations,
                session,
                last_frozen.as_ref().unwrap_or(&frozen),
                note,
                code,
            )
        };
        let completed = matches!(&receipt,Ok(Some(Some(row))) if row["phase"]=="terminal" && row["status"]=="completed");
        let stop_unconfirmed = matches!(result, Err("runtime_stop_unconfirmed"));
        let lost = lease_lost() && last_frozen.is_some();
        let cleanup = if !read_only && (unconfirmed || lost || stop_unconfirmed) {
            drop(tools);
            None
        } else {
            Box::pin(tools.finish_worker()).await.err()
        };
        let reason = if lost || lease_lost() && last_frozen.is_some() {
            Some("worker_lease_lost")
        } else if unconfirmed {
            Some(
                receipt
                    .as_ref()
                    .err()
                    .copied()
                    .unwrap_or("worker_terminal_missing"),
            )
        } else if stop_unconfirmed {
            Some("runtime_stop_unconfirmed")
        } else {
            cleanup.as_ref().map(|_| "worker_cleanup_failed")
        };
        if let Some(code) = reason {
            if !read_only || lease_lost() {
                if let Ok(mut k) = ir_kernel.lock() {
                    k.finish("interrupted", Some(code));
                }
                let saved =
                    persist_external_transcript(Some("执行中断，已保留现有记录"), Some(code));
                let outcome = self.retain_external_unknown(plan, workspace, session, owns)?;
                saved?;
                return Ok(outcome);
            }
            // No writable capability. A stop/billing error cannot erase an
            // exact completed turn. Never replace revocation or cancellation.
            if completed && stop_unconfirmed {
                result = Ok(WorkerCompletion::Completed);
            } else if !completed
                && !matches!(
                    result,
                    Ok(WorkerCompletion::Cancelled)
                        | Err("runtime_authority_changed" | "policy_revoked")
                )
            {
                result = Ok(WorkerCompletion::Interrupted(code));
            }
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
                let latest_reason = self.latest_worker_cancel_reason(plan_id, plan);
                cancel_outcome(lease_lost(), latest_reason.as_deref(), content, tool_calls)
            }
            Ok(WorkerCompletion::Failed) => {
                outcome("failed", content, tool_calls, Some("runtime_turn_failed"))
            }
            Err(error) => error_outcome(error, content, tool_calls, last_frozen.is_none()),
        };
        if let Ok(mut k) = ir_kernel.lock() {
            k.finish(result.status, result.stop["failureReasonCode"].as_str());
        }
        if !denials.is_empty() || protocol_stop.is_some() || reason.is_some() {
            result.stop["workerDiagnostic"] = json!({
                "permissionDenials": denials.into_iter().map(|(_, denial)| denial).collect::<Vec<_>>(),
                "cancelledToolSteps": cancelled_steps.len(),
                "stopReason": protocol_stop,
                "settlementDiagnostic":reason,
            });
        }
        let mut transcript_saved = false;
        if result.status == "completed"
            && let Some(matter) = matter_id
        {
            result.stop["deliveryReportBytes"] = json!(report_bytes);
            if output_exceeded_limit {
                result.stop["outputExceededLimit"] = json!(true);
            }
            // A later plan read, generation check or report write can fail
            // independently of a committed terminal. Keep the authenticated
            // transcript under this attempt before entering delivery.
            if completed
                && !report_rejected
                && !result.content.trim().is_empty()
                && !super::gate::error_envelope_with_tools(
                    &result.content,
                    result.tool_calls as u64,
                )
                && !lease_lost()
                && owns()
                && authority()
                && !cancel.is_cancelled()
            {
                transcript_saved = persist_external_transcript(None, None)?;
            }
            #[cfg(test)]
            if BREAK_PUBLICATION.replace(false) {
                return Err(ProjectError::code("test_failure_before_publication"));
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
                    if !matches!(receipt, Ok(Some(Some(ref row))) if row["phase"] == "terminal" && row["status"] == "completed")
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
                    if !transcript_saved {
                        persist_external_transcript(None, None)?;
                    }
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
        if !delivery_error_stub && !transcript_saved {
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
            persist_external_transcript(interrupted_note, failure_code)?;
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
        if !matches!(
            latest["delegationOrigin"]["phase"].as_str(),
            Some("starting" | "running" | "verifying")
        ) {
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

#[cfg(test)]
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

/// For `Codex` `read_only` workers, retain host-side `local.shell.exec`
/// strictly guarded by `CodexApprovalBridge::for_worker_readonly` +
/// `ReadOnlyCommandScope` + `peer_policy::classify_readonly_command_with_roots`,
/// while keeping `local.file.edit` 100% stripped. All engines still receive
/// the full typed read-only + `readonly_exec` toolset through `peer_control`.
pub(super) fn filter_worker_bridge_capabilities_for_kind(
    kind: peer_protocol::runtime_harness::RuntimeKind,
    capabilities: &[String],
    profile_allowlist: &[String],
    read_only: bool,
) -> Vec<String> {
    capabilities
        .iter()
        .filter(|capability| {
            profile_allowlist.contains(capability)
                && (!read_only
                    || peer_policy::UNIFIED_READONLY_TOOLS.contains(&capability.as_str())
                    || (kind == peer_protocol::runtime_harness::RuntimeKind::Codex
                        && capability.as_str() == "local.shell.exec"))
        })
        .cloned()
        .collect()
}

#[cfg(test)]
#[path = "external_worker_tests.rs"]
mod tests;
