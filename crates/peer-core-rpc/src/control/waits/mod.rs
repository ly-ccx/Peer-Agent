use super::*;
use peer_project_agent::orchestration::services::event_waits;
mod driver;

pub(super) fn handle(ctx: &ServerContext, method: &str, params: Value) -> Result<Value, Value> {
    let allowed: &[&str] = match method {
        "project.wait.list" => &["limit", "cursor", "status", "matterId"],
        "project.wait.get" => &["waitId"],
        "project.wait.create" => &[
            "kind",
            "filterJson",
            "matterId",
            "conversationId",
            "revision",
            "operationId",
            "by",
            "deadlineAt",
            "once",
            "repo",
            "pr",
            "events",
            "runId",
            "attempt",
        ],
        "project.wait.cancel" => &["waitId", "expectedVersion", "operationId"],
        _ => return Err(failure("UNSUPPORTED_METHOD")),
    };
    admission::local(ctx, &params, allowed)?;
    let ws = params["workspaceId"]
        .as_str()
        .ok_or_else(|| failure("INVALID_INPUT"))?;
    admission::authorize(
        ctx,
        ws,
        matches!(method, "project.wait.create" | "project.wait.cancel"),
    )?;
    event_waits::control(
        ctx.project_host.host().data_home(),
        ws,
        "owner",
        method,
        &params,
    )
}
pub(super) fn start(host: &Arc<ProjectHostRuntime>, cancel: &CancellationToken) {
    driver::start(host, cancel)
}
