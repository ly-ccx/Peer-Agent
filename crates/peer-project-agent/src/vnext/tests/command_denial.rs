use super::*;
use peer_protocol::runtime_harness::{LockedConversationRuntime, RuntimeBinding, RuntimeKind};

// Isolated copy of the historical ACP shape: a failed, retryable settlement
// followed by no answer, with a closed transport and an interrupted driver.
#[test]
fn command_denial_requires_matching_private_records_and_a_closed_attempt() {
    check_interruption(RuntimeKind::Peer);
    check_interruption(RuntimeKind::Acp);
}

fn check_interruption(locked_engine: RuntimeKind) {
    let (dir, mut k, l) = fixture("acp");
    let admission = db::InputAdmission {
        memory_epoch: None,
        memory_admission: serde_json::Value::Null,
        bot: "bot".into(),
        generation: 0,
        policy_revision: 7,
        provider_digest: "provider".into(),
        binding: RuntimeBinding {
            kind: RuntimeKind::Acp,
            instance_id: Some("original".into()),
            ..Default::default()
        },
        locked: LockedConversationRuntime {
            kind: locked_engine,
            instance_id: "original".into(),
            manifest_id: "acp".into(),
            account_scope_fingerprint: "old-account".into(),
            locked_at: "2026-01-01T00:00:00.000Z".into(),
            handoff_origin: None,
        },
    };
    k.enqueue_admitted_input(op("i"), &l, "user", "question", None, Some(&admission))
        .unwrap();
    let a = k
        .claim_next_due_input(op("c"), &l, 900_000)
        .unwrap()
        .unwrap();
    k.transition_attempt(
        op("r"),
        &a.attempt_id,
        a.version,
        db::Transition::Running("mt"),
    )
    .unwrap();
    let exec = db::ForegroundExecution {
        fence: F,
        bot: "bot",
        logical: &l,
        generation: 0,
        attempt: &a.attempt_id,
        turn: "mt",
        lease_generation: a.lease_generation,
    };
    let failure = FailureFacts::new(FailureStage::AcpTurn, CauseCode::EngineError)
        .bind(
            FailureSubjectV1::Attempt {
                attempt_id: a.attempt_id.clone(),
            },
            None,
            true,
            true,
        )
        .unwrap()
        .with_observation(Some(25), Some(true));
    let denial = json!({"denialReasonCode":"protected_command_denied","deniedTool":"command","deniedTargetCategory":"command_policy","deniedToolName":"run_command"});
    let closure = json!({"kind":"execution_progress","id":"acp-closed:mt","turnId":"mt","denial":denial,"processStopped":true,"transportClosed":true});
    k.record_foreground_transport(exec, &closure).unwrap();
    let mut interrupted = json!(failure);
    interrupted["retryable"] = json!(false);
    let terminal = json!({"kind":"agent_turn","id":"mt","role":"assistant","turnId":"mt","turnKind":"user","content":"",
        "rounds":[{"toolCalls":[{"effectStatus":"success","input":"private output"}]}],
        "meta":{"diagnostic":denial,"externalFailureCode":"acp_permission_interrupted","externalInterruption":{
            "engine":"acp","stopConfirmed":true,"failure":interrupted}}});
    k.record_foreground_execution(exec, &terminal, &[]).unwrap();
    k.transition_attempt(
        op("fail"),
        &a.attempt_id,
        a.version + 1,
        db::Transition::Failed(&failure),
    )
    .unwrap();
    let db = rusqlite::Connection::open(dir.path().join("candidate.sqlite")).unwrap();
    let check = |k: &Kernel, expected, label: &str| {
        let view = projection(k, &l);
        let row = view
            .attempts
            .iter()
            .find(|r| r.attempt_id == a.attempt_id)
            .unwrap();
        let f = row.failure.as_ref().unwrap().fields();
        assert_eq!(f.cause_code, expected, "{label}");
        assert_eq!(f.diagnostic_id, failure.fields().diagnostic_id);
        assert!(
            !serde_json::to_string(&view)
                .unwrap()
                .contains("private output")
        );
        if expected == CauseCode::AdmissionDenied {
            assert_eq!(f.stop_confirmed, Some(true));
            assert!(!row.retryable && !f.retryable && row.action_ids.is_empty());
            assert!(view.actions.iter().all(|a| a.kind != "retry_attempt"));
        }
    };
    check(&k, CauseCode::EngineError, "missing execution state");
    db.execute(
        "INSERT INTO foreground_execution_state VALUES(?,0,1,?,'mt',1,'closed','{}')",
        rusqlite::params![l, a.attempt_id],
    )
    .unwrap();
    if admission.locked.kind != RuntimeKind::Acp {
        check(&k, CauseCode::EngineError, "different locked engine");
        return;
    }
    check(&k, CauseCode::AdmissionDenied, "matching");
    drop(k);
    let k = Kernel::open_isolated(dir.path()).unwrap();
    check(&k, CauseCode::AdmissionDenied, "matching");
    for (path, value) in [
        (
            "/meta/externalInterruption/failure/diagnosticId",
            json!("different"),
        ),
        (
            "/meta/externalInterruption/failure/subject/attemptId",
            json!("other"),
        ),
        ("/meta/externalInterruption/stopConfirmed", json!(false)),
        ("/meta/diagnostic/denialReasonCode", json!("other")),
        ("/content", json!("already answered")),
        ("/turnKind", json!("wake")),
    ] {
        let mut changed = terminal.clone();
        *changed.pointer_mut(path).unwrap() = value;
        let raw = changed.to_string();
        db.execute(
            "UPDATE foreground_execution_records SET record_json=?,digest=? WHERE record_id='mt'",
            rusqlite::params![raw, digest(&raw)],
        )
        .unwrap();
        check(&k, CauseCode::EngineError, path);
    }
    let raw = terminal.to_string();
    db.execute(
        "UPDATE foreground_execution_records SET record_json=?,digest=? WHERE record_id='mt'",
        rusqlite::params![raw, digest(&raw)],
    )
    .unwrap();
    check(&k, CauseCode::AdmissionDenied, "matching");
    // Publish each change before asking the separate WAL reader to load it.
    assert_eq!(
        db.execute("UPDATE foreground_execution_state SET phase='unknown'", [])
            .unwrap(),
        1
    );
    check(&k, CauseCode::EngineError, "unconfirmed driver stop");
    assert_eq!(
        db.execute("UPDATE foreground_execution_state SET phase='closed'", [])
            .unwrap(),
        1
    );
    check(&k, CauseCode::AdmissionDenied, "confirmed driver stop");
    for record in [terminal, closure] {
        let id = record["id"].as_str().unwrap();
        let raw = record.to_string();
        db.execute(
            "UPDATE foreground_execution_records SET digest=lower(hex(zeroblob(32))) WHERE record_id=?",
            [id],
        )
        .unwrap();
        check(&k, CauseCode::EngineError, id);
        db.execute(
            "UPDATE foreground_execution_records SET digest=? WHERE record_id=?",
            rusqlite::params![digest(&raw), id],
        )
        .unwrap();
        check(&k, CauseCode::AdmissionDenied, id);
    }
    assert_eq!(
        snap(&k, &l).attempts[0].failure_cause_code.as_deref(),
        Some("ENGINE_ERROR")
    );
}
