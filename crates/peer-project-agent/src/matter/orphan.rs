//! Event driven ownership checks. Only substantive ownership transitions close
//! an epoch. In particular a write, a delivery retry or a new host is not one.
use super::*;
use peer_store::matter::MatterStoreResult;
pub const GRACE_MS: i64 = 45_000;

trait BlockerFacts {
    fn fenced(&self, id: &str) -> MatterStoreResult<bool>;
    fn run_block(&self, id: &str) -> MatterStoreResult<Option<String>>;
    fn unsettled(&self, id: &str) -> MatterStoreResult<bool>;
    fn armed(&self, id: &str) -> MatterStoreResult<u64>;
    fn gate_open(&self, id: &str) -> MatterStoreResult<bool>;
    fn latest(&self, id: &str) -> MatterStoreResult<Vec<Value>>;
    fn events(&self, id: &str) -> MatterStoreResult<Vec<Value>>;
    fn pending_mail(&self, id: &str) -> MatterStoreResult<bool>;
}
impl BlockerFacts for MatterWrite<'_> {
    fn fenced(&self, id: &str) -> MatterStoreResult<bool> {
        self.has_unreconciled_fence(id)
    }
    fn run_block(&self, id: &str) -> MatterStoreResult<Option<String>> {
        self.orphan_run_block(id)
    }
    fn unsettled(&self, id: &str) -> MatterStoreResult<bool> {
        self.has_unsettled_execution(id)
    }
    fn armed(&self, id: &str) -> MatterStoreResult<u64> {
        self.armed_wait_count(id)
    }
    fn gate_open(&self, id: &str) -> MatterStoreResult<bool> {
        Ok(self.open_gate(id)?.is_some())
    }
    fn latest(&self, id: &str) -> MatterStoreResult<Vec<Value>> {
        self.runs(id, 0, 1, false)
    }
    fn events(&self, id: &str) -> MatterStoreResult<Vec<Value>> {
        self.open_collaboration_events(id)
    }
    fn pending_mail(&self, id: &str) -> MatterStoreResult<bool> {
        self.has_pending_task_mail(id)
    }
}
impl BlockerFacts for peer_store::matter::DetailSnapshot {
    fn fenced(&self, _: &str) -> MatterStoreResult<bool> {
        Ok(self.fenced())
    }
    fn run_block(&self, _: &str) -> MatterStoreResult<Option<String>> {
        Ok(self.blocker_inputs().0.map(str::to_owned))
    }
    fn unsettled(&self, _: &str) -> MatterStoreResult<bool> {
        Ok(self.blocker_inputs().1)
    }
    fn armed(&self, _: &str) -> MatterStoreResult<u64> {
        Ok(self.blocker_inputs().2)
    }
    fn gate_open(&self, _: &str) -> MatterStoreResult<bool> {
        Ok(self.summary().open_gate.is_some())
    }
    fn latest(&self, _: &str) -> MatterStoreResult<Vec<Value>> {
        Ok(self.first_page().0.first().cloned().into_iter().collect())
    }
    fn events(&self, _: &str) -> MatterStoreResult<Vec<Value>> {
        Ok(self.open_events().to_owned())
    }
    fn pending_mail(&self, _: &str) -> MatterStoreResult<bool> {
        Ok(self.blocker_inputs().3)
    }
}
fn blocker(
    read: &dyn BlockerFacts,
    id: &str,
    doc: &Value,
) -> MatterStoreResult<Option<&'static str>> {
    if doc["status"] != "in_progress" {
        return Ok(Some("not_in_progress"));
    }
    if read.fenced(id)? {
        return Ok(Some("worker_fenced"));
    }
    if doc["cancelSettling"] == true || doc["unknownOutcome"] == true {
        return Ok(Some("unknown_stop"));
    }
    if let Some(reason) = read.run_block(id)? {
        return Ok(Some(if reason == "unknown_stop" {
            "unknown_stop"
        } else {
            "active_run"
        }));
    }
    if read.unsettled(id)? {
        return Ok(Some("active_run"));
    }
    if read.armed(id)? > 0 {
        return Ok(Some("armed_wait"));
    }
    if read.gate_open(id)? {
        return Ok(Some("open_gate"));
    }
    let runs = read.latest(id)?;
    let events = read.events(id)?;
    let (_, waiting) = peer_protocol::project_matter::derive_matter_lifecycle(doc, &runs, &events);
    if waiting.is_some()
        || doc["waitingOn"].is_string()
        || doc["waiting"].is_object()
        || doc["otherHumanGate"] == true
        || matches!(
            doc["candidateReview"]["phase"].as_str(),
            Some(
                "awaiting_review"
                    | "reviewing"
                    | "review_failed"
                    | "needs_owner_decision"
                    | "awaiting_confirmation"
                    | "submitting"
                    | "verifying"
            )
        )
        || runs
            .first()
            .is_some_and(|r| matches!(r["hostStatus"].as_str(), Some("result_ready" | "verifying")))
    {
        return Ok(Some("waiting"));
    }
    if read.pending_mail(id)? {
        return Ok(Some("task_mail_pending"));
    }
    Ok(None)
}

fn takeover(reason: &str) -> bool {
    matches!(
        reason,
        "not_in_progress" | "active_run" | "armed_wait" | "open_gate" | "waiting"
    )
}

pub(crate) fn on_revision(tx: &MatterWrite<'_>, id: &str, doc: &Value) -> MatterStoreResult<()> {
    if tx.orphan_epoch(id)?.is_some() && blocker(tx, id, doc)?.is_some_and(takeover) {
        tx.close_orphan(id)?;
    }
    Ok(())
}

pub(crate) fn project(
    read: &peer_store::matter::DetailSnapshot,
    id: &str,
    doc: &mut Value,
) -> MatterStoreResult<()> {
    if doc["status"] != "in_progress" {
        return Ok(());
    }
    let reason = match blocker(read, id, doc) {
        Err(_) => "facts_unavailable",
        Ok(Some(r @ ("worker_fenced" | "unknown_stop"))) => r,
        Ok(None) => match read.orphan() {
            Some(e) if e.fired.is_some() => "orphan_unhandled",
            Some(e) if e.paused => "paused",
            _ => return Ok(()),
        },
        _ => return Ok(()),
    };
    doc["attention"] = json!({"reason":reason,"needsAttention":true});
    Ok(())
}

pub enum Inspection {
    Dormant,
    Deferred,
    Due(i64),
    Fired(u64),
}
impl MatterService {
    pub fn orphan_candidates(&self, scope: &str) -> Result<Vec<String>> {
        self.observe(scope, peer_store::matter::MatterQuery::open_matters())
            .and_then(|docs| {
                docs.unwrap_or_default()
                    .into_iter()
                    .filter(|d| d["status"] == "in_progress")
                    .map(|d| matter_id(&d).map(str::to_owned))
                    .collect()
            })
    }

    /// The host returns None on lease loss, Some(false) on a local pause.
    pub fn inspect_orphan(
        &self,
        supervisor: &crate::SessionSupervisor,
        scope: &str,
        id: &str,
        clock: impl Fn() -> i64,
        grace: i64,
        admission: impl Fn() -> Option<bool>,
    ) -> Result<Inspection> {
        let _transition = supervisor.transition_lock_for_matter()?;
        self.store.write(scope, |tx| {
            inspect(tx, scope, id, clock(), grace, admission)
        })
    }
}

fn inspect(
    tx: &MatterWrite<'_>,
    scope: &str,
    id: &str,
    now: i64,
    grace: i64,
    admission: impl Fn() -> Option<bool>,
) -> Result<Inspection> {
    let Some(enabled) = admission() else {
        return Ok(Inspection::Dormant);
    };
    let mut doc = tx.get(id)?;
    if let Some(reason) = blocker(tx, id, &doc)? {
        if reason == "task_mail_pending" {
            return Ok(Inspection::Deferred);
        }
        if takeover(reason) {
            tx.close_orphan(id)?
        }
        return Ok(Inspection::Dormant);
    }

    let epoch = tx.orphan_epoch(id)?;
    if epoch.as_ref().is_some_and(|e| e.fired.is_some()) {
        return Ok(Inspection::Dormant);
    }
    if epoch.as_ref().is_some_and(|e| e.paused) && enabled {
        tx.pause_orphan(id, false)?;
    }
    let effective = doc["lastEffectiveChangeAt"]
        .as_str()
        .and_then(crate::parse_iso_ms);
    let activity = epoch
        .as_ref()
        .map_or(now, |e| e.activity)
        .max(effective.unwrap_or(i64::MIN));
    let due = activity.saturating_add(grace.max(0));
    if epoch.as_ref().is_none_or(|e| e.activity < activity) {
        tx.schedule_orphan(id, activity, due)?;
        if !enabled {
            tx.pause_orphan(id, true)?;
            return Ok(Inspection::Deferred);
        }
        return Ok(Inspection::Due(due));
    }
    if !enabled {
        tx.pause_orphan(id, true)?;
        return Ok(Inspection::Deferred);
    }
    let epoch = epoch.ok_or_else(invalid)?;
    if now < epoch.due {
        return Ok(Inspection::Due(epoch.due));
    }
    let versions = current_versions(&doc);
    if admission() != Some(true) || !tx.fire_orphan(id, epoch.number, versions.revision, now)? {
        return Ok(Inspection::Dormant);
    }
    let reason = "matter_orphaned_in_progress";
    let key = crate::sha256_json(&json!([scope, id, reason, epoch.number]));
    let payload = json!({"reason":reason,"epoch":epoch.number,"firedRevision":versions.revision});
    let mut activity = Activity {
        activity_id: key.clone(),
        seq: 0,
        actor_kind: "host".into(),
        kind: "status_changed".into(),
        body: "In progress with no active worker".into(),
        payload: payload.clone(),
        operation_id: key,
        created_at: super::now(),
    };
    tx.activity(id, &mut activity)?;
    tx.notify_task(id, &activity.activity_id, &payload)?;
    bump(&mut doc, false);
    tx.replace(id, versions, &doc)?;
    if admission() != Some(true) {
        return Err(MatterError::Rejected("LEASE_REQUIRED"));
    }
    Ok(Inspection::Fired(versions.revision + 1))
}
