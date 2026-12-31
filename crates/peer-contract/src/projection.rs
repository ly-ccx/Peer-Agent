//! Offline wire contracts. No RPC registration.
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;
fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}
pub fn is_opaque_reference(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    (1..=96).contains(&s.len())
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        && !["sk-", "ghp_", "github_pat_", "bearer", "xoxb-", "akia"]
            .iter()
            .any(|v| lower.contains(v))
}
fn identifier<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let s = String::deserialize(d)?;
    is_opaque_reference(&s)
        .then_some(s)
        .ok_or_else(|| serde::de::Error::custom("invalid reference"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryContract {
    ResearchReport,
    ConditionalFix,
    CodePatch,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    General,
    #[serde(alias = "review")]
    Research,
    Code,
    Ops,
}
impl TaskKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Research => "research",
            Self::Code => "code",
            Self::Ops => "ops",
        }
    }
    pub fn parse_compat(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "general" => Some(Self::General),
            "research" | "review" => Some(Self::Research),
            "code" => Some(Self::Code),
            "ops" => Some(Self::Ops),
            _ => None,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessMode {
    ReadOnly,
    WorkspaceWrite,
}
impl AccessMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::WorkspaceWrite => "workspace_write",
        }
    }
    pub fn v10_execution_mode(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::WorkspaceWrite => "write",
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceBinding {
    #[serde(alias = "shared_workspace", alias = "none")]
    InPlace,
    #[serde(alias = "worktree")]
    GitWorktree,
}
impl WorkspaceBinding {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InPlace => "in_place",
            Self::GitWorktree => "git_worktree",
        }
    }
    pub fn v10_isolation(self) -> &'static str {
        match self {
            Self::InPlace => "none",
            Self::GitWorktree => "worktree",
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttentionFlag {
    ZeroToolExecution,
    PartialExecutionWithDenials,
    UncommittedWorktreeChanges,
    ReportTruncated,
}
impl AttentionFlag {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ZeroToolExecution => "zero_tool_execution",
            Self::PartialExecutionWithDenials => "partial_execution_with_denials",
            Self::UncommittedWorktreeChanges => "uncommitted_worktree_changes",
            Self::ReportTruncated => "report_truncated",
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceCommandOutcome {
    Ok,
    Failed,
    Denied,
    Unknown,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceCommandSample {
    pub tool: String,
    pub summary: String,
    pub exit_code: Option<i32>,
    pub outcome: EvidenceCommandOutcome,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverflowArtifactRef {
    pub path: String,
    pub sha256: String,
    pub total_bytes: u64,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionEvidenceFact {
    #[serde(default)]
    pub evidence_captured: bool,
    #[serde(default)]
    pub tool_call_count: u64,
    #[serde(default)]
    pub failed_tool_count: u64,
    #[serde(default)]
    pub denied_tool_count: u64,
    #[serde(default)]
    pub touched_path_count: u64,
    #[serde(default)]
    pub command_samples: Vec<EvidenceCommandSample>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overflow_artifact_ref: Option<OverflowArtifactRef>,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeDiffStat {
    pub files: u64,
    pub insertions: u64,
    pub deletions: u64,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeFacts {
    pub base_commit: String,
    pub head_commit: String,
    pub ahead_commits: u64,
    pub dirty_count: u64,
    pub untracked_count: u64,
    pub unfinished_git_op: Option<String>,
    #[serde(default)]
    pub changed_files: Vec<String>,
    #[serde(default)]
    pub diff_stat: WorktreeDiffStat,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureStage {
    Profile,
    Frozen,
    Admission,
    Selection,
    Config,
    Oauth,
    HelperLookup,
    HelperSpawn,
    HelperGet,
    ModelLoad,
    CodexTurn,
    AcpTurn,
    ClaudeTurn,
    LeaseRecovery,
    Verification,
    Timeline,
}
impl FailureStage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Profile => "profile",
            Self::Frozen => "frozen",
            Self::Admission => "admission",
            Self::Selection => "selection",
            Self::Config => "config",
            Self::Oauth => "oauth",
            Self::HelperLookup => "helper_lookup",
            Self::HelperSpawn => "helper_spawn",
            Self::HelperGet => "helper_get",
            Self::ModelLoad => "model_load",
            Self::CodexTurn => "codex_turn",
            Self::AcpTurn => "acp_turn",
            Self::ClaudeTurn => "claude_turn",
            Self::LeaseRecovery => "lease_recovery",
            Self::Verification => "verification",
            Self::Timeline => "timeline",
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CauseCode {
    ProfileMissing,
    BindingInvalid,
    AdmissionDenied,
    OauthFailed,
    ModelLoadFailed,
    VerifierUnavailable,
    TimelineFailed,
    HelperInvalidReply,
    HelperExitFailed,
    ConfigReadFailed,
    ModelMismatch,
    HelperNotFound,
    HelperDenied,
    HelperTimeout,
    CredentialMissing,
    PreparationTimeout,
    StreamDisconnected,
    ProcessExited,
    ProtocolTimeout,
    FrameLimit,
    InvalidFrame,
    EngineError,
    RuntimeControlHttpUnavailable,
    RuntimeControlDiscoveryTimeout,
    RuntimeControlUnavailable,
    ApprovalUnreconciled,
    StopUnconfirmed,
    LeaseExpired,
    ExecutionInterrupted,
    Unknown,
}
impl CauseCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ProfileMissing => "PROFILE_MISSING",
            Self::BindingInvalid => "BINDING_INVALID",
            Self::AdmissionDenied => "ADMISSION_DENIED",
            Self::OauthFailed => "OAUTH_FAILED",
            Self::ModelLoadFailed => "MODEL_LOAD_FAILED",
            Self::VerifierUnavailable => "VERIFIER_UNAVAILABLE",
            Self::TimelineFailed => "TIMELINE_FAILED",
            Self::HelperInvalidReply => "HELPER_INVALID_REPLY",
            Self::HelperExitFailed => "HELPER_EXIT_FAILED",
            Self::ConfigReadFailed => "CONFIG_READ_FAILED",
            Self::ModelMismatch => "MODEL_MISMATCH",
            Self::HelperNotFound => "HELPER_NOT_FOUND",
            Self::HelperDenied => "HELPER_DENIED",
            Self::HelperTimeout => "HELPER_TIMEOUT",
            Self::CredentialMissing => "CREDENTIAL_MISSING",
            Self::PreparationTimeout => "PREPARATION_TIMEOUT",
            Self::StreamDisconnected => "STREAM_DISCONNECTED",
            Self::ProcessExited => "PROCESS_EXITED",
            Self::ProtocolTimeout => "PROTOCOL_TIMEOUT",
            Self::FrameLimit => "FRAME_LIMIT",
            Self::InvalidFrame => "INVALID_FRAME",
            Self::EngineError => "ENGINE_ERROR",
            Self::RuntimeControlHttpUnavailable => "RUNTIME_CONTROL_HTTP_UNAVAILABLE",
            Self::RuntimeControlDiscoveryTimeout => "RUNTIME_CONTROL_DISCOVERY_TIMEOUT",
            Self::RuntimeControlUnavailable => "RUNTIME_CONTROL_UNAVAILABLE",
            Self::ApprovalUnreconciled => "APPROVAL_UNRECONCILED",
            Self::StopUnconfirmed => "STOP_UNCONFIRMED",
            Self::LeaseExpired => "LEASE_EXPIRED",
            Self::ExecutionInterrupted => "EXECUTION_INTERRUPTED",
            Self::Unknown => "UNKNOWN",
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HelperLookupSource {
    BundleSibling,
    VerifiedOverride,
    NativeSibling,
    None,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HelperExitKind {
    Missing,
    Denied,
    Timeout,
    Signal,
    Nonzero,
    InvalidReply,
    Empty,
    Cancelled,
    Ok,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectionOutcome {
    Completed,
    Failed,
    Cancelled,
    Interrupted,
    Unknown,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectionStatus {
    Pending,
    Blocked,
    Passed,
    Rejected,
    InfraUnavailable,
    Skipped,
    Unknown,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectionValidity {
    Valid,
    Incomplete,
    ErrorStubRejected,
    Missing,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateState {
    Pending,
    Blocked,
    Passed,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewState {
    Passed,
    Rejected,
    InfraUnavailable,
    Skipped,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinalizationState {
    Pending,
    Running,
    Completed,
    NoReply,
    Failed,
    Unknown,
    Superseded,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimelineState {
    None,
    Pending,
    Acked,
    DeadLetter,
    Unknown,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptState {
    Queued,
    Preparing,
    Running,
    Answered,
    Failed,
    Cancelled,
    EffectUnknown,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum FailureSubjectV1 {
    Attempt {
        #[serde(deserialize_with = "identifier")]
        attempt_id: String,
    },
    ResultMail {
        #[serde(deserialize_with = "identifier")]
        result_id: String,
        mail_seq: u64,
    },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum ActionSubject {
    Matter {
        matter_id: String,
    },
    Gate {
        gate_id: String,
    },
    Attempt {
        attempt_id: String,
    },
    Result {
        result_id: String,
    },
    #[serde(skip_serializing, deserialize_with = "crate::lenient::ignore")]
    Invalid,
}
// Standalone ActionSubject also decodes legacy values. Live actions must
// retain exactly one map entry, even before a JSON Value folds duplicate keys.
fn live_subject<'de, D: Deserializer<'de>>(d: D) -> Result<ActionSubject, D::Error> {
    #[derive(Deserialize)]
    enum Target {
        #[serde(rename = "gateId")]
        Gate(String),
        #[serde(rename = "attemptId")]
        Attempt(String),
        #[serde(rename = "resultId")]
        Result(String),
        #[serde(rename = "matterId")]
        Matter(String),
    }
    Ok(match Target::deserialize(d)? {
        Target::Gate(gate_id) => ActionSubject::Gate { gate_id },
        Target::Attempt(attempt_id) => ActionSubject::Attempt { attempt_id },
        Target::Result(result_id) => ActionSubject::Result { result_id },
        Target::Matter(matter_id) => ActionSubject::Matter { matter_id },
    })
}

impl ActionSubject {
    pub fn has_target(&self) -> bool {
        match self {
            Self::Gate { gate_id: id }
            | Self::Attempt { attempt_id: id }
            | Self::Result { result_id: id }
            | Self::Matter { matter_id: id } => !id.trim().is_empty(),
            Self::Invalid => false,
        }
    }
}
#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct VersionOne;
impl TryFrom<u8> for VersionOne {
    type Error = &'static str;
    fn try_from(n: u8) -> Result<Self, Self::Error> {
        (n == 1).then_some(Self).ok_or("unsupported projection")
    }
}
impl From<VersionOne> for u8 {
    fn from(_: VersionOne) -> u8 {
        1
    }
}

/// Additional presentation evidence for a failed foreground attempt.
/// This cannot change its outcome, execution certainty or retry eligibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoffIssue {
    HistoryUnavailable,
    SourceUnavailable,
    SourceIsolation,
    SummaryFailed,
    SummaryUnconfirmed,
    SummaryTooLarge,
    TransportLimit,
    TargetUnconfirmed,
}

impl HandoffIssue {
    pub fn code(self) -> &'static str {
        match self {
            Self::HistoryUnavailable => "handoff_history_unavailable",
            Self::SourceIsolation => "handoff_source_isolation",
            Self::SourceUnavailable => "handoff_source_unavailable",
            Self::SummaryFailed => "handoff_summary_failed",
            Self::SummaryUnconfirmed => "handoff_summary_unconfirmed",
            Self::SummaryTooLarge => "handoff_summary_too_large",
            Self::TransportLimit => "handoff_transport_limit",
            Self::TargetUnconfirmed => "handoff_target_unconfirmed",
        }
    }
}

/// Closed, non-sensitive values from one executed ACP permission exchange.
/// These are observations only. They never authorize a tool or a retry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandBlockReason {
    AttachmentMutation,
    ReadRootChanged,
    ReadRootMutation,
    ProtectedOperand,
    TargetNotAllowed,
    UnverifiedOperation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandRejection {
    RejectOnce,
    RejectAlways,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandBlockDetail {
    pub reason: CommandBlockReason,
    pub response: CommandRejection,
}

/// Presentation of observed tool outcomes only. Counts carry no authority to
/// retry, to infer effects, or to treat an unanswered input as answered.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolStepCounts {
    pub succeeded: u32,
    pub denied: u32,
    pub failed: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FailureFields {
    pub subject: FailureSubjectV1,
    pub failure_stage: FailureStage,
    pub cause_code: CauseCode,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub provider_ref: Option<String>,
    pub helper_lookup_source: HelperLookupSource,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub helper_exists: Option<bool>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub helper_exit_kind: Option<HelperExitKind>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub duration_ms: Option<u64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub last_observation_age_ms: Option<u64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub stop_confirmed: Option<bool>,
    pub retryable: bool,
    pub diagnostic_id: String,
    pub user_safe_message: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "FailureFields")]
pub struct FailureV1(FailureFields);
impl FailureV1 {
    pub fn with_observation(mut self, age: Option<u64>, stopped: Option<bool>) -> Self {
        self.0.last_observation_age_ms = age;
        self.0.stop_confirmed = stopped;
        self
    }
    pub fn for_unknown(mut self, attempt: &str) -> Option<Self> {
        if !matches!(&self.0.subject, FailureSubjectV1::Attempt { attempt_id } if attempt_id == attempt)
        {
            return None;
        }
        self.0.retryable = false;
        Some(self)
    }
    pub fn duration_ms(&self) -> Option<u64> {
        self.0.duration_ms
    }
    pub fn fields(&self) -> &FailureFields {
        &self.0
    }
}
impl TryFrom<FailureFields> for FailureV1 {
    type Error = &'static str;
    fn try_from(mut f: FailureFields) -> Result<Self, Self::Error> {
        if !is_opaque_reference(&f.diagnostic_id)
            || f.provider_ref
                .as_deref()
                .is_some_and(|v| !is_opaque_reference(v))
            || ![true, false].iter().any(|zh| {
                user_safe_message(f.failure_stage, f.cause_code, *zh) == f.user_safe_message
            })
        {
            return Err("invalid diagnostic");
        }
        f.duration_ms = f.duration_ms.filter(|ms| *ms > 0);
        Ok(Self(f))
    }
}
pub fn user_safe_message(_stage: FailureStage, cause: CauseCode, zh: bool) -> &'static str {
    let messages = match cause {
        CauseCode::ProfileMissing => ("缺少助手配置", "Profile missing."),
        CauseCode::BindingInvalid => ("绑定无效", "Binding invalid."),
        CauseCode::AdmissionDenied => ("运行权限不足", "Admission denied."),
        CauseCode::OauthFailed => ("授权失败", "Oauth failed."),
        CauseCode::ModelLoadFailed => ("模型加载失败", "Model load failed."),
        CauseCode::VerifierUnavailable => ("核验服务暂不可用", "Verifier unavailable."),
        CauseCode::TimelineFailed => ("消息入轴失败", "Timeline failed."),
        CauseCode::HelperInvalidReply => ("凭据助手响应无效", "Helper invalid reply."),
        CauseCode::HelperExitFailed => ("凭据助手执行失败", "Helper exit failed."),
        CauseCode::ConfigReadFailed => ("未能读取模型配置", "Config read failed."),
        CauseCode::ModelMismatch => ("模型与绑定不匹配", "Model mismatch."),
        CauseCode::HelperNotFound => ("找不到凭据助手", "Helper not found."),
        CauseCode::HelperDenied => ("凭据助手拒绝访问", "Helper denied."),
        CauseCode::HelperTimeout => ("凭据助手超时", "Helper timeout."),
        CauseCode::CredentialMissing => ("缺少凭据", "Credential missing."),
        CauseCode::PreparationTimeout => ("准备超时", "Preparation timeout."),
        CauseCode::StreamDisconnected => ("连接意外断开", "Connection lost"),
        CauseCode::ProcessExited => ("执行进程意外退出", "Process exited unexpectedly"),
        CauseCode::ProtocolTimeout => ("等待响应超时", "Response timed out"),
        CauseCode::FrameLimit => ("响应过大", "Response too large"),
        CauseCode::InvalidFrame => ("响应格式异常", "Invalid response"),
        CauseCode::RuntimeControlHttpUnavailable => (
            "引擎不支持本轮工具连接，消息尚未发送。请检查引擎设置。",
            "The engine does not support this tool connection. Check its settings. Your message was not sent.",
        ),
        CauseCode::RuntimeControlDiscoveryTimeout => (
            "等待引擎确认工具超时，消息尚未发送。请检查引擎连接。",
            "The engine did not confirm its tools in time. Check the connection. Your message was not sent.",
        ),
        CauseCode::RuntimeControlUnavailable => (
            "本轮授权工具不可用，消息尚未发送。请检查权限和引擎设置。",
            "No authorized tools are available for this turn. Check permissions and engine settings. Your message was not sent.",
        ),
        CauseCode::EngineError => ("引擎报告错误", "Engine reported an error"),
        CauseCode::ApprovalUnreconciled => ("操作结果未确认", "Operation result unconfirmed"),
        CauseCode::StopUnconfirmed => ("未能确认停止", "Stop unconfirmed"),
        CauseCode::LeaseExpired => (
            "后台执行租约已过期，未能确认最终结果",
            "Execution lease expired, outcome unconfirmed",
        ),
        CauseCode::ExecutionInterrupted => ("执行中断", "Execution interrupted"),
        CauseCode::Unknown => ("操作未完成", "Unknown."),
    };
    if zh { messages.0 } else { messages.1 }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LocalizedText {
    pub zh: String,
    pub en: String,
}
pub type ProjectionDisplay = LocalizedText;

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatterPresentationPhase {
    #[default]
    Queued,
    Running,
    NeedsUser,
    Settling,
    Done,
    Failed,
    Cancelled,
    EffectUnknown,
}
/// ADR 141 / 164: a settled execution can still require attention. Derived
/// from the current presentation on every read, never stored as a second status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MatterWorkGroup {
    NeedsYou,
    Active,
    Queued,
    Closed,
}

impl MatterWorkGroup {
    pub const OPEN: [Self; 3] = [Self::NeedsYou, Self::Active, Self::Queued];
    pub const ALL: [Self; 4] = [Self::NeedsYou, Self::Active, Self::Queued, Self::Closed];
}

impl MatterPresentationPhase {
    pub const fn work_group(self) -> MatterWorkGroup {
        match self {
            Self::NeedsUser | Self::EffectUnknown | Self::Failed => MatterWorkGroup::NeedsYou,
            Self::Running | Self::Settling => MatterWorkGroup::Active,
            Self::Queued => MatterWorkGroup::Queued,
            Self::Done | Self::Cancelled => MatterWorkGroup::Closed,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::NeedsUser => "needs_user",
            Self::Settling => "settling",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::EffectUnknown => "effect_unknown",
        }
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatterPresentationTone {
    #[default]
    Neutral,
    Active,
    Good,
    Warn,
    Danger,
}
impl MatterPresentationTone {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Neutral => "neutral",
            Self::Active => "active",
            Self::Good => "good",
            Self::Warn => "warn",
            Self::Danger => "danger",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresentationActionKind {
    MergeWorktree,
    InspectDirtyWorktree,
    AskWorkerCommit,
    DiscardWorktree,
    RetryFinalization,
    ReconcileUnknown,
    AnswerGate,
    RerunMatter,
    CloseMatter,
    OpenDetail,
    OpenPermissions,
}
impl PresentationActionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MergeWorktree => "merge_worktree",
            Self::InspectDirtyWorktree => "inspect_dirty_worktree",
            Self::AskWorkerCommit => "ask_worker_commit",
            Self::DiscardWorktree => "discard_worktree",
            Self::RetryFinalization => "retry_finalization",
            Self::ReconcileUnknown => "reconcile_unknown",
            Self::AnswerGate => "answer_gate",
            Self::RerunMatter => "rerun_matter",
            Self::CloseMatter => "close_matter",
            Self::OpenDetail => "open_detail",
            Self::OpenPermissions => "open_permissions",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AvailableAction {
    pub action_id: String,
    pub kind: PresentationActionKind,
    pub label: LocalizedText,
    pub enabled: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub blocked_reason: Option<LocalizedText>,
    pub priority: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MatterPresentationV1 {
    pub phase: MatterPresentationPhase,
    pub tone: MatterPresentationTone,
    pub badge_label: LocalizedText,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub detail_line: Option<LocalizedText>,
    pub attention_flags: Vec<AttentionFlag>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub duration_ms: Option<u64>,
    pub actions: Vec<AvailableAction>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectionVerification {
    pub status: ProjectionStatus,
    pub delivery_validity: ProjectionValidity,
    pub l1: GateState,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub l2: Option<ReviewState>,
    pub reason_codes: Vec<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectionFinalization {
    pub status: FinalizationState,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub reply_ref: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub summary: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub failure: Option<FailureV1>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectionTimeline {
    pub status: TimelineState,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub message_id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub read_at: Option<u64>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MatterProjectionV2 {
    pub matter_id: String,
    pub number: u64,
    pub brief_revision: u64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub run_id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub epoch: Option<u64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub result_id: Option<String>,
    pub version: u64,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub execution_outcome: Option<ProjectionOutcome>,
    pub verification: ProjectionVerification,
    pub finalization: ProjectionFinalization,
    pub timeline: ProjectionTimeline,
    pub resource_availability: String,
    pub action_ids: Vec<String>,
    pub semantic_code: String,
    pub display: ProjectionDisplay,
    pub presentation: MatterPresentationV1,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TurnAttemptProjection {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub created_at_ms: Option<u64>,
    pub input_id: String,
    pub attempt_id: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub parent_attempt_id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub superseded_by_attempt_id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub replacement_state: Option<String>,
    pub state: AttemptState,
    pub version: u64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub failure: Option<FailureV1>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub duration_ms: Option<u64>,
    pub retryable: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub message_id: Option<String>,
    pub action_ids: Vec<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuietRailProjection {
    pub event_id: String,
    pub source: String,
    pub sort_key: u64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub result_id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub attempt_id: Option<String>,
    pub semantic_code: String,
    pub display: ProjectionDisplay,
    pub actor_label: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub folded_into_message_id: Option<String>,
    pub deep_link: String,
    pub pinned: bool,
}
/// Versioned desktop actions on the original input. Older clients only
/// recognize the direct action and cannot submit a confirmation implicitly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordedRetryKind {
    Direct,
    ConfirmEffects,
}

impl RecordedRetryKind {
    pub const fn action(self) -> &'static str {
        match self {
            Self::Direct => "retry_attempt",
            Self::ConfirmEffects => "confirm_retry_attempt",
        }
    }

    pub fn from_action(kind: &str) -> Option<Self> {
        [Self::Direct, Self::ConfirmEffects]
            .into_iter()
            .find(|choice| choice.action() == kind)
    }

    pub fn confirmation(self) -> Option<bool> {
        (self == Self::ConfirmEffects).then_some(true)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NeedsYouActionProjection {
    pub action_id: String,
    #[serde(deserialize_with = "live_subject")]
    pub subject: ActionSubject,
    pub version: u64,
    pub kind: String,
    pub display: ProjectionDisplay,
    pub target: String,
    pub enabled: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub blocked_reason: Option<String>,
    pub priority: u64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadProjectionV1Request {
    pub workspace_id: String,
    pub bot_id: String,
    pub logical_conversation_id: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub after_seq: Option<u64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub cursor: Option<String>,
    pub limit: u64,
    pub locale: String,
}
#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadProjectionV1Response {
    pub schema_version: VersionOne,
    pub generation: u64,
    pub snapshot_seq: u64,
    pub logical_conversation_id: String,
    pub segment_no: u64,
    pub source_watermarks: BTreeMap<String, u64>,
    pub items: Vec<MatterProjectionV2>,
    pub attempts: Vec<TurnAttemptProjection>,
    pub rail: Vec<QuietRailProjection>,
    pub actions: Vec<NeedsYouActionProjection>,
    pub tombstones: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub next_cursor: Option<String>,
    pub reset_required: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub archived_total: Option<u64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub has_more_archived: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub next_archived_cursor: Option<String>,
}

impl NeedsYouActionProjection {
    /// Presentation eligibility only. Core still authorizes the operation.
    pub fn offered(&self) -> bool {
        self.enabled
            && self.version > 0
            && !self.action_id.trim().is_empty()
            && self.subject.has_target()
    }
}

impl ReadProjectionV1Response {
    /// A readable page is never sufficient authority to reconstruct its controls.
    pub fn discard_actions(&mut self) {
        self.actions.clear();
        for item in &mut self.items {
            item.action_ids.clear();
            item.presentation.actions.clear();
        }
        for attempt in &mut self.attempts {
            attempt.action_ids.clear();
        }
    }
}

#[test]
fn polymorphic_shapes() {
    for raw in crate::lenient::SHAPES {
        assert!(
            serde_json::from_str::<ActionSubject>(raw).is_ok(),
            "ActionSubject {raw}"
        );
    }
}
