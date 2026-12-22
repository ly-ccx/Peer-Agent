//! Isolated offscreen capture data. Never written into a user conversation.
use serde_json::{Value, json};
pub(crate) fn suite(suffix: &str) -> bool {
    crate::ui::surface_effects::capture()
        && std::env::var("PEER_NSH_CAPTURE_SUITE")
            .is_ok_and(|v| v == format!("r28-{suffix}") || v == format!("r29-{suffix}"))
}
pub(super) fn worker() -> (Value, Value) {
    (
        json!({"workingPlan":{"epoch":0,"total":3,"completed":1,"summary":"检查导出结果","steps":[{"title":"读取项目文档"},{"title":"核对导出文件"},{"title":"整理报告"}]}}),
        json!({"window":[
        {"id":"a","role":"user","senderKind":"task_brief","content":"检查发布说明\n核对中英文版本与操作步骤，列出需要补充的内容。"},
        {"id":"b","role":"user","senderRole":"parent_bot","content":"先检查文档中的安装说明，再核对归档。"},
        {"id":"c","role":"user","senderRole":"user","content":"请把检查结果放在同一份报告里。"},
        {"id":"d","role":"assistant","live":true,"segments":[{"type":"text","content":"我会先核对 **安装说明**，再检查打包目录。"},{"type":"thinking","content":"比对版本号与归档清单"},{"type":"tool-call","toolCallId":"1","tool":"read_file","args":{"path":"README.md"},"durationMs":18,"result":"# Peer Agent"},{"type":"tool-call","toolCallId":"2","tool":"bash","args":{"command":"cat VERSION"},"durationMs":41,"result":"0.2.0-rc.1","captureOpen":true},{"type":"text","content":"版本号一致，正在核对归档文件。"}]}
        ]}),
    )
}
