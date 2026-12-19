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
        (Some("workspace" | "files" | "conversations" | "all") | None, Some(id)) => {
            admission::authorize(ctx, id, false)?;
            vec![id.to_owned()]
        }
        _ => return Err(failure("INVALID_INPUT")),
    };
    allowed.sort();
    let mut files = Default::default();
    if let Some(ws) = p["workspaceId"]
        .as_str()
        .filter(|_| p["scope"] != "conversations")
    {
        let query = p["query"]
            .as_str()
            .ok_or_else(|| failure("INVALID_INPUT"))?;
        let home = ctx.project_host.host().data_home().to_owned();
        let revision = admission::authorize(ctx, ws, false)?;
        let root = ctx
            .project_host
            .host()
            .registry()
            .get(ws)
            .map_err(|_| failure("SOURCE_UNAVAILABLE"))?
            .ok_or_else(|| failure("PERMISSION_DENIED"))?
            .real_path;
        let policy = peer_store::PolicyStore::new(&home);
        let id = ws.to_owned();
        let cancel = peer_runtime::CancellationToken::new();
        let (port, monitor) = peer_runtime::providers::EffectAdmission::spawn_read_only_host(
            cancel.clone(),
            move || {
                policy
                    .read_existing(&id)
                    .is_ok_and(|p| p.revision == revision)
            },
        );
        let result = tokio::runtime::Handle::current().block_on(
            peer_project_agent::orchestration::services::file_matches(
                &home,
                ws,
                std::path::Path::new(&root),
                query,
                port,
                cancel,
            ),
        );
        monitor.abort();
        files = result.map_err(|e| failure(e.code))?;
    }
    let mut engine = ctx
        .bot_search
        .lock()
        .map_err(|_| failure("SOURCE_UNAVAILABLE"))?;
    peer_project_agent::orchestration::services::search(&mut engine, &allowed, "owner", &p, files)
}
