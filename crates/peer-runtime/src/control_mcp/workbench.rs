use super::ControlTool;
pub(super) fn capability(tool: ControlTool) -> Option<&'static str> {
    Some(match tool {
        ControlTool::WorkerList => "local.workbench.worker_list",
        ControlTool::WorkerShow => "local.workbench.worker_show",
        ControlTool::WorkerRead => "local.workbench.worker_read",
        ControlTool::WorkerStart => "local.workbench.worker_start",
        ControlTool::WorkerSend => "local.workbench.worker_send",
        ControlTool::WorkerStop => "local.workbench.worker_stop",
        ControlTool::WorkerAbandon => "local.workbench.worker_abandon",
        ControlTool::WorktreeList => "local.workbench.worktree_list",
        ControlTool::WorktreeShow => "local.workbench.worktree_show",
        ControlTool::WorktreePs => "local.workbench.worktree_ps",
        ControlTool::WorktreePorts => "local.workbench.worktree_ports",
        ControlTool::WorktreeRefAdd => "local.workbench.worktree_ref_add",
        ControlTool::WorktreeRefRm => "local.workbench.worktree_ref_rm",
        ControlTool::WorktreeCleanupPreview => "local.workbench.worktree_cleanup_preview",
        ControlTool::WorktreeCleanupRun => "local.workbench.worktree_cleanup_run",
        _ => return None,
    })
}

#[test]
fn adr160_only_leads_can_access_workbench_and_no_model_can_force_cleanup() {
    let tools: Vec<_> = ControlTool::ALL
        .into_iter()
        .filter(|t| capability(*t).is_some())
        .collect();
    assert_eq!(tools.len(), 15);
    for tool in tools {
        assert!(tool.is_lead_only());
        let schema = tool.orchestration_schema();
        assert_eq!(schema["additionalProperties"], false);
        assert!(schema["properties"].get("force").is_none());
        assert_eq!(tool.orchestration_capability().is_some(), tool.mounted());
        assert_eq!(
            tool.is_read_only(),
            schema["properties"].get("operation_id").is_none()
        );
    }
}
