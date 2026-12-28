use super::*;
use crate::supervisor::peer_opening::{CUT, Cut};
use peer_runtime::{
    capability::CapabilityError,
    conversation_host::{ConversationEvent, ConversationOutput},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stop {
    During,
    Followup,
    Before,
    Rotate,
    Archive,
}

struct Observe<'a> {
    stop: Stop,
    supervisor: &'a SessionSupervisor,
    plan: String,
    cancel: CancellationToken,
    seen: usize,
}

impl ConversationOutput for Observe<'_> {
    fn publish<'a>(
        &'a mut self,
        event: ConversationEvent<'a>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), CapabilityError>> + 'a>>
    {
        Box::pin(async move {
            let ConversationEvent::Started { conversation_id } = event else {
                return Ok(());
            };
            let plan = self.supervisor.read_plan(&self.plan).unwrap();
            let origin = &plan["delegationOrigin"];
            assert_eq!(origin["workerConversationId"], conversation_id);
            let execution = self
                .supervisor
                .conversations
                .read_conversation_execution(conversation_id)
                .unwrap()
                .unwrap();
            assert_eq!(
                execution.phase,
                peer_protocol::ConversationExecutionPhase::Active
            );
            assert!(execution.owner.complete());
            assert_eq!(execution.identity.conversation_id, conversation_id);
            assert!(!execution.identity.stream_id.is_empty());
            let episode = self
                .supervisor
                .followup_episode(origin["sessionId"].as_str().unwrap(), 0)
                .unwrap();
            let ws = origin["workspaceId"].as_str().unwrap();
            let observe = || episode.peer_receiver(self.supervisor, ws);
            let observed = observe().expect("original live Host");
            assert_eq!(observed.execution, execution.identity);
            assert_eq!(observed.admission, origin["runtimeAdmission"]);
            let matter = origin["matterId"].as_str();
            let session = origin["sessionId"].as_str().unwrap();
            let home = &self.supervisor.data_home;
            if let Some(matter) = matter {
                use peer_store::matter::MatterQuery;
                let store = crate::supervisor::checkpoint::worker_store(home);
                let compare = |cid: &str| {
                    store.require(
                        ws,
                        MatterQuery::peer_worker_followup(
                            matter,
                            session,
                            0,
                            cid.into(),
                            observed.admission.clone(),
                        ),
                    )
                };
                assert!(
                    store
                        .require(ws, MatterQuery::worker_followup(matter, session, 0))
                        .is_err()
                );
                assert!(compare("other").is_err());
                let mut replaced = observed.admission.clone();
                replaced["launchRef"] = json!("different-start");
                assert!(
                    store
                        .require(
                            ws,
                            MatterQuery::peer_worker_followup(
                                matter,
                                session,
                                0,
                                conversation_id.to_owned(),
                                replaced,
                            )
                        )
                        .is_err()
                );
                let original = compare(conversation_id).unwrap();
                assert!(original.matches_episode(&episode.key));
                let receipt = opening(home, ws, session);
                assert_eq!(receipt.command["native"], json!(execution.identity));
                assert_eq!(receipt.command["owner"], json!(execution.owner));
                assert_eq!(receipt.command["admission"], observed.admission);
                assert_eq!(receipt.decision.as_deref(), Some("consumed"));
                assert!(receipt.local);
                assert_eq!(receipt.command["position"], 0);
                assert_eq!(receipt.command["checkpoint"], plan["checkpointVersion"]);
                store
                    .write(ws, |tx| tx.verify_worker_followup(&original))
                    .unwrap();
            } else {
                let original = self.supervisor.standalone_followup(ws, session, 0).unwrap();
                assert!(original.matches_episode(&episode.key));
                assert!(original.matches_receiver(&observed));
                let _plan = self.supervisor.try_hold_standalone(&original).unwrap();
                let _launch = episode.try_hold_start(home, ws).unwrap();
            }
            use peer_contract::worker_delivery::{WorkerDeliveryTargetKind, WorkerSendRequest};
            use peer_store::matter::{
                v10::actor::send_record::read_current_queue,
                v11::{DeliverySenderKind, DeliveryTargetKind},
            };
            let (kind, target) = if matter.is_some() {
                (
                    DeliveryTargetKind::MatterRun,
                    WorkerDeliveryTargetKind::MatterRun,
                )
            } else {
                (
                    DeliveryTargetKind::StandaloneWorker,
                    WorkerDeliveryTargetKind::StandaloneWorker,
                )
            };
            let db = rusqlite::Connection::open_with_flags(
                home.join(peer_store::matter::MATTER_DATABASE),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            let snapshot = || {
                (
                    read_current_queue(home, ws.into(), kind, session.into()).unwrap(),
                    db.query_row("SELECT count(*) FROM control_operations", [], |r| {
                        r.get::<_, i64>(0)
                    })
                    .unwrap(),
                    db.query_row("SELECT max(version) FROM worker_checkpoints", [], |r| {
                        r.get::<_, Option<i64>>(0)
                    })
                    .unwrap(),
                )
            };
            if matter.is_none() {
                let owners:(usize,usize)=db.query_row(
                    "SELECT (SELECT count(*) FROM dispatch_preparations WHERE scope=?1 AND session_id=?2),
                      (SELECT count(*) FROM matter_run_leases WHERE run_id=?2)",
                    [ws,session], |r|Ok((r.get(0)?,r.get(1)?))).unwrap();
                assert_eq!(owners, (0, 0));
                assert!(origin["inputId"].is_string());
                eprintln!(
                    "standalone: parent input present, original Matter claims and leases {owners:?}"
                );
            }
            let before = snapshot();
            let request = WorkerSendRequest {
                workspace_id: ws.into(),
                target_id: session.into(),
                matter_id: matter.map(str::to_owned),
                target_kind: target,
                operation_id: "during-native-execution".into(),
                text: "  keep this draft  ".into(),
                expected_epoch: Some(0),
                ..Default::default()
            };
            let blocked = || {
                self.supervisor
                    .deliver_worker_message(
                        &request,
                        DeliverySenderKind::User,
                        "owner:desktop",
                        false,
                    )
                    .unwrap_err()
                    .code
            };
            assert_eq!(blocked(), "worker_delivery_unconfirmed");
            assert_eq!(snapshot(), before);
            eprintln!(
                "live {kind:?} initial attempt and native stream matched, follow-up withheld, checkpoint={:?}",
                before.2
            );
            if self.stop == Stop::Followup {
                use peer_contract::delivery_receipt::*;
                let (rev, brief): (i64, i64) = db
                    .query_row(
                        "SELECT revision,brief_revision FROM matters WHERE matter_id=?",
                        [matter.unwrap()],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .unwrap();
                let req = MatterFollowup {
                    origin: FollowupOrigin {
                        key: FollowupKey {
                            workspace_id: ws.into(),
                            registration_id: origin["workerRuntimeSelection"]["origin"]["bot"]
                                .as_str()
                                .unwrap()
                                .into(),
                            logical_conversation_id: origin["parentConversationId"]
                                .as_str()
                                .unwrap()
                                .into(),
                            matter_id: matter.unwrap().into(),
                            run_id: plan["checkpointRun"].as_str().unwrap().into(),
                            session_id: session.into(),
                            epoch: "0".into(),
                            operation_id: "followup-1".into(),
                        },
                        plan_id: self.plan.clone(),
                        attempt_id: origin["initialAttemptId"].as_str().unwrap().into(),
                        execution_generation: episode.key.generation.clone(),
                        conversation_id: conversation_id.into(),
                        matter_revision: rev.to_string(),
                        brief_revision: brief.to_string(),
                        checkpoint_version: plan["checkpointVersion"].to_string(),
                        input_instance: "draft-A".into(),
                        draft_revision: "1".into(),
                    },
                    text: "  next question  \n".into(),
                    attachments: vec![],
                };
                let read = || {
                    self.supervisor
                        .read_matter_followup(&req.origin.key)
                        .unwrap()
                };
                assert_eq!(read(), None);
                drop(self.supervisor.submit_matter_followup(&req).unwrap());
                let receipt = read().unwrap();
                let after = snapshot();
                assert_eq!(after.0.items.len(), 1);
                let row = &after.0.items[0];
                assert_eq!(row.delivery_id, req.origin.key.operation_id);
                assert_eq!(row.version, 1);
                assert_eq!(row.body_text, req.text);
                assert!(row.claim_owner.is_none());
                assert_eq!(after.1, before.1 + 1);
                assert_eq!(after.2, before.2);
                assert_eq!(receipt.origin, req.origin);
                assert_eq!(
                    receipt.decision,
                    FollowupDecision::QueuedForNextTurn {
                        delivery_id: row.delivery_id.clone(),
                        version: "1".into(),
                        seq: row.seq.to_string(),
                        head_version: after.0.head.as_ref().unwrap().version.to_string(),
                        state_revision: after.0.slot.state_revision.to_string(),
                        queued: 1
                    }
                );
                eprintln!(
                    "original answer {:?}, one exact queue row, checkpoint {:?}",
                    receipt.decision, after.2
                );
                assert_eq!(
                    self.supervisor.submit_matter_followup(&req).unwrap(),
                    receipt
                );
                let mut changed = req.clone();
                changed.text.push(' ');
                assert!(matches!(
                    self.supervisor.submit_matter_followup(&changed),
                    Err(peer_store::matter::MatterStoreError::OperationConflict)
                ));
                assert_eq!(snapshot(), after);
                let catalog = peer_runtime::manifest::RuntimeInstanceStore::new(home);
                let instance = origin["runtimeAdmission"]["identity"]["runtimeInstanceId"]
                    .as_str()
                    .unwrap();
                catalog
                    .begin_login(instance, catalog.list().unwrap().revision)
                    .unwrap();
                changed.origin.key.operation_id = "after-rotation".into();
                changed.origin.matter_revision = (rev + 1).to_string();
                assert!(self.supervisor.submit_matter_followup(&changed).is_err());
                assert_eq!(read().unwrap(), receipt);
                assert_eq!(snapshot(), after);
            }
            let frozen = &origin["runtimeAdmission"]["identity"];
            assert_eq!(frozen["attemptId"], origin["initialAttemptId"]);
            assert_ne!(frozen["turnId"], execution.identity.stream_id);
            let (count, _) = self
                .supervisor
                .conversations
                .fold_committed(
                    conversation_id,
                    || 0usize,
                    |n, row, _| {
                        if row["role"] == "user" {
                            assert_eq!(row["runtimeIdentity"], *frozen);
                            *n += 1;
                        }
                        Ok(())
                    },
                )
                .unwrap();
            assert_eq!(count, 1);
            self.seen += 1;
            if self.stop == Stop::Rotate {
                let catalog = peer_runtime::manifest::RuntimeInstanceStore::new(home);
                let instance = frozen["runtimeInstanceId"].as_str().unwrap();
                catalog
                    .begin_login(instance, catalog.list().unwrap().revision)
                    .unwrap();
            } else if self.stop == Stop::Archive {
                self.supervisor.profiles.archive(ws).unwrap();
            }
            if matches!(self.stop, Stop::Rotate | Stop::Archive) {
                assert!(observe().is_none());
                assert_eq!(blocked(), "worker_delivery_unconfirmed");
                assert_eq!(snapshot(), before);
            }
            self.cancel.cancel();
            assert!(observe().is_none());
            Err(CapabilityError("CANCELLED"))
        })
    }
}

#[tokio::test]
async fn peer_worker_owns_native_conversation_before_model_request() {
    run_original(false, Stop::During).await;
}

#[tokio::test]
async fn matter_worker_owns_native_conversation_before_model_request() {
    run_original(true, Stop::During).await;
}

#[tokio::test]
async fn original_catalog_rotation_retires_both_live_receivers() {
    for matter in [false, true] {
        run_original(matter, Stop::Rotate).await;
    }
}

#[tokio::test]
async fn archiving_original_bot_retires_both_live_receivers() {
    for matter in [false, true] {
        run_original(matter, Stop::Archive).await;
    }
}

#[tokio::test]
async fn cancelled_before_launch_never_opens_either_conversation() {
    for matter in [false, true] {
        run_original(matter, Stop::Before).await;
    }
}

async fn run_original(matter: bool, stop: Stop) {
    let home = tempdir().unwrap();
    let root = home.path().join("isolated");
    let _catalog =
        peer_runtime::manifest::RuntimeInstanceStore::create_isolated_worker_root(&root).unwrap();
    let f = Fixture::at_root(home, &root);
    let supervisor = f.host.supervisor();
    let (session, plan) = if matter {
        use crate::matter::{LiveDispatch, MatterService};
        let profile = supervisor.profiles.read_strict(&f.scope).unwrap().unwrap();
        let turn = LiveDispatch {
            scope: &f.scope,
            workspace: f.workspace.path(),
            conversation_id: profile.agent_conversation_id.as_deref().unwrap(),
            anchors: &[],
            holds_lease: f.host.holds_lease(&f.scope),
        };
        let mut request = json!({
            "operationId":"dispatch","title":"Research","goal":"Verify native execution.",
            "doneMeans":["Observe the running conversation."],"specBody":"Specification.\n",
            "deliveryContract":"research_report","workspaceMode":"read_only","isolation":"none"
        });
        if matches!(CUT.get(), Cut::Repeat | Cut::LostReply) {
            // Supervised dispatch uses instruction, not the Matter goal, in the brief.
            request["instruction"] = json!("Verify native execution.");
        }
        let opened = MatterService::new(&root)
            .dispatch_supervised(supervisor, &turn, &request)
            .unwrap();
        let session = opened["runId"].as_str().unwrap().to_owned();
        let plan = supervisor.find_plan_by_session(&f.scope, &session).unwrap();
        (session, plan["planId"].as_str().unwrap().to_owned())
    } else {
        let mut request = f.request("none", None, None);
        request.read_only = true;
        request.kind = "research".into();
        request.required_capabilities = vec!["local.file.read".into()];
        let session = supervisor.spawn_session(request, true).unwrap();
        (session.session_id, session.plan_id)
    };
    supervisor.promote_queued(&f.scope, true).unwrap();
    let cancel = CancellationToken::new();
    if stop == Stop::Before {
        cancel.cancel();
    }
    let mut output = Observe {
        stop,
        supervisor,
        plan,
        cancel: cancel.clone(),
        seen: 0,
    };
    let result = f
        .host
        .run_promoted_session_with_output(
            &f.scope,
            &session,
            &mock_model("http://127.0.0.1:1"),
            None,
            &mut AutoAllowPermission,
            Some(&mut output),
            1,
            &cancel,
        )
        .await;
    assert!(supervisor.followup_episode(&session, 0).is_none());
    if stop == Stop::Before {
        assert_eq!(output.seen, 0);
        assert!(
            supervisor.read_plan(&output.plan).unwrap()["delegationOrigin"]["workerConversationId"]
                .is_null()
        );
        assert!(result.is_err());
        return;
    }
    let cut = CUT.get();
    if cut != Cut::None {
        assert!(matter);
        let first = opening(&root, &f.scope, &session);
        let expected = match cut {
            Cut::DropIssued => None,
            Cut::StopIssued => Some("returned-unused"),
            _ => Some("consumed"),
        };
        assert_eq!(first.decision.as_deref(), expected);
        assert_eq!(first.local, matches!(cut, Cut::Repeat | Cut::LostReply));
        let cid = first.command["native"]["conversationId"].as_str().unwrap();
        let (count, _) = supervisor
            .conversations
            .fold_committed(
                cid,
                || 0usize,
                |n, row, _| {
                    if row["role"] == "user" {
                        assert_eq!(row["id"], first.command["message"]);
                        let text = row["content"].as_str().unwrap();
                        assert_eq!(first.command["bytes"], text.len());
                        assert!(text.contains("Verify native execution."));
                        use sha2::{Digest, Sha256};
                        assert_eq!(
                            first.command["bodyDigest"],
                            format!("{:x}", Sha256::digest(text.as_bytes()))
                        );
                        *n += 1;
                    }
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(count, usize::from(first.local));
        if cut == Cut::LostReply {
            assert_eq!(output.seen, 0);
            assert_eq!(count, 1);
        } else {
            assert_eq!(output.seen, count);
        }
        peer_store::matter::v10::evict_actor(&root);
        assert_eq!(opening(&root, &f.scope, &session), first);
        eprintln!(
            "cut {cut:?}, original decision {expected:?}, user records {count}, same read after writer eviction"
        );
        if cut != Cut::Repeat {
            return;
        }
    }
    assert_eq!(
        output.seen,
        1,
        "run error {:?}",
        result.err().map(|e| e.code)
    );
    assert!(cancel.is_cancelled());
}

fn opening(
    home: &std::path::Path,
    ws: &str,
    session: &str,
) -> peer_store::matter::v10::OpeningRecord {
    use peer_store::matter::{MATTER_DATABASE, MatterQuery};
    let db = rusqlite::Connection::open_with_flags(
        home.join(MATTER_DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let (matter,op):(String,String)=db.query_row("SELECT matter_id,operation_id FROM dispatch_preparations WHERE scope=? AND session_id=? AND epoch=0",
        [ws,session],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
    let store = crate::supervisor::checkpoint::worker_store(home);
    let read = || {
        store
            .require(ws, MatterQuery::worker_opening(&matter, &op))
            .unwrap()
            .unwrap()
    };
    let snapshot = || {
        db.query_row("SELECT count(*),max(updated_at_ms) FROM control_operations WHERE scope=? AND operation_id=? AND principal LIKE 'worker-opening%'",
        [ws,&op],|r|Ok((r.get::<_,usize>(0)?,r.get::<_,i64>(1)?))).unwrap()
    };
    let before = snapshot();
    let receipt = read();
    assert_eq!(read(), receipt);
    assert_eq!(op, "dispatch");
    assert_eq!(receipt.command["operation"], op);
    assert_eq!(receipt.command["session"], session);
    assert_eq!(
        before.0,
        1 + usize::from(receipt.decision.is_some()) + usize::from(receipt.local)
    );
    assert_eq!(snapshot(), before);
    receipt
}

async fn run_cut(cut: Cut) {
    CUT.set(cut);
    run_original(true, Stop::During).await;
    CUT.set(Cut::None);
}

#[tokio::test]
async fn lost_issue_is_read_only() {
    run_cut(Cut::DropIssued).await;
}

#[tokio::test]
async fn stop_returns_unused_issue() {
    run_cut(Cut::StopIssued).await;
}

#[tokio::test]
async fn stop_after_consumption_blocks_body() {
    run_cut(Cut::StopConsumed).await;
}

#[tokio::test]
async fn rotation_after_consumption_blocks_body() {
    run_cut(Cut::RotateConsumed).await;
}

#[tokio::test]
async fn same_live_receiver_cannot_obtain_second_issue() {
    run_cut(Cut::Repeat).await;
}

#[tokio::test]
async fn lost_local_reply_cannot_repeat_original_body() {
    run_cut(Cut::LostReply).await;
}

#[tokio::test]
async fn active_matter_followup_is_admitted_once() {
    run_original(true, Stop::Followup).await;
}
