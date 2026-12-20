//! Interactive local control plane. No operation in this module dispatches a browser action.
use crate::{protocol::RpcError, server::ServerContext};
use peer_protocol::browser::BrowserControlRequest;
use serde_json::{Value, json};

pub(crate) async fn handle(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let request: BrowserControlRequest = serde_json::from_value(params)
        .map_err(|_| RpcError::invalid_params("Invalid browser control request"))?;
    let host = ctx.project_host.host();
    let allowed = host
        .profiles()
        .read(&request.workspace_id)
        .is_some_and(|p| {
            p.is_active() && p.agent_conversation_id.as_deref() == Some(&request.conversation_id)
        });
    if !allowed {
        return Ok(json!({"ok":false,"code":"SCOPE_DENIED"}));
    }
    let owner = peer_browser::managed::Owner {
        bot: request.workspace_id,
        conversation: request.conversation_id,
        target_key: "page".into(),
    };
    Ok(peer_runtime::providers::browser::control::control(
        &ctx.config.data_home,
        owner,
        request.operation,
        &ctx.browser_discovery_stop,
    )
    .await
    .unwrap_or_else(|e| json!({"ok":false,"code":peer_runtime::providers::browser::error_code(e)})))
}
