use super::{NativeModel, ProjectError, SessionSupervisor, Value, json};
use crate::BotProfile;
use peer_protocol::runtime_harness::{
    ContextHandoffPack, RuntimeBinding, RuntimeFrozenIdentity, RuntimeKind, WorkerRuntimeSpec,
};
use peer_runtime::{
    manifest::RuntimeInstanceStore,
    model_catalog::{RoutedRoleTarget, resolve_worker_role_target},
};
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkerSelection {
    pub binding: RuntimeBinding,
    pub manifest_id: String,
    pub fingerprint: String,
    pub model_selection: Option<Value>,
}

pub(super) struct SessionRuntimeHandoff {
    pub pack: ContextHandoffPack,
    pub source_session: String,
    pub commit: Option<String>,
    pub repo_key: Option<String>,
}

impl WorkerSelection {
    pub(crate) fn resolve(
        home: &std::path::Path,
        workspace: &str,
        requested: Option<&WorkerRuntimeSpec>,
        profile: Option<&BotProfile>,
        read_only: bool,
        worktree: bool,
    ) -> Result<Self, ProjectError> {
        let permissions = if read_only {
            peer_runtime::harness::RuntimePermissionTranslator::ReadOnly
        } else {
            let (level, _) = crate::verifier::delegated_access(home, workspace)?.snapshot()?;
            if level == peer_protocol::LocalAccessLevel::RestrictedLocal {
                return Err(ProjectError::code("write_not_authorized"));
            }
            level.into()
        };
        let bot_default = profile.and_then(|profile| profile.runtime_binding.as_ref());
        let routed = if requested.is_none() && bot_default.is_none() {
            resolve_worker_role_target(
                home,
                if read_only {
                    "explorer"
                } else {
                    "session_worker"
                },
                profile.and_then(|profile| profile.model_policy.as_ref()),
                read_only,
                worktree,
            )
            .map_err(|error| ProjectError::new(error.code, error.detail))?
        } else {
            None
        };
        let mut routed_selection = None;
        let (binding, instance) = match routed {
            Some(RoutedRoleTarget::External {
                binding,
                instance,
                family,
            }) => {
                let selected = crate::runtime_binding::DirectRuntimeSelection { binding, instance }
                    .persist_discovered(home)?;
                routed_selection = Some(json!({
                    "runtimeId": selected.binding.instance_id,
                    "providerId": selected.binding.instance_id,
                    "modelId": selected.binding.model.as_deref().unwrap_or("default"),
                    "family": family,
                    "reasoningEffort": selected.binding.effort,
                }));
                (selected.binding, selected.instance)
            }
            routed => {
                if let Some(RoutedRoleTarget::Peer(selection)) = routed {
                    routed_selection = Some(selection.selection);
                }
                RuntimeInstanceStore::new(home)
                    .freeze_worker(requested, bot_default)
                    .map_err(|error| ProjectError::code(error.code))?
            }
        };
        if binding.kind != RuntimeKind::Peer {
            let probe_instance = instance.clone();
            let probe_binding = binding.clone();
            let checked = std::thread::Builder::new()
                .name("peer-worker-admission".into())
                .spawn(move || {
                    let reactor = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(|_| ProjectError::code("runtime_probe_failed"))?;
                    reactor
                        .block_on(peer_runtime::harness::admit_worker_instance(
                            &probe_instance,
                            &probe_binding,
                            permissions,
                        ))
                        .map_err(|error| ProjectError::new(error.code, json!(error).to_string()))
                })
                .map_err(|_| ProjectError::code("runtime_probe_failed"))?;
            checked
                .join()
                .map_err(|_| ProjectError::code("runtime_probe_failed"))??;
        }
        let model_selection = (binding.kind == RuntimeKind::Peer
            && (binding.model.is_some() || binding.effort.is_some()))
        .then(|| {
            peer_runtime::model_catalog::resolve_harness_model(
                home,
                "session_worker",
                profile.and_then(|p| p.model_policy.as_ref()),
                &binding,
            )
        })
        .transpose()
        .map_err(|error| ProjectError::new(error.code, error.detail))?
        .map(|candidate| candidate.selection);
        Ok(Self {
            binding,
            manifest_id: instance.manifest().id.clone(),
            fingerprint: crate::sha256_json(&json!(instance.instance.settings)),
            model_selection: routed_selection.or(model_selection),
        })
    }
}

impl SessionSupervisor {
    pub(super) fn prepare_session_runtime_handoff(
        &self,
        workspace: &str,
        plan: &Value,
        requested: &WorkerRuntimeSpec,
    ) -> Result<Option<SessionRuntimeHandoff>, ProjectError> {
        let origin = &plan["delegationOrigin"];
        let identity = crate::session_projection::frozen_runtime_identity(plan)
            .map(|raw| serde_json::from_value::<RuntimeFrozenIdentity>(raw.clone()))
            .transpose()
            .map_err(|_| ProjectError::code("HANDOFF_SOURCE_INVALID"))?;
        let source_instance = identity
            .as_ref()
            .map(|id| id.runtime_instance_id.as_str())
            .or_else(|| origin["workerRuntimeSelection"]["binding"]["instanceId"].as_str())
            .unwrap_or("peer-builtin");
        if source_instance == requested.instance_id
            || (matches!(source_instance, "peer-builtin" | "local:peer")
                && matches!(
                    requested.instance_id.as_str(),
                    "peer-builtin" | "local:peer"
                ))
        {
            return Ok(None);
        }
        self.guard_handoff_plan(plan)?;
        if origin["matterId"].is_string() {
            return Err(ProjectError::code("HANDOFF_MATTER_RPC_REQUIRED"));
        }
        let identity = identity.ok_or_else(|| ProjectError::code("HANDOFF_SOURCE_UNAVAILABLE"))?;
        let session = origin["sessionId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("HANDOFF_SOURCE_UNAVAILABLE"))?;
        let binding = &plan["deliveryBinding"];
        let commit = if binding["executionIsolation"] == "worktree" {
            Some(
                crate::worktree::candidate_worktree_revision(binding)
                    .filter(|revision| revision["clean"] == true)
                    .and_then(|revision| revision["commit"].as_str().map(str::to_owned))
                    .ok_or_else(|| ProjectError::code("HANDOFF_BLOCKED_WORKTREE_UNSETTLED"))?,
            )
        } else if origin["readOnly"] == true {
            None
        } else {
            return Err(ProjectError::code("HANDOFF_BLOCKED_WORKTREE_UNSETTLED"));
        };
        let report = self.read_report(workspace, session)?;
        let pack = peer_runtime::context_handoff::build_context_handoff(ContextHandoffPack {
            pack_version: 0,
            source_runtime_instance_id: identity.runtime_instance_id,
            source_runtime_kind: Some(identity.run_runtime_kind),
            source_attempt_id: Some(identity.attempt_id.clone()),
            matter_id: None,
            current_goal: plan["goal"].as_str().unwrap_or_default().to_owned(),
            decisions: Vec::new(),
            touched_files: report.changed_files,
            file_revisions: Default::default(),
            recent_turns_summary: format!(
                "Last Worker finished as {}. Original records remain in Peer.",
                report.summary.status
            ),
            open_questions: Vec::new(),
            source_links: vec![format!("peer-run://{session}/{}", identity.attempt_id)],
        })
        .map_err(ProjectError::code)?;
        Ok(Some(SessionRuntimeHandoff {
            pack,
            source_session: session.to_owned(),
            commit,
            repo_key: binding["repoKey"].as_str().map(str::to_owned),
        }))
    }

    pub(crate) fn guard_handoff_plan(&self, plan: &Value) -> Result<(), ProjectError> {
        self.authorize_plan(plan)?;
        let status = super::derive_session_status(plan);
        let origin = &plan["delegationOrigin"];
        if matches!(status.as_str(), "awaiting_outcome" | "interrupted")
            || super::worktree_lifecycle::worktree_write_reconciliation_pending(plan)
            || origin["cancellation"]["phase"] == "unknown"
            || origin["runtimeOutcome"] == "unknown"
        {
            return Err(ProjectError::code("HANDOFF_BLOCKED_UNKNOWN_OUTCOME"));
        }
        if !super::session_execution_ended(plan) {
            return Err(ProjectError::code("HANDOFF_BLOCKED_ACTIVE_RUN"));
        }
        if self.has_unsettled_write(plan)? {
            return Err(ProjectError::code("HANDOFF_BLOCKED_UNKNOWN_OUTCOME"));
        }
        if let Some(identity) = crate::session_projection::frozen_runtime_identity(plan)
            && identity["runRuntimeKind"] != "peer"
        {
            let identity = serde_json::from_value(identity.clone())
                .map_err(|_| ProjectError::code("HANDOFF_SOURCE_INVALID"))?;
            let conversation = origin["workerConversationId"]
                .as_str()
                .or_else(|| plan["conversationId"].as_str())
                .ok_or_else(|| ProjectError::code("HANDOFF_SOURCE_INVALID"))?;
            let workspace = origin["workspaceId"]
                .as_str()
                .ok_or_else(|| ProjectError::code("HANDOFF_SOURCE_INVALID"))?;
            let transcript = peer_runtime::harness::HarnessTranscript::new(
                &self.data_home,
                conversation,
                workspace,
                origin["matterId"].as_str(),
                peer_runtime::harness::HarnessRole::Worker,
            );
            if !transcript
                .receipt(&identity)
                .map_err(ProjectError::code)?
                .is_some_and(|row| {
                    row["phase"] == "terminal"
                        && matches!(
                            row["status"].as_str(),
                            Some("completed" | "failed" | "interrupted" | "cancelled")
                        )
                })
            {
                return Err(ProjectError::code("HANDOFF_BLOCKED_UNKNOWN_OUTCOME"));
            }
        }
        Ok(())
    }

    pub(crate) fn resolve_worker_selection(
        &self,
        workspace: &str,
        requested: Option<&WorkerRuntimeSpec>,
        read_only: bool,
    ) -> Result<WorkerSelection, ProjectError> {
        self.resolve_worker_selection_for_isolation(workspace, requested, read_only, true)
    }

    pub(super) fn resolve_worker_selection_for_isolation(
        &self,
        workspace: &str,
        requested: Option<&WorkerRuntimeSpec>,
        read_only: bool,
        worktree: bool,
    ) -> Result<WorkerSelection, ProjectError> {
        let profile = self.profiles.read_strict(workspace)?;
        WorkerSelection::resolve(
            &self.data_home,
            workspace,
            requested,
            profile.as_ref(),
            read_only,
            worktree,
        )
    }

    pub(super) async fn worker_runtime_identity(
        &self,
        plan: &Value,
        profile: Option<&BotProfile>,
        model: &NativeModel,
        owns: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<RuntimeFrozenIdentity, ProjectError> {
        let origin = &plan["delegationOrigin"];
        let plan_id = plan["planId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?;
        let epoch = origin["followUpEpoch"].as_u64().unwrap_or(0);
        let generation = origin["executionGeneration"].as_str().unwrap_or(plan_id);
        let current = |p: &Value| p["generation"] == generation && p["epoch"] == epoch;
        let read = |entry: &Value| -> Result<RuntimeFrozenIdentity, ProjectError> {
            let frozen: RuntimeFrozenIdentity =
                serde_json::from_value(entry["identity"].clone())
                    .map_err(|_| ProjectError::code("invalid_runtime_identity"))?;
            if frozen.run_id != plan_id {
                return Err(ProjectError::code("frozen_runtime_unavailable"));
            }
            crate::runtime_binding::validate_frozen(&self.data_home, &frozen, model)?;
            Ok(frozen)
        };
        if current(&origin["runtimeAdmission"]) {
            return read(&origin["runtimeAdmission"]);
        }
        let selection: Option<WorkerSelection> = origin
            .get("workerRuntimeSelection")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| ProjectError::code("invalid_runtime_binding"))?;
        let binding = match origin.get("runtimeOverride") {
            Some(v) => Some(
                serde_json::from_value(v.clone())
                    .map_err(|_| ProjectError::code("invalid_runtime_binding"))?,
            ),
            None => selection
                .as_ref()
                .map(|selection| selection.binding.clone())
                .or_else(|| profile.and_then(|p| p.runtime_binding.clone())),
        };
        if let Some(binding) = &binding {
            crate::runtime_binding::admit(binding, peer_runtime::harness::HarnessRole::Worker)
                .await?;
        }
        let mut frozen =
            crate::runtime_binding::freeze_direct(&self.data_home, profile, model, plan_id)?;
        if let Some(selection) = selection {
            let instance = RuntimeInstanceStore::new(&self.data_home)
                .freeze(Some(&selection.binding))
                .map_err(|error| ProjectError::code(error.code))?;
            if crate::sha256_json(&json!(instance.instance.settings)) != selection.fingerprint {
                return Err(ProjectError::code("frozen_runtime_unavailable"));
            }
            frozen.runtime_instance_id = instance.instance.settings.instance_id;
            frozen.instance_config_fingerprint = Some(selection.fingerprint);
            frozen.manifest_id = Some(selection.manifest_id);
        }
        frozen.attempt_id = origin["initialAttemptId"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        frozen.turn_id = frozen.attempt_id.clone();
        let isolation = &plan["deliveryBinding"];
        if isolation["executionIsolation"] == "worktree" {
            let path = isolation["worktreePath"]
                .as_str()
                .ok_or_else(|| ProjectError::code("worktree_identity_unavailable"))?;
            let (dev, ino) = peer_store::path_dev_ino(std::path::Path::new(path))
                .map_err(|_| ProjectError::code("worktree_identity_unavailable"))?;
            frozen.worktree_id = Some(format!("{dev:x}-{ino:x}"));
        }
        let _guard = self.transition_lock()?;
        let mut latest = self.read_plan(plan_id)?;
        self.authorize_plan(&latest)?;
        if !owns()
            || latest["delegationOrigin"]["executionGeneration"] != origin["executionGeneration"]
            || latest["delegationOrigin"]["followUpEpoch"] != origin["followUpEpoch"]
            || latest["deliveryBinding"] != *isolation
        {
            return Err(ProjectError::code("session_state_changed"));
        }
        if current(&latest["delegationOrigin"]["runtimeAdmission"]) {
            return read(&latest["delegationOrigin"]["runtimeAdmission"]);
        }
        latest["delegationOrigin"]["runtimeAdmission"] =
            json!({"generation":generation,"epoch":epoch,"identity":frozen});
        self.write_plan(&latest)?;
        Ok(frozen)
    }
}
