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
        workspace: &str,
        session: &str,
        permission: &mut impl PermissionInput,
        cancel: &CancellationToken,
        owns: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<EpisodeOutcome, ProjectError> {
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
        if binding["effectiveIsolation"] != "worktree" {
            return Err(ProjectError::code("runtime_worker_worktree_required"));
        }
        let cwd = Path::new(
            binding["worktreePath"]
                .as_str()
                .ok_or(WorkerCheckoutFailure::WorktreeRootUnmanaged)?,
        );
        let (dev, ino) = peer_store::path_dev_ino(cwd)
            .map_err(|_| WorkerCheckoutFailure::WorktreeIdentityMismatch)?;
        let attempt = if epoch == 0 {
            origin["initialAttemptId"].as_str().map(str::to_owned)
        } else {
            None
        }
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        if crate::session_projection::frozen_runtime_identity(plan).is_some() {
            return self.retain_external_unknown(plan, workspace, session, owns);
        }
        let matter_id = origin["matterId"].as_str();
        let local_cancel = cancel.child_token();
        let mut lease = {
            let _transition = self.transition_lock()?;
            let latest = self.read_plan(plan_id)?;
            Self::check_episode_generation(plan, &latest)?;
            if !owns()
                || local_cancel.is_cancelled()
                || latest["delegationOrigin"]["phase"] != "running"
                || latest["deliveryBinding"] != *binding
                || crate::session_projection::frozen_runtime_identity(&latest).is_some()
            {
                return Err(ProjectError::code("session_state_changed"));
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
                        Some(epoch),
                    )
                    .map_err(|error| match error {
                        crate::matter::MatterError::Store(
                            peer_store::matter::MatterStoreError::SessionOwned,
                        ) => ProjectError::code("session_state_changed"),
                        _ => WorkerCheckoutFailure::LeaseChanged.into(),
                    })?
                    .ok_or(WorkerCheckoutFailure::LeaseChanged)?;
                    Ok::<_, ProjectError>(WorkerRunLease::new(
                        &self.data_home,
                        workspace,
                        matter,
                        session,
                        token,
                        &local_cancel,
                    ))
                })
                .transpose()?
        };
        let lost_lease = lease.as_ref().map(|lease| lease.lost.clone());
        let lease_token = lease.as_ref().map(|lease| lease.token);
        let lease_lost = || {
            lost_lease
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled)
        };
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
        let permissions = if read_only {
            RuntimePermissionTranslator::ReadOnly
        } else {
            policy.0.into()
        };
        tokio::select! {
            biased;
            _ = local_cancel.cancelled() => return Err(cancelled_start(lease_lost())),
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
            worktree_id: Some(format!("{dev:x}-{ino:x}")),
            run_id: plan_id.into(),
            turn_id: attempt.clone(),
            attempt_id: attempt,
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
                    session,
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
        let bridge = WorkerBridge::with_access(instance.kind(), permissions.peer_native())
            .map_err(ProjectError::code)?;
        let (allowed, provider) = bridge.projection();
        let capabilities = crate::resolve_work_session_profile(plan, "worker")
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?;
        let mut allowed =
            filter_worker_bridge_capabilities(&allowed, &capabilities.allowlist, read_only);
        let runtime = NativeConversationRuntime::new(&self.data_home, access.clone())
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
        let authority = || !lease_lost() && owns() && access.snapshot().ok() == Some(policy);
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
            _ = local_cancel.cancelled() => return Err(cancelled_start(lease_lost())),
            result = turn.launch_resources(&instance, &frozen, &local_cancel) => result?,
        };
        let crate::runner::external_launch::ExternalLaunch {
            resources: launch,
            control,
            context_note,
        } = launched;
        if let Some(model) = launch.model() {
            selection.binding.model = Some(model.to_owned());
            frozen.model = Some(model.to_owned());
        }
        let mut providers = vec![provider];
        crate::runner::external_launch::ControlProjection::include(
            control.as_ref(),
            &mut allowed,
            &mut providers,
        );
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
        if lease_lost() {
            if let Ok(tools) = tool_host {
                let _ = Box::pin(tools.finish()).await;
            }
            return Err(WorkerCheckoutFailure::LeaseChanged.into());
        }
        let mut tools = tool_host?;
        if !crate::worktree::verify_binding(binding) {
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
        prompt.push_str(assignment);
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
        let mut tool_calls = 0_usize;
        let mut last_text = None::<std::time::Instant>;
        let publish = |event: WorkerEvent<'_>| {
            if owns() && !local_cancel.is_cancelled() {
                self.emit_event(workspace, "session_progress", session, json!({
                    "runId":plan_id, "attemptId":frozen.attempt_id, "followUpEpoch":epoch, "workerEvent":event,
                }));
            }
        };
        let mut observe = |event| match event {
            WorkerObservation::Text(text) => {
                let text = crate::redact_shell_output(&text);
                content.push_str(crate::runner::clip_utf8_bytes(
                    &text,
                    64_000_usize.saturating_sub(content.len()),
                ));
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
                    "running" | "completed" | "failed" => state.as_str(),
                    _ => "running",
                };
                let name = crate::redact_shell_output(&name);
                publish(WorkerEvent::Tool {
                    step_id: &step,
                    name: crate::runner::clip_utf8_bytes(&name, 120),
                    state,
                });
            }
            WorkerObservation::Thinking(_) => {}
        };
        selection.binding.instance_id = Some(frozen.runtime_instance_id.clone());
        let resume_choice = matter_id.and_then(|matter| {
            crate::matter::external_resume(&self.data_home, workspace, matter, session).ok()
        });
        if matches!(
            resume_choice,
            Some(crate::matter::ResumeChoice::RefuseUnknown)
        ) {
            if let Some(lease) = &mut lease {
                lease.retain();
            }
            return self.retain_external_unknown(plan, workspace, session, owns);
        }
        let resume = match resume_choice {
            Some(crate::matter::ResumeChoice::Continue(session_ref)) => Some(session_ref),
            Some(crate::matter::ResumeChoice::Degrade {
                spec_path,
                spec_sha256,
                events,
            }) => {
                prompt.push_str(&build_degraded_resume_section(
                    &self.data_home,
                    matter_id,
                    &spec_path,
                    &spec_sha256,
                    &events,
                ));
                None
            }
            _ => None,
        };
        if local_cancel.is_cancelled() {
            Box::pin(tools.finish()).await?;
            return Err(cancelled_start(lease_lost()));
        }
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
        let result = launch
            .run(transport.run(
                &bridge,
                WorkerEpisode {
                    tools: &mut tools,
                    identity: frozen.clone(),
                    transcript: transcript(),
                    prompt: &prompt,
                    cancel: &local_cancel,
                    authority: &authority,
                    freeze: &mut freeze,
                    observe: &mut observe,
                },
            ))
            .await;
        let receipt = last_frozen
            .as_ref()
            .map(|identity| transcript().receipt(identity))
            .transpose();
        let unconfirmed = match receipt {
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
        Ok(match result {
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
        })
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
        self.write_plan(&latest)?;
        self.emit_event(
            workspace,
            "worker_runtime_outcome_unknown",
            session,
            json!({"runId":plan_id}),
        );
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

struct WorkerRunLease {
    home: std::path::PathBuf,
    scope: String,
    run: String,
    token: i64,
    lost: CancellationToken,
    heartbeat: tokio::task::JoinHandle<()>,
    retain: bool,
}

impl WorkerRunLease {
    fn new(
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
            ticker.tick().await;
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

fn build_degraded_resume_section(
    home: &Path,
    matter_id: Option<&str>,
    spec_path: &str,
    spec_sha256: &str,
    events: &str,
) -> String {
    const MAX_INLINE_SPEC_BYTES: usize = 3_500;
    let logical_name = Path::new(spec_path)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("spec.md");
    let inline_spec = matter_id.and_then(|id| {
        let slice = peer_store::MatterFiles::new(home)
            .read_artifact_slice(id, logical_name, 0, peer_store::MAX_MATTER_ARTIFACT_BYTES)
            .ok()?;
        let text = String::from_utf8(slice.bytes).ok()?;
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return None;
        }
        let redacted = crate::redact_shell_output(trimmed);
        let clipped = crate::runner::clip_utf8_bytes(&redacted, MAX_INLINE_SPEC_BYTES);
        let truncated = clipped.len() < redacted.len();
        Some((clipped.to_owned(), truncated))
    });
    let mut section = String::from(
        "\n\nThe previous external session is unavailable. Continue the Matter in this worktree without copying specification files into the repository.",
    );
    if !spec_sha256.trim().is_empty() {
        section.push_str(&format!(" ({logical_name} sha256: {spec_sha256})"));
    }
    if let Some((spec_body, truncated)) = inline_spec {
        section.push_str("\n\nMatter specification (inlined):\n");
        section.push_str(&spec_body);
        if truncated {
            section.push_str("\n[Specification truncated to fit prompt budget.]");
        }
    }
    let events = crate::redact_shell_output(events.trim());
    if !events.is_empty() {
        section.push_str("\n\nLatest Matter events:\n");
        section.push_str(&events);
    }
    section.push('\n');
    section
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
        let matter = "test-matter";
        store
            .mutate("scope", "create", &json!({}), |tx| {
                tx.create(
                    matter,
                    json!({
                        "title":"Lease fixture","goal":"goal","doneMeans":"done","status":"pending",
                        "revision":1,"briefRevision":1,"createdAt":"2026-12-01T00:00:00Z",
                        "origin":{"kind":"explicit_user","ref":"create"},
                        "needsYou":false,"cancelSettling":false,"deliveryHistory":[],
                        "updatedAt":"2026-12-01T00:00:00Z",
                        "lastEffectiveChangeAt":"2026-12-01T00:00:00Z",
                    }),
                )
            })
            .unwrap();
        let run = "run";
        store
            .write::<_, peer_store::matter::MatterStoreError>("scope", |tx| {
                tx.link_run(
                    matter,
                    run,
                    0,
                    &json!({"sessionId":run,"state":"queued","followUpEpoch":0,
                        "role":"worker","executionMode":"write"}),
                )
            })
            .unwrap();
        assert_eq!(store.reclaim_expired_run_leases(120_000).unwrap(), 0);
        let lease = store
            .acquire_worker_run_lease("scope", matter, run, 0, 120_000)
            .unwrap();
        let local_cancel = CancellationToken::new();
        let lost = CancellationToken::new();
        let started = tokio::time::Instant::now();
        let token = lease.fencing_token;
        let data_home = temp.path().to_owned();
        let (beats, mut observed) = tokio::sync::mpsc::unbounded_channel();
        let task = spawn_lease_heartbeat(lost.clone(), local_cancel.clone(), move || {
            let at = 120_000 + started.elapsed().as_millis() as i64;
            let beat = peer_store::matter::MatterStore::new(&data_home)
                .heartbeat_run_lease("scope", run, token, at)
                .is_ok();
            let _ = beats.send((at, beat));
            beat
        });
        for sec in [150_000, 180_000, 210_000] {
            tokio::time::advance(Duration::from_secs(30)).await;
            assert_eq!(observed.recv().await, Some((sec, true)));
            assert_eq!(store.reclaim_expired_run_leases(sec).unwrap(), 0);
            assert!(!local_cancel.is_cancelled());
        }
        // A stale fencing token must stop the executor on the first failed beat.
        store
            .release_run_lease("scope", run, token, 210_001)
            .unwrap();
        let newer = store
            .acquire_worker_run_lease("scope", matter, run, 0, 210_002)
            .unwrap();
        assert_ne!(token, newer.fencing_token);
        tokio::time::advance(Duration::from_secs(30)).await;
        assert_eq!(observed.recv().await, Some((240_000, false)));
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

    #[test]
    fn degraded_resume_prompt_inlines_spec_without_read_file_or_home_path() {
        let home = tempfile::tempdir().unwrap();
        let matter_id = "matter-degrade-1";
        let files = peer_store::MatterFiles::new(home.path());
        let written = files
            .write_spec(
                matter_id,
                1,
                "# Fix auth flow\n\n## Goal\nDeliver the patch cleanly.\n",
            )
            .unwrap();
        let abs_spec = format!(
            "{}/.peer-agent/matters/{matter_id}/spec.md",
            home.path().display()
        );
        let section = build_degraded_resume_section(
            home.path(),
            Some(matter_id),
            &abs_spec,
            &written.sha256,
            "progress worker_started",
        );
        assert!(section.contains("Deliver the patch cleanly."));
        assert!(section.contains(&written.sha256));
        assert!(section.contains("Latest Matter events:"));
        assert!(
            !section.contains("read_file"),
            "degraded prompt must not tell external engines to call read_file: {section}"
        );
        assert!(
            !section.contains(".peer-agent"),
            "degraded prompt must not point external engines at ~/.peer-agent path: {section}"
        );
    }
}
