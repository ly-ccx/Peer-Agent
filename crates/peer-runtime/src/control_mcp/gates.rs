use super::ControlTool;
use serde_json::{Value, json};

pub(super) fn capability(tool: ControlTool) -> Option<&'static str> {
    (tool == ControlTool::MatterAsk).then_some("local.matter.matter_ask")
}
pub(super) fn questions_schema() -> Value {
    json!({"type":"array","minItems":1,"maxItems":8,"items":{
        "type":"object","additionalProperties":false,"required":["question_id","prompt","options"],
        "properties":{"question_id":{"type":"string","minLength":1},"prompt":{"type":"string","minLength":1,"maxLength":140},
        "allow_free_text":{"type":"boolean","default":true},
        "options":{"type":"array","minItems":2,"maxItems":4,"description":"Recommend exactly one option.",
        "items":{"type":"object","additionalProperties":false,"required":["id","label"],"properties":{
            "id":{"type":"string","minLength":1},"label":{"type":"string","minLength":1},"recommended":{"type":"boolean"}
        }}}}
    }})
}
