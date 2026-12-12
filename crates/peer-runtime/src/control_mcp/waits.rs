//! An absent adapter never grants or advertises a model capability.
use super::ControlTool;
pub(super) fn capability(_tool: ControlTool) -> Option<&'static str> {
    None
}
