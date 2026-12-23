//! The control plane selects an engine by identity. Executable paths, arguments,
//! environment variables and authorization never cross this contract.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Host facts accompanying the approval for one proposed external Worker effect.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeWorkerApprovalBinding<'a> {
    pub run_id: &'a str,
    pub session_id: &'a str,
    pub attempt_id: &'a str,
    pub lease_id: &'a str,
    pub param_hash: &'a str,
}

/// Provisional presentation from a Worker attempt and its host approval queue.
#[derive(Debug, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum WorkerEvent<'a> {
    Text {
        preview: &'a str,
    },
    Tool {
        step_id: &'a str,
        name: &'a str,
        state: &'a str,
    },
    Approval {
        approval_id: &'a str,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeKind {
    #[default]
    Peer,
    Codex,
    ClaudeCode,
    Acp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkerRuntimeSpec {
    #[serde(alias = "instance_id")]
    pub instance_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

pub fn worker_runtime_spec_schema() -> Value {
    runtime_schema("instanceId")
}
pub fn control_runtime_schema() -> Value {
    runtime_schema("instance_id")
}
fn runtime_schema(key: &str) -> Value {
    json!({"type":"object","additionalProperties":false,"required":[key],
        "properties":{(key):{"type":"string","minLength":1,"maxLength":64},
            "model":{"type":"string","minLength":1,"maxLength":256},
            "effort":{"type":"string","minLength":1,"maxLength":256}}})
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DelegatedCriterionFact {
    pub id: String,
    pub kind: String,
    pub description: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DelegatedTaskContract {
    pub session_id: String,
    /// Host-owned Plan binding for Tool Result provenance.
    pub plan_id: Option<String>,
    pub title: String,
    pub goal: String,
    pub success_criteria: Vec<DelegatedCriterionFact>,
    pub read_only: bool,
    pub follow_up_epoch: u64,
    pub follow_up_prompt: Option<String>,
    pub turn_budget: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_spec: Option<WorkerRuntimeSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matter_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LockedConversationRuntime {
    pub kind: RuntimeKind,
    pub instance_id: String,
    pub manifest_id: String,
    pub account_scope_fingerprint: String,
    pub locked_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff_origin: Option<ConversationHandoffOrigin>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationHandoffOrigin {
    pub source_conversation_id: String,
    pub source_title: String,
    pub source_instance_id: String,
    pub source_kind: Option<RuntimeKind>,
    pub pack_bytes: usize,
    pub created_at: String,
}

pub const MAX_HANDOFF_PACK_BYTES: usize = 8_192;

/// A Core-authored continuation. History and engine state remain at the source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContextHandoffPack {
    pub pack_version: u32,
    pub source_runtime_instance_id: String,
    pub source_runtime_kind: Option<RuntimeKind>,
    pub source_attempt_id: Option<String>,
    pub matter_id: Option<String>,
    pub current_goal: String,
    pub decisions: Vec<String>,
    pub touched_files: Vec<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub file_revisions: std::collections::BTreeMap<String, String>,
    pub recent_turns_summary: String,
    pub open_questions: Vec<String>,
    pub source_links: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeBinding {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast_mode: Option<bool>,
    pub kind: RuntimeKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_override: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_product_id: Option<String>,
}

/// Factory ACP model ids may contain brackets and parameter lists.
/// Shell metacharacters, quotes, whitespace, and controls stay rejected.
pub fn is_runtime_model_id(value: &str) -> bool {
    runtime_token(value, b"[]=,/:._-@+")
}

fn is_runtime_token(value: &str) -> bool {
    runtime_token(value, b".:_-/")
}

fn runtime_token(value: &str, extra: &[u8]) -> bool {
    let bytes = value.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 256
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || extra.contains(byte))
        && !value
            .split('/')
            .any(|part| part.is_empty() || matches!(part, "." | ".."))
}

impl RuntimeBinding {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self
            .model
            .as_ref()
            .is_some_and(|id| !is_runtime_model_id(id))
        {
            return Err("invalid_runtime_binding");
        }
        for id in [&self.effort, &self.profile_override, &self.acp_product_id]
            .into_iter()
            .flatten()
        {
            if !is_runtime_token(id) {
                return Err("invalid_runtime_binding");
            }
        }
        if self.instance_id.as_ref().is_some_and(|id| {
            id.is_empty()
                || id.len() > 64
                || !id.as_bytes()[0].is_ascii_lowercase()
                || id.ends_with('-')
                || id.contains("--")
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        }) {
            return Err("invalid_runtime_binding");
        }
        if self.acp_product_id.is_some() != (self.kind == RuntimeKind::Acp)
            || self
                .profile_override
                .as_deref()
                .is_some_and(|id| id.contains(['/', ':']))
        {
            return Err("invalid_runtime_binding");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalBridge {
    Host,
    Callback,
    Sandbox,
    ReadOnly,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaSource {
    Subscription,
    ApiLedger,
    Log,
    Combined,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeCapabilities {
    pub supports_direct_chat: bool,
    pub supports_persistent_thread: bool,
    pub supports_mid_turn_steer: bool,
    pub supports_approval_bridge: ApprovalBridge,
    pub supports_mcp_passthrough: bool,
    pub supports_browser_native: bool,
    pub supports_resume: bool,
    pub supports_cancel: bool,
    pub supports_pre_dispatch_round_limit: bool,
    pub supports_process_tree_containment: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_image_input: Option<bool>,
    pub quota_source: QuotaSource,
    pub models: Vec<String>,
    pub efforts: Vec<String>,
}

/// Three-state resolution of whether a runtime instance supports native image
/// attachments without misclassifying unrefreshed legacy probe caches as `false`.
///
/// - `Some(true)` / `Some(false)`: authoritative capability or safe kind default.
/// - `None`: ACP runtime whose legacy cache lacks `supportsImageInput` and has
///   no vision-marked routing models yet; defer authoritative check to live handshake.
pub fn resolve_image_input_support(
    kind: RuntimeKind,
    capabilities: Option<&RuntimeCapabilities>,
    routing_models: &[crate::model_routing::RoutingRuntimeModel],
) -> Option<bool> {
    if let Some(supported) = capabilities.and_then(|caps| caps.supports_image_input) {
        return Some(supported);
    }
    match kind {
        RuntimeKind::Peer | RuntimeKind::Codex | RuntimeKind::ClaudeCode => Some(true),
        RuntimeKind::Acp => routing_models
            .iter()
            .any(|model| model.supports_vision)
            .then_some(true),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeAdmissionDiagnostic {
    pub code: String,
    pub missing_capability: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeProbeResult {
    pub kind: RuntimeKind,
    pub instance_id: String,
    pub version: Option<String>,
    pub protocol: Option<String>,
    pub capabilities: Option<RuntimeCapabilities>,
    pub diagnostic: Option<String>,
    pub admission_blockers: Vec<RuntimeAdmissionDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeFrozenIdentity {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast_mode: Option<bool>,
    pub run_runtime_kind: RuntimeKind,
    pub runtime_instance_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_config_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_provider_id: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub profile_revision: Option<String>,
    pub account_scope: Option<String>,
    pub account_usage_revision: Option<String>,
    pub worktree_id: Option<String>,
    pub run_id: String,
    pub turn_id: String,
    pub attempt_id: String,
}

impl RuntimeFrozenIdentity {
    pub fn attribute(&self, target: &mut Value, bot: &str, matter: Option<&str>) {
        target["runtimeKind"] = json!(self.run_runtime_kind);
        target["runtimeInstanceId"] = json!(self.runtime_instance_id);
        target["source"] = json!(if self.run_runtime_kind == RuntimeKind::Peer {
            "peer_provider"
        } else {
            "runtime_protocol"
        });
        target["runId"] = json!(self.run_id);
        target["turnId"] = json!(self.turn_id);
        target["attemptId"] = json!(self.attempt_id);
        target["botId"] = json!(bot);
        if let Some(id) = matter {
            target["matterId"] = json!(id);
        }
        if let (Some(scope), Some(rev)) = (&self.account_scope, &self.account_usage_revision) {
            target["accountScope"] = json!(scope);
            target["accountUsageRevision"] = json!(rev);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{RuntimeBinding, is_runtime_model_id};

    #[test]
    fn binding_keeps_factory_efforts() {
        for effort in [
            "minimal", "none", "ultra", "extended", "x-high", "level_1", "gpt.5",
        ] {
            let binding = RuntimeBinding {
                effort: Some(effort.into()),
                ..RuntimeBinding::default()
            };
            assert!(binding.validate().is_ok(), "{effort}");
        }
        let spaced = RuntimeBinding {
            effort: Some(" bad".into()),
            ..RuntimeBinding::default()
        };
        assert!(spaced.validate().is_err());
    }

    #[test]
    fn model_ids_accept_factory_parameter_lists_and_reject_shell_metacharacters() {
        let cursor = "grok-4.7[context=256k,reasoning_effort=high,fast=true]";
        for accepted in [
            cursor,
            "default[]",
            "composer-2.5[fast=true]",
            "vendor/model:tag",
            "user@host+build",
            "gemini-4-neon",
        ] {
            assert!(is_runtime_model_id(accepted), "{accepted}");
            assert!(
                RuntimeBinding {
                    model: Some(accepted.into()),
                    ..RuntimeBinding::default()
                }
                .validate()
                .is_ok(),
                "{accepted}"
            );
        }
        for rejected in [
            "", " bad", "a;b", "a$b", "a`b", "a\nb", "a\"b", "a'b", "a|b", "a&b", "a<b", "a>b",
            "a\\b", "a b", "\0hidden",
        ] {
            assert!(!is_runtime_model_id(rejected), "{rejected:?}");
        }
        assert!(!is_runtime_model_id(&"a".repeat(257)));
        assert!(
            RuntimeBinding {
                effort: Some("high[fast=true]".into()),
                ..RuntimeBinding::default()
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn runtime_capabilities_image_input_deserializes_backward_compatibly_and_resolves_three_states()
    {
        use super::{RuntimeCapabilities, RuntimeKind, resolve_image_input_support};
        use crate::model_routing::RoutingRuntimeModel;

        let legacy_json = serde_json::json!({
            "supportsDirectChat": true,
            "supportsPersistentThread": true,
            "supportsMidTurnSteer": false,
            "supportsApprovalBridge": "callback",
            "supportsMcpPassthrough": false,
            "supportsBrowserNative": false,
            "supportsResume": true,
            "supportsCancel": true,
            "supportsPreDispatchRoundLimit": false,
            "supportsProcessTreeContainment": true,
            "quotaSource": "log",
            "models": [],
            "efforts": []
        });
        let legacy: RuntimeCapabilities = serde_json::from_value(legacy_json.clone()).unwrap();
        assert_eq!(legacy.supports_image_input, None);
        assert!(
            !serde_json::to_value(&legacy)
                .unwrap()
                .as_object()
                .unwrap()
                .contains_key("supportsImageInput")
        );

        let mut explicit_true = legacy_json.clone();
        explicit_true["supportsImageInput"] = serde_json::json!(true);
        let parsed_true: RuntimeCapabilities = serde_json::from_value(explicit_true).unwrap();
        assert_eq!(parsed_true.supports_image_input, Some(true));

        let mut explicit_false = legacy_json;
        explicit_false["supportsImageInput"] = serde_json::json!(false);
        let parsed_false: RuntimeCapabilities = serde_json::from_value(explicit_false).unwrap();
        assert_eq!(parsed_false.supports_image_input, Some(false));

        // Legacy cache (`None`) never falsely blocks Peer / Codex / Claude.
        assert_eq!(
            resolve_image_input_support(RuntimeKind::Peer, Some(&legacy), &[]),
            Some(true)
        );
        assert_eq!(
            resolve_image_input_support(RuntimeKind::Codex, Some(&legacy), &[]),
            Some(true)
        );
        assert_eq!(
            resolve_image_input_support(RuntimeKind::ClaudeCode, Some(&legacy), &[]),
            Some(true)
        );
        // Legacy ACP cache with no vision models stays None (deferred to live handshake).
        assert_eq!(
            resolve_image_input_support(RuntimeKind::Acp, Some(&legacy), &[]),
            None
        );
        // Legacy ACP cache with a vision-capable model resolves to Some(true).
        let vision_model = RoutingRuntimeModel {
            supports_fast_mode: false,
            id: "gemini-4-neon".into(),
            label: "Gemini".into(),
            family: String::new(),
            supports_vision: true,
            reasoning_effort_levels: vec![],
            default_reasoning_effort: None,
        };
        assert_eq!(
            resolve_image_input_support(RuntimeKind::Acp, Some(&legacy), &[vision_model]),
            Some(true)
        );
        // Explicit observed values always win.
        assert_eq!(
            resolve_image_input_support(RuntimeKind::Codex, Some(&parsed_false), &[]),
            Some(false)
        );
        assert_eq!(
            resolve_image_input_support(RuntimeKind::Acp, Some(&parsed_false), &[]),
            Some(false)
        );
        assert_eq!(
            resolve_image_input_support(RuntimeKind::Acp, Some(&parsed_true), &[]),
            Some(true)
        );
    }
}
