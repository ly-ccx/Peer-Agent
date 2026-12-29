use super::*;
use crate::supervisor::peer_opening::{CUT, Cut};
use peer_runtime::{
    capability::CapabilityError,
    conversation_host::{ConversationEvent, ConversationOutput},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stop {
    During,
    SoloQuestion,
    SoloFinish,
    SoloSeries,
    SoloEmpty,
    Followup,
    Finish,
    Incomplete,
    RotateReply,
    Next,
    Series,
    MatterPair,
    Images,
    Revoke,
    UnknownHead,
    Before,
    Rotate,
    Archive,
}

mod effort;

struct Observe<'a> {
    change_effort: bool,
    desktop_input: bool,
    tray_actions: bool,
    stop: Stop,
    host: &'a crate::NativeProjectHost,
    supervisor: &'a SessionSupervisor,
    plan: String,
    cancel: CancellationToken,
    seen: usize,
    recorded: Option<(
        peer_contract::delivery_receipt::MatterFollowup,
        peer_contract::delivery_receipt::FollowupReceipt,
    )>,
}

impl ConversationOutput for Observe<'_> {
    fn publish<'a>(
        &'a mut self,
        event: ConversationEvent<'a>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), CapabilityError>> + 'a>>
    {
        Box::pin(async move {
            if let ConversationEvent::AssistantText(_) = event
                && self.seen == 1
                && matches!(self.stop, Stop::Finish | Stop::RotateReply)
            {
                next_turn::after_reply(self);
            }
            let ConversationEvent::Started { conversation_id } = event else {
                return Ok(());
            };
            if self.change_effort {
                effort::on_start(self);
            }
            if self.tray_actions && self.seen > 0 {
                assert!(self.seen <= 2);
                let current = self.supervisor.read_plan(&self.plan).unwrap();
                assert_eq!(
                    current["delegationOrigin"]["workerConversationId"],
                    conversation_id
                );
                self.seen += 1;
                return Ok(());
            }
            if self.seen > 0 && matches!(self.stop, Stop::SoloFinish | Stop::SoloSeries) {
                assert!(self.seen == 1 || (self.stop == Stop::SoloSeries && self.seen == 2));
                let plan = self.supervisor.read_plan(&self.plan).unwrap();
                let o = &plan["delegationOrigin"];
                assert_eq!(o["workerConversationId"], conversation_id);
                assert_eq!(o["phase"], "running");
                assert!(o["terminalEvent"].is_null());
                assert_ne!(o["activeAttemptId"], o["initialAttemptId"]);
                self.seen += 1;
                return Ok(());
            }
            if self.seen > 0 && matches!(self.stop, Stop::Next | Stop::Series | Stop::Finish) {
                next_turn::claimed(self, conversation_id);
                self.seen += 1;
                return Ok(());
            }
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
                let linkage:(usize,usize,usize,usize)=db.query_row(
                    "SELECT (SELECT count(*) FROM worker_delivery_heads WHERE scope=?1 AND target_kind='standalone_worker' AND target_id=?2),
                    (SELECT count(*) FROM worker_scheduler_slots WHERE scope=?1 AND target_kind='standalone_worker' AND target_id=?2),
                    (SELECT count(*) FROM worker_deliveries WHERE scope=?1 AND target_kind='standalone_worker' AND target_id=?2),
                    (SELECT count(*) FROM control_operations WHERE scope=?1 AND subject_id IN (?2,?3))",
                    [ws,session,&self.plan],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
                eprintln!(
                    "standalone original session heads, slots, members, session/plan control subjects {linkage:?}, parent coordination {}",
                    origin["parentDispatch"].is_object()
                );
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
                "live {kind:?} initial attempt and native stream matched, legacy write withheld, checkpoint={:?}",
                before.2
            );
            if matches!(
                self.stop,
                Stop::Followup
                    | Stop::Images
                    | Stop::Revoke
                    | Stop::UnknownHead
                    | Stop::Finish
                    | Stop::Incomplete
                    | Stop::RotateReply
                    | Stop::Next
                    | Stop::Series
                    | Stop::MatterPair
            ) {
                use peer_contract::delivery_receipt::*;
                let (rev, brief): (i64, i64) = db
                    .query_row(
                        "SELECT revision,brief_revision FROM matters WHERE matter_id=?",
                        [matter.unwrap()],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .unwrap();
                let attachments = if self.desktop_input || matches!(self.stop, Stop::RotateReply | Stop::MatterPair) {
                    ordered_images().to_vec()
                } else {
                    Vec::new()
                };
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
                        sender: FollowupSender::LocalOwner {
                            writer: opening(home, ws, session).command["writer"]
                                .as_str()
                                .unwrap()
                                .into(),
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
                        content_sha256: peer_protocol::delivery_receipt::followup_digest(
                            "  next question  \n",
                            &attachments,
                        ),
                    },
                    text: "  next question  \n".into(),
                    attachments,
                };
                // The local application input is never eligible as a wire command.
                assert!(peer_protocol::delivery_receipt::followup_request(&json!(req)).is_none());
                let read = || {
                    self.supervisor
                        .read_matter_followup(&req.origin.key)
                        .unwrap()
                };
                assert_eq!(read(), None);
                if self.stop == Stop::Revoke {
                    self.supervisor.profiles.archive(ws).unwrap();
                    assert!(self.supervisor.submit_matter_followup(&req).is_err());
                    assert!(
                        self.supervisor
                            .read_matter_followup(&req.origin.key)
                            .is_err()
                    );
                    assert_eq!(snapshot(), before);
                    self.seen += 1;
                    self.cancel.cancel();
                    return Err(CapabilityError("CANCELLED"));
                }
                for mut stale in [req.clone(), req.clone(), req.clone()]
                    .into_iter()
                    .enumerate()
                {
                    match stale.0 {
                        0 => stale.1.origin.execution_generation.push('x'),
                        1 => stale.1.origin.attempt_id.push('x'),
                        _ => stale.1.origin.checkpoint_version = "1".into(),
                    }
                    assert!(self.supervisor.submit_matter_followup(&stale.1).is_err());
                    assert_eq!(snapshot(), before);
                }
                let req = if self.desktop_input {
                    desktop::bind_matter(self.supervisor, req)
                } else { req };
                let read = || self.supervisor.read_matter_followup(&req.origin.key).unwrap();
                let submit = |r: &MatterFollowup| {
                    if self.desktop_input {
                        self.supervisor.submit_bound_matter_followup(r, || self.supervisor.worker_episodes.try_lock().ok())
                    } else {
                        self.supervisor.submit_matter_followup(r)
                    }
                };
                drop(submit(&req).unwrap());
                let receipt = read().unwrap();
                assert!(peer_protocol::delivery_receipt::followup_matches(
                    MATTER_FOLLOWUP_READ,
                    &json!(req.origin.key),
                    &json!(receipt)
                ));
                let mut wrong = json!(receipt);
                wrong["decision"]["version"] = json!("2");
                assert!(!peer_protocol::delivery_receipt::followup_matches(
                    MATTER_FOLLOWUP_READ,
                    &json!(req.origin.key),
                    &wrong
                ));
                self.recorded = Some((req.clone(), receipt.clone()));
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
                    submit(&req).unwrap(),
                    receipt
                );
                let mut changed = req.clone();
                changed.text.push(' ');
                assert!(matches!(
                    submit(&changed),
                    Err(peer_store::matter::MatterStoreError::OperationConflict)
                ));
                assert_eq!(snapshot(), after);
                if matches!(
                    self.stop,
                    Stop::Finish
                        | Stop::Incomplete
                        | Stop::RotateReply
                        | Stop::Next
                        | Stop::Series
                        | Stop::MatterPair
                ) {
                    assert!(self.supervisor.bound_worker_preflight(&plan).is_err());
                    let detail = crate::matter::MatterService::new(home)
                        .get(ws, matter.unwrap(), &Default::default())
                        .unwrap();
                    assert_eq!(detail["workerRuns"][0]["isReadOnly"], true);
                    let run = &detail["runs"][0];
                    assert_eq!(run["runId"], req.origin.key.run_id);
                    assert_eq!(run["planId"], self.plan);
                    assert_eq!(run["workerConversationId"], conversation_id);
                    assert_eq!(run["attemptId"], req.origin.attempt_id);
                    eprintln!(
                        "active read-only run with original plan, native attempt and conversation, no second preflight"
                    );
                    if self.tray_actions {
                        desktop::matter_actions(self.supervisor,&req);
                    } else if self.stop == Stop::Series {
                        images(self.supervisor, &db, &req);
                    } else if self.stop == Stop::MatterPair {
                        cold_queue::enqueue_c(self.supervisor, &db, &req);
                    }
                    self.seen += 1;
                    return Ok(());
                }
                if self.stop == Stop::UnknownHead {
                    use peer_store::matter::{
                        v10::actor_for,
                        v11::{DeliveryHeadState, SyncHeadCmd},
                    };
                    let head = after.0.head.unwrap();
                    actor_for(home)
                        .unwrap()
                        .sync_delivery_head(SyncHeadCmd {
                            scope: head.scope,
                            target_kind: head.target_kind,
                            target_id: head.target_id,
                            matter_id: head.matter_id,
                            run_id: head.run_id,
                            session_id: head.session_id,
                            state: DeliveryHeadState::EffectUnknown,
                            engine_kind: head.engine_kind,
                            supports_mid_turn_steer: head.supports_mid_turn_steer,
                            active_turn_id: head.active_turn_id,
                            pending_approval: head.pending_approval,
                            superseded_by_run_id: head.superseded_by_run_id,
                            now_ms: chrono::Utc::now().timestamp_millis(),
                        })
                        .unwrap();
                    let before_refusal = snapshot();
                    let mut refused = req.clone();
                    refused.origin.key.operation_id = "unknown-head".into();
                    refused.origin.matter_revision = current_revision(&db, matter.unwrap());
                    let rejection = self.supervisor.submit_matter_followup(&refused).unwrap();
                    assert!(
                        matches!(&rejection.decision,FollowupDecision::Refused{reason,..} if reason=="effect_unknown")
                    );
                    assert_eq!(
                        self.supervisor
                            .read_matter_followup(&refused.origin.key)
                            .unwrap()
                            .as_ref(),
                        Some(&rejection)
                    );
                    assert_eq!(
                        self.supervisor.submit_matter_followup(&refused).unwrap(),
                        rejection
                    );
                    assert_eq!(read().unwrap(), receipt);
                    let rejected = snapshot();
                    assert_eq!(rejected.0, before_refusal.0);
                    assert_eq!(rejected.1, before_refusal.1 + 1);
                    assert_eq!(rejected.2, before_refusal.2);
                    eprintln!(
                        "one refusal {:?}, unchanged head, slot and queue, first answer still matches",
                        rejection.decision
                    );
                }
                if self.stop == Stop::Images {
                    images(self.supervisor, &db, &req);
                    assert_eq!(read().unwrap(), receipt);
                }
                let after = snapshot();
                assert_eq!(after.2, before.2);
                assert!(
                    crate::supervisor::delivery_resume::settle_or_drain_worker(
                        home, ws, kind, session
                    )
                    .is_none()
                );
                assert_eq!(snapshot(), after);
                let catalog = peer_runtime::manifest::RuntimeInstanceStore::new(home);
                let instance = origin["runtimeAdmission"]["identity"]["runtimeInstanceId"]
                    .as_str()
                    .unwrap();
                catalog
                    .begin_login(instance, catalog.list().unwrap().revision)
                    .unwrap();
                changed.origin.key.operation_id = "after-rotation".into();
                changed.origin.matter_revision = current_revision(&db, matter.unwrap());
                changed.text = req.text.clone();
                assert!(self.supervisor.submit_matter_followup(&changed).is_err());
                assert_eq!(read().unwrap(), receipt);
                assert_eq!(snapshot(), after);
            }
            if matches!(
                self.stop,
                Stop::SoloQuestion | Stop::SoloFinish | Stop::SoloSeries
            ) {
                if self.desktop_input {
                    desktop::standalone(self.supervisor, &plan,self.tray_actions);
                } else {
                    standalone::question(self.supervisor, &plan, &db, self.stop);
                }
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
            if matches!(self.stop, Stop::Followup | Stop::Images) {
                eprintln!(
                    "single initial user record, zero follow-up appends, unchanged checkpoint, no legacy claim"
                );
            }
            self.seen += 1;
            if matches!(
                self.stop,
                Stop::SoloFinish | Stop::SoloSeries | Stop::SoloEmpty
            ) {
                return Ok(());
            }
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

mod cold_queue;
mod desktop;
mod next_turn;
mod target;

async fn run_original(matter: bool, stop: Stop) {
    run_sample(matter, stop, None).await;
}

async fn run_sample(matter: bool, stop: Stop, cold: Option<bool>) {
    run_input(matter, stop, cold, false).await;
}

async fn run_input(matter: bool, stop: Stop, cold: Option<bool>, desktop_input: bool) {
    run_case(matter,stop,cold,desktop_input,false).await;
}

async fn run_case(
    matter: bool,
    stop: Stop,
    cold: Option<bool>,
    desktop_input: bool,
    tray_actions: bool,
) {
    exercise_native(matter, stop, cold, desktop_input, tray_actions, false).await;
}

async fn exercise_native(
    matter: bool,
    stop: Stop,
    cold: Option<bool>,
    desktop_input: bool,
    tray_actions: bool,
    change_effort: bool,
) {
    let advancing = matches!(
        stop,
        Stop::Next | Stop::Series | Stop::Finish | Stop::MatterPair
    );
    let finish = matches!(stop, Stop::SoloFinish | Stop::SoloSeries | Stop::SoloEmpty)
        || advancing
        || matches!(stop, Stop::Finish | Stop::Incomplete | Stop::RotateReply);
    let home = tempdir().unwrap();
    let root = home.path().join("isolated");
    let _catalog =
        peer_runtime::manifest::RuntimeInstanceStore::create_isolated_worker_root(&root).unwrap();
    let f = Fixture::at_root(home, &root);
    let supervisor = f.host.supervisor();
    if change_effort {
        effort::setup(&root);
    }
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
        if finish || matches!(CUT.get(), Cut::Repeat | Cut::LostReply) {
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
        if matches!(stop, Stop::SoloFinish | Stop::SoloSeries | Stop::SoloEmpty) {
            request.brief = "Verify the sample file exists.".into();
            std::fs::write(f.workspace.path().join("file"), "sample").unwrap();
        }
        let session = supervisor.spawn_session(request, true).unwrap();
        (session.session_id, session.plan_id)
    };
    supervisor.promote_queued(&f.scope, true).unwrap();
    let cancel = CancellationToken::new();
    if stop == Stop::Before {
        cancel.cancel();
    }
    let mut output = Observe {
        host: &f.host,
        change_effort,
        tray_actions,
        desktop_input,
        stop,
        supervisor,
        plan,
        cancel: cancel.clone(),
        seen: 0,
        recorded: None,
    };
    let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut model = if change_effort {
        effort::model()
    } else {
        mock_model("http://127.0.0.1:1")
    };
    if finish {
        let capture = requests.clone();
        model = model.with_fixture_stream(move |body| {
            capture
                .lock()
                .unwrap()
                .push(serde_json::from_slice::<Value>(body).unwrap());
            if stop == Stop::Incomplete {
                "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Partial result\"}}]}\n\n"
                    .into()
            } else {
                if stop == Stop::Series {
                    sse_text(&format!(
                        "The native conversation is running, part {}.",
                        capture.lock().unwrap().len()
                    ))
                } else {
                    sse_text("The native conversation is running.")
                }
            }
        });
    }
    let _series =
        (stop == Stop::SoloSeries).then(|| standalone::observe(&root, &f.scope, &session));
    let _interrupt = cold.filter(|_| matter).map(cold_queue::interrupt_b);
    let trace = (matter && finish && (!advancing || stop == Stop::Finish))
        .then(|| next_turn::observe(&root, &f.scope, &session));
    let result = f
        .host
        .run_promoted_session_with_output(
            &f.scope,
            &session,
            &model,
            None,
            &mut AutoAllowPermission,
            Some(&mut output),
            if finish { 8 } else { 1 },
            &cancel,
        )
        .await;
    if change_effort {
        assert!(
            result.is_ok(),
            "{:?}, started={} requests={}",
            result.as_ref().err(),
            output.seen,
            requests.lock().unwrap().len()
        );
        effort::verify(&requests.lock().unwrap(), matter);
    }
    assert!(supervisor.followup_episode(&session, 0).is_none());
    if tray_actions {
        assert_eq!(result.unwrap().status,"completed");
        desktop::check_actions(&output,&requests.lock().unwrap(),&session,&f.scope,matter);
        assert!(f.host.run_promoted_session_with_output(&f.scope,&session,&model,None,
            &mut AutoAllowPermission,Some(&mut output),8,&cancel).await.is_err());
        assert_eq!(requests.lock().unwrap().len(),3);
        return;
    }
    if let Some(confirmed) = cold {
        eprintln!(
            "exit={:?} requests={} started_events={}",
            result.as_ref().map(|v| (v.status, &v.stop)),
            requests.lock().unwrap().len(),
            output.seen
        );
        assert_eq!(result.err().unwrap().code, "worker_delivery_unconfirmed");
        assert_eq!(requests.lock().unwrap().len(), 1);
        assert_eq!(output.seen, 1);
        cold_queue::capture(&output, confirmed);
        let _ = f.workspace.keep();
        let _ = f._home.keep();
        return;
    }
    if matches!(stop, Stop::SoloFinish | Stop::SoloSeries) {
        eprintln!("solo outcome {:?}", result.as_ref().map(|out| out.status));
        if CUT.get() == Cut::DropIssued {
            assert_eq!(result.err().unwrap().code, "worker_delivery_unconfirmed");
            standalone::held(&output, &requests.lock().unwrap());
        } else {
            standalone::finished(&output, &requests.lock().unwrap());
            if CUT.get() == Cut::Repeat {
                assert_eq!(result.unwrap().status, "completed");
            } else {
                assert!(result.is_err())
            }
            assert!(
                supervisor
                    .promote_queued(&f.scope, true)
                    .map_or(true, |v| v.start.is_empty())
            );
            assert_eq!(standalone::run(&f, &session, &output.plan).await, (0, true));
            standalone::finished(&output, &requests.lock().unwrap());
        }
        return;
    }
    if stop == Stop::SoloEmpty {
        assert_eq!(result.unwrap().status, "completed");
        assert_eq!(
            supervisor.read_plan(&output.plan).unwrap()["delegationOrigin"]["phase"],
            "completed"
        );
        assert_eq!(requests.lock().unwrap().len(), 1);
        return;
    }
    if advancing && matches!(CUT.get(), Cut::LoseClaim | Cut::RotateClaim) {
        assert!(result.is_err());
        let retry = f
            .host
            .run_promoted_session_with_output(
                &f.scope,
                &session,
                &model,
                None,
                &mut AutoAllowPermission,
                Some(&mut output),
                8,
                &cancel,
            )
            .await;
        assert!(retry.is_err());
        next_turn::interrupted(&output, &requests.lock().unwrap());
    } else if advancing {
        let result = result.as_ref().unwrap();
        eprintln!(
            "outcome {} stop={:?} sources={}",
            result.status,
            result.stop,
            requests.lock().unwrap().len()
        );
        assert_eq!(result.status, "completed");
        let retry = f
            .host
            .run_promoted_session_with_output(
                &f.scope,
                &session,
                &model,
                None,
                &mut AutoAllowPermission,
                Some(&mut output),
                8,
                &cancel,
            )
            .await;
        assert!(retry.is_err());
        next_turn::finished(&output, &requests.lock().unwrap());
    }
    if let Some((_hook, phases)) = trace {
        use peer_protocol::ConversationExecutionPhase::{Active, Stopped};
        let outcome = result.as_ref().unwrap();
        eprintln!(
            "loop status={} turns={} stop={:?} requests={} failure={:?}",
            outcome.status,
            outcome.tool_calls,
            outcome.stop,
            requests.lock().unwrap().len(),
            outcome.failure_detail
        );
        if stop == Stop::Finish {
            assert_eq!(*phases.borrow(), [Active, Stopped]);
        } else {
            // A driver error exits before loop_finished, but still closes admission.
            assert_eq!(*phases.borrow(), [Stopped]);
        }
        if stop == Stop::RotateReply {
            assert_eq!(outcome.stop["error"], "worker_delivery_unconfirmed");
        }
        // Delegated execution stores the loop turn count in this field.
        assert_eq!(outcome.tool_calls, 1);
        if stop != Stop::Finish {
            next_turn::check_exit(&output, &requests.lock().unwrap(), outcome.status);
        }
        if stop == Stop::Finish {
            assert_eq!(outcome.content, "The native conversation is running.");
        }
    }
    if let Some((mut req, answer)) = output.recorded.take() {
        peer_store::matter::v10::evict_actor(&root);
        let read = supervisor.read_matter_followup(&req.origin.key).unwrap();
        assert_eq!(read.as_ref(), Some(&answer));
        req.origin.key.operation_id = "after-exit".into();
        assert!(supervisor.submit_matter_followup(&req).is_err());
        assert_eq!(
            supervisor.read_matter_followup(&req.origin.key).unwrap(),
            None
        );
        eprintln!(
            "original followup-1 unchanged after writer eviction, new operation after exit withheld"
        );
    }
    if finish {
        return;
    }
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

#[tokio::test]
async fn followup_profile_revoked_before_admission_leaves_no_operation() {
    run_original(true, Stop::Revoke).await;
}

#[tokio::test]
async fn active_matter_followup_preserves_complete_ordered_uploads() {
    run_original(true, Stop::Images).await;
}

fn current_revision(db: &rusqlite::Connection, matter: &str) -> String {
    db.query_row(
        "SELECT revision FROM matters WHERE matter_id=?",
        [matter],
        |r| r.get::<_, i64>(0),
    )
    .unwrap()
    .to_string()
}

fn image(id: &str, data: &str) -> peer_contract::delivery_receipt::FollowupImage {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use peer_contract::delivery_receipt::FollowupImage;
    use sha2::{Digest, Sha256};

    let bytes = STANDARD.decode(data).unwrap();
    FollowupImage {
        id: id.into(),
        name: "same.png".into(),
        kind: "image".into(),
        source_kind: "user_upload".into(),
        mime_type: "image/png".into(),
        size_bytes: bytes.len() as u32,
        sha256: format!("{:x}", Sha256::digest(&bytes)),
        data_url: format!("data:image/png;base64,{data}"),
    }
}

fn ordered_images() -> [peer_contract::delivery_receipt::FollowupImage; 2] {
    let a = image(
        "a",
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGPgMSgBAAD8ALHFwLIdAAAAAElFTkSuQmCC",
    );
    let b = image(
        "b",
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=",
    );
    [a, b]
}

fn images(
    supervisor: &SessionSupervisor,
    db: &rusqlite::Connection,
    first: &peer_contract::delivery_receipt::MatterFollowup,
) {
    use peer_contract::worker_delivery::{QueueListRequest, WorkerDeliveryTargetKind};
    use peer_protocol::delivery_receipt::followup_digest;
    let [a, b] = ordered_images();
    let k = &first.origin.key;
    let list = || {
        supervisor
            .list_worker_queue(
                &QueueListRequest {
                    workspace_id: k.workspace_id.clone(),
                    target_id: k.run_id.clone(),
                    target_kind: WorkerDeliveryTargetKind::MatterRun,
                },
                Some(&k.registration_id),
            )
            .unwrap()
    };
    for (operation, text, attachments) in [
        ("pure-image", "", vec![a.clone()]),
        ("mixed", "  image with text\n ", vec![b.clone()]),
        ("ordered", "  A then B ", vec![a.clone(), b.clone()]),
    ] {
        let before = list();
        let mut req = first.clone();
        req.origin.key.operation_id = operation.into();
        req.origin.input_instance = format!("draft-{operation}");
        req.origin.matter_revision = current_revision(db, &k.matter_id);
        req.text = text.into();
        req.attachments = attachments;
        req.origin.content_sha256 = followup_digest(&req.text, &req.attachments);
        for n in 0..4 {
            let mut bad = req.clone();
            match n {
                0 => {
                    bad.attachments.pop();
                }
                1 => bad.attachments[0].data_url = b.data_url.clone() + "AA==",
                2 => {
                    bad.attachments[0] = image("cut", "iVBORw0KGgoAAAAN");
                    bad.origin.content_sha256 = followup_digest(&bad.text, &bad.attachments);
                }
                _ => {
                    bad.attachments[0].sha256 = "0".repeat(64);
                    bad.origin.content_sha256 = followup_digest(&bad.text, &bad.attachments);
                }
            }
            assert!(supervisor.submit_matter_followup(&bad).is_err());
            assert_eq!(
                supervisor.read_matter_followup(&req.origin.key).unwrap(),
                None
            );
            assert_eq!(list(), before)
        }
        let ans = supervisor.submit_matter_followup(&req).unwrap();
        assert_eq!(
            supervisor
                .read_matter_followup(&req.origin.key)
                .unwrap()
                .unwrap(),
            ans
        );
        let view = list();
        assert!(view.state_revision > before.state_revision);
        assert_eq!(view.items.len(), before.items.len() + 1);
        let row = view.items.last().unwrap();
        assert_eq!(row.queue_id, operation);
        assert_eq!(row.version, 1);
        assert_eq!(row.full_text, text);
        assert_eq!(row.attachments.len(), req.attachments.len());
        for (saved, image) in row.attachments.iter().zip(&req.attachments) {
            assert_eq!(saved.id, image.id);
            assert_eq!(saved.name, image.name);
            assert_eq!(saved.data_url.as_ref(), Some(&image.data_url));
            assert_eq!(saved.size_bytes, Some(image.size_bytes.into()));
            assert!(saved.path.is_none());
        }
        eprintln!(
            "{operation} seq={} version={} state={:?} total={} images={}",
            row.seq,
            row.version,
            view.state_revision,
            view.items.len(),
            row.attachments.len()
        );
        if operation == "ordered" {
            req.attachments.reverse();
            req.origin.content_sha256 = followup_digest(&req.text, &req.attachments);
            assert!(matches!(
                supervisor.submit_matter_followup(&req),
                Err(peer_store::matter::MatterStoreError::OperationConflict)
            ));
            assert_eq!(list(), view)
        }
    }
}

#[tokio::test]
async fn followup_unknown_head_records_refusal_without_advancing_queue() {
    run_original(true, Stop::UnknownHead).await;
}
mod standalone;
