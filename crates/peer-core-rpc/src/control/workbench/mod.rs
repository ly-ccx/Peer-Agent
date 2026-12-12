use super::*;
pub(super) fn handle(_ctx: &ServerContext, _method: &str, _params: Value) -> Result<Value, Value> {
    Err(failure("UNSUPPORTED_METHOD"))
}

pub(super) fn start(_host: &Arc<ProjectHostRuntime>, _cancel: &CancellationToken) {}
