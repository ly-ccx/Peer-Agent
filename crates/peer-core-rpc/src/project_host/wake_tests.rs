use super::*;
use crate::{CoreEngine, CoreServerConfig, PROTOCOL_VERSION, RpcError, serve_connection};
use std::{
    io::{self, Read, Write},
    process::{Command, Stdio},
    sync::atomic::AtomicUsize,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    sync::Notify,
    task::LocalSet,
    time::timeout,
};

const DEADLINE: Duration = Duration::from_secs(45);

pub(crate) fn catalog(home: &Path, model: &str) {
    std::fs::write(home.join("llm-providers.json"),json!({"version":2,
 "channels":[{"id":"mock-provider","provider":"openai","channelId":"openai-compatible","authMethod":"api_key","apiKeyConfigured":true,"baseUrl":"http://127.0.0.1:1/v1"}],
 "models":[{"id":"mock-entry","model":model,"groupId":"mock-provider","enabled":true,"apiKeyConfigured":true}]}).to_string()).unwrap();
}
pub(super) fn attempt(home: &Path, input: &str) -> (String, Option<String>, i64) {
    rusqlite::Connection::open(home.join(peer_store::matter::MATTER_DATABASE)).unwrap().query_row("SELECT state,model_turn_id,retryable FROM turn_attempts WHERE input_id=? AND superseded_by_attempt_id IS NULL",[input],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap()
}
async fn wait_terminal(home: &Path, input: &str) {
    timeout(Duration::from_secs(35), async {
        while matches!(
            attempt(home, input).0.as_str(),
            "queued" | "preparing" | "running"
        ) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("stalled: {:?}", attempt(home, input)));
}
pub(crate) fn schedule(engine: &Arc<CoreEngine>, workspaces: &[&str]) {
    let rt = &engine.project_host;
    for ws in workspaces {
        rt.host.ensure_lease(ws).unwrap();
        rt.set_recovery_ready(ws);
    }
    rt.start_due_work(engine.shutdown.child_token());
}
pub(crate) fn start_engine(home: &Path, model_loader: Option<ModelLoader>) -> Arc<CoreEngine> {
    let mut config = CoreServerConfig::new("0.1.0-test", home.to_owned());
    config.model_loader = model_loader;
    let engine = CoreEngine::new(config, CancellationToken::new(), None).unwrap();
    // The tests drive explicit wakeups and heartbeats.
    *engine.project_host.loop_cancel.lock().unwrap() = Some(engine.shutdown.child_token());
    engine.project_host.enabled.store(true, Ordering::SeqCst);
    engine
}

fn submit(runtime: &ProjectHostRuntime, workspace: &str, input: &str) {
    runtime
        .host
        .submit_user_input(workspace, input, "test", None)
        .unwrap();
}

pub(super) async fn wait_for_pump_exit(runtime: &ProjectHostRuntime, workspace: &str) {
    timeout(DEADLINE, async {
        while runtime.wakes.lock().unwrap().active.contains_key(workspace) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("workspace pump should release its claim");
}

#[tokio::test]
async fn heartbeat_fences_panicked_attempt_and_keeps_other_workspaces_running() {
    let home = tempfile::tempdir().unwrap();
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let attempts = Arc::new(AtomicUsize::new(0));
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let loader: ModelLoader = {
        let (attempts, entered, release) = (attempts.clone(), entered.clone(), release.clone());
        Arc::new(move |_, _, _, _, _| {
            let first_attempt = attempts.fetch_add(1, Ordering::SeqCst) == 0;
            let (entered, release) = (entered.clone(), release.clone());
            Box::pin(async move {
                if first_attempt {
                    entered.notify_one();
                    release.notified().await;
                    panic!("test pump panic");
                }
                Err(RpcError::internal_error("test model unavailable"))
            })
        })
    };
    catalog(home.path(), "mock-gpt");
    let engine = start_engine(home.path(), Some(loader));
    let runtime = &engine.project_host;
    let (first, _) = runtime
        .host
        .bind_workspace(first.path(), Some("First Bot"))
        .unwrap();
    let (second, _) = runtime
        .host
        .bind_workspace(second.path(), Some("Second Bot"))
        .unwrap();
    let (first, second) = (&first.workspace_id, &second.workspace_id);

    register_scoped(runtime, first);
    register_scoped(runtime, second);
    // Keep an admitted sibling behind the first lease. Once preparation
    // starts, a direct-only request must be rejected, never silently queued.
    submit(runtime, first, "interrupted");
    submit(runtime, first, "coalesced");
    schedule(&engine, &[first, second]);
    runtime.wake_workspace_for_user_input(first);
    timeout(DEADLINE, entered.notified()).await.unwrap();
    assert_eq!(
        runtime
            .host
            .submit_user_input(first, "busy", "test", None)
            .expect_err("a live lease prevents a new direct admission")
            .code,
        "CONVERSATION_DIRECT_BUSY"
    );
    runtime.wake_workspace_for_user_input(first);
    assert_eq!(attempt(home.path(), "coalesced").0, "queued");
    release.notify_one();
    submit(runtime, second, "independent");
    runtime.wake_workspace_for_user_input(second);
    wait_terminal(home.path(), "independent").await;
    assert_eq!(attempts.load(Ordering::SeqCst), 2, "no immediate retry");
    assert_eq!(attempt(home.path(), "independent").0, "failed");
    rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE)).unwrap().execute("UPDATE turn_attempts SET lease_until=1 WHERE input_id='interrupted' AND state='preparing'",[]).unwrap();
    submit(runtime, second, "after-heartbeat");
    runtime.heartbeat_and_check_takeovers().await;
    runtime.due_work.notify_one();
    wait_terminal(home.path(), "interrupted").await;
    wait_terminal(home.path(), "after-heartbeat").await;
    // The panic was in model loading, before dispatch. The effect ledger
    // proves no write was in flight, so queued input can progress once.
    wait_terminal(home.path(), "coalesced").await;
    assert_eq!(attempts.load(Ordering::SeqCst), 4);
    assert_eq!(attempt(home.path(), "after-heartbeat").0, "failed");
    assert_eq!(attempt(home.path(), "coalesced").0, "failed");
    let interrupted = attempt(home.path(), "interrupted");
    assert_eq!(interrupted.0, "failed");
    assert_eq!(interrupted.2, 1);
    engine.shutdown_and_drain().await;
}

#[tokio::test]
async fn dropping_unpolled_or_cancelled_pumps_and_rejecting_jobs_releases_the_claim() {
    let home = tempfile::tempdir().unwrap();
    let engine = start_engine(home.path(), None);
    let runtime = &engine.project_host;
    let workspace = "workspace-wake";

    let wake = runtime.claim_wake(workspace).unwrap();
    drop(ProjectHostRuntime::pump_workspace(wake));
    assert!(runtime.wakes.lock().unwrap().active.is_empty());

    LocalSet::new()
        .run_until(async {
            let wake = runtime.claim_wake(workspace).unwrap();
            let (entered_tx, entered_rx) = oneshot::channel();
            let job = tokio::task::spawn_local(async move {
                let mut wake = wake;
                assert!(wake.next_tick().is_some());
                entered_tx.send(()).unwrap();
                std::future::pending::<()>().await;
                drop(wake);
            });
            entered_rx.await.unwrap();
            assert!(runtime.claim_wake(workspace).is_none());
            job.abort();
            assert!(job.await.unwrap_err().is_cancelled());
        })
        .await;
    assert!(runtime.wakes.lock().unwrap().active.is_empty());
    assert!(runtime.wakes.lock().unwrap().pending.contains(workspace));

    engine.shutdown_and_drain().await;
    // Force submission through the real spawner with its receiver closed.
    runtime.enabled.store(true, Ordering::SeqCst);
    runtime.wake_workspace(workspace);
    assert!(runtime.wakes.lock().unwrap().active.is_empty());
    assert!(runtime.wakes.lock().unwrap().pending.contains(workspace));
}

#[tokio::test]
async fn retired_generation_cannot_consume_or_release_a_reenabled_pumps_wake() {
    let home = tempfile::tempdir().unwrap();
    let engine = start_engine(home.path(), None);
    let runtime = &engine.project_host;
    let workspace = "workspace-wake";
    let mut old = runtime.claim_wake(workspace).unwrap();
    let old_cancel = old.next_tick().unwrap();
    runtime.disable_and_drain().await;
    assert!(old_cancel.is_cancelled());

    runtime.configure(json!({ "enabled": true })).await.unwrap();
    let mut current = runtime.claim_wake(workspace).unwrap();
    assert!(old.generation < current.generation);
    drop(old);
    assert!(
        current.next_tick().is_some(),
        "old drop preserved the new claim"
    );
    assert!(runtime.claim_wake(workspace).is_none());
    assert!(
        current.next_tick().is_some(),
        "coalesced wake reached the owner"
    );
    assert!(current.next_tick().is_none());
    assert!(runtime.wakes.lock().unwrap().active.is_empty());
    engine.shutdown_and_drain().await;
}

#[tokio::test]
async fn closed_stderr_preserves_failure_cards_broadcasts_and_later_input() {
    const CHILD: &str = "PEER_TEST_PROJECT_HOST_CLOSED_STDERR";
    if std::env::var_os(CHILD).is_none() {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                concat!(
                    module_path!(),
                    "::closed_stderr_preserves_failure_cards_broadcasts_and_later_input"
                )
                .trim_start_matches("peer_core_rpc::"),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        drop(child.stderr.take().unwrap());
        child.stdin.take().unwrap().write_all(b"x").unwrap();
        let output = child.wait_with_output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}"
        );
        return;
    }

    io::stdin().read_exact(&mut [0]).unwrap();
    std::panic::set_hook(Box::new(|info| {
        let _ = writeln!(io::stdout(), "{info}");
    }));
    assert_eq!(
        io::stderr()
            .lock()
            .write_all(b"probe\n")
            .unwrap_err()
            .kind(),
        io::ErrorKind::BrokenPipe
    );

    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let loader: ModelLoader = Arc::new(|_, _, _, _, _| {
        Box::pin(async { Err(RpcError::internal_error("test model unavailable")) })
    });
    catalog(home.path(), "mock-gpt");
    let engine = start_engine(home.path(), Some(loader));
    let runtime = &engine.project_host;
    let (entry, profile) = runtime
        .host
        .bind_workspace(project.path(), Some("Failure Bot"))
        .unwrap();
    let workspace = &entry.workspace_id;
    let conversation = runtime.host.logical_main(&profile).unwrap();
    register_scoped(runtime, &entry.workspace_id);
    let (client, server) = tokio::io::duplex(16 * 1024);
    let (server_read, server_write) = tokio::io::split(server);
    let connection = tokio::spawn(serve_connection(engine.clone(), server_read, server_write));
    let mut client = BufReader::new(client);
    let init = json!({
        "jsonrpc": "2.0", "id": 1, "method": "core.initialize",
        "params": {"protocolVersion": PROTOCOL_VERSION, "client": {"name": "test", "version": "1.0.0"}}
    });
    client
        .write_all(format!("{init}\n").as_bytes())
        .await
        .unwrap();
    let mut lines = client.lines();
    let response: Value = serde_json::from_str(
        &timeout(DEADLINE, lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(response["result"]["protocolVersion"], PROTOCOL_VERSION);

    schedule(&engine, &[workspace]);
    for input in ["model-unavailable", "tick-failed", "later-input"] {
        submit(runtime, workspace, input);
        runtime.wake_workspace_for_user_input(workspace);
        wait_for_pump_exit(runtime, workspace).await;
        wait_terminal(home.path(), input).await;
        timeout(DEADLINE, async {
            let mut methods = HashSet::new();
            while methods.len() < 2 {
                let event: Value =
                    serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
                match event["method"].as_str() {
                    Some("project.bot.changed")
                        if event["params"]["workspaceIds"] == json!([workspace]) =>
                    {
                        methods.insert("workspace");
                    }
                    Some("project.bot.conversationChanged")
                        if event["params"]["conversationId"] == conversation =>
                    {
                        methods.insert("conversation");
                    }
                    _ => {}
                }
            }
        })
        .await
        .expect("failure should broadcast workspace and conversation changes");
        assert_eq!(attempt(home.path(), input).0, "failed");
        let history = runtime
            .host
            .directory()
            .read_interactions(workspace, 100, None)
            .unwrap();
        assert!(
            history
                .messages
                .iter()
                .any(|msg| msg["card"] == "agent_unavailable"
                    && msg["replyTo"]
                        .as_array()
                        .is_some_and(|anchors| anchors.contains(&json!(
                            super::logical_fixture::admitted_anchor(
                                home.path(),
                                &conversation,
                                input
                            )
                        )))),
            "{:?}",
            history.messages
        );
    }
    // Leave the read half alive and draining so queued notifications flush cleanly on EOF.
    let mut client = lines.into_inner();
    client.get_mut().shutdown().await.unwrap();
    timeout(DEADLINE, async {
        let mut drain = String::new();
        while client.read_line(&mut drain).await.unwrap() != 0 {
            drain.clear();
        }
    })
    .await
    .expect("connection should close output after client write shutdown");
    connection.await.unwrap().unwrap();
    engine.shutdown_and_drain().await;
}

#[tokio::test]
async fn heartbeats_keep_one_account_hold_and_resume_the_original_pending_input() {
    use crate::ResolvedTurnModel;
    use peer_runtime::model::{ModelConfig, wire::Wire};
    use tokio::{io::AsyncReadExt, net::TcpListener};

    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    catalog(home.path(), "loopback");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let model_loader: ModelLoader = Arc::new(move |_, _, _, _, _| {
        let endpoint = endpoint.clone();
        Box::pin(async move {
            Ok(ResolvedTurnModel {
                model: NativeModel::new(
                    ModelConfig {
                        endpoint,
                        model: "loopback".into(),
                        provider: "openai".into(),
                        wire: Wire::Chat,
                        generation: Default::default(),
                    },
                    None,
                    Duration::from_secs(3),
                )
                .unwrap(),
                provider_id: "mock-provider".into(),
                effort: "default".into(),
            })
        })
    });
    let engine = start_engine(home.path(), Some(model_loader));
    let runtime = &engine.project_host;
    let (project, profile) = runtime
        .host
        .bind_workspace(project.path(), Some("Hold"))
        .unwrap();
    let workspace = &project.workspace_id;
    let conversation = runtime.host.logical_main(&profile).unwrap();
    register_scoped(runtime, workspace);
    let lock = peer_store::ModelConfigStore::new(home.path())
        .begin(Duration::ZERO, None)
        .unwrap();
    submit(runtime, workspace, "input-under-lock");
    schedule(&engine, &[workspace]);

    // Run ten real heartbeat passes. Only advance the wall clock across
    // backoff deadlines, with the original lock held by this live PID.
    for index in 0..10 {
        runtime.heartbeat_and_check_takeovers().await;
        wait_for_pump_exit(runtime, workspace).await;
        let delay = [1100, 3100, 8100].get(index).copied().unwrap_or(0);
        tokio::time::sleep(Duration::from_millis(delay)).await;
    }
    assert!(
        timeout(Duration::from_millis(50), listener.accept())
            .await
            .is_err()
    );
    let read_history = || {
        runtime
            .host
            .directory()
            .read_interactions(workspace, 100, None)
            .unwrap()
            .messages
    };
    assert_eq!(attempt(home.path(), "input-under-lock").0, "queued");
    let blocked = read_history();
    assert_eq!(
        blocked
            .iter()
            .filter(|row| row["card"] == "agent_unavailable")
            .count(),
        1
    );
    assert!(!blocked.iter().any(|row| row["kind"] == "agent_turn"));
    let receipt = blocked
        .iter()
        .find(|row| row["card"] == "agent_unavailable")
        .unwrap();
    assert_eq!(receipt["content"], "本机模型配置暂被占用，消息已保存。");
    assert_eq!(receipt["meta"]["errorCode"], "config_lock_busy");
    let blocker = runtime
        .input_delivery_blocker_for(
            workspace,
            &peer_project_agent::matter::ConversationThreadTarget::MainChat,
        )
        .unwrap();
    assert_eq!(blocker.error_code, "config_lock_busy");

    lock.finish().unwrap();
    let serve = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(&mut stream);
        let mut length = 0;
        loop {
            let mut line = String::new();
            assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("content-length")
            {
                length = value.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).await.unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert!(
            body["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|message| message["content"] == "test")
        );
        let body = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Recovered\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
        stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
        listener
    });
    runtime.heartbeat_and_check_takeovers().await;
    wait_for_pump_exit(runtime, workspace).await;
    let listener = timeout(DEADLINE, serve).await.unwrap().unwrap();
    wait_terminal(home.path(), "input-under-lock").await;
    assert!(!runtime.host.inputs().has_pending(workspace));
    // The attempt can close before the timeline writer acknowledges its reply.
    let reply = timeout(DEADLINE, async {
        loop {
            if let Some(reply) = runtime
                .host
                .find_reply_for_input(workspace, "input-under-lock")
                .unwrap()
            {
                break reply;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("recovered input must receive its committed reply");
    assert_eq!(reply["content"], "Recovered");
    runtime.heartbeat_and_check_takeovers().await;
    wait_for_pump_exit(runtime, workspace).await;
    assert!(
        timeout(Duration::from_millis(50), listener.accept())
            .await
            .is_err()
    );
    assert_eq!(
        super::logical_fixture::private_records(home.path(), &conversation)
            .iter()
            .filter(|row| row["kind"] == "agent_turn")
            .count(),
        1
    );
    engine.shutdown_and_drain().await;
}

#[tokio::test]
async fn published_interaction_model_reads_oversized_history_without_a_cache_rebuild() {
    let home = tempfile::tempdir().unwrap();
    let checkout = tempfile::tempdir().unwrap();
    catalog(home.path(), "mock-gpt");
    let engine = start_engine(home.path(), None);
    let rt = &engine.project_host;
    let (entry, _) = rt.host.bind_workspace(checkout.path(), None).unwrap();
    let ws = &entry.workspace_id;
    register_scoped(rt, ws);
    let append = |id: &str, content: &str| {
        super::logical_fixture::seed_reply(
            &rt.host,
            ws,
            id,
            "test",
            json!({"role":"assistant","kind":"agent_reply","content":content}),
        )
    };
    let before = rt.model_publish_notices.load(Ordering::Relaxed);
    let bulk = "x".repeat(170_000);
    for i in 0..6 {
        append(&format!("bulk-{i}"), &bulk);
    }
    append("first", &bulk);
    append("second", &bulk);
    let read = || {
        rt.host
            .directory()
            .read_interactions(ws, 100, None)
            .unwrap()
            .messages
    };
    assert_eq!(read().iter().filter(|m| m["content"] == bulk).count(), 8);
    append("last", "after append");
    assert!(read().iter().any(|m| m["content"] == "after append"));
    assert!(!home.path().join("cache/read-models/interactions").exists());
    assert_eq!(rt.model_publish_notices.load(Ordering::Relaxed), before);
    engine.shutdown_and_drain().await;
}

#[tokio::test]
async fn paused_after_user_failure_admits_background_wakes_and_runtime_switch_clears_holds() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let failing_loader: ModelLoader = Arc::new(|_, _, _, _, _| {
        Box::pin(async { Err(RpcError::internal_error("MODEL_UNAVAILABLE")) })
    });
    let engine = start_engine(home.path(), Some(failing_loader));
    let runtime = &engine.project_host;
    let (entry, _) = runtime
        .host
        .bind_workspace(project.path(), Some("Wake Passthrough Bot"))
        .unwrap();
    let workspace = entry.workspace_id;

    use super::handoff_recovery_tests::{ask_worker, fixture::*};
    seed_injected_model(home.path());
    register_scoped(runtime, &workspace);
    runtime.host.ensure_lease(&workspace).unwrap();
    runtime.set_recovery_ready(&workspace);
    let worker = start_mock_server(vec![Box::new(|_| {
        sse_tool_call(
            "ask",
            "request_parent_input",
            &json!({"question":"Which path?"}),
        )
    })]);
    let thread = ask_worker(&runtime.host, &workspace, project.path(), &worker).await;
    submit(runtime, &workspace, "failed-user-input");
    runtime.start_due_work(engine.shutdown.child_token());
    wait_terminal(home.path(), "failed-user-input").await;
    assert_eq!(attempt(home.path(), "failed-user-input").0, "failed");
    let db =
        rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE)).unwrap();
    tokio::time::timeout(Duration::from_secs(8), async {
        while db
            .query_row(
                "SELECT version FROM worker_mailbox WHERE matter_id=? AND kind='question'",
                [&thread],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
            < 3
        {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        runtime
            .host
            .conversations()
            .read_metadata(&thread)
            .unwrap()
            .metadata
            .is_none()
    );
    let batch = runtime.host.inbox().take_batch(&workspace, i64::MAX, true);
    assert!(batch.events.is_empty(), "{:?}", batch.events);
    runtime
        .heartbeat_paused_inputs
        .lock()
        .unwrap()
        .insert(workspace.clone());
    assert!(runtime.is_paused_after_failure(&workspace));
    // Enqueue a background worker wake event in inbox -> heartbeat must NOT be paused!
    runtime
        .host
        .inbox()
        .append(
            &workspace,
            &[json!({
                "eventId": "ev-bg-wake-1",
                "kind": "session_ended",
                "workspaceId": workspace,
                "sessionId": "sess-bg-1",
                "at": "2026-12-10T00:00:00.000Z",
                "payload": {"status": "completed", "summary": "Worker finished"}
            })],
        )
        .unwrap();
    assert!(
        !runtime.is_paused_after_failure(&workspace),
        "pending background inbox wake must bypass heartbeat_paused_inputs"
    );

    // Switching runtime clears holds, heartbeat pause, and model delivery blocker
    runtime.on_conversation_runtime_changed(&workspace);
    assert!(
        !runtime
            .heartbeat_paused_inputs
            .lock()
            .unwrap()
            .contains(&workspace)
    );
    assert!(runtime.host.failure_hold(&workspace).is_none());
    assert!(
        runtime
            .input_delivery_blocker_for(
                &workspace,
                &peer_project_agent::matter::ConversationThreadTarget::MainChat,
            )
            .is_none()
    );
    engine.shutdown_and_drain().await;
}

#[cfg(unix)]
#[tokio::test]
async fn external_engine_wake_delivers_without_peer_core_model_and_uses_a_fresh_session() {
    use peer_protocol::{
        runtime_harness::{RuntimeBinding, RuntimeKind},
        runtime_manifest::RuntimeInstanceUpsertInput,
    };
    use peer_runtime::manifest::{ManifestCatalog, RuntimeInstanceStore, preset};
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let log_path = home.path().join("fake-claude-wake.log");
    let bin_path = home.path().join("fake-claude-wake");
    let script = format!(
        r#"#!/usr/bin/env python3
import json, sys

args = sys.argv[1:]
if "--version" in args:
    print("2.1.300 (Claude Code)", flush=True)
    sys.exit(0)

with open({log_path:?}, "a", encoding="utf-8") as log:
    log.write("ARGS:" + json.dumps(args) + "\n")

sid = None
for flag in ("--resume", "--session-id"):
    if flag in args:
        idx = args.index(flag)
        if idx + 1 < len(args):
            sid = args[idx + 1]
            break

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    if msg.get("type") == "control_request":
        print(json.dumps({{
            "type": "control_response",
            "response": {{
                "subtype": "success",
                "request_id": msg.get("request_id"),
                "response": {{
                    "models": [{{"value": "claude-sonnet-4-5", "supportedEffortLevels": ["medium"]}}]
                }}
            }}
        }}), flush=True)
        continue
    if msg.get("type") == "user":
        content = msg.get("message", {{}}).get("content", "")
        with open({log_path:?}, "a", encoding="utf-8") as log:
            log.write("USER:" + json.dumps(content) + "\n")
        reply = (
            "Background worker result delivered by Claude Code."
            if isinstance(content, str) and "worker-sess-99" in content
            else "Initial Claude reply establishing native session."
        )
        print(json.dumps({{
            "type": "system",
            "subtype": "init",
            "session_id": sid,
            "model": "claude-sonnet-4-5"
        }}), flush=True)
        print(json.dumps({{
            "type": "assistant",
            "session_id": sid,
            "message": {{
                "id": "msg_1",
                "content": [{{"type": "text", "text": reply}}]
            }}
        }}), flush=True)
        print(json.dumps({{
            "type": "result",
            "session_id": sid,
            "subtype": "success",
            "is_error": False,
            "result": reply
        }}), flush=True)
        sys.exit(0)
"#,
    );
    std::fs::write(
        &bin_path,
        script.replacen(
            "\n",
            concat!(
                "\n",
                include_str!("../../../peer-runtime/tests/fixtures/control-discovery.py"),
                "\n"
            ),
            1,
        ),
    )
    .unwrap();
    let mut perms = std::fs::metadata(&bin_path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&bin_path, perms).unwrap();

    let store = RuntimeInstanceStore::new(home.path());
    // A configured BYOS launch must have its own existing account directory.
    let account = tempfile::tempdir().unwrap();
    let mut settings = preset(ManifestCatalog::get("claude_code").unwrap()).settings;
    settings.config_dir = Some(account.path().to_string_lossy().into_owned());
    settings.binary_path = Some(bin_path.to_string_lossy().into_owned());
    store
        .upsert(RuntimeInstanceUpsertInput {
            expected_revision: Some(store.list().unwrap().revision),
            instance: settings,
        })
        .unwrap();

    // Intentionally configure a model_loader that ALWAYS fails with MODEL_UNAVAILABLE:
    // both Claude direct chat and Claude background wake must NOT require Peer Core model!
    let failing_loader: ModelLoader = Arc::new(|_, _, _, _, _| {
        Box::pin(async { Err(RpcError::internal_error("MODEL_UNAVAILABLE")) })
    });
    let engine = start_engine(home.path(), Some(failing_loader));
    let runtime = &engine.project_host;
    let (entry, profile) = runtime
        .host
        .bind_workspace(project.path(), Some("External Wake Bot"))
        .unwrap();
    let workspace = entry.workspace_id;
    register_scoped(runtime, &workspace);
    runtime.host.ensure_lease(&workspace).unwrap();
    let conversation = runtime.host.logical_main(&profile).unwrap();
    runtime
        .host
        .set_direct_thread_runtime(
            &workspace,
            Some(&conversation),
            &RuntimeBinding {
                kind: RuntimeKind::ClaudeCode,
                instance_id: Some("claude-code-default".into()),
                model: Some("claude-sonnet-4-5".into()),
                effort: None,
                ..Default::default()
            },
        )
        .unwrap();

    // Turn 1: direct user input establishes real native session "claude-live-sess-42"
    schedule(&engine, &[&workspace]);
    submit(runtime, &workspace, "seed-session-1");
    wait_terminal(home.path(), "seed-session-1").await;
    runtime.wake_workspace_for_user_input(&workspace);
    wait_for_pump_exit(runtime, &workspace).await;

    // Turn 2: enqueue a background worker wake event and drive a real heartbeat tick
    let at = "2026-12-10T00:00:00.000Z";
    runtime
        .host
        .inbox()
        .append(
            &workspace,
            &[json!({
                "eventId": "ev-ext-wake-99",
                "kind": "session_ended",
                "workspaceId": workspace,
                "sessionId": "worker-sess-99",
                "at": at,
                "payload": {"status": "completed", "summary": "Build succeeded cleanly."}
            })],
        )
        .unwrap();

    runtime.heartbeat_and_check_takeovers().await;
    wait_for_pump_exit(runtime, &workspace).await;

    let history = runtime
        .host
        .directory()
        .read_interactions(&workspace, 100, None)
        .unwrap()
        .messages;
    assert!(
        !history
            .iter()
            .any(|row| row["meta"]["errorCode"] == "MODEL_UNAVAILABLE"),
        "external wake must not fail with MODEL_UNAVAILABLE: {history:?}"
    );
    let wake_reply = history
        .iter()
        .find(|row| row["kind"] == "agent_reply" && row["turnKind"] == "wake")
        .unwrap_or_else(|| {
            panic!(
                "history={history:?}, log={:?}",
                std::fs::read_to_string(&log_path)
            )
        });
    assert_eq!(
        wake_reply["content"],
        "Background worker result delivered by Claude Code."
    );
    assert_eq!(wake_reply["proactive"], true);
    assert!(wake_reply.get("runtimeIdentity").is_none());
    assert!(
        super::logical_fixture::private_records(home.path(), &conversation)
            .iter()
            .any(|m| m["turnKind"] == "wake"
                && m["runtimeIdentity"]["runRuntimeKind"] == "claude_code")
    );
    assert!(
        wake_reply["meta"]["wakeEventIds"]
            .as_array()
            .is_some_and(|ids| ids.contains(&json!("ev-ext-wake-99"))),
        "wake reply must record wakeEventIds: {wake_reply:?}"
    );

    let log = std::fs::read_to_string(&log_path).unwrap();
    assert_eq!(log.matches("USER:").count(), 2, "{log}");
    assert!(!log.contains("--resume"), "{log}");
    assert!(log.contains("worker-sess-99"), "{log}");
    engine.shutdown_and_drain().await;
}

#[cfg(unix)]
#[tokio::test]
async fn acp_terminal_denial_does_not_replay_on_heartbeats_and_rejects_unproven_retry() {
    exercise_acp_approval(AcpFixture::ManagedEdit).await;
}

#[cfg(unix)]
#[tokio::test]
async fn full_local_acp_can_read_its_earlier_output_and_finish_one_reply() {
    exercise_acp_approval(AcpFixture::SearchOutput).await;
}

#[cfg(unix)]
#[tokio::test]
async fn stopped_acp_command_denial_is_explained_without_a_second_dispatch() {
    exercise_acp_approval(AcpFixture::ProtectedCommand).await;
}

#[cfg(unix)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum AcpFixture {
    ManagedEdit,
    SearchOutput,
    ProtectedCommand,
    WrappedMcp(&'static str),
    #[cfg(all(
        feature = "local-daily",
        target_os = "macos",
        not(feature = "local-acceptance")
    ))]
    Retry {
        quoted: bool,
        repeat: bool,
        progress: Option<&'static str>,
    },
}

#[cfg(all(
    feature = "local-daily",
    target_os = "macos",
    not(feature = "local-acceptance")
))]
mod retry_message;

#[cfg(unix)]
#[tokio::test]
async fn acp_wrapped_mcp_checks_actual_dispatch_and_last_denial_before_delivery() {
    for variant in ["complete", "denied", "explained", "denied_again"] {
        exercise_acp_approval(AcpFixture::WrappedMcp(variant)).await;
    }
}

#[cfg(unix)]
async fn exercise_acp_approval(case: AcpFixture) {
    use peer_protocol::{
        runtime_harness::{RuntimeBinding, RuntimeKind},
        runtime_manifest::RuntimeInstanceUpsertInput,
    };
    use peer_runtime::manifest::{ManifestCatalog, RuntimeInstanceStore, preset};
    use std::{fs, os::unix::fs::PermissionsExt};

    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let binary = home.path().join("acp-denial-fixture");
    let prompt_log = home.path().join("prompts.log");
    let protected = home
        .path()
        .join(".peer-agent/goal-plans/worktrees/fixture/test-marker");
    let output = home
        .path()
        .join(".gemini/antigravity-cli/brain/example/.system_generated/steps/18/output.txt");
    if let AcpFixture::WrappedMcp(variant) = case {
        fs::write(home.path().join("wrapped-mcp"), variant).unwrap();
    } else if case == AcpFixture::SearchOutput {
        fs::create_dir_all(output.parent().unwrap()).unwrap();
        fs::write(&output, "alpha\nbeta").unwrap();
    } else if case != AcpFixture::ManagedEdit {
        fs::write(home.path().join("deny-command"), "").unwrap();
    }
    let script = r#"#!/usr/bin/env python3
import json, pathlib, sys

if "--version" in sys.argv:
    print("fixture v2.4.5")
    sys.exit(0)

home = pathlib.Path(__file__).parent
log = home / "prompts.log"
protected = str(home / ".peer-agent/goal-plans/worktrees/fixture/test-marker")
session = "session-denial"
output = home / ".gemini/antigravity-cli/brain/example/.system_generated/steps/18/output.txt"
deny_command = (home / "deny-command").exists()
prompt = None

def emit(**fields):
    print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)

def reply(id_, **result):
    emit(id=id_, result=result)

def update(variant, **fields):
    emit(method="session/update", params={
        "sessionId": session, "update": {"sessionUpdate": variant, **fields}
    })

for raw in sys.stdin:
    frame = json.loads(raw)
    method, id_ = frame.get("method"), frame.get("id")
    if method == "initialize":
        reply(id_, protocolVersion=1, agentCapabilities={"loadSession": True,"mcpCapabilities":{"http":True}, "promptCapabilities":{"image":True}},
              agentInfo={"name": "fixture", "version": "2.4.5"})
    elif method in ("session/load", "session/new"):
        discover_control(frame["params"]["mcpServers"])
        if (home / "record-input").exists():
            with (home / "sessions.log").open("a") as connection:
                connection.write(method + "\n")
        elif method == "session/load":
            sys.exit(64)
        if method == "session/load":
            session = frame["params"]["sessionId"]
        reply(id_, sessionId=session, models={"currentModelId": "fixture-model",
              "availableModels": [{"modelId": "fixture-model", "name": "Fixture"}]})
    elif method == "session/prompt":
        text = "".join(part.get("text", "") for part in frame["params"]["prompt"])
        wake = text.rfind("[Host background wake notification") > text.rfind("smoke-test-request")
        assert not wake or "smoke-test-request" not in text
        previous = log.read_text() if log.exists() else ""
        if (home / "record-input").exists():
            n = len(previous.splitlines())
            (home / ("input-%d.json" % n)).write_text(json.dumps(frame["params"]["prompt"]))
            if (home / "parent-only").exists():
                update("agent_message_chunk",content={"type":"text","text":"parent response"})
                reply(id_,stopReason="end_turn")
                continue
        with log.open("a") as journal:
            journal.write("wake\n" if wake else "user\n")
        if wake or ("user\n" in previous and not (home / "deny-next").exists()):
            text = "Background result delivered." if wake else "Explicit retry completed."
            update("agent_message_chunk", content={"type": "text", "text": text})
            reply(id_, stopReason="end_turn")
            continue
        prompt = id_
        call = {"toolCallId": "blocked-edit", "kind": "edit", "title": "File " + protected,
                "locations": [{"path": protected}], "rawInput": {"toolName": "edit_file", "path": protected},
                "status": "pending"}
        if output.is_file() or deny_command:
            # This mock sends a permission request only. It never spawns a shell.
            command = 'rg -n "alpha|beta" "' + str(output) + '" | head -n 60' if output.is_file() else 'cat .env'
            call = {"toolCallId": "step-20", "kind": "execute", "title": "Run command",
                    "name": "run_command", "rawInput": {"CommandLine": command}, "status": "pending"}
        progress = home / "retry-progress"
        if progress.exists():
            kind = progress.read_text()
            update("tool_call",toolCallId="previous",kind=kind,title="fixture",status="pending")
            update("tool_call_update",toolCallId="previous",status="completed",rawOutput={"result":"ok"})
            update("tool_call",toolCallId="parallel",kind="read",title="fixture read",status="pending")
        wrapped = (home / "wrapped-mcp").read_text() if (home / "wrapped-mcp").exists() else None
        if wrapped:
            update("agent_message_chunk",content={"type":"text","text":"Checking the page."})
            update("tool_call",toolCallId="previous",kind="execute",title="simulate",status="pending",rawInput={"command":"echo ok"})
            update("tool_call_update",toolCallId="previous",status="completed",rawOutput={"exitCode":0})
            raw = {"serverName":"example","arguments":{}}
            if wrapped == "complete":
                raw["toolName"]="take_screenshot"
            call = {"toolCallId":"wrapped", "kind":"execute","title":"call_mcp_tool","status":"pending","rawInput":raw}
        update("tool_call", **call)
        emit(id="review-write", method="session/request_permission", params={
            "sessionId": session, "toolCall": call, "options": [
                {"optionId": "accept", "name": "Accept", "kind": "allow_once"},
                {"optionId": "deny", "name": "Deny", "kind": "reject_once"},
            ]
        })
    elif id_ in ("review-write","review-again"):
        if wrapped:
            choice=frame["result"]["outcome"]["optionId"]
            with (home/"decisions").open("a") as out: out.write(choice+" ")
            update("tool_call_update",toolCallId=call["toolCallId"],status="completed" if choice=="accept" else "failed")
            if id_=="review-write" and wrapped!="denied":
                update("agent_message_chunk",content={"type":"text","text":"Page checked." if choice=="accept" else "Verification denied."})
                if wrapped=="denied_again":
                    call["toolCallId"]="second"
                    update("tool_call",**call)
                    emit(id="review-again",method="session/request_permission",params={"sessionId":session,"toolCall":call,
                        "options":[{"optionId":"accept","name":"Accept","kind":"allow_once"},{"optionId":"deny","name":"Deny","kind":"reject_once"}]})
                    continue
            else:
                update("agent_thought_chunk",content={"type":"text","text":"internal"})
                update("agent_message_chunk",content={"type":"text","text":"  "})
            reply(prompt,stopReason="end_turn")
            continue
        if output.is_file():
            assert frame["result"]["outcome"]["optionId"] == "accept", frame
            assert output.read_text().splitlines() == ["alpha","beta"]
            update("tool_call_update", toolCallId="step-20", status="completed", rawOutput={"result":"two lines"})
            update("agent_message_chunk",content={"type":"text","text":"Found both fixture lines."})
            reply(prompt,stopReason="end_turn")
            continue
        assert frame["result"]["outcome"]["optionId"] == "deny", frame
        update("tool_call_update", toolCallId=call["toolCallId"], status="failed",
               rawOutput={"error": "permission denied for " + protected})
        if progress.exists():
            update("tool_call_update", toolCallId="parallel", status="failed", rawOutput={"error":"batch ended"})
        reply(prompt, stopReason="end_turn")
    elif id_ is not None:
        reply(id_)
"#;
    fs::write(
        &binary,
        script.replacen(
            "\n",
            concat!(
                "\n",
                include_str!("../../../peer-runtime/tests/fixtures/control-discovery.py"),
                "\n"
            ),
            1,
        ),
    )
    .unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    let store = RuntimeInstanceStore::new(home.path());
    let product = if case == AcpFixture::ManagedEdit {
        "opencode"
    } else {
        "antigravity_acp"
    };
    let mut settings = preset(ManifestCatalog::get(product).unwrap()).settings;
    if case == AcpFixture::ManagedEdit {
        let config_dir = home.path().join("fixture-opencode-config");
        fs::create_dir_all(&config_dir).unwrap();
        settings.config_dir = Some(config_dir.to_string_lossy().into_owned());
    }
    settings.binary_path = Some(binary.to_str().unwrap().into());
    let instance_id = settings.instance_id.clone();
    store
        .upsert(RuntimeInstanceUpsertInput {
            expected_revision: Some(store.list().unwrap().revision),
            instance: settings,
        })
        .unwrap();

    let engine = start_engine(home.path(), None);
    let runtime = &engine.project_host;
    let (entry, profile) = runtime
        .host
        .bind_workspace(project.path(), Some("ACP denial"))
        .unwrap();
    let workspace = &entry.workspace_id;
    let bot = register_scoped(runtime, workspace);
    if case != AcpFixture::ManagedEdit {
        let policies = PolicyStore::new(home.path());
        let policy = policies.read_or_register(workspace, &now_iso()).unwrap();
        policies
            .update_existing(
                workspace,
                policy.revision,
                peer_protocol::LocalAccessLevel::FullLocal,
                &now_iso(),
            )
            .unwrap();
    }
    runtime.host.ensure_lease(workspace).unwrap();
    let conversation = runtime.host.logical_main(&profile).unwrap();
    runtime
        .host
        .set_direct_thread_runtime(
            workspace,
            Some(&conversation),
            &RuntimeBinding {
                kind: RuntimeKind::Acp,
                instance_id: Some(instance_id),
                acp_product_id: Some(product.into()),
                model: Some("fixture-model".into()),
                ..Default::default()
            },
        )
        .unwrap();

    #[cfg(all(
        feature = "local-daily",
        target_os = "macos",
        not(feature = "local-acceptance")
    ))]
    if let AcpFixture::Retry { .. } = case {
        retry_message::exercise(&engine, home.path(), workspace, &bot, &conversation, case).await;
        engine.shutdown_and_drain().await;
        return;
    }
    let at = now_iso();
    let sid = "worker-item-357";
    let plan = "plan-357";
    runtime
        .host
        .conversations()
        .create_project_conversation(
            &peer_store::NewProjectConversation {
                id: Some(sid),
                title: "Earlier independent session",
                workspace_id: workspace,
                workspace_path: project.path().to_str(),
                role: "work_session",
                parent_conversation_id: Some(&conversation),
                mode: "project_agent",
                created_at: &at,
            },
            None,
            None,
        )
        .unwrap();
    let event = json!({"eventId":"item-357-background-result","kind":"session_ended","workspaceId":workspace,"sessionId":sid,"at":at,"payload":{"status":"completed","summary":"Build passed.","planId":plan,"followUpEpoch":0}});
    runtime.host.supervisor().save_plan_json(&json!({"planId":plan,"title":"Build","status":"completed","conversationId":sid,"createdAt":at,"updatedAt":at,"delegationOrigin":{"sessionId":sid,"parentConversationId":conversation,"workspaceId":workspace,"phase":"completed","terminalEvent":event,"followUpEpoch":0}})).unwrap();
    let history = || {
        runtime
            .host
            .directory()
            .read_interactions(workspace, 100, None)
            .unwrap()
            .messages
    };
    runtime
        .host
        .submit_user_input(workspace, "denied-input", "smoke-test-request", None)
        .unwrap();
    runtime.wake_workspace_for_user_input(workspace);
    wait_for_pump_exit(runtime, workspace).await;
    schedule(&engine, &[workspace]);
    wait_terminal(home.path(), "denied-input").await;
    let (state, original, retryable) = attempt(home.path(), "denied-input");
    let wait_reply = || async {
        // Delivery can follow the attempt's terminal transition.
        timeout(DEADLINE, async {
            loop {
                if let Some(reply) = runtime
                    .host
                    .find_reply_for_input(workspace, "denied-input")
                    .unwrap()
                {
                    break reply;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the reply must be committed to the original input")
    };
    if let AcpFixture::WrappedMcp(variant) = case {
        let decisions = fs::read_to_string(home.path().join("decisions")).unwrap();
        assert_eq!(
            decisions,
            match variant {
                "complete" => "accept ",
                "denied_again" => "deny deny ",
                _ => "deny ",
            },
            "{variant}"
        );
        if matches!(variant, "complete" | "explained") {
            assert_eq!(state, "answered", "{variant}");
            let reply = wait_reply().await;
            assert!(
                reply["content"]
                    .as_str()
                    .unwrap()
                    .ends_with(if variant == "complete" {
                        "Page checked."
                    } else {
                        "Verification denied."
                    })
            );
        } else {
            assert_eq!(state, "failed", "{variant}");
            assert_eq!(retryable, 0);
            let db =
                rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE))
                    .unwrap();
            let cause: String = db
                .query_row(
                    "SELECT failure_cause_code FROM turn_attempts WHERE input_id='denied-input'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(cause, "ADMISSION_DENIED");
            assert!(!history().iter().any(|row| row["kind"] == "agent_reply"));
            assert!(
                runtime
                    .host
                    .retry_turn(workspace, original.as_ref().unwrap())
                    .is_err()
            );
        }
        assert_eq!(fs::read_to_string(&prompt_log).unwrap(), "user\n");
        engine.shutdown_and_drain().await;
        return;
    }
    if case == AcpFixture::SearchOutput {
        assert_eq!(state, "answered");
        let reply = wait_reply().await;
        assert_eq!(reply["content"], "Found both fixture lines.");
    }
    let before = history();
    if case != AcpFixture::ManagedEdit {
        let k = peer_store::matter::v10::MatterKernelV10::open_live_readonly(home.path()).unwrap();
        let snapshot = k
            .read_bot_projection_snapshot(workspace, &bot, &conversation, None, 32)
            .unwrap();
        let attempt = snapshot
            .attempts
            .iter()
            .find(|a| a.input_id == "denied-input")
            .unwrap();
        if case == AcpFixture::SearchOutput {
            assert!(snapshot.confirmed_rejections.is_empty());
            assert_eq!(
                before
                    .iter()
                    .filter(|r| r["content"] == "Found both fixture lines.")
                    .count(),
                1,
                "{before:?}"
            );
        } else {
            assert_eq!(state, "failed");
            assert_eq!(
                snapshot.confirmed_rejections.get(&attempt.attempt_id),
                Some(&peer_store::matter::v10::ConfirmedRejection::AcpCommand)
            );
            assert!(!before.iter().any(|row| row["kind"] == "agent_reply"));
            assert!(
                runtime
                    .host
                    .retry_turn(workspace, original.as_ref().unwrap())
                    .is_err()
            );
        }
        assert_eq!(fs::read_to_string(&prompt_log).unwrap(), "user\n");
        engine.shutdown_and_drain().await;
        return;
    }
    assert_eq!(state, "failed", "{before:?}");
    assert_eq!(retryable, 1);
    let original = original.unwrap();
    assert!(!before.iter().any(|row| row["kind"] == "agent_reply"));
    assert!(
        !before
            .iter()
            .any(|row| row["meta"]["diagnostic"].is_object())
    );
    assert!(
        !serde_json::to_string(&before)
            .unwrap()
            .contains(protected.to_str().unwrap())
    );
    assert!(!protected.exists());
    assert_eq!(
        rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE))
            .unwrap()
            .query_row(
                "SELECT count(*) FROM external_protocol_approvals",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    // Preserve coverage for pre-r45b denial rows and the unrelated inbox
    // gate. Replay the exact historic classification after asserting that
    // fresh denials no longer enter it.
    assert_eq!(rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE)).unwrap()
        .execute("UPDATE turn_attempts SET state='effect_unknown',retryable=0 WHERE input_id='denied-input' AND state='failed'",[]).unwrap(),1);
    probe_unknown_inbox(home.path(), workspace, &conversation);
    for pass in 0..5 {
        if pass == 1 {
            runtime
                .host
                .inbox()
                .append(workspace, std::slice::from_ref(&event))
                .unwrap();
        }
        runtime.heartbeat_and_check_takeovers().await;
        wait_for_pump_exit(runtime, workspace).await;
        let rows = history();
        assert_eq!(attempt(home.path(), "denied-input").0, "effect_unknown");
        assert!(
            !rows
                .iter()
                .any(|row| row["meta"]["errorCode"] == "BACKGROUND_VERSION_CHANGED")
        );
    }
    assert_eq!(
        fs::read_to_string(&prompt_log).unwrap(),
        "user\nwake\n",
        "{:?}",
        history()
    );
    assert!(
        history().iter().any(
            |row| row["turnKind"] == "wake" && row["content"] == "Background result delivered."
        )
    );

    assert!(runtime.host.retry_turn(workspace, &original).is_err());
    assert_eq!(fs::read_to_string(&prompt_log).unwrap(), "user\nwake\n");
    engine.shutdown_and_drain().await;
}

#[cfg(unix)]
#[tokio::test]
async fn acp_hung_candidate_review_times_out_backs_off_and_advances_queued_matter_in_project_host()
{
    use peer_protocol::{
        runtime_harness::{RuntimeBinding, RuntimeKind},
        runtime_manifest::RuntimeInstanceUpsertInput,
    };
    use peer_runtime::manifest::{ManifestCatalog, RuntimeInstanceStore, preset};
    use std::{fs, os::unix::fs::PermissionsExt};

    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let hung_pid_file = home.path().join("hung-rpc-acp.pid");
    let binary = home.path().join("acp-concurrent-timeout-fixture");
    let script = format!(
        r#"#!/usr/bin/env python3
import json, os, sys, time

if "--version" in sys.argv:
    print("fixture v2.4.5")
    sys.exit(0)

hung_pid_file = {hung_pid_file:?}
session = "session-rpc-" + str(os.getpid())

def emit(**fields):
    print(json.dumps({{"jsonrpc": "2.0", **fields}}), flush=True)

def reply(id_, **result):
    emit(id=id_, result=result)

def update(variant, **fields):
    emit(method="session/update", params={{
        "sessionId": session, "update": {{"sessionUpdate": variant, **fields}}
    }})

for raw in sys.stdin:
    frame = json.loads(raw)
    method, id_ = frame.get("method"), frame.get("id")
    if method == "initialize":
        reply(id_, protocolVersion=1, agentCapabilities={{"loadSession": True,"mcpCapabilities":{{"http":True}}}},
              agentInfo={{"name": "fixture", "version": "2.4.5"}})
    elif method == "session/load":
        discover_control(frame["params"]["mcpServers"])
        sys.exit(64)
    elif method == "session/new":
        discover_control(frame["params"]["mcpServers"])
        reply(id_, sessionId=session, models={{"currentModelId": "fixture-model",
              "availableModels": [{{"modelId": "fixture-model", "name": "Fixture"}}]}})
    elif method == "session/prompt":
        text = "".join(part.get("text", "") for part in frame["params"]["prompt"])
        if "acp-hung-1" in text:
            with open(hung_pid_file, "w", encoding="utf-8") as fh:
                fh.write(str(os.getpid()))
            time.sleep(30)
        else:
            update("agent_message_chunk", content={{"type": "text", "text": json.dumps({{"reply":"ACP review complete."}})}})
            reply(id_, stopReason="end_turn")
    elif method == "session/cancel":
        pass
    elif id_ is not None:
        reply(id_)
"#
    );
    fs::write(
        &binary,
        script.replacen(
            "\n",
            concat!(
                "\n",
                include_str!("../../../peer-runtime/tests/fixtures/control-discovery.py"),
                "\n"
            ),
            1,
        ),
    )
    .unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    let store = RuntimeInstanceStore::new(home.path());
    let mut settings = preset(ManifestCatalog::get("opencode").unwrap()).settings;
    let config_dir = home.path().join("fixture-opencode-config");
    fs::create_dir_all(&config_dir).unwrap();
    settings.config_dir = Some(config_dir.to_string_lossy().into_owned());
    settings.binary_path = Some(binary.to_str().unwrap().into());
    let instance_id = settings.instance_id.clone();
    store
        .upsert(RuntimeInstanceUpsertInput {
            expected_revision: Some(store.list().unwrap().revision),
            instance: settings,
        })
        .unwrap();

    // Failing Peer Core model loader proves ACP concurrent reviews do not need Peer Core model.
    let failing_loader: ModelLoader = Arc::new(|_, _, _, _, _| {
        Box::pin(async { Err(RpcError::internal_error("MODEL_UNAVAILABLE")) })
    });
    let engine = start_engine(home.path(), Some(failing_loader));
    let runtime = &engine.project_host;
    let (entry, _) = runtime
        .host
        .bind_workspace(project.path(), Some("ACP Concurrent Bot"))
        .unwrap();
    let workspace = entry.workspace_id;
    runtime
        .host
        .profiles()
        .set_runtime_binding(
            &workspace,
            Some(RuntimeBinding {
                kind: RuntimeKind::Acp,
                instance_id: Some(instance_id),
                acp_product_id: Some("opencode".into()),
                model: Some("fixture-model".into()),
                ..Default::default()
            }),
        )
        .unwrap();
    runtime.host.runner().set_acp_turn_timeouts(
        Some(Duration::from_millis(2500)),
        Some(Duration::from_millis(1500)),
    );

    runtime.host.ensure_lease(&workspace).unwrap();
    runtime.set_recovery_ready(&workspace);
    let bot = register_scoped(runtime, &workspace);
    let k = peer_store::matter::v10::MatterKernelV10::open_live(home.path()).unwrap();
    let l = k.logical_for_bot(&workspace, &bot).unwrap().unwrap();
    let hung = scoped_settlement(runtime, &workspace, &bot, "acp-hung-1");
    for idx in 2..=4 {
        scoped_settlement(runtime, &workspace, &bot, &format!("acp-ok-{idx}"));
    }
    let stop = engine.shutdown.child_token();
    runtime.start_due_work(stop.clone());
    timeout(Duration::from_secs(18), async {
        loop {
            let rows = k
                .read_bot_projection_snapshot(&workspace, &bot, &l, None, 32)
                .unwrap();
            if rows.results.iter().all(|r| {
                if r.result_id == hung {
                    r.finalization_status == "unknown"
                } else {
                    r.finalization_status == "completed"
                }
            }) {
                assert_eq!(rows.results.len(), 4);
                assert_eq!(rows.timeline.len(), 3);
                break;
            }
            if rows
                .mailbox
                .iter()
                .all(|m| matches!(m.state.as_str(), "dead_letter" | "unknown" | "acked"))
            {
                panic!(
                    "ACP results {:?}",
                    rows.results
                        .iter()
                        .map(|r| (&r.finalization_status, &r.finalization_error_json))
                        .collect::<Vec<_>>()
                )
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .unwrap();
    stop.cancel();
    let hung_pid: u32 = fs::read_to_string(&hung_pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let pool = peer_runtime::harness::RuntimePool::global().status(home.path());
    assert!(
        pool.slots.iter().all(|slot| {
            slot.pid != hung_pid
                && slot.state == peer_protocol::runtime_manifest::RuntimePoolState::Idle
        }),
        "hung ACP process {hung_pid} must be evicted from RuntimePool: {pool:?}"
    );
    let _ = peer_runtime::harness::RuntimePool::global()
        .release(home.path(), None)
        .await;
    engine.shutdown_and_drain().await;
}

pub(crate) fn mock_loopback_loader(endpoint: String) -> ModelLoader {
    use crate::ResolvedTurnModel;
    use peer_runtime::model::{ModelConfig, wire::Wire};

    Arc::new(move |_, _, _, _, _| {
        let endpoint = endpoint.clone();
        Box::pin(async move {
            Ok(ResolvedTurnModel {
                model: NativeModel::new(
                    ModelConfig {
                        endpoint,
                        model: "mock-concurrent".into(),
                        provider: "openai".into(),
                        wire: Wire::Chat,
                        generation: Default::default(),
                    },
                    None,
                    DEADLINE,
                )
                .unwrap(),
                provider_id: "mock-provider".into(),
                effort: "default".into(),
            })
        })
    })
}

pub(crate) async fn read_http_request_body(stream: &mut tokio::net::TcpStream) -> String {
    use tokio::io::AsyncReadExt;

    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let (body_start, content_len) = loop {
        let n = stream.read(&mut chunk).await.unwrap();
        assert!(n > 0, "unexpected EOF while reading mock HTTP request");
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let header = std::str::from_utf8(&buf[..pos]).unwrap();
            let len = header
                .lines()
                .filter_map(|l| l.split_once(':'))
                .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                .and_then(|(_, v)| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if buf.len() >= pos + 4 + len {
                break (pos + 4, len);
            }
        }
    };
    String::from_utf8_lossy(&buf[body_start..body_start + content_len]).into_owned()
}

pub(crate) async fn write_sse_reply(stream: &mut tokio::net::TcpStream, reply_text: &str) {
    let sse = format!(
        "data: {{\"choices\":[{{\"index\":0,\"delta\":{{\"content\":{}}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n",
        json!(reply_text)
    );
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{sse}",
        sse.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
}

#[tokio::test]
async fn worker_abort_preserves_checkout_and_fences_replacement() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let tree = tempfile::tempdir().unwrap();
    let sentinel = tree.path().join("pending");
    std::fs::write(&sentinel, "unknown effects").unwrap();
    let loader: ModelLoader =
        Arc::new(|_, _, _, _, _| Box::pin(async { panic!("injected isolated worker panic") }));
    let engine = start_engine(home.path(), Some(loader));
    let rt = &engine.project_host;
    let (entry, p) = rt
        .host
        .bind_workspace(project.path(), Some("Abort Bot"))
        .unwrap();
    let ws = &entry.workspace_id;
    rt.host.ensure_lease(ws).unwrap();
    let sup = rt.host.supervisor();
    let mut plan = json!({
        "planId":"plan-crash","title":"Worker","status":"running",
        "createdAt":"2026-12-10T03:00:00.000Z","updatedAt":"2026-12-10T03:00:00.000Z",
        "tasks":[],"runner":{"status":"running"},"deliveryBinding":{"worktreePath":tree.path()},
        "delegationOrigin":{
            "workspaceId":ws,"sessionId":"crash","parentConversationId":p.agent_conversation_id,
            "phase":"running","followUpEpoch":0,"executionGeneration":"one",
            "modelSelection":{"worker":{
                "modelProviderId":"worker-entry","providerId":"worker-channel",
                "family":"openai","modelId":"test-model","reasoningEffort":"high"
            }}
        }
    });
    sup.save_plan_json(&plan).unwrap();
    rt.spawn_worker_session(ws, "crash");
    timeout(DEADLINE, async {
        while rt.active_workers.lock().unwrap().contains_key("crash") {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let failed = sup.read_plan("plan-crash").unwrap();
    assert_eq!(
        failed["failure"]["code"], "worker_runtime_aborted",
        "{failed}"
    );
    assert_eq!(failed["runner"]["status"], "failed");
    assert_eq!(failed["status"], "failed");
    assert_eq!(
        std::fs::read_to_string(sentinel).unwrap(),
        "unknown effects"
    );
    let old = plan.clone();
    plan["delegationOrigin"]["executionGeneration"] = json!("two");
    sup.save_plan_json(&plan).unwrap();
    assert!(
        sup.fail_worker_episode(
            &old,
            &peer_project_agent::ProjectError::code("worker_runtime_aborted"),
            true
        )
        .is_err()
    );
    assert_eq!(sup.read_plan("plan-crash").unwrap()["status"], "running");
}

pub(crate) fn register_scoped(rt: &ProjectHostRuntime, ws: &str) -> String {
    let policies = PolicyStore::new(&rt.data_home);
    policies
        .initialize(
            peer_protocol::LocalAccessLevel::AskBeforeLocal,
            &now_iso(),
            None,
        )
        .unwrap();
    policies.read_or_register(ws, &now_iso()).unwrap();
    rt.host
        .profiles()
        .read(ws)
        .unwrap()
        .registration_id
        .unwrap()
}

pub(crate) fn scoped_settlement(
    rt: &ProjectHostRuntime,
    ws: &str,
    bot: &str,
    subject: &str,
) -> String {
    use peer_store::matter::v10::*;
    let mut k = MatterKernelV10::open_live(&rt.data_home).unwrap();
    let logical = k.logical_for_bot(ws, bot).unwrap().unwrap();
    let writer = k.workspace_writer_state(ws).unwrap().unwrap();
    let now = peer_project_agent::parse_iso_ms(&now_iso()).unwrap();
    let fence = Fence {
        workspace: ws,
        owner: rt.host.host_id(),
        generation: writer.generation,
        now,
    };
    let run = Run {
        matter: subject,
        run: subject,
        epoch: 0,
        version: 1,
    };
    k.initialize_run(Operation{key:&format!("initialize:{subject}"),fence},&logical,run,subject,&json!({"deliveryContract":"code_patch","executionMode":"write","isolation":"worktree","acceptance":subject}),60000).unwrap();
    let result = k
        .settle_run(
            Operation {
                key: &format!("settle:{subject}"),
                fence,
            },
            run,
            Evidence {
                report_digest: "digest",
                commit: None,
                evidence_refs: vec!["local-evidence".into()],
                outcome: "completed",
                lease_token: 1,
            },
        )
        .unwrap();
    k.record_verification(
        Operation {
            key: &format!("verify:{subject}"),
            fence,
        },
        Run { version: 2, ..run },
        &result,
        1,
        "passed",
        &json!({}),
    )
    .unwrap();
    result
}

#[tokio::test]
async fn scoped_mail_runs_once_per_bot_without_occupying_foreground_or_creating_threads() {
    use peer_store::matter::v10::MatterKernelV10;
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let engine = start_engine(home.path(), Some(mock_loopback_loader(endpoint)));
    let rt = &engine.project_host;
    let (entry, profile) = rt.host.bind_workspace(project.path(), None).unwrap();
    let ws = &entry.workspace_id;
    let bot = profile.registration_id.as_deref().unwrap();
    rt.host.ensure_lease(ws).unwrap();
    rt.set_recovery_ready(ws);
    let policies = PolicyStore::new(home.path());
    policies
        .initialize(
            peer_protocol::LocalAccessLevel::AskBeforeLocal,
            &now_iso(),
            None,
        )
        .unwrap();
    policies.read_or_register(ws, &now_iso()).unwrap();
    let k = MatterKernelV10::open_live(home.path()).unwrap();
    let logical = k.logical_for_bot(ws, bot).unwrap().unwrap();
    let snapshot = || {
        k.read_bot_projection_snapshot(ws, bot, &logical, None, 32)
            .unwrap()
    };
    let a = scoped_settlement(rt, ws, bot, "isolated-first");
    let b = scoped_settlement(rt, ws, bot, "isolated-second");
    let stop = engine.shutdown.child_token();
    rt.start_due_work(stop.clone());
    let accept = || async {
        timeout(Duration::from_secs(8), listener.accept())
            .await
            .expect("scoped model request")
            .unwrap()
            .0
    };
    let mut first = accept().await;
    let body = read_http_request_body(&mut first).await;
    assert_ne!(
        body.contains("isolated-first"),
        body.contains("isolated-second")
    );
    assert_eq!(
        snapshot()
            .mailbox
            .iter()
            .filter(|m| m.state == "leased")
            .count(),
        1
    );
    for _ in 0..3 {
        rt.due_work.notify_one();
    }
    assert!(
        timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err()
    );
    assert!(rt.wakes.lock().unwrap().active.is_empty());
    write_sse_reply(&mut first, "First response").await;
    let mut second = accept().await;
    let other = read_http_request_body(&mut second).await;
    assert_ne!(
        other.contains("isolated-first"),
        body.contains("isolated-first")
    );
    assert!(!other.contains("First response"));
    write_sse_reply(&mut second, "Second response").await;
    timeout(Duration::from_secs(8), async {
        loop {
            let snap = snapshot();
            if snap.results.len() == 2
                && snap.results.iter().all(|r| {
                    r.finalization_status == "completed" && r.timeline_delivery_status == "acked"
                })
            {
                assert!(
                    snap.results
                        .iter()
                        .all(|r| r.result_id == a || r.result_id == b)
                );
                assert_eq!(snap.timeline.len(), 2);
                assert!(snap.mailbox.iter().all(|m| m.state == "acked"));
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    stop.cancel();
    engine.shutdown_and_drain().await;
}

#[tokio::test]
async fn scoped_stop_and_preemption_are_targeted_and_do_not_spin_on_renewal() {
    for preempt in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let entered = Arc::new(Notify::new());
        let started = entered.clone();
        let loader: ModelLoader = Arc::new(move |_, _, _, _, _| {
            started.notify_one();
            Box::pin(std::future::pending())
        });
        let engine = start_engine(home.path(), Some(loader));
        let rt = &engine.project_host;
        let (entry, _) = rt.host.bind_workspace(project.path(), None).unwrap();
        let ws = &entry.workspace_id;
        rt.host.ensure_lease(ws).unwrap();
        rt.set_recovery_ready(ws);
        let bot = register_scoped(rt, ws);
        scoped_settlement(rt, ws, &bot, "held");
        let stop = engine.shutdown.child_token();
        rt.start_due_work(stop.clone());
        timeout(Duration::from_secs(5), entered.notified())
            .await
            .unwrap();
        let turn = rt.host.scoped_turn_id(ws, "held").unwrap();
        let generation = rt.wakes.lock().unwrap().generation;
        for _ in 0..3 {
            rt.heartbeat_and_check_takeovers().await;
            assert_eq!(rt.wakes.lock().unwrap().generation, generation);
            assert_eq!(rt.host.active_candidate_review_count(ws), 1);
        }
        assert_eq!(rt.stop_turn(ws, "other")["code"], "STALE_TURN");
        if preempt {
            assert!(rt.host.preempt_candidate_review(ws, "held"));
            assert!(!rt.host.preempt_candidate_review(ws, "held"));
        } else {
            assert_eq!(rt.stop_turn(ws, &turn)["stopping"], true);
        }
        timeout(Duration::from_secs(5), async {
            while rt.host.is_candidate_review_active(ws, "held") {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(rt.stop_turn(ws, &turn)["code"], "STALE_TURN");
        stop.cancel();
        engine.shutdown_and_drain().await;
    }
}

#[tokio::test]
async fn scoped_failure_exhausts_with_one_result_and_explicit_reopen_delivers_once() {
    use peer_store::matter::v10::*;
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let good = mock_loopback_loader(format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    ));
    let attempts = Arc::new(AtomicUsize::new(0));
    let count = attempts.clone();
    let loader: ModelLoader = Arc::new(move |a, b, c, d, e| {
        if count.fetch_add(1, Ordering::SeqCst) < 3 {
            Box::pin(async { Err(RpcError::internal_error("failure")) })
        } else {
            good(a, b, c, d, e)
        }
    });
    let engine = start_engine(home.path(), Some(loader));
    let rt = &engine.project_host;
    let (entry, _) = rt.host.bind_workspace(project.path(), None).unwrap();
    let ws = &entry.workspace_id;
    rt.host.ensure_lease(ws).unwrap();
    rt.set_recovery_ready(ws);
    let bot = register_scoped(rt, ws);
    let result = scoped_settlement(rt, ws, &bot, "subject");
    let mut k = MatterKernelV10::open_live(home.path()).unwrap();
    let logical = k.logical_for_bot(ws, &bot).unwrap().unwrap();
    let stop = engine.shutdown.child_token();
    rt.start_due_work(stop.clone());
    let (version, run_version) = timeout(Duration::from_secs(8), async {
        loop {
            let snap = k
                .read_bot_projection_snapshot(ws, &bot, &logical, None, 32)
                .unwrap();
            if snap.mailbox[0].state == "dead_letter" {
                assert_eq!(snap.results.len(), 1);
                assert_eq!(snap.results[0].finalization_status, "failed");
                assert!(snap.timeline.is_empty());
                break (snap.results[0].version, snap.runs[0].version);
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(attempts.load(Ordering::SeqCst), 3);
    let writer = k.workspace_writer_state(ws).unwrap().unwrap();
    let op = Operation {
        key: "retry",
        fence: Fence {
            workspace: ws,
            owner: rt.host.host_id(),
            generation: writer.generation,
            now: peer_project_agent::parse_iso_ms(&now_iso()).unwrap(),
        },
    };
    for _ in 0..2 {
        assert_eq!(
            k.reopen_finalization(
                op,
                Run {
                    matter: "subject",
                    run: "subject",
                    epoch: 0,
                    version: run_version
                },
                &result,
                version
            )
            .unwrap(),
            result
        );
    }
    rt.due_work.notify_one();
    let mut stream = timeout(Duration::from_secs(5), listener.accept())
        .await
        .unwrap()
        .unwrap()
        .0;
    let _ = read_http_request_body(&mut stream).await;
    write_sse_reply(&mut stream, "Recovery summary\n**NO_REPLY**.").await;
    timeout(Duration::from_secs(5), async {
        loop {
            let snap = k
                .read_bot_projection_snapshot(ws, &bot, &logical, None, 32)
                .unwrap();
            if snap.results[0].timeline_delivery_status == "acked" {
                assert_eq!(snap.results[0].result_id, result);
                assert_eq!(
                    snap.results[0].finalization_summary.as_deref(),
                    Some("Recovery summary")
                );
                assert_eq!(snap.timeline.len(), 1);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(attempts.load(Ordering::SeqCst), 4);
    assert_eq!(
        rt.host
            .directory()
            .get_bot(ws, &Default::default())
            .unwrap()
            .item
            .preview,
        "Recovery summary"
    );
    stop.cancel();
    engine.shutdown_and_drain().await;
}

#[tokio::test]
async fn logical_input_retry_rechecks_the_original_account_before_provider_io() {
    use peer_project_agent::{SubmitInputRequest, matter::MatterService};
    use peer_protocol::projection::FailureSubjectV1;
    use peer_store::matter::v10::*;
    for mutation in ["unchanged", "vault", "catalog"] {
        let revoke = mutation != "unchanged";
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let providers = home.path().join("llm-providers.json");
        let config = json!({"version":2,
            "channels":[{"id":"mock-provider","provider":"openai","channelId":"openai-compatible","authMethod":"api_key","apiKeyConfigured":true,"baseUrl":base}],
            "models":[{"id":"mock-entry","model":"mock-concurrent","groupId":"mock-provider","enabled":true,"apiKeyConfigured":true}]});
        std::fs::write(&providers, config.to_string()).unwrap();
        let engine = start_engine(
            home.path(),
            Some(mock_loopback_loader(format!("{base}/chat/completions"))),
        );
        let rt = &engine.project_host;
        let (entry, _) = rt.host.bind_workspace(project.path(), None).unwrap();
        let ws = &entry.workspace_id;
        rt.host.ensure_lease(ws).unwrap();
        rt.set_recovery_ready(ws);
        let bot = register_scoped(rt, ws);
        let task=MatterService::new(home.path()).create_user(ws,"create",serde_json::from_value(json!({
            "title":"Account check","goal":"Keep the scope","doneMeans":"No provider leakage"
        })).unwrap()).unwrap();
        MatterService::new(home.path()).create_user(ws,"unrelated",serde_json::from_value(json!({
            "title":"Sibling","goal":"Not part of the command","doneMeans":"unrelated-secret-canary"
        })).unwrap()).unwrap();
        let matter = task.receipt["matterId"].as_str().unwrap();
        let bound = rt
            .host
            .submit_matter_input(
                &SubmitInputRequest {
                    workspace_id: ws,
                    input_id: "original",
                    surface: "test",
                    text: "original-input-canary",
                    anchor_refs: vec![],
                    quote_refs: vec![],
                    task_refs: vec![],
                    attachment_refs: vec![],
                    attachments: vec![],
                    answer_to: None,
                    history_ref: None,
                    history_snapshot_id: None,
                    history_confirmed: None,
                },
                matter,
            )
            .unwrap();
        let l = &bound.logical_conversation_id;
        let mut k = MatterKernelV10::open_live(home.path()).unwrap();
        let writer = k.workspace_writer_state(ws).unwrap().unwrap();
        let f = Fence {
            workspace: ws,
            owner: rt.host.host_id(),
            generation: writer.generation,
            now: chrono::Utc::now().timestamp_millis(),
        };
        let fail = FailureFacts::new(Stage::ModelLoad, Cause::ModelLoadFailed)
            .bind(
                FailureSubjectV1::Attempt {
                    attempt_id: bound.attempt_id.clone(),
                },
                None,
                true,
                false,
            )
            .unwrap();
        k.transition_attempt(
            Operation {
                fence: f,
                key: "fail",
            },
            &bound.attempt_id,
            1,
            Transition::Failed(&fail),
        )
        .unwrap();
        let h = k.foreground_head(ws, &bot, l).unwrap();
        k.rotate_foreground(
            Operation {
                fence: f,
                key: "reset",
            },
            &bot,
            l,
            h.revision,
            "reset",
            None,
        )
        .unwrap();
        let child = k
            .retry_checked(
                Operation {
                    fence: f,
                    key: "retry",
                },
                &bound.attempt_id,
                2,
                |_| true,
            )
            .unwrap();
        if mutation == "catalog" {
            std::fs::write(&providers, format!("{config}  ")).unwrap();
        } else if revoke {
            std::fs::write(home.path().join("credentials.vault.json"), "{}").unwrap();
        }
        let stop = engine.shutdown.child_token();
        rt.start_due_work(stop.clone());
        let state = || {
            k.read_bot_projection_snapshot(ws, &bot, l, None, 32)
                .unwrap()
                .attempts
                .into_iter()
                .find(|a| a.attempt_id == child)
                .unwrap()
        };
        if !revoke {
            let (mut stream, _) = timeout(Duration::from_secs(6), listener.accept())
                .await
                .unwrap_or_else(|_| panic!("no request: {:?}", state().diagnostic_json))
                .unwrap();
            let body = read_http_request_body(&mut stream).await;
            assert!(body.contains("original-input-canary"));
            assert!(body.contains("No provider leakage"));
            assert!(!body.contains("unrelated-secret-canary"));
            write_sse_reply(&mut stream, "Confirmed answer").await;
        }
        timeout(Duration::from_secs(6), async {
            while !matches!(state().state.as_str(), "failed" | "answered") {
                tokio::time::sleep(Duration::from_millis(10)).await
            }
        })
        .await
        .unwrap();
        let a = state();
        if revoke {
            assert_eq!(a.state, "failed");
            assert!(a.model_turn_id.is_none());
            assert_eq!(a.failure_cause_code.as_deref(), Some("MODEL_MISMATCH"));
            assert!(!a.diagnostic_json.unwrap().contains("canary"));
            assert!(
                timeout(Duration::from_millis(100), listener.accept())
                    .await
                    .is_err()
            );
        } else {
            assert_eq!(a.state, "answered");
            assert!(a.timeline_message_id.is_some());
        }
        assert_eq!(k.foreground_head(ws, &bot, l).unwrap().generation, 1);
        stop.cancel();
        engine.shutdown.cancel();
    }
}

#[tokio::test]
async fn gate_continuation_runs_isolated_once_for_the_creator() {
    use peer_store::matter::v10::*;
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let engine = start_engine(home.path(), Some(mock_loopback_loader(endpoint)));
    let rt = &engine.project_host;
    let (entry, _) = rt.host.bind_workspace(project.path(), None).unwrap();
    let ws = &entry.workspace_id;
    let bot = register_scoped(rt, ws);
    rt.host.ensure_lease(ws).unwrap();
    rt.set_recovery_ready(ws);
    let mut k = MatterKernelV10::open_live(home.path()).unwrap();
    let logical = k.logical_for_bot(ws, &bot).unwrap().unwrap();
    let writer = k.workspace_writer_state(ws).unwrap().unwrap();
    let fence = Fence {
        workspace: ws,
        owner: rt.host.host_id(),
        generation: writer.generation,
        now: peer_project_agent::parse_iso_ms(&now_iso()).unwrap(),
    };
    let run = Run {
        matter: "subject",
        run: "creator",
        epoch: 0,
        version: 1,
    };
    k.initialize_run(
        Operation {
            key: "start",
            fence,
        },
        &logical,
        run,
        "session",
        &json!({"deliveryContract":"code_patch","executionMode":"write","isolation":"worktree"}),
        60000,
    )
    .unwrap();
    let mut gate = String::new();
    for revision in 1..=4 {
        gate = k
            .evaluate_and_record_autonomous_retry(
                Operation {
                    key: &format!("retry-{revision}"),
                    fence,
                },
                run,
                revision,
                Retry::HandoffRun,
                false,
                false,
            )
            .unwrap();
    }
    k.answer_decision_gate(
        Operation {
            key: "decision",
            fence,
        },
        &gate,
        1,
        &json!([{"continue":"decision-token"}]),
    )
    .unwrap();
    let stop = engine.shutdown.child_token();
    rt.start_due_work(stop.clone());
    let (mut stream, _) = timeout(Duration::from_secs(8), listener.accept())
        .await
        .unwrap()
        .unwrap();
    let body = read_http_request_body(&mut stream).await;
    assert!(body.contains("decision-token"));
    write_sse_reply(&mut stream, "Acknowledged decision").await;
    timeout(Duration::from_secs(8), async {
        loop {
            let snap = k
                .read_bot_projection_snapshot(ws, &bot, &logical, None, 32)
                .unwrap();
            assert!(snap.mailbox.iter().all(|m| m.kind == "escalation"));
            if snap.timeline.len() == 2 {
                assert!(snap.results.is_empty());
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        timeout(Duration::from_millis(150), listener.accept())
            .await
            .is_err()
    );
    stop.cancel();
    engine.shutdown_and_drain().await;
}

#[cfg(unix)]
fn probe_unknown_inbox(home: &std::path::Path, w: &str, l: &str) {
    use peer_store::matter::{
        MATTER_DATABASE,
        v10::{Fence, MatterKernelV10},
    };
    let source = rusqlite::Connection::open(home.join(MATTER_DATABASE)).unwrap();
    for sql in [
        "DELETE FROM foreground_execution_records WHERE record_id LIKE 'acp-closed:%'",
        "DELETE FROM foreground_execution_state",
        "DELETE FROM foreground_execution_records WHERE record_id LIKE 'harness-terminal-%'",
        "UPDATE timeline_outbox SET payload_json=json_set(payload_json,'$.matterId','bound') WHERE entity_kind='input'",
        "",
    ] {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join(MATTER_DATABASE);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        source
            .execute("VACUUM INTO ?", [path.to_str().unwrap()])
            .unwrap();
        let db = rusqlite::Connection::open(&path).unwrap();
        // VACUUM INTO creates a rollback-journal image. Finish provisioning
        // this fixture before presenting it to the WAL-only live reader.
        db.pragma_update(None, "journal_mode", "WAL").unwrap();
        let (owner, writer, until): (String, i64, i64) = db
            .query_row(
                "SELECT owner,generation,lease_until FROM workspace_writer WHERE workspace_id=?",
                [w],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        let (bot,generation):(String,i64)=db.query_row("SELECT binding_json->>'bot',generation FROM input_admissions WHERE logical_conversation_id=?",[l],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
        if !sql.is_empty() {
            assert_eq!(db.execute(sql, []).unwrap(), 1)
        }
        let fence = Fence {
            workspace: w,
            owner: &owner,
            generation: writer,
            now: until - 1,
        };
        let mut k = MatterKernelV10::open_live(home.path()).unwrap();
        let reached = std::cell::Cell::new(false);
        assert!(
            k.claim_checked_inbox_batch(
                fence,
                &bot,
                l,
                generation,
                &["unrelated".to_owned()],
                &"a".repeat(64),
                None,
                || Ok(None),
                |_, _| {
                    reached.set(true);
                    !sql.is_empty()
                }
            )
            .is_err(),
            "{sql}"
        );
        assert_eq!(reached.get(), sql.is_empty(), "{sql}");
        assert!(k.erase_workspace(fence, false).is_err());
    }
}

#[tokio::test]
async fn maintenance_pass_only_loads_a_model_for_due_material() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let loader = mock_loopback_loader(format!("http://{}/v1", listener.local_addr().unwrap()));
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let engine = start_engine(
        home.path(),
        Some(Arc::new(move |a, b, c, d, e| {
            count.fetch_add(1, Ordering::SeqCst);
            loader(a, b, c, d, e)
        })),
    );
    let rt = &engine.project_host;
    let (entry, profile) = rt
        .host
        .bind_workspace(project.path(), Some("Maintenance"))
        .unwrap();
    let ws = &entry.workspace_id;
    catalog(home.path(), "mock-concurrent");
    register_scoped(rt, ws);
    rt.host.ensure_lease(ws).unwrap();
    rt.host.logical_main(&profile).unwrap();
    rt.set_recovery_ready(ws);
    let cancel = CancellationToken::new();
    let at = now_iso();
    let mut heartbeat = peer_store::matter::v10::WorkspaceHeartbeat::open(home.path()).unwrap();
    let pass = || rt.run_maintenance_pass(&cancel, &at, None);
    rt.run_maintenance_pass(&cancel, &at, Some(&mut heartbeat));
    assert!(rt.active_maintenance.lock().unwrap().is_empty());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let episodes = rt.host.memory_curator().episodes();
    episodes.append_episode(&serde_json::from_value(json!({
        "id":"episode-1","workspaceId":ws,"anchorMessageId":"msg-1","memorySourceOrigin":"matter_delivery",
        "summary":"Project uses Cargo","openedAt":at,"closedAt":at,"trigger":"task_events","fingerprint":"fp-1"
    })).unwrap()).unwrap();
    let need = rt.host.maintenance_preflight(ws, &at, Some(&mut heartbeat));
    assert!(need.needs_model && need.needs_run, "{need:?}");
    pass();
    timeout(Duration::from_secs(10), async {
        let (mut stream, _) = listener.accept().await.unwrap();
        assert!(
            read_http_request_body(&mut stream)
                .await
                .contains("Project uses Cargo")
        );
        write_sse_reply(&mut stream, r#"{"candidates":[]}"#).await;
        while !rt.active_maintenance.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        episodes.read_clock(ws).last_run_at.as_deref(),
        Some(at.as_str())
    );
    assert!(episodes.next_unextracted(ws).is_none());
    pass();
    assert!(rt.active_maintenance.lock().unwrap().is_empty());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn r43_host_configure_16_empty_bots_lazy_and_fast() {
    let home = tempfile::tempdir().unwrap();
    let profiles = peer_project_agent::BotProfileStore::new(home.path());
    for i in 0..16usize {
        let ws = format!("ws-empty-{i:02}");
        let conv = uuid::Uuid::new_v4().to_string();
        let salt = format!("empty-{i}");
        profiles
            .create(&peer_project_agent::profile::CreateBotProfile {
                workspace_id: &ws,
                display_name: &format!("Empty {i}"),
                managed: false,
                agent_conversation_id: &conv,
                avatar_salt: &salt,
            })
            .unwrap();
    }
    let engine = start_engine(home.path(), None);
    let t0 = std::time::Instant::now();
    let status = engine
        .project_host
        .configure(json!({ "enabled": true }))
        .await
        .unwrap();
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1_000.0;
    assert_eq!(status["enabled"], true);
    assert_eq!(status["ownedWorkspaces"].as_array().unwrap().len(), 0);
    eprintln!("BENCH host_configure_16_empty_bots: {elapsed_ms:.2}ms");
    assert!(
        elapsed_ms < 50.0,
        "expected hostConfigure for 16 empty bots < 50ms, got {elapsed_ms:.2}ms"
    );
    engine.shutdown_and_drain().await;
}

#[cfg(all(feature = "local-daily", not(feature = "local-acceptance")))]
#[tokio::test]
async fn daily_first_input_only_obtains_the_requested_idle_project_writer() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let engine = start_engine(home.path(), None);
    let rt = &engine.project_host;
    let (p, _) = rt.host.bind_workspace(work.path(), Some("First")).unwrap();
    let (other, _) = rt.host.bind_workspace(second.path(), Some("Second")).unwrap();
    let ws = &p.workspace_id;
    register_scoped(rt, ws);
    assert!(!rt.host.holds_lease(ws));
    assert!(!rt.host.holds_lease(&other.workspace_id));
    rt.mark_yielded(ws);
    assert!(!rt.desktop_input_writer(ws));
    assert!(!rt.host.holds_lease(ws));
    rt.clear_yield_cooldown(ws);
    rt.enabled.store(false, Ordering::SeqCst);
    assert!(!rt.desktop_input_writer(ws));
    rt.enabled.store(true, Ordering::SeqCst);
    assert!(rt.desktop_input_writer(ws));
    let epoch = rt.host.lease_epoch(ws).unwrap();
    assert!(rt.desktop_input_writer(ws));
    assert_eq!(rt.host.lease_epoch(ws).as_ref(), Some(&epoch));
    assert!(rt.host.holds_lease(ws));
    assert!(!rt.is_workspace_ready(ws));
    assert!(!rt.host.holds_lease(&other.workspace_id));
    rt.host.release_lease(ws).unwrap();
    engine.shutdown.cancel();
}
