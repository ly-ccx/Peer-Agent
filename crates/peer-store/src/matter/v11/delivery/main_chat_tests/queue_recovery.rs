//! Regression candidates for #813. Keep the historical dual queue distinct
//! from prevention: only the former needs a test-only state restoration.
use super::*;
use crate::matter::v10::{
    ClaimedTurnAttempt, DueKind, DueScheduleFilter, Evidence, ForegroundExecution,
};
use crate::matter::v11::{ProjectedSlotSnapshot, read_projected_slot_snapshot};
use peer_protocol::projection::{CauseCode, FailureFacts, FailureStage, FailureSubjectV1};

const MAIN: DeliveryTargetKind = DeliveryTargetKind::MainChat;
const AUTO: QueueDrainPolicy = QueueDrainPolicy::Auto;

fn op(key: &str, now: i64) -> Operation<'_> {
    Operation {
        key,
        fence: Fence {
            workspace: "w",
            owner: "host-1",
            generation: 1,
            now,
        },
    }
}

fn finish(l: &str, disposition: FinalizeTurnDisposition, now_ms: i64) -> FinalizeAndAdvanceCmd {
    FinalizeAndAdvanceCmd {
        scope: "w".into(),
        target_id: l.into(),
        target_kind: MAIN,
        engine_kind: DeliveryEngineKind::Peer,
        supports_mid_turn_steer: true,
        owner_epoch: "epoch-1".into(),
        claim_owner: "main_chat:epoch-1".into(),
        claim_ttl_ms: 60_000,
        now_ms,
        max_batch: 1,
        disposition,
    }
}

fn action(l: &str, action: QueueActionKind, now_ms: i64) -> QueueActionCmd {
    QueueActionCmd {
        scope: "w".into(),
        target_kind: MAIN,
        target_id: l.into(),
        claim_owner: "main_chat:epoch-1".into(),
        claim_ttl_ms: 60_000,
        now_ms,
        action,
    }
}

fn peek(actor: &MatterActor, kind: DueKind, now: i64) -> Option<String> {
    actor
        .with_kernel(false, |k| {
            Ok(k.peek_next_due_work(
                now,
                &DueScheduleFilter {
                    writer_owner: Some("host-1".into()),
                    task_turns_only: true,
                    sources: Some(vec![kind]),
                    ..Default::default()
                },
            )?
            .ready_items
            .into_iter()
            .next()
            .map(|item| item.key))
        })
        .unwrap()
}

fn cold(home: &Path, actor: &MatterActor, l: &str) -> ProjectedSlotSnapshot {
    let db = open_cold_ro(home);
    let snap = read_projected_slot_snapshot(&db, "w", MAIN, l).unwrap();
    assert_eq!(
        actor.read_projected_slot_snapshot("w", MAIN, l).unwrap(),
        snap
    );
    snap
}

fn handoff(
    actor: &MatterActor,
    l: &str,
    ticket: &WorkerDeliveryRow,
    msg: &Value,
    now: i64,
) -> Result<String> {
    actor.with_kernel(true, |k| {
        k.admit_delivery(
            ForegroundSubmission {
                workspace: "w",
                bot: "bot-1",
                logical: l,
                generation: 0,
                input: &ticket.delivery_id,
                text: &ticket.body_text,
                question: None,
                admission: Some(&make_admission("bot-1", 0, "inst")),
                now,
            },
            Some(msg),
            Some(ticket),
        )
    })
}

fn queue_pair(home: &Path) -> (Arc<MatterActor>, String, String) {
    let (actor, l) = seed_workspace(home, "w", "bot-1");
    let first = make_tray_cmd("w", &l, "k-1", "first", 1_100);
    let adm = make_admission("bot-1", 0, "inst");
    let msg = make_msg("k-1", "first", "2026-12-26T00:00:01.100Z");
    let mut req = make_direct_req(
        ("w", "bot-1", &l, 0),
        ("k-1", "first", None),
        (Some(&adm), Some(&msg)),
        &first,
        1_100,
    );
    req.occupy_slot_on_direct = Some("epoch-1");
    let MainChatAdmissionOutcome::AdmittedDirect { attempt_id, .. } =
        actor.with_kernel(true, |k| k.admit_main_chat(req)).unwrap()
    else {
        panic!("first direct")
    };
    let second = make_tray_cmd("w", &l, "k-2", "second", 1_200);
    assert!(
        actor
            .enqueue_main_chat_if_active(second, Some(l.clone()), false)
            .unwrap()
            .is_some()
    );
    (actor, l, attempt_id)
}

#[test]
fn premature_advance_keeps_first_attempt_and_tray_queued() {
    let dir = tempfile::tempdir().unwrap();
    let (actor, l, first) = queue_pair(dir.path());
    let before = cold(dir.path(), &actor, &l);
    assert_eq!(before.items[0].delivery_id, "k-2");
    assert_eq!(before.items[0].delivery_status, DeliveryStatus::Queued);
    let seq = actor.current_seq();
    assert!(
        actor
            .finalize_and_advance(finish(&l, FinalizeTurnDisposition::Completed, 1_300))
            .is_err()
    );
    assert_eq!(cold(dir.path(), &actor, &l), before);
    assert_eq!(actor.current_seq(), seq);
    assert_eq!(
        actor
            .with_kernel(false, |k| k.queued_target("w", "bot-1", &l))
            .unwrap()
            .unwrap()
            .0,
        first
    );
    assert_eq!(
        count_rows(
            &open_cold_ro(dir.path()),
            "SELECT count(*) FROM turn_attempts WHERE state='queued'"
        ),
        1
    );
}

// Preserve real admission receipts, attachments, sequence and versions. Only
// hide/restore the first queued state to reconstruct old co-presence without
// opening a production bypass for the old scheduler.
fn restore_first(actor: &MatterActor, id: &str, from: &str, to: &str) {
    actor
        .with_kernel(true, |k| {
            assert_eq!(
                k.db_ref().execute(
                    "UPDATE turn_attempts SET state=?1 WHERE attempt_id=?2 AND state=?3",
                    params![to, id, from]
                )?,
                1
            );
            Ok(())
        })
        .unwrap();
}

fn legacy_pair(home: &Path) -> (Arc<MatterActor>, String, String, String) {
    let (actor, l, first) = queue_pair(home);
    restore_first(&actor, &first, "queued", "cancelled");
    let FinalizeAndAdvanceOutcome::ClaimedNextUser { mut claimed, .. } = actor
        .finalize_and_advance(finish(&l, FinalizeTurnDisposition::Completed, 1_300))
        .unwrap()
    else {
        panic!("claim second")
    };
    assert_eq!(claimed.len(), 1);
    let ticket = claimed.remove(0);
    assert_eq!(ticket.delivery_id, "k-2");
    let msg = make_msg("k-2", "second", "2026-12-26T00:00:01.400Z");
    restore_first(&actor, &first, "cancelled", "queued");
    let before = cold(home, &actor, &l);
    assert!(matches!(
        handoff(&actor, &l, &ticket, &msg, 1_400),
        Err(Error::Conflict)
    ));
    assert_eq!(cold(home, &actor, &l), before);
    restore_first(&actor, &first, "queued", "cancelled");
    let second = handoff(&actor, &l, &ticket, &msg, 1_400).unwrap();
    restore_first(&actor, &first, "cancelled", "queued");
    let db = open_cold_ro(home);
    assert_eq!(
        get_delivery_by_id(&db, "k-2")
            .unwrap()
            .unwrap()
            .delivery_status,
        DeliveryStatus::Delivered
    );
    assert_eq!(
        count_rows(
            &db,
            "SELECT count(*) FROM turn_attempts WHERE state='queued'"
        ),
        2
    );
    actor
        .with_kernel(true, |k| {
            let c = k
                .claim_next_due_input(op("first", 1_500), &l, 60_000)?
                .unwrap();
            assert_eq!(c.attempt_id, first);
            k.transition_attempt(
                op("run-first", 1_550),
                &first,
                c.version,
                Transition::Running("turn-1"),
            )?;
            Ok(())
        })
        .unwrap();
    (actor, l, first, second)
}

fn assert_input_blocked(actor: &MatterActor, l: &str, expected: &str) {
    assert_eq!(peek(actor, DueKind::Input, 2_000), None);
    actor
        .with_kernel(false, |k| {
            assert!(!k.has_auto_queued_main_chat_deliveries("w")?);
            assert!(k.queued_target("w", "bot-1", l)?.is_none());
            assert!(k.queued_foreground("w", "bot-1", l)?.is_none());
            assert!(
                k.claim_queued_attempt(op("stale-peek", 2_000), l, 60_000, Some(expected))?
                    .is_none()
            );
            assert!(
                k.claim_next_due_input(op("next", 2_000), l, 60_000)?
                    .is_none()
            );
            Ok(())
        })
        .unwrap();
}

fn answer(
    k: &mut MatterKernelV10,
    l: &str,
    c: &ClaimedTurnAttempt,
    id: &str,
    now: i64,
) -> Result<()> {
    let turn = format!("turn-{id}");
    k.transition_attempt(
        op(&format!("run-{id}"), now),
        &c.attempt_id,
        c.version,
        Transition::Running(&turn),
    )?;
    let exec = ForegroundExecution {
        fence: op("reply", now + 1).fence,
        bot: "bot-1",
        logical: l,
        generation: 0,
        attempt: &c.attempt_id,
        turn: &turn,
        lease_generation: c.lease_generation,
    };
    k.record_foreground_execution(
        exec,
        &json!({"id":turn,"turnId":turn,"kind":"agent_turn"}),
        &[],
    )?;
    k.seal_foreground_reply(
        exec,
        &json!({"kind":"agent_reply","role":"assistant","content":"Received."}),
    )?;
    k.finish_foreground_reply(
        exec,
        &json!({"id":format!("{turn}-final"),"turnId":turn,"kind":"agent_turn"}),
        &[],
    )?;
    Ok(())
}

fn pause_retained_input(failed: bool) {
    let dir = tempfile::tempdir().unwrap();
    let (actor, l, first, second) = legacy_pair(dir.path());
    set_slot(
        &actor,
        ("w", &l),
        (ExecutionSlotPhase::StreamingOrTools, AUTO),
        (Some("turn-1"), None),
        (true, "epoch-1", DeliveryEngineKind::Peer, true),
        1_600,
    );
    let mut third = make_tray_cmd("w", &l, "k-3", "  draft\n ", 1_700);
    third.attachments_json = r#"[{"name":"a.txt","text":"exact"}]"#.into();
    assert!(
        actor
            .enqueue_main_chat_if_active(third.clone(), Some(l.clone()), false)
            .unwrap()
            .is_some()
    );
    actor
        .with_kernel(true, |k| {
            let v = k.db_ref().query_row(
                "SELECT version FROM turn_attempts WHERE attempt_id=?1",
                [&first],
                |r| r.get(0),
            )?;
            let failure = FailureFacts::new(FailureStage::ModelLoad, CauseCode::ModelLoadFailed)
                .bind(
                    FailureSubjectV1::Attempt {
                        attempt_id: first.clone(),
                    },
                    None,
                    true,
                    false,
                )
                .unwrap();
            k.transition_attempt(
                op("end-first", 1_800),
                &first,
                v,
                if failed {
                    Transition::Failed(&failure)
                } else {
                    Transition::Cancelled
                },
            )?;
            Ok(())
        })
        .unwrap();
    let (why, policy) = if failed {
        (
            FinalizeTurnDisposition::Failed {
                code: "model_load".into(),
            },
            QueueDrainPolicy::PausedAfterFailure,
        )
    } else {
        (
            FinalizeTurnDisposition::StoppedByUser,
            QueueDrainPolicy::PausedAfterStop,
        )
    };
    actor.finalize_and_advance(finish(&l, why, 1_900)).unwrap();
    let paused = cold(dir.path(), &actor, &l);
    assert_eq!(paused.slot.drain_policy, policy);
    assert_eq!(paused.slot.slot_phase, ExecutionSlotPhase::Idle);
    assert_eq!(paused.items.len(), 1);
    assert_eq!(paused.items[0].body_text, third.body_text);
    assert_eq!(paused.items[0].attachments_json, third.attachments_json);
    actor.shutdown();
    drop(actor);
    let actor = MatterActor::open(dir.path()).unwrap();
    assert_eq!(cold(dir.path(), &actor, &l), paused);
    assert!(
        actor
            .reconcile_startup_slots(Some("w".into()), "reopened".into(), 1_950)
            .unwrap()
            .is_empty()
    );
    assert_input_blocked(&actor, &l, &second);
    let db = open_cold_ro(dir.path());
    assert_eq!(
        count_rows(
            &db,
            "SELECT count(*) FROM turn_attempts WHERE input_id='k-2' AND state='queued' AND lease_owner IS NULL"
        ),
        1
    );
    assert_eq!(cold(dir.path(), &actor, &l).items, paused.items);
    actor
        .apply_queue_action(action(&l, QueueActionKind::ResumeQueue, 2_100))
        .unwrap();
    assert_eq!(peek(&actor, DueKind::Input, 2_200), Some(l.clone()));
    actor
        .with_kernel(true, |k| {
            let c = k
                .claim_next_due_input(op("resume", 2_200), &l, 60_000)?
                .unwrap();
            assert_eq!(c.attempt_id, second);
            let replay = k
                .claim_next_due_input(op("resume", 2_200), &l, 60_000)?
                .unwrap();
            assert_eq!(
                (replay.attempt_id, replay.lease_generation),
                (second.clone(), c.lease_generation)
            );
            answer(k, &l, &c, "second", 2_300)
        })
        .unwrap();
    let FinalizeAndAdvanceOutcome::ClaimedNextUser { claimed, .. } = actor
        .finalize_and_advance(finish(&l, FinalizeTurnDisposition::Completed, 2_500))
        .unwrap()
    else {
        panic!("third")
    };
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].delivery_id, "k-3");
    let successor = cold(dir.path(), &actor, &l);
    assert!(
        actor
            .set_slot_phase(
                "w".into(),
                MAIN,
                l.clone(),
                ExecutionSlotPhase::StreamingOrTools,
                Some("turn-1".into()),
                Some(true),
                None,
                None,
                Some("epoch-1".into()),
                DeliveryEngineKind::Peer,
                true,
                2_510
            )
            .is_err()
    );
    assert!(
        actor
            .mark_slot_visible_text("w".into(), MAIN, l.clone(), Some("turn-1".into()), 2_520)
            .unwrap()
            .is_none()
    );
    assert_eq!(cold(dir.path(), &actor, &l), successor);
    assert_eq!(claimed[0].attachments_json, third.attachments_json);
    assert_eq!(claimed[0].body_text, third.body_text);
    assert_eq!(
        count_rows(
            &db,
            "SELECT count(*) FROM turn_attempts WHERE input_id='k-2' AND lease_generation=1"
        ),
        1
    );
}

#[test]
fn stopped_legacy_d09_waits_for_explicit_resume() {
    pause_retained_input(false);
}
#[test]
fn failed_legacy_d09_waits_for_explicit_resume() {
    pause_retained_input(true);
}

#[test]
fn parked_or_unbound_child_wait_keeps_legacy_successor_queued() {
    for state in ["parked", "waiting_children"] {
        let dir = tempfile::tempdir().unwrap();
        let (actor, l, first, second) = legacy_pair(dir.path());
        actor
            .with_kernel(true, |k| {
                assert_eq!(
                    k.db_ref().execute(
                        "UPDATE turn_attempts SET state=?1,lease_owner=NULL,lease_until=NULL
                WHERE attempt_id=?2 AND state='running'",
                        params![state, first]
                    )?,
                    1
                );
                Ok(())
            })
            .unwrap();
        assert_input_blocked(&actor, &l, &second);
        let db = open_cold_ro(dir.path());
        assert_eq!(
            db.query_row(
                "SELECT state FROM turn_attempts WHERE attempt_id=?1",
                [&first],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            state
        );
        assert_eq!(
            count_rows(
                &db,
                "SELECT count(*) FROM turn_attempts WHERE input_id='k-2' AND state='queued'"
            ),
            1
        );
    }
}

fn seed_run(actor: &MatterActor, l: &str) -> Run<'static> {
    let run = Run {
        matter: "m",
        run: "r",
        epoch: 0,
        version: 1,
    };
    let contract = json!({
        "deliveryContract":"code_patch", "executionMode":"write", "isolation":"worktree"
    });
    actor
        .with_kernel(true, |k| {
            k.initialize_run(op("init", 1_000), l, run, "s", &contract, 600_000)
        })
        .unwrap();
    run
}

fn live_ticket(actor: &MatterActor, l: &str) -> (EnqueueDeliveryCmd, WorkerDeliveryRow) {
    set_slot(
        actor,
        ("w", l),
        (ExecutionSlotPhase::StreamingOrTools, AUTO),
        (Some("turn-c"), None),
        (true, "epoch-1", DeliveryEngineKind::Codex, true),
        1_200,
    );
    let mut cmd = make_tray_cmd("w", l, "steer", "immediate", 1_250);
    cmd.intent = DeliveryIntent::Steer;
    cmd.engine_kind = DeliveryEngineKind::Codex;
    let EnqueueDeliveryOutcome::SteerLiveTicket {
        row,
        expected_turn_id,
        ..
    } = actor.admit_main_chat_delivery(cmd.clone(), true).unwrap()
    else {
        panic!("live ticket")
    };
    assert_eq!(expected_turn_id.as_deref(), Some("turn-c"));
    (cmd, row)
}

#[test]
fn unknown_steer_fences_due_and_previously_peeked_mail_gate_and_input() {
    let dir = tempfile::tempdir().unwrap();
    let (actor, l) = seed_workspace(dir.path(), "w", "bot-1");
    let run = seed_run(&actor, &l);
    actor
        .with_kernel(true, |k| {
            k.post_question(op("q", 1_100), run, 1, &json!({"question":"need decision"}))?;
            // Layer 3 correction. The question already advanced revision 1 to 2.
            assert_eq!(
                count_rows(
                    k.db_ref(),
                    "SELECT revision FROM matters WHERE matter_id='m'"
                ),
                2
            );
            k.db_ref().execute(
            "INSERT INTO decision_gates VALUES('g','w','m',2,'','[{}]','open',NULL,'r','t','t',1)",
            [],
        )?;
            k.answer_decision_gate(op("answer", 1_150), "g", 1, &json!([{"continue":true}]))?;
            Ok(())
        })
        .unwrap();
    let mail = peek(&actor, DueKind::Mail, 1_180).expect("question due");
    let gate = peek(&actor, DueKind::Gate, 1_180).expect("continuation due");
    let input = actor
        .with_kernel(true, |k| {
            k.enqueue_input(op("pending", 1_190), &l, "queued", "ordinary")
        })
        .unwrap();
    assert_eq!(peek(&actor, DueKind::Input, 1_190), Some(l.clone()));
    let (_, ticket) = live_ticket(&actor, &l);
    actor
        .settle_steer(
            ticket.clone(),
            Some("turn-c".into()),
            SteerReceipt::Unknown,
            1_300,
        )
        .unwrap();
    let before = cold(dir.path(), &actor, &l);
    assert_eq!(before.slot.slot_phase, ExecutionSlotPhase::RecoveryBlocked);
    assert_eq!(
        before.slot.pause_reason.as_deref(),
        Some("delivery_unconfirmed")
    );
    let db = open_cold_ro(dir.path());
    assert_eq!(
        count_rows(
            &db,
            "SELECT count(*) FROM turn_attempts WHERE state='effect_unknown'"
        ),
        0
    );
    assert_eq!(peek(&actor, DueKind::Mail, 1_500), None);
    assert_eq!(peek(&actor, DueKind::Gate, 1_500), None);
    assert!(!has_ready_parent_wake(&db, "w", 1_500).unwrap());
    actor
        .with_kernel(false, |k| {
            assert!(matches!(
                k.claim_task_turn(op("stale-mail", 1_500), "bot-1", &mail, 60_000),
                Err(Error::Conflict)
            ));
            assert!(matches!(
                k.claim_gate(op("stale-gate", 1_500), "bot-1", &gate, 60_000),
                Err(Error::Conflict)
            ));
            Ok(())
        })
        .unwrap();
    assert_input_blocked(&actor, &l, &input);
    assert!(
        actor
            .apply_queue_action(action(&l, QueueActionKind::ResumeQueue, 2_010))
            .is_err()
    );
    assert!(
        actor
            .settle_steer(
                ticket.clone(),
                Some("turn-c".into()),
                SteerReceipt::NotDispatched,
                2_020
            )
            .is_err()
    );
    assert_eq!(get_delivery_by_id(&db, "steer").unwrap(), Some(ticket));
    assert_eq!(
        count_rows(
            &db,
            "SELECT count(*) FROM worker_mailbox WHERE kind='question' AND state='pending' AND lease_generation=0"
        ),
        1
    );
    assert_eq!(
        count_rows(
            &db,
            "SELECT count(*) FROM gate_continuation WHERE state='pending' AND lease_generation=0"
        ),
        1
    );
    assert_eq!(cold(dir.path(), &actor, &l), before);
}

#[test]
fn exact_negative_receipt_requeues_once_and_old_version_cannot_settle_reclaim() {
    let dir = tempfile::tempdir().unwrap();
    let (actor, l) = seed_workspace(dir.path(), "w", "bot-1");
    let (cmd, ticket) = live_ticket(&actor, &l);
    let mut other = make_tray_cmd("w", &l, "other", "later", 1_260);
    other.engine_kind = DeliveryEngineKind::Codex;
    actor.admit_main_chat_delivery(other, true).unwrap();
    let db = open_cold_ro(dir.path());
    assert_eq!(list_queued_deliveries(&db, "w", MAIN, &l).unwrap().len(), 1);
    let before = cold(dir.path(), &actor, &l);
    actor
        .settle_steer(
            ticket.clone(),
            Some("turn-c".into()),
            SteerReceipt::NotDispatched,
            1_300,
        )
        .unwrap();
    let after = cold(dir.path(), &actor, &l);
    assert_eq!(after.slot.state_revision, before.slot.state_revision + 1);
    assert_eq!(after.head, before.head);
    let queue = list_queued_deliveries(&db, "w", MAIN, &l).unwrap();
    assert_eq!(queue.len(), 2);
    let returned = &queue[0];
    assert_eq!(returned.delivery_id, ticket.delivery_id);
    assert_eq!(returned.seq, ticket.seq);
    assert_eq!(returned.version, ticket.version + 1);
    assert!(returned.claim_owner.is_none() && returned.claim_lease_until.is_none());
    assert!(matches!(actor.admit_main_chat_delivery(cmd,true).unwrap(),
        EnqueueDeliveryOutcome::Deduped{row,..} if row==*returned));
    assert!(
        actor
            .settle_steer(
                ticket.clone(),
                Some("turn-c".into()),
                SteerReceipt::NotDispatched,
                1_310
            )
            .is_err()
    );
    assert_eq!(cold(dir.path(), &actor, &l), after);
    let QueueActionOutcome::Applied {
        affected: Some(reclaimed),
        steer_live_ticket: true,
        ..
    } = actor
        .apply_queue_action(action(
            &l,
            QueueActionKind::SendNow {
                delivery_id: "steer".into(),
                expected_version: returned.version,
                interrupt_current: false,
            },
            1_320,
        ))
        .unwrap()
    else {
        panic!("reclaim")
    };
    assert_eq!(reclaimed.claim_owner, ticket.claim_owner);
    assert_eq!(reclaimed.version, returned.version + 1);
    let current = cold(dir.path(), &actor, &l);
    let seq = actor.current_seq();
    for receipt in [
        SteerReceipt::Accepted,
        SteerReceipt::NotDispatched,
        SteerReceipt::Unknown,
    ] {
        assert!(
            actor
                .settle_steer(ticket.clone(), Some("turn-c".into()), receipt, 1_330)
                .is_err()
        );
    }
    assert_eq!(actor.current_seq(), seq);
    assert_eq!(cold(dir.path(), &actor, &l), current);
    actor
        .settle_steer(
            reclaimed.clone(),
            Some("turn-c".into()),
            SteerReceipt::Accepted,
            1_340,
        )
        .unwrap();
    assert!(
        actor
            .settle_steer(
                reclaimed,
                Some("turn-c".into()),
                SteerReceipt::NotDispatched,
                1_350
            )
            .is_err()
    );
    assert_eq!(
        get_delivery_by_id(&db, "steer")
            .unwrap()
            .unwrap()
            .delivery_status,
        DeliveryStatus::SteeredLive
    );
}

#[test]
fn expired_or_advanced_turn_cannot_requeue_an_unbound_old_ticket() {
    for advanced in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (actor, l) = seed_workspace(dir.path(), "w", "bot-1");
        let (_, ticket) = live_ticket(&actor, &l);
        let now = if advanced {
            set_slot(
                &actor,
                ("w", &l),
                (ExecutionSlotPhase::StreamingOrTools, AUTO),
                (Some("successor"), None),
                (true, "epoch-1", DeliveryEngineKind::Codex, true),
                1_300,
            );
            1_350
        } else {
            ticket.claim_lease_until.unwrap()
        };
        let before = cold(dir.path(), &actor, &l);
        let seq = actor.current_seq();
        assert!(
            actor
                .settle_steer(
                    ticket.clone(),
                    Some("turn-c".into()),
                    SteerReceipt::NotDispatched,
                    now
                )
                .is_err()
        );
        assert_eq!(actor.current_seq(), seq);
        assert_eq!(cold(dir.path(), &actor, &l), before);
        assert_eq!(
            get_delivery_by_id(&open_cold_ro(dir.path()), "steer").unwrap(),
            Some(ticket)
        );
    }
}

#[test]
fn clean_stop_keeps_fifo_and_rejects_late_finalize_until_exact_handoff() {
    let dir = tempfile::tempdir().unwrap();
    let (actor, l) = seed_workspace(dir.path(), "w", "bot-1");
    set_slot(
        &actor,
        ("w", &l),
        (ExecutionSlotPhase::StreamingOrTools, AUTO),
        (Some("old"), None),
        (true, "epoch-1", DeliveryEngineKind::Peer, true),
        1_010,
    );
    for key in ["first", "second"] {
        assert!(
            actor
                .enqueue_main_chat_if_active(
                    make_tray_cmd("w", &l, key, key, 1_050),
                    Some(l.clone()),
                    true
                )
                .unwrap()
                .is_some()
        );
    }
    actor
        .finalize_and_advance(finish(&l, FinalizeTurnDisposition::StoppedByUser, 1_100))
        .unwrap();
    assert_input_blocked(&actor, &l, "absent");
    assert_eq!(
        cold(dir.path(), &actor, &l).slot.drain_policy,
        QueueDrainPolicy::PausedAfterStop
    );
    actor
        .apply_queue_action(action(&l, QueueActionKind::ResumeQueue, 2_100))
        .unwrap();
    let FinalizeAndAdvanceOutcome::ClaimedNextUser {
        claimed,
        slot,
        head,
    } = actor
        .finalize_and_advance(finish(&l, FinalizeTurnDisposition::Completed, 2_110))
        .unwrap()
    else {
        panic!("FIFO")
    };
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].delivery_id, "first");
    assert_eq!(slot.active_turn_id, None);
    assert_eq!(head.active_turn_id, None);
    let before = cold(dir.path(), &actor, &l);
    for disposition in [
        FinalizeTurnDisposition::StoppedByUser,
        FinalizeTurnDisposition::Completed,
    ] {
        assert!(
            actor
                .finalize_and_advance(finish(&l, disposition, 2_120))
                .is_err()
        );
    }
    assert_eq!(cold(dir.path(), &actor, &l), before);
    let msg = make_msg("first", "first", "2026-12-26T00:00:02.200Z");
    let attempt = handoff(&actor, &l, &claimed[0], &msg, 2_200).unwrap();
    assert!(handoff(&actor, &l, &claimed[0], &msg, 2_200).is_err());
    let c = actor
        .with_kernel(true, |k| {
            k.claim_next_due_input(op("legitimate", 2_300), &l, 60_000)
        })
        .unwrap()
        .unwrap();
    assert_eq!(c.attempt_id, attempt);
    assert_eq!(cold(dir.path(), &actor, &l).items[0].delivery_id, "second");
}

#[test]
fn d09_preserves_attachment_or_keeps_original_claim() {
    let dir = tempfile::tempdir().unwrap();
    let (actor, l) = seed_workspace(dir.path(), "w", "bot-1");
    let mut cmd = make_tray_cmd("w", &l, "attached", "draft", 1_150);
    let attachments = json!([{"name":"note.txt","text":"full note"}]);
    cmd.attachments_json = attachments.to_string();
    let EnqueueDeliveryOutcome::ResumedInPlaceClaimed { row, .. } =
        actor.admit_main_chat_delivery(cmd, false).unwrap()
    else {
        panic!("ticket")
    };
    let before = cold(dir.path(), &actor, &l);
    let mut msg = make_msg("attached", "draft", "2026-12-26T00:00:01.400Z");
    assert!(matches!(
        handoff(&actor, &l, &row, &msg, 1_400),
        Err(Error::Conflict)
    ));
    msg["attachments"] = json!([{"name":"note.txt","text":"partial"}]);
    assert!(matches!(
        handoff(&actor, &l, &row, &msg, 1_410),
        Err(Error::Conflict)
    ));
    assert_eq!(cold(dir.path(), &actor, &l), before);
    msg["attachments"] = attachments.clone();
    handoff(&actor, &l, &row, &msg, 1_420).unwrap();
    let ordinary = actor
        .with_kernel(false, |k| {
            k.foreground_submission("w", "bot-1", &l, "attached")
        })
        .unwrap()
        .unwrap();
    assert_eq!(ordinary["attachments"], attachments);
    assert_eq!(
        count_rows(
            &open_cold_ro(dir.path()),
            "SELECT count(*) FROM turn_attempts WHERE input_id='attached'"
        ),
        1
    );
}

#[test]
fn stale_stopping_head_reopens_paused_until_manual_resume() {
    let dir = tempfile::tempdir().unwrap();
    let (actor, l) = seed_workspace(dir.path(), "w", "bot-1");
    for phase in [
        ExecutionSlotPhase::StreamingOrTools,
        ExecutionSlotPhase::Stopping,
    ] {
        set_slot(
            &actor,
            ("w", &l),
            (phase, AUTO),
            (Some("stopped"), None),
            (false, "epoch-1", DeliveryEngineKind::Peer, true),
            1_100,
        );
    }
    let cmd = make_tray_cmd("w", &l, "preserve", "pending", 1_150);
    assert!(
        actor
            .enqueue_main_chat_if_active(cmd, Some(l.clone()), false)
            .unwrap()
            .is_some()
    );
    actor.shutdown();
    drop(actor);
    let actor = MatterActor::open(dir.path()).unwrap();
    assert!(
        actor
            .reconcile_startup_slots(Some("w".into()), "new".into(), 1_300)
            .unwrap()
            .is_empty()
    );
    let paused = cold(dir.path(), &actor, &l);
    assert_eq!(paused.slot.drain_policy, QueueDrainPolicy::PausedAfterStop);
    assert_eq!(paused.items[0].delivery_id, "preserve");
    assert_eq!(paused.items[0].delivery_status, DeliveryStatus::Queued);
    assert_input_blocked(&actor, &l, "absent");
}

#[test]
fn send_now_then_equal_rank_fifo_precede_one_settled_wake() {
    let dir = tempfile::tempdir().unwrap();
    let (actor, l) = seed_workspace(dir.path(), "w", "bot-1");
    let run = seed_run(&actor, &l);
    actor
        .with_kernel(true, |k| {
            k.settle_run(
                op("child", 1_010),
                run,
                Evidence {
                    report_digest: "report",
                    commit: None,
                    evidence_refs: vec!["proof".into()],
                    outcome: "completed",
                    lease_token: 1,
                },
            )
        })
        .unwrap();
    let key = peek(&actor, DueKind::Mail, 1_020).expect("ready parent");
    for id in ["first", "second", "urgent"] {
        let cmd = make_tray_cmd("w", &l, id, id, 1_030);
        assert!(
            actor
                .enqueue_main_chat_if_active(cmd, Some(l.clone()), true)
                .unwrap()
                .is_some()
        );
    }
    actor
        .apply_queue_action(action(
            &l,
            QueueActionKind::SendNow {
                delivery_id: "urgent".into(),
                expected_version: 1,
                interrupt_current: false,
            },
            1_040,
        ))
        .unwrap();
    let db = open_cold_ro(dir.path());
    for (id, now) in [("urgent", 1_100), ("first", 1_200), ("second", 1_300)] {
        assert_eq!(peek(&actor, DueKind::Mail, now), None);
        assert!(!has_ready_parent_wake(&db, "w", now).unwrap());
        assert!(matches!(
            actor.with_kernel(true, |k| k.claim_task_turn(
                op(&format!("stale-{id}"), now),
                "bot-1",
                &key,
                60_000
            )),
            Err(Error::Conflict)
        ));
        let FinalizeAndAdvanceOutcome::ClaimedNextUser { claimed, .. } = actor
            .finalize_and_advance(finish(&l, FinalizeTurnDisposition::Completed, now))
            .unwrap()
        else {
            panic!("one queued ticket")
        };
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].delivery_id, id);
        let msg = make_msg(id, id, "2026-12-26T00:00:01.100Z");
        let attempt = handoff(&actor, &l, &claimed[0], &msg, now + 1).unwrap();
        actor
            .with_kernel(true, |k| {
                let c = k
                    .claim_next_due_input(op(&format!("claim-{id}"), now + 2), &l, 60_000)?
                    .unwrap();
                assert_eq!(c.attempt_id, attempt);
                answer(k, &l, &c, id, now + 3)
            })
            .unwrap();
        assert_eq!(
            count_rows(
                &db,
                "SELECT count(*) FROM worker_mailbox WHERE state='pending' AND attempts=0"
            ),
            1
        );
    }
    assert!(matches!(
        actor
            .finalize_and_advance(finish(&l, FinalizeTurnDisposition::Completed, 1_400))
            .unwrap(),
        FinalizeAndAdvanceOutcome::ReadyParentWake { .. }
    ));
    assert_eq!(peek(&actor, DueKind::Mail, 1_410).as_ref(), Some(&key));
    actor
        .with_kernel(true, |k| {
            let snap = k.claim_task_turn(op("parent", 1_420), "bot-1", &key, 60_000)?;
            assert_eq!(snap.target.unwrap().attempts, 1);
            Ok(())
        })
        .unwrap();
    assert_eq!(
        count_rows(
            &db,
            "SELECT count(*) FROM worker_mailbox WHERE state='leased' AND ack_at IS NULL"
        ),
        1
    );
    assert_eq!(
        count_rows(
            &db,
            "SELECT count(*) FROM matter_results WHERE finalization_status='running'"
        ),
        1
    );
    assert_eq!(
        count_rows(
            &db,
            "SELECT count(*) FROM turn_attempts WHERE state='answered'"
        ),
        3
    );
}

#[test]
fn matter_run_old_turn_and_lost_writer_leave_original_claim_for_reconciliation() {
    let kind = DeliveryTargetKind::MatterRun;
    for advance in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let (actor, l) = seed_workspace(dir.path(), "w", "bot-1");
        seed_run(&actor, &l);
        let mut head = SyncHeadCmd {
            scope: "w".into(),
            target_kind: kind,
            target_id: "r".into(),
            matter_id: Some("m".into()),
            run_id: Some("r".into()),
            session_id: Some("s".into()),
            state: DeliveryHeadState::Running,
            engine_kind: DeliveryEngineKind::Codex,
            supports_mid_turn_steer: true,
            active_turn_id: Some("turn-1".into()),
            pending_approval: false,
            superseded_by_run_id: None,
            now_ms: 1_050,
        };
        actor.sync_delivery_head(head.clone()).unwrap();
        let mut cmd = make_tray_cmd("w", "r", "old", "hold", 1_100);
        cmd.target_kind = kind;
        cmd.matter_id = head.matter_id.clone();
        cmd.run_id = head.run_id.clone();
        cmd.session_id = head.session_id.clone();
        cmd.intent = DeliveryIntent::Steer;
        cmd.engine_kind = DeliveryEngineKind::Codex;
        cmd.claim_owner = "supervisor:test".into();
        cmd.claim_ttl_ms = 700_000;
        let EnqueueDeliveryOutcome::SteerLiveTicket {
            row,
            expected_turn_id,
            ..
        } = actor.enqueue_or_resume_delivery(cmd).unwrap()
        else {
            panic!("matter ticket")
        };
        assert_eq!(expected_turn_id.as_deref(), Some("turn-1"));
        let now = if advance {
            head.active_turn_id = Some("turn-2".into());
            head.now_ms = 1_150;
            actor.sync_delivery_head(head).unwrap();
            1_200
        } else {
            600_000
        };
        assert!(row.claim_lease_until.unwrap() > now);
        let before = actor.read_projected_slot_snapshot("w", kind, "r").unwrap();
        let seq = actor.current_seq();
        assert!(
            actor
                .settle_steer(
                    row.clone(),
                    expected_turn_id,
                    SteerReceipt::NotDispatched,
                    now
                )
                .is_err()
        );
        let db = open_cold_ro(dir.path());
        assert_eq!(actor.current_seq(), seq);
        assert_eq!(
            read_projected_slot_snapshot(&db, "w", kind, "r").unwrap(),
            before
        );
        assert_eq!(get_delivery_by_id(&db, "old").unwrap(), Some(row));
    }
}
