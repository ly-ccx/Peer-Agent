use super::*;
mod worker;
mod worktree;

pub(super) fn handle(ctx: &ServerContext, method: &str, p: Value) -> Result<Value, Value> {
    let (fields, write) = worker::fields(method)
        .or_else(|| worktree::fields(method))
        .or(match method {
            "project.matter.spec_write" => Some((
                &["matterId", "operationId", "spec_body", "expected_revision"],
                true,
            )),
            peer_contract::registry::PROJECT_WORKTREE_HANDOFF_RESOLVE => Some((
                &[
                    "matterId",
                    "operationId",
                    "action",
                    "remote",
                    "cleanup_worktree",
                ],
                true,
            )),
            _ => None,
        })
        .ok_or_else(|| failure("UNSUPPORTED_METHOD"))?;
    if !peer_protocol::orchestration::CONTROL.iter().any(|d| {
        d.rpc == Some(method)
            && d.availability == peer_protocol::orchestration::Availability::Available
    }) {
        return Err(failure("UNSUPPORTED_METHOD"));
    }
    admission::local(ctx, &p, fields)?;
    let ws = p["workspaceId"]
        .as_str()
        .ok_or_else(|| failure("INVALID_INPUT"))?;
    let revision = admission::authorize(ctx, ws, write)?;
    let host = ctx.project_host.host();
    if write && !host.holds_lease(ws) {
        return Err(failure("PERMISSION_DENIED"));
    }
    let result = host.owner_workbench(ws, revision, method, &p)?;
    if write && result["replayed"] != true
        && (method != "project.worker.send" || super::fresh_worker_send(&result))
    {
        if let Some((matter, revision)) =
            result["matterId"].as_str().zip(result["revision"].as_u64())
        {
            ctx.project_host.emit_matter_changed(ws, matter, revision);
        }
        ctx.project_host.emit_changed(vec![ws.to_owned()]);
        if method != peer_contract::registry::PROJECT_WORKTREE_HANDOFF_RESOLVE
            && method != "project.matter.spec_write"
        {
            ctx.project_host.wake_workspace(ws);
        }
    }
    Ok(result)
}
// Fences are read synchronously on admission, including the first call after
// restart. There is no permissive cache to race an asynchronous restore.
pub(super) fn start(_host: &Arc<ProjectHostRuntime>, _cancel: &CancellationToken) {}
