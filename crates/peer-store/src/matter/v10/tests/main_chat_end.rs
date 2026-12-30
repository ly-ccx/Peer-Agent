use super::*;
use crate::matter::v11::{
    self as slots, DeliveryTargetKind::MainChat, ExecutionSlotPhase as Phase,
};

fn lane(
    scoped: bool,
    running: bool,
) -> Result<(
    tempfile::TempDir,
    MatterKernelV10,
    String,
    ClaimedTurnAttempt,
)> {
    let dir = tempfile::tempdir()?;
    let mut k = MatterKernelV10::open_live(dir.path())?;
    let l = k.initialize_workspace(F, i64::MAX - 10000, "bot")?;
    k.admit_foreground(ForegroundSubmission {
        workspace: "w",
        bot: "bot",
        logical: &l,
        generation: 0,
        input: "first",
        text: "hello",
        question: None,
        admission: Some(&test_admission()),
        now: F.now,
    })?;
    assert!(k.commit_next_timeline_item(F, &l)?.is_some());
    let mut a = k.claim_next_due_input(op("claim"), &l, 800)?.unwrap();
    if running {
        k.transition_attempt(
            op("start"),
            &a.attempt_id,
            a.version,
            Transition::Running("t"),
        )?;
        a.version += 1;
    }
    let tx =
        k.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    slots::set_slot_phase(
        &tx,
        "w",
        MainChat,
        &l,
        if running {
            Phase::StreamingOrTools
        } else {
            Phase::Preparing
        },
        Some(if running { "t" } else { "input-first" }),
        Some(running),
        None,
        None,
        Some("epoch"),
        slots::DeliveryEngineKind::Peer,
        true,
        F.now,
    )?;
    tx.commit()?;
    for id in ["second", "third"] {
        let cmd = slots::EnqueueDeliveryCmd {
            delivery_id: id.into(),
            scope: "w".into(),
            target_kind: MainChat,
            target_id: l.clone(),
            matter_id: None,
            run_id: None,
            session_id: Some(l.clone()),
            sender_kind: slots::DeliverySenderKind::User,
            sender_ref: "owner:desktop".into(),
            intent: slots::DeliveryIntent::Followup,
            body_text: id.into(),
            attachments_json: "[]".into(),
            engine_kind: slots::DeliveryEngineKind::Peer,
            supports_mid_turn_steer: true,
            ack_unknown_risk: false,
            interrupt_requested: false,
            write_mode: false,
            claim_owner: "main_chat:epoch".into(),
            claim_ttl_ms: 60_000,
            now_ms: F.now,
        };
        if scoped {
            let actor = actor_for(dir.path()).unwrap();
            let decision = actor
                .decide_desktop_queue(cmd, "bot".into(), "host".into(), "epoch".into(), true)
                .unwrap();
            assert!(matches!(
                decision,
                actor::send_record::QueueDecision::Committed(_)
            ));
        } else {
            let tx =
                k.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            assert!(slots::enqueue_main_chat_if_active(&tx, &cmd, Some(&l), false)?.is_some());
            tx.commit()?;
        }
    }
    assert_eq!(slots::count_queued_for_target(&k.db, "w", MainChat, &l)?, 2);
    if scoped {
        evict_actor(dir.path());
    }
    Ok((dir, k, l, a))
}

#[test]
fn main_chat_end_rolls_back_answer_outbox_and_claim_together() -> Result<()> {
    let (_dir, mut k, l, a) = lane(false, true)?;
    k.db.execute_batch("CREATE TEMP TRIGGER reject_next BEFORE UPDATE OF delivery_status ON worker_deliveries
        WHEN NEW.delivery_status='claimed' BEGIN SELECT RAISE(ABORT,'injected handoff failure'); END;")?;
    let mut end = MainChatEnd::new(F, "bot", &l, "epoch", &a);
    let result = k.commit_turn_answer_with_end(op("end"), "bot", &l, &a, "answer", Some(&mut end));
    assert!(!end.committed());
    assert!(
        result.is_err(),
        "the answer committed without the scheduler trying to take the next input"
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM turn_attempts WHERE state='running'"
        ),
        1
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM timeline_outbox WHERE purpose='answer'"
        ),
        0
    );
    assert_eq!(slots::count_queued_for_target(&k.db, "w", MainChat, &l)?, 2);
    k.db.execute_batch("DROP TRIGGER reject_next")?;
    let mid = k.commit_turn_answer_with_end(op("end"), "bot", &l, &a, "answer", Some(&mut end))?;
    let Some(slots::FinalizeAndAdvanceOutcome::ClaimedNextUser { claimed, slot, .. }) =
        end.into_decision()
    else {
        panic!("missing committed claim")
    };
    assert_eq!(slot.slot_phase, Phase::Preparing);
    assert_eq!(slot.active_turn_id, None);
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].delivery_id, "second");
    let mut replay = MainChatEnd::new(F, "bot", &l, "epoch", &a);
    assert_eq!(
        k.commit_turn_answer_with_end(op("end"), "bot", &l, &a, "answer", Some(&mut replay))?,
        mid
    );
    assert!(!replay.committed());
    assert!(
        k.transition_attempt_with_end(
            op("late"),
            &a.attempt_id,
            a.version,
            Transition::LostExecution,
            Some(&mut replay)
        )
        .is_err()
    );
    assert_eq!(slots::read_scheduler_slot(&k.db, "w", MainChat, &l)?, slot);
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM turn_attempts WHERE state='answered'"
        ),
        1
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM timeline_outbox WHERE purpose='answer'"
        ),
        1
    );
    assert_eq!(slots::count_queued_for_target(&k.db, "w", MainChat, &l)?, 1);
    Ok(())
}

#[test]
fn main_chat_end_uses_the_persisted_result_and_fences_stale_owners() -> Result<()> {
    use slots::QueueDrainPolicy::*;
    for (exit, phase, drain) in [
        ("failed", Phase::Idle, PausedAfterFailure),
        ("stop", Phase::Idle, PausedAfterStop),
        ("unknown", Phase::RecoveryBlocked, PausedAfterFailure),
        ("stop_then_answer", Phase::Idle, PausedAfterStop),
        ("history", Phase::RecoveryBlocked, PausedAfterFailure),
    ] {
        let (_dir, mut k, l, a) = lane(false, true)?;
        let mut stale = MainChatEnd::new(F, "bot", &l, "retired", &a);
        assert!(matches!(
            k.commit_turn_answer_with_end(op("end"), "bot", &l, &a, "answer", Some(&mut stale)),
            Err(Error::Fenced)
        ));
        assert!(!stale.committed());
        assert_eq!(
            count(
                &k.db,
                "SELECT count(*) FROM turn_attempts WHERE state='running'"
            ),
            1
        );
        let mut end = MainChatEnd::new(F, "bot", &l, "epoch", &a);
        if exit == "stop_then_answer" {
            slots::set_slot_phase(
                &k.db,
                "w",
                MainChat,
                &l,
                Phase::Stopping,
                Some("t"),
                None,
                None,
                None,
                Some("epoch"),
                slots::DeliveryEngineKind::Peer,
                true,
                F.now,
            )?;
            k.commit_turn_answer_with_end(op("end"), "bot", &l, &a, "answer", Some(&mut end))?;
            assert_eq!(
                count(
                    &k.db,
                    "SELECT count(*) FROM turn_attempts WHERE state='answered'"
                ),
                1
            );
        } else {
            let failure = FailureFacts::new(FailureStage::Admission, CauseCode::AdmissionDenied)
                .bind(
                    FailureSubjectV1::Attempt {
                        attempt_id: a.attempt_id.clone(),
                    },
                    None,
                    false,
                    true,
                )
                .unwrap();
            let next = match exit {
                "failed" => Transition::Failed(&failure),
                "history" => {
                    end.failure_code("HistoricalSourceUnavailable");
                    Transition::Failed(&failure)
                }
                "stop" => Transition::Cancelled,
                "unknown" => Transition::EffectUnknown,
                _ => unreachable!(),
            };
            k.transition_attempt_with_end(
                op("end"),
                &a.attempt_id,
                a.version,
                next,
                Some(&mut end),
            )?;
        }
        let Some(slots::FinalizeAndAdvanceOutcome::Idle { slot, .. }) = end.into_decision() else {
            panic!("must retain queued messages on {exit}")
        };
        assert_eq!(slot.slot_phase, phase, "{exit}");
        assert_eq!(slot.drain_policy, drain, "{exit}");
        if exit == "unknown" {
            assert_eq!(
                slot.pause_reason,
                Some(format!("effect_unknown:{}", a.attempt_id))
            );
        }
        if phase == Phase::RecoveryBlocked {
            assert!(slots::resume_queue_policy(&k.db, "w", MainChat, &l, F.now).is_err());
        }
        assert_eq!(slots::count_queued_for_target(&k.db, "w", MainChat, &l)?, 2);
        assert_eq!(
            count(
                &k.db,
                "SELECT count(*) FROM worker_deliveries WHERE delivery_status='claimed'"
            ),
            0
        );
    }
    Ok(())
}

#[test]
fn main_chat_end_restart_proves_the_unadmitted_claim_before_advancing() -> Result<()> {
    for case in [
        "lost_notification",
        "legacy",
        "expired",
        "changed",
        "same_writer",
    ] {
        let (home, mut k, l, a) = lane(case != "legacy", true)?;
        let mut end = MainChatEnd::new(F, "bot", &l, "epoch", &a);
        k.commit_turn_answer_with_end(op("terminal"), "bot", &l, &a, "answer", Some(&mut end))?;
        let Some(slots::FinalizeAndAdvanceOutcome::ClaimedNextUser { claimed, .. }) =
            end.into_decision()
        else {
            panic!("expected B to be reserved")
        };
        let old = &claimed[0];
        drop(k); // Lose the post-commit handoff before B is admitted.
        let mut k = MatterKernelV10::open_live(home.path())?;
        let now = if case == "expired" {
            old.claim_lease_until.unwrap()
        } else {
            200
        };
        let owner = if case == "same_writer" {
            "host"
        } else {
            "successor"
        };
        let next = k.acquire_or_renew_workspace_lease("w", owner, Some(1), now, 70_000)?;
        let f = Fence {
            owner,
            generation: next.generation,
            now,
            ..F
        };
        if case == "lost_notification" {
            // The old slot still names the old daemon. Moving the workspace
            // lease must fence both sides of D09 before any cleanup runs.
            assert!(
                matches!(
                    k.reject_delivery_claim(old, "old-writer", now),
                    Err(Error::Fenced)
                ),
                "the old writer returned a claim after cutover"
            );
            assert!(matches!(
                k.admit_delivery(
                    ForegroundSubmission {
                        workspace: "w",
                        bot: "bot",
                        logical: &l,
                        generation: 0,
                        input: &old.delivery_id,
                        text: &old.body_text,
                        question: None,
                        admission: Some(&test_admission()),
                        now,
                    },
                    None,
                    Some(old)
                ),
                Err(Error::Fenced)
            ));
        }
        if case == "changed" {
            k.db.execute(
                "UPDATE worker_deliveries SET body_text='other' WHERE delivery_id='second'",
                [],
            )?;
        }
        let restored = k.recover_main_chat_startup(f, "bot", &l, "new-epoch")?;
        let slot = slots::read_scheduler_slot(&k.db, "w", MainChat, &l)?;
        if case == "lost_notification" {
            let Some(slots::FinalizeAndAdvanceOutcome::ClaimedNextUser { claimed, .. }) = restored
            else {
                panic!("the next input was stranded")
            };
            assert_eq!(claimed.len(), 1);
            let new = &claimed[0];
            assert_eq!(slot.slot_phase, Phase::Preparing);
            assert_eq!(new.delivery_id, old.delivery_id);
            assert_eq!(new.body_sha256, old.body_sha256);
            assert_eq!(new.seq, old.seq);
            assert_eq!(new.version, old.version + 2);
            assert_eq!(new.claim_owner.as_deref(), Some("main_chat:new-epoch"));
            assert!(k.reject_delivery_claim(old, "late", now + 1).is_err());
            assert!(
                k.recover_main_chat_startup(f, "bot", &l, "new-epoch")?
                    .is_none()
            );
            assert_eq!(slots::read_scheduler_slot(&k.db, "w", MainChat, &l)?, slot);
            k.reject_delivery_claim(new, "retained", now + 2)?;
            assert_eq!(slots::count_queued_for_target(&k.db, "w", MainChat, &l)?, 2);
        } else {
            assert!(restored.is_none(), "{case}");
            assert_eq!(slot.slot_phase, Phase::RecoveryBlocked, "{case}");
            assert_eq!(
                slots::get_delivery_by_id(&k.db, "second")?
                    .unwrap()
                    .claim_owner,
                old.claim_owner
            );
        }
        assert_eq!(count(&k.db, "SELECT count(*) FROM turn_attempts"), 1);
    }
    Ok(())
}

#[test]
fn main_chat_end_expiry_keeps_the_queue_and_never_automatically_replays() -> Result<()> {
    use slots::QueueDrainPolicy as Drain;
    for reason in ["interrupted", "sealed", "stop", "preparing"] {
        let (home, mut k, logical, a) = lane(true, reason != "preparing")?;
        if reason == "stop" {
            slots::set_slot_phase(
                &k.db,
                "w",
                MainChat,
                &logical,
                Phase::Stopping,
                Some("t"),
                None,
                None,
                None,
                Some("epoch"),
                slots::DeliveryEngineKind::Peer,
                true,
                F.now,
            )?;
        }
        if reason == "sealed" {
            // Simulate a sealed reply lacking the final execution receipt.
            k.seal_foreground_reply(
                ForegroundExecution {
                    fence: F,
                    bot: "bot",
                    logical: &logical,
                    generation: 0,
                    attempt: &a.attempt_id,
                    turn: "t",
                    lease_generation: a.lease_generation,
                },
                &json!({"kind":"agent_reply","role":"assistant","content":"visible"}),
            )?;
        }
        // Lost process after the model turn started but before final COMMIT.
        drop(k);
        let mut k = MatterKernelV10::open_live(home.path())?;
        let now = 5_000;
        let next = k.acquire_or_renew_workspace_lease("w", "next", Some(1), now, 70_000)?;
        let f = Fence {
            owner: "next",
            generation: next.generation,
            now,
            ..F
        };
        let op = Operation {
            key: "expire",
            fence: f,
        };
        assert_eq!(k.reclaim_expired_leases_batch(op, 32)?.inputs, 1);
        assert_eq!(count(&k.db, "SELECT count(*) FROM turn_attempts"), 1);
        let slot = slots::read_scheduler_slot(&k.db, "w", MainChat, &logical)?;
        if reason == "sealed" {
            assert_eq!(slot.slot_phase, Phase::RecoveryBlocked);
            assert_eq!(
                slot.pause_reason,
                Some(format!("effect_unknown:{}", a.attempt_id))
            );
        } else {
            assert_eq!(slot.slot_phase, Phase::Idle, "{reason}");
        }
        let policy = if reason == "stop" {
            Drain::PausedAfterStop
        } else {
            Drain::PausedAfterFailure
        };
        assert_eq!(slot.drain_policy, policy, "{reason}");
        assert!(
            k.recover_main_chat_startup(f, "bot", &logical, "new-epoch")?
                .is_none()
        );
        let recovered = slots::read_scheduler_slot(&k.db, "w", MainChat, &logical)?;
        assert_eq!(recovered.drain_policy, policy);
        assert_eq!(
            slots::count_queued_for_target(&k.db, "w", MainChat, &logical)?,
            2
        );
        assert!(
            k.recover_main_chat_startup(f, "bot", &logical, "new-epoch")?
                .is_none()
        );
        assert_eq!(
            slots::read_scheduler_slot(&k.db, "w", MainChat, &logical)?,
            recovered
        );
    }
    Ok(())
}

#[test]
fn main_chat_end_upgrade_reads_the_bound_exit_before_clearing_the_old_slot() -> Result<()> {
    use slots::QueueDrainPolicy as Drain;
    for (exit, policy) in [
        ("cancelled", Drain::PausedAfterStop),
        ("preparing", Drain::PausedAfterStop),
        ("failed", Drain::PausedAfterFailure),
        ("unknown", Drain::PausedAfterFailure),
    ] {
        let (home, mut k, logical, a) = lane(true, exit != "preparing")?;
        // Legacy writer committed the attempt but never ran its callback.
        let transition = match exit {
            "cancelled" | "preparing" => Transition::Cancelled,
            "failed" => Transition::LostExecution,
            _ => Transition::EffectUnknown,
        };
        k.transition_attempt(op("old-end"), &a.attempt_id, a.version, transition)?;
        drop(k);
        let mut k = MatterKernelV10::open_live(home.path())?;
        let next = k.acquire_or_renew_workspace_lease("w", "next", Some(1), 1200, 70_000)?;
        let f = Fence {
            owner: "next",
            generation: next.generation,
            now: 1200,
            ..F
        };
        assert!(
            k.recover_main_chat_startup(f, "bot", &logical, "new-epoch")?
                .is_none(),
            "startup dispatched the next input after {exit}"
        );
        let recovered = slots::read_scheduler_slot(&k.db, "w", MainChat, &logical)?;
        assert_eq!(recovered.drain_policy, policy, "{exit}");
        assert_eq!(
            slots::count_queued_for_target(&k.db, "w", MainChat, &logical)?,
            2
        );
        if exit == "unknown" {
            assert_eq!(recovered.slot_phase, Phase::RecoveryBlocked);
            assert_eq!(
                recovered.pause_reason,
                Some(format!("effect_unknown:{}", a.attempt_id))
            );
        }
    }
    Ok(())
}

#[test]
fn main_chat_end_preflight_owns_only_its_input_placeholder() -> Result<()> {
    for own in [false, true] {
        let (_home, mut k, logical, a) = lane(true, false)?;
        let mut end = MainChatEnd::new(F, "bot", &logical, "epoch", &a);
        if !own {
            slots::set_slot_phase(
                &k.db,
                "w",
                MainChat,
                &logical,
                Phase::Preparing,
                Some("input-other"),
                None,
                None,
                None,
                Some("epoch"),
                slots::DeliveryEngineKind::Peer,
                true,
                F.now,
            )?;
        }
        let failure = FailureFacts::new(FailureStage::Admission, CauseCode::AdmissionDenied)
            .bind(
                FailureSubjectV1::Attempt {
                    attempt_id: a.attempt_id.clone(),
                },
                None,
                false,
                true,
            )
            .unwrap();
        let result = k.transition_attempt_with_end(
            op("end"),
            &a.attempt_id,
            a.version,
            Transition::Failed(&failure),
            Some(&mut end),
        );
        let slot = slots::read_scheduler_slot(&k.db, "w", MainChat, &logical)?;
        if own {
            result?;
            assert!(end.committed());
            assert_eq!(slot.slot_phase, Phase::Idle);
            assert!(slot.active_turn_id.is_none());
            assert_eq!(
                slot.drain_policy,
                slots::QueueDrainPolicy::PausedAfterFailure
            );
        } else {
            assert!(matches!(result, Err(Error::Fenced)));
            assert!(!end.committed());
            assert_eq!(slot.active_turn_id.as_deref(), Some("input-other"));
        }
        assert_eq!(
            slots::count_queued_for_target(&k.db, "w", MainChat, &logical)?,
            2
        );
    }
    Ok(())
}

#[test]
fn main_chat_end_upgrade_preserves_outstanding_approval() -> Result<()> {
    let (home, mut k, logical, a) = lane(true, true)?;
    slots::set_slot_phase(
        &k.db,
        "w",
        MainChat,
        &logical,
        Phase::AwaitingApproval,
        Some("t"),
        None,
        None,
        None,
        Some("epoch"),
        slots::DeliveryEngineKind::Peer,
        true,
        F.now,
    )?;
    k.transition_attempt(
        op("old-end"),
        &a.attempt_id,
        a.version,
        Transition::Cancelled,
    )?;
    let before = slots::read_scheduler_slot(&k.db, "w", MainChat, &logical)?;
    drop(k);
    let mut k = MatterKernelV10::open_live(home.path())?;
    let next = k.acquire_or_renew_workspace_lease("w", "next", Some(1), 1200, 70_000)?;
    let f = Fence {
        owner: "next",
        generation: next.generation,
        now: 1200,
        ..F
    };
    assert!(
        k.recover_main_chat_startup(f, "bot", &logical, "new-epoch")?
            .is_none()
    );
    assert_eq!(
        slots::read_scheduler_slot(&k.db, "w", MainChat, &logical)?,
        before
    );
    assert_eq!(
        slots::count_queued_for_target(&k.db, "w", MainChat, &logical)?,
        2
    );
    Ok(())
}

// A direct admission announces its placeholder after its own transaction.
// By then another wake may already have started or completed the model.
#[test]
fn main_chat_end_never_resurrects_a_late_input_notification() -> Result<()> {
    let (_home, mut k, logical, a) = lane(true, true)?;
    let mut end = MainChatEnd::new(F, "bot", &logical, "epoch", &a);
    for closing in [false, true] {
        if closing {
            k.transition_attempt_with_end(
                op("stop"),
                &a.attempt_id,
                a.version,
                Transition::Cancelled,
                Some(&mut end),
            )?;
        }
        let before = slots::read_scheduler_slot(&k.db, "w", MainChat, &logical)?;
        let res = slots::set_slot_phase(
            &k.db,
            "w",
            MainChat,
            &logical,
            Phase::Preparing,
            Some("input-first"),
            Some(false),
            None,
            None,
            Some("epoch"),
            slots::DeliveryEngineKind::Peer,
            true,
            F.now,
        );
        assert!(
            matches!(res, Err(Error::Fenced)),
            "stale input announcement {res:?}"
        );
        assert_eq!(
            slots::read_scheduler_slot(&k.db, "w", MainChat, &logical)?,
            before
        );
    }
    Ok(())
}
