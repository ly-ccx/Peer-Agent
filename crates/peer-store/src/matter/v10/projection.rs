mod diagnostics;
use super::*;
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    fs::File,
};

pub const DEFAULT_CLOSED_MATTER_WINDOW: usize = 30;
pub const DEFAULT_ATTEMPT_WINDOW: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchivedMatterCursor {
    pub changed_at: i64,
    pub number: i64,
    pub matter_id: String,
}

impl ArchivedMatterCursor {
    pub fn encode(&self) -> String {
        format!("{}:{}:{}", self.changed_at, self.number, self.matter_id)
    }

    pub fn decode(raw: &str) -> Result<Self> {
        let mut parts = raw.splitn(3, ':');
        let changed_at = parts
            .next()
            .and_then(|s| s.parse::<i64>().ok())
            .ok_or(Error::Invalid)?;
        let number = parts
            .next()
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|n| *n > 0)
            .ok_or(Error::Invalid)?;
        let matter_id = parts
            .next()
            .filter(|s| !s.is_empty() && s.len() <= 256)
            .ok_or(Error::Invalid)?
            .to_owned();
        Ok(Self {
            changed_at,
            number,
            matter_id,
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ProjectionSnapshotOptions {
    pub closed_matter_limit: usize,
    pub attempt_limit: usize,
    pub mailbox_limit: usize,
    pub activity_limit: usize,
    pub acked_timeline_limit: usize,
    /// When true, avoid shipping oversized `brief_json`/`resource_json`/`delivery_json`
    /// blobs across SQLite -> Rust for projection summaries that only need `title` and
    /// structured status columns.
    pub compact_payloads: bool,
    pub owner_decisions: bool,
}

impl ProjectionSnapshotOptions {
    pub fn for_limit(limit: usize) -> Self {
        let n = limit.clamp(1, 512);
        Self {
            closed_matter_limit: DEFAULT_CLOSED_MATTER_WINDOW,
            attempt_limit: DEFAULT_ATTEMPT_WINDOW,
            mailbox_limit: n,
            activity_limit: n,
            acked_timeline_limit: n,
            owner_decisions: false,
            compact_payloads: false,
        }
    }

    pub fn for_read_projection_v1() -> Self {
        Self {
            closed_matter_limit: DEFAULT_CLOSED_MATTER_WINDOW,
            attempt_limit: DEFAULT_ATTEMPT_WINDOW,
            mailbox_limit: 512,
            activity_limit: 0,
            acked_timeline_limit: 0,
            owner_decisions: false,
            compact_payloads: true,
        }
    }
}

trait Record: Sized {
    fn read(r: &rusqlite::Row) -> rusqlite::Result<Self>;
}
macro_rules! record{
($name:ident {$($field:ident:$ty:ty),*})=>{
#[derive(Debug,Serialize)]
pub struct $name{$(pub $field:$ty),*}
impl Record for $name{fn read(r:&rusqlite::Row)->rusqlite::Result<Self>{Ok(Self{$($field:r.get(stringify!($field))?),*})}}
}}
fn rows<T: Record>(db: &Connection, sql: &str, args: impl rusqlite::Params) -> Result<Vec<T>> {
    Ok(db
        .prepare(sql)?
        .query_map(args, T::read)?
        .collect::<rusqlite::Result<_>>()?)
}
record!(MatterRecord {
matter_id:String,
scope:String,
owner_bot_id:String,
logical_conversation_id:String,
number:i64,
brief_revision:i64,
brief_json:String,
status:String,
delivery_contract:String,
retry_total:i64,
retry_idle:i64,
revision:i64,
changed_at:i64,
created_at:i64,
activity_seq:i64,
waiting_json:Option<String>,
delivery_json:Option<String>,
cancel_json:Option<String>,
active_run_id:Option<String>});
record!(RunRecord {
run_id:String,
scope:String,
matter_id:String,
brief_revision:i64,
session_id:String,
epoch:i64,
attempt_no:i64,
execution_mode:String,
isolation:String,
delivery_contract:String,
contract_json:String,
contract_digest:String,
state:String,
version:i64,
started_at:Option<i64>,
ended_at:Option<i64>});
record!(ResultRecord {
result_id:String,
workspace_id:String,
matter_id:String,
brief_revision:i64,
run_id:String,
session_id:String,
epoch:i64,
attempt_no:i64,
evidence_digest:String,
ended_at:i64,
execution_outcome:String,
verification_status:String,
verification_json:String,
review_revision:i64,
finalization_status:String,
finalization_reply_message_id:Option<String>,
finalization_summary:Option<String>,
finalization_error_json:Option<String>,
timeline_delivery_status:String,
timeline_message_id:Option<String>,
needs_user_action_kind:Option<String>,
needs_user_action_json:Option<String>,
version:i64});
record!(ResourceRecord {
run_id:String,
resource_revision:i64,
worktree_cleanup_state:String,
receipt_ref:Option<String>,
resource_json:String});
record!(ViewRecord {
    matter_id: String,
    title: String,
    read_cursor: i64,
    revision: i64
});
record!(MailRecord {
matter_id:String,
run_id:String,
epoch:i64,
seq:i64,
kind:String,
reply_to_seq:Option<i64>,
idempotency_key:String,
fingerprint:String,
state:String,
lease_owner:Option<String>,
lease_until:Option<i64>,
lease_generation:i64,
ack_at:Option<i64>,
next_due_at:i64,
attempts:i64,
version:i64,
payload_json:String,
created_at:i64});
record!(GateRecord {
gate_id:String,
scope:String,
matter_id:String,
expected_matter_version:i64,
context_md:String,
questions_json:String,
status:String,
answers_json:Option<String>,
created_by_run_id:Option<String>,
created_at:String,
updated_at:String,
version:i64});
record!(AttemptRecord {
model_turn_id:Option<String>,
attempt_id:String,
logical_conversation_id:String,
input_id:String,
input_ref:String,
idempotency_key:String,
fingerprint:String,
parent_attempt_id:Option<String>,
superseded_by_attempt_id:Option<String>,
state:String,
failure_stage:Option<String>,
failure_cause_code:Option<String>,
diagnostic_json:Option<String>,
user_safe_message:Option<String>,
retryable:i64,
timeline_message_id:Option<String>,
created_at:i64,
updated_at:i64,
version:i64,
lease_owner:Option<String>,
lease_until:Option<i64>,
lease_generation:i64});
record!(ActivityRecord {
activity_id:String,
matter_id:String,
seq:i64,
kind:String,
actor_kind:String,
body:String,
payload_json:String,
operation_id:String,
created_at:String,
projection_kind:Option<String>});
record!(TimelineRecord {
deterministic_message_id:String,
entity_kind:String,
entity_id:String,
purpose:String,
target_logical_conversation_id:String,
seq:i64,
payload_json:String,
payload_digest:String,
state:String,
attempts:i64,
next_due_at:i64,
last_error_json:Option<String>,
lease_owner:Option<String>,
lease_until:Option<i64>,
lease_generation:i64,
version:i64});
pub struct RunAuthorityRecord {
    pub current_slot: bool,
    pub is_active_run: bool,
    pub run: RunRecord,
    pub matter: MatterRecord,
}
pub struct TaskTurnContextSnapshot {
    pub artifact_digests: std::collections::BTreeMap<String, String>,
    pub generation: i64,
    pub authority: RunAuthorityRecord,
    pub result: Option<ResultRecord>,
    pub resources: Option<ResourceRecord>,
    pub view: Option<ViewRecord>,
    pub target: Option<MailRecord>,
    pub history: Vec<MailRecord>,
    pub next_before_seq: Option<i64>,
    pub gates: Vec<GateRecord>,
}
record!(GateContinuationRecord {
    matter_id: String,
    gate_id: String,
    gate_version: i64,
    state: String
});
pub struct BotProjectionDbSnapshot {
    pub generation: i64,
    pub snapshot_seq: i64,
    pub writer_mode: WorkspaceMode,
    pub quarantine_reasons: Vec<String>,
    pub segment_no: Option<i64>,
    pub reset_required: bool,
    pub matters: Vec<MatterRecord>,
    pub runs: Vec<RunRecord>,
    pub results: Vec<ResultRecord>,
    pub resources: Vec<ResourceRecord>,
    pub views: Vec<ViewRecord>,
    pub attempts: Vec<AttemptRecord>,
    pub effort_rejections: BTreeSet<String>,
    pub gates: Vec<GateRecord>,
    pub gate_continuations: Vec<GateContinuationRecord>,
    pub mailbox: Vec<MailRecord>,
    pub activities: Vec<ActivityRecord>,
    pub timeline: Vec<TimelineRecord>,
    pub active_matter_count: usize,
    pub archived_total: usize,
    pub has_more_archived: bool,
    pub next_archived_cursor: Option<ArchivedMatterCursor>,
}

pub struct ArchivedMattersPage {
    pub generation: i64,
    pub snapshot_seq: i64,
    pub matters: Vec<MatterRecord>,
    pub runs: Vec<RunRecord>,
    pub results: Vec<ResultRecord>,
    pub resources: Vec<ResourceRecord>,
    pub views: Vec<ViewRecord>,
    pub gates: Vec<GateRecord>,
    pub mailbox: Vec<MailRecord>,
    pub has_more: bool,
    pub next_cursor: Option<ArchivedMatterCursor>,
}

#[derive(Debug)]
pub struct MatterPresentationRecords {
    pub matter: MatterRecord,
    pub run: Option<RunRecord>,
    pub result: Option<ResultRecord>,
    pub open_gates: Vec<GateRecord>,
    pub mailbox_unknown: bool,
    pub waiting_question: bool,
    pub gate_continuation_state: Option<String>,
    pub resuming_after_decision: bool,
}

pub(crate) fn read_matter_presentation_records_batch(
    db: &Connection,
    scope: &str,
    matter_ids: &[&str],
) -> Result<std::collections::HashMap<String, MatterPresentationRecords>> {
    use std::collections::{HashMap, HashSet};
    let mut out = HashMap::with_capacity(matter_ids.len());
    if matter_ids.is_empty() {
        return Ok(out);
    }
    for chunk in matter_ids.chunks(200) {
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(",");

        // 1. Matters
        let mut matters: HashMap<String, MatterRecord> = HashMap::with_capacity(chunk.len());
        {
            let sql =
                format!("SELECT * FROM matters WHERE scope=? AND matter_id IN ({placeholders})");
            let mut stmt = db.prepare(&sql)?;
            let mut params_vec: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(chunk.len() + 1);
            params_vec.push(&scope);
            for id in chunk {
                params_vec.push(id);
            }
            let mut qrows = stmt.query(params_vec.as_slice())?;
            while let Some(r) = qrows.next()? {
                let rec = MatterRecord::read(r)?;
                matters.insert(rec.matter_id.clone(), rec);
            }
        }
        if matters.is_empty() {
            continue;
        }
        let ids_vec: Vec<&str> = chunk
            .iter()
            .copied()
            .filter(|id| matters.contains_key(*id))
            .collect();
        let m_ph = std::iter::repeat_n("?", ids_vec.len())
            .collect::<Vec<_>>()
            .join(",");
        let m_params: Vec<&dyn rusqlite::ToSql> =
            ids_vec.iter().map(|s| s as &dyn rusqlite::ToSql).collect();

        // 2. Runs (active match preferred, else latest by started_at DESC, run_id ASC)
        let mut run_by_matter: HashMap<String, RunRecord> = HashMap::with_capacity(ids_vec.len());
        {
            let sql = format!(
                "SELECT * FROM matter_runs WHERE matter_id IN ({m_ph}) ORDER BY started_at DESC, run_id ASC"
            );
            let mut stmt = db.prepare(&sql)?;
            let mut qrows = stmt.query(m_params.as_slice())?;
            while let Some(r) = qrows.next()? {
                let rec = RunRecord::read(r)?;
                let Some(matter) = matters.get(&rec.matter_id) else {
                    continue;
                };
                if let Some(active_id) = matter.active_run_id.as_deref() {
                    if rec.run_id == active_id {
                        run_by_matter.insert(rec.matter_id.clone(), rec);
                    }
                } else {
                    run_by_matter.entry(rec.matter_id.clone()).or_insert(rec);
                }
            }
        }

        // 3. Results (active match preferred, else latest by (epoch, ended_at) across
        // matter_results ∪ worker_epoch_results per ADR 175 §5)
        let mut result_by_matter: HashMap<String, ResultRecord> =
            HashMap::with_capacity(ids_vec.len());
        {
            let sql = format!(
                "SELECT * FROM matter_results WHERE matter_id IN ({m_ph}) ORDER BY ended_at DESC, result_id ASC"
            );
            let mut stmt = db.prepare(&sql)?;
            let mut qrows = stmt.query(m_params.as_slice())?;
            while let Some(r) = qrows.next()? {
                let rec = ResultRecord::read(r)?;
                let Some(matter) = matters.get(&rec.matter_id) else {
                    continue;
                };
                if let Some(active_id) = matter.active_run_id.as_deref() {
                    if rec.run_id == active_id {
                        result_by_matter.entry(rec.matter_id.clone()).or_insert(rec);
                    }
                } else {
                    result_by_matter.entry(rec.matter_id.clone()).or_insert(rec);
                }
            }
            if super::super::v11::has_v11_schema(db)? {
                let esql = format!(
                    "SELECT result_id, scope, matter_id, run_id, session_id, target_epoch,
                            evidence_digest, execution_outcome, ended_at
                     FROM worker_epoch_results
                     WHERE matter_id IN ({m_ph})
                     ORDER BY target_epoch DESC, ended_at DESC, result_id ASC"
                );
                let mut estmt = db.prepare(&esql)?;
                let mut erows = estmt.query(m_params.as_slice())?;
                while let Some(r) = erows.next()? {
                    let result_id: String = r.get(0)?;
                    let workspace_id: String = r.get(1)?;
                    let matter_id: String = r.get(2)?;
                    let run_id: String = r.get(3)?;
                    let session_id: String = r.get(4)?;
                    let target_epoch: i64 = r.get(5)?;
                    let evidence_digest: String = r.get(6)?;
                    let execution_outcome: String = r.get(7)?;
                    let ended_at: i64 = r.get(8)?;
                    let Some(matter) = matters.get(&matter_id) else {
                        continue;
                    };
                    if let Some(active_id) = matter.active_run_id.as_deref()
                        && run_id != active_id
                    {
                        continue;
                    }
                    let should_replace = match result_by_matter.get(&matter_id) {
                        Some(existing) => {
                            (target_epoch, ended_at) > (existing.epoch, existing.ended_at)
                        }
                        None => true,
                    };
                    if should_replace {
                        let base = result_by_matter.remove(&matter_id);
                        result_by_matter.insert(
                            matter_id.clone(),
                            ResultRecord {
                                result_id,
                                workspace_id,
                                matter_id,
                                brief_revision: base
                                    .as_ref()
                                    .map_or(matter.brief_revision, |b| b.brief_revision),
                                run_id,
                                session_id,
                                epoch: target_epoch,
                                attempt_no: base.as_ref().map_or(1, |b| b.attempt_no),
                                evidence_digest,
                                ended_at,
                                execution_outcome,
                                verification_status: base.as_ref().map_or_else(
                                    || "skipped".into(),
                                    |b| b.verification_status.clone(),
                                ),
                                verification_json: base
                                    .as_ref()
                                    .map_or_else(|| "{}".into(), |b| b.verification_json.clone()),
                                review_revision: base.as_ref().map_or(1, |b| b.review_revision),
                                finalization_status: base.as_ref().map_or_else(
                                    || "completed".into(),
                                    |b| b.finalization_status.clone(),
                                ),
                                finalization_reply_message_id: base
                                    .as_ref()
                                    .and_then(|b| b.finalization_reply_message_id.clone()),
                                finalization_summary: base
                                    .as_ref()
                                    .and_then(|b| b.finalization_summary.clone()),
                                finalization_error_json: None,
                                timeline_delivery_status: base.as_ref().map_or_else(
                                    || "none".into(),
                                    |b| b.timeline_delivery_status.clone(),
                                ),
                                timeline_message_id: base
                                    .as_ref()
                                    .and_then(|b| b.timeline_message_id.clone()),
                                needs_user_action_kind: None,
                                needs_user_action_json: None,
                                version: base.as_ref().map_or(1, |b| b.version),
                            },
                        );
                    }
                }
            }
        }

        // 4. Open decision gates
        let mut open_gates_by_matter: HashMap<String, Vec<GateRecord>> = HashMap::new();
        {
            let sql = format!(
                "SELECT * FROM decision_gates WHERE matter_id IN ({m_ph}) AND status='open' ORDER BY updated_at DESC, gate_id"
            );
            let mut stmt = db.prepare(&sql)?;
            let mut qrows = stmt.query(m_params.as_slice())?;
            while let Some(r) = qrows.next()? {
                let rec = GateRecord::read(r)?;
                open_gates_by_matter
                    .entry(rec.matter_id.clone())
                    .or_default()
                    .push(rec);
            }
        }

        // 5. Mailbox flags across all referenced run_ids
        let mut mailbox_run_ids: Vec<&str> = Vec::new();
        let mut seen_runs: HashSet<&str> = HashSet::new();
        for run in run_by_matter.values() {
            if seen_runs.insert(run.run_id.as_str()) {
                mailbox_run_ids.push(run.run_id.as_str());
            }
        }
        for res in result_by_matter.values() {
            if seen_runs.insert(res.run_id.as_str()) {
                mailbox_run_ids.push(res.run_id.as_str());
            }
        }
        let mut unknown_runs: HashSet<String> = HashSet::new();
        let mut question_runs: HashSet<String> = HashSet::new();
        let mut answer_runs: HashSet<String> = HashSet::new();
        for rchunk in mailbox_run_ids.chunks(200) {
            let r_ph = std::iter::repeat_n("?", rchunk.len())
                .collect::<Vec<_>>()
                .join(",");
            let r_params: Vec<&dyn rusqlite::ToSql> =
                rchunk.iter().map(|s| s as &dyn rusqlite::ToSql).collect();
            let sql = format!(
                "SELECT DISTINCT run_id, kind, state FROM worker_mailbox
                 WHERE run_id IN ({r_ph})
                   AND (state='unknown' OR (kind='question' AND state IN ('pending','leased')) OR (kind='answer' AND state='pending'))"
            );
            let mut stmt = db.prepare(&sql)?;
            let mut qrows = stmt.query(r_params.as_slice())?;
            while let Some(r) = qrows.next()? {
                let run_id: String = r.get(0)?;
                let kind: String = r.get(1)?;
                let state: String = r.get(2)?;
                if state == "unknown" {
                    unknown_runs.insert(run_id.clone());
                }
                if kind == "question" && matches!(state.as_str(), "pending" | "leased") {
                    question_runs.insert(run_id.clone());
                }
                if kind == "answer" && state == "pending" {
                    answer_runs.insert(run_id);
                }
            }
        }

        // 6. Latest gate continuation state per matter
        let mut cont_by_matter: HashMap<String, String> = HashMap::new();
        {
            let sql = format!(
                "SELECT matter_id, state FROM gate_continuation WHERE matter_id IN ({m_ph}) ORDER BY gate_version DESC, rowid DESC"
            );
            let mut stmt = db.prepare(&sql)?;
            let mut qrows = stmt.query(m_params.as_slice())?;
            while let Some(r) = qrows.next()? {
                let matter_id: String = r.get(0)?;
                let state: String = r.get(1)?;
                cont_by_matter.entry(matter_id).or_insert(state);
            }
        }

        // 7. Active foreground gate-resume turn attempts
        let mut active_gate_wake_matters: HashSet<String> = HashSet::new();
        {
            let sql = format!(
                "SELECT DISTINCT g.matter_id FROM turn_attempts ta
                 JOIN decision_gates g ON g.scope=? AND g.matter_id IN ({m_ph}) AND g.status='answered'
                 JOIN matters m ON m.scope=g.scope AND m.matter_id=g.matter_id
                 WHERE ta.logical_conversation_id=m.logical_conversation_id
                   AND ta.attempt_kind='foreground'
                   AND ta.state IN ('queued','preparing','running')
                   AND ta.input_id=('gate-resume:' || g.gate_id || ':v' || g.version)"
            );
            let mut params_vec: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(ids_vec.len() + 1);
            params_vec.push(&scope);
            for id in &ids_vec {
                params_vec.push(id);
            }
            let mut stmt = db.prepare(&sql)?;
            let mut qrows = stmt.query(params_vec.as_slice())?;
            while let Some(r) = qrows.next()? {
                let mid: String = r.get(0)?;
                active_gate_wake_matters.insert(mid);
            }
        }

        for id in ids_vec {
            let Some(matter) = matters.remove(id) else {
                continue;
            };
            let run = run_by_matter.remove(id);
            let result = result_by_matter.remove(id);
            let open_gates = open_gates_by_matter.remove(id).unwrap_or_default();
            let mailbox_unknown = result
                .as_ref()
                .is_some_and(|res| unknown_runs.contains(&res.run_id));
            let waiting_question = run
                .as_ref()
                .is_some_and(|r| question_runs.contains(&r.run_id));
            let gate_continuation_state = cont_by_matter.remove(id);
            let waiting_has_answer = matter
                .waiting_json
                .as_deref()
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                .is_some_and(|w| !w["answerSeq"].is_null());
            let pending_worker_answer = run
                .as_ref()
                .is_some_and(|r| answer_runs.contains(&r.run_id));
            let active_gate_wake = active_gate_wake_matters.contains(id);
            let resuming_after_decision = matches!(
                gate_continuation_state.as_deref(),
                Some("pending" | "leased")
            ) || waiting_has_answer
                || pending_worker_answer
                || active_gate_wake;
            out.insert(
                id.to_owned(),
                MatterPresentationRecords {
                    matter,
                    run,
                    result,
                    open_gates,
                    mailbox_unknown,
                    waiting_question,
                    gate_continuation_state,
                    resuming_after_decision,
                },
            );
        }
    }
    Ok(out)
}

pub(crate) fn read_matter_presentation_records(
    db: &Connection,
    scope: &str,
    matter_id: &str,
) -> Result<Option<MatterPresentationRecords>> {
    let Some(matter) = db
        .query_row(
            "SELECT * FROM matters WHERE scope=?1 AND matter_id=?2",
            params![scope, matter_id],
            MatterRecord::read,
        )
        .optional()?
    else {
        return Ok(None);
    };
    let run = if let Some(active_id) = matter.active_run_id.as_deref() {
        db.query_row(
            "SELECT * FROM matter_runs WHERE matter_id=?1 AND run_id=?2",
            params![matter_id, active_id],
            RunRecord::read,
        )
        .optional()?
    } else {
        db.query_row(
            "SELECT * FROM matter_runs WHERE matter_id=?1 ORDER BY started_at DESC, run_id LIMIT 1",
            params![matter_id],
            RunRecord::read,
        )
        .optional()?
    };
    let mut result = if let Some(active_id) = matter.active_run_id.as_deref() {
        db.query_row(
            "SELECT * FROM matter_results WHERE matter_id=?1 AND run_id=?2 ORDER BY ended_at DESC, result_id LIMIT 1",
            params![matter_id, active_id],
            ResultRecord::read,
        )
        .optional()?
    } else {
        db.query_row(
            "SELECT * FROM matter_results WHERE matter_id=?1 ORDER BY ended_at DESC, result_id LIMIT 1",
            params![matter_id],
            ResultRecord::read,
        )
        .optional()?
    };
    if super::super::v11::has_v11_schema(db)? {
        let epoch_res = if let Some(active_id) = matter.active_run_id.as_deref() {
            super::super::v11::latest_epoch_result_for_run(db, active_id)?
        } else {
            super::super::v11::latest_epoch_result_for_matter(db, scope, matter_id)?
        };
        if let Some(er) = epoch_res {
            let newer = match result.as_ref() {
                Some(existing) => {
                    (er.target_epoch, er.ended_at) > (existing.epoch, existing.ended_at)
                }
                None => true,
            };
            if newer {
                let base = result.take();
                result = Some(ResultRecord {
                    result_id: er.result_id,
                    workspace_id: er.scope,
                    matter_id: er.matter_id,
                    brief_revision: base
                        .as_ref()
                        .map_or(matter.brief_revision, |b| b.brief_revision),
                    run_id: er.run_id,
                    session_id: er.session_id,
                    epoch: er.target_epoch,
                    attempt_no: base.as_ref().map_or(1, |b| b.attempt_no),
                    evidence_digest: er.evidence_digest,
                    ended_at: er.ended_at,
                    execution_outcome: er.execution_outcome,
                    verification_status: base
                        .as_ref()
                        .map_or_else(|| "skipped".into(), |b| b.verification_status.clone()),
                    verification_json: base
                        .as_ref()
                        .map_or_else(|| "{}".into(), |b| b.verification_json.clone()),
                    review_revision: base.as_ref().map_or(1, |b| b.review_revision),
                    finalization_status: base
                        .as_ref()
                        .map_or_else(|| "completed".into(), |b| b.finalization_status.clone()),
                    finalization_reply_message_id: base
                        .as_ref()
                        .and_then(|b| b.finalization_reply_message_id.clone()),
                    finalization_summary: base
                        .as_ref()
                        .and_then(|b| b.finalization_summary.clone()),
                    finalization_error_json: None,
                    timeline_delivery_status: base
                        .as_ref()
                        .map_or_else(|| "none".into(), |b| b.timeline_delivery_status.clone()),
                    timeline_message_id: base.as_ref().and_then(|b| b.timeline_message_id.clone()),
                    needs_user_action_kind: None,
                    needs_user_action_json: None,
                    version: base.as_ref().map_or(1, |b| b.version),
                });
            }
        }
    }
    let open_gates = rows(
        db,
        "SELECT * FROM decision_gates WHERE matter_id=?1 AND status='open' ORDER BY updated_at DESC, gate_id",
        params![matter_id],
    )?;
    let mailbox_unknown = match result.as_ref() {
        Some(res) => db
            .prepare("SELECT 1 FROM worker_mailbox WHERE run_id=?1 AND state='unknown' LIMIT 1")?
            .exists(params![&res.run_id])?,
        None => false,
    };
    let waiting_question = match run.as_ref() {
        Some(r) => db
            .prepare("SELECT 1 FROM worker_mailbox WHERE run_id=?1 AND kind='question' AND state IN ('pending','leased') LIMIT 1")?
            .exists(params![&r.run_id])?,
        None => false,
    };
    let gate_continuation_state: Option<String> = db
        .query_row(
            "SELECT state FROM gate_continuation WHERE matter_id=?1 ORDER BY gate_version DESC, rowid DESC LIMIT 1",
            params![matter_id],
            |r| r.get(0),
        )
        .optional()?;
    let waiting_has_answer = matter
        .waiting_json
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .is_some_and(|w| !w["answerSeq"].is_null());
    let pending_worker_answer = match run.as_ref() {
        Some(r) => db
            .prepare("SELECT 1 FROM worker_mailbox WHERE run_id=?1 AND kind='answer' AND state='pending' LIMIT 1")?
            .exists(params![&r.run_id])?,
        None => false,
    };
    let active_gate_wake = db
        .prepare(
            "SELECT 1 FROM turn_attempts ta
             JOIN decision_gates g ON g.scope=?1 AND g.matter_id=?2 AND g.status='answered'
             WHERE ta.logical_conversation_id=?3
               AND ta.attempt_kind='foreground'
               AND ta.state IN ('queued','preparing','running')
               AND ta.input_id=('gate-resume:' || g.gate_id || ':v' || g.version)
             LIMIT 1",
        )?
        .exists(params![scope, matter_id, &matter.logical_conversation_id])?;
    let resuming_after_decision = matches!(
        gate_continuation_state.as_deref(),
        Some("pending" | "leased")
    ) || waiting_has_answer
        || pending_worker_answer
        || active_gate_wake;
    Ok(Some(MatterPresentationRecords {
        matter,
        run,
        result,
        open_gates,
        mailbox_unknown,
        waiting_question,
        gate_continuation_state,
        resuming_after_decision,
    }))
}
fn authority(db: &Connection, run: RunRecord) -> Result<RunAuthorityRecord> {
    let matter = db.query_row(
        "SELECT m.* FROM matters m JOIN logical_conversations l ON
            (m.scope,m.owner_bot_id,m.logical_conversation_id)=(l.workspace_id,l.bot_id,l.logical_conversation_id)
            WHERE m.scope=? AND matter_id=?",
        params![run.scope, run.matter_id],
        MatterRecord::read,
    )?;
    let current_slot = db
        .prepare("SELECT 1 FROM authorized_run_slots WHERE run_id=?")?
        .exists([&run.run_id])?;
    let is_active_run = current_slot
        && matter.brief_revision == run.brief_revision
        && matches!(run.state.as_str(), "reserved" | "running" | "waiting")
        && matches!(matter.status.as_str(), "in_progress" | "waiting");
    Ok(RunAuthorityRecord {
        current_slot,
        run,
        matter,
        is_active_run,
    })
}
impl MatterKernelV10 {
    pub fn resolve_run_authority(
        &self,
        w: &str,
        s: &str,
        e: i64,
        a: i64,
    ) -> Result<Option<RunAuthorityRecord>> {
        let tx = self.db.unchecked_transaction()?;
        tx.query_row(
            "SELECT * FROM matter_runs WHERE scope=? AND session_id=? AND epoch=? AND attempt_no=?",
            params![w, s, e, a],
            RunRecord::read,
        )
        .optional()?
        .map(|r| authority(&tx, r))
        .transpose()
    }
    pub fn resolve_active_run_authority(
        &self,
        workspace: &str,
        session_id: &str,
        epoch: i64,
        attempt_no: i64,
    ) -> Result<Option<RunAuthorityRecord>> {
        Ok(self
            .resolve_run_authority(workspace, session_id, epoch, attempt_no)?
            .filter(|r| r.is_active_run))
    }
    pub fn read_task_turn_context(
        &self,
        w: &str,
        m: &str,
        r: &str,
        e: i64,
        mail: Option<i64>,
        max: usize,
    ) -> Result<TaskTurnContextSnapshot> {
        let tx = self.db.unchecked_transaction()?;
        super::super::erasure::check_pending(&tx).map_err(|_| Error::Fenced)?;
        let generation = scheduler::writer(&tx, w)?.ok_or(Error::Fenced)?.generation;
        let run = tx.query_row(
            "SELECT * FROM matter_runs WHERE scope=? AND matter_id=? AND run_id=? AND epoch=?",
            params![w, m, r, e],
            RunRecord::read,
        )?;
        let target = mail
            .map(|seq| {
                tx.query_row(
                    "SELECT * FROM worker_mailbox WHERE run_id=? AND epoch=? AND seq=?",
                    params![r, e, seq],
                    MailRecord::read,
                )
            })
            .transpose()?;
        let n = max.min(8);
        let mut questions = tx
            .prepare("SELECT seq FROM worker_mailbox WHERE run_id=? AND epoch=? AND kind='question' AND seq<? ORDER BY
            seq DESC LIMIT ?")?
            .query_map(params![r, e, mail.unwrap_or(i64::MAX), n + 1], |r| {
                r.get::<_, i64>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let next_before_seq = if questions.len() > n {
            questions.pop();
            questions.last().copied().or(mail).or(Some(i64::MAX))
        } else {
            None
        };
        let artifact_digests=tx.prepare("SELECT relative_path,sha256 FROM matter_artifacts a
            WHERE a.matter_id=?1 AND ((a.kind='spec' AND a.run_id='' AND a.version=?2)
             OR (a.kind='report' AND a.run_id IN (?3,?4) AND a.version=(SELECT MAX(b.version) FROM matter_artifacts b
             WHERE b.matter_id=a.matter_id AND b.kind=a.kind AND b.run_id=a.run_id))) ORDER BY relative_path")?
            .query_map(params![m,run.brief_revision,r,run.session_id],|row|Ok((row.get(0)?,row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(TaskTurnContextSnapshot {
            artifact_digests,
            generation,
            authority: authority(&tx, run)?,
            target,
            next_before_seq,
            history: rows(&tx, "SELECT * FROM worker_mailbox WHERE run_id=? AND epoch=? AND coalesce(reply_to_seq,seq) IN (SELECT
            value FROM json_each(?)) AND kind IN ('question','answer') ORDER BY seq", params![r, e, json!(questions).to_string()])?,
            result: tx.query_row("SELECT * FROM matter_results WHERE run_id=?", [r], ResultRecord::read).optional()?,
            resources: tx
                .query_row("SELECT * FROM run_resources WHERE run_id=?", [r], ResourceRecord::read)
                .optional()?,
            view: tx.query_row("SELECT * FROM matter_view_meta WHERE matter_id=?", [m], ViewRecord::read).optional()?,
            gates: rows(&tx, "SELECT * FROM decision_gates WHERE matter_id=? AND
            (status='open' OR (status='answered' AND created_by_run_id=?))
            ORDER BY EXISTS(SELECT 1 FROM gate_continuation b WHERE b.gate_id=decision_gates.gate_id AND b.gate_version=decision_gates.version AND b.state='leased'),created_at,gate_id", params![m,r])?,
        })
    }
    pub fn read_bot_projection_snapshot(
        &self,
        w: &str,
        b: &str,
        l: &str,
        after: Option<i64>,
        limit: usize,
    ) -> Result<BotProjectionDbSnapshot> {
        self.read_bot_projection_snapshot_with_options(
            w,
            b,
            l,
            after,
            ProjectionSnapshotOptions::for_limit(limit),
        )
    }

    pub fn read_bot_projection_snapshot_with_options(
        &self,
        w: &str,
        b: &str,
        l: &str,
        after: Option<i64>,
        opts: ProjectionSnapshotOptions,
    ) -> Result<BotProjectionDbSnapshot> {
        let tx = self.db.unchecked_transaction()?;
        super::super::erasure::check_pending(&tx).map_err(|_| Error::Fenced)?;
        if !tx
            .prepare(
                "SELECT 1 FROM logical_conversations WHERE workspace_id=? AND bot_id=? AND logical_conversation_id=?",
            )?
            .exists(params![w, b, l])?
        {
            return Err(Error::Fenced);
        }
        let s = scheduler::writer(&tx, w)?.ok_or(Error::Fenced)?;
        let quarantine_reasons = if opts.compact_payloads && s.mode != WorkspaceMode::Paused {
            // `readProjectionV1` (`compact_payloads: true`) only surfaces the
            // quarantine action when `writer_mode == Paused`; skip scanning tens
            // of megabytes of `legacy_map` rows on active workspaces (r45f Layer 4).
            Vec::new()
        } else {
            tx.prepare(
                "SELECT 'legacy_unknown' WHERE EXISTS (
                SELECT 1 FROM data_migration_markers WHERE workspace_id=?1 AND state='quarantined'
            ) OR EXISTS (
                SELECT 1 FROM legacy_map WHERE workspace_id=?1 AND disposition='unknown'
            )",
            )?
            .query_map([w], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?
        };
        let segment_no = tx
            .query_row(
                "SELECT segment_no FROM conversation_segments WHERE logical_conversation_id=? AND state='active'",
                [l],
                |r| r.get(0),
            )
            .optional()?;

        // Partition 1: 100% of active / unclosed / actionable Matters (NEVER truncated).
        let active_ids = collect_active_matter_ids(&tx, w, b, l)?;
        let active_matter_count = active_ids.len();

        // Partition 2: Bounded window of fully closed terminal Matters ordered by
        // (changed_at DESC, number DESC, matter_id DESC) using index `matter_lane`.
        let closed_limit = opts.closed_matter_limit.min(512);
        let (closed_ids, has_more_archived, next_archived_cursor) =
            select_closed_matter_ids(&tx, w, b, &active_ids, None, closed_limit)?;

        let terminal_total: usize = tx.query_row(
            "SELECT count(*) FROM matters WHERE scope=?1 AND owner_bot_id=?2 AND status IN ('delivered','cancelled')",
            params![w, b],
            |r| r.get::<_, i64>(0),
        )? as usize;

        let mut selected_ids: Vec<String> = Vec::with_capacity(active_ids.len() + closed_ids.len());
        selected_ids.extend(active_ids.iter().cloned());
        selected_ids.extend(closed_ids.iter().cloned());

        let mut hydrated = hydrate_selected_matters(
            &tx,
            w,
            &selected_ids,
            opts.mailbox_limit.min(512),
            opts.activity_limit.min(512),
            opts.compact_payloads,
            opts.owner_decisions,
        )?;
        // SQL hydrates in Matter-number order, potentially across several batches.
        // Restore the active partition first (newest-changed / newest-number first)
        // and restore closed/archived Matters in exact descending
        // `(changed_at DESC, number DESC, matter_id DESC)` order matching
        // `select_closed_matter_ids` and `read_archived_matters_page` (r45f Fix 11).
        let closed_order: BTreeMap<&str, usize> = closed_ids
            .iter()
            .enumerate()
            .map(|(idx, id)| (id.as_str(), idx))
            .collect();
        hydrated.matters.sort_by(|a, b| {
            let part = |m: &MatterRecord| -> (u8, usize, Reverse<i64>, Reverse<i64>) {
                if active_ids.contains(&m.matter_id) {
                    (0u8, 0usize, Reverse(m.changed_at), Reverse(m.number))
                } else {
                    (
                        1u8,
                        closed_order
                            .get(m.matter_id.as_str())
                            .copied()
                            .unwrap_or(usize::MAX),
                        Reverse(m.changed_at),
                        Reverse(m.number),
                    )
                }
            };
            part(a)
                .cmp(&part(b))
                .then_with(|| b.matter_id.cmp(&a.matter_id))
        });
        let active_terminal_count = hydrated
            .matters
            .iter()
            .filter(|m| {
                active_ids.contains(&m.matter_id)
                    && matches!(m.status.as_str(), "delivered" | "cancelled")
            })
            .count();
        let archived_total = terminal_total.saturating_sub(active_terminal_count);

        let attempts = load_bounded_attempts(&tx, l, opts.attempt_limit.clamp(1, 512))?;
        let timeline = load_bounded_timeline(&tx, l, opts.acked_timeline_limit.min(512))?;

        Ok(BotProjectionDbSnapshot {
            generation: s.generation,
            snapshot_seq: s.projection_seq,
            writer_mode: s.mode,
            quarantine_reasons,
            reset_required: after.is_some_and(|a| a != s.projection_seq),
            segment_no,
            matters: hydrated.matters,
            runs: hydrated.runs,
            results: hydrated.results,
            resources: hydrated.resources,
            views: hydrated.views,
            effort_rejections: diagnostics::effort_rejections(&tx, &attempts, l, b)?,
            attempts,
            gates: hydrated.gates,
            gate_continuations: hydrated.gate_continuations,
            mailbox: hydrated.mailbox,
            activities: hydrated.activities,
            timeline,
            active_matter_count,
            archived_total,
            has_more_archived,
            next_archived_cursor,
        })
    }

    /// Read-only deterministic cursor pagination over fully closed terminal Matters
    /// (Partition 2), strictly excluding active/unclosed Partition 1 Matters.
    pub fn read_archived_matters_page(
        &self,
        w: &str,
        b: &str,
        l: &str,
        after: Option<&ArchivedMatterCursor>,
        limit: usize,
    ) -> Result<ArchivedMattersPage> {
        let tx = self.db.unchecked_transaction()?;
        super::super::erasure::check_pending(&tx).map_err(|_| Error::Fenced)?;
        if !tx
            .prepare(
                "SELECT 1 FROM logical_conversations WHERE workspace_id=? AND bot_id=? AND logical_conversation_id=?",
            )?
            .exists(params![w, b, l])?
        {
            return Err(Error::Fenced);
        }
        let s = scheduler::writer(&tx, w)?.ok_or(Error::Fenced)?;
        let page_limit = limit.clamp(1, 100);
        let active_ids = collect_active_matter_ids(&tx, w, b, l)?;
        let (closed_ids, has_more, next_cursor) =
            select_closed_matter_ids(&tx, w, b, &active_ids, after, page_limit)?;
        let mut hydrated = hydrate_selected_matters(&tx, w, &closed_ids, 256, 0, true, false)?;
        // Preserve deterministic descending archive order matching cursor progression.
        let order: BTreeMap<&str, usize> = closed_ids
            .iter()
            .enumerate()
            .map(|(idx, id)| (id.as_str(), idx))
            .collect();
        hydrated.matters.sort_by_key(|m| {
            order
                .get(m.matter_id.as_str())
                .copied()
                .unwrap_or(usize::MAX)
        });
        Ok(ArchivedMattersPage {
            generation: s.generation,
            snapshot_seq: s.projection_seq,
            matters: hydrated.matters,
            runs: hydrated.runs,
            results: hydrated.results,
            resources: hydrated.resources,
            views: hydrated.views,
            gates: hydrated.gates,
            mailbox: hydrated.mailbox,
            has_more,
            next_cursor,
        })
    }
}

struct HydratedMatters {
    matters: Vec<MatterRecord>,
    runs: Vec<RunRecord>,
    results: Vec<ResultRecord>,
    resources: Vec<ResourceRecord>,
    views: Vec<ViewRecord>,
    gates: Vec<GateRecord>,
    gate_continuations: Vec<GateContinuationRecord>,
    mailbox: Vec<MailRecord>,
    activities: Vec<ActivityRecord>,
}

fn verification_requires_active_partition(raw: &str) -> bool {
    let Ok(v) = serde_json::from_str::<Value>(raw) else {
        return false;
    };
    if v.get("attentionFlags")
        .and_then(Value::as_array)
        .is_some_and(|flags| {
            flags
                .iter()
                .any(|f| f.as_str() == Some("uncommitted_worktree_changes"))
        })
    {
        return true;
    }
    if let Some(wf) = v.get("worktreeFacts").and_then(Value::as_object) {
        let dirty = wf.get("dirtyCount").and_then(Value::as_u64).unwrap_or(0);
        let untracked = wf
            .get("untrackedCount")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let unfinished = wf
            .get("unfinishedGitOp")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
        let ahead = wf.get("aheadCommits").and_then(Value::as_u64).unwrap_or(0);
        if dirty > 0 || untracked > 0 || unfinished || ahead > 0 {
            return true;
        }
    }
    v.pointer("/deterministic_gate/state")
        .and_then(Value::as_str)
        == Some("blocked")
        && v.pointer("/deterministic_gate/codes")
            .and_then(Value::as_array)
            .is_some_and(|codes| codes.iter().any(|c| c.as_str() == Some("dirty_worktree")))
}

fn collect_active_matter_ids(
    tx: &Connection,
    w: &str,
    b: &str,
    l: &str,
) -> Result<BTreeSet<String>> {
    let mut ids = BTreeSet::new();
    let mut push_query = |sql: &str, args: &[&dyn rusqlite::ToSql]| -> Result<()> {
        let mut stmt = tx.prepare(sql)?;
        let iter = stmt.query_map(args, |r| r.get::<_, String>(0))?;
        for row in iter {
            ids.insert(row?);
        }
        Ok(())
    };

    // 1. Non-terminal Matter status via `matter_lane(scope, owner_bot_id, status, ...)`.
    push_query(
        "SELECT matter_id FROM matters
          WHERE scope=?1 AND owner_bot_id=?2 AND status IN ('pending','in_progress','waiting')",
        params![w, b],
    )?;

    // 2. Non-terminal Matter runs via `active_run(matter_id, state, ...)`.
    push_query(
        "SELECT DISTINCT r.matter_id
           FROM matter_runs r
           JOIN matters m ON m.matter_id=r.matter_id
          WHERE r.state IN ('reserved','running','waiting','stopping','effect_unknown')
            AND (r.state!='effect_unknown' OR m.status NOT IN ('cancelled','delivered','closed','archived','completed'))
            AND m.scope=?1 AND m.owner_bot_id=?2",
        params![w, b],
    )?;

    // 3. Open decision gates via partial index `decision_one_open`.
    push_query(
        "SELECT g.matter_id
           FROM decision_gates g
           JOIN matters m ON m.matter_id=g.matter_id
          WHERE g.scope=?1 AND g.status='open'
            AND m.scope=?1 AND m.owner_bot_id=?2",
        params![w, b],
    )?;

    // 4. Unresolved worker mailbox entries via `mail_due`.
    push_query(
        "SELECT DISTINCT x.matter_id
           FROM worker_mailbox x
           JOIN matters m ON m.matter_id=x.matter_id
          WHERE x.state IN ('pending','leased','unknown')
            AND m.scope=?1 AND m.owner_bot_id=?2",
        params![w, b],
    )?;

    // 5. Results explicitly needing user action via partial index `action_lane`.
    push_query(
        "SELECT DISTINCT r.matter_id
           FROM matter_results r
           JOIN matters m ON m.matter_id=r.matter_id
          WHERE r.workspace_id=?1 AND r.needs_user_action_kind IS NOT NULL
            AND m.scope=?1 AND m.owner_bot_id=?2",
        params![w, b],
    )?;

    // 6. Unresolved finalization failures.
    push_query(
        "SELECT DISTINCT r.matter_id
           FROM finalization_failures f
           JOIN matter_results r ON r.result_id=f.result_id
           JOIN matters m ON m.matter_id=r.matter_id
          WHERE r.workspace_id=?1 AND m.scope=?1 AND m.owner_bot_id=?2
            AND r.finalization_status IN ('failed','unknown')",
        params![w, b],
    )?;

    // 7. Unacked timeline outbox entries for results via partial index `timeline_unacked`.
    push_query(
        "SELECT DISTINCT r.matter_id
           FROM timeline_outbox t
           JOIN matter_results r ON r.result_id=t.entity_id
           JOIN matters m ON m.matter_id=r.matter_id
          WHERE t.target_logical_conversation_id=?3 AND t.state!='acked'
            AND t.entity_kind='result'
            AND r.timeline_delivery_status NOT IN ('none','acked')
            AND m.scope=?1 AND m.owner_bot_id=?2",
        params![w, b, l],
    )?;

    // 8. Unresolved dispatch preparations.
    push_query(
        "SELECT DISTINCT d.matter_id
           FROM dispatch_preparations d
           JOIN matters m ON m.matter_id=d.matter_id
          WHERE d.scope=?1 AND d.state IN ('unknown','blocked')
            AND m.scope=?1 AND m.owner_bot_id=?2",
        params![w, b],
    )?;

    // 9. Unresolved unknown control_operations linked to a Matter or its runs.
    let unknown_subjects: Vec<String> = tx
        .prepare(
            "SELECT DISTINCT subject_id FROM control_operations
              WHERE scope=?1 AND state='unknown' AND subject_id IS NOT NULL",
        )?
        .query_map([w], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    if !unknown_subjects.is_empty() {
        let subjects_json = json!(unknown_subjects).to_string();
        push_query(
            "SELECT m.matter_id FROM matters m
              WHERE m.scope=?1 AND m.owner_bot_id=?2
                AND m.matter_id IN (SELECT value FROM json_each(?3))
             UNION
             SELECT DISTINCT r.matter_id FROM matter_runs r
               JOIN matters m ON m.matter_id=r.matter_id
              WHERE r.scope=?1 AND m.scope=?1 AND m.owner_bot_id=?2
                AND (r.run_id IN (SELECT value FROM json_each(?3))
                     OR r.session_id IN (SELECT value FROM json_each(?3)))",
            params![w, b, subjects_json],
        )?;
    }

    // 10. Results with non-terminal finalization, non-acked timeline delivery, or unclosed unknown outcome.
    push_query(
        "SELECT DISTINCT t.matter_id
           FROM matter_results t
           JOIN matters m ON m.matter_id=t.matter_id
          WHERE t.workspace_id=?1 AND m.scope=?1 AND m.owner_bot_id=?2
            AND (
                (t.execution_outcome='unknown' AND m.status!='cancelled' AND t.finalization_status!='superseded')
                OR t.finalization_status IN ('pending','running','failed','unknown')
                OR t.timeline_delivery_status IN ('pending','dead_letter','unknown')
                OR (t.finalization_status='completed' AND t.timeline_delivery_status!='acked')
            )",
        params![w, b],
    )?;

    // 11. Active managed worktree runs with uncommitted changes or pending ahead commits.
    let mut wt_stmt = tx.prepare(
        "SELECT r.matter_id, t.verification_json
           FROM matter_runs r
           JOIN matters m ON m.matter_id=r.matter_id
           LEFT JOIN run_resources x ON x.run_id=r.run_id
           JOIN matter_results t ON t.run_id=r.run_id
          WHERE r.scope=?1
            AND r.isolation='worktree'
            AND m.scope=?1 AND m.owner_bot_id=?2
            AND m.status!='cancelled'
            AND (x.worktree_cleanup_state IS NULL
                 OR x.worktree_cleanup_state IN ('live','claimed','blocked','unknown'))
            AND t.finalization_status!='superseded'",
    )?;
    let wt_rows = wt_stmt.query_map(params![w, b], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    for row in wt_rows {
        let (matter_id, verification_json) = row?;
        if !ids.contains(&matter_id) && verification_requires_active_partition(&verification_json) {
            ids.insert(matter_id);
        }
    }

    Ok(ids)
}

fn select_closed_matter_ids(
    tx: &Connection,
    w: &str,
    b: &str,
    active_ids: &BTreeSet<String>,
    after: Option<&ArchivedMatterCursor>,
    limit: usize,
) -> Result<(Vec<String>, bool, Option<ArchivedMatterCursor>)> {
    if limit == 0 {
        let probe = select_closed_matter_ids(tx, w, b, active_ids, after, 1)?;
        return Ok((Vec::new(), !probe.0.is_empty(), None));
    }
    let want = limit.saturating_add(1);
    let mut candidates: Vec<(i64, i64, String)> = Vec::with_capacity(want * 2);
    for status in ["delivered", "cancelled"] {
        let mut collected_for_status = 0usize;
        if let Some(cur) = after {
            let mut stmt = tx.prepare(
                "SELECT matter_id, changed_at, number
                   FROM matters
                  WHERE scope=?1 AND owner_bot_id=?2 AND status=?3 AND changed_at<=?4
                  ORDER BY changed_at DESC, number DESC",
            )?;
            let mut rows = stmt.query(params![w, b, status, cur.changed_at])?;
            while let Some(row) = rows.next()? {
                let matter_id: String = row.get(0)?;
                let changed_at: i64 = row.get(1)?;
                let number: i64 = row.get(2)?;
                let strictly_before = (changed_at, number, matter_id.as_str())
                    < (cur.changed_at, cur.number, cur.matter_id.as_str());
                if !strictly_before || active_ids.contains(&matter_id) {
                    continue;
                }
                candidates.push((changed_at, number, matter_id));
                collected_for_status += 1;
                if collected_for_status >= want {
                    break;
                }
            }
        } else {
            let mut stmt = tx.prepare(
                "SELECT matter_id, changed_at, number
                   FROM matters
                  WHERE scope=?1 AND owner_bot_id=?2 AND status=?3
                  ORDER BY changed_at DESC, number DESC",
            )?;
            let mut rows = stmt.query(params![w, b, status])?;
            while let Some(row) = rows.next()? {
                let matter_id: String = row.get(0)?;
                let changed_at: i64 = row.get(1)?;
                let number: i64 = row.get(2)?;
                if active_ids.contains(&matter_id) {
                    continue;
                }
                candidates.push((changed_at, number, matter_id));
                collected_for_status += 1;
                if collected_for_status >= want {
                    break;
                }
            }
        }
    }
    candidates.sort_by(|a, b| {
        (Reverse(a.0), Reverse(a.1), Reverse(&a.2)).cmp(&(
            Reverse(b.0),
            Reverse(b.1),
            Reverse(&b.2),
        ))
    });
    let has_more = candidates.len() > limit;
    candidates.truncate(limit);
    let next_cursor = if has_more {
        candidates
            .last()
            .map(|(changed_at, number, matter_id)| ArchivedMatterCursor {
                changed_at: *changed_at,
                number: *number,
                matter_id: matter_id.clone(),
            })
    } else {
        None
    };
    let ids = candidates.into_iter().map(|(_, _, id)| id).collect();
    Ok((ids, has_more, next_cursor))
}

fn hydrate_selected_matters(
    tx: &Connection,
    w: &str,
    selected_ids: &[String],
    mailbox_limit: usize,
    activity_limit: usize,
    compact_payloads: bool,
    owner_decisions: bool,
) -> Result<HydratedMatters> {
    if selected_ids.is_empty() {
        return Ok(HydratedMatters {
            matters: Vec::new(),
            runs: Vec::new(),
            results: Vec::new(),
            resources: Vec::new(),
            views: Vec::new(),
            gates: Vec::new(),
            gate_continuations: Vec::new(),
            mailbox: Vec::new(),
            activities: Vec::new(),
        });
    }
    let ids_json = json!(selected_ids).to_string();
    let matters = if compact_payloads {
        rows(
            tx,
            "SELECT m.matter_id, m.scope, m.owner_bot_id, m.logical_conversation_id, m.number,
                    m.brief_revision,
                    CASE WHEN ?2 THEN json_object('needsYouDecision',json_extract(m.brief_json,'$.needsYouDecision'),'otherHumanGate',json_extract(m.brief_json,'$.otherHumanGate')) WHEN length(trim(coalesce(v.title, ''))) > 0 THEN '{}'
                         ELSE json_object('title', m.brief_json->>'title') END AS brief_json,
                    m.status, m.delivery_contract, m.retry_total, m.retry_idle, m.revision,
                    m.changed_at, m.created_at, m.activity_seq,
                    CASE WHEN m.status='waiting' THEN m.waiting_json ELSE NULL END AS waiting_json,
                    NULL AS delivery_json, NULL AS cancel_json, m.active_run_id
               FROM matters m
               LEFT JOIN matter_view_meta v ON v.matter_id=m.matter_id
              WHERE m.matter_id IN (SELECT value FROM json_each(?1))
              ORDER BY m.number",
            rusqlite::params![ids_json,owner_decisions],
        )?
    } else {
        rows(
            tx,
            "SELECT * FROM matters WHERE matter_id IN (SELECT value FROM json_each(?1)) ORDER BY number",
            [&ids_json],
        )?
    };
    let runs = rows(
        tx,
        "SELECT * FROM matter_runs WHERE matter_id IN (SELECT value FROM json_each(?1)) ORDER BY matter_id, started_at DESC, run_id",
        [&ids_json],
    )?;
    let results = rows(
        tx,
        "SELECT * FROM matter_results WHERE workspace_id=?1 AND matter_id IN (SELECT value FROM json_each(?2)) ORDER BY ended_at DESC, result_id",
        params![w, &ids_json],
    )?;
    let resources = if compact_payloads {
        rows(
            tx,
            "SELECT x.run_id, x.resource_revision, x.worktree_cleanup_state, x.receipt_ref,
                    '{}' AS resource_json
               FROM run_resources x
               JOIN matter_runs r ON r.run_id=x.run_id
              WHERE r.matter_id IN (SELECT value FROM json_each(?1))
              ORDER BY x.run_id",
            [&ids_json],
        )?
    } else {
        rows(
            tx,
            "SELECT x.* FROM run_resources x JOIN matter_runs r ON r.run_id=x.run_id WHERE r.matter_id IN (SELECT value FROM json_each(?1)) ORDER BY x.run_id",
            [&ids_json],
        )?
    };
    let views = rows(
        tx,
        "SELECT * FROM matter_view_meta WHERE matter_id IN (SELECT value FROM json_each(?1)) ORDER BY matter_id",
        [&ids_json],
    )?;
    let gates = rows(
        tx,
        "SELECT * FROM decision_gates WHERE scope=?1 AND matter_id IN (SELECT value FROM json_each(?2)) AND status IN ('open','answered') ORDER BY status DESC, updated_at DESC, gate_id",
        params![w, &ids_json],
    )?;
    let gate_continuations = rows(
        tx,
        "SELECT matter_id, gate_id, gate_version, state FROM gate_continuation WHERE matter_id IN (SELECT value FROM json_each(?1)) ORDER BY matter_id, gate_version DESC, rowid DESC",
        [&ids_json],
    )?;
    let mailbox = if mailbox_limit > 0 {
        rows(
            tx,
            "SELECT x.* FROM matter_runs r JOIN worker_mailbox x ON x.run_id=r.run_id WHERE r.matter_id IN (SELECT value FROM json_each(?1)) ORDER BY x.created_at DESC, x.run_id, x.seq DESC LIMIT ?2",
            params![&ids_json, mailbox_limit],
        )?
    } else {
        Vec::new()
    };
    let activities = if activity_limit > 0 {
        rows(
            tx,
            "SELECT x.* FROM matter_activities x JOIN matters m ON m.matter_id=x.matter_id
              WHERE x.matter_id IN (SELECT value FROM json_each(?1))
                AND NOT EXISTS(SELECT 1 FROM legacy_map a WHERE a.workspace_id=m.scope AND a.kind='activity'
                AND a.old_key=x.activity_id AND a.disposition='alias')
              ORDER BY x.created_at DESC, x.seq DESC, x.activity_id DESC LIMIT ?2",
            params![&ids_json, activity_limit],
        )?
    } else {
        Vec::new()
    };
    Ok(HydratedMatters {
        matters,
        runs,
        results,
        resources,
        views,
        gates,
        gate_continuations,
        mailbox,
        activities,
    })
}

fn load_bounded_attempts(
    tx: &Connection,
    l: &str,
    terminal_window: usize,
) -> Result<Vec<AttemptRecord>> {
    let mut by_id: BTreeMap<String, AttemptRecord> = BTreeMap::new();

    // 1. All active / unsettled / effect_unknown foreground attempts via `input_due`.
    for row in rows::<AttemptRecord>(
        tx,
        "SELECT * FROM turn_attempts
          WHERE state IN ('queued','preparing','running','parked','suspended','waiting_children','effect_unknown')
            AND logical_conversation_id=?1 AND attempt_kind='foreground'",
        [l],
    )? {
        by_id.insert(row.attempt_id.clone(), row);
    }

    // 2. All un-superseded retryable failures so retry cards are never dropped.
    for row in rows::<AttemptRecord>(
        tx,
        "SELECT * FROM turn_attempts
          WHERE state='failed' AND logical_conversation_id=?1 AND attempt_kind='foreground'
            AND retryable=1 AND superseded_by_attempt_id IS NULL",
        [l],
    )? {
        by_id.insert(row.attempt_id.clone(), row);
    }

    // 3. Recent terminal foreground attempts bounded by `terminal_window` using `input_due`.
    let mut recent_terminal: Vec<AttemptRecord> = Vec::new();
    for state in ["answered", "failed", "cancelled"] {
        let batch = rows::<AttemptRecord>(
            tx,
            "SELECT * FROM turn_attempts
              WHERE state=?1 AND logical_conversation_id=?2 AND attempt_kind='foreground'
              ORDER BY created_at DESC, attempt_id DESC LIMIT ?3",
            params![state, l, terminal_window],
        )?;
        recent_terminal.extend(batch);
    }
    recent_terminal.sort_by(|a, b| {
        (Reverse(a.created_at), a.attempt_id.as_str())
            .cmp(&(Reverse(b.created_at), b.attempt_id.as_str()))
    });
    let mut kept_terminal = 0usize;
    for row in recent_terminal {
        if by_id.contains_key(&row.attempt_id) {
            continue;
        }
        if kept_terminal >= terminal_window {
            break;
        }
        kept_terminal += 1;
        by_id.insert(row.attempt_id.clone(), row);
    }

    // 4. Hydrate any `superseded_by_attempt_id` targets referenced by kept attempts so
    // replacement_state resolution never misses its successor.
    let missing_replacements: Vec<String> = by_id
        .values()
        .filter_map(|a| a.superseded_by_attempt_id.as_ref())
        .filter(|id| !by_id.contains_key(id.as_str()))
        .cloned()
        .collect();
    if !missing_replacements.is_empty() {
        let repl_json = json!(missing_replacements).to_string();
        for row in rows::<AttemptRecord>(
            tx,
            "SELECT * FROM turn_attempts WHERE attempt_id IN (SELECT value FROM json_each(?1))",
            [&repl_json],
        )? {
            by_id.insert(row.attempt_id.clone(), row);
        }
    }

    let mut out: Vec<AttemptRecord> = by_id.into_values().collect();
    out.sort_by(|a, b| {
        (Reverse(a.created_at), a.attempt_id.as_str())
            .cmp(&(Reverse(b.created_at), b.attempt_id.as_str()))
    });
    Ok(out)
}

fn load_bounded_timeline(
    tx: &Connection,
    l: &str,
    acked_limit: usize,
) -> Result<Vec<TimelineRecord>> {
    if acked_limit == 0 {
        return rows(
            tx,
            "SELECT * FROM timeline_outbox WHERE target_logical_conversation_id=?1 AND state!='acked' ORDER BY seq",
            [l],
        );
    }
    rows(
        tx,
        "SELECT * FROM timeline_outbox WHERE target_logical_conversation_id=?1 AND state!='acked'
         UNION ALL
         SELECT * FROM (SELECT * FROM timeline_outbox WHERE target_logical_conversation_id=?1 AND state='acked' ORDER BY seq DESC LIMIT ?2)
         ORDER BY seq",
        params![l, acked_limit],
    )
}
#[derive(Debug, Default)]
pub struct LogicalTimelinePage {
    pub messages: Vec<Value>,
    pub segments_opened_count: usize,
    pub bytes_read: u64,
    pub has_more: bool,
    pub next_before_seq: Option<i64>,
}
#[derive(Debug, PartialEq)]
pub enum LegacyAnchorResolution {
    NotFound,
    QuarantinedUnknown,
    Resolved {
        logical_conversation_id: String,
        seq: i64,
        deterministic_message_id: String,
        segment_no: i64,
        source_provenance: Value,
    },
}
impl MatterKernelV10 {
    pub fn resolve_legacy_anchor(
        &self,
        w: &str,
        b: &str,
        source: &str,
        message: &str,
        ordinal: Option<i64>,
    ) -> Result<LegacyAnchorResolution> {
        if super::super::erasure::archive_blocked(&self.root) {
            return Err(Error::Fenced);
        }
        use LegacyAnchorResolution::*;
        let mut q=self.db.prepare("SELECT
            l.logical_conversation_id,t.seq,t.deterministic_message_id,s.segment_no,a.proof_json,a.disposition
            FROM legacy_map a LEFT JOIN timeline_outbox t ON a.new_id=t.deterministic_message_id LEFT JOIN
            logical_conversations l ON l.logical_conversation_id=t.target_logical_conversation_id AND
            l.workspace_id=a.workspace_id AND l.bot_id=?2 LEFT JOIN message_index i ON i.message_id=a.new_id
            LEFT JOIN conversation_segments s USING(segment_id) WHERE a.workspace_id=?1 AND a.kind='message' AND
            a.proof_json->>'bot_id'=?2 AND a.proof_json->>'source_legacy_conversation_id'=?3 AND
            a.proof_json->>'original_message_id'=?4 AND (?5 IS NULL OR a.proof_json->>'original_ordinal'=?5)
            LIMIT 2")?;
        let mut rows = q.query(params![w, b, source, message, ordinal])?;
        let Some(r) = rows.next()? else {
            let unknown = self.db.prepare("SELECT 1 FROM legacy_map WHERE workspace_id=? AND kind='source' AND disposition='unknown' AND
            json_extract(proof_json,'$[0].scope.bot_id')=? AND json_extract(proof_json,'$[0].conversation')=?")?.exists(params![w, b, source])?;
            return Ok(if unknown {
                QuarantinedUnknown
            } else {
                NotFound
            });
        };
        if r.get::<_, String>(5)? != "mapped" || r.get::<_, Option<String>>(0)?.is_none() {
            return Ok(QuarantinedUnknown);
        }
        let found = Resolved {
            logical_conversation_id: r.get(0)?,
            seq: r.get(1)?,
            deterministic_message_id: r.get(2)?,
            segment_no: r.get(3)?,
            source_provenance: serde_json::from_str(&r.get::<_, String>(4)?)?,
        };
        Ok(if rows.next()?.is_some() {
            QuarantinedUnknown
        } else {
            found
        })
    }
    /// Current silent turns live in the private background journal. Imported
    /// turns can still have a matching reply anywhere in the legacy horizon.
    /// Keep the pairing window intact for those conversations.
    pub fn quiet_timeline_page(
        &self,
        w: &str,
        l: &str,
        limit: usize,
    ) -> Result<LogicalTimelinePage> {
        let _tx = self.db.unchecked_transaction()?;
        super::super::erasure::check_pending(&self.db).map_err(|_| Error::Fenced)?;
        let tx = &self.db;
        if !tx
            .prepare("SELECT 1 FROM logical_conversations WHERE workspace_id=? AND logical_conversation_id=?")?
            .exists(params![w, l])?
        {
            return Err(Error::Fenced);
        }
        let legacy = tx
            .prepare(
                "SELECT 1 FROM (SELECT entity_kind FROM timeline_outbox INDEXED BY timeline_durable
                 WHERE target_logical_conversation_id=? AND state IN ('acked','committed') ORDER BY seq DESC LIMIT 512)
                 WHERE entity_kind='legacy' LIMIT 1",
            )?
            .exists([l])?;
        let window = if legacy { 512 } else { limit.clamp(20, 512) };
        // `quiet_feed::projection_feeds` only consumes `kind == 'agent_turn'` rows (for silent
        // background turns) and `kind == 'agent_reply'` `turnId`s (to suppress turns that already
        // have a visible reply). Filter inside the exact bounded tail window in SQLite first so
        // `readProjectionV1` never reads/parses/hashes 512 megabytes of regular chat JSONL rows
        // on disk every call (r45f Layer 3/4 real-DB optimization).
        let mut q = tx.prepare(
            "WITH tail AS (
                SELECT t.seq, t.deterministic_message_id, t.payload_digest, t.payload_json
                FROM timeline_outbox t INDEXED BY timeline_durable
                WHERE t.target_logical_conversation_id=?1 AND t.state IN ('acked','committed')
                ORDER BY t.seq DESC LIMIT ?2
             )
             SELECT tail.seq, tail.deterministic_message_id, tail.payload_digest, s.segment_no, i.end_offset,
                    coalesce((SELECT max(end_offset) FROM message_index p WHERE p.segment_id=i.segment_id AND p.end_offset<i.end_offset), 0),i.payload_digest
             FROM tail
             LEFT JOIN message_index i ON i.message_id=tail.deterministic_message_id
             LEFT JOIN conversation_segments s ON s.segment_id=i.segment_id AND s.logical_conversation_id=?1
             WHERE tail.payload_json->>'$.message.kind'='agent_turn'
                OR tail.payload_json->>'$.kind'='agent_turn'
             ORDER BY tail.seq DESC",
        )?;
        let mut out = LogicalTimelinePage::default();
        let mut rows = q.query(params![l, window as i64])?;
        let mut current: Option<(i64, File)> = None;
        let mut first = None;
        let mut saw_agent_turn = false;
        while let Some(r) = rows.next()? {
            saw_agent_turn = true;
            let seq: i64 = r.get(0)?;
            let number: i64 = r.get(3)?;
            let end: u64 = r.get(4)?;
            let start: u64 = r.get(5)?;
            if !matches!(current, Some((old, _)) if old == number) {
                current = Some((
                    number,
                    File::open(
                        self.root
                            .join(hash(l.as_bytes()))
                            .join(format!("{number}.jsonl")),
                    )?,
                ));
                out.segments_opened_count += 1;
            }
            let file = &mut current.as_mut().ok_or(Error::Corrupt)?.1;
            let digest: String = r.get(2)?;
            if r.get::<_, Option<String>>(6)?.as_ref() != Some(&digest) {
                return Err(Error::DigestConflict);
            }
            let msg =
                timeline_bytes::read(file, start, end, &r.get::<_, String>(1)?, l, seq, &digest)?;
            out.bytes_read += end - start;
            out.messages.push(msg);
            first = Some(seq);
        }
        if saw_agent_turn {
            let mut rq = tx.prepare(
                "WITH tail AS (
                    SELECT t.payload_json
                    FROM timeline_outbox t INDEXED BY timeline_durable
                    WHERE t.target_logical_conversation_id=?1 AND t.state IN ('acked','committed')
                    ORDER BY t.seq DESC LIMIT ?2
                 )
                 SELECT DISTINCT coalesce(tail.payload_json->>'$.message.turnId', tail.payload_json->>'$.turnId')
                 FROM tail
                 WHERE (tail.payload_json->>'$.message.kind'='agent_reply'
                        OR tail.payload_json->>'$.kind'='agent_reply')
                   AND coalesce(tail.payload_json->>'$.message.turnId', tail.payload_json->>'$.turnId') IS NOT NULL",
            )?;
            let mut rrows = rq.query(params![l, window as i64])?;
            while let Some(r) = rrows.next()? {
                let tid: String = r.get(0)?;
                if !tid.is_empty() {
                    out.messages.push(json!({
                        "payload": {
                            "kind": "agent_reply",
                            "turnId": tid,
                        }
                    }));
                }
            }
        }
        out.next_before_seq = first;
        out.messages.reverse();
        Ok(out)
    }

    pub fn read_logical_timeline_page(
        &self,
        w: &str,
        l: &str,
        before: Option<i64>,
        limit: usize,
    ) -> Result<LogicalTimelinePage> {
        let _tx = self.db.unchecked_transaction()?;
        self.timeline_page_inner(w, l, before, limit)
    }
    pub(super) fn timeline_page_inner(
        &self,
        w: &str,
        l: &str,
        before: Option<i64>,
        limit: usize,
    ) -> Result<LogicalTimelinePage> {
        super::super::erasure::check_pending(&self.db).map_err(|_| Error::Fenced)?;
        let tx = &self.db;
        if !tx.prepare("SELECT 1 FROM logical_conversations WHERE workspace_id=? AND logical_conversation_id=?")?.exists(params![w, l])? {
            return Err(Error::Fenced);
        }
        let mut out = LogicalTimelinePage::default();
        let mut q = tx.prepare("SELECT t.seq,t.deterministic_message_id,t.payload_digest,s.segment_no,i.end_offset,coalesce((SELECT
            max(end_offset) FROM message_index p WHERE p.segment_id=i.segment_id AND
            p.end_offset<i.end_offset),0),i.payload_digest FROM timeline_outbox t INDEXED BY timeline_durable LEFT JOIN
            message_index i ON i.message_id=t.deterministic_message_id LEFT JOIN conversation_segments s ON
            s.segment_id=i.segment_id AND s.logical_conversation_id=t.target_logical_conversation_id WHERE
            target_logical_conversation_id=? AND seq<? AND t.state IN ('acked','committed') ORDER BY seq DESC
            LIMIT ?")?;
        let n = limit.clamp(1, 1024);
        let mut rows = q.query(params![l, before.unwrap_or(i64::MAX), n + 1])?;
        let mut current = None;
        let mut first = None;
        while let Some(r) = rows.next()? {
            if out.messages.len() == n {
                out.has_more = true;
                out.next_before_seq = first;
                break;
            }
            let seq: i64 = r.get(0)?;
            let number: i64 = r.get(3)?;
            let end: u64 = r.get(4)?;
            let start: u64 = r.get(5)?;
            if !matches!(current,Some((old,_)) if old==number) {
                current = Some((
                    number,
                    File::open(
                        self.root
                            .join(hash(l.as_bytes()))
                            .join(format!("{number}.jsonl")),
                    )?,
                ));
                out.segments_opened_count += 1;
            }
            let file = &mut current.as_mut().ok_or(Error::Corrupt)?.1;
            let digest: String = r.get(2)?;
            if r.get::<_, Option<String>>(6)?.as_ref() != Some(&digest) {
                return Err(Error::DigestConflict);
            }
            let msg =
                timeline_bytes::read(file, start, end, &r.get::<_, String>(1)?, l, seq, &digest)?;
            out.bytes_read += end - start;
            out.messages.push(msg);
            first = Some(seq);
        }
        out.messages.reverse();
        Ok(out)
    }
}

impl MatterKernelV10 {
    pub fn unbound_waits_for_main(
        &self,
        w: &str,
        b: &str,
        l: &str,
    ) -> Result<Vec<super::super::event_waits::EventWait>> {
        let tx = self.db.unchecked_transaction()?;
        if !tx.prepare("SELECT 1 FROM logical_conversations WHERE workspace_id=? AND bot_id=? AND logical_conversation_id=?")?.exists(params![w,b,l])? {return Err(Error::Fenced);}
        let read = super::super::MatterRead {
            db: &tx,
            scope: w,
            version: 10,
        };
        let mut waits = read
            .settled_waits_in_window("", "~", 128)
            .map_err(|_| Error::Corrupt)?;
        waits.retain(|v| {
            v.matter_id.is_none()
                && (v.bot_id == b || v.bot_id == w)
                && v.conversation_id.as_deref().is_none_or(|c| c == l)
        });
        Ok(waits)
    }
}

impl MatterKernelV10 {
    /// Resolve an old message-id cursor inside the authorized L and read the
    /// verified segment bytes under the same snapshot as the routing metadata.
    pub fn read_conversation_window(
        &self,
        w: &str,
        bot: &str,
        l: &str,
        before: Option<&str>,
        limit: usize,
    ) -> Result<LogicalTimelinePage> {
        let tx = self.db.unchecked_transaction()?;
        self.conversation_window_in(&tx, w, bot, l, before, limit)
    }

    /// Keep the cursor and all physical reads in one WAL snapshot. A projection
    /// can omit verified rows without letting them exhaust its page budget.
    pub fn read_filtered_conversation_window(
        &self,
        w: &str,
        bot: &str,
        l: &str,
        before: Option<&str>,
        limit: usize,
        retain: impl Fn(&Value) -> bool,
    ) -> Result<LogicalTimelinePage> {
        let tx = self.db.unchecked_transaction()?;
        let limit = limit.clamp(1, 100);
        let mut page = LogicalTimelinePage::default();
        let mut cursor = before.map(str::to_owned);
        loop {
            let mut batch = self.conversation_window_in(
                &tx,
                w,
                bot,
                l,
                cursor.as_deref(),
                limit - page.messages.len(),
            )?;
            page.bytes_read += batch.bytes_read;
            page.segments_opened_count += batch.segments_opened_count;
            page.has_more = batch.has_more;
            page.next_before_seq = batch.next_before_seq;
            if batch.has_more {
                cursor = Some(
                    batch
                        .messages
                        .first()
                        .and_then(|m| m["id"].as_str())
                        .ok_or(Error::Corrupt)?
                        .to_owned(),
                );
            }
            batch.messages.retain(&retain);
            batch.messages.append(&mut page.messages);
            page.messages = batch.messages;
            if !page.has_more || page.messages.len() == limit {
                return Ok(page);
            }
        }
    }

    /// Question lifetime depends only on the last public reply, ordinary input,
    /// targeted answer and context boundary. Seek those rows in this snapshot,
    /// without walking sealed segments or consuming the old input cursor.
    pub fn read_directory_window(
        &self,
        w: &str,
        bot: &str,
        l: &str,
    ) -> Result<LogicalTimelinePage> {
        self.directory_snapshot(w, bot, l).map(|(page, _)| page)
    }
    pub fn directory_snapshot(
        &self,
        w: &str,
        bot: &str,
        l: &str,
    ) -> Result<(LogicalTimelinePage, ForegroundHead)> {
        let tx = self.db.unchecked_transaction()?;
        self.directory_snapshot_in(&tx, w, bot, l)
    }
    pub(super) fn directory_snapshot_in(
        &self,
        tx: &rusqlite::Transaction<'_>,
        w: &str,
        bot: &str,
        l: &str,
    ) -> Result<(LogicalTimelinePage, ForegroundHead)> {
        let mut page = self.conversation_window_in(tx, w, bot, l, None, 100)?;
        let facts = Self::question_facts(tx, l, None)?;
        if let Some(question) = facts.first() {
            if let Some(existing) = page.messages.iter_mut().find(|m| m["id"] == question["id"]) {
                *existing = question.clone();
            } else if question["payload"]["message"]["question"]["answered"] != true {
                page.messages.insert(0, question.clone());
            }
        }
        let head = super::foreground::head(tx, w, bot, l)?;
        Ok((page, head))
    }

    pub fn read_question_facts(&self, w: &str, bot: &str, l: &str, id: &str) -> Result<Vec<Value>> {
        let tx = self.db.unchecked_transaction()?;
        super::foreground::head(&tx, w, bot, l)?;
        Self::question_facts(&tx, l, Some(id))
    }

    fn question_facts(
        tx: &rusqlite::Transaction<'_>,
        l: &str,
        wanted: Option<&str>,
    ) -> Result<Vec<Value>> {
        let mut q=tx.prepare("SELECT seq,deterministic_message_id,entity_kind,entity_id,purpose,payload_json,payload_digest
          FROM timeline_outbox INDEXED BY timeline_attention WHERE target_logical_conversation_id=? AND
          (state IN ('acked','committed') OR (entity_kind='input' AND state='pending')) AND (entity_kind='boundary' OR (entity_kind='input' AND purpose='input' AND json_type(payload_json,'$.matterId') IS NULL)
 OR (entity_kind='attempt' AND purpose='answer') OR entity_kind='digest'
 OR (entity_kind='legacy' AND (payload_json->>'$.message.kind' IN ('agent_reply','user_input','context_boundary')
 OR json_type(payload_json,'$.message.question')='object' OR json_type(payload_json,'$.message.answerTo')='text')))
          ORDER BY seq DESC")?;
        let mut rows = q.query([l])?;
        let mut targets = std::collections::HashSet::new();
        let mut successor = None;
        while let Some(row) = rows.next()? {
            let raw: String = row.get(5)?;
            if hash(raw.as_bytes()) != row.get::<_, String>(6)? {
                return Err(Error::DigestConflict);
            }
            let mut p: Value = serde_json::from_str(&raw)?;
            let m = &p["message"];
            let kind: String = row.get(2)?;
            if kind == "boundary" || m["kind"] == "context_boundary" {
                break;
            }
            if m["compaction"].is_object()
                || m["_compaction"].is_object()
                || p["surface"] == "autonomous_wake"
            {
                continue;
            }
            let source = p["source"]["source_legacy_conversation_id"]
                .as_str()
                .unwrap_or_default();
            if let Some(target) = m["answerTo"].as_str().or_else(|| p["questionId"].as_str()) {
                targets.insert((
                    source.to_owned(),
                    target
                        .strip_prefix("card:question:reply:")
                        .unwrap_or(target)
                        .to_owned(),
                ));
                continue;
            }
            let id: String = row.get(1)?;
            let item = |p: &Value| -> Result<Value> {
                Ok(
                    json!({"seq":row.get::<_,i64>(0)?,"id":id,"conversation":l,"entityKind":kind,"entityId":row.get::<_,String>(3)?,"purpose":row.get::<_,String>(4)?,"payload":p}),
                )
            };
            if wanted.is_none_or(|v| v == id)
                && m["question"].is_object()
                && matches!(kind.as_str(), "legacy" | "attempt" | "digest" | "lifecycle")
            {
                let original = m["id"].as_str().unwrap_or(&id);
                if targets.contains(&(String::new(),id.clone())) || targets.contains(&(source.to_owned(),original.to_owned())) || tx.prepare("SELECT 1 FROM foreground_answers WHERE logical_conversation_id=? AND question_id=?")?.exists(params![l,id])? {
                    p["message"]["question"]["answered"]=json!(true);
                }
                let mut facts = vec![item(&p)?];
                facts.extend(successor);
                return Ok(facts);
            }
            if wanted.is_none() {
                break;
            }
            if successor.is_none() {
                successor = Some(item(&p)?);
            }
        }
        Ok(Vec::new())
    }

    fn conversation_window_in(
        &self,
        tx: &Connection,
        w: &str,
        bot: &str,
        l: &str,
        before: Option<&str>,
        limit: usize,
    ) -> Result<LogicalTimelinePage> {
        if !tx.prepare("SELECT 1 FROM logical_conversations WHERE workspace_id=? AND bot_id=? AND logical_conversation_id=?")?.exists(params![w,bot,l])?{
            return Err(Error::Fenced)
        }
        let cursor=before.map(|id|tx.query_row("SELECT seq FROM timeline_outbox WHERE target_logical_conversation_id=? AND deterministic_message_id=? AND (state IN ('committed','acked') OR (entity_kind='input' AND purpose='input' AND state='pending'))",params![l,id],|r|r.get::<_,i64>(0))).transpose()?;
        let mut page = self.timeline_page_inner(w, l, cursor, limit)?;
        let mut route=tx.prepare("SELECT entity_kind,entity_id,purpose,EXISTS(SELECT 1 FROM turn_attempts a WHERE a.logical_conversation_id=t.target_logical_conversation_id AND a.input_ref=t.deterministic_message_id AND a.state IN ('answered','failed')) FROM timeline_outbox t WHERE target_logical_conversation_id=? AND deterministic_message_id=?")?;
        for m in &mut page.messages {
            let (kind, id, purpose, executed) =
                route.query_row(params![l, m["id"].as_str().ok_or(Error::Corrupt)?], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, bool>(3)?,
                    ))
                })?;
            if kind == "input" {
                m["executed"] = json!(executed);
            }
            m["entityKind"] = json!(kind);
            m["entityId"] = json!(id);
            m["purpose"] = json!(purpose);
            attach_failure_origin(tx, l, m)?;
        }
        Ok(page)
    }
}

/// Legacy cards have to point at the actual admitted input even when that
/// message falls outside the page. Never derive a physical id from input_id.
pub(super) fn attach_failure_origin(tx: &Connection, l: &str, row: &mut Value) -> Result<()> {
    if row["entityKind"] == "attempt" && row["purpose"] == "failure" {
        let id = row["entityId"].as_str().ok_or(Error::Corrupt)?;
        if row["payload"]["subject"]["attemptId"] != id {
            return Err(Error::Corrupt);
        }
        let (anchor, updated, turn): (String, i64, Option<String>) = tx.query_row(
            "SELECT input_ref,updated_at,model_turn_id FROM turn_attempts WHERE logical_conversation_id=? AND attempt_id=? AND attempt_kind='foreground'",
            params![l, id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        if row["payload"]["causeCode"] == "MODEL_MISMATCH" {
            let frozen: Option<String> = tx.query_row(
                "SELECT binding_json FROM input_admissions WHERE logical_conversation_id=? AND input_ref=?",
                params![l, anchor], |r| r.get(0)).optional()?.flatten();
            if let Some(a) = frozen
                .and_then(|s| serde_json::from_str::<super::attempts::InputAdmission>(&s).ok())
            {
                row["identityCheck"] = json!({
                    "runtimeKind": a.binding.kind,
                    "enteredRunning": turn.is_some(),
                    "digestEmptyAtFreeze": a.provider_digest.is_empty(),
                    "mismatchScope": if a.provider_digest.starts_with("external:v2:") { "external_binding" } else { "catalog_or_legacy" }
                });
            }
        }
        row["turnId"] = json!(turn);
        row["inputAnchor"] = json!(anchor);
        row["failedAt"] = json!(crate::lease::stamp(updated).map_err(|_| Error::Corrupt)?);
    }
    Ok(())
}

#[cfg(test)]
mod r45f_archive_order_tests {
    use super::super::*;

    #[test]
    fn r45f_archived_matters_sorted_newest_first_desc() {
        let dir = tempfile::tempdir().unwrap();
        let mut k = MatterKernelV10::open_isolated(dir.path()).unwrap();
        let f = Fence {
            workspace: "w",
            owner: "host",
            generation: 1,
            now: 1_000,
        };
        let logical = k.initialize_workspace(f, 100_000, "b").unwrap();

        // Seed 1 active Matter (#90) and 70 closed/archived Matters (#19..=#88) with
        // monotonically increasing ended/changed_at timestamps so #88 ended last and #60 earlier.
        {
            let tx = k.db.unchecked_transaction().unwrap();
            for seq in 19u64..=88u64 {
                let mid = format!("matter-{seq:03}");
                let changed_at = 1_700_000_000_000i64 + (seq as i64) * 10_000;
                let brief = json!({
                    "title": format!("Historical task #{seq}"),
                    "goal": "archive ordering test",
                    "doneMeans": "done",
                });
                let delivery = json!({
                    "summary": format!("Delivered #{seq}"),
                });
                tx.execute(
                    "INSERT INTO matters(
                        matter_id, scope, owner_bot_id, logical_conversation_id, number,
                        brief_revision, brief_json, status, delivery_contract,
                        revision, changed_at, created_at, delivery_json
                     ) VALUES (?1, 'w', 'b', ?2, ?3, 1, ?4, 'delivered', 'research_report', 2, ?5, ?5, ?6)",
                    params![
                        mid,
                        logical,
                        seq as i64,
                        brief.to_string(),
                        changed_at,
                        delivery.to_string()
                    ],
                )
                .unwrap();
            }
            let active_brief = json!({
                "title": "Active task #90",
                "goal": "stays in active partition",
                "doneMeans": "done",
            });
            tx.execute(
                "INSERT INTO matters(
                    matter_id, scope, owner_bot_id, logical_conversation_id, number,
                    brief_revision, brief_json, status, delivery_contract,
                    revision, changed_at, created_at
                 ) VALUES ('matter-090', 'w', 'b', ?1, 90, 1, ?2, 'in_progress', 'research_report', 1, 1700999000000, 1700999000000)",
                params![logical, active_brief.to_string()],
            )
            .unwrap();
            tx.commit().unwrap();
        }

        let snap = k
            .read_bot_projection_snapshot_with_options(
                "w",
                "b",
                &logical,
                None,
                ProjectionSnapshotOptions {
                    closed_matter_limit: 70,
                    ..ProjectionSnapshotOptions::for_read_projection_v1()
                },
            )
            .unwrap();

        assert_eq!(snap.active_matter_count, 1);
        assert_eq!(snap.archived_total, 70);
        // Active Matter #90 stays in Partition 1 at index 0.
        assert_eq!(snap.matters[0].matter_id, "matter-090");
        assert_eq!(snap.matters[0].number, 90);
        // Archived Matters (Partition 2) are strictly newest-ended first: #88, #87, ..., #60, ..., #19!
        let archived_nums: Vec<i64> = snap.matters[1..].iter().map(|m| m.number).collect();
        assert_eq!(archived_nums.len(), 70);
        assert_eq!(archived_nums[0], 88, "newest archived #88 must be first");
        assert_eq!(archived_nums[1], 87);
        assert_eq!(
            *archived_nums.last().unwrap(),
            19,
            "oldest archived must be last"
        );
        assert!(
            archived_nums.windows(2).all(|w| w[0] > w[1]),
            "archived matters must be strictly descending: {:?}",
            &archived_nums[..10]
        );
    }
}
