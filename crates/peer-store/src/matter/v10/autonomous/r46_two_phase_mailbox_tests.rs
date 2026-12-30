use super::*;

fn fence(now: i64) -> Fence<'static> {
    Fence {
        workspace: "ws-r46",
        owner: "host-r46",
        generation: 1,
        now,
    }
}

fn fixture() -> (tempfile::TempDir, MatterKernelV10, String, InputAdmission) {
    mailbox_fixture(MatterKernelV10::open_isolated)
}

fn mailbox_fixture(
    open: fn(&std::path::Path) -> Result<MatterKernelV10>,
) -> (tempfile::TempDir, MatterKernelV10, String, InputAdmission) {
    let dir = tempfile::tempdir().unwrap();
    let mut k = open(dir.path()).unwrap();
    let now = 1_000_i64;
    let run = Run {
        matter: "m-r46",
        run: "r-r46",
        epoch: 0,
        version: 1,
    };
    let logical = k
        .initialize_workspace(fence(now), 1_000_000, "bot-r46")
        .unwrap();
    k.initialize_run(
        Operation {
            key: "init-run",
            fence: fence(now),
        },
        &logical,
        run,
        "s-r46",
        &json!({"deliveryContract":"code_patch","executionMode":"write","isolation":"worktree"}),
        60_000,
    )
    .unwrap();
    k.settle_run(
        Operation {
            key: "settle-run",
            fence: fence(now),
        },
        run,
        Evidence {
            report_digest: "rep-sha",
            commit: Some("abc1234"),
            evidence_refs: vec!["proof".into()],
            outcome: "completed",
            lease_token: 1,
        },
    )
    .unwrap();

    let admission = InputAdmission {
        bot: "bot-r46".into(),
        generation: 0,
        policy_revision: 1,
        provider_digest: "prov-1".into(),
        locked: peer_protocol::runtime_harness::LockedConversationRuntime {
            kind: peer_protocol::runtime_harness::RuntimeKind::Peer,
            instance_id: "peer-default".into(),
            manifest_id: "peer".into(),
            account_scope_fingerprint: "fp-1".into(),
            locked_at: "2026-12-26T00:00:00Z".into(),
            handoff_origin: None,
        },
        binding: peer_protocol::runtime_harness::RuntimeBinding::default(),
        memory_admission: Value::Null,
        memory_epoch: None,
    };

    (dir, k, logical, admission)
}

fn handoff(
    k: &mut MatterKernelV10,
    logical: &str,
    admission: &InputAdmission,
    now: i64,
    expected_attempt: i64,
) -> String {
    let ctx = k
        .claim_task_turn(
            Operation {
                key: &format!("claim-{expected_attempt}"),
                fence: fence(now),
            },
            "bot-r46",
            r#"["r-r46",0,1]"#,
            now + 30_000,
        )
        .unwrap();
    let claimed_run = ctx.authority.run;
    let mail = ctx.target.expect("settled mail");
    let result = ctx.result.expect("settled result");
    assert_eq!(mail.attempts, expected_attempt);
    let input_id = format!("auto-wake:r-r46:a{expected_attempt}");
    k.handoff_settled_to_autonomous_wake(
        Operation {
            key: &format!("handoff-{expected_attempt}"),
            fence: fence(now),
        },
        AutonomousWakeHandoff {
            bot: "bot-r46",
            logical,
            run: Run {
                matter: &claimed_run.matter_id,
                run: &claimed_run.run_id,
                epoch: claimed_run.epoch,
                version: claimed_run.version,
            },
            lease: Lease {
                seq: mail.seq,
                owner: "host-r46",
                generation: mail.lease_generation,
                version: mail.version,
            },
            result_id: &result.result_id,
            result_version: result.version,
            input_id: &input_id,
            prompt_text: "Review settled worker",
            evidence_digest: &result.evidence_digest,
            source_progress: true,
            progress_reason: "new_commit",
            counts_as_idle: false,
            worktree_fingerprint: None,
            verification_status: &result.verification_status,
            admission,
        },
    )
    .unwrap()
}

#[test]
fn r46_two_phase_mailbox_retry_and_fallback_card_never_evaporates() {
    let (_dir, mut k, logical, admission) = fixture();
    let mut now = 1_000;
    // Attempts 1 & 2: handoff keeps mailbox LEASED (never prematurely acked!),
    // and failure releases lease back to `pending` with bounded retry backoff.
    for expected_attempt in 1..=2_i64 {
        now += 60_000;

        let attempt_id = handoff(&mut k, &logical, &admission, now, expected_attempt);
        // INV-18 Phase 1 assertion: mailbox MUST still be `leased` before wake settles!
        let state: String =
            k.db.query_row(
                "SELECT state FROM worker_mailbox WHERE run_id='r-r46' AND kind='settled'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            state, "leased",
            "attempt {expected_attempt} must keep mailbox leased"
        );

        // Simulate failed wake attempt -> must release back to `pending`, NOT drop!
        let rec = k
            .reconcile_failed_autonomous_wake(
                fence(now + 100),
                &logical,
                &attempt_id,
                "store_lock_busy",
            )
            .unwrap();
        assert!(
            matches!(
                rec,
                AutonomousWakeRecoveryOutcome::ReleasedForRetry { attempts, .. }
                    if attempts == expected_attempt
            ),
            "attempt {expected_attempt} must release for retry, got {rec:?}"
        );
        let state_after: String =
            k.db.query_row(
                "SELECT state FROM worker_mailbox WHERE run_id='r-r46' AND kind='settled'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(state_after, "pending");
    }

    // Attempt 3: failure exhausts bounded retry budget -> MUST atomically ack
    // mailbox AND emit a deterministic MainChat fallback review card!
    now += 60_000;

    let attempt_id = handoff(&mut k, &logical, &admission, now, 3);
    let rec3 = k
        .reconcile_failed_autonomous_wake(fence(now + 100), &logical, &attempt_id, "provider_down")
        .unwrap();
    assert!(
        matches!(
            rec3,
            AutonomousWakeRecoveryOutcome::EmittedFallbackCard { .. }
        ),
        "attempt 3 exhaustion must emit deterministic fallback review card, got {rec3:?}"
    );
    let (mail_final, res_final): (String, String) =
        k.db.query_row(
            "SELECT b.state, r.finalization_status
             FROM worker_mailbox b JOIN matter_results r USING(run_id)
             WHERE b.run_id='r-r46' AND b.kind='settled'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(mail_final, "acked");
    assert_eq!(res_final, "completed");
    let visible: i64 =
        k.db.query_row(
            "SELECT count(*) FROM timeline_outbox t JOIN matter_results r
        ON t.deterministic_message_id=r.finalization_reply_message_id AND t.entity_id=r.result_id
        WHERE r.run_id='r-r46' AND t.entity_kind='result' AND t.purpose='reply'
          AND t.payload_json->>'fallbackReviewCard'=1 AND length(t.payload_json->>'summary')>0",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(visible, 1);
}
// The model accepted the wake and stopped after tool use. Its input receipt
// cannot be used as a receipt for the missing answer.
fn interrupted() -> (tempfile::TempDir, MatterKernelV10, String, String) {
    let (dir, mut k, l, admission) = fixture();
    let a = handoff(&mut k, &l, &admission, 61_000, 1);
    assert_eq!(
        k.db.execute(
            "UPDATE turn_attempts SET state='failed',model_turn_id='model-run',
        failure_stage='acp_turn',failure_cause_code='ENGINE_ERROR',user_safe_message='interrupted',
        updated_at=62000,version=version+1 WHERE attempt_id=?",
            [&a]
        )
        .unwrap(),
        1
    );
    (dir, k, l, a)
}

fn pair(k: &MatterKernelV10) -> (String, String, i64, i64) {
    k.db.query_row(
        "SELECT b.state,r.finalization_status,b.version,r.version FROM worker_mailbox b
        JOIN matter_results r USING(matter_id,run_id,epoch)
        WHERE b.kind='settled' AND b.run_id='r-r46' AND b.attempts=1 AND b.ack_at IS NULL
        AND r.execution_outcome='completed' AND r.timeline_delivery_status='none'
        AND r.finalization_reply_message_id IS NULL AND r.timeline_message_id IS NULL
        AND NOT EXISTS(SELECT 1 FROM timeline_outbox WHERE purpose IN ('reply','answer'))",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )
    .unwrap()
}

#[test]
fn interrupted_after_dispatch_preserves_result_without_retry_or_ack() {
    let (_dir, mut k, l, a) = interrupted();
    let before = pair(&k);
    let outcome = k
        .reconcile_failed_autonomous_wake(fence(63_000), &l, &a, "store_lock_busy")
        .unwrap();
    assert_eq!(
        pair(&k),
        (
            "unknown".into(),
            "unknown".into(),
            before.2 + 1,
            before.3 + 1
        )
    );
    let again = k
        .reconcile_failed_autonomous_wake(fence(63_100), &l, &a, "ENGINE_ERROR")
        .unwrap();
    assert_eq!(outcome, AutonomousWakeRecoveryOutcome::Unconfirmed);
    assert_eq!(again, outcome);
    assert_eq!(
        pair(&k),
        (
            "unknown".into(),
            "unknown".into(),
            before.2 + 1,
            before.3 + 1
        )
    );
    assert_eq!(
        k.db.query_row(
            "SELECT count(*) FROM turn_attempts WHERE state='failed' AND model_turn_id='model-run'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
}

#[test]
fn expiry_freezes_unconfirmed_settlement_with_its_mail() {
    let (_dir, mut k, _l, _a) = interrupted();
    let before = pair(&k);
    k.reclaim_expired_leases_batch(
        Operation {
            key: "expire",
            fence: fence(242_000),
        },
        32,
    )
    .unwrap();
    assert_eq!(
        pair(&k),
        (
            "unknown".into(),
            "unknown".into(),
            before.2 + 1,
            before.3 + 1
        )
    );
    k.reclaim_expired_leases_batch(
        Operation {
            key: "later",
            fence: fence(245_000),
        },
        32,
    )
    .unwrap();
    assert_eq!(
        pair(&k),
        (
            "unknown".into(),
            "unknown".into(),
            before.2 + 1,
            before.3 + 1
        )
    );
}

#[test]
fn historical_unknown_mail_is_visible_without_rewriting_running_or_loading_mail_page() {
    let (_dir, k, l, _a) = interrupted();
    k.db.execute(
        "UPDATE worker_mailbox SET state='unknown' WHERE kind='settled'",
        [],
    )
    .unwrap();
    let before = pair(&k);
    assert_eq!(before.1, "running");
    let mut opts = ProjectionSnapshotOptions::for_limit(1);
    opts.mailbox_limit = 0;
    let snap = k
        .read_bot_projection_snapshot_with_options("ws-r46", "bot-r46", &l, None, opts)
        .unwrap();
    assert!(snap.mailbox.is_empty());
    assert_eq!(snap.results[0].finalization_status, "unknown");
    let records = projection::read_matter_presentation_records(&k.db, "ws-r46", "m-r46")
        .unwrap()
        .unwrap();
    assert_eq!(records.result.unwrap().finalization_status, "unknown");
    assert_eq!(pair(&k), before);
    k.db.execute(
        "UPDATE worker_mailbox SET payload_json='{}' WHERE kind='settled'",
        [],
    )
    .unwrap();
    let mismatch = k
        .read_bot_projection_snapshot_with_options("ws-r46", "bot-r46", &l, None, opts)
        .unwrap();
    assert_eq!(mismatch.results[0].finalization_status, "running");
}

#[test]
fn unconfirmed_is_not_a_grant_for_stale_writers_or_changed_results() {
    let (_dir, mut k, l, a) = interrupted();
    let before = pair(&k);
    for stale in [
        Fence {
            owner: "other-host",
            ..fence(64_000)
        },
        fence(242_000),
    ] {
        assert!(matches!(
            k.reconcile_failed_autonomous_wake(stale, &l, &a, "ENGINE_ERROR"),
            Err(Error::Fenced)
        ));
        assert_eq!(pair(&k), before);
    }
    k.db.execute("UPDATE matter_results SET version=version+1", [])
        .unwrap();
    let newer = pair(&k);
    assert!(matches!(
        k.reconcile_failed_autonomous_wake(fence(64_000), &l, &a, "ENGINE_ERROR"),
        Err(Error::Fenced)
    ));
    assert_eq!(pair(&k), newer);
}

#[test]
fn unknown_mail_and_result_are_atomic_even_if_the_result_cannot_be_changed() {
    let (_dir, mut k, l, a) = interrupted();
    let before = pair(&k);
    k.db.execute_batch(
        "CREATE TEMP TRIGGER fail_result BEFORE UPDATE OF finalization_status ON matter_results
        BEGIN SELECT RAISE(ABORT,'fixture abort'); END;",
    )
    .unwrap();
    assert!(matches!(
        k.reconcile_failed_autonomous_wake(fence(64_000), &l, &a, "ENGINE_ERROR"),
        Err(Error::Sql(_))
    ));
    assert_eq!(pair(&k), before);
    k.db.execute_batch("DROP TRIGGER fail_result").unwrap();
    assert_eq!(
        k.reconcile_failed_autonomous_wake(fence(64_001), &l, &a, "ENGINE_ERROR")
            .unwrap(),
        AutonomousWakeRecoveryOutcome::Unconfirmed
    );
    assert_eq!(pair(&k).1, "unknown");
}

#[test]
fn unknown_effect_cannot_gain_a_retry_even_on_a_transient_error_code() {
    let (_dir, mut k, l, a) = interrupted();
    k.db.execute(
        "UPDATE turn_attempts SET state='effect_unknown',model_turn_id=NULL WHERE attempt_id=?",
        [&a],
    )
    .unwrap();
    assert_eq!(
        k.reconcile_failed_autonomous_wake(fence(64_000), &l, &a, "runtime_probe_timeout")
            .unwrap(),
        AutonomousWakeRecoveryOutcome::Unconfirmed
    );
    let (mail, result, _, _) = pair(&k);
    assert_eq!((mail.as_str(), result.as_str()), ("unknown", "unknown"));
}

#[test]
fn live_parent_keeps_the_original_mail_until_the_real_terminal() {
    let (_dir, mut k, l, admission) = fixture();
    let a = handoff(&mut k, &l, &admission, 61_000, 1);
    let start = pair(&k);
    let claim = k
        .claim_next_due_input(
            Operation {
                key: "test-start",
                fence: fence(62_000),
            },
            &l,
            182_000,
        )
        .unwrap()
        .unwrap();
    assert_eq!(claim.attempt_id, a);
    assert!(
        k.renew_input_claim(fence(150_000), &a, claim.lease_generation, 120_000)
            .unwrap()
    );
    k.transition_attempt(
        Operation {
            key: "test-run",
            fence: fence(151_000),
        },
        &a,
        claim.version,
        Transition::Running("turn"),
    )
    .unwrap();
    let execution = |now| ForegroundExecution {
        fence: fence(now),
        bot: "bot-r46",
        logical: &l,
        generation: admission.generation,
        attempt: &a,
        turn: "turn",
        lease_generation: claim.lease_generation,
    };
    for now in [245_000, 330_000, 415_000] {
        k.heartbeat_foreground(execution(now)).unwrap();
        assert_eq!(recovery::expire_mail(&k.db, fence(now), 16).unwrap(), 0);
        assert_eq!(pair(&k), start, "no version churn or premature ack");
    }
    let tx = k.db.unchecked_transaction().unwrap();
    tx.execute(
        "UPDATE turn_attempts SET state='answered' WHERE attempt_id=?",
        [&a],
    )
    .unwrap();
    finish_parent_wake(&tx, execution(416_000), true).unwrap();
    tx.commit().unwrap();
    assert!(
        k.db.prepare(
            "SELECT 1 FROM worker_mailbox b JOIN matter_results r USING(run_id,epoch)
        WHERE b.state='acked' AND b.ack_at=416000 AND r.finalization_status='no_reply'"
        )
        .unwrap()
        .exists([])
        .unwrap()
    );
}

#[test]
fn a_renewal_cannot_resurrect_expired_or_reassigned_parent_mail() {
    for change in [
        "lease_until=64000",
        "lease_owner='other'",
        "lease_generation=lease_generation+1",
    ] {
        let (_dir, mut k, l, admission) = fixture();
        let a = handoff(&mut k, &l, &admission, 61_000, 1);
        let claim = k
            .claim_next_due_input(
                Operation {
                    key: "test-start",
                    fence: fence(62_000),
                },
                &l,
                182_000,
            )
            .unwrap()
            .unwrap();
        k.db.execute(
            &format!("UPDATE worker_mailbox SET {change} WHERE kind='settled'"),
            [],
        )
        .unwrap();
        let before = pair(&k);
        assert!(matches!(
            k.renew_input_claim(fence(64_000), &a, claim.lease_generation, 120_000),
            Err(Error::Fenced)
        ));
        assert_eq!(pair(&k), before);
        assert!(
            k.db.prepare("SELECT 1 FROM turn_attempts WHERE attempt_id=? AND lease_until=182000")
                .unwrap()
                .exists([&a])
                .unwrap()
        );
    }
}

#[test]
fn expired_wake_relinks_exact_stopped_answer_in_both_commit_orders() -> Result<()> {
    for index_first in [true, false] {
        let (_dir, mut k, l, admission) = fixture();
        let run = Run {
            matter: "m-r46",
            run: "r-r46",
            epoch: 0,
            version: 2,
        };
        let result: String = k.db.query_row(
            "SELECT result_id FROM matter_results WHERE run_id='r-r46'",
            [],
            |r| r.get(0),
        )?;
        let op = |key, now| Operation {
            key,
            fence: fence(now),
        };
        k.record_verification(
            op("proof", 30_000),
            run,
            &result,
            1,
            "passed",
            &json!({"proof":"review"}),
        )?;
        let id = handoff(&mut k, &l, &admission, 61_000, 1);
        let claim = k
            .claim_next_due_input(op("claim", 62_000), &l, 500_000)?
            .unwrap();
        k.transition_attempt(
            op("start", 63_000),
            &id,
            claim.version,
            Transition::Running("turn"),
        )?;
        while k.commit_next_timeline_item(fence(64_000), &l)?.is_some() {}
        let exec = ForegroundExecution {
            fence: fence(65_000),
            bot: "bot-r46",
            logical: &l,
            generation: 0,
            attempt: &id,
            turn: "turn",
            lease_generation: claim.lease_generation,
        };
        let reply = k.seal_foreground_reply(
            exec,
            &json!({"kind":"agent_reply","role":"assistant","content":"Report delivered."}),
        )?;
        // The foreground stopped after sealing. Its lease still covers the
        // notification expiry, with no subsequent heartbeat.
        let at = "2026-12-30T00:00:00Z";
        let owner =
            json!({"bootId":"boot","pid":123,"pidStart":"started","hostId":"host","acquiredAt":at});
        let state = json!({"schemaVersion":1,"identity":{"kind":"conversation","conversationId":l,"streamId":"turn"},
            "engine":"peer-native","owner":owner,"revision":3,"phase":"stopped","pendingTools":[],"handles":[],
            "usage":null,"unknownUsage":false,"attribution":{"id":"turn","workspaceId":"ws-r46","role":"project_agent"},
            "usageCommitted":true,"stop":{"owner":owner,"observedAt":at,"runnerIdle":true,"admissionClosed":true,"handlesEnded":true},"updatedAt":at});
        k.db.execute(
            "INSERT INTO foreground_execution_state VALUES(?,0,1,?,'turn',3,'closed',?)",
            params![l, id, state.to_string()],
        )?;
        assert!(k.foreground_stopped(&l, "turn")?);
        k.reclaim_expired_leases_batch(op("expire", 242_000), 32)?;
        assert!(
            k.db.prepare(
                "SELECT 1 FROM worker_mailbox b JOIN matter_results r USING(matter_id,run_id,epoch)
            WHERE b.run_id='r-r46' AND b.kind='settled' AND b.state='unknown' AND b.ack_at IS NULL
            AND r.finalization_status='unknown' AND r.timeline_delivery_status='none'"
            )?
            .exists([])?
        );
        if index_first {
            while k.commit_next_timeline_item(fence(243_000), &l)?.is_some() {}
            assert!(!k.restore_after_wake_answer(fence(243_000), "bot-r46", &l, &reply)?);
        }
        k.transition_attempt(
            op("closed", 244_000),
            &id,
            claim.version + 2,
            Transition::EffectUnknown,
        )?;
        if !index_first {
            assert!(
                k.restore_confirmed_reports(fence(245_000), "bot-r46", &l)?
                    .is_empty()
            );
            while k.commit_next_timeline_item(fence(246_000), &l)?.is_some() {}
        }
        let f = fence(247_000);
        k.db.execute_batch("SAVEPOINT changed")?;
        k.db.execute(
            "UPDATE worker_mailbox SET lease_generation=lease_generation+1",
            [],
        )?;
        assert!(!k.restore_after_wake_answer(f, "bot-r46", &l, &reply)?);
        k.db.execute_batch("ROLLBACK TO changed; RELEASE changed")?;
        assert!(k.restore_after_wake_answer(f, "bot-r46", &l, &reply)?);
        let delivered = |k: &MatterKernelV10| -> Result<(i64, i64)> {
            Ok(k.db.query_row("SELECT b.version,r.version FROM worker_mailbox b JOIN matter_results r USING(matter_id,run_id,epoch)
                WHERE b.kind='settled' AND b.run_id='r-r46' AND b.attempts=1 AND b.ack_at IS NOT NULL
                AND b.state='acked' AND r.finalization_status='completed' AND r.timeline_delivery_status='acked'
                AND r.timeline_message_id=?1 AND r.finalization_reply_message_id=?1", [&reply], |row|Ok((row.get(0)?,row.get(1)?)))?)
        };
        let after = delivered(&k)?;
        assert!(!k.foreground_effect_unknown(&l, &id)?);
        assert!(k.restore_confirmed_reports(f, "bot-r46", &l)?.is_empty());
        assert_eq!(delivered(&k)?, after);
    }
    Ok(())
}

#[test]
fn main_chat_end_settles_the_bound_mail_even_before_launch() -> Result<()> {
    use crate::matter::v11::{ExecutionSlotPhase, FinalizeAndAdvanceOutcome};
    use peer_protocol::projection::{CauseCode, FailureFacts, FailureStage, FailureSubjectV1};
    for (code, phase, mail, result) in [
        (
            "store_lock_busy",
            ExecutionSlotPhase::Idle,
            "pending",
            "pending",
        ),
        (
            "provider_down",
            ExecutionSlotPhase::Idle,
            "acked",
            "completed",
        ),
        ("dispatched", ExecutionSlotPhase::Idle, "unknown", "unknown"),
        (
            "unknown",
            ExecutionSlotPhase::RecoveryBlocked,
            "unknown",
            "unknown",
        ),
        ("stop", ExecutionSlotPhase::Idle, "unknown", "unknown"),
    ] {
        let (_dir, mut k, l, admission) = mailbox_fixture(MatterKernelV10::open_live);
        let id = handoff(&mut k, &l, &admission, 61_000, 1);
        let f = fence(61_001);
        let op = |key| Operation { key, fence: f };
        let mut a = k.claim_next_due_input(op("take"), &l, 90_000)?.unwrap();
        assert_eq!(a.attempt_id, id);
        let mut end = MainChatEnd::new(f, "bot-r46", &l, "host-epoch", &a);
        if matches!(code, "dispatched" | "unknown" | "stop") {
            k.transition_attempt(op("running"), &id, a.version, Transition::Running("t"))?;
            a.version += 1;
        }
        let failure = FailureFacts::new(FailureStage::Admission, CauseCode::AdmissionDenied)
            .bind(
                FailureSubjectV1::Attempt {
                    attempt_id: id.clone(),
                },
                None,
                false,
                true,
            )
            .unwrap();
        end.failure_code(code);
        let exit = match code {
            "unknown" => Transition::EffectUnknown,
            "stop" => Transition::Cancelled,
            _ => Transition::Failed(&failure),
        };
        k.transition_attempt_with_end(op("terminal"), &id, a.version, exit, Some(&mut end))?;
        let Some(FinalizeAndAdvanceOutcome::Idle { slot, .. }) = end.into_decision() else {
            panic!("unexpected successor on {code}");
        };
        assert_eq!(slot.slot_phase, phase);
        let row: (String, String, bool) = k.db.query_row(
            "SELECT b.state,r.finalization_status, b.ack_at IS NOT NULL
             FROM worker_mailbox b JOIN matter_results r USING(matter_id,run_id,epoch)
             WHERE b.run_id='r-r46' AND b.kind='settled'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        assert_eq!(
            row,
            (mail.to_string(), result.to_string(), mail == "acked"),
            "{code}"
        );
    }
    Ok(())
}

#[test]
fn only_the_live_wakes_own_verified_successor_can_explain_a_run_change() -> Result<()> {
    let (_dir, mut k, logical, admission) = fixture();
    let id = handoff(&mut k, &logical, &admission, 61_000, 1);
    let before = pair(&k);
    let f = fence(62_000);
    let claim = k
        .claim_next_due_input(
            Operation {
                key: "wake",
                fence: f,
            },
            &logical,
            182_000,
        )?
        .unwrap();
    k.transition_attempt(
        Operation {
            key: "wake-start",
            fence: f,
        },
        &id,
        claim.version,
        Transition::Running("turn"),
    )?;
    let execution = ForegroundExecution {
        fence: f,
        bot: "bot-r46",
        logical: &logical,
        generation: admission.generation,
        attempt: &id,
        turn: "turn",
        lease_generation: claim.lease_generation,
    };
    k.db.execute_batch(
        "INSERT INTO matter_session_owners(scope,session_id,matter_id) VALUES('ws-r46','next','m-r46');
         INSERT INTO matter_runs(run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,
             execution_mode,isolation,delivery_contract,contract_json,contract_digest,state)
         SELECT 'next',scope,matter_id,brief_revision,'next',0,1,execution_mode,isolation,
             delivery_contract,contract_json,contract_digest,'reserved' FROM matter_runs WHERE run_id='r-r46';
         UPDATE matters SET active_run_id='next' WHERE matter_id='m-r46';
         INSERT INTO matter_successors VALUES('ws-r46','r-r46','op','activated','next');
         INSERT INTO control_operations SELECT scope,'worker-prepare','op','prepare_worker','fp','committed',
             matter_id,json_object('runId',run_id,'contractDigest',contract_digest),62000
             FROM matter_runs WHERE run_id='next';
         INSERT INTO dispatch_preparations(scope,matter_id,brief_revision,operation_id,session_id,epoch,
             attempt_no,generation,state,run_id) SELECT scope,matter_id,brief_revision,'op',session_id,epoch,
             attempt_no,1,'committed',run_id FROM matter_runs WHERE run_id='next';"
    )?;
    let renew =
        |k: &mut MatterKernelV10| k.renew_input_claim(f, &id, claim.lease_generation, 120_000);
    assert!(matches!(renew(&mut k), Err(Error::Fenced)));
    let receipt = json!({
        "id":"good", "kind":"direct_tool_step", "turnId":"turn",
        "segments":[{"type":"tool-call","toolCallId":"call","args":{"operationId":"op","matterId":"m-r46"},
            "result":{"toolCallId":"call","capabilityId":"local.matter.handoff_run","status":"success",
             "evidence":{"toolCallId":"call","permissionGrantId":"grant","evidenceId":"e"},
             "output":{"ok":true,"deduped":false,"matterId":"m-r46","runId":"next"}}}],
        "permissionGrants":[{"toolCallId":"call","grantId":"grant","granted":true,
            "scope":"local.matter.handoff_run"}]
    });
    for (n, (pointer, changed)) in [
        ("/segments/0/result/output/deduped", json!(true)),
        ("/segments/0/result/output/runId", json!("different")),
        ("/segments/0/args/operationId", json!("other-op")),
        ("/segments/0/result/evidence/toolCallId", json!("other")),
        ("/permissionGrants/0/granted", json!(false)),
    ]
    .into_iter()
    .enumerate()
    {
        let mut bad = receipt.clone();
        bad["id"] = format!("bad-{n}").into();
        *bad.pointer_mut(pointer).unwrap() = changed;
        k.record_foreground_execution(execution, &bad, &[])?;
        assert!(matches!(renew(&mut k), Err(Error::Fenced)), "{pointer}");
    }
    k.record_foreground_execution(execution, &receipt, &[])?;
    assert!(renew(&mut k)?);
    assert_eq!(pair(&k), before, "the handoff itself is not a disposition");
    k.db.execute("UPDATE foreground_execution_records SET digest=lower(hex(zeroblob(32))) WHERE record_id='good'",[])?;
    assert!(matches!(renew(&mut k), Err(Error::DigestConflict)));
    assert_eq!(pair(&k), before);
    Ok(())
}
