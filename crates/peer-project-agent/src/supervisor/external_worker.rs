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
        admit_worker_instance(&instance, &selection.binding, permissions)
            .await
            .map_err(|error| ProjectError::new(error.code, json!(error).to_string()))?;
        if !owns() || access.snapshot()? != policy {
            return Err(ProjectError::code("runtime_authority_changed"));
        }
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
                || access.snapshot().ok() != Some(policy)
                || latest["delegationOrigin"]["phase"] != "running"
                || latest["deliveryBinding"] != *binding
            {
                return Err("runtime_authority_changed");
            }
            Self::check_episode_generation(plan, &latest).map_err(|error| error.code)?;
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
        let authority = || owns() && access.snapshot().ok() == Some(policy);
        let local_cancel = cancel.child_token();
        let launched = crate::runner::external_launch::ExternalTurn {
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
        }
        .launch_resources(&instance, &frozen, &local_cancel)
        .await?;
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
        let matter_id = origin["matterId"].as_str();
        let lease_token = if let Some(matter) = matter_id {
            Some(
                crate::matter::admit_external_run(
                    &self.data_home,
                    workspace,
                    matter,
                    session,
                    cwd,
                    binding["baselineCommit"].as_str(),
                    Some(epoch),
                )
                .map_err(|_| WorkerCheckoutFailure::LeaseChanged)?
                .ok_or(WorkerCheckoutFailure::LeaseChanged)?,
            )
        } else {
            None
        };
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
        let lease_beat = if let (Some(matter), Some(token)) = (matter_id, lease_token) {
            if crate::matter::beat_external_lease(
                &self.data_home,
                workspace,
                matter,
                session,
                token,
            )
            .is_err()
            {
                Box::pin(tools.finish()).await?;
                return Err(WorkerCheckoutFailure::LeaseChanged.into());
            }
            Some(spawn_lease_heartbeat(
                self.data_home.clone(),
                workspace.to_owned(),
                matter.to_owned(),
                session.to_owned(),
                token,
            ))
        } else {
            None
        };
        let mut lease_beat = AbortOnDrop(lease_beat);
        let transport = WorkerTransport {
            home: &self.data_home,
            cwd,
            instance: &instance,
            binding: &selection.binding,
            permissions,
            resume,
            unknown_outcome: false,
        };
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
            .transpose()
            .map_err(ProjectError::code)?
            .flatten();
        if receipt
            .as_ref()
            .is_some_and(|row| row["phase"] != "terminal" || row["status"] == "effect_unknown")
            || result
                .as_ref()
                .is_err_and(|error| *error == "runtime_stop_unconfirmed")
        {
            drop(tools);
            return self.retain_external_unknown(plan, workspace, session, owns);
        }
        if Box::pin(tools.finish()).await.is_err() {
            return self.retain_external_unknown(plan, workspace, session, owns);
        }
        if let Some(matter) = matter_id {
            lease_beat.abort();
            let _ =
                crate::matter::release_external_lease(&self.data_home, workspace, matter, session);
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

struct AbortOnDrop(Option<tokio::task::JoinHandle<()>>);

impl AbortOnDrop {
    fn abort(&mut self) {
        if let Some(handle) = self.0.take() {
            handle.abort();
        }
    }
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.abort();
    }
}

fn spawn_lease_heartbeat(
    home: std::path::PathBuf,
    scope: String,
    matter: String,
    run: String,
    token: i64,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(30));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ticker.tick().await;
        loop {
            ticker.tick().await;
            let _ = crate::matter::beat_external_lease(&home, &scope, &matter, &run, token);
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
