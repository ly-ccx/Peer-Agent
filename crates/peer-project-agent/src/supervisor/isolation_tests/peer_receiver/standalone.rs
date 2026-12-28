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
async fn run(f: &Fixture, session: &str, plan: &str) -> (usize, bool) {
    let cancel = CancellationToken::new();
    let mut observer = Observe {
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

pub(super) fn question(
    s: &SessionSupervisor,
    plan: &Value,
    db: &rusqlite::Connection,
    rotate: bool,
) {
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
    if !rotate {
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
    run_original(false, Stop::SoloFinish).await;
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
