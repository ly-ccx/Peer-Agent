use super::ControlTool;
pub(super) fn capability(tool: ControlTool) -> Option<&'static str> {
    Some(match tool {
        ControlTool::WaitList => "local.wait.wait_list",
        ControlTool::WaitShow => "local.wait.wait_show",
        ControlTool::WaitCancel => "local.wait.wait_cancel",
        ControlTool::WaitCreate => "local.wait.wait_create",
        _ => return None,
    })
}
