//! Offline transports only. Dispatch, authority, worker execution, storage,
//! scheduler, foreground wake and final chat delivery are production paths.
use super::*;
use std::os::unix::fs::PermissionsExt;

fn install(home: &Path, engine: &str, scenario: &str) {
    let manifest = match engine {
        "codex" => "codex",
        "claude" => "claude_code",
        "acp" => "opencode",
        "peer" => return,
        _ => unreachable!(),
    };
    let binary = home.join("fixture");
    let config = home.join("config");
    fs::create_dir_all(&config).unwrap();
    let discovery = include_str!("../../../../peer-runtime/tests/fixtures/control-discovery.py");
    let driver = include_str!("worker_fixture.py");
    fs::write(&binary, format!("#!/usr/bin/env python3\n{discovery}\nengine={engine:?}\nscenario={scenario:?}\n{driver}")).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    peer_runtime::manifest::RuntimeInstanceStore::new(home)
        .upsert(
            serde_json::from_value(json!({"instance":{
                "instanceId":"worker-754","manifestId":manifest,"displayName":"Fixture Worker",
                "enabled":true,"authMode":"byos","binaryPath":binary,"configDir":config
            }}))
            .unwrap(),
        )
        .unwrap();
}

async fn run(engine: &'static str, scenario: &'static str) {
    let home = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    init_git_repo(ws.path());
    seed_injected_model(home.path());
    install(home.path(), engine, scenario);
    let count = if scenario == "siblings" { 2 } else { 1 };
    let write = matches!(scenario, "explicit" | "natural");
    let wakes = Arc::new(Mutex::new(Vec::new()));
    let capture = wakes.clone();
    let dispatched = AtomicUsize::new(0);
    let barrier = Arc::new(tokio::sync::Barrier::new(count));
    let mock=start_dynamic_mock_server(move |req|{
        let last=last_message_text(req);
        if !is_main_bot_request(req) {
            assert_eq!(engine,"peer");
            let idx=if messages_blob(req).contains("TASK-A"){"A"}else{"B"};
            if count==2 {
                tokio::task::block_in_place(||tokio::runtime::Handle::current().block_on(async {
                    timeout(Duration::from_secs(15),barrier.wait()).await.unwrap();
                }));
            }
            return sse_text(&format!("# VERIFIED-PEER-{idx}\n\nCompleted investigation."));
        }
        if last.contains("[Autonomous Progression Wake]") {
            capture.lock().unwrap().push(last);
            return sse_text("已审阅本次执行记录，下一步按核查结果继续。");
        }
        let n=dispatched.fetch_add(1,Ordering::SeqCst);
        if n>=count {return sse_text("已安排核查。")}
        let label=if n==0{"TASK-A"}else{"TASK-B"};
        let mut args=json!({
            "subgoalId":label,"operationId":format!("dispatch-{label}"),"title":label,
            "goal":format!("Verify app.txt {label}"),"doneMeans":"Report the outcome",
            "specBody":format!("{label} inspect app.txt and report"),
            "taskKind":if write {"code"} else {"research"},
            "accessMode":if write {"workspace_write"} else {"read_only"},
            "workspaceBinding":if write {"git_worktree"}else{"in_place"},
            "deliveryContract":match scenario {"explicit"=>"code_patch","natural"=>"conditional_fix",_=>"research_report"}
        });
        if engine!="peer" {args["runtimeSpec"]=json!({"instanceId":"worker-754"});}
        sse_tool_call(&format!("call-{n}"),"matter_dispatch",&args)
    }).await;
    let core = start_engine_for_e2e(home.path(), Some(route_loader(mock.endpoint.clone())));
    let rt = &core.project_host;
    let (entry, profile) = rt.host.bind_workspace(ws.path(), Some("Dispatch")).unwrap();
    let w = &entry.workspace_id;
    let bot = profile.registration_id.as_deref().unwrap();
    let l = rt.host.logical_main(&profile).unwrap();
    set_access_level(home.path(), w, LocalAccessLevel::FullLocal);
    start_due_work_with_lease(&core, w);
    rt.host
        .submit_user_input(w, "owner-754", "请派发核查并在完成之后汇报。", None)
        .unwrap();
    rt.wake_workspace_for_user_input(w);
    let deadline = tokio::time::Instant::now()
        + Duration::from_secs(if scenario == "long" { 100 } else { 30 });
    let snap = loop {
        tokio::time::sleep(Duration::from_millis(75)).await;
        let k = MatterKernelV10::open_live(home.path()).unwrap();
        let snap = k
            .read_bot_projection_snapshot(w, bot, &l, None, 32)
            .unwrap();
        if snap.results.len() == count
            && snap
                .results
                .iter()
                .all(|r| r.timeline_delivery_status == "acked")
            || snap.runs.iter().any(|r| r.state == "effect_unknown")
            || tokio::time::Instant::now() > deadline
        {
            break snap;
        }
    };
    eprintln!(
        "engine={engine} scenario={scenario} results={} wakes={}",
        snap.results.len(),
        wakes.lock().unwrap().len()
    );
    core.shutdown_and_drain().await;
    mock._task.abort();
    assert_eq!(snap.runs.len(), count);
    assert_eq!(snap.results.len(), count);
    assert_eq!(
        snap.mailbox
            .iter()
            .filter(|m| m.kind == "settled" && m.state == "acked")
            .count(),
        count
    );
    for r in &snap.results {
        let run = snap.runs.iter().find(|a| a.run_id == r.run_id).unwrap();
        assert_eq!(run.state, "settled");
        assert_eq!(
            run.execution_mode,
            if write { "write" } else { "read_only" }
        );
        if scenario == "disconnect" {
            assert!(matches!(
                r.execution_outcome.as_str(),
                "interrupted" | "failed"
            ));
        } else {
            assert_eq!(r.execution_outcome, "completed");
        }
        if write {
            assert_eq!(run.isolation, "worktree");
            assert_eq!(r.verification_status, "passed");
        }
        assert_eq!(r.finalization_status, "completed");
        assert_eq!(r.timeline_delivery_status, "acked");
        let id = peer_project_agent::vnext::input::autonomous_wake_input_id(&r.result_id);
        assert_eq!(
            snap.attempts
                .iter()
                .filter(|a| a.input_id == id && a.state == "answered")
                .count(),
            1
        );
    }
    assert_eq!(
        fs::read_to_string(ws.path().join("app.txt")).unwrap(),
        "before\n"
    );
    let prompts = wakes.lock().unwrap();
    assert_eq!(prompts.len(), count);
    for p in prompts.iter() {
        assert!(
            p.contains(match scenario {
                "disconnect" => "interrupted",
                "explicit" => "VERIFIED-EXPLICIT",
                _ => "VERIFIED-",
            }),
            "{p}"
        );
    }
    if count == 2 {
        for key in ["VERIFIED-PEER-A", "VERIFIED-PEER-B"] {
            assert!(prompts.iter().any(|p| p.contains(key)));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn closed_loop_codex_readonly_worker_settles_zero_unknown_and_wakes_main_bot_next_step() {
    run("codex", "long").await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn closed_loop_codex_worktree_write_explicit_submit_and_natural_exit_both_wake_main_bot() {
    for scenario in ["explicit", "natural"] {
        run("codex", scenario).await;
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn closed_loop_four_engine_settlement_and_autonomous_wake_parity() {
    for engine in ["codex", "claude", "acp", "peer"] {
        run(engine, "normal").await;
    }
    run("codex", "disconnect").await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn closed_loop_parallel_sibling_subworkers_settle_concurrently_without_dropping_wake() {
    run("peer", "siblings").await;
}
