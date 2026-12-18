use super::*;
use peer_project_agent::matter::MatterService;
mod watchdog;

pub(super) fn handle(ctx: &ServerContext, method: &str, p: Value) -> Result<Value, Value> {
    let allowed: &[&str] = match method {
        "project.matter.ask_gate" => &[
            "operationId",
            "matterId",
            "revision",
            "contextMd",
            "questions",
        ],
        "project.matter.answer_gate" => &[
            "operationId",
            "matterId",
            "gateId",
            "expectedVersion",
            "expectedMatterVersion",
            "answers",
        ],
        _ => return Err(failure("UNSUPPORTED_METHOD")),
    };
    admission::local(ctx, &p, allowed)?;
    let ws = p["workspaceId"]
        .as_str()
        .ok_or_else(|| failure("INVALID_INPUT"))?;
    admission::authorize(ctx, ws, true)?;
    let host = ctx.project_host.host();
    let result = MatterService::new(host.data_home()).owner_gate(method, &p)?;
    if result["replayed"] == false {
        if method == "project.matter.answer_gate"
            && let Some(gate_id) = p["gateId"]
                .as_str()
                .or_else(|| result["gate"]["gateId"].as_str())
        {
            ctx.project_host.wake_after_answered_gate(ws, gate_id);
        }
        ctx.project_host.emit_matter_changed(
            ws,
            result["matterId"].as_str().unwrap_or_default(),
            result["revision"].as_u64().unwrap_or_default(),
        );
        ctx.project_host.emit_changed(vec![ws.to_owned()]);
        ctx.project_host.wake_workspace(ws);
    }
    Ok(result)
}
pub(super) fn start(host: &Arc<ProjectHostRuntime>, cancel: &CancellationToken) {
    watchdog::start(host, cancel)
}
