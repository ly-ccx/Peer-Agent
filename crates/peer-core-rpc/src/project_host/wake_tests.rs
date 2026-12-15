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

pub(super) fn start_engine(home: &Path, model_loader: Option<ModelLoader>) -> Arc<CoreEngine> {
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
async fn panicking_pump_retries_on_heartbeat_and_leaves_other_workspaces_running() {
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

    submit(runtime, first, "interrupted");
    runtime.wake_workspace_for_user_input(first);
    timeout(DEADLINE, entered.notified()).await.unwrap();
    submit(runtime, first, "coalesced");
    runtime.wake_workspace_for_user_input(first);
    assert!(runtime.wakes.lock().unwrap().pending.contains(first));

    release.notify_one();
    wait_for_pump_exit(runtime, first).await;
    assert!(runtime.wakes.lock().unwrap().pending.contains(first));
    assert!(runtime.host.inputs().has_pending(first));

    // Drive another real pump on the same LocalSet after the first one panicked.
    submit(runtime, second, "independent");
    runtime.wake_workspace_for_user_input(second);
    wait_for_pump_exit(runtime, second).await;
    assert_eq!(
        runtime
            .host
            .inputs()
            .read_cursor(second)
            .unwrap()
            .as_deref(),
        Some("independent")
    );
    assert_eq!(attempts.load(Ordering::SeqCst), 2, "no immediate retry");

    runtime.heartbeat_and_check_takeovers().await;
    wait_for_pump_exit(runtime, first).await;
    assert_eq!(attempts.load(Ordering::SeqCst), 3);
    assert_eq!(
        runtime.host.inputs().read_cursor(first).unwrap().as_deref(),
        Some("coalesced")
    );
    assert!(!runtime.wakes.lock().unwrap().pending.contains(first));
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
    let engine = start_engine(home.path(), Some(loader));
    let runtime = &engine.project_host;
    let (entry, profile) = runtime
        .host
        .bind_workspace(project.path(), Some("Failure Bot"))
        .unwrap();
    let workspace = &entry.workspace_id;
    let conversation = profile.agent_conversation_id.unwrap();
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

    for (input, error) in [
        ("model-unavailable", "MODEL_UNAVAILABLE"),
        ("tick-failed", "TICK_FAILED"),
        ("later-input", "MODEL_UNAVAILABLE"),
    ] {
        submit(runtime, workspace, input);
        if error == "TICK_FAILED" {
            runtime.host.prepare_input_delivery(workspace).unwrap();
            runtime.publish_tick_result(
                workspace,
                Some(&conversation),
                (false, 0),
                &engine.shutdown,
                Err(ProjectError::code(error)),
            );
        } else {
            runtime.wake_workspace_for_user_input(workspace);
            wait_for_pump_exit(runtime, workspace).await;
        }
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
        assert_eq!(
            runtime
                .host
                .inputs()
                .read_cursor(workspace)
                .unwrap()
                .as_deref(),
            Some(input)
        );
        let history = peer_store::ConversationStore::new(home.path())
            .read_committed(&conversation, None, 1024 * 1024)
            .unwrap()
            .history;
        assert!(history.messages.iter().any(|msg| {
            msg["card"] == "agent_unavailable"
                && msg["meta"]["errorCode"] == error
                && msg["replyTo"]
                    .as_array()
                    .is_some_and(|anchors| anchors.contains(&json!(format!("input-{input}"))))
        }));
    }
    drop(lines);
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
    std::fs::write(
        home.path().join("llm-providers.json"),
        json!({"version": 2, "channels": [], "models": []}).to_string(),
    )
    .unwrap();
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
                provider_id: "loopback".into(),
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
    let conversation = profile.agent_conversation_id.unwrap();
    let lock = peer_store::ModelConfigStore::new(home.path())
        .begin(Duration::ZERO, None)
        .unwrap();
    submit(runtime, workspace, "input-under-lock");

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
            .conversations()
            .read_committed(&conversation, None, 1024 * 1024)
            .unwrap()
            .history
            .messages
    };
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
    assert!(!runtime.host.inputs().has_pending(workspace));
    assert_eq!(
        runtime
            .host
            .find_reply_for_input(workspace, "input-under-lock")
            .unwrap()
            .unwrap()["content"],
        "Recovered"
    );
    runtime.heartbeat_and_check_takeovers().await;
    wait_for_pump_exit(runtime, workspace).await;
    assert!(
        timeout(Duration::from_millis(50), listener.accept())
            .await
            .is_err()
    );
    assert_eq!(
        read_history()
            .iter()
            .filter(|row| row["kind"] == "agent_turn")
            .count(),
        1
    );
    engine.shutdown_and_drain().await;
}

#[tokio::test]
async fn published_interaction_model_notifies_once_after_a_long_rebuild() {
    let home = tempfile::tempdir().unwrap();
    let checkout = tempfile::tempdir().unwrap();
    let engine = start_engine(home.path(), None);
    let runtime = &engine.project_host;
    let (workspace, profile) = runtime
        .host
        .bind_workspace(checkout.path(), Some("Bot"))
        .unwrap();
    let workspace_id = workspace.workspace_id;
    let conversation = profile.agent_conversation_id.unwrap();
    let at = "2026-11-19T03:00:00.000Z";
    let append = |id: &str, content: &str| {
        runtime
            .host
            .conversations()
            .append_message_idempotent(
                &conversation,
                &json!({
                    "id": id, "role": "assistant", "kind": "agent_reply",
                    "content": content, "createdAt": at
                }),
                at,
                None,
            )
            .unwrap();
    };
    let bulk = "x".repeat(700_000);
    append("reply-bulk-a", &bulk);
    append("reply-bulk-b", &bulk);
    let opts = peer_project_agent::ReadConversationOptions {
        view: Some("interactions".into()),
        ..Default::default()
    };
    let settled = |value: &Value| {
        value["ok"] == true
            && value.get("availability").is_none()
            && value.get("pendingInputsErrorCode").is_none()
    };
    let mut warm = Value::Null;
    for _ in 0..400 {
        warm = runtime
            .host
            .directory()
            .read_conversation(&workspace_id, &opts);
        if settled(&warm) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(settled(&warm), "{warm}");
    let before = runtime.model_publish_notices.load(Ordering::Relaxed);
    std::fs::remove_dir_all(home.path().join("cache/read-models/interactions")).unwrap();
    append("reply-next", "after the index was dropped");
    let mut healed = Value::Null;
    for _ in 0..400 {
        healed = runtime
            .host
            .directory()
            .read_conversation(&workspace_id, &opts);
        if settled(&healed) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(settled(&healed), "{healed}");
    // The index thread persists the model, then notifies. A settled read can
    // observe the file before that callback increments the counter.
    let mut notices = before;
    for _ in 0..50 {
        notices = runtime.model_publish_notices.load(Ordering::Relaxed);
        if notices > before {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        notices,
        before + 1,
        "a dropped interaction cache publishes once"
    );
    runtime
        .host
        .directory()
        .read_conversation(&workspace_id, &opts);
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        runtime.model_publish_notices.load(Ordering::Relaxed),
        before + 1
    );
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

    // Drive a real failed user input through the workspace pump so
    // heartbeat_paused_inputs and Model delivery blocker are populated naturally.
    submit(runtime, &workspace, "failed-user-input");
    runtime.wake_workspace_for_user_input(&workspace);
    wait_for_pump_exit(runtime, &workspace).await;
    assert!(
        runtime.is_paused_after_failure(&workspace),
        "idle workspace with paused user input should pause heartbeat"
    );

    // A persisted Matter question alone must pierce the stale user failure pause.
    use peer_runtime::parent_coordination::{
        journal::{Binding, Command as JournalCommand, Transaction},
        validate_parent_question,
    };
    let parent = runtime
        .host
        .profiles()
        .read(&workspace)
        .unwrap()
        .agent_conversation_id
        .unwrap();
    let matter = peer_project_agent::matter::MatterService::new(home.path())
        .create_user(
            &workspace,
            "wake-matter",
            serde_json::from_value(
                json!({"title":"Wake","goal":"Choose a path","doneMeans":"Answered"}),
            )
            .unwrap(),
        )
        .unwrap();
    let thread = matter.receipt["matterId"].as_str().unwrap();
    super::handoff_recovery_tests::fixture::seed_active_run(
        home.path(),
        &workspace,
        thread,
        "wake-session",
        "wake-plan",
    );
    runtime.host.supervisor().save_plan_json(&json!({
        "planId":"wake-plan","conversationId":"worker","title":"Question","status":"accepted","updatedAt":now_iso(),
        "delegationOrigin":{"workspaceId":workspace,"parentConversationId":parent,
            "workerConversationId":"worker","sessionId":"wake-session","executionGeneration":"execution",
            "matterId":thread,"matterThreadConversationId":thread,"depth":1,"phase":"running","readOnly":true},
        "runner":{"status":"blocked","blockedReason":"waiting_parent_agent"}
    })).unwrap();
    let question = Transaction {
        binding: Binding {
            workspace_id: workspace.clone(),
            parent_conversation_id: parent,
            session_id: "wake-session".into(),
            follow_up_epoch: 0,
            execution_epoch: "execution".into(),
            goal_revision: 0,
            plan_id: "wake-plan".into(),
            worker_conversation_id: "worker".into(),
            matter_id: Some(thread.into()),
            target_conversation_id: Some(thread.into()),
        },
        at: now_iso(),
        now_ms: 0,
        command: JournalCommand::Question {
            call_id: "q1".into(),
            legacy_request_id: None,
            payload: validate_parent_question(json!({"question":"Which path?"})).unwrap(),
            checkpoint_ref: "checkpoint".into(),
            max_rounds: 6,
            answer_observed_without_progress: false,
        },
    };
    runtime
        .host
        .coordination()
        .append_event(&workspace, question.event())
        .unwrap();
    assert!(!runtime.host.inbox().has_pending(&workspace));
    assert!(runtime.host.has_pending_wake_work(&workspace));
    assert!(!runtime.is_paused_after_failure(&workspace));
    assert!(
        runtime
            .host
            .conversations()
            .read_metadata(thread)
            .unwrap()
            .metadata
            .is_none()
    );
    runtime.wake_workspace_from_heartbeat(&workspace);
    wait_for_pump_exit(runtime, &workspace).await;
    let state = runtime.host.coordination().read_state(&workspace).unwrap();
    let wake = state["parentCoordination"]["wakes"]
        .as_object()
        .unwrap()
        .values()
        .next()
        .unwrap();
    assert_eq!(wake["attempts"], 1, "{wake}");
    assert!(!runtime.host.has_pending_wake_work(&workspace));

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
            .contains_key(&workspace)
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
async fn external_engine_wake_delivers_without_peer_core_model_and_preserves_resume_session() {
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
    std::fs::write(&bin_path, script).unwrap();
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
    let conversation = profile.agent_conversation_id.unwrap();

    runtime
        .host
        .profiles()
        .set_runtime_binding(
            &workspace,
            Some(RuntimeBinding {
                kind: RuntimeKind::ClaudeCode,
                instance_id: Some("claude-code-default".into()),
                model: Some("claude-sonnet-4-5".into()),
                effort: None,
                ..Default::default()
            }),
        )
        .unwrap();

    // Turn 1: direct user input establishes real native session "claude-live-sess-42"
    submit(runtime, &workspace, "seed-session-1");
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
        .conversations()
        .read_committed(&conversation, None, 1024 * 1024)
        .unwrap()
        .history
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
        .expect("external engine should commit a wake reply");
    assert_eq!(
        wake_reply["content"],
        "Background worker result delivered by Claude Code."
    );
    assert_eq!(wake_reply["proactive"], true);
    assert_eq!(
        wake_reply["runtimeIdentity"]["runRuntimeKind"],
        "claude_code"
    );
    assert!(
        wake_reply["meta"]["wakeEventIds"]
            .as_array()
            .is_some_and(|ids| ids.contains(&json!("ev-ext-wake-99"))),
        "wake reply must record wakeEventIds: {wake_reply:?}"
    );

    // Verify native Claude resume session continuity was preserved
    let log = std::fs::read_to_string(&log_path).unwrap();
    let first_session = history
        .iter()
        .find_map(|row| row["runtimeProtocol"]["sessionId"].as_str())
        .expect("first turn should commit a Claude native sessionId");
    assert!(
        log.contains(&format!("\"--resume\", \"{first_session}\"")),
        "external wake must resume the existing Claude native session {first_session}: {log}"
    );
    assert!(log.contains("worker-sess-99"), "{log}");
    engine.shutdown_and_drain().await;
}

#[cfg(unix)]
#[tokio::test]
async fn acp_terminal_denial_does_not_replay_on_heartbeats_and_retry_uses_a_new_attempt() {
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
    let script = r#"#!/usr/bin/env python3
import json, pathlib, sys

if "--version" in sys.argv:
    print("fixture v2.4.5")
    sys.exit(0)

home = pathlib.Path(__file__).parent
log = home / "prompts.log"
protected = str(home / ".peer-agent/goal-plans/worktrees/fixture/test-marker")
session = "session-denial"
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
        reply(id_, protocolVersion=1, agentCapabilities={"loadSession": True},
              agentInfo={"name": "fixture", "version": "2.4.5"})
    elif method in ("session/new", "session/load"):
        reply(id_, sessionId=session, models={"currentModelId": "fixture-model",
              "availableModels": [{"modelId": "fixture-model", "name": "Fixture"}]})
    elif method == "session/prompt":
        text = "".join(part.get("text", "") for part in frame["params"]["prompt"])
        wake = text.rfind("[Host background wake notification") > text.rfind("smoke-test-request")
        previous = log.read_text() if log.exists() else ""
        with log.open("a") as journal:
            journal.write("wake\n" if wake else "user\n")
        if wake or "user\n" in previous:
            text = "Background result delivered." if wake else "Explicit retry completed."
            update("agent_message_chunk", content={"type": "text", "text": text})
            reply(id_, stopReason="end_turn")
            continue
        prompt = id_
        call = {"toolCallId": "blocked-edit", "kind": "edit", "title": "File " + protected,
                "locations": [{"path": protected}], "rawInput": {"toolName": "edit_file", "path": protected},
                "status": "pending"}
        update("tool_call", **call)
        emit(id="review-write", method="session/request_permission", params={
            "sessionId": session, "toolCall": call, "options": [
                {"optionId": "accept", "name": "Accept", "kind": "allow_once"},
                {"optionId": "deny", "name": "Deny", "kind": "reject_once"},
            ]
        })
    elif id_ == "review-write":
        assert frame["result"]["outcome"]["optionId"] == "deny", frame
        update("tool_call_update", toolCallId="blocked-edit", status="failed",
               rawOutput={"error": "permission denied for " + protected})
        reply(prompt, stopReason="end_turn")
    elif id_ is not None:
        reply(id_)
"#;
    fs::write(&binary, script).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    let store = RuntimeInstanceStore::new(home.path());
    let mut settings = preset(ManifestCatalog::get("opencode").unwrap()).settings;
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
    let conversation = profile.agent_conversation_id.unwrap();
    runtime
        .host
        .profiles()
        .set_runtime_binding(
            workspace,
            Some(RuntimeBinding {
                kind: RuntimeKind::Acp,
                instance_id: Some(instance_id),
                acp_product_id: Some("opencode".into()),
                model: Some("fixture-model".into()),
                ..Default::default()
            }),
        )
        .unwrap();

    let history = || {
        runtime
            .host
            .conversations()
            .read_committed(&conversation, None, 1024 * 1024)
            .unwrap()
            .history
            .messages
    };
    runtime
        .host
        .submit_user_input(workspace, "denied-input", "smoke-test-request", None)
        .unwrap();
    runtime.wake_workspace_for_user_input(workspace);
    wait_for_pump_exit(runtime, workspace).await;
    let before = history();
    let failure = before
        .iter()
        .find(|row| row["card"] == "agent_unavailable")
        .expect("first attempt must record its failure");
    assert_eq!(failure["meta"]["errorCode"], "acp_permission_interrupted");
    assert_eq!(
        failure["meta"]["diagnostic"],
        json!({
            "denialReasonCode": "managed_worktree_write_denied", "deniedTool": "file_edit",
            "deniedToolName": "edit_file", "deniedTargetCategory": "managed_worktree"
        })
    );
    let original = failure["turnId"].as_str().unwrap();
    let turn = before
        .iter()
        .find(|row| row["kind"] == "agent_turn" && row["turnId"] == original)
        .unwrap();
    let step = &turn["rounds"][0]["toolCalls"][0];
    assert_eq!(step["name"], "edit_file");
    assert_eq!(step["input"], json!({}));
    assert_eq!(step["result"]["denial"], failure["meta"]["diagnostic"]);
    assert!(step["trace"]["targetSummary"].is_null());
    assert!(!before.iter().any(|row| row["kind"] == "agent_reply"));
    assert!(before.iter().any(|row| row["turnId"] == original && row["runtimeProtocol"]["status"] == "completed"));
    assert!(
        !serde_json::to_string(&before)
            .unwrap()
            .contains(protected.to_str().unwrap())
    );
    assert!(!protected.exists());
    assert!(!runtime.host.inputs().has_pending(workspace));

    // Rewind only the execution cursor to exercise recovery of old persisted input
    // and then drive the actual heartbeat scheduler with a Worker inbox event.
    assert!(
        runtime
            .host
            .inputs()
            .requeue_executed(workspace, "denied-input", true)
            .unwrap()
    );
    for pass in 0..5 {
        if pass == 1 {
            runtime
                .host
                .inbox()
                .append(
                    workspace,
                    &[json!({
                        "eventId": "item-357-background-result", "kind": "session_ended",
                        "workspaceId": workspace, "sessionId": "worker-item-357",
                        "at": "2026-12-10T00:00:00.000Z",
                        "payload": {"status": "completed", "summary": "Build passed."}
                    })],
                )
                .unwrap();
        }
        runtime.heartbeat_and_check_takeovers().await;
        wait_for_pump_exit(runtime, workspace).await;
        let rows = history();
        assert_eq!(
            rows.iter()
                .filter(|row| row["card"] == "agent_unavailable")
                .count(),
            1
        );
        assert_eq!(
            rows.iter()
                .filter(|row| row["kind"] == "agent_turn" && row["turnKind"] == "user")
                .count(),
            1
        );
        assert!(
            !rows
                .iter()
                .any(|row| row["meta"]["errorCode"] == "BACKGROUND_VERSION_CHANGED")
        );
    }
    assert_eq!(fs::read_to_string(&prompt_log).unwrap(), "user\nwake\n");
    assert!(
        history().iter().any(
            |row| row["turnKind"] == "wake" && row["content"] == "Background result delivered."
        )
    );

    for expected in ["user\nwake\nuser\n", "user\nwake\nuser\nuser\n"] {
        assert_eq!(
            runtime.host.retry_turn(workspace, original).unwrap()["requeued"],
            1
        );
        runtime.wake_workspace_for_user_input(workspace);
        wait_for_pump_exit(runtime, workspace).await;
        assert_eq!(fs::read_to_string(&prompt_log).unwrap(), expected);
    }
    let rows = history();
    let retries: Vec<_> = rows
        .iter()
        .filter(|row| row["kind"] == "agent_reply" && row["content"] == "Explicit retry completed.")
        .collect();
    assert_eq!(retries.len(), 2);
    assert_ne!(retries[0]["turnId"], original);
    assert_ne!(retries[0]["turnId"], retries[1]["turnId"]);
    assert_eq!(
        rows.iter()
            .filter(|row| row["card"] == "agent_unavailable")
            .count(),
        1
    );
    engine.shutdown_and_drain().await;
}

fn seed_awaiting_review_matter(
    home: &Path,
    scope: &str,
    op: &str,
    title: &str,
    session_id: &str,
    activity_id: &str,
) -> String {
    use peer_project_agent::matter::{Brief, MatterService};
    use peer_store::matter::{Activity, MatterStore, MatterStoreResult, MatterVersions};

    let service = MatterService::new(home);
    let brief: Brief = serde_json::from_value(json!({
        "title": title,
        "goal": "Exercise concurrent candidate review scheduling",
        "constraints": [],
        "doneMeans": "Verify candidate review completes"
    }))
    .unwrap();
    let opened = service.create_user(scope, op, brief).unwrap();
    let matter_id = opened.receipt["matterId"].as_str().unwrap().to_owned();
    let at = "2026-12-13T11:00:00.000Z";
    let run = json!({
        "sessionId": session_id,
        "state": "settled",
        "hostStatus": "result_ready",
        "executionMode": "write",
        "role": "worker",
        "briefRevision": 1,
        "followUpEpoch": 0,
        "candidateVerifierOutcome": "passed",
        "resultRevision": at,
    });
    MatterStore::new(home)
        .write(scope, |tx| -> MatterStoreResult<()> {
            let mut doc = tx.get(&matter_id)?;
            let versions = MatterVersions {
                revision: doc["revision"].as_u64().unwrap_or_default(),
                brief_revision: doc["briefRevision"].as_u64(),
            };
            doc["activeRunId"] = json!(session_id);
            tx.replace(&matter_id, versions, &doc)?;
            tx.link_run(&matter_id, session_id, 0, &run)?;
            tx.activity(
                &matter_id,
                &mut Activity {
                    activity_id: activity_id.into(),
                    seq: 0,
                    kind: "run_settled".into(),
                    actor_kind: "host".into(),
                    body: String::new(),
                    payload: run.clone(),
                    operation_id: format!("op-{activity_id}"),
                    created_at: at.into(),
                },
            )?;
            tx.enqueue(
                &matter_id,
                activity_id,
                "wake_matter_thread",
                &json!({
                    "sessionId": session_id,
                    "followUpEpoch": 0,
                    "status": "result_ready",
                    "wakeKind": "session_ended",
                    "resultRevision": at,
                    "briefRevision": 1,
                }),
            )?;
            Ok(())
        })
        .unwrap();
    matter_id
}

#[tokio::test]
async fn renewing_lease_does_not_schedule_foreground_ticks_for_a_review_only_wake() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let engine = start_engine(home.path(), None);
    let runtime = &engine.project_host;
    let (entry, _) = runtime.host.bind_workspace(project.path(), None).unwrap();
    let ws = &entry.workspace_id;
    runtime.host.ensure_lease(ws).unwrap();
    runtime.set_recovery_ready(ws);
    let matter = seed_awaiting_review_matter(
        home.path(),
        ws,
        "review-only",
        "Review only",
        "review-session",
        "review-activity",
    );
    let cancel = CancellationToken::new();
    let permits = runtime.host.claim_candidate_review_permits(ws, &cancel);
    assert_eq!(permits.len(), 1);
    assert_eq!(permits[0].matter_id(), matter);
    assert!(runtime.host.has_pending_work(ws));

    // A claimed review stays pending until the turn commits its receipt.
    // Repeated lease renewals must leave the serialized pump idle throughout.
    for _ in 0..3 {
        runtime.heartbeat_and_check_takeovers().await;
        assert_eq!(runtime.wakes.lock().unwrap().generation, 0);
        assert!(runtime.host.is_candidate_review_active(ws, &matter));
    }
    submit(runtime, ws, "foreground");
    assert!(runtime.has_pending_wake(ws));
}

#[tokio::test]
async fn concurrent_candidate_reviews_respect_cap_dedupe_and_never_block_main_chat() {
    use crate::ResolvedTurnModel;
    use peer_project_agent::{
        host::MAX_CONCURRENT_CANDIDATE_REVIEWS,
        matter::{DetailPage, MatterService},
    };
    use peer_runtime::model::{ModelConfig, wire::Wire};
    use tokio::{io::AsyncReadExt, net::TcpListener, sync::Barrier};

    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let review_barrier = Arc::new(Barrier::new(MAX_CONCURRENT_CANDIDATE_REVIEWS));
    let three_in_flight = Arc::new(Notify::new());
    let release_reviews = Arc::new(Notify::new());
    let review_entered = Arc::new(AtomicUsize::new(0));
    let review_in_flight = Arc::new(AtomicUsize::new(0));
    let review_max = Arc::new(AtomicUsize::new(0));

    let server = tokio::spawn({
        let review_barrier = Arc::clone(&review_barrier);
        let three_in_flight = Arc::clone(&three_in_flight);
        let release_reviews = Arc::clone(&release_reviews);
        let review_entered = Arc::clone(&review_entered);
        let review_in_flight = Arc::clone(&review_in_flight);
        let review_max = Arc::clone(&review_max);
        async move {
            let mut handlers = Vec::new();
            // Expect 4 candidate reviews + 1 foreground main-chat user turn = 5 requests.
            for _ in 0..5 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let review_barrier = Arc::clone(&review_barrier);
                let three_in_flight = Arc::clone(&three_in_flight);
                let release_reviews = Arc::clone(&release_reviews);
                let review_entered = Arc::clone(&review_entered);
                let review_in_flight = Arc::clone(&review_in_flight);
                let review_max = Arc::clone(&review_max);
                handlers.push(tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let (body_start, content_len) = loop {
                        let n = stream.read(&mut chunk).await.unwrap();
                        assert!(n > 0);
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
                    let body = String::from_utf8_lossy(&buf[body_start..body_start + content_len]);
                    let reply_text = if body.contains("Urgent main chat question") {
                        "Main chat answered without blocking."
                    } else {
                        let cur = review_in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                        review_max.fetch_max(cur, Ordering::SeqCst);
                        let seq = review_entered.fetch_add(1, Ordering::SeqCst) + 1;
                        if seq <= MAX_CONCURRENT_CANDIDATE_REVIEWS {
                            review_barrier.wait().await;
                            if seq == MAX_CONCURRENT_CANDIDATE_REVIEWS {
                                three_in_flight.notify_waiters();
                            }
                            release_reviews.notified().await;
                        }
                        review_in_flight.fetch_sub(1, Ordering::SeqCst);
                        "Candidate review confirmed ready."
                    };
                    let sse = format!(
                        "data: {{\"choices\":[{{\"index\":0,\"delta\":{{\"content\":{}}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n",
                        json!(reply_text)
                    );
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{sse}",
                        sse.len()
                    );
                    stream.write_all(response.as_bytes()).await.unwrap();
                }));
            }
            for task in handlers {
                task.await.unwrap();
            }
        }
    });

    let loader: ModelLoader = Arc::new(move |_, _, _, _, _| {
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
    });

    let engine = start_engine(home.path(), Some(loader));
    let runtime = &engine.project_host;
    let (entry, _) = runtime
        .host
        .bind_workspace(project.path(), Some("Concurrent Bot"))
        .unwrap();
    let workspace = entry.workspace_id;

    let matters: Vec<String> = (1..=4)
        .map(|idx| {
            seed_awaiting_review_matter(
                home.path(),
                &workspace,
                &format!("create-rpc-m{idx}"),
                &format!("RPC Matter {idx}"),
                &format!("rpc-sess-{idx}"),
                &format!("rpc-act-{idx}"),
            )
        })
        .collect();

    let three_ready = three_in_flight.notified();
    tokio::pin!(three_ready);
    three_ready.as_mut().enable();

    runtime.wake_workspace(&workspace);
    timeout(DEADLINE, &mut three_ready)
        .await
        .expect("three candidate reviews should run concurrently");

    let service = MatterService::new(home.path());
    for id in &matters[..3] {
        let detail = service.get(&workspace, id, &DetailPage::default()).unwrap();
        assert_eq!(detail["matter"]["candidateReview"]["phase"], "reviewing");
    }
    let m4 = service
        .get(&workspace, &matters[3], &DetailPage::default())
        .unwrap();
    assert_eq!(m4["matter"]["candidateReview"]["phase"], "awaiting_review");
    assert_eq!(
        runtime.host.active_candidate_review_count(&workspace),
        MAX_CONCURRENT_CANDIDATE_REVIEWS
    );
    // Repeated dispatch while at cap must neither double-launch any matter nor exceed the cap.
    assert_eq!(runtime.dispatch_candidate_reviews(&workspace), 0);
    assert_eq!(
        review_max.load(Ordering::SeqCst),
        MAX_CONCURRENT_CANDIDATE_REVIEWS
    );

    // While all 3 candidate reviews are still blocked in-flight, user input on main chat
    // must complete immediately without being blocked and without cancelling the reviews.
    runtime
        .host
        .submit_user_input(
            &workspace,
            "main-unblocked-input",
            "Urgent main chat question",
            None,
        )
        .unwrap();
    runtime.wake_workspace_for_user_input(&workspace);
    let reply = timeout(DEADLINE, async {
        loop {
            if let Ok(Some(msg)) = runtime
                .host
                .find_reply_for_input(&workspace, "main-unblocked-input")
            {
                return msg;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("main chat user input must not be blocked by concurrent candidate reviews");
    assert_eq!(reply["content"], "Main chat answered without blocking.");
    assert_eq!(
        runtime.host.active_candidate_review_count(&workspace),
        MAX_CONCURRENT_CANDIDATE_REVIEWS,
        "main chat input must not preempt independent matter candidate reviews"
    );

    // Release the 3 concurrent reviews; the 4th queued matter must auto-advance and finish.
    release_reviews.notify_waiters();
    timeout(DEADLINE, async {
        loop {
            let all_settled = matters.iter().all(|id| {
                service
                    .get(&workspace, id, &DetailPage::default())
                    .is_ok_and(|detail| {
                        detail["matter"]["candidateReview"]["phase"] == "awaiting_confirmation"
                    })
            });
            if all_settled && runtime.host.active_candidate_review_count(&workspace) == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("all 4 matters should complete candidate review");
    assert_eq!(
        review_max.load(Ordering::SeqCst),
        MAX_CONCURRENT_CANDIDATE_REVIEWS
    );

    server.await.unwrap();
    engine.shutdown_and_drain().await;
}

#[cfg(unix)]
#[tokio::test]
async fn acp_hung_candidate_review_times_out_backs_off_and_advances_queued_matter_in_project_host()
{
    use peer_project_agent::matter::{DetailPage, MatterService};
    use peer_protocol::{
        runtime_harness::{RuntimeBinding, RuntimeKind},
        runtime_manifest::RuntimeInstanceUpsertInput,
    };
    use peer_runtime::manifest::{ManifestCatalog, RuntimeInstanceStore, preset};
    use peer_store::matter::MatterStore;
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
session = "session-rpc-timeout"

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
        reply(id_, protocolVersion=1, agentCapabilities={{"loadSession": True}},
              agentInfo={{"name": "fixture", "version": "2.4.5"}})
    elif method in ("session/new", "session/load"):
        reply(id_, sessionId=session, models={{"currentModelId": "fixture-model",
              "availableModels": [{{"modelId": "fixture-model", "name": "Fixture"}}]}})
    elif method == "session/prompt":
        text = "".join(part.get("text", "") for part in frame["params"]["prompt"])
        if "acp-hung-1" in text:
            with open(hung_pid_file, "w", encoding="utf-8") as fh:
                fh.write(str(os.getpid()))
            time.sleep(30)
        else:
            update("agent_message_chunk", content={{"type": "text", "text": "ACP review complete."}})
            reply(id_, stopReason="end_turn")
    elif method == "session/cancel":
        pass
    elif id_ is not None:
        reply(id_)
"#
    );
    fs::write(&binary, &script).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    let store = RuntimeInstanceStore::new(home.path());
    let mut settings = preset(ManifestCatalog::get("opencode").unwrap()).settings;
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

    let m1 = seed_awaiting_review_matter(
        home.path(),
        &workspace,
        "create-acp-m1",
        "Hung ACP Matter 1",
        "acp-hung-1",
        "acp-act-1",
    );
    let healthy: Vec<String> = (2..=4)
        .map(|idx| {
            seed_awaiting_review_matter(
                home.path(),
                &workspace,
                &format!("create-acp-m{idx}"),
                &format!("Healthy ACP Matter {idx}"),
                &format!("acp-ok-{idx}"),
                &format!("acp-act-{idx}"),
            )
        })
        .collect();

    runtime.wake_workspace(&workspace);
    let service = MatterService::new(home.path());
    if timeout(DEADLINE, async {
        let mut last_heartbeat = tokio::time::Instant::now();
        loop {
            if last_heartbeat.elapsed() >= Duration::from_secs(2)
                && runtime.host.holds_lease(&workspace)
            {
                let _ = runtime.host.ensure_lease(&workspace);
                last_heartbeat = tokio::time::Instant::now();
            }
            let healthy_done = healthy.iter().all(|id| {
                service
                    .get(&workspace, id, &DetailPage::default())
                    .is_ok_and(|detail| {
                        detail["matter"]["candidateReview"]["phase"] == "awaiting_confirmation"
                    })
            });
            if healthy_done && runtime.host.active_candidate_review_count(&workspace) == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .is_err()
    {
        let phases: Vec<_> = std::iter::once(&m1)
            .chain(healthy.iter())
            .map(|id| {
                let phase = service
                    .get(&workspace, id, &DetailPage::default())
                    .map(|d| d["matter"]["candidateReview"].clone())
                    .unwrap_or(Value::Null);
                (id.clone(), phase)
            })
            .collect();
        let outbox = MatterStore::new(home.path())
            .read(&workspace, |read| read.unwrap().outbox(100))
            .unwrap_or_default();
        let active = runtime.host.active_candidate_review_count(&workspace);
        let pool = peer_runtime::harness::RuntimePool::global().status(home.path());
        panic!(
            "healthy ACP candidate reviews should all complete while hung matter backs off: active={active}, holds_lease={}, hung_pid_exists={}, phases={phases:?}, outbox={outbox:?}, pool={pool:?}",
            runtime.host.holds_lease(&workspace),
            hung_pid_file.exists(),
        );
    }

    // Verify matter 1 backed off with runtime_turn_timeout and did not leak any RuntimePool slot.
    let intents = MatterStore::new(home.path())
        .read(&workspace, |read| read.unwrap().outbox(100))
        .unwrap();
    let m1_intent = intents
        .iter()
        .find(|intent| intent.activity_id == "acp-act-1")
        .expect("matter 1 wake intent should remain pending in backoff");
    let retry = &m1_intent.payload["wakeRetry"];
    assert_eq!(retry["attempts"], 1);
    assert_eq!(retry["status"], "backoff");
    assert_eq!(retry["lastError"], "runtime_turn_timeout");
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
    let m1_detail = service
        .get(&workspace, &m1, &DetailPage::default())
        .unwrap();
    assert_eq!(
        m1_detail["matter"]["candidateReview"]["phase"],
        "awaiting_review"
    );
    engine.shutdown_and_drain().await;
}

pub(super) fn mock_loopback_loader(endpoint: String) -> ModelLoader {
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

async fn read_http_request_body(stream: &mut tokio::net::TcpStream) -> String {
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

async fn write_sse_reply(stream: &mut tokio::net::TcpStream, reply_text: &str) {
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

fn submit_matter_user_input(
    runtime: &ProjectHostRuntime,
    workspace: &str,
    matter_id: &str,
    input_id: &str,
    text: &str,
) {
    runtime
        .host
        .submit_matter_input(
            &peer_project_agent::SubmitInputRequest {
                workspace_id: workspace,
                input_id,
                surface: "desktop",
                text,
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
            matter_id,
        )
        .unwrap();
}

async fn wait_for_matter_reply(
    runtime: &ProjectHostRuntime,
    matter_id: &str,
    input_id: &str,
) -> Value {
    let expected_anchor = json!(format!("input-{input_id}"));
    timeout(DEADLINE, async {
        loop {
            if let Ok(committed) =
                runtime
                    .host
                    .conversations()
                    .read_committed(matter_id, None, 1024 * 1024)
                && let Some(msg) = committed.history.messages.into_iter().find(|row| {
                    row["kind"] == "agent_reply"
                        && row["replyTo"]
                            .as_array()
                            .is_some_and(|anchors| anchors.contains(&expected_anchor))
                })
            {
                return msg;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("matter thread user input should commit an agent_reply")
}

#[tokio::test]
async fn foreground_tick_dispatches_newly_due_candidate_reviews_off_workspace_lock() {
    use peer_project_agent::matter::{DetailPage, MatterService};
    use tokio::net::TcpListener;

    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let engine = start_engine(home.path(), Some(mock_loopback_loader(endpoint)));
    let runtime = &engine.project_host;
    let (entry, _) = runtime
        .host
        .bind_workspace(project.path(), Some("Off-Lock Tick Bot"))
        .unwrap();
    let workspace = entry.workspace_id;

    let home_path = home.path().to_path_buf();
    let seeded_matter = Arc::new(Mutex::new(None::<String>));
    let review_entered = Arc::new(Notify::new());
    let release_review = Arc::new(Notify::new());

    let server = tokio::spawn({
        let runtime = Arc::clone(runtime);
        let workspace = workspace.clone();
        let seeded_matter = Arc::clone(&seeded_matter);
        let review_entered = Arc::clone(&review_entered);
        let release_review = Arc::clone(&release_review);
        async move {
            let mut handlers = Vec::new();
            // 1: initial main-chat user turn (seeds a newly-due candidate review mid-tick),
            // 2: off-lock candidate review wake for that newly-due matter,
            // 3: second main-chat user turn while the candidate review is still in-flight.
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let runtime = Arc::clone(&runtime);
                let workspace = workspace.clone();
                let home_path = home_path.clone();
                let seeded_matter = Arc::clone(&seeded_matter);
                let review_entered = Arc::clone(&review_entered);
                let release_review = Arc::clone(&release_review);
                handlers.push(tokio::spawn(async move {
                    let body = read_http_request_body(&mut stream).await;
                    if body.contains("Main chat while review is running") {
                        write_sse_reply(&mut stream, "Second main-chat reply unblocked.").await;
                    } else if body.contains("Trigger newly due review") {
                        // Seed a brand-new due candidate review while the foreground tick
                        // still holds `workspace_lock`. The tick MUST NOT run it inline!
                        let m1 = seed_awaiting_review_matter(
                            &home_path,
                            &workspace,
                            "create-offlock-m1",
                            "Off-Lock Matter 1",
                            "offlock-sess-1",
                            "offlock-act-1",
                        );
                        *seeded_matter.lock().unwrap() = Some(m1);
                        write_sse_reply(&mut stream, "First main-chat reply.").await;
                    } else {
                        assert!(
                            runtime.workspace_lock(&workspace).try_lock().is_ok(),
                            "candidate review wake must execute off workspace_lock, never inline in foreground tick"
                        );
                        review_entered.notify_waiters();
                        release_review.notified().await;
                        write_sse_reply(&mut stream, "Off-lock candidate review done.").await;
                    }
                }));
            }
            for task in handlers {
                task.await.unwrap();
            }
        }
    });

    let entered = review_entered.notified();
    tokio::pin!(entered);
    entered.as_mut().enable();

    runtime
        .host
        .submit_user_input(
            &workspace,
            "offlock-main-1",
            "Trigger newly due review",
            None,
        )
        .unwrap();
    runtime.wake_workspace_for_user_input(&workspace);

    timeout(DEADLINE, &mut entered)
        .await
        .expect("newly-due candidate review should be dispatched off-lock after foreground tick");
    let m1 = seeded_matter
        .lock()
        .unwrap()
        .clone()
        .expect("matter should have been seeded during foreground tick");
    assert!(
        runtime.host.is_candidate_review_active(&workspace, &m1),
        "dispatched candidate review should be tracked in active_candidate_reviews"
    );

    // While the candidate review is still blocked in-flight, a second foreground main-chat
    // user input must complete immediately without being blocked by the review.
    runtime
        .host
        .submit_user_input(
            &workspace,
            "offlock-main-2",
            "Main chat while review is running",
            None,
        )
        .unwrap();
    runtime.wake_workspace_for_user_input(&workspace);
    let reply2 = timeout(DEADLINE, async {
        loop {
            if let Ok(Some(msg)) = runtime
                .host
                .find_reply_for_input(&workspace, "offlock-main-2")
            {
                return msg;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("main chat must not block on off-lock candidate review");
    assert_eq!(reply2["content"], "Second main-chat reply unblocked.");

    release_review.notify_waiters();
    let service = MatterService::new(home.path());
    timeout(DEADLINE, async {
        loop {
            let settled = service
                .get(&workspace, &m1, &DetailPage::default())
                .is_ok_and(|detail| {
                    detail["matter"]["candidateReview"]["phase"] == "awaiting_confirmation"
                });
            if settled && runtime.host.active_candidate_review_count(&workspace) == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("off-lock candidate review should settle cleanly");

    server.await.unwrap();
    engine.shutdown_and_drain().await;
}

#[tokio::test]
async fn stop_turn_cancels_only_target_candidate_review_while_main_chat_is_active() {
    use peer_project_agent::matter::{DetailPage, MatterService};
    use tokio::net::TcpListener;

    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let engine = start_engine(home.path(), Some(mock_loopback_loader(endpoint)));
    let runtime = &engine.project_host;
    let (entry, profile) = runtime
        .host
        .bind_workspace(project.path(), Some("Stop Review Active Main"))
        .unwrap();
    let workspace = entry.workspace_id;
    let main_conv = profile.agent_conversation_id.unwrap();

    let live_turns: Arc<Mutex<HashMap<String, String>>> = Arc::new(Mutex::new(HashMap::new()));
    runtime.host.runner().set_activity_listener(Some(Arc::new({
        let live_turns = Arc::clone(&live_turns);
        move |act, _| {
            if act.finished_at.is_none() {
                live_turns
                    .lock()
                    .unwrap()
                    .insert(act.conversation_id, act.turn_id);
            }
        }
    })));

    let m1 = seed_awaiting_review_matter(
        home.path(),
        &workspace,
        "create-stop-active-m1",
        "Stop Target Matter 1",
        "stop-active-sess-1",
        "stop-active-act-1",
    );
    let m2 = seed_awaiting_review_matter(
        home.path(),
        &workspace,
        "create-stop-active-m2",
        "Sibling Matter 2",
        "stop-active-sess-2",
        "stop-active-act-2",
    );

    let m1_entered = Arc::new(Notify::new());
    let m2_entered = Arc::new(Notify::new());
    let main_entered = Arc::new(Notify::new());
    let release_m1 = Arc::new(Notify::new());
    let release_m2 = Arc::new(Notify::new());
    let release_main = Arc::new(Notify::new());
    let stop_server = CancellationToken::new();

    let server = tokio::spawn({
        let m1_entered = Arc::clone(&m1_entered);
        let m2_entered = Arc::clone(&m2_entered);
        let main_entered = Arc::clone(&main_entered);
        let release_m1 = Arc::clone(&release_m1);
        let release_m2 = Arc::clone(&release_m2);
        let release_main = Arc::clone(&release_main);
        let stop_server = stop_server.clone();
        async move {
            let mut handlers = Vec::new();
            loop {
                let accepted = tokio::select! {
                    biased;
                    _ = stop_server.cancelled() => break,
                    res = listener.accept() => res,
                };
                let Ok((mut stream, _)) = accepted else {
                    break;
                };
                let m1_entered = Arc::clone(&m1_entered);
                let m2_entered = Arc::clone(&m2_entered);
                let main_entered = Arc::clone(&main_entered);
                let release_m1 = Arc::clone(&release_m1);
                let release_m2 = Arc::clone(&release_m2);
                let release_main = Arc::clone(&release_main);
                let stop_server = stop_server.clone();
                handlers.push(tokio::spawn(async move {
                    let body = read_http_request_body(&mut stream).await;
                    if body.contains("Keep main chat alive during review stop") {
                        main_entered.notify_waiters();
                        tokio::select! {
                            _ = release_main.notified() => {
                                write_sse_reply(&mut stream, "Main chat completed undisturbed.").await;
                            }
                            _ = stop_server.cancelled() => {}
                        }
                    } else if body.contains("stop-active-sess-1") {
                        m1_entered.notify_waiters();
                        tokio::select! {
                            _ = release_m1.notified() => {
                                write_sse_reply(&mut stream, "Should have been cancelled.").await;
                            }
                            _ = stop_server.cancelled() => {}
                        }
                    } else {
                        m2_entered.notify_waiters();
                        tokio::select! {
                            _ = release_m2.notified() => {
                                write_sse_reply(&mut stream, "Sibling matter review completed.").await;
                            }
                            _ = stop_server.cancelled() => {}
                        }
                    }
                }));
            }
            for task in handlers {
                let _ = task.await;
            }
        }
    });

    let wait_m1 = m1_entered.notified();
    let wait_m2 = m2_entered.notified();
    let wait_main = main_entered.notified();
    tokio::pin!(wait_m1);
    tokio::pin!(wait_m2);
    tokio::pin!(wait_main);
    wait_m1.as_mut().enable();
    wait_m2.as_mut().enable();
    wait_main.as_mut().enable();

    runtime
        .host
        .submit_user_input(
            &workspace,
            "stop-active-main-u1",
            "Keep main chat alive during review stop",
            None,
        )
        .unwrap();
    runtime.wake_workspace_for_user_input(&workspace);

    timeout(DEADLINE, &mut wait_main)
        .await
        .expect("main chat turn should reach mock server");
    // Now dispatch both candidate reviews off-lock while main chat is actively in-flight.
    assert_eq!(runtime.dispatch_candidate_reviews(&workspace), 2);
    timeout(DEADLINE, &mut wait_m1)
        .await
        .expect("matter 1 candidate review should reach mock server");
    timeout(DEADLINE, &mut wait_m2)
        .await
        .expect("matter 2 candidate review should reach mock server");

    let (m1_turn_id, main_turn_id) = timeout(DEADLINE, async {
        loop {
            let found = {
                let guard = live_turns.lock().unwrap();
                guard.get(&m1).cloned().zip(guard.get(&main_conv).cloned())
            };
            if let Some(pair) = found {
                return pair;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("both candidate review and main chat should publish live turn_ids");
    assert_ne!(m1_turn_id, main_turn_id);

    // Stop ONLY matter 1's candidate review turn_id while main chat and matter 2 are active.
    let stop = runtime.stop_turn(&workspace, &m1_turn_id);
    assert_eq!(
        stop,
        json!({ "ok": true, "turnId": m1_turn_id, "stopping": true })
    );

    // Matter 1 exits promptly while main chat and sibling matter 2 stay untouched.
    timeout(DEADLINE, async {
        while runtime.host.is_candidate_review_active(&workspace, &m1) {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("target candidate review must cancel and exit promptly");

    assert!(
        runtime
            .active_turns
            .lock()
            .unwrap()
            .get(&workspace)
            .is_some_and(|entry| !entry.cancel.is_cancelled()),
        "stopping a candidate review turn_id must NEVER cancel the active foreground main-chat turn"
    );
    assert!(
        runtime.host.is_candidate_review_active(&workspace, &m2),
        "stopping matter 1 must leave sibling matter 2 candidate review running"
    );

    // Release main chat and matter 2 (keep release_m1 held so any later retry cannot finish);
    // both main chat and sibling matter 2 complete cleanly while matter 1 never produced a reply.
    release_main.notify_waiters();
    release_m2.notify_waiters();

    let main_reply = timeout(DEADLINE, async {
        loop {
            if let Ok(Some(msg)) = runtime
                .host
                .find_reply_for_input(&workspace, "stop-active-main-u1")
            {
                return msg;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("main chat turn should complete normally");
    assert_eq!(main_reply["content"], "Main chat completed undisturbed.");

    let service = MatterService::new(home.path());
    timeout(DEADLINE, async {
        loop {
            let m2_done = service
                .get(&workspace, &m2, &DetailPage::default())
                .is_ok_and(|detail| {
                    detail["matter"]["candidateReview"]["phase"] == "awaiting_confirmation"
                });
            if m2_done && !runtime.host.is_candidate_review_active(&workspace, &m2) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("sibling matter 2 should complete candidate review");

    let m1_history = runtime
        .host
        .conversations()
        .read_committed(&m1, None, 1024 * 1024)
        .unwrap()
        .history
        .messages;
    assert!(
        !m1_history.iter().any(|row| row["kind"] == "agent_reply"),
        "stopped candidate review M1 must not have committed a reply"
    );

    stop_server.cancel();
    release_m1.notify_waiters();
    engine.shutdown_and_drain().await;
    server.await.unwrap();
}

#[tokio::test]
async fn stop_turn_cancels_concurrent_candidate_review_when_main_chat_is_idle() {
    use peer_project_agent::matter::{DetailPage, MatterService};
    use tokio::net::TcpListener;

    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let engine = start_engine(home.path(), Some(mock_loopback_loader(endpoint)));
    let runtime = &engine.project_host;
    let (entry, _) = runtime
        .host
        .bind_workspace(project.path(), Some("Stop Review Idle Main"))
        .unwrap();
    let workspace = entry.workspace_id;

    let live_turns: Arc<Mutex<HashMap<String, String>>> = Arc::new(Mutex::new(HashMap::new()));
    runtime.host.runner().set_activity_listener(Some(Arc::new({
        let live_turns = Arc::clone(&live_turns);
        move |act, _| {
            if act.finished_at.is_none() {
                live_turns
                    .lock()
                    .unwrap()
                    .insert(act.conversation_id, act.turn_id);
            }
        }
    })));

    let m1 = seed_awaiting_review_matter(
        home.path(),
        &workspace,
        "create-stop-idle-m1",
        "Stop Idle Matter 1",
        "stop-idle-sess-1",
        "stop-idle-act-1",
    );

    let review_entered = Arc::new(Notify::new());
    let release_review = Arc::new(Notify::new());
    let server = tokio::spawn({
        let review_entered = Arc::clone(&review_entered);
        let release_review = Arc::clone(&release_review);
        async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _ = read_http_request_body(&mut stream).await;
            review_entered.notify_waiters();
            release_review.notified().await;
            write_sse_reply(&mut stream, "Should have been stopped.").await;
        }
    });

    let entered = review_entered.notified();
    tokio::pin!(entered);
    entered.as_mut().enable();

    runtime.wake_workspace(&workspace);
    timeout(DEADLINE, &mut entered)
        .await
        .expect("candidate review should reach mock server");
    wait_for_pump_exit(runtime, &workspace).await;
    assert!(
        runtime.active_turns.lock().unwrap().is_empty(),
        "main chat must be idle during this test"
    );

    let m1_turn_id = timeout(DEADLINE, async {
        loop {
            if let Some(turn_id) = live_turns.lock().unwrap().get(&m1).cloned() {
                return turn_id;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("candidate review should publish a live turn_id");

    let stop = runtime.stop_turn(&workspace, &m1_turn_id);
    assert_eq!(
        stop,
        json!({ "ok": true, "turnId": m1_turn_id, "stopping": true }),
        "stopping a concurrent candidate review while main chat is idle must not return STALE_TURN"
    );

    timeout(DEADLINE, async {
        while runtime.host.active_candidate_review_count(&workspace) > 0 {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("stopped candidate review should exit promptly");

    assert_eq!(
        runtime.stop_turn(&workspace, &m1_turn_id),
        json!({ "ok": false, "code": "STALE_TURN" }),
        "stopping an already-finished candidate review turn_id should return STALE_TURN"
    );
    let service = MatterService::new(home.path());
    assert_eq!(
        service
            .get(&workspace, &m1, &DetailPage::default())
            .unwrap()["matter"]["candidateReview"]["phase"],
        "awaiting_review"
    );

    release_review.notify_waiters();
    server.await.unwrap();
    engine.shutdown_and_drain().await;
}

#[tokio::test]
async fn same_matter_preemption_avoids_hot_spin_and_wakes_workspace_on_early_return_and_guard_drop()
{
    use crate::ResolvedTurnModel;
    use peer_runtime::model::{ModelConfig, wire::Wire};
    use tokio::net::TcpListener;

    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let stop_server = CancellationToken::new();
    let server = tokio::spawn({
        let stop_server = stop_server.clone();
        async move {
            let mut handlers = Vec::new();
            loop {
                let accepted = tokio::select! {
                    biased;
                    _ = stop_server.cancelled() => break,
                    res = listener.accept() => res,
                };
                let Ok((mut stream, _)) = accepted else {
                    break;
                };
                handlers.push(tokio::spawn(async move {
                    let body = read_http_request_body(&mut stream).await;
                    let reply = if body.contains("User input during model prep") {
                        "Answered after model-prep early exit."
                    } else if body.contains("User input waiting for unwind") {
                        "Answered immediately after guard drop."
                    } else {
                        "Candidate review settled."
                    };
                    write_sse_reply(&mut stream, reply).await;
                }));
            }
            for task in handlers {
                let _ = task.await;
            }
        }
    });

    // Sub-scenario A: First model-prep call (for M1 candidate review) stalls indefinitely so
    // preemption forces `run_candidate_review_task` down its `_ = review_cancel.cancelled()`
    // early-return path; subsequent model loads return the live loopback model immediately.
    let prep_calls = Arc::new(AtomicUsize::new(0));
    let prep_entered = Arc::new(Notify::new());
    let loader: ModelLoader = {
        let prep_calls = Arc::clone(&prep_calls);
        let prep_entered = Arc::clone(&prep_entered);
        let endpoint = endpoint.clone();
        Arc::new(move |_, _, _, _, _| {
            let first = prep_calls.fetch_add(1, Ordering::SeqCst) == 0;
            let prep_entered = Arc::clone(&prep_entered);
            let endpoint = endpoint.clone();
            Box::pin(async move {
                if first {
                    prep_entered.notify_waiters();
                    std::future::pending::<()>().await;
                }
                Ok(ResolvedTurnModel {
                    model: NativeModel::new(
                        ModelConfig {
                            endpoint,
                            model: "mock-preempt".into(),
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
    };

    let engine = start_engine(home.path(), Some(loader));
    let runtime = &engine.project_host;
    let (entry, _) = runtime
        .host
        .bind_workspace(project.path(), Some("Preempt Wake Bot"))
        .unwrap();
    let workspace = entry.workspace_id;

    let m1 = seed_awaiting_review_matter(
        home.path(),
        &workspace,
        "create-preempt-m1",
        "Model-Prep Preempt Matter",
        "preempt-prep-sess-1",
        "preempt-prep-act-1",
    );

    let entered = prep_entered.notified();
    tokio::pin!(entered);
    entered.as_mut().enable();

    runtime.wake_workspace(&workspace);
    timeout(DEADLINE, &mut entered)
        .await
        .expect("M1 candidate review should enter model-prep");
    wait_for_pump_exit(runtime, &workspace).await;
    assert!(runtime.host.is_candidate_review_active(&workspace, &m1));

    // Deliver user input for M1 while pump is completely idle, then preempt M1 directly
    // WITHOUT calling `wake_workspace` manually: only the model-prep early-return cleanup
    // can wake the workspace so M1's user input runs!
    submit_matter_user_input(
        runtime,
        &workspace,
        &m1,
        "preempt-prep-u1",
        "User input during model prep",
    );
    runtime.host.prepare_input_delivery(&workspace).unwrap();
    assert!(
        runtime.host.preempt_candidate_review(&workspace, &m1),
        "first preemption during model-prep should succeed"
    );

    let reply_a = wait_for_matter_reply(runtime, &m1, "preempt-prep-u1").await;
    assert_eq!(reply_a["content"], "Answered after model-prep early exit.");
    // Wait for any deferred candidate review to settle before starting sub-scenario B.
    timeout(DEADLINE, async {
        while runtime.host.active_candidate_review_count(&workspace) > 0 {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("deferred M1 candidate review should settle");
    assert!(!runtime.host.is_candidate_review_active(&workspace, &m1));

    // Sub-scenario B: Slow-unwinding candidate review guard for M2. Verify same-matter user
    // input triggers preemption ONCE without hot-spinning `run_single_tick`, and dropping the
    // guard immediately wakes the workspace to complete the blocked user input.
    let m2 = seed_awaiting_review_matter(
        home.path(),
        &workspace,
        "create-preempt-m2",
        "Guard Drop Preempt Matter",
        "preempt-guard-sess-2",
        "preempt-guard-act-2",
    );
    let parent_cancel = runtime
        .loop_cancel
        .lock()
        .unwrap()
        .clone()
        .unwrap_or_else(|| engine.shutdown.child_token());
    let permit = runtime
        .host
        .try_claim_candidate_review(&workspace, &m2, &parent_cancel)
        .expect("should claim M2 candidate review permit");
    let guard_cancel = permit.cancel_token().clone();
    let review_guard = CandidateReviewGuard::new(
        Arc::clone(runtime),
        workspace.clone(),
        permit,
        Arc::clone(&runtime.candidate_reviews_changed),
    );
    let preempt_observed = Arc::new(Notify::new());
    let release_unwind = Arc::new(Notify::new());
    let preempt_observed_task = Arc::clone(&preempt_observed);
    let release_unwind_task = Arc::clone(&release_unwind);
    runtime
        .spawner
        .spawn(move |bg| {
            tokio::task::spawn_local(async move {
                let _bg = bg;
                let guard = review_guard;
                guard_cancel.cancelled().await;
                preempt_observed_task.notify_waiters();
                release_unwind_task.notified().await;
                drop(guard);
            });
        })
        .unwrap();

    let observed = preempt_observed.notified();
    tokio::pin!(observed);
    observed.as_mut().enable();

    wait_for_pump_exit(runtime, &workspace).await;
    let ticks_before = runtime.single_tick_count.load(Ordering::SeqCst);
    submit_matter_user_input(
        runtime,
        &workspace,
        &m2,
        "preempt-guard-u2",
        "User input waiting for unwind",
    );
    runtime.wake_workspace_for_user_input(&workspace);

    timeout(DEADLINE, &mut observed)
        .await
        .expect("M2 candidate review should be preempted by same-matter user input");
    wait_for_pump_exit(runtime, &workspace).await;

    // Hold the unwinding guard for 120ms and verify zero hot-spin in `run_single_tick`.
    let ticks_after_first = runtime.single_tick_count.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(120)).await;
    let ticks_after_wait = runtime.single_tick_count.load(Ordering::SeqCst);
    assert_eq!(
        ticks_after_wait, ticks_after_first,
        "run_single_tick must not hot-spin while active candidate review is unwinding"
    );
    assert!(
        ticks_after_first - ticks_before <= 2,
        "expected at most 2 bounded ticks before unwind settles, got {}",
        ticks_after_first - ticks_before
    );

    // Also verify an external wake during unwind does not start a spin loop.
    runtime.wake_workspace(&workspace);
    wait_for_pump_exit(runtime, &workspace).await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    let ticks_after_extra_wake = runtime.single_tick_count.load(Ordering::SeqCst);
    assert_eq!(
        ticks_after_extra_wake,
        ticks_after_first + 1,
        "external wake during unwind must run at most one bounded tick without spinning"
    );
    assert!(runtime.host.has_pending_input_for_matter(&workspace, &m2));

    // Release unwind so `CandidateReviewGuard::drop` runs -> workspace wakes automatically
    // and completes M2's blocked user input with no manual wake.
    release_unwind.notify_waiters();
    let reply_b = wait_for_matter_reply(runtime, &m2, "preempt-guard-u2").await;
    assert_eq!(reply_b["content"], "Answered immediately after guard drop.");

    engine.shutdown_and_drain().await;
    stop_server.cancel();
    server.await.unwrap();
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

#[tokio::test]
async fn outbox_failure_after_terminal_turn_publishes_without_activity() {
    use peer_project_agent::matter::MatterService;
    use peer_store::matter::MatterStore;
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let engine = start_engine(home.path(), None);
    let rt = &engine.project_host;
    let (entry, profile) = rt
        .host
        .bind_workspace(project.path(), Some("Review Bot"))
        .unwrap();
    let ws = &entry.workspace_id;
    rt.host.ensure_lease(ws).unwrap();
    let id = seed_awaiting_review_matter(home.path(), ws, "op", "Review", "session", "activity");
    let store = MatterStore::new(home.path());
    let service = MatterService::new(home.path());
    let outbox = store
        .read(ws, |read| read.unwrap().terminal_wake_id(&id, "activity"))
        .unwrap();
    for ms in [0, 15000] {
        store
            .record_wake_outbox_failure(ws, &[outbox], ms, "model_transport_failed", None)
            .unwrap();
    }
    let at = "2026-12-13T11:00:00.000Z";
    rt.host
        .conversations()
        .create_project_conversation(
            &peer_store::NewProjectConversation {
                id: Some(&id),
                title: "Matter thread",
                workspace_id: ws,
                workspace_path: None,
                role: "matter_thread",
                parent_conversation_id: profile.agent_conversation_id.as_deref(),
                mode: "project_agent",
                created_at: at,
            },
            None,
            None,
        )
        .unwrap();

    rt.host.conversations().append_message_idempotent(&id,&json!({
        "id":"terminal","kind":"agent_turn","role":"assistant","turnId":"turn","createdAt":at,
        "meta":{"matterWakeEventIds":["matter-wake-activity"]}
    }),at,None).unwrap();
    let before = service.get(ws, &id, &Default::default()).unwrap();
    let queued = &before["runs"][0]["finalizationState"];
    assert_eq!(queued["kind"], "queued");
    assert_eq!(queued["lastErrorCode"], "model_transport_failed");
    // Install just the production listener. No heartbeat or background dispatch.
    rt.install_matter_listener();
    let (client, server) = tokio::io::duplex(16384);
    let (read, write) = tokio::io::split(server);
    let connection = tokio::spawn(serve_connection(engine.clone(), read, write));
    let mut client = BufReader::new(client);
    let init = json!({"jsonrpc":"2.0","id":1,"method":"core.initialize",
            "params":{"protocolVersion":PROTOCOL_VERSION,"client":{"name":"test","version":"1.0.0"}}});
    client
        .write_all(format!("{init}\n").as_bytes())
        .await
        .unwrap();
    let mut line = String::new();
    timeout(DEADLINE, client.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&line).unwrap()["result"]["protocolVersion"],
        PROTOCOL_VERSION
    );

    assert_eq!(
        rt.host
            .record_candidate_review_failure(
                ws,
                &id,
                "model_transport_failed",
                &super::CancellationToken::new()
            )
            .await
            .unwrap(),
        1
    );
    let mut lines = client.lines();
    timeout(Duration::from_secs(5), async {
        let (mut bot, mut matter) = (false, false);
        while !(bot && matter) {
            let msg: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            bot |= msg["method"] == "project.bot.changed"
                && msg["params"]["workspaceIds"] == json!([ws]);
            if msg["method"] == "project.matter.changed" && msg["params"]["matterId"] == id {
                matter = true;
                let after = service.get(ws, &id, &Default::default()).unwrap();
                assert_eq!(after["activities"], before["activities"]);
                assert_eq!(after["runs"][0]["finalizationState"]["kind"], "exhausted");
            }
        }
    })
    .await
    .unwrap();
    connection.abort();
}

#[tokio::test]
async fn exhausted_finalization_reuses_original_result_and_delivers_once() {
    use peer_project_agent::matter::MatterService;
    use peer_store::matter::{MatterArtifactRecord, MatterStore, MatterStoreResult};
    use sha2::{Digest, Sha256};
    for (status, reason, scenario) in [
        ("verification_failed", "model_timeout", "verification"),
        ("result_ready", "model_transport_failed", "card"),
        ("result_ready", "model_transport_failed", "failed"),
        ("result_ready", "model_transport_failed", "swallowed"),
        ("result_ready", "model_transport_failed", "queued"),
    ] {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!(
            "http://{}/v1/chat/completions",
            listener.local_addr().unwrap()
        );
        let engine = start_engine(home.path(), Some(mock_loopback_loader(endpoint)));
        let rt = &engine.project_host;
        let (entry, profile) = rt
            .host
            .bind_workspace(project.path(), Some("Review Bot"))
            .unwrap();
        let ws = &entry.workspace_id;
        rt.host.ensure_lease(ws).unwrap();
        rt.set_recovery_ready(ws);
        let id = seed_awaiting_review_matter(
            home.path(),
            ws,
            "create-retry",
            "Review",
            "sess-retry",
            "act-retry",
        );
        let service = MatterService::new(home.path());
        let store = MatterStore::new(home.path());
        let files = peer_store::MatterFiles::new(home.path());
        let saved = files
            .write_run_report(&id, "sess-retry", 1, "# Investigation\nReport")
            .unwrap();
        let checkout = project.path().join("checkout");
        std::fs::create_dir(&checkout).unwrap();
        let sentinel = checkout.join("baseline");
        std::fs::write(&sentinel, b"unchanged").unwrap();
        let outbox = store
            .write(ws, |tx| -> MatterStoreResult<i64> {
                let mut run = tx.run(&id, "sess-retry", 0)?;
                run["hostStatus"] = json!(status);
                run["deliveryBinding"] = json!({"worktreePath":checkout});
                if status == "verification_failed" {
                    run["verificationV2"] = json!({
                        "delivery_validity":"valid",
                        "deterministic_gate":{"state":"blocked","codes":["no_code_changes"]}
                    });
                }
                tx.link_run(&id, "sess-retry", 0, &run)?;
                tx.register_matter_artifact(MatterArtifactRecord {
                    matter_id: id.clone(),
                    run_id: "sess-retry".into(),
                    kind: "report".into(),
                    version: 1,
                    relative_path: saved.relative_path.clone(),
                    sha256: saved.sha256.clone(),
                    bytes: saved.bytes as i64,
                    created_at: "2026-12-13T11:00:00.000Z".into(),
                })?;
                tx.terminal_wake_id(&id, "act-retry")
            })
            .unwrap();
        for ms in [0, 15000, 75000] {
            store
                .record_wake_outbox_failure(ws, &[outbox], ms, reason, Some("turn-retry"))
                .unwrap();
        }
        store.write(ws,|tx|->MatterStoreResult<()>{
            if scenario=="swallowed"{
                assert!(tx.retry_terminal_wake(&id,outbox,0,80000)?);
                assert!(tx.set_intent_state(outbox,"pending","settled")?);
            }
            if status=="result_ready"{
                let mut doc=tx.get(&id)?;
                let versions=peer_store::matter::MatterVersions{revision:doc["revision"].as_u64().unwrap(),brief_revision:Some(1)};
                doc["candidateReview"]=json!({"phase":"review_failed","candidate":{"matterId":id,"runId":"sess-retry","followUpEpoch":0,"resultRevision":"2026-12-13T11:00:00.000Z","briefRevision":1}});
                tx.replace(&id,versions,&doc)?;
            }
            Ok(())
        }).unwrap();
        let detail = service.get(ws, &id, &Default::default()).unwrap();
        let run = &detail["runs"][0];
        assert_eq!(run["finalizationState"]["kind"], "exhausted");
        assert_eq!(run["reportPath"], saved.relative_path);
        let wake = &run["exhaustedWake"];
        assert_eq!(wake["lastErrorCode"], reason, "{detail}");
        let mut request = wake.clone();
        request["workspaceId"] = json!(ws);
        request["matterId"] = json!(id);
        request["operationId"] = json!("manual-retry");
        if scenario == "queued" {
            submit_matter_user_input(rt, ws, &id, "pending-rerun", "Another input");
            let conflict = rt.host.retry_finalization(ws, &id, wake).unwrap();
            assert_eq!(conflict.receipt["claimed"], false);
            assert_eq!(conflict.receipt["conflict"], "pending_thread_input");
            assert_eq!(
                service.get(ws, &id, &Default::default()).unwrap()["runs"][0]["exhaustedWake"],
                *wake
            );
            continue;
        }
        let (method, params) = if scenario != "card" {
            ("project.matter.retry_finalization", request)
        } else {
            let at = "2026-12-13T11:00:00.000Z";
            rt.host
                .conversations()
                .create_project_conversation(
                    &peer_store::NewProjectConversation {
                        id: Some(&id),
                        title: "Matter thread",
                        workspace_id: ws,
                        workspace_path: None,
                        role: "matter_thread",
                        parent_conversation_id: profile.agent_conversation_id.as_deref(),
                        mode: "project_agent",
                        created_at: at,
                    },
                    None,
                    None,
                )
                .unwrap();
            rt.host.conversations().append_message_idempotent(&id,&json!({
                "id":"turn-card","role":"assistant","kind":"system_card","turnId":"turn-retry",
                "turnKind":"wake","card":"agent_unavailable","actions":["retry"],
                "content":reason,"createdAt":at
            }),at,None).unwrap();
            (
                "project.bot.retry",
                json!({"workspaceId":ws,"turnId":"turn-retry"}),
            )
        };
        // No heartbeat or manual dispatch. Both wire routes must notify and pump.
        let (client, server) = tokio::io::duplex(16384);
        let (read, write) = tokio::io::split(server);
        let connection = tokio::spawn(serve_connection(engine.clone(), read, write));
        let mut client = BufReader::new(client);
        let init = json!({"jsonrpc":"2.0","id":1,"method":"core.initialize",
            "params":{"protocolVersion":PROTOCOL_VERSION,"client":{"name":"test","version":"1.0.0"}}});
        client
            .write_all(format!("{init}\n").as_bytes())
            .await
            .unwrap();
        let mut line = String::new();
        timeout(DEADLINE, client.read_line(&mut line))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap()["result"]["protocolVersion"],
            PROTOCOL_VERSION
        );
        let rpc = json!({"jsonrpc":"2.0","id":2,"method":method,"params":params});
        client
            .write_all(format!("{rpc}\n").as_bytes())
            .await
            .unwrap();
        let mut lines = client.lines();
        timeout(Duration::from_secs(8), async {
            let (mut claimed, mut bot, mut matter) = (false, false, false);
            while !(claimed && bot && matter) {
                let msg: Value =
                    serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
                if msg["id"] == 2 {
                    assert_eq!(msg["result"]["claimed"], true, "{msg}");
                    claimed = true;
                }
                bot |= msg["method"] == "project.bot.changed"
                    && msg["params"]["workspaceIds"] == json!([ws]);
                matter |=
                    msg["method"] == "project.matter.changed" && msg["params"]["matterId"] == id;
            }
        })
        .await
        .expect("claim must publish workspace and matter changes immediately");
        let updated = service.get(ws, &id, &Default::default()).unwrap();
        assert_ne!(
            updated["matter"]["candidateReview"]["phase"],
            "review_failed"
        );
        assert!(matches!(
            updated["runs"][0]["finalizationState"]["kind"].as_str(),
            Some("queued" | "running")
        ));
        assert!(rt.host.retry_finalization(ws, &id, wake).unwrap().replay);
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _body = read_http_request_body(&mut stream).await;
            write_sse_reply(&mut stream, "Final review complete.").await;
        });

        timeout(Duration::from_secs(12), server)
            .await
            .unwrap()
            .unwrap();
        timeout(Duration::from_secs(12), async {
            while rt.host.is_candidate_review_active(ws, &id) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        connection.abort();
        let rows = rt
            .host
            .conversations()
            .read_committed(&id, None, 1024 * 1024)
            .unwrap()
            .history
            .messages;
        assert_eq!(
            rows.iter()
                .filter(|row| row["kind"] == "agent_reply")
                .count(),
            1,
            "{rows:?}"
        );
        assert_eq!(rt.dispatch_candidate_reviews(ws), 0);
        assert!(rt.host.retry_finalization(ws, &id, wake).unwrap().replay);
        let final_detail = service.get(ws, &id, &Default::default()).unwrap();
        let done = &final_detail["runs"][0]["finalizationState"];
        assert_eq!(done["kind"], "completed", "{final_detail}");
        assert_eq!(
            done["manualRetries"],
            if scenario == "swallowed" { 2 } else { 1 }
        );
        assert_eq!(
            done["replyMessageId"],
            rows.iter()
                .find(|row| row["kind"] == "agent_reply")
                .unwrap()["id"]
        );
        let report = files
            .read_artifact_slice(&id, &saved.relative_path, 0, saved.bytes)
            .unwrap();
        assert_eq!(format!("{:x}", Sha256::digest(report.bytes)), saved.sha256);
        assert_eq!(std::fs::read_dir(checkout).unwrap().count(), 1);
        assert_eq!(std::fs::read(sentinel).unwrap(), b"unchanged");
        assert_eq!(
            service.get(ws, &id, &Default::default()).unwrap()["runs"][0]["hostStatus"],
            status
        );
    }
}
