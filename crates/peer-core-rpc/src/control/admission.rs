//! The local connection represents a device user. Managed runtimes instead
//! receive the revocable, per-attempt MCP endpoint and cannot select a principal.
use super::*;
use peer_store::PolicyStore;
pub(super) fn local(ctx: &ServerContext, p: &Value, allowed: &[&str]) -> Result<(), Value> {
    if !ctx.daemon_runtime() {
        return Err(failure("DAEMON_REQUIRED"));
    }
    if p["version"] != 1 {
        return Err(failure("UNSUPPORTED_VERSION"));
    }
    if !p.as_object().is_some_and(|o| {
        o.keys().all(|k| {
            matches!(k.as_str(), "workspaceId" | "version") || allowed.contains(&k.as_str())
        })
    }) || !safe_body(p)
    {
        return Err(failure("INVALID_INPUT"));
    }
    Ok(())
}
pub(crate) fn authorize(ctx: &ServerContext, ws: &str, write: bool) -> Result<u64, Value> {
    let _budget = peer_store::ReadDeadline::enter(peer_store::ReadDeadline::after(
        std::time::Duration::from_millis(50),
    ));
    let host = ctx.project_host.host();
    let deny = || failure("PERMISSION_DENIED");
    if !peer_project_agent::is_valid_workspace_id(ws)
        || host.registry().get(ws).ok().flatten().is_none()
    {
        return Err(deny());
    }
    let access = crate::project_bot::handle_access_read(ctx, json!({"workspaceId":ws}))
        .map_err(|_| deny())?;
    let revision = access["policy"]["revision"].as_u64().ok_or_else(deny)?;
    if peer_store::ReadDeadline::expired() {
        return Err(deny());
    }
    if write {
        crate::project_bot_live::ensure_lease_for_mutation(ctx, ws)?;
    }
    let policy = PolicyStore::new(host.data_home())
        .read_existing(ws)
        .map_err(|_| deny())?;
    if peer_store::ReadDeadline::expired()
        || policy.revision != revision
        || access["policy"] != json!(policy)
    {
        return Err(deny());
    }
    Ok(revision)
}
