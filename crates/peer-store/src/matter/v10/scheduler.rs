use super::*;
use crate::matter::v11::{has_v11_schema, scheduler::MainChatGuard};
use std::collections::HashSet;
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WorkspaceMode {
    Active,
    Paused,
}
#[derive(Debug)]
pub struct WorkspaceWriterState {
    pub generation: i64,
    pub owner: String,
    pub lease_until: i64,
    pub mode: WorkspaceMode,
    pub projection_seq: i64,
}
pub(super) fn writer(db: &Connection, w: &str) -> Result<Option<WorkspaceWriterState>> {
    Ok(db
        .query_row("SELECT generation,owner,lease_until,mode,projection_seq FROM workspace_writer WHERE workspace_id=?", [w], |r| {
            Ok(WorkspaceWriterState {
                generation: r.get(0)?,
                owner: r.get(1)?,
                lease_until: r.get(2)?,
                mode: if r.get::<_, String>(3)? == "active" {
                    WorkspaceMode::Active
                } else {
                    WorkspaceMode::Paused
                },
                projection_seq: r.get(4)?,
            })
        })
        .optional()?)
}
#[derive(Default)]
pub struct DueScheduleFilter {
    /// A live actor may only discover work for its own unexpired writer.
    pub writer_owner: Option<String>,
    pub sources: Option<Vec<DueKind>>,
    /// The host orchestrates questions and settlements only. Worker-bound
    /// answers and notices must not occupy this scheduler lane.
    pub task_turns_only: bool,
    pub busy_foreground_bots: HashSet<(String, String)>,
    pub busy_background_bots: HashSet<(String, String)>,
    pub open_breaker_bots: HashSet<(String, String)>,
    /// `(workspace_id, due_kind)` pairs temporarily isolated after a single-workspace
    /// scheduler error so other healthy workspaces are never starved behind them.
    pub backed_off_workspaces: HashSet<(String, DueKind)>,
}
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
pub enum DueKind {
    Input,
    InputExpiry,
    Gate,
    GateExpiry,
    ReviewExpiry,
    Mail,
    MailExpiry,
    WorkerAnswer,
    Timeline,
    TimelineExpiry,
    Wait,
    Orphan,
    Probe,
    RunExpiry,
}
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct DueItem {
    pub due_at_ms: i64,
    pub workspace_id: String,
    pub bot_id: String,
    pub kind: DueKind,
    pub key: String,
}
#[derive(Default)]
pub struct DueScheduleSnapshot {
    pub ready_items: Vec<DueItem>,
    pub next_wakeup_at_ms: Option<i64>,
}
#[derive(Debug, Serialize, serde::Deserialize)]
pub struct ClaimedTurnAttempt {
    pub attempt_id: String,
    pub input_id: String,
    pub input_ref: String,
    pub lease_generation: i64,
    pub version: i64,
}
#[derive(Default, Serialize, serde::Deserialize)]
pub struct ReclaimedLeaseSummary {
    pub mail: usize,
    pub inputs: usize,
    pub runs: usize,
}

impl MatterKernelV10 {
    pub fn workspace_writer_state(&self, w: &str) -> Result<Option<WorkspaceWriterState>> {
        writer(&self.db, w)
    }
    pub fn acquire_or_renew_workspace_lease(
        &mut self,
        w: &str,
        owner: &str,
        expected: Option<i64>,
        now: i64,
        ttl: i64,
    ) -> Result<WorkspaceWriterState> {
        if w.is_empty() || owner.is_empty() || ttl <= 0 {
            return Err(Error::Invalid);
        }
        let until = now.checked_add(ttl).ok_or(Error::Invalid)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        version(&tx)?;
        match writer(&tx, w)? {
            None if expected.is_none() => {
                tx.execute(
                    "INSERT INTO workspace_writer VALUES(?,1,?,?,'paused',0)",
                    params![w, owner, until],
                )?;
            }
            Some(s) => {
                let takeover = s.owner != owner || s.lease_until <= now;
                if (takeover || expected.is_some()) && expected != Some(s.generation) {
                    return Err(Error::Fenced);
                }
                if takeover && s.mode == WorkspaceMode::Active {
                    approvals::transfer(&tx, w, owner, now)?;
                }
                one(tx.execute("UPDATE workspace_writer SET owner=?,lease_until=?,generation=generation+? WHERE workspace_id=? AND
            generation=?", params![owner, until, takeover, w, s.generation])?)?;
            }
            _ => return Err(Error::Fenced),
        }
        let s = writer(&tx, w)?.ok_or(Error::Corrupt)?;
        tx.commit()?;
        Ok(s)
    }
    /// Expire only the writer that belongs to this still-held host lease.
    /// A late shutdown callback cannot revoke a successor.
    pub fn release_workspace_writer(&mut self, token: &crate::LeaseToken) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let w = token.workspace_id().map_err(|_| Error::Fenced)?;
        if !token.holds().map_err(|_| Error::Fenced)? {
            return Err(Error::Fenced);
        }
        if let Some(current) = writer(&tx, w)?
            && current.mode == WorkspaceMode::Active
            && current.owner == token.record().host_id
        {
            secondary_reads::revoke(&tx, w, chrono::Utc::now().timestamp_millis())?;
            one(tx.execute("UPDATE workspace_writer SET lease_until=0 WHERE workspace_id=? AND owner=? AND generation=? AND mode='active'",
                params![w,current.owner,current.generation])?)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn set_workspace_mode(
        &mut self,
        w: &str,
        owner: &str,
        g: i64,
        now: i64,
        mode: WorkspaceMode,
    ) -> Result<WorkspaceWriterState> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        version(&tx)?;
        let name = match mode {
            WorkspaceMode::Active => {
                if tx.prepare("SELECT 1 FROM data_migration_markers WHERE workspace_id=? AND state IN ('copying','quarantined')")?.exists([w])? || tx.prepare("SELECT 1 FROM legacy_map WHERE workspace_id=? AND disposition='unknown'")?.exists([w])? {
                    return Err(Error::Unknown);
                }
                if tx.prepare("SELECT 1 FROM legacy_map WHERE workspace_id=?1 AND NOT EXISTS(SELECT 1 FROM data_migration_markers
            WHERE workspace_id=?1 AND migration=10)")?.exists([w])? {
                    return Err(Error::Unknown);
                }
                tx.execute("UPDATE data_migration_markers SET state='active',updated_at=?,revision=revision+1 WHERE
            workspace_id=? AND state='verified'", params![now, w])?;
                "active"
            }
            WorkspaceMode::Paused => {
                secondary_reads::revoke(&tx, w, now)?;
                "paused"
            }
        };
        one(tx.execute("UPDATE workspace_writer SET generation=generation+(mode='paused' AND
            ?1='active'),mode=?1,projection_seq=projection_seq+1 WHERE workspace_id=?2 AND owner=?3 AND
            generation=?4 AND lease_until>?5", params![name, w, owner, g, now])?)?;
        let s = writer(&tx, w)?.ok_or(Error::Corrupt)?;
        tx.commit()?;
        Ok(s)
    }
    pub fn claim_next_due_input(
        &mut self,
        op: Operation,
        l: &str,
        until: i64,
    ) -> Result<Option<ClaimedTurnAttempt>> {
        self.claim_queued_attempt(op, l, until, None)
    }
    pub fn claim_queued_attempt(
        &mut self,
        op: Operation,
        l: &str,
        until: i64,
        expected: Option<&str>,
    ) -> Result<Option<ClaimedTurnAttempt>> {
        let f = op.fence;
        if until <= f.now {
            return Err(Error::Invalid);
        }
        let receipt = self.write_tx(op, "claim_input", None, (l, until,expected), |db| {
            let guard = MainChatGuard::due_input_sql(has_v11_schema(db)?);
            let item = db
                .query_row(
                    &format!("UPDATE turn_attempts SET
            state='preparing',lease_owner=?1,lease_until=?2,lease_generation=lease_generation+1,version=version+1,updated_at=?3
            WHERE attempt_id=(SELECT x.attempt_id FROM turn_attempts x JOIN logical_conversations l
            USING(logical_conversation_id) WHERE l.workspace_id=?4 AND l.logical_conversation_id=?5
            AND x.attempt_kind='foreground' AND x.superseded_by_attempt_id IS NULL
            AND x.state IN ('queued','suspended') AND x.created_at<=?3 AND {guard}
            ORDER BY x.created_at,(SELECT seq FROM timeline_outbox WHERE deterministic_message_id=x.input_ref),x.attempt_id LIMIT 1)
            AND state IN ('queued','suspended') AND (?6 IS NULL OR attempt_id=?6)
            RETURNING attempt_id,input_id,input_ref,lease_generation,version"),
                    params![f.owner, until, f.now, f.workspace, l,expected],
                    |r| {
                        Ok(ClaimedTurnAttempt {
                            attempt_id: r.get(0)?,
                            input_id: r.get(1)?,
                            input_ref: r.get(2)?,
                            lease_generation: r.get(3)?,
                            version: r.get(4)?,
                        })
                    },
                )
                .optional()?;
            if let Some(claim) = &item {
                retry_lineage::check(db, &claim.attempt_id, retry_lineage::Point::Claim)?;
            }
            Ok(serde_json::to_string(&item)?)
        })?;
        Ok(serde_json::from_str(&receipt)?)
    }
    pub fn reclaim_expired_leases_batch(
        &mut self,
        op: Operation,
        limit: usize,
    ) -> Result<ReclaimedLeaseSummary> {
        let f = op.fence;
        let receipt = self.write_tx(op, "reclaim", None, limit, |db| {
            let mut left = limit.min(32);
            let recovered=worker_recovery::recover_unstarted_finalizers(db,f,left)?;
            let mail = recovered + db.execute("UPDATE worker_mailbox SET state='unknown',version=version+1 WHERE rowid IN (SELECT b.rowid FROM
            worker_mailbox b JOIN matter_runs r USING(run_id) WHERE b.state='leased' AND lease_until<=? AND
            scope=? ORDER BY lease_until LIMIT ?)", params![f.now, f.workspace, left-recovered])?;
            left -= mail;
            let ids = db.prepare("SELECT t.attempt_id FROM turn_attempts t JOIN logical_conversations
            USING(logical_conversation_id) WHERE state IN ('running','preparing','parked') AND lease_until<=?1 AND
            workspace_id=?2 ORDER BY lease_until LIMIT ?3")?.query_map(params![f.now,f.workspace,left],|r|r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
            let inputs=ids.len();
            for id in ids {
                let mut d=external_exit::fallback_diagnostic(&id,true)?;
                let state=foreground_effects::interrupted_state(db,&id,&mut d)?;
                one(db.execute("UPDATE turn_attempts SET state=?,retryable=?,lease_owner=NULL,lease_until=NULL,version=version+1,updated_at=?,failure_stage=?,failure_cause_code=?,user_safe_message=?,diagnostic_json=? WHERE attempt_id=?",params![state,state=="failed",f.now,d["failureStage"].as_str(),d["causeCode"].as_str(),d["userSafeMessage"].as_str(),d.to_string(),id])?)?;
            }
            left -= inputs;
            let runs = expire_runs(db,f,left)?;
            Ok(serde_json::to_string(&ReclaimedLeaseSummary {
                mail,
                inputs,
                runs,
            })?)
        })?;
        Ok(serde_json::from_str(&receipt)?)
    }
    pub fn answer_decision_gate(
        &mut self,
        op: Operation,
        gate: &str,
        version: i64,
        answers: &Value,
    ) -> Result<String> {
        self.write_tx(op, "answer_gate", None, (gate, version, answers), |db| {
            gates::answer(db, op.fence, gate,version,answers)?;
            let matter:String=db.query_row("SELECT matter_id FROM decision_gates WHERE gate_id=?",[gate],|r|r.get(0))?;
            db.execute("UPDATE matters SET revision=revision+1,activity_seq=activity_seq+1,changed_at=? WHERE matter_id=?",params![op.fence.now,matter])?;
            db.execute("INSERT INTO matter_activities(activity_id,matter_id,seq,kind,actor_kind,body,payload_json,operation_id,created_at,projection_kind)
                SELECT ?,matter_id,activity_seq,'decision_answered','user','',?,?,?,'answer_gate' FROM matters WHERE matter_id=?",
                params![id(),json!({"gateId":gate}).to_string(),op.key,crate::lease::stamp(op.fence.now).map_err(|_|Error::Invalid)?,matter])?;
            Ok(gate.into())
        })
    }
    pub fn settle_bound_event_wait_with_notice(
        &mut self,
        op: Operation,
        wait: &str,
        r: Run,
        payload: &Value,
    ) -> Result<String> {
        self.write_tx(
            op,
            "wait_notice",
            Some(r.matter),
            (wait, r, payload),
            |db| {
                if !matches!(
                    r.check(db, op.fence.workspace)?.as_str(),
                    "running" | "waiting"
                ) {
                    return Err(Error::Conflict);
                }
                one(db.execute(
                    "UPDATE event_waits SET status='fired',outcome_json=?,updated_at=?,version=version+1 WHERE scope=?
            AND wait_id=? AND matter_id=? AND status='armed'",
                    params![
                        payload.to_string(),
                        crate::lease::stamp(op.fence.now).map_err(|_| Error::Invalid)?,
                        op.fence.workspace,
                        wait,
                        r.matter
                    ],
                )?)?;
                r.mail(db, op, "notice", None, payload)
            },
        )
    }
}

impl MatterKernelV10 {
    pub fn peek_next_due_work(
        &self,
        now: i64,
        filter: &DueScheduleFilter,
    ) -> Result<DueScheduleSnapshot> {
        use DueKind::*;
        let tx = self.db.unchecked_transaction()?;
        version(&tx)?;
        let v11 = has_v11_schema(&tx)?;
        let mut out = DueScheduleSnapshot::default();
        let foreground = json!(filter.busy_foreground_bots).to_string();
        let background = json!(
            filter
                .busy_background_bots
                .union(&filter.open_breaker_bots)
                .collect::<Vec<_>>()
        )
        .to_string();
        let input = "JOIN logical_conversations l USING(logical_conversation_id)";
        let timeline = "JOIN logical_conversations l ON l.logical_conversation_id=x.target_logical_conversation_id";
        let task = "JOIN matters l ON l.matter_id=x.matter_id";
        let ordered = "AND NOT EXISTS(SELECT 1 FROM timeline_outbox prev WHERE prev.target_logical_conversation_id=x.target_logical_conversation_id AND prev.seq<x.seq AND prev.state!='acked')";
        for (kind, table, index, condition, due, join, key) in [
            (Gate,"gate_continuation","gate_due","x.state='pending' AND NOT EXISTS(SELECT 1 FROM worker_mailbox b WHERE b.matter_id=x.matter_id AND b.kind IN ('question','settled') AND b.state='leased') AND NOT EXISTS(SELECT 1 FROM gate_continuation c WHERE c.matter_id=x.matter_id AND c.state='leased')","x.next_due_at",task,"x.gate_id"),
            (GateExpiry,"gate_continuation","gate_expiry","x.state='leased'","x.lease_until",task,"x.gate_id"),
            (ReviewExpiry,"review_leases","review_expiry","x.state='leased'","x.lease_until",task,"x.verifier_id"),
            (
                Input,
                "turn_attempts",
                "input_due",
                "x.attempt_kind='foreground' AND x.superseded_by_attempt_id IS NULL AND x.state IN ('queued','suspended')",
                "x.created_at",
                input,
                "x.logical_conversation_id",
            ),
            (
                InputExpiry,
                "turn_attempts",
                "input_lease",
                "x.state='parked' AND x.lease_until IS NOT NULL",
                "x.lease_until",
                input,
                "x.attempt_id",
            ),
            (
                InputExpiry,
                "turn_attempts",
                "input_lease",
                "x.state='preparing'",
                "x.lease_until",
                input,
                "x.attempt_id",
            ),
            (
                InputExpiry,
                "turn_attempts",
                "input_lease",
                "x.state='running'",
                "x.lease_until",
                input,
                "x.attempt_id",
            ),
            (
                Mail,
                "worker_mailbox",
                "mail_due",
                "x.state='pending'",
                "x.next_due_at",
                task,
                "json_array(x.run_id,x.epoch,x.seq)",
            ),
            (
                WorkerAnswer,"worker_mailbox","mail_due",
                "x.kind='answer' AND x.state='pending' AND l.status='waiting' AND l.waiting_json->>'run'=x.run_id
                 AND EXISTS(SELECT 1 FROM authorized_run_slots r JOIN worker_plan_heads h USING(run_id)
                   JOIN worker_checkpoints c USING(plan_id,run_id) JOIN matter_run_leases b USING(run_id)
                   WHERE r.run_id=x.run_id AND r.epoch=x.epoch AND r.state='waiting' AND b.state='released'
                   AND b.fencing_token=l.waiting_json->>'releasedToken' AND c.version=l.waiting_json->>'checkpointVersion')",
                "x.next_due_at",task,"json_array(x.run_id,x.epoch,x.seq)",
            ),
            (
                MailExpiry,
                "worker_mailbox",
                "mail_expiry",
                "x.state='leased'",
                "x.lease_until",
                task,
                "json_array(x.run_id,x.epoch,x.seq)",
            ),
            (
                Timeline,
                "timeline_outbox",
                "timeline_due",
                "x.state='pending'",
                "x.next_due_at",
                timeline,
                "x.target_logical_conversation_id",
            ),
            (
                TimelineExpiry,
                "timeline_outbox",
                "timeline_expiry",
                "x.state='committed'",
                "x.lease_until",
                timeline,
                "x.target_logical_conversation_id",
            ),
            (
                Wait,
                "event_waits",
                "wait_due",
                "x.status='armed'",
                "x.deadline_at_ms",
                task,
                "x.wait_id",
            ),
            (
                Orphan,
                "matter_orphan_epochs",
                "orphan_due",
                "x.state='pending'",
                "x.due_at_ms",
                task,
                "json_array(x.matter_id,x.epoch)",
            ),
            (
                RunExpiry,
                "matter_run_leases",
                "run_expiry",
                "x.state='active'",
                "x.heartbeat_at_ms+x.ttl_ms",
                task,
                "x.run_id",
            ),
            (
                Probe,
                "model_breakers",
                "probe_due",
                "1",
                "x.probe_at",
                "",
                "json_array(x.provider_ref,x.cause_code,x.generation)",
            ),
        ] {
            if kind==WorkerAnswer && !filter.task_turns_only {continue;}
            if filter
                .sources
                .as_ref()
                .is_some_and(|sources| !sources.contains(&kind))
            {
                continue;
            }
            let (w, b) = if join == task {
                ("l.scope", "l.owner_bot_id")
            } else if join.is_empty() {
                ("x.scope", "''")
            } else {
                ("l.workspace_id", "l.bot_id")
            };
            let extra = if join == timeline {
                ordered
            } else if kind == Mail && filter.task_turns_only {
                "AND x.kind IN ('question','settled') AND l.status!='cancelled' AND EXISTS(
                   SELECT 1 FROM authorized_run_slots a WHERE a.run_id=x.run_id AND a.epoch=x.epoch AND
                   ((x.kind='question' AND a.state='waiting') OR (x.kind='settled' AND a.state='settled')))
                 AND NOT EXISTS(SELECT 1 FROM worker_mailbox b WHERE b.matter_id=x.matter_id AND b.kind IN ('question','settled') AND b.state='leased') AND NOT EXISTS(SELECT 1 FROM gate_continuation c WHERE c.matter_id=x.matter_id AND c.state='leased')"
            } else {
                ""
            };
            // SQLite sorts NULL first. An indexed committed head without a
            // lease is immediately recoverable after a crash before ack.
            let deadline = if kind == TimelineExpiry {
                String::new()
            } else {
                format!("AND {due} IS NOT NULL")
            };
            let guard = match kind {
                Input => MainChatGuard::due_input_sql(v11),
                Gate => MainChatGuard::Gate.sql(v11),
                Mail => MainChatGuard::mail_sql("x",v11),
                _ => "1".to_owned(),
            };
            let sql = format!("SELECT {due},{w},{b},{key} FROM {table} x INDEXED BY {index} {join} JOIN workspace_writer s ON
            s.workspace_id={w} WHERE {condition} {deadline} AND s.mode='active' AND (?2 IS NULL OR (s.owner=?2 AND s.lease_until>?3)) {extra} AND {guard} AND
            json_array({w},{b}) NOT IN (SELECT value FROM json_each(?1)) AND {w} NOT IN (SELECT value FROM json_each(?4)) ORDER BY {due} LIMIT 1");
            let skip = match kind {
                Input => foreground.as_str(),
                Mail | Gate => background.as_str(),
                _ => "[]",
            };
            let backed_off_ws = json!(
                filter
                    .backed_off_workspaces
                    .iter()
                    .filter(|(_, k)| *k == kind)
                    .map(|(ws, _)| ws.as_str())
                    .collect::<Vec<_>>()
            )
            .to_string();
            if let Some(item) = tx
                .prepare_cached(&sql)?
                .query_row(params![skip, filter.writer_owner, now, backed_off_ws], |r| {
                    Ok(DueItem {
                        due_at_ms: r.get::<_, Option<i64>>(0)?.unwrap_or(now),
                        workspace_id: r.get(1)?,
                        bot_id: r.get(2)?,
                        kind,
                        key: r.get(3)?,
                    })
                })
                .optional()?
            {
                let t = item.due_at_ms;
                if t <= now {
                    out.ready_items.push(item)
                } else {
                    out.next_wakeup_at_ms = Some(out.next_wakeup_at_ms.unwrap_or(t).min(t))
                }
            }
        }
        out.ready_items.sort();
        Ok(out)
    }
}

impl MatterKernelV10 {
    /// Resolve the scheduler's exact tuple again in the claim transaction.
    /// A notice or answer with an earlier due time cannot be substituted.
    pub fn claim_task_turn(
        &mut self,
        op: Operation,
        bot: &str,
        key: &str,
        until: i64,
    ) -> Result<TaskTurnContextSnapshot> {
        let (run, epoch, seq): (String, i64, i64) = serde_json::from_str(key)?;
        let f = op.fence;
        if until <= f.now {
            return Err(Error::Invalid);
        }
        let matter: String = self.db.query_row(
            "SELECT r.matter_id FROM authorized_run_slots r JOIN matters m USING(scope,matter_id)
            WHERE r.scope=? AND r.run_id=? AND r.epoch=? AND m.owner_bot_id=?",
            params![f.workspace, run, epoch, bot],
            |r| r.get(0),
        )?;
        self.write_tx(op,"claim_task_turn",Some(&matter),(bot,key,until),|db|{
            let guard = MainChatGuard::mail_sql("worker_mailbox",has_v11_schema(db)?);
            let kind:String=db.query_row(&format!("UPDATE worker_mailbox SET state='leased',lease_owner=?1,lease_until=?2,
                lease_generation=lease_generation+1,version=version+1,attempts=attempts+1
                WHERE run_id=?3 AND epoch=?4 AND seq=?5 AND matter_id=?6 AND state='pending' AND next_due_at<=?7
                AND EXISTS(SELECT 1 FROM authorized_run_slots r JOIN matters l USING(scope,matter_id)
                  WHERE r.scope=?8 AND r.run_id=?3 AND r.epoch=?4 AND l.owner_bot_id=?9 AND l.status!='cancelled'
                  AND {guard}
                  AND ((worker_mailbox.kind='question' AND r.state='waiting') OR (worker_mailbox.kind='settled' AND r.state='settled')))
                AND NOT EXISTS(SELECT 1 FROM worker_mailbox b WHERE b.matter_id=?6 AND b.kind IN ('question','settled') AND b.state='leased')
                AND NOT EXISTS(SELECT 1 FROM gate_continuation c WHERE c.matter_id=?6 AND c.state='leased') RETURNING kind"),params![f.owner,until,run,epoch,seq,matter,f.now,f.workspace,bot],|r|r.get(0)).optional()?.ok_or(Error::Conflict)?;
            if kind=="settled" {
                one(db.execute("UPDATE matter_results SET finalization_status='running',version=version+1
                  WHERE workspace_id=? AND matter_id=? AND run_id=? AND epoch=? AND finalization_status IN ('pending','failed','running')",params![f.workspace,matter,run,epoch])?)?;
            }
            Ok(kind)
        })?;
        self.read_task_turn_context(f.workspace, &matter, &run, epoch, Some(seq), 0)
    }
}

pub(crate) fn expire_runs(db: &Connection, f: Fence, limit: usize) -> Result<usize> {
    let stamp = crate::lease::stamp(f.now).map_err(|_| Error::Invalid)?;
    let expired = db
        .prepare(
            "UPDATE matter_run_leases SET state='expired',updated_at=? WHERE run_id IN (
        SELECT b.run_id FROM matter_run_leases b JOIN matters m USING(matter_id)
        WHERE b.state='active' AND b.heartbeat_at_ms+b.ttl_ms<=? AND m.scope=?
        ORDER BY b.heartbeat_at_ms+b.ttl_ms,b.run_id LIMIT ?)
        RETURNING run_id,matter_id,follow_up_epoch,fencing_token",
        )?
        .query_map(params![stamp, f.now, f.workspace, limit], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (run, matter, epoch, token) in &expired {
        let key = format!("lease-expired:{run}:{epoch}:{token}");
        if let Some(version)=db.query_row("SELECT version FROM authorized_run_slots WHERE scope=? AND matter_id=? AND run_id=? AND epoch=? AND execution_mode='read_only' AND state IN ('running','waiting','stopping')",params![f.workspace,matter,run,epoch],|r|r.get(0)).optional()?
        && worker_recovery::interrupt_reader(db,Operation{fence:f,key:&key},Run{matter,run,epoch:*epoch,version},"run_lease_expired")?.is_some(){continue}
        if db.execute("UPDATE matter_runs SET state='effect_unknown',version=version+1
            WHERE scope=? AND matter_id=? AND run_id=? AND epoch=? AND state IN ('running','waiting','stopping')",params![f.workspace,matter,run,epoch])?==0 {continue}
        termination::notify_unknown(db, f, matter, run)?;
        one(db.execute(
            "UPDATE matters SET activity_seq=activity_seq+1 WHERE matter_id=? AND scope=?",
            params![matter, f.workspace],
        )?)?;
        let payload = json!({"reason":"run_lease_expired","runId":run,"fencingToken":token});
        one(db.execute("INSERT INTO matter_activities(activity_id,matter_id,seq,kind,actor_kind,body,payload_json,operation_id,created_at,projection_kind)
            SELECT ?,matter_id,activity_seq,'status_changed','host','',?,?,?,'execution_unknown' FROM matters WHERE matter_id=?",
            params![id(),payload.to_string(),key,stamp,matter])?)?;
    }
    Ok(expired.len())
}
