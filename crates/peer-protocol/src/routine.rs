use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum RoutineTrigger {
    Manual,
    Cron {
        expression: String,
        timezone: String,
    },
    IntervalSecs {
        seconds: u64,
        anchor_at: Option<String>,
    },
    Event,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutineTargetKind {
    Bot,
    GroupChat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutineOutputMode {
    ChatOnly,
    UpdatePage,
    SilentOnNoReply,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutineMisfirePolicy {
    SkipToNext,
    RunOnceCoalesced,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutineRunStatus {
    Queued,
    Preparing,
    Running,
    WaitingPermission,
    WaitingUser,
    Succeeded,
    Failed,
    Skipped,
    Cancelled,
    TimedOut,
    Blocked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineDefinition {
    pub name: String,
    pub prompt: String,
    pub trigger: RoutineTrigger,
    pub target_kind: RoutineTargetKind,
    pub target_id: String,
    pub output_mode: RoutineOutputMode,
    pub target_page_id: Option<String>,
    pub enabled: bool,
    pub misfire_policy: RoutineMisfirePolicy,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Routine {
    pub id: String,
    #[serde(flatten)]
    pub definition: RoutineDefinition,
    pub next_run_at: Option<String>,
    pub last_run_status: Option<RoutineRunStatus>,
    pub last_run_summary: Option<String>,
    pub consecutive_failures: u32,
    pub revision: u64,
    pub archived: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineRun {
    pub id: String,
    pub routine_id: String,
    pub definition_revision: u64,
    pub scheduled_for: String,
    pub status: RoutineRunStatus,
    pub reason: Option<String>,
    pub summary: Option<String>,
    pub approval_id: Option<String>,
    pub conversation_id: Option<String>,
    pub message_id: Option<String>,
    pub page_id: Option<String>,
    pub page_revision: Option<u64>,
    pub retry_of: Option<String>,
}
