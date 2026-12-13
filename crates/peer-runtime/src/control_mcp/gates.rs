use super::ControlTool;

pub(super) fn capability(tool: ControlTool) -> Option<&'static str> {
    (tool == ControlTool::MatterAsk).then_some("local.matter.matter_ask")
}
