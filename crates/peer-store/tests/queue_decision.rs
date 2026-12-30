use peer_store::matter::v10::{
    Durability, Fence, MatterActor, MatterKernelV10,
    actor::send_record::{
        QueueAnswer, QueueDecision, RefusalBasis, read_current_queue, read_queue_answer,
        read_scoped_desktop_queue,
    },
};
use peer_store::matter::v11::*;
use std::time::{Duration, Instant};

const KIND: DeliveryTargetKind = DeliveryTargetKind::MainChat;
fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn message(logical: &str, id: &str, text: &str) -> EnqueueDeliveryCmd {
    EnqueueDeliveryCmd {
        delivery_id: id.into(),
        scope: "w".into(),
        target_kind: KIND,
        target_id: logical.to_owned(),
        matter_id: None,
        run_id: None,
        session_id: Some(logical.to_owned()),
        sender_kind: DeliverySenderKind::User,
        sender_ref: "owner:desktop".into(),
        intent: DeliveryIntent::Followup,
        body_text: text.into(),
        attachments_json: "[]".into(),
        engine_kind: DeliveryEngineKind::Peer,
        supports_mid_turn_steer: true,
        ack_unknown_risk: false,
        interrupt_requested: false,
        write_mode: false,
        claim_owner: "submit_input".into(),
        claim_ttl_ms: 120000,
        now_ms: now(),
    }
}

#[test]
fn scoped_queue_decision_survives_reopen_without_reissuing() {
    let home = tempfile::tempdir().unwrap();
    let logical = MatterKernelV10::open_live(home.path())
        .unwrap()
        .initialize_workspace(
            Fence {
                workspace: "w",
                owner: "host",
                generation: 1,
                now: now(),
            },
            now() + 120_000,
            "bot",
        )
        .unwrap();
    let actor = MatterActor::open(home.path()).unwrap();
    let slot = |phase| {
        actor
            .set_slot_phase(
                "w".into(),
                KIND,
                logical.clone(),
                phase,
                Some("turn".into()),
                Some(true),
                Some(QueueDrainPolicy::Auto),
                None,
                Some("owner".into()),
                DeliveryEngineKind::Peer,
                true,
                now(),
            )
            .unwrap()
    };
    let send = |id: &str, text: &str| {
        actor.decide_desktop_queue(
            message(&logical, id, text),
            "bot".into(),
            "host".into(),
            "owner".into(),
            true,
        )
    };
    let read = |id: &str, bot: &str| {
        read_queue_answer(
            home.path(),
            "w".into(),
            bot.into(),
            logical.clone(),
            id.into(),
            Instant::now() + Duration::from_secs(5),
        )
    };
    let view = || read_current_queue(home.path(), "w".into(), KIND, logical.clone()).unwrap();
    assert_eq!(read("never", "bot").unwrap(), None);
    slot(ExecutionSlotPhase::AwaitingApproval);
    let first = send("accepted", " A ").unwrap();
    let original = view();
    let scoped =
        |bot: &str| read_scoped_desktop_queue(home.path(), "w".into(), bot.into(), logical.clone());
    assert_eq!(scoped("bot").unwrap(), original);
    assert!(scoped("other").is_err());
    assert_eq!(original.items.len(), 1);
    assert_eq!(original.items[0].delivery_id, "accepted");
    assert_eq!(original.items[0].body_text, " A ");
    assert_eq!(original.items[0].delivery_status, DeliveryStatus::Queued);
    assert!(original.head.as_ref().unwrap().pending_approval);
    let accepted = QueueAnswer::Queued {
        seq: original.items[0].seq,
        version: original.items[0].version,
        state_revision: original.slot.state_revision,
        queued: 1,
    };
    assert_eq!(first, QueueDecision::Committed(accepted.clone()));
    assert!(read("accepted", "other").is_err());
    let committed = actor.stats().ops_committed;
    assert_eq!(
        send("accepted", " A ").unwrap(),
        QueueDecision::Replay(accepted.clone())
    );
    assert_eq!(send("accepted", "A").unwrap(), QueueDecision::Conflict);
    assert_eq!(committed, actor.stats().ops_committed);
    assert_eq!(original, view());
    actor
        .write(Durability::Strong, |db| {
            db.execute_batch(
                "CREATE TEMP TRIGGER fail_receipt BEFORE INSERT ON control_operations
            WHEN NEW.operation_id='fail' BEGIN SELECT RAISE(ABORT,'receipt blocked'); END",
            )
            .unwrap();
            Ok(((), false))
        })
        .unwrap();
    assert!(send("fail", " B ").is_err());
    assert_eq!(original, view());
    assert_eq!(read("fail", "bot").unwrap(), None);
    slot(ExecutionSlotPhase::RecoveryBlocked);
    let blocked = view();
    let denied = QueueAnswer::Refused {
        reason: "EFFECT_UNKNOWN_REQUIRES_ACK".into(),
        basis: RefusalBasis::RecoveryBlocked,
    };
    assert_eq!(
        send("refused", " B ").unwrap(),
        QueueDecision::Committed(denied.clone())
    );
    assert_eq!(blocked, view());
    let committed = actor.stats().ops_committed;
    assert_eq!(
        send("refused", " B ").unwrap(),
        QueueDecision::Replay(denied.clone())
    );
    assert_eq!(send("refused", "C").unwrap(), QueueDecision::Conflict);
    assert_eq!(
        send("accepted", " A ").unwrap(),
        QueueDecision::Replay(accepted.clone())
    );
    assert_eq!(committed, actor.stats().ops_committed);
    let db = rusqlite::Connection::open_with_flags(
        actor.db_path(),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let count = |q: &str| db.query_row(q, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(count("SELECT COUNT(*) FROM worker_deliveries"), 1);
    assert_eq!(
        count("SELECT COUNT(*) FROM control_operations WHERE state='committed'"),
        2
    );
    assert_eq!(
        count("SELECT COUNT(*) FROM control_operations WHERE state!='committed'"),
        0
    );
    assert_eq!(count("SELECT COUNT(*) FROM turn_attempts"), 0);
    let target = logical.clone();
    actor
        .write(Durability::Strong, move |db| {
            db.execute(
                "INSERT INTO control_operations(scope,principal,operation_id,method,
            fingerprint,state,subject_id,receipt_json,updated_at_ms)
            VALUES('w','owner:desktop','legacy','project.bot.submitInput',?,'committed',?,'{}',?)",
                rusqlite::params!["a".repeat(64), target, now()],
            )
            .unwrap();
            Ok(((), false))
        })
        .unwrap();
    let committed = actor.stats().ops_committed;
    assert!(read("legacy", "bot").is_err());
    assert!(send("legacy", " A ").is_err());
    assert_eq!(committed, actor.stats().ops_committed);
    assert_eq!(blocked, view());
    actor.shutdown();
    drop(actor);
    let v = count("PRAGMA data_version");
    assert_eq!(read("refused", "bot").unwrap(), Some(denied));
    assert_eq!(read("accepted", "bot").unwrap(), Some(accepted));
    assert_eq!(read("never", "bot").unwrap(), None);
    assert_eq!(scoped("bot").unwrap(), blocked);
    assert!(read("legacy", "bot").is_err());
    assert_eq!(v, count("PRAGMA data_version"));
}

#[test]
fn cold_desktop_first_message_only_adopts_an_unambiguously_idle_slot() {
    let home = tempfile::tempdir().unwrap();
    let logical = MatterKernelV10::open_live(home.path())
        .unwrap()
        .initialize_workspace(
            Fence {
                workspace: "w",
                owner: "host",
                generation: 1,
                now: now(),
            },
            now() + 120_000,
            "bot",
        )
        .unwrap();
    let engine = DeliveryEngineKind::Acp;
    let seed = |actor: &MatterActor, policy, phase, visible, reason: Option<&str>| {
        actor
            .set_slot_phase(
                "w".into(),
                KIND,
                logical.clone(),
                phase,
                None,
                Some(visible),
                Some(policy),
                Some(reason.map(str::to_owned)),
                Some("prior".into()),
                engine,
                false,
                now(),
            )
            .unwrap()
    };
    use ExecutionSlotPhase as Phase;
    use QueueDrainPolicy as Policy;
    let actor = MatterActor::open(home.path()).unwrap();
    seed(&actor, Policy::Auto, Phase::Idle, false, None);
    actor.shutdown();
    drop(actor);
    let actor = MatterActor::open(home.path()).unwrap();
    actor
        .write(Durability::Strong, |db| {
            db.execute(
                "UPDATE workspace_writer SET generation=2, owner='current' WHERE workspace_id='w'",
                [],
            )
            .unwrap();
            Ok(((), false))
        })
        .unwrap();
    let view = || read_current_queue(home.path(), "w".into(), KIND, logical.clone()).unwrap();
    let submit = |bot: &str, writer: &str, epoch: &str, active, kind: DeliveryEngineKind| {
        let mut cmd = message(&logical, "new", "？");
        cmd.engine_kind = kind;
        cmd.supports_mid_turn_steer = false;
        actor.decide_desktop_queue(cmd, bot.into(), writer.into(), epoch.into(), active)
    };
    let send = || submit("bot", "current", "fresh", false, engine);
    let first = view();
    assert!(submit("bot", "host", "fresh", false, engine).is_err());
    assert!(submit("other", "current", "fresh", false, engine).is_err());
    assert!(submit("bot", "current", "fresh", false, DeliveryEngineKind::Peer).is_err());
    assert!(submit("bot", "current", "fresh", true, engine).is_err());
    assert_eq!(view(), first);
    assert_eq!(send().unwrap(), QueueDecision::DirectEligible);
    let owned = view();
    assert_eq!(owned.slot.owner_epoch.as_deref(), Some("fresh"));
    assert_eq!(owned.slot.state_revision, first.slot.state_revision + 1);
    assert_eq!(
        owned.head.as_ref().unwrap().next_seq,
        first.head.as_ref().unwrap().next_seq
    );
    assert!(owned.items.is_empty());
    assert_eq!(send().unwrap(), QueueDecision::DirectEligible);
    assert_eq!(view(), owned);
    assert_eq!(
        read_queue_answer(
            home.path(),
            "w".into(),
            "bot".into(),
            logical.clone(),
            "new".into(),
            Instant::now() + Duration::from_secs(2)
        )
        .unwrap(),
        None
    );
    for (policy, phase, visible, reason) in [
        (Policy::PausedAfterStop, Phase::Idle, false, None),
        (Policy::PausedAfterFailure, Phase::Idle, false, None),
        (Policy::Auto, Phase::Preparing, false, None),
        (Policy::Auto, Phase::AwaitingApproval, true, None),
        (Policy::Auto, Phase::Idle, true, None),
        (Policy::Auto, Phase::Idle, false, Some("pause")),
    ] {
        seed(&actor, policy, phase, visible, reason);
        let before = view();
        assert!(send().is_err());
        assert_eq!(view(), before);
    }
    // A retained queued item defeats an otherwise idle-looking head.
    seed(&actor, Policy::Auto, Phase::Preparing, false, None);
    let mut older = message(&logical, "older", "older");
    older.engine_kind = engine;
    older.supports_mid_turn_steer = false;
    assert!(matches!(
        actor.decide_desktop_queue(older, "bot".into(), "current".into(), "prior".into(), true),
        Ok(QueueDecision::Committed(QueueAnswer::Queued { .. }))
    ));
    seed(&actor, Policy::Auto, Phase::Idle, false, None);
    let queued = view();
    assert_eq!(queued.items.len(), 1);
    assert!(send().is_err());
    assert_eq!(view(), queued);
    seed(
        &actor,
        Policy::Auto,
        Phase::RecoveryBlocked,
        false,
        Some("effect_unknown"),
    );
    let blocked = view();
    assert!(send().is_err());
    assert_eq!(view(), blocked);
    actor.shutdown();
}
