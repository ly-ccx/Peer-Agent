//! Direct-turn snapshots are written before cognition and recovered by the
//! original turn identity. The profile only selects future attempts.
use crate::{BotProfile, ProjectError};
use peer_protocol::runtime_harness::{
    LockedConversationRuntime, RuntimeFrozenIdentity, RuntimeKind,
};
use peer_runtime::model::NativeModel;
use peer_store::{
    StoreError,
    usage_accounts::{AccountGeneration, UsageAccounts},
};
use serde_json::{Value, json};
use std::{collections::HashSet, path::Path};

use peer_protocol::runtime_harness::RuntimeBinding;
use peer_runtime::manifest::{FrozenRuntimeInstance, InstanceStoreError, RuntimeInstanceStore};

#[derive(Debug)]
pub struct DirectRuntimeSelection {
    pub binding: RuntimeBinding,
    pub instance: FrozenRuntimeInstance,
}

impl DirectRuntimeSelection {
    pub(crate) fn resolve(
        home: &Path,
        requested: Option<&RuntimeBinding>,
        recovered: Option<&RuntimeFrozenIdentity>,
        use_global_default: bool,
    ) -> Result<Self, InstanceStoreError> {
        let store = RuntimeInstanceStore::new(home);
        let recovered_acp = if let Some(identity) =
            recovered.filter(|identity| identity.run_runtime_kind == RuntimeKind::Acp)
        {
            let snapshot = store.list()?;
            Some(
                peer_runtime::manifest::find_enabled(&snapshot, &identity.runtime_instance_id)?
                    .settings
                    .manifest_id
                    .clone(),
            )
        } else {
            None
        };
        let previous = recovered.map(|identity| RuntimeBinding {
            kind: identity.run_runtime_kind,
            acp_product_id: recovered_acp,
            instance_id: (!matches!(
                identity.runtime_instance_id.as_str(),
                "local:codex" | "local:claude" | "local:peer"
            ))
            .then(|| identity.runtime_instance_id.clone()),
            model: identity.model.clone(),
            effort: identity.effort.clone(),
            ..RuntimeBinding::default()
        });
        let peer = RuntimeBinding::default();
        let requested = previous
            .as_ref()
            .or(requested)
            .or_else(|| (!use_global_default).then_some(&peer));
        let instance = store.freeze(requested)?;
        let binding = requested.cloned().unwrap_or_else(|| RuntimeBinding {
            kind: instance.kind(),
            instance_id: (instance.kind() == RuntimeKind::Acp)
                .then(|| instance.instance.settings.instance_id.clone()),
            acp_product_id: (instance.kind() == RuntimeKind::Acp)
                .then(|| instance.manifest().id.clone()),
            ..RuntimeBinding::default()
        });
        Ok(Self { binding, instance })
    }
}

fn account_error(error: Box<dyn std::error::Error + Send + Sync>) -> ProjectError {
    use rusqlite::{Error, ErrorCode};
    let code = match error.downcast_ref::<StoreError>() {
        Some(StoreError::LockBusy) => "config_lock_busy",
        Some(StoreError::VersionChanged | StoreError::LockOwnershipChanged) => {
            "account_version_changed"
        }
        _ if matches!(
            error.downcast_ref::<Error>(),
            Some(Error::SqliteFailure(err, _))
                if matches!(err.code, ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
        ) =>
        {
            "account_db_busy"
        }
        _ => "account_state_unavailable",
    };
    ProjectError::code(code)
}

pub(crate) fn read_account_generation(
    home: &Path,
    provider: &str,
) -> Result<Option<AccountGeneration>, ProjectError> {
    if !home.join("llm-providers.json").exists() {
        return Ok(None);
    }
    let channel = provider.split_once("::").map_or(provider, |(id, _)| id);
    UsageAccounts::open(home)
        .and_then(|mut db| db.peer_channel(home, channel))
        .map_err(account_error)
}

/// The direct Bot runs on the Core's local event loop. SQLite and config lock
/// busy windows must leave its lease and unrelated workspace RPCs responsive.
pub(crate) async fn direct_admission(
    home: &Path,
    profile: Option<&BotProfile>,
    model: &NativeModel,
    turn: &str,
    recovered: Option<RuntimeFrozenIdentity>,
) -> Result<RuntimeFrozenIdentity, ProjectError> {
    let (home, profile, model, turn) = (
        home.to_owned(),
        profile.cloned(),
        model.clone(),
        turn.to_owned(),
    );
    tokio::task::spawn_blocking(move || {
        if let Some(identity) = recovered {
            validate_frozen(&home, &identity, &model)?;
            Ok(identity)
        } else {
            freeze_direct(&home, profile.as_ref(), &model, &turn)
        }
    })
    .await
    .map_err(|_| ProjectError::code("account_state_unavailable"))?
}

pub(crate) fn freeze_direct(
    home: &Path,
    profile: Option<&BotProfile>,
    model: &NativeModel,
    turn: &str,
) -> Result<RuntimeFrozenIdentity, ProjectError> {
    let account = read_account_generation(home, model.provider_id())?;
    Ok(RuntimeFrozenIdentity {
        run_runtime_kind: RuntimeKind::Peer,
        runtime_instance_id: "local:peer".into(),
        manifest_id: Some("peer".into()),
        instance_config_fingerprint: None,
        model_provider_id: Some(model.provider_id().into()),
        model: Some(model.model_id().into()),
        effort: model.reasoning_effort().map(str::to_owned),
        profile_revision: profile.map(|p| crate::sha256_json(&json!(p))),
        account_scope: account.as_ref().map(|g| g.account_scope.clone()),
        account_usage_revision: account.map(|g| g.account_usage_revision),
        worktree_id: None,
        run_id: turn.into(),
        turn_id: turn.into(),
        attempt_id: turn.into(),
    })
}
pub(crate) async fn admit(
    binding: &peer_protocol::runtime_harness::RuntimeBinding,
    role: peer_runtime::harness::HarnessRole,
) -> Result<(), ProjectError> {
    peer_runtime::harness::RuntimeCatalog::admit(binding, role)
        .await
        .map_err(|denied| ProjectError::new(denied.code, json!(denied).to_string()))
}

/// Preserve the attempt before returning a provider rejection. Its durable
/// conversation remains the authority for steps, pending effects and Evidence.
pub(crate) fn interruption(
    home: &Path,
    model_provider: &str,
    frozen: &RuntimeFrozenIdentity,
    conversation: &str,
    matter: Option<&str>,
    error: &peer_runtime::model::ModelError,
) -> Option<serde_json::Value> {
    let kind = error.limit_kind()?;
    let channel = model_provider
        .split_once("::")
        .map_or(model_provider, |(id, _)| id);
    let mut receipt = json!({"kind":kind,"observedAt":crate::now_iso(),"retryAfterMs":error.retry_after_ms,
        "runtimeIdentity":frozen,"conversationId":conversation,"matterId":matter,"resumePolicy":"reconcile_attempt"});
    if frozen.account_scope.is_some() && frozen.account_usage_revision.is_some() {
        let indexed = UsageAccounts::open(home).and_then(|db| {
            db.record_interruption(
                channel,
                frozen,
                &receipt,
                chrono::Utc::now().timestamp_millis(),
            )
        });
        if !matches!(indexed, Ok(true)) {
            receipt["indexStatus"] = json!("generation_unavailable");
        }
    }
    Some(receipt)
}

pub(crate) fn validate_frozen(
    home: &Path,
    frozen: &RuntimeFrozenIdentity,
    model: &NativeModel,
) -> Result<(), ProjectError> {
    if frozen.run_runtime_kind != RuntimeKind::Peer
        || frozen.model.as_deref() != Some(model.model_id())
        || frozen.effort.as_deref() != model.reasoning_effort()
        || frozen
            .model_provider_id
            .as_deref()
            .is_some_and(|p| p != model.provider_id())
    {
        return Err(ProjectError::code("frozen_runtime_unavailable"));
    }
    if frozen.account_usage_revision.is_some() {
        let current = read_account_generation(home, model.provider_id())?;
        if !current.is_some_and(|g| {
            Some(&g.account_scope) == frozen.account_scope.as_ref()
                && Some(&g.account_usage_revision) == frozen.account_usage_revision.as_ref()
        }) {
            return Err(ProjectError::code("account_version_changed"));
        }
    }
    Ok(())
}

/// A direct conversation belongs either to the Bot's primary thread or to a
/// Core-created sibling indexed under that primary thread.
pub(crate) fn direct_conversation_owned(
    profile: &BotProfile,
    id: &str,
    metadata: &serde_json::Value,
) -> bool {
    metadata["id"] == id
        && profile
            .agent_conversation_id
            .as_deref()
            .is_some_and(|root| {
                peer_store::is_project_direct_conversation(metadata, &profile.workspace_id, root)
            })
}

pub(crate) fn matter_conversation_owned(profile: &BotProfile, id: &str, metadata: &Value) -> bool {
    metadata["id"] == id
        && metadata["role"] == "matter_thread"
        && metadata["mode"] == "project_agent"
        && metadata["workspaceId"] == profile.workspace_id
        && profile
            .agent_conversation_id
            .as_deref()
            .is_some_and(|root| metadata["parentConversationId"] == root)
}

pub(crate) fn external_conversation_owned(
    profile: &BotProfile,
    id: &str,
    metadata: &Value,
) -> bool {
    direct_conversation_owned(profile, id, metadata)
        || matter_conversation_owned(profile, id, metadata)
}

const ACTIVE_DIRECT_HANDOFF_LIMIT: usize = 32;

/// The Bot's current direct thread. Prefer a stored active id when that
/// conversation is still owned, otherwise the immutable root, then follow
/// `handoffDestinationId` to the newest live tail.
pub(crate) fn resolve_active_direct_conversation_id(
    profile: &BotProfile,
    mut read_metadata: impl FnMut(&str) -> Option<Value>,
) -> Option<String> {
    let owned = |id: &str, meta: &Value| {
        crate::is_valid_workspace_id(id) && direct_conversation_owned(profile, id, meta)
    };
    let mut current = None;
    if let Some(id) = profile
        .active_conversation_id
        .as_deref()
        .filter(|id| crate::is_valid_workspace_id(id))
        && let Some(meta) = read_metadata(id)
        && owned(id, &meta)
    {
        current = Some(id.to_owned());
    }
    if current.is_none() {
        let id = profile.agent_conversation_id.as_deref()?;
        let meta = read_metadata(id)?;
        if !owned(id, &meta) {
            return None;
        }
        current = Some(id.to_owned());
    }
    walk_direct_chain(profile, current?, |id| Ok(read_metadata(id)), None)
        .ok()
        .flatten()
}

/// A stored active pointer alone cannot authorize a delegated session.
pub(crate) fn authorized_main_conversation(
    home: &Path,
    profile: &BotProfile,
    candidate: &str,
) -> Result<bool, ProjectError> {
    if let Some(bot) = profile.registration_id.as_deref()
        && home
            .join(peer_store::matter::MATTER_DATABASE)
            .try_exists()
            .map_err(|_| ProjectError::code("coordination_read_recovering"))?
    {
        let valid = peer_store::matter::MatterStore::new(home)
            .read::<_, peer_store::matter::MatterStoreError>(&profile.workspace_id, |read| {
                read.ok_or(peer_store::matter::MatterStoreError::NotFound)?
                    .is_registered_parent(bot, candidate)
            })
            .map_err(|_| ProjectError::code("coordination_read_recovering"))?;
        if valid {
            return Ok(true);
        }
    }
    let conversations = peer_store::ConversationStore::new(home);
    let Some(root) = profile.agent_conversation_id.as_deref() else {
        return Ok(false);
    };
    if candidate == root {
        return Ok(true);
    }
    if !crate::is_valid_workspace_id(candidate) {
        return Ok(false);
    }
    Ok(walk_direct_chain(
        profile,
        root.to_owned(),
        |id| Ok(conversations.read_metadata(id)?.metadata),
        Some(candidate),
    )?
    .as_deref()
        == Some(candidate))
}

fn walk_direct_chain(
    profile: &BotProfile,
    mut current: String,
    mut read: impl FnMut(&str) -> Result<Option<Value>, ProjectError>,
    target: Option<&str>,
) -> Result<Option<String>, ProjectError> {
    let mut visited = HashSet::new();
    let mut last = None;
    for _ in 0..=ACTIVE_DIRECT_HANDOFF_LIMIT {
        if !crate::is_valid_workspace_id(&current) || !visited.insert(current.clone()) {
            break;
        }
        let Some(meta) = read(&current)? else { break };
        if !direct_conversation_owned(profile, &current, &meta) {
            break;
        }
        last = Some(current);
        if last.as_deref() == target {
            break;
        }
        let Some(next) = meta["handoffDestinationId"].as_str() else {
            break;
        };
        current = next.to_owned();
    }
    Ok(last)
}

/// Fill the projected active id when the resolved thread is not the root, or
/// when a stored pointer no longer matches the resolved tail.
pub(crate) fn assign_resolved_active_conversation(
    profile: &mut BotProfile,
    resolved: Option<&str>,
) {
    let Some(resolved) = resolved.filter(|id| crate::is_valid_workspace_id(id)) else {
        return;
    };
    let differs_from_root = profile.agent_conversation_id.as_deref() != Some(resolved);
    let stored_differs = profile
        .active_conversation_id
        .as_deref()
        .is_some_and(|id| id != resolved);
    if differs_from_root || stored_differs {
        profile.active_conversation_id = Some(resolved.to_owned());
    }
}

pub(crate) fn same_runtime_target(
    locked: &peer_protocol::runtime_harness::LockedConversationRuntime,
    requested: &RuntimeBinding,
) -> bool {
    let requested_id = requested
        .instance_id
        .as_deref()
        .unwrap_or(match requested.kind {
            RuntimeKind::Peer => "peer-builtin",
            RuntimeKind::Codex => "codex-default",
            RuntimeKind::ClaudeCode => "claude-code-default",
            _ => "",
        });
    requested.kind == locked.kind
        && requested_id == locked.instance_id
        && requested
            .acp_product_id
            .as_ref()
            .is_none_or(|id| id == &locked.manifest_id)
}

impl DirectRuntimeSelection {
    pub(crate) fn explicit(
        home: &Path,
        instance_id: &str,
        model: Option<String>,
        effort: Option<String>,
    ) -> Result<Self, InstanceStoreError> {
        let store = RuntimeInstanceStore::new(home);
        let snapshot = store.list()?;
        let instance = FrozenRuntimeInstance {
            revision: snapshot.revision,
            instance: peer_runtime::manifest::find_enabled(&snapshot, instance_id)?.clone(),
        };
        let binding = RuntimeBinding {
            kind: instance.kind(),
            instance_id: Some(instance_id.to_owned()),
            acp_product_id: (instance.kind() == RuntimeKind::Acp)
                .then(|| instance.manifest().id.clone()),
            model,
            effort,
            ..Default::default()
        };
        binding.validate().map_err(InstanceStoreError::new)?;
        Ok(Self { binding, instance })
    }

    pub(crate) fn persist_discovered(self, home: &Path) -> Result<Self, ProjectError> {
        if self.instance.kind() == RuntimeKind::Peer {
            return Ok(self);
        }
        let store = RuntimeInstanceStore::new(home);
        let snapshot = store
            .list()
            .map_err(|error| ProjectError::code(error.code))?;
        let id = &self.instance.instance.settings.instance_id;
        if snapshot
            .instances
            .iter()
            .any(|row| row.settings.instance_id == *id)
        {
            return Ok(self);
        }
        if snapshot.revision != self.instance.revision {
            return Err(ProjectError::code("CONVERSATION_RUNTIME_UNAVAILABLE"));
        }
        let saved = store
            .upsert(
                peer_protocol::runtime_manifest::RuntimeInstanceUpsertInput {
                    expected_revision: Some(snapshot.revision),
                    instance: self.instance.instance.settings.clone(),
                },
            )
            .map_err(|error| ProjectError::code(error.code))?;
        Ok(Self {
            binding: self.binding,
            instance: FrozenRuntimeInstance {
                revision: saved.revision,
                instance: saved.instance,
            },
        })
    }

    pub(crate) fn exact_binding(&self) -> RuntimeBinding {
        let mut binding = self.binding.clone();
        binding.instance_id = Some(self.instance.instance.settings.instance_id.clone());
        binding
    }

    pub(crate) fn conversation_lock(
        &self,
        workspace_path: &Path,
        at: String,
    ) -> peer_protocol::runtime_harness::LockedConversationRuntime {
        let settings = &self.instance.instance.settings;
        peer_protocol::runtime_harness::LockedConversationRuntime {
            kind: self.instance.kind(),
            instance_id: settings.instance_id.clone(),
            manifest_id: settings.manifest_id.clone(),
            account_scope_fingerprint: self.account_fingerprint(workspace_path),
            locked_at: at,
            handoff_origin: None,
        }
    }

    pub(crate) fn account_fingerprint(&self, workspace_path: &Path) -> String {
        if self.instance.kind() == RuntimeKind::Peer {
            // Peer is the Core's own runtime. Provider accounts belong to
            // individual models and are separately frozen by each direct Run.
            return crate::sha256_json(&json!(["peer-builtin"]));
        }
        crate::sha256_json(&json!([
            self.instance.instance.created_at,
            instance_account_fingerprint(&self.instance, workspace_path),
        ]))
    }

    pub(crate) fn for_locked(
        home: &Path,
        workspace_path: &Path,
        locked: &peer_protocol::runtime_harness::LockedConversationRuntime,
        preference: Option<&RuntimeBinding>,
    ) -> Result<Self, ProjectError> {
        let current = Self::explicit(
            home,
            &locked.instance_id,
            preference.and_then(|b| b.model.clone()),
            preference.and_then(|b| b.effort.clone()),
        )
        .map_err(|error| ProjectError::new("CONVERSATION_RUNTIME_UNAVAILABLE", error.code))?;
        if current.instance.kind() != locked.kind
            || current.instance.manifest().id != locked.manifest_id
            || current.account_fingerprint(workspace_path) != locked.account_scope_fingerprint
        {
            return Err(ProjectError::new(
                "CONVERSATION_RUNTIME_UNAVAILABLE",
                "runtime_account_generation_changed",
            ));
        }
        Ok(current)
    }

    pub(crate) fn resolve_or_discovered(
        home: &Path,
        requested: &RuntimeBinding,
    ) -> Result<Self, ProjectError> {
        match Self::resolve(home, Some(requested), None, true) {
            Ok(selection) => Ok(selection),
            Err(error) if error.code == "RUNTIME_INSTANCE_NOT_FOUND" => {
                let store = RuntimeInstanceStore::new(home);
                let snapshot = store.list().map_err(|err| ProjectError::code(err.code))?;
                let target_manifest = match requested.kind {
                    RuntimeKind::Peer => Some("peer"),
                    RuntimeKind::Codex => Some("codex"),
                    RuntimeKind::ClaudeCode => Some("claude_code"),
                    RuntimeKind::Acp => requested.acp_product_id.as_deref(),
                };
                let Some(instance) = peer_runtime::harness::discovered_instances(&snapshot)
                    .into_iter()
                    .find(|row| {
                        row.settings.enabled
                            && requested
                                .instance_id
                                .as_deref()
                                .is_none_or(|id| row.settings.instance_id == id)
                            && target_manifest.is_none_or(|id| row.settings.manifest_id == id)
                    })
                else {
                    return Err(ProjectError::code(error.code));
                };
                let frozen = FrozenRuntimeInstance {
                    revision: snapshot.revision,
                    instance,
                };
                if frozen.kind() != requested.kind {
                    return Err(ProjectError::code("runtime_instance_manifest_mismatch"));
                }
                let binding = RuntimeBinding {
                    kind: frozen.kind(),
                    instance_id: Some(frozen.instance.settings.instance_id.clone()),
                    acp_product_id: (frozen.kind() == RuntimeKind::Acp)
                        .then(|| frozen.manifest().id.clone()),
                    model: requested.model.clone(),
                    effort: requested.effort.clone(),
                    ..Default::default()
                };
                binding.validate().map_err(ProjectError::code)?;
                Ok(Self {
                    binding,
                    instance: frozen,
                })
            }
            Err(error) => Err(ProjectError::code(error.code)),
        }
    }

    /// Resolve a remembered conversation runtime, adopting fingerprint updates
    /// or discovered presets seamlessly. Native session isolation handles fresh
    /// sessions when the fingerprint changes.
    pub(crate) fn resolve_locked_turn(
        home: &Path,
        workspace_path: &Path,
        locked: &LockedConversationRuntime,
        preference: Option<&RuntimeBinding>,
    ) -> Result<ResolvedLockedTurn, ProjectError> {
        match Self::for_locked(home, workspace_path, locked, preference) {
            Ok(selection) => Ok(ResolvedLockedTurn {
                selection,
                refreshed: None,
            }),
            Err(error) if adoptable_lock_detail(&error) => {
                let Some(selection) = Self::load_replacement(home, locked, preference)? else {
                    return Err(error);
                };
                let selection = selection.persist_discovered(home)?;
                let refreshed = selection.refreshed_lock(locked, workspace_path);
                Ok(ResolvedLockedTurn {
                    selection,
                    refreshed: Some(refreshed),
                })
            }
            Err(error) => Err(error),
        }
    }

    pub(crate) fn project_locked(
        home: &Path,
        workspace_path: &Path,
        locked: &LockedConversationRuntime,
    ) -> Result<LockProjection, ProjectError> {
        match Self::for_locked(home, workspace_path, locked, None) {
            Ok(_) => Ok(LockProjection::Ready),
            Err(error)
                if adoptable_lock_detail(&error)
                    && Self::load_replacement(home, locked, None)?.is_some() =>
            {
                Ok(LockProjection::Ready)
            }
            Err(error) => Ok(LockProjection::Unavailable {
                detail: error.detail,
            }),
        }
    }

    fn refreshed_lock(
        &self,
        locked: &LockedConversationRuntime,
        workspace_path: &Path,
    ) -> LockedConversationRuntime {
        let mut next = self.conversation_lock(workspace_path, locked.locked_at.clone());
        next.handoff_origin = locked.handoff_origin.clone();
        next
    }

    fn load_replacement(
        home: &Path,
        locked: &LockedConversationRuntime,
        preference: Option<&RuntimeBinding>,
    ) -> Result<Option<Self>, ProjectError> {
        let model = preference.and_then(|binding| binding.model.clone());
        let effort = preference.and_then(|binding| binding.effort.clone());
        match Self::explicit(home, &locked.instance_id, model.clone(), effort.clone()) {
            Ok(selection) => Ok(same_lock_target(&selection, locked).then_some(selection)),
            Err(error) if error.code == "RUNTIME_INSTANCE_NOT_FOUND" => {
                Self::from_discovered(home, locked, model, effort)
            }
            Err(error) if error.code == "RUNTIME_INSTANCE_DISABLED" => Ok(None),
            Err(error) => Err(ProjectError::code(error.code)),
        }
    }

    fn from_discovered(
        home: &Path,
        locked: &LockedConversationRuntime,
        model: Option<String>,
        effort: Option<String>,
    ) -> Result<Option<Self>, ProjectError> {
        let store = RuntimeInstanceStore::new(home);
        let snapshot = store
            .list()
            .map_err(|error| ProjectError::code(error.code))?;
        let Some(instance) = peer_runtime::harness::discovered_instances(&snapshot)
            .into_iter()
            .find(|row| {
                row.settings.enabled
                    && row.settings.instance_id == locked.instance_id
                    && row.settings.manifest_id == locked.manifest_id
            })
        else {
            return Ok(None);
        };
        let frozen = FrozenRuntimeInstance {
            revision: snapshot.revision,
            instance,
        };
        if frozen.kind() != locked.kind {
            return Ok(None);
        }
        let binding = RuntimeBinding {
            kind: frozen.kind(),
            instance_id: Some(locked.instance_id.clone()),
            acp_product_id: (frozen.kind() == RuntimeKind::Acp).then(|| locked.manifest_id.clone()),
            model,
            effort,
            ..Default::default()
        };
        binding.validate().map_err(ProjectError::code)?;
        Ok(Some(Self {
            binding,
            instance: frozen,
        }))
    }
}

pub(crate) struct ResolvedLockedTurn {
    pub selection: DirectRuntimeSelection,
    pub refreshed: Option<LockedConversationRuntime>,
}

pub(crate) enum LockProjection {
    Ready,
    Unavailable { detail: String },
}

fn adoptable_lock_detail(error: &ProjectError) -> bool {
    matches!(
        error.detail.as_str(),
        "RUNTIME_INSTANCE_NOT_FOUND" | "runtime_account_generation_changed"
    )
}

fn same_lock_target(
    selection: &DirectRuntimeSelection,
    locked: &LockedConversationRuntime,
) -> bool {
    selection.instance.kind() == locked.kind
        && selection.instance.manifest().id == locked.manifest_id
}

pub(crate) fn instance_account_fingerprint(
    instance: &FrozenRuntimeInstance,
    workspace_path: &Path,
) -> String {
    let settings = &instance.instance.settings;
    let mut scope = json!([
        settings.manifest_id,
        settings.auth_mode,
        settings.binary_path,
        settings.config_dir,
        settings.launch_args,
    ]);
    if instance.kind() == RuntimeKind::Acp {
        scope
            .as_array_mut()
            .expect("scope array")
            .push(json!(workspace_path));
    }
    crate::sha256_json(&scope)
}

pub(crate) fn first_handoff_context(
    store: &peer_store::ConversationStore,
    conversation: &str,
    first_input: Option<&crate::ProjectInput>,
) -> Result<Option<String>, ProjectError> {
    let Some(input) = first_input.filter(|input| {
        input
            .locked_runtime
            .as_ref()
            .is_some_and(|lock| lock.handoff_origin.is_some())
    }) else {
        return Ok(None);
    };
    let (first, _) = store.fold_committed(
        conversation,
        || None,
        |first, row, _| {
            if first.is_none() && row["kind"] == "user_input" {
                *first = row["inputId"].as_str().map(str::to_owned);
            }
            Ok(())
        },
    )?;
    if first.as_deref() != Some(&input.input_id) {
        return Ok(None);
    }
    let metadata = store
        .read_metadata(conversation)?
        .metadata
        .ok_or_else(|| ProjectError::code("HANDOFF_PACK_INVALID"))?;
    let pack = serde_json::from_value(metadata["contextHandoffPack"].clone())
        .map_err(|_| ProjectError::code("HANDOFF_PACK_INVALID"))?;
    peer_runtime::context_handoff::context_handoff_prompt(&pack)
        .map(Some)
        .map_err(ProjectError::code)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExternalResumeMode {
    DispatchSession,
    CompletedUuidSession,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExternalDirectTurnContext {
    pub resume_session_id: Option<String>,
    pub prompt: String,
    pub fallback_bridge_prompt: Option<String>,
}

fn sanitize_bridge_field(text: &str) -> String {
    text.replace("[/Previous conversation context]", "[/Previous context]")
}

pub(crate) fn format_silent_context_bridge(
    pack: &peer_protocol::runtime_harness::ContextHandoffPack,
) -> String {
    const HEADER: &str = "[Previous conversation context in this thread — read-only summary, no credentials or prior approvals carried]";
    const FOOTER: &str = "[/Previous conversation context]";
    let mut sections = Vec::new();
    let goal = sanitize_bridge_field(pack.current_goal.trim());
    if !goal.is_empty() {
        sections.push(format!("Current goal: {goal}"));
    }
    if !pack.decisions.is_empty() {
        let items = pack
            .decisions
            .iter()
            .map(|item| format!("- {}", sanitize_bridge_field(item.trim())))
            .collect::<Vec<_>>()
            .join("\n");
        sections.push(format!("Decisions:\n{items}"));
    }
    if !pack.touched_files.is_empty() {
        let items = pack
            .touched_files
            .iter()
            .map(|file| format!("- {}", sanitize_bridge_field(file.trim())))
            .collect::<Vec<_>>()
            .join("\n");
        sections.push(format!("Files:\n{items}"));
    }
    if !pack.open_questions.is_empty() {
        let items = pack
            .open_questions
            .iter()
            .map(|item| format!("- {}", sanitize_bridge_field(item.trim())))
            .collect::<Vec<_>>()
            .join("\n");
        sections.push(format!("Open questions:\n{items}"));
    }
    let recent = sanitize_bridge_field(pack.recent_turns_summary.trim());
    if !recent.is_empty() {
        sections.push(format!("Recent turns:\n{recent}"));
    }
    let body = sections.join("\n");
    let max_body = peer_protocol::runtime_harness::MAX_HANDOFF_PACK_BYTES
        .saturating_sub(HEADER.len() + FOOTER.len() + 2);
    let clipped_body = if body.len() <= max_body {
        body
    } else {
        let mut end = max_body;
        while end > 0 && !body.is_char_boundary(end) {
            end -= 1;
        }
        body[..end].trim_end().to_owned()
    };
    format!("{HEADER}\n{clipped_body}\n{FOOTER}")
}

/// Resolve strict native session continuity and build a silent sanitized context
/// bridge whenever an external engine opens a fresh native session in a thread
/// that already has readable prior history.
pub(crate) fn prepare_external_direct_turn(
    store: &peer_store::ConversationStore,
    workspace_path: &Path,
    conversation: &str,
    input: &crate::ProjectInput,
    target_manifest_id: &str,
    same_instance: impl Fn(&RuntimeFrozenIdentity) -> bool,
    mode: ExternalResumeMode,
) -> Result<ExternalDirectTurnContext, ProjectError> {
    if let Some(t) = crate::runner::logical::current(conversation) {
        let mut rows = t.history(Some(input))?;
        rows.pop();
        let mut facts = crate::host::conversation_runtime::HandoffFacts::default();
        for row in rows {
            facts.observe(&row);
        }
        let prompt = build_silent_bridge_prompt(workspace_path, facts, None, &input.text)
            .unwrap_or_else(|| input.text.clone());
        return Ok(ExternalDirectTurnContext {
            resume_session_id: None,
            prompt,
            fallback_bridge_prompt: None,
        });
    }
    let current_anchor = format!("input-{}", input.input_id);
    let current_digest =
        crate::sha256_json(&json!({"kind":"user","anchors":[current_anchor],"events":[]}));
    let target_lock_fp = input
        .locked_runtime
        .as_ref()
        .map(|lock| lock.account_scope_fingerprint.as_str());

    #[derive(Default)]
    struct FoldState {
        resume_session_id: Option<String>,
        facts: crate::host::conversation_runtime::HandoffFacts,
        last_source: Option<(String, Option<RuntimeKind>)>,
        turn_lock_matches: bool,
    }

    let (state, _) = store.fold_committed(
        conversation,
        || FoldState {
            turn_lock_matches: true,
            ..FoldState::default()
        },
        |state, row, _| {
            if row["kind"] == peer_protocol::CONTEXT_BOUNDARY_KIND {
                state.resume_session_id = None;
                state.facts = Default::default();
                state.last_source = None;
                state.turn_lock_matches = true;
                return Ok(());
            }
            if row["inputId"].as_str() == Some(input.input_id.as_str())
                || row["id"].as_str() == Some(current_anchor.as_str())
                || row["directIntakeDigest"].as_str() == Some(current_digest.as_str())
                || row["replyTo"].as_array().is_some_and(|arr| {
                    arr.iter()
                        .any(|v| v.as_str() == Some(current_anchor.as_str()))
                })
            {
                return Ok(());
            }

            state.facts.observe(&row);

            if let Some(locked) = row
                .get("lockedRuntime")
                .and_then(|v| serde_json::from_value::<LockedConversationRuntime>(v.clone()).ok())
            {
                state.last_source = Some((locked.instance_id.clone(), Some(locked.kind)));
                if row["kind"] == "user_input"
                    && let Some(target_fp) = target_lock_fp
                {
                    state.turn_lock_matches = locked.account_scope_fingerprint == target_fp;
                    if !state.turn_lock_matches {
                        state.resume_session_id = None;
                    }
                }
            }

            let identity = row
                .get("runtimeIdentity")
                .or_else(|| row["meta"].get("runtimeIdentity"))
                .and_then(|v| serde_json::from_value::<RuntimeFrozenIdentity>(v.clone()).ok());
            if let Some(ref id) = identity {
                let source_id = match id.runtime_instance_id.as_str() {
                    "local:peer" => "peer-builtin",
                    "local:codex" => "codex-default",
                    "local:claude" => "claude-code-default",
                    other => other,
                };
                state.last_source = Some((source_id.to_owned(), Some(id.run_runtime_kind)));
            }

            let matches_target = |id: &RuntimeFrozenIdentity| {
                same_instance(id)
                    && id
                        .manifest_id
                        .as_deref()
                        .is_none_or(|manifest| manifest == target_manifest_id)
            };

            let phase = row["runtimeProtocol"]["phase"].as_str();
            if matches!(phase, Some("dispatch" | "terminal")) {
                if state.turn_lock_matches && identity.as_ref().is_some_and(matches_target) {
                    match mode {
                        ExternalResumeMode::DispatchSession => {
                            if phase == Some("dispatch")
                                && let Some(session) = row["runtimeProtocol"]["sessionId"]
                                    .as_str()
                                    .or_else(|| row["runtimeProtocol"]["threadId"].as_str())
                                    .filter(|s| !s.trim().is_empty())
                            {
                                state.resume_session_id = Some(session.to_owned());
                            }
                        }
                        ExternalResumeMode::CompletedUuidSession => {
                            if phase == Some("dispatch") {
                                state.resume_session_id = None;
                            } else if phase == Some("terminal") {
                                state.resume_session_id =
                                    if row["runtimeProtocol"]["status"] == "completed" {
                                        row["runtimeProtocol"]["sessionId"]
                                            .as_str()
                                            .filter(|s| uuid::Uuid::parse_str(s).is_ok())
                                            .map(str::to_owned)
                                    } else {
                                        None
                                    };
                            }
                        }
                    }
                } else {
                    state.resume_session_id = None;
                }
            } else if (row["kind"] == "agent_reply"
                || row["kind"] == "agent_turn"
                || row["directIntakeDigest"].is_string())
                && (!state.turn_lock_matches || !identity.as_ref().is_some_and(matches_target))
            {
                state.resume_session_id = None;
            }
            Ok(())
        },
    )?;

    if let Some(context) = first_handoff_context(store, conversation, Some(input))? {
        return Ok(ExternalDirectTurnContext {
            resume_session_id: state.resume_session_id,
            prompt: format!("{context}\n\n{}", input.text),
            fallback_bridge_prompt: None,
        });
    }

    let bridged_prompt =
        build_silent_bridge_prompt(workspace_path, state.facts, state.last_source, &input.text);

    if state.resume_session_id.is_some() {
        return Ok(ExternalDirectTurnContext {
            resume_session_id: state.resume_session_id,
            prompt: input.text.clone(),
            fallback_bridge_prompt: bridged_prompt,
        });
    }

    Ok(ExternalDirectTurnContext {
        resume_session_id: None,
        prompt: bridged_prompt.unwrap_or_else(|| input.text.clone()),
        fallback_bridge_prompt: None,
    })
}

pub(crate) fn build_silent_bridge_prompt(
    workspace_path: &Path,
    facts: crate::host::conversation_runtime::HandoffFacts,
    last_source: Option<(String, Option<RuntimeKind>)>,
    user_text: &str,
) -> Option<String> {
    let goal = if !facts.goal.trim().is_empty() {
        facts.goal
    } else if !facts.recent.is_empty() {
        "[prior goal unavailable]".to_owned()
    } else {
        String::new()
    };
    if goal.is_empty() {
        return None;
    }

    let (source_instance_id, source_kind) =
        last_source.unwrap_or_else(|| ("peer-builtin".into(), Some(RuntimeKind::Peer)));
    let file_revisions =
        crate::host::conversation_runtime::handoff_file_revisions(workspace_path, &facts.files);
    let draft_pack = peer_protocol::runtime_harness::ContextHandoffPack {
        pack_version: peer_runtime::context_handoff::PACK_VERSION,
        source_runtime_instance_id: source_instance_id,
        source_runtime_kind: source_kind,
        source_attempt_id: None,
        matter_id: None,
        current_goal: goal,
        decisions: facts.decisions,
        touched_files: file_revisions.keys().cloned().collect(),
        file_revisions,
        recent_turns_summary: facts.recent.into_iter().collect::<Vec<_>>().join("\n"),
        open_questions: facts.questions,
        source_links: Vec::new(),
    };
    peer_runtime::context_handoff::build_context_handoff(draft_pack)
        .ok()
        .map(|pack| {
            #[cfg(test)]
            assert!(
                serde_json::to_vec(&pack).unwrap().len()
                    <= peer_protocol::runtime_harness::MAX_HANDOFF_PACK_BYTES
            );
            let mut bridge = format_silent_context_bridge(&pack);
            if !user_text.is_empty() {
                bridge.push_str("\n\n");
                bridge.push_str(user_text);
            }
            bridge
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ProjectInput;

    #[test]
    fn prepare_external_direct_turn_builds_sanitized_fallback_bridge_even_when_resuming() {
        let dir = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let store = peer_store::ConversationStore::new(dir.path());
        let conv = "conv-resume-fallback";
        let at = "2026-12-10T00:00:00.000Z";
        store
            .create_project_conversation(
                &peer_store::NewProjectConversation {
                    id: Some(conv),
                    title: "Resume Fallback",
                    workspace_id: "ws-resume-fallback",
                    workspace_path: None,
                    role: "project_agent",
                    parent_conversation_id: None,
                    mode: "chat",
                    created_at: at,
                },
                None,
                None,
            )
            .unwrap();
        let identity = RuntimeFrozenIdentity {
            run_runtime_kind: RuntimeKind::ClaudeCode,
            runtime_instance_id: "local:claude".into(),
            manifest_id: Some("claude_code".into()),
            instance_config_fingerprint: Some("fp-1".into()),
            model: Some("claude-sonnet-4-5".into()),
            effort: None,
            profile_revision: None,
            model_provider_id: None,
            account_scope: None,
            account_usage_revision: None,
            worktree_id: None,
            run_id: "turn-prev".into(),
            turn_id: "turn-prev".into(),
            attempt_id: "turn-prev".into(),
        };
        store
            .append_message_idempotent(
                conv,
                &json!({
                    "id": "input-prev",
                    "role": "user",
                    "kind": "user_input",
                    "inputId": "prev",
                    "content": "Check auth config with token sk-proj-secret1234567890abcdef1234567890",
                    "createdAt": at,
                }),
                at,
                None,
            )
            .unwrap();
        store
            .append_message_idempotent(
                conv,
                &json!({
                    "id": "reply-prev",
                    "role": "assistant",
                    "kind": "agent_reply",
                    "content": "Decision: keep workspace config local and never commit secrets.",
                    "runtimeIdentity": identity,
                    "createdAt": at,
                }),
                at,
                None,
            )
            .unwrap();
        store
            .append_message_idempotent(
                conv,
                &json!({
                    "id": "dispatch-prev",
                    "role": "assistant",
                    "kind": "direct_tool_step",
                    "content": "",
                    "turnId": "turn-prev",
                    "runtimeIdentity": identity,
                    "runtimeProtocol": {
                        "phase": "dispatch",
                        "status": "dispatched",
                        "sessionId": "claude-sess-prev",
                    },
                    "createdAt": at,
                }),
                at,
                None,
            )
            .unwrap();

        let input = ProjectInput {
            input_id: "next-1".into(),
            runtime_override: None,
            locked_runtime: None,
            workspace_id: "ws-resume-fallback".into(),
            thread_target: crate::matter::ConversationThreadTarget::MainChat,
            memory_proposal_epoch: None,
            memory_source_origin: Default::default(),
            surface: "test".into(),
            text: "Continue from where we left off.".into(),
            anchor_refs: Vec::new(),
            quote_refs: Vec::new(),
            task_refs: Vec::new(),
            attachment_refs: Vec::new(),
            attachments: None,
            resource_feedback: None,
            created_at: at.into(),
            memory_source_admission: None,
            answer_to: None,
            history_ref: None,
            history_snapshot_id: None,
            history_confirmed: None,
        };
        let prepared = prepare_external_direct_turn(
            &store,
            ws.path(),
            conv,
            &input,
            "claude_code",
            |id| id.runtime_instance_id == "local:claude",
            ExternalResumeMode::DispatchSession,
        )
        .unwrap();

        assert_eq!(
            prepared.resume_session_id.as_deref(),
            Some("claude-sess-prev")
        );
        assert_eq!(prepared.prompt, input.text);
        let fallback = prepared
            .fallback_bridge_prompt
            .as_deref()
            .expect("fallback silent context bridge should be built when resuming");
        assert!(fallback.contains("[Previous conversation context"));
        assert!(fallback.contains("[/Previous conversation context]"));
        assert_eq!(fallback.matches(&input.text).count(), 1);
        assert!(fallback.len() - input.text.len() <= 8192);
        let other = prepare_external_direct_turn(
            &store,
            ws.path(),
            conv,
            &input,
            "claude_code",
            |_| false,
            ExternalResumeMode::DispatchSession,
        )
        .unwrap();
        assert!(other.resume_session_id.is_none());
        assert!(
            !fallback.contains("sk-proj-secret1234567890abcdef1234567890"),
            "fallback bridge must not leak API secrets: {fallback}"
        );
        assert!(
            fallback.len()
                <= peer_protocol::runtime_harness::MAX_HANDOFF_PACK_BYTES + input.text.len() + 64
        );
    }
}
