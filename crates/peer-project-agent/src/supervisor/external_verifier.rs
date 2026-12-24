//! Read-only verification through the same managed transport as external Workers.
use super::*;
use crate::verifier::{
    DenyEscalationPermission, VerifierOutcome, build_verifier_prompt,
    collect_conversation_evidence_refs, decode_verifier_report, delegated_access,
};
use peer_protocol::runtime_harness::{
    DelegatedTaskContract, RuntimeBinding, RuntimeFrozenIdentity,
};
use peer_runtime::{
    conversation_host::DirectTurnOptions,
    harness::{
        HarnessRole, HarnessTranscript, RuntimePermissionTranslator, admit_worker_instance,
        worker::{
            WorkerBridge, WorkerCompletion, WorkerEpisode, WorkerObservation, WorkerTransport,
        },
    },
    manifest::FrozenRuntimeInstance,
};

impl SessionSupervisor {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run_external_verifier(
        &self,
        plan: &Value,
        worker_refs: &HashSet<String>,
        run_id: &str,
        focus: Option<&str>,
        binding: RuntimeBinding,
        family: String,
        instance: FrozenRuntimeInstance,
        cancel: &CancellationToken,
    ) -> Result<VerifierOutcome, ProjectError> {
        let origin = &plan["delegationOrigin"];
        let workspace = origin["workspaceId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?;
        let plan_id = plan["planId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?;
        let hub = self
            .parent_coordination
            .as_ref()
            .ok_or_else(|| ProjectError::code("LEASE_REQUIRED"))?;
        let host_epoch = hub
            .lease_epoch(workspace)
            .ok_or_else(|| ProjectError::code("LEASE_REQUIRED"))?;
        let delivery = &plan["deliveryBinding"];
        let is_worktree = match delivery["effectiveIsolation"].as_str() {
            Some("worktree") => true,
            Some("none") => false,
            _ => return Err(ProjectError::code("runtime_checkout_unverified")),
        };
        let cwd_buf = if is_worktree {
            if !crate::worktree::verify_binding(delivery) {
                return Err(ProjectError::code("runtime_checkout_unverified"));
            }
            PathBuf::from(
                delivery["worktreePath"]
                    .as_str()
                    .ok_or_else(|| ProjectError::code("runtime_checkout_unverified"))?,
            )
        } else {
            let raw = delivery["executionRoot"]
                .as_str()
                .or_else(|| delivery["targetWorkspacePath"].as_str())
                .ok_or_else(|| ProjectError::code("runtime_checkout_unverified"))?;
            let canonical = Path::new(raw)
                .canonicalize()
                .map_err(|_| ProjectError::code("runtime_checkout_unverified"))?;
            if !canonical.is_dir()
                || !self.workspace_binding_current(workspace, &canonical)
                || !crate::worktree::verify_target(&self.data_home, &canonical, delivery)
            {
                return Err(ProjectError::code("runtime_checkout_unverified"));
            }
            canonical
        };
        let cwd = cwd_buf.as_path();
        let verify_checkout = || -> bool {
            if is_worktree {
                crate::worktree::verify_binding(delivery)
            } else {
                cwd.is_dir()
                    && self.workspace_binding_current(workspace, cwd)
                    && crate::worktree::verify_target(&self.data_home, cwd, delivery)
            }
        };
        let access = delegated_access(&self.data_home, workspace)?;
        let policy = access.snapshot()?;
        let permission = RuntimePermissionTranslator::ReadOnly;
        admit_worker_instance(&instance, &binding, permission)
            .await
            .map_err(|error| ProjectError::new(error.code, json!(error).to_string()))?;
        let authority = || {
            !cancel.is_cancelled()
                && hub.lease_epoch(workspace).as_deref() == Some(host_epoch.as_str())
                && access.snapshot().ok() == Some(policy)
        };
        if !authority() {
            return Err(ProjectError::code("runtime_authority_changed"));
        }
        let worktree_id = if is_worktree {
            let (dev, ino) = peer_store::path_dev_ino(cwd)
                .map_err(|_| ProjectError::code("runtime_checkout_unverified"))?;
            Some(format!("{dev:x}-{ino:x}"))
        } else {
            None
        };
        let identity = RuntimeFrozenIdentity {
            control_fingerprint: None,
            run_runtime_kind: instance.kind(),
            runtime_instance_id: instance.instance.settings.instance_id.clone(),
            manifest_id: Some(instance.manifest().id.clone()),
            instance_config_fingerprint: Some(crate::sha256_json(&json!(
                instance.instance.settings
            ))),
            model_provider_id: None,
            model: binding.model.clone(),
            effort: binding.effort.clone(),
            fast_mode: binding.fast_mode,
            profile_revision: None,
            account_scope: None,
            account_usage_revision: None,
            worktree_id,
            run_id: plan_id.to_owned(),
            turn_id: run_id.to_owned(),
            attempt_id: run_id.to_owned(),
        };
        let invalid = || ProjectError::code("verifier_parent_untrusted");
        let locator = self
            .profiles
            .read_strict(workspace)?
            .filter(BotProfile::is_active)
            .and_then(|p| p.agent_conversation_id)
            .ok_or_else(invalid)?;
        let parent_meta = peer_store::PolicyStore::new(&self.data_home)
            .registered_bot_metadata(workspace, &locator)?
            .ok_or_else(invalid)?;
        let parent = parent_meta["id"].as_str().ok_or_else(invalid)?;
        let current = self.read_plan(plan_id)?;
        if origin["parentConversationId"] != parent
            || current["delegationOrigin"]["workspaceId"] != workspace
            || current["delegationOrigin"]["sessionId"] != origin["sessionId"]
            || !origin["sessionId"].is_string()
            || current["delegationOrigin"]["parentConversationId"] != parent
            || current["delegationOrigin"]["followUpEpoch"] != origin["followUpEpoch"]
            || current["deliveryBinding"] != plan["deliveryBinding"]
            || !(verification::is_verifying_run(&current, run_id)
                || (plan["reviewLease"] == run_id
                    && peer_store::matter::MatterStore::new(&self.data_home)
                        .read(workspace, |r| {
                            r.ok_or(peer_store::matter::MatterStoreError::NotFound)?
                                .active_review(plan_id, run_id)
                        })
                        .unwrap_or(false)))
        {
            return Err(invalid());
        }
        self.conversations.create_project_conversation(
            &NewProjectConversation {
                id: Some(run_id),
                title: "Independent verification",
                workspace_id: workspace,
                workspace_path: parent_meta["workspacePath"].as_str(),
                role: "work_session",
                parent_conversation_id: Some(parent),
                mode: "goal",
                created_at: &now_iso(),
            },
            None,
            None,
        )?;
        let bridge = WorkerBridge::new(instance.kind()).map_err(ProjectError::code)?;
        let (mut allowed, provider) = bridge.projection();
        // Native engine tool bridges can only read in a verifier episode.
        allowed.retain(|capability| capability == "local.file.read");
        let local_cancel = cancel.child_token();
        let _cancel_on_drop = local_cancel.clone().drop_guard();
        let launched = crate::runner::external_launch::ExternalTurn {
            home: &self.data_home,
            workspace,
            root: cwd,
            permission,
            conversation: run_id,
            matter: None,
            matter_run_id: None,
            role: HarnessRole::Worker,
            steward: None,
            matter_host: None,
            task_commit: None,
            verified_read_roots: Vec::new(),
        }
        .launch_resources(&instance, &identity, &local_cancel)
        .await?;
        let crate::runner::external_launch::ExternalLaunch {
            resources: launch,
            context_note,
            ..
        } = launched;
        let mut binding = binding;
        if let Some(model) = launch.model() {
            binding.model = Some(model.to_owned());
        }
        let runtime = NativeConversationRuntime::new(&self.data_home, access.clone())
            .with_worker_runtime(identity.clone(), workspace, None)
            .with_delegated_contract(DelegatedTaskContract {
                session_id: run_id.to_owned(),
                follow_up_epoch: origin["followUpEpoch"].as_u64().unwrap_or_default(),
                plan_id: Some(plan_id.to_owned()),
                read_only: true,
                ..Default::default()
            })
            .with_verified_delivery_scope(cwd, plan_id)?;
        let mut deny = DenyEscalationPermission;
        let mut tools = runtime
            .begin_external_worker_turn(
                DirectTurnOptions {
                    workspace_id: workspace,
                    workspace: cwd,
                    conversation_id: run_id,
                    turn_id: run_id,
                    host_epoch: &host_epoch,
                    holds_lease: &authority,
                    allowlist: &allowed,
                },
                &mut deny,
                &local_cancel,
                vec![provider],
            )
            .await?;
        if let Err(error) = tools.reserve_external_worker() {
            Box::pin(tools.finish()).await?;
            return Err(error.into());
        }
        let transport = WorkerTransport {
            primary: None,
            home: &self.data_home,
            cwd,
            instance: &instance,
            binding: &binding,
            permissions: permission,
            resume: None,
            unknown_outcome: false,
            attachment_root: peer_runtime::providers::canonical_attachment_files_root(
                &self.data_home,
                workspace,
            ),
            verified_read_roots: Vec::new(),
        };
        let prompt = crate::runner::external_launch::with_context_note(
            context_note.as_deref(),
            build_verifier_prompt(plan, worker_refs, focus),
        );
        let mut frozen = None;
        let mut content = String::new();
        let operation = launch
            .run(transport.run(
                &bridge,
                WorkerEpisode {
                    tools: Some(&mut tools),
                    identity,
                    transcript: HarnessTranscript::new(
                        &self.data_home,
                        run_id,
                        workspace,
                        None,
                        HarnessRole::Worker,
                    ),
                    prompt: &prompt,
                    prompt_without_control: None,
                    cancel: &local_cancel,
                    authority: &authority,
                    authority_check: None,
                    freeze: &mut |identity, _| {
                        if !authority() || !verify_checkout() {
                            return Err("runtime_authority_changed");
                        }
                        frozen = Some(identity.clone());
                        Ok(())
                    },
                    observe: &mut |event| {
                        if let WorkerObservation::Text(text) = event {
                            let bounded = crate::runner::clip_utf8_bytes(
                                &text,
                                64_000usize.saturating_sub(content.len()),
                            );
                            content.push_str(bounded);
                        }
                    },
                },
            ))
            .await;
        Box::pin(tools.finish()).await?;
        match operation.map_err(ProjectError::code)? {
            WorkerCompletion::Completed if authority() => {}
            WorkerCompletion::Cancelled if plan["reviewLease"] == run_id => {
                return Err(ProjectError::code("verifier_cancelled_and_closed"));
            }
            WorkerCompletion::Cancelled => return Err(ProjectError::code("CANCELLED")),
            WorkerCompletion::Interrupted(code) => return Err(ProjectError::code(code)),
            _ => return Err(ProjectError::code("verifier_engine_failed")),
        }
        let frozen = frozen.ok_or_else(|| ProjectError::code("verifier_engine_failed"))?;
        let mut allowed_refs = worker_refs.clone();
        let mut verifier_evidence_refs = Vec::new();
        collect_conversation_evidence_refs(
            &peer_store::ToolProvenance::new(&self.data_home),
            run_id,
            &mut allowed_refs,
            &mut verifier_evidence_refs,
        );
        if let Some(report) = decode_verifier_report(&content)
            && (!report.passed
                || report
                    .evidence_refs
                    .iter()
                    .all(|reference| allowed_refs.contains(reference)))
        {
            return Ok(VerifierOutcome::Verified {
                report,
                verifier_conversation_id: run_id.to_owned(),
                verifier_model_id: frozen.model.unwrap_or_else(|| "default".into()),
                same_family_as_worker: origin["modelSelection"]["worker"]["family"] == family,
                verifier_evidence_refs,
            });
        }
        Ok(VerifierOutcome::InvalidReport {
            error: "verifier_report_invalid",
            summary: "The verifier did not return an evidence-backed structured report.".into(),
            verifier_conversation_id: run_id.to_owned(),
        })
    }
}
