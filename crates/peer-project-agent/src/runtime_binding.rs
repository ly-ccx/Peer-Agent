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
    let mut current = current?;
    let mut visited = HashSet::from([current.clone()]);
    for _ in 0..ACTIVE_DIRECT_HANDOFF_LIMIT {
        let Some(meta) = read_metadata(&current) else {
            break;
        };
        let Some(next) = meta["handoffDestinationId"]
            .as_str()
            .filter(|id| crate::is_valid_workspace_id(id))
        else {
            break;
        };
        if !visited.insert(next.to_owned()) {
            break;
        }
        let Some(next_meta) = read_metadata(next) else {
            break;
        };
        if !owned(next, &next_meta) {
            break;
        }
        current = next.to_owned();
    }
    Some(current)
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

pub(crate) fn check_conversation_override(
    locked: &peer_protocol::runtime_harness::LockedConversationRuntime,
    requested: &RuntimeBinding,
) -> Result<(), ProjectError> {
    let requested_id = requested
        .instance_id
        .as_deref()
        .unwrap_or(match requested.kind {
            RuntimeKind::Peer => "peer-builtin",
            RuntimeKind::Codex => "codex-default",
            RuntimeKind::ClaudeCode => "claude-code-default",
            _ => "",
        });
    if requested.kind == locked.kind
        && requested_id == locked.instance_id
        && requested
            .acp_product_id
            .as_ref()
            .is_none_or(|id| id == &locked.manifest_id)
    {
        return Ok(());
    }
    Err(ProjectError::new(
        "CONVERSATION_RUNTIME_LOCKED",
        json!({
            "lockedInstanceId": locked.instance_id,
            "lockedKind": locked.kind,
            "recovery": "project.conversation.handoff.preview",
        })
        .to_string(),
    ))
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

    /// A locked thread with no external session may follow the same enabled
    /// instance or its discovered preset. The caller persists that choice.
    pub(crate) fn resolve_locked_turn(
        home: &Path,
        workspace_path: &Path,
        locked: &LockedConversationRuntime,
        preference: Option<&RuntimeBinding>,
        external_session: impl FnOnce() -> Result<bool, ProjectError>,
    ) -> Result<ResolvedLockedTurn, ProjectError> {
        match Self::for_locked(home, workspace_path, locked, preference) {
            Ok(selection) => Ok(ResolvedLockedTurn {
                selection,
                refreshed: None,
            }),
            Err(error) if adoptable_lock_detail(&error) && !external_session()? => {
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
        external_session: impl FnOnce() -> Result<bool, ProjectError>,
    ) -> Result<LockProjection, ProjectError> {
        match Self::for_locked(home, workspace_path, locked, None) {
            Ok(_) => Ok(LockProjection::Ready),
            Err(error)
                if adoptable_lock_detail(&error)
                    && !external_session()?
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

pub(crate) fn unavailable_static(error: &ProjectError) -> &'static str {
    match error.detail.as_str() {
        "RUNTIME_INSTANCE_NOT_FOUND" => "RUNTIME_INSTANCE_NOT_FOUND",
        "RUNTIME_INSTANCE_DISABLED" => "RUNTIME_INSTANCE_DISABLED",
        "runtime_account_generation_changed" => "runtime_account_generation_changed",
        _ => error.code,
    }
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

pub(crate) fn external_direct_prompt(
    store: &peer_store::ConversationStore,
    conversation: &str,
    input: &crate::ProjectInput,
) -> Result<String, ProjectError> {
    Ok(
        match first_handoff_context(store, conversation, Some(input))? {
            Some(context) => format!("{context}\n\n{}", input.text),
            None => input.text.clone(),
        },
    )
}
