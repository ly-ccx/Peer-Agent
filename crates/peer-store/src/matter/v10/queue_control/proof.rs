use super::*;
use peer_protocol::delivery_receipt::QUEUE_CHANGES;
use std::collections::HashMap;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Record {
    pub(super) answer: TrayReceipt,
    head: i64,
    evidence: String,
}

fn fingerprint(req: &TrayChange) -> Stored<String> {
    Ok(hash(&serde_json::to_vec(&(
        OWNER,
        req.key.action.method(),
        req,
    ))?))
}

impl Record {
    pub(super) fn save(db: &Connection, answer: &TrayReceipt, head: i64, now: i64) -> Stored<()> {
        let key = &answer.original.key;
        let fp = fingerprint(&answer.original)?;
        let evidence = hash(&serde_json::to_vec(&(&fp, answer, head))?);
        let record = Self {
            answer: answer.clone(),
            head,
            evidence,
        };
        if db.execute("INSERT INTO control_operations(scope,principal,operation_id,method,fingerprint,state,
             subject_id,receipt_json,updated_at_ms) VALUES(?,?,?,?,?,'committed',?,?,?) ON CONFLICT DO NOTHING",
            params![key.workspace_id,OWNER,key.operation_id,key.action.method(),fp,key.target_id,
                serde_json::to_string(&record)?,now])?!=1 {return Err(E::OperationConflict)}
        Ok(())
    }

    pub(super) fn parse(raw: &str, fp: &str) -> Stored<Self> {
        let stored: Self = serde_json::from_str(raw)?;
        let req = &stored.answer.original;
        if !stored.answer.matches(&req.key)
            || stored.head <= 0
            || fingerprint(req)? != fp
            || stored.evidence != hash(&serde_json::to_vec(&(fp, &stored.answer, stored.head))?)
        {
            return Err(E::Invalid);
        }
        Ok(stored)
    }
}

/// Original admission versions remain immutable. A newer queued version
/// requires an unbroken chain of exact row changes, not just a higher number.
#[derive(Default)]
pub(in crate::matter::v10) struct History {
    rows: HashMap<String, Vec<Record>>,
    returns: HashMap<String, Vec<returned::Returned>>,
}

impl History {
    /// Sequence belongs to the immutable message. Epoch counts actual turns,
    /// so a removal or promotion may separate the two. Account for every
    /// original number and every executed epoch before choosing another.
    pub(in crate::matter::v10) fn at_boundary(
        db: &Connection,
        scope: &str,
        target: Kind,
        id: &str,
        bot: &str,
        epoch: i64,
    ) -> Stored<Self> {
        let history = Self::read(db, scope, target, id, bot)?;
        let head = v11::get_delivery_head(db, scope, target, id)
            .map_err(|_| E::Unavailable)?
            .ok_or(E::Invalid)?;
        let mut query = db.prepare(
            "SELECT delivery_id FROM worker_deliveries
            WHERE scope=? AND target_kind=? AND target_id=? ORDER BY seq",
        )?;
        let mut rows = query.query(params![scope, target.as_str(), id])?;
        let mut seq = 1;
        let mut epochs = std::collections::HashSet::new();
        let mut changed = 0;
        while let Some(r) = rows.next()? {
            let delivery = r.get::<_, String>(0)?;
            let row = v11::get_delivery_by_id(db, &delivery)
                .map_err(|_| E::Unavailable)?
                .ok_or(E::Invalid)?;
            history.version(&row)?;
            if history.rows.contains_key(&delivery) {
                changed += 1;
            }
            if row.seq != seq
                || row.sender_ref != v11::FOLLOWUP_OWNER
                || row.claim_owner.is_some()
                || row.claim_lease_until.is_some()
                || row.coalesced_into_id.is_some()
            {
                return Err(E::Invalid);
            }
            match row.delivery_status {
                Status::Queued | Status::Cancelled
                    if row.acked_turn_id.is_none() && row.target_epoch == 0 => {}
                Status::Delivered
                    if row.acked_turn_id.is_some()
                        && row.target_epoch > 0
                        && row.target_epoch <= epoch
                        && epochs.insert(row.target_epoch) => {}
                _ => return Err(E::Invalid),
            }
            seq += 1;
        }
        if epoch != head.current_epoch
            || head.next_seq != seq
            || epochs.len() as i64 != epoch
            || changed != history.rows.len()
        {
            return Err(E::OperationConflict);
        }
        Ok(history)
    }

    pub(in crate::matter::v10) fn removed_after(&self, revision: i64) -> usize {
        self.rows
            .values()
            .flatten()
            .filter(|c| {
                c.answer.state_revision > revision as u64
                    && matches!(
                        c.answer.original.key.action,
                        TrayAction::Cancel | TrayAction::WithdrawToEdit
                    )
            })
            .count()
    }

    pub(in crate::matter::v10) fn read(
        db: &Connection,
        scope: &str,
        target: Kind,
        id: &str,
        bot: &str,
    ) -> Stored<Self> {
        let mut query=db.prepare("SELECT operation_id,method,fingerprint,receipt_json FROM control_operations
            WHERE scope=? AND principal=? AND subject_id=? AND state='committed' AND method IN (?,?,?,?)")?;
        let [a, b, c, d] = QUEUE_CHANGES;
        let mut cursor = query.query(params![scope, OWNER, id, a, b, c, d])?;
        let mut history = Self::default();
        if target == Kind::MainChat {
            history.returns = returned::Returned::read(db, scope, id, bot)?;
        }
        while let Some(r) = cursor.next()? {
            let record = Record::parse(&r.get::<_, String>(3)?, &r.get::<_, String>(2)?)?;
            let req = &record.answer.original;
            let key = &req.key;
            if key.workspace_id != scope
                || key.operation_id != r.get::<_, String>(0)?
                || key.action.method() != r.get::<_, String>(1)?
                || key.target_id != id
            {
                return Err(E::Invalid);
            }
            if kind(key.target_kind) != target {
                continue;
            }
            if key.registration_id != bot {
                return Err(E::SessionOwned);
            }
            history
                .rows
                .entry(req.queue_id.clone())
                .or_default()
                .push(record);
        }
        for changes in history.rows.values_mut() {
            changes.sort_by_key(|c| c.answer.original.version);
        }
        Ok(history)
    }

    pub(in crate::matter::v10) fn version(&self, row: &Row) -> Stored<i64> {
        let mut v = 1_u64;
        let mut rank = 0;
        let mut cancelled = false;
        let mut resumed = None;
        let mut returns = self
            .returns
            .get(&row.delivery_id)
            .into_iter()
            .flatten()
            .peekable();
        let mut advance =
            |v: &mut u64, rank: i64, cancelled: bool, before: Option<u64>| -> Stored<()> {
                while let Some(entry) = returns.peek() {
                    if before.is_some_and(|stop| *v >= stop) {
                        break;
                    }
                    if cancelled
                        || !entry.matches(row, i64::try_from(*v).map_err(|_| E::Invalid)?, rank)
                    {
                        return Err(E::Invalid);
                    }
                    *v = v.checked_add(2).ok_or(E::Invalid)?;
                    returns.next();
                }
                Ok(())
            };
        if let Some(records) = self.rows.get(&row.delivery_id) {
            let digest = material(row)?;
            for record in records {
                let r = &record.answer.original;
                advance(&mut v, rank, cancelled, Some(r.version))?;
                if cancelled
                    || resumed == Some(v)
                    || r.version != v
                    || r.priority_rank != rank
                    || r.seq != row.seq as u64
                    || r.content_sha256 != digest
                    || r.key.target_id != row.target_id
                    || kind(r.key.target_kind) != row.target_kind
                {
                    return Err(E::Invalid);
                }
                match r.key.action {
                    TrayAction::SendNow => rank = record.answer.priority_rank,
                    TrayAction::Cancel | TrayAction::WithdrawToEdit => cancelled = true,
                    TrayAction::ResumeQueue => {
                        // Only a matching return can make this version actionable
                        // again. The claim itself is not a fresh queued version.
                        resumed = Some(v);
                        continue;
                    }
                }
                v += 1;
            }
        }
        advance(&mut v, rank, cancelled, None)?;
        if resumed == Some(v) && !matches!(row.delivery_status, Status::Claimed | Status::Delivered)
        {
            return Err(E::Invalid);
        }
        if rank != row.priority_rank || cancelled != (row.delivery_status == Status::Cancelled) {
            return Err(E::Invalid);
        }
        let queued = i64::try_from(v).map_err(|_| E::Invalid)?;
        let expected = match row.delivery_status {
            Status::Queued | Status::Cancelled => queued,
            Status::Claimed => queued.checked_add(1).ok_or(E::Invalid)?,
            Status::Delivered => queued.checked_add(2).ok_or(E::Invalid)?,
            _ => return Err(E::Invalid),
        };
        if row.version != expected {
            return Err(E::Invalid);
        }
        Ok(queued)
    }

    /// Each revision after the last admission must be explained by a
    /// committed action on that same active turn. Never ignore a gap.
    pub(in crate::matter::v10) fn covers(
        &self,
        base: i64,
        end: i64,
        head: i64,
        epoch: i64,
        turn: &str,
    ) -> bool {
        if base <= 0 || end < base {
            return false;
        }
        let mut changes = self
            .rows
            .values()
            .flatten()
            .filter(|c| {
                let rev = c.answer.original.state_revision;
                rev >= base as u64 && rev < end as u64
            })
            .collect::<Vec<_>>();
        changes.sort_by_key(|c| c.answer.original.state_revision);
        i64::try_from(changes.len()).ok() == Some(end - base)
            && changes.iter().enumerate().all(|(i, c)| {
                let r = &c.answer.original;
                c.head == head
                    && r.active_turn_id.as_deref() == Some(turn)
                    && r.epoch == epoch as u64
                    && r.state_revision == base as u64 + i as u64
                    && c.answer.state_revision == r.state_revision + 1
                    && r.key.action != TrayAction::ResumeQueue
            })
    }
}
