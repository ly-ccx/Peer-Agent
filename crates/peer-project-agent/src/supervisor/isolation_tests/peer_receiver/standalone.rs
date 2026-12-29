use super::*;
use crate::supervisor::standalone::Creation;
use peer_store::matter::MATTER_DATABASE;
fn fixture() -> Fixture {
    let home = tempdir().unwrap();
    let root = home.path().join("isolated");
    peer_runtime::manifest::RuntimeInstanceStore::create_isolated_worker_root(&root).unwrap();
    Fixture::at_root(home, &root)
}
fn create(f: &Fixture) -> Creation {
    let mut req = f.request("none", None, None);
    req.read_only = true;
    req.kind = "research".into();
    req.required_capabilities = vec!["local.file.read".into()];
    Creation::new(req)
}
fn counts(f: &Fixture, creation: &Creation) -> Vec<String> {
    let db = rusqlite::Connection::open_with_flags(
        f.host.supervisor().data_home.join(MATTER_DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let id = creation.operation.get().unwrap();
    assert_ne!(*id, creation.request.input_id);
    let rows=db.prepare("SELECT principal FROM control_operations WHERE scope=? AND operation_id=? AND state='committed' ORDER BY principal").unwrap().query_map([&f.scope,id],|row|row.get(0)).unwrap().collect::<Result<Vec<String>,_>>().unwrap();
    eprintln!("standalone {id} {rows:?}");
    rows
}
const READY: [&str; 2] = ["standalone-intent", "standalone-ready"];
const CLAIM: [&str; 3] = ["standalone-claim", "standalone-intent", "standalone-ready"];
pub(super) async fn run(f: &Fixture, session: &str, plan: &str) -> (usize, bool) {
    let cancel = CancellationToken::new();
    let mut observer = Observe {
        host: &f.host,
        change_effort: false,
        tray_actions: false,
        desktop_input: false,
        stop: Stop::During,
        supervisor: f.host.supervisor(),
        plan: plan.into(),
        seen: 0,
        recorded: None,
        cancel: cancel.clone(),
    };
    let model = mock_model("http://127.0.0.1:1")
        .with_fixture_stream(|_| panic!("no model before cancellation"));
    let result = f
        .host
        .run_promoted_session_with_output(
            &f.scope,
            session,
            &model,
            None,
            &mut AutoAllowPermission,
            Some(&mut observer),
            1,
            &cancel,
        )
        .await;
    eprintln!(
        "native starts {} error {:?}",
        observer.seen,
        result.as_ref().err()
    );
    (observer.seen, result.is_err())
}

#[tokio::test]
async fn one_creation_concurrent_selection_one_native_use() {
    let f = fixture();
    let s = f.host.supervisor();
    let c = create(&f);
    let original = s.create_session(&c, true, None).unwrap();
    let again = s.create_session(&c, true, None).unwrap();
    assert_eq!(original.session_id, again.session_id);
    assert_eq!(original.plan_id, again.plan_id);
    assert_eq!(counts(&f, &c), READY);
    let barrier = std::sync::Barrier::new(2);
    let start = || {
        barrier.wait();
        s.promote_queued(&f.scope, true).unwrap().start
    };
    let starts = std::thread::scope(|scope| {
        let other = scope.spawn(start);
        let mut own = start();
        own.extend(other.join().unwrap());
        own
    });
    assert_eq!(starts, [original.session_id.clone()]);
    assert_eq!(counts(&f, &c), CLAIM);
    let execute = || run(&f, &original.session_id, &original.plan_id);
    assert_eq!(execute().await.0, 1);
    let rows = counts(&f, &c);
    assert_eq!(
        rows,
        [
            "standalone-claim",
            "standalone-intent",
            "standalone-ready",
            "standalone-start",
            "worker-opening",
            "worker-opening-local",
            "worker-opening-use"
        ]
    );
    assert_eq!(execute().await, (0, true));
    assert_eq!(counts(&f, &c), rows);
}
#[tokio::test]
async fn lost_selection_or_binding_never_launches_again() {
    for cut in [Cut::LostSelection, Cut::DropStandalone] {
        let f = fixture();
        let s = f.host.supervisor();
        let c = create(&f);
        let item = s.create_session(&c, true, None).unwrap();
        CUT.set(cut);
        let interrupted = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = interrupted.clone();
        let home = s.data_home.clone();
        let _hook =
            peer_runtime::conversation_host::execution_fixture::install(move |phase, cid, _, _| {
                if phase == "before_standalone_bind" {
                    assert_eq!(cut, Cut::DropStandalone);
                    let store = ConversationStore::new(&home);
                    let execution = store.read_conversation_execution(cid).unwrap().unwrap();
                    assert_eq!(
                        execution.phase,
                        peer_protocol::ConversationExecutionPhase::Active
                    );
                    assert_eq!(
                        store
                            .fold_committed(
                                cid,
                                || 0,
                                |n, row, _| {
                                    if row["role"] == "user" {
                                        *n += 1;
                                    }
                                    Ok(())
                                }
                            )
                            .unwrap()
                            .0,
                        0
                    );
                    seen.set(seen.get() + 1);
                    eprintln!("interrupt active native before binding {cid}, no user input");
                    return Err(CapabilityError("worker_delivery_unconfirmed"));
                }
                Ok(())
            });
        let result = s.promote_queued(&f.scope, true);
        assert_eq!(result.is_err(), cut == Cut::LostSelection);
        assert_eq!(counts(&f, &c), CLAIM);
        let first = run(&f, &item.session_id, &item.plan_id).await;
        assert_eq!(first.0, 0);
        if cut == Cut::LostSelection {
            assert!(first.1)
        }
        assert_eq!(interrupted.get(), usize::from(cut == Cut::DropStandalone));
        CUT.set(Cut::None);
        assert!(
            s.promote_queued(&f.scope, true)
                .map_or(true, |v| v.start.is_empty())
        );
        assert_eq!(run(&f, &item.session_id, &item.plan_id).await, (0, true));
        assert_eq!(interrupted.get(), usize::from(cut == Cut::DropStandalone));
        let after = counts(&f, &c);
        if cut == Cut::LostSelection {
            assert_eq!(after, CLAIM)
        } else {
            assert_eq!(
                after,
                [
                    "standalone-claim",
                    "standalone-intent",
                    "standalone-ready",
                    "standalone-start"
                ]
            )
        }
    }
}

#[test]
fn unpublished_index_and_replaced_sources_are_not_claimed() {
    for cut in ["partial", "body", "index", "rotate", "archive"] {
        let f = fixture();
        let s = f.host.supervisor();
        let c = create(&f);
        if cut == "partial" {
            CUT.set(Cut::PartialPlan);
        }
        let created = s.create_session(&c, true, None);
        CUT.set(Cut::None);
        if cut == "partial" {
            assert!(created.is_err());
            assert!(s.create_session(&c, true, None).is_err());
            assert_eq!(counts(&f, &c), ["standalone-intent"]);
            assert!(
                s.promote_queued(&f.scope, true)
                    .map_or(true, |v| v.start.is_empty())
            );
            assert_eq!(counts(&f, &c), ["standalone-intent"]);
            continue;
        }
        let item = created.unwrap();
        let mut plan = s.read_plan(&item.plan_id).unwrap();
        match cut {
            "body" => {
                plan["goal"] = json!("replaced");
                s.save_plan_json(&plan).unwrap();
            }
            "index" => {
                let path = s.index_file();
                let raw = std::fs::read_to_string(&path).unwrap();
                std::fs::write(path, raw.replace(&item.plan_id, "different-plan")).unwrap();
            }
            "rotate" => {
                let catalog = peer_runtime::manifest::RuntimeInstanceStore::new(&s.data_home);
                let id =
                    plan["delegationOrigin"]["workerRuntimeSelection"]["binding"]["instanceId"]
                        .as_str()
                        .unwrap();
                catalog
                    .begin_login(id, catalog.list().unwrap().revision)
                    .unwrap();
            }
            "archive" => {
                s.profiles.archive(&f.scope).unwrap();
            }
            _ => unreachable!(),
        }
        assert!(
            s.promote_queued(&f.scope, true)
                .map_or(true, |v| v.start.is_empty()),
            "{cut}"
        );
        assert_eq!(counts(&f, &c), READY);
    }
}

#[tokio::test]
async fn standalone_question_keeps_its_own_ordered_first_answer() {
    run_original(false, Stop::SoloQuestion).await;
}

pub(super) fn question(s: &SessionSupervisor, plan: &Value, db: &rusqlite::Connection, stop: Stop) {
    use peer_contract::delivery_receipt::FollowupDecision;
    use peer_store::matter::v10::StandaloneQuestion;
    use sha2::{Digest, Sha256};
    let o = &plan["delegationOrigin"];
    let ws = o["workspaceId"].as_str().unwrap();
    let sid = o["sessionId"].as_str().unwrap();
    let host = peer_store::HostLeaseStore::new(&s.data_home)
        .inspect(ws)
        .unwrap()
        .unwrap();
    let mut q = StandaloneQuestion {
        workspace: ws.into(),
        session: sid.into(),
        operation: "solo-B".into(),
        input: "solo-editor".into(),
        draft_revision: 2,
        text: "  original question  \n".into(),
        attachments: ordered_images().to_vec(),
        writer: host.host_id,
        plan_digest: format!("{:x}", Sha256::digest(plan.to_string().as_bytes())),
    };
    let read = || s.read_standalone_followup(ws, sid, "solo-B").unwrap();
    assert!(read().is_none());
    let query = || {
        db.query_row("SELECT count(*),version,body_text,attachments_json FROM worker_deliveries WHERE scope=? AND target_kind='standalone_worker' AND target_id=? AND delivery_id='solo-B' AND delivery_status='queued' AND claim_owner IS NULL AND acked_turn_id IS NULL AND run_id IS NULL AND matter_id IS NULL",
        [ws,sid],|r|Ok((r.get::<_,usize>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?))).unwrap()
    };
    let stale = q.plan_digest.clone();
    q.plan_digest.clear();
    assert!(s.submit_standalone_followup(&q).is_err());
    assert!(read().is_none());
    q.plan_digest = stale;
    drop(s.submit_standalone_followup(&q).unwrap());
    let answer = read().unwrap();
    assert!(
        matches!(&answer,FollowupDecision::QueuedForNextTurn{delivery_id,version,seq,..} if delivery_id=="solo-B" && version=="1" && seq=="1")
    );
    let original = query();
    assert_eq!(
        original,
        (
            1,
            1,
            q.text.clone(),
            serde_json::to_string(&q.attachments).unwrap()
        )
    );
    use peer_contract::worker_delivery::{QueueListRequest, WorkerDeliveryTargetKind};
    let list = |bot: &str| {
        s.list_worker_queue(
            &QueueListRequest {
                workspace_id: ws.into(),
                target_kind: WorkerDeliveryTargetKind::StandaloneWorker,
                target_id: sid.into(),
            },
            Some(bot),
        )
    };
    assert!(list("different-registration").is_err());
    let view = list(
        o["workerRuntimeSelection"]["origin"]["bot"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(view.items.len(), 1);
    assert_eq!(view.state_revision, Some(3));
    let item = &view.items[0];
    assert_eq!(item.full_text, q.text);
    assert_eq!(item.version, 1);
    assert_eq!(item.queue_id, q.operation);
    assert_eq!(item.attachments.len(), 2);
    for (actual, original) in item.attachments.iter().zip(&q.attachments) {
        assert_eq!(actual.id, original.id);
        assert_eq!(actual.data_url.as_ref(), Some(&original.data_url));
    }
    assert_eq!(s.submit_standalone_followup(&q).unwrap(), answer);
    q.attachments.reverse();
    assert!(s.submit_standalone_followup(&q).is_err());
    if stop == Stop::SoloSeries {
        q.operation = "solo-C".into();
        q.input = "solo-editor-c".into();
        q.draft_revision = 3;
        q.text = THIRD.into();
        q.attachments.clear();
        let second = s.submit_standalone_followup(&q).unwrap();
        assert!(
            matches!(&second,FollowupDecision::QueuedForNextTurn{delivery_id,version,seq,..} if delivery_id=="solo-C" && version=="1" && seq=="2")
        );
        assert_eq!(
            s.read_standalone_followup(ws, sid, "solo-C").unwrap(),
            Some(second.clone())
        );
        assert_eq!(read().unwrap(), answer);
        assert_eq!(query(), original);
        pending_c(db, ws, sid);
        eprintln!("A running, B and C both queued, B={answer:?}, C={second:?}");
        return;
    }
    if stop != Stop::SoloQuestion {
        return;
    }
    let catalog = peer_runtime::manifest::RuntimeInstanceStore::new(&s.data_home);
    let id = o["workerRuntimeSelection"]["binding"]["instanceId"]
        .as_str()
        .unwrap();
    catalog
        .begin_login(id, catalog.list().unwrap().revision)
        .unwrap();
    q.operation = "solo-C".into();
    assert!(s.submit_standalone_followup(&q).is_err());
    assert_eq!(s.read_standalone_followup(ws, sid, "solo-C").unwrap(), None);
    assert_eq!(query(), original);
    assert_eq!(read(), Some(answer.clone()));
    eprintln!(
        "standalone {sid} {answer:?} exact text, two ordered images, no claim or ack, no replacement after rotation"
    );
}

#[tokio::test]
async fn incomplete_promotion_and_changed_running_plan_lose_the_launch() {
    for partial in [true, false] {
        let f = fixture();
        let s = f.host.supervisor();
        let c = create(&f);
        let item = s.create_session(&c, true, None).unwrap();
        if partial {
            CUT.set(Cut::PartialPlan);
        }
        let selected = s.promote_queued(&f.scope, true);
        CUT.set(Cut::None);
        assert_eq!(selected.is_err(), partial);
        assert_eq!(counts(&f, &c), CLAIM);
        if !partial {
            let mut plan = s.read_plan(&item.plan_id).unwrap();
            plan["title"] = json!("different after the claim");
            s.save_plan_json(&plan).unwrap();
        }
        assert_eq!(run(&f, &item.session_id, &item.plan_id).await, (0, true));
        assert_eq!(counts(&f, &c), CLAIM);
    }
}

#[tokio::test]
async fn completed_opening_cannot_settle_a_pending_question() {
    check(Cut::DropIssued).await;
}
async fn check(cut: Cut) {
    CUT.set(cut);
    run_original(false, Stop::SoloFinish).await;
    CUT.set(Cut::None);
}
#[tokio::test]
async fn normal_completion_accounts_for_ordered_question() {
    check(Cut::Repeat).await;
}
#[tokio::test]
async fn claim_lost_before_publish_does_not_restart() {
    check(Cut::LoseClaim).await;
}
#[tokio::test]
async fn stopped_before_start_retains_claim() {
    check(Cut::StopIssued).await;
}
#[tokio::test]
async fn revoked_before_start_retains_claim() {
    check(Cut::RotateClaim).await;
}
#[tokio::test]
async fn stop_after_consume_prevents_append() {
    check(Cut::StopConsumed).await;
}
#[tokio::test]
async fn missing_ack_never_releases_or_reissues_the_claim() {
    let calls = std::cell::Cell::new(0);
    let _hook =
        peer_runtime::conversation_host::execution_fixture::install(move |phase, _, _, _| {
            if phase == "before_opening_ack" {
                calls.set(calls.get() + 1);
                if calls.get() == 2 {
                    return Err(CapabilityError("worker_delivery_unconfirmed"));
                }
            }
            Ok(())
        });
    check(Cut::BeforeAck).await;
}
#[tokio::test]
async fn lost_append_result_is_only_read_back() {
    check(Cut::LostReply).await;
}

#[tokio::test]
async fn completed_opening_without_question_settles() {
    run_original(false, Stop::SoloEmpty).await;
}

pub(super) fn held(output: &Observe<'_>, requests: &[Value]) {
    let s = output.supervisor;
    let plan = s.read_plan(&output.plan).unwrap();
    let o = &plan["delegationOrigin"];
    let ws = o["workspaceId"].as_str().unwrap();
    let sid = o["sessionId"].as_str().unwrap();
    let cid = o["workerConversationId"].as_str().unwrap();
    let (users, _) = s
        .conversations
        .fold_committed(cid, Vec::new, |out, row, _| {
            if row["role"] == "user" {
                out.push(row.clone());
            }
            Ok(())
        })
        .unwrap();
    let answer = s.read_standalone_followup(ws, sid, "solo-B");
    let last: Vec<_> = requests
        .iter()
        .map(|r| {
            r["messages"]
                .as_array()
                .unwrap()
                .iter()
                .rev()
                .find(|m| m["role"] == "user")
                .unwrap()
        })
        .collect();
    let db = rusqlite::Connection::open_with_flags(
        s.data_home.join(MATTER_DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let row=db.query_row("SELECT delivery_status,version,body_text,attachments_json,claim_owner,acked_turn_id FROM worker_deliveries WHERE scope=? AND target_kind='standalone_worker' AND target_id=? AND delivery_id='solo-B'",[ws,sid],|r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,Option<String>>(4)?,r.get::<_,Option<String>>(5)?))).unwrap();
    eprintln!(
        "session={sid} cid={cid} phase={} starts={} users={} requests={} answer={answer:?} state={} version={} claim={:?} ack={:?}",
        o["phase"],
        output.seen,
        users.len(),
        requests.len(),
        row.0,
        row.1,
        row.4,
        row.5
    );
    assert_ne!(o["phase"], "completed");
    assert!(o["terminalEvent"].is_null());
    assert_eq!((output.seen, users.len(), last.len()), (1, 1, 1));
    assert!(
        last[0]["content"]
            .as_str()
            .unwrap()
            .contains("Verify the sample file exists.")
    );
    assert_eq!(
        row,
        (
            "queued".into(),
            1,
            "  original question  \n".into(),
            serde_json::to_string(&ordered_images()).unwrap(),
            None,
            None
        )
    );
    assert!(
        matches!(answer.unwrap(),Some(peer_contract::delivery_receipt::FollowupDecision::QueuedForNextTurn{delivery_id,version,seq,..}) if delivery_id=="solo-B" && version=="1" && seq=="1")
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM control_operations WHERE scope=? AND operation_id='solo-B'",
            [ws],
            |r| r.get::<_, usize>(0)
        )
        .unwrap(),
        1
    );
}

pub(super) fn finished(output: &Observe<'_>, requests: &[Value]) {
    let s = output.supervisor;
    let plan = s.read_plan(&output.plan).unwrap();
    let o = &plan["delegationOrigin"];
    let ws = o["workspaceId"].as_str().unwrap();
    let sid = o["sessionId"].as_str().unwrap();
    let cid = o["workerConversationId"].as_str().unwrap();
    let (users, _) = s
        .conversations
        .fold_committed(cid, Vec::new, |out, row, _| {
            if row["role"] == "user" {
                out.push(row.clone());
            }
            Ok(())
        })
        .unwrap();
    let answer = s.read_standalone_followup(ws, sid, "solo-B");
    let last: Vec<_> = requests
        .iter()
        .map(|r| {
            r["messages"]
                .as_array()
                .unwrap()
                .iter()
                .rev()
                .find(|m| m["role"] == "user")
                .unwrap()
        })
        .collect();
    let db = rusqlite::Connection::open_with_flags(
        s.data_home.join(MATTER_DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let row=db.query_row("SELECT delivery_status,version,body_text,attachments_json,claim_owner,acked_turn_id FROM worker_deliveries WHERE scope=? AND target_kind='standalone_worker' AND target_id=? AND delivery_id='solo-B'",[ws,sid],|r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,Option<String>>(4)?,r.get::<_,Option<String>>(5)?))).unwrap();
    eprintln!(
        "session={sid} cid={cid} phase={} started_events={} users={} requests={} answer={answer:?} state={} version={} claim={:?} ack={:?}",
        o["phase"],
        output.seen,
        users.len(),
        requests.len(),
        row.0,
        row.1,
        row.4,
        row.5
    );

    use base64::{Engine, engine::general_purpose::STANDARD};
    let success = CUT.get() == Cut::Repeat;
    let acknowledged = success || CUT.get() == Cut::LostReply;
    let appended = acknowledged || CUT.get() == Cut::BeforeAck;
    assert_eq!(row.2, "  original question  \n");
    assert_eq!(row.3, serde_json::to_string(&ordered_images()).unwrap());
    assert!(
        matches!(answer.unwrap(),Some(peer_contract::delivery_receipt::FollowupDecision::QueuedForNextTurn{delivery_id,version,seq,head_version,state_revision,queued}) if delivery_id=="solo-B" && version=="1" && seq=="1" && head_version=="2" && state_revision=="3" && queued==1)
    );
    let phases = |name: &str| {
        db.query_row("SELECT count(*) FROM control_operations WHERE scope=? AND subject_id=? AND principal=? AND state='committed'",[ws,sid,name],|r|r.get::<_,usize>(0)).unwrap()
    };
    eprintln!(
        "starts={} issues={} use={} receipt={}",
        phases("standalone-start"),
        phases("worker-opening"),
        phases("worker-opening-use"),
        phases("worker-opening-local")
    );
    let series = output.stop == Stop::SoloSeries;
    let extra = usize::from(series && success);
    if series {
        let c = s.read_standalone_followup(ws, sid, "solo-C").unwrap();
        assert!(
            matches!(&c,Some(peer_contract::delivery_receipt::FollowupDecision::QueuedForNextTurn{delivery_id,version,seq,head_version,state_revision,queued}) if delivery_id=="solo-C" && version=="1" && seq=="2" && head_version=="3" && state_revision=="4" && *queued==2)
        );
        if !success {
            pending_c(&db, ws, sid);
            eprintln!("blocked at B, C still unclaimed {c:?}");
        }
    }
    let queue = crate::supervisor::checkpoint::worker_store(&s.data_home)
        .require(
            ws,
            peer_store::matter::MatterQuery::scoped_standalone_queue(
                o["workerRuntimeSelection"]["origin"]["bot"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
                sid.to_owned(),
            ),
        )
        .unwrap();
    let mut expected = Vec::new();
    if !acknowledged {
        expected.push(("solo-B", 2))
    }
    if series && !success {
        expected.push(("solo-C", 1))
    }
    assert_eq!(
        queue
            .items
            .iter()
            .map(|r| (r.delivery_id.as_str(), r.version))
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(
        queue.slot.slot_phase == peer_store::matter::v11::ExecutionSlotPhase::Idle,
        success
    );
    eprintln!(
        "scoped projection revision={} phase={:?} items={expected:?}",
        queue.slot.state_revision, queue.slot.slot_phase
    );
    let starts = 1 + extra + usize::from(appended || CUT.get() == Cut::StopConsumed);
    assert_eq!(phases("standalone-start"), starts);
    assert_eq!(phases("worker-opening"), starts);
    assert_eq!(phases("worker-opening-use"), starts);
    assert_eq!(
        phases("worker-opening-local"),
        1 + extra + usize::from(acknowledged)
    );
    assert_eq!(phases("standalone-next"), 1 + extra);
    assert_eq!(users.len(), 1 + extra + usize::from(appended));
    assert_eq!(last.len(), 1 + extra + usize::from(success));
    assert_eq!(output.seen, 1 + extra + usize::from(success));
    assert_eq!(o["phase"] == "completed", success);
    if !success {
        assert!(o["terminalEvent"].is_null());
    }
    assert!(
        last[0]["content"]
            .as_str()
            .unwrap()
            .contains("Verify the sample file exists.")
    );
    if !acknowledged {
        assert_eq!(
            (row.0.as_str(), row.1, row.4.as_deref(), row.5.as_deref()),
            ("claimed", 2, Some("solo-B"), None)
        );
        if !appended {
            return;
        }
    } else {
        assert_eq!((row.0.as_str(), row.1, row.4), ("delivered", 3, None));
    }
    let issued:String=db.query_row("SELECT receipt_json FROM control_operations WHERE scope=? AND subject_id=? AND principal='worker-opening' AND operation_id='solo-B'",[ws,sid],|r|r.get(0)).unwrap();
    let cmd: Value = serde_json::from_str(&issued).unwrap();
    if acknowledged {
        assert_eq!(cmd["native"]["streamId"], row.5.unwrap());
    }
    let first:String=db.query_row("SELECT receipt_json FROM control_operations WHERE scope=? AND subject_id=? AND principal='worker-opening' AND operation_id NOT IN ('solo-B','solo-C')",[ws,sid],|r|r.get(0)).unwrap();
    let prior: Value = serde_json::from_str(&first).unwrap();
    assert_eq!(prior["message"], users[0]["id"]);
    assert_eq!(cmd["source"]["native"], prior["native"]);
    assert_eq!(cmd["native"]["conversationId"], cid);
    assert_eq!(prior["native"]["conversationId"], cid);
    assert_ne!(cmd["native"]["streamId"], prior["native"]["streamId"]);
    assert_ne!(cmd["attempt"], prior["attempt"]);
    assert_ne!(cmd["execution"], prior["execution"]);
    eprintln!(
        "{} {} -> solo-B {} receipt={acknowledged}",
        prior["operation"], prior["native"]["streamId"], cmd["native"]["streamId"]
    );
    assert_eq!(cmd["message"], users[1]["id"]);
    assert_eq!(users[1]["content"], row.2);
    let [a, b] = ordered_images();
    assert_eq!(users[1]["attachments"], json!([a, b]));
    for (i, original) in [a.clone(), b.clone()].iter().enumerate() {
        let decode = |s: &str| {
            STANDARD
                .decode(s.strip_prefix("data:image/png;base64,").unwrap())
                .unwrap()
        };
        let bytes = decode(users[1]["attachments"][i]["dataUrl"].as_str().unwrap());
        assert_eq!(bytes, decode(&original.data_url));
        eprintln!(
            "same.png {} {} bytes {}",
            original.id,
            bytes.len(),
            original.sha256
        );
    }
    if success && series {
        let third:String=db.query_row("SELECT receipt_json FROM control_operations WHERE scope=? AND subject_id=? AND principal='worker-opening' AND operation_id='solo-C'",[ws,sid],|r|r.get(0)).unwrap();
        let c: Value = serde_json::from_str(&third).unwrap();
        assert_eq!(c["source"]["native"], cmd["native"]);
        assert_eq!(c["source"]["prior"], "solo-B");
        assert_eq!(c["native"]["conversationId"], cid);
        assert_eq!(c["message"], users[2]["id"]);
        assert_eq!(users[2]["content"], THIRD);
        assert_eq!(last[2]["content"], THIRD);
        for past in [&cmd, &prior] {
            assert_ne!(c["native"]["streamId"], past["native"]["streamId"]);
            assert_ne!(c["attempt"], past["attempt"]);
            assert_ne!(c["execution"], past["execution"]);
        }
        assert!(db.prepare("SELECT 1 FROM worker_deliveries WHERE scope=? AND target_id=? AND seq=2 AND delivery_id='solo-C' AND delivery_status='delivered' AND version=3 AND acked_turn_id=? AND body_text=? AND target_epoch=2").unwrap().exists([ws,sid,c["native"]["streamId"].as_str().unwrap(),THIRD]).unwrap());
        eprintln!("solo-C {} acknowledged after B", c["native"]["streamId"]);
    }
    if success {
        assert_eq!(
            last[1]["content"],
            json!([{"type":"text","text":row.2},{"type":"image_url","image_url":{"url":a.data_url}},{"type":"image_url","image_url":{"url":b.data_url}}])
        );
    }
}

const THIRD: &str = "  last question C\n";
fn pending_c(db: &rusqlite::Connection, ws: &str, sid: &str) {
    assert!(db.prepare("SELECT 1 FROM worker_deliveries WHERE scope=? AND target_id=? AND target_kind='standalone_worker' AND seq=2 AND delivery_id='solo-C' AND version=1 AND delivery_status='queued' AND claim_owner IS NULL AND acked_turn_id IS NULL AND body_text=? AND attachments_json='[]'").unwrap().exists([ws,sid,THIRD]).unwrap());
    assert_eq!(db.query_row("SELECT count(*) FROM control_operations WHERE scope=? AND subject_id=? AND operation_id='solo-C'",[ws,sid],|r|r.get::<_,usize>(0)).unwrap(),1);
}

pub(super) fn observe(home: &std::path::Path, ws: &str, sid: &str) -> impl Drop + use<> {
    let db = rusqlite::Connection::open_with_flags(
        home.join(MATTER_DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let ws = ws.to_owned();
    let sid = sid.to_owned();
    let calls = std::cell::Cell::new(0);
    peer_runtime::conversation_host::execution_fixture::install(move |phase, _, _, _| {
        if phase == "before_opening_ack" {
            calls.set(calls.get() + 1);
        }
        if calls.get() == 2 && matches!(phase, "before_opening_ack" | "loop_finished" | "cleanup") {
            pending_c(&db, &ws, &sid);
            let status:String=db.query_row("SELECT delivery_status FROM worker_deliveries WHERE scope=? AND target_id=? AND delivery_id='solo-B' AND seq=1",[&ws,&sid],|r|r.get(0)).unwrap();
            eprintln!("B {phase} status={status}, C queued v1 without start or claim");
            if phase == "before_opening_ack" {
                assert_eq!(status, "claimed");
                if CUT.get() == Cut::BeforeAck {
                    return Err(CapabilityError("worker_delivery_unconfirmed"));
                }
            } else if CUT.get() == Cut::Repeat {
                assert_eq!(status, "delivered");
            }
        }
        Ok(())
    })
}
async fn series(cut: Cut) {
    CUT.set(cut);
    run_original(false, Stop::SoloSeries).await;
    CUT.set(Cut::None);
}
#[tokio::test]
async fn two_queued_questions_advance_one_per_native_exit() {
    series(Cut::Repeat).await
}
#[tokio::test]
async fn revoked_front_does_not_start_the_second_question() {
    series(Cut::RotateClaim).await
}
#[tokio::test]
async fn lost_front_claim_does_not_start_the_second_question() {
    series(Cut::LoseClaim).await
}
#[tokio::test]
async fn unknown_front_receipt_does_not_start_the_second_question() {
    series(Cut::BeforeAck).await
}
#[tokio::test]
async fn lost_front_reply_does_not_start_the_second_question() {
    series(Cut::LostReply).await
}
