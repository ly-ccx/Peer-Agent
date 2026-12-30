use super::*;
use peer_contract::worker_delivery::{
    WorkerDeliveryOutcomeKind, WorkerDeliveryTargetKind, WorkerSendRequest,
};
use peer_store::matter::{v10 as db, v11::DeliverySenderKind as Sender};
use std::path::Path;

#[tokio::test]
async fn daily_user_redispatch_reuses_worktree_and_consumes_only_new_text() {
    exercise_checkout(false, Some(Sender::User)).await;
}

mod legacy;
#[tokio::test]
async fn daily_bot_redispatch_reconciles_unstarted_claim_without_resending_it() {
    exercise_checkout(false, Some(Sender::ParentBot)).await;
}

pub(super) fn fixture(script: String) -> String {
    script
        .replace(
            r#"if worker and "write the fixture" in mode:"#,
            r#"second = "round-two-only" in mode
        if worker and (second or "write the fixture" in mode):
            with pathlib.Path(__file__).with_suffix(".runs").open("a") as record:
                record.write(("second" if second else "first")+"\n")"#,
        )
        .replace(
            r#"pathlib.Path("fixture-effect.txt").write_text("applied")"#,
            r#"pathlib.Path("fixture-effect.txt").write_text("second" if second else "applied")"#,
        )
        .replace(
            r#"read_text()=="applied""#,
            r#"read_text()==("second" if second else "applied")"#,
        )
}

pub(super) async fn exercise(
    home: &Path,
    workspace: &Path,
    host: &crate::NativeProjectHost,
    scope: &str,
    parent: &str,
    service: &MatterService,
    sender: Sender,
) {
    let turn = crate::matter::LiveDispatch {
        scope,
        workspace,
        conversation_id: parent,
        anchors: &["input-1".into()],
        holds_lease: true,
    };
    let receipt=service.dispatch_supervised(host.supervisor(),&turn,&json!({
        "title":"Worker continuation","goal":"write the fixture","instruction":"write the fixture",
        "doneMeans":["Fixture file exists"],"specBody":"Offline follow-up test",
        "workspaceMode":"worktree","isolation":"worktree","baseRef":"refs/heads/main",
        "subgoalId":"continuation","operationId":"continuation","runtimeSpec":{"instanceId":"offline-acp"}
    })).unwrap();
    let matter = receipt["matterId"].as_str().unwrap();
    let session = receipt["sessionId"].as_str().unwrap();
    let supervisor = host.supervisor();
    effort::run(host, scope, session, None).await;
    host.settle_worker_matter(scope);
    host.ensure_lease(scope).unwrap();
    let plan = supervisor.find_plan_by_session(scope, session).unwrap();
    let logical = plan["delegationOrigin"]["parentConversationId"]
        .as_str()
        .unwrap();
    let tree = PathBuf::from(plan["deliveryBinding"]["worktreePath"].as_str().unwrap());
    let old_head = git(&tree, &["rev-parse", "HEAD"]);
    let diff = |physical: &str| {
        peer_store::MatterFiles::new(home)
            .read_artifact_slice(
                matter,
                &format!("runs/{physical}/diff.json"),
                0,
                peer_store::MAX_MATTER_ARTIFACT_BYTES,
            )
            .expect("each physical run has its own diff")
            .bytes
    };
    let old_diff = diff(session);
    let c = rusqlite::Connection::open(home.join(peer_store::matter::MATTER_DATABASE)).unwrap();
    let req = WorkerSendRequest {
        target_kind: WorkerDeliveryTargetKind::MatterRun,
        target_id: session.into(),
        matter_id: Some(matter.into()),
        workspace_id: scope.into(),
        operation_id: "new-input".into(),
        text: "round-two-only".into(),
        expected_epoch: Some(0),
        ..Default::default()
    };
    let principal = if sender == Sender::User {
        "owner".to_owned()
    } else {
        format!("bot:{scope}:{logical}")
    };
    let send = |q: &WorkerSendRequest| {
        supervisor.deliver_worker_message(q, sender, &principal, sender == Sender::ParentBot)
    };
    assert!(send(&req).is_err(), "still awaiting report");
    let counts = || {
        c.query_row("SELECT (SELECT count(*) FROM matter_runs WHERE session_id=?1),
       (SELECT count(*) FROM worker_deliveries WHERE target_id=?1),(SELECT count(*) FROM dispatch_preparations WHERE session_id=?1)",
        [session],|r|Ok((r.get::<_,u64>(0)?,r.get::<_,u64>(1)?,r.get::<_,u64>(2)?))).unwrap()
    };
    assert_eq!(counts(), (1, 0, 1));
    let recovering = sender == Sender::ParentBot;
    finalize(home, scope, matter, session, &c, recovering);
    let old = u64::from(recovering);
    if recovering {
        std::fs::write(tree.join("previous-uncommitted.txt"), "keep this edit").unwrap();
        legacy::install(&c, scope, matter, session, logical);
        let snap = peer_store::matter::v11::read_projected_slot_snapshot(
            &c,
            scope,
            peer_store::matter::v11::DeliveryTargetKind::MatterRun,
            session,
        )
        .unwrap();
        let head = snap.head.unwrap();
        assert_eq!(head.current_epoch, 0);
        assert_eq!(head.engine_kind.as_str(), "acp");
        assert_eq!(snap.items.len(), 1);
        assert_eq!(
            snap.slot.pause_reason.as_deref(),
            Some("worker_delivery_unconfirmed")
        );
        let detail = service.get(scope, matter, &DetailPage::default()).unwrap();
        assert_eq!(detail["runs"][0]["state"], "settled");
        legacy::assert_retained(&c, session, "claimed");
        // An expired timer never overrides a live writer, a changed digest,
        // a partial receipt or a pending effect.
        for change in [
            "UPDATE turn_attempts SET lease_owner='live' WHERE attempt_id='wake-attempt'",
            "UPDATE timeline_outbox SET payload_digest='broken' WHERE deterministic_message_id='wake-mail'",
            "UPDATE worker_deliveries SET acked_turn_id='already-received' WHERE seq=1",
            "UPDATE worker_deliveries SET body_sha256=lower(hex(randomblob(32))) WHERE seq=1",
            "UPDATE worker_deliveries SET claim_lease_until=9223372036854775807 WHERE seq=1",
            "UPDATE control_operations SET receipt_json=json_set(receipt_json,'$.queueSeq',4) WHERE operation_id='old-admission'",
        ] {
            let reverse=match change {
                s if s.contains("lease_owner")=>"UPDATE turn_attempts SET lease_owner=NULL WHERE attempt_id='wake-attempt'".to_string(),
                s if s.contains("payload_digest")=>{
                    let raw:String=c.query_row("SELECT payload_json FROM timeline_outbox WHERE deterministic_message_id='wake-mail'",[],|r|r.get(0)).unwrap();
                    format!("UPDATE timeline_outbox SET payload_digest='{}' WHERE deterministic_message_id='wake-mail'",peer_store::matter::v11::body_sha256_hex(&raw))
                }
                s if s.contains("acked_turn_id")=>"UPDATE worker_deliveries SET acked_turn_id=NULL WHERE seq=1".into(),
                s if s.contains("body_sha256")=>format!("UPDATE worker_deliveries SET body_sha256='{}' WHERE seq=1",peer_store::matter::v11::body_sha256_hex("old stalled request")),
                s if s.contains("claim_lease_until")=>"UPDATE worker_deliveries SET claim_lease_until=2 WHERE seq=1".into(),
                _=>"UPDATE control_operations SET receipt_json=json_set(receipt_json,'$.queueSeq',1) WHERE operation_id='old-admission'".into(),
            };
            assert_eq!(c.execute(change, []).unwrap(), 1);
            assert!(send(&req).is_err(), "unexpected admission for {change}");
            assert_eq!(counts(), (1, 1, 1));
            assert_eq!(c.execute(&reverse, []).unwrap(), 1);
        }
    }
    let prior = || {
        c.query_row("SELECT c.version,c.resume_json,c.progress_json,r.evidence_digest FROM worker_checkpoints c JOIN matter_results r USING(run_id) WHERE c.run_id=?",
        [session],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?))).unwrap()
    };
    let frozen = prior();
    c.execute_batch(
        "CREATE TRIGGER test_abort_reservation BEFORE INSERT ON worker_deliveries
       WHEN NEW.delivery_id='new-input' BEGIN SELECT RAISE(ABORT,'late failure'); END;",
    )
    .unwrap();
    assert!(send(&req).is_err());
    assert_eq!(counts(), (1, old, 1));
    if recovering {
        legacy::assert_retained(&c, session, "claimed");
    }
    c.execute_batch("DROP TRIGGER test_abort_reservation")
        .unwrap();
    let mut req = req;
    if recovering {
        // Exercise the actual host tool with an 8,000-character multilingual body.
        req.text.push_str(&"核".repeat(8_000 - req.text.chars().count()));
    }
    let original = desktop(&req, logical, &c);
    let delivery_id = if sender == Sender::User {
        let submit = || supervisor.submit_matter_continuation(&original, || Some(()));
        assert!(
            supervisor
                .submit_matter_continuation(&original, || None::<()>)
                .is_err()
        );
        assert_eq!(counts(), (1, 0, 1));
        assert!(submit().unwrap());
        assert!(
            !submit().unwrap(),
            "replaying a lost receipt must not promote the worker again"
        );
        let mut conflicting = original.clone();
        conflicting.text.push('!');
        conflicting.origin.content_sha256 =
            peer_protocol::delivery_receipt::followup_digest(&conflicting.text, &[]);
        assert!(
            supervisor
                .submit_matter_continuation(&conflicting, || Some(()))
                .is_err()
        );
        req.operation_id.clone()
    } else {
        let sent = legacy::send_via_host(host, home, workspace, logical, &req);
        assert!(
            sent.ok && !sent.deduped && sent.native_session_id.is_none() && sent.turn_id.is_none()
        );
        assert_eq!(sent.outcome, WorkerDeliveryOutcomeKind::QueuedForNextTurn);
        assert_eq!(sent.reason.as_deref(), Some("worker_followup_reserved"));
        assert_eq!((sent.target_epoch, sent.queued_count), (1, 0));
        sent.delivery_id
    };
    assert!(send(&req).is_err());
    let mut stale = req.clone();
    stale.operation_id = "stale-second-click".into();
    assert!(send(&stale).is_err());
    assert_eq!(counts(), (2, 1 + old, 2));
    let next = supervisor
        .read_plan(plan["planId"].as_str().unwrap())
        .unwrap();
    assert_ne!(next["checkpointRun"], session);
    assert_eq!(next["delegationOrigin"]["followUpEpoch"], 1);
    assert_eq!(next["delegationOrigin"]["sessionId"], session);
    assert_eq!(next["deliveryBinding"], plan["deliveryBinding"]);
    assert_ne!(
        next["delegationOrigin"]["executionGeneration"],
        plan["delegationOrigin"]["executionGeneration"]
    );
    let state = || {
        c.query_row(
            "SELECT r.state,d.delivery_status,h.engine_kind,s.slot_phase FROM worker_deliveries d
        JOIN worker_delivery_heads h USING(scope,target_kind,target_id,run_id)
        JOIN worker_scheduler_slots s USING(scope,target_kind,target_id)
        JOIN matter_runs r ON d.run_id=r.run_id AND r.epoch=h.current_epoch
        WHERE d.delivery_id=?",
            [&delivery_id],
            |r| Ok([r.get::<_, String>(0)?, r.get(1)?, r.get(2)?, r.get(3)?]),
        )
        .unwrap()
    };
    assert_eq!(state(), ["reserved", "claimed", "acp", "preparing"]);
    // A busy scheduler can keep the physical reservation beyond a transient claim TTL.
    let expiry = c
        .query_row(
            "SELECT claim_lease_until FROM worker_deliveries WHERE delivery_id=?",
            [&delivery_id],
            |r| r.get::<_, i64>(0),
        )
        .unwrap();
    peer_store::matter::v11::reclaim_expired_claimed_deliveries(&c, expiry + 1).unwrap();
    assert_eq!(state(), ["reserved", "claimed", "acp", "preparing"]);

    effort::run(host, scope, session, None).await;
    host.settle_worker_matter(scope);
    assert_eq!(state(), ["settled", "delivered", "acp", "idle"]);
    assert_eq!(prior(), frozen);
    if recovering {
        legacy::assert_retained(&c, session, "failed");
    }
    assert_eq!(counts(), (2, 1 + old, 2));
    assert_eq!(
        std::fs::read_to_string(home.parent().unwrap().join("agy.runs")).unwrap(),
        "first\nsecond\n"
    );
    assert_eq!(
        std::fs::read_to_string(tree.join("fixture-effect.txt")).unwrap(),
        "second"
    );
    assert_eq!(git(&tree, &["rev-parse", "HEAD^"]), old_head);
    assert!(
        diff(session) == old_diff,
        "a follow-up must not overwrite the previous evidence"
    );
    assert!(
        diff(next["checkpointRun"].as_str().unwrap()) != old_diff,
        "second change has its own evidence"
    );
    if sender == Sender::User {
        let receipt = supervisor
            .read_matter_continuation(&original.origin.key)
            .unwrap()
            .unwrap();
        assert_eq!(receipt.original, original.origin);
        assert_eq!(receipt.reserved_run_id, next["checkpointRun"]);
        assert!(
            !supervisor
                .submit_matter_continuation(&original, || Some(()))
                .unwrap()
        );
    }
    let details = service.get(scope, matter, &DetailPage::default()).unwrap();
    let latest = details["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["followUpEpoch"] == 1)
        .unwrap();
    assert_eq!(latest["state"], "settled");
    assert_eq!(latest["sessionId"], session);
    assert_eq!(latest["runId"], next["checkpointRun"]);
    finalize(home, scope, matter, session, &c, false);
    assert_eq!(
        c.query_row(
            "SELECT finalization_status FROM matter_results WHERE session_id=? AND epoch=1",
            [session],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "no_reply"
    );
    if recovering {
        legacy::assert_retained(&c, session, "failed");
    }
    let messages = crate::read_full_conversation_messages(host.conversations(), session).unwrap();
    assert_eq!(
        messages
            .iter()
            .filter(|m| m["content"] == req.text && m["role"] == "user")
            .count(),
        1
    );
    if recovering {
        assert_eq!(
            std::fs::read_to_string(tree.join("previous-uncommitted.txt")).unwrap(),
            "keep this edit"
        );
        let send = |params: &serde_json::Value| {
            host.owner_workbench(scope, 1, "project.worker.send", params)
        };
        let mut params =
            json!({"operationId":"late-view","runId":session,"text":"third-via-workbench"});
        assert!(
            send(&params).is_err(),
            "the old physical id cannot wake its successor"
        );
        params["runId"] = latest["runId"].clone();
        params["operationId"] = json!("current-view");
        let response = send(&params).unwrap();
        assert_eq!(response["reason"], "worker_followup_reserved");
        assert_eq!(response["targetId"], session);
        assert_eq!(response["targetEpoch"], 2);
        assert_eq!(response["deduped"], false);
        assert_eq!(send(&params).unwrap()["replayed"], true);
        assert_eq!(counts(), (3, 3, 3));
        let physical = c
            .query_row(
                "SELECT run_id FROM matter_runs WHERE session_id=? AND epoch=2",
                [session],
                |r| r.get::<_, String>(0),
            )
            .unwrap();
        cancel_reserved(home, scope, matter, session, &c, &physical);
    }
    if sender == Sender::User {
        let mut third = original.clone();
        third.origin.key.epoch = "1".into();
        third.origin.key.operation_id = "third".into();
        third.text = "round-three".into();
        third.origin.content_sha256 =
            peer_protocol::delivery_receipt::followup_digest(&third.text, &[]);
        // Using the session id in place of the physical predecessor is stale.
        assert!(
            supervisor
                .submit_matter_continuation(&third, || Some(()))
                .is_err()
        );
        third.origin.key.run_id = latest["runId"].as_str().unwrap().into();
        // The first dispatch has no delivery. Two competing presses can add
        // only one reservation and one delivery to this original thread.
        let mut other = third.clone();
        other.origin.key.operation_id = "third-competing".into();
        let barrier = std::sync::Barrier::new(2);
        let reserve = |input: &peer_contract::delivery_receipt::MatterContinuation| {
            barrier.wait();
            supervisor.submit_matter_continuation(input, || Some(()))
        };
        let (left, right) = std::thread::scope(|scope| {
            let left = scope.spawn(|| reserve(&third));
            let right = reserve(&other);
            (left.join().unwrap(), right)
        });
        assert!(
            matches!((&left, &right), (Ok(true), Err(_)) | (Err(_), Ok(true))),
            "{left:?} {right:?}"
        );
        let third = if left.is_ok() { third } else { other };
        let accepted = supervisor
            .read_matter_continuation(&third.origin.key)
            .unwrap()
            .unwrap();
        assert_eq!(accepted.reserved_epoch, "2");
        assert_eq!(counts(), (3, 2, 3));
        cancel_reserved(home, scope, matter, session, &c, &accepted.reserved_run_id);
        assert_eq!(
            c.query_row(
                "SELECT d.delivery_status,h.state,s.slot_phase FROM worker_deliveries d
            JOIN worker_delivery_heads h USING(scope,target_kind,target_id,run_id)
            JOIN worker_scheduler_slots s USING(scope,target_kind,target_id)
            WHERE d.delivery_id=? AND d.claim_owner IS NULL AND d.acked_turn_id IS NULL",
                [&third.origin.key.operation_id],
                |r| Ok([r.get::<_, String>(0)?, r.get(1)?, r.get(2)?])
            )
            .unwrap(),
            ["cancelled", "settled", "idle"]
        );
        assert!(
            !supervisor
                .submit_matter_continuation(&third, || Some(()))
                .unwrap()
        );
        assert_eq!(counts(), (3, 2, 3));
        assert_eq!(
            std::fs::read_to_string(home.parent().unwrap().join("agy.runs")).unwrap(),
            "first\nsecond\n"
        );
    }
}

fn cancel_reserved(
    home: &Path,
    scope: &str,
    matter: &str,
    session: &str,
    c: &rusqlite::Connection,
    id: &str,
) {
    let mut k = db::MatterKernelV10::open_live(home).unwrap();
    let writer = k.workspace_writer_state(scope).unwrap().unwrap();
    let fence = db::Fence {
        workspace: scope,
        owner: &writer.owner,
        generation: writer.generation,
        now: chrono::Utc::now().timestamp_millis(),
    };
    let version=c.query_row("SELECT version FROM matter_runs WHERE run_id=? AND state='reserved' AND started_at IS NULL",[id],|r|r.get(0)).unwrap();
    let r = db::Run {
        matter,
        run: id,
        version,
        epoch: 2,
    };
    let proof = db::HostTermination {
        session,
        attempt: 1,
        kind: db::TerminationKind::QueueCancelled,
        failure_code: None,
        checkout_failure: None,
        receipt_digest: &"a".repeat(64),
    };
    k.record_termination(
        db::Operation {
            fence,
            key: "cancel-proof",
        },
        r,
        proof,
    )
    .unwrap();
    k.terminate_without_report(
        db::Operation {
            fence,
            key: "cancel-queued",
        },
        r,
        "cancel-proof",
        proof,
    )
    .unwrap();
}

fn finalize(
    home: &Path,
    scope: &str,
    matter: &str,
    session: &str,
    c: &rusqlite::Connection,
    interrupted: bool,
) {
    let (result,version,rv,rid,epoch):(String,i64,i64,String,i64)=c.query_row("SELECT t.result_id,t.version,r.version,r.run_id,r.epoch FROM matter_runs r JOIN matter_results t USING(run_id) WHERE r.session_id=? AND r.state='settled' AND t.finalization_status='pending'",[session],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).unwrap();
    let mut k = db::MatterKernelV10::open_live(home).unwrap();
    let writer = k.workspace_writer_state(scope).unwrap().unwrap();
    let fence = db::Fence {
        workspace: scope,
        owner: &writer.owner,
        generation: writer.generation,
        now: chrono::Utc::now().timestamp_millis(),
    };
    let run = db::Run {
        matter,
        run: &rid,
        version: rv,
        epoch,
    };
    let claim = k
        .claim_finalization(
            db::Operation {
                fence,
                key: &format!("claim-{epoch}"),
            },
            run,
            &result,
            version,
            if interrupted {
                fence.now + 1
            } else {
                fence.now + 10000
            },
        )
        .unwrap();
    if interrupted {
        return;
    }
    let [seq, generation, lease_version]: [i64; 3] = serde_json::from_str(&claim).unwrap();
    k.commit_finalization(
        db::Operation {
            fence,
            key: &format!("close-{epoch}"),
        },
        run,
        &result,
        version + 1,
        db::Lease {
            owner: fence.owner,
            seq,
            generation,
            version: lease_version,
        },
        &db::Conclusion {
            status: "no_reply",
            summary: None,
            error: None,
            action: None,
        },
    )
    .unwrap();
}
fn desktop(
    req: &WorkerSendRequest,
    logical: &str,
    db: &rusqlite::Connection,
) -> peer_contract::delivery_receipt::MatterContinuation {
    use peer_contract::delivery_receipt::*;
    let key = FollowupKey {
        workspace_id: req.workspace_id.clone(),
        logical_conversation_id: logical.into(),
        registration_id: db
            .query_row(
                "SELECT bot_id FROM logical_conversations WHERE logical_conversation_id=?",
                [logical],
                |r| r.get(0),
            )
            .unwrap(),
        operation_id: req.operation_id.clone(),
        epoch: "0".into(),
        run_id: req.target_id.clone(),
        session_id: req.target_id.clone(),
        matter_id: req.matter_id.clone().unwrap(),
    };
    let sender = FollowupSender::Desktop {
        client: "1".into(),
        connection: "2".into(),
        generation: "3".into(),
        attachment: "4".into(),
        access_revision: "1".into(),
        incarnation: "0".into(),
    };
    MatterContinuation {
        origin: ContinuationOrigin {
            key,
            sender,
            input_instance: "1".into(),
            draft_revision: "2".into(),
            content_sha256: peer_protocol::delivery_receipt::followup_digest(&req.text, &[]),
        },
        text: req.text.clone(),
    }
}
