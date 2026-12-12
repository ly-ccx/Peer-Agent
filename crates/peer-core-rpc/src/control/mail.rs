use super::*;
use peer_project_agent::orchestration::services;
pub(super) fn dispatch(ctx: &ServerContext, method: &str, p: Value) -> Result<Value, Value> {
    let allowed: &[&str] = match method {
        "bus.list_bots" => &["limit", "cursor", "status"],
        "bus.inbox" => &["limit", "cursor"],
        "bus.send" => &[
            "recipientBotId",
            "matterId",
            "replyTo",
            "kind",
            "title",
            "summary",
            "replyDeadlineMs",
            "operationId",
        ],
        "bus.reply" => &[
            "deliveryId",
            "disposition",
            "summary",
            "etaMs",
            "operationId",
        ],
        _ => return Err(failure("UNSUPPORTED_METHOD")),
    };
    admission::local(ctx, &p, allowed)?;
    let ws = p["workspaceId"]
        .as_str()
        .ok_or_else(|| failure("INVALID_INPUT"))?;
    admission::authorize(ctx, ws, matches!(method, "bus.send" | "bus.reply"))?;
    let host = ctx.project_host.host();
    let bus = host
        .supervisor()
        .scheduler()
        .bus()
        .map_err(|e| failure(e.code))?;
    if method == "bus.list_bots" {
        return services::list_bots(bus, ws, "owner", &p);
    }
    if method == "bus.inbox" {
        return services::inbox(bus, ws, "owner", &p);
    }
    let run = uuid::Uuid::new_v4().to_string();
    services::mail(host.data_home(), bus, ws, "owner", &run, method, &p)
}
