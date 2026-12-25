pub(super) fn fields(method: &str) -> Option<(&'static [&'static str], bool)> {
    Some(match method {
        "project.worker.list" => (&["matterId", "limit", "cursor"], false),
        "project.worker.get" => (&["runId"], false),
        "project.worker.read" => (&["runId", "afterSeq", "limit"], false),
        "project.worker.start" => (
            &[
                "matterId",
                "revision",
                "specRef",
                "profile",
                "runtimeSpec",
                "accessMode",
                "workspaceBinding",
                "deliveryContract",
                "operationId",
            ],
            true,
        ),
        "project.worker.send" => (
            &["runId", "text", "intent", "expectedEpoch", "operationId"],
            true,
        ),
        "project.worker.stop" | "project.worker.abandon" => {
            (&["runId", "expectedVersion", "reason", "operationId"], true)
        }
        _ => return None,
    })
}
