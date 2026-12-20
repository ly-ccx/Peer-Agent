//! Task commands have no general-purpose executor. A model may propose a
//! command, but its only execution path consumes the original mailbox lease.
use peer_runtime::{
    capability::CapabilityError,
    providers::{CapabilityProvider, PreparedEffect, ProviderRegistry, RuntimeProjection},
};
use serde_json::{Value, json};
use std::path::Path;
struct QuestionCommands;
impl CapabilityProvider for QuestionCommands {
    fn manifests(&self) -> Vec<(String, Value)> {
        let option = json!({"type":"object","additionalProperties":false,"required":["id","label","recommended"],"properties":{
            "id":{"type":"string"},"label":{"type":"string"},"recommended":{"type":"boolean"}}});
        let question = json!({"type":"object","additionalProperties":false,"required":["questionId","prompt","options","allowFreeText"],"properties":{
            "questionId":{"type":"string"},"prompt":{"type":"string","maxLength":140},"allowFreeText":{"type":"boolean"},
            "options":{"type":"array","minItems":2,"maxItems":5,"items":option}}});
        [("answer_worker","Answer the current question from verified facts.","answer",json!({"type":"string","minLength":1,"maxLength":16384})),
        ("emit_decision_gate","Ask the owner to decide the current question. Recommend exactly one option.","questions",json!({"type":"array","minItems":1,"maxItems":1,"items":question}))]
        .into_iter().map(|(name,description,key,schema)| (name.into(),json!({"capabilityId":name,"displayName":name,"description":description,"inputSchema":{"type":"object","additionalProperties":false,"required":[key],"properties":{(key):schema}}}))).collect()
    }
    fn prepare(
        &mut self,
        _: &str,
        _: Value,
        _: &Path,
        _: &Path,
    ) -> Result<Box<dyn PreparedEffect>, CapabilityError> {
        Err(CapabilityError("task_claim_required"))
    }
}

pub fn projection() -> Result<RuntimeProjection, CapabilityError> {
    let mut registry = ProviderRegistry::default();
    registry.register(Box::new(QuestionCommands));
    registry
        .project()?
        .excluding(|id| !matches!(id, "answer_worker" | "emit_decision_gate"))
}
