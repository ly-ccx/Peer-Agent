use super::*;
use peer_protocol::{
    projection::RecordedRetryKind::{self, ConfirmEffects},
    runtime_harness::RuntimeKind,
};

fn stopped(cap: &str) -> Result<(tempfile::TempDir, MatterKernelV10, String, String)> {
    let (dir, mut k, l) = fixture()?;
    let mut adm = test_admission();
    adm.binding.kind = RuntimeKind::Acp;
    adm.binding.instance_id = Some("original".into());
    adm.locked.kind = RuntimeKind::Acp;
    adm.locked.manifest_id = "acp".into();
    let message = json!({"id":"input-i","role":"user","kind":"user_input","inputId":"i",
        "surface":"desktop","content":"original","createdAt":"2026-01-01T00:00:00Z",
        "attachments":[{"id":"one"},{"id":"two"}]});
    let root = k.admit_foreground_message(
        ForegroundSubmission {
            workspace: "w",
            bot: "bot",
            logical: &l,
            generation: 0,
            input: "i",
            text: "original",
            question: None,
            admission: Some(&adm),
            now: F.now,
        },
        Some(&message),
    )?;
    k.commit_next_timeline_item(F, &l)?.unwrap();
    let claim = k.claim_next_due_input(op("claim"), &l, 900_000)?.unwrap();
    k.transition_attempt(op("run"), &root, claim.version, Transition::Running("mt"))?;
    let exec = ForegroundExecution {
        fence: F,
        bot: "bot",
        logical: &l,
        generation: 0,
        attempt: &root,
        turn: "mt",
        lease_generation: claim.lease_generation,
    };
    let failure = FailureFacts::new(FailureStage::AcpTurn, CauseCode::AdmissionDenied)
        .bind(
            FailureSubjectV1::Attempt {
                attempt_id: root.clone(),
            },
            None,
            false,
            true,
        )
        .unwrap()
        .with_observation(Some(25), Some(true));
    let denial = json!({"denialReasonCode":"protected_command_denied","deniedTool":"command",
        "deniedTargetCategory":"command_policy","deniedToolName":"run_command"});
    let mut calls = vec![];
    // A different job in the same batch failed *after* the refusal.
    for (id, cap, status) in [
        ("a", cap, "success"),
        ("b", "external", "denied"),
        ("c", "acp.search", "failed"),
    ] {
        let key = hash(json!(["mt", id]).to_string().as_bytes());
        for (suffix, terminal) in [("start", false), ("end", true)] {
            k.record_foreground_transport(
                exec,
                &json!({
                    "kind":"execution_progress","turnId":"mt","externalToolKey":key,
                    "id":format!("effect:{key}:{suffix}"),"terminal":terminal,
                    "capabilityId":if terminal{""}else{cap}
                }),
            )?;
        }
        let mut call = json!({"name":"run_command","toolCallId":id,"startedAtMs":1,"endedAtMs":7,"durationMs":6,
            "effectStatus":status,"result":{"status":status,"ok":status=="success"}});
        if status == "denied" {
            call["result"]["denial"] = denial.clone();
        }
        calls.push(call);
    }
    let end = json!({"kind":"agent_turn","id":"mt","turnId":"mt","turnKind":"user","role":"assistant","content":"",
        "rounds":[{"toolCalls":calls}],"meta":{"diagnostic":denial,"externalFailureCode":"acp_permission_interrupted",
          "externalInterruption":{"engine":"acp","stopConfirmed":true,"failure":failure},
          "driverStopProof":{"pid":123,"startIdentity":"started","stopped":true}}});
    k.record_foreground_execution(exec, &end, &[])?;
    k.transition_attempt(
        op("fail"),
        &root,
        claim.version + 1,
        Transition::Failed(&failure),
    )?;
    let at = "2026-12-30T00:00:00Z";
    let owner =
        json!({"bootId":"boot","pid":123,"pidStart":"started","hostId":"host","acquiredAt":at});
    let state = json!({"schemaVersion":1,"identity":{"kind":"conversation","conversationId":l,"streamId":"mt"},
        "engine":"peer-native","owner":owner,"revision":3,"phase":"stopped","pendingTools":[],"handles":[],
        "usage":null,"unknownUsage":false,"attribution":{"id":"mt","workspaceId":"w","role":"project_agent"},
        "usageCommitted":true,"stop":{"owner":owner,"observedAt":at,"runnerIdle":true,"admissionClosed":true,"handlesEnded":true},"updatedAt":at});
    k.db.execute(
        "INSERT INTO foreground_execution_state VALUES(?,0,1,?,'mt',3,'closed',?)",
        params![l, root, state.to_string()],
    )?;
    assert!(k.foreground_stopped(&l, "mt")?);
    Ok((dir, k, l, root))
}

fn inspect(k: &MatterKernelV10, l: &str, id: &str) -> Result<Option<RecordedRetryKind>> {
    Ok(k.inspect_desktop_retry("w", "bot", l, id, 4, |_, m, q| {
        assert!(q.is_none());
        assert_eq!(m["text"], "original");
        assert_eq!(m["attachments"], json!([{"id":"one"},{"id":"two"}]));
    })?
    .map(|(_, kind)| kind))
}

#[test]
fn explicit_consent_is_bound_to_the_original_and_survives_restart() -> Result<()> {
    for (cap, kind) in [
        ("acp.read", Direct),
        ("external", ConfirmEffects),
        ("local.file.edit", ConfirmEffects),
    ] {
        let (dir, mut k, l, root) = stopped(cap)?;
        assert_eq!(inspect(&k, &l, &root)?, Some(kind));
        let key = format!("retry-{root}-4");
        let request = DesktopRetryRequest {
            parent: &root,
            expected: 4,
            kind,
        };
        let wrong = DesktopRetryRequest {
            kind: if kind == Direct {
                ConfirmEffects
            } else {
                Direct
            },
            ..request
        };
        assert!(k.retry_checked(op(&key), &root, 4, |_| true).is_err());
        assert!(
            k.retry_desktop(op(&key), "bot", &l, wrong, |_, _, _| true)
                .is_err()
        );
        assert!(
            k.retry_desktop(op(&key), "bot", &l, request, |_, _, _| false)
                .is_err()
        );
        let child = k.retry_desktop(op(&key), "bot", &l, request, |_, m, _| m["inputId"] == "i")?;
        assert!(inspect(&k, &l, &root).is_err());
        assert_eq!(k.desktop_retry_receipt("w", "bot", &l, wrong)?, None);
        assert_eq!(
            k.desktop_retry_receipt("w", "bot", &l, request)?,
            Some(child.clone())
        );
        assert!(
            k.retry_desktop(op(&key), "bot", &l, wrong, |_, _, _| true)
                .is_err()
        );
        drop(k);
        let mut k = MatterKernelV10::open_isolated(dir.path())?;
        assert_eq!(
            k.retry_desktop(op(&key), "bot", &l, request, |_, _, _| panic!("duplicate"))?,
            child
        );
        assert_eq!(
            count(
                &k.db,
                "SELECT COUNT(*) FROM turn_attempts WHERE parent_attempt_id IS NOT NULL"
            ),
            1
        );
        assert_eq!(
            count(
                &k.db,
                "SELECT COUNT(*) FROM turn_attempts WHERE state='failed' AND retryable=0"
            ),
            1
        );
        let next = k.claim_next_due_input(op("next"), &l, 900_000)?.unwrap();
        assert_eq!(next.attempt_id, child);
        assert_eq!(next.input_id, "i");
        k.transition_attempt(
            op("run-child"),
            &child,
            next.version,
            Transition::Running("new-turn"),
        )?;
        assert!(retry_lineage::check(&k.db, &child, retry_lineage::Point::Claim)?.is_some());
    }
    Ok(())
}

#[test]
fn missing_or_unresolved_evidence_fences_both_click_and_dispatch() -> Result<()> {
    let (_dir, mut k, l, root) = stopped("external")?;
    let key = format!("retry-{root}-4");
    let request = DesktopRetryRequest {
        parent: &root,
        expected: 4,
        kind: ConfirmEffects,
    };
    assert_eq!(inspect(&k, &l, &root)?, Some(ConfirmEffects));
    for sql in [
        "UPDATE foreground_execution_state SET phase='running'",
        "UPDATE foreground_execution_state SET phase='unknown'",
        "UPDATE foreground_execution_state SET revision=4",
        "UPDATE foreground_execution_state SET coordination_json=json_set(coordination_json,'$.attribution.workspaceId','wrong')",
        "INSERT INTO foreground_approvals SELECT attempt_id,'mt','a','approval',3,lower(hex(zeroblob(32))),'parked',1,0 FROM turn_attempts WHERE state='failed'",
        "INSERT INTO foreground_children SELECT logical_conversation_id,input_id,attempt_id,0,'session',1,'worker','plan' FROM turn_attempts WHERE state='failed'",
        "INSERT INTO foreground_user_stops SELECT logical_conversation_id,input_id,attempt_id,'mt','mt','card' FROM turn_attempts WHERE state='failed'",
        "UPDATE foreground_execution_records SET generation=1 WHERE record_id LIKE 'effect:%:start'",
        "UPDATE turn_attempts SET lease_owner='other',lease_until=900 WHERE state='failed'",
        "INSERT INTO effect_proofs SELECT attempt_id,'operation','evidence',0 FROM turn_attempts WHERE state='failed'",
        "DELETE FROM foreground_execution_records WHERE record_id LIKE 'effect:%:end'",
        "DELETE FROM foreground_execution_records WHERE record_id LIKE 'effect:%:start'",
        "UPDATE foreground_execution_records SET digest=lower(hex(zeroblob(32))) WHERE record_id='mt'",
        "UPDATE turn_attempts SET diagnostic_json=json_set(diagnostic_json,'$.stopConfirmed',json('false')) WHERE state='failed'",
        "UPDATE turn_attempts SET failure_cause_code='MODEL_TIMEOUT' WHERE state='failed'",
    ] {
        k.db.execute_batch("SAVEPOINT fault")?;
        assert!(k.db.execute(sql, [])? > 0, "{sql}");
        assert!(!matches!(inspect(&k, &l, &root), Ok(Some(_))), "{sql}");
        k.db.execute_batch("ROLLBACK TO fault; RELEASE fault")?;
    }
    let old: String = k.db.query_row(
        "SELECT record_json FROM foreground_execution_records WHERE record_id='mt'",
        [],
        |r| r.get(0),
    )?;
    let set_end = |k: &mut MatterKernelV10, raw: &str| -> Result<()> {
        k.db.execute(
            "UPDATE foreground_execution_records SET record_json=?,digest=? WHERE record_id='mt'",
            params![raw, hash(raw.as_bytes())],
        )?;
        Ok(())
    };
    for (field, value) in [
        ("/content", json!("late answer")),
        ("/meta/driverStopProof/stopped", json!(false)),
        ("/rounds/0/toolCalls/0/toolCallId", json!("b")),
        ("/rounds/0/toolCalls/0/durationMs", json!(5)),
        ("/rounds/0/toolCalls/2/effectStatus", json!("pending")),
        ("/rounds/0/toolCalls/2/result/status", json!("unknown")),
    ] {
        let mut end: Value = serde_json::from_str(&old)?;
        *end.pointer_mut(field).unwrap() = value;
        set_end(&mut k, &end.to_string())?;
        assert!(inspect(&k, &l, &root).is_err(), "{field}");
        assert!(
            k.retry_desktop(op(&key), "bot", &l, request, |_, _, _| true)
                .is_err(),
            "{field}"
        );
    }
    set_end(&mut k, &old)?;
    let child = k.retry_desktop(op(&key), "bot", &l, request, |_, _, _| true)?;
    k.db.execute("UPDATE foreground_execution_state SET phase='unknown'", [])?;
    assert!(k.claim_next_due_input(op("late"), &l, 900_000).is_err());
    assert_eq!(
        count(
            &k.db,
            "SELECT COUNT(*) FROM turn_attempts WHERE state='queued'"
        ),
        1
    );
    k.db.execute("UPDATE foreground_execution_state SET phase='closed'", [])?;
    assert_eq!(
        k.claim_next_due_input(op("restored"), &l, 900_000)?
            .unwrap()
            .attempt_id,
        child
    );
    Ok(())
}

#[test]
fn a_preflight_failure_keeps_the_prior_risk_without_replaying_the_write() -> Result<()> {
    let (_dir, mut k, l, root) = stopped("acp.read")?;
    // A sealed effect proof escalates an otherwise read-only trace.
    k.db.execute(
        "INSERT INTO effect_proofs VALUES(?,'operation','evidence',1)",
        [&root],
    )?;
    assert_eq!(inspect(&k, &l, &root)?, Some(ConfirmEffects));
    let first = DesktopRetryRequest {
        parent: &root,
        expected: 4,
        kind: ConfirmEffects,
    };
    let child = k.retry_desktop(
        op(&format!("retry-{root}-4")),
        "bot",
        &l,
        first,
        |_, _, _| true,
    )?;
    let failure = FailureFacts::new(FailureStage::ModelLoad, CauseCode::ModelLoadFailed)
        .bind(
            FailureSubjectV1::Attempt {
                attempt_id: child.clone(),
            },
            None,
            true,
            false,
        )
        .unwrap();
    k.transition_attempt(
        op("preflight-failure"),
        &child,
        1,
        Transition::Failed(&failure),
    )?;
    let next = DesktopRetryRequest {
        parent: &child,
        expected: 2,
        kind: ConfirmEffects,
    };
    let key = format!("retry-{child}-2");
    assert_eq!(
        k.inspect_desktop_retry("w", "bot", &l, &child, 2, |_, _, _| ())?,
        Some(((), ConfirmEffects))
    );
    assert!(k.retry_checked(op(&key), &child, 2, |_| true).is_err());
    assert!(
        k.retry_desktop(
            op(&key),
            "bot",
            &l,
            DesktopRetryRequest {
                kind: Direct,
                ..next
            },
            |_, _, _| true
        )
        .is_err()
    );
    let successor = k.retry_desktop(op(&key), "bot", &l, next, |_, _, _| true)?;
    assert_eq!(
        k.claim_next_due_input(op("second-claim"), &l, 900_000)?
            .unwrap()
            .attempt_id,
        successor
    );
    assert_eq!(count(&k.db, "SELECT COUNT(*) FROM effect_proofs"), 1);
    Ok(())
}
