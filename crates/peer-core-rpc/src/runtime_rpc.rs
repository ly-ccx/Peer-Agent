use crate::protocol::RpcError;
use peer_protocol::runtime_harness::RuntimeKind;
use peer_runtime::harness::RuntimeCatalog;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Probe {
    kind: RuntimeKind,
}

pub(super) async fn probe(params: Value) -> Result<Value, RpcError> {
    let query: Probe = serde_json::from_value(params)
        .map_err(|_| RpcError::invalid_params("invalid runtime probe"))?;
    Ok(json!(RuntimeCatalog::probe(query.kind).await))
}
pub(super) fn list(params: Value) -> Result<Value, RpcError> {
    if !params.is_null() && params != json!({}) {
        return Err(RpcError::invalid_params("invalid runtime catalog query"));
    }
    Ok(json!({"schemaVersion":1,"kinds":RuntimeCatalog::list()}))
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
