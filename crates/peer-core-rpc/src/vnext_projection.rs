//! ADR 163 projection service and host-authorized RPC adapter.
pub(crate) mod live;
pub(crate) mod ordered;
use peer_project_agent::vnext::{
    VNextError,
    projection::{self, Feed, Main},
};
use peer_protocol::projection::{ReadProjectionV1Request, ReadProjectionV1Response};
use peer_store::matter::v10::MatterKernelV10;
use serde_json::{Value, json};
pub struct VNextProjectionService<'a> {
    pub kernel: &'a MatterKernelV10,
    pub principal: Main<'a>,
}
impl VNextProjectionService<'_> {
    pub fn call(&self, request: Value, feeds: Vec<Feed<'_>>) -> Value {
        let id = &request["id"];
        let error = |code: i32, message: &str| json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}});
        if request["jsonrpc"] != "2.0" || !(id.is_string() || id.is_number()) {
            return json!({"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"Invalid request"}});
        }
        if request["method"] != peer_contract::registry::PROJECT_BOT_READ_PROJECTION_V1 {
            return error(-32601, "Method not found");
        }
        let Ok(q) = serde_json::from_value::<ReadProjectionV1Request>(request["params"].clone())
        else {
            return error(-32602, "Invalid params");
        };
        if !(1..=512).contains(&q.limit) || q.locale.trim().is_empty() {
            return error(-32602, "Invalid params");
        }
        match projection::read(self.kernel, self.principal, &q, feeds) {
            Ok(response) => json!({"jsonrpc":"2.0","id":id,"result":response}),
            Err(VNextError::PermissionDenied) => error(-32003, "Permission denied"),
            Err(VNextError::Incompatible) => error(-32010, "Incompatible projection"),
            Err(_) => error(-32000, "Projection unavailable"),
        }
    }
    pub fn legacy_cards(snapshot: &ReadProjectionV1Response) -> Value {
        Value::Array(snapshot.items.iter().map(|x|json!({"matterId":x.matter_id,"number":x.number,"display":x.display,"actionIds":x.action_ids})).collect())
    }
}
#[cfg(test)]
mod tests;
