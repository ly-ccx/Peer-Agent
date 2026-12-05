//! Direct-turn snapshots are written before cognition and recovered by the
//! original turn identity. The profile only selects future attempts.
use crate::{BotProfile, ProjectError};
use peer_protocol::runtime_harness::{RuntimeFrozenIdentity, RuntimeKind};
use peer_runtime::model::NativeModel;
use peer_store::usage_accounts::UsageAccounts;
use serde_json::{Value, json};
use std::path::Path;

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
pub(crate) fn attribute(
    target: &mut Value,
    identity: &RuntimeFrozenIdentity,
    bot: &str,
    matter: Option<&str>,
) {
    target["runtimeKind"] = json!(identity.run_runtime_kind);
    target["runtimeInstanceId"] = json!(identity.runtime_instance_id);
    target["source"] = json!(if identity.run_runtime_kind == RuntimeKind::Peer {
        "peer_provider"
    } else {
        "runtime_protocol"
    });
    target["runId"] = json!(identity.run_id);
    target["turnId"] = json!(identity.turn_id);
    target["attemptId"] = json!(identity.attempt_id);
    target["botId"] = json!(bot);
    if let Some(id) = matter {
        target["matterId"] = json!(id);
    }
    if let (Some(scope), Some(rev)) = (&identity.account_scope, &identity.account_usage_revision) {
        target["accountScope"] = json!(scope);
        target["accountUsageRevision"] = json!(rev);
    }
}
