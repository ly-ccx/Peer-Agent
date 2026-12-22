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
    pub revision: u64,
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
    pub conversation_id: String,
    pub fingerprint: String,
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

/// Decodes `routine.list` response JSON into [`AutomationRoutineItem`]s
/// (aligned 1:1 with `crates/peer-protocol/src/routine.rs`).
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
            if r.get("archived").and_then(Value::as_bool) == Some(true) {
                return None;
            }
            let title = r
                .get("name")
                .or_else(|| r.get("title"))
                .and_then(Value::as_str)
                .unwrap_or(&id)
                .to_owned();
            let trigger = r.get("trigger");
            let trigger_kind = trigger
                .and_then(|t| t.get("kind").and_then(Value::as_str))
                .unwrap_or("cron");
            let cron_expr = trigger
                .and_then(|t| t.get("expression").and_then(Value::as_str))
                .or_else(|| r.get("cron").and_then(Value::as_str))
                .unwrap_or("0 9 * * *")
                .to_owned();
            let timezone = trigger
                .and_then(|t| t.get("timezone").and_then(Value::as_str))
                .or_else(|| r.get("timezone").and_then(Value::as_str))
                .unwrap_or("Asia/Shanghai")
                .to_owned();
            let schedule_label = r
                .get("scheduleLabel")
                .or_else(|| r.get("schedule"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    let spec = &r["trigger"];
                    match trigger_kind {
                        "interval_secs" => {
                            return spec["seconds"]
                                .as_u64()
                                .map(|secs| format!("每 {secs} 秒"))
                                .unwrap_or_else(|| "按间隔执行".into());
                        }
                        "once" => {
                            return spec["at"]
                                .as_str()
                                .map(|at| {
                                    format!("单次执行 · {}", crate::local_time::date_time(at))
                                })
                                .unwrap_or_else(|| "单次执行".into());
                        }
                        "event" => return "事件触发".into(),
                        "manual" => return "手动触发".into(),
                        _ => {}
                    }
                    if trigger_kind == "interval" {
                        let mins = trigger
                            .and_then(|t| t.get("everyMinutes").and_then(Value::as_u64))
                            .unwrap_or(60);
                        format!("每 {mins} 分钟")
                    } else {
                        cron_expr.clone()
                    }
                });
            let paused = r
                .get("paused")
                .and_then(Value::as_bool)
                .unwrap_or_else(|| r.get("enabled").and_then(Value::as_bool) == Some(false));
            Some(AutomationRoutineItem {
                id,
                title,
                kind: r
                    .get("outputMode")
                    .or_else(|| r.get("kind"))
                    .and_then(Value::as_str)
                    .unwrap_or("routine")
                    .to_owned(),
                schedule_label,
                cron_expr,
                timezone,
                workspace_id: r
                    .get("targetId")
                    .or_else(|| r.get("workspaceId"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                workspace_name: r
                    .get("workspaceName")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("当前工作区")
                    .to_owned(),
                prompt: r
                    .get("prompt")
                    .or_else(|| r.get("instruction"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                paused,
                revision: r.get("revision").and_then(Value::as_u64).unwrap_or(0),
                last_run_status: r
                    .get("lastRunStatus")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                next_run_label: r
                    .get("nextRunAt")
                    .or_else(|| r.get("nextRunLabel"))
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            })
        })
        .collect()
}

pub fn active_proposals(raw: &Value) -> Vec<AutomationProposalItem> {
    raw.as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let p = &row["automationCreateContext"]["activeProposal"];
            let d = &p["definition"];
            let id = p["conversationId"].as_str()?;
            let fingerprint = p["fingerprint"].as_str()?;
            if row["id"] != id
                || id.is_empty()
                || fingerprint.is_empty()
                || p["status"] != "proposed"
            {
                return None;
            }
            Some(AutomationProposalItem {
                conversation_id: id.into(),
                fingerprint: fingerprint.into(),
                proposal_id: p["proposalId"].as_str()?.into(),
                bot_name: row["title"].as_str().unwrap_or_default().into(),
                title: d["name"].as_str()?.into(),
                schedule_label: d["schedule"].to_string(),
                timezone: d["schedule"]["timezone"].as_str()?.into(),
                workspace_id: d["workspacePath"].as_str()?.into(),
                rationale: d["prompt"].as_str()?.into(),
                read_only_watch: false,
            })
        })
        .collect()
}
