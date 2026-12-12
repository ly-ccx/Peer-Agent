use super::*;
#[path = "../event_waits/mod.rs"]
pub mod event_waits;
use event_waits::control;
use serde_json::json;

pub(super) fn before_terminal(
    tx: &MatterWrite<'_>,
    id: &str,
    doc: &Value,
) -> MatterStoreResult<()> {
    tx.cancel_matter_waits(
        id,
        doc["updatedAt"]
            .as_str()
            .ok_or(peer_store::matter::MatterStoreError::Invalid)?,
    )
}
pub(super) fn after_revision(_: &MatterWrite<'_>, _: &str, _: &Value) -> MatterStoreResult<()> {
    Ok(())
}
pub(super) fn project_detail(
    tx: &MatterRead<'_>,
    id: &str,
    doc: &mut Value,
) -> MatterStoreResult<()> {
    let mut links = Vec::new();
    for w in tx.waits(Some(id), None, None, 0, -1)? {
        let label = match w.kind.as_str() {
            "pr" => format!("等待 PR #{} 更新", w.filter_json["number"]),
            "workflow_run" => format!("等待工作流 #{} 完成", w.filter_json["runId"]),
            "timer_once" => "一次性定时提醒".into(),
            "process_exit" => "等待进程退出".into(),
            _ => "等待 Webhook 事件".into(),
        };
        let mut link = json!({"waitId":w.wait_id,"kind":w.kind,"label":label,"state":w.status,"version":w.version});
        if let Some(time) = w.deadline_at {
            link["deadlineAt"] = time.into();
        }
        if matches!(w.kind.as_str(), "pr" | "workflow_run")
            && let Some(url) = w.cursor["url"].as_str()
        {
            link["url"] = url.into();
        }
        links.push(link)
    }
    doc["waitLinks"] = links.into();
    Ok(())
}

pub(super) fn execute(
    home: &std::path::Path,
    _supervisor: &crate::SessionSupervisor,
    state: &mut crate::provider::TurnExecutionState,
    tool: peer_runtime::control_mcp::ControlTool,
    args: &Value,
) -> Result<Value, crate::ProjectError> {
    use peer_runtime::control_mcp::ControlTool::*;
    let method = match tool {
        WaitList => "project.wait.list",
        WaitShow => "project.wait.get",
        WaitCreate => "project.wait.create",
        WaitCancel => "project.wait.cancel",
        _ => return Err(crate::ProjectError::code("UNSUPPORTED_METHOD")),
    };
    let mut p = json!({});
    for (key, value) in args
        .as_object()
        .ok_or_else(|| crate::ProjectError::code("INVALID_INPUT"))?
    {
        let name = match key.as_str() {
            "wait_id" => "waitId",
            "operation_id" => "operationId",
            "expected_version" => "expectedVersion",
            "matter_id" => "matterId",
            "conversation_id" => "conversationId",
            "filter_json" => "filterJson",
            "deadline_at" => "deadlineAt",
            s => s,
        };
        p[name] = value.clone();
    }
    let ws = &state.workspace_id;
    let result = control(home, ws, &format!("bot:{ws}"), method, &p);
    Ok(result.unwrap_or_else(|e| e))
}
