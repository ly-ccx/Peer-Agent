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
    super::handoff_recovery_tests::legacy_run::seed_active_run(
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
    elif method == "session/load":
        sys.exit(64)
    elif method == "session/new":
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
        reply(id_, protocolVersion=1, agentCapabilities={{"loadSession": True}},
              agentInfo={{"name": "fixture", "version": "2.4.5"}})
    elif method == "session/load":
        sys.exit(64)
    elif method == "session/new":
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

fn register_scoped(rt: &ProjectHostRuntime, ws: &str) -> String {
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

fn scoped_settlement(rt: &ProjectHostRuntime, ws: &str, bot: &str, subject: &str) -> String {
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
    for revoke in [false, true] {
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
        if revoke {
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
