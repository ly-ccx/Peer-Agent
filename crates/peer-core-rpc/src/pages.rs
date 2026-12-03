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
    if method == "pin" && params["groupChatId"].is_string() {
        let request: peer_protocol::pages::PinPage = serde_json::from_value(params)
            .map_err(|_| RpcError::invalid_params("Invalid group Page pin parameters"))?;
        let group_id = request
            .group_chat_id
            .clone()
            .expect("group id was validated");
        let page_id = request.page_id.clone();
        let groups = peer_project_agent::group_chat::GroupChatOrchestrator::new(owner.data_home());
        return Ok(match groups.pin_page(request) {
            Ok(result) => {
                if let Some(revision) = result["pin"]["revision"].as_u64() {
                    ctx.project_host
                        .emit_page_updated(peer_protocol::pages::PageUpdated {
                            page_id,
                            revision,
                            reason: peer_protocol::pages::PageUpdateReason::Pinned,
                        });
                }
                ctx.project_host.emit_group_changed(group_id);
                result
            }
            Err(error) => {
                serde_json::json!({"ok":false,"code":error.code,"revision":error.detail.parse::<u64>().ok()})
            }
        });
    }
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
