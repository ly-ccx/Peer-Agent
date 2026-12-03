use crate::{protocol::RpcError, server::ServerContext};
use peer_project_agent::pages::PageService;
use serde_json::Value;

pub(crate) fn handle(ctx: &ServerContext, method: &str, params: Value) -> Result<Value, RpcError> {
    let params = if method == "list" && params.is_null() {
        serde_json::json!({})
    } else {
        params
    };
    if !params.is_object() {
        return Err(RpcError::invalid_params("Invalid Page parameters"));
    }
    let owner = ctx.project_host.host();
    Ok(
        match PageService::new(owner.data_home(), None).request(method, params) {
            Ok((result, event)) => {
                if let Some(event) = event {
                    ctx.project_host.emit_page_updated(event);
                }
                result
            }
            Err(error) => error.value(),
        },
    )
}
