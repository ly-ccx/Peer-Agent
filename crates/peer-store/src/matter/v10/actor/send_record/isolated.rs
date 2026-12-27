//! No caller-supplied database path, no migration hook. The analogue of
//! registration/approval here is the explicitly seeded synthetic authority.
//! This cannot grant an actual engine permission to deliver anything.
use super::*;
use crate::matter::v10::{Fence, MatterKernelV10};
use crate::matter::v11::*;
use rusqlite::OpenFlags;
use std::sync::{Arc, mpsc};

const KIND: DeliveryTargetKind = DeliveryTargetKind::MainChat;

struct Fixture {
    actor: Arc<MatterActor>,
    logical: String,
    signature: String,
    _home: tempfile::TempDir,
}

impl Fixture {
    fn fresh() -> Self {
        let home = tempfile::tempdir().unwrap();
        let mut kernel = MatterKernelV10::open_live(home.path()).unwrap();
        let logical = kernel.initialize_workspace(
            Fence { workspace: "w", owner: "host", generation: 1, now: 1000 },
            600_000, "bot",
        ).unwrap();
        drop(kernel);
        let actor = MatterActor::open(home.path()).unwrap();
        actor.set_slot_phase(
            "w".into(), KIND, logical.clone(), ExecutionSlotPhase::StreamingOrTools,
            Some("turn".into()), Some(true), Some(QueueDrainPolicy::Auto), None,
            Some("epoch".into()), DeliveryEngineKind::Codex, true, 1100,
        ).unwrap();
        let signature = actor.write(Durability::Strong, |db| {
            db.execute_batch(include_str!("isolated.sql")).map_err(ActorError::from_sql)?;
            Ok((schema_signature(db).map_err(ActorError::from_kernel)?, false))
        }).unwrap();
        Self { actor, logical, signature, _home: home }
    }

    fn input(&self, id: &str) -> EnqueueDeliveryCmd {
        EnqueueDeliveryCmd {
            delivery_id: id.into(), scope: "w".into(), target_kind: KIND,
            target_id: self.logical.clone(), matter_id: None, run_id: None,
            session_id: Some(self.logical.clone()), sender_kind: DeliverySenderKind::User,
            sender_ref: "owner:desktop".into(), intent: DeliveryIntent::Followup,
            body_text: format!("  {id} 中文\n"), attachments_json: "[]".into(),
            engine_kind: DeliveryEngineKind::Codex, supports_mid_turn_steer: true,
            ack_unknown_risk: false, interrupt_requested: false, write_mode: false,
            claim_owner: "main_chat:epoch".into(), claim_ttl_ms: 120_000, now_ms: 1200,
        }
    }

    fn cold(&self, op: &str, principal: &str) -> Result<(QueueMeasure, QueueMeasure)> {
        let db = Connection::open_with_flags(self.actor.db_path(),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW)?;
        let tx = db.unchecked_transaction()?;
        if schema_signature(&tx)? != self.signature || principal != "owner:desktop" {
            return Err(Error::Fenced);
        }
        let original = lookup(&tx, op, principal, &self.logical)?;
        let current = measure(&tx, "w", KIND, &self.logical)?;
        tx.commit()?;
        Ok((original, current))
    }
}

fn lookup(db: &Connection, op: &str, principal: &str, target: &str) -> Result<QueueMeasure> {
    db.query_row("SELECT s.revision,s.queued FROM send_stage s JOIN send_operation o USING(scope,op)
         WHERE o.scope='w' AND o.op=? AND o.principal=? AND o.target=? AND o.kind='main_chat'
         AND o.registration='bot' AND s.stage=0",
         params![op,principal,target],
         |r| Ok(QueueMeasure { state_revision: r.get(0)?, queued: r.get(1)? }))
        .optional()?.ok_or(Error::Fenced)
}

fn remember_member(db: &Connection, op: &str, index: i64, row: &WorkerDeliveryRow) -> Result<()> {
    let digest = body_sha256_hex(&serde_json::to_string(&(&row.body_text, &row.attachments_json))?);
    if body_sha256_hex(&row.body_text) != row.body_sha256 {
        return Err(Error::Corrupt);
    }
    // A queued body is mutable. Store one original per content version and
    // reference that version from subsequent claims and coalescing operations.
    let prior: Option<i64> = db.query_row("SELECT content_version FROM send_content
        WHERE delivery=? AND digest=? AND body=? AND attachments=? ORDER BY content_version DESC LIMIT 1",
        params![row.delivery_id,digest,row.body_text,row.attachments_json], |r| r.get(0)).optional()?;
    if prior.is_none() {
        db.execute("INSERT INTO send_content VALUES(?,?,?,?,?)",
            params![row.delivery_id,row.version,row.body_text,row.attachments_json,digest])?;
    }
    db.execute("INSERT INTO send_member VALUES('w',?,?,?,?,?,?,?)",
        params![op,index,row.delivery_id,row.version,prior.unwrap_or(row.version),row.priority_rank,row.seq])?;
    Ok(())
}

fn stage(db: &Connection, op: &str, seq: i64, row: &WorkerDeliveryRow) -> Result<QueueMeasure> {
    let count = measure(db, &row.scope, row.target_kind, &row.target_id)?;
    let slot = read_scheduler_slot(db, &row.scope, row.target_kind, &row.target_id)?;
    db.execute("INSERT INTO send_stage VALUES('w',?,?,?,?,?,?,?,?,?,?)",
        params![op,seq,row.delivery_id,row.version,row.delivery_status.as_str(),
            row.delivery_mode.map(|m| m.as_str()),count.state_revision,count.queued,
            slot.slot_phase.as_str(),slot.drain_policy.as_str()])?;
    Ok(count)
}

fn authorize(db: &Connection, target: &str, now: i64) -> Result<()> {
    Fence { workspace: "w", owner: "host", generation: 1, now }.check(db)?;
    if !db.prepare("SELECT 1 FROM logical_conversations WHERE workspace_id='w'
        AND bot_id='bot' AND logical_conversation_id=?")?.exists([target])? {
        return Err(Error::Fenced);
    }
    Ok(())
}

fn begin(db: &Connection, op: &str, target: &str, method: &str, digest: &str,
         expected: i64, capacity: Option<(u64, u64)>) -> Result<Option<QueueMeasure>> {
    authorize(db, target, 1200)?;
    if db.prepare("SELECT 1 FROM send_operation WHERE scope='w' AND op=?")?.exists([op])? {
        if !db.prepare("SELECT 1 FROM send_operation WHERE scope='w' AND op=? AND method=?
             AND request_digest=? AND expected_revision=? AND authority='grant' AND registration='bot'")?
            .exists(params![op,method,digest,expected])? {
            return Err(Error::OperationConflict);
        }
        return lookup(db, op, "owner:desktop", target).map(Some);
    }
    // The fixture supplies the measured available bytes and required peak
    // (including settlement reserve). Missing evidence never means unlimited.
    if !matches!(capacity, Some((free, required)) if required > 0 && free >= required)
        || measure(db, "w", KIND, target)?.state_revision != expected
        || get_delivery_by_id(db, op)?.is_some()
        || db.prepare("SELECT 1 FROM input_admissions WHERE input_id=?")?.exists([op])?
    {
        return Err(Error::Fenced);
    }
    db.execute("INSERT INTO send_operation VALUES('w',?,'owner:desktop','bot','main_chat',
        ?,?,?,?,'grant','host',1)", params![op,target,method,digest,expected])?;
    Ok(None)
}

fn admit(db: &Connection, c: &EnqueueDeliveryCmd, expected: i64, capacity: Option<(u64,u64)>) -> Result<QueueMeasure> {
    if c.scope != "w" || c.sender_ref != "owner:desktop" || c.target_kind != KIND
        || c.sender_kind != DeliverySenderKind::User || c.delivery_id.trim().is_empty()
    {
        return Err(Error::Fenced);
    }
    let digest = body_sha256_hex(&serde_json::to_string(&(
        &c.scope,c.target_kind,&c.target_id,&c.matter_id,&c.run_id,&c.session_id,c.sender_kind,
        &c.sender_ref,c.intent,&c.body_text,&c.attachments_json,c.engine_kind,
        c.supports_mid_turn_steer,c.ack_unknown_risk,c.interrupt_requested,c.write_mode,
    ))?);
    if let Some(old) = begin(db, &c.delivery_id, &c.target_id, "worker.delivery.send", &digest, expected, capacity)? {
        return Ok(old);
    }
    let row = match admit_main_chat_delivery(db, c, true)? {
        EnqueueDeliveryOutcome::QueuedForNextTurn { row, .. }
        | EnqueueDeliveryOutcome::QueuedTurnBoundary { row, .. }
        | EnqueueDeliveryOutcome::SteerLiveTicket { row, .. } => row,
        _ => return Err(Error::Conflict),
    };
    remember_member(db, &c.delivery_id, 0, &row)?;
    stage(db, &c.delivery_id, 0, &row)
}

fn write<T: Send + 'static>(actor: &MatterActor, f: impl FnOnce(&Connection) -> Result<T> + Send + 'static)
    -> std::result::Result<T, ActorError> {
    actor.write(Durability::Strong, move |db| Ok((f(db).map_err(ActorError::from_kernel)?,false)))
}

#[test]
fn batch_records_survive_lost_replies_and_preserve_original_counts() {
    use super::super::{ActorCmd, WriteBox};
    for size in [1_u32, 2, 16] {
        let f = Fixture::fresh();
        let first = write(&f.actor, {
            let target = f.logical.clone();
            move |db| measure(db, "w", KIND, &target)
        }).unwrap();
        let before = f.actor.stats();
        f.actor.with_writer(None, |_| {
            for i in 0..size {
                let mut c = f.input(&format!("q{i}"));
                c.attachments_json = r#"[{"name":"a","extra":{"array":[1,null,{"k":"👩‍💻"}]}}]"#.into();
                let (reply, dropped) = mpsc::sync_channel(1);
                drop(dropped);
                let op: WriteBox = Box::new(move |db| {
                    let result = admit(db, &c, first.state_revision + i64::from(i), Some((2,1)))
                        .map_err(ActorError::from_kernel)?;
                    Ok((Box::new(result), false))
                });
                f.actor.tx.send(ActorCmd::Write { durability: Durability::Strong, op, reply }).unwrap();
            }
            Ok(((), false))
        }).unwrap();
        f.actor.with_writer(None, |_| Ok(((), false))).unwrap();
        f.actor.shutdown();
        assert_eq!(f.actor.stats().batches_committed, before.batches_committed + 1);
        for i in 0..size {
            let (original, current) = f.cold(&format!("q{i}"), "owner:desktop").unwrap();
            assert_eq!(original.queued, i + 1);
            assert_eq!(original.state_revision, first.state_revision + i64::from(i) + 1);
            assert_eq!(current.queued, size);
        }
        assert!(f.cold("q0", "other").is_err());
    }
}
