#![forbid(unsafe_code)]
mod bot_direct_step;
mod rpc_frame;
pub mod delivery_receipt;
pub mod browser;
pub mod design_selection;
pub mod directory;
pub mod group_chat;
pub mod handoff;
pub mod model_routing;
pub mod orchestration;
pub mod ordered_delta;
pub mod pages;
pub use peer_contract::driver_ir;
pub mod presence;
pub mod prompt_skill;
pub mod routine;
pub mod runtime_harness;
pub mod runtime_manifest;
pub mod subscription_catalog;
pub mod vault;
pub mod workspace;
pub use bot_direct_step::{BotDirectAction, BotDirectStatus, BotDirectStep};
mod conversation_shell;
mod local_read;
mod native_process;
pub use conversation_shell::{
    NativeShellCommandBinding, NativeShellSession, background_shell_handle,
    background_shell_process, shell_task_id_valid,
};
pub mod working_plan;
pub use working_plan::*;
mod work_shell;
pub use work_shell::{
    NativeWorkShellSession, WORK_SHELL_SEMANTIC_FLOOR, native_work_has_shell_facts,
    native_work_shell_sessions, validate_native_work_shell_change,
};
mod work_hook;
pub use native_process::{
    NativeOwnedProcess, NativeProcessKind, NativeProcessRecorder, NativeProcessState,
    NativeProcessStop, native_processes_in_work,
};
pub use work_hook::{
    NativeWorkHook, NativeWorkHooks, WORK_HOOK_SEMANTIC_FLOOR, WorkHookIntent, WorkProviderPhase,
    native_work_has_hook_facts,
};
mod model_catalog;
pub use local_read::{LocalReadPermissionScope, LocalReadScopeKind};
pub use model_catalog::ModelCatalogEntry;
mod model_auth;
pub use model_auth::{
    ModelAccountState, ModelAccountStatus, ModelAuthorizationPrompt, ModelMetadataState,
    model_config_binding, model_oauth_hint_fields, same_model_config,
};
mod mcp_inventory;
pub use mcp_inventory::{McpInventory, project_mcp_inventory};
mod compaction;
pub use compaction::{
    CANONICAL_HISTORY_PROJECTOR_VERSION, CompactionHistorySelection, build_compaction_marker,
    context_history_binding, normalize_compaction_history_selection,
};

mod coordination;
mod parent_coordination;
pub use parent_coordination::*;
pub mod model_pricing;
mod spend_budget;
mod usage;
pub use spend_budget::*;
pub use usage::{
    MAX_REQUEST_BREAKDOWN_BYTES, ProviderRequestUsage, RequestSpend, RuntimeTurnUsage,
    UsageAmounts, UsagePurpose,
};
mod native_episode;
mod native_usage;
pub use native_episode::normalize_native_episode_recorder;
pub use native_usage::{
    NativeUsageRecoveryProgress, NativeUsageSnapshot, RUNTIME_USAGE_FIELDS,
    native_usage_recovery_batch_limit, normalize_native_usage_snapshot,
    valid_runtime_usage_attribution,
};
mod evidence_refs;
mod goal_facts;
pub use coordination::CoordinationReducer;
pub use goal_facts::GoalFactProjector;
mod execution_identity;
pub use evidence_refs::{
    EvidenceRefError, collect_tool_evidence_refs, collect_tool_result_evidence_refs,
    javascript_trim, retired_tool_dispatch,
};
pub use execution_identity::{
    ExecutionResourceOwner, ExecutionResourceScope, SessionExecutionIdentity,
    WorktreeResourceAction, normalize_execution_resource_scope,
    normalize_session_execution_identity,
};

pub mod bot_bus;
mod bounded_json;
pub mod interactive_result;
mod json_identity;
mod permission_digest;
pub use json_identity::{JsonIdentityDomain, is_legacy_json_fingerprint};
mod store;
mod transcript;
pub use transcript::{
    CONTEXT_BOUNDARY_KIND, TranscriptCursor, TranscriptPage, TranscriptRange, TranscriptRow,
};

pub use bounded_json::{
    DecodedJson, JsonDecodeError, JsonLimits, JsonSelection, ProjectedJson, ProjectionError,
    ProjectionLimits, decode_json_bounded, decode_operation_bounded, decode_operation_json,
    decode_unique_json, project_json_reader, project_json_selected_reader,
};
pub use permission_digest::{
    DigestError, PermissionOperation, approval_args_digest,
    javascript_json_array_string_with_limit, javascript_json_digest, javascript_json_string,
    javascript_json_string_with_limit, javascript_object_keys, permission_operation_key,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{env, path::PathBuf};
pub use store::{
    BotAccessPolicy, LocalAccessLevel, PersistedHistory, TaskAccess, TaskPolicyRevision,
};

pub const CONTRACT_JSON: &str =
    include_str!("../../../packages/protocol/contracts/native-cli/v1.json");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum CliExit {
    Ok = 0,
    Runtime = 1,
    Usage = 2,
    Auth = 3,
    Cancelled = 4,
    MaxTurns = 5,
    WaitingUser = 6,
    GoalFailed = 7,
    BotReplyPending = 8,
}

pub fn contract_hash() -> String {
    format!("{:x}", Sha256::digest(CONTRACT_JSON.as_bytes()))
}

/// Resolve only; discovery never creates or migrates a user data root.
fn data_home_override(lookup: &mut impl FnMut(&str) -> Option<String>) -> Option<PathBuf> {
    for key in ["PEER_AGENT_HOME", "PEER_USER_DATA_PATH"] {
        if let Some(value) = lookup(key).filter(|value| !javascript_trim(value).is_empty()) {
            return Some(PathBuf::from(javascript_trim(&value)));
        }
    }
    None
}
pub fn data_home_with(mut lookup: impl FnMut(&str) -> Option<String>, home: PathBuf) -> PathBuf {
    data_home_override(&mut lookup).unwrap_or_else(|| home.join(".peer-agent"))
}

pub fn data_home() -> Option<PathBuf> {
    if let Some(path) = data_home_override(&mut |key| env::var(key).ok()) {
        return Some(path);
    }
    let home = env::var_os("HOME").or_else(|| env::var_os("USERPROFILE"))?;
    Some(PathBuf::from(home).join(".peer-agent"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn shared_contract_has_supported_version_and_legacy_exit_codes() {
        let contract: Value = serde_json::from_str(CONTRACT_JSON).unwrap();
        assert_eq!(contract["version"], 1);
        for (name, code) in [
            ("ok", CliExit::Ok),
            ("runtime", CliExit::Runtime),
            ("usage", CliExit::Usage),
            ("auth", CliExit::Auth),
            ("cancelled", CliExit::Cancelled),
            ("maxTurns", CliExit::MaxTurns),
            ("waitingUser", CliExit::WaitingUser),
            ("goalFailed", CliExit::GoalFailed),
            ("botReplyPending", CliExit::BotReplyPending),
        ] {
            assert_eq!(contract["exitCodes"][name], json!(code as u8));
        }
    }

    #[test]
    fn data_root_matches_typescript_vectors_without_mutation() {
        let contract: Value = serde_json::from_str(CONTRACT_JSON).unwrap();
        for case in contract["dataHomeCases"].as_array().unwrap() {
            let actual = data_home_with(
                |key| case["env"][key].as_str().map(str::to_owned),
                PathBuf::from(case["home"].as_str().unwrap()),
            );
            assert_eq!(actual.to_str().unwrap(), case["expected"].as_str().unwrap());
        }
    }
}

mod lease;
pub use lease::{HostLeaseRecord, HostSurface};

mod conversation_hook;
pub use conversation_hook::{
    conversation_hook_observation, conversation_hook_process, valid_conversation_hook_observation,
};
mod conversation_execution;
pub use conversation_execution::{
    ConversationDispatchPhase, ConversationExecution, ConversationExecutionIdentity,
    ConversationExecutionPhase, ConversationPendingTool, ConversationStopObservation,
    ConversationToolAdmission, normalize_conversation_execution,
};

pub mod memory;
pub mod project_matter;

pub mod reply_trace;

pub mod quiet_feed;
pub mod verification;
pub use quiet_feed::*;
pub mod projection;

pub mod subagent_roster;
