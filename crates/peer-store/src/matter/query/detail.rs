//! Capture only database facts. The host projects files, provenance and
//! governance outside the SQLite snapshot, under the original read receipt.
use super::*;
use decision_gates::Epoch;
use event_waits::EventWait;
use std::collections::HashMap;

type RunPage = (Vec<Value>, Vec<Value>);
type Detail = (
    Value,
    Vec<Activity>,
    Vec<Activity>,
    Vec<Value>,
    DetailSnapshot,
);

pub struct DetailSnapshot {
    review: ReviewSnapshot,
    summary: MatterListBatchEntry,
    id: String,
    events: Vec<Value>,
    last: u64,
    watermarks: (u64, u64),
    questions: HashMap<String, Option<Value>>,
    coordination: Option<(String, Vec<Value>)>,
    history: Vec<Value>,
    full: RunPage,
    active: Option<Value>,
    legacy: HashMap<String, Value>,
    origin: Option<String>,
    waits: Vec<EventWait>,
    fenced: bool,
    pending: Vec<String>,
    last_gate: Option<Value>,
    orphan: Option<Epoch>,
    run_block: Option<String>,
    unsettled: bool,
    armed: u64,
    mail: bool,
}

impl DetailSnapshot {
    pub fn review(&self) -> &ReviewSnapshot {
        &self.review
    }
    pub fn summary(&self) -> &MatterListBatchEntry {
        &self.summary
    }
    pub fn open_events(&self) -> &[Value] {
        &self.events
    }
    pub fn last(&self) -> u64 {
        self.last
    }
    pub fn watermarks(&self) -> (u64, u64) {
        self.watermarks
    }
    pub fn questions(&self) -> &HashMap<String, Option<Value>> {
        &self.questions
    }
    pub fn coordination(&self) -> Option<&(String, Vec<Value>)> {
        self.coordination.as_ref()
    }
    pub fn history(&self) -> &[Value] {
        &self.history
    }
    pub fn first_page(&self) -> &RunPage {
        &self.full
    }
    pub fn active(&self, legacy: Option<&str>) -> Option<Value> {
        self.active
            .clone()
            .or_else(|| self.legacy.get(legacy?).cloned())
    }
    pub fn origin(&self) -> Option<&str> {
        self.origin.as_deref()
    }
    pub fn waits(&self) -> &[EventWait] {
        &self.waits
    }
    pub fn fenced(&self) -> bool {
        self.fenced
    }
    pub fn pending(&self) -> &[String] {
        &self.pending
    }
    pub fn last_gate(&self) -> Option<&Value> {
        self.last_gate.as_ref()
    }
    pub fn orphan(&self) -> Option<&Epoch> {
        self.orphan.as_ref()
    }
    pub fn blocker_inputs(&self) -> (Option<&str>, bool, u64, bool) {
        (
            self.run_block.as_deref(),
            self.unsettled,
            self.armed,
            self.mail,
        )
    }
    pub fn matter_id(&self) -> &str {
        &self.id
    }
}

impl MatterQuery<Detail> {
    pub fn detail(
        key: &str,
        number: Option<u64>,
        run_page: (u32, u32),
        activity_page: (Option<u64>, u32),
        cursor: Option<(u64, u64)>,
    ) -> Self {
        let key = key.to_owned();
        Self::new(move |r| {
            let doc = match number {
                Some(n) => r.get_by_number(n)?,
                None => r.get(&key)?,
            };
            let id = doc["matterId"].as_str().ok_or(E::Invalid)?;
            let (offset, limit) = run_page;
            let (after, count) = activity_page;
            if !(1..=100).contains(&limit) || !(1..=100).contains(&count) {
                return Err(E::Invalid);
            }
            let last = r.last_activity_seq(id)?;
            let snapshot = cursor.map_or(last, |c| c.0.min(last));
            let activities = r.activities(id, after.unwrap_or(0), count + 1)?;
            let rows = match after {
                Some(seq) => r.activities(id, seq, count + 1)?,
                None => r.activities_before(
                    id,
                    cursor.map_or(last, |c| c.1.saturating_sub(1).min(last)),
                    count + 1,
                )?,
            };
            let watermarks = (
                r.activity_watermark_at(id, "thread", snapshot)?,
                r.activity_watermark_at(id, "coordination", snapshot)?,
            );
            let mut questions = HashMap::new();
            let mut review = ReviewSnapshot::from_doc(r, &doc)?;
            let mut coordination = None;
            if doc["historyWithheld"] != true
                && doc["status"] != "cancelled"
                && doc["cancelSettling"] != true
            {
                review.delivery(r, &doc, None)?;
                let mut mail = false;
                for row in rows.iter().take(count as usize) {
                    if row.kind == "decision_answered"
                        && row.payload["receiptId"].is_string()
                        && row.payload["question"].is_null()
                        && let Some(key) = row.payload["requestId"].as_str()
                    {
                        questions.insert(key.to_owned(), r.decision_question(id, key)?);
                    }
                    mail |= row.kind == "worker_coordination"
                        || (row.kind == "decision_answered"
                            && (row.payload["linkedCoordinationRequestId"].is_string()
                                || row.payload["receiptId"].is_string()));
                }
                if mail
                    && let Some(bot) =
                        r.db.query_row("SELECT bot FROM caller", [], |row| row.get::<_, String>(0))
                            .optional()?
                {
                    let count = r.coordination_count(&bot, id, None, None)?;
                    let mut before = count.saturating_add(1);
                    let mut messages = vec![];
                    while before > 1 {
                        let batch = r.coordination_page(&bot, id, None, None, before, 50)?;
                        before = batch
                            .last()
                            .and_then(|row| row["position"].as_u64())
                            .filter(|pos| *pos > 0 && *pos < before)
                            .ok_or(E::Invalid)?;
                        messages.extend(batch);
                    }
                    coordination = Some((bot, messages));
                }
            }
            let runs = r.runs(id, offset, limit + 1, false)?;
            let history = if runs.len() <= limit as usize {
                r.historical_session_page(id, offset, limit + 1 - runs.len() as u32)?
            } else {
                vec![]
            };
            let first = if offset == 0 && runs.len() + history.len() <= limit as usize {
                runs.clone()
            } else {
                r.runs(id, 0, 100, false)?
            };
            let all_history = if first.len() < 100
                && (offset != 0 || runs.len() + history.len() > limit as usize)
            {
                r.historical_session_page(id, 0, 100 - first.len() as u32)?
            } else {
                vec![]
            };
            let mut active = None;
            let mut legacy = HashMap::new();
            if let Some(target) = doc["activeRunId"].as_str()
                && !matches!(doc["status"].as_str(), Some("cancelled" | "delivered"))
                && !runs
                    .iter()
                    .take(limit as usize)
                    .any(|run| run["sessionId"] == target || run["runId"] == target)
            {
                active = r.run_by_identity(id, target, None)?;
                if active.is_none() {
                    // Preserve the newest matching legacy row in the same order
                    // as run_by_identity. The metadata file only selects a key.
                    for offset in (0..).step_by(100) {
                        let page = r.runs(id, offset, 100, false)?;
                        let last = page.len() < 100;
                        for run in page {
                            if run["runId"].is_null()
                                && let Some(session) = run["sessionId"].as_str()
                            {
                                legacy.entry(session.to_owned()).or_insert(run);
                            }
                        }
                        if last {
                            break;
                        }
                    }
                }
            }
            for run in runs
                .iter()
                .take(limit as usize)
                .chain(&first)
                .chain(&active)
            {
                review.capture_checkpoint(r, run)?;
            }
            let source = doc["originMessageId"].as_str().or_else(|| {
                (doc["origin"]["kind"] == "message")
                    .then(|| doc["origin"]["ref"].as_str())
                    .flatten()
            });
            let origin = source
                .map(|source| r.logical_input_origin(source))
                .transpose()?
                .flatten();
            let fenced = r.has_unreconciled_fence(id)?;
            let pending = if fenced {
                r.pending_worker_sessions(Some(id), false)?
            } else {
                vec![]
            };
            let open_gate = r.open_gate(id)?;
            let mut last_gate = None;
            if open_gate.is_none()
                && let Some(last) = r.latest_gate_id(id)?
            {
                let mut gate = r.gate(id, Some(&last))?.unwrap_or(Value::Null);
                if gate["status"] == "answered" {
                    let parts =
                        serde_json::json!([doc["workspaceId"], id, "decision_answered", last]);
                    let stable =
                        peer_protocol::javascript_json_string(&parts).map_err(|_| E::Invalid)?;
                    let activity = format!("{:x}", Sha256::digest(stable.as_bytes()));
                    if let Some(body) = r.cited_gate_reply(id, &last, &activity)? {
                        gate["ownerReplySummary"] = body.into();
                    }
                }
                last_gate = Some(gate);
            }
            let summary = MatterListBatchEntry {
                latest_event_seq: r.latest_matter_event_seq(id)?,
                latest_artifacts: r.latest_matter_artifacts(id)?,
                presentation_records: r.presentation_records(id)?,
                open_gate,
                ..MatterListBatchEntry::default()
            };
            let facts = DetailSnapshot {
                review,
                summary,
                id: id.to_owned(),
                events: r.open_collaboration_events(id)?,
                last,
                watermarks,
                questions,
                coordination,
                history,
                full: (first, all_history),
                active,
                legacy,
                origin,
                waits: r.waits(Some(id), None, None, 0, -1)?,
                fenced,
                pending,
                last_gate,
                orphan: r.orphan_epoch(id)?,
                run_block: r.orphan_run_block(id)?,
                unsettled: r.has_unsettled_execution(id)?,
                armed: r.armed_wait_count(id)?,
                mail: r.has_pending_task_mail(id)?,
            };
            Ok((doc, activities, rows, runs, facts))
        })
    }
}
