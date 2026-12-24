use crate::protocol::RpcError;
use peer_runtime::{harness::RuntimePermissionTranslator, sandbox_runtime::RuntimeSandboxFacade};
use serde_json::Value;

pub(crate) async fn handle(method: &str, params: Value) -> Result<Value, RpcError> {
    if !params.is_null() && !params.is_object() {
        return Err(RpcError::invalid_params(
            "Expected a sandbox parameter object",
        ));
    }
    match method {
        peer_contract::registry::SANDBOX_STATUS => {
            let tier = match params.get("permissionTier") {
                None => RuntimePermissionTranslator::Ask,
                Some(Value::String(tier))
                    if matches!(
                        tier.as_str(),
                        "readonly" | "ask" | "auto_workspace" | "full_access"
                    ) =>
                {
                    RuntimePermissionTranslator::from_label(Some(tier))
                }
                Some(_) => return Err(RpcError::invalid_params("Invalid permissionTier")),
            };
            Ok(RuntimeSandboxFacade::status(tier).await)
        }
        peer_contract::registry::SANDBOX_HOOKS_LIST => Ok(RuntimeSandboxFacade::hooks()),
        _ => Err(RpcError::method_not_found(method)),
    }
}
