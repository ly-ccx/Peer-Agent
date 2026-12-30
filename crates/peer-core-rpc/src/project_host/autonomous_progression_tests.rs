use super::*;
#[cfg(unix)]
use crate::RpcError;
use crate::{CoreEngine, CoreServerConfig};
use peer_protocol::LocalAccessLevel;
#[cfg(unix)]
use peer_protocol::runtime_harness::{RuntimeBinding, RuntimeKind};
use peer_store::matter::v10::{self as db, MatterKernelV10};
use std::{
    fs,
    path::Path,
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    time::timeout,
};

use super::handoff_recovery_tests::fixture::{
    mock_model, seed_injected_model, sse_text, sse_tool_call,
};

fn tool_names_from_request(req: &Value) -> Vec<String> {
    req["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| {
            t["function"]["name"]
                .as_str()
                .or_else(|| t["name"].as_str())
        })
        .map(str::to_owned)
        .collect()
}

const E2E_DEADLINE: Duration = Duration::from_secs(60);

struct DynamicMockServer {
    endpoint: String,
    _task: tokio::task::JoinHandle<()>,
}

async fn start_dynamic_mock_server<F>(handler: F) -> DynamicMockServer
where
    F: Fn(&Value) -> String + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/chat/completions", listener.local_addr().unwrap());
    let handler = Arc::new(handler);
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let handler = Arc::clone(&handler);
            tokio::spawn(async move {
                let mut header = Vec::new();
                let mut byte = [0u8; 1];
                while !header.ends_with(b"\r\n\r\n") {
                    if socket.read_exact(&mut byte).await.is_err() {
                        return;
                    }
                    header.push(byte[0]);
                    if header.len() > 65_536 {
                        return;
                    }
                }
                let header_str = String::from_utf8_lossy(&header);
                let len = header_str
                    .lines()
                    .find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                let mut body = vec![0u8; len];
                if len > 0 && socket.read_exact(&mut body).await.is_err() {
                    return;
                }
                let req_json: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
                let sse = handler(&req_json);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    DynamicMockServer {
        endpoint,
        _task: task,
    }
}

fn route_loader(endpoint: String) -> ModelLoader {
    Arc::new(move |_, id, _, _, _| {
        let model = mock_model(&endpoint);
        Box::pin(async move {
            Ok(crate::ResolvedTurnModel {
                model,
                provider_id: id.unwrap_or_else(|| "openai".to_owned()),
                effort: "off".into(),
            })
        })
    })
}

fn start_engine_for_e2e(home: &Path, model_loader: Option<ModelLoader>) -> Arc<CoreEngine> {
    let mut config = CoreServerConfig::new("0.1.0-test", home.to_owned());
    config.model_loader = model_loader;
    let engine = CoreEngine::new(
        config,
        CancellationToken::new(),
        Some(crate::DaemonRuntimeMeta {
            transport: "unix".into(),
            endpoint: "test".into(),
            auth_token: "test-token".into(),
        }),
    )
    .unwrap();
    *engine.project_host.loop_cancel.lock().unwrap() = Some(engine.shutdown.child_token());
    engine.project_host.enabled.store(true, Ordering::SeqCst);
    engine
}

fn start_due_work_with_lease(engine: &Arc<CoreEngine>, workspace: &str) {
    let rt = &engine.project_host;
    rt.host.ensure_lease(workspace).unwrap();
    rt.set_recovery_ready(workspace);
    let cancel = engine.shutdown.child_token();
    rt.start_due_work(cancel.clone());
    // Mirror the production heartbeat loop so the 15s workspace writer lease
    // never expires mid-chain under heavy parallel CI test load.
    let rt_bg = Arc::clone(&engine.project_host);
    let ws = workspace.to_owned();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = tokio::time::sleep(Duration::from_secs(3)) => {
                    let _ = rt_bg.host.ensure_lease(&ws);
                }
            }
        }
    });
}

fn set_access_level(home: &Path, workspace: &str, level: LocalAccessLevel) {
    let policies = PolicyStore::new(home);
    if !home.join("project-runtime/bot-access.sqlite").exists() {
        policies.initialize(level, &now_iso(), None).unwrap();
    }
    let policy = policies.read_or_register(workspace, &now_iso()).unwrap();
    policies
        .update_existing(workspace, policy.revision, level, &now_iso())
        .unwrap();
}

async fn rpc_call(engine: &Arc<CoreEngine>, method: &str, params: Value) -> Value {
    let (client, server) = tokio::io::duplex(65_536);
    let (r, w) = tokio::io::split(server);
    let conn = tokio::spawn(crate::serve_connection(engine.clone(), r, w));
    let mut client = BufReader::new(client);

    let send = |id: u64, method: &str, params: Value| {
        format!(
            "{}\n",
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
        )
    };
    let read_reply = async |reader: &mut BufReader<tokio::io::DuplexStream>, expected_id: u64| {
        loop {
            let mut line = String::new();
            let n = timeout(Duration::from_secs(10), reader.read_line(&mut line))
                .await
                .expect("rpc reply timeout")
                .unwrap();
            assert!(n > 0, "unexpected EOF waiting for rpc reply {expected_id}");
            let msg: Value = serde_json::from_str(&line).unwrap();
            if msg.get("id").and_then(Value::as_u64) == Some(expected_id) {
                return msg;
            }
        }
    };

    client
        .get_mut()
        .write_all(
            send(
                1,
                "core.initialize",
                json!({
                    "protocolVersion": crate::PROTOCOL_VERSION,
                    "authToken": "test-token",
                    "client": {"name": "test", "version": "1.0.0"}
                }),
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let _ = read_reply(&mut client, 1).await;

    client
        .get_mut()
        .write_all(send(2, method, params).as_bytes())
        .await
        .unwrap();
    let reply = read_reply(&mut client, 2).await;

    let _ = client.get_mut().shutdown().await;
    let _ = conn.await;
    reply
}

fn is_main_bot_request(req: &Value) -> bool {
    tool_names_from_request(req)
        .iter()
        .any(|t| t == "matter_dispatch")
}

// Dispatch the scripted model on the last actual input or result. Chat
// carries the host delta in its own user message after a complete tool batch.
fn last_payload(req: &Value) -> &Value {
    let messages = req["messages"].as_array().unwrap();
    let last = messages.last().unwrap();
    if last["role"] == "user"
        && last["content"]
            .as_str()
            .is_some_and(|s| s.starts_with("<state-delta>"))
    {
        assert!(
            last["content"]
                .as_str()
                .unwrap()
                .ends_with("</state-delta>")
        );
        let result = &messages[messages.len() - 2];
        assert_eq!(result["role"], "tool");
        return result;
    }
    last
}

fn last_message_text(req: &Value) -> String {
    last_payload(req)["content"]
        .as_str()
        .unwrap_or_default()
        .split("\n\n<state-delta>")
        .next()
        .unwrap()
        .to_owned()
}

fn last_message_role(req: &Value) -> String {
    last_payload(req)["role"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

fn messages_blob(req: &Value) -> String {
    req["messages"].to_string()
}

fn extract_wake_matter_id(text: &str) -> Option<String> {
    text.lines()
        .find_map(|line| line.strip_prefix("matterId: "))
        .and_then(|rest| rest.split_whitespace().next())
        .map(str::to_owned)
}

fn read_chat_window(home: &Path, ws: &str, bot: &str, logical: &str) -> Value {
    let k = MatterKernelV10::open_live(home).unwrap();
    peer_project_agent::vnext::conversation::window(
        &k,
        peer_project_agent::vnext::projection::Main {
            workspace: ws,
            bot,
            logical,
        },
        &peer_project_agent::ReadConversationOptions::default(),
        &mut peer_store::QuietWindow::default(),
    )
}

fn init_git_repo(dir: &Path) {
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run(&["init"]);
    run(&["config", "user.email", "test@peer.local"]);
    run(&["config", "user.name", "Peer Test"]);
    fs::write(dir.join("app.txt"), "before\n").unwrap();
    run(&["add", "app.txt"]);
    run(&["commit", "-m", "initial commit"]);
}

/// E2E-1: Multi-step autonomous progression (`#1 -> #2 -> single final report`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_1_autonomous_multi_step_progression_dispatches_step2_quietly_and_reports_once() {
    let home = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    fs::write(ws.path().join("baseline.txt"), "RC55_BASELINE_SHA=01ec18c").unwrap();
    fs::write(ws.path().join("fix.txt"), "FIX_VERIFIED_OK").unwrap();
    seed_injected_model(home.path());

    let seen_wake_history = Arc::new(Mutex::new(Vec::<(String, Vec<String>)>::new()));
    let wake_capture = Arc::clone(&seen_wake_history);

    let mock = start_dynamic_mock_server(move |req| {
        let blob = messages_blob(req);
        let role = last_message_role(req);
        let last = last_message_text(req);

        if is_main_bot_request(req) {
            if last.contains("[Autonomous Progression Wake]") {
                let tools = tool_names_from_request(req);
                wake_capture
                    .lock()
                    .unwrap()
                    .push((blob.clone(), tools.clone()));
                assert!(
                    blob.contains("我全权授权给你"),
                    "autonomous wake must carry main conversation history: {blob}"
                );
                for required in [
                    "matter_dispatch",
                    "matter_handoff_run",
                    "matter_read",
                    "matter_resolve",
                    "matter_post",
                    "matter_ask",
                    "worker_list",
                ] {
                    assert!(
                        tools.iter().any(|t| t == required),
                        "autonomous wake must expose {required}: {tools:?}"
                    );
                }
                if last.contains("Step 1 Baseline") {
                    return sse_tool_call(
                        "call-dispatch-step2",
                        "matter_dispatch",
                        &json!({
                            "operationId": "op-dispatch-step2",
                            "title": "Step 2 Verify Fix",
                            "goal": "Read fix.txt and confirm the fix",
                            "doneMeans": "Read fix.txt and report result",
                            "specBody": "STEP2_VERIFY_SPEC: read fix.txt",
                            "taskKind": "research",
                            "accessMode": "read_only",
                            "workspaceBinding": "in_place",
                            "deliveryContract": "research_report"
                        }),
                    );
                }
                if last.contains("Step 2 Verify Fix") {
                    assert!(
                        last.contains("autonomousHop: 2/6"),
                        "second autonomous hop must show 2/6: {last}"
                    );
                    return sse_text("全部已完成并核实：基线已查明，修复已验证通过。");
                }
                panic!("unexpected autonomous wake prompt: {last}");
            }
            if role == "tool" {
                if blob.contains("Step 2 Verify Fix") {
                    return sse_text("NO_REPLY");
                }
                return sse_text("收到，交给我全权处理，处理完并验证后再向你汇报。");
            }
            if last.contains("我全权授权给你") {
                return sse_tool_call(
                    "call-dispatch-step1",
                    "matter_dispatch",
                    &json!({
                        "operationId": "op-dispatch-step1",
                        "title": "Step 1 Baseline",
                        "goal": "Read baseline.txt to recover baseline SHA",
                        "doneMeans": "Baseline SHA verified",
                        "specBody": "STEP1_BASELINE_SPEC: read baseline.txt",
                        "taskKind": "research",
                        "accessMode": "read_only",
                        "workspaceBinding": "in_place",
                        "deliveryContract": "research_report"
                    }),
                );
            }
            panic!("unexpected main bot request: role={role} last={last}");
        }

        // Worker turns
        if blob.contains("Step 1 Baseline") {
            if role == "tool" {
                return sse_text("Baseline verified: RC55_BASELINE_SHA=01ec18c.");
            }
            return sse_tool_call("w1-read", "read_file", &json!({"path": "baseline.txt"}));
        }
        if blob.contains("Step 2 Verify Fix") {
            if role == "tool" {
                return sse_text("Fix verified: FIX_VERIFIED_OK.");
            }
            return sse_tool_call("w2-read", "read_file", &json!({"path": "fix.txt"}));
        }
        panic!("unexpected worker request: {blob}");
    })
    .await;

    let engine = start_engine_for_e2e(home.path(), Some(route_loader(mock.endpoint.clone())));
    let rt = &engine.project_host;
    let (entry, profile) = rt.host.bind_workspace(ws.path(), Some("大皮")).unwrap();
    let workspace = entry.workspace_id;
    let bot_id = profile.registration_id.clone().unwrap();
    let logical = rt.host.logical_main(&profile).unwrap();
    set_access_level(home.path(), &workspace, LocalAccessLevel::FullLocal);
    start_due_work_with_lease(&engine, &workspace);

    rt.host
        .submit_user_input(
            &workspace,
            "owner-e2e1",
            "我全权授权给你，先查基线再修问题，解决完了之后再告诉我",
            None,
        )
        .unwrap();
    rt.wake_workspace_for_user_input(&workspace);

    // Wait for both matters to settle and the final autonomous wake reply to commit and ack.
    timeout(E2E_DEADLINE, async {
        loop {
            let k = MatterKernelV10::open_live(home.path()).unwrap();
            let snap = k
                .read_bot_projection_snapshot(&workspace, &bot_id, &logical, None, 32)
                .unwrap();
            let completed_final = snap.results.iter().any(|r| {
                r.finalization_status == "completed" && r.timeline_delivery_status == "acked"
            });
            if snap.results.len() == 2 && completed_final {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("two-step autonomous chain should settle and emit one final report");

    let k = MatterKernelV10::open_live(home.path()).unwrap();
    let snap = k
        .read_bot_projection_snapshot(&workspace, &bot_id, &logical, None, 32)
        .unwrap();
    assert_eq!(snap.results.len(), 2, "two settled results expected");
    let mut results: Vec<&db::ResultRecord> = snap.results.iter().collect();
    results.sort_by_key(|r| r.ended_at);
    let res1 = results[0];
    let res2 = results[1];

    // Step 1 settled quietly: no half-way receipt, settled mail acked, auto-wake answered with NULL timeline_message_id.
    assert_eq!(res1.finalization_status, "no_reply");
    assert_eq!(res1.timeline_delivery_status, "none");
    assert!(
        snap.mailbox
            .iter()
            .filter(|m| m.kind == "settled")
            .all(|m| m.state == "acked")
    );
    let wake1_id = peer_project_agent::vnext::input::autonomous_wake_input_id(&res1.result_id);
    let wake1_attempt = snap
        .attempts
        .iter()
        .find(|a| a.input_id == wake1_id)
        .expect("step 1 autonomous_wake attempt");
    assert_eq!(wake1_attempt.state, "answered");
    assert_eq!(wake1_attempt.timeline_message_id, None);

    // Step 2 final reply linked back cleanly and acked.
    assert_eq!(res2.finalization_status, "completed");
    assert_eq!(res2.timeline_delivery_status, "acked");
    let linked_msg_id = res2
        .finalization_reply_message_id
        .as_deref()
        .expect("finalization_reply_message_id must point to the final chat bubble");

    // Main chat window & read_interactions: exactly 1 user_input, exactly 2 assistant replies
    // (initial ack + 1 final report), zero fake [Autonomous Progression Wake] bubbles,
    // zero NO_REPLY bubbles, empty pendingInputs, and NO dangling replyTo pointing to the
    // invisible auto-wake input (while preserving SQLite turn_attempts.input_ref audit lineage).
    let wake2_id = peer_project_agent::vnext::input::autonomous_wake_input_id(&res2.result_id);
    let wake2_attempt = snap
        .attempts
        .iter()
        .find(|a| a.input_id == wake2_id)
        .expect("step 2 autonomous_wake attempt");
    assert!(!wake2_attempt.input_ref.is_empty());

    let window = read_chat_window(home.path(), &workspace, &bot_id, &logical);
    let interactions_page = rt
        .host
        .directory()
        .read_interactions(&workspace, 100, None)
        .unwrap();
    let interactions = json!({"messages": interactions_page.messages});
    for (surface_name, page) in [("window", &window), ("interactions", &interactions)] {
        let msgs = page["messages"].as_array().unwrap();
        let user_msgs: Vec<&Value> = msgs.iter().filter(|m| m["kind"] == "user_input").collect();
        let assistant_msgs: Vec<&Value> =
            msgs.iter().filter(|m| m["kind"] == "agent_reply").collect();
        assert_eq!(
            user_msgs.len(),
            1,
            "{surface_name}: no fake user bubbles allowed: {msgs:?}"
        );
        assert!(
            !msgs.iter().any(|m| {
                m["content"].as_str().is_some_and(|c| {
                    c.contains("[Autonomous Progression Wake]") || c.contains("NO_REPLY")
                })
            }),
            "{surface_name}: internal wake text or NO_REPLY leaked into chat: {msgs:?}"
        );
        assert_eq!(
            assistant_msgs.len(),
            2,
            "{surface_name}: expected only initial ack + single final report: {assistant_msgs:?}"
        );
        assert_eq!(assistant_msgs[1]["id"].as_str(), Some(linked_msg_id));
        assert!(
            assistant_msgs[1]["content"]
                .as_str()
                .unwrap()
                .contains("全部已完成并核实")
        );
        assert!(
            assistant_msgs[1].get("replyTo").is_none(),
            "{surface_name}: autonomous_wake final agent_reply must not carry dangling replyTo to invisible auto-wake input: {}",
            assistant_msgs[1]
        );
        assert!(
            assistant_msgs[1]
                .get("meta")
                .and_then(|meta| meta.get("replyTo"))
                .is_none(),
            "{surface_name}: autonomous_wake final agent_reply must not carry dangling meta.replyTo to invisible auto-wake input: {}",
            assistant_msgs[1]
        );
        // Real user turn reply keeps its valid replyTo pointing to the visible user message.
        assert_eq!(
            assistant_msgs[0]["replyTo"],
            json!([user_msgs[0]["id"]]),
            "{surface_name}: real user turn reply must preserve replyTo: {}",
            assistant_msgs[0]
        );
    }
    assert!(
        k.interaction_snapshot(&workspace, &bot_id, &logical, None)
            .unwrap()
            .pending_inputs()
            .unwrap()
            .0
            .is_empty()
    );
    assert_eq!(seen_wake_history.lock().unwrap().len(), 2);

    engine.shutdown_and_drain().await;
}

/// E2E-2: Same-Matter read-only research automatically upgrades via
/// `matter_handoff_run(upgradeToWrite: { workspaceBinding: "git_worktree" })` under `FullLocal`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_2_same_matter_research_auto_upgrades_to_isolated_git_worktree_write_and_reports_once()
{
    let home = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    init_git_repo(ws.path());
    seed_injected_model(home.path());

    let write_step = Arc::new(AtomicUsize::new(0));
    let write_step_ref = Arc::clone(&write_step);

    let mock = start_dynamic_mock_server(move |req| {
        let blob = messages_blob(req);
        let role = last_message_role(req);
        let last = last_message_text(req);

        if is_main_bot_request(req) {
            if last.contains("[Autonomous Progression Wake]") {
                let matter_id =
                    extract_wake_matter_id(&last).expect("matterId in autonomous wake prompt");
                if last.contains("autonomousHop: 1/6") {
                    return sse_tool_call(
                        "call-upgrade-write",
                        "matter_handoff_run",
                        &json!({
                            "matterId": matter_id,
                            "operationId": "op-e2e2-upgrade-write",
                            "brief": "E2E2_WRITE_RUN: update app.txt to after and commit in git_worktree",
                            "deliveryContract": "code_patch",
                            "upgradeToWrite": {
                                "workspaceBinding": "git_worktree"
                            }
                        }),
                    );
                }
                if last.contains("autonomousHop: 2/6") {
                    return sse_text("调研与隔离分支修复已全部完成并核实。");
                }
                panic!("unexpected autonomous wake in E2E-2: {last}");
            }
            if role == "tool" {
                if blob.contains("op-e2e2-upgrade-write") {
                    return sse_text("NO_REPLY");
                }
                return sse_text("收到，先只读调研再自动升级隔离修复。");
            }
            return sse_tool_call(
                "call-dispatch-research",
                "matter_dispatch",
                &json!({
                    "operationId": "op-e2e2-research",
                    "title": "Research and Fix app.txt",
                    "goal": "Inspect app.txt then fix it",
                    "doneMeans": "app.txt updated in isolated git_worktree",
                    "specBody": "E2E2_RESEARCH_SPEC: read app.txt",
                    "taskKind": "research",
                    "accessMode": "read_only",
                    "workspaceBinding": "in_place",
                    "deliveryContract": "research_report"
                }),
            );
        }

        // Worker turns: Run 1 (read_only) vs Run 2 (git_worktree write)
        if tool_names_from_request(req)
            .iter()
            .any(|t| t == "write_file")
        {
            match write_step_ref.fetch_add(1, Ordering::SeqCst) {
                0 => sse_tool_call(
                    "w-write-app",
                    "write_file",
                    &json!({"path": "app.txt", "content": "after\n"}),
                ),
                1 => sse_tool_call(
                    "w-git-commit",
                    "bash",
                    &json!({"command": "git add app.txt && git commit -m 'fix app'"}),
                ),
                _ => sse_text("Updated and committed app.txt in isolated git worktree."),
            }
        } else {
            if role == "tool" {
                return sse_text("Research complete: app.txt currently contains 'before'.");
            }
            sse_tool_call("w-read-app", "read_file", &json!({"path": "app.txt"}))
        }
    })
    .await;

    let engine = start_engine_for_e2e(home.path(), Some(route_loader(mock.endpoint.clone())));
    let rt = &engine.project_host;
    let (entry, profile) = rt.host.bind_workspace(ws.path(), Some("大皮")).unwrap();
    let workspace = entry.workspace_id;
    let bot_id = profile.registration_id.clone().unwrap();
    let logical = rt.host.logical_main(&profile).unwrap();
    set_access_level(home.path(), &workspace, LocalAccessLevel::FullLocal);
    start_due_work_with_lease(&engine, &workspace);

    rt.host
        .submit_user_input(
            &workspace,
            "owner-e2e2",
            "请先只读调研 app.txt，确认后直接隔离修复并向我汇报",
            None,
        )
        .unwrap();
    rt.wake_workspace_for_user_input(&workspace);

    timeout(E2E_DEADLINE, async {
        loop {
            let k = MatterKernelV10::open_live(home.path()).unwrap();
            let snap = k
                .read_bot_projection_snapshot(&workspace, &bot_id, &logical, None, 32)
                .unwrap();
            if snap.runs.len() == 2
                && snap.results.len() == 2
                && snap.results.iter().any(|r| {
                    r.finalization_status == "completed" && r.timeline_delivery_status == "acked"
                })
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("read-only research should auto-upgrade to git_worktree write and finish");

    let k = MatterKernelV10::open_live(home.path()).unwrap();
    let snap = k
        .read_bot_projection_snapshot(&workspace, &bot_id, &logical, None, 32)
        .unwrap();
    assert_eq!(
        snap.matters.len(),
        1,
        "both runs must belong to the same Matter"
    );
    let matter_id = &snap.matters[0].matter_id;
    let mut runs: Vec<_> = snap
        .runs
        .iter()
        .filter(|r| r.matter_id == *matter_id)
        .collect();
    runs.sort_by_key(|r| (r.started_at, r.epoch, r.attempt_no));
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].execution_mode, "read_only");
    assert_eq!(runs[0].isolation, "none");
    assert_eq!(runs[0].state, "settled");
    assert_eq!(runs[1].execution_mode, "write");
    assert_eq!(runs[1].isolation, "worktree");
    assert_eq!(runs[1].state, "settled");
    assert!(
        snap.gates.is_empty(),
        "FullLocal upgrade needs no owner gate"
    );

    let window = read_chat_window(home.path(), &workspace, &bot_id, &logical);
    let assistant_msgs: Vec<&Value> = window["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["kind"] == "agent_reply")
        .collect();
    assert_eq!(assistant_msgs.len(), 2);
    assert!(
        assistant_msgs[1]["content"]
            .as_str()
            .unwrap()
            .contains("调研与隔离分支修复已全部完成")
    );

    engine.shutdown_and_drain().await;
}

/// E2E-3a: 3 consecutive no-progress settlements (`zero_tool_execution`) trip the
/// host circuit breaker without invoking a 4th Main Bot turn, open an
/// `autonomous_chain_limit` Decision Gate + honest pause explanation, and
/// answering the gate resets counters and automatically wakes Main Bot to resume.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_3a_consecutive_no_progress_breaker_halts_and_gate_answer_resets_and_resumes() {
    let home = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    fs::write(ws.path().join("proof.txt"), "REAL_PROGRESS_DATA").unwrap();
    seed_injected_model(home.path());

    let main_bot_calls = Arc::new(AtomicUsize::new(0));
    let main_calls_ref = Arc::clone(&main_bot_calls);
    let gate_resumed = Arc::new(AtomicUsize::new(0));
    let gate_resumed_ref = Arc::clone(&gate_resumed);

    let mock = start_dynamic_mock_server(move |req| {
        let blob = messages_blob(req);
        let role = last_message_role(req);
        let last = last_message_text(req);

        if is_main_bot_request(req) {
            main_calls_ref.fetch_add(1, Ordering::SeqCst);
            if last.contains("[Decision Gate Answered]") {
                gate_resumed_ref.fetch_add(1, Ordering::SeqCst);
                return sse_tool_call(
                    "call-dispatch-m4",
                    "matter_dispatch",
                    &json!({
                        "operationId": "op-m4-after-reset",
                        "title": "Step 4 Real Check",
                        "goal": "Read proof.txt with real tool",
                        "doneMeans": "proof.txt verified",
                        "specBody": "M4_REAL_TOOL_SPEC",
                        "taskKind": "research",
                        "accessMode": "read_only",
                        "workspaceBinding": "in_place",
                        "deliveryContract": "research_report"
                    }),
                );
            }
            if last.contains("[Autonomous Progression Wake]") {
                if last.contains("Step 4 Real Check") {
                    assert!(
                        last.contains("autonomousHop: 1/6, consecutiveNoProgress: 0/3"),
                        "after gate answer, hop counters must reset to 1/6 and 0/3: {last}"
                    );
                    return sse_text("拍板清零后第 4 步已用真实工具验证完成。");
                }
                let matter_id =
                    extract_wake_matter_id(&last).expect("matterId in autonomous wake prompt");
                if last.contains("autonomousHop: 1/6") {
                    return sse_tool_call(
                        "call-handoff-m1-r2",
                        "matter_handoff_run",
                        &json!({
                            "matterId": matter_id,
                            "operationId": "op-m1-r2",
                            "brief": "IDLE_WORKER_SPEC_2: retry without tools",
                            "deliveryContract": "conditional_fix"
                        }),
                    );
                }
                if last.contains("autonomousHop: 2/6") {
                    return sse_tool_call(
                        "call-handoff-m1-r3",
                        "matter_handoff_run",
                        &json!({
                            "matterId": matter_id,
                            "operationId": "op-m1-r3",
                            "brief": "IDLE_WORKER_SPEC_3: retry without tools",
                            "deliveryContract": "conditional_fix"
                        }),
                    );
                }
                panic!(
                    "Breaker MUST have halted before waking Main Bot for Idle Step 3! prompt={last}"
                );
            }
            if role == "tool" {
                if blob.contains("op-m4-after-reset") {
                    return sse_text("收到拍板，已清零计数并派发第 4 步核实。");
                }
                if blob.contains("op-m1-r2") || blob.contains("op-m1-r3") {
                    return sse_text("NO_REPLY");
                }
                return sse_text("收到，开始自动推进。");
            }
            return sse_tool_call(
                "call-dispatch-m1",
                "matter_dispatch",
                &json!({
                    "operationId": "op-m1",
                    "title": "Idle Step 1",
                    "goal": "No-progress step 1",
                    "doneMeans": "step 1",
                    "specBody": "IDLE_WORKER_SPEC_1",
                    "taskKind": "code",
                    "accessMode": "workspace_write",
                    "workspaceBinding": "in_place",
                    "deliveryContract": "conditional_fix"
                }),
            );
        }

        // Workers: M1, M2, M3 execute ZERO tools on workspace_write (triggers zero_tool_execution);
        // M4 executes a real read_file tool call.
        if blob.contains("Step 4 Real Check") {
            if role == "tool" {
                return sse_text("Verified proof.txt: REAL_PROGRESS_DATA.");
            }
            return sse_tool_call("w4-read", "read_file", &json!({"path": "proof.txt"}));
        }
        sse_text("Claimed done without calling any tools.")
    })
    .await;

    let engine = start_engine_for_e2e(home.path(), Some(route_loader(mock.endpoint.clone())));
    let rt = &engine.project_host;
    let (entry, profile) = rt.host.bind_workspace(ws.path(), Some("大皮")).unwrap();
    let workspace = entry.workspace_id;
    let bot_id = profile.registration_id.clone().unwrap();
    let logical = rt.host.logical_main(&profile).unwrap();
    set_access_level(home.path(), &workspace, LocalAccessLevel::FullLocal);
    start_due_work_with_lease(&engine, &workspace);

    rt.host
        .submit_user_input(&workspace, "owner-e2e3a", "全权处理三步任务", None)
        .unwrap();
    rt.wake_workspace_for_user_input(&workspace);

    // Wait for the 3rd no-progress settlement to trip the breaker, open the
    // `autonomous_chain_limit` gate, and commit+ack the breaker pause reply on the timeline.
    let gate_action = timeout(E2E_DEADLINE, async {
        loop {
            let view = rpc_call(
                &engine,
                "project.bot.readProjectionV1",
                json!({
                    "workspaceId": workspace,
                    "botId": bot_id,
                    "logicalConversationId": logical,
                    "limit": 32,
                    "locale": "zh"
                }),
            )
            .await;
            if let Some(action) = view["result"]["actions"]
                .as_array()
                .and_then(|arr| arr.iter().find(|a| a["kind"] == "decision_gate"))
            {
                let k = MatterKernelV10::open_live(home.path()).unwrap();
                let snap = k
                    .read_bot_projection_snapshot(&workspace, &bot_id, &logical, None, 32)
                    .unwrap();
                if snap.results.len() == 3
                    && snap.results.iter().any(|r| {
                        r.finalization_status == "completed"
                            && r.timeline_delivery_status == "acked"
                    })
                {
                    break action.clone();
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("3rd consecutive no-progress hop must open autonomous_chain_limit decision gate and ack pause reply");

    let k = MatterKernelV10::open_live(home.path()).unwrap();
    let snap = k
        .read_bot_projection_snapshot(&workspace, &bot_id, &logical, None, 32)
        .unwrap();
    assert_eq!(snap.results.len(), 3);
    let breaker_gate = snap
        .gates
        .iter()
        .find(|g| g.status == "open")
        .expect("open breaker gate");
    assert!(
        breaker_gate
            .context_md
            .contains("连续 3 轮后台任务未取得实质进展"),
        "breaker gate must store clean Chinese context_md: {:?}",
        breaker_gate
    );
    assert_ne!(breaker_gate.context_md, "autonomous_chain_limit");
    assert!(!breaker_gate.context_md.contains("autonomous_chain_limit"));
    assert!(
        k.is_autonomous_chain_limit_gate(&workspace, &breaker_gate.gate_id)
            .unwrap(),
        "structural breaker detection must recognize gate with localized context_md"
    );
    // Settled Matter #3 with open breaker gate must project as NeedsUser (never Done) while retaining zero_tool_execution.
    let halt_proj = rpc_call(
        &engine,
        "project.bot.readProjectionV1",
        json!({
            "workspaceId": workspace,
            "botId": bot_id,
            "logicalConversationId": logical,
            "limit": 32,
            "locale": "zh"
        }),
    )
    .await;
    let m3_proj = halt_proj["result"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["matterId"].as_str() == Some(breaker_gate.matter_id.as_str()))
        .expect("breaker matter #3 in readProjectionV1");
    assert_eq!(m3_proj["presentation"]["phase"], "needs_user", "{m3_proj}");
    assert_eq!(
        m3_proj["presentation"]["badgeLabel"]["zh"], "需要你",
        "{m3_proj}"
    );
    assert!(
        m3_proj["presentation"]["attentionFlags"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "zero_tool_execution"),
        "zero_tool_execution attention flag must remain preserved on breaker Matter: {m3_proj}"
    );
    // Main Bot was called: 2 (initial turn) + 2 (hop 1) + 2 (hop 2) = 6 times, NEVER for hop 3!
    assert_eq!(main_bot_calls.load(Ordering::SeqCst), 6);

    // Main chat must show an honest pause explanation in clean Chinese without raw internal enums.
    let window_at_halt = read_chat_window(home.path(), &workspace, &bot_id, &logical);
    let pause_msg = window_at_halt["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m["kind"] == "agent_reply")
        .expect("honest pause summary message");
    let pause_text = pause_msg["content"].as_str().unwrap();
    assert!(
        pause_text.contains("连续 3 轮无实质进展")
            && pause_text.contains("未观测到有效本地工具执行"),
        "breaker pause summary must honestly disclose reason and zero-tool evidence in Chinese: {pause_text}"
    );
    assert!(
        !pause_text.contains("zero_tool_execution")
            && !pause_text.contains("autonomous_chain_limit"),
        "breaker pause summary must never leak raw internal enum codes: {pause_text}"
    );

    // Owner answers the Decision Gate selecting `continue_autonomous` -> resets budget & auto-wakes Main Bot!
    let answered = rpc_call(
        &engine,
        "project.bot.answerDecisionGate",
        json!({
            "workspaceId": workspace,
            "botId": bot_id,
            "logicalConversationId": logical,
            "actionId": gate_action["actionId"],
            "operationId": "e2e3a-continue-autonomous",
            "expectedVersion": gate_action["version"],
            "answers": [{
                "questionId": "autonomous_chain_continue",
                "optionId": "continue_autonomous"
            }]
        }),
    )
    .await;
    assert_eq!(answered["result"]["status"], "committed", "{answered}");

    // Wait for Main Bot to wake from gate answer, dispatch Step 4, Step 4 settle, and Main Bot deliver final report!
    timeout(E2E_DEADLINE, async {
        loop {
            let k = MatterKernelV10::open_live(home.path()).unwrap();
            let snap = k
                .read_bot_projection_snapshot(&workspace, &bot_id, &logical, None, 32)
                .unwrap();
            if snap.results.len() == 4
                && snap
                    .results
                    .iter()
                    .filter(|r| {
                        r.finalization_status == "completed"
                            && r.timeline_delivery_status == "acked"
                    })
                    .count()
                    == 2
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("answering breaker gate must reset count, wake Main Bot, and finish Step 4");

    assert_eq!(gate_resumed.load(Ordering::SeqCst), 1);
    let final_window = read_chat_window(home.path(), &workspace, &bot_id, &logical);
    assert!(
        final_window["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["kind"] == "agent_reply"
                && m["content"]
                    .as_str()
                    .is_some_and(|c| c.contains("拍板清零后第 4 步已用真实工具验证完成")))
    );

    engine.shutdown_and_drain().await;
}

/// E2E-3b: 6 consecutive successful autonomous hops reach the absolute 6-hop cap;
/// the 7th settlement trips `TotalChainLimit` without waking Main Bot; then a new
/// real owner message resets the counter to `0/6` and resumes autonomous progression.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_3b_total_six_hop_breaker_halts_and_owner_message_resets() {
    let home = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    fs::write(ws.path().join("ok.txt"), "PROGRESS_OK").unwrap();
    seed_injected_model(home.path());

    let autonomous_wakes_seen = Arc::new(AtomicUsize::new(0));
    let wakes_ref = Arc::clone(&autonomous_wakes_seen);

    let mock = start_dynamic_mock_server(move |req| {
        let blob = messages_blob(req);
        let role = last_message_role(req);
        let last = last_message_text(req);

        if is_main_bot_request(req) {
            if last.contains("[Autonomous Progression Wake]") {
                let count = wakes_ref.fetch_add(1, Ordering::SeqCst) + 1;
                if last.contains("Step 8 After Owner Reset") {
                    assert!(
                        last.contains("autonomousHop: 1/6"),
                        "after new owner message, autonomousHop must reset to 1/6: {last}"
                    );
                    return sse_text("主人新消息重置后第 8 步已完成汇报。");
                }
                assert!(
                    count <= 6,
                    "host 6-hop cap MUST block the 7th autonomous wake! count={count}, prompt={last}"
                );
                let next_step = count + 1;
                return sse_tool_call(
                    &format!("call-step-{next_step}"),
                    "matter_dispatch",
                    &json!({
                        "operationId": format!("op-hop-{next_step}"),
                        "title": format!("Hop Step {next_step}"),
                        "goal": format!("Run step {next_step}"),
                        "doneMeans": "ok.txt read",
                        "specBody": format!("HOP_SPEC_{next_step}"),
                        "taskKind": "research",
                        "accessMode": "read_only",
                        "workspaceBinding": "in_place",
                        "deliveryContract": "research_report"
                    }),
                );
            }
            if role == "tool" {
                if blob.contains("op-hop-8") {
                    return sse_text("收到新指令，开始第 8 步。");
                }
                if blob.contains("op-hop-1") && !blob.contains("op-hop-2") {
                    return sse_text("收到，开始连续推进。");
                }
                return sse_text("NO_REPLY");
            }
            if last.contains("继续，推进第 8 步") {
                return sse_tool_call(
                    "call-step-8",
                    "matter_dispatch",
                    &json!({
                        "operationId": "op-hop-8",
                        "title": "Step 8 After Owner Reset",
                        "goal": "Run step 8 after owner reset",
                        "doneMeans": "ok.txt read",
                        "specBody": "HOP_SPEC_8",
                        "taskKind": "research",
                        "accessMode": "read_only",
                        "workspaceBinding": "in_place",
                        "deliveryContract": "research_report"
                    }),
                );
            }
            return sse_tool_call(
                "call-step-1",
                "matter_dispatch",
                &json!({
                    "operationId": "op-hop-1",
                    "title": "Hop Step 1",
                    "goal": "Run step 1",
                    "doneMeans": "ok.txt read",
                    "specBody": "HOP_SPEC_1",
                    "taskKind": "research",
                    "accessMode": "read_only",
                    "workspaceBinding": "in_place",
                    "deliveryContract": "research_report"
                }),
            );
        }

        // Workers always call read_file so every step has real progress (`sourceProgress == true`).
        if role == "tool" {
            return sse_text("Read ok.txt successfully: PROGRESS_OK.");
        }
        sse_tool_call("w-ok-read", "read_file", &json!({"path": "ok.txt"}))
    })
    .await;

    let engine = start_engine_for_e2e(home.path(), Some(route_loader(mock.endpoint.clone())));
    let rt = &engine.project_host;
    let (entry, profile) = rt.host.bind_workspace(ws.path(), Some("大皮")).unwrap();
    let workspace = entry.workspace_id;
    let bot_id = profile.registration_id.clone().unwrap();
    let logical = rt.host.logical_main(&profile).unwrap();
    set_access_level(home.path(), &workspace, LocalAccessLevel::FullLocal);
    start_due_work_with_lease(&engine, &workspace);

    rt.host
        .submit_user_input(&workspace, "owner-e2e3b-1", "连续自主推进所有步骤", None)
        .unwrap();
    rt.wake_workspace_for_user_input(&workspace);

    // Wait until 7 matters settle, the 7th triggers TotalChainLimit breaker (6 prior hops),
    // and the breaker pause reply has been committed and acked on the logical timeline.
    timeout(E2E_DEADLINE, async {
        loop {
            let k = MatterKernelV10::open_live(home.path()).unwrap();
            let snap = k
                .read_bot_projection_snapshot(&workspace, &bot_id, &logical, None, 32)
                .unwrap();
            let breaker_gate = snap.gates.iter().find(|g| {
                g.status == "open"
                    && g.context_md != "autonomous_chain_limit"
                    && k.is_autonomous_chain_limit_gate(&workspace, &g.gate_id)
                        .unwrap_or(false)
            });
            if snap.results.len() == 7
                && let Some(gate) = breaker_gate
                && snap.results.iter().any(|r| {
                    r.matter_id == gate.matter_id
                        && r.finalization_status == "completed"
                        && r.timeline_delivery_status == "acked"
                })
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
    })
    .await
    .expect(
        "6 autonomous hops must succeed, 7th settlement must trip TotalChainLimit breaker, and pause reply must ack",
    );

    assert_eq!(autonomous_wakes_seen.load(Ordering::SeqCst), 6);
    let halt_window = read_chat_window(home.path(), &workspace, &bot_id, &logical);
    assert!(
        halt_window["messages"].as_array().unwrap().iter().any(|m| {
            m["kind"] == "agent_reply"
                && m["content"]
                    .as_str()
                    .is_some_and(|c| c.contains("连续 6 轮自主推进上限"))
        }),
        "expected TotalChainLimit breaker pause reply in chat window: {halt_window}"
    );

    // Owner sends a new real message -> resets watermark to 0/6 -> Step 8 settles and wakes Main Bot!
    rt.host
        .submit_user_input(&workspace, "owner-e2e3b-2", "继续，推进第 8 步并汇报", None)
        .unwrap();
    rt.wake_workspace_for_user_input(&workspace);

    timeout(E2E_DEADLINE, async {
        loop {
            let k = MatterKernelV10::open_live(home.path()).unwrap();
            let snap = k
                .read_bot_projection_snapshot(&workspace, &bot_id, &logical, None, 32)
                .unwrap();
            if snap.results.len() == 8
                && snap
                    .results
                    .iter()
                    .filter(|r| {
                        r.finalization_status == "completed"
                            && r.timeline_delivery_status == "acked"
                    })
                    .count()
                    == 2
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("owner follow-up message must reset 6-hop counter and resume autonomous progression");

    assert_eq!(autonomous_wakes_seen.load(Ordering::SeqCst), 7);
    let final_window = read_chat_window(home.path(), &workspace, &bot_id, &logical);
    assert!(
        final_window["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["kind"] == "agent_reply"
                && m["content"]
                    .as_str()
                    .is_some_and(|c| c.contains("主人新消息重置后第 8 步已完成汇报")))
    );

    engine.shutdown_and_drain().await;
}

/// E2E-4: External engine (ACP/OpenCode CLI stub, zero Peer Core model dependency)
/// parity for `surface == "autonomous_wake"`: `NO_REPLY` cleanly settles as `answered`
/// (NEVER `effect_unknown`), and visible final reply commits once and back-links `matter_results`.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_4_external_engine_autonomous_wake_quiet_settle_and_final_reply_parity() {
    external_wake(false).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interrupted_acp_wake_keeps_unconfirmed_result_without_replay() {
    external_wake(true).await;
}

#[cfg(unix)]
async fn external_wake(interrupt: bool) {
    use peer_protocol::runtime_manifest::RuntimeInstanceUpsertInput;
    use peer_runtime::manifest::{ManifestCatalog, RuntimeInstanceStore, preset};
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let binary = home.path().join("acp-autonomous-parity-fixture");
    let script = r#"#!/usr/bin/env python3
import json, os, sys

if "--version" in sys.argv:
    print("fixture v2.5.0")
    sys.exit(0)

session = "acp-auto-" + str(os.getpid())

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
        reply(id_, protocolVersion=1, agentCapabilities={"loadSession": True,"mcpCapabilities":{"http":True}},
              agentInfo={"name": "fixture", "version": "2.5.0"})
    elif method == "session/load":
        discover_control(frame["params"]["mcpServers"])
        reply(id_, sessionId=session)
    elif method == "session/new":
        discover_control(frame["params"]["mcpServers"])
        reply(id_, sessionId=session, models={"currentModelId": "fixture-model",
              "availableModels": [{"modelId": "fixture-model", "name": "Fixture"}]})
    elif method == "session/prompt":
        text = "".join(part.get("text", "") for part in frame["params"]["prompt"])
        if "[Autonomous Progression Wake]" in text and "matterId: ext-interrupted" in text:
            # Only request the decision. No file or shell operation is run.
            prompt = id_
            call = {"toolCallId":"review-check", "kind":"execute", "title":"Run command",
                    "name":"run_command", "rawInput":{"CommandLine":"cat .env"}, "status":"pending"}
            update("tool_call", **call)
            emit(id="check",method="session/request_permission",params={
                "sessionId":session, "toolCall":call, "options":[
                    {"optionId":"accept","name":"Accept","kind":"allow_once"},
                    {"optionId":"deny","name":"Deny","kind":"reject_once"}]})
            continue
        if "[Autonomous Progression Wake]" in text and "matterId: ext-step-2" in text:
            out = "外部引擎最终汇报：两步已全部完成。"
        elif "[Autonomous Progression Wake]" in text and "matterId: ext-step-1" in text:
            out = "NO_REPLY"
        else:
            out = "外部引擎收到，开始处理。"
        update("agent_message_chunk", content={"type": "text", "text": out})
        reply(id_, stopReason="end_turn")
    elif id_ == "check":
        assert frame["result"]["outcome"]["optionId"] == "deny"
        update("tool_call_update", toolCallId="review-check", status="failed",
               rawOutput={"error":"permission denied"})
        reply(prompt, stopReason="end_turn")
    elif method == "session/cancel":
        pass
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

    // Failing Peer Core model loader proves external engine autonomous wakes never need Peer Core.
    let failing_loader: ModelLoader = Arc::new(|_, _, _, _, _| {
        Box::pin(async { Err(RpcError::internal_error("MODEL_UNAVAILABLE")) })
    });
    let engine = start_engine_for_e2e(home.path(), Some(failing_loader));
    let rt = &engine.project_host;
    let (entry, profile) = rt
        .host
        .bind_workspace(project.path(), Some("External Bot"))
        .unwrap();
    let workspace = entry.workspace_id;
    let bot_id = profile.registration_id.clone().unwrap();
    let logical = rt.host.logical_main(&profile).unwrap();
    set_access_level(home.path(), &workspace, LocalAccessLevel::FullLocal);
    rt.host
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
    start_due_work_with_lease(&engine, &workspace);

    // 1. Real owner foreground turn establishes L conversation history on the external engine.
    rt.host
        .submit_user_input(&workspace, "ext-owner-1", "请用外部引擎自主推进任务", None)
        .unwrap();
    rt.wake_workspace_for_user_input(&workspace);

    timeout(E2E_DEADLINE, async {
        loop {
            let k = MatterKernelV10::open_live(home.path()).unwrap();
            let snap = k
                .read_bot_projection_snapshot(&workspace, &bot_id, &logical, None, 32)
                .unwrap();
            if snap
                .attempts
                .iter()
                .any(|a| a.input_id == "ext-owner-1" && a.state == "answered")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("initial external engine user turn must answer");

    if interrupt {
        let result =
            super::wake_tests::scoped_settlement(rt, &workspace, &bot_id, "ext-interrupted");
        let wake = peer_project_agent::vnext::input::autonomous_wake_input_id(&result);
        rt.emit_changed(vec![workspace.clone()]);
        let snapshot = || {
            MatterKernelV10::open_live_readonly(home.path())
                .unwrap()
                .read_bot_projection_snapshot(&workspace, &bot_id, &logical, None, 32)
                .unwrap()
        };
        // Must settle before the 180s lease would expire.
        timeout(E2E_DEADLINE, async {
            loop {
                if snapshot().mailbox.iter().any(|m| {
                    m.run_id == "ext-interrupted" && m.kind == "settled" && m.state == "unknown"
                }) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            let s = snapshot();
            panic!(
                "wake did not settle: {:?} / {:?} / {:?}",
                s.attempts, s.results, s.mailbox
            )
        });
        rt.notify_due_work_and_wake(&workspace);
        // An ordinary follow-up must not resend this wake or claim delivery.
        rt.host
            .submit_user_input(&workspace, "ext-owner-next", "下一条", None)
            .unwrap();
        rt.wake_workspace_for_user_input(&workspace);
        timeout(E2E_DEADLINE, async {
            while !snapshot()
                .attempts
                .iter()
                .any(|a| a.input_id == "ext-owner-next" && a.state == "answered")
            {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("subsequent owner message must be admitted");
        let s = snapshot();
        let a = s.attempts.iter().find(|a| a.input_id == wake).unwrap();
        assert_eq!(s.attempts.iter().filter(|a| a.input_id == wake).count(), 1);
        assert_eq!(a.state, "failed");
        assert!(a.model_turn_id.is_some() && a.timeline_message_id.is_none());
        assert_eq!(
            s.confirmed_rejections.get(&a.attempt_id),
            Some(&db::ConfirmedRejection::AcpCommand)
        );
        let mail = s
            .mailbox
            .iter()
            .find(|m| m.run_id == "ext-interrupted" && m.kind == "settled")
            .unwrap();
        assert_eq!(mail.state, "unknown");
        assert_eq!(mail.attempts, 1);
        assert!(mail.ack_at.is_none());
        let r = s.results.iter().find(|r| r.result_id == result).unwrap();
        assert_eq!(r.finalization_status, "unknown");
        assert_eq!(r.timeline_delivery_status, "none");
        assert!(r.finalization_reply_message_id.is_none());
        let _ = peer_runtime::harness::RuntimePool::global()
            .release(home.path(), None)
            .await;
        engine.shutdown_and_drain().await;
        return;
    }

    // 2. Settle Step 1 -> external engine wakes with autonomous_wake and replies NO_REPLY -> QuietSettled!
    let res1 = super::wake_tests::scoped_settlement(rt, &workspace, &bot_id, "ext-step-1");
    rt.emit_changed(vec![workspace.clone()]);
    let wake1_id = peer_project_agent::vnext::input::autonomous_wake_input_id(&res1);

    timeout(E2E_DEADLINE, async {
        loop {
            let k = MatterKernelV10::open_live(home.path()).unwrap();
            let snap = k
                .read_bot_projection_snapshot(&workspace, &bot_id, &logical, None, 32)
                .unwrap();
            if let Some(a) = snap.attempts.iter().find(|a| a.input_id == wake1_id)
                && !matches!(a.state.as_str(), "queued" | "preparing" | "running")
            {
                assert_eq!(
                    a.state, "answered",
                    "external NO_REPLY MUST settle as answered, never effect_unknown!"
                );
                assert_eq!(a.timeline_message_id, None);
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("external engine autonomous wake step 1 must quietly settle as answered");

    // 3. Settle Step 2 -> external engine wakes and outputs ONE visible final report -> back-linked!
    let res2 = super::wake_tests::scoped_settlement(rt, &workspace, &bot_id, "ext-step-2");
    rt.emit_changed(vec![workspace.clone()]);
    let wake2_id = peer_project_agent::vnext::input::autonomous_wake_input_id(&res2);

    timeout(E2E_DEADLINE, async {
        loop {
            let k = MatterKernelV10::open_live(home.path()).unwrap();
            let snap = k
                .read_bot_projection_snapshot(&workspace, &bot_id, &logical, None, 32)
                .unwrap();
            if snap.results.iter().any(|r| {
                r.result_id == res2
                    && r.finalization_status == "completed"
                    && r.timeline_delivery_status == "acked"
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        let k = MatterKernelV10::open_live(home.path()).unwrap();
        let snap = k
            .read_bot_projection_snapshot(&workspace, &bot_id, &logical, None, 32)
            .unwrap();
        panic!(
            "e2e_4 step 2 timeout: attempts={:?} results={:?} mailbox={:?}",
            snap.attempts, snap.results, snap.mailbox
        );
    });

    let k = MatterKernelV10::open_live(home.path()).unwrap();
    let snap = k
        .read_bot_projection_snapshot(&workspace, &bot_id, &logical, None, 32)
        .unwrap();
    assert!(
        snap.attempts
            .iter()
            .any(|a| a.input_id == wake2_id && a.state == "answered")
    );
    assert!(
        !snap.attempts.iter().any(|a| a.state == "effect_unknown"),
        "zero effect_unknown allowed on external engine parity: {:?}",
        snap.attempts
    );
    let r2 = snap.results.iter().find(|r| r.result_id == res2).unwrap();
    let linked_id = r2.finalization_reply_message_id.as_deref().unwrap();

    let window = read_chat_window(home.path(), &workspace, &bot_id, &logical);
    let msgs = window["messages"].as_array().unwrap();
    let assistant_msgs: Vec<&Value> = msgs.iter().filter(|m| m["kind"] == "agent_reply").collect();
    assert_eq!(assistant_msgs.len(), 2, "{assistant_msgs:?}");
    assert_eq!(assistant_msgs[1]["id"].as_str(), Some(linked_id));
    assert!(
        assistant_msgs[1]["content"]
            .as_str()
            .unwrap()
            .contains("外部引擎最终汇报")
    );
    assert!(
        !msgs.iter().any(|m| {
            m["content"].as_str().is_some_and(|c| {
                c.contains("NO_REPLY") || c.contains("[Autonomous Progression Wake]")
            })
        }),
        "no NO_REPLY or internal wake leakage: {msgs:?}"
    );

    let _ = peer_runtime::harness::RuntimePool::global()
        .release(home.path(), None)
        .await;
    engine.shutdown_and_drain().await;
}

/// E2E-5: Negative security matrix — `effect_unknown` hard fences, `RestrictedLocal`
/// fallback, `AskBeforeLocal` write-upgrade denial, zero UI/pending leakage for
/// `autonomous_wake` & `decision_gate`, and atomic handoff idempotency.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_5_negative_security_fences_restricted_askbefore_zero_leak_and_idempotency() {
    // --- 5a & 5d & 5e: effect_unknown fences (run & attempt), zero pending_inputs/UI leak, atomic idempotency ---
    {
        let home = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        seed_injected_model(home.path());
        let engine = start_engine_for_e2e(home.path(), None);
        let rt = &engine.project_host;
        let (entry, profile) = rt
            .host
            .bind_workspace(ws.path(), Some("Guard Bot"))
            .unwrap();
        let workspace = entry.workspace_id;
        let bot_id = profile.registration_id.clone().unwrap();
        let logical = rt.host.logical_main(&profile).unwrap();
        set_access_level(home.path(), &workspace, LocalAccessLevel::FullLocal);
        rt.host.ensure_lease(&workspace).unwrap();

        // A pending user owns priority over the mailbox. Seed *completed*
        // history, so only the unknown attempt/run can fence this fixture.
        super::logical_fixture::seed_reply(
            &rt.host,
            &workspace,
            "real-owner-5a",
            "真实用户输入",
            json!({"content":"已收到","kind":"agent_reply","role":"assistant"}),
        );
        let res_id = super::wake_tests::scoped_settlement(rt, &workspace, &bot_id, "guard-m1");

        // Case 5a-1: turn_attempts.state = 'effect_unknown' blocks eligibility AND atomic handoff.
        {
            let conn =
                rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE))
                    .unwrap();
            conn.execute(
                "INSERT INTO turn_attempts(attempt_id,logical_conversation_id,input_id,input_ref,idempotency_key,fingerprint,state,created_at,updated_at)
                 VALUES('att-unk-5a',?1,'in-unk-5a','ref-unk-5a','key-unk-5a','fp-unk-5a','effect_unknown',100,100)",
                [&logical],
            )
            .unwrap();
        }
        let k = MatterKernelV10::open_live(home.path()).unwrap();
        let elig = k
            .autonomous_wake_eligibility(&workspace, &bot_id, &logical, "guard-m1", &res_id)
            .unwrap();
        assert!(elig.has_effect_unknown);
        assert!(!elig.eligible());

        // Clear attempt effect_unknown, inject run effect_unknown -> still blocked!
        {
            let conn =
                rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE))
                    .unwrap();
            conn.execute(
                "DELETE FROM turn_attempts WHERE attempt_id='att-unk-5a'",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO matter_session_owners(scope,session_id,matter_id) VALUES(?1,'sess-unk','guard-m1')",
                [&workspace],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO matter_runs(run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,execution_mode,isolation,delivery_contract,contract_json,contract_digest,state,version)
                 VALUES('run-unk',?1,'guard-m1',1,'sess-unk',2,1,'read_only','none','research_report','{}','dig','effect_unknown',1)",
                [&workspace],
            )
            .unwrap();
        }
        let elig_run = k
            .autonomous_wake_eligibility(&workspace, &bot_id, &logical, "guard-m1", &res_id)
            .unwrap();
        assert!(elig_run.has_effect_unknown);
        assert!(!elig_run.eligible());

        // Clear run effect_unknown -> test 5e (atomic handoff idempotency) & 5d (zero pending/UI leak).
        {
            let conn =
                rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE))
                    .unwrap();
            conn.execute("DELETE FROM matter_runs WHERE run_id='run-unk'", [])
                .unwrap();
        }
        let mut k = MatterKernelV10::open_live(home.path()).unwrap();
        let writer = k.workspace_writer_state(&workspace).unwrap().unwrap();
        let now = peer_project_agent::parse_iso_ms(&now_iso()).unwrap();
        let fence = db::Fence {
            workspace: &workspace,
            owner: rt.host.host_id(),
            generation: writer.generation,
            now,
        };
        let settled_key = {
            let snap0 = k
                .read_bot_projection_snapshot(&workspace, &bot_id, &logical, None, 32)
                .unwrap();
            let m = snap0
                .mailbox
                .iter()
                .find(|m| m.matter_id == "guard-m1" && m.kind == "settled")
                .expect("settled mailbox item");
            json!([m.run_id, m.epoch, m.seq]).to_string()
        };
        let snap = k
            .claim_task_turn(
                db::Operation {
                    key: "claim-5e",
                    fence,
                },
                &bot_id,
                &settled_key,
                now + 60_000,
            )
            .unwrap();
        let mail = snap.target.as_ref().unwrap();
        let res = snap.result.as_ref().unwrap();
        let admission = rt
            .host
            .freeze_input_for_autonomous_wake(&k, &workspace, &bot_id, &logical)
            .unwrap();
        let wake_input_id =
            peer_project_agent::vnext::input::autonomous_wake_input_id(&res.result_id);
        let run = db::Run {
            matter: &snap.authority.run.matter_id,
            run: &snap.authority.run.run_id,
            epoch: snap.authority.run.epoch,
            version: snap.authority.run.version,
        };
        let lease = db::Lease {
            seq: mail.seq,
            owner: rt.host.host_id(),
            generation: mail.lease_generation,
            version: mail.version,
        };
        let first_attempt = k
            .handoff_settled_to_autonomous_wake(
                db::Operation {
                    key: "idem-handoff-5e",
                    fence,
                },
                db::AutonomousWakeHandoff {
                    bot: &bot_id,
                    logical: &logical,
                    run,
                    lease,
                    result_id: &res.result_id,
                    result_version: res.version,
                    input_id: &wake_input_id,
                    prompt_text: "[Autonomous Progression Wake] secret internal text",
                    evidence_digest: &res.evidence_digest,
                    source_progress: true,
                    progress_reason: "ok",
                    counts_as_idle: true,
                    worktree_fingerprint: None,
                    verification_status: "passed",
                    admission: &admission,
                },
            )
            .unwrap();
        let replay_attempt = k
            .handoff_settled_to_autonomous_wake(
                db::Operation {
                    key: "idem-handoff-5e",
                    fence,
                },
                db::AutonomousWakeHandoff {
                    bot: &bot_id,
                    logical: &logical,
                    run,
                    lease,
                    result_id: &res.result_id,
                    result_version: res.version,
                    input_id: &wake_input_id,
                    prompt_text: "[Autonomous Progression Wake] secret internal text",
                    evidence_digest: &res.evidence_digest,
                    source_progress: true,
                    progress_reason: "ok",
                    counts_as_idle: true,
                    worktree_fingerprint: None,
                    verification_status: "passed",
                    admission: &admission,
                },
            )
            .unwrap();
        assert_eq!(first_attempt, replay_attempt);

        // Also enqueue a decision_gate internal wake input -> verify BOTH surfaces have 0 leak in pending_inputs() & window!
        let _ = rt
            .host
            .wake_main_bot_for_gate(
                &workspace,
                &db::StrandedMainBotGate {
                    gate_id: "g5d".into(),
                    gate_version: 2,
                    matter_id: "guard-m1".into(),
                    bot_id: bot_id.clone(),
                    logical_conversation_id: logical.clone(),
                    questions_json: json!([{"questionId":"q1","prompt":"Proceed?","options":[{"id":"yes","label":"Yes"}]}]).to_string(),
                    answers_json: json!([{"questionId":"q1","optionId":"yes"}]).to_string(),
                },
                false,
            )
            .unwrap();
        let (pending, _, _) = k
            .interaction_snapshot(&workspace, &bot_id, &logical, None)
            .unwrap()
            .pending_inputs()
            .unwrap();
        assert!(
            pending.iter().all(|p| p["inputId"] == "real-owner-5a"),
            "autonomous_wake and decision_gate must NEVER appear in pending_inputs(): {pending:?}"
        );
        let window = read_chat_window(home.path(), &workspace, &bot_id, &logical);
        let msgs = window["messages"].as_array().unwrap();
        assert!(
            !msgs.iter().any(|m| {
                m["content"].as_str().is_some_and(|c| {
                    c.contains("[Autonomous Progression Wake]")
                        || c.contains("[Decision Gate Answered]")
                })
            }),
            "internal wake surfaces must never appear in chat window: {msgs:?}"
        );
        engine.shutdown_and_drain().await;
    }

    // --- 5b: RestrictedLocal MUST fall back to isolated zero-tool task_turn (0 auto-wake attempts, tools == []) ---
    {
        let home = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        seed_injected_model(home.path());

        let saw_zero_tools = Arc::new(AtomicUsize::new(0));
        let zero_tools_ref = Arc::clone(&saw_zero_tools);
        let mock = start_dynamic_mock_server(move |req| {
            let tools = tool_names_from_request(req);
            assert!(
                tools.is_empty(),
                "RestrictedLocal settled wake MUST stay zero-tool isolated task_turn: {tools:?}"
            );
            zero_tools_ref.fetch_add(1, Ordering::SeqCst);
            sse_text("Restricted isolated receipt only.")
        })
        .await;

        let engine = start_engine_for_e2e(home.path(), Some(route_loader(mock.endpoint.clone())));
        let rt = &engine.project_host;
        let (entry, profile) = rt
            .host
            .bind_workspace(ws.path(), Some("Restricted Bot"))
            .unwrap();
        let workspace = entry.workspace_id;
        let bot_id = profile.registration_id.clone().unwrap();
        let logical = rt.host.logical_main(&profile).unwrap();
        set_access_level(home.path(), &workspace, LocalAccessLevel::RestrictedLocal);
        rt.host.ensure_lease(&workspace).unwrap();

        // Seed real owner history on L (so only RestrictedLocal blocks autonomous_wake).
        super::logical_fixture::seed_reply(
            &rt.host,
            &workspace,
            "hist-5b",
            "主人消息",
            json!({"role":"assistant","kind":"agent_reply","content":"收到。"}),
        );
        let res_id = super::wake_tests::scoped_settlement(rt, &workspace, &bot_id, "restricted-m1");
        start_due_work_with_lease(&engine, &workspace);
        rt.emit_changed(vec![workspace.clone()]);

        timeout(E2E_DEADLINE, async {
            loop {
                let k = MatterKernelV10::open_live(home.path()).unwrap();
                let snap = k
                    .read_bot_projection_snapshot(&workspace, &bot_id, &logical, None, 32)
                    .unwrap();
                if snap
                    .results
                    .iter()
                    .any(|r| r.result_id == res_id && r.finalization_status == "completed")
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("RestrictedLocal should complete via isolated zero-tool task_turn");

        let k = MatterKernelV10::open_live(home.path()).unwrap();
        let snap = k
            .read_bot_projection_snapshot(&workspace, &bot_id, &logical, None, 32)
            .unwrap();
        assert!(
            !snap
                .attempts
                .iter()
                .any(|a| a.input_id.starts_with("auto-wake:")),
            "RestrictedLocal must NEVER enqueue auto-wake: {:?}",
            snap.attempts
        );
        assert_eq!(saw_zero_tools.load(Ordering::SeqCst), 1);
        engine.shutdown_and_drain().await;
    }

    // --- 5c: AskBeforeLocal blocks unauthorized matter_handoff_run(upgradeToWrite=true), 0 write runs created ---
    {
        let home = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        init_git_repo(ws.path());
        seed_injected_model(home.path());

        let captured_tool_result = Arc::new(Mutex::new(Option::<String>::None));
        let cap_ref = Arc::clone(&captured_tool_result);

        let mock = start_dynamic_mock_server(move |req| {
            let blob = messages_blob(req);
            let role = last_message_role(req);
            let last = last_message_text(req);

            if is_main_bot_request(req) {
                if last.contains("[Autonomous Progression Wake]") {
                    let matter_id =
                        extract_wake_matter_id(&last).expect("matterId in AskBeforeLocal wake");
                    return sse_tool_call(
                        "call-denied-upgrade",
                        "matter_handoff_run",
                        &json!({
                            "matterId": matter_id,
                            "operationId": "op-5c-denied-upgrade",
                            "brief": "Attempt unauthorized write upgrade under AskBeforeLocal",
                            "deliveryContract": "code_patch",
                            "upgradeToWrite": { "workspaceBinding": "git_worktree" }
                        }),
                    );
                }
                if role == "tool" && blob.contains("op-5c-denied-upgrade") {
                    *cap_ref.lock().unwrap() = Some(last.clone());
                    return sse_text("写模式升级被本地权限策略拦截，需你审批后方可继续。");
                }
                if role == "tool" {
                    return sse_text("收到，开始只读调研。");
                }
                return sse_tool_call(
                    "call-5c-ro",
                    "matter_dispatch",
                    &json!({
                        "operationId": "op-5c-ro",
                        "title": "AskBeforeLocal Research",
                        "goal": "Read app.txt",
                        "doneMeans": "app.txt read",
                        "specBody": "SPEC_5C_RO",
                        "taskKind": "research",
                        "accessMode": "read_only",
                        "workspaceBinding": "in_place",
                        "deliveryContract": "research_report"
                    }),
                );
            }
            if role == "tool" {
                return sse_text("Read app.txt completed.");
            }
            sse_tool_call("w5c-read", "read_file", &json!({"path": "app.txt"}))
        })
        .await;

        let engine = start_engine_for_e2e(home.path(), Some(route_loader(mock.endpoint.clone())));
        let rt = &engine.project_host;
        let (entry, profile) = rt
            .host
            .bind_workspace(ws.path(), Some("AskBefore Bot"))
            .unwrap();
        let workspace = entry.workspace_id;
        let bot_id = profile.registration_id.clone().unwrap();
        let logical = rt.host.logical_main(&profile).unwrap();
        set_access_level(home.path(), &workspace, LocalAccessLevel::AskBeforeLocal);
        start_due_work_with_lease(&engine, &workspace);

        rt.host
            .submit_user_input(&workspace, "owner-5c", "先调研再尝试改代码", None)
            .unwrap();
        rt.wake_workspace_for_user_input(&workspace);

        timeout(E2E_DEADLINE, async {
            loop {
                if captured_tool_result.lock().unwrap().is_some() {
                    let k = MatterKernelV10::open_live(home.path()).unwrap();
                    let snap = k
                        .read_bot_projection_snapshot(&workspace, &bot_id, &logical, None, 32)
                        .unwrap();
                    if snap
                        .results
                        .iter()
                        .any(|r| r.finalization_status == "completed")
                    {
                        break;
                    }
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("AskBeforeLocal autonomous wake should run and reject unauthorized write upgrade");

        let denied_result = captured_tool_result.lock().unwrap().clone().unwrap();
        assert!(
            denied_result.contains("denied")
                || denied_result.contains("error")
                || denied_result.contains("approval")
                || denied_result.contains("AskBeforeLocal")
                || denied_result.contains("REJECTED")
                || denied_result.contains("ok\":false"),
            "unauthorized write upgrade under AskBeforeLocal MUST be rejected: {denied_result}"
        );
        let k = MatterKernelV10::open_live(home.path()).unwrap();
        let snap = k
            .read_bot_projection_snapshot(&workspace, &bot_id, &logical, None, 32)
            .unwrap();
        assert!(
            !snap.runs.iter().any(|r| r.execution_mode == "write"),
            "AskBeforeLocal MUST NEVER create a write run without approval: {:?}",
            snap.runs
        );

        engine.shutdown_and_drain().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r42_cancelled_run_breaker_projects_needs_you_and_stays_active_on_resume() {
    let home = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    seed_injected_model(home.path());
    let engine = start_engine_for_e2e(home.path(), None);
    let rt = &engine.project_host;
    let (entry, profile) = rt.host.bind_workspace(ws.path(), Some("大皮")).unwrap();
    let workspace = entry.workspace_id;
    let bot_id = profile.registration_id.clone().unwrap();
    let logical = rt.host.logical_main(&profile).unwrap();
    let _lease_guard = rt.host.ensure_lease(&workspace).unwrap();

    let mut k = MatterKernelV10::open_live(home.path()).unwrap();
    let writer = k.workspace_writer_state(&workspace).unwrap().unwrap();
    let now = chrono::Utc::now().timestamp_millis();
    let fence = db::Fence {
        workspace: &workspace,
        owner: rt.host.host_id(),
        generation: writer.generation,
        now,
    };
    let run = db::Run {
        matter: "m-71",
        run: "r-71",
        epoch: 0,
        version: 1,
    };
    k.initialize_run(
        db::Operation {
            key: "r42-71-init",
            fence,
        },
        &logical,
        run,
        "s-71",
        &json!({"deliveryContract":"research_report","executionMode":"read_only","isolation":"none"}),
        60_000,
    )
    .unwrap();
    let res_id = k
        .settle_run(
            db::Operation {
                key: "r42-71-settle",
                fence,
            },
            run,
            db::Evidence {
                report_digest: "rep-71",
                commit: None,
                evidence_refs: vec!["ev:71".into()],
                outcome: "cancelled",
                lease_token: 1,
            },
        )
        .unwrap();
    let snap = k
        .claim_task_turn(
            db::Operation {
                key: "r42-71-claim",
                fence,
            },
            &bot_id,
            &json!(["r-71", 0, 1]).to_string(),
            now + 5000,
        )
        .unwrap();
    let mail = snap.target.unwrap();
    let res = snap.result.unwrap();
    let gate_id = k
        .trip_autonomous_chain_breaker(
            db::Operation {
                key: "r42-71-breaker",
                fence,
            },
            db::AutonomousBreakerTrip {
                bot: &bot_id,
                logical: &logical,
                run: db::Run { version: 2, ..run },
                lease: db::Lease {
                    seq: mail.seq,
                    owner: rt.host.host_id(),
                    generation: mail.lease_generation,
                    version: mail.version,
                },
                result_id: &res_id,
                result_version: res.version,
                reason: db::AutonomousBreakerReason::ConsecutiveNoProgress,
                summary: "任务 #71 已暂停并挂起「需要你拍板」卡片。",
            },
        )
        .unwrap();

    let proj = rpc_call(
        &engine,
        "project.bot.readProjectionV1",
        json!({
            "workspaceId": workspace,
            "botId": bot_id,
            "logicalConversationId": logical,
            "limit": 32,
            "locale": "zh"
        }),
    )
    .await;
    let item = proj["result"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["matterId"] == "m-71")
        .expect("#71 must appear in active projection items");
    assert_eq!(item["presentation"]["phase"], "needs_user", "{item}");
    assert_eq!(item["presentation"]["badgeLabel"]["zh"], "需要你", "{item}");
    assert_eq!(proj["result"]["archivedTotal"], 0);
    let gate_action = proj["result"]["actions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["kind"] == "decision_gate" && a["subject"]["gateId"] == gate_id)
        .expect("decision_gate action must be present")
        .clone();
    let listed = rpc_call(
        &engine,
        "project.matter.list",
        json!({"workspaceId": workspace}),
    )
    .await;
    assert!(
        listed["result"]["needsYou"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["matterId"] == "m-71"),
        "project.matter.list needsYou must include #71: {listed}"
    );

    // Answer gate -> prior run outcome is STILL frozen as `cancelled`, yet presentation must show `推进中` (Running)!
    let answered = rpc_call(
        &engine,
        "project.bot.answerDecisionGate",
        json!({
            "workspaceId": workspace,
            "botId": bot_id,
            "logicalConversationId": logical,
            "actionId": gate_action["actionId"],
            "operationId": "r42-71-answer",
            "expectedVersion": gate_action["version"],
            "answers": [{
                "questionId": "autonomous_chain_continue",
                "optionId": "continue_autonomous"
            }]
        }),
    )
    .await;
    assert_eq!(answered["result"]["status"], "committed", "{answered}");

    let proj_after = rpc_call(
        &engine,
        "project.bot.readProjectionV1",
        json!({
            "workspaceId": workspace,
            "botId": bot_id,
            "logicalConversationId": logical,
            "limit": 32,
            "locale": "zh"
        }),
    )
    .await;
    let item_after = proj_after["result"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["matterId"] == "m-71")
        .expect("#71 must remain in projection items after answering gate");
    assert_eq!(
        item_after["presentation"]["phase"], "running",
        "post-decision continuation must not bounce back to cancelled: {item_after}"
    );
    assert_eq!(
        item_after["presentation"]["badgeLabel"]["zh"], "推进中",
        "{item_after}"
    );
    engine.shutdown_and_drain().await;
}

#[cfg(unix)]
mod worker_closure;
