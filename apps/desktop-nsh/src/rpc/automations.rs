//! Typed Wave 4 Automations (Routines & Read-Only Watches) models aligned with
//! `crates/peer-core-rpc/src/routines.rs` (`routine.*`).

#![forbid(unsafe_code)]

use peer_contract::{
    responses::{ConversationMeta, RoutinePage},
    routine::{RoutineOutputMode, RoutineTrigger},
};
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

pub fn decode_routines_list(page: &RoutinePage) -> Vec<AutomationRoutineItem> {
    page.items
        .iter()
        .filter(|item| !item.routine.archived)
        .map(|item| {
            let r = &item.routine;
            let d = &r.definition;
            let (schedule_label, cron_expr, timezone) = match &d.trigger {
                RoutineTrigger::Cron {
                    expression,
                    timezone,
                } => (expression.clone(), expression.clone(), timezone.clone()),
                RoutineTrigger::IntervalSecs { seconds, .. } => {
                    (format!("每 {seconds} 秒"), String::new(), String::new())
                }
                RoutineTrigger::Once { at } => (
                    format!("单次执行 · {}", crate::local_time::date_time(at)),
                    String::new(),
                    String::new(),
                ),
                RoutineTrigger::Event => ("事件触发".into(), String::new(), String::new()),
                RoutineTrigger::Manual => ("手动触发".into(), String::new(), String::new()),
            };
            let kind = match d.output_mode {
                RoutineOutputMode::ChatOnly => "chat_only",
                RoutineOutputMode::UpdatePage => "update_page",
                RoutineOutputMode::SilentOnNoReply => "silent_on_no_reply",
            };
            AutomationRoutineItem {
                id: r.id.clone(),
                title: d.name.clone(),
                kind: kind.into(),
                schedule_label,
                cron_expr,
                timezone,
                workspace_id: d.target_id.clone(),
                workspace_name: d.target_id.clone(),
                prompt: d.prompt.clone(),
                paused: !d.enabled,
                revision: r.revision,
                last_run_status: r
                    .last_run_status
                    .and_then(|s| serde_json::to_value(s).ok()?.as_str().map(str::to_string)),
                next_run_label: r.next_run_at.clone(),
            }
        })
        .collect()
}

pub fn active_proposals(rows: &[ConversationMeta]) -> Vec<AutomationProposalItem> {
    rows.iter()
        .filter_map(|row| {
            let p = row
                .automation_create_context
                .as_ref()?
                .active_proposal
                .as_ref()?;
            let d = p.definition.as_ref()?;
            let id = p.conversation_id.as_ref()?;
            let fingerprint = p.fingerprint.as_ref()?;
            if &row.id != id
                || id.is_empty()
                || fingerprint.is_empty()
                || p.status.as_deref() != Some("proposed")
            {
                return None;
            }
            Some(AutomationProposalItem {
                conversation_id: id.clone(),
                fingerprint: fingerprint.clone(),
                proposal_id: p.proposal_id.clone()?,
                bot_name: row.title.clone().unwrap_or_default(),
                title: d.name.clone(),
                schedule_label: serde_json::to_string(&d.schedule).ok()?,
                timezone: d.schedule.timezone.clone(),
                workspace_id: d.workspace_path.clone(),
                rationale: d.prompt.clone(),
                read_only_watch: false,
            })
        })
        .collect()
}
