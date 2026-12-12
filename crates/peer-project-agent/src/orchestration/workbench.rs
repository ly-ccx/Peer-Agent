use super::*;
pub(super) fn before_terminal(
    _tx: &MatterWrite<'_>,
    _id: &str,
    _doc: &Value,
) -> MatterStoreResult<()> {
    Ok(())
}
pub(super) fn after_revision(
    _tx: &MatterWrite<'_>,
    _id: &str,
    _doc: &Value,
) -> MatterStoreResult<()> {
    Ok(())
}
pub(super) fn project_detail(
    _tx: &MatterRead<'_>,
    _id: &str,
    _doc: &mut Value,
) -> MatterStoreResult<()> {
    Ok(())
}
pub(crate) fn admit_execution(
    _supervisor: &crate::SessionSupervisor,
    _workspace: &str,
    _session: &str,
) -> Result<(), crate::ProjectError> {
    Ok(())
}
pub(crate) fn check_plan(
    _read: &MatterRead<'_>,
    _id: &str,
    _plan: &Value,
) -> MatterStoreResult<()> {
    Ok(())
}

pub(super) fn execute(
    _home: &std::path::Path,
    _supervisor: &crate::SessionSupervisor,
    _state: &mut crate::provider::TurnExecutionState,
    _tool: peer_runtime::control_mcp::ControlTool,
    _args: &Value,
) -> Result<Value, crate::ProjectError> {
    Err(crate::ProjectError::code("UNSUPPORTED_METHOD"))
}
