use super::journal::*;
use peer_protocol::*;
use serde_json::{Value, json};

fn txn(command: Command, now_ms: i64) -> Transaction {
    Transaction {
        binding: Binding {
            workspace_id: "workspace".into(),
            parent_conversation_id: "parent".into(),
            session_id: "session".into(),
            follow_up_epoch: 1,
            execution_epoch: "execution".into(),
            goal_revision: 2,
            plan_id: "plan".into(),
            worker_conversation_id: "worker".into(),
            matter_id: None,
            target_conversation_id: None,
        },
        at: format!("{now_ms}"),
        now_ms,
        command,
    }
}

fn notice(id: &str, kind: ParentNoticeKind, at: i64) -> Transaction {
    txn(
        Command::Notice {
            call_id: id.into(),
            payload: ParentNoticePayload {
                kind,
                summary: format!("Notice {id}"),
                detail: None,
                needs_parent_action: false,
                options: vec![],
                artifact_refs: vec![],
            },
        },
        at,
    )
}

fn question(id: &str, content: &str, max_rounds: u64, no_progress: bool) -> Transaction {
    txn(
        Command::Question {
            call_id: id.into(),
            legacy_request_id: None,
            payload: super::validate_parent_question(json!({"question":content})).unwrap(),
            checkpoint_ref: "checkpoint".into(),
            max_rounds,
            answer_observed_without_progress: no_progress,
        },
        0,
    )
}

fn answer(row: &Value) -> Command {
    Command::Answer {
        request_id: row["requestId"].as_str().unwrap().to_owned(),
        expected_revision: row["revision"].as_u64().unwrap(),
        receipt_id: None,
        chosen_option_id: None,
        text: "Continue with the root readme.".into(),
        attachments: vec![],
    }
}

fn escalation(row: &Value, reason: CoordinationEscalationReason) -> Command {
    Command::Escalate {
        input: EscalateWorkerQuestion {
            request_id: row["requestId"].as_str().map(str::to_owned),
            source_notice_id: None,
            expected_revision: row["revision"].as_u64().unwrap(),
            reason,
            parent_rationale: "Need the user's decision.".into(),
            recommended_option_id: None,
            question: None,
            options: None,
        },
    }
}

fn group(state: &Value) -> (&str, &Value) {
    let (key, value) = state["parentCoordination"]["wakes"]
        .as_object()
        .unwrap()
        .iter()
        .next()
        .unwrap();
    (key, value)
}

#[test]
fn auxiliary_dispatch_replays_and_is_bound_to_the_source() {
    let mut state = json!({});
    let source = notice("for-helper", ParentNoticeKind::AdvisoryBlocker, 0)
        .apply(&mut state)
        .unwrap()["noticeId"]
        .as_str()
        .unwrap()
        .to_owned();
    let dispatch = |summary: &str| {
        txn(
            Command::RecordDispatch {
                source: DispatchSource::Notice(source.clone()),
                helper_session_id: "helper".into(),
                summary: summary.into(),
            },
            1,
        )
    };
    let first = dispatch("A focused helper").apply(&mut state).unwrap();
    assert_eq!(first["relatedItemIds"], json!([source, "helper"]));
    assert_eq!(first["disposition"], "admitted");
    let saved = state.clone();
    assert_eq!(
        dispatch("A focused helper").apply(&mut state).unwrap(),
        first
    );
    assert_eq!(
        dispatch("Different helper title").apply(&mut state),
        Err("coordination_operation_conflict")
    );
    let mut unrelated = dispatch("A focused helper");
    unrelated.binding.parent_conversation_id = "other-parent".into();
    assert_eq!(unrelated.apply(&mut state), Err("out_of_scope"));
    assert_eq!(state, saved);
}

#[test]
fn covering_native_gate_preserves_request_identity_without_a_card() {
    let mut state = json!({});
    let row = question("ask", "A decision", 6, false)
        .apply(&mut state)
        .unwrap();
    let mut input = match escalation(&row, CoordinationEscalationReason::ProductAmbiguity) {
        Command::Escalate { input } => input,
        _ => unreachable!(),
    };
    let gate = NativeGate {
        gate_id: "approval-1".into(),
        gate_kind: NativeGateKind::Approval,
    };
    let linked = txn(
        Command::LinkNativeGate {
            input: input.clone(),
            gate: gate.clone(),
        },
        2,
    )
    .apply(&mut state)
    .unwrap();
    assert_eq!(linked["linkedNativeGate"], json!(gate));
    assert_eq!(linked["requestId"], row["requestId"]);
    assert_eq!(linked["responder"], "parent");
    assert!(linked["decisionCard"].is_null());
    assert_eq!(
        state["parentCoordination"]["items"]["2"]["relatedItemIds"],
        json!([row["requestId"], "approval-1"])
    );
    assert_eq!(
        state["parentCoordination"]["items"]["2"]["disposition"],
        "covered_by_native_gate"
    );
    input.expected_revision = 2;
    let saved = state.clone();
    assert_eq!(
        txn(Command::LinkNativeGate { input, gate }, 3)
            .apply(&mut state)
            .unwrap(),
        linked
    );
    assert_eq!(state, saved);
}

fn admit(state: &mut Value, at: i64) -> Result<Value, &'static str> {
    let (id, wake) = group(state);
    txn(
        Command::AdmitNotice {
            group_id: id.to_owned(),
            seq: wake["seq"].as_str().unwrap().to_owned(),
        },
        at,
    )
    .apply(state)
}

fn observe(state: &mut Value) {
    let (id, wake) = group(state);
    txn(
        Command::Observe {
            id: id.to_owned(),
            observed_seq: wake["seq"].as_str().unwrap().to_owned(),
            acknowledge: false,
        },
        0,
    )
    .apply(state)
    .unwrap();
}

#[test]
fn notice_admission_and_replay_preserve_windows_and_frozen_budget() {
    let mut state = json!({});
    let blocker = ParentNoticeKind::AdvisoryBlocker;
    let first = notice("first", blocker, 100).apply(&mut state).unwrap();
    assert_eq!(first["seq"], "1");
    assert_eq!(first["wakeScheduled"], true);
    let coalesced = notice("second", blocker, 101).apply(&mut state).unwrap();
    assert_eq!(coalesced["coalesced"], true);
    assert_eq!(coalesced["wakeScheduled"], false);
    assert_eq!(group(&state).1["dueMs"], 100);
    assert_eq!(group(&state).1["coalescedCount"], 1);
    admit(&mut state, 102).unwrap();
    observe(&mut state);

    let latest = notice("third", blocker, 5099).apply(&mut state).unwrap();
    assert_eq!(latest["wakeScheduled"], true);
    assert_eq!(group(&state).1["dueMs"], 5100);
    assert!(admit(&mut state, 5099).is_err());
    admit(&mut state, 5100).unwrap();
    observe(&mut state);

    for i in 0..9 {
        notice(&format!("{i}"), blocker, 5200)
            .apply(&mut state)
            .unwrap();
    }
    let frozen = state.clone();
    assert_eq!(
        notice("first", blocker, 100).apply(&mut state).unwrap(),
        first
    );
    assert_eq!(
        notice("first", ParentNoticeKind::Progress, 6000).apply(&mut state),
        Err("coordination_operation_conflict")
    );
    assert_eq!(
        notice("extra", blocker, 7100).apply(&mut state),
        Err("throttled_budget_exhausted")
    );
    assert_eq!(state, frozen);
    assert_eq!(state["parentCoordination"]["highWatermark"], "12");
}

#[test]
fn progress_uses_actual_admission_as_throttle_anchor() {
    let mut state = json!({});
    let progress = ParentNoticeKind::Progress;
    notice("first", progress, 100).apply(&mut state).unwrap();
    // The user occupies the Bot until 300.
    admit(&mut state, 300).unwrap();
    observe(&mut state);
    notice("second", progress, 11_000)
        .apply(&mut state)
        .unwrap();
    notice("latest", progress, 15_299)
        .apply(&mut state)
        .unwrap();
    assert_eq!(group(&state).1["dueMs"], 15_300);
    assert_eq!(group(&state).1["priority"], 4);
    assert_eq!(group(&state).1["seq"], "3");
    assert_eq!(group(&state).1["coalescedCount"], 2);
    assert!(admit(&mut state, 15_299).is_err());
    admit(&mut state, 15_300).unwrap();
}

#[test]
fn guard_detects_identical_normalized_content_no_progress_and_frozen_limit() {
    for (next, no_progress, max, fatal) in [
        ("cafe\u{301}  x", false, 6, true),
        ("different", true, 6, false),
        ("different", false, 1, false),
    ] {
        let mut state = json!({});
        let row = question("first", "café\r\nx", max, false)
            .apply(&mut state)
            .unwrap();
        assert_eq!(row["loopGuardTriggered"], false);
        txn(answer(&row), 10).apply(&mut state).unwrap();
        let row = question("second", next, 6, no_progress)
            .apply(&mut state)
            .unwrap();
        assert_eq!(row["roundIndex"], 2);
        assert_eq!(row["loopGuardTriggered"], fatal);
        if fatal {
            assert_eq!(
                txn(answer(&row), 11).apply(&mut state),
                Err("coordination_loop_guard")
            );
            let upgraded = txn(
                escalation(&row, CoordinationEscalationReason::CoordinationLoopGuard),
                12,
            )
            .apply(&mut state)
            .unwrap();
            assert_eq!(upgraded["requestId"], row["requestId"]);
            assert_eq!(
                upgraded["decisionCard"]["options"]
                    .as_array()
                    .unwrap()
                    .len(),
                2
            );
            assert_eq!(upgraded["recentQuestions"][0]["question"], "café\r\nx");
            assert_eq!(
                txn(
                    escalation(&row, CoordinationEscalationReason::CoordinationLoopGuard),
                    13
                )
                .apply(&mut state),
                Err("coordination_request_stale")
            );
        } else {
            assert_eq!(row["softReminder"], true);
            assert_eq!(
                txn(
                    escalation(&row, CoordinationEscalationReason::CoordinationLoopGuard),
                    12,
                )
                .apply(&mut state),
                Err("coordination_loop_guard")
            );
            txn(answer(&row), 11).apply(&mut state).unwrap();
        }
    }
}

#[test]
fn seven_distinct_questions_do_not_trip_the_loop_guard() {
    let mut state = json!({});
    for round in 1..=7 {
        let row = question(
            &format!("q{round}"),
            &format!("Question {round}?"),
            6,
            false,
        )
        .apply(&mut state)
        .unwrap();
        assert_eq!(row["loopGuardTriggered"], false, "round {round}");
        if round == 7 {
            assert_eq!(row["softReminder"], true);
            assert_eq!(row["softReminderReason"], "round_limit");
        } else {
            assert!(row.get("softReminder").is_none());
        }
        txn(answer(&row), round).apply(&mut state).unwrap();
    }
}

#[test]
fn same_question_moves_from_parent_to_user_and_returns_via_one_receipt() {
    let mut state = json!({});
    let row = question("first", "Choose a design", 6, false)
        .apply(&mut state)
        .unwrap();
    let card = txn(
        escalation(&row, CoordinationEscalationReason::ProductAmbiguity),
        100,
    )
    .apply(&mut state)
    .unwrap();
    assert_eq!(card["revision"], 2);
    assert_eq!(card["responder"], "user");
    assert_eq!(card["workerDisposition"], "waiting_user");
    let decision = txn(
        Command::UserDecision {
            input: SubmitCoordinationDecision {
                workspace_id: "workspace".into(),
                request_id: card["requestId"].as_str().unwrap().to_owned(),
                expected_revision: 2,
                chosen_option_id: None,
                free_text: Some("Ship the first design.".into()),
                action_kind: CoordinationDecisionAction::Answer,
                actor_ref: "user-local".into(),
                input_id: "input".into(),
            },
        },
        200,
    );
    let receipt = decision.apply(&mut state).unwrap();
    assert_eq!(
        decision.apply(&mut state),
        Err("coordination_request_stale")
    );
    let row = &state["agentRequests"][card["requestId"].as_str().unwrap()];
    assert_eq!(row["workerDisposition"], "parent_decision_pending_delivery");
    assert!(row["decisionCard"].is_null());
    let mut command = answer(row);
    if let Command::Answer { receipt_id, .. } = &mut command {
        *receipt_id = receipt["receiptId"].as_str().map(str::to_owned);
    }
    let after = txn(command, 300).apply(&mut state).unwrap();
    assert_eq!(after["status"], "answered_by_user");
    assert_eq!(after["consumedAt"], "300");
    assert_eq!(after["revision"], 4);
    assert_eq!(state["parentCoordination"]["wakes"], json!({}));
}

#[test]
fn legacy_request_rows_do_not_acquire_responder_or_wakes() {
    let legacy = json!({"requestId":"legacy","status":"answered","sessionId":"session"});
    let mut state = json!({"agentRequests":{"legacy":legacy}});
    question("first", "New structured question", 6, false)
        .apply(&mut state)
        .unwrap();
    assert_eq!(state["agentRequests"]["legacy"], legacy);
    assert!(state["parentCoordination"]["wakes"].get("legacy").is_none());
}

#[test]
fn notice_escalation_keeps_only_one_card_and_supports_an_attributed_cancel() {
    let mut state = json!({});
    let first = notice("first", ParentNoticeKind::AdvisoryBlocker, 10)
        .apply(&mut state)
        .unwrap();
    let other = notice("second", ParentNoticeKind::EscalationNotice, 20)
        .apply(&mut state)
        .unwrap();
    let mut input = EscalateWorkerQuestion {
        request_id: None,
        source_notice_id: first["noticeId"].as_str().map(str::to_owned),
        expected_revision: 1,
        reason: CoordinationEscalationReason::PriorityConflict,
        parent_rationale: "Only one delivery can be prioritized.".into(),
        recommended_option_id: None,
        question: Some("Which delivery comes first?".into()),
        options: None,
    };
    let open = txn(
        Command::Escalate {
            input: input.clone(),
        },
        30,
    )
    .apply(&mut state)
    .unwrap();
    assert!(open["roundIndex"].is_null());
    assert_eq!(open["sourceNoticeId"], first["noticeId"]);
    input.source_notice_id = other["noticeId"].as_str().map(str::to_owned);
    input.question = Some("Should the second task stop?".into());
    assert_eq!(
        txn(Command::Escalate { input }, 40).apply(&mut state),
        Err("coordination_decision_pending")
    );
    let request = open["requestId"].as_str().unwrap();
    let receipt = txn(
        Command::UserDecision {
            input: SubmitCoordinationDecision {
                workspace_id: "workspace".into(),
                request_id: request.into(),
                expected_revision: 1,
                chosen_option_id: None,
                free_text: None,
                action_kind: CoordinationDecisionAction::Cancel,
                actor_ref: "user-local".into(),
                input_id: "cancel-input".into(),
            },
        },
        50,
    )
    .apply(&mut state)
    .unwrap();
    let cancel = txn(
        Command::Cancel {
            request_id: request.into(),
            expected_revision: 2,
            receipt_id: receipt["receiptId"].as_str().unwrap().into(),
        },
        60,
    );
    assert_eq!(
        cancel.apply(&mut state).unwrap()["workerDisposition"],
        "cancel_pending"
    );
    assert_eq!(cancel.apply(&mut state), Err("coordination_request_stale"));
}

#[test]
fn unanswered_wake_retries_survive_recovery_and_ignore_stale_failures() {
    let mut state = json!({});
    let row = question("first", "Which path?", 6, false)
        .apply(&mut state)
        .unwrap();
    let id = row["requestId"].as_str().unwrap();
    let fail = |attempts, at| {
        txn(
            Command::FailWake {
                id: id.into(),
                seq: row["seq"].as_str().unwrap().into(),
                attempts,
                code: "model_timeout".into(),
            },
            at,
        )
    };
    for (attempts, now, due) in [
        (0, 0, json!(15000)),
        (1, 15000, json!(75000)),
        (2, 75000, Value::Null),
    ] {
        let wake = fail(attempts, now).apply(&mut state).unwrap();
        assert_eq!(wake["dueMs"], due);
        assert_eq!(wake["attempts"], attempts + 1);
        assert!(fail(attempts, now).apply(&mut state).unwrap().is_null());
        assert!(
            fail(attempts + 1, now + 1)
                .apply(&mut state)
                .unwrap()
                .is_null()
        );
        txn(
            Command::RecoverWake {
                request_id: id.into(),
                expected_revision: 1,
            },
            now + 2,
        )
        .apply(&mut state)
        .unwrap();
        assert_eq!(state["parentCoordination"]["wakes"][id], wake);
    }
}
