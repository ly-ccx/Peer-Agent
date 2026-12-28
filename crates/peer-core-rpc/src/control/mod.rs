use crate::{protocol::RpcError, server::ServerContext};
use peer_protocol::orchestration::{failure, safe_body};
use serde_json::{Value, json};
pub(crate) mod admission;
mod gates;
mod mail;
pub(crate) mod search;
mod waits;
mod workbench;
use crate::project_host::ProjectHostRuntime;
use peer_runtime::CancellationToken;
use std::sync::Arc;
pub(crate) fn start_domains(host: &Arc<ProjectHostRuntime>, cancel: &CancellationToken) {
    waits::start(host, cancel);
    workbench::start(host, cancel);
    gates::start(host, cancel);
}
pub(crate) fn local_only(method: &str) -> bool {
    matches!(
        method,
        "project.bot.roster.get"
            | "project.bot.roster.patch"
            | "bus.list_bots"
            | "bus.send"
            | "bus.inbox"
            | "bus.reply"
            | "project.matter.spec_write"
            | peer_contract::registry::PROJECT_WORKTREE_HANDOFF_RESOLVE
            | "bus.host_lease_request"
            | "bus.host_lease_release"
            | "bus.host_lease_status"
            | "bus.broadcast"
            | "project.matter.ask_gate"
            | "project.matter.answer_gate"
            | "project.memory.export"
            | peer_contract::registry::PROJECT_INLINE_CANVAS_READ
            | "project.bot.read_input_image"
            | "attachments.ingest_path"
    ) || [
        "project.worker.",
        "project.worktree.",
        "project.wait.",
        "file.",
        "fs.",
        "git.",
        "project.git.",
        "resource_window.",
        "resource_edit.",
        "interactive_results.",
        "resource_presentation.",
    ]
    .iter()
    .any(|s| method.starts_with(s))
}
// Control failures travel in Ok(Value). Only an explicit first acceptance
// may publish a delivery change or wake a successor.
pub(crate) fn fresh_worker_send(result: &Value) -> bool {
    result["ok"] == true && result["replayed"] == false && result["deduped"] == false
}

pub(crate) fn handle(ctx: &ServerContext, method: &str, p: Value) -> Result<Value, RpcError> {
    if !ctx.daemon_runtime() {
        return Ok(failure("DAEMON_REQUIRED"));
    }
    let reply = if method.starts_with("bus.") {
        mail::dispatch(ctx, method, p)
    } else if method.starts_with("project.wait.") {
        waits::handle(ctx, method, p)
    } else if method.starts_with("project.matter.") && method != "project.matter.spec_write" {
        gates::handle(ctx, method, p)
    } else {
        workbench::handle(ctx, method, p)
    };
    Ok(reply.unwrap_or_else(|e| e))
}

#[cfg(test)]
#[test]
fn routes_match_the_static_control_catalog() {
    use std::collections::BTreeSet;
    let methods: BTreeSet<_> = peer_protocol::orchestration::CONTROL
        .iter()
        .filter_map(|c| c.rpc)
        .filter(|m| local_only(m))
        .collect();
    assert_eq!(methods.len(), 30);
    for method in methods {
        assert!(
            crate::project_io::operation(method, &json!({})).is_some(),
            "{method}"
        );
    }
    for unknown in [
        "bus.unknown",
        "project.wait.watch_pr",
        "project.worker.dispatch",
        "project.worktree.cleanup",
        "project.matter.ask",
    ] {
        assert!(crate::project_io::operation(unknown, &json!({})).is_none());
    }
}
