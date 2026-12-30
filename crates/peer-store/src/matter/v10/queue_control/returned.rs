//! An unadmitted main-chat claim may return to the queue. Record the
//! transition in the very transaction that proves there was no attempt.
//! No command, second queue, or reusable permission is created.
use super::*;
use crate::matter::v10::{Error, Result};

const METHOD: &str = "desktop-claim-returned";
const SCHEDULER: &str = "system:queue";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Returned {
    registration: String,
    delivery: String,
    pub(super) claim_version: i64,
    epoch: i64,
    owner: String,
    lease_until: i64,
    seq: i64,
    priority: i64,
    digest: String,
    before: i64,
    after: i64,
    queued: usize,
}

impl Returned {
    fn key(&self, scope: &str, target: &str) -> Stored<String> {
        Ok(hash(&serde_json::to_vec(&(
            METHOD,
            scope,
            target,
            &self.delivery,
            self.claim_version,
        ))?))
    }

    pub(super) fn matches(&self, row: &Row, queued: i64, rank: i64) -> bool {
        row.target_kind == Kind::MainChat
            && self.seq == row.seq
            && self.delivery == row.delivery_id
            && self.claim_version.checked_sub(1) == Some(queued)
            && self.priority == rank
            && self.before > 0
            && self.after > self.before
            && self.queued > 0
            && self.epoch >= 0
            && !self.owner.is_empty()
            && self.lease_until > 0
            && material(row).is_ok_and(|d| d == self.digest)
    }

    pub(super) fn read(
        db: &Connection,
        scope: &str,
        target: &str,
        bot: &str,
    ) -> Stored<std::collections::HashMap<String, Vec<Self>>> {
        let mut entries = std::collections::HashMap::<String, Vec<Self>>::new();
        let mut stmt = db.prepare(
            "SELECT operation_id,fingerprint,receipt_json FROM control_operations
            WHERE scope=? AND principal=? AND method=? AND state='committed' AND subject_id=?",
        )?;
        let mut rows = stmt.query(params![scope, SCHEDULER, METHOD, target])?;
        while let Some(row) = rows.next()? {
            let raw: String = row.get(2)?;
            let returned: Self = serde_json::from_str(&raw)?;
            if returned.registration != bot
                || row.get::<_, String>(0)? != returned.key(scope, target)?
                || row.get::<_, String>(1)? != hash(raw.as_bytes())
            {
                return Err(E::Invalid);
            }
            entries
                .entry(returned.delivery.clone())
                .or_default()
                .push(returned);
        }
        for history in entries.values_mut() {
            history.sort_by_key(|r| r.claim_version);
        }
        Ok(entries)
    }
}

pub(in crate::matter::v10) fn record_return(
    db: &Connection,
    row: &Row,
    before: i64,
    now: i64,
) -> Result<()> {
    // Only an original scoped desktop admission has this immutable answer.
    // Ordinary and legacy queues have no such row and gain no new record.
    if row.sender_ref != OWNER
        || !db
            .prepare(
                "SELECT 1 FROM control_operations
        WHERE scope=? AND principal=? AND method='project.bot.submitInput' AND operation_id=?
        AND state='committed' AND subject_id=?",
            )?
            .exists(params![row.scope, OWNER, row.delivery_id, row.target_id])?
    {
        return Ok(());
    }
    let registration: String = db.query_row(
        "SELECT bot_id FROM logical_conversations
        WHERE workspace_id=? AND logical_conversation_id=?",
        params![row.scope, row.target_id],
        |r| r.get(0),
    )?;
    let snap = v11::read_projected_slot_snapshot(db, &row.scope, Kind::MainChat, &row.target_id)?;
    // Restart may roll one *proved unadmitted* old claim into the same
    // preparation on a new owner. It never resumes a paused queue.
    let retained = snap.slot.slot_phase == Phase::Idle
        && snap.slot.drain_policy == v11::QueueDrainPolicy::PausedAfterFailure;
    let takeover = snap.slot.slot_phase == Phase::Preparing
        && snap.slot.drain_policy == v11::QueueDrainPolicy::Auto
        && snap.slot.pause_reason.is_none()
        && snap
            .slot
            .owner_epoch
            .as_ref()
            .is_some_and(|epoch| row.claim_owner != Some(format!("main_chat:{epoch}")));
    if !(retained || takeover)
        || row.delivery_status != Status::Claimed
        || row.claim_lease_until.is_none_or(|until| until <= now)
        || !snap.items.iter().any(|r| {
            r.delivery_id == row.delivery_id
                && r.delivery_status == Status::Queued
                && r.version.checked_sub(1) == Some(row.version)
                && r.claim_owner.is_none()
                && r.claim_lease_until.is_none()
        })
    {
        return Err(Error::Conflict);
    }
    let proof = Returned {
        registration: registration.clone(),
        delivery: row.delivery_id.clone(),
        claim_version: row.version,
        epoch: row.target_epoch,
        owner: row.claim_owner.clone().ok_or(Error::Fenced)?,
        lease_until: row.claim_lease_until.ok_or(Error::Fenced)?,
        seq: row.seq,
        priority: row.priority_rank,
        digest: material(row).map_err(|_| Error::Corrupt)?,
        before,
        after: snap.slot.state_revision,
        queued: v11::count_queued_for_target(db, &row.scope, Kind::MainChat, &row.target_id)?,
    };
    let op = proof
        .key(&row.scope, &row.target_id)
        .map_err(|_| Error::Corrupt)?;
    let raw = serde_json::to_string(&proof).map_err(|_| Error::Corrupt)?;
    if db.execute("INSERT INTO control_operations(scope,principal,operation_id,method,fingerprint,state,
        subject_id,receipt_json,updated_at_ms) VALUES(?,?,?,?,?,'committed',?,?,?) ON CONFLICT DO NOTHING",
        params![row.scope,SCHEDULER,op,METHOD,hash(raw.as_bytes()),row.target_id,raw,now])?!=1 {
        return Err(Error::Conflict);
    }
    super::super::actor::send_record::verify_tray_rows(db, &registration, &snap)
}
