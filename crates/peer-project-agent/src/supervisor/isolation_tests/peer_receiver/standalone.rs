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
        let result = s.promote_queued(&f.scope, true);
        assert_eq!(result.is_err(), cut == Cut::LostSelection);
        assert_eq!(counts(&f, &c), CLAIM);
        assert_eq!(run(&f, &item.session_id, &item.plan_id).await, (0, true));
        CUT.set(Cut::None);
        assert!(
            s.promote_queued(&f.scope, true)
                .map_or(true, |v| v.start.is_empty())
        );
        assert_eq!(run(&f, &item.session_id, &item.plan_id).await, (0, true));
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
