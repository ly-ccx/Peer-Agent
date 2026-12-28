#![forbid(unsafe_code)]

mod read_deadline;
pub use read_deadline::ReadDeadline;
mod approvals;
pub mod bot_bus_store;
mod coordination;
mod coordination_fence;
pub use coordination::{
    CoordinationError, CoordinationSnapshot, CoordinationStore, retain_independent_coordination,
};
mod durable_jsonl;
pub mod group_chat;
pub mod routine;
mod tool_artifacts;
pub use tool_artifacts::browser_image;
mod web_artifacts;
pub use tool_artifacts::{
    ToolArtifactError, ToolArtifactFormat, ToolArtifactRef, ToolArtifactStore, ToolArtifactWindow,
};
pub use web_artifacts::{WebArtifactError, WebArtifactPublication, WebArtifactStore};
mod evidence;
mod evidence_retirement;
pub use evidence_retirement::{EvidenceRetirement, retire_legacy_evidence};
mod files;
mod model_config;
mod platform;
pub use approvals::{
    APPROVAL_REVIEW_MAX_BYTES, ApprovalDecision, ApprovalState, ApprovalStore, HostApproval,
    PreparedWorkerMirror, ProjectTurnApproval, WorkerApproval,
};
pub use evidence::HostToolEvidence;
#[cfg(feature = "test-fixtures")]
mod legacy_evidence_fixture;
#[cfg(feature = "test-fixtures")]
pub use legacy_evidence_fixture::EvidenceIndexStore;
pub use model_config::{ModelConfigSnapshot, ModelConfigStore, ModelConfigTransaction};
#[cfg(windows)]
pub use platform::{
    WindowsProcessStart, windows_live_process_start, windows_process_creation_filetime,
    windows_system_directory,
};
pub use platform::{open_readonly_nofollow, path_dev_ino};
mod interactive_result;
mod resources;
mod working_plan;
pub use working_plan::WorkingPlanStore;
mod session_delete;
pub use session_delete::{delete_session, session_delete_exists};
mod shell_artifacts;
mod sqlite_file;
#[cfg(feature = "test-fixtures")]
pub use coordination_fence::protect_coordination_writer_fixture;
pub use coordination_fence::{FenceError, FenceOutcome, FenceStep, protect_coordination_writer};
pub use interactive_result::{
    InteractiveCleanupRequest, InteractiveReadError, read_interactive_cleanup_receipt,
    read_interactive_result,
};
pub use resources::{
    ExecutionResourceStore, HostClaimClosure, HostDispatchScopes, HostFileMaterialization,
    HostResourcePlan, OwnedResourceClaim, OwnerStatus, ReapReport, ReapedClaim, RecordedProcess,
    ResourceAcquire, ResourceBlocker, ResourceError, ResourceIdentity, ResourceReservation,
    StaleClaimQuery, StoppedWorktreeClaim, WorktreeOperationIntent, WorktreeReconciliation,
    checkout_write_scope, directory_resource, file_metadata_identity, file_resource,
    git_common_dir, provider_execution_scopes, provider_file_scopes, resource_conflicts,
};
pub use shell_artifacts::ShellArtifacts;
mod context_accounting;
mod mcp_inventory;
mod mcp_registry;
pub use mcp_inventory::{McpRegistrySnapshot, McpRegistryStore};
pub use mcp_registry::{
    normalize_auth_binding as normalize_mcp_auth_binding, slugify_mcp_id,
    to_renderer_view as mcp_server_to_renderer_view,
};
mod mcp_credentials;
pub use mcp_credentials::{
    McpCredentialBinding, McpCredentialStore, McpCredentialTransaction, McpCredentialWriteLock,
    normalize_credential_ref as normalize_mcp_credential_ref,
    redact_credential_metadata as redact_mcp_credential_metadata,
};
mod conversation_crud;
mod conversation_execution;
mod conversation_preview;
mod conversation_records;
mod conversation_tool_provenance;
pub use conversation_tool_provenance::{ExternalToolProvenanceRecord, ToolProvenance};
pub mod delegation_handoff;
pub use conversation_records::ConversationIndexSnapshot;
mod conversation_terminal;
mod conversation_write;
pub use context_accounting::context_model_key;
pub use conversation_crud::{
    ConversationHistoryIndex, ConversationListQuery, ConversationSearchQuery,
    IndexedConversationHistory,
};
pub use conversation_execution::{
    ConversationClaimFailure, ConversationExecutionToken, PeerEndpoint, ConversationHookRecord,
    ConversationMetadataPublication, ConversationRecovery, ConversationUsageReceipt,
    EmptyConversationClaim, NewConversationExecution, conversation_hook_observation,
    conversation_hook_process, is_project_direct_conversation,
};
mod goal;
mod goal_source;
pub use goal::{
    AutomaticInspect, EXPLORER_TIMEOUT_MS, EXPLORER_TOOL_LIMIT, ExplorerDispatch, ExplorerLease,
    ExplorerSettlement, GoalError, GoalExecutionFact, GoalMirrorCommit, GoalMirrorTransaction,
    GoalPublication, GoalSelection, GoalSnapshot, GoalStore, GoalTaskPublication, LocalGoalIntake,
    OrdinaryGoalDraft, OrdinaryGoalKind, OrdinaryRunner, PlanApprovalDecision, RunnerAdmission,
    RunnerPhase, RunnerStop, VerifierLease, VerifierReceipt, VerifierSettlement,
};
mod history;
mod interaction_model;
pub use interaction_model::{
    DirectoryInteractionFacts, InteractionChange, InteractionModelSubscription, InteractionQuery,
    InteractionReader, InteractionRecord, InteractionWindow, QuietWindow, interaction_model_epoch,
    public_content_fragment, subscribe_interaction_model_published, wait_for_interaction_model,
};
mod hook_config;
pub use hook_config::{HookConfig, HookDefinition, HookPhase};
mod presentation;
pub use presentation::{
    DisplayEvent, DisplayReadError, DisplaySnapshot, ResumableSessionRow, SessionMetadata,
};
mod segments;
mod store_index;
#[cfg(feature = "test-fixtures")]
pub use store_index::reset_for_test as reset_store_index_for_test;
mod usage_ledger;
pub use conversation_write::{
    ContextBoundaryCommit, ConversationModelSelection, MessageCommit, NewConversation,
    NewProjectConversation,
};
mod authority_events;
mod bound_directory;
mod lease;
pub use authority_events::{AuthEpoch, AuthorityEvents, subscribe_auth_epoch};
pub use bound_directory::BoundDirectory;
mod lock;
mod policy;
mod skill_catalog;
pub mod skill_manage;
pub use skill_catalog::{MountedSkill, SkillCatalog, SkillCatalogEntry, SkillScope};
mod skill_manifest;
pub use skill_manifest::SkillManifest;
mod transcript;
pub use transcript::{TranscriptError, TranscriptLimit, TranscriptLimits, TranscriptReader};
mod atomic_publish;
pub mod channel_budget;
mod matter_files;
pub use atomic_publish::{PublishedFile, publish_private_file};
pub use matter_files::{
    ArtifactSlice, MAX_MATTER_ARTIFACT_BYTES, MAX_OVERFLOW_ARTIFACT_BYTES, MatterFileError,
    MatterFiles, OverflowArtifactWriter, WrittenArtifact, WrittenOverflowArtifact,
};
pub mod matter;
pub mod usage_accounts;
pub mod usage_index;
pub mod usage_queries;

pub(crate) use files::identity;
pub use files::{SourceRevision, file_stat_token};
pub use goal_source::{GoalSourceSnapshot, GoalSourceStore};
pub use history::{
    BrowserHistoryPrefix, ConversationMetadataSnapshot, ConversationStore, HistorySnapshot,
};
pub use lease::{
    AcquireLease, HOST_LEASE_HEARTBEAT_MS, HOST_LEASE_STALE_MS, HostIdentity, HostLeaseRecord,
    HostLeaseStore, HostSurface, LeaseToken,
};
#[cfg(unix)]
pub use lock::pid_is_dead;
pub use lock::{DirectoryLock, settings_snapshot};
pub use policy::vault_rules;
pub use policy::{
    PolicyInitialization, PolicyStore, PolicyUpdateError, shrink_policy_reader_memory,
};

/// Releases idle SQLite page-cache memory for policy readers and any already-open
/// `matters.sqlite` actor/RO pool (never opens new DB handles).
pub fn shrink_idle_memory(data_home: &std::path::Path) {
    shrink_policy_reader_memory();
    matter::v10::actor::shrink_actor_if_open(data_home);
}
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

static STDERR_DIAGNOSTICS_SUPPRESSED: AtomicBool = AtomicBool::new(false);

/// Suppress background diagnostics while a full-screen terminal owns the PTY.
pub fn set_stderr_diagnostics_suppressed(suppressed: bool) {
    STDERR_DIAGNOSTICS_SUPPRESSED.store(suppressed, Ordering::SeqCst);
}

/// A diagnostic must never become a runtime failure when its reader goes away.
pub(crate) fn stderr_diagnostic(message: fmt::Arguments<'_>) {
    if !STDERR_DIAGNOSTICS_SUPPRESSED.load(Ordering::SeqCst) {
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr().lock(), "{message}");
    }
}

#[test]
fn store_stderr_lifecycle() {
    // Isolate the process-wide flag and capture actual stderr without racing other tests.
    const CHILD: &str = "PEER_STORE_STDERR_TEST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        stderr_diagnostic(format_args!("before"));
        set_stderr_diagnostics_suppressed(true);
        stderr_diagnostic(format_args!("hidden"));
        set_stderr_diagnostics_suppressed(false);
        stderr_diagnostic(format_args!("after"));
        return;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "store_stderr_lifecycle", "--nocapture"])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stderr, b"before\nafter\n");
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreError {
    ExecutionInvalid,
    ExecutionBusy,
    ExecutionChanged,
    ExecutionUnrecorded,
    McpCredentialInvalid,
    McpCredentialMigrationRequired,
    McpCredentialMissing,
    McpInventoryInvalid,
    ContextInvalid,
    ContextConflict,
    Conflict,
    ContextCommitUncertain,
    UsageInvalid,
    UsageLimit,
    UsageConflict,
    UsageCommitUncertain,
    InvalidInput,
    CommitUncertain,
    ApprovalConflict,
    ApprovalCorrupt,
    EvidenceInvalid,
    EvidenceUnsupported,
    NotFound,
    OutOfScope,
    VersionChanged,
    HistoryLimit,
    HistoryCorrupt,
    ReadModelRebuilding,
    HistoryMissing,
    StreamStateInvalid,
    StreamTargetMissing,
    ReadFailed,
    PolicyUnavailable,
    PolicyLimit,
    GoalLimit,
    GoalCorrupt,
    GoalChanged,
    LockBusy,
    LockOwnershipChanged,
    Cancelled,
    LeaseCorrupt,
    LeaseOwnershipLost,
    LeaseContended,
}

impl StoreError {
    pub(crate) fn log_storage_error(self, store: &str, phase: &str) -> Self {
        if matches!(self, Self::VersionChanged | Self::ReadFailed) {
            // The host transport preserves the stable code. Keep the local
            // diagnostic free of paths, identifiers, and record contents.
            crate::stderr_diagnostic(format_args!("{} store={store} phase={phase}", self.code()));
        }
        self
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::ExecutionInvalid => "conversation_execution_invalid",
            Self::ExecutionBusy => "conversation_execution_busy",
            Self::ExecutionChanged => "conversation_execution_changed",
            Self::ExecutionUnrecorded => "conversation_execution_unrecorded",
            Self::McpCredentialInvalid => "mcp_credential_invalid",
            Self::McpCredentialMigrationRequired => "mcp_credential_migration_required",
            Self::McpCredentialMissing => "mcp_credential_missing",
            Self::McpInventoryInvalid => "MCP_INVENTORY_INVALID",
            Self::ContextInvalid => "CONTEXT_SNAPSHOT_INVALID",
            Self::Conflict => "STORE_CONFLICT",
            Self::ContextConflict => "CONTEXT_SNAPSHOT_CHANGED",
            Self::ContextCommitUncertain => "CONTEXT_SNAPSHOT_COMMIT_UNCERTAIN",
            Self::UsageInvalid => "USAGE_LEDGER_INVALID",
            Self::UsageLimit => "USAGE_LEDGER_LIMIT",
            Self::UsageConflict => "USAGE_LEDGER_CONFLICT",
            Self::UsageCommitUncertain => "USAGE_LEDGER_COMMIT_UNCERTAIN",
            Self::InvalidInput => "INVALID_INPUT",
            Self::CommitUncertain => "STORE_COMMIT_UNCERTAIN",
            Self::ApprovalConflict => "APPROVAL_STATE_CHANGED",
            Self::ApprovalCorrupt => "APPROVAL_STORE_INVALID",
            Self::EvidenceInvalid => "EVIDENCE_RECORD_INVALID",
            Self::EvidenceUnsupported => "EVIDENCE_ADAPTER_UNSUPPORTED",
            Self::NotFound => "NOT_FOUND",
            Self::OutOfScope => "OUT_OF_SCOPE",
            Self::VersionChanged => "BACKGROUND_VERSION_CHANGED",
            Self::HistoryLimit => "BACKGROUND_HISTORY_LIMIT",
            Self::HistoryCorrupt => "BACKGROUND_HISTORY_CORRUPT",
            Self::ReadModelRebuilding => "INTERACTION_MODEL_REBUILDING",
            Self::HistoryMissing => "BACKGROUND_HISTORY_MISSING",
            Self::StreamStateInvalid => "BACKGROUND_STREAM_STATE_INVALID",
            Self::StreamTargetMissing => "BACKGROUND_STREAM_TARGET_MISSING",
            Self::ReadFailed => "BACKGROUND_READ_FAILED",
            Self::PolicyUnavailable => "POLICY_UNAVAILABLE",
            Self::PolicyLimit => "POLICY_RESOURCE_LIMIT",
            Self::GoalLimit => "GOAL_SOURCE_LIMIT",
            Self::GoalCorrupt => "GOAL_SOURCE_INVALID",
            Self::GoalChanged => "GOAL_SOURCE_CHANGED",
            Self::LockBusy => "STORE_LOCK_BUSY",
            Self::LockOwnershipChanged => "STORE_LOCK_OWNERSHIP_CHANGED",
            Self::Cancelled => "CANCELLED",
            Self::LeaseCorrupt => "CORRUPT_LEASE",
            Self::LeaseOwnershipLost => "HOST_LEASE_LOST",
            Self::LeaseContended => "HOST_LEASE_CONTENDED",
        }
    }
}
impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}
impl std::error::Error for StoreError {}

fn valid_id(id: &str, workspace: bool) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id.as_bytes()[0].is_ascii_alphanumeric()
        && id.bytes().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, b'_' | b'-')
                || workspace && matches!(c, b'.' | b':')
        })
}

pub mod memory_governance;
pub mod memory_markdown;
pub mod memory_migration_io;
pub mod memory_retrieval;
pub mod pages;
pub mod presence;
pub mod vault;
