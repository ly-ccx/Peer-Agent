//! Typed Wave 4 Automations (Routines & Read-Only Watches) models aligned with
//! `crates/peer-core-rpc/src/routines.rs` (`routine.*`).

#![forbid(unsafe_code)]

use serde_json::Value;

/// Routine or read-only watch schedule entry.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AutomationRoutineItem {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub schedule_label: String,
    pub cron_expr: String,
    pub timezone: String,
    pub workspace_id: String,
    pub workspace_name: String,
    pub prompt: String,
    pub paused: bool,
    pub last_run_status: Option<String>,
    pub next_run_label: Option<String>,
}

/// Recent execution history entry (`routine.runs`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AutomationRunRecord {
    pub run_id: String,
    pub routine_id: String,
    pub routine_title: String,
    pub status: String,
    pub started_at: String,
    pub duration_label: String,
    pub summary: String,
}

/// Bot-proposed automation awaiting human approval or rejection.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AutomationProposalItem {
    pub proposal_id: String,
    pub bot_name: String,
    pub title: String,
    pub schedule_label: String,
    pub timezone: String,
    pub workspace_id: String,
    pub rationale: String,
    pub read_only_watch: bool,
}

/// Complete Automation Center state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AutomationCenterState {
    pub scheduler_paused: bool,
    pub routines: Vec<AutomationRoutineItem>,
    pub runs: Vec<AutomationRunRecord>,
    pub proposals: Vec<AutomationProposalItem>,
}

/// Decodes `routine.list` response JSON into [`AutomationRoutineItem`]s.
pub fn decode_routines_list(raw: &Value) -> Vec<AutomationRoutineItem> {
    let arr = raw
        .as_array()
        .or_else(|| raw.get("items").and_then(Value::as_array))
        .or_else(|| raw.get("routines").and_then(Value::as_array));
    let Some(items) = arr else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|r| {
            let id = r
                .get("id")
                .or_else(|| r.get("routineId"))
                .and_then(Value::as_str)?
                .to_owned();
            let title = r
                .get("title")
                .or_else(|| r.get("name"))
                .and_then(Value::as_str)
                .unwrap_or(&id)
                .to_owned();
            Some(AutomationRoutineItem {
                id,
                title,
                kind: r
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("routine")
                    .to_owned(),
                schedule_label: r
                    .get("scheduleLabel")
                    .or_else(|| r.get("schedule"))
                    .and_then(Value::as_str)
                    .unwrap_or("每日 09:00")
                    .to_owned(),
                cron_expr: r
                    .get("cron")
                    .and_then(Value::as_str)
                    .unwrap_or("0 9 * * *")
                    .to_owned(),
                timezone: r
                    .get("timezone")
                    .and_then(Value::as_str)
                    .unwrap_or("Asia/Shanghai")
                    .to_owned(),
                workspace_id: r
                    .get("workspaceId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                workspace_name: r
                    .get("workspaceName")
                    .and_then(Value::as_str)
                    .unwrap_or("当前工作区")
                    .to_owned(),
                prompt: r
                    .get("prompt")
                    .or_else(|| r.get("instruction"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                paused: r.get("paused").and_then(Value::as_bool).unwrap_or(false),
                last_run_status: r
                    .get("lastRunStatus")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                next_run_label: r
                    .get("nextRunLabel")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            })
        })
        .collect()
}
