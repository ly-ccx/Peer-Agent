//! Never discover the owner daemon from a managed child. The only transport
//! available here is the launcher's authenticated attempt-scoped MCP mount.
use super::*;
pub fn managed() -> bool {
    [
        "PEER_RUNTIME_CONTAINMENT_ID",
        "PEER_CONTROL_MCP_TOKEN",
        "PEER_CONTROL_MCP_ENDPOINT",
    ]
    .iter()
    .any(|name| std::env::var_os(name).is_some())
}
pub async fn request(d: &Descriptor, ws: Option<String>, mut p: Value) -> Reply<Value> {
    let denied = || failure("PERMISSION_DENIED");
    let name = d.mcp.ok_or_else(denied)?;
    if ws.is_some() || p["scope"] == "all" {
        return Err(denied());
    }
    if d.availability == Availability::Unmounted {
        return Err(failure("UNSUPPORTED_METHOD"));
    }
    let mut args = json!({});
    for (key, field) in [
        ("query", "query"),
        ("cursor", "cursor"),
        ("limit", "limit"),
        ("matterId", "matter_id"),
        ("deliveryId", "delivery_id"),
        ("disposition", "disposition"),
        ("etaMs", "eta_ms"),
        ("summary", "summary"),
        ("operationId", "operation_id"),
    ] {
        if let Some(value) = p.get(key) {
            args[field] = value.clone()
        }
    }
    match name {
        "matter_create" => {
            let mut brief = p["brief"].take();
            let done = brief
                .as_object_mut()
                .ok_or_else(parse::invalid)?
                .remove("doneMeans")
                .ok_or_else(parse::invalid)?;
            brief["done_means"] = done;
            args["brief"] = brief;
        }
        "inter_bot_mail" => {
            args = json!({"recipient_bot_id":p["recipientBotId"],"idempotency_key":p["operationId"],"title":p["title"],"summary":p["summary"],"kind":p["kind"]});
        }
        "matter_list" | "matter_read" | "mail_inbox" | "mail_reply" | "project_search" => (),
        _ => return Err(denied()),
    }
    peer_runtime::control_mcp::request_managed(name, args).await
}
