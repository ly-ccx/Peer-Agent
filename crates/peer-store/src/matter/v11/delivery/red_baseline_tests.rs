use super::*;
use crate::matter::MATTER_DATABASE;
use crate::matter::v10::{
    Error, Fence, ForegroundSubmission, MatterActor, MatterKernelV10, Operation, Transition,
};
use crate::matter::v11::{
    ExecutionSlotPhase, FinalizeAndAdvanceCmd, FinalizeAndAdvanceOutcome, FinalizeTurnDisposition,
    QueueDrainPolicy, has_ready_parent_wake, read_background_coord_summary, read_scheduler_slot,
};
use rusqlite::{Connection, OpenFlags};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;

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

fn make_main_cmd(ws: &str, target: &str, id: &str, body: &str, now_ms: i64) -> EnqueueDeliveryCmd {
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

fn make_user_message(
    input_id: &str,
    content: &str,
    attachments: Value,
    quote_refs: Value,
) -> Value {
    let mut msg = json!({
        "id": format!("input-{input_id}"),
        "role": "user",
        "kind": "user_input",
        "inputId": input_id,
        "surface": "desktop",
        "content": content,
        "createdAt": "2026-12-26T00:00:00.000Z",
    });
    if !attachments.is_null() {
        msg["attachments"] = attachments;
    }
    if !quote_refs.is_null() {
        msg["quoteRefs"] = quote_refs;
    }
    msg
}

#[test]
fn red_01_dedup_must_be_readonly_zero_revision_bump() {
    let dir = tempfile::tempdir().unwrap();
    let (actor, logical) = seed_workspace(dir.path(), "ws-r01", "bot-r01");
    actor
        .set_slot_phase(
            "ws-r01".into(),
            DeliveryTargetKind::MainChat,
            logical.clone(),
            ExecutionSlotPhase::Preparing,
            Some("turn-1".into()),
            Some(false),
            None,
            None,
            Some("epoch-1".into()),
            DeliveryEngineKind::Peer,
            true,
            1_010,
        )
        .unwrap();
    let cmd = make_main_cmd("ws-r01", &logical, "k-r01", "  keep spaces  ", 1_020);
    let first = actor
        .enqueue_main_chat_if_active(cmd.clone(), Some(logical.clone()), false)
        .unwrap();
    assert!(matches!(
        first,
        Some(EnqueueDeliveryOutcome::QueuedForNextTurn { .. })
    ));

    let ro = open_cold_ro(dir.path());
    let slot_rev_before: i64 = ro
        .query_row(
            "SELECT state_revision FROM worker_scheduler_slots WHERE scope='ws-r01' AND target_kind='main_chat' AND target_id=?1",
            [&logical],
            |r| r.get(0),
        )
        .unwrap();
    let head_ver_before: i64 = ro
        .query_row(
            "SELECT version FROM worker_delivery_heads WHERE scope='ws-r01' AND target_kind='main_chat' AND target_id=?1",
            [&logical],
            |r| r.get(0),
        )
        .unwrap();
    let dv_before: i64 = ro
        .query_row("PRAGMA data_version", [], |r| r.get(0))
        .unwrap();

    let mut replay = cmd;
    replay.now_ms = 1_030;
    let second = actor
        .enqueue_main_chat_if_active(replay, Some(logical.clone()), false)
        .unwrap();
    assert!(matches!(
        second,
        Some(EnqueueDeliveryOutcome::Deduped { ref row, .. }) if row.body_text == "  keep spaces  "
    ));

    let slot_rev_after: i64 = ro
        .query_row(
            "SELECT state_revision FROM worker_scheduler_slots WHERE scope='ws-r01' AND target_kind='main_chat' AND target_id=?1",
            [&logical],
            |r| r.get(0),
        )
        .unwrap();
    let head_ver_after: i64 = ro
        .query_row(
            "SELECT version FROM worker_delivery_heads WHERE scope='ws-r01' AND target_kind='main_chat' AND target_id=?1",
            [&logical],
            |r| r.get(0),
        )
        .unwrap();
    let dv_after: i64 = ro
        .query_row("PRAGMA data_version", [], |r| r.get(0))
        .unwrap();

    assert_eq!(
        slot_rev_after, slot_rev_before,
        "Deduped MUST NOT bump state_revision"
    );
    assert_eq!(
        head_ver_after, head_ver_before,
        "Deduped MUST NOT bump delivery head version"
    );
    assert_eq!(
        dv_after, dv_before,
        "Deduped MUST execute zero SQLite writes"
    );
    assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM worker_deliveries"), 1);
    actor.shutdown();
}

#[test]
fn red_02_completed_attempt_must_not_coexist_with_busy_tray_enqueue() {
    let dir = tempfile::tempdir().unwrap();
    let (actor, logical) = seed_workspace(dir.path(), "ws-r02", "bot-r02");
    actor
        .with_kernel(true, |k| {
            let attempt = k.admit_delivery(
                ForegroundSubmission {
                    workspace: "ws-r02",
                    bot: "bot-r02",
                    logical: &logical,
                    generation: 0,
                    input: "k-done",
                    text: "already finished",
                    question: None,
                    admission: None,
                    now: 1_010,
                },
                None,
                None,
            )?;
            let fence = Fence {
                workspace: "ws-r02",
                owner: "host-1",
                generation: 1,
                now: 1_020,
            };
            let claimed = k
                .claim_next_due_input(
                    Operation {
                        fence,
                        key: "claim-done",
                    },
                    &logical,
                    60_000,
                )?
                .unwrap();
            k.transition_attempt(
                Operation {
                    fence,
                    key: "run-done",
                },
                &attempt,
                claimed.version,
                Transition::Running("turn-done"),
            )?;
            k.transition_attempt(
                Operation {
                    fence,
                    key: "ans-done",
                },
                &attempt,
                claimed.version + 1,
                Transition::Answered,
            )?;
            Ok(())
        })
        .unwrap();

    actor
        .set_slot_phase(
            "ws-r02".into(),
            DeliveryTargetKind::MainChat,
            logical.clone(),
            ExecutionSlotPhase::Preparing,
            Some("turn-next".into()),
            Some(false),
            None,
            None,
            Some("epoch-1".into()),
            DeliveryEngineKind::Peer,
            true,
            1_030,
        )
        .unwrap();

    let cmd = make_main_cmd("ws-r02", &logical, "k-done", "already finished", 1_040);
    let res = actor.enqueue_main_chat_if_active(cmd, Some(logical.clone()), true);
    let ro = open_cold_ro(dir.path());
    assert_eq!(
        count_rows(&ro, "SELECT COUNT(*) FROM worker_deliveries"),
        0,
        "completed turn_attempts key MUST NOT create a queued worker_deliveries row (got {res:?})"
    );
    assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM turn_attempts"), 1);
    actor.shutdown();
}

#[test]
fn red_03_direct_queued_attempt_must_not_create_unclaimed_dual_retention_when_slot_busy() {
    let dir = tempfile::tempdir().unwrap();
    let (actor, logical) = seed_workspace(dir.path(), "ws-r03", "bot-r03");
    actor
        .with_kernel(true, |k| {
            k.admit_delivery(
                ForegroundSubmission {
                    workspace: "ws-r03",
                    bot: "bot-r03",
                    logical: &logical,
                    generation: 0,
                    input: "k-direct",
                    text: "direct idle hello",
                    question: None,
                    admission: None,
                    now: 1_010,
                },
                None,
                None,
            )?;
            Ok(())
        })
        .unwrap();

    actor
        .set_slot_phase(
            "ws-r03".into(),
            DeliveryTargetKind::MainChat,
            logical.clone(),
            ExecutionSlotPhase::Preparing,
            Some("turn-1".into()),
            Some(false),
            None,
            None,
            Some("epoch-1".into()),
            DeliveryEngineKind::Peer,
            true,
            1_020,
        )
        .unwrap();

    let cmd = make_main_cmd("ws-r03", &logical, "k-direct", "direct idle hello", 1_030);
    let res = actor.admit_main_chat_delivery(cmd, true);
    let ro = open_cold_ro(dir.path());
    assert_eq!(
        count_rows(&ro, "SELECT COUNT(*) FROM worker_deliveries"),
        0,
        "direct queued attempt replayed while busy MUST NOT create unclaimed dual retention (got {res:?})"
    );
    assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM turn_attempts"), 1);
    actor.shutdown();
}

#[test]
fn red_04_unclaimed_dual_retention_must_block_not_report_deduped_or_advance() {
    let dir = tempfile::tempdir().unwrap();
    let (actor, logical) = seed_workspace(dir.path(), "ws-r04", "bot-r04");
    actor
        .set_slot_phase(
            "ws-r04".into(),
            DeliveryTargetKind::MainChat,
            logical.clone(),
            ExecutionSlotPhase::Preparing,
            Some("turn-1".into()),
            Some(false),
            None,
            None,
            Some("epoch-1".into()),
            DeliveryEngineKind::Peer,
            true,
            1_010,
        )
        .unwrap();
    let cmd = make_main_cmd("ws-r04", &logical, "k-dual", "hello dual", 1_020);
    actor
        .enqueue_main_chat_if_active(cmd.clone(), Some(logical.clone()), false)
        .unwrap();

    // Seed historical abnormal unclaimed dual retention directly in DB (both queued tray + turn_attempts).
    actor
        .with_kernel(true, |k| {
            k.db_ref().execute(
                "INSERT INTO timeline_outbox(deterministic_message_id,entity_kind,entity_id,purpose,target_logical_conversation_id,seq,payload_json,payload_digest,state,next_due_at)
                 VALUES('msg-dual','input','ent-dual','input',?1,1,'{\"input\":\"k-dual\",\"text\":\"hello dual\"}','0000000000000000000000000000000000000000000000000000000000000000','pending',1020)",
                [&logical],
            )?;
            k.db_ref().execute(
                "INSERT INTO turn_attempts(attempt_id,logical_conversation_id,input_id,input_ref,idempotency_key,fingerprint,state,created_at,updated_at)
                 VALUES('att-dual',?1,'k-dual','msg-dual','idem-dual','fp-dual','queued',1020,1020)",
                [&logical],
            )?;
            k.db_ref().execute(
                "INSERT INTO input_admissions(logical_conversation_id,input_id,original_attempt_id,input_ref,generation,binding_json)
                 VALUES(?1,'k-dual','att-dual','msg-dual',0,NULL)",
                [&logical],
            )?;
            Ok(())
        })
        .unwrap();

    let replay = actor.enqueue_main_chat_if_active(cmd, Some(logical.clone()), false);
    assert!(
        !matches!(replay, Ok(Some(EnqueueDeliveryOutcome::Deduped { .. }))),
        "unclaimed dual retention MUST NOT report Deduped: {replay:?}"
    );

    let adv = actor.finalize_and_advance(FinalizeAndAdvanceCmd {
        scope: "ws-r04".into(),
        target_kind: DeliveryTargetKind::MainChat,
        target_id: logical.clone(),
        engine_kind: DeliveryEngineKind::Peer,
        supports_mid_turn_steer: true,
        owner_epoch: "epoch-1".into(),
        claim_owner: "main_chat:epoch-1".into(),
        claim_ttl_ms: 60_000,
        now_ms: 1_050,
        max_batch: 1,
        disposition: FinalizeTurnDisposition::Completed,
    });
    assert!(
        !matches!(adv, Ok(FinalizeAndAdvanceOutcome::ClaimedNextUser { .. })),
        "finalize_and_advance MUST block when unclaimed dual retention exists: {adv:?}"
    );

    // Original rows must remain completely untouched.
    let ro = open_cold_ro(dir.path());
    let (status, version): (String, i64) = ro
        .query_row(
            "SELECT delivery_status, version FROM worker_deliveries WHERE delivery_id='k-dual'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(status, "queued");
    assert_eq!(version, 1);
    assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM turn_attempts"), 1);
    actor.shutdown();
}

#[test]
fn red_05_admit_delivery_noclaim_must_reject_busy_paused_blocked_and_nonempty_tray() {
    for case in ["preparing", "recovery_blocked", "paused_with_tray"] {
        let dir = tempfile::tempdir().unwrap();
        let (actor, logical) = seed_workspace(dir.path(), "ws-r05", "bot-r05");
        match case {
            "preparing" => {
                actor
                    .set_slot_phase(
                        "ws-r05".into(),
                        DeliveryTargetKind::MainChat,
                        logical.clone(),
                        ExecutionSlotPhase::Preparing,
                        Some("t1".into()),
                        Some(false),
                        None,
                        None,
                        Some("epoch-1".into()),
                        DeliveryEngineKind::Peer,
                        true,
                        1_010,
                    )
                    .unwrap();
            }
            "recovery_blocked" => {
                actor
                    .set_slot_phase(
                        "ws-r05".into(),
                        DeliveryTargetKind::MainChat,
                        logical.clone(),
                        ExecutionSlotPhase::RecoveryBlocked,
                        None,
                        Some(false),
                        Some(QueueDrainPolicy::PausedAfterFailure),
                        Some(Some("effect_unknown:att-0".into())),
                        Some("epoch-1".into()),
                        DeliveryEngineKind::Peer,
                        true,
                        1_010,
                    )
                    .unwrap();
            }
            "paused_with_tray" => {
                actor
                    .set_slot_phase(
                        "ws-r05".into(),
                        DeliveryTargetKind::MainChat,
                        logical.clone(),
                        ExecutionSlotPhase::Preparing,
                        Some("t1".into()),
                        Some(false),
                        None,
                        None,
                        Some("epoch-1".into()),
                        DeliveryEngineKind::Peer,
                        true,
                        1_010,
                    )
                    .unwrap();
                actor
                    .enqueue_main_chat_if_active(
                        make_main_cmd("ws-r05", &logical, "q-existing", "queued first", 1_015),
                        Some(logical.clone()),
                        false,
                    )
                    .unwrap();
                actor
                    .finalize_and_advance(FinalizeAndAdvanceCmd {
                        scope: "ws-r05".into(),
                        target_kind: DeliveryTargetKind::MainChat,
                        target_id: logical.clone(),
                        engine_kind: DeliveryEngineKind::Peer,
                        supports_mid_turn_steer: true,
                        owner_epoch: "epoch-1".into(),
                        claim_owner: "main_chat:epoch-1".into(),
                        claim_ttl_ms: 60_000,
                        now_ms: 1_020,
                        max_batch: 1,
                        disposition: FinalizeTurnDisposition::StoppedByUser,
                    })
                    .unwrap();
            }
            _ => unreachable!(),
        }

        let res = actor.with_kernel(true, |k| {
            k.admit_delivery(
                ForegroundSubmission {
                    workspace: "ws-r05",
                    bot: "bot-r05",
                    logical: &logical,
                    generation: 0,
                    input: "bypass-attempt",
                    text: "must not bypass",
                    question: None,
                    admission: None,
                    now: 1_030,
                },
                None,
                None,
            )
        });
        assert!(
            res.is_err(),
            "case={case}: admit_delivery(claim=None) MUST reject non-idle/blocked/non-empty-tray, got {res:?}"
        );
        let ro = open_cold_ro(dir.path());
        assert_eq!(count_rows(&ro, "SELECT COUNT(*) FROM turn_attempts"), 0);
        actor.shutdown();
    }
}

#[test]
fn red_06_admit_delivery_replay_must_detect_attachment_and_ref_diff_without_mutating_v10_key() {
    let dir = tempfile::tempdir().unwrap();
    let (actor, logical) = seed_workspace(dir.path(), "ws-r06", "bot-r06");
    let msg1 = make_user_message(
        "k-att",
        "same text",
        json!([{"id":"a1","kind":"text","name":"note.txt","text":"abc"}]),
        json!(["q1", "q2"]),
    );
    let msg2_att_diff = make_user_message(
        "k-att",
        "same text",
        json!([{"id":"a1","kind":"text","name":"note.txt","text":"xyz"}]),
        json!(["q1", "q2"]),
    );
    let msg3_ref_order = make_user_message(
        "k-att",
        "same text",
        json!([{"id":"a1","kind":"text","name":"note.txt","text":"abc"}]),
        json!(["q2", "q1"]),
    );

    let first = actor
        .with_kernel(true, |k| {
            k.admit_delivery(
                ForegroundSubmission {
                    workspace: "ws-r06",
                    bot: "bot-r06",
                    logical: &logical,
                    generation: 0,
                    input: "k-att",
                    text: "same text",
                    question: None,
                    admission: None,
                    now: 1_010,
                },
                Some(&msg1),
                None,
            )
        })
        .unwrap();

    let diff_att = actor.with_kernel(true, |k| {
        k.admit_delivery(
            ForegroundSubmission {
                workspace: "ws-r06",
                bot: "bot-r06",
                logical: &logical,
                generation: 0,
                input: "k-att",
                text: "same text",
                question: None,
                admission: None,
                now: 1_020,
            },
            Some(&msg2_att_diff),
            None,
        )
    });
    assert!(
        matches!(diff_att, Err(Error::OperationConflict)),
        "different inline attachment content MUST return OperationConflict (first={first}, got={diff_att:?})"
    );

    let diff_order = actor.with_kernel(true, |k| {
        k.admit_delivery(
            ForegroundSubmission {
                workspace: "ws-r06",
                bot: "bot-r06",
                logical: &logical,
                generation: 0,
                input: "k-att",
                text: "same text",
                question: None,
                admission: None,
                now: 1_030,
            },
            Some(&msg3_ref_order),
            None,
        )
    });
    assert!(
        matches!(diff_order, Err(Error::OperationConflict)),
        "different quoteRefs order MUST return OperationConflict, got {diff_order:?}"
    );
    actor.shutdown();
}

#[test]
fn red_07_alias_target_must_normalize_to_canonical_l_not_probe_empty_slot() {
    let dir = tempfile::tempdir().unwrap();
    let (actor, logical) = seed_workspace(dir.path(), "ws-r07", "bot-r07");
    // Attach legacy alias to active segment of canonical logical conversation.
    actor
        .with_kernel(true, |k| {
            k.db_ref().execute(
                "UPDATE conversation_segments SET legacy_conversation_id='legacy-alias-1' WHERE logical_conversation_id=?1",
                [&logical],
            )?;
            Ok(())
        })
        .unwrap();
    actor
        .set_slot_phase(
            "ws-r07".into(),
            DeliveryTargetKind::MainChat,
            logical.clone(),
            ExecutionSlotPhase::RecoveryBlocked,
            None,
            Some(false),
            Some(QueueDrainPolicy::PausedAfterFailure),
            Some(Some("effect_unknown:att-0".into())),
            Some("epoch-1".into()),
            DeliveryEngineKind::Peer,
            true,
            1_010,
        )
        .unwrap();

    let cmd = make_main_cmd("ws-r07", "legacy-alias-1", "k-alias", "hello", 1_020);
    let res = actor
        .enqueue_main_chat_if_active(cmd, Some("legacy-alias-1".into()), false)
        .unwrap();
    assert_eq!(
        res,
        Some(EnqueueDeliveryOutcome::EffectUnknownRequiresAck),
        "alias target MUST normalize to blocked canonical L instead of probing empty slot"
    );
    actor.shutdown();
}

#[test]
fn red_08_unknown_schema_version_v12_must_fail_version_check() {
    let dir = tempfile::tempdir().unwrap();
    let (actor, logical) = seed_workspace(dir.path(), "ws-r08", "bot-r08");
    let res = actor.with_kernel(false, |k| {
        k.db_ref().execute_batch("PRAGMA user_version = 12;")?;
        let out = enqueue_main_chat_if_active(
            k.db_ref(),
            &make_main_cmd("ws-r08", &logical, "k-v12", "hello", 1_020),
            Some(&logical),
            true,
        );
        let _ = k.db_ref().execute_batch("PRAGMA user_version = 11;");
        out
    });
    assert!(
        matches!(res, Err(Error::Version(12))),
        "unknown user_version=12 MUST fail with Error::Version(12), got {res:?}"
    );
    actor.shutdown();
}

#[test]
fn red_09_scheduler_summary_and_parent_wake_must_not_swallow_read_errors() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("PRAGMA user_version = 11;").unwrap();
    // Missing matter_runs / worker_mailbox / decision_gates tables -> SQL read error MUST propagate!
    let summary = read_background_coord_summary(&db, "ws-broken");
    assert!(
        summary.is_err(),
        "read_background_coord_summary MUST propagate SQL read error instead of returning zeros: {summary:?}"
    );
    let wake = has_ready_parent_wake(&db, "ws-broken", 1_000);
    assert!(
        wake.is_err(),
        "has_ready_parent_wake MUST propagate SQL read error instead of returning false: {wake:?}"
    );
    let slot = read_scheduler_slot(&db, "ws-broken", DeliveryTargetKind::MainChat, "l-1");
    assert!(
        slot.is_err(),
        "read_scheduler_slot on v11 DB missing worker_scheduler_slots MUST fail instead of faking Idle: {slot:?}"
    );
}

#[test]
fn red_10_sender_or_intent_diff_on_same_key_must_conflict_not_dedup() {
    let dir = tempfile::tempdir().unwrap();
    let (actor, logical) = seed_workspace(dir.path(), "ws-r10", "bot-r10");
    actor
        .set_slot_phase(
            "ws-r10".into(),
            DeliveryTargetKind::MainChat,
            logical.clone(),
            ExecutionSlotPhase::StreamingOrTools,
            Some("turn-1".into()),
            Some(true),
            None,
            None,
            Some("epoch-1".into()),
            DeliveryEngineKind::Peer,
            true,
            1_010,
        )
        .unwrap();
    let cmd = make_main_cmd("ws-r10", &logical, "k-sender", "same body", 1_020);
    let first = actor
        .enqueue_main_chat_if_active(cmd.clone(), Some(logical.clone()), false)
        .unwrap();
    assert!(matches!(
        first,
        Some(EnqueueDeliveryOutcome::QueuedForNextTurn { .. })
    ));

    let mut diff_sender = cmd.clone();
    diff_sender.sender_ref = "owner:remote".into();
    let r1 = actor
        .enqueue_main_chat_if_active(diff_sender, Some(logical.clone()), false)
        .unwrap();
    assert_eq!(
        r1,
        Some(EnqueueDeliveryOutcome::OperationConflict),
        "different sender_ref on same key MUST return OperationConflict"
    );

    let mut diff_intent = cmd;
    diff_intent.intent = DeliveryIntent::Steer;
    let r2 = actor
        .enqueue_main_chat_if_active(diff_intent, Some(logical.clone()), false)
        .unwrap();
    assert_eq!(
        r2,
        Some(EnqueueDeliveryOutcome::OperationConflict),
        "different intent on same key MUST return OperationConflict"
    );
    actor.shutdown();
}

#[test]
fn red_11_conflict_and_blocked_must_not_bump_slot_revision_or_mutate_head() {
    let dir = tempfile::tempdir().unwrap();
    let (actor, logical) = seed_workspace(dir.path(), "ws-r11", "bot-r11");
    actor
        .set_slot_phase(
            "ws-r11".into(),
            DeliveryTargetKind::MainChat,
            logical.clone(),
            ExecutionSlotPhase::Preparing,
            Some("turn-1".into()),
            Some(false),
            None,
            None,
            Some("epoch-1".into()),
            DeliveryEngineKind::Peer,
            true,
            1_010,
        )
        .unwrap();
    let cmd = make_main_cmd("ws-r11", &logical, "k-conf", "original", 1_020);
    actor
        .enqueue_main_chat_if_active(cmd.clone(), Some(logical.clone()), false)
        .unwrap();

    let ro = open_cold_ro(dir.path());
    let rev_before: i64 = ro
        .query_row(
            "SELECT state_revision FROM worker_scheduler_slots WHERE scope='ws-r11' AND target_kind='main_chat' AND target_id=?1",
            [&logical],
            |r| r.get(0),
        )
        .unwrap();
    let dv_before: i64 = ro
        .query_row("PRAGMA data_version", [], |r| r.get(0))
        .unwrap();

    let mut tampered = cmd;
    tampered.body_text = "tampered".into();
    let res = actor
        .enqueue_main_chat_if_active(tampered, Some(logical.clone()), false)
        .unwrap();
    assert_eq!(res, Some(EnqueueDeliveryOutcome::OperationConflict));

    let rev_after: i64 = ro
        .query_row(
            "SELECT state_revision FROM worker_scheduler_slots WHERE scope='ws-r11' AND target_kind='main_chat' AND target_id=?1",
            [&logical],
            |r| r.get(0),
        )
        .unwrap();
    let dv_after: i64 = ro
        .query_row("PRAGMA data_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        rev_after, rev_before,
        "OperationConflict MUST NOT bump state_revision"
    );
    assert_eq!(
        dv_after, dv_before,
        "OperationConflict MUST execute zero SQLite writes"
    );
    actor.shutdown();
}

#[test]
fn red_12_replaying_existing_key_while_recovery_blocked_must_return_original_fact_not_blocked() {
    let dir = tempfile::tempdir().unwrap();
    let (actor, logical) = seed_workspace(dir.path(), "ws-r12", "bot-r12");
    actor
        .set_slot_phase(
            "ws-r12".into(),
            DeliveryTargetKind::MainChat,
            logical.clone(),
            ExecutionSlotPhase::Preparing,
            Some("turn-1".into()),
            Some(false),
            None,
            None,
            Some("epoch-1".into()),
            DeliveryEngineKind::Peer,
            true,
            1_010,
        )
        .unwrap();
    let cmd = make_main_cmd("ws-r12", &logical, "k-prior", "prior queued", 1_020);
    let first = actor
        .enqueue_main_chat_if_active(cmd.clone(), Some(logical.clone()), false)
        .unwrap();
    assert!(matches!(
        first,
        Some(EnqueueDeliveryOutcome::QueuedForNextTurn { .. })
    ));

    // Slot later enters RecoveryBlocked.
    actor
        .set_slot_phase(
            "ws-r12".into(),
            DeliveryTargetKind::MainChat,
            logical.clone(),
            ExecutionSlotPhase::RecoveryBlocked,
            None,
            Some(false),
            Some(QueueDrainPolicy::PausedAfterFailure),
            Some(Some("effect_unknown:att-0".into())),
            Some("epoch-1".into()),
            DeliveryEngineKind::Peer,
            true,
            1_030,
        )
        .unwrap();

    // Replaying the already-committed prior key MUST return original Deduped fact, NOT EffectUnknownRequiresAck!
    let replay = actor
        .enqueue_main_chat_if_active(cmd, Some(logical.clone()), false)
        .unwrap();
    assert!(
        matches!(replay, Some(EnqueueDeliveryOutcome::Deduped { .. })),
        "replaying already-committed tray key while RecoveryBlocked MUST return Deduped, got {replay:?}"
    );
    actor.shutdown();
}
