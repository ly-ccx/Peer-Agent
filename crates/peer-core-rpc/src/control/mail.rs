use super::*;
use peer_project_agent::orchestration::services;
pub(super) fn dispatch(ctx: &ServerContext, method: &str, p: Value) -> Result<Value, Value> {
    let allowed: &[&str] = match method {
        "bus.inbox" => &["limit", "cursor"],
        "bus.send" => &[
            "recipientBotId",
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
    admission::authorize(ctx, ws, method != "bus.inbox")?;
    let host = ctx.project_host.host();
    let bus = host
        .supervisor()
        .scheduler()
        .bus()
        .map_err(|e| failure(e.code))?;
    if method == "bus.inbox" {
        return services::inbox(bus, ws, "owner", &p);
    }
    let run = uuid::Uuid::new_v4().to_string();
    services::mail(host.data_home(), bus, ws, "owner", &run, method, &p)
}
