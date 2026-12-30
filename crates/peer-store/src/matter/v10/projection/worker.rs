//! Read-only ADR 175 view of follow-ups. Never overwrite epoch zero or use a
//! projected follow-up to authorize an operation against its predecessor.
use super::*;

/// Only a newer turn or a live approval needs to override the frozen v10 run.
#[derive(Debug)]
pub struct WorkerPresentation {
    pub run: RunRecord,
    pub result: Option<ResultRecord>,
    pub awaiting_approval: bool,
    pub waiting_question: bool,
}

pub(super) fn read(
    db: &Connection,
    scope: &str,
    ids: &[impl AsRef<str>],
) -> Result<BTreeMap<String, WorkerPresentation>> {
    let mut by_run = BTreeMap::new();
    if ids.is_empty() || !super::super::super::v11::has_v11_schema(db)? {
        return Ok(by_run);
    }
    let ids: Vec<_> = ids.iter().map(AsRef::as_ref).collect();
    // A follow-up epoch is scoped to one run. Do not compare the epoch of a
    // replaced run to the latest run, whose first epoch can be zero again.
    let mut query = db.prepare(
        "SELECT r.*, h.current_epoch, h.state AS head_state, h.pending_approval,
                e.result_id, e.target_epoch, e.evidence_digest,
                e.execution_outcome, e.ended_at AS result_end
           FROM matter_runs r
           LEFT JOIN worker_delivery_heads h
             ON h.scope=r.scope AND h.target_kind='matter_run'
            AND h.run_id=r.run_id AND h.matter_id=r.matter_id
            AND (h.target_id=r.run_id OR (h.target_id=r.session_id AND h.session_id=r.session_id))
            -- Legacy writes could advance the address without ever creating
            -- an execution. A queued claim cannot override a terminal result.
            AND NOT (r.state='settled' AND h.current_epoch>r.epoch AND h.active_turn_id IS NULL
                AND EXISTS(SELECT 1 FROM worker_deliveries d
                   WHERE d.scope=h.scope AND d.target_kind=h.target_kind AND d.target_id=h.target_id
                     AND d.run_id=r.run_id AND d.target_epoch=h.current_epoch
                     AND d.delivery_status='claimed' AND d.acked_turn_id IS NULL))
           LEFT JOIN worker_epoch_results e
             ON e.run_id=r.run_id AND e.scope=r.scope AND e.matter_id=r.matter_id
            AND e.target_epoch=(SELECT max(target_epoch) FROM worker_epoch_results WHERE run_id=r.run_id)
          WHERE r.scope=?1 AND r.matter_id IN (SELECT value FROM json_each(?2))
            AND (e.target_epoch>r.epoch OR h.current_epoch>r.epoch
                 OR (h.pending_approval=1 AND h.state='running' AND r.state='running'))",
    )?;
    let mut data = query.query(params![scope, json!(ids).to_string()])?;
    while let Some(row) = data.next()? {
        let mut run = RunRecord::read(row)?;
        let head = row.get::<_, Option<i64>>("current_epoch")?.unwrap_or(0);
        let last = row.get::<_, Option<i64>>("target_epoch")?.unwrap_or(0);
        let state = row.get::<_, Option<String>>("head_state")?;
        let settled = last > run.epoch && last >= head;
        if head.max(last) > run.epoch {
            run.epoch = head.max(last);
            // The original start/end stamps say nothing about a later turn's duration.
            run.started_at = None;
            run.ended_at = None;
        }
        let result = if settled {
            run.state = "settled".into();
            let ended_at = row.get("result_end")?;
            run.ended_at = Some(ended_at);
            // An epoch receipt has no v10 review, mailbox or finalization.
            // In particular a new success must not inherit a rejected check,
            // worktree warning or an action ID from an earlier failure.
            Some(ResultRecord {
                result_id: row.get("result_id")?,
                workspace_id: run.scope.clone(),
                matter_id: run.matter_id.clone(),
                brief_revision: run.brief_revision,
                run_id: run.run_id.clone(),
                session_id: run.session_id.clone(),
                epoch: last,
                attempt_no: run.attempt_no,
                evidence_digest: row.get("evidence_digest")?,
                ended_at,
                execution_outcome: row.get("execution_outcome")?,
                verification_status: "skipped".into(),
                verification_json: "{}".into(),
                review_revision: 0,
                finalization_status: "no_reply".into(),
                finalization_reply_message_id: None,
                finalization_summary: None,
                finalization_error_json: None,
                timeline_delivery_status: "none".into(),
                timeline_message_id: None,
                needs_user_action_kind: None,
                needs_user_action_json: None,
                version: 1,
            })
        } else {
            run.state = match state.as_deref() {
                Some("running") => "running",
                Some("stopping") => "stopping",
                Some("waiting_question") => "waiting",
                Some("idle") => "queued",
                Some("superseded") => "superseded",
                _ => "effect_unknown",
            }
            .into();
            None
        };
        let awaiting_approval =
            !settled && row.get::<_, Option<bool>>("pending_approval")? == Some(true);
        let waiting_question = !settled && state.as_deref() == Some("waiting_question");
        by_run.insert(
            run.run_id.clone(),
            WorkerPresentation {
                run,
                result,
                awaiting_approval,
                waiting_question,
            },
        );
    }
    Ok(by_run)
}
