use super::*;
use peer_project_agent::orchestration::services;
pub(super) fn dispatch(ctx: &ServerContext, method: &str, p: Value) -> Result<Value, Value> {
    if let Some(name) = method
        .strip_prefix("bus.")
        .filter(|name| name.starts_with("host_lease_") || *name == "broadcast")
    {
        let tool = peer_runtime::control_mcp::ControlTool::from_wire_name(if name == "broadcast" {
            "bus_broadcast"
        } else {
            name
        })
        .ok_or_else(|| failure("UNSUPPORTED_METHOD"))?;
        let schema = tool.orchestration_schema();
        let mut fields: Vec<_> = schema["properties"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .filter(|s| !matches!(*s, "idempotency_key" | "operation_id"))
            .collect();
        if !tool.is_read_only() {
            fields.push("operationId");
        }
        admission::local(ctx, &p, &fields)?;
        let ws = p["workspaceId"]
            .as_str()
            .ok_or_else(|| failure("INVALID_INPUT"))?;
        admission::authorize(ctx, ws, !tool.is_read_only())?;
        let host = ctx.project_host.host();
        let epoch = host.lease_epoch(ws);
        if !tool.is_read_only() && epoch.is_none() {
            return Err(failure("PERMISSION_DENIED"));
        }
        let bus = host
            .supervisor()
            .scheduler()
            .bus()
            .map_err(|e| failure(e.code))?;
        let mut input = p.clone();
        let obj = input.as_object_mut().unwrap();
        obj.remove("workspaceId");
        obj.remove("version");
        if let Some(op) = obj.remove("operationId") {
            input[if name == "broadcast" {
                "idempotency_key"
            } else {
                "operation_id"
            }] = op;
        }
        // As for owner mail, never put the writer epoch in a recipient envelope.
        let run = if name == "broadcast" {
            uuid::Uuid::new_v4().to_string()
        } else {
            epoch.unwrap_or_default()
        };
        return peer_project_agent::bot_bus::host_control(
            bus, ws, &run, None, tool, &input, "owner",
        );
    }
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
