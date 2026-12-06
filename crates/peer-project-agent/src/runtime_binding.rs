//! Direct-turn snapshots are written before cognition and recovered by the
//! original turn identity. The profile only selects future attempts.
use crate::{BotProfile, ProjectError};
use peer_protocol::runtime_harness::{RuntimeFrozenIdentity, RuntimeKind};
use peer_runtime::model::NativeModel;
use peer_store::{
    StoreError,
    usage_accounts::{AccountGeneration, UsageAccounts},
};
use serde_json::json;
use std::path::Path;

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

fn read_account_generation(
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
