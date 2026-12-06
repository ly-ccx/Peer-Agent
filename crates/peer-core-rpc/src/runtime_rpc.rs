use crate::protocol::RpcError;
use peer_protocol::runtime_harness::RuntimeKind;
use peer_runtime::harness::{HarnessRole, RuntimeCatalog};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Probe {
    kind: RuntimeKind,
}

pub(super) async fn probe(
    ctx: &crate::server::ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let query: Probe = serde_json::from_value(params)
        .map_err(|_| RpcError::invalid_params("invalid runtime probe"))?;
    if matches!(query.kind, RuntimeKind::Codex | RuntimeKind::ClaudeCode) {
        RuntimeCatalog::refresh_discovery();
    }
    let (mut probe, admission) =
        RuntimeCatalog::probe_admission(query.kind, HarnessRole::Direct).await;
    if query.kind == RuntimeKind::Peer
        && let Some(capabilities) = &mut probe.capabilities
    {
        match peer_runtime::model_catalog::load(Some(&ctx.config.data_home)) {
            Ok(entries) => {
                let mut efforts = std::collections::BTreeSet::new();
                for entry in entries.into_iter().filter(|e| e.available) {
                    capabilities
                        .models
                        .push(entry.entry_id.unwrap_or(entry.provider_id));
                    efforts.extend(entry.supported_reasoning_efforts);
                }
                capabilities.efforts = efforts.into_iter().collect();
            }
            Err(e) => probe.diagnostic = Some(e.code.into()),
        }
    }
    let mut response = json!(probe);
    response["admitted"] = json!(admission.is_ok() && probe.diagnostic.is_none());
    if let Err(denial) = admission {
        response["admissionCode"] = json!(probe.diagnostic.as_deref().unwrap_or(denial.code));
        response["admissionBlockers"] = json!(denial.blockers);
    }
    Ok(response)
}
pub(super) fn list(params: Value) -> Result<Value, RpcError> {
    if !params.is_null() && params != json!({}) {
        return Err(RpcError::invalid_params("invalid runtime catalog query"));
    }
    Ok(
        json!({"schemaVersion":1,"kinds":RuntimeCatalog::list(),"instances":[
        {"kind":"peer","instanceId":"local:peer","protocol":"peer","default":true},
        {"kind":"codex","instanceId":"local:codex","protocol":"codex_app_server"},
        {"kind":"claude_code","instanceId":"local:claude","protocol":"claude_stream_json"}]}),
    )
}

pub(super) async fn usage(
    ctx: &crate::server::ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let query = if params.is_null() {
        Default::default()
    } else {
        serde_json::from_value(params)
            .map_err(|_| RpcError::invalid_params("invalid usage snapshot query"))?
    };
    let snapshot = peer_runtime::usage_snapshot::snapshot(
        &ctx.config.data_home,
        query,
        &ctx.peer.shutdown_child_token(),
    )
    .await
    .map_err(RpcError::invalid_params)?;
    serde_json::to_value(snapshot)
        .map_err(|_| RpcError::internal_error("usage snapshot serialization failed"))
}
