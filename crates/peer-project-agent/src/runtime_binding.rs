//! Direct-turn snapshots are written before cognition and recovered by the
//! original turn identity. The profile only selects future attempts.
use crate::{BotProfile, ProjectError};
use peer_protocol::runtime_harness::{RuntimeFrozenIdentity, RuntimeKind};
use peer_runtime::model::NativeModel;
use peer_store::usage_accounts::UsageAccounts;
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
        let previous = recovered.map(|identity| RuntimeBinding {
            kind: identity.run_runtime_kind,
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
        let instance = RuntimeInstanceStore::new(home).freeze(requested)?;
        let binding = requested.cloned().unwrap_or_else(|| RuntimeBinding {
            kind: instance.kind(),
            ..RuntimeBinding::default()
        });
        Ok(Self { binding, instance })
    }
}

pub(crate) fn freeze_direct(
    home: &Path,
    profile: Option<&BotProfile>,
    model: &NativeModel,
    turn: &str,
) -> Result<RuntimeFrozenIdentity, ProjectError> {
    let channel = model
        .provider_id()
        .split_once("::")
        .map_or(model.provider_id(), |(c, _)| c);
    let account = if home.join("llm-providers.json").exists() {
        UsageAccounts::open(home)
            .and_then(|mut db| db.peer_channel(home, channel))
            .map_err(|_| ProjectError::code("account_state_unavailable"))?
    } else {
        None
    };
    Ok(RuntimeFrozenIdentity {
        run_runtime_kind: RuntimeKind::Peer,
        runtime_instance_id: "local:peer".into(),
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
        let channel = model
            .provider_id()
            .split_once("::")
            .map_or(model.provider_id(), |(id, _)| id);
        let current = UsageAccounts::open(home)
            .and_then(|mut db| db.peer_channel(home, channel))
            .map_err(|_| ProjectError::code("account_state_unavailable"))?;
        if !current.is_some_and(|g| {
            Some(&g.account_scope) == frozen.account_scope.as_ref()
                && Some(&g.account_usage_revision) == frozen.account_usage_revision.as_ref()
        }) {
            return Err(ProjectError::code("frozen_account_changed"));
        }
    }
    Ok(())
}
