#![forbid(unsafe_code)]
pub mod background_deadline;
pub mod capability;
mod cognition;
pub mod computer_use_provider;
pub mod conversation_host;
mod effect_admission;
pub mod input_diagnostic;
mod mcp;
mod mcp_auth;
pub mod mcp_manage;
pub mod mcp_oauth;
pub mod progress;
mod read_scope;
mod tool_result_content;
mod turn_loop;

pub mod access_policy;
pub mod approval_kernel;
pub mod canonical_history;
pub mod context_accounting;
pub mod context_handoff;
pub mod control_mcp;
pub mod coordination;
pub mod credentials;
pub mod diagnostics;
mod execution_budget;
pub mod gateway_bridge;
pub mod git_probe;
pub mod git_read;
pub mod goal_facts;
pub mod harness;
pub mod hook_policy;
mod hook_process;
pub mod http_fetch;
pub mod live_execution;
pub mod manifest;
pub mod model;
pub mod model_auth;
pub mod model_catalog;
pub mod model_config;
mod model_oauth;
pub use model_oauth::catalog as subscription_catalog;
pub mod native_exec;
mod network;
mod oauth_callback;
pub mod one_time_approval;
pub mod principal;
pub mod providers;
mod quota_projection;
pub mod recorder;
pub mod sandbox_runtime;
pub mod session_control;
pub mod session_host;
pub mod skills_marketplace;
pub mod subscription_quota;
pub mod system_context;
pub mod tool_markup;
pub mod usage_accounting;
pub mod usage_snapshot;
pub use cognition::{
    build_compaction_summary_input, build_structural_compaction_summary, compaction_summary_prompts,
};
pub use tokio_util::sync::CancellationToken;

pub mod parent_coordination;

#[cfg(test)]
#[path = "../../peer-store/tests/support/pending.rs"]
mod pending;
