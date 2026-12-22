//! Interactive local control plane. No peer-control capability is registered.
use crate::{
    project_bot_live::ensure_lease_for_mutation, protocol::RpcError, server::ServerContext,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OwnerRequest {
    workspace_id: String,
    worktree_id: String,
    #[serde(default)]
    owner_confirmed_no_live_process: bool,
    #[serde(default)]
    allow_dirty: bool,
    remove_directory: Option<bool>,
}

pub fn handle(ctx: &ServerContext, params: Value, remove: bool) -> Result<Value, RpcError> {
    let ws = params["workspaceId"]
        .as_str()
        .filter(|s| peer_project_agent::is_valid_workspace_id(s))
        .ok_or_else(|| RpcError::invalid_params("workspaceId"))?;
    let host = ctx.project_host.host();
    let result = if remove {
        let req: OwnerRequest = serde_json::from_value(params.clone())
            .map_err(|_| RpcError::invalid_params("Invalid cleanup request"))?;
        if !req.owner_confirmed_no_live_process {
            return Ok(json!({"ok":false,"code":"OWNER_CONFIRMATION_REQUIRED"}));
        }
        if let Err(e) = ensure_lease_for_mutation(ctx, &req.workspace_id) {
            return Ok(e);
        }
        host.supervisor().owner_clear_fence(
            ws,
            &req.worktree_id,
            req.owner_confirmed_no_live_process,
            req.allow_dirty,
            req.remove_directory.unwrap_or(true),
        )
    } else {
        host.supervisor().fenced_cleanup_candidates(ws)
    };
    let value = result.unwrap_or_else(|e| json!({"ok":false,"code":e.code}));
    if remove && value["auditRef"].is_string() {
        ctx.project_host.emit_changed(vec![ws.into()]);
    }
    Ok(value)
}
