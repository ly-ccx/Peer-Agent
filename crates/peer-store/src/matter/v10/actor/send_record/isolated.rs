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

    fn cold_stage(&self, op: &str, stage: i64) -> Result<QueueMeasure> {
        let db = Connection::open_with_flags(self.actor.db_path(),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW)?;
        let tx = db.unchecked_transaction()?;
        if schema_signature(&tx)? != self.signature {
            return Err(Error::Fenced);
        }
        let m = lookup_stage(&tx, op, "owner:desktop", &self.logical, stage)?;
        tx.commit()?;
        Ok(m)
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
    lookup_stage(db, op, principal, target, 0)
}

fn lookup_stage(db: &Connection, op: &str, principal: &str, target: &str, stage: i64) -> Result<QueueMeasure> {
    db.query_row("SELECT s.revision,s.queued FROM send_stage s JOIN send_operation o USING(scope,op)
         WHERE o.scope='w' AND o.op=? AND o.principal=? AND o.target=? AND o.kind='main_chat'
         AND o.registration='bot' AND s.stage=?",
         params![op,principal,target,stage],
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

fn combine(db: &Connection, target: &str, expected: i64, members: &[(String, i64)]) -> Result<QueueMeasure> {
    let digest = body_sha256_hex(&serde_json::to_string(members)?);
    if let Some(old) = begin(db, "all", target, "sendAll", &digest, expected, Some((2,1)))? {
        return Ok(old);
    }
    let queued = list_queued_deliveries(db, "w", KIND, target)?;
    if members.is_empty() || !queued.iter().map(|r| (&r.delivery_id,r.version))
        .eq(members.iter().map(|(id,v)| (id,*v))) {
        return Err(Error::Conflict);
    }
    for (index, item) in queued.iter().enumerate() {
        // This fixture has no blob authority. Never silently strip a member.
        if item.sender_ref != "owner:desktop" || item.attachments_json != "[]" {
            return Err(Error::Fenced);
        }
        remember_member(db, "all", i64::try_from(index).map_err(|_| Error::Invalid)?, item)?;
    }
    let QueueActionOutcome::Applied { affected: Some(row), .. } = apply_queue_action(db, &QueueActionCmd {
        scope: "w".into(), target_id: target.into(), target_kind: KIND,
        claim_owner: "main_chat:epoch".into(), claim_ttl_ms: 120_000, now_ms: 1300,
        action: QueueActionKind::SendAll { coalesced_delivery_id: "all".into(),
            sender_ref: "owner:desktop".into(), interrupt_current: false },
    })? else {
        return Err(Error::Conflict);
    };
    stage(db, "all", 0, &row)
}

// The winner is moved into the consumer, never serialized or returned by lookup.
struct Issued {
    ticket: WorkerDeliveryRow,
    dispatch: String,
    receiver: String,
    op: String,
}
struct Consumed(Issued);

fn eligible(db: &Connection, op: &str, now: i64) -> Result<WorkerDeliveryRow> {
    let key: String = db.query_row("SELECT s.delivery FROM send_operation o JOIN send_stage s USING(scope,op)
        JOIN worker_deliveries d ON d.delivery_id=s.delivery AND d.scope=o.scope AND d.target_id=o.target
        JOIN worker_delivery_heads h ON h.scope=o.scope AND h.target_kind=o.kind AND h.target_id=o.target
        JOIN worker_scheduler_slots t ON t.scope=o.scope AND t.target_kind=o.kind AND t.target_id=o.target
        WHERE o.scope='w' AND o.op=? AND o.registration='bot' AND o.principal='owner:desktop'
        AND o.owner='host' AND o.generation=1 AND o.authority='grant'
        AND s.stage=0 AND s.status='claimed' AND s.mode='steered_live' AND s.row_version=d.version
        AND d.claim_owner='main_chat:epoch' AND d.claim_lease_until>? AND d.delivery_status='claimed'
        AND d.target_epoch=h.current_epoch AND h.active_turn_id='turn' AND t.active_turn_id=h.active_turn_id
        AND h.state='running' AND h.pending_approval=0 AND t.slot_phase='streaming_or_tools'
        AND h.engine_kind='codex' AND h.supports_mid_turn_steer=1 AND t.owner_epoch='epoch'
        AND t.drain_policy='auto' AND d.attachments_json='[]'",
        params![op,now], |r| r.get(0)).optional()?.ok_or(Error::Fenced)?;
    let row = get_delivery_by_id(db, &key)?.ok_or(Error::Corrupt)?;
    authorize(db, &row.target_id, now)?;
    Ok(row)
}

fn issue(db: &Connection, op: &str, dispatch: &str) -> Result<Issued> {
    let ticket = eligible(db, op, 1400)?;
    let receiver = "synthetic:codex:thread:turn:connection-1";
    db.execute("INSERT INTO send_command(dispatch,scope,op,attempt,receiver,turn,ticket,
        claim_version,claim_owner,lease_until,epoch) VALUES(?,'w',?,?,?,'turn',?,?,?,?,?)",
        params![dispatch,op,format!("attempt-{op}"),receiver,ticket.delivery_id,ticket.version,
                ticket.claim_owner,ticket.claim_lease_until,ticket.target_epoch])?;
    Ok(Issued { ticket, dispatch: dispatch.into(), receiver: receiver.into(), op: op.into() })
}

fn consume(db: &Connection, issued: Issued) -> Result<Consumed> {
    if eligible(db, &issued.op, 1500)? != issued.ticket || db.execute(
        "UPDATE send_command SET consumed=1 WHERE dispatch=? AND receiver=? AND scope='w' AND op=?
         AND turn='turn' AND consumed=0 AND confirmation IS NULL AND ticket=? AND claim_version=?",
        params![issued.dispatch,issued.receiver,issued.op,issued.ticket.delivery_id,issued.ticket.version])? != 1 {
        return Err(Error::Fenced);
    }
    Ok(Consumed(issued))
}

fn accepted(db: &Connection, Consumed(c): Consumed, confirmation: &str) -> Result<QueueMeasure> {
    if eligible(db, &c.op, 1600)? != c.ticket || confirmation != c.dispatch || db.execute(
        "UPDATE send_command SET confirmation=? WHERE dispatch=? AND receiver=? AND op=? AND scope='w'
        AND consumed=1 AND confirmation IS NULL AND ticket=? AND claim_version=? AND epoch=?
        AND turn='turn' AND claim_owner=? AND lease_until=?",
        params![confirmation,c.dispatch,c.receiver,c.op,c.ticket.delivery_id,c.ticket.version,
            c.ticket.target_epoch,c.ticket.claim_owner,c.ticket.claim_lease_until])? != 1 {
        return Err(Error::Fenced);
    }
    settle_steer(db, &c.ticket, Some("turn"), SteerReceipt::Accepted, 1600)?;
    let row = get_delivery_by_id(db, &c.ticket.delivery_id)?.ok_or(Error::Corrupt)?;
    stage(db, &c.op, 1, &row)
}

// Only the isolated writer owns the whole history, including the only possible
// signer. Reject direct reuse of this proof on a legacy ticket or handed-off input.
fn never_issued(db: &Connection, op: &str) -> Result<QueueMeasure> {
    let ticket = eligible(db, op, 1600)?;
    if db.prepare("SELECT 1 FROM send_command c WHERE c.scope='w' AND (c.op=? OR c.ticket=?
        OR c.ticket IN (SELECT delivery FROM send_member WHERE scope='w' AND op=?))
        UNION ALL SELECT 1 FROM input_admissions WHERE input_id=? OR input_id IN
        (SELECT delivery FROM send_member WHERE scope='w' AND op=?)")?
        .exists(params![op,ticket.delivery_id,op,ticket.delivery_id,op])? {
        return Err(Error::Fenced);
    }
    settle_steer(db, &ticket, Some("turn"), SteerReceipt::NotDispatched, 1600)?;
    let row = get_delivery_by_id(db, &ticket.delivery_id)?.ok_or(Error::Corrupt)?;
    stage(db, op, 1, &row)
}

#[test]
fn concurrent_claims_leave_one_receiver_and_lost_confirmation_cannot_requeue() {
    let f = Fixture::fresh();
    let mut c = f.input("live");
    c.intent = DeliveryIntent::Steer;
    let original = write(&f.actor, move |db| admit(db, &c, 1, Some((2,1)))).unwrap();
    assert_eq!(original.queued, 0);
    let winners = std::thread::scope(|scope| {
        let calls: Vec<_> = ["d1","d2"].into_iter().map(|id| {
            let actor = &f.actor;
            scope.spawn(move || write(actor, move |db| issue(db, "live", id)))
        }).collect();
        calls.into_iter().filter_map(|j| j.join().unwrap().ok()).collect::<Vec<_>>()
    });
    assert_eq!(winners.len(), 1);
    let winner = winners.into_iter().next().unwrap();
    let reply = winner.dispatch.clone();
    let consumed = write(&f.actor, move |db| consume(db, winner)).unwrap();
    assert!(write(&f.actor, |db| never_issued(db, "live")).is_err());
    assert!(write(&f.actor, |db| issue(db, "live", "d3")).is_err());
    assert_eq!(f.cold("live","owner:desktop").unwrap(), (original, original));
    let settled = write(&f.actor, move |db| accepted(db, consumed, &reply)).unwrap();
    assert_eq!(settled.queued, 0);
    assert_eq!(settled.state_revision, original.state_revision + 1);
    assert_eq!(f.cold("live","owner:desktop").unwrap(), (original, settled));
}

#[test]
fn ordered_members_survive_negative_settlement_replay_and_successor() {
    let f = Fixture::fresh();
    let a = f.input("a");
    let b = f.input("b");
    let first = write(&f.actor, move |db| admit(db, &a, 1, Some((2,1)))).unwrap();
    let second = write(&f.actor, move |db| admit(db, &b, first.state_revision, Some((2,1)))).unwrap();
    let target = f.logical.clone();
    let all = move |db: &Connection, reverse| {
        let mut members = [("a".into(),1), ("b".into(),1)];
        if reverse { members.reverse(); }
        combine(db, &target, second.state_revision, &members)
    };
    let wrong = all.clone();
    assert!(write(&f.actor, move |db| wrong(db,true)).is_err());
    let right = all.clone();
    let claim = write(&f.actor, move |db| right(db,false)).unwrap();
    assert_eq!(claim.queued, 0);
    let settled = write(&f.actor, |db| never_issued(db, "all")).unwrap();
    assert_eq!(settled.queued, 1);
    assert!(write(&f.actor, |db| never_issued(db, "all")).is_err());
    let next = f.input("next");
    let new = write(&f.actor, move |db| admit(db, &next, settled.state_revision, Some((2,1)))).unwrap();
    assert_eq!(new.queued, 2);
    assert_eq!(write(&f.actor, move |db| all(db,false)).unwrap(), claim);
    assert_eq!(f.cold("all","owner:desktop").unwrap(), (claim,new));
}

#[test]
fn insufficient_capacity_and_changed_material_do_not_mutate_the_first_receipt() {
    let f = Fixture::fresh();
    for space in [None,Some((1,2))] {
        let cmd = f.input("key");
        assert!(write(&f.actor, move |db| admit(db, &cmd, 1, space)).is_err());
    }
    let c = f.input("key");
    let original = write(&f.actor, move |db| admit(db, &c, 1, Some((2,1)))).unwrap();
    let mut different = f.input("key");
    different.attachments_json = r#"[{"id":"changed"}]"#.into();
    assert!(write(&f.actor, move |db| admit(db, &different, 1, None)).is_err());
    let same = f.input("key");
    assert_eq!(write(&f.actor, move |db| admit(db, &same, 1, None)).unwrap(), original);
    assert_eq!(f.cold("key","owner:desktop").unwrap(), (original,original));
}

fn send_now(
    db: &Connection, target: &str, op: &str, row_id: &str, version: i64, expected: i64,
) -> Result<QueueMeasure> {
    let digest = body_sha256_hex(&serde_json::to_string(&(row_id, version, "turn", false))?);
    if let Some(original) = begin(db, op, target, "sendNow", &digest, expected, Some((2, 1)))? {
        return Ok(original);
    }
    let row = get_delivery_by_id(db, row_id)?.ok_or(Error::Conflict)?;
    if row.version != version || row.scope != "w" || row.target_id != target
        || row.target_kind != KIND || row.sender_ref != "owner:desktop"
        || row.delivery_status != DeliveryStatus::Queued || row.attachments_json != "[]"
    {
        return Err(Error::Fenced);
    }
    remember_member(db, op, 0, &row)?;
    let QueueActionOutcome::Applied {
        affected: Some(claim), steer_live_ticket: true, expected_turn_id, ..
    } = apply_queue_action(db, &QueueActionCmd {
        scope: "w".into(), target_kind: KIND, target_id: target.into(),
        claim_owner: "main_chat:epoch".into(), claim_ttl_ms: 120_000, now_ms: 1300,
        action: QueueActionKind::SendNow {
            delivery_id: row_id.into(), expected_version: version, interrupt_current: false,
        },
    })? else {
        return Err(Error::Conflict);
    };
    if expected_turn_id.as_deref() != Some("turn") {
        return Err(Error::Fenced);
    }
    stage(db, op, 0, &claim)
}

#[test]
fn original_send_now_and_combined_negative_answers_are_distinct_from_claims() {
    for combined in [false, true] {
        let f = Fixture::fresh();
        // Active writer, original turn and complete membership. Advance the
        // slot once before the two inputs, matching the historical comparison.
        f.actor.set_slot_phase(
            "w".into(), KIND, f.logical.clone(), ExecutionSlotPhase::StreamingOrTools,
            Some("turn".into()), Some(true), Some(QueueDrainPolicy::Auto), None,
            Some("epoch".into()), DeliveryEngineKind::Codex, true, 1150,
        ).unwrap();
        for (id, expected) in [("a", 2), ("b", 3)] {
            let c = f.input(id);
            write(&f.actor, move |db| admit(db, &c, expected, Some((2, 1)))).unwrap();
        }
        let target = f.logical.clone();
        let op = if combined { "all" } else { "now" };
        let claim = write(&f.actor, move |db| {
            if combined {
                combine(db, &target, 4, &[("a".into(), 1), ("b".into(), 1)])
            } else {
                send_now(db, &target, op, "a", 1, 4)
            }
        }).unwrap();
        assert_eq!((claim.queued, claim.state_revision), if combined { (0, 5) } else { (1, 5) });
        let answer = write(&f.actor, move |db| never_issued(db, op)).unwrap();
        assert_eq!((answer.queued, answer.state_revision), if combined { (1, 6) } else { (2, 6) });
        assert_eq!(f.cold(op, "owner:desktop").unwrap(), (claim, answer));
        let id = if combined { "all" } else { "a" };
        let row = write(&f.actor, move |db| get_delivery_by_id(db, id)).unwrap().unwrap();
        assert_eq!(row.delivery_status, DeliveryStatus::Queued);
        assert_eq!(row.version, if combined { 2 } else { 3 });
        assert!(write(&f.actor, move |db| never_issued(db, op)).is_err());
        assert!(write(&f.actor, move |db| issue(db, op, "late")).is_err());
    }
}

#[test]
fn switched_turn_and_missing_authority_never_dispatch_or_settle_the_original() {
    let f = Fixture::fresh();
    let mut c = f.input("pending");
    c.intent = DeliveryIntent::Steer;
    let claim = write(&f.actor, move |db| admit(db, &c, 1, Some((2, 1)))).unwrap();
    let issued = write(&f.actor, |db| issue(db, "pending", "d")).unwrap();
    f.actor.set_slot_phase(
        "w".into(), KIND, f.logical.clone(), ExecutionSlotPhase::StreamingOrTools,
        Some("successor".into()), Some(false), Some(QueueDrainPolicy::Auto), None,
        Some("epoch".into()), DeliveryEngineKind::Codex, true, 1450,
    ).unwrap();
    assert!(write(&f.actor, move |db| consume(db, issued)).is_err());
    assert!(write(&f.actor, |db| never_issued(db, "pending")).is_err());
    assert!(f.cold("pending", "another-principal").is_err());
    assert_eq!(f.cold("pending", "owner:desktop").unwrap().0, claim);
    assert_eq!(write(&f.actor, |db| get_delivery_by_id(db, "pending")).unwrap()
        .unwrap().delivery_status, DeliveryStatus::Claimed);
}

#[test]
fn original_requeue_answer_survives_successor_and_late_replay() {
    let f = Fixture::fresh();
    let q = f.input("q0");
    let first = write(&f.actor, move |db| admit(db, &q, 1, Some((2, 1)))).unwrap();
    let mut b = f.input("original");
    b.intent = DeliveryIntent::Steer;
    let retry = b.clone();
    let claimed = write(&f.actor, move |db| admit(db, &b, first.state_revision, Some((2, 1)))).unwrap();
    assert_eq!(claimed.queued, 1);
    let settled = write(&f.actor, |db| never_issued(db, "original")).unwrap();
    assert_eq!((settled.queued, settled.state_revision), (2, first.state_revision + 2));
    let row = write(&f.actor, |db| get_delivery_by_id(db, "original")).unwrap().unwrap();
    assert_eq!(row.delivery_status, DeliveryStatus::Queued);
    assert_eq!(row.version, 2);
    assert_eq!(row.delivery_mode, Some(DeliveryMode::ResumedInPlace));
    assert!(row.claim_owner.is_none() && row.claim_lease_until.is_none());
    let next = f.input("successor");
    let now = write(&f.actor, move |db| admit(db, &next, settled.state_revision, Some((2, 1)))).unwrap();
    assert_eq!(now.queued, 3);
    let replay = write(&f.actor, move |db| admit(db, &retry, first.state_revision, None)).unwrap();
    assert_eq!(replay, claimed);
    assert_eq!(f.cold("original", "owner:desktop").unwrap(), (claimed, now));
    assert_eq!(f.cold_stage("original", 1).unwrap(), settled);
    assert!(write(&f.actor, |db| issue(db, "original", "late")).is_err());
}
