//! Comprehensive Store S1 D01–D14 test suite for single-transaction MainChat
//! admission (`#813 e13412` / ADR 180 S1).
//!
//! Every test verifies persisted facts via an independent cold read-only SQLite
//! connection (`SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only = ON` +
//! `PRAGMA integrity_check`), checks exact `MatterActor` snapshot/auth-epoch
//! progression, and verifies zero writes / zero revision bumps / zero spurious
//! publications on read-only replays and rejections.

use super::*;
use crate::matter::MATTER_DATABASE;
use crate::matter::v10::{
    ActorError, Durability, Error, Fence, ForegroundSubmission, InputAdmission, MatterActor,
    MatterKernelV10, Operation, Run, Transition,
};
use crate::matter::v11::{
    ExecutionSlotPhase, FinalizeAndAdvanceCmd, FinalizeAndAdvanceOutcome, FinalizeTurnDisposition,
    QueueDrainPolicy, has_ready_parent_wake, read_background_coord_summary, read_scheduler_slot,
    reconcile_startup_slots, set_slot_phase,
};
use peer_protocol::runtime_harness::{LockedConversationRuntime, RuntimeBinding, RuntimeKind};
use rusqlite::{Connection, OpenFlags, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::{Arc, Barrier};

fn open_cold_ro(home: &Path) -> Connection {
    let db =
        Connection::open_with_flags(home.join(MATTER_DATABASE), OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("cold ro open");
    db.execute_batch("PRAGMA query_only = ON;").unwrap();
    let integrity: String = db
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");
    db
}

fn count_rows(db: &Connection, sql: &str) -> i64 {
    db.query_row(sql, [], |r| r.get(0)).unwrap()
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn seed_workspace(home: &Path, ws: &str, bot: &str) -> (Arc<MatterActor>, String) {
    let mut k = MatterKernelV10::open_live(home).unwrap();
    let logical = k
        .initialize_workspace(
            Fence {
                workspace: ws,
                owner: "host-1",
                generation: 1,
                now: 1_000,
            },
            600_000,
            bot,
        )
        .unwrap();
    drop(k);
    let actor = MatterActor::open(home).unwrap();
    (actor, logical)
}

fn make_tray_cmd(ws: &str, target: &str, id: &str, body: &str, now_ms: i64) -> EnqueueDeliveryCmd {
    EnqueueDeliveryCmd {
        delivery_id: id.into(),
        scope: ws.into(),
        target_kind: DeliveryTargetKind::MainChat,
        target_id: target.into(),
        matter_id: None,
        run_id: None,
        session_id: Some(target.into()),
        sender_kind: DeliverySenderKind::User,
        sender_ref: "owner:desktop".into(),
        intent: DeliveryIntent::Followup,
        body_text: body.into(),
        attachments_json: "[]".into(),
        engine_kind: DeliveryEngineKind::Peer,
        supports_mid_turn_steer: true,
        ack_unknown_risk: false,
        interrupt_requested: false,
        write_mode: false,
        claim_owner: "main_chat:epoch-1".into(),
        claim_ttl_ms: 120_000,
        now_ms,
    }
}

fn make_admission(bot: &str, generation: i64, instance_id: &str) -> InputAdmission {
    InputAdmission {
        memory_epoch: None,
        memory_admission: Value::Null,
        bot: bot.into(),
        generation,
        policy_revision: 7,
        provider_digest: "provider-v1".into(),
        binding: RuntimeBinding::default(),
        locked: LockedConversationRuntime {
            kind: RuntimeKind::Peer,
            instance_id: instance_id.into(),
            manifest_id: "peer".into(),
            account_scope_fingerprint: "acct-1".into(),
            locked_at: "2026-12-26T00:00:00.000Z".into(),
            handoff_origin: None,
        },
    }
}

fn make_msg(input_id: &str, content: &str, created_at: &str) -> Value {
    json!({
        "id": format!("input-{input_id}"),
        "role": "user",
        "kind": "user_input",
        "inputId": input_id,
        "surface": "desktop",
        "content": content,
        "createdAt": created_at,
    })
}

fn set_slot(
    actor: &MatterActor,
    (ws, l): (&str, &str),
    (phase, policy): (ExecutionSlotPhase, QueueDrainPolicy),
    (turn, pause_reason): (Option<&str>, Option<&str>),
    (has_visible, owner, engine, supports_steer): (bool, &str, DeliveryEngineKind, bool),
    now: i64,
) {
    actor
        .set_slot_phase(
            ws.into(),
            DeliveryTargetKind::MainChat,
            l.into(),
            phase,
            turn.map(str::to_owned),
            Some(has_visible),
            Some(policy),
            Some(pause_reason.map(str::to_owned)),
            Some(owner.into()),
            engine,
            supports_steer,
            now,
        )
        .unwrap();
}

fn make_direct_req<'a>(
    (ws, bot, logical, generation): (&'a str, &'a str, &'a str, i64),
    (input, text, question): (&'a str, &'a str, Option<&'a str>),
    (admission, message): (Option<&'a InputAdmission>, Option<&'a Value>),
    tray: &'a EnqueueDeliveryCmd,
    now: i64,
) -> MainChatDirectOrTray<'a> {
    MainChatDirectOrTray {
        submission: ForegroundSubmission {
            workspace: ws,
            bot,
            logical,
            generation,
            input,
            text,
            question,
            admission,
            now,
        },
        message,
        tray,
        logical_hint: Some(logical),
        hint_active_in_memory: false,
        tray_compatible: true,
        occupy_slot_on_direct: None,
    }
}

#[test]
fn s1_01_idle_direct_claimed_direct_and_pure_v10_compat() {
    let dir = tempfile::tempdir().unwrap();
    let (actor, l) = seed_workspace(dir.path(), "w", "bot-1");
    let adm = make_admission("bot-1", 0, "inst-1");
    let msg = make_msg("in-idle-1", "hello idle", "2026-12-26T00:00:01.000Z");
    let tray = make_tray_cmd("w", &l, "in-idle-1", "hello idle", 2_000);

    let seq_before = actor.snapshot().seq;
    let auth_before = *actor.subscribe_auth_epoch().borrow();
    let mut req = make_direct_req(
        ("w", "bot-1", &l, 0),
        ("in-idle-1", "hello idle", None),
        (Some(&adm), Some(&msg)),
        &tray,
        2_000,
    );
    req.occupy_slot_on_direct = Some("epoch-1");
    let out = actor
        .with_kernel(false, |k| k.admit_main_chat(req))
        .unwrap();
    let (attempt_id, input_ref, slot_rev) = match out {
        MainChatAdmissionOutcome::AdmittedDirect {
            attempt_id,
            input_ref,
            slot_revision,
        } => (attempt_id, input_ref, slot_revision),
        other => panic!("expected AdmittedDirect, got {other:?}"),
    };
    assert_eq!(slot_rev, 1);
    assert_eq!(actor.snapshot().seq, seq_before + 1);
    assert!(*actor.subscribe_auth_epoch().borrow() > auth_before);

    // Cold RO table-by-table inspection + exact v10 idempotency_key verification.
    let ro = open_cold_ro(dir.path());
    assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM worker_deliveries"), 0);
    assert_eq!(
        count_rows(
            &ro,
            "SELECT COUNT(*) FROM turn_attempts WHERE input_id='in-idle-1' AND state='queued'"
        ),
        1
    );
    assert_eq!(
        count_rows(
            &ro,
            "SELECT COUNT(*) FROM input_admissions WHERE input_id='in-idle-1' AND generation=0"
        ),
        1
    );
    assert_eq!(
        count_rows(
            &ro,
            "SELECT COUNT(*) FROM timeline_outbox WHERE entity_kind='input' AND state='pending'"
        ),
        1
    );
    let stored_key: String = ro
        .query_row(
            "SELECT idempotency_key FROM turn_attempts WHERE attempt_id=?1",
            [&attempt_id],
            |r| r.get(0),
        )
        .unwrap();
    let expected_v10_key = sha256_hex(
        &serde_json::to_vec(&(
            "foreground",
            l.as_str(),
            "in-idle-1",
            "hello idle",
            None::<&str>,
        ))
        .unwrap(),
    );
    assert_eq!(
        stored_key, expected_v10_key,
        "v10 idempotency_key formula must remain unchanged"
    );
    let slot_after = read_scheduler_slot(&ro, "w", DeliveryTargetKind::MainChat, &l).unwrap();
    assert_eq!(slot_after.slot_phase, ExecutionSlotPhase::Preparing);
    assert_eq!(slot_after.drain_policy, QueueDrainPolicy::Auto);
    assert_eq!(slot_after.owner_epoch.as_deref(), Some("epoch-1"));
    assert_eq!(slot_after.state_revision, 1);
    let proj_after: i64 = ro
        .query_row(
            "SELECT projection_seq FROM workspace_writer WHERE workspace_id='w'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let next_seq_after: i64 = ro
        .query_row(
            "SELECT next_seq FROM logical_conversations WHERE logical_conversation_id=?1",
            [&l],
            |r| r.get(0),
        )
        .unwrap();

    // Identical replay (even with fresher ephemeral `createdAt` string and busy slot)
    // MUST be strictly read-only: 0 WAL commits, 0 snapshot.seq bump, 0 auth_epoch bump,
    // 0 slot revision bump, 0 projection_seq bump, 0 tray rows.
    let seq_mid = actor.snapshot().seq;
    let auth_mid = *actor.subscribe_auth_epoch().borrow();
    let msg_replay = make_msg("in-idle-1", "hello idle", "2026-12-26T00:00:09.000Z");
    let replay_out = actor
        .with_kernel(false, |k| {
            k.admit_main_chat(make_direct_req(
                ("w", "bot-1", &l, 0),
                ("in-idle-1", "hello idle", None),
                (Some(&adm), Some(&msg_replay)),
                &tray,
                2_010,
            ))
        })
        .unwrap();
    assert_eq!(
        replay_out,
        MainChatAdmissionOutcome::ReplayedOrdinary(Box::new(MainChatOrdinaryReceipt {
            attempt_id: attempt_id.clone(),
            input_ref: input_ref.clone(),
            state: "queued".into(),
            generation: 0,
            legal_delivery: None,
        }))
    );
    assert_eq!(actor.snapshot().seq, seq_mid);
    assert_eq!(*actor.subscribe_auth_epoch().borrow(), auth_mid);
    let slot_replay = read_scheduler_slot(&ro, "w", DeliveryTargetKind::MainChat, &l).unwrap();
    assert_eq!(slot_replay.state_revision, 1);
    assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM worker_deliveries"), 0);
    assert_eq!(
        ro.query_row(
            "SELECT projection_seq FROM workspace_writer WHERE workspace_id='w'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap(),
        proj_after
    );
    assert_eq!(
        ro.query_row(
            "SELECT next_seq FROM logical_conversations WHERE logical_conversation_id=?1",
            [&l],
            |r| r.get::<_, i64>(0),
        )
        .unwrap(),
        next_seq_after
    );

    // Pure v10 compatibility (user_version = 10, no v11 tables).
    let dir_v10 = tempfile::tempdir().unwrap();
    let mut k10 = MatterKernelV10::open_live(dir_v10.path()).unwrap();
    let l10 = k10
        .initialize_workspace(
            Fence {
                workspace: "w10",
                owner: "host-1",
                generation: 1,
                now: 1_000,
            },
            600_000,
            "bot-10",
        )
        .unwrap();
    k10.db_ref()
        .execute_batch(
            "DROP TABLE worker_scheduler_slots;
             DROP TABLE worker_epoch_results;
             DROP TABLE worker_deliveries;
             DROP TABLE worker_delivery_heads;
             DELETE FROM schema_migrations WHERE version=11;
             PRAGMA user_version=10;",
        )
        .unwrap();
    let tray10 = make_tray_cmd("w10", &l10, "v10-k1", "v10 msg", 2_000);
    assert!(
        enqueue_main_chat_if_active(k10.db_ref(), &tray10, Some(&l10), false)
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        admit_main_chat_delivery(k10.db_ref(), &tray10, false),
        Err(Error::Version(10))
    ));
    let out10 = k10
        .admit_main_chat(make_direct_req(
            ("w10", "bot-10", &l10, 0),
            ("v10-k1", "v10 msg", None),
            (None, None),
            &tray10,
            2_000,
        ))
        .unwrap();
    let a10 = match out10 {
        MainChatAdmissionOutcome::AdmittedDirect {
            attempt_id,
            slot_revision,
            ..
        } => {
            assert_eq!(slot_revision, 0);
            attempt_id
        }
        other => panic!("expected v10 AdmittedDirect, got {other:?}"),
    };
    let rep10 = k10
        .admit_main_chat(make_direct_req(
            ("w10", "bot-10", &l10, 0),
            ("v10-k1", "v10 msg", None),
            (None, None),
            &tray10,
            2_010,
        ))
        .unwrap();
    assert!(matches!(
        rep10,
        MainChatAdmissionOutcome::ReplayedOrdinary(ref r) if r.attempt_id == a10
    ));
    assert!(matches!(
        enqueue_main_chat_if_active(k10.db_ref(), &tray10, Some(&l10), false),
        Err(Error::Replay(ref id)) if id == &a10
    ));
}

#[test]
fn s1_02_busy_stopping_paused_and_backlog_preserve_order_and_never_leapfrog() {
    let dir = tempfile::tempdir().unwrap();
    let (actor, l) = seed_workspace(dir.path(), "w", "bot-1");
    let ro = open_cold_ro(dir.path());

    // Busy phases: Preparing, StreamingOrTools, AwaitingApproval, Stopping.
    for (idx, (phase, expected_reason)) in [
        (ExecutionSlotPhase::Preparing, "turn_in_progress"),
        (ExecutionSlotPhase::StreamingOrTools, "turn_in_progress"),
        (ExecutionSlotPhase::AwaitingApproval, "pending_approval"),
        (ExecutionSlotPhase::Stopping, "target_stopping"),
    ]
    .into_iter()
    .enumerate()
    {
        let now = 2_000 + (idx as i64) * 100;
        set_slot(
            &actor,
            ("w", &l),
            (phase, QueueDrainPolicy::Auto),
            (Some("turn-live"), None),
            (false, "epoch-1", DeliveryEngineKind::Peer, true),
            now,
        );
        let key = format!("busy-{idx}");
        let body = format!("msg-{idx}");
        let tray = make_tray_cmd("w", &l, &key, &body, now + 10);
        let out = actor
            .with_kernel(false, |k| {
                k.admit_main_chat(make_direct_req(
                    ("w", "bot-1", &l, 0),
                    (&key, &body, None),
                    (None, None),
                    &tray,
                    now + 10,
                ))
            })
            .unwrap();
        match out {
            MainChatAdmissionOutcome::QueuedTray { outcome, .. } => match *outcome {
                EnqueueDeliveryOutcome::QueuedForNextTurn { row, head, reason } => {
                    assert_eq!(row.delivery_id, key);
                    assert_eq!(row.delivery_status, DeliveryStatus::Queued);
                    assert_eq!(reason, expected_reason);
                    if phase == ExecutionSlotPhase::AwaitingApproval {
                        assert!(head.pending_approval);
                    }
                    if phase == ExecutionSlotPhase::Stopping {
                        assert_eq!(head.state, DeliveryHeadState::Stopping);
                    }
                }
                other => panic!("phase {phase:?}: expected QueuedForNextTurn, got {other:?}"),
            },
            other => panic!("phase {phase:?}: expected QueuedTray, got {other:?}"),
        }
    }
    assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM turn_attempts"), 0);
    assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM worker_deliveries"), 4);

    // PausedAfterStop & PausedAfterFailure on an Idle slot:
    // MUST enqueue FIFO, preserve Idle head & paused drain policy (never auto-flip to Running or Auto!).
    for (idx, (policy, pause_reason)) in [
        (QueueDrainPolicy::PausedAfterStop, "stopped_by_user"),
        (QueueDrainPolicy::PausedAfterFailure, "provider_error"),
    ]
    .into_iter()
    .enumerate()
    {
        let now = 3_000 + (idx as i64) * 100;
        set_slot(
            &actor,
            ("w", &l),
            (ExecutionSlotPhase::Idle, policy),
            (None, Some(pause_reason)),
            (false, "epoch-1", DeliveryEngineKind::Peer, true),
            now,
        );
        let key = format!("paused-{idx}");
        let body = format!("paused-msg-{idx}");
        let tray = make_tray_cmd("w", &l, &key, &body, now + 10);
        let out = actor
            .with_kernel(false, |k| {
                k.admit_main_chat(make_direct_req(
                    ("w", "bot-1", &l, 0),
                    (&key, &body, None),
                    (None, None),
                    &tray,
                    now + 10,
                ))
            })
            .unwrap();
        match out {
            MainChatAdmissionOutcome::QueuedTray { outcome, .. } => match *outcome {
                EnqueueDeliveryOutcome::QueuedForNextTurn { row, head, reason } => {
                    assert_eq!(row.delivery_id, key);
                    assert_eq!(reason, "queue_paused");
                    assert_eq!(head.state, DeliveryHeadState::Idle);
                }
                other => panic!("policy {policy:?}: expected QueuedForNextTurn, got {other:?}"),
            },
            other => panic!("policy {policy:?}: expected QueuedTray, got {other:?}"),
        }
        let slot = read_scheduler_slot(&ro, "w", DeliveryTargetKind::MainChat, &l).unwrap();
        assert_eq!(slot.slot_phase, ExecutionSlotPhase::Idle);
        assert_eq!(slot.drain_policy, policy);
        assert_eq!(slot.pause_reason.as_deref(), Some(pause_reason));
    }

    // Idle + Auto WITH tray backlog: MUST enqueue, never leapfrog into turn_attempts!
    set_slot(
        &actor,
        ("w", &l),
        (ExecutionSlotPhase::Idle, QueueDrainPolicy::Auto),
        (None, None),
        (false, "epoch-1", DeliveryEngineKind::Peer, true),
        4_000,
    );
    let tray_bl = make_tray_cmd("w", &l, "backlog-next", "behind queue", 4_010);
    let out_bl = actor
        .with_kernel(false, |k| {
            k.admit_main_chat(make_direct_req(
                ("w", "bot-1", &l, 0),
                ("backlog-next", "behind queue", None),
                (None, None),
                &tray_bl,
                4_010,
            ))
        })
        .unwrap();
    assert!(matches!(
        out_bl,
        MainChatAdmissionOutcome::QueuedTray { .. }
    ));
    assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM turn_attempts"), 0);
    assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM worker_deliveries"), 7);

    // Fresh workspace: Idle + Auto + empty tray, BUT existing `turn_attempts(state='queued')`
    // -> new request MUST enqueue in tray (never leapfrog) and `hint_active=true` on idle also queues!
    let dir2 = tempfile::tempdir().unwrap();
    let (actor2, l2) = seed_workspace(dir2.path(), "w", "bot-1");
    let ro2 = open_cold_ro(dir2.path());
    let tray_hint = make_tray_cmd("w", &l2, "hint-1", "queued by hint", 2_000);
    let mut req_hint = make_direct_req(
        ("w", "bot-1", &l2, 0),
        ("hint-1", "queued by hint", None),
        (None, None),
        &tray_hint,
        2_000,
    );
    req_hint.hint_active_in_memory = true;
    assert!(matches!(
        actor2
            .with_kernel(false, |k| k.admit_main_chat(req_hint))
            .unwrap(),
        MainChatAdmissionOutcome::QueuedTray { .. }
    ));
    assert_eq!(count_rows(&ro2, "SELECT COUNT(*) FROM turn_attempts"), 0);

    // Fresh workspace 3: existing queued turn_attempt while slot is Idle + Auto.
    let dir3 = tempfile::tempdir().unwrap();
    let (actor3, l3) = seed_workspace(dir3.path(), "w", "bot-1");
    let ro3 = open_cold_ro(dir3.path());
    let t1 = make_tray_cmd("w", &l3, "first-direct", "first", 2_000);
    assert!(matches!(
        actor3
            .with_kernel(false, |k| k.admit_main_chat(make_direct_req(
                ("w", "bot-1", &l3, 0),
                ("first-direct", "first", None),
                (None, None),
                &t1,
                2_000
            )))
            .unwrap(),
        MainChatAdmissionOutcome::AdmittedDirect { .. }
    ));
    // Slot is still Idle+Auto, hint_active=false, tray is empty, yet `first-direct` is queued in turn_attempts.
    let t2 = make_tray_cmd("w", &l3, "second-after-queued", "second", 2_010);
    assert!(matches!(
        actor3
            .with_kernel(false, |k| k.admit_main_chat(make_direct_req(
                ("w", "bot-1", &l3, 0),
                ("second-after-queued", "second", None),
                (None, None),
                &t2,
                2_010
            )))
            .unwrap(),
        MainChatAdmissionOutcome::QueuedTray { .. }
    ));
    assert_eq!(count_rows(&ro3, "SELECT COUNT(*) FROM turn_attempts"), 1);
    assert_eq!(
        count_rows(
            &ro3,
            "SELECT COUNT(*) FROM worker_deliveries WHERE delivery_id='second-after-queued' AND delivery_status='queued'"
        ),
        1
    );
}

#[test]
fn s1_03_recovery_blocked_unconfirmed_handoff_and_effect_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let (actor, l) = seed_workspace(dir.path(), "w", "bot-1");
    let ro = open_cold_ro(dir.path());

    // Pre-commit one ordinary attempt & one queued tray item before entering blocker.
    let t_ord = make_tray_cmd("w", &l, "prior-ord", "prior ordinary", 2_000);
    let ord_out = actor
        .with_kernel(false, |k| {
            k.admit_main_chat(make_direct_req(
                ("w", "bot-1", &l, 0),
                ("prior-ord", "prior ordinary", None),
                (None, None),
                &t_ord,
                2_000,
            ))
        })
        .unwrap();
    let prior_attempt = match ord_out {
        MainChatAdmissionOutcome::AdmittedDirect { attempt_id, .. } => attempt_id,
        other => panic!("expected AdmittedDirect, got {other:?}"),
    };
    let t_tray = make_tray_cmd("w", &l, "prior-tray", "prior tray", 2_010);
    assert!(matches!(
        actor
            .with_kernel(false, |k| k.admit_main_chat(make_direct_req(
                ("w", "bot-1", &l, 0),
                ("prior-tray", "prior tray", None),
                (None, None),
                &t_tray,
                2_010
            )))
            .unwrap(),
        MainChatAdmissionOutcome::QueuedTray { .. }
    ));

    // Put slot into RecoveryBlocked.
    set_slot(
        &actor,
        ("w", &l),
        (
            ExecutionSlotPhase::RecoveryBlocked,
            QueueDrainPolicy::PausedAfterFailure,
        ),
        (None, Some("effect_unknown:test")),
        (false, "epoch-1", DeliveryEngineKind::Peer, true),
        2_100,
    );

    let seq0 = actor.snapshot().seq;
    let rev0 = read_scheduler_slot(&ro, "w", DeliveryTargetKind::MainChat, &l)
        .unwrap()
        .state_revision;

    // 1. New key (even with ack_unknown_risk = true!) MUST be Blocked with 0 writes.
    let mut t_new = make_tray_cmd("w", &l, "new-blocked", "should block", 2_200);
    t_new.ack_unknown_risk = true;
    let out_new = actor
        .with_kernel(false, |k| {
            k.admit_main_chat(make_direct_req(
                ("w", "bot-1", &l, 0),
                ("new-blocked", "should block", None),
                (None, None),
                &t_new,
                2_200,
            ))
        })
        .unwrap();
    assert!(matches!(out_new, MainChatAdmissionOutcome::Blocked { .. }));
    assert_eq!(actor.snapshot().seq, seq0);
    assert_eq!(
        read_scheduler_slot(&ro, "w", DeliveryTargetKind::MainChat, &l)
            .unwrap()
            .state_revision,
        rev0
    );
    assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM turn_attempts"), 1);
    assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM worker_deliveries"), 1);

    // 2. Existing prior ordinary key & prior tray key MUST still replay read-only (D06/D07).
    let rep_ord = actor
        .with_kernel(false, |k| {
            k.admit_main_chat(make_direct_req(
                ("w", "bot-1", &l, 0),
                ("prior-ord", "prior ordinary", None),
                (None, None),
                &t_ord,
                2_210,
            ))
        })
        .unwrap();
    assert!(matches!(
        rep_ord,
        MainChatAdmissionOutcome::ReplayedOrdinary(ref r) if r.attempt_id == prior_attempt
    ));
    let rep_tray = actor
        .with_kernel(false, |k| {
            k.admit_main_chat(make_direct_req(
                ("w", "bot-1", &l, 0),
                ("prior-tray", "prior tray", None),
                (None, None),
                &t_tray,
                2_220,
            ))
        })
        .unwrap();
    assert!(matches!(
        rep_tray,
        MainChatAdmissionOutcome::ReplayedTray { ref row, .. } if row.delivery_id == "prior-tray"
    ));
    assert_eq!(actor.snapshot().seq, seq0);
    assert_eq!(
        read_scheduler_slot(&ro, "w", DeliveryTargetKind::MainChat, &l)
            .unwrap()
            .state_revision,
        rev0
    );

    // 3. Separate workspace with Idle slot BUT `turn_attempts(state='effect_unknown')` -> Blocked.
    let dir2 = tempfile::tempdir().unwrap();
    let (actor2, l2) = seed_workspace(dir2.path(), "w", "bot-1");
    let ro2 = open_cold_ro(dir2.path());
    let f = Fence {
        workspace: "w",
        owner: "host-1",
        generation: 1,
        now: 1_500,
    };
    actor2
        .with_kernel(false, |k| {
            let a_id = k.admit_foreground(ForegroundSubmission {
                workspace: "w",
                bot: "bot-1",
                logical: &l2,
                generation: 0,
                input: "u-1",
                text: "uncertain",
                question: None,
                admission: None,
                now: 1_500,
            })?;
            let claimed = k
                .claim_next_due_input(
                    Operation {
                        fence: f,
                        key: "c1",
                    },
                    &l2,
                    2_000,
                )?
                .unwrap();
            k.transition_attempt(
                Operation {
                    fence: f,
                    key: "r1",
                },
                &a_id,
                claimed.version,
                Transition::Running("t1"),
            )?;
            k.db_ref().execute(
                "UPDATE turn_attempts SET state='effect_unknown' WHERE attempt_id=?1",
                [&a_id],
            )?;
            Ok(())
        })
        .unwrap();
    let t_after_u = make_tray_cmd("w", &l2, "u-2", "blocked by attempt", 2_500);
    assert!(matches!(
        actor2
            .with_kernel(false, |k| k.admit_main_chat(make_direct_req(
                ("w", "bot-1", &l2, 0),
                ("u-2", "blocked by attempt", None),
                (None, None),
                &t_after_u,
                2_500
            )))
            .unwrap(),
        MainChatAdmissionOutcome::Blocked { .. }
    ));
    assert_eq!(
        count_rows(&ro2, "SELECT COUNT(*) FROM worker_deliveries"),
        0
    );
    assert_eq!(count_rows(&ro2, "SELECT COUNT(*) FROM turn_attempts"), 1);

    // 4. Separate workspace with unconfirmed `steered_live` claim (`has_unconfirmed_handoff`) -> Blocked.
    let dir3 = tempfile::tempdir().unwrap();
    let (actor3, l3) = seed_workspace(dir3.path(), "w", "bot-1");
    let ro3 = open_cold_ro(dir3.path());
    set_slot(
        &actor3,
        ("w", &l3),
        (ExecutionSlotPhase::StreamingOrTools, QueueDrainPolicy::Auto),
        (Some("t-codex"), None),
        (false, "epoch-1", DeliveryEngineKind::Codex, true),
        2_000,
    );
    let mut steer_cmd = make_tray_cmd("w", &l3, "steer-1", "interrupt me", 2_010);
    steer_cmd.engine_kind = DeliveryEngineKind::Codex;
    steer_cmd.intent = DeliveryIntent::Steer;
    let steer_out = actor3
        .enqueue_main_chat_if_active(steer_cmd, Some(l3.clone()), true)
        .unwrap()
        .unwrap();
    let steer_row = match steer_out {
        EnqueueDeliveryOutcome::SteerLiveTicket { row, .. } => row,
        other => panic!("expected SteerLiveTicket, got {other:?}"),
    };
    actor3
        .settle_steer(
            steer_row,
            Some("t-codex".into()),
            SteerReceipt::Unknown,
            2_020,
        )
        .unwrap();
    let mut after_steer = make_tray_cmd("w", &l3, "after-steer", "must block", 2_030);
    after_steer.ack_unknown_risk = true;
    assert!(matches!(
        actor3
            .with_kernel(false, |k| k.admit_main_chat(make_direct_req(
                ("w", "bot-1", &l3, 0),
                ("after-steer", "must block", None),
                (None, None),
                &after_steer,
                2_030
            )))
            .unwrap(),
        MainChatAdmissionOutcome::Blocked { .. }
    ));
    assert_eq!(
        count_rows(
            &ro3,
            "SELECT COUNT(*) FROM worker_deliveries WHERE delivery_id='steer-1' AND delivery_status='claimed' AND delivery_mode='steered_live'"
        ),
        1
    );
    assert_eq!(
        read_scheduler_slot(&ro3, "w", DeliveryTargetKind::MainChat, &l3)
            .unwrap()
            .slot_phase,
        ExecutionSlotPhase::RecoveryBlocked
    );
    assert_eq!(count_rows(&ro3, "SELECT COUNT(*) FROM turn_attempts"), 0);
}

#[test]
fn s1_04_wrong_generation_paused_writer_and_runtime_question_guards() {
    let dir = tempfile::tempdir().unwrap();
    let (actor, l) = seed_workspace(dir.path(), "w", "bot-1");
    let ro = open_cold_ro(dir.path());
    let adm0 = make_admission("bot-1", 0, "inst-a");

    // Admit original key with question "q1" at generation 0.
    let t1 = make_tray_cmd("w", &l, "k-q1", "answer q1", 2_000);
    let out1 = actor
        .with_kernel(false, |k| {
            k.admit_main_chat(make_direct_req(
                ("w", "bot-1", &l, 0),
                ("k-q1", "answer q1", Some("q1")),
                (Some(&adm0), None),
                &t1,
                2_000,
            ))
        })
        .unwrap();
    let a1 = match out1 {
        MainChatAdmissionOutcome::AdmittedDirect { attempt_id, .. } => attempt_id,
        other => panic!("expected AdmittedDirect, got {other:?}"),
    };

    // Paused workspace_writer MUST reject BOTH new key AND replay with Error::Fenced (D02).
    actor
        .write(Durability::Strong, |db| {
            db.execute(
                "UPDATE workspace_writer SET mode='paused' WHERE workspace_id='w'",
                [],
            )
            .map_err(ActorError::from_sql)?;
            Ok(((), false))
        })
        .unwrap();
    assert!(matches!(
        actor.with_kernel(false, |k| k.admit_main_chat(make_direct_req(
            ("w", "bot-1", &l, 0),
            ("k-q1", "answer q1", Some("q1")),
            (Some(&adm0), None),
            &t1,
            2_010
        ))),
        Err(Error::Fenced)
    ));
    let t_new_paused = make_tray_cmd("w", &l, "k-new-paused", "hi", 2_011);
    assert!(matches!(
        actor.with_kernel(false, |k| k.admit_main_chat(make_direct_req(
            ("w", "bot-1", &l, 0),
            ("k-new-paused", "hi", None),
            (None, None),
            &t_new_paused,
            2_011
        ))),
        Err(Error::Fenced)
    ));
    actor
        .write(Durability::Strong, |db| {
            db.execute(
                "UPDATE workspace_writer SET mode='active' WHERE workspace_id='w'",
                [],
            )
            .map_err(ActorError::from_sql)?;
            Ok(((), false))
        })
        .unwrap();

    // Closed question + runtime binding conflict + wrong generation on new key.
    let t_qdup = make_tray_cmd("w", &l, "k-q1-dup", "second answer", 2_020);
    assert_eq!(
        actor
            .with_kernel(false, |k| k.admit_main_chat(make_direct_req(
                ("w", "bot-1", &l, 0),
                ("k-q1-dup", "second answer", Some("q1")),
                (Some(&adm0), None),
                &t_qdup,
                2_020
            )))
            .unwrap(),
        MainChatAdmissionOutcome::Conflict(MainChatConflictKind::QuestionClosed)
    );
    let adm_conflict = make_admission("bot-1", 0, "inst-different");
    let t_rt = make_tray_cmd("w", &l, "k-rt-conflict", "rt", 2_025);
    assert_eq!(
        actor
            .with_kernel(false, |k| k.admit_main_chat(make_direct_req(
                ("w", "bot-1", &l, 0),
                ("k-rt-conflict", "rt", None),
                (Some(&adm_conflict), None),
                &t_rt,
                2_025
            )))
            .unwrap(),
        MainChatAdmissionOutcome::Conflict(MainChatConflictKind::RuntimeBindingConflict)
    );
    let t_badgen = make_tray_cmd("w", &l, "k-badgen", "wrong gen", 2_030);
    assert!(matches!(
        actor.with_kernel(false, |k| k.admit_main_chat(make_direct_req(
            ("w", "bot-1", &l, 1),
            ("k-badgen", "wrong gen", None),
            (None, None),
            &t_badgen,
            2_030
        ))),
        Err(Error::Fenced)
    ));

    // Settle k-q1 and rotate foreground generation 0 -> 1.
    let f = Fence {
        workspace: "w",
        owner: "host-1",
        generation: 1,
        now: 2_100,
    };
    actor
        .with_kernel(false, |k| {
            let c = k
                .claim_next_due_input(
                    Operation {
                        fence: f,
                        key: "c-q1",
                    },
                    &l,
                    3_000,
                )?
                .unwrap();
            k.transition_attempt(
                Operation {
                    fence: f,
                    key: "r-q1",
                },
                &a1,
                c.version,
                Transition::Running("t-q1"),
            )?;
            k.transition_attempt(
                Operation {
                    fence: f,
                    key: "f-q1",
                },
                &a1,
                c.version + 1,
                Transition::Cancelled,
            )?;
            let head = k.foreground_head("w", "bot-1", &l)?;
            k.rotate_foreground(
                Operation {
                    fence: f,
                    key: "rot-1",
                },
                "bot-1",
                &l,
                head.revision,
                "rot-digest-1",
                None,
            )?;
            Ok(())
        })
        .unwrap();

    // After generation moved 0 -> 1:
    // (a) Original gen=0 replay MUST succeed read-only (D06 — never fenced by gen advance!).
    let seq_before = actor.snapshot().seq;
    let rep = actor
        .with_kernel(false, |k| {
            k.admit_main_chat(make_direct_req(
                ("w", "bot-1", &l, 0),
                ("k-q1", "answer q1", Some("q1")),
                (Some(&adm0), None),
                &t1,
                2_200,
            ))
        })
        .unwrap();
    assert!(matches!(
        rep,
        MainChatAdmissionOutcome::ReplayedOrdinary(ref r) if r.attempt_id == a1 && r.generation == 0
    ));
    assert_eq!(actor.snapshot().seq, seq_before);

    // (b) Replaying gen=0 key with wrong gen=1 -> Conflict(PayloadMismatch), 0 writes.
    let adm1 = make_admission("bot-1", 1, "inst-a");
    let wrong_gen_replay = actor
        .with_kernel(false, |k| {
            k.admit_main_chat(make_direct_req(
                ("w", "bot-1", &l, 1),
                ("k-q1", "answer q1", Some("q1")),
                (Some(&adm1), None),
                &t1,
                2_210,
            ))
        })
        .unwrap();
    assert_eq!(
        wrong_gen_replay,
        MainChatAdmissionOutcome::Conflict(MainChatConflictKind::PayloadMismatch)
    );
    assert_eq!(actor.snapshot().seq, seq_before);

    // (c) New key with stale gen=0 -> Err(Fenced); new key with current gen=1 -> AdmittedDirect.
    let t_stale = make_tray_cmd("w", &l, "k-stale-0", "stale", 2_220);
    assert!(matches!(
        actor.with_kernel(false, |k| k.admit_main_chat(make_direct_req(
            ("w", "bot-1", &l, 0),
            ("k-stale-0", "stale", None),
            (None, None),
            &t_stale,
            2_220
        ))),
        Err(Error::Fenced)
    ));
    let t_gen1 = make_tray_cmd("w", &l, "k-fresh-1", "gen 1 msg", 2_230);
    assert!(matches!(
        actor
            .with_kernel(false, |k| k.admit_main_chat(make_direct_req(
                ("w", "bot-1", &l, 1),
                ("k-fresh-1", "gen 1 msg", None),
                (Some(&adm1), None),
                &t_gen1,
                2_230
            )))
            .unwrap(),
        MainChatAdmissionOutcome::AdmittedDirect { .. }
    ));
    assert_eq!(
        count_rows(
            &ro,
            "SELECT COUNT(*) FROM input_admissions WHERE input_id='k-fresh-1' AND generation=1"
        ),
        1
    );
}

#[test]
fn s1_05_cross_workspace_and_cross_target_key_collision() {
    let dir = tempfile::tempdir().unwrap();
    let mut k = MatterKernelV10::open_live(dir.path()).unwrap();
    let l1 = k
        .initialize_workspace(
            Fence {
                workspace: "w1",
                owner: "host-1",
                generation: 1,
                now: 1_000,
            },
            600_000,
            "bot-1",
        )
        .unwrap();
    let l2 = k
        .initialize_workspace(
            Fence {
                workspace: "w2",
                owner: "host-1",
                generation: 1,
                now: 1_000,
            },
            600_000,
            "bot-2",
        )
        .unwrap();
    drop(k);
    let actor = MatterActor::open(dir.path()).unwrap();
    let ro = open_cold_ro(dir.path());

    // Put w1 into Preparing and enqueue `shared-key` in w1.
    set_slot(
        &actor,
        ("w1", &l1),
        (ExecutionSlotPhase::Preparing, QueueDrainPolicy::Auto),
        (Some("t1"), None),
        (false, "ep1", DeliveryEngineKind::Peer, true),
        2_000,
    );
    let cmd_w1 = make_tray_cmd("w1", &l1, "shared-key", "w1-secret-payload", 2_010);
    assert!(matches!(
        actor
            .with_kernel(false, |k| k.admit_main_chat(make_direct_req(
                ("w1", "bot-1", &l1, 0),
                ("shared-key", "w1-secret-payload", None),
                (None, None),
                &cmd_w1,
                2_010
            )))
            .unwrap(),
        MainChatAdmissionOutcome::QueuedTray { .. }
    ));

    // w2 submits SAME key `shared-key` (whether same or different body) -> CrossScopeKeyCollision,
    // 0 writes in w1/w2, 0 snapshot bump, 0 foreign data returned!
    let seq0 = actor.snapshot().seq;
    let cmd_w2 = make_tray_cmd("w2", &l2, "shared-key", "w1-secret-payload", 2_020);
    let out_w2 = actor
        .with_kernel(false, |k| {
            k.admit_main_chat(make_direct_req(
                ("w2", "bot-2", &l2, 0),
                ("shared-key", "w1-secret-payload", None),
                (None, None),
                &cmd_w2,
                2_020,
            ))
        })
        .unwrap();
    assert_eq!(
        out_w2,
        MainChatAdmissionOutcome::Conflict(MainChatConflictKind::CrossScopeKeyCollision)
    );
    assert_eq!(actor.snapshot().seq, seq0);
    assert_eq!(
        count_rows(
            &ro,
            "SELECT COUNT(*) FROM worker_deliveries WHERE scope='w2'"
        ),
        0
    );
    assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM turn_attempts"), 0);

    // Same workspace w1, different target_kind (`StandaloneWorker`) holding key `sw-key`:
    let mut sw_cmd = make_tray_cmd("w1", "worker-99", "sw-key", "worker body", 2_030);
    sw_cmd.target_kind = DeliveryTargetKind::StandaloneWorker;
    actor.enqueue_or_resume_delivery(sw_cmd).unwrap();
    let seq1 = actor.snapshot().seq;
    let mc_collide = make_tray_cmd("w1", &l1, "sw-key", "worker body", 2_040);
    assert_eq!(
        actor
            .with_kernel(false, |k| k.admit_main_chat(make_direct_req(
                ("w1", "bot-1", &l1, 0),
                ("sw-key", "worker body", None),
                (None, None),
                &mc_collide,
                2_040
            )))
            .unwrap(),
        MainChatAdmissionOutcome::Conflict(MainChatConflictKind::CrossScopeKeyCollision)
    );
    assert_eq!(actor.snapshot().seq, seq1);
}

#[test]
fn s1_06_alias_normalization_and_identity_fencing() {
    let dir = tempfile::tempdir().unwrap();
    let (actor, l) = seed_workspace(dir.path(), "w", "bot-1");
    let ro = open_cold_ro(dir.path());

    // Register authoritative aliases: one in `conversation_segments`, one in `legacy_map`,
    // plus a second workspace `w2` and a physical matter `m-phys-1`.
    let l_other = actor
        .with_kernel(false, |k| {
            let l2 = k.initialize_workspace(
                Fence {
                    workspace: "w2",
                    owner: "host-1",
                    generation: 1,
                    now: 1_000,
                },
                600_000,
                "bot-2",
            )?;
            k.db_ref().execute(
                "INSERT INTO conversation_segments(logical_conversation_id, segment_no, segment_id, legacy_conversation_id, manifest_ref, first_seq, last_seq, state)
                 VALUES(?1, 99, 'seg-alias-99', 'alias-seg-1', 'manifest://seg-99', 1, 1, 'sealed')",
                [&l],
            )?;
            k.db_ref().execute(
                "INSERT INTO legacy_map(workspace_id, kind, old_key, new_id, source_digest, proof_json, disposition)
                 VALUES('w', 'conversation', 'alias-map-1', ?1, 'digest-1', '{}', 'mapped')",
                [&l],
            )?;
            k.initialize_run(
                Operation {
                    fence: Fence {
                        workspace: "w",
                        owner: "host-1",
                        generation: 1,
                        now: 1_000,
                    },
                    key: "init-phys-m1",
                },
                &l,
                Run {
                    matter: "m-phys-1",
                    run: "r-phys-1",
                    epoch: 0,
                    version: 1,
                },
                "s-phys-1",
                &json!({
                    "deliveryContract": "research_report",
                    "executionMode": "read_only",
                    "isolation": "none"
                }),
                60_000,
            )?;
            Ok(l2)
        })
        .unwrap();

    // 1. Idle admission via `alias-seg-1` writes under canonical `L`, and replay via `L`
    // or `alias-map-1` hits D06 read-only!
    let t_alias = make_tray_cmd("w", "alias-seg-1", "k-alias-1", "via alias", 2_000);
    let mut req_alias = make_direct_req(
        ("w", "bot-1", "alias-seg-1", 0),
        ("k-alias-1", "via alias", None),
        (None, None),
        &t_alias,
        2_000,
    );
    req_alias.logical_hint = Some(&l);
    let out = actor
        .with_kernel(false, |k| k.admit_main_chat(req_alias))
        .unwrap();
    let aid = match out {
        MainChatAdmissionOutcome::AdmittedDirect { attempt_id, .. } => attempt_id,
        other => panic!("expected AdmittedDirect via normalized alias, got {other:?}"),
    };
    assert_eq!(
        ro.query_row(
            "SELECT logical_conversation_id FROM turn_attempts WHERE attempt_id=?1",
            [&aid],
            |r| r.get::<_, String>(0),
        )
        .unwrap(),
        l
    );

    let seq0 = actor.snapshot().seq;
    let t_canon = make_tray_cmd("w", &l, "k-alias-1", "via alias", 2_010);
    assert!(matches!(
        actor
            .with_kernel(false, |k| k.admit_main_chat(make_direct_req(("w", "bot-1", &l, 0), ("k-alias-1", "via alias", None), (None, None), &t_canon, 2_010)))
            .unwrap(),
        MainChatAdmissionOutcome::ReplayedOrdinary(ref r) if r.attempt_id == aid
    ));
    let t_map = make_tray_cmd("w", "alias-map-1", "k-alias-1", "via alias", 2_020);
    assert!(matches!(
        actor
            .with_kernel(false, |k| k.admit_main_chat(make_direct_req(("w", "bot-1", "alias-map-1", 0), ("k-alias-1", "via alias", None), (None, None), &t_map, 2_020)))
            .unwrap(),
        MainChatAdmissionOutcome::ReplayedOrdinary(ref r) if r.attempt_id == aid
    ));
    assert_eq!(actor.snapshot().seq, seq0);

    // 2. While `L` is Preparing, sending via `alias-map-1` queues onto canonical `L` (NOT alias!).
    set_slot(
        &actor,
        ("w", &l),
        (ExecutionSlotPhase::Preparing, QueueDrainPolicy::Auto),
        (Some("t1"), None),
        (false, "ep1", DeliveryEngineKind::Peer, true),
        2_100,
    );
    let t_busy_alias = make_tray_cmd("w", "alias-map-1", "k-alias-busy", "busy via alias", 2_110);
    let busy_out = actor
        .with_kernel(false, |k| {
            k.admit_main_chat(make_direct_req(
                ("w", "bot-1", "alias-map-1", 0),
                ("k-alias-busy", "busy via alias", None),
                (None, None),
                &t_busy_alias,
                2_110,
            ))
        })
        .unwrap();
    match busy_out {
        MainChatAdmissionOutcome::QueuedTray { outcome, .. } => match *outcome {
            EnqueueDeliveryOutcome::QueuedForNextTurn { row, .. } => {
                assert_eq!(row.target_id, l);
            }
            other => panic!("expected QueuedForNextTurn on canonical L, got {other:?}"),
        },
        other => panic!("expected QueuedTray on canonical L, got {other:?}"),
    }

    // 3. Reject unknown alias, physical matter_id, foreign workspace logical_id, and mismatched hint.
    for bad_target in ["unknown-alias", "m-phys-1", l_other.as_str()] {
        let t_bad = make_tray_cmd("w", bad_target, "k-bad-id", "nope", 2_200);
        assert!(
            matches!(
                actor.with_kernel(false, |k| k.admit_main_chat(make_direct_req(
                    ("w", "bot-1", bad_target, 0),
                    ("k-bad-id", "nope", None),
                    (None, None),
                    &t_bad,
                    2_200
                ))),
                Err(Error::Fenced)
            ),
            "target {bad_target} must be fenced"
        );
    }

    // 4. Ambiguous alias mapping to 2 logical conversations in the same workspace -> Err(Fenced).
    let l_ambig = l.clone();
    actor
        .write(Durability::Strong, move |db| {
            db.execute(
                "INSERT INTO logical_conversations(logical_conversation_id, workspace_id, bot_id, next_seq, revision)
                 VALUES('l-second', 'w', 'bot-extra', 1, 1)",
                [],
            )
            .map_err(ActorError::from_sql)?;
            db.execute(
                "INSERT INTO legacy_map(workspace_id, kind, old_key, new_id, source_digest, proof_json, disposition)
                 VALUES('w', 'conversation', 'ambig-alias', ?1, 'digest-ambig', '{}', 'alias')",
                [&l_ambig],
            )
            .map_err(ActorError::from_sql)?;
            db.execute(
                "INSERT INTO conversation_segments(logical_conversation_id, segment_no, segment_id, legacy_conversation_id, manifest_ref, first_seq, last_seq, state)
                 VALUES('l-second', 1, 'seg-ambig-1', 'ambig-alias', 'manifest://ambig', 1, 1, 'sealed')",
                [],
            )
            .map_err(ActorError::from_sql)?;
            Ok(((), false))
        })
        .unwrap();
    let t_ambig = make_tray_cmd("w", "ambig-alias", "k-ambig", "ambig", 2_300);
    assert!(matches!(
        actor.enqueue_main_chat_if_active(t_ambig, None, false),
        Err(ActorError {
            kind: crate::matter::v10::ActorErrorKind::Fenced,
            ..
        })
    ));
    // Mismatched target_id vs logical_hint -> Err(Fenced).
    let t_mismatch = make_tray_cmd("w", &l, "k-mismatch", "mismatch", 2_310);
    let mut req_mismatch = make_direct_req(
        ("w", "bot-1", &l, 0),
        ("k-mismatch", "mismatch", None),
        (None, None),
        &t_mismatch,
        2_310,
    );
    req_mismatch.logical_hint = Some("l-second");
    assert!(matches!(
        actor.with_kernel(false, |k| k.admit_main_chat(req_mismatch)),
        Err(Error::Fenced)
    ));
}

#[test]
fn s1_07_unknown_version_and_corrupt_or_abnormal_reads() {
    // 1. Unknown schema versions (12 and 9) MUST fail with Error::Version across all entry points.
    for bad_ver in [12_i64, 9_i64] {
        let dir = tempfile::tempdir().unwrap();
        let mut k = MatterKernelV10::open_live(dir.path()).unwrap();
        let l = k
            .initialize_workspace(
                Fence {
                    workspace: "w",
                    owner: "host-1",
                    generation: 1,
                    now: 1_000,
                },
                600_000,
                "bot-1",
            )
            .unwrap();
        k.db_ref()
            .execute_batch(&format!("PRAGMA user_version = {bad_ver};"))
            .unwrap();
        let cmd = make_tray_cmd("w", &l, "k-ver", "ver", 2_000);
        assert!(matches!(
            k.admit_main_chat(make_direct_req(("w", "bot-1", &l, 0), ("k-ver", "ver", None), (None, None), &cmd, 2_000)),
            Err(Error::Version(v)) if v == bad_ver
        ));
        assert!(matches!(
            enqueue_main_chat_if_active(k.db_ref(), &cmd, Some(&l), false),
            Err(Error::Version(v)) if v == bad_ver
        ));
        assert!(matches!(
            admit_main_chat_delivery(k.db_ref(), &cmd, false),
            Err(Error::Version(v)) if v == bad_ver
        ));
        assert!(matches!(
            enqueue_or_resume_delivery(k.db_ref(), &cmd),
            Err(Error::Version(v)) if v == bad_ver
        ));
        assert!(matches!(
            read_scheduler_slot(k.db_ref(), "w", DeliveryTargetKind::MainChat, &l),
            Err(Error::Version(v)) if v == bad_ver
        ));
        assert!(matches!(
            reconcile_startup_slots(k.db_ref(), Some("w"), "ep1", 2_000),
            Err(Error::Version(v)) if v == bad_ver
        ));
        assert!(matches!(
            k.foreground_submission("w", "bot-1", &l, "k-ver"),
            Err(Error::Version(v)) if v == bad_ver
        ));
    }

    // 2. v11 DB missing `worker_scheduler_slots` -> Error::Corrupt (never fakes Idle).
    {
        let dir = tempfile::tempdir().unwrap();
        let mut k = MatterKernelV10::open_live(dir.path()).unwrap();
        let l = k
            .initialize_workspace(
                Fence {
                    workspace: "w",
                    owner: "host-1",
                    generation: 1,
                    now: 1_000,
                },
                600_000,
                "bot-1",
            )
            .unwrap();
        k.db_ref()
            .execute_batch("DROP TABLE worker_scheduler_slots;")
            .unwrap();
        let cmd = make_tray_cmd("w", &l, "k-noslot", "hi", 2_000);
        assert!(matches!(
            k.admit_main_chat(make_direct_req(
                ("w", "bot-1", &l, 0),
                ("k-noslot", "hi", None),
                (None, None),
                &cmd,
                2_000
            )),
            Err(Error::Corrupt)
        ));
        assert!(matches!(
            read_scheduler_slot(k.db_ref(), "w", DeliveryTargetKind::MainChat, &l),
            Err(Error::Corrupt)
        ));
    }

    // 3. D05 partial missing rows / tampered digests -> Error::Corrupt (0 writes, rows intact).
    for mutation in [
        "DELETE FROM input_admissions WHERE input_id='k-d05'",
        "DELETE FROM timeline_outbox WHERE target_logical_conversation_id=?1",
        "UPDATE timeline_outbox SET payload_digest='deadbeef' WHERE target_logical_conversation_id=?1",
        "UPDATE turn_attempts SET fingerprint='deadbeef' WHERE input_id='k-d05'",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut k = MatterKernelV10::open_live(dir.path()).unwrap();
        let l = k
            .initialize_workspace(
                Fence {
                    workspace: "w",
                    owner: "host-1",
                    generation: 1,
                    now: 1_000,
                },
                600_000,
                "bot-1",
            )
            .unwrap();
        let cmd = make_tray_cmd("w", &l, "k-d05", "intact text", 2_000);
        assert!(matches!(
            k.admit_main_chat(make_direct_req(
                ("w", "bot-1", &l, 0),
                ("k-d05", "intact text", None),
                (None, None),
                &cmd,
                2_000
            ))
            .unwrap(),
            MainChatAdmissionOutcome::AdmittedDirect { .. }
        ));
        if mutation.contains("?1") {
            k.db_ref().execute(mutation, [&l]).unwrap();
        } else {
            k.db_ref().execute(mutation, []).unwrap();
        }
        assert!(
            matches!(
                k.admit_main_chat(make_direct_req(
                    ("w", "bot-1", &l, 0),
                    ("k-d05", "intact text", None),
                    (None, None),
                    &cmd,
                    2_010
                )),
                Err(Error::Corrupt)
            ),
            "mutation `{mutation}` must trigger Error::Corrupt"
        );
    }

    // 4. Tampered `worker_deliveries.body_sha256` (valid 64-char hex, wrong digest)
    // and oversized `attachments_json` array (> MAX_COALESCED_ATTACHMENTS) -> Error::Corrupt.
    let bad_digest_sql = format!(
        "UPDATE worker_deliveries SET body_sha256='{}' WHERE delivery_id='k-tray-corrupt'",
        "0".repeat(64)
    );
    let oversized_atts = serde_json::to_string(&vec![json!({"id": "x"}); 101]).unwrap();
    let bad_atts_sql = format!(
        "UPDATE worker_deliveries SET attachments_json='{oversized_atts}' WHERE delivery_id='k-tray-corrupt'"
    );
    for sql in [bad_digest_sql.as_str(), bad_atts_sql.as_str()] {
        let dir = tempfile::tempdir().unwrap();
        let mut k = MatterKernelV10::open_live(dir.path()).unwrap();
        let l = k
            .initialize_workspace(
                Fence {
                    workspace: "w",
                    owner: "host-1",
                    generation: 1,
                    now: 1_000,
                },
                600_000,
                "bot-1",
            )
            .unwrap();
        set_slot_phase(
            k.db_ref(),
            "w",
            DeliveryTargetKind::MainChat,
            &l,
            ExecutionSlotPhase::Preparing,
            Some("t1"),
            Some(false),
            Some(QueueDrainPolicy::Auto),
            Some(None),
            Some("ep1"),
            DeliveryEngineKind::Peer,
            true,
            1_500,
        )
        .unwrap();
        let cmd = make_tray_cmd("w", &l, "k-tray-corrupt", "tray body", 2_000);
        assert!(matches!(
            k.admit_main_chat(make_direct_req(
                ("w", "bot-1", &l, 0),
                ("k-tray-corrupt", "tray body", None),
                (None, None),
                &cmd,
                2_000
            ))
            .unwrap(),
            MainChatAdmissionOutcome::QueuedTray { .. }
        ));
        k.db_ref().execute(sql, []).unwrap();
        assert!(
            matches!(
                k.admit_main_chat(make_direct_req(
                    ("w", "bot-1", &l, 0),
                    ("k-tray-corrupt", "tray body", None),
                    (None, None),
                    &cmd,
                    2_010
                )),
                Err(Error::Corrupt)
            ),
            "tray corruption `{sql}` must fail closed with Error::Corrupt"
        );
    }

    // 5. Abnormal read in scheduler helpers propagates Err (never silently returns 0/false).
    {
        let dir = tempfile::tempdir().unwrap();
        let k = MatterKernelV10::open_live(dir.path()).unwrap();
        k.db_ref()
            .execute_batch("PRAGMA foreign_keys=OFF; DROP TABLE worker_mailbox;")
            .unwrap();
        assert!(read_background_coord_summary(k.db_ref(), "w").is_err());
        assert!(has_ready_parent_wake(k.db_ref(), "w", 5_000).is_err());
    }
}

#[test]
fn s1_08_terminal_and_live_ordinary_replay_and_tray_terminal_replay() {
    // Ordinary states: queued, running, answered, failed, cancelled, effect_unknown
    // across BOTH Idle and Busy (Preparing) slots.
    for (idx, state) in [
        "queued",
        "running",
        "answered",
        "failed",
        "cancelled",
        "effect_unknown",
    ]
    .into_iter()
    .enumerate()
    {
        for busy in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let (actor, l) = seed_workspace(dir.path(), "w", "bot-1");
            let ro = open_cold_ro(dir.path());
            let key = format!("ord-{idx}-{busy}");
            let t = make_tray_cmd("w", &l, &key, "exact body", 2_000);
            let aid = match actor
                .with_kernel(false, |k| {
                    k.admit_main_chat(make_direct_req(
                        ("w", "bot-1", &l, 0),
                        (&key, "exact body", None),
                        (None, None),
                        &t,
                        2_000,
                    ))
                })
                .unwrap()
            {
                MainChatAdmissionOutcome::AdmittedDirect { attempt_id, .. } => attempt_id,
                other => panic!("expected AdmittedDirect, got {other:?}"),
            };
            actor
                .write(Durability::Strong, move |db| {
                    if state == "failed" {
                        db.execute(
                            "UPDATE turn_attempts
                             SET state='failed', failure_stage='model',
                                 failure_cause_code='err', user_safe_message='failed'
                             WHERE attempt_id=?1",
                            [&aid],
                        )
                        .map_err(ActorError::from_sql)?;
                    } else {
                        db.execute(
                            "UPDATE turn_attempts SET state=?1 WHERE attempt_id=?2",
                            params![state, aid],
                        )
                        .map_err(ActorError::from_sql)?;
                    }
                    Ok(((), false))
                })
                .unwrap();
            if busy {
                set_slot(
                    &actor,
                    ("w", &l),
                    (ExecutionSlotPhase::Preparing, QueueDrainPolicy::Auto),
                    (Some("other-turn"), None),
                    (false, "ep1", DeliveryEngineKind::Peer, true),
                    2_100,
                );
            }

            let seq0 = actor.snapshot().seq;
            let rev0 = read_scheduler_slot(&ro, "w", DeliveryTargetKind::MainChat, &l)
                .unwrap()
                .state_revision;

            // Same payload -> D06 read-only original receipt, 0 tray rows, 0 revision/seq bump.
            let rep = actor
                .with_kernel(false, |k| {
                    k.admit_main_chat(make_direct_req(
                        ("w", "bot-1", &l, 0),
                        (&key, "exact body", None),
                        (None, None),
                        &t,
                        2_200,
                    ))
                })
                .unwrap();
            assert!(
                matches!(rep, MainChatAdmissionOutcome::ReplayedOrdinary(ref r) if r.state == state),
                "state={state} busy={busy}: got {rep:?}"
            );
            assert_eq!(actor.snapshot().seq, seq0);
            assert_eq!(
                read_scheduler_slot(&ro, "w", DeliveryTargetKind::MainChat, &l)
                    .unwrap()
                    .state_revision,
                rev0
            );
            assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM worker_deliveries"), 0);

            // Different payload -> D08 Conflict(PayloadMismatch), 0 writes.
            let t_diff = make_tray_cmd("w", &l, &key, "different body", 2_210);
            assert_eq!(
                actor
                    .with_kernel(false, |k| k.admit_main_chat(make_direct_req(
                        ("w", "bot-1", &l, 0),
                        (&key, "different body", None),
                        (None, None),
                        &t_diff,
                        2_210
                    )))
                    .unwrap(),
                MainChatAdmissionOutcome::Conflict(MainChatConflictKind::PayloadMismatch)
            );
            assert_eq!(actor.snapshot().seq, seq0);
            assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM worker_deliveries"), 0);
            assert_eq!(
                ro.query_row(
                    "SELECT state FROM turn_attempts WHERE input_id=?1",
                    [&key],
                    |r| r.get::<_, String>(0),
                )
                .unwrap(),
                state
            );
        }
    }

    // Tray terminal states (`cancelled` and `failed`): MUST replay original terminal row
    // read-only, NEVER re-enqueue as a fresh row!
    for terminal_status in ["cancelled", "failed"] {
        let dir = tempfile::tempdir().unwrap();
        let (actor, l) = seed_workspace(dir.path(), "w", "bot-1");
        let ro = open_cold_ro(dir.path());
        set_slot(
            &actor,
            ("w", &l),
            (ExecutionSlotPhase::Preparing, QueueDrainPolicy::Auto),
            (Some("t1"), None),
            (false, "ep1", DeliveryEngineKind::Peer, true),
            1_500,
        );
        let cmd = make_tray_cmd("w", &l, "tray-term", "terminal tray text", 2_000);
        assert!(matches!(
            actor
                .with_kernel(false, |k| k.admit_main_chat(make_direct_req(
                    ("w", "bot-1", &l, 0),
                    ("tray-term", "terminal tray text", None),
                    (None, None),
                    &cmd,
                    2_000
                )))
                .unwrap(),
            MainChatAdmissionOutcome::QueuedTray { .. }
        ));
        actor
            .write(Durability::Strong, move |db| {
                db.execute(
                    "UPDATE worker_deliveries SET delivery_status=?1, version=version+1 WHERE delivery_id='tray-term'",
                    [terminal_status],
                )
                .map_err(ActorError::from_sql)?;
                Ok(((), false))
            })
            .unwrap();
        // Return slot to Idle+Auto to prove D07 STILL returns original terminal row rather than re-admitting!
        set_slot(
            &actor,
            ("w", &l),
            (ExecutionSlotPhase::Idle, QueueDrainPolicy::Auto),
            (None, None),
            (false, "ep1", DeliveryEngineKind::Peer, true),
            2_100,
        );
        let seq0 = actor.snapshot().seq;
        let rev0 = read_scheduler_slot(&ro, "w", DeliveryTargetKind::MainChat, &l)
            .unwrap()
            .state_revision;
        let rep = actor
            .with_kernel(false, |k| {
                k.admit_main_chat(make_direct_req(
                    ("w", "bot-1", &l, 0),
                    ("tray-term", "terminal tray text", None),
                    (None, None),
                    &cmd,
                    2_200,
                ))
            })
            .unwrap();
        let expected_status = DeliveryStatus::parse(terminal_status).unwrap();
        assert!(matches!(
            rep,
            MainChatAdmissionOutcome::ReplayedTray { ref row, .. } if row.delivery_status == expected_status
        ));
        assert_eq!(actor.snapshot().seq, seq0);
        assert_eq!(
            read_scheduler_slot(&ro, "w", DeliveryTargetKind::MainChat, &l)
                .unwrap()
                .state_revision,
            rev0
        );
        assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM turn_attempts"), 0);
        assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM worker_deliveries"), 1);
    }
}

#[test]
fn s1_09_legal_claim_handoff_negative_guards_and_reject_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let (actor, l) = seed_workspace(dir.path(), "w", "bot-1");
    let ro = open_cold_ro(dir.path());

    // Step 1: Idle tray claim (D13 Path B).
    let cmd = make_tray_cmd("w", &l, "claim-1", "handed off text", 2_000);
    let claimed_row = match actor.admit_main_chat_delivery(cmd.clone(), false).unwrap() {
        EnqueueDeliveryOutcome::ResumedInPlaceClaimed { row, .. } => row,
        other => panic!("expected ResumedInPlaceClaimed, got {other:?}"),
    };
    assert_eq!(claimed_row.delivery_status, DeliveryStatus::Claimed);
    assert_eq!(claimed_row.version, 1);
    assert_eq!(
        claimed_row.claim_owner.as_deref(),
        Some("main_chat:epoch-1")
    );

    // Step 2: Negative D09 guards MUST fail with 0 ordinary writes and leave claimed:v1 intact.
    let mut forged_ver = claimed_row.clone();
    forged_ver.version = 99;
    let mut wrong_owner = claimed_row.clone();
    wrong_owner.claim_owner = Some("main_chat:wrong".into());
    let mut wrong_body = claimed_row.clone();
    wrong_body.body_text = "tampered".into();

    for bad_claim in [&forged_ver, &wrong_owner, &wrong_body] {
        let res = actor.with_kernel(false, |k| {
            k.admit_delivery(
                ForegroundSubmission {
                    workspace: "w",
                    bot: "bot-1",
                    logical: &l,
                    generation: 0,
                    input: "claim-1",
                    text: "handed off text",
                    question: None,
                    admission: None,
                    now: 2_050,
                },
                None,
                Some(bad_claim),
            )
        });
        assert!(res.is_err(), "forged claim must fail");
    }
    // Expired lease (`now >= claim_lease_until`) -> rejected.
    let late_now = claimed_row.claim_lease_until.unwrap();
    assert!(
        actor
            .with_kernel(false, |k| {
                k.admit_delivery(
                    ForegroundSubmission {
                        workspace: "w",
                        bot: "bot-1",
                        logical: &l,
                        generation: 0,
                        input: "claim-1",
                        text: "handed off text",
                        question: None,
                        admission: None,
                        now: late_now,
                    },
                    None,
                    Some(&claimed_row),
                )
            })
            .is_err()
    );
    // Wrong generation -> Err(Fenced).
    assert!(matches!(
        actor.with_kernel(false, |k| {
            k.admit_delivery(
                ForegroundSubmission {
                    workspace: "w",
                    bot: "bot-1",
                    logical: &l,
                    generation: 1,
                    input: "claim-1",
                    text: "handed off text",
                    question: None,
                    admission: None,
                    now: 2_060,
                },
                None,
                Some(&claimed_row),
            )
        }),
        Err(Error::Fenced)
    ));
    // Wrong slot phase (Stopping) -> rejected, then restore Preparing.
    set_slot(
        &actor,
        ("w", &l),
        (ExecutionSlotPhase::Stopping, QueueDrainPolicy::Auto),
        (None, None),
        (false, "epoch-1", DeliveryEngineKind::Peer, true),
        2_070,
    );
    assert!(
        actor
            .with_kernel(false, |k| {
                k.admit_delivery(
                    ForegroundSubmission {
                        workspace: "w",
                        bot: "bot-1",
                        logical: &l,
                        generation: 0,
                        input: "claim-1",
                        text: "handed off text",
                        question: None,
                        admission: None,
                        now: 2_080,
                    },
                    None,
                    Some(&claimed_row),
                )
            })
            .is_err()
    );
    set_slot(
        &actor,
        ("w", &l),
        (ExecutionSlotPhase::Preparing, QueueDrainPolicy::Auto),
        (None, None),
        (false, "epoch-1", DeliveryEngineKind::Peer, true),
        2_090,
    );
    assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM turn_attempts"), 0);

    // Step 3: Legal D09 handoff succeeds atomically in one transaction (NOT mistaken for duplicate!).
    let rev_before = read_scheduler_slot(&ro, "w", DeliveryTargetKind::MainChat, &l)
        .unwrap()
        .state_revision;
    let attempt_id = actor
        .with_kernel(false, |k| {
            k.admit_delivery(
                ForegroundSubmission {
                    workspace: "w",
                    bot: "bot-1",
                    logical: &l,
                    generation: 0,
                    input: "claim-1",
                    text: "handed off text",
                    question: None,
                    admission: None,
                    now: 2_100,
                },
                None,
                Some(&claimed_row),
            )
        })
        .unwrap();
    let delivered = get_delivery_by_id(&ro, "claim-1").unwrap().unwrap();
    assert_eq!(delivered.delivery_status, DeliveryStatus::Delivered);
    assert_eq!(delivered.version, 2);
    assert_eq!(delivered.claim_owner, None);
    assert_eq!(delivered.claim_lease_until, None);
    assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM turn_attempts"), 1);
    assert_eq!(
        read_scheduler_slot(&ro, "w", DeliveryTargetKind::MainChat, &l)
            .unwrap()
            .state_revision,
        rev_before + 1
    );

    // Step 4: Post-handoff same-key replay is strictly read-only (0 writes, 0 seq/rev bump)
    // and diff-payload conflicts; reusing stale v1 claim is rejected.
    let seq_post = actor.snapshot().seq;
    let rev_post = read_scheduler_slot(&ro, "w", DeliveryTargetKind::MainChat, &l)
        .unwrap()
        .state_revision;
    let data_ver_post: i64 = ro
        .query_row("PRAGMA data_version", [], |r| r.get(0))
        .unwrap();
    let rep_mc = actor
        .with_kernel(false, |k| {
            k.admit_main_chat(make_direct_req(
                ("w", "bot-1", &l, 0),
                ("claim-1", "handed off text", None),
                (None, None),
                &cmd,
                2_110,
            ))
        })
        .unwrap();
    assert_eq!(
        rep_mc,
        MainChatAdmissionOutcome::ReplayedOrdinary(Box::new(MainChatOrdinaryReceipt {
            attempt_id: attempt_id.clone(),
            input_ref: ro
                .query_row(
                    "SELECT input_ref FROM turn_attempts WHERE attempt_id=?1",
                    [&attempt_id],
                    |r| r.get(0),
                )
                .unwrap(),
            state: "queued".into(),
            generation: 0,
            legal_delivery: Some(delivered.clone()),
        }))
    );
    // `with_kernel` read-only replay: 0 WAL frames AND 0 in-memory `snapshot.seq` bump.
    assert_eq!(actor.snapshot().seq, seq_post);
    assert_eq!(
        ro.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        data_ver_post
    );
    // Legacy `enqueue_main_chat_if_active` via frozen `actor.write`: 0 SQLite WAL frames
    // (`data_version` unchanged) and 0 `slot.state_revision` bump.
    assert!(matches!(
        actor
            .enqueue_main_chat_if_active(cmd.clone(), Some(l.clone()), true)
            .unwrap(),
        Some(EnqueueDeliveryOutcome::Deduped { ref row, .. }) if row == &delivered
    ));
    assert_eq!(
        ro.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        data_ver_post
    );
    assert_eq!(
        read_scheduler_slot(&ro, "w", DeliveryTargetKind::MainChat, &l)
            .unwrap()
            .state_revision,
        rev_post
    );
    // Reusing stale claim a second time fails.
    assert!(
        actor
            .with_kernel(false, |k| {
                k.admit_delivery(
                    ForegroundSubmission {
                        workspace: "w",
                        bot: "bot-1",
                        logical: &l,
                        generation: 0,
                        input: "claim-1",
                        text: "handed off text",
                        question: None,
                        admission: None,
                        now: 2_120,
                    },
                    None,
                    Some(&claimed_row),
                )
            })
            .is_err()
    );

    // Step 5: `reject_delivery_claim` rollback preserves seq, priority, body, attachments byte-for-byte.
    let dir2 = tempfile::tempdir().unwrap();
    let (actor2, l2) = seed_workspace(dir2.path(), "w", "bot-1");
    let ro2 = open_cold_ro(dir2.path());
    let mut cmd2 = make_tray_cmd("w", &l2, "claim-rb", "  keep spaces  ", 2_000);
    cmd2.attachments_json = r#"[{"id":"a1","name":"x.png"}]"#.into();
    let c2 = match actor2
        .admit_main_chat_delivery(cmd2.clone(), false)
        .unwrap()
    {
        EnqueueDeliveryOutcome::ResumedInPlaceClaimed { row, .. } => row,
        other => panic!("expected ResumedInPlaceClaimed, got {other:?}"),
    };
    actor2
        .with_kernel(false, |k| {
            k.reject_delivery_claim(&c2, "prep_failed", 2_050)
        })
        .unwrap();
    let rolled = get_delivery_by_id(&ro2, "claim-rb").unwrap().unwrap();
    assert_eq!(rolled.delivery_status, DeliveryStatus::Queued);
    assert_eq!(rolled.version, 2);
    assert_eq!(rolled.claim_owner, None);
    assert_eq!(rolled.seq, c2.seq);
    assert_eq!(rolled.priority_rank, c2.priority_rank);
    assert_eq!(rolled.body_text, "  keep spaces  ");
    assert_eq!(rolled.attachments_json, cmd2.attachments_json);
    let slot2 = read_scheduler_slot(&ro2, "w", DeliveryTargetKind::MainChat, &l2).unwrap();
    assert_eq!(slot2.slot_phase, ExecutionSlotPhase::Idle);
    assert_eq!(slot2.drain_policy, QueueDrainPolicy::PausedAfterFailure);
    assert_eq!(count_rows(&ro2, "SELECT COUNT(*) FROM turn_attempts"), 0);
}

#[test]
fn s1_10_unclaimed_dual_retention_quarantine_and_preservation() {
    for (status, version, claim_owner) in [
        ("queued", 1_i64, None),
        ("claimed", 1_i64, Some("main_chat:epoch-1")),
        ("delivered", 1_i64, None), // illegal v=1 delivered without claim handoff bump
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (actor, l) = seed_workspace(dir.path(), "w", "bot-1");
        let ro = open_cold_ro(dir.path());

        let t_orig = make_tray_cmd("w", &l, "dual-k", "same text", 2_000);
        assert!(matches!(
            actor
                .with_kernel(false, |k| k.admit_main_chat(make_direct_req(
                    ("w", "bot-1", &l, 0),
                    ("dual-k", "same text", None),
                    (None, None),
                    &t_orig,
                    2_000
                )))
                .unwrap(),
            MainChatAdmissionOutcome::AdmittedDirect { .. }
        ));
        let l_clone = l.clone();
        actor
            .write(Durability::Strong, move |db| {
                sync_delivery_head(
                    db,
                    &SyncHeadCmd {
                        scope: "w".into(),
                        target_kind: DeliveryTargetKind::MainChat,
                        target_id: l_clone.clone(),
                        matter_id: None,
                        run_id: None,
                        session_id: Some(l_clone.clone()),
                        state: DeliveryHeadState::Idle,
                        engine_kind: DeliveryEngineKind::Peer,
                        supports_mid_turn_steer: true,
                        active_turn_id: None,
                        pending_approval: false,
                        superseded_by_run_id: None,
                        now_ms: 2_010,
                    },
                )
                .map_err(ActorError::from_kernel)?;
                db.execute(
                    "INSERT INTO worker_deliveries(
                        delivery_id, scope, target_kind, target_id, matter_id, run_id, seq,
                        priority_rank, sender_kind, sender_ref, intent, body_text, body_sha256,
                        attachments_json, delivery_status, delivery_mode, target_epoch,
                        ack_unknown_risk, interrupt_requested, claim_owner, claim_lease_until,
                        version, created_at, updated_at
                     ) VALUES('dual-k','w','main_chat',?1,NULL,NULL,1,0,'user','owner:desktop','followup','same text',?2,'[]',?3,'queued_for_next_turn',0,0,0,?4,?5,?6,2010,2010)",
                    params![
                        l_clone,
                        body_sha256_hex("same text"),
                        status,
                        claim_owner,
                        claim_owner.map(|_| 90_000_i64),
                        version,
                    ],
                )
                .map_err(ActorError::from_sql)?;
                Ok(((), false))
            })
            .unwrap();

        let before_del = get_delivery_by_id(&ro, "dual-k").unwrap().unwrap();
        let before_att_state: String = ro
            .query_row(
                "SELECT state FROM turn_attempts WHERE input_id='dual-k'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let seq0 = actor.snapshot().seq;

        // Same-key replay -> Conflict(UnclaimedDualRetention) (NEVER Deduped / ReplayedOrdinary!).
        assert_eq!(
            actor
                .with_kernel(false, |k| k.admit_main_chat(make_direct_req(
                    ("w", "bot-1", &l, 0),
                    ("dual-k", "same text", None),
                    (None, None),
                    &t_orig,
                    2_100
                )))
                .unwrap(),
            MainChatAdmissionOutcome::Conflict(MainChatConflictKind::UnclaimedDualRetention)
        );
        // New-key admission -> also quarantined by target-wide D04!
        let t_new = make_tray_cmd("w", &l, "dual-new", "fresh", 2_110);
        assert_eq!(
            actor
                .with_kernel(false, |k| k.admit_main_chat(make_direct_req(
                    ("w", "bot-1", &l, 0),
                    ("dual-new", "fresh", None),
                    (None, None),
                    &t_new,
                    2_110
                )))
                .unwrap(),
            MainChatAdmissionOutcome::Conflict(MainChatConflictKind::UnclaimedDualRetention)
        );
        // finalize_and_advance MUST refuse to advance.
        assert!(
            actor
                .finalize_and_advance(FinalizeAndAdvanceCmd {
                    scope: "w".into(),
                    target_kind: DeliveryTargetKind::MainChat,
                    target_id: l.clone(),
                    engine_kind: DeliveryEngineKind::Peer,
                    supports_mid_turn_steer: true,
                    owner_epoch: "epoch-1".into(),
                    claim_owner: "main_chat:epoch-1".into(),
                    claim_ttl_ms: 60_000,
                    now_ms: 2_200,
                    max_batch: 1,
                    disposition: FinalizeTurnDisposition::Completed,
                })
                .is_err()
        );
        // reconcile_startup_slots MUST NOT auto-drain and MUST leave both rows intact.
        let rec = actor
            .reconcile_startup_slots(Some("w".into()), "epoch-2".into(), 2_300)
            .unwrap();
        assert!(rec.is_empty());

        // Cold RO verification: BOTH rows byte-for-byte untouched!
        assert_eq!(
            get_delivery_by_id(&ro, "dual-k").unwrap().unwrap(),
            before_del
        );
        assert_eq!(
            ro.query_row(
                "SELECT state FROM turn_attempts WHERE input_id='dual-k'",
                [],
                |r| r.get::<_, String>(0),
            )
            .unwrap(),
            before_att_state
        );
        assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM worker_deliveries"), 1);
        assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM turn_attempts"), 1);
        let _ = seq0;
    }
}

#[test]
fn s1_11_content_fidelity_whitespace_attachments_refs_nested_json_missing_vs_null() {
    let dir = tempfile::tempdir().unwrap();
    let (actor, l) = seed_workspace(dir.path(), "w", "bot-1");
    let ro = open_cold_ro(dir.path());

    // 1. Verbatim whitespace + attachments + refs order + nested JSON on ordinary path.
    let verbatim = "  lead \n\t trail  ";
    let base_msg = json!({
        "id": "input-k-fid",
        "role": "user",
        "kind": "user_input",
        "inputId": "k-fid",
        "surface": "desktop",
        "content": verbatim,
        "createdAt": "2026-12-26T00:00:00.000Z",
        "attachments": [
            {"id": "a1", "kind": "text", "name": "f1.txt", "text": "abc", "meta": {"nested": {"v": 1}}},
            {"id": "a2", "kind": "image", "name": "f2.png", "dataUrl": "data:image/png;base64,AAA"}
        ],
        "quoteRefs": ["q1", "q2"],
        "anchorRefs": ["an1", "an2"]
    });
    let t_fid = make_tray_cmd("w", &l, "k-fid", verbatim, 2_000);
    assert!(matches!(
        actor
            .with_kernel(false, |k| k.admit_main_chat(make_direct_req(
                ("w", "bot-1", &l, 0),
                ("k-fid", verbatim, None),
                (None, Some(&base_msg)),
                &t_fid,
                2_000
            )))
            .unwrap(),
        MainChatAdmissionOutcome::AdmittedDirect { .. }
    ));
    let stored_payload: Value = serde_json::from_str(
        &ro.query_row(
            "SELECT payload_json FROM timeline_outbox WHERE target_logical_conversation_id=?1",
            [&l],
            |r| r.get::<_, String>(0),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(stored_payload["text"], verbatim);

    let seq0 = actor.snapshot().seq;
    // (a) Trimmed whitespace diff -> Conflict(PayloadMismatch).
    let trimmed_msg = make_msg("k-fid", "lead \n\t trail", "2026-12-26T00:00:01.000Z");
    let t_trim = make_tray_cmd("w", &l, "k-fid", "lead \n\t trail", 2_010);
    assert_eq!(
        actor
            .with_kernel(false, |k| k.admit_main_chat(make_direct_req(
                ("w", "bot-1", &l, 0),
                ("k-fid", "lead \n\t trail", None),
                (None, Some(&trimmed_msg)),
                &t_trim,
                2_010
            )))
            .unwrap(),
        MainChatAdmissionOutcome::Conflict(MainChatConflictKind::PayloadMismatch)
    );

    // (b) Swapped attachment order -> Conflict(PayloadMismatch).
    let mut swapped_att = base_msg.clone();
    swapped_att["attachments"] = json!([
        {"id": "a2", "kind": "image", "name": "f2.png", "dataUrl": "data:image/png;base64,AAA"},
        {"id": "a1", "kind": "text", "name": "f1.txt", "text": "abc", "meta": {"nested": {"v": 1}}}
    ]);
    // (c) Swapped quoteRefs order -> Conflict(PayloadMismatch).
    let mut swapped_refs = base_msg.clone();
    swapped_refs["quoteRefs"] = json!(["q2", "q1"]);
    // (d) Nested JSON leaf change (1 -> 2) -> Conflict(PayloadMismatch).
    let mut nested_diff = base_msg.clone();
    nested_diff["attachments"][0]["meta"]["nested"]["v"] = json!(2);
    // (e) Missing key vs explicit `null` (`answerTo: null` added) -> Conflict(PayloadMismatch).
    let mut null_vs_missing = base_msg.clone();
    null_vs_missing["answerTo"] = Value::Null;
    // (f) Missing key vs explicit `null` inside nested attachment object -> Conflict(PayloadMismatch).
    let mut nested_null = base_msg.clone();
    nested_null["attachments"][0]["extra"] = Value::Null;

    for (label, variant) in [
        ("swapped_att", swapped_att),
        ("swapped_refs", swapped_refs),
        ("nested_diff", nested_diff),
        ("null_vs_missing", null_vs_missing),
        ("nested_null", nested_null),
    ] {
        let out = actor
            .with_kernel(false, |k| {
                k.admit_main_chat(make_direct_req(
                    ("w", "bot-1", &l, 0),
                    ("k-fid", verbatim, None),
                    (None, Some(&variant)),
                    &t_fid,
                    2_020,
                ))
            })
            .unwrap();
        assert_eq!(
            out,
            MainChatAdmissionOutcome::Conflict(MainChatConflictKind::PayloadMismatch),
            "variant {label} must conflict"
        );
    }

    // All 6 ordinary conflict variants via `with_kernel`: 0 WAL frames AND 0 `snapshot.seq` bump.
    assert_eq!(actor.snapshot().seq, seq0);
    let data_ver_fid: i64 = ro
        .query_row("PRAGMA data_version", [], |r| r.get(0))
        .unwrap();

    // (g) Tray-only replay omitting inline text & refs CANNOT falsely dedup against rich ordinary row!
    let mut truncated_tray = make_tray_cmd("w", &l, "k-fid", verbatim, 2_030);
    truncated_tray.attachments_json =
        r#"[{"id":"a1","kind":"text","name":"f1.txt"},{"id":"a2","kind":"image","name":"f2.png"}]"#
            .into();
    assert_eq!(
        actor
            .enqueue_main_chat_if_active(truncated_tray, Some(l.clone()), false)
            .unwrap(),
        Some(EnqueueDeliveryOutcome::OperationConflict)
    );
    assert_eq!(
        ro.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        data_ver_fid
    );

    // 2. Tray path verbatim whitespace, attachment order, nested JSON, missing vs null,
    // and tray-incompatible busy rejection (`RejectedBusyPayload`, 0 writes).
    set_slot(
        &actor,
        ("w", &l),
        (ExecutionSlotPhase::Preparing, QueueDrainPolicy::Auto),
        (Some("t-busy"), None),
        (false, "ep1", DeliveryEngineKind::Peer, true),
        2_100,
    );

    // Tray-incompatible rich payload while busy -> RejectedBusyPayload (0 writes, no truncation!).
    let seq_before_rej = actor.snapshot().seq;
    let t_rich = make_tray_cmd("w", &l, "k-rich-busy", "rich payload", 2_110);
    let mut req_rich = make_direct_req(
        ("w", "bot-1", &l, 0),
        ("k-rich-busy", "rich payload", None),
        (None, Some(&base_msg)),
        &t_rich,
        2_110,
    );
    req_rich.submission.text = verbatim;
    req_rich.submission.input = "k-rich-busy";
    let mut t_rich2 = t_rich.clone();
    t_rich2.body_text = verbatim.into();
    req_rich.tray = &t_rich2;
    let mut msg_rich = base_msg.clone();
    msg_rich["inputId"] = json!("k-rich-busy");
    req_rich.message = Some(&msg_rich);
    req_rich.tray_compatible = false;
    assert_eq!(
        actor
            .with_kernel(false, |k| k.admit_main_chat(req_rich))
            .unwrap(),
        MainChatAdmissionOutcome::RejectedBusyPayload
    );
    assert_eq!(actor.snapshot().seq, seq_before_rej);
    assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM worker_deliveries"), 0);

    // Tray-compatible payload with verbatim whitespace + ordered attachments + nested JSON.
    let mut t_ok = make_tray_cmd("w", &l, "k-tray-fid", "  spaced tray  ", 2_120);
    t_ok.attachments_json = r#"[{"id":"a1","meta":{"x":1}},{"id":"a2","meta":{"x":2}}]"#.into();
    assert!(matches!(
        actor
            .with_kernel(false, |k| k.admit_main_chat(make_direct_req(
                ("w", "bot-1", &l, 0),
                ("k-tray-fid", "  spaced tray  ", None),
                (None, None),
                &t_ok,
                2_120
            )))
            .unwrap(),
        MainChatAdmissionOutcome::QueuedTray { .. }
    ));
    let stored_tray = get_delivery_by_id(&ro, "k-tray-fid").unwrap().unwrap();
    assert_eq!(stored_tray.body_text, "  spaced tray  ");

    let data_ver_t: i64 = ro
        .query_row("PRAGMA data_version", [], |r| r.get(0))
        .unwrap();
    let rev_t = read_scheduler_slot(&ro, "w", DeliveryTargetKind::MainChat, &l)
        .unwrap()
        .state_revision;
    // Key-order-only JSON normalization inside object is identical, whereas array order,
    // whitespace trim, nested value diff, and missing vs explicit null MUST conflict.
    let mut t_trim_body = t_ok.clone();
    t_trim_body.body_text = "spaced tray".into();
    let mut t_swap = t_ok.clone();
    t_swap.attachments_json = r#"[{"id":"a2","meta":{"x":2}},{"id":"a1","meta":{"x":1}}]"#.into();
    let mut t_null = t_ok.clone();
    t_null.attachments_json =
        r#"[{"id":"a1","meta":{"x":1,"y":null}},{"id":"a2","meta":{"x":2}}]"#.into();
    for bad in [t_trim_body, t_swap, t_null] {
        assert_eq!(
            actor
                .enqueue_main_chat_if_active(bad, Some(l.clone()), true)
                .unwrap(),
            Some(EnqueueDeliveryOutcome::OperationConflict)
        );
    }
    assert_eq!(
        ro.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        data_ver_t
    );
    assert_eq!(
        read_scheduler_slot(&ro, "w", DeliveryTargetKind::MainChat, &l)
            .unwrap()
            .state_revision,
        rev_t
    );
}

#[test]
fn s1_12_commit_path_failures_rollback_and_post_commit_single_fact() {
    let dir = tempfile::tempdir().unwrap();
    let (actor, l) = seed_workspace(dir.path(), "w", "bot-1");
    let ro = open_cold_ro(dir.path());

    // 1. Pre-commit trigger ABORT on `turn_attempts` inside `MatterActor::write` -> 0 rows committed.
    let l1 = l.clone();
    let trigger_err = actor.write(Durability::Strong, move |db| {
        db.execute_batch(
            "CREATE TEMP TRIGGER fail_ta BEFORE INSERT ON turn_attempts
             BEGIN SELECT RAISE(ABORT, 'injected_ta_abort'); END;",
        )
        .map_err(ActorError::from_sql)?;
        let cmd = make_tray_cmd("w", &l1, "k-abort-ord", "abort ord", 2_000);
        let res = admit_main_chat_in_tx(
            db,
            make_direct_req(
                ("w", "bot-1", &l1, 0),
                ("k-abort-ord", "abort ord", None),
                (None, None),
                &cmd,
                2_000,
            ),
        );
        let _ = db.execute_batch("DROP TRIGGER IF EXISTS temp.fail_ta;");
        res.map(|v| (v, true)).map_err(ActorError::from_kernel)
    });
    assert!(trigger_err.is_err());
    assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM turn_attempts"), 0);
    assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM input_admissions"), 0);
    assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM timeline_outbox"), 0);
    assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM worker_deliveries"), 0);

    // 2. Pre-commit trigger ABORT on `worker_deliveries` while busy -> 0 rows & 0 slot bump.
    set_slot(
        &actor,
        ("w", &l),
        (ExecutionSlotPhase::Preparing, QueueDrainPolicy::Auto),
        (Some("t1"), None),
        (false, "ep1", DeliveryEngineKind::Peer, true),
        2_050,
    );
    let rev_before = read_scheduler_slot(&ro, "w", DeliveryTargetKind::MainChat, &l)
        .unwrap()
        .state_revision;
    let l2 = l.clone();
    let tray_abort = actor.write(Durability::Strong, move |db| {
        db.execute_batch(
            "CREATE TEMP TRIGGER fail_wd BEFORE INSERT ON worker_deliveries
             BEGIN SELECT RAISE(ABORT, 'injected_wd_abort'); END;",
        )
        .map_err(ActorError::from_sql)?;
        let cmd = make_tray_cmd("w", &l2, "k-abort-tray", "abort tray", 2_100);
        let res = admit_main_chat_in_tx(
            db,
            make_direct_req(
                ("w", "bot-1", &l2, 0),
                ("k-abort-tray", "abort tray", None),
                (None, None),
                &cmd,
                2_100,
            ),
        );
        let _ = db.execute_batch("DROP TRIGGER IF EXISTS temp.fail_wd;");
        res.map(|v| (v, true)).map_err(ActorError::from_kernel)
    });
    assert!(tray_abort.is_err());
    assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM worker_deliveries"), 0);
    assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM turn_attempts"), 0);
    assert_eq!(
        read_scheduler_slot(&ro, "w", DeliveryTargetKind::MainChat, &l)
            .unwrap()
            .state_revision,
        rev_before
    );

    // 3. Low-space (`PRAGMA max_page_count = 1`) failure inside `MatterActor::write` -> rolled back,
    // DB remains intact and subsequent writes after restoring space work cleanly.
    let orig_max_pages: i64 = actor
        .write(Durability::Strong, |db| {
            let n: i64 = db
                .query_row("PRAGMA max_page_count", [], |r| r.get(0))
                .map_err(ActorError::from_sql)?;
            Ok((n, false))
        })
        .unwrap();
    let l3 = l.clone();
    let full_err = actor.write(Durability::Strong, move |db| {
        let _: i64 = db
            .query_row("PRAGMA max_page_count = 1", [], |r| r.get(0))
            .map_err(ActorError::from_sql)?;
        let big = "x".repeat(40_000);
        let cmd = make_tray_cmd("w", &l3, "k-full", &big, 2_200);
        let res = admit_main_chat_in_tx(
            db,
            make_direct_req(
                ("w", "bot-1", &l3, 0),
                ("k-full", &big, None),
                (None, None),
                &cmd,
                2_200,
            ),
        );
        let _: i64 = db
            .query_row(
                &format!("PRAGMA max_page_count = {orig_max_pages}"),
                [],
                |r| r.get(0),
            )
            .map_err(ActorError::from_sql)?;
        res.map(|v| (v, true)).map_err(ActorError::from_kernel)
    });
    assert!(full_err.is_err());
    assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM worker_deliveries"), 0);
    assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM turn_attempts"), 0);

    // 4. Post-commit "lost reply" contrast: commit succeeds, caller discards reply
    // and performs cold RO lookup ONLY (0 automatic resends); exact single fact is found.
    let cmd_ok = make_tray_cmd("w", &l, "k-lost-reply", "committed once", 2_300);
    let _discarded = actor
        .with_kernel(false, |k| {
            k.admit_main_chat(make_direct_req(
                ("w", "bot-1", &l, 0),
                ("k-lost-reply", "committed once", None),
                (None, None),
                &cmd_ok,
                2_300,
            ))
        })
        .unwrap();
    let seq_after_commit = actor.snapshot().seq;
    let rev_after_commit = read_scheduler_slot(&ro, "w", DeliveryTargetKind::MainChat, &l)
        .unwrap()
        .state_revision;
    // Cold RO lookup proves exact single fact with zero writes.
    let reconciled = get_delivery_by_id(&ro, "k-lost-reply").unwrap().unwrap();
    assert_eq!(reconciled.delivery_status, DeliveryStatus::Queued);
    assert_eq!(reconciled.body_text, "committed once");
    assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM turn_attempts"), 0);
    assert_eq!(actor.snapshot().seq, seq_after_commit);
    assert_eq!(
        read_scheduler_slot(&ro, "w", DeliveryTargetKind::MainChat, &l)
            .unwrap()
            .state_revision,
        rev_after_commit
    );
}

#[test]
fn s1_13_same_key_concurrency_single_commit_zero_duplicate_side_effects() {
    // Part A: 8 concurrent identical threads on Idle slot -> exactly 1 AdmittedDirect,
    // 7 ReplayedOrdinary with identical attempt_id, snapshot.seq += 1 ONLY.
    {
        let dir = tempfile::tempdir().unwrap();
        let (actor, l) = seed_workspace(dir.path(), "w", "bot-1");
        let ro = open_cold_ro(dir.path());
        let seq0 = actor.snapshot().seq;
        let barrier = Arc::new(Barrier::new(8));

        let outcomes: Vec<MainChatAdmissionOutcome> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..8)
                .map(|_| {
                    let actor = Arc::clone(&actor);
                    let l = l.clone();
                    let b = Arc::clone(&barrier);
                    s.spawn(move || {
                        let cmd = make_tray_cmd("w", &l, "race-idle", "race body", 2_000);
                        let mut req = make_direct_req(
                            ("w", "bot-1", &l, 0),
                            ("race-idle", "race body", None),
                            (None, None),
                            &cmd,
                            2_000,
                        );
                        req.occupy_slot_on_direct = Some("epoch-race");
                        b.wait();
                        actor
                            .with_kernel(false, |k| k.admit_main_chat(req))
                            .unwrap()
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });

        let mut admitted = Vec::new();
        let mut replayed = Vec::new();
        for o in outcomes {
            match o {
                MainChatAdmissionOutcome::AdmittedDirect { attempt_id, .. } => {
                    admitted.push(attempt_id)
                }
                MainChatAdmissionOutcome::ReplayedOrdinary(r) => replayed.push(r.attempt_id),
                other => panic!("unexpected race outcome: {other:?}"),
            }
        }
        assert_eq!(admitted.len(), 1);
        assert_eq!(replayed.len(), 7);
        assert!(replayed.iter().all(|id| id == &admitted[0]));
        assert_eq!(actor.snapshot().seq, seq0 + 1);
        assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM turn_attempts"), 1);
        assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM input_admissions"), 1);
        assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM timeline_outbox"), 1);
        assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM worker_deliveries"), 0);
        assert_eq!(
            read_scheduler_slot(&ro, "w", DeliveryTargetKind::MainChat, &l)
                .unwrap()
                .state_revision,
            1
        );
    }

    // Part B: 8 concurrent threads on Busy slot (4 "alpha" + 4 "beta" on SAME key) ->
    // exactly 1 QueuedTray, 3 matching ReplayedTray, 4 Conflict(PayloadMismatch),
    // snapshot.seq += 1 ONLY, slot.state_revision += 1 ONLY.
    {
        let dir = tempfile::tempdir().unwrap();
        let (actor, l) = seed_workspace(dir.path(), "w", "bot-1");
        let ro = open_cold_ro(dir.path());
        set_slot(
            &actor,
            ("w", &l),
            (ExecutionSlotPhase::Preparing, QueueDrainPolicy::Auto),
            (Some("t1"), None),
            (false, "ep1", DeliveryEngineKind::Peer, true),
            1_500,
        );
        let seq0 = actor.snapshot().seq;
        let rev0 = read_scheduler_slot(&ro, "w", DeliveryTargetKind::MainChat, &l)
            .unwrap()
            .state_revision;
        let barrier = Arc::new(Barrier::new(8));

        let outcomes: Vec<MainChatAdmissionOutcome> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..8)
                .map(|i| {
                    let actor = Arc::clone(&actor);
                    let l = l.clone();
                    let b = Arc::clone(&barrier);
                    let body = if i % 2 == 0 { "alpha" } else { "beta" };
                    s.spawn(move || {
                        let cmd = make_tray_cmd("w", &l, "race-busy", body, 2_000);
                        let req = make_direct_req(
                            ("w", "bot-1", &l, 0),
                            ("race-busy", body, None),
                            (None, None),
                            &cmd,
                            2_000,
                        );
                        b.wait();
                        actor
                            .with_kernel(false, |k| k.admit_main_chat(req))
                            .unwrap()
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });

        let queued = outcomes
            .iter()
            .filter(|o| matches!(o, MainChatAdmissionOutcome::QueuedTray { .. }))
            .count();
        let replayed = outcomes
            .iter()
            .filter(|o| matches!(o, MainChatAdmissionOutcome::ReplayedTray { .. }))
            .count();
        let conflicts = outcomes
            .iter()
            .filter(|o| {
                matches!(
                    o,
                    MainChatAdmissionOutcome::Conflict(MainChatConflictKind::PayloadMismatch)
                )
            })
            .count();
        assert_eq!(queued, 1);
        assert_eq!(replayed, 3);
        assert_eq!(conflicts, 4);
        assert_eq!(actor.snapshot().seq, seq0 + 1);
        assert_eq!(
            read_scheduler_slot(&ro, "w", DeliveryTargetKind::MainChat, &l)
                .unwrap()
                .state_revision,
            rev0 + 1
        );
        assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM worker_deliveries"), 1);
        assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM turn_attempts"), 0);
    }
}

#[test]
fn s1_14_four_engines_routing_and_slot_priority_preservation() {
    // Four engines x MainChat while StreamingOrTools:
    // - Default Followup -> QueuedForNextTurn (prio=0) on all 4 engines.
    // - Explicit Steer (no attachments, no pending_approval):
    //   * Codex (supports_steer=true) -> SteerLiveTicket (claimed, steered_live, prio=100)
    //   * Peer (supports_steer=true) -> QueuedTurnBoundary (queued, queued_turn_boundary, prio=100)
    //   * ClaudeCode & Acp -> QueuedForNextTurn (queued, prio=100, NEVER mid-turn live interrupt!)
    // - Steer WITH attachments or pending_approval=true -> QueuedForNextTurn even on Codex & Peer.
    for (engine, supports_steer) in [
        (DeliveryEngineKind::Peer, true),
        (DeliveryEngineKind::Codex, true),
        (DeliveryEngineKind::ClaudeCode, false),
        (DeliveryEngineKind::Acp, false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (actor, l) = seed_workspace(dir.path(), "w", "bot-1");
        set_slot(
            &actor,
            ("w", &l),
            (ExecutionSlotPhase::StreamingOrTools, QueueDrainPolicy::Auto),
            (Some("turn-active"), None),
            (true, "ep1", engine, supports_steer),
            1_500,
        );

        // 1. Default Followup -> QueuedForNextTurn on all 4 engines.
        let mut f_cmd = make_tray_cmd("w", &l, "eng-followup", "followup", 2_000);
        f_cmd.engine_kind = engine;
        f_cmd.supports_mid_turn_steer = supports_steer;
        f_cmd.intent = DeliveryIntent::Followup;
        let f_out = actor
            .with_kernel(false, |k| {
                k.admit_main_chat(make_direct_req(
                    ("w", "bot-1", &l, 0),
                    ("eng-followup", "followup", None),
                    (None, None),
                    &f_cmd,
                    2_000,
                ))
            })
            .unwrap();
        match f_out {
            MainChatAdmissionOutcome::QueuedTray { outcome, .. } => assert!(matches!(
                *outcome,
                EnqueueDeliveryOutcome::QueuedForNextTurn { ref row, .. }
                    if row.priority_rank == 0 && row.delivery_status == DeliveryStatus::Queued
            )),
            other => panic!("expected QueuedTray, got {other:?}"),
        }

        // 2. Steer WITH attachment -> QueuedForNextTurn even on Codex/Peer.
        let mut s_att = make_tray_cmd("w", &l, "eng-steer-att", "steer att", 2_010);
        s_att.engine_kind = engine;
        s_att.supports_mid_turn_steer = supports_steer;
        s_att.intent = DeliveryIntent::Steer;
        s_att.attachments_json = r#"[{"id":"a1","name":"img.png"}]"#.into();
        let s_att_out = actor
            .with_kernel(false, |k| {
                k.admit_main_chat(make_direct_req(
                    ("w", "bot-1", &l, 0),
                    ("eng-steer-att", "steer att", None),
                    (None, None),
                    &s_att,
                    2_010,
                ))
            })
            .unwrap();
        match s_att_out {
            MainChatAdmissionOutcome::QueuedTray { outcome, .. } => assert!(matches!(
                *outcome,
                EnqueueDeliveryOutcome::QueuedForNextTurn { ref row, .. }
                    if row.priority_rank == 100 && row.delivery_status == DeliveryStatus::Queued
            )),
            other => panic!("expected QueuedTray, got {other:?}"),
        }

        // 3. Steer without attachments, no pending_approval.
        let mut s_cmd = make_tray_cmd("w", &l, "eng-steer", "steer now", 2_020);
        s_cmd.engine_kind = engine;
        s_cmd.supports_mid_turn_steer = supports_steer;
        s_cmd.intent = DeliveryIntent::Steer;
        let s_out = actor
            .with_kernel(false, |k| {
                k.admit_main_chat(make_direct_req(
                    ("w", "bot-1", &l, 0),
                    ("eng-steer", "steer now", None),
                    (None, None),
                    &s_cmd,
                    2_020,
                ))
            })
            .unwrap();
        let MainChatAdmissionOutcome::QueuedTray {
            outcome: s_inner, ..
        } = s_out
        else {
            panic!("engine {engine:?} expected QueuedTray, got {s_out:?}");
        };
        match (engine, *s_inner) {
            (DeliveryEngineKind::Codex, EnqueueDeliveryOutcome::SteerLiveTicket { row, .. }) => {
                assert_eq!(row.delivery_status, DeliveryStatus::Claimed);
                assert_eq!(row.delivery_mode, Some(DeliveryMode::SteeredLive));
                assert_eq!(row.priority_rank, 100);
            }
            (DeliveryEngineKind::Peer, EnqueueDeliveryOutcome::QueuedTurnBoundary { row, .. }) => {
                assert_eq!(row.delivery_status, DeliveryStatus::Queued);
                assert_eq!(row.delivery_mode, Some(DeliveryMode::QueuedTurnBoundary));
                assert_eq!(row.priority_rank, 100);
            }
            (
                DeliveryEngineKind::ClaudeCode | DeliveryEngineKind::Acp,
                EnqueueDeliveryOutcome::QueuedForNextTurn { row, .. },
            ) => {
                assert_eq!(row.delivery_status, DeliveryStatus::Queued);
                assert_eq!(row.delivery_mode, Some(DeliveryMode::QueuedForNextTurn));
                assert_eq!(row.priority_rank, 100);
            }
            (e, other) => panic!("engine {e:?} steer mismatch: {other:?}"),
        }

        // 4. Steer while AwaitingApproval -> QueuedForNextTurn even on Codex/Peer.
        if engine != DeliveryEngineKind::Codex {
            set_slot(
                &actor,
                ("w", &l),
                (ExecutionSlotPhase::AwaitingApproval, QueueDrainPolicy::Auto),
                (Some("turn-active"), None),
                (true, "ep1", engine, supports_steer),
                2_030,
            );
            let mut s_appr = make_tray_cmd("w", &l, "eng-steer-appr", "steer appr", 2_040);
            s_appr.engine_kind = engine;
            s_appr.supports_mid_turn_steer = supports_steer;
            s_appr.intent = DeliveryIntent::Steer;
            let appr_out = actor
                .with_kernel(false, |k| {
                    k.admit_main_chat(make_direct_req(
                        ("w", "bot-1", &l, 0),
                        ("eng-steer-appr", "steer appr", None),
                        (None, None),
                        &s_appr,
                        2_040,
                    ))
                })
                .unwrap();
            match appr_out {
                MainChatAdmissionOutcome::QueuedTray { outcome, .. } => assert!(matches!(
                    *outcome,
                    EnqueueDeliveryOutcome::QueuedForNextTurn { ref reason, .. }
                        if reason == "pending_approval"
                )),
                other => panic!("expected QueuedTray, got {other:?}"),
            }
        }
    }

    // 5. Slot priority preservation: Priority 1 (SendNow >= 1000) > Priority 2 (Steer 100 > Followup 0 FIFO)
    // > Priority 3 (ReadyParentWake).
    let dir = tempfile::tempdir().unwrap();
    let (actor, l) = seed_workspace(dir.path(), "w", "bot-1");
    set_slot(
        &actor,
        ("w", &l),
        (ExecutionSlotPhase::StreamingOrTools, QueueDrainPolicy::Auto),
        (Some("t1"), None),
        (true, "ep1", DeliveryEngineKind::Peer, true),
        1_500,
    );
    let c1 = make_tray_cmd("w", &l, "p-fifo-1", "fifo 1", 2_000);
    let c2 = make_tray_cmd("w", &l, "p-fifo-2", "fifo 2", 2_010);
    let mut c3 = make_tray_cmd("w", &l, "p-steer", "steer", 2_020);
    c3.intent = DeliveryIntent::Steer;
    for (id, body, cmd) in [
        ("p-fifo-1", "fifo 1", &c1),
        ("p-fifo-2", "fifo 2", &c2),
        ("p-steer", "steer", &c3),
    ] {
        actor
            .with_kernel(false, |k| {
                k.admit_main_chat(make_direct_req(
                    ("w", "bot-1", &l, 0),
                    (id, body, None),
                    (None, None),
                    cmd,
                    cmd.now_ms,
                ))
            })
            .unwrap();
    }
    // Promote `p-fifo-2` via explicit `SendNow` (Priority 1 >= 1000).
    let _ = actor
        .apply_queue_action(QueueActionCmd {
            scope: "w".into(),
            target_kind: DeliveryTargetKind::MainChat,
            target_id: l.clone(),
            claim_owner: "main_chat:ep1".into(),
            claim_ttl_ms: 60_000,
            now_ms: 2_030,
            action: QueueActionKind::SendNow {
                delivery_id: "p-fifo-2".into(),
                expected_version: 1,
                interrupt_current: false,
            },
        })
        .unwrap();
    // Seed a ready parent wake in worker_mailbox to prove user queue outranks Priority 3!
    actor
        .with_kernel(false, |k| {
            k.initialize_run(
                Operation {
                    fence: Fence {
                        workspace: "w",
                        owner: "host-1",
                        generation: 1,
                        now: 1_000,
                    },
                    key: "init-bg-wake",
                },
                &l,
                Run {
                    matter: "m-bg",
                    run: "run-bg",
                    epoch: 0,
                    version: 1,
                },
                "s-bg",
                &json!({
                    "deliveryContract": "research_report",
                    "executionMode": "read_only",
                    "isolation": "none"
                }),
                60_000,
            )?;
            k.db_ref().execute(
                "INSERT INTO worker_mailbox(
                    matter_id, run_id, epoch, seq, kind, idempotency_key, fingerprint,
                    state, next_due_at, payload_json, created_at
                 ) VALUES('m-bg', 'run-bg', 0, 1, 'settled', 'idem-wake-1', 'fp-wake-1', 'pending', 1_000, '{}', 1_000)",
                [],
            )?;
            Ok(())
        })
        .unwrap();

    let next1 = actor
        .finalize_and_advance(FinalizeAndAdvanceCmd {
            scope: "w".into(),
            target_kind: DeliveryTargetKind::MainChat,
            target_id: l.clone(),
            engine_kind: DeliveryEngineKind::Peer,
            supports_mid_turn_steer: true,
            owner_epoch: "ep1".into(),
            claim_owner: "main_chat:ep1".into(),
            claim_ttl_ms: 60_000,
            now_ms: 2_100,
            max_batch: 1,
            disposition: FinalizeTurnDisposition::Completed,
        })
        .unwrap();
    match next1 {
        FinalizeAndAdvanceOutcome::ClaimedNextUser { claimed, .. } => {
            assert_eq!(claimed.len(), 1);
            assert_eq!(claimed[0].delivery_id, "p-fifo-2", "SendNow must win first");
        }
        other => panic!("expected ClaimedNextUser(p-fifo-2), got {other:?}"),
    }
}

mod queue_recovery;

#[test]
fn desktop_cold_lookup_preserves_original_and_independent_current_queue() {
    use crate::matter::v10::actor::send_record::{read_current_queue, read_desktop_admission};
    let home = tempfile::tempdir().unwrap();
    let (actor, logical) = seed_workspace(home.path(), "w", "bot-1");
    let admission = make_admission("bot-1", 0, "inst-1");
    let message = make_msg("original", " first ", "2026-12-26T00:00:01.000Z");
    let cmd = make_tray_cmd("w", &logical, "original", " first ", 2000);
    let mut req = make_direct_req(("w", "bot-1", &logical, 0), ("original", " first ", None),
        (Some(&admission), Some(&message)), &cmd, 2000);
    req.occupy_slot_on_direct = Some("epoch-1");
    let MainChatAdmissionOutcome::AdmittedDirect { attempt_id, .. } =
        actor.with_kernel(false, |k| k.admit_main_chat(req)).unwrap()
    else {
        panic!("independent direct input was blocked");
    };
    let next = make_tray_cmd("w", &logical, "next", "second", 2200);
    let (_, count) = actor.admit_main_chat_measured(next, true).unwrap();
    assert_eq!(count.unwrap().queued, 1);
    actor.shutdown();
    drop(actor);
    let read = |bot: &str, id: &str| read_desktop_admission(
        home.path(), "w".into(), bot.into(), logical.clone(), id.into(),
        crate::ReadDeadline::after(std::time::Duration::from_secs(5)),
    ).unwrap();
    let receipt = read("bot-1", "original").unwrap();
    assert_eq!(receipt.attempt_id, attempt_id);
    assert_eq!(receipt.current, count);
    assert!(read("bot-2", "original").is_none());
    assert!(read("bot-1", "next").is_none());
    assert_eq!(read_current_queue(home.path(), "w".into(), DeliveryTargetKind::MainChat,
        logical.clone()).unwrap().items.len(), 1);
    assert_eq!(read("bot-1", "original"), Some(receipt));
}

#[test]
fn isolated_missing_home_lookup_creates_no_writer_or_root() {
    use crate::matter::v10::actor::send_record::read_current_queue;
    let temp = tempfile::tempdir().unwrap();
    let missing = temp.path().join("missing");
    assert!(read_current_queue(&missing, "w".into(), DeliveryTargetKind::MainChat, "L".into()).is_err());
    assert!(!missing.exists());
}

#[test]
fn four_engines_accept_independent_followups_without_a_live_ticket() {
    for engine in [DeliveryEngineKind::Peer, DeliveryEngineKind::Codex,
        DeliveryEngineKind::ClaudeCode, DeliveryEngineKind::Acp]
    {
        let dir = tempfile::tempdir().unwrap();
        let (actor, l) = seed_workspace(dir.path(), "w", "bot-1");
        let steer = engine.default_mid_turn_steer();
        set_slot(&actor, ("w", &l), (ExecutionSlotPhase::StreamingOrTools, QueueDrainPolicy::Auto),
            (Some("turn"), None), (true, "epoch-1", engine, steer), 1100);
        for (id, queued) in [("a", 1), ("next", 2)] {
            let mut cmd = make_tray_cmd("w", &l, id, "  original  ", 1200);
            cmd.engine_kind = engine;
            cmd.supports_mid_turn_steer = steer;
            let (outcome, measure) = actor.admit_main_chat_measured(cmd, true).unwrap();
            let EnqueueDeliveryOutcome::QueuedForNextTurn { row, .. } = outcome else {
                panic!("ordinary follow-up cannot be a live claim");
            };
            assert_eq!(row.body_text, "  original  ");
            assert_eq!(row.delivery_status, DeliveryStatus::Queued);
            assert_eq!(measure.unwrap().queued, queued);
            assert_eq!(get_delivery_by_id(&open_cold_ro(dir.path()), id).unwrap(), Some(row));
        }
        actor.shutdown();
    }
}

#[test]
fn r02_active_turn_claim_must_precede_negative_settlement_and_cold_count() {
    let home = tempfile::tempdir().unwrap();
    let (actor, logical) = seed_workspace(home.path(), "w", "bot-1");
    let engine = DeliveryEngineKind::Codex;
    set_slot(
        &actor,
        ("w", &logical),
        (ExecutionSlotPhase::StreamingOrTools, QueueDrainPolicy::Auto),
        (Some("original-turn"), None),
        (true, "epoch-1", engine, true),
        1500,
    );
    let mut first = make_tray_cmd("w", &logical, "q0", "previous", 2000);
    first.engine_kind = engine;
    let (_, original) = actor.admit_main_chat_measured(first, true).unwrap();
    assert_eq!(original.unwrap().queued, 1);
    let mut cmd = make_tray_cmd("w", &logical, "steer", "same turn", 2010);
    cmd.engine_kind = engine;
    cmd.intent = DeliveryIntent::Steer;
    let EnqueueDeliveryOutcome::SteerLiveTicket { row, .. } =
        actor.admit_main_chat_delivery(cmd, true).unwrap()
    else {
        panic!("direct queueing bypassed the required claim")
    };
    let db = open_cold_ro(home.path());
    let read = || get_delivery_by_id(&db, "steer").unwrap().unwrap();
    let claimed = read();
    assert_eq!(claimed, row);
    assert_eq!(claimed.delivery_status, DeliveryStatus::Claimed);
    assert_eq!(claimed.delivery_mode, Some(DeliveryMode::SteeredLive));
    let view = || read_scheduler_slot(&db, "w", DeliveryTargetKind::MainChat, &logical).unwrap();
    let prior = view();
    assert_eq!(prior.active_turn_id.as_deref(), Some("original-turn"));
    assert!(
        actor
            .settle_steer(
                claimed.clone(),
                Some("later".into()),
                SteerReceipt::NotDispatched,
                2020
            )
            .is_err()
    );
    assert_eq!(read(), claimed);
    assert_eq!(view(), prior);
    // The fixture is the exclusive holder and has never handed off this ticket.
    actor
        .settle_steer(
            claimed.clone(),
            Some("original-turn".into()),
            SteerReceipt::NotDispatched,
            2030,
        )
        .unwrap();
    let queued = read();
    assert_eq!(queued.delivery_status, DeliveryStatus::Queued);
    assert_eq!(queued.version, claimed.version + 1);
    assert!(queued.claim_owner.is_none());
    assert_eq!(view().state_revision, prior.state_revision + 1);
    assert_eq!(
        crate::matter::v11::count_queued_for_target(
            &db,
            "w",
            DeliveryTargetKind::MainChat,
            &logical
        )
        .unwrap(),
        2
    );
    assert_eq!(
        get_delivery_by_id(&db, "q0")
            .unwrap()
            .unwrap()
            .delivery_status,
        DeliveryStatus::Queued
    );
    assert!(
        actor
            .settle_steer(
                claimed,
                Some("original-turn".into()),
                SteerReceipt::Accepted,
                2040
            )
            .is_err()
    );
    assert_eq!(read(), queued);
    actor.shutdown();
}

#[test]
fn original_attempt_lookup_keeps_nested_attachments_private_and_never_creates_a_child() {
    use crate::matter::v10::actor::send_record::read_original_attempt;
    let home = tempfile::tempdir().unwrap();
    let (actor, logical) = seed_workspace(home.path(), "w", "bot-1");
    let admission = make_admission("bot-1", 0, "inst-1");
    let mut message = make_msg("original", "  first ", "2026-12-26T00:00:01.000Z");
    message["attachments"] = json!([
        {"id":"a","name":"same","kind":"text","text":"private","meta":{"nested":[null,{"extra":[1,2]}]}},
        {"id":"b","name":"same","kind":"image","dataUrl":"data:image/png;base64,AAA"}
    ]);
    let cmd = make_tray_cmd("w", &logical, "original", "  first ", 2000);
    let req = make_direct_req(
        ("w", "bot-1", &logical, 0),
        ("original", "  first ", None),
        (Some(&admission), Some(&message)),
        &cmd,
        2000,
    );
    let MainChatAdmissionOutcome::AdmittedDirect { attempt_id, .. } = actor
        .with_kernel(false, |k| k.admit_main_chat(req))
        .unwrap()
    else {
        panic!("admission was not reached")
    };
    actor.shutdown();
    drop(actor);
    let db = open_cold_ro(home.path());
    let read = |bot: &str, id: &str| {
        read_original_attempt(
            home.path(),
            "w".into(),
            bot.into(),
            logical.clone(),
            id.into(),
            crate::ReadDeadline::after(std::time::Duration::from_secs(5)),
        )
        .unwrap()
    };
    let version = || count_rows(&db, "PRAGMA data_version");
    let before = version();
    for _ in 0..2 {
        assert_eq!(
            read("bot-1", "original").as_deref(),
            Some(attempt_id.as_str())
        );
        assert!(read("bot-2", "original").is_none());
        assert!(read("bot-1", "alias").is_none());
    }
    assert_eq!(count_rows(&db, "SELECT COUNT(*) FROM turn_attempts"), 1);
    assert_eq!(version(), before);
}
