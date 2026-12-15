//! Shared native capability vocabulary. No Goal, conversation or UI owns
//! permission classification; these types never constitute a grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapabilityError(pub &'static str);
impl CapabilityError {
    /// Fixed host text. Compatibility codes remain the Display representation.
    pub fn failure_message(self) -> Option<&'static str> {
        Self::failure_message_for(self.0)
    }

    pub fn failure_message_for(code: &str) -> Option<&'static str> {
        Some(match code {
            "read_only_shell_denied" => {
                "Read-only workers may run only local diagnostic commands. Dispatch a writable worktree task for changes."
            }
            "permission_denied" => "The local permission policy or user denied the tool call.",
            "hook_denied" => "A local tool hook denied the call.",
            "tool_not_projected" => {
                "The requested tool is unavailable in this session's runtime projection."
            }
            "privileged_command" => {
                "The shell policy blocked a command requiring elevated privileges."
            }
            "destructive_command" => {
                "The shell policy blocked a command classified as destructive."
            }
            "invalid_cwd" => "The shell host could not use the working directory.",
            "git_path_not_found" => "The Git query path does not exist or cannot be read.",
            "file_unavailable" => "The requested file path does not exist or cannot be read.",
            "read_scope_invalid" => "The requested read path is not a valid file or directory.",
            "automation_high_risk_blocked" => {
                "The automation policy blocked the high-risk shell call."
            }
            "permission_policy_changed" => {
                "The local permission policy changed before execution could continue."
            }
            "execution_outcome_unknown" => "The host could not confirm the tool's outcome.",
            "execution_revision_stale" => {
                "The task changed before the host could continue executing it."
            }
            "agent_loop_exhausted" => "The turn reached its tool-turn limit.",
            _ => return None,
        })
    }
}
impl std::fmt::Display for CapabilityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for CapabilityError {}
impl From<peer_store::StoreError> for CapabilityError {
    fn from(e: peer_store::StoreError) -> Self {
        Self(e.code())
    }
}
impl From<peer_store::GoalError> for CapabilityError {
    fn from(e: peer_store::GoalError) -> Self {
        Self(e.code())
    }
}
impl From<peer_store::CoordinationError> for CapabilityError {
    fn from(e: peer_store::CoordinationError) -> Self {
        Self(e.code())
    }
}
impl From<peer_store::ResourceError> for CapabilityError {
    fn from(e: peer_store::ResourceError) -> Self {
        Self(e.code())
    }
}
/// Trusted Provider manifest classification, never deserialized from call args.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ProviderPermission {
    Read,
    ConversationGoal,
    ProjectControl,
    ProjectWrite,
    WorkingPlan,
    UserInput,
    FileWrite,
    Shell,
    ShellStop,
    Mcp,
    External,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ShellRisk {
    Inert,
    LocalRead,
    LocalWrite,
    ExternalRead,
    ExternalWrite,
    Privileged,
    Destructive,
}
impl ShellRisk {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Inert => "L0_inert",
            Self::LocalRead => "L1_local_read",
            Self::LocalWrite => "L2_local_write",
            Self::ExternalRead => "L2_external_read",
            Self::ExternalWrite => "L3_external_write",
            Self::Privileged => "L4_privileged",
            Self::Destructive => "L5_destructive",
        }
    }

    pub fn from_level_str(level: &str) -> Option<Self> {
        match level {
            "L0_inert" => Some(Self::Inert),
            "L1_local_read" => Some(Self::LocalRead),
            "L2_local_write" => Some(Self::LocalWrite),
            "L2_external_read" => Some(Self::ExternalRead),
            "L3_external_write" => Some(Self::ExternalWrite),
            "L4_privileged" => Some(Self::Privileged),
            "L5_destructive" => Some(Self::Destructive),
            _ => None,
        }
    }
}

/// Classification only; a Host still owns current execution/permission checks.
pub(crate) fn read_capability(capability: &str) -> bool {
    matches!(
        capability,
        "local.file.read"
            | "local.tool-result.read"
            | "local.file.list"
            | "local.file.search"
            | "local.search.aggregate"
            | "local.image.read"
            | "local.git.query"
    )
}

pub fn now() -> String {
    time::OffsetDateTime::now_utc()
        .format(
            &time::format_description::parse_borrowed::<2>(
                "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z",
            )
            .expect("timestamp format"),
        )
        .expect("UTC timestamp")
}

pub(crate) fn milliseconds(now: &str) -> Result<i64, CapabilityError> {
    let at = time::OffsetDateTime::parse(now, &time::format_description::well_known::Rfc3339)
        .map_err(|_| CapabilityError("invalid_host_time"))?;
    i64::try_from(at.unix_timestamp_nanos() / 1_000_000)
        .map_err(|_| CapabilityError("invalid_host_time"))
}
