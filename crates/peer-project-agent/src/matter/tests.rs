use super::*;
use crate::SessionSupervisor;
use peer_protocol::memory::{MemoryRef, MemoryRevision, MemoryScopeKey};

fn brief() -> Brief {
    parse(
        json!({"title":"Preserve project settings","goal":"Fix restart persistence",
        "doneMeans":[{"id":"old","text":"Old files remain readable"}]}),
    )
    .unwrap()
}

fn versions(revision: u64, brief: u64) -> MatterVersions {
    MatterVersions {
        revision,
        brief_revision: Some(brief),
    }
}

// Crash windows, quiet settlement and retry are exercised against the leased
// result mailbox in vnext::tests and peer_store::matter::v10::tests.
fn reserve(service: &MatterService, scope: &str, matter: &str, session: &str, epoch: u64) {
    service
        .store
        .write(scope, |tx| {
            tx.link_run(matter,session,epoch,&json!({
        "sessionId":session,"followUpEpoch":epoch,"role":"worker","executionMode":"write",
        "state":"queued","briefRevision":1,"deliveryContract":"research_report"
    }))
        })
        .unwrap()
}
pub(crate) fn finish_fixture(
    service: &MatterService,
    scope: &str,
    matter: &str,
    session: &str,
    epoch: u64,
    outcome: &str,
) -> String {
    use peer_store::matter::v10 as db;
    let now = chrono::Utc::now().timestamp_millis();
    let lease = service
        .store
        .acquire_worker_run_lease(scope, matter, session, epoch, now)
        .unwrap();
    let mut k = db::MatterKernelV10::open_live(&service.home).unwrap();
    let w = k.workspace_writer_state(scope).unwrap().unwrap();
    let fence = db::Fence {
        workspace: scope,
        owner: &w.owner,
        generation: w.generation,
        now,
    };
    let r = db::Run {
        matter,
        run: &lease.run_id,
        version: 2,
        epoch: epoch as i64,
    };
    let key = format!("finish-{session}");
    let op = db::Operation { key: &key, fence };
    if matches!(outcome, "completed" | "rejected" | "finalized") {
        let result = k
            .settle_run(
                op,
                r,
                db::Evidence {
                    report_digest: "report-digest",
                    commit: None,
                    evidence_refs: vec!["evidence".to_owned()],
                    outcome: "completed",
                    lease_token: lease.fencing_token,
                },
            )
            .unwrap();
        let verify = format!("verify-{session}");
        k.record_verification(
            db::Operation {
                key: &verify,
                fence,
            },
            db::Run { version: 3, ..r },
            &result,
            1,
            if outcome == "rejected" {
                "rejected"
            } else {
                "passed"
            },
            &json!({"revision":"candidate","deterministic_gate":{"state":"passed"}}),
        )
        .unwrap();
        if outcome == "finalized" {
            let r = db::Run { version: 3, ..r };
            let claim = k
                .claim_finalization(
                    db::Operation {
                        key: &format!("claim-{session}"),
                        fence,
                    },
                    r,
                    &result,
                    2,
                    now + 10000,
                )
                .unwrap();
            let [seq, generation, version]: [i64; 3] = serde_json::from_str(&claim).unwrap();
            k.commit_finalization(
                db::Operation {
                    key: &format!("close-{session}"),
                    fence,
                },
                r,
                &result,
                3,
                db::Lease {
                    owner: fence.owner,
                    seq,
                    generation,
                    version,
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
        result
    } else {
        let lease_token = lease.fencing_token;
        let kind = match outcome {
            "failed" => db::TerminationKind::WorkerFailed { lease_token },
            "cancelled" => db::TerminationKind::WorkerCancelled { lease_token },
            _ => panic!(),
        };
        let digest = crate::sha256_json(&json!([session, epoch, outcome]));
        let proof = db::HostTermination {
            session,
            attempt: 1,
            kind,
            failure_code: None,
            checkout_failure: None,
            receipt_digest: &digest,
        };
        let receipt = format!("receipt-{session}");
        k.record_termination(
            db::Operation {
                key: &receipt,
                fence,
            },
            r,
            proof,
        )
        .unwrap();
        k.terminate_without_report(op, r, &receipt, proof).unwrap()
    }
}

#[test]
fn matter_waits_answers_replays_and_requires_exact_waiver_authority() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::fixture(home.path(), "matter-test");
    let supervisor = SessionSupervisor::new(home.path(), None);
    let scope = "matter-test";
    let created = service.create_user(scope, "create", brief()).unwrap();
    let id = created.receipt["matterId"].as_str().unwrap();
    assert!(matches!(
        service.update_user(
            &supervisor,
            scope,
            "missing-wake",
            id,
            versions(1, 1),
            parse(json!({"status":"waiting"})).unwrap()
        ),
        Err(MatterError::Rejected("WAKE_SOURCE_REQUIRED"))
    ));
    let mut weaker = json!(brief());
    weaker["doneMeans"][0]["status"] = "waived".into();
    weaker["doneMeans"][0]["waiverReceiptRef"] = "fake".into();
    assert!(matches!(
        service.update_user(
            &supervisor,
            scope,
            "weaken",
            id,
            versions(1, 1),
            parse(json!({"brief":weaker})).unwrap()
        ),
        Err(MatterError::Rejected("USER_RECEIPT_REQUIRED"))
    ));
    let ask = service.update_user(&supervisor,scope,"ask",id,versions(1,1),
        parse(json!({"decision":{"context":"There are two migration paths",
            "question":"Do you approve omitting old compatibility?", "options":[{"id":"deny","label":"Preserve compatibility"},
                {"id":"approve","label":"Omit compatibility"}],
            "approveDoneMeans":[{"id":"old","text":"Old files remain readable","status":"waived"}]}})).unwrap()).unwrap();
    assert_eq!(ask.receipt["status"], "waiting");
    let before = service.get(scope, id, &DetailPage::default()).unwrap();
    let request = before["matter"]["needsYouDecision"]["requestId"]
        .as_str()
        .unwrap();
    let answer = || parse(json!({"requestId":request,"optionId":"approve"})).unwrap();
    let answered = service
        .answer_decision(scope, "answer", id, versions(2, 1), answer())
        .unwrap();
    assert_eq!(answered.receipt["status"], "pending");
    assert!(
        service
            .answer_decision(scope, "answer", id, versions(2, 1), answer())
            .unwrap()
            .replay
    );
    let db =
        rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE)).unwrap();
    assert_eq!(db.query_row("SELECT count(*) FROM timeline_outbox t JOIN matters m ON m.logical_conversation_id=t.target_logical_conversation_id WHERE m.matter_id=? AND t.entity_kind='activity' AND t.purpose='notice' AND t.payload_json->>'$.notice.requestId'=?2",[id,request],|r|r.get::<_,usize>(0)).unwrap(),1);
    assert_eq!(
        db.query_row("SELECT count(*) FROM gate_continuation", [], |r| r
            .get::<_, usize>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        service.get(scope, id, &DetailPage::default()).unwrap()["matter"]["needsYou"],
        false
    );
    weaker["doneMeans"][0]["waiverReceiptRef"] = answered.receipt["answerReceiptId"].clone();
    let accepted = service
        .update_user(
            &supervisor,
            scope,
            "waived",
            id,
            versions(3, 1),
            parse(json!({"brief":weaker,"userReceiptRef":answered.receipt["answerReceiptId"]}))
                .unwrap(),
        )
        .unwrap();
    assert_eq!(accepted.receipt["briefRevision"], 2);
    let delivery = || {
        parse(json!({"status":"delivered","delivery":{"summary":"User waived the only criterion"}}))
            .unwrap()
    };
    let delivered = service
        .update_user(
            &supervisor,
            scope,
            "deliver",
            id,
            versions(4, 2),
            delivery(),
        )
        .unwrap();
    assert_eq!(delivered.receipt["status"], "delivered");
    assert!(
        service
            .update_user(
                &supervisor,
                scope,
                "deliver",
                id,
                versions(4, 2),
                delivery()
            )
            .unwrap()
            .replay
    );
    assert!(service.outbox(scope).unwrap().is_empty());
    assert_eq!(db.query_row("SELECT count(*) FROM timeline_outbox WHERE entity_kind='delivery' AND purpose='card' AND entity_id=?",[delivered.receipt["activityId"].as_str().unwrap()],|r|r.get::<_,usize>(0)).unwrap(),1);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM memory_delivery_candidates WHERE matter_id=?",
            [id],
            |r| r.get::<_, usize>(0)
        )
        .unwrap(),
        0
    );
    let reopened = service
        .reopen(scope, "reopen", id, versions(5, 2), "Review a follow-up")
        .unwrap();
    assert_eq!(reopened.receipt["status"], "pending");
    let detail = service.get(scope, id, &DetailPage::default()).unwrap();
    assert_eq!(
        detail["matter"]["deliveryHistory"][0]["summary"],
        "User waived the only criterion"
    );
    let cancelled = service
        .cancel(scope, "cancel", id, versions(6, 2), "User stopped")
        .unwrap();
    assert_eq!(cancelled.receipt["status"], "cancelled");
}

#[test]
fn verified_delivery_submits_only_the_governed_channel_b_candidate() {
    use peer_store::{
        matter::v10 as db,
        memory_governance::{CandidateChannel, CandidateState},
    };
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let host = crate::NativeProjectHost::new(home.path(), "candidate", Some(1)).unwrap();
    let (entry, profile) = host.bind_workspace(workspace.path(), None).unwrap();
    let scope = &entry.workspace_id;
    host.ensure_lease(scope).unwrap();
    let parent = host.logical_main(&profile).unwrap();
    let supervisor = host.supervisor();
    let service = MatterService::new(home.path());
    let opened=service.dispatch_supervised(supervisor,&LiveDispatch{scope,workspace:workspace.path(),conversation_id:&parent,anchors:&["input".to_owned()],holds_lease:true},&json!({"operationId":"dispatch","title":"Check settings","goal":"Verify the assigned work","doneMeans":"Old files remain readable","deliveryContract":"research_report","specBody":"Confirm persistence across restart.","isolation":"none"})).unwrap();
    let id = opened["matterId"].as_str().unwrap();
    let session = opened["runId"].as_str().unwrap();
    let mut plan = supervisor.find_plan_by_session(scope, session).unwrap();
    let doc = || {
        service
            .store
            .require(scope, peer_store::matter::MatterQuery::get(id))
            .unwrap()
    };
    let version = || current_versions(&doc());
    assert!(matches!(
        service.store.require(
            scope,
            peer_store::matter::MatterQuery::require_never_dispatched(id)
        ),
        Err(MatterStoreError::OperationConflict)
    ));
    let legacy = || {
        parse(json!({"status":"delivered","delivery":{"summary":"Compatibility verified","sessionId":session,"followUpEpoch":0}})).unwrap()
    };
    let before = doc();
    assert!(matches!(
        service.update_user(supervisor, scope, "old", id, version(), legacy()),
        Err(MatterError::Rejected("UPGRADE_REQUIRED"))
    ));
    assert_eq!(doc(), before);
    // An imported exact receipt remains replayable even though the old
    // command is no longer executable. A new fingerprint cannot reuse it.
    let old = version();
    let receipt = json!({"matterId":id,"status":"delivered","activityId":"old-receipt"});
    service
        .store
        .mutate::<MatterStoreError>(
            scope,
            "imported",
            &json!([
                "user",
                ["update", id, old.revision, old.brief_revision, legacy()]
            ]),
            |_| Ok(receipt.clone()),
        )
        .unwrap();
    let replay = service
        .update_user(supervisor, scope, "imported", id, old, legacy())
        .unwrap();
    assert!(replay.replay);
    assert_eq!(replay.receipt, receipt);
    let mut changed = legacy();
    changed.delivery.as_mut().unwrap().summary = "Changed".into();
    assert!(matches!(
        service.update_user(supervisor, scope, "imported", id, old, changed),
        Err(MatterError::Store(MatterStoreError::OperationConflict))
    ));
    assert_eq!(doc(), before);
    let at = now();
    let lease = service
        .store
        .acquire_worker_run_lease(scope, id, session, 0, chrono::Utc::now().timestamp_millis())
        .unwrap();
    let tool = json!({"id":"evidence","role":"assistant","streamId":"stream","nativeGoalPlanId":plan["planId"],"createdAt":at,
            "permissionGrants":[{"toolCallId":"verification","grantId":"grant","granted":true,"duration":"once","decidedAt":at}],
            "segments":[{"type":"tool-call","tool":"check","toolCallId":"verification","result":{"capabilityId":"local.shell.exec","toolCallId":"verification","status":"success","completedAt":at,"outputPreview":{},"evidence":{"toolCallId":"verification","permissionGrantId":"grant","evidenceId":"matter-evidence","summary":"Compatibility verified","artifactRefs":["artifact:test-report"]}}}]});
    host.conversations()
        .append_message_idempotent(session, &tool, &at, None)
        .unwrap();
    let rows = peer_store::ToolProvenance::new(home.path())
        .list_for_conversation(session, None)
        .unwrap();
    let evidence_ref = rows[0]["evidenceRef"].as_str().unwrap();
    plan["delegationOrigin"]["workerConversationId"] = json!(session);
    plan["evidenceRefs"] = json!([evidence_ref]);
    supervisor.save_plan_json(&plan).unwrap();
    let mut kernel = db::MatterKernelV10::open_live(home.path()).unwrap();
    let writer = kernel.workspace_writer_state(scope).unwrap().unwrap();
    let now_ms = chrono::Utc::now().timestamp_millis();
    let op = |key| db::Operation {
        key,
        fence: db::Fence {
            workspace: scope,
            owner: &writer.owner,
            generation: writer.generation,
            now: now_ms,
        },
    };
    let r = db::Run {
        matter: id,
        run: &lease.run_id,
        epoch: 0,
        version: 2,
    };
    let result = kernel
        .settle_run(
            op("settle"),
            r,
            db::Evidence {
                report_digest: "digest",
                commit: None,
                evidence_refs: vec![evidence_ref.to_owned()],
                outcome: "completed",
                lease_token: lease.fencing_token,
            },
        )
        .unwrap();
    let r = db::Run { version: 3, ..r };
    kernel.record_verification(op("verify"),r,&result,1,"passed",&json!({"revision":"candidate","deterministic_gate":{"state":"passed"},"semantic_verification":{"state":"passed"},"verifierReceipt":{"verifierRunId":"verifier","report":{"evidenceRefs":[evidence_ref]}}})).unwrap();
    let claim = kernel
        .claim_finalization(op("claim"), r, &result, 2, now_ms + 10000)
        .unwrap();
    let [seq, generation, version_no]: [i64; 3] = serde_json::from_str(&claim).unwrap();
    kernel
        .commit_finalization(
            op("close"),
            r,
            &result,
            3,
            db::Lease {
                owner: &writer.owner,
                seq,
                generation,
                version: version_no,
            },
            &db::Conclusion {
                status: "no_reply",
                summary: None,
                error: None,
                action: None,
            },
        )
        .unwrap();
    service
        .store
        .write(scope, |tx| {
            tx.accept_worker_result(
                &lease.run_id,
                &json!({"acceptedBy":"policy","acceptedAt":at,"resultRevision":result}),
            )
        })
        .unwrap();
    let bot_op = |key| Operation {
        scope,
        id: key,
        actor: Actor::MainBot(id),
        memory_refs: &[],
    };
    let criterion = plan["successCriteria"][0]["id"].clone();
    service.update(supervisor,bot_op("review"),id,version(),parse(json!({"review":{"candidate":{"sessionId":session,"followUpEpoch":0,"resultRevision":result},"criteria":[{"criterionId":criterion,"status":"met","summary":"Verified","evidenceRefs":[evidence_ref]}]}})).unwrap()).unwrap();
    let review = doc()["review"]["reviewId"].clone();
    let delivery = |s: &str, e: u64| {
        parse(json!({"status":"delivered","delivery":{"summary":"Compatibility verified","reviewId":review,"sessionId":s,"followUpEpoch":e}})).unwrap()
    };
    let v = version();
    let before = doc();
    for (s, e) in [("spoof", 0), (session, 1)] {
        assert!(
            service
                .update(supervisor, bot_op("spoof"), id, v, delivery(s, e))
                .is_err()
        );
        assert_eq!(before, doc());
    }
    let apply = || service.update(supervisor, bot_op("deliver"), id, v, delivery(session, 0));
    let delivered = apply().unwrap();
    assert_eq!(delivered.receipt["status"], "delivered");
    assert!(apply().unwrap().replay);
    let mut k = peer_store::matter::v10::MatterKernelV10::open_live(home.path()).unwrap();
    let bot = crate::BotProfileStore::new(home.path())
        .read(scope)
        .unwrap()
        .registration_id
        .unwrap();
    let state = k.workspace_writer_state(scope).unwrap().unwrap();
    let fence = peer_store::matter::v10::Fence {
        workspace: scope,
        owner: &state.owner,
        generation: state.generation,
        now: chrono::Utc::now().timestamp_millis(),
    };
    let db =
        rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE)).unwrap();
    let counters = || {
        db.query_row("SELECT (SELECT count(*) FROM worker_mailbox),(SELECT count(*) FROM turn_attempts),(SELECT count(*) FROM timeline_outbox)",[],|r| Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?))).unwrap()
    };
    let before_collection = counters();
    let pending = k.pending_memory_deliveries(fence, &bot).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(
        service
            .collect_memory_deliveries(&mut k, fence, &bot)
            .unwrap(),
        1
    );
    assert_eq!(
        service
            .collect_memory_deliveries(&mut k, fence, &bot)
            .unwrap(),
        0
    );
    assert_eq!(before_collection, counters());
    let governance = crate::memory::migration::open_memory_governance(home.path()).unwrap();
    let candidate = governance
        .candidate(
            &MemoryScopeKey::project(scope).unwrap(),
            &format!("matter-{}", pending[0].activity),
        )
        .unwrap()
        .unwrap();
    assert_eq!(candidate.channel, CandidateChannel::Verification);
    assert_eq!(candidate.state, CandidateState::Queued);
    assert_eq!(
        candidate.payload.unwrap(),
        json!({"sourceKind":"matter_delivery","policyEpoch":crate::memory::policy::effective_memory_policy(home.path(),scope).policy_epoch,"matterId":id,
            "activityId":delivered.receipt["activityId"],"trust":"verified",
            "summary":"Compatibility verified","evidenceRefs":[evidence_ref],
            "sessionId":session,"followUpEpoch":0,"briefRevision":1,"targetVersion":result})
    );

    let pending = crate::memory::MemoryCurator::new(home.path())
        .episodes()
        .next_unextracted(scope)
        .unwrap();
    assert!(pending.project_only);
    assert_eq!(pending.evidence_refs, vec![evidence_ref]);
    assert_eq!(pending.evidence_texts.len(), 1);
    assert!(pending.evidence_texts[evidence_ref].contains("Compatibility verified"));

    assert!(
        service
            .update(supervisor, bot_op("deliver"), id, v, delivery(session, 1))
            .is_err()
    );
    service
        .reopen(scope, "reopen", id, version(), "Verify again")
        .unwrap();
    assert!(
        service
            .update(
                supervisor,
                bot_op("stale"),
                id,
                version(),
                delivery(session, 0)
            )
            .is_err()
    );
    assert!(apply().unwrap().replay);
}

#[test]
fn legacy_session_is_claimed_explicitly_and_retains_one_owner() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::fixture(home.path(), "legacy-matter");
    let supervisor = SessionSupervisor::new(home.path(), None);
    let scope = "legacy-matter";
    let at = now();
    let original = json!({
        "planId":"historic-plan","conversationId":"historic-worker","title":"Historic work",
        "goal":"Preserve the original receipt","status":"completed","updatedAt":at,"createdAt":at,
        "delegationOrigin":{"workspaceId":scope,"sessionId":"historic-run","phase":"completed",
            "followUpEpoch":2,"anchorMessageId":"historic-message"},
        "resultAcceptance":{"acceptedBy":"user","acceptedAt":at},
    });
    supervisor.save_plan_json(&original).unwrap();
    let preserved = supervisor.read_plan("historic-plan").unwrap();
    assert_eq!(
        service.list(scope, &ListPage::default()).unwrap()["activeCount"],
        0
    );
    let claim = || ClaimSession {
        session_id: "historic-run".into(),
        matter_id: None,
        brief: Some(brief()),
        revision: None,
    };
    let claimed = service
        .claim_legacy_session(&supervisor, scope, "claim", claim())
        .unwrap();
    assert_eq!(claimed.receipt["number"], 1);
    assert!(
        service
            .claim_legacy_session(&supervisor, scope, "claim", claim())
            .unwrap()
            .replay
    );
    assert!(matches!(
        service.claim_legacy_session(&supervisor, scope, "duplicate", claim()),
        Err(MatterError::Store(MatterStoreError::SessionOwned))
    ));
    let id = claimed.receipt["matterId"].as_str().unwrap();
    let read = service.get(scope, id, &DetailPage::default()).unwrap();
    assert_eq!(read["runs"][0]["followUpEpoch"], 2);
    assert_eq!(read["runs"][0]["git"]["repo"], Value::Null);
    assert_eq!(
        read["activities"][1]["payload"]["originalSource"],
        "historic-message"
    );
    assert_eq!(read["runs"][0]["historical"], true);
    assert_eq!(read["runs"][0]["readOnly"], true);
    assert!(read["runs"][0]["endedAt"].is_null());
    assert_eq!(
        service
            .claim_legacy_session(
                &supervisor,
                scope,
                "same-owner",
                ClaimSession {
                    session_id: "historic-run".into(),
                    matter_id: Some(id.to_owned()),
                    brief: None,
                    revision: Some(1)
                }
            )
            .unwrap()
            .receipt["alreadyClaimed"],
        true
    );
    assert_eq!(
        supervisor
            .message_session(scope, "historic-run", "resume", "followup", true)
            .unwrap_err()
            .code,
        "HISTORICAL_SESSION_READ_ONLY"
    );
    assert!(matches!(
        service.store.require(
            scope,
            peer_store::matter::MatterQuery::require_never_dispatched(id)
        ),
        Err(MatterStoreError::OperationConflict)
    ));
    let old_request=parse(json!({"status":"delivered","delivery":{"sessionId":"historic-run","followUpEpoch":2,"summary":"Attempt historical delivery"}})).unwrap();
    assert!(matches!(
        service.update_user(
            &supervisor,
            scope,
            "reject-historical",
            id,
            versions(1, 1),
            old_request
        ),
        Err(MatterError::Rejected("UPGRADE_REQUIRED"))
    ));
    assert_eq!(
        service.get(scope, id, &DetailPage::default()).unwrap()["matter"],
        read["matter"]
    );
    let db =
        rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE)).unwrap();
    for table in [
        "memory_delivery_candidates",
        "matter_runs",
        "matter_results",
        "worker_mailbox",
        "dispatch_preparations",
        "matter_run_leases",
        "worker_checkpoints",
    ] {
        assert_eq!(
            db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0,
            "{table}"
        );
    }
    assert!(
        db.execute("UPDATE historical_session_claims SET epoch=3", [])
            .is_err()
    );
    let mut unfinished = original.clone();
    unfinished["planId"] = json!("unfinished");
    unfinished["conversationId"] = json!("unfinished-worker");
    unfinished["delegationOrigin"]["sessionId"] = json!("unfinished-run");
    unfinished["delegationOrigin"]["phase"] = json!("running");
    supervisor.save_plan_json(&unfinished).unwrap();
    assert!(
        service
            .claim_legacy_session(
                &supervisor,
                scope,
                "unfinished",
                ClaimSession {
                    session_id: "unfinished-run".into(),
                    ..claim()
                }
            )
            .is_err()
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM historical_session_claims", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap(),
        1
    );
    assert_eq!(supervisor.read_plan("historic-plan").unwrap(), preserved);
}

#[test]
fn matter_read_export_and_recovery_fence_revoked_and_erased_memory() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::fixture(home.path(), "matter-memory");
    let db = crate::memory::migration::open_memory_governance(home.path()).unwrap();
    let scope = "matter-memory";
    let reference = MemoryRef {
        scope_key: MemoryScopeKey::project(scope).unwrap(),
        id: "topic-remembered".into(),
        revision: MemoryRevision::from_bytes(b"private"),
    };
    let source = "input-source";
    let op = Operation {
        scope,
        id: "create",
        actor: Actor::MainBot(source),
        memory_refs: std::slice::from_ref(&reference),
    };
    let mut brief = brief();
    brief.title = "Matter marker qx90z".into();
    let created = service.create_with_operation(&op, brief.clone()).unwrap();
    let id = created.receipt["matterId"].as_str().unwrap();
    let before = service.export_matter_markdown(scope, id).unwrap();
    assert!(before.contains(&brief.title));
    assert!(!home.path().join("export.md").exists());
    assert!(!before.contains(source));
    db.revoke(
        &reference,
        peer_protocol::memory::MemoryErrorCode::Revoked,
        "revoke",
        &|| false,
    )
    .unwrap();
    assert!(matches!(
        service.list(scope, &ListPage::default()),
        Err(MatterError::Rejected("MEMORY_REFERENCE_UNAVAILABLE"))
    ));
    assert!(service.get(scope, id, &DetailPage::default()).is_err());
    assert!(service.export_matter_markdown(scope, id).is_err());
    db.mark_purged(&reference.scope_key, &reference.id, &|| false)
        .unwrap();
    let receipt = service
        .erase_memory(&reference.scope_key, &reference.id)
        .unwrap();
    assert_eq!(receipt.domain, "matter");
    assert!(receipt.covered);
    service.resume_memory_erasure().unwrap();
    assert!(
        !service
            .export_matter_markdown(scope, id)
            .unwrap()
            .contains(&brief.title)
    );
    assert!(
        !service
            .list(scope, &ListPage::default())
            .unwrap()
            .to_string()
            .contains(&brief.title)
    );
    assert!(service.thread_history(scope, id, None, 10).is_err());
    let replay = Operation {
        id: "resurrect",
        ..op
    };
    assert!(service.create_with_operation(&replay, brief).is_err());
}

#[test]
fn matter_model_tools_cannot_switch_a_frozen_target_by_reading() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::fixture(home.path(), "matter-tools");
    let supervisor = SessionSupervisor::new(home.path(), None);
    let scope = "matter-tools";
    let a = service.create_user(scope, "a", brief()).unwrap();
    let b = service.create_user(scope, "b", brief()).unwrap();
    let a_id = a.receipt["matterId"].as_str().unwrap();
    let b_id = b.receipt["matterId"].as_str().unwrap();
    let mut model_state = crate::provider::TurnExecutionState {
        workspace_id: scope.into(),
        matter: tools::TurnMatterAuthorization {
            source: Some("input-1".into()),
            target: Some((a_id.into(), 1)),
            ..Default::default()
        },
        ..Default::default()
    };
    let read = service
        .execute_tool(
            &supervisor,
            &mut model_state,
            "local.matter.read_matter",
            "read",
            &json!({"matterId":b_id}),
        )
        .unwrap();
    assert_eq!(read["matter"]["title"], "Preserve project settings");
    assert!(matches!(
        service.execute_tool(
            &supervisor,
            &mut model_state,
            "local.matter.comment_matter",
            "comment",
            &json!({"matterId":b_id,"revision":1,"body":"should not be written"})
        ),
        Err(MatterError::Rejected("MATTER_TARGET_FROZEN"))
    ));
    assert_eq!(
        service.get(scope, b_id, &DetailPage::default()).unwrap()["matter"]["revision"],
        1
    );
}

#[test]
fn matter_cancellation_waits_for_run_settlement() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::fixture(home.path(), "cancellation");
    let scope = "cancellation";
    let created = service.create_user(scope, "create", brief()).unwrap();
    let id = created.receipt["matterId"].as_str().unwrap();
    reserve(&service, scope, id, "run-id", 0);
    let cancelled = service
        .cancel(scope, "stop", id, versions(1, 1), "Stop requested")
        .unwrap();
    assert_eq!(cancelled.receipt["status"], "cancelled");
    assert_eq!(
        service.get(scope, id, &DetailPage::default()).unwrap()["matter"]["cancelSettling"],
        true
    );
    assert!(service.finish_cancellation(scope, id).unwrap().is_none());
    let pending_stop = service.outbox(scope).unwrap().pop().unwrap();
    assert_eq!(pending_stop.kind, "stop_run");
    finish_fixture(&service, scope, id, "run-id", 0, "cancelled");
    assert!(service.finish_cancellation(scope, id).unwrap().is_none());
    service.settle(scope, &pending_stop).unwrap();
    let final_state = service.finish_cancellation(scope, id).unwrap().unwrap();
    assert_eq!(final_state["status"], "cancelled");
    assert_eq!(
        service.get(scope, id, &DetailPage::default()).unwrap()["runs"][0]["sessionId"],
        "run-id"
    );
}

#[test]
fn project_worker_runtime_projection_excludes_all_matter_writes() {
    use peer_runtime::providers::{ProviderRegistry, RuntimeMode};
    use std::sync::{Arc, Mutex};
    let home = tempfile::tempdir().unwrap();
    let supervisor = Arc::new(SessionSupervisor::new(home.path(), None));
    let mut provider = ProviderRegistry::for_project_agent();
    provider.register(Box::new(crate::provider::ProjectCapabilityProvider::new(
        home.path(),
        supervisor,
        Arc::new(Mutex::new(crate::provider::TurnExecutionState::default())),
    )));
    let worker = provider.project_for_mode(RuntimeMode::Chat, None).unwrap();
    let bot = provider
        .project_for_mode(RuntimeMode::ProjectAgent, None)
        .unwrap();
    for name in [
        "create_matter",
        "update_matter",
        "comment_matter",
        "dispatch_matter_run",
        "cancel_empty_draft_matter",
    ] {
        assert!(worker.capability(name).is_none());
        assert!(
            provider
                .prepare(&worker, name, json!({}), home.path(), home.path())
                .is_err()
        );
        assert!(bot.capability(name).is_some());
    }
}

fn bot_turn(scope: &str) -> crate::provider::TurnExecutionState {
    crate::provider::TurnExecutionState {
        workspace_id: scope.into(),
        conversation_id: "conversation-1".into(),
        turn_id: "turn-1".into(),
        matter: tools::TurnMatterAuthorization {
            source: Some("input-1".into()),
            can_create: true,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn create_brief_args(title: &str, goal: &str) -> Value {
    json!({"brief":{"title":title,"goal":goal,"doneMeans":[{"id":"old","text":"Old files remain readable"}]}})
}

#[test]
fn main_bot_reuses_an_active_matter_with_the_same_title_and_goal() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::fixture(home.path(), "matter-dedup");
    let supervisor = SessionSupervisor::new(home.path(), None);
    let scope = "matter-dedup";
    let mut state = bot_turn(scope);
    let first = service
        .execute_tool(
            &supervisor,
            &mut state,
            "local.matter.create_matter",
            "create-1",
            &create_brief_args("Preserve project settings", "Fix restart persistence"),
        )
        .unwrap();
    let second = service
        .execute_tool(
            &supervisor,
            &mut state,
            "local.matter.create_matter",
            "create-2",
            &create_brief_args(
                "  Preserve   Project Settings ",
                "fix   restart persistence",
            ),
        )
        .unwrap();
    assert_eq!(second["deduplicated"], true);
    assert_eq!(second["matterId"], first["matterId"]);
    assert_eq!(
        service.list(scope, &ListPage::default()).unwrap()["active"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(matches!(
        service.execute_tool(
            &supervisor,
            &mut state,
            "local.matter.create_matter",
            "create-3",
            &create_brief_args("A different dossier", "Another goal"),
        ),
        Err(MatterError::Rejected("MATTER_TARGET_FROZEN"))
    ));
    let listed = service.list(scope, &ListPage::default()).unwrap();
    assert_eq!(listed["active"][0]["runCount"], 0);
    assert!(listed["active"][0]["latestRunHostStatus"].is_null());
    assert_eq!(listed["active"][0]["pendingDecision"], false);
}

#[test]
fn main_bot_can_cancel_only_a_never_started_empty_draft() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::fixture(home.path(), "matter-empty-cancel");
    let supervisor = SessionSupervisor::new(home.path(), None);
    let scope = "matter-empty-cancel";
    let mut state = bot_turn(scope);
    let created = service
        .execute_tool(
            &supervisor,
            &mut state,
            "local.matter.create_matter",
            "create",
            &create_brief_args("Empty draft", "Nothing has started"),
        )
        .unwrap();
    let id = created["matterId"].as_str().unwrap();
    let user = Operation {
        scope,
        id: "user-cancel",
        actor: Actor::User,
        memory_refs: &[],
    };
    assert!(matches!(
        service.cancel_empty_draft(&user, id, "users use cancel"),
        Err(MatterError::Rejected("MATTER_CANCEL_REQUIRES_USER"))
    ));
    let cancelled = service
        .execute_tool(
            &supervisor,
            &mut state,
            "local.matter.cancel_empty_draft_matter",
            "cleanup",
            &json!({"matterId": id, "reason": "duplicate empty draft"}),
        )
        .unwrap();
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(cancelled["matterId"], id);
    let matter = service.get(scope, id, &DetailPage::default()).unwrap();
    assert_eq!(matter["matter"]["status"], "cancelled");
    assert_eq!(matter["matter"]["cancelReason"], "duplicate empty draft");
    assert!(
        matter["activities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|activity| activity["kind"] == "cancelled"
                && activity["body"] == "duplicate empty draft")
    );

    let mut started = bot_turn("matter-started-cancel");
    let scope = "matter-started-cancel";
    let service = MatterService::fixture(home.path(), scope);
    let created = service
        .execute_tool(
            &supervisor,
            &mut started,
            "local.matter.create_matter",
            "create",
            &create_brief_args("Started work", "A run already exists"),
        )
        .unwrap();
    let started_id = created["matterId"].as_str().unwrap();
    reserve(&service, scope, started_id, "run-id", 0);
    finish_fixture(&service, scope, started_id, "run-id", 0, "completed");
    let listed = service.list(scope, &ListPage::default()).unwrap();
    assert_eq!(listed["active"][0]["runCount"], 1);
    assert_eq!(listed["active"][0]["latestRunHostStatus"], "result_ready");
    reserve(&service, scope, started_id, "run-claimed", 1);
    finish_fixture(&service, scope, started_id, "run-claimed", 1, "failed");
    let listed = service.list(scope, &ListPage::default()).unwrap();
    assert_eq!(listed["active"][0]["runCount"], 2);
    assert_eq!(listed["active"][0]["latestRunHostStatus"], "failed");
    assert!(matches!(
        service.execute_tool(
            &supervisor,
            &mut started,
            "local.matter.cancel_empty_draft_matter",
            "cleanup",
            &json!({"matterId": started_id, "reason": "should stay with the user"}),
        ),
        Err(MatterError::Rejected("MATTER_CANCEL_REQUIRES_USER"))
    ));
    assert_eq!(
        service
            .get(scope, started_id, &DetailPage::default())
            .unwrap()["matter"]["status"],
        "pending"
    );
}

#[test]
fn lifecycle_projection_and_long_report_page_without_loss() {
    let home = tempfile::tempdir().unwrap();
    let checkout = tempfile::tempdir().unwrap();
    let service = MatterService::new(home.path());
    let host = crate::NativeProjectHost::new(home.path(), "lifecycle", Some(1)).unwrap();
    let (entry, _) = host.bind_workspace(checkout.path(), None).unwrap();
    host.ensure_lease(&entry.workspace_id).unwrap();
    let created = service
        .create_user(&entry.workspace_id, "create-life", brief())
        .unwrap();
    let id = created.receipt["matterId"].as_str().unwrap();
    let listed = service
        .list(&entry.workspace_id, &ListPage::default())
        .unwrap();
    assert_eq!(listed["active"][0]["lifecycleState"], "queued");
    let detail = service
        .get(&entry.workspace_id, id, &DetailPage::default())
        .unwrap();
    assert_eq!(detail["matter"]["lifecycleState"], "queued");
    assert!(detail["matter"].get("waitingOn").is_none());

    let text = "测".repeat(10_000);
    assert!(super::spec_files::validate_artifact_text(&text, "instruction").is_ok());
    let files = peer_store::MatterFiles::new(home.path());
    let report = files.write_run_report(id, "run-1", 1, &text).unwrap();
    assert_eq!(report.relative_path, "runs/run-1/report.md");
    let mut rebuilt = String::new();
    let mut offset = 0;
    loop {
        let (page, total, truncated) = super::page_report(&text, offset, 1_000);
        rebuilt.push_str(&page);
        offset += page.chars().count() as u64;
        if !truncated {
            assert_eq!(total, 10_000);
            break;
        }
    }
    assert_eq!(rebuilt, text);
    let over = "a".repeat(peer_store::MAX_MATTER_ARTIFACT_BYTES as usize + 1);
    assert!(matches!(
        super::spec_files::validate_artifact_text(&over, "instruction"),
        Err(MatterError::ArtifactTooLarge {
            field: "instruction",
            ..
        })
    ));
}

#[test]
fn record_worker_delivery_registers_report_and_diff_sha256() {
    let home = tempfile::tempdir().unwrap();
    let checkout = tempfile::tempdir().unwrap();
    let service = MatterService::new(home.path());
    let host = crate::NativeProjectHost::new(home.path(), "artifacts", Some(1)).unwrap();
    let (entry, _) = host.bind_workspace(checkout.path(), None).unwrap();
    host.ensure_lease(&entry.workspace_id).unwrap();
    let created = service
        .create_user(&entry.workspace_id, "create-art", brief())
        .unwrap();
    let id = created.receipt["matterId"].as_str().unwrap();
    let output = "Checks passed\n第二行\n";
    let mut plan = json!({
        "workspaceId": entry.workspace_id,
        "delegationOrigin": {"matterId": id, "sessionId": "run-1"}
    });
    super::record_worker_delivery(home.path(), &mut plan, output);
    assert!(plan["delegationOrigin"].get("reportError").is_none());
    assert!(
        plan["delegationOrigin"]
            .get("reportRegisterError")
            .is_none()
    );
    assert!(plan["delegationOrigin"].get("diffError").is_none());
    assert!(plan["delegationOrigin"].get("diffRegisterError").is_none());
    let artifacts = peer_store::matter::MatterStore::new(home.path())
        .latest_matter_artifacts(&entry.workspace_id, id)
        .unwrap();
    let report = artifacts.iter().find(|row| row.kind == "report").unwrap();
    let diff = artifacts.iter().find(|row| row.kind == "diff").unwrap();
    let root = home.path().join("project-runtime").join("matters").join(id);
    let report_bytes = std::fs::read(join_relative(&root, &report.relative_path)).unwrap();
    let diff_bytes = std::fs::read(join_relative(&root, &diff.relative_path)).unwrap();
    assert_eq!(report.sha256, crate::sha256_hex(&report_bytes));
    assert_eq!(diff.sha256, crate::sha256_hex(&diff_bytes));
    assert_eq!(report.run_id, "run-1");
    assert_eq!(diff.run_id, "run-1");
    assert_eq!(report.relative_path, "runs/run-1/report.md");
    assert_eq!(diff.relative_path, "runs/run-1/diff.json");
    assert_eq!(report.bytes, report_bytes.len() as i64);
    assert_eq!(diff.bytes, diff_bytes.len() as i64);
    assert_eq!(report_bytes, output.as_bytes());
}

#[test]
fn list_and_detail_keep_repository_selection_and_cancelled_history() {
    let home = tempfile::tempdir().unwrap();
    for (scope, run, lifecycle) in [
        (
            "blocked",
            json!({"state":"blocked","hostStatus":"blocked","blockReason":"needs-target"}),
            "waiting_input",
        ),
        ("cancelled", json!({"state":"cancelled"}), "cancelled"),
    ] {
        let service = MatterService::fixture(home.path(), scope);
        let created = service.create_user(scope, "create", brief()).unwrap();
        let id = created.receipt["matterId"].as_str().unwrap();
        let mut run = run;
        run["sessionId"] = json!("worker");
        run["role"] = json!("worker");
        run["executionMode"] = json!("write");
        run["briefRevision"] = json!(1);
        run["followUpEpoch"] = json!(0);
        if scope == "cancelled" {
            reserve(&service, scope, id, "cancelled-worker", 0);
            finish_fixture(&service, scope, id, "cancelled-worker", 0, "cancelled");
            service
                .store
                .write(scope, |tx| tx.detach_settled_run(id, "cancelled-worker"))
                .unwrap();
        } else {
            service
                .store
                .write(scope, |tx| tx.link_run(id, "worker", 0, &run))
                .unwrap();
        }
        let list = service.list(scope, &ListPage::default()).unwrap();
        let detail = service.get(scope, id, &DetailPage::default()).unwrap();
        for row in [&list["active"][0], &detail["matter"]] {
            assert_eq!(row["lifecycleState"], lifecycle, "{row}");
            if scope == "blocked" {
                assert_eq!(row["waitingOn"], "target_repository");
            }
        }
    }
}

#[test]
fn blank_cancel_archives_drafts_failed_runs_and_active_work() {
    let home = tempfile::tempdir().unwrap();
    let checkout = tempfile::tempdir().unwrap();
    let service = MatterService::new(home.path());
    let host = crate::NativeProjectHost::new(home.path(), "cancel-blank", Some(1)).unwrap();
    let (entry, _) = host.bind_workspace(checkout.path(), None).unwrap();
    host.ensure_lease(&entry.workspace_id).unwrap();
    let scope = entry.workspace_id.as_str();
    let open = |operation: &str| {
        let created = service.create_user(scope, operation, brief()).unwrap();
        (
            created.receipt["matterId"].as_str().unwrap().to_owned(),
            created.receipt["revision"].as_u64().unwrap(),
            created.receipt["briefRevision"].as_u64().unwrap(),
        )
    };
    let (draft_id, draft_revision, draft_brief) = open("create-draft");
    let listed = service.list(scope, &ListPage::default()).unwrap();
    assert_eq!(listed["active"][0]["lifecycleState"], "queued");
    assert_eq!(listed["active"][0]["runCount"], 0);
    let cancelled = service
        .cancel(
            scope,
            "cancel-draft",
            &draft_id,
            versions(draft_revision, draft_brief),
            "   ",
        )
        .unwrap();
    assert_eq!(cancelled.receipt["status"], "cancelled");
    assert_eq!(
        service
            .get(scope, &draft_id, &DetailPage::default())
            .unwrap()["matter"]["cancelReason"],
        "用户手动取消"
    );

    let (failed_id, failed_revision, failed_brief) = open("create-failed");
    reserve(&service, scope, &failed_id, "run-failed", 0);
    finish_fixture(&service, scope, &failed_id, "run-failed", 0, "failed");
    let failed = service
        .get(scope, &failed_id, &DetailPage::default())
        .unwrap();
    assert_eq!(failed["matter"]["lifecycleState"], "waiting_input");
    assert_ne!(failed["matter"]["lifecycleState"], "working");
    assert!(failed["matter"].get("waitingOn").is_none());
    let listed = service.list(scope, &ListPage::default()).unwrap();
    let row = listed["active"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["matterId"] == failed_id)
        .unwrap();
    assert_eq!(row["lifecycleState"], "waiting_input");
    assert_eq!(row["latestRunHostStatus"], "failed");
    assert_eq!(row["runCount"], 1);
    let cancelled = service
        .cancel(
            scope,
            "cancel-failed",
            &failed_id,
            versions(failed_revision, failed_brief),
            "",
        )
        .unwrap();
    assert_eq!(cancelled.receipt["status"], "cancelled");

    let (active_id, active_revision, active_brief) = open("create-active");
    service
        .store
        .write(scope, |tx| {
            tx.link_run(
                &active_id,
                "run-live",
                0,
                &json!({
                    "sessionId":"run-live","followUpEpoch":0,"executionMode":"write","role":"worker",
                    "state":"running","hostStatus":"running","briefRevision":1,
                }),
            )
        })
        .unwrap();
    let active = service
        .get(scope, &active_id, &DetailPage::default())
        .unwrap();
    assert_eq!(active["matter"]["lifecycleState"], "working");
    let cancelled = service
        .cancel(
            scope,
            "cancel-active",
            &active_id,
            versions(active_revision, active_brief),
            "Cancelled by user",
        )
        .unwrap();
    assert_eq!(cancelled.receipt["status"], "cancelled");
    let settling = service
        .get(scope, &active_id, &DetailPage::default())
        .unwrap();
    assert_eq!(settling["matter"]["cancelReason"], "Cancelled by user");
    assert_eq!(settling["matter"]["cancelSettling"], true);

    let supervisor = SessionSupervisor::new(home.path(), None);
    let (force_id, force_revision, force_brief) = open("create-force");
    let forced = service
        .close_user(
            &supervisor,
            scope,
            "force-blank",
            &force_id,
            versions(force_revision, force_brief),
            CloseInput {
                summary: None,
                force: true,
                force_reason: Some("  ".into()),
                reconcile_unknown: false,
            },
        )
        .unwrap();
    assert_eq!(forced.receipt["status"], "cancelled");
    assert_eq!(
        service
            .get(scope, &force_id, &DetailPage::default())
            .unwrap()["matter"]["cancelReason"],
        "用户手动结案"
    );
}

#[test]
fn blank_worker_output_is_not_a_report_and_real_delivery_settles() {
    let home = tempfile::tempdir().unwrap();
    let checkout = tempfile::tempdir().unwrap();
    let service = MatterService::new(home.path());
    let host = crate::NativeProjectHost::new(home.path(), "delivery-gap", Some(1)).unwrap();
    let (entry, _) = host.bind_workspace(checkout.path(), None).unwrap();
    host.ensure_lease(&entry.workspace_id).unwrap();
    let created = service
        .create_user(&entry.workspace_id, "create-gap", brief())
        .unwrap();
    let id = created.receipt["matterId"].as_str().unwrap();
    let mut plan = json!({
        "workspaceId": entry.workspace_id,
        "delegationOrigin": {"matterId": id, "sessionId": "run-gap"}
    });
    super::record_worker_delivery(home.path(), &mut plan, " \n");
    assert!(plan["delegationOrigin"].get("reportPath").is_none());
    let missing = super::spec_files::ensure_matter_delivery(home.path(), &plan, " ").unwrap_err();
    assert!(missing.contains("artifact_invalid: missing_delivery_report"));
    let ready = super::spec_files::ensure_matter_delivery(home.path(), &plan, "Checks passed\n")
        .unwrap()
        .unwrap();
    assert_eq!(ready, "Checks passed\n");
    plan["delegationOrigin"]["diffSummary"] = json!({"filesChanged": 2});
    assert!(super::spec_files::ensure_matter_delivery(home.path(), &plan, "").is_err());
    let files = peer_store::MatterFiles::new(home.path());
    files
        .write_run_report(id, "run-gap", 1, "Already delivered.\n")
        .unwrap();
    plan["delegationOrigin"]["reportPath"] = json!("runs/run-gap/report.md");
    let kept = super::spec_files::ensure_matter_delivery(home.path(), &plan, "")
        .unwrap()
        .unwrap();
    assert_eq!(kept, "Already delivered.\n");
    let written = files.write_spec(id, 1, "full specification\n").unwrap();
    let absolute = files.managed_path(id, "spec.md").unwrap();
    let brief = super::spec_files::specification_brief(
        "Do the work.",
        &written.relative_path,
        &written.sha256,
        Some(&absolute),
    );
    assert!(brief.contains("Authoritative specification: spec.md"));
    assert!(brief.contains(&absolute.display().to_string()));
    assert!(brief.contains("does not copy it into the worktree"));
    assert!(!checkout.path().join("spec.md").exists());
}

#[test]
fn frozen_result_projects_verification_failed_then_reverified_without_plan_writes() {
    let home = tempfile::tempdir().unwrap();
    let scope = "matter-vf-projection";
    let service = MatterService::fixture(home.path(), scope);
    use peer_store::matter::v10 as db;
    let failed_matter = service
        .create_user(scope, "create-vf-failed", brief())
        .unwrap();
    let failed_id = failed_matter.receipt["matterId"].as_str().unwrap();
    let passed_matter = service
        .create_user(scope, "create-vf-passed", brief())
        .unwrap();
    let passed_id = passed_matter.receipt["matterId"].as_str().unwrap();

    let session = "sess-legacy-vf";
    reserve(&service, scope, failed_id, session, 0);
    let result = finish_fixture(&service, scope, failed_id, session, 0, "rejected");
    reserve(&service, scope, passed_id, "sess-legacy-pass", 0);
    finish_fixture(
        &service,
        scope,
        passed_id,
        "sess-legacy-pass",
        0,
        "completed",
    );
    let read = || {
        service
            .store
            .require(
                scope,
                peer_store::matter::MatterQuery::run(failed_id, session, 0),
            )
            .unwrap()
    };
    let before = read();
    let listed = service.list(scope, &ListPage::default()).unwrap();
    let active = listed["active"].as_array().unwrap();
    let failed_row = active
        .iter()
        .find(|row| row["matterId"] == failed_id)
        .unwrap();
    let passed_row = active
        .iter()
        .find(|row| row["matterId"] == passed_id)
        .unwrap();
    assert_eq!(failed_row["latestRunHostStatus"], "verification_failed");
    assert_eq!(passed_row["latestRunHostStatus"], "result_ready");
    assert_eq!(passed_row["lifecycleState"], "in_review");

    let detail = service
        .get(scope, failed_id, &DetailPage::default())
        .unwrap();
    assert_eq!(detail["runs"][0]["hostStatus"], "verification_failed");

    assert_eq!(before, read());
    let mut k = db::MatterKernelV10::open_live(home.path()).unwrap();
    let w = k.workspace_writer_state(scope).unwrap().unwrap();
    let now = chrono::Utc::now().timestamp_millis();
    let bot = crate::BotProfileStore::new(home.path())
        .read(scope)
        .unwrap()
        .registration_id
        .unwrap();
    let op = db::Operation {
        key: "reverify",
        fence: db::Fence {
            workspace: scope,
            owner: &w.owner,
            generation: w.generation,
            now,
        },
    };
    assert!(matches!(
        k.begin_review(
            op,
            db::ReviewRequest {
                bot: &bot,
                matter: failed_id,
                session,
                epoch: 0,
                attempt: 1,
                expected: 2,
                revision: "candidate",
                request_digest: "request",
                verifier: "v"
            },
            now + 10000
        )
        .unwrap(),
        db::ReviewClaim::Started
    ));
    let receipt=k.finish_review(op,"v","passed",&json!({"revision":"candidate","deterministic_gate":{"state":"passed"},"semantic_verification":{"state":"passed"},"verifierReceipt":{"verifierRunId":"v"}})).unwrap();
    assert_eq!(receipt["resultId"], result);
    assert_eq!(receipt["reviewRevision"], 3);
    let after = read();
    for key in [
        "runId",
        "endedAt",
        "resultId",
        "resultRevision",
        "executionOutcome",
        "finalizationStatus",
    ] {
        assert_eq!(before[key], after[key]);
    }
    assert_eq!(after["hostStatus"], "result_ready");
    let restored = service.list(scope, &ListPage::default()).unwrap();
    let restored_row = restored["active"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["matterId"] == failed_id)
        .unwrap();
    assert_eq!(restored_row["latestRunHostStatus"], "result_ready");
    assert_eq!(restored_row["lifecycleState"], "in_review");
}

fn join_relative(root: &std::path::Path, relative: &str) -> std::path::PathBuf {
    relative
        .split('/')
        .fold(root.to_path_buf(), |path, part| path.join(part))
}

pub(crate) fn reserved(
    host: &crate::NativeProjectHost,
    scope: &str,
    workspace: &std::path::Path,
    op: &str,
) -> (String, String) {
    host.ensure_lease(scope).unwrap();
    let profile = host.profiles().read(scope).unwrap();
    let parent = host.logical_main(&profile).unwrap();
    let service = MatterService::new(host.data_home());
    let opened=service.dispatch_supervised(host.supervisor(),&LiveDispatch{scope,workspace,conversation_id:&parent,anchors:&["input".into()],holds_lease:true},&json!({"operationId":op,"title":op,"goal":"Verify assigned work","doneMeans":"Evidence retained","deliveryContract":"research_report","specBody":"Check receipts.","isolation":"none"})).unwrap();
    (
        opened["matterId"].as_str().unwrap().into(),
        opened["runId"].as_str().unwrap().into(),
    )
}

pub(crate) fn frozen_review(
    host: &crate::NativeProjectHost,
    scope: &str,
    workspace: &std::path::Path,
    commit: &str,
) -> (String, String) {
    let service = MatterService::new(host.data_home());
    let opened = service
        .create_user(scope, "review-fixture", brief())
        .unwrap();
    let id = opened.receipt["matterId"].as_str().unwrap();
    let mut state = crate::provider::TurnExecutionState {
        holds_lease: true,
        current_input_anchors: vec!["input".into()],
        workspace_path: workspace.to_owned(),
        conversation_id: host
            .logical_main(&host.profiles().read(scope).unwrap())
            .unwrap(),
        ..Default::default()
    };
    let doc = service
        .store
        .require(scope, peer_store::matter::MatterQuery::get(id))
        .unwrap();
    let result=service.dispatch_run(host.supervisor(),&mut state,&Operation{scope,id:"original",actor:Actor::MainBot("input"),memory_refs:&[]},id,current_versions(&doc),parse(json!({"executionMode":"read_only_review","instruction":"Review baseline","reviewCommit":commit})).unwrap()).unwrap();
    let session = result.receipt["run"]["sessionId"].as_str().unwrap();
    (id.into(), session.into())
}
