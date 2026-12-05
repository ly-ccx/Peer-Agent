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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        anchor_at: Option<String>,
    },
    Once {
        at: String,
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
    /// Captured display facts. Older rows may predate capture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<serde_json::Value>,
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

#[cfg(test)]
mod tests {
    use super::RoutineTrigger;
    use serde_json::Value;

    #[test]
    fn routine_interval_anchor_wire_round_trip() {
        let fixtures: Vec<Value> = serde_json::from_str(include_str!(
            "../tests/fixtures/routine-interval-anchors.json"
        ))
        .unwrap();
        for fixture in fixtures {
            let trigger: RoutineTrigger = serde_json::from_value(fixture["input"].clone()).unwrap();
            assert_eq!(serde_json::to_value(trigger).unwrap(), fixture["canonical"]);
        }
    }
}
