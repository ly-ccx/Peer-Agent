use super::*;
pub(crate) fn handle(ctx: &ServerContext, p: Value) -> Result<Value, RpcError> {
    if p.get("version").is_none() {
        return crate::project_bot::handle_bot_search(ctx, p);
    }
    Ok(dispatch(ctx, p).unwrap_or_else(|e| e))
}
fn dispatch(ctx: &ServerContext, p: Value) -> Result<Value, Value> {
    admission::local(ctx, &p, &["scope", "query", "limit", "cursor"])?;
    let mut allowed = match (p["scope"].as_str(), p["workspaceId"].as_str()) {
        (Some("all"), None) if p.get("workspaceId").is_none() => ctx
            .project_host
            .host()
            .registry()
            .list()
            .map_err(|_| failure("SOURCE_UNAVAILABLE"))?
            .into_iter()
            .map(|r| r.workspace_id)
            .filter(|id| admission::authorize(ctx, id, false).is_ok())
            .collect(),
        (Some("workspace") | None, Some(id)) => {
            admission::authorize(ctx, id, false)?;
            vec![id.to_owned()]
        }
        _ => return Err(failure("INVALID_INPUT")),
    };
    allowed.sort();
    let mut engine = ctx
        .bot_search
        .lock()
        .map_err(|_| failure("SOURCE_UNAVAILABLE"))?;
    peer_project_agent::orchestration::services::search(&mut engine, &allowed, "owner", &p)
}
