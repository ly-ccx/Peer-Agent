use super::*;
use crate::matter::{MatterService, decision_gate, orphan};
pub(super) use decision_gate::{after_revision, before_terminal};
use serde_json::json;
pub(super) fn project_detail(
    tx: &peer_store::matter::DetailSnapshot,
    id: &str,
    doc: &mut Value,
) -> MatterStoreResult<()> {
    decision_gate::project(tx, doc);
    orphan::project(tx, id, doc)
}

pub(super) fn execute(
    home: &std::path::Path,
    _supervisor: &crate::SessionSupervisor,
    state: &mut crate::provider::TurnExecutionState,
    tool: peer_runtime::control_mcp::ControlTool,
    args: &Value,
) -> Result<Value, crate::ProjectError> {
    if tool == peer_runtime::control_mcp::ControlTool::MatterCiteReply {
        return super::cite::execute(home, state, args);
    }
    let id = args["matter_id"]
        .as_str()
        .ok_or_else(|| crate::ProjectError::code("INVALID_INPUT"))?;
    if tool != peer_runtime::control_mcp::ControlTool::MatterAsk
        || !state.holds_lease
        || state
            .matter
            .target
            .as_ref()
            .is_some_and(|(target, _)| target != id)
    {
        return Err(crate::ProjectError::code("PERMISSION_DENIED"));
    }
    let mut questions = args["questions"].clone();
    if let Some(list) = questions.as_array_mut() {
        for q in list.iter_mut().filter_map(Value::as_object_mut) {
            for (key, to) in [
                ("question_id", "questionId"),
                ("allow_free_text", "allowFreeText"),
            ] {
                if q.contains_key(to) {
                    return Err(crate::ProjectError::code("INVALID_INPUT"));
                }
                if let Some(v) = q.remove(key) {
                    q.insert(to.into(), v);
                }
            }
        }
    }
    let p = json!({"version":1,"workspaceId":state.workspace_id,"operationId":args["operation_id"],
        "matterId":id,"revision":args["revision"],"contextMd":args["context_md"],"questions":questions});
    let result = MatterService::new(home)
        .gate_command("project.matter.ask_gate", &p, Some(&state.turn_id))
        .unwrap_or_else(|e| e);
    if let Some(revision) = result["revision"].as_u64()
        && result["replayed"] == false
    {
        if let Some(t) = &state.logical {
            t.publish_commit(&result);
        }
        state.matter.target = Some((id.to_owned(), revision));
        state.matter_changes.push(json!({"workspaceId":state.workspace_id,"matterId":id,"revision":revision,"gateId":result["gate"]["gateId"]}));
    }
    Ok(result)
}
