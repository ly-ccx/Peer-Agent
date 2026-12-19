use super::*;
use crate::{
    NativeProjectHost,
    matter::{DetailPage, MatterService},
};
use std::sync::Arc;
use tempfile::TempDir;
const CREATE: &str = "project.wait.create";
const CANCEL: &str = "project.wait.cancel";
struct Fake(i64);
impl Clock for Fake {
    fn now_ms(&self) -> i64 {
        self.0
    }
}
struct Fixture {
    _data: TempDir,
    _repo: TempDir,
    host: Arc<NativeProjectHost>,
    ws: String,
    conversation: String,
}
impl Fixture {
    fn new() -> Self {
        let data = tempfile::tempdir().unwrap();
        crate::test_model::seed_injected_model(data.path());
        let repo = tempfile::tempdir().unwrap();
        let host = Arc::new(NativeProjectHost::new(data.path(), "wait-fixture", Some(1)).unwrap());
        let (record, profile) = host
            .bind_workspace(repo.path(), Some("Wait fixture"))
            .unwrap();
        let ws = record.workspace_id;
        host.ensure_lease(&ws).unwrap();
        let conversation = host.logical_main(&profile).unwrap();
        Self {
            _data: data,
            _repo: repo,
            host,
            ws,
            conversation,
        }
    }
    fn record(&self, event: &Value, id: &str, kind: &str, mut meta: Value) {
        use peer_store::matter::v10 as db;
        let bot = registration(self.home(), &self.ws).unwrap();
        let mut k = db::MatterKernelV10::open_live(self.home()).unwrap();
        let l = &self.conversation;
        let fence = db::Fence {
            workspace: &self.ws,
            owner: self.host.host_id(),
            generation: k
                .workspace_writer_state(&self.ws)
                .unwrap()
                .unwrap()
                .generation,
            now: chrono::Utc::now().timestamp_millis(),
        };
        let generation = k.foreground_head(&self.ws, &bot, l).unwrap().generation;
        let db::BackgroundClaim::New { attempt, turn } = k
            .claim_background(
                fence,
                &bot,
                l,
                generation,
                &[event["eventId"].as_str().unwrap().to_owned(), id.into()],
                &"a".repeat(64),
                None,
            )
            .unwrap()
        else {
            panic!()
        };
        let c = db::ForegroundExecution {
            fence,
            bot: &bot,
            logical: l,
            generation,
            attempt: &attempt,
            turn: &turn,
            lease_generation: 1,
        };
        meta["wakeEventIds"] = json!([event["eventId"]]);
        let record =
            json!({"id":turn,"turnId":turn,"kind":"agent_turn","role":"assistant","meta":meta});
        if kind == "agent_reply" {
            k.seal_foreground_reply(
                c,
                &json!({"role":"assistant","kind":"agent_reply","content":"fixture","meta":meta}),
            )
            .unwrap();
            k.finish_foreground_reply(c, &record, &[]).unwrap();
        } else {
            k.record_foreground_execution(c, &record, &[]).unwrap();
            k.end_background(
                c,
                if kind == "agent_turn"
                    && meta["errorCode"].is_null()
                    && meta["diagnosticTiming"]["outcome"] == "done"
                {
                    db::BackgroundEnd::Silent
                } else {
                    db::BackgroundEnd::Undispatched
                },
            )
            .unwrap();
        }
    }
    fn home(&self) -> &Path {
        self.host.data_home()
    }
    fn run(&self, method: &str, p: &Value, ms: i64) -> Reply {
        command(self.home(), &self.ws, "owner", method, p, &Fake(ms))
    }
    fn wait(&self, id: &str) -> EventWait {
        store(self.home())
            .read(&self.ws, |tx| tx.unwrap().wait(id))
            .unwrap()
    }
    fn wakes(&self) -> Vec<Value> {
        store(self.home())
            .read(&self.ws, |tx| tx.unwrap().bot_wakes())
            .unwrap()
    }
    fn row_counts(&self) -> (u64, u64) {
        rusqlite::Connection::open(self.home().join(peer_store::matter::MATTER_DATABASE)).unwrap().query_row(
            "SELECT (SELECT count(*) FROM event_waits), (SELECT count(*) FROM control_operations)",[],|r|Ok((r.get(0)?,r.get(1)?))).unwrap()
    }
    fn timer(&self, op: &str) -> Value {
        json!({"operationId":op,"kind":"timer_once","deadlineAt":iso(2000)})
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.host.close();
    }
}
#[test]
fn adr160_deadline_equality_races_cancel_and_restart_without_duplicate_wakes() {
    let f = Fixture::new();
    let request = f.timer("start");
    let receipt = f.run(CREATE, &request, 1000).unwrap();
    let id = receipt["wait"]["waitId"].as_str().unwrap();
    assert_eq!(
        recovery::reconcile(f.home(), &f.ws, true, &Fake(1999)).unwrap(),
        Some(2000)
    );
    assert!(f.wakes().is_empty());
    let cancel = json!({"operationId":"cancel","waitId":id,"expectedVersion":1});
    std::thread::scope(|s| {
        s.spawn(|| {
            let v = f.run(CANCEL, &cancel, 2000);
            match v {
                Ok(r) => assert_eq!(r["wait"]["status"], "expired"),
                Err(e) => assert_eq!(e["code"], "VERSION_CONFLICT"),
            }
        });
        s.spawn(|| recovery::reconcile(f.home(), &f.ws, true, &Fake(2000)).unwrap());
    });
    let w = f.wait(id);
    assert_eq!(w.version, 2);
    assert_eq!(w.status, "expired");
    assert_eq!(w.outcome_json.unwrap()["reason"], "timer_elapsed");
    assert_eq!(f.wakes().len(), 1);
    assert_eq!(
        f.run(CREATE, &request, 2500).unwrap()["wait"],
        receipt["wait"]
    );
    assert_eq!(
        f.run(
            CREATE,
            &json!({"operationId":"start","kind":"timer_once","by":iso(5000)}),
            2500
        )
        .unwrap_err()["code"],
        "IDEMPOTENCY_CONFLICT"
    );
    let event = f.wakes().pop().unwrap();
    f.host
        .inbox()
        .append(&f.ws, std::slice::from_ref(&event))
        .unwrap();
    assert!(recovery::dispatch(&f.host, &f.ws).unwrap());
    assert_eq!(f.host.inbox().list_recent(&f.ws, 10).len(), 1);
    f.record(
        &event,
        "turn-w",
        "agent_turn",
        json!({"diagnosticTiming":{"outcome":"done"}}),
    );
    assert!(!recovery::dispatch(&f.host, &f.ws).unwrap());
    assert!(f.wakes().is_empty());
    let mut batch = vec![event];
    recovery::recheck(f.home(), &f.ws, &f.conversation, &mut batch).unwrap();
    assert!(batch.is_empty());
}
#[test]
fn adr160_parent_revision_history_cancellation_and_suppression() {
    let f = Fixture::new();
    let service = MatterService::new(f.home());
    let brief =
        serde_json::from_value(json!({"title":"Test","goal":"Wait","doneMeans":"Done"})).unwrap();
    let doc = service.create_user(&f.ws, "seed", brief).unwrap();
    let id = doc.receipt["matterId"].as_str().unwrap();
    let mut p = f.timer("a");
    p["matterId"] = "#1".into();
    p["revision"] = 1.into();
    let one = f.run(CREATE, &p, 1000).unwrap();
    assert_eq!(one["matterRevision"], 2);
    p["operationId"] = "b".into();
    assert_eq!(
        f.run(CREATE, &p, 1000).unwrap_err()["code"],
        "VERSION_CONFLICT"
    );
    p["revision"] = 2.into();
    p["deadlineAt"] = iso(5000).into();
    f.run(CREATE, &p, 1000).unwrap();
    let armed = || {
        store(f.home())
            .read(&f.ws, |r| r.unwrap().armed_wait_count(id))
            .unwrap()
    };
    assert_eq!(armed(), 2);
    let detail = || service.get(&f.ws, id, &DetailPage::default()).unwrap()["matter"].clone();
    assert_eq!(detail()["status"], "pending");
    assert_eq!(detail()["waitLinks"].as_array().unwrap().len(), 2);
    assert!(detail()["waitLinks"][0].get("url").is_none());
    recovery::reconcile(f.home(), &f.ws, true, &Fake(2000)).unwrap();
    let db =
        rusqlite::Connection::open(f.home().join(peer_store::matter::MATTER_DATABASE)).unwrap();
    let notices = || {
        db.query_row("SELECT count(*) FROM timeline_outbox WHERE entity_kind='wait' AND payload_json->>'status'='expired' AND payload_json->>'matterId'=?",[id],|r|r.get::<_,u64>(0)).unwrap()
    };
    assert_eq!(notices(), 1);
    assert_eq!(
        db.query_row("SELECT count(*) FROM matter_runs", [], |r| r
            .get::<_, u64>(0))
            .unwrap(),
        0
    );
    assert!(f.wakes().is_empty());
    assert_eq!(detail()["revision"], 4);
    service
        .cancel(
            &f.ws,
            "close",
            id,
            MatterVersions {
                revision: 4,
                brief_revision: None,
            },
            "stop",
        )
        .unwrap();
    assert_eq!(armed(), 0);
    let history = detail();
    assert_eq!(history["waitLinks"][0]["state"], "cancelled");
    assert_eq!(history["waitLinks"][1]["state"], "expired");
    assert_eq!(notices(), 0);
    assert!(f.wakes().is_empty());
}
#[test]
fn adr160_refuse_pid_and_require_exact_generation() {
    let f = Fixture::new();
    let mut p = json!({"operationId":"proc","kind":"process_exit","filterJson":{"pid":1}});
    assert_eq!(f.run(CREATE, &p, 1).unwrap_err()["code"], "INVALID_INPUT");
    p["filterJson"] = json!({"processRef":"managed-run","runId":"run","attemptId":"a"});
    assert_eq!(
        f.run(CREATE, &p, 1).unwrap_err()["code"],
        "SOURCE_UNAVAILABLE"
    );
    let first = process::started(f.home(), &f.ws, "run", "a");
    let wait = f.run(CREATE, &p, 1).unwrap();
    let second = process::started(f.home(), &f.ws, "run", "b");
    second(true);
    let id = wait["wait"]["waitId"].as_str().unwrap();
    assert_eq!(f.wait(id).status, "armed");
    first(true);
    assert_eq!(f.wait(id).status, "fired");
    assert_eq!(f.wakes().len(), 1);
    let lost = process::started(f.home(), &f.ws, "run", "a");
    p["operationId"] = "lost".into();
    let unknown = f.run(CREATE, &p, 1).unwrap();
    lost(false);
    assert_eq!(
        f.wait(unknown["wait"]["waitId"].as_str().unwrap()).status,
        "failed"
    );
    assert_eq!(f.wakes().len(), 1);
}
#[test]
fn adr160_reject_invalid_and_repeated_timer_inputs() {
    let f = Fixture::new();
    for (key, value) in [
        ("once", json!(false)),
        ("deadlineAt", json!("2027-01-01T00:00:00")),
        ("deadlineAt", json!(iso(1000))),
        ("filterJson", json!({"interval":5000})),
        ("revision", json!(1)),
    ] {
        let mut p = f.timer("invalid");
        p[key] = value;
        assert_eq!(
            f.run(CREATE, &p, 1000).unwrap_err()["code"],
            "INVALID_INPUT"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn adr160_real_loopback_signed_push_and_exact_github_recovery() {
    use peer_runtime::{CancellationToken, credentials::HelperClient};
    use std::{
        os::unix::fs::PermissionsExt,
        process::Command,
        sync::atomic::{AtomicUsize, Ordering},
        time::Duration,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let f = Fixture::new();
    for args in [
        &["init", "-q"][..],
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/demo/core.git",
        ],
    ] {
        assert!(
            Command::new("git")
                .current_dir(f._repo.path())
                .args(args)
                .status()
                .unwrap()
                .success()
        )
    }
    let helper = f.home().join("fixture-helper");
    std::fs::write(&helper,"#!/bin/sh\ncat >/dev/null\nprintf '{\"version\":1,\"ok\":true,\"data\":{\"secret\":\"%032d\"}}' 0 | tr '0' 'q'\n").unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let phase = Arc::new(AtomicUsize::new(0));
    let probes = calls.clone();
    let state = phase.clone();
    let repo = github::Repository {
        name: "demo/core".into(),
        id: 42,
        git_binding: json!({"repoRoot":f._repo.path(),"repoCommonDir":f._repo.path().join(".git").canonicalize().unwrap()}),
        read: Arc::new(move |url| {
            probes.fetch_add(1, Ordering::Relaxed);
            let n = state.load(Ordering::Relaxed);
            let head = if n < 2 { "a" } else { "b" }.repeat(40);
            let object = if url.ends_with("/pulls/21") {
                json!({"id":7,"number":21,"head":{"sha":head},"base":{"repo":{"id":42,"full_name":"demo/core"}},"merged":n==5,"state":if n==5{"closed"}else{"open"},"mergeable":true})
            } else {
                assert!(url.ends_with("/actions/runs/9/attempts/1"));
                json!({"id":9,"run_attempt":if n==6{2}else{1},"workflow_id":if n==7{99}else{8},"head_sha":head,"repository":{"id":42},"head_repository":{"id":if n==8{13}else{42}},"status":if n>=5{"completed"}else{"in_progress"},"conclusion":"success"})
            };
            let checks = vec![
                github::Check {
                    name: "test".into(),
                    head: head.clone(),
                    attempt: 1,
                    conclusion: Some("failure".into()),
                },
                github::Check {
                    name: "build".into(),
                    head: if n == 3 { "a".repeat(40) } else { head },
                    attempt: 1,
                    conclusion: (!matches!(n, 1 | 2)).then(|| "success".into()),
                },
            ];
            Some(github::Snapshot {
                object,
                checks,
                status: 200,
                truncated: false,
                requested_url: url.into(),
                final_url: url.into(),
                content_type: "application/json".into(),
                latest_comment: 1,
                latest_review: 1,
            })
        }),
    };
    let cancel = CancellationToken::new();
    let addr = webhook::listen(
        webhook::Registration {
            host: f.host.clone(),
            workspace: f.ws.clone(),
            source_id: "github".into(),
            generation: uuid::Uuid::new_v4(),
            helper: Arc::new(HelperClient::new(&helper, f.home(), Duration::from_secs(2)).unwrap()),
            github: Some(Arc::new(repo)),
        },
        cancel.clone(),
    )
    .await
    .unwrap();
    let create = |op: &str, events: &str| {
        f.run(
            CREATE,
            &json!({"kind":"pr","repo":"demo/core","pr":21,"events":events,"operationId":op}),
            1000,
        )
        .unwrap()["wait"]["waitId"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    for name in ["demo/fork", "other/core"] {
        assert_eq!(f.run(CREATE,&json!({"kind":"pr","repo":name,"pr":21,"events":"merged","operationId":"wrong-repo"}),1000).unwrap_err()["code"],"SOURCE_UNAVAILABLE");
    }
    let ci = create("ci", "ci_completed");
    let merge = create("merge", "merged,closed");
    let mut sample = f.wait(&merge);
    sample.filter_json["events"] = json!(["conflict", "comment", "review"]);
    let filter = sample.filter_json.clone();
    let mut next = sample.cursor.clone();
    next["mergeable"] = Value::Null;
    assert!(github::advance(&mut sample, filter.clone(), next.clone()).is_none());
    next["mergeable"] = false.into();
    assert_eq!(
        github::advance(&mut sample, filter.clone(), next.clone()).unwrap()["reason"],
        "conflict"
    );
    for field in ["review", "comment"] {
        next[field] = 2.into();
        assert_eq!(
            github::advance(&mut sample, filter.clone(), next.clone()).unwrap()["reason"],
            field
        );
        assert!(github::advance(&mut sample, filter.clone(), next.clone()).is_none());
    }
    let watch = |op: &str| {
        f.run(CREATE,&json!({"kind":"workflow_run","repo":"demo/core","runId":"9","attempt":1,"operationId":op}),1000)
    };
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    for n in 0..4 {
        phase.store(n, Ordering::Relaxed);
        recovery::reconcile(f.home(), &f.ws, true, &HostClock).unwrap();
        assert_eq!(f.wait(&ci).status, "armed");
    }
    phase.store(4, Ordering::Relaxed);
    let post = |delivery: &'static str| async move {
        let body = r#"{"repository":{"id":42},"action":"completed"}"#;
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let request = format!(
            "POST / HTTP/1.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-GitHub-Delivery: {delivery}\r\nX-GitHub-Event: check_run\r\nX-Hub-Signature-256: sha256=a61c07760eb9f3d392b29267ba4ae363bc3390a57cdc0976d3c457db26f25f9d\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).await.unwrap();
        reply
    };
    let fault =
        rusqlite::Connection::open(f.home().join(peer_store::matter::MATTER_DATABASE)).unwrap();
    // Cause a PK conflict inside terminal delivery without changing the signed schema.
    fault.execute("INSERT INTO bot_wait_outbox SELECT wait_id,scope,conversation_id,'fault','suppressed','{}' FROM event_waits WHERE wait_id=?", [&ci]).unwrap();
    assert!(post("delivery").await.starts_with("HTTP/1.1 400"));
    assert_eq!(f.wait(&ci).status, "armed");
    assert!(f.wakes().is_empty());
    fault
        .execute("DELETE FROM bot_wait_outbox WHERE event_id='fault'", [])
        .unwrap();
    drop(fault);
    assert!(post("delivery").await.starts_with("HTTP/1.1 204"));
    assert_eq!(f.wait(&ci).status, "fired");
    assert_eq!(f.wait(&ci).filter_json["headSha"], "b".repeat(40));
    let again = create("retry", "ci_completed");
    let run = watch("run").unwrap()["wait"]["waitId"]
        .as_str()
        .unwrap()
        .to_owned();
    phase.store(5, Ordering::Relaxed);
    let before = calls.load(Ordering::Relaxed);
    for id in ["delivery", "changed-id"] {
        assert!(post(id).await.starts_with("HTTP/1.1 204"));
    }
    assert_eq!(calls.load(Ordering::Relaxed), before);
    assert_eq!(f.wait(&merge).status, "armed");
    phase.store(7, Ordering::Relaxed);
    recovery::reconcile(f.home(), &f.ws, true, &HostClock).unwrap();
    assert_eq!(f.wait(&run).status, "armed");
    for n in [6, 8] {
        phase.store(n, Ordering::Relaxed);
        assert_eq!(watch("wrong").unwrap_err()["code"], "SOURCE_UNAVAILABLE");
    }
    phase.store(5, Ordering::Relaxed);
    recovery::reconcile(f.home(), &f.ws, true, &HostClock).unwrap();
    assert_eq!(f.wait(&run).status, "fired");
    assert_eq!(f.wait(&merge).outcome_json.unwrap()["reason"], "merged");
    assert_eq!(f.wait(&again).status, "armed");
    assert_eq!(watch("terminal").unwrap_err()["code"], "ALREADY_TERMINAL");
    assert_eq!(f.wakes().len(), 3);
    let raw = std::fs::read(f.home().join(peer_store::matter::MATTER_DATABASE)).unwrap();
    assert!(!raw.windows(32).any(|w| w == [b'q'; 32]));
    assert!(!raw.windows(14).any(|w| w == br#""repository":{"#));
    cancel.cancel();
}

#[tokio::test]
async fn adr160_host_only_runs_model_once_for_a_due_wait() {
    use crate::test_model::{mock_model, sse_text, start_mock_server};
    let f = Fixture::new();
    let server = start_mock_server(vec![Box::new(|_| sse_text("Wait processed"))]);
    let model = mock_model(&server.endpoint);
    let cancel = peer_runtime::CancellationToken::new();
    let tick = || f.host.tick_foreground(&f.ws, &model, json!({}), &cancel);
    f.run(CREATE, &f.timer("model"), 1000).unwrap();
    recovery::reconcile(f.home(), &f.ws, true, &Fake(1999)).unwrap();
    assert!(!recovery::dispatch(&f.host, &f.ws).unwrap());
    assert!(tick().await.unwrap().last_turn.is_none());
    assert!(server.requests.lock().unwrap().is_empty());
    recovery::reconcile(f.home(), &f.ws, true, &Fake(2000)).unwrap();
    assert!(recovery::dispatch(&f.host, &f.ws).unwrap());
    let event = f.wakes().pop().unwrap();
    assert!(tick().await.unwrap().last_turn.is_some());
    assert!(f.wakes().is_empty());
    assert!(!recovery::dispatch(&f.host, &f.ws).unwrap());
    f.host.inbox().append(&f.ws, &[event]).unwrap();
    assert!(tick().await.unwrap().last_turn.is_none());
    let requests = server.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0]["messages"]
            .to_string()
            .contains("timer_elapsed")
    );
}

#[test]
fn adr160_failed_and_stopped_turns_are_not_bot_wait_receipts() {
    for success in ["agent_reply", "agent_turn"] {
        let f = Fixture::new();
        f.run(CREATE, &f.timer("wake"), 1000).unwrap();
        recovery::reconcile(f.home(), &f.ws, true, &Fake(2000)).unwrap();
        let event = f.wakes().pop().unwrap();
        let db =
            rusqlite::Connection::open(f.home().join(peer_store::matter::MATTER_DATABASE)).unwrap();
        let state = || {
            db.query_row(
                "SELECT state FROM bot_wait_outbox WHERE event_id=?1",
                [event["eventId"].as_str().unwrap()],
                |r| r.get::<_, String>(0),
            )
            .unwrap()
        };
        let append = |id: &str, kind: &str, meta: Value| f.record(&event, id, kind, meta);
        let mut batch = vec![event.clone()];
        for (id, kind, meta) in [
            (
                "error",
                "agent_turn",
                json!({"diagnosticTiming":{"outcome":"error"}}),
            ),
            (
                "stopped",
                "agent_turn",
                json!({"diagnosticTiming":{"outcome":"stopped"}}),
            ),
            (
                "cancel",
                "agent_turn",
                json!({"diagnosticTiming":{"outcome":"stopped"},"errorCode":"CANCELLED"}),
            ),
            ("legacy", "agent_turn", json!({"errorCode":"unavailable"})),
            ("card", "system_card", json!({})),
        ] {
            append(id, kind, meta);
            assert!(recovery::dispatch(&f.host, &f.ws).unwrap(), "{id}");
            assert_eq!(state(), "dispatched");
            recovery::recheck(f.home(), &f.ws, &f.conversation, &mut batch).unwrap();
            assert_eq!(state(), "dispatched");
            assert_eq!(batch, std::slice::from_ref(&event));
        }
        append(
            "success",
            success,
            json!({"diagnosticTiming":{"outcome":"done"}}),
        );
        if success == "agent_reply" {
            assert!(!recovery::dispatch(&f.host, &f.ws).unwrap());
            assert_eq!(state(), "settled");
        }
        recovery::recheck(f.home(), &f.ws, &f.conversation, &mut batch).unwrap();
        assert!(batch.is_empty());
        assert_eq!(state(), "settled");
        assert!(!recovery::dispatch(&f.host, &f.ws).unwrap());
    }
}

#[test]
fn adr160_terminal_cancel_checks_version_before_status_without_recording_rejection() {
    let f = Fixture::new();
    let wait = f.run(CREATE, &f.timer("once"), 1000).unwrap();
    let handle = format!("wait:{}", wait["wait"]["waitId"].as_str().unwrap());
    let cancel = |op: &str, version: u64| {
        f.run(
            CANCEL,
            &json!({"operationId":op,"waitId":handle,"expectedVersion":version}),
            1500,
        )
    };
    let done = cancel("first", 1).unwrap();
    assert_eq!(done["wait"]["status"], "cancelled");
    assert_eq!(done["wait"]["version"], 2);
    assert_eq!(cancel("first", 1).unwrap()["replayed"], true);
    let before = f.row_counts();
    for (expected, code) in [(1, "VERSION_CONFLICT"), (2, "ALREADY_TERMINAL")] {
        let err = cancel("again", expected).unwrap_err();
        assert_eq!(err["code"], code);
        assert_eq!(err["details"]["currentVersion"], 2);
        assert_eq!(err["details"]["handle"], handle);
        if expected == 2 {
            assert_eq!(err["details"]["status"], "cancelled");
        }
        assert_eq!(f.row_counts(), before);
    }
}

#[test]
fn adr160_terminal_matter_checks_revision_before_status_and_rolls_back_wait() {
    let f = Fixture::new();
    let service = MatterService::new(f.home());
    let brief =
        serde_json::from_value(json!({"title":"Test","goal":"Wait","doneMeans":"Done"})).unwrap();
    let doc = service.create_user(&f.ws, "seed", brief).unwrap();
    let id = doc.receipt["matterId"].as_str().unwrap();
    service
        .cancel(
            &f.ws,
            "close",
            id,
            MatterVersions {
                revision: 1,
                brief_revision: None,
            },
            "stop",
        )
        .unwrap();
    let current = service.get(&f.ws, id, &DetailPage::default()).unwrap()["matter"]["revision"]
        .as_u64()
        .unwrap();
    let mut request = f.timer("later");
    request["matterId"] = "#1".into();
    let before = f.row_counts();
    for (revision, code) in [
        (current - 1, "VERSION_CONFLICT"),
        (current, "ALREADY_TERMINAL"),
    ] {
        request["revision"] = revision.into();
        let err = f.run(CREATE, &request, 1000).unwrap_err();
        assert_eq!(err["code"], code);
        assert_eq!(err["details"]["handle"], "#1");
        if revision == current {
            assert_eq!(err["details"]["status"], "cancelled");
        } else {
            assert_eq!(err["details"]["currentVersion"], current);
        }
        assert_eq!(f.row_counts(), before);
    }
}

#[tokio::test]
async fn quiet_wait_turn_records_summary_without_reply() {
    use crate::test_model::{mock_model, sse_text, start_mock_server};
    let f = Fixture::new();
    let server = start_mock_server(vec![Box::new(|_| sse_text("NO_REPLY"))]);
    f.run(CREATE, &f.timer("quiet"), 1000).unwrap();
    recovery::reconcile(f.home(), &f.ws, true, &Fake(2000)).unwrap();
    assert!(recovery::dispatch(&f.host, &f.ws).unwrap());
    f.host
        .tick_foreground(
            &f.ws,
            &mock_model(&server.endpoint),
            json!({}),
            &peer_runtime::CancellationToken::new(),
        )
        .await
        .unwrap();
    let visible = f
        .host
        .directory()
        .read_interactions(&f.ws, 50, None)
        .unwrap();
    assert!(
        !visible
            .messages
            .iter()
            .any(|r| r["kind"] == "agent_reply" || r["kind"] == "agent_turn")
    );
    let rows = peer_store::matter::v10::MatterKernelV10::open_live(f.home())
        .unwrap()
        .quiet_background_turns(
            &f.ws,
            &registration(f.home(), &f.ws).unwrap(),
            &f.conversation,
        )
        .unwrap();
    let turn = rows.iter().find(|r| r["kind"] == "agent_turn").unwrap();
    assert_eq!(turn["quietSummary"]["triggerKind"], "event_wait");
}

#[test]
fn paused_workspace_unbound_wait_is_independent_of_bound_deadline() {
    use peer_store::matter::v10::{Fence, MatterKernelV10, Operation, Run, WorkspaceMode};
    let f = Fixture::new();
    let w = &f.ws;
    let mut k = MatterKernelV10::open_live(f.home()).unwrap();
    let bot = registration(f.home(), w).unwrap();
    let logical = k.logical_for_bot(w, &bot).unwrap().unwrap();
    let writer = k.workspace_writer_state(w).unwrap().unwrap();
    let now = chrono::Utc::now().timestamp_millis();
    let fence = Fence {
        workspace: w,
        owner: f.host.host_id(),
        generation: writer.generation,
        now,
    };
    k.initialize_run(
        Operation { fence, key: "seed" },
        &logical,
        Run {
            matter: "task",
            run: "r",
            epoch: 0,
            version: 1,
        },
        "s",
        &json!({"deliveryContract":"code_patch","executionMode":"write","isolation":"worktree"}),
        10000,
    )
    .unwrap();
    let mut request = f.timer("bound");
    request["matterId"] = "#1".into();
    request["revision"] = 1.into();
    let bound = f.run(CREATE, &request, 1000).unwrap();
    let id = bound["wait"]["waitId"].as_str().unwrap();
    let paused = k
        .set_workspace_mode(
            w,
            f.host.host_id(),
            writer.generation,
            now,
            WorkspaceMode::Paused,
        )
        .unwrap();
    let plain = f.run(CREATE, &f.timer("plain"), 1000).unwrap();
    assert!(
        f.run(
            CANCEL,
            &json!({"operationId":"blocked","waitId":id,"expectedVersion":1}),
            1500
        )
        .is_err()
    );
    recovery::reconcile(f.home(), w, true, &Fake(2000)).unwrap();
    assert_eq!(f.wait(id).status, "armed");
    assert_eq!(
        f.wait(plain["wait"]["waitId"].as_str().unwrap()).status,
        "expired"
    );
    assert_eq!(f.wakes().len(), 1);
    assert_eq!(
        paused.projection_seq,
        k.workspace_writer_state(w).unwrap().unwrap().projection_seq
    );
    let db =
        rusqlite::Connection::open(f.home().join(peer_store::matter::MATTER_DATABASE)).unwrap();
    let notices = || {
        db.query_row(
            "SELECT count(*) FROM worker_mailbox WHERE kind='notice'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
    };
    assert_eq!(notices(), 0);
    k.set_workspace_mode(
        w,
        f.host.host_id(),
        paused.generation,
        now,
        WorkspaceMode::Active,
    )
    .unwrap();
    recovery::reconcile(f.home(), w, true, &Fake(3000)).unwrap();
    recovery::reconcile(f.home(), w, true, &Fake(4000)).unwrap();
    assert_eq!(notices(), 1);
    assert_eq!(f.wait(id).status, "expired");
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM timeline_outbox WHERE entity_kind='wait'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[test]
fn bound_deadline_notifies_only_the_current_run_once() {
    for state in ["running", "waiting"] {
        let f = Fixture::new();
        let service = MatterService::new(f.home());
        let created = service
            .create_user(
                &f.ws,
                "open",
                serde_json::from_value(
                    json!({"title":"Bound","goal":"Observe","doneMeans":"Done"}),
                )
                .unwrap(),
            )
            .unwrap();
        let id = created.receipt["matterId"].as_str().unwrap();
        let db =
            rusqlite::Connection::open(f.home().join(peer_store::matter::MATTER_DATABASE)).unwrap();
        db.execute(
            "INSERT INTO matter_session_owners VALUES(?,'session',?)",
            [&f.ws[..], id],
        )
        .unwrap();
        db.execute("INSERT INTO matter_runs(run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,execution_mode,isolation,delivery_contract,contract_json,contract_digest,state)
        SELECT 'current',scope,matter_id,brief_revision,'session',3,1,'write','worktree',delivery_contract,'{}','fixture',? FROM matters WHERE matter_id=?", [state,id]).unwrap();
        db.execute(
            "UPDATE matters SET active_run_id='current',status='in_progress' WHERE matter_id=?",
            [id],
        )
        .unwrap();
        let mut p = f.timer("run");
        p["matterId"] = id.into();
        p["revision"] = 1.into();
        let wait = f.run(CREATE, &p, 1000).unwrap()["wait"]["waitId"]
            .as_str()
            .unwrap()
            .to_owned();
        for ms in [2000, 3000] {
            recovery::reconcile(f.home(), &f.ws, true, &Fake(ms)).unwrap();
        }
        assert_eq!(f.wait(&wait).status, "expired");
        assert_eq!(db.query_row("SELECT count(*) FROM worker_mailbox WHERE run_id='current' AND epoch=3 AND kind='notice' AND payload_json->>'waitId'=?", [&wait],|r|r.get::<_,u64>(0)).unwrap(),1);
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM timeline_outbox WHERE entity_kind='wait'",
                [],
                |r| r.get::<_, u64>(0)
            )
            .unwrap(),
            0
        );
        assert!(f.wakes().is_empty());
    }
}
