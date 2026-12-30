use peer_core_rpc::{CoreServerConfig, ModelLoader, PROTOCOL_VERSION, ResolvedTurnModel, serve_io};
use peer_project_agent::{
    BotProfileStore, NativeProjectHost, SpawnCriterion, SpawnSessionRequest, build_session_report,
    host_resource_plan_from_plan, input_message_id, project_completion_review_for_plan, sha256_hex,
};
use peer_protocol::{
    HostSurface, LocalAccessLevel, javascript_json_digest, javascript_json_string,
};
use peer_runtime::{
    CancellationToken,
    conversation_host::{ConversationAccess, DirectTurnOptions, NativeConversationRuntime},
    model::{
        ModelConfig, ModelToolCall, NativeModel,
        wire::{ChatDialect, GenerationOptions, Wire},
    },
    session_host::{LocalPermissionDecision, PermissionInput},
};
use peer_store::{
    AcquireLease, ApprovalStore, DirectoryLock, ExecutionResourceStore, HostIdentity,
    HostLeaseStore, PolicyStore, ResourceReservation,
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs,
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, DuplexStream},
    net::{TcpListener, TcpStream},
    sync::{Mutex, Notify},
};

fn init_committed_task_repo(workspace: &Path) {
    for args in [
        &["init", "-b", "main"][..],
        &["config", "user.name", "Peer Test"][..],
        &["config", "user.email", "peer-test@example.test"][..],
        &["config", "commit.gpgsign", "false"][..],
        &["config", "core.autocrlf", "false"][..],
        &["commit", "--allow-empty", "-m", "Initial task baseline"],
    ] {
        let git = Command::new("git")
            .args(args)
            .current_dir(workspace)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .unwrap();
        assert!(
            git.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&git.stderr)
        );
    }
}

struct LiveTestClient {
    reader: tokio::io::Lines<BufReader<tokio::io::ReadHalf<DuplexStream>>>,
    writer: tokio::io::WriteHalf<DuplexStream>,
    next_id: u64,
    notifications: VecDeque<Value>,
}

impl LiveTestClient {
    async fn initialize(stream: DuplexStream) -> Self {
        let (read, writer) = tokio::io::split(stream);
        let mut client = Self {
            reader: BufReader::new(read).lines(),
            writer,
            next_id: 1,
            notifications: VecDeque::new(),
        };
        let init = client
            .call(
                "core.initialize",
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "client": { "name": "project-bot-live-test", "version": "0.1.0" },
                }),
            )
            .await;
        assert_eq!(init["protocolVersion"], PROTOCOL_VERSION);
        client
    }

    async fn send(&mut self, value: &Value) {
        let mut line = serde_json::to_vec(value).expect("serialize request");
        line.push(b'\n');
        self.writer.write_all(&line).await.expect("write line");
        self.writer.flush().await.expect("flush line");
    }

    async fn read_frame(&mut self) -> Value {
        let raw = self
            .reader
            .next_line()
            .await
            .expect("read line")
            .expect("unexpected EOF waiting for RPC frame");
        serde_json::from_str(&raw).expect("parse rpc frame")
    }

    async fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .await;

        loop {
            let msg = self.read_frame().await;
            if msg.get("method").is_some() && msg.get("id").is_none() {
                self.notifications.push_back(msg);
                continue;
            }
            if msg.get("id").and_then(Value::as_u64) == Some(id) {
                assert!(
                    msg["error"].is_null(),
                    "{method} returned JSON-RPC error: {msg}"
                );
                return msg["result"].clone();
            }
        }
    }

    fn take_matching_notification<F>(&mut self, predicate: F) -> Option<Value>
    where
        F: FnMut(&Value) -> bool,
    {
        if let Some(pos) = self.notifications.iter().position(predicate) {
            self.notifications.remove(pos)
        } else {
            None
        }
    }

    async fn wait_for_notification<F>(
        &mut self,
        timeout_dur: Duration,
        description: &str,
        mut predicate: F,
    ) -> Value
    where
        F: FnMut(&Value) -> bool,
    {
        if let Some(found) = self.take_matching_notification(&mut predicate) {
            return found;
        }
        let deadline = tokio::time::Instant::now() + timeout_dur;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for notification ({description}); buffered={:?}",
                self.notifications
            );
            let frame = tokio::time::timeout(remaining, self.read_frame())
                .await
                .unwrap_or_else(|_| {
                    panic!(
                        "timed out reading notification ({description}); buffered={:?}",
                        self.notifications
                    )
                });
            if frame.get("method").is_some() && frame.get("id").is_none() {
                if predicate(&frame) {
                    return frame;
                }
                self.notifications.push_back(frame);
            }
        }
    }

    async fn shutdown(mut self, handle: tokio::task::JoinHandle<std::io::Result<()>>) {
        let res = self.call("core.shutdown", json!({})).await;
        assert_eq!(res["ok"], true, "shutdown failed: {res}");
        drop(self);
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("server join timeout")
            .expect("server task panic")
            .expect("server io error");
    }
}

async fn read_http_request(socket: &mut TcpStream) -> String {
    let mut buf = Vec::with_capacity(8192);
    let mut tmp = [0u8; 4096];
    let mut header_end = None;
    let mut content_length = 0usize;

    loop {
        let n = socket.read(&mut tmp).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        if header_end.is_none()
            && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
        {
            let end = pos + 4;
            header_end = Some(end);
            let headers_str = String::from_utf8_lossy(&buf[..end]);
            for line in headers_str.lines() {
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                {
                    content_length = v.trim().parse::<usize>().unwrap_or(0);
                }
            }
        }
        if let Some(end) = header_end
            && buf.len() >= end + content_length
        {
            break;
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

fn sse_text_response(text: &str) -> String {
    format!(
        concat!(
            "data: {{\"id\":\"chatcmpl-1\",\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\",\"content\":{text}}},\"finish_reason\":null}}]}}\n\n",
            "data: {{\"id\":\"chatcmpl-1\",\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}],\"usage\":{{\"prompt_tokens\":16,\"completion_tokens\":8,\"total_tokens\":24}}}}\n\n",
            "data: [DONE]\n\n"
        ),
        text = json!(text),
    )
}

fn sse_tool_call_response(call_id: &str, name: &str, arguments_json: &str) -> String {
    format!(
        concat!(
            "data: {{\"id\":\"chatcmpl-tool\",\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\",\"tool_calls\":[{{\"index\":0,\"id\":{call_id},\"type\":\"function\",\"function\":{{\"name\":{name},\"arguments\":{args}}}}}]}},\"finish_reason\":null}}]}}\n\n",
            "data: {{\"id\":\"chatcmpl-tool\",\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"tool_calls\"}}],\"usage\":{{\"prompt_tokens\":20,\"completion_tokens\":10,\"total_tokens\":30}}}}\n\n",
            "data: [DONE]\n\n"
        ),
        call_id = json!(call_id),
        name = json!(name),
        args = json!(arguments_json),
    )
}

async fn write_sse_reply(socket: &mut TcpStream, sse_body: &str) {
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        sse_body.len()
    );
    let _ = socket.write_all(header.as_bytes()).await;
    let _ = socket.write_all(sse_body.as_bytes()).await;
    let _ = socket.shutdown().await;
}

// The curator shares the same endpoint. Its request must leave the foreground
// transcript, reply queue, and synchronization gates untouched.
async fn reply_to_memory_curator(socket: &mut TcpStream, body: &Value) -> bool {
    if body["messages"][0]["role"] == "user"
        && body["messages"][0]["content"]
            .as_str()
            .is_some_and(|text| text.starts_with("You are the memory curator."))
    {
        write_sse_reply(socket, &sse_text_response(r#"{"candidates":[]}"#)).await;
        return true;
    }
    false
}

async fn accept_foreground_model_request(listener: &TcpListener) -> (TcpStream, String, Value) {
    loop {
        let (mut socket, _) = listener.accept().await.unwrap();
        let request = read_http_request(&mut socket).await;
        let body = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
        if !reply_to_memory_curator(&mut socket, &body).await {
            return (socket, request, body);
        }
    }
}

async fn spawn_mock_sse_queue(
    responses: Vec<String>,
    fallback_text: &str,
) -> (String, Arc<Mutex<Vec<Value>>>, CancellationToken) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock tcp listener");
    let addr = listener.local_addr().expect("local addr");
    let endpoint = format!("http://{addr}/v1/chat/completions");
    let queue = Arc::new(Mutex::new(VecDeque::from(responses)));
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let stop = CancellationToken::new();
    let fallback = sse_text_response(fallback_text);

    let stop_srv = stop.clone();
    let recorded_srv = Arc::clone(&recorded);
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = stop_srv.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((mut socket, _)) = accepted else { break; };
                    let q = Arc::clone(&queue);
                    let rec = Arc::clone(&recorded_srv);
                    let fb = fallback.clone();
                    tokio::spawn(async move {
                        let req_text = read_http_request(&mut socket).await;
                        if let Some((_, body_str)) = req_text.split_once("\r\n\r\n")
                            && let Ok(parsed) = serde_json::from_str::<Value>(body_str)
                        {
                            if reply_to_memory_curator(&mut socket, &parsed).await {
                                return;
                            }
                            rec.lock().await.push(parsed);
                        }
                        let body = q.lock().await.pop_front().unwrap_or(fb);
                        write_sse_reply(&mut socket, &body).await;
                    });
                }
            }
        }
    });

    (endpoint, recorded, stop)
}

fn make_test_loader(endpoint: String) -> ModelLoader {
    Arc::new(move |_home, provider_id, effort, _fast, _cancel| {
        let ep = endpoint.clone();
        Box::pin(async move {
            let model = NativeModel::new(
                ModelConfig {
                    endpoint: ep,
                    model: "mock-gpt".into(),
                    provider: "openai".into(),
                    wire: Wire::Chat,
                    generation: GenerationOptions {
                        effort: effort.clone().unwrap_or_else(|| "default".into()),
                        chat_dialect: ChatDialect::Environment,
                        ..Default::default()
                    },
                },
                None,
                Duration::from_secs(15),
            )
            .map_err(|e| peer_core_rpc::RpcError::internal_error(e.code))?;
            Ok(ResolvedTurnModel {
                provider_id: provider_id.unwrap_or_else(|| model.provider_id().to_owned()),
                effort: effort.unwrap_or_else(|| "default".into()),
                model,
            })
        })
    })
}

fn seed_live_catalog(data_home: &Path, model_loader: &Option<ModelLoader>) {
    // Freeze the same provider identity that the injected loader returns.
    let catalog = data_home.join("llm-providers.json");
    if model_loader.is_some() && !catalog.exists() {
        fs::create_dir_all(data_home).unwrap();
        fs::write(catalog,json!({"version":2,
            "channels":[{"id":"mock-provider","provider":"openai","channelId":"openai-compatible","authMethod":"api_key","apiKeyConfigured":true,"baseUrl":"http://127.0.0.1:1/v1"}],
            "models":[{"id":"mock-entry","model":"mock-gpt","groupId":"mock-provider","enabled":true,"apiKeyConfigured":true}]}).to_string()).unwrap();
    }
}

async fn spawn_live_server(
    data_home: &Path,
    model_loader: Option<ModelLoader>,
) -> (LiveTestClient, tokio::task::JoinHandle<std::io::Result<()>>) {
    let (client_stream, server_stream) = tokio::io::duplex(512 * 1024);
    let (server_read, server_write) = tokio::io::split(server_stream);
    let shutdown = CancellationToken::new();
    let mut config = CoreServerConfig::new("0.1.0-test", data_home.to_path_buf());
    config.reverse_request_timeout = Duration::from_secs(5);
    seed_live_catalog(data_home, &model_loader);
    config.model_loader = model_loader;
    let handle = tokio::spawn(serve_io(server_read, server_write, config, shutdown));
    let client = LiveTestClient::initialize(client_stream).await;
    (client, handle)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("unix epoch")
        .as_millis() as i64
}

fn lease_path(data_home: &Path, workspace_id: &str) -> PathBuf {
    data_home
        .join("project-runtime")
        .join(workspace_id)
        .join("host.lease")
}

fn yield_path(data_home: &Path, workspace_id: &str) -> PathBuf {
    data_home
        .join("project-runtime")
        .join(workspace_id)
        .join("host.yield")
}

#[cfg(unix)]
fn stat_token(meta: &fs::Metadata) -> String {
    use std::os::unix::fs::MetadataExt;
    let mtime_ns = i128::from(meta.mtime()) * 1_000_000_000 + i128::from(meta.mtime_nsec());
    let ctime_ns = i128::from(meta.ctime()) * 1_000_000_000 + i128::from(meta.ctime_nsec());
    format!(
        "{}:{}:{}:{}:{}",
        meta.dev(),
        meta.ino(),
        meta.len(),
        mtime_ns,
        ctime_ns
    )
}

#[tokio::test]
async fn host_configure_dormant_enable_status_and_graceful_shutdown() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let ws_dir = temp.path().join("ws-dormant");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws_dir).unwrap();

    let (mut client, handle) = spawn_live_server(&home, None).await;

    let status0 = client.call("project.bot.hostStatus", json!({})).await;
    assert_eq!(status0["ok"], true);
    assert_eq!(status0["enabled"], false);
    assert_eq!(status0["surface"], "desktop");
    assert_eq!(status0["ownedWorkspaces"], json!([]));

    let created = client
        .call(
            "project.bot.create",
            json!({
                "path": ws_dir,
                "name": "Dormant Bot",
                "startFamiliarize": false,
            }),
        )
        .await;
    assert_eq!(created["ok"], true);
    let ws_id = created["profile"]["workspaceId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(!lease_path(&home, &ws_id).exists());

    // Mutations must never acquire host.lease while host is dormant
    let offline_cancel = client
        .call(
            "project.bot.cancelSession",
            json!({
                "workspaceId": ws_id,
                "sessionId": "missing-session",
            }),
        )
        .await;
    assert_eq!(offline_cancel["ok"], false);
    assert_eq!(offline_cancel["code"], "HOST_OFFLINE");
    assert!(!lease_path(&home, &ws_id).exists());

    let configured = client
        .call(
            "project.bot.hostConfigure",
            json!({
                "enabled": true,
                "heartbeatIntervalMs": 60,
                "proactivity": "standard",
                "learnPreferences": true,
            }),
        )
        .await;
    assert_eq!(configured["ok"], true);
    assert_eq!(configured["enabled"], true);
    let owned = configured["ownedWorkspaces"].as_array().unwrap();
    assert!(owned.iter().any(|v| v.as_str() == Some(&ws_id)));

    let lease_file = lease_path(&home, &ws_id);
    assert!(lease_file.exists(), "host.lease should exist on enable");
    let lease_json: Value =
        serde_json::from_str(&fs::read_to_string(&lease_file).unwrap()).unwrap();
    assert_eq!(lease_json["surface"], "desktop");

    let status1 = client
        .call("project.bot.hostStatus", json!({ "workspaceId": ws_id }))
        .await;
    assert_eq!(status1["enabled"], true);
    assert_eq!(status1["recoveryStatus"][&ws_id]["status"], "ready");

    client.shutdown(handle).await;
    assert!(
        !lease_file.exists(),
        "graceful shutdown must release host.lease"
    );
}

#[tokio::test]
async fn create_familiarize_accept_readme_and_two_phase_delete() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let blank_dir = temp.path().join("blank-ws");
    let managed_dir = temp.path().join("managed-ws");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&blank_dir).unwrap();
    fs::create_dir_all(&managed_dir).unwrap();
    fs::write(managed_dir.join("README.md"), "# Existing repo\n").unwrap();

    let (endpoint, _rec, sse_stop) =
        spawn_mock_sse_queue(vec![sse_text_response("Familiarize complete")], "ok").await;
    let (mut client, handle) = spawn_live_server(&home, Some(make_test_loader(endpoint))).await;

    let cfg = client
        .call(
            "project.bot.hostConfigure",
            json!({ "enabled": true, "heartbeatIntervalMs": 60 }),
        )
        .await;
    assert_eq!(cfg["enabled"], true);

    let blank_created = client
        .call(
            "project.bot.create",
            json!({
                "path": blank_dir,
                "name": "Blank Bot",
                "startFamiliarize": true,
            }),
        )
        .await;
    assert_eq!(blank_created["ok"], true);
    assert_eq!(blank_created["familiarize"]["kind"], "blank");

    let managed_created = client
        .call(
            "project.bot.create",
            json!({
                "path": managed_dir,
                "name": "Managed Bot",
                "managed": true,
                "startFamiliarize": false,
            }),
        )
        .await;
    assert_eq!(managed_created["ok"], true);
    assert_eq!(managed_created["profile"]["managed"], true);
    assert!(managed_created["familiarize"].is_null());
    let ws_id = managed_created["profile"]["workspaceId"]
        .as_str()
        .unwrap()
        .to_owned();

    // acceptReadme fails before offer
    let no_offer = client
        .call("project.bot.acceptReadme", json!({ "workspaceId": ws_id }))
        .await;
    assert_eq!(no_offer["ok"], false);
    assert_eq!(no_offer["code"], "OFFER_MISSING");

    // Set offer then acceptReadme twice (second is idempotent reused=true)
    let profile_store = BotProfileStore::new(&home);
    let mut prof = profile_store.read(&ws_id).unwrap();
    prof.readme_offer = Some(json!({ "offered": true }));
    profile_store.save(prof).unwrap();

    let accepted = client
        .call("project.bot.acceptReadme", json!({ "workspaceId": ws_id }))
        .await;
    assert_eq!(accepted["ok"], true, "{accepted}");
    let reused = client
        .call("project.bot.acceptReadme", json!({ "workspaceId": ws_id }))
        .await;
    assert_eq!(reused["ok"], true, "{reused}");
    assert_eq!(reused["reused"], true);

    // startFamiliarize while acceptReadme's dormant in-place write session holds the directory lease
    // must be rejected by ADR 164 canonical path RW lease protection, then succeed once released.
    let readme_sid = accepted["sessionId"]
        .as_str()
        .or_else(|| accepted["profile"]["readmeOffer"]["sessionId"].as_str())
        .unwrap()
        .to_owned();
    let fam_locked = client
        .call(
            "project.bot.startFamiliarize",
            json!({ "workspaceId": ws_id }),
        )
        .await;
    assert_eq!(fam_locked["ok"], false, "{fam_locked}");
    assert_eq!(fam_locked["code"], "WORKSPACE_WRITE_LOCKED", "{fam_locked}");
    let readme_cancelled = client
        .call(
            "project.bot.cancelSession",
            json!({
                "workspaceId": ws_id,
                "sessionId": readme_sid,
                "reason": "release write lease before familiarize",
            }),
        )
        .await;
    assert_eq!(readme_cancelled["ok"], true, "{readme_cancelled}");

    // startFamiliarize on non-empty workspace spawns research session
    let fam = client
        .call(
            "project.bot.startFamiliarize",
            json!({ "workspaceId": ws_id }),
        )
        .await;
    assert_eq!(fam["ok"], true, "{fam}");
    assert_eq!(fam["kind"], "research");
    assert!(fam["sessionId"].as_str().is_some_and(|s| !s.is_empty()));

    // 2-phase delete on managed bot
    let need_confirm = client
        .call(
            "project.bot.delete",
            json!({
                "workspaceId": ws_id,
                "phase": "prepare",
                "confirmManaged": false,
            }),
        )
        .await;
    assert_eq!(need_confirm["ok"], false);
    assert_eq!(need_confirm["code"], "CONFIRM_REQUIRED");

    let prepared = client
        .call(
            "project.bot.delete",
            json!({
                "workspaceId": ws_id,
                "phase": "prepare",
                "confirmManaged": true,
            }),
        )
        .await;
    assert_eq!(prepared["ok"], true);
    assert_eq!(prepared["archived"], true);
    assert!(!lease_path(&home, &ws_id).exists());

    let finalized = client
        .call(
            "project.bot.delete",
            json!({
                "workspaceId": ws_id,
                "phase": "finalize",
                "folderRemoved": true,
            }),
        )
        .await;
    assert_eq!(finalized["ok"], true);
    assert!(
        profile_store
            .read(&ws_id)
            .unwrap()
            .deletion_cleanup
            .is_none()
    );

    let changed = client
        .wait_for_notification(Duration::from_secs(3), "project.bot.changed", |n| {
            n["method"] == "project.bot.changed"
                && n["params"]["workspaceIds"]
                    .as_array()
                    .is_some_and(|arr| arr.iter().any(|w| w.as_str() == Some(&ws_id)))
        })
        .await;
    assert_eq!(changed["method"], "project.bot.changed");

    sse_stop.cancel();
    client.shutdown(handle).await;
}

#[tokio::test]
async fn live_submit_input_emits_push_events_and_commits_agent_reply() {
    check_live_foreground_reply(sse_text_response("Mock bot reply: hello user!")).await;
}
#[tokio::test]
async fn live_submit_input_seals_post_reply_and_closes_the_native_tool() {
    check_live_foreground_reply(sse_tool_call_response(
        "rich-reply",
        "post_reply",
        r#"{"text":"Mock bot reply: hello user!"}"#,
    ))
    .await;
}
async fn check_live_foreground_reply(response: String) {
    let rich = response.contains("post_reply");
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let ws_dir = temp.path().join("ws-live");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws_dir).unwrap();

    let (endpoint, _rec, sse_stop) = spawn_mock_sse_queue(vec![response], "fallback").await;
    let (mut client, handle) = spawn_live_server(&home, Some(make_test_loader(endpoint))).await;

    client
        .call(
            "project.bot.hostConfigure",
            json!({ "enabled": true, "heartbeatIntervalMs": 60 }),
        )
        .await;
    let created = client
        .call(
            "project.bot.create",
            json!({
                "path": ws_dir,
                "name": "Reply Bot",
                "startFamiliarize": false,
            }),
        )
        .await;
    let ws_id = created["profile"]["workspaceId"]
        .as_str()
        .unwrap()
        .to_owned();

    let sub = client
        .call(
            "project.bot.submitInput",
            json!({
                "workspaceId": ws_id,
                "inputId": "inp-live-1",
                "text": "Hello Bot",
                "surface": "desktop",
            }),
        )
        .await;
    assert_eq!(sub["ok"], true, "{sub}");
    assert_eq!(sub["delivery"], "queued");

    client
        .wait_for_notification(Duration::from_secs(5), "project.bot.activity", |n| {
            n["method"] == "project.bot.activity" && n["params"]["workspaceId"] == ws_id
        })
        .await;
    client
        .wait_for_notification(
            Duration::from_secs(5),
            "project.bot.conversationChanged",
            |n| {
                n["method"] == "project.bot.conversationChanged"
                    && n["params"]["workspaceId"] == ws_id
            },
        )
        .await;
    client
        .wait_for_notification(Duration::from_secs(5), "project.bot.changed", |n| {
            n["method"] == "project.bot.changed"
                && n["params"]["workspaceIds"]
                    .as_array()
                    .is_some_and(|arr| arr.iter().any(|w| w.as_str() == Some(&ws_id)))
        })
        .await;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let res = client
            .call(
                "project.bot.readConversation",
                json!({ "workspaceId": ws_id }),
            )
            .await;
        let msgs = res["messages"].as_array().cloned().unwrap_or_default();
        let has_user = msgs
            .iter()
            .any(|m| m["role"] == "user" && m["content"] == "Hello Bot");
        let has_reply = msgs.iter().any(|m| {
            m["role"] == "assistant"
                && m["kind"] == "agent_reply"
                && msgs.iter().any(|input| {
                    input["inputId"] == "inp-live-1"
                        && input["id"].is_string()
                        && m["replyTo"] == json!([input["id"]])
                })
                && m["fallback"] == false
                && m["content"]
                    .as_str()
                    .is_some_and(|c| c.contains("Mock bot reply: hello user!"))
        });
        if has_user && has_reply {
            let l = res["logicalConversationId"].as_str().unwrap();
            let k = peer_store::matter::v10::MatterKernelV10::open_live(&home).unwrap();
            let bot = peer_project_agent::BotProfileStore::new(&home)
                .read(&ws_id)
                .unwrap()
                .registration_id
                .unwrap();
            let snap = k
                .read_bot_projection_snapshot(&ws_id, &bot, l, None, 32)
                .unwrap();
            if snap.attempts[0].state != "answered" {
                assert_eq!(snap.attempts[0].state, "running");
                assert!(tokio::time::Instant::now() < deadline);
                tokio::time::sleep(Duration::from_millis(20)).await;
                continue;
            }
            let db = rusqlite::Connection::open_with_flags(
                home.join(peer_store::matter::MATTER_DATABASE),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            let (closed,proof,evidence):(i64,i64,Option<String>)=db.query_row("SELECT count(*), (SELECT count(*) FROM foreground_execution_records WHERE record_id LIKE 'terminal:%'),r.record_json->>'$.nativeClosure.evidence'
             FROM foreground_execution_state s JOIN turn_attempts a USING(attempt_id)
             JOIN foreground_execution_records r ON r.turn_id=s.turn_id AND r.record_id=s.turn_id
             WHERE s.logical_conversation_id=? AND s.phase='closed' AND a.state='answered' AND a.lease_owner IS NULL AND a.lease_until IS NULL
             AND r.record_json->>'$.nativeClosure.run.stop.handlesEnded'=1",[l],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
            assert_eq!(closed, 1);
            assert_eq!(proof, i64::from(rich));
            assert_eq!(
                evidence.is_some_and(|v| v.starts_with("tool-result://")),
                rich
            );
            assert!(!res.to_string().contains("nativeClosure"));
            assert!(
                !home
                    .join("conversations")
                    .join(format!("{l}.jsonl"))
                    .exists()
            );
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for assistant reply in conversation: {res}"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    sse_stop.cancel();
    client.shutdown(handle).await;
}

#[tokio::test]
async fn yielded_response_resumes_automatically_and_original_turn_id_stops_it() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let (resumed_tx, resumed_rx) = tokio::sync::oneshot::channel();
    let (disconnected_tx, disconnected_rx) = tokio::sync::oneshot::channel();
    let req_count = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&req_count);
    let mock = tokio::spawn(async move {
        let mut resumed = Some((resumed_tx, disconnected_tx));
        loop {
            let (mut socket, _, request) = accept_foreground_model_request(&listener).await;
            let idx = count.fetch_add(1, Ordering::SeqCst);
            if idx < 14 {
                write_sse_reply(
                    &mut socket,
                    &sse_tool_call_response(
                        &format!("rpc-yield-{idx}"),
                        "list_files",
                        &json!({"path":format!("round-{idx}")}).to_string(),
                    ),
                )
                .await;
            } else if let Some((resumed, disconnected)) = resumed.take() {
                resumed.send(request).unwrap();
                // Do not send a result: stopResponse must abort the live request,
                // not wait for the model to finish before settling the activity.
                let _ = socket.read(&mut [0_u8; 1]).await;
                disconnected.send(()).unwrap();
            } else {
                write_sse_reply(&mut socket, &sse_text_response("Unexpected extra reply")).await;
            }
        }
    });

    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let ws_dir = temp.path().join("ws-yield");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws_dir).unwrap();
    for index in 0..14 {
        fs::create_dir(ws_dir.join(format!("round-{index}"))).unwrap();
    }
    let (mut client, handle) = spawn_live_server(&home, Some(make_test_loader(endpoint))).await;
    client
        .call(
            "project.bot.hostConfigure",
            json!({"enabled": true, "heartbeatIntervalMs": 60}),
        )
        .await;
    let created = client
        .call(
            "project.bot.create",
            json!({
                "path": ws_dir, "name": "Yield Bot", "startFamiliarize": false,
            }),
        )
        .await;
    let ws_id = created["profile"]["workspaceId"].as_str().unwrap();
    let submitted = client
        .call(
            "project.bot.submitInput",
            json!({
                "workspaceId": ws_id, "inputId": "rpc-yield", "text": "Inspect this project",
            }),
        )
        .await;
    assert_eq!(submitted["ok"], true);
    let first = client
        .wait_for_notification(Duration::from_secs(5), "first slice activity", |n| {
            n["method"] == "project.bot.activity"
                && n["params"]["workspaceId"] == ws_id
                && n["params"]["activity"]["turnId"].is_string()
        })
        .await;
    let first_id = first["params"]["activity"]["turnId"].as_str().unwrap();
    // The first slice performs fourteen actual tool round trips before yielding.
    let request = tokio::time::timeout(Duration::from_secs(20), resumed_rx)
        .await
        .unwrap_or_else(|_| {
            panic!(
                "next slice must send a request without a second client action; observed {} requests",
                req_count.load(Ordering::SeqCst)
            )
        })
        .unwrap();
    assert!(
        request["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| { m["role"] == "tool" && m["tool_call_id"] == "rpc-yield-13" })
    );
    let resumed = client
        .call("project.bot.hostStatus", json!({"workspaceId": ws_id}))
        .await;
    let activity = &resumed["activities"][ws_id];
    let resumed_id = activity["turnId"].as_str().unwrap();
    assert_ne!(resumed_id, first_id);
    assert!(activity["finishedAt"].is_null());
    assert_eq!(activity["priorWorkTrace"]["previousTurnId"], first_id);
    assert_eq!(activity["priorWorkTrace"]["summary"]["steps"], 14);
    assert_eq!(
        activity["priorWorkTrace"]["startedAt"],
        first["params"]["activity"]["startedAt"]
    );
    let stop = client
        .call(
            "project.bot.stopResponse",
            json!({
                "workspaceId": ws_id, "turnId": first_id,
            }),
        )
        .await;
    assert_eq!(stop["ok"], true, "{stop}");
    tokio::time::timeout(Duration::from_secs(5), disconnected_rx)
        .await
        .expect("stop must disconnect the outstanding model request")
        .unwrap();
    client
        .wait_for_notification(Duration::from_secs(5), "resumed slice stops", |n| {
            n["method"] == "project.bot.activity"
                && n["params"]["workspaceId"] == ws_id
                && n["params"]["activity"]["turnId"] == resumed_id
                && n["params"]["activity"]["phase"] == "stopped"
                && n["params"]["activity"]["finishedAt"].is_string()
        })
        .await;
    let conv = client
        .call(
            "project.bot.readConversation",
            json!({"workspaceId": ws_id}),
        )
        .await;
    assert!(
        !conv["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["kind"] == "agent_reply")
    );
    let db = rusqlite::Connection::open_with_flags(
        home.join(peer_store::matter::MATTER_DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let (status,original,current,closed):(String,String,String,usize)=db.query_row(
            "SELECT a.state,s.original_turn_id,a.model_turn_id,(SELECT count(*) FROM foreground_execution_state r WHERE r.attempt_id=a.attempt_id AND r.phase='closed')
            FROM turn_attempts a JOIN foreground_slices s USING(attempt_id) WHERE a.input_id='rpc-yield'",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
        assert_eq!(original, first_id);
        assert_eq!(current, resumed_id);
        if status == "cancelled" {
            assert_eq!(closed, 2);
            break;
        }
        assert_eq!(status, "running");
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    drop(db);
    client.shutdown(handle).await;
    assert_eq!(req_count.load(Ordering::SeqCst), 15);
    mock.abort();
}

// ADR 167 D2. Assert the actual Chat wire boundary before the scripted
// provider matches the original user text. A standalone delta is legal only
// after a tool result. No earlier message may carry this turn's overlay.
fn turn_overlay(body: &Value) -> &str {
    let rows = body["messages"].as_array().unwrap();
    let last = rows.last().unwrap();
    assert_eq!(last["role"], "user");
    assert_eq!(
        body["messages"]
            .to_string()
            .matches("<state-delta>")
            .count(),
        1
    );
    let (input, overlay) = last["content"]
        .as_str()
        .unwrap()
        .split_once("<state-delta>\n")
        .unwrap();
    if input.is_empty() {
        assert_eq!(rows[rows.len() - 2]["role"], "tool");
    } else {
        assert!(input.ends_with("\n\n"));
    }
    overlay.strip_suffix("\n</state-delta>").unwrap()
}

fn original_user_inputs(body: &Value) -> Vec<&str> {
    turn_overlay(body);
    let rows = body["messages"].as_array().unwrap();
    rows.iter()
        .enumerate()
        .filter_map(|(i, message)| {
            if message["role"] != "user" {
                return None;
            }
            let text = message["content"].as_str().unwrap();
            if i + 1 < rows.len() {
                return Some(text);
            }
            if text.starts_with("<state-delta>") {
                return None;
            }
            Some(text.split_once("\n\n<state-delta>").unwrap().0)
        })
        .collect()
}

#[tokio::test]
async fn queued_followups_run_after_failed_or_stopped_head_without_heartbeat() {
    for stop in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!(
            "http://{}/v1/chat/completions",
            listener.local_addr().unwrap()
        );
        let (requested, first_request) = tokio::sync::oneshot::channel();
        let mock = tokio::spawn(async move {
            let user_messages = |request: String| {
                let body: Value =
                    serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
                original_user_inputs(&body)
                    .into_iter()
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            };
            let (mut first, _) = listener.accept().await.unwrap();
            let head = user_messages(read_http_request(&mut first).await);
            assert_eq!(head.last().map(String::as_str), Some("Start a task"));
            assert!(
                !head
                    .iter()
                    .any(|message| message == "?" || message == "啥情况?")
            );
            requested.send(()).unwrap();
            if stop {
                let _ = first.read(&mut [0_u8; 1]).await;
            } else {
                let body = r#"{"error":{"message":"Rejected only the first input"}}"#;
                first.write_all(format!(
                    "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                ).as_bytes()).await.unwrap();
            }
            drop(first);
            for (input, reply) in [
                ("?", "First follow-up answered"),
                ("啥情况?", "Second follow-up answered"),
            ] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let history = user_messages(read_http_request(&mut stream).await);
                assert_eq!(history.last().map(String::as_str), Some(input));
                if input == "?" {
                    assert!(!history.iter().any(|message| message == "啥情况?"));
                }
                write_sse_reply(&mut stream, &sse_text_response(reply)).await;
            }
        });
        let home = TempDir::new().unwrap();
        let workspace = TempDir::new().unwrap();
        let (mut client, server) =
            spawn_live_server(home.path(), Some(make_test_loader(endpoint))).await;
        client
            .call("project.bot.hostConfigure", json!({"enabled": false}))
            .await;
        let created = client
            .call(
                "project.bot.create",
                json!({
                    "path": workspace.path(), "name": "Queue Bot", "startFamiliarize": false
                }),
            )
            .await;
        let ws = created["profile"]["workspaceId"].as_str().unwrap();
        for (id, text) in [
            ("head", "Start a task"),
            ("first-followup", "?"),
            ("second-followup", "啥情况?"),
        ] {
            let result = client
                .call(
                    "project.bot.submitInput",
                    json!({
                        "workspaceId": ws, "inputId": id, "text": text
                    }),
                )
                .await;
            assert_eq!(result["ok"], true, "{result}");
        }
        client
            .call(
                "project.bot.hostConfigure",
                json!({
                    "enabled": true, "heartbeatIntervalMs": 60_000
                }),
            )
            .await;
        tokio::time::timeout(Duration::from_secs(5), first_request)
            .await
            .unwrap()
            .unwrap();
        if stop {
            let activity = client
                .wait_for_notification(Duration::from_secs(5), "active head", |n| {
                    n["method"] == "project.bot.activity"
                        && n["params"]["activity"]["replyTo"]
                            == json!([anchor(home.path(), ws, "head")])
                })
                .await;
            let result = client
                .call(
                    "project.bot.stopResponse",
                    json!({
                        "workspaceId": ws, "turnId": activity["params"]["activity"]["turnId"]
                    }),
                )
                .await;
            assert_eq!(result["ok"], true, "{result}");
        }
        let messages = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let page = client
                    .call("project.bot.readConversation", json!({"workspaceId": ws}))
                    .await;
                // A read can see a transient conversation commit in progress.
                // The regression requires two durable replies within one wake.
                if let Some(messages) = page["messages"].as_array()
                    && messages
                        .iter()
                        .filter(|m| m["kind"] == "agent_reply")
                        .count()
                        >= 2
                {
                    break messages.clone();
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("settling the head must immediately dispatch already-delivered follow-ups");
        let replies: Vec<_> = messages
            .iter()
            .filter(|m| m["kind"] == "agent_reply")
            .collect();
        assert_eq!(
            replies[0]["replyTo"],
            json!([anchor(home.path(), ws, "first-followup")])
        );
        assert_eq!(
            replies[1]["replyTo"],
            json!([anchor(home.path(), ws, "second-followup")])
        );
        let card = if stop {
            "agent_stopped"
        } else {
            "agent_unavailable"
        };
        assert_eq!(messages.iter().filter(|m| m["card"] == card).count(), 1);
        mock.await.unwrap();
        client.shutdown(server).await;
    }
}

#[tokio::test]
async fn stop_response_aborts_slow_turn_and_retry_completes() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let endpoint = format!("http://{addr}/v1/chat/completions");
    let req_count = Arc::new(AtomicUsize::new(0));
    let first_seen = Arc::new(Notify::new());
    let sse_stop = CancellationToken::new();

    {
        let req_count_srv = Arc::clone(&req_count);
        let first_seen_srv = Arc::clone(&first_seen);
        let stop_srv = sse_stop.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = stop_srv.cancelled() => break,
                    accepted = listener.accept() => {
                        let Ok((mut socket, _)) = accepted else { break; };
                        let n = req_count_srv.fetch_add(1, Ordering::SeqCst);
                        let notify = Arc::clone(&first_seen_srv);
                        let stop_conn = stop_srv.clone();
                        tokio::spawn(async move {
                            let _ = read_http_request(&mut socket).await;
                            if n == 0 {
                                notify.notify_one();
                                // Hold connection open until cancelled/shutdown
                                tokio::select! {
                                    _ = stop_conn.cancelled() => {}
                                    _ = tokio::time::sleep(Duration::from_secs(10)) => {}
                                }
                            } else {
                                write_sse_reply(
                                    &mut socket,
                                    &sse_text_response("Recovered reply after retry"),
                                )
                                .await;
                            }
                        });
                    }
                }
            }
        });
    }

    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let ws_dir = temp.path().join("ws-stop-retry");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws_dir).unwrap();

    let (mut client, handle) = spawn_live_server(&home, Some(make_test_loader(endpoint))).await;
    client
        .call(
            "project.bot.hostConfigure",
            json!({ "enabled": true, "heartbeatIntervalMs": 60 }),
        )
        .await;
    let created = client
        .call(
            "project.bot.create",
            json!({ "path": ws_dir, "name": "Stop Bot", "startFamiliarize": false }),
        )
        .await;
    let ws_id = created["profile"]["workspaceId"]
        .as_str()
        .unwrap()
        .to_owned();

    client
        .call(
            "project.bot.submitInput",
            json!({
                "workspaceId": ws_id,
                "inputId": "inp-stop-1",
                "text": "Run slow turn",
            }),
        )
        .await;

    let act = client
        .wait_for_notification(Duration::from_secs(5), "thinking activity", |n| {
            n["method"] == "project.bot.activity"
                && n["params"]["workspaceId"] == ws_id
                && n["params"]["activity"]["turnId"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty())
        })
        .await;
    let turn_id = act["params"]["activity"]["turnId"]
        .as_str()
        .unwrap()
        .to_owned();
    tokio::time::timeout(Duration::from_secs(5), first_seen.notified())
        .await
        .expect("first SSE request should arrive");

    let stop_res = client
        .call(
            "project.bot.stopResponse",
            json!({ "workspaceId": ws_id, "turnId": turn_id }),
        )
        .await;
    assert_eq!(stop_res["ok"], true, "stopResponse failed: {stop_res}");
    assert_eq!(stop_res["stopping"], true);

    // Activity can become idle before the private terminal record has been committed.
    let db = rusqlite::Connection::open_with_flags(
        home.join(peer_store::matter::MATTER_DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let (state,n):(String,i64)=db.query_row("SELECT state,(SELECT count(*) FROM foreground_user_stops s WHERE s.attempt_id=a.attempt_id AND s.turn_id=a.model_turn_id) FROM turn_attempts a WHERE a.model_turn_id=?",[&turn_id],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
        if state == "cancelled" {
            assert_eq!(n, 1);
            break;
        }
        assert_eq!(state, "running");
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    drop(db);

    let ret = client
        .call(
            "project.bot.retry",
            json!({ "workspaceId": ws_id, "turnId": turn_id }),
        )
        .await;
    assert_eq!(ret["ok"], true, "retry failed: {ret}");
    assert_eq!(
        ret["requeued"], 1,
        "retry did not requeue stopped input: {ret}"
    );

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let conv = client
            .call(
                "project.bot.readConversation",
                json!({ "workspaceId": ws_id }),
            )
            .await;
        let msgs = conv["messages"].as_array().cloned().unwrap_or_default();
        if msgs.iter().any(|m| {
            m["role"] == "assistant"
                && m["content"]
                    .as_str()
                    .is_some_and(|c| c.contains("Recovered reply after retry"))
        }) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for retried assistant reply: {conv}"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    sse_stop.cancel();
    client.shutdown(handle).await;
}

#[tokio::test]
async fn cancel_resume_confirm_result_and_handoff_answer() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let ws_dir = temp.path().join("ws-sessions");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws_dir).unwrap();
    // Initialize a Git repo so s2 can run in an isolated managed worktree concurrently
    // with s1's in-place write session without violating ADR 164's single-writer path lease.
    for args in [
        &["init", "-b", "main"][..],
        &["config", "user.name", "Peer Fixture"][..],
        &["config", "user.email", "fixture@peer.local"][..],
    ] {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&ws_dir)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}");
    }
    fs::write(ws_dir.join("README.md"), "# SessionBot\n").unwrap();
    for args in [&["add", "README.md"][..], &["commit", "-qm", "init"][..]] {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&ws_dir)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}");
    }

    // Seed workspace, question, sessions & review token before enabling host
    let seed_host =
        NativeProjectHost::new_for_surface(&home, HostSurface::Desktop, "0.1.0-test", None)
            .unwrap();
    let (entry, mut profile) = seed_host
        .bind_workspace(&ws_dir, Some("SessionBot"))
        .unwrap();
    let ws_id = entry.workspace_id;
    let conv_id = seed_host.logical_main(&profile).unwrap();
    profile.acceptance_policy = Some("confirm".to_owned());
    BotProfileStore::new(&home).save(profile).unwrap();

    let policy_store = PolicyStore::new(&home);
    let ts = peer_project_agent::now_iso();
    policy_store
        .initialize(LocalAccessLevel::FullLocal, &ts, None)
        .unwrap();
    let pol = policy_store.read_or_register(&ws_id, &ts).unwrap();
    policy_store
        .update_existing(
            &ws_id,
            pol.revision,
            LocalAccessLevel::FullLocal,
            &peer_project_agent::now_iso(),
        )
        .unwrap();

    seed_live_catalog(&home, &Some(make_test_loader(String::new())));
    let question = logical_fixture::seed_reply(
        &seed_host,
        &ws_id,
        "seed-inp-1",
        "Run tasks",
        json!({
            "role":"assistant","kind":"agent_reply","content":"Pick an option?",
            "question":{"prompt":"Pick an option?","options":["A","B"]}
        }),
    );
    seed_host.ensure_lease(&ws_id).unwrap();
    // Session 1: manual completion review -> confirm -> worker finishes -> result acceptance
    let s1 = seed_host
        .supervisor()
        .spawn_session(
            SpawnSessionRequest {
                workspace_id: ws_id.clone(),
                workspace_path: ws_dir.clone(),
                parent_conversation_id: conv_id.clone(),
                anchor_message_ids: vec![logical_fixture::admitted_anchor(
                    &home,
                    &conv_id,
                    "seed-inp-1",
                )],
                input_id: "seed-inp-1".into(),
                surface: "desktop".into(),
                title: "Manual Review Session".into(),
                brief: "Finish manual task".into(),
                kind: "implement".into(),
                read_only: false,
                resource_tags: Vec::new(),
                required_capabilities: vec!["local.file.write".into()],
                success_criteria: vec![SpawnCriterion {
                    id: Some("m1".into()),
                    kind: "manual".into(),
                    description: "Manual review".into(),
                    command: None,
                    path: None,
                    expect: None,
                }],
                priority: "normal".into(),
                depends_on: vec![],
                supersedes: None,
                objective_id: None,
                isolation: "none".into(),
                target_repo: None,
                base_ref: None,
                runtime_spec: None,
                worker_model_selection: json!({}),
            },
            true,
        )
        .unwrap();
    seed_host
        .conversations()
        .append_message_idempotent(
            &s1.session_id,
            &json!({
                "id": "rep-s1",
                "role": "assistant",
                "content": "Manual task draft complete",
                "createdAt": "2026-11-22T01:02:00.000Z",
            }),
            "2026-11-22T01:02:00.000Z",
            None,
        )
        .unwrap();
    let mut plan1 = seed_host.supervisor().read_plan(&s1.plan_id).unwrap();
    plan1["delegationOrigin"]["phase"] = json!("running");
    plan1["runner"] = json!({
        "enabled": true,
        "status": "blocked",
        "blockedReason": "manual_dod_confirmation_required",
    });
    seed_host.supervisor().save_plan_json(&plan1).unwrap();
    let child_msgs = seed_host
        .conversations()
        .read_committed(&s1.conversation_id, None, 4 * 1024 * 1024)
        .map(|s| s.history.messages)
        .unwrap_or_default();
    let report = build_session_report(&plan1, &s1.session_id, "executing", &child_msgs);
    let review = project_completion_review_for_plan(&plan1, &report).unwrap();
    let review_token = review["reviewToken"].as_str().unwrap().to_owned();

    // Session 2: paused session for cancelSession & resumeSession
    let s2 = seed_host
        .supervisor()
        .spawn_session(
            SpawnSessionRequest {
                workspace_id: ws_id.clone(),
                workspace_path: ws_dir.clone(),
                parent_conversation_id: conv_id.clone(),
                anchor_message_ids: vec![logical_fixture::admitted_anchor(
                    &home,
                    &conv_id,
                    "seed-inp-1",
                )],
                input_id: "seed-inp-1".into(),
                surface: "desktop".into(),
                title: "Cancel Resume Session".into(),
                brief: "Paused then resumed".into(),
                kind: "implement".into(),
                read_only: false,
                resource_tags: Vec::new(),
                required_capabilities: vec![],
                success_criteria: vec![SpawnCriterion {
                    id: Some("m2".into()),
                    kind: "manual".into(),
                    description: "Manual criterion".into(),
                    command: None,
                    path: None,
                    expect: None,
                }],
                priority: "normal".into(),
                depends_on: vec![],
                supersedes: None,
                objective_id: None,
                isolation: "worktree".into(),
                target_repo: None,
                base_ref: None,
                runtime_spec: None,
                worker_model_selection: json!({}),
            },
            true,
        )
        .unwrap();
    seed_host
        .supervisor()
        .control_session(&ws_id, &s2.session_id, "pause", "user_pause", true)
        .unwrap();
    seed_host.release_all_leases();
    drop(seed_host);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let sse_stop = CancellationToken::new();
    {
        let stop_srv = sse_stop.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = stop_srv.cancelled() => break,
                    accepted = listener.accept() => {
                        let Ok((mut socket, _)) = accepted else { break; };
                        tokio::spawn(async move {
                            let req_text = read_http_request(&mut socket).await;
                            let body_str = req_text.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
                            let has_tool_result = body_str.contains(r#""role":"tool""#)
                                || body_str.contains(r#""role": "tool""#);
                            let sse = if !has_tool_result
                                && body_str.contains("Delegated Task: Manual Review Session")
                            {
                                sse_tool_call_response(
                                    "tc-s1-write",
                                    "write_file",
                                    r#"{"path":"manual_work.txt","content":"manual work done\n"}"#,
                                )
                            } else {
                                sse_text_response("Worker s1 completed after confirmation")
                            };
                            write_sse_reply(&mut socket, &sse).await;
                        });
                    }
                }
            }
        });
    }
    let (mut client, handle) = spawn_live_server(&home, Some(make_test_loader(endpoint))).await;

    client
        .call(
            "project.bot.hostConfigure",
            json!({ "enabled": true, "heartbeatIntervalMs": 60 }),
        )
        .await;

    // 1. Question answer guard over submitInput while q-1 is still active
    let ans_ok = client
        .call(
            "project.bot.submitInput",
            json!({
                "workspaceId": ws_id,
                "inputId": "ans-q1-1",
                "text": "A",
                "answerTo": format!("card:question:reply:{question}"),
            }),
        )
        .await;
    assert_eq!(ans_ok["ok"], true, "ans_ok failed: {ans_ok}");
    let ans_closed = client
        .call(
            "project.bot.submitInput",
            json!({
                "workspaceId": ws_id,
                "inputId": "ans-q1-2",
                "text": "B",
                "answerTo": format!("card:question:reply:{question}"),
            }),
        )
        .await;
    assert_eq!(ans_closed["ok"], false);
    assert_eq!(ans_closed["code"], "QUESTION_CLOSED");

    // 2. resumeSession with requestId idempotency (from paused -> queued), then cancelSession
    let res1 = client
        .call(
            "project.bot.resumeSession",
            json!({
                "workspaceId": ws_id,
                "sessionId": s2.session_id,
                "requestId": "req-idem-1",
            }),
        )
        .await;
    assert_eq!(res1["ok"], true, "resumeSession failed: {res1}");
    let res_idem = client
        .call(
            "project.bot.resumeSession",
            json!({
                "workspaceId": ws_id,
                "sessionId": s2.session_id,
                "requestId": "req-idem-1",
            }),
        )
        .await;
    assert_eq!(res_idem["ok"], true);
    assert_eq!(res_idem["session"]["sessionId"], s2.session_id);

    let cancelled = client
        .call(
            "project.bot.cancelSession",
            json!({
                "workspaceId": ws_id,
                "sessionId": s2.session_id,
                "reason": "test_cancel",
            }),
        )
        .await;
    assert_eq!(cancelled["ok"], true, "cancelSession failed: {cancelled}");
    assert_eq!(cancelled["session"]["status"], "cancelled");

    // 3. confirmResult manual_completion wrong token -> fail; valid reviewToken -> ok
    let bad_confirm = client
        .call(
            "project.bot.confirmResult",
            json!({
                "workspaceId": ws_id,
                "sessionId": s1.session_id,
                "stage": "manual_completion",
                "reviewToken": "wrong-token",
            }),
        )
        .await;
    assert_eq!(bad_confirm["ok"], false);

    let manual_ok = client
        .call(
            "project.bot.confirmResult",
            json!({
                "workspaceId": ws_id,
                "sessionId": s1.session_id,
                "stage": "manual_completion",
                "reviewToken": review_token,
            }),
        )
        .await;
    assert_eq!(manual_ok["ok"], true, "manual confirm failed: {manual_ok}");

    // The resumed Worker must dispatch the write and finish before acceptance.
    // Bound the full wait, including RPC reads, without treating it as a latency test.
    let mut last_session = Value::Null;
    tokio::time::timeout(Duration::from_secs(45), async {
        loop {
            last_session = client
                .call(
                    "project.bot.getSession",
                    json!({ "workspaceId": ws_id, "sessionId": s1.session_id, "detail": "report" }),
                )
                .await;
            let session = &last_session["session"];
            assert!(
                !matches!(session["status"].as_str(), Some("failed" | "cancelled")),
                "manual review worker stopped before completion: {last_session}"
            );
            if matches!(
                session["status"].as_str(),
                Some("completed" | "result_ready")
            ) && session["origin"]["phase"] == "completed"
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for s1 to complete: {last_session}"));
    assert_eq!(
        fs::read_to_string(ws_dir.join("manual_work.txt")).unwrap(),
        "manual work done\n"
    );

    let accepted = client
        .call(
            "project.bot.confirmResult",
            json!({
                "workspaceId": ws_id,
                "sessionId": s1.session_id,
                "stage": "result_acceptance",
            }),
        )
        .await;
    assert_eq!(accepted["ok"], true, "result_acceptance failed: {accepted}");
    assert!(accepted["decision"]["acceptedBy"].is_string());

    sse_stop.cancel();
    client.shutdown(handle).await;
}

#[tokio::test]
async fn decide_approval_stale_image_scope_and_replay() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let ws_dir = temp.path().join("ws-image-approvals");
    fs::create_dir_all(&ws_dir).unwrap();
    let host = NativeProjectHost::new_for_surface(&home, HostSurface::Desktop, "0.1.0-test", None)
        .unwrap();
    let (entry, profile) = host.bind_workspace(&ws_dir, Some("Image Bot")).unwrap();
    let ws_id = entry.workspace_id;
    let conv_id = profile.agent_conversation_id.unwrap();
    let at = peer_project_agent::now_iso();
    let policies = PolicyStore::new(&home);
    policies
        .initialize(LocalAccessLevel::AskBeforeLocal, &at, None)
        .unwrap();
    let policy = policies.read_or_register(&ws_id, &at).unwrap();
    let stamp = format!("bot:{ws_id}:{conv_id}:{}", policy.revision);
    let image = ws_dir.join("shot.png");
    let scope = json!({"capabilityId": "local.image.read", "action": "read_image_for_model",
        "path": image, "workspacePath": ws_dir, "fileIdentity": {"dev": 1, "ino": 2,
        "size": 123, "mtimeMs": 4.125, "ctimeMs": 5.125}});
    let row = |id, capability, state| {
        json!({"approvalId": id, "workspaceId": ws_id,
        "conversationId": conv_id, "capabilityId": capability, "state": state,
        "summary": "permission fixture", "policyRevision": stamp, "createdAt": at,
        "argsDigest": javascript_json_digest(&json!({"path": image, "fileIdentity": scope["fileIdentity"]})).unwrap()})
    };
    let other = row("other", "local.file.write", "open");
    let mut rows = vec![other.clone(), row("ordinary", "local.file.write", "stale")];
    for (id, state) in [
        ("task", "stale"),
        ("once", "stale"),
        ("missing", "stale"),
        ("invalid", "stale"),
        ("reject", "stale"),
        ("cancel", "stale"),
        ("expired", "stale"),
        ("drifted", "stale"),
        ("open-task", "open"),
        ("open-reject", "open"),
    ] {
        let mut image_row = row(id, "local.image.read", state);
        if id != "missing" {
            image_row["imageReadScope"] = scope.clone();
        }
        if id == "invalid" {
            image_row["imageReadScope"]["fileIdentity"]["ctimeMs"] = Value::Null;
        }
        if id == "expired" {
            image_row["deadlineAt"] = json!("2020-01-01T00:00:00.000Z");
        }
        if id == "drifted" {
            image_row["policyRevision"] = json!(format!("bot:{ws_id}:{conv_id}:0"));
        }
        rows.push(image_row);
    }
    let dir = home.join("project-runtime").join(&ws_id);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("approvals.jsonl"),
        rows.iter()
            .map(|row| format!("{row}\n"))
            .collect::<String>(),
    )
    .unwrap();

    let (mut client, handle) = spawn_live_server(&home, None).await;
    let params = |id, decision, duration| {
        json!({"workspaceId": ws_id, "approvalId": id,
        "decision": decision, "duration": duration})
    };
    let method = "project.bot.decideApproval";
    let mut request = params("task", "approve", "task");
    // Neither capability nor scope from IPC may substitute the durable request.
    request["capabilityId"] = json!("local.file.write");
    request["imageReadScope"] = json!({"path": "/spoofed.png"});
    let before = now_ms();
    let approved = client.call(method, request.clone()).await;
    assert_eq!(approved["ok"], true, "{approved}");
    assert_eq!(approved["approval"]["state"], "approved");
    assert_eq!(client.call(method, request).await, approved);
    for (id, code) in [
        ("ordinary", "NOT_FOUND"),
        ("missing", "IMAGE_AUTHORIZATION_UNAVAILABLE"),
        ("invalid", "IMAGE_AUTHORIZATION_UNAVAILABLE"),
    ] {
        assert_eq!(
            client.call(method, params(id, "approve", "task")).await,
            json!({"ok": false, "code": code}),
            "{id}"
        );
    }
    for (id, decision, duration, state, reason) in [
        ("once", "approve", "once", "approved", Value::Null),
        (
            "reject",
            "reject",
            "denied",
            "denied",
            json!("local_user_denied"),
        ),
        (
            "cancel",
            "cancel",
            "denied",
            "cancelled",
            json!("permission_cancelled"),
        ),
        (
            "expired",
            "approve",
            "task",
            "expired",
            json!("permission_timeout"),
        ),
        (
            "drifted",
            "approve",
            "task",
            "expired",
            json!("permission_policy_changed"),
        ),
        // A persisted open row cannot stand in for a live waiter.
        (
            "open-task",
            "approve",
            "task",
            "expired",
            json!("permission_unavailable"),
        ),
        (
            "open-reject",
            "reject",
            "denied",
            "expired",
            json!("permission_unavailable"),
        ),
    ] {
        let response = client.call(method, params(id, decision, duration)).await;
        assert_eq!(response["ok"], true, "{id}: {response}");
        assert_eq!(response["approval"]["state"], state, "{id}");
        assert_eq!(response["approval"]["decisionReason"], reason, "{id}");
    }
    let stored = ApprovalStore::new(&home).list(Some(&ws_id), None).unwrap();
    assert!(stored.contains(&other));
    for id in ["ordinary", "missing", "invalid"] {
        assert_eq!(
            stored.iter().find(|r| r["approvalId"] == id).unwrap()["state"],
            "stale"
        );
    }
    let grants: Vec<_> = stored
        .iter()
        .filter(|r| r.get("imageReadGrant").is_some())
        .collect();
    let [grant] = grants.as_slice() else {
        panic!("expected one grant, got {grants:?}")
    };
    assert_eq!(grant["kind"], "image_read_grant");
    assert_eq!(grant["state"], "approved");
    assert_eq!(grant["decidedBy"], "local_ui");
    let expires = grant["imageReadGrant"]["expiresAt"].as_i64().unwrap();
    let issued = peer_project_agent::parse_iso_ms(grant["decidedAt"].as_str().unwrap()).unwrap();
    assert!((before..=now_ms()).contains(&issued));
    assert_eq!(expires - issued, 1_800_000);
    assert_eq!(
        grant["imageReadGrant"],
        json!({"schemaVersion": 1, "grantId": grant["approvalId"],
        "workspaceId": ws_id, "conversationId": conv_id, "policyRevision": stamp, "expiresAt": expires,
        "scope": scope})
    );
    client.shutdown(handle).await;
}

#[tokio::test]
async fn decide_approval_plan_live_worker_and_policy_drift() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let ws_dir = temp.path().join("ws-approvals");
    fs::create_dir_all(&home).unwrap();
    seed_live_catalog(&home, &Some(make_test_loader(String::new())));
    fs::create_dir_all(&ws_dir).unwrap();

    // Seed workspace and update access policy to AskBeforeLocal before starting server
    let seed_host =
        NativeProjectHost::new_for_surface(&home, HostSurface::Desktop, "0.1.0-test", None)
            .unwrap();
    let (entry, prof) = seed_host
        .bind_workspace(&ws_dir, Some("Approval Bot"))
        .unwrap();
    let ws_id = entry.workspace_id;
    let conv_id = prof.agent_conversation_id.unwrap();

    let policy_store = PolicyStore::new(&home);
    let ts = peer_project_agent::now_iso();
    policy_store
        .initialize(LocalAccessLevel::AskBeforeLocal, &ts, None)
        .unwrap();
    let pol = policy_store.read_or_register(&ws_id, &ts).unwrap();
    policy_store
        .update_existing(
            &ws_id,
            pol.revision,
            LocalAccessLevel::AskBeforeLocal,
            &peer_project_agent::now_iso(),
        )
        .unwrap();

    // Seed a plan approval awaiting_approval
    seed_host.ensure_lease(&ws_id).unwrap();
    seed_host
        .submit_user_input(&ws_id, "ap-inp-1", "Run write task", None)
        .unwrap();
    seed_host
        .inputs()
        .consume(&ws_id, &conv_id, seed_host.conversations(), true)
        .unwrap();

    let s_plan = seed_host
        .supervisor()
        .spawn_session(
            SpawnSessionRequest {
                workspace_id: ws_id.clone(),
                workspace_path: ws_dir.clone(),
                parent_conversation_id: conv_id.clone(),
                anchor_message_ids: vec![input_message_id("ap-inp-1").unwrap()],
                input_id: "ap-inp-1".into(),
                surface: "desktop".into(),
                title: "Plan Gate Worker".into(),
                brief: "Write hello.txt".into(),
                kind: "implement".into(),
                read_only: false,
                resource_tags: Vec::new(),
                required_capabilities: vec!["local.file.write".into()],
                success_criteria: vec![SpawnCriterion {
                    id: Some("f1".into()),
                    kind: "file-exists".into(),
                    description: "hello.txt created".into(),
                    command: None,
                    path: Some("hello.txt".into()),
                    expect: None,
                }],
                priority: "normal".into(),
                depends_on: vec![],
                supersedes: None,
                objective_id: None,
                isolation: "none".into(),
                target_repo: None,
                base_ref: None,
                runtime_spec: None,
                worker_model_selection: json!({}),
            },
            true,
        )
        .unwrap();
    seed_host.release_all_leases();
    let mut plan = seed_host.supervisor().read_plan(&s_plan.plan_id).unwrap();
    plan["delegationOrigin"]["phase"] = json!("awaiting_approval");
    seed_host.supervisor().save_plan_json(&plan).unwrap();

    let plan_digest = sha256_hex(b"plan-1");
    let approval_store = ApprovalStore::new(&home);
    drop(seed_host);

    // Request-content-aware SSE mock so verifier / bot turns never consume worker tool calls
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let sse_stop = CancellationToken::new();
    {
        let stop_srv = sse_stop.clone();
        let index = home.join("conversations/index.jsonl");
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = stop_srv.cancelled() => break,
                    accepted = listener.accept() => {
                        let Ok((mut socket, _)) = accepted else { break; };
                        let index = index.clone();
                        tokio::spawn(async move {
                            let req_text = read_http_request(&mut socket).await;
                            let body_str = req_text.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
                            let has_tool_result = body_str.contains(r#""role":"tool""#)
                                || body_str.contains(r#""role": "tool""#);
                            let plan_worker_call = !has_tool_result
                                && body_str.contains("Delegated Task: Plan Gate Worker");
                            let index_lock = if plan_worker_call {
                                // A writer in another runtime owns the shared index while the
                                // approved worker receives the write tool call.
                                Some(tokio::task::spawn_blocking(move || {
                                    DirectoryLock::acquire(&index, Duration::from_secs(2), None).unwrap()
                                }).await.unwrap())
                            } else {
                                None
                            };
                            let sse = if plan_worker_call {
                                sse_tool_call_response(
                                    "tc-write-1",
                                    "write_file",
                                    r#"{"path":"hello.txt","content":"approved-content\n"}"#,
                                )
                            } else if !has_tool_result
                                && body_str.contains("Delegated Task: Drift Worker")
                            {
                                sse_tool_call_response(
                                    "tc-write-2",
                                    "write_file",
                                    r#"{"path":"drift.txt","content":"must-not-write"}"#,
                                )
                            } else {
                                sse_text_response("Completed cleanly.")
                            };
                            write_sse_reply(&mut socket, &sse).await;
                            if let Some(lock) = index_lock {
                                // Hold past the former 100 ms Rust-only index budget.
                                tokio::time::sleep(Duration::from_millis(450)).await;
                                lock.release().unwrap();
                            }
                        });
                    }
                }
            }
        });
    }

    let (mut client, handle) = spawn_live_server(&home, Some(make_test_loader(endpoint))).await;
    client
        .call(
            "project.bot.hostConfigure",
            json!({ "enabled": true, "heartbeatIntervalMs": 60 }),
        )
        .await;

    // Open the live plan approval after hostConfigure so startup recovery does not stale it
    approval_store
        .open(
            &peer_store::HostApproval {
                approval_id: "plan:ap-1",
                workspace_id: Some(&ws_id),
                conversation_id: &conv_id,
                stream_id: "plan-stream",
                plan_id: Some(&s_plan.plan_id),
                session_id: Some(&s_plan.session_id),
                capability_id: "goal.plan",
                args_digest: &plan_digest,
                policy_revision: "legacy",
                created_at: &peer_project_agent::now_iso(),
                deadline_at: None,
            },
            None,
        )
        .unwrap();

    // 1. Decide plan approval -> promotes and starts worker session s_plan
    let plan_dec = client
        .call(
            "project.bot.decideApproval",
            json!({
                "workspaceId": ws_id,
                "approvalId": "plan:ap-1",
                "decision": "approve",
            }),
        )
        .await;
    assert_eq!(
        plan_dec["ok"], true,
        "plan decideApproval failed: {plan_dec}"
    );
    assert_eq!(plan_dec["approval"]["state"], "approved");

    // 2. Wait for live worker tool approval (`local.file.write`) in listApprovals
    let open_ap_id = {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
        loop {
            let list = client
                .call("project.bot.listApprovals", json!({ "workspaceId": ws_id }))
                .await;
            let items = list["approvals"].as_array().cloned().unwrap_or_default();
            if let Some(found) = items
                .iter()
                .find(|r| r["state"] == "open" && r["approvalId"].as_str() != Some("plan:ap-1"))
            {
                assert_eq!(found["planId"], s_plan.plan_id);
                assert_eq!(found["sessionId"], s_plan.session_id);
                assert_eq!(
                    found["allowedDecisions"],
                    json!(["allow_once", "allow_task", "deny"])
                );
                let review: Value =
                    serde_json::from_str(found["approvalReview"].as_str().unwrap()).unwrap();
                assert_eq!(review["arguments"]["path"], "hello.txt");
                assert_eq!(review["riskLevel"], "L2_local_write");
                assert_eq!(review["reasonCode"], "ask_before_local");
                break found["approvalId"].as_str().unwrap().to_owned();
            }
            if tokio::time::Instant::now() >= deadline {
                let session = client
                    .call(
                        "project.bot.getSession",
                        json!({ "workspaceId": ws_id, "sessionId": s_plan.session_id, "detail": "report" }),
                    )
                    .await;
                panic!(
                    "timed out waiting for live worker open approval: approvals={list}; session={session}"
                );
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    };

    let cards = client
        .call(
            "project.bot.readConversation",
            json!({"workspaceId": ws_id, "view":"cards"}),
        )
        .await;
    let card = cards["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|card| card["refs"]["approvalId"] == open_ap_id)
        .unwrap();
    assert_eq!(card["content"], "Plan Gate Worker");
    assert_eq!(card["runtimeIdentity"]["runRuntimeKind"], "peer");
    let attention = client
        .call("project.bot.listAttention", json!({"workspaceId":ws_id}))
        .await;
    assert!(
        attention["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["card"] == *card),
        "{attention}"
    );

    let live_dec = client
        .call(
            "project.bot.decideApproval",
            json!({
                "workspaceId": ws_id,
                "approvalId": open_ap_id,
                "decision": "approve",
                "duration": "once",
            }),
        )
        .await;
    assert_eq!(live_dec["ok"], true, "live approve failed: {live_dec}");
    assert_eq!(live_dec["approval"]["state"], "approved");

    // The file can become visible before the worker has finished writing it.
    let output_path = ws_dir.join("hello.txt");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match fs::read_to_string(&output_path) {
            Ok(content) if content == "approved-content\n" => break,
            observed => assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for approved contents in hello.txt: {observed:?}"
            ),
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    // 3. Policy drift on a second live worker open approval
    // Wait for first session to become completed first so slot is free
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let sess = client
            .call(
                "project.bot.getSession",
                json!({ "workspaceId": ws_id, "sessionId": s_plan.session_id }),
            )
            .await;
        if matches!(
            sess["session"]["status"].as_str(),
            Some("completed" | "result_ready")
        ) && sess["session"]["origin"]["phase"].as_str() == Some("completed")
        {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    // Spawn second worker while host is active & promote via resumeSession
    let host_ref =
        NativeProjectHost::new_for_surface(&home, HostSurface::Tui, "0.1.0-test", None).unwrap();
    let s2 = host_ref
        .supervisor()
        .spawn_session(
            SpawnSessionRequest {
                workspace_id: ws_id.clone(),
                workspace_path: ws_dir.clone(),
                parent_conversation_id: conv_id.clone(),
                anchor_message_ids: vec![input_message_id("ap-inp-1").unwrap()],
                input_id: "ap-inp-1".into(),
                surface: "desktop".into(),
                title: "Drift Worker".into(),
                brief: "Attempt write drift.txt".into(),
                kind: "implement".into(),
                read_only: false,
                resource_tags: Vec::new(),
                required_capabilities: vec!["local.file.write".into()],
                success_criteria: vec![SpawnCriterion {
                    id: Some("m-drift".into()),
                    kind: "manual".into(),
                    description: "Drift check".into(),
                    command: None,
                    path: None,
                    expect: None,
                }],
                priority: "normal".into(),
                depends_on: vec![],
                supersedes: None,
                objective_id: None,
                isolation: "none".into(),
                target_repo: None,
                base_ref: None,
                runtime_spec: None,
                worker_model_selection: json!({}),
            },
            true,
        )
        .unwrap();
    host_ref
        .supervisor()
        .control_session(&ws_id, &s2.session_id, "pause", "prep_drift", true)
        .unwrap();
    drop(host_ref);

    client
        .call(
            "project.bot.resumeSession",
            json!({ "workspaceId": ws_id, "sessionId": s2.session_id, "requestId": "req-drift" }),
        )
        .await;

    let drift_ap_id = {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
        loop {
            let list = client
                .call("project.bot.listApprovals", json!({ "workspaceId": ws_id }))
                .await;
            let items = list["approvals"].as_array().cloned().unwrap_or_default();
            if let Some(found) = items.iter().find(|r| {
                r["state"] == "open" && r["approvalId"].as_str() != Some(open_ap_id.as_str())
            }) {
                break found["approvalId"].as_str().unwrap().to_owned();
            }
            if tokio::time::Instant::now() >= deadline {
                let session = client
                    .call(
                        "project.bot.getSession",
                        json!({ "workspaceId": ws_id, "sessionId": s2.session_id, "detail": "report" }),
                    )
                    .await;
                panic!(
                    "timed out waiting for second live approval: approvals={list}; session={session}"
                );
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    };

    // Bump policy revision so stored policyRevision no longer matches!
    let cur_pol = policy_store.read_existing(&ws_id).unwrap();
    policy_store
        .update_existing(
            &ws_id,
            cur_pol.revision,
            LocalAccessLevel::RestrictedLocal,
            &peer_project_agent::now_iso(),
        )
        .unwrap();

    let drifted = client
        .call(
            "project.bot.decideApproval",
            json!({
                "workspaceId": ws_id,
                "approvalId": drift_ap_id,
                "decision": "approve",
            }),
        )
        .await;
    assert_eq!(
        drifted["ok"], true,
        "drifted decideApproval failed: {drifted}"
    );
    assert_eq!(drifted["approval"]["state"], "expired");
    assert_eq!(
        drifted["approval"]["decisionReason"],
        "permission_policy_changed"
    );
    assert!(!ws_dir.join("drift.txt").exists());

    sse_stop.cancel();
    client.shutdown(handle).await;
}

#[tokio::test]
async fn request_claim_closure_and_decide_obligation_emit_grants() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let ws_dir = temp.path().join("ws-obligation");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws_dir).unwrap();
    init_committed_task_repo(&ws_dir);

    let host = NativeProjectHost::new_for_surface(&home, HostSurface::Desktop, "0.1.0-test", None)
        .unwrap();
    let (entry, prof) = host.bind_workspace(&ws_dir, Some("Obl Bot")).unwrap();
    let ws_id = entry.workspace_id;
    let conv_id = host.logical_main(&prof).unwrap();
    let policies = PolicyStore::new(&home);
    let at = "2026-11-20T10:00:00.000Z";
    policies
        .initialize(LocalAccessLevel::AskBeforeLocal, at, None)
        .unwrap();
    policies.read_or_register(&ws_id, at).unwrap();
    host.ensure_lease(&ws_id).unwrap();
    seed_live_catalog(&home, &Some(make_test_loader(String::new())));
    logical_fixture::seed_reply(
        &host,
        &ws_id,
        "in-o1",
        "Run write task",
        json!({"role":"assistant","kind":"agent_reply","content":"Acknowledged"}),
    );
    let spawned = host
        .supervisor()
        .spawn_session(
            SpawnSessionRequest {
                workspace_id: ws_id.clone(),
                workspace_path: ws_dir.clone(),
                parent_conversation_id: conv_id.clone(),
                anchor_message_ids: vec![logical_fixture::admitted_anchor(
                    &home, &conv_id, "in-o1",
                )],
                input_id: "in-o1".into(),
                surface: "desktop".into(),
                title: "Obligation Test".into(),
                brief: "Check close claim".into(),
                kind: "code".into(),
                read_only: false,
                resource_tags: Vec::new(),
                required_capabilities: vec!["local.file.write".into()],
                success_criteria: vec![SpawnCriterion {
                    id: Some("c1".into()),
                    kind: "file-exists".into(),
                    description: "ok".into(),
                    command: None,
                    path: Some("Cargo.toml".into()),
                    expect: None,
                }],
                priority: "normal".into(),
                depends_on: vec![],
                supersedes: None,
                objective_id: None,
                isolation: "none".into(),
                target_repo: None,
                base_ref: None,
                runtime_spec: None,
                worker_model_selection: json!({}),
            },
            true,
        )
        .unwrap();

    host.supervisor()
        .control_session(&ws_id, &spawned.session_id, "cancel", "stop", true)
        .unwrap();
    let plan = host
        .supervisor()
        .find_plan_by_session(&ws_id, &spawned.session_id)
        .unwrap();
    let host_plan = host_resource_plan_from_plan(&plan).unwrap();
    assert_eq!(
        host_plan.execution.execution_epoch,
        format!(
            "legacy:{}:{}",
            plan["planId"].as_str().unwrap(),
            plan["delegationOrigin"]["executionGeneration"]
                .as_str()
                .unwrap()
        )
    );
    let unproven = format!("unproven:{ws_id}");
    let mut rstore = ExecutionResourceStore::initialize(&home, None).unwrap();
    rstore
        .reserve(
            &host_plan,
            ResourceReservation {
                host_epoch: &unproven,
                scopes: &[],
                record_conflict: false,
            },
            "2026-11-20T10:00:00.000Z",
        )
        .unwrap();
    rstore
        .activate(&host_plan, &unproven, "2026-11-20T10:00:01.000Z")
        .unwrap();
    rstore
        .protect(
            &host_plan,
            Some(&unproven),
            None,
            "reconciling",
            &[],
            "2026-11-20T10:00:02.000Z",
        )
        .unwrap();
    let claim = rstore.claims_for(&host_plan).unwrap().pop().unwrap();
    let claim_id = claim["claimId"].as_str().unwrap().to_owned();
    // An open handle is a live writer. A dead reconciling row would be reaped.
    rstore
        .mark_handle(
            &host_plan,
            &json!({"handleId":"live-effect","toolCallId":"call-live","state":"active"}),
            "2026-11-20T10:00:03.000Z",
        )
        .unwrap();
    let inspection = host
        .obligation_service()
        .inspect_async(&ws_id, Some(&conv_id), &[], std::slice::from_ref(&claim_id))
        .await
        .unwrap();
    assert_eq!(inspection["items"][0]["resource"]["claimId"], claim_id);
    let foreign_parent = host
        .obligation_service()
        .inspect_async(
            &ws_id,
            Some("other-conversation"),
            &[],
            std::slice::from_ref(&claim_id),
        )
        .await
        .unwrap();
    assert_eq!(foreign_parent["items"][0]["error"], "live_resource_holder");
    assert_eq!(foreign_parent["items"][0]["claimId"], claim_id);

    struct ApproveWrite;
    impl PermissionInput for ApproveWrite {
        fn decide<'a>(
            &'a mut self,
            _prompt: Value,
            _cancel: &'a CancellationToken,
        ) -> Pin<Box<dyn Future<Output = LocalPermissionDecision> + 'a>> {
            Box::pin(async { LocalPermissionDecision::Approve })
        }
    }
    let runtime = |host: &NativeProjectHost, turn_id: &str| {
        use peer_store::matter::v10::{Fence, ForegroundExecution, ForegroundSession};
        logical_fixture::claim(host, &ws_id, turn_id, "Write file", turn_id, |mut k, c| {
            let session = ForegroundSession::new(&home, c).unwrap();
            let runtime = NativeConversationRuntime::new(
                &home,
                ConversationAccess::for_bot(&home, &ws_id).unwrap(),
            )
            .with_foreground_session(Some(session.clone()));
            let (workspace, owner, bot, l, attempt, turn) = (
                ws_id.clone(),
                host.host_id().to_owned(),
                c.bot.to_owned(),
                c.logical.to_owned(),
                c.attempt.to_owned(),
                c.turn.to_owned(),
            );
            let (writer, generation, lease_generation) =
                (c.fence.generation, c.generation, c.lease_generation);
            (runtime, move || {
                let fence = Fence {
                    workspace: &workspace,
                    owner: &owner,
                    generation: writer,
                    now: chrono::Utc::now().timestamp_millis(),
                };
                let c = ForegroundExecution {
                    fence,
                    bot: &bot,
                    logical: &l,
                    attempt: &attempt,
                    turn: &turn,
                    generation,
                    lease_generation,
                };
                k.seal_foreground_reply(c,&json!({"role":"assistant","kind":"agent_reply","content":"Operation reviewed"})).unwrap();
                k.finish_native_reply(
                    c,
                    &session,
                    &json!({"id":turn,"turnId":turn,"kind":"agent_turn"}),
                    &[],
                )
                .unwrap();
                while k.commit_next_timeline_item(fence, &l).unwrap().is_some() {}
            })
        })
    };
    let allowlist = ["local.file.write".to_owned()];
    let cancel = CancellationToken::new();
    let options = |turn_id| DirectTurnOptions {
        workspace_id: &ws_id,
        workspace: &ws_dir,
        conversation_id: &conv_id,
        turn_id,
        host_epoch: "test-host",
        holds_lease: &|| true,
        allowlist: &allowlist,
    };
    let write = || ModelToolCall {
        name: "write_file".into(),
        arguments: json!({"path": "verified-write.txt", "content": "recovered"}),
        native_chat: None,
    };
    let mut actor = ApproveWrite;
    let (native, mut finish) = runtime(&host, "blocked-write");
    let mut turn = native
        .begin_direct_turn(options("blocked-write"), &mut actor, None, &cancel)
        .await
        .unwrap();
    let blocked = turn.execute(write()).await.unwrap();
    assert_eq!(
        blocked.result["output"]["resourceConflict"]["claimId"],
        claim_id
    );
    assert_eq!(
        blocked.result["evidence"]["dispatchOutcome"],
        "not_dispatched"
    );
    assert!(!ws_dir.join("verified-write.txt").exists());
    turn.finish().await.unwrap();
    finish();

    host.release_all_leases();
    drop(host);

    let (mut client, handle) = spawn_live_server(&home, None).await;
    client
        .call(
            "project.bot.hostConfigure",
            json!({ "enabled": true, "heartbeatIntervalMs": 60 }),
        )
        .await;

    // An outstanding handle still protects this directory.
    let handle_fact =
        |state| json!({"handleId":"live-effect","toolCallId":"call-live","state":state});
    rstore
        .mark_handle(
            &host_plan,
            &handle_fact("active"),
            "2026-11-20T10:00:03.000Z",
        )
        .unwrap();
    let live = client
        .call(
            "project.bot.requestClaimClosure",
            json!({"workspaceId": ws_id, "claimId": claim_id}),
        )
        .await;
    assert_eq!(live["code"], "claim_not_closeable");
    assert_eq!(
        rstore.claim(&claim_id).unwrap().unwrap()["state"],
        "reconciling"
    );
    rstore
        .mark_handle(
            &host_plan,
            &handle_fact("ended"),
            "2026-11-20T10:00:04.000Z",
        )
        .unwrap();

    // Host issues closure for settled legacy claims without a user_panel card.
    let req = client
        .call(
            "project.bot.requestClaimClosure",
            json!({
                "workspaceId": ws_id,
                "claimId": claim_id,
            }),
        )
        .await;
    assert_eq!(req["ok"], true, "requestClaimClosure failed: {req}");
    assert_eq!(req["status"], "released", "{req}");
    assert!(
        req["releasedCount"].as_u64().unwrap_or(0) >= 1,
        "expected host-issued release: {req}"
    );
    assert_eq!(
        rstore.claim(&claim_id).unwrap().unwrap()["state"],
        "released"
    );

    client.shutdown(handle).await;
    let host = NativeProjectHost::new_for_surface(&home, HostSurface::Desktop, "0.1.0-test", None)
        .unwrap();
    let (native, mut finish) = runtime(&host, "recovered-write");
    let mut turn = native
        .begin_direct_turn(options("recovered-write"), &mut actor, None, &cancel)
        .await
        .unwrap();
    let wrote = turn.execute(write()).await.unwrap();
    assert_eq!(wrote.result["status"], "success", "{:?}", wrote.result);
    turn.finish().await.unwrap();
    finish();
    assert_eq!(
        fs::read_to_string(ws_dir.join("verified-write.txt")).unwrap(),
        "recovered"
    );
}

#[tokio::test]
async fn legacy_claim_closure_survives_missing_session_index() {
    // Production still holds unproven reconciling claims after cancelled Plans
    // drop out of the session index. Desktop review must open the Plan file.
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let ws_dir = temp.path().join("ws-legacy-index");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws_dir).unwrap();
    init_committed_task_repo(&ws_dir);

    let host = NativeProjectHost::new_for_surface(&home, HostSurface::Desktop, "0.1.0-test", None)
        .unwrap();
    let (entry, prof) = host
        .bind_workspace(&ws_dir, Some("Legacy Index Bot"))
        .unwrap();
    let ws_id = entry.workspace_id;
    let conv_id = host.logical_main(&prof).unwrap();
    let policies = PolicyStore::new(&home);
    let at = "2026-11-20T10:00:00.000Z";
    policies
        .initialize(LocalAccessLevel::AskBeforeLocal, at, None)
        .unwrap();
    policies.read_or_register(&ws_id, at).unwrap();
    host.ensure_lease(&ws_id).unwrap();
    seed_live_catalog(&home, &Some(make_test_loader(String::new())));
    logical_fixture::seed_reply(
        &host,
        &ws_id,
        "in-index",
        "Recover missing index",
        json!({"role":"assistant","kind":"agent_reply","content":"Acknowledged"}),
    );
    let spawned = host
        .supervisor()
        .spawn_session(
            SpawnSessionRequest {
                workspace_id: ws_id.clone(),
                workspace_path: ws_dir.clone(),
                parent_conversation_id: conv_id.clone(),
                anchor_message_ids: vec![logical_fixture::admitted_anchor(
                    &home, &conv_id, "in-index",
                )],
                input_id: "in-index".into(),
                surface: "desktop".into(),
                title: "Missing Index Closure".into(),
                brief: "Close after index drop".into(),
                kind: "code".into(),
                read_only: false,
                resource_tags: Vec::new(),
                required_capabilities: vec!["local.file.write".into()],
                success_criteria: vec![SpawnCriterion {
                    id: Some("c1".into()),
                    kind: "file-exists".into(),
                    description: "ok".into(),
                    command: None,
                    path: Some("Cargo.toml".into()),
                    expect: None,
                }],
                priority: "normal".into(),
                depends_on: vec![],
                supersedes: None,
                objective_id: None,
                isolation: "none".into(),
                target_repo: None,
                base_ref: None,
                runtime_spec: None,
                worker_model_selection: json!({}),
            },
            true,
        )
        .unwrap();
    host.supervisor()
        .control_session(&ws_id, &spawned.session_id, "cancel", "stop", true)
        .unwrap();
    let plan = host
        .supervisor()
        .find_plan_by_session(&ws_id, &spawned.session_id)
        .unwrap();
    let host_plan = host_resource_plan_from_plan(&plan).unwrap();
    let unproven = format!("unproven:{ws_id}");
    let mut rstore = ExecutionResourceStore::initialize(&home, None).unwrap();
    rstore
        .reserve(
            &host_plan,
            ResourceReservation {
                host_epoch: &unproven,
                scopes: &[],
                record_conflict: false,
            },
            "2026-11-20T10:00:00.000Z",
        )
        .unwrap();
    rstore
        .activate(&host_plan, &unproven, "2026-11-20T10:00:01.000Z")
        .unwrap();
    rstore
        .protect(
            &host_plan,
            Some(&unproven),
            None,
            "reconciling",
            &[],
            "2026-11-20T10:00:02.000Z",
        )
        .unwrap();
    let claim_id = rstore.claims_for(&host_plan).unwrap().pop().unwrap()["claimId"]
        .as_str()
        .unwrap()
        .to_owned();
    let plan_id = plan["planId"].as_str().unwrap().to_owned();
    assert!(
        host.supervisor()
            .list_workspace_plans(&ws_id)
            .iter()
            .any(|row| row["planId"] == plan_id)
    );
    // Drop the session index entry while keeping the Plan file on disk.
    fs::write(home.join("goal-plans/index.jsonl"), "{}\n").unwrap();
    assert!(
        !host
            .supervisor()
            .list_workspace_plans(&ws_id)
            .iter()
            .any(|row| row["planId"] == plan_id)
    );
    assert!(host.supervisor().read_plan(&plan_id).is_ok());

    host.release_all_leases();
    drop(host);

    let (mut client, handle) = spawn_live_server(&home, None).await;
    client
        .call(
            "project.bot.hostConfigure",
            json!({ "enabled": true, "heartbeatIntervalMs": 60 }),
        )
        .await;
    let req = client
        .call(
            "project.bot.requestClaimClosure",
            json!({ "workspaceId": ws_id, "claimId": claim_id }),
        )
        .await;
    assert_eq!(
        req["ok"], true,
        "request without session index failed: {req}"
    );
    assert_eq!(req["status"], "released", "{req}");
    assert_eq!(
        ExecutionResourceStore::open_existing(&home)
            .unwrap()
            .claim(&claim_id)
            .unwrap()
            .unwrap()["state"],
        "released"
    );
    client.shutdown(handle).await;
}

#[tokio::test]
async fn takeover_host_and_external_yield_handoff() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let ws_dir = temp.path().join("ws-takeover");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws_dir).unwrap();

    let (mut client, handle) = spawn_live_server(&home, None).await;
    client
        .call(
            "project.bot.hostConfigure",
            json!({ "enabled": true, "heartbeatIntervalMs": 60 }),
        )
        .await;

    let created = client
        .call(
            "project.bot.create",
            json!({ "path": ws_dir, "name": "Takeover Bot", "startFamiliarize": false }),
        )
        .await;
    let ws_id = created["profile"]["workspaceId"]
        .as_str()
        .unwrap()
        .to_owned();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !lease_path(&home, &ws_id).exists() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("enabled host must acquire the new Bot");
    // 1. Self already host
    let already = client
        .call("project.bot.takeoverHost", json!({ "workspaceId": ws_id }))
        .await;
    assert_eq!(already["ok"], true);
    assert_eq!(already["requested"], false);
    assert_eq!(already["alreadyHost"], true);

    // 2. External requester asks for yield -> heartbeat detects & releases lease
    let lease_store = HostLeaseStore::new(&home);
    let foreign = HostIdentity::new("tui-peer-1", HostSurface::Tui, 99991, "0.1.0").unwrap();
    let req_takeover = lease_store
        .request_takeover(&ws_id, &foreign, now_ms())
        .unwrap();
    assert!(req_takeover);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        if !lease_path(&home, &ws_id).exists() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for heartbeat to release lease after host.yield"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // 3. Foreign host acquires lease -> calling takeoverHost from Desktop writes host.yield
    match lease_store.acquire(&ws_id, &foreign, now_ms()).unwrap() {
        AcquireLease::Acquired { token, .. } => {
            drop(token);
        }
        AcquireLease::Held(rec) => panic!("unexpected lease held by {}", rec.host_id),
    }

    let ask_takeover = client
        .call("project.bot.takeoverHost", json!({ "workspaceId": ws_id }))
        .await;
    assert_eq!(
        ask_takeover["ok"], true,
        "takeoverHost failed: {ask_takeover}"
    );
    assert_eq!(ask_takeover["requested"], true);
    assert!(yield_path(&home, &ws_id).exists());

    client.shutdown(handle).await;
}

#[tokio::test]
async fn recovery_inspect_restore_and_retain_all_over_rpc() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let ws_dir = temp.path().join("ws-fork");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws_dir).unwrap();

    // Seed a forked coordination directory matching coordination_recovery::tests::seed_forked_workspace
    let seed_host =
        NativeProjectHost::new_for_surface(&home, HostSurface::Desktop, "0.1.0-test", None)
            .unwrap();
    let (entry, _) = seed_host.bind_workspace(&ws_dir, Some("Fork RPC")).unwrap();
    let ws_id = entry.workspace_id;
    let ws_runtime_dir = home.join("project-runtime").join(&ws_id);
    let cp_dir = ws_runtime_dir.join("checkpoints");
    fs::create_dir_all(&cp_dir).unwrap();

    let make_cp = |owner: &str, payload: Value| -> String {
        let bytes = serde_json::to_vec(&payload).unwrap();
        let mut buf = Vec::new();
        buf.extend_from_slice(owner.as_bytes());
        buf.push(b'\n');
        buf.extend_from_slice(&bytes);
        let name = format!("{}.json", sha256_hex(&buf));
        fs::write(cp_dir.join(&name), bytes).unwrap();
        name
    };
    let make_work = |wid: &str, note: Option<&str>, anchors: Value| -> Value {
        let native_ref = make_cp(
            &format!("{wid}:attempt"),
            json!({ "provider": "test", "messages": [] }),
        );
        let job_ref = make_cp(
            wid,
            json!({
                "job": { "workId": wid, "kind": "user", "userInputs": [{ "inputId": wid, "text": "task" }] },
                "outcome": { "yielded": true, "rounds": [{ "toolCalls": [{ "toolCallId": "tc-1", "result": { "ok": true } }] }] }
            }),
        );
        let mut w = json!({
            "workId": wid,
            "workspaceId": ws_id,
            "parentConversationId": "parent",
            "state": "runnable",
            "anchorInputIds": anchors,
            "sessionIds": [],
            "checkpointRef": job_ref,
            "nativeCheckpointRef": native_ref,
            "budget": {
                "tokens": 7,
                "toolCalls": 1,
                "attempts": { "attempt": { "role": "project_agent", "checkpointRef": native_ref, "pendingTools": [] } }
            }
        });
        if let Some(n) = note {
            w["note"] = json!(n);
        }
        w
    };

    let conflict = make_work("conflict", None, json!(["conflict"]));
    let safe = make_work("safe", None, json!(["safe"]));
    let legacy_file = ws_runtime_dir.join("coordination.jsonl");
    let events = [
        json!({ "schemaVersion": 1, "revision": 1, "kind": "work", "work": { "workId": "done", "state": "delivered", "anchorInputIds": ["finished-input"] } }),
        json!({ "schemaVersion": 1, "revision": 2, "kind": "work", "work": conflict }),
        json!({ "schemaVersion": 1, "revision": 3, "kind": "work", "work": safe }),
    ];
    let mut legacy_raw = String::new();
    for ev in &events {
        legacy_raw.push_str(&serde_json::to_string(ev).unwrap());
        legacy_raw.push('\n');
    }
    fs::write(&legacy_file, &legacy_raw).unwrap();
    #[cfg(unix)]
    let legacy_ver = stat_token(&fs::symlink_metadata(&legacy_file).unwrap());
    #[cfg(not(unix))]
    let legacy_ver = format!("0:0:{}:0:0", legacy_raw.len());
    let generation = uuid::Uuid::new_v4().to_string();

    let v2_dir = ws_runtime_dir.join("coordination-v2");
    fs::create_dir_all(v2_dir.join("segments")).unwrap();
    let seg_event = {
        let mut c2 = safe;
        c2["note"] = json!("current");
        let mut body = json!({
            "schemaVersion": 1,
            "storageVersion": 2,
            "revision": 4,
            "previousHash": "",
            "kind": "work",
            "work": c2,
        });
        let digest = javascript_json_digest(&body).unwrap();
        body["hash"] = json!(digest);
        body
    };
    let seg_hash = seg_event["hash"].as_str().unwrap().to_owned();
    let seg_line = format!("{}\n", javascript_json_string(&seg_event).unwrap());
    fs::write(v2_dir.join("segments/000000000001.jsonl"), seg_line).unwrap();
    fs::write(
        v2_dir.join("manifest.json"),
        serde_json::to_vec(&json!({
            "schemaVersion": 2,
            "minimumReaderVersion": 2,
            "minimumWriterVersion": 2,
            "generation": generation,
            "legacyFile": "coordination.jsonl",
            "legacyVersion": legacy_ver,
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        v2_dir.join("head.json"),
        serde_json::to_vec(&json!({
            "generation": generation,
            "legacyVersion": legacy_ver,
            "revision": 4,
            "hash": seg_hash,
            "minimumWriterVersion": 2,
        }))
        .unwrap(),
    )
    .unwrap();

    // Fork legacy file past v2 baseline
    let mut forked_conflict = conflict;
    forked_conflict["note"] = json!("legacy");
    forked_conflict["anchorInputIds"] = json!(["legacy-input"]);
    legacy_raw.push_str(
        &serde_json::to_string(&json!({
            "schemaVersion": 1,
            "epoch": "legacy-owner",
            "revision": 4,
            "kind": "work",
            "work": forked_conflict,
        }))
        .unwrap(),
    );
    legacy_raw.push('\n');
    fs::write(&legacy_file, &legacy_raw).unwrap();
    drop(seed_host);

    let (mut client, handle) = spawn_live_server(&home, None).await;
    client
        .call(
            "project.bot.hostConfigure",
            json!({ "enabled": true, "heartbeatIntervalMs": 60 }),
        )
        .await;

    let inspected = client
        .call(
            "project.bot.recovery",
            json!({ "workspaceId": ws_id, "action": "inspect" }),
        )
        .await;
    assert_eq!(
        inspected["ok"], true,
        "recovery inspect failed: {inspected}"
    );
    let token = inspected["view"]["planToken"].as_str().unwrap().to_owned();

    let bad_restore = client
        .call(
            "project.bot.recovery",
            json!({
                "workspaceId": ws_id,
                "action": "restore",
                "planToken": "0".repeat(64),
            }),
        )
        .await;
    assert_eq!(bad_restore["ok"], false);

    let restored = client
        .call(
            "project.bot.recovery",
            json!({
                "workspaceId": ws_id,
                "action": "restore",
                "planToken": token,
            }),
        )
        .await;
    assert_eq!(restored["ok"], true, "recovery restore failed: {restored}");
    assert_eq!(restored["view"]["canContinue"], true);
    assert!(
        ws_runtime_dir.join("coordination.jsonl").is_dir(),
        "coordination.jsonl should be archived to a directory"
    );

    let reinspected = client
        .call(
            "project.bot.recovery",
            json!({ "workspaceId": ws_id, "action": "inspect" }),
        )
        .await;
    let next_token = reinspected["view"]["planToken"]
        .as_str()
        .unwrap()
        .to_owned();

    let retained = client
        .call(
            "project.bot.recovery",
            json!({
                "workspaceId": ws_id,
                "action": "retain_all",
                "planToken": next_token,
            }),
        )
        .await;
    assert_eq!(
        retained["ok"], true,
        "recovery retain_all failed: {retained}"
    );
    assert_eq!(retained["view"]["works"], json!([]));
    assert_eq!(retained["view"]["sessions"], json!([]));

    client.shutdown(handle).await;
}

#[tokio::test]
async fn bot_get_reports_path_exists_and_rebind_folder_preserves_bot_and_clears_managed() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let ws_a = temp.path().join("bot-a");
    let ws_b = temp.path().join("bot-b");
    let ws_next = temp.path().join("bot-a-rebound");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws_a).unwrap();
    fs::create_dir_all(&ws_b).unwrap();
    fs::create_dir_all(&ws_next).unwrap();

    let (mut client, handle) = spawn_live_server(&home, None).await;
    client
        .call(
            "project.bot.hostConfigure",
            json!({ "enabled": true, "heartbeatIntervalMs": 60 }),
        )
        .await;

    let created_a = client
        .call(
            "project.bot.create",
            json!({
                "workspacePath": ws_a.to_str().unwrap(),
                "displayName": "Bot A",
                "managed": true,
                "startFamiliarize": false,
            }),
        )
        .await;
    assert_eq!(created_a["ok"], true, "create A failed: {created_a}");
    let ws_a_id = created_a["workspaceId"].as_str().unwrap().to_owned();
    let conv_a_id = created_a["profile"]["agentConversationId"]
        .as_str()
        .unwrap()
        .to_owned();

    let created_b = client
        .call(
            "project.bot.create",
            json!({
                "workspacePath": ws_b.to_str().unwrap(),
                "displayName": "Bot B",
                "managed": false,
                "startFamiliarize": false,
            }),
        )
        .await;
    assert_eq!(created_b["ok"], true, "create B failed: {created_b}");

    // Existing folder -> pathExists: true
    let got_before = client
        .call("project.bot.get", json!({ "workspaceId": ws_a_id }))
        .await;
    assert_eq!(got_before["ok"], true);
    assert_eq!(got_before["path"], ws_a.to_str().unwrap());
    assert_eq!(got_before["pathExists"], true);

    // Removing the directory causes pathExists: false
    fs::remove_dir_all(&ws_a).unwrap();
    let got_missing = client
        .call("project.bot.get", json!({ "workspaceId": ws_a_id }))
        .await;
    assert_eq!(got_missing["ok"], true);
    assert_eq!(got_missing["pathExists"], false);

    // Reject missing target folder & path conflict
    let err_missing = client
        .call(
            "project.bot.rebindFolder",
            json!({
                "workspaceId": ws_a_id,
                "workspacePath": temp.path().join("does-not-exist").to_str().unwrap(),
            }),
        )
        .await;
    assert_eq!(err_missing["ok"], false);
    assert_eq!(err_missing["code"], "FOLDER_NOT_FOUND");

    let err_taken = client
        .call(
            "project.bot.rebindFolder",
            json!({
                "workspaceId": ws_a_id,
                "workspacePath": ws_b.to_str().unwrap(),
            }),
        )
        .await;
    assert_eq!(err_taken["ok"], false);
    assert_eq!(err_taken["code"], "PATH_TAKEN");

    // Rebinding managed bot to ws_next preserves ID/conversation, clears managed, updates path
    let rebound = client
        .call(
            "project.bot.rebindFolder",
            json!({
                "workspaceId": ws_a_id,
                "workspacePath": ws_next.to_str().unwrap(),
            }),
        )
        .await;
    assert_eq!(rebound["ok"], true, "rebind failed: {rebound}");
    assert_eq!(rebound["workspaceId"], ws_a_id);
    assert_eq!(rebound["path"], ws_next.to_str().unwrap());
    assert_eq!(rebound["previousPath"], ws_a.to_str().unwrap());
    assert_eq!(rebound["pathExists"], true);
    assert_eq!(rebound["unchanged"], false);
    assert_eq!(rebound["profile"]["managed"], false);
    assert_eq!(rebound["profile"]["agentConversationId"], conv_a_id);

    let reg_entry = peer_project_agent::ProjectRegistry::new(&home)
        .get(&ws_a_id)
        .unwrap()
        .unwrap();
    assert_eq!(reg_entry.path, ws_next.to_str().unwrap());
    assert_eq!(
        reg_entry.previous_paths,
        vec![ws_a.to_str().unwrap().to_owned()]
    );

    assert!(
        !home
            .join("conversations")
            .join(format!("{conv_a_id}.jsonl"))
            .exists()
    );
    let registration = BotProfileStore::new(&home)
        .read(&ws_a_id)
        .unwrap()
        .registration_id
        .unwrap();
    let logical = peer_store::matter::v10::MatterKernelV10::open_live(&home)
        .unwrap()
        .logical_for_bot(&ws_a_id, &registration)
        .unwrap()
        .unwrap();
    assert_ne!(logical, conv_a_id);
    let got_after = client
        .call("project.bot.get", json!({ "workspaceId": ws_a_id }))
        .await;
    assert_eq!(got_after["ok"], true);
    assert_eq!(got_after["path"], ws_next.to_str().unwrap());
    assert_eq!(got_after["pathExists"], true);
    assert_eq!(got_after["profile"]["managed"], false);

    // Idempotent rebind to same path
    let idempotent = client
        .call(
            "project.bot.rebindFolder",
            json!({
                "workspaceId": ws_a_id,
                "workspacePath": ws_next.to_str().unwrap(),
            }),
        )
        .await;
    assert_eq!(idempotent["ok"], true);
    assert_eq!(idempotent["unchanged"], true);
    assert_eq!(idempotent["pathExists"], true);

    client.shutdown(handle).await;
}

#[tokio::test]
async fn heartbeat_does_not_replay_failed_turn_until_explicit_retry() {
    use tokio::io::AsyncWriteExt;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let req_count = Arc::new(AtomicUsize::new(0));
    let sse_stop = CancellationToken::new();
    let (first_received, first_request) = tokio::sync::oneshot::channel();
    let (fail_first, first_failure) = tokio::sync::oneshot::channel();
    {
        let req_count = Arc::clone(&req_count);
        let stop = sse_stop.clone();
        tokio::spawn(async move {
            let mut first = Some((first_received, first_failure));
            loop {
                tokio::select! {
                    biased;
                    _ = stop.cancelled() => break,
                    accepted = listener.accept() => {
                        let Ok((mut socket, _)) = accepted else { break; };
                        let req_count = Arc::clone(&req_count);
                        let first = first.take();
                        tokio::spawn(async move {
                            let _ = read_http_request(&mut socket).await;
                            req_count.fetch_add(1, Ordering::SeqCst);
                            if let Some((received, fail)) = first {
                                let _ = received.send(());
                                let _ = fail.await;
                                let body = json!([{
                                    "error": {
                                        "code": 400,
                                        "status": "INVALID_ARGUMENT",
                                        "message": "bad schema"
                                    }
                                }]).to_string();
                                let resp = format!(
                                    "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                    body.len(),
                                    body
                                );
                                let _ = socket.write_all(resp.as_bytes()).await;
                            } else {
                                write_sse_reply(
                                    &mut socket,
                                    &sse_text_response("Recovered after manual retry"),
                                )
                                .await;
                            }
                        });
                    }
                }
            }
        });
    }

    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let ws_dir = temp.path().join("ws-hb-pause");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws_dir).unwrap();

    let (mut client, handle) = spawn_live_server(&home, Some(make_test_loader(endpoint))).await;
    client
        .call(
            "project.bot.hostConfigure",
            json!({ "enabled": true, "heartbeatIntervalMs": 50 }),
        )
        .await;
    let created = client
        .call(
            "project.bot.create",
            json!({ "path": ws_dir, "name": "HB Bot", "startFamiliarize": false }),
        )
        .await;
    let ws_id = created["profile"]["workspaceId"]
        .as_str()
        .unwrap()
        .to_owned();

    let input = json!({
        "workspaceId": ws_id,
        "inputId": "inp-hb-fail-1",
        "text": "Trigger single failure",
    });
    let submitted = client.call("project.bot.submitInput", input.clone()).await;
    assert_eq!(submitted["ok"], true);
    tokio::time::timeout(Duration::from_secs(10), first_request)
        .await
        .expect("first model request")
        .unwrap();
    // A duplicate submission may queue another host wake, but does not add an input.
    let duplicate = client.call("project.bot.submitInput", input).await;
    assert_eq!(duplicate["ok"], true);
    fail_first.send(()).unwrap();

    // Only the private record may retain provider rejection details.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let failed_turn_id = loop {
        let conv = client
            .call(
                "project.bot.readConversation",
                json!({ "workspaceId": ws_id }),
            )
            .await;
        let msgs = conv["messages"].as_array().cloned().unwrap_or_default();
        if let Some(card) = msgs.iter().find(|m| m["card"] == "agent_unavailable") {
            let content = card["content"].as_str().unwrap_or("");
            assert!(
                content == "操作未完成" && !card.to_string().contains("bad schema"),
                "unexpected failure card content: {content}"
            );
            break card["turnId"].as_str().unwrap().to_owned();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for failure card: {conv}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    };

    let wake = client
        .call("project.bot.wake", json!({ "workspaceId": ws_id }))
        .await;
    assert_eq!(wake["woken"], true);
    // Give both the ordinary wake and the heartbeat a chance to run.
    tokio::time::sleep(Duration::from_millis(320)).await;
    assert_eq!(
        req_count.load(Ordering::SeqCst),
        1,
        "heartbeat must not re-fire failed turn automatically"
    );
    let conv_paused = client
        .call(
            "project.bot.readConversation",
            json!({ "workspaceId": ws_id }),
        )
        .await;
    let cards_paused = conv_paused["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["card"] == "agent_unavailable")
        .count();
    assert_eq!(cards_paused, 1);

    // Explicit manual retry clears the heartbeat pause and runs the turn cleanly.
    let ret = client
        .call(
            "project.bot.retry",
            json!({ "workspaceId": ws_id, "turnId": failed_turn_id }),
        )
        .await;
    assert_eq!(ret["ok"], true, "retry failed: {ret}");

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let conv = client
            .call(
                "project.bot.readConversation",
                json!({ "workspaceId": ws_id }),
            )
            .await;
        let msgs = conv["messages"].as_array().cloned().unwrap_or_default();
        if msgs.iter().any(|m| {
            m["role"] == "assistant"
                && m["content"]
                    .as_str()
                    .is_some_and(|c| c.contains("Recovered after manual retry"))
        }) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for retried reply: {conv}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(req_count.load(Ordering::SeqCst), 2);

    sse_stop.cancel();
    client.shutdown(handle).await;
}

#[tokio::test]
async fn explicit_reverification_withdrawal_cancels_the_live_request_and_notifies() {
    const FOCUS: &str = "Check verification liveness";
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let workspace = temp.path().join("verify-workspace");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&workspace).unwrap();
    fs::write(workspace.join("README.md"), "Retained Worker evidence").unwrap();
    // Establish the Desktop policy store before either the heartbeat or the
    // verifier can open it. The test controls cancellation after model dispatch.
    let policies = PolicyStore::new(&home);
    let at = peer_project_agent::now_iso();
    policies
        .initialize(LocalAccessLevel::AskBeforeLocal, &at, None)
        .unwrap();

    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        socket.local_addr().unwrap()
    );
    let (requested_tx, mut requested_rx) = tokio::sync::oneshot::channel();
    let verifier = tokio::spawn(async move {
        let (mut stream, _) = socket.accept().await.unwrap();
        let request = read_http_request(&mut stream).await;
        let (_, body) = request.split_once("\r\n\r\n").expect("HTTP body");
        let body: Value = serde_json::from_str(body).expect("model request JSON");
        assert!(
            body["messages"].as_array().unwrap().iter().any(|message| {
                message["content"]
                    .as_str()
                    .is_some_and(|text| text.contains(FOCUS))
            }),
            "unexpected model request before the explicit verifier: {body}"
        );
        requested_tx.send(()).unwrap();
        let mut data = [0];
        assert_eq!(
            stream.read(&mut data).await.unwrap(),
            0,
            "cancel should close the outstanding verifier request"
        );
    });
    let (mut client, handle) = spawn_live_server(&home, Some(make_test_loader(endpoint))).await;
    let created = client
        .call(
            "project.bot.create",
            json!({
                "path": workspace, "name": "Verifier Cancel Test", "startFamiliarize": false,
            }),
        )
        .await;
    let ws = created["profile"]["workspaceId"].as_str().unwrap();
    let parent = anchor_main(&home, ws);
    policies.read_or_register(ws, &at).unwrap();
    let plan_id = "plan-explicit-verify";
    let sid = "explicit-verify";
    let fixture = NativeProjectHost::new(&home, "test-fixture", Some(1)).unwrap();
    let mut profile = fixture.profiles().read(ws).unwrap();
    profile.acceptance_policy = Some("confirm".into());
    fixture.profiles().save(profile).unwrap();
    let revision = "2026-11-26T00:00:00.000Z";
    // Start with the Worker report already delivered and awaiting acceptance.
    // Maintenance must not send a competing model request for this revision.
    logical_fixture::seed_reply(
        &fixture,
        ws,
        "explicit-verify",
        "Review this report",
        json!({
            "role":"assistant","kind":"agent_reply","content":"Durable worker report","sources":[sid],
            "meta":{"sessionStates":[{"sessionId":sid,"status":"result_ready","sourceRevision":revision}]}
        }),
    );
    fixture.supervisor().save_plan_json(&json!({
        "planId": plan_id, "conversationId": sid, "title": "Explicit verify fixture",
        "targetWorkspacePath": workspace, "status": "completed",
        "updatedAt": revision,
        "successCriteria": [{"id":"exists","kind":"file-exists","path":"README.md"}],
        "delegationOrigin": {
            "workspaceId": ws, "sessionId": sid, "parentConversationId": parent, "phase": "completed",
            "readOnly": true, "independentVerifier": "not_required", "lastWorkerOutput": "Durable worker report"
        }
    })).unwrap();

    fixture.release_all_leases();
    client
        .call(
            "project.bot.hostConfigure",
            json!({"enabled": true, "heartbeatIntervalMs": 5000}),
        )
        .await;
    let verify_id = client.next_id;
    client.next_id += 1;
    client
        .send(
            &json!({"jsonrpc":"2.0", "id": verify_id, "method":"project.bot.verifySession",
        "params":{"workspaceId":ws, "sessionId":sid, "focus":FOCUS}}),
        )
        .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            tokio::select! {
                result = &mut requested_rx => break result.expect("verifier mock exited without accepting the request"),
                frame = client.read_frame() => {
                    assert_ne!(frame["id"], verify_id, "verification settled before model dispatch: {frame}");
                }
            }
        }
    }).await.expect("explicit verifier never reached the model");
    assert_eq!(
        fixture.supervisor().read_plan(plan_id).unwrap()["delegationOrigin"]["phase"],
        "verifying"
    );
    let cancel_id = client.next_id;
    client.next_id += 1;
    client
        .send(
            &json!({"jsonrpc":"2.0", "id":cancel_id, "method":"project.bot.cancelSession",
        "params":{"workspaceId":ws, "sessionId":sid, "reason":"user_withdrawn"}}),
        )
        .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut saw_cancel = false;
        let mut saw_verify = false;
        let mut saw_conversation_change = false;
        while !(saw_cancel && saw_verify && saw_conversation_change) {
            let frame = client.read_frame().await;
            if frame["id"] == cancel_id {
                assert_eq!(frame["result"]["ok"], true, "{frame}");
                saw_cancel = true;
            } else if frame["id"] == verify_id {
                assert_eq!(frame["result"]["ok"], false, "{frame}");
                assert!(
                    matches!(
                        frame["result"]["code"].as_str(),
                        Some("CANCELLED" | "session_state_changed")
                    ),
                    "{frame}"
                );
                saw_verify = true;
            } else if frame["method"] == "project.bot.conversationChanged"
                && frame["params"]["workspaceId"] == ws
            {
                saw_conversation_change = true;
            }
        }
        verifier.await.unwrap();
    })
    .await
    .unwrap();
    let plan = fixture.supervisor().read_plan(plan_id).unwrap();
    assert_eq!(plan["delegationOrigin"]["phase"], "cancelled");
    assert_eq!(
        plan["delegationOrigin"]["cancellation"]["disposition"],
        "user_withdrawn"
    );
    assert_eq!(
        plan["delegationOrigin"]["lastWorkerOutput"],
        "Durable worker report"
    );
    assert_eq!(plan["runner"]["verifierRuns"][0]["status"], "interrupted");
    assert!(plan["resultAcceptance"].is_null());
    client.shutdown(handle).await;
}

#[tokio::test]
async fn submit_input_preempts_inflight_slow_background_wake_and_replies_promptly() {
    let home = TempDir::new().unwrap();
    let ws = TempDir::new().unwrap();
    let ws_dir = ws.path().to_string_lossy().into_owned();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let endpoint = format!("http://{addr}/v1/chat/completions");
    let wake_reached = Arc::new(Notify::new());
    let wake_reached_srv = Arc::clone(&wake_reached);
    let stop_srv = CancellationToken::new();
    let stop_srv_clone = stop_srv.clone();
    let req_idx = Arc::new(AtomicUsize::new(0));
    let req_idx_srv = Arc::clone(&req_idx);

    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = stop_srv_clone.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((mut socket, _)) = accepted else { break; };
                    let idx = req_idx_srv.fetch_add(1, Ordering::SeqCst);
                    let notify = Arc::clone(&wake_reached_srv);
                    let stop_conn = stop_srv_clone.clone();
                    tokio::spawn(async move {
                        let _ = read_http_request(&mut socket).await;
                        if idx == 0 {
                            // First call is the invisible background wake turn: stall until preempted.
                            notify.notify_one();
                            stop_conn.cancelled().await;
                            let _ = socket.shutdown().await;
                        } else if idx == 1 {
                            write_sse_reply(&mut socket, &sse_text_response("立即回复用户消息")).await;
                        } else {
                            write_sse_reply(&mut socket, &sse_text_response("NO_REPLY")).await;
                        }
                    });
                }
            }
        }
    });

    let (mut client, handle) =
        spawn_live_server(home.path(), Some(make_test_loader(endpoint))).await;
    client
        .call(
            "project.bot.hostConfigure",
            json!({ "enabled": true, "heartbeatIntervalMs": 60 }),
        )
        .await;
    let created = client
        .call(
            "project.bot.create",
            json!({ "path": ws_dir, "name": "Preempt Bot", "startFamiliarize": false }),
        )
        .await;
    let ws_id = created["profile"]["workspaceId"]
        .as_str()
        .unwrap()
        .to_owned();

    // Enqueue a background wake inbox event; heartbeat wakes the workspace and stalls in request #0.
    let inbox = peer_project_agent::ProjectInbox::new(home.path());
    inbox
        .append(
            &ws_id,
            &[json!({ "eventId": "ev-stall-1", "kind": "objective_signal" })],
        )
        .unwrap();

    // Startup recovery and context assembly run before the provider request.
    // Measure preemption separately once the background wake is in flight.
    tokio::time::timeout(Duration::from_secs(15), wake_reached.notified())
        .await
        .expect("background wake turn should start and block on slow provider");

    // While the invisible wake holds the workspace lock, submit a fresh user input.
    let sub = client
        .call(
            "project.bot.submitInput",
            json!({
                "workspaceId": ws_id,
                "inputId": "inp-preempt-live",
                "text": "立刻回我",
                "surface": "desktop",
            }),
        )
        .await;
    assert_eq!(sub["ok"], true, "{sub}");

    // User input must preempt the slow wake and receive its reply well before any model timeout.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let conv = client
            .call(
                "project.bot.readConversation",
                json!({ "workspaceId": ws_id }),
            )
            .await;
        let msgs = conv["messages"].as_array().cloned().unwrap_or_default();
        assert!(
            !msgs.iter().any(|m| m["card"] == "agent_stopped"),
            "preempted background wake must not surface an agent_stopped card: {msgs:?}"
        );
        if msgs.iter().any(|m| {
            m["kind"] == "agent_reply"
                && m["content"] == "立即回复用户消息"
                && m["replyTo"] == json!([anchor(home.path(), &ws_id, "inp-preempt-live")])
        }) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for preempted user reply: {conv}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    stop_srv.cancel();
    client.shutdown(handle).await;
}

#[tokio::test]
async fn model_load_failure_surfaces_unavailable_card_instead_of_silent_received_hang() {
    let home = TempDir::new().unwrap();
    let ws = TempDir::new().unwrap();
    let ws_dir = ws.path().to_string_lossy().into_owned();

    let load_checked = Arc::new(AtomicUsize::new(0));
    let checked = Arc::clone(&load_checked);
    let failing_loader: ModelLoader = Arc::new(
        move |home, _provider_id, _effort, _fast, _cancel| {
            let checked = Arc::clone(&checked);
            Box::pin(async move {
                let host =
                    NativeProjectHost::new_for_surface(&home, HostSurface::Tui, "read-only", None)
                        .unwrap();
                let entry = host.registry().list().unwrap().pop().unwrap();
                let input = anchor(&home, &entry.workspace_id, "inp-model-err-1");
                let db = rusqlite::Connection::open(home.join(peer_store::matter::MATTER_DATABASE))
                    .unwrap();
                assert!(db.prepare("SELECT 1 FROM turn_attempts WHERE input_ref=? AND state IN ('preparing','running')").unwrap().exists([&input]).unwrap());
                let msg = host
                    .directory()
                    .committed_bot_message(&entry.workspace_id, None, &input)
                    .unwrap();
                assert_eq!(msg["content"], "还在吗？");
                checked.fetch_add(1, Ordering::SeqCst);
                Err(peer_core_rpc::RpcError::internal_error(
                    "oauth token expired at https://private-proxy.example with Bearer private-token",
                ))
            })
        },
    );

    let (mut client, handle) = spawn_live_server(home.path(), Some(failing_loader)).await;
    client
        .call(
            "project.bot.hostConfigure",
            json!({ "enabled": true, "heartbeatIntervalMs": 60 }),
        )
        .await;
    let created = client
        .call(
            "project.bot.create",
            json!({ "path": ws_dir, "name": "ModelErr Bot", "startFamiliarize": false }),
        )
        .await;
    let ws_id = created["profile"]["workspaceId"]
        .as_str()
        .unwrap()
        .to_owned();

    let sub = client
        .call(
            "project.bot.submitInput",
            json!({
                "workspaceId": ws_id,
                "inputId": "inp-model-err-1",
                "text": "还在吗？",
                "surface": "desktop",
            }),
        )
        .await;
    assert_eq!(sub["ok"], true, "{sub}");

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let conv = client
            .call(
                "project.bot.readConversation",
                json!({ "workspaceId": ws_id }),
            )
            .await;
        let msgs = conv["messages"].as_array().cloned().unwrap_or_default();
        if let Some(card) = msgs.iter().find(|m| m["card"] == "agent_unavailable") {
            let content = card["content"].as_str().unwrap_or("");
            assert!(content.contains("模型加载失败"), "{content}");
            let payload = conv.to_string();
            for private_detail in [
                "oauth token expired",
                "private-proxy.example",
                "private-token",
            ] {
                assert!(!payload.contains(private_detail), "{payload}");
            }
            assert_eq!(card["meta"]["errorCode"], "MODEL_LOAD_FAILED");
            assert_eq!(
                card["replyTo"],
                json!([anchor(home.path(), &ws_id, "inp-model-err-1")])
            );
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            let host = client
                .call("project.bot.hostStatus", json!({"workspaceId": ws_id}))
                .await;
            let inputs = client
                .call(
                    "project.bot.readConversation",
                    json!({"workspaceId": ws_id, "view": "interactions"}),
                )
                .await;
            panic!(
                "timed out waiting for MODEL_UNAVAILABLE card: {conv}; loader checks={}; recovery={}; input blocker={}",
                load_checked.load(Ordering::SeqCst),
                host["recoveryStatus"],
                inputs["deliveryBlocker"]
            );
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    assert_eq!(load_checked.load(Ordering::SeqCst), 1);
    let page = client
        .call(
            "project.bot.readConversation",
            json!({"workspaceId":ws_id,"view":"interactions"}),
        )
        .await;
    assert_eq!(page["pendingInputs"], json!([]));
    assert_eq!(page["deliveryBlocker"]["stage"], "model");
    assert_eq!(page["deliveryBlocker"]["errorCode"], "MODEL_UNAVAILABLE");
    assert_eq!(page["deliveryBlocker"]["pendingCount"], 1);
    let blocker = page["deliveryBlocker"].to_string();
    assert!(!blocker.contains("还在吗") && !blocker.contains("private-token"));
    assert!(
        client
            .take_matching_notification(|event| {
                event["method"] == "project.bot.changed"
                    && event["params"]["workspaceIds"] == json!([ws_id])
            })
            .is_some()
    );

    // Subsequent heartbeats must NOT spam duplicate error cards for the same input.
    tokio::time::sleep(Duration::from_millis(250)).await;
    let conv_after = client
        .call(
            "project.bot.readConversation",
            json!({ "workspaceId": ws_id }),
        )
        .await;
    let card_count = conv_after["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["card"] == "agent_unavailable")
        .count();
    assert_eq!(
        card_count, 1,
        "heartbeat must not spam duplicate model-error cards"
    );

    client.shutdown(handle).await;
}

#[tokio::test]
async fn queued_question_answer_clears_needs_you_before_consume_and_emits_on_consume() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let ws_dir = dir.path().join("ws-queued-attention");
    std::fs::create_dir_all(&ws_dir).unwrap();

    // Seed bot + open reply question
    let seed_host = NativeProjectHost::new(&home, "0.1.0-test", Some(2)).unwrap();
    let (entry, profile) = seed_host
        .bind_workspace(&ws_dir, Some("QueuedAttentionBot"))
        .unwrap();
    let ws_id = entry.workspace_id.clone();
    seed_live_catalog(&home, &Some(make_test_loader(String::new())));
    let conv_id = seed_host.logical_main(&profile).unwrap();
    let question = logical_fixture::seed_reply(
        &seed_host,
        &ws_id,
        "before-question",
        "Ask",
        json!({"role":"assistant","kind":"agent_reply","content":"Which option?","question":{"options":["Option 1","Option 2"]}}),
    );
    let card_id = format!("card:question:reply:{question}");
    // Initialize coordination index so view="cards" succeeds cleanly.
    let _ = seed_host.ensure_lease(&ws_id);
    seed_host
        .recover_workspace_barrier(&ws_id, &CancellationToken::new())
        .await
        .unwrap();
    let _ = seed_host.release_lease(&ws_id);
    drop(seed_host);

    // Mock model server that holds the response until we release a gate so we can
    // prove `conversationChanged` fires immediately after `consume()`, BEFORE the turn ends.
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let release_rx = Arc::new(tokio::sync::Mutex::new(Some(release_rx)));
    let (model_started_tx, model_started_rx) = tokio::sync::oneshot::channel::<()>();
    let model_started_tx = Arc::new(tokio::sync::Mutex::new(Some(model_started_tx)));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let endpoint = format!("http://{addr}/v1/chat/completions");
    let sse_stop = CancellationToken::new();
    let sse_cancel = sse_stop.clone();
    {
        let release_rx = Arc::clone(&release_rx);
        let model_started_tx = Arc::clone(&model_started_tx);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = sse_cancel.cancelled() => break,
                    Ok((mut stream, _)) = listener.accept() => {
                        let _ = read_http_request(&mut stream).await;
                        if let Some(tx) = model_started_tx.lock().await.take() {
                            let _ = tx.send(());
                        }
                        if let Some(rx) = release_rx.lock().await.take() {
                            let _ = rx.await;
                        }
                        let body = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Option 1 received.\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                    }
                }
            }
        });
    }

    let (mut client, handle) = spawn_live_server(&home, Some(make_test_loader(endpoint))).await;

    // 1. Before answering (host still disabled so consume() CANNOT run yet):
    let list_before = client.call("project.bot.list", json!({})).await;
    assert_eq!(list_before["items"][0]["state"]["needsYou"], 1);
    let att_before = client
        .call("project.bot.listAttention", json!({ "workspaceId": ws_id }))
        .await;
    assert_eq!(att_before["items"].as_array().unwrap().len(), 1);
    let cards_before = client
        .call(
            "project.bot.readConversation",
            json!({ "workspaceId": ws_id, "view": "cards" }),
        )
        .await;
    assert_eq!(
        cards_before["cards"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["cardId"] == card_id)
            .unwrap()["resolvedState"],
        "open"
    );

    // 2. Submit answer while host is disabled -> stays unconsumed in input-queue.jsonl!
    let submit = client
        .call(
            "project.bot.submitInput",
            json!({
                "workspaceId": ws_id,
                "inputId": "ans-live-1",
                "text": "Option 1",
                "answerTo": card_id,
            }),
        )
        .await;
    assert_eq!(submit["ok"], true, "submitInput failed: {submit}");

    // Immediately after submit (BEFORE consume()), needsYou / listAttention / cards must all reflect closure!
    let list_queued = client.call("project.bot.list", json!({})).await;
    assert_eq!(list_queued["items"][0]["state"]["needsYou"], 0);
    let att_queued = client
        .call("project.bot.listAttention", json!({ "workspaceId": ws_id }))
        .await;
    assert!(att_queued["items"].as_array().unwrap().is_empty());
    let cards_queued = client
        .call(
            "project.bot.readConversation",
            json!({ "workspaceId": ws_id, "view": "cards" }),
        )
        .await;
    assert_eq!(
        cards_queued["cards"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["cardId"] == card_id)
            .unwrap()["resolvedState"],
        "resolved"
    );

    // Second submission for the same closed question must be rejected as QUESTION_CLOSED.
    let dup = client
        .call(
            "project.bot.submitInput",
            json!({
                "workspaceId": ws_id,
                "inputId": "ans-live-2",
                "text": "Option 1",
                "answerTo": card_id,
            }),
        )
        .await;
    assert_eq!(dup["ok"], false);
    assert_eq!(dup["code"], "QUESTION_CLOSED");

    // 3. Enable host so consume() runs and the model turn blocks on our gate.
    //    `conversationChanged` with `conversationId` must fire immediately upon consume(),
    //    BEFORE the gated model turn completes!
    client.notifications.clear();
    client
        .call(
            "project.bot.hostConfigure",
            json!({ "enabled": true, "heartbeatIntervalMs": 60 }),
        )
        .await;

    tokio::time::timeout(Duration::from_secs(5), model_started_rx)
        .await
        .expect("model turn did not start")
        .unwrap();

    let consumed_notif = client
        .wait_for_notification(
            Duration::from_secs(3),
            "conversationChanged after consume before turn finishes",
            |n| {
                n["method"] == "project.bot.conversationChanged"
                    && n["params"]["workspaceId"] == ws_id
                    && n["params"]["conversationId"] == conv_id
            },
        )
        .await;
    assert_eq!(consumed_notif["params"]["conversationId"], conv_id);

    // Release gated model turn and shut down cleanly.
    let _ = release_tx.send(());
    sse_stop.cancel();
    client.shutdown(handle).await;
}

#[tokio::test]
async fn adr143_coordination_rpc_paginates_and_commits_the_user_receipt() {
    use peer_protocol::{
        CoordinationEscalationReason, EscalateWorkerQuestion, ParentNoticeKind,
        ParentNoticePayload, ParentQuestionPayload,
    };
    use peer_runtime::parent_coordination::journal::{
        Binding, Command, DispatchSource, Transaction,
    };

    let fixture = TempDir::new().unwrap();
    let home = fixture.path().join("home");
    let workspace_path = fixture.path().join("workspace");
    let other_path = fixture.path().join("other");
    fs::create_dir_all(&workspace_path).unwrap();
    fs::create_dir_all(&other_path).unwrap();
    let host = NativeProjectHost::new(&home, "0.1.0-test", Some(2)).unwrap();
    let (registry, profile) = host
        .bind_workspace(&workspace_path, Some("Coordination RPC"))
        .unwrap();
    let (other, _) = host.bind_workspace(&other_path, Some("Other Bot")).unwrap();
    let workspace = registry.workspace_id;
    let parent = profile.agent_conversation_id.unwrap();
    host.ensure_lease(&workspace).unwrap();
    let at = peer_project_agent::now_iso();
    let conversation = host
        .conversations()
        .create(
            &peer_store::NewConversation {
                title: "Worker",
                workspace_path: workspace_path.to_str(),
                mode: "chat",
                created_at: &at,
            },
            None,
        )
        .unwrap();
    let worker = conversation["id"].as_str().unwrap();
    let session = "session-coordination-rpc";
    let plan = "plan-coordination-rpc";
    host.supervisor().save_plan_json(&json!({
        "planId":plan,"conversationId":worker,"title":"Choose format",
        "targetWorkspacePath":workspace_path,"status":"accepted","updatedAt":at,
        "delegationOrigin":{"phase":"running","workspaceId":workspace,"parentConversationId":parent,"sessionId":session,
            "workerConversationId":worker,"followUpEpoch":0,"executionGeneration":"epoch-0","depth":1,"readOnly":true},
        "runner":{"status":"blocked","blockedReason":"waiting_parent_agent"},
    })).unwrap();
    let binding = Binding {
        workspace_id: workspace.clone(),
        parent_conversation_id: parent,
        session_id: session.into(),
        follow_up_epoch: 0,
        execution_epoch: "epoch-0".into(),
        goal_revision: 0,
        plan_id: plan.into(),
        worker_conversation_id: worker.into(),
        matter_id: None,
        target_conversation_id: None,
    };
    let transaction = |command| Transaction {
        binding: binding.clone(),
        at: at.clone(),
        now_ms: now_ms(),
        command,
    };
    let admitted = host
        .coordination()
        .append_event(
            &workspace,
            transaction(Command::Notice {
                call_id: "notice-for-rpc".into(),
                payload: ParentNoticePayload {
                    kind: ParentNoticeKind::AdvisoryBlocker,
                    summary: "Check a second source.".into(),
                    detail: None,
                    needs_parent_action: true,
                    options: vec![],
                    artifact_refs: vec![],
                },
            })
            .event(),
        )
        .unwrap();
    let notice_id = admitted.state["agentMessages"]
        .as_object()
        .unwrap()
        .keys()
        .next()
        .unwrap()
        .clone();
    host.coordination()
        .append_event(
            &workspace,
            transaction(Command::RecordDispatch {
                source: DispatchSource::Notice(notice_id.clone()),
                helper_session_id: "helper-rpc".into(),
                summary: "Confirm source".into(),
            })
            .event(),
        )
        .unwrap();
    let question:ParentQuestionPayload = serde_json::from_value(json!({
        "question":"Output format?","options":[{"id":"brief","label":"Brief","summary":"One paragraph"}]
    })).unwrap();
    let state = host
        .coordination()
        .append_event(
            &workspace,
            transaction(Command::Question {
                call_id: "question".into(),
                legacy_request_id: None,
                payload: question,
                checkpoint_ref: "mock-checkpoint".into(),
                max_rounds: 6,
                answer_observed_without_progress: false,
            })
            .event(),
        )
        .unwrap();
    let request = state.state["agentRequests"]
        .as_object()
        .unwrap()
        .keys()
        .next()
        .unwrap()
        .clone();
    host.coordination()
        .append_event(
            &workspace,
            transaction(Command::Escalate {
                input: EscalateWorkerQuestion {
                    request_id: Some(request.clone()),
                    source_notice_id: None,
                    expected_revision: 1,
                    reason: CoordinationEscalationReason::ProductAmbiguity,
                    parent_rationale: "The output contract is open.".into(),
                    recommended_option_id: None,
                    question: None,
                    options: None,
                },
            })
            .event(),
        )
        .unwrap();
    host.close();

    let (mut client, handle) = spawn_live_server(&home, None).await;
    let latest = client
        .call(
            "project.session.coordination_log",
            json!({
                "workspaceId":workspace,"sessionId":session,"limit":1
            }),
        )
        .await;
    assert_eq!(latest["highWatermark"], "4");
    assert_eq!(latest["items"][0]["seq"], "4");
    let cursor = latest["nextCursor"].as_str().unwrap();
    let older = client
        .call(
            "project.session.coordination_log",
            json!({
                "workspaceId":workspace,"sessionId":session,"limit":1,"beforeCursor":cursor
            }),
        )
        .await;
    assert_eq!(older["highWatermark"], "4");
    assert_eq!(older["items"][0]["seq"], "3");
    let dispatch_page = client.call("project.session.coordination_log", json!({
        "workspaceId":workspace,"sessionId":session,"limit":2,"beforeCursor":older["nextCursor"]
    })).await;
    assert!(dispatch_page["nextCursor"].is_null());
    assert_eq!(dispatch_page["items"][0]["kind"], "notice");
    assert_eq!(dispatch_page["items"][1]["kind"], "parent_dispatch");
    assert_eq!(
        dispatch_page["items"][1]["relatedItemIds"],
        json!([notice_id, "helper-rpc"])
    );
    for (params, code) in [
        (
            json!({"workspaceId":workspace,"sessionId":session,"beforeCursor":format!("{cursor}broken")}),
            "coordination_cursor_invalid",
        ),
        (
            json!({"workspaceId":other.workspace_id,"sessionId":session}),
            "out_of_scope",
        ),
        (
            json!({"workspaceId":workspace,"sessionId":session,"matterId":"matter"}),
            "coordination_query_invalid",
        ),
    ] {
        let result = client
            .call("project.session.coordination_log", params)
            .await;
        assert_eq!(result["code"], code);
    }
    let enabled = client
        .call(
            "project.bot.hostConfigure",
            json!({"enabled":true,"heartbeatIntervalMs":60_000}),
        )
        .await;
    assert_eq!(enabled["ok"], true);
    let answer = json!({
        "workspaceId":workspace,"requestId":request,"expectedRevision":2,"chosenOptionId":"brief",
        "actionKind":"answer","actorRef":"user:local","inputId":"rpc-choice"
    });
    let response = client
        .call(
            "project.session.submit_coordination_decision",
            answer.clone(),
        )
        .await;
    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(response["receipt"]["chosenOption"]["id"], "brief");
    let retry = client
        .call("project.session.submit_coordination_decision", answer)
        .await;
    assert_eq!(retry["code"], "coordination_request_stale");

    let latest = client
        .call(
            "project.session.coordination_log",
            json!({"workspaceId":workspace,"sessionId":session}),
        )
        .await;
    assert_eq!(latest["highWatermark"], "5");
    assert_eq!(latest["items"][4]["kind"], "user_decision");
    client.shutdown(handle).await;
}

#[tokio::test]
async fn matter_threads_share_provider_system_bytes_and_isolate_interleaved_replies() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let ws_dir = temp.path().join("workspace");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws_dir).unwrap();
    peer_project_agent::memory::migration::migrate_rc46(&home, &|_| Ok(())).unwrap();
    let (endpoint, recorded, stop) = spawn_mock_sse_queue(
        [
            "Root reply",
            "A first reply",
            "B first reply",
            "A second reply",
        ]
        .into_iter()
        .map(sse_text_response)
        .collect(),
        "Later reply",
    )
    .await;
    let (mut client, handle) = spawn_live_server(&home, Some(make_test_loader(endpoint))).await;
    client
        .call(
            "project.bot.hostConfigure",
            json!({"enabled":true,"heartbeatIntervalMs":60}),
        )
        .await;
    let bot = client
        .call(
            "project.bot.create",
            json!({"path":ws_dir,"name":"Thread Bot","startFamiliarize":false}),
        )
        .await;
    let ws = bot["profile"]["workspaceId"].as_str().unwrap();
    assert!(peer_project_agent::memory::policy::effective_memory_policy(&home, ws).use_memory);
    let memory_dir = home.join("projects").join(ws).join("memory");
    fs::create_dir_all(memory_dir.join("topics")).unwrap();
    fs::write(
        memory_dir.join("MEMORY.md"),
        "---\nid: default-handbook\ntitle: Shared handbook\nkind: decision\ntrust: stated\nstatus: active\npinned: false\nupdated_at: 2026-01-01T00:00:00Z\n---\nA shared managed index marker.",
    )
    .unwrap();
    fs::write(
        memory_dir.join("topics/shared-handbook.md"),
        "---\nid: shared-handbook\ntitle: Shared handbook topic\nkind: decision\ntrust: stated\nstatus: active\npinned: false\nupdated_at: 2026-01-01T00:00:00Z\n---\nA private handbook topic body.",
    )
    .unwrap();
    let mut ids = Vec::new();
    for title in ["Alpha Matter", "Beta Matter"] {
        let matter = client.call("project.matter.create",json!({
            "workspaceId":ws,"operationId":title.replace(' ', "-"),
            "brief":{"title":title,"goal":format!("{title} exclusive goal"),"doneMeans":"Evidence is checked"}
        })).await;
        ids.push(matter["matterId"].as_str().unwrap().to_owned());
    }
    for (n, (target, needle)) in [
        (None, "Root reply"),
        (Some(&ids[0]), "A first reply"),
        (Some(&ids[1]), "B first reply"),
        (Some(&ids[0]), "A second reply"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut input = json!({"workspaceId":ws,"inputId":format!("thread-{n}"),"text":format!("Input marker {n}")});
        let read = json!({"workspaceId":ws});
        if let Some(target) = target {
            input["matterId"] = json!(target);
        }
        if n == 3 {
            let revised = client.call("project.matter.update",json!({
                "workspaceId":ws,"matterId":ids[0],"operationId":"revise-alpha","revision":1,
                "briefRevision":1,
                "patch":{"brief":{"title":"Alpha Matter","goal":"Revised Alpha exclusive goal","doneMeans":"Evidence is checked"}},
            })).await;
            assert_eq!(revised["briefRevision"], 2, "{revised}");
            let note = client.call("project.matter.comment",json!({
                "workspaceId":ws,"matterId":ids[0],"operationId":"activity-marker","body":"A-only comment marker",
            })).await;
            assert_eq!(note["ok"], true, "{note}");
        }
        let accepted = client.call("project.bot.submitInput", input.clone()).await;
        assert_eq!(accepted["ok"], true, "{accepted}");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        loop {
            let history = client
                .call("project.bot.readConversation", read.clone())
                .await;
            if history["messages"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|row| row["content"] == needle)
            {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "missing {needle}: {history}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    let ask = client.call("project.matter.update", json!({
        "workspaceId":ws,"matterId":ids[1],"operationId":"ask-b","revision":1,
        "patch":{"decision":{"context":"Choose next step","question":"Which option should we use?",
            "options":[{"id":"left","label":"Left"},{"id":"right","label":"Right"}]}},
    })).await;
    assert_eq!(ask["status"], "waiting", "{ask}");
    let detail = client
        .call(
            "project.matter.get",
            json!({"workspaceId":ws,"matterId":ids[1]}),
        )
        .await;
    let answered = client.call("project.matter.answer_decision", json!({
        "workspaceId":ws,"matterId":ids[1],"operationId":"answer-b","revision":2,
        "answer":{"requestId":detail["matter"]["needsYouDecision"]["requestId"],"text":"Please keep the default"},
    })).await;
    assert_eq!(answered["ok"], true, "{answered}");
    // An answer without a creating run records the fact but cannot start a model.
    let quiet = client
        .call("project.bot.readConversation", json!({"workspaceId":ws}))
        .await;
    assert_eq!(
        quiet["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["kind"] == "agent_reply")
            .count(),
        4,
        "{quiet}"
    );
    for id in &ids {
        let archived = client
            .call(
                "project.bot.readConversation",
                json!({"workspaceId":ws,"matterId":id}),
            )
            .await;
        assert_eq!(archived["code"], "HistoricalSourceUnavailable");
        let denied=client.call("project.bot.submitInput",json!({"workspaceId":ws,"inputId":"denied","conversationId":id,"matterId":id,"text":"blocked"})).await;
        assert_eq!(denied["code"], "UPGRADE_REQUIRED", "{denied}");
    }
    let rows = recorded.lock().await;
    assert_eq!(rows.len(), 4);
    let systems: Vec<_> = rows
        .iter()
        .map(|request| {
            request["messages"]
                .as_array()
                .unwrap()
                .iter()
                .find(|message| message["role"] == "system")
                .unwrap()["content"]
                .as_str()
                .unwrap()
        })
        .collect();
    for system in &systems[1..] {
        assert!(!system.contains("peer matter create"));
        assert!(!system.contains("Shared handbook topic"));
    }
    assert!(!systems[0].contains("Shared handbook topic"));
    assert!(turn_overlay(&rows[0]).contains("Shared handbook topic"));
    for row in &rows[1..] {
        assert!(!turn_overlay(row).contains("Shared handbook topic"));
    }
    let requests: Vec<_> = rows.iter().map(Value::to_string).collect();
    assert!(requests.iter().all(|request| {
        !request.contains("A shared managed index marker.")
            && !request.contains("A private handbook topic body.")
    }));
    assert!(!requests[0].contains("exclusive goal"));
    assert!(requests[1].contains("Alpha Matter exclusive goal"));
    assert!(!requests[1].contains("Beta Matter exclusive goal"));
    assert!(!requests[2].contains("A first reply"));
    assert!(!requests[3].contains("B first reply"));
    assert!(requests[3].contains("Revised Alpha exclusive goal"));
    assert!(requests[3].contains("A-only comment marker"));
    for request in &requests[1..] {
        assert!(!request.contains("Root reply"));
        assert!(!request.contains("Input marker 0"));
    }
    drop(rows);
    client.shutdown(handle).await;
    stop.cancel();
}

#[tokio::test]
async fn external_lease_preserves_pending_echo_and_obsolete_cursor_cannot_change_delivery() {
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    seed_live_catalog(home.path(), &Some(make_test_loader(String::new())));
    let terminal =
        NativeProjectHost::new_for_surface(home.path(), HostSurface::Tui, "test", None).unwrap();
    let (entry, _) = terminal
        .bind_workspace(workspace.path(), Some("Foreign lease"))
        .unwrap();
    let ws = entry.workspace_id;
    terminal.ensure_lease(&ws).unwrap();
    let (mut client, handle) = spawn_live_server(home.path(), None).await;
    client
        .call(
            "project.bot.hostConfigure",
            json!({"enabled": true, "heartbeatIntervalMs": 60}),
        )
        .await;
    let submitted = client
        .call(
            "project.bot.submitInput",
            json!({
                "workspaceId": ws, "inputId": "receipt", "text": "?", "surface": "desktop"
            }),
        )
        .await;
    assert_eq!(submitted["ok"], true);
    let query = json!({"workspaceId":ws,"view":"interactions"});
    let page = client
        .call("project.bot.readConversation", query.clone())
        .await;
    assert_eq!(page["pendingInputs"][0]["text"], "?");
    assert_eq!(page["pendingInputs"][0]["inputId"], "receipt");
    assert_eq!(page["deliveryBlocker"]["leaseOwnerSurface"], "tui");
    assert_eq!(
        page["deliveryBlocker"]["suggestedActions"],
        json!(["take_over"])
    );
    let diagnostics = client.call("project.bot.diagnostics", json!({})).await;
    assert_eq!(
        diagnostics["report"]["bots"][0]["inputDeliveryBlocker"]["leaseOwnerSurface"],
        "tui"
    );
    assert!(!diagnostics.to_string().contains("pendingInputs"));

    let cursor = home
        .path()
        .join("project-runtime")
        .join(&ws)
        .join("input-cursor.json");
    fs::write(&cursor, r#"{"inputId":"absent"}"#).unwrap();
    let id = anchor(home.path(), &ws, "receipt");
    assert_eq!(
        client
            .call("project.bot.readConversation", query.clone())
            .await["pendingInputs"][0]["inputId"],
        "receipt"
    );
    terminal.release_lease(&ws).unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let page = client
            .call("project.bot.readConversation", query.clone())
            .await;
        if page["messages"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|m| m["id"] == id))
        {
            assert_eq!(page["pendingInputs"], json!([]));
            assert_eq!(page["pendingInputsTotal"], 0);
            assert!(page.get("pendingInputsErrorCode").is_none());
            assert_eq!(
                fs::read_to_string(&cursor).unwrap(),
                r#"{"inputId":"absent"}"#
            );
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "{page}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    client.shutdown(handle).await;
}

#[tokio::test]
async fn canonical_and_error_card_write_failure_remain_visible_in_diagnostics() {
    let home = TempDir::new().unwrap();
    seed_live_catalog(home.path(), &Some(make_test_loader(String::new())));
    let workspace = TempDir::new().unwrap();
    let (mut client, handle) = spawn_live_server(home.path(), None).await;
    client
        .call(
            "project.bot.hostConfigure",
            json!({"enabled":true,"heartbeatIntervalMs":60}),
        )
        .await;
    let created = client
        .call(
            "project.bot.create",
            json!({"path":workspace.path(),"startFamiliarize":false}),
        )
        .await;
    let ws = created["profile"]["workspaceId"].as_str().unwrap();
    let bot = BotProfileStore::new(home.path())
        .read(ws)
        .unwrap()
        .registration_id
        .unwrap();
    let k = peer_store::matter::v10::MatterKernelV10::open_live(home.path()).unwrap();
    let conversation = k.logical_for_bot(ws, &bot).unwrap().unwrap();
    let dir = home
        .path()
        .join("project-runtime")
        .join(sha256_hex(conversation.as_bytes()));
    fs::create_dir_all(&dir).unwrap();
    let body = dir.join("0.jsonl");
    let original = fs::read(&body).unwrap_or_default();
    fs::write(&body, b"corrupt /private/hidden-provider-token\n").unwrap();
    let submitted = client.call("project.bot.submitInput", json!({"workspaceId":ws,"inputId":"write-blocked","text":"private message body","surface":"desktop"})).await;
    assert_eq!(submitted["ok"], true);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let status = client
            .call("project.bot.hostStatus", json!({"workspaceId":ws}))
            .await;
        if status["inputDeliveryBlockers"][ws]["stage"] == "commit" {
            assert_eq!(status["inputDeliveryBlockers"][ws]["pendingCount"], 1);
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "{status}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let diagnostic = client.call("project.bot.diagnostics", json!({})).await;
    assert_eq!(
        diagnostic["report"]["bots"][0]["inputDeliveryBlocker"]["errorCode"],
        "BACKGROUND_HISTORY_CORRUPT"
    );
    for private in ["private message body", "/private/", "hidden-provider-token"] {
        assert!(!diagnostic.to_string().contains(private), "{diagnostic}");
    }
    assert!(
        client
            .take_matching_notification(|event| {
                event["method"] == "project.bot.changed"
                    && event["params"]["workspaceIds"] == json!([ws])
            })
            .is_some()
    );
    let blocked = k
        .blocked_input_delivery(ws, &bot, &conversation)
        .unwrap()
        .unwrap();
    let refused = client
        .call(
            "project.bot.retry",
            json!({"workspaceId":ws,"delivery":true}),
        )
        .await;
    assert_eq!(refused["code"], "BACKGROUND_HISTORY_CORRUPT", "{refused}");
    assert_eq!(
        k.blocked_input_delivery(ws, &bot, &conversation).unwrap(),
        Some(blocked)
    );
    fs::write(&body, original).unwrap();
    let response = client
        .call(
            "project.bot.retry",
            json!({"workspaceId":ws,"delivery":true}),
        )
        .await;
    assert_eq!(response["ok"], true);
    tokio::time::timeout(Duration::from_secs(5), async {
        while !fs::read_to_string(&body).unwrap().contains("write-blocked") {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        fs::read_to_string(&body)
            .unwrap()
            .lines()
            .filter(|line| line.contains("write-blocked"))
            .count(),
        1
    );
    client.shutdown(handle).await;
}

#[tokio::test]
async fn adr145_direct_approval_waits_for_desktop_decision_and_stays_out_of_work_cards() {
    check_adr145_desktop_direct_approval("approve", Some("once"), "approved", false).await;
}

#[tokio::test]
async fn adr145_direct_approval_accepts_reject_with_null_duration_without_writing() {
    check_adr145_desktop_direct_approval("reject", None, "denied", false).await;
}

#[tokio::test]
async fn adr145_legacy_desktop_bot_denial_does_not_dispatch_the_write() {
    check_adr145_desktop_direct_approval("deny", Some("once"), "denied", true).await;
}

async fn check_adr145_desktop_direct_approval(
    decision: &'static str,
    duration: Option<&str>,
    expected_state: &str,
    legacy_bot: bool,
) {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let checkout = temp.path().join("checkout");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&checkout).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let model_server = tokio::spawn(async move {
        for turn in 0..2 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let request = read_http_request(&mut socket).await;
            let request = request.split_once("\r\n\r\n").unwrap().1;
            let body: Value = serde_json::from_str(request).unwrap();
            let response = if turn == 0 {
                let names: Vec<_> = body["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|tool| tool["function"]["name"].as_str())
                    .collect();
                assert!(names.contains(&"write_file"));
                for excluded in ["update_plan", "request_parent_input", "notify_parent"] {
                    assert!(!names.contains(&excluded));
                }
                sse_tool_call_response(
                    "direct-write",
                    "write_file",
                    r#"{"path":"direct.txt","content":"approved on Desktop"}"#,
                )
            } else {
                assert!(
                    body["messages"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|row| row["role"] == "tool")
                );
                sse_text_response(if decision == "approve" {
                    "The file is ready."
                } else {
                    "The write was declined."
                })
            };
            write_sse_reply(&mut socket, &response).await;
        }
    });
    let (mut client, handle) = spawn_live_server(&home, Some(make_test_loader(endpoint))).await;
    let created = client
        .call(
            "project.bot.create",
            json!({
                "path":checkout,"name":"Direct approval","startFamiliarize":false,
            }),
        )
        .await;
    assert_eq!(created["ok"], true, "{created}");
    let workspace = created["profile"]["workspaceId"].as_str().unwrap();
    let conversation = created["profile"]["agentConversationId"].as_str().unwrap();
    if legacy_bot {
        peer_store::ConversationStore::new(&home)
            .create_project_conversation(
                &peer_store::NewProjectConversation {
                    id: Some(conversation),
                    title: "Legacy",
                    workspace_id: workspace,
                    workspace_path: checkout.to_str(),
                    role: "project_agent",
                    mode: "project_agent",
                    parent_conversation_id: None,
                    created_at: "2026-12-12T00:00:00.000Z",
                },
                None,
                None,
            )
            .unwrap();
        peer_store::ConversationStore::new(&home)
            .fixture_edit_metadata(conversation, |metadata| {
                assert_eq!(metadata["role"], "project_agent");
                metadata["mode"] = json!("chat");
            })
            .unwrap();
    }
    client
        .call("project.bot.hostConfigure", json!({"enabled":true}))
        .await;
    let submitted = client.call("project.bot.submitInput", json!({
        "workspaceId":workspace,"inputId":"submit-direct","surface":"desktop","text":"Write direct.txt",
    })).await;
    assert_eq!(submitted["ok"], true, "{submitted}");

    let card = tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            let response = client
                .call(
                    "project.bot.listApprovals",
                    json!({
                        "workspaceId":workspace,"conversationId":conversation,"directTurn":true,
                    }),
                )
                .await;
            if let Some(card) = response["directCards"]
                .as_array()
                .and_then(|cards| cards.first())
            {
                break card.clone();
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("live Desktop approval did not appear");
    let approval_id = card["refs"]["approvalId"].as_str().unwrap();
    assert!(card["refs"]["turnId"].is_string() && card["refs"]["toolCallId"].is_string());
    assert!(
        card["approvalReview"]
            .as_str()
            .unwrap()
            .contains("direct.txt")
    );
    assert!(!checkout.join("direct.txt").exists());

    let current = client
        .call(
            "project.bot.readConversation",
            json!({
                "workspaceId":workspace,"view":"cards",
            }),
        )
        .await;
    assert_eq!(current["ok"], true, "{current}");
    assert!(
        !current["cards"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["refs"]["approvalId"] == approval_id)
    );
    let approvals = client
        .call(
            "project.bot.listApprovals",
            json!({"workspaceId":workspace}),
        )
        .await;
    assert_eq!(approvals["approvals"], json!([]), "{approvals}");
    let work = client
        .call("project.bot.listSessions", json!({"workspaceId":workspace}))
        .await;
    assert!(
        work["sessions"].as_array().is_some_and(Vec::is_empty),
        "{work}"
    );
    for (invalid, code) in [
        ("always", "INVALID_APPROVAL_DURATION"),
        ("denied", "INVALID_APPROVAL_DURATION"),
        ("task", "INVALID_INPUT"),
    ] {
        let refused = client.call("project.bot.decideApproval",json!({
            "workspaceId":workspace,"approvalId":approval_id,"decision":"approve","duration":invalid
        })).await;
        assert_eq!(refused["code"], code, "{refused}");
        assert!(!checkout.join("direct.txt").exists());
    }
    let receipt = client.call("project.bot.decideApproval", json!({
        "workspaceId":workspace,"approvalId":approval_id,"decision":decision,"duration":duration,
    })).await;
    assert_eq!(receipt["ok"], true, "{receipt}");
    assert_eq!(receipt["approval"]["state"], expected_state, "{receipt}");
    assert!(receipt["approval"]["planId"].is_null() && receipt["approval"]["sessionId"].is_null());

    tokio::time::timeout(Duration::from_secs(8), model_server)
        .await
        .unwrap()
        .unwrap();
    if decision == "approve" {
        assert_eq!(
            fs::read_to_string(checkout.join("direct.txt")).unwrap(),
            "approved on Desktop"
        );
    } else {
        assert!(!checkout.join("direct.txt").exists());
    }
    let reply = expect_direct_reply_step(
        &mut client,
        json!({"workspaceId":workspace,"view":"interactions","presentationOnly":true}),
        "direct.txt",
    )
    .await;
    assert_eq!(reply["turnId"], card["refs"]["turnId"]);
    assert_eq!(
        reply["directSteps"][0]["toolCallId"],
        card["refs"]["toolCallId"]
    );
    assert_eq!(
        reply["directSteps"][0]["status"],
        if decision == "approve" {
            "succeeded"
        } else {
            "skipped"
        }
    );
    assert!(!reply.to_string().contains("approved on Desktop"));
    let full = client
        .call(
            "project.bot.readConversation",
            json!({
                "workspaceId":workspace,"processFor":reply["id"],
            }),
        )
        .await;
    let call = &full["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["kind"] == "agent_turn")
        .unwrap()["rounds"][0]["toolCalls"][0];
    assert_eq!(call["toolCallId"], card["refs"]["toolCallId"]);
    if decision == "approve" {
        assert!(
            call["evidenceRef"]
                .as_str()
                .is_some_and(|reference| reference.starts_with("tool-result://"))
        );
    }

    drop(client);
    handle.abort();
}

async fn direct_approval_card(
    client: &mut LiveTestClient,
    workspace: &str,
    conversation: &str,
) -> Value {
    tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            let result = client
                .call(
                    "project.bot.listApprovals",
                    json!({
                        "workspaceId":workspace,"conversationId":conversation,"directTurn":true,
                    }),
                )
                .await;
            if let Some(card) = result["directCards"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|card| card["approvalReview"].is_string())
            {
                return card.clone();
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("open direct approval")
}

async fn expect_direct_reply_step(
    client: &mut LiveTestClient,
    scope: Value,
    target: &str,
) -> Value {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let result = client
                .call("project.bot.readConversation", scope.clone())
                .await;
            if let Some(reply) = result["messages"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|row| {
                    row["kind"] == "agent_reply" && row["directSteps"][0]["target"] == target
                })
            {
                assert_eq!(reply["directSteps"].as_array().unwrap().len(), 1);
                assert!(reply["rounds"].is_null(), "{reply}");
                return reply.clone();
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing direct step for {target:?} in {scope}"))
}

async fn expect_thread_reply(client: &mut LiveTestClient, scope: Value, reply: &str) {
    let wait = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let result = client
                .call("project.bot.readConversation", scope.clone())
                .await;
            if result["messages"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|row| row["content"] == reply)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await;
    if wait.is_err() {
        let last = client
            .call("project.bot.readConversation", scope.clone())
            .await;
        let status = client
            .call(
                "project.bot.hostStatus",
                json!({"workspaceId":scope["workspaceId"]}),
            )
            .await;
        panic!("expected thread reply {reply:?}, history: {last}, status: {status}");
    }
}

#[tokio::test]
async fn adr145_parked_matter_lets_a_sibling_park_and_finish_first() {
    let home = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    let (endpoint, observed, stop) = spawn_mock_sse_queue(
        vec![
            sse_tool_call_response(
                "alpha-call",
                "write_file",
                r#"{"path":"alpha.txt","content":"alpha"}"#,
            ),
            sse_tool_call_response(
                "beta-call",
                "write_file",
                r#"{"path":"beta.txt","content":"beta"}"#,
            ),
            sse_text_response("Beta completed first."),
            sse_text_response("Alpha completed second."),
        ],
        "Unexpected redispatch.",
    )
    .await;
    let (mut client, handle) =
        spawn_live_server(home.path(), Some(make_test_loader(endpoint))).await;
    let bot = client
        .call(
            "project.bot.create",
            json!({
                "path":checkout.path(),"name":"Parked Bot","startFamiliarize":false
            }),
        )
        .await;
    let ws = bot["profile"]["workspaceId"].as_str().unwrap();
    client
        .call(
            "project.bot.hostConfigure",
            json!({"enabled":true,"heartbeatIntervalMs":150}),
        )
        .await;
    let mut matters = Vec::new();
    let mut logical = String::new();
    for (label, input) in [("Alpha", "alpha-input"), ("Beta", "beta-input")] {
        let matter = client.call("project.matter.create", json!({
            "workspaceId":ws,"operationId":format!("create-{input}"),
            "brief":{"title":label,"goal":"Check approvals","doneMeans":"Write the named marker"}
        })).await;
        let matter = matter["matterId"].as_str().unwrap().to_owned();
        let accepted = client.call("project.bot.submitInput", json!({
            "workspaceId":ws,"matterId":matter,"inputId":input,"surface":"desktop","text":format!("Write {label}")
        })).await;
        assert_eq!(accepted["ok"], true, "{accepted}");
        let l = accepted["input"]["logicalConversationId"].as_str().unwrap();
        if logical.is_empty() {
            logical = l.to_owned()
        } else {
            assert_eq!(logical, l)
        }
        let card = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let result = client
                    .call(
                        "project.bot.listApprovals",
                        json!({"workspaceId":ws,"conversationId":logical,"directTurn":true}),
                    )
                    .await;
                if let Some(card) =
                    result["directCards"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|c| {
                            c["approvalReview"].is_string()
                                && !matters.iter().any(|(_, id): &(String, String)| {
                                    c["refs"]["approvalId"] == *id
                                })
                        })
                {
                    break card.clone();
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("pending L approval");
        assert_eq!(card["refs"]["conversationId"], logical);
        matters.push((
            matter,
            card["refs"]["approvalId"].as_str().unwrap().to_owned(),
        ));
    }
    assert_eq!(observed.lock().await.len(), 2);
    let both = client
        .call(
            "project.bot.listApprovals",
            json!({"workspaceId":ws,"directTurn":true,"conversationId":logical}),
        )
        .await;
    assert_eq!(both["directCards"].as_array().unwrap().len(), 2);
    let k = peer_store::matter::v10::MatterKernelV10::open_live(home.path()).unwrap();
    let bot_id = peer_project_agent::BotProfileStore::new(home.path())
        .read(ws)
        .unwrap()
        .registration_id
        .unwrap();
    let queue = k.handoff_queue(ws, &bot_id, &logical).unwrap();
    assert_eq!(queue.blockers, ["active_run"]);
    assert!(queue.discardable.is_empty());
    drop(k);
    let first = &matters[0];
    let second = &matters[1];
    let decision = client
        .call(
            "project.bot.decideApproval",
            json!({
                "workspaceId":ws,"approvalId":second.1,"decision":"approve","duration":"once"
            }),
        )
        .await;
    assert!(
        decision["approval"]["state"] == "approved" || decision["decisionPending"] == true,
        "{decision}"
    );
    expect_thread_reply(
        &mut client,
        json!({"workspaceId":ws}),
        "Beta completed first.",
    )
    .await;
    assert_eq!(
        fs::read_to_string(checkout.path().join("beta.txt")).unwrap(),
        "beta"
    );
    assert!(!checkout.path().join("alpha.txt").exists());
    assert_eq!(
        direct_approval_card(&mut client, ws, &logical).await["refs"]["approvalId"],
        first.1
    );
    let decision = client
        .call(
            "project.bot.decideApproval",
            json!({
                "workspaceId":ws,"approvalId":first.1,"decision":"approve","duration":"once"
            }),
        )
        .await;
    assert!(
        decision["approval"]["state"] == "approved" || decision["decisionPending"] == true,
        "{decision}"
    );
    expect_thread_reply(
        &mut client,
        json!({"workspaceId":ws}),
        "Alpha completed second.",
    )
    .await;
    assert_eq!(
        fs::read_to_string(checkout.path().join("alpha.txt")).unwrap(),
        "alpha"
    );
    for (_, target) in [(first, "alpha.txt"), (second, "beta.txt")] {
        let reply = expect_direct_reply_step(&mut client, json!({"workspaceId":ws}), target).await;
        assert_eq!(reply["directSteps"][0]["status"], "succeeded");
    }
    assert_eq!(observed.lock().await.len(), 4);
    let approvals = ApprovalStore::new(home.path())
        .list(Some(ws), None)
        .unwrap();
    for (_, id) in matters {
        assert_eq!(
            approvals
                .iter()
                .find(|row| row["approvalId"] == id)
                .unwrap()["state"],
            "approved"
        );
    }
    client.shutdown(handle).await;
    stop.cancel();
}

#[tokio::test]
async fn adr145_takeover_reissues_only_the_prepared_call_with_a_new_decision() {
    let home = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    let (endpoint, observed, stop) = spawn_mock_sse_queue(
        vec![
            sse_tool_call_response(
                "before-takeover",
                "write_file",
                r#"{"path":"handoff.txt","content":"one effect"}"#,
            ),
            sse_text_response("The original write completed."),
        ],
        "Unexpected provider replay.",
    )
    .await;
    let (mut first, handle) =
        spawn_live_server(home.path(), Some(make_test_loader(endpoint.clone()))).await;
    let bot = first
        .call(
            "project.bot.create",
            json!({
                "path":checkout.path(),"name":"Takeover Bot","startFamiliarize":false
            }),
        )
        .await;
    let ws = bot["profile"]["workspaceId"].as_str().unwrap();
    let conversation = bot["profile"]["agentConversationId"].as_str().unwrap();
    first
        .call(
            "project.bot.hostConfigure",
            json!({"enabled":true,"heartbeatIntervalMs":120}),
        )
        .await;
    let accepted = first.call("project.bot.submitInput", json!({
        "workspaceId":ws,"inputId":"handoff-input","surface":"desktop","text":"Write the handoff marker."
    })).await;
    assert_eq!(accepted["ok"], true, "{accepted}");
    let old_card = direct_approval_card(&mut first, ws, conversation).await;
    let owner = || {
        let db = rusqlite::Connection::open_with_flags(
            home.path().join(peer_store::matter::MATTER_DATABASE),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        db.query_row("SELECT lease_owner FROM turn_attempts WHERE input_id='handoff-input' AND state='parked'",[],|r|r.get::<_,String>(0)).unwrap()
    };
    let old_owner = owner();
    let requester =
        NativeProjectHost::new_for_surface(home.path(), HostSurface::Tui, "test", None).unwrap();
    assert!(requester.request_takeover(ws).unwrap());
    tokio::time::timeout(Duration::from_secs(12), async {
        while requester.active_lease(ws).unwrap().is_some() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("old host yielded the lease");
    first.shutdown(handle).await;
    assert!(!checkout.path().join("handoff.txt").exists());
    let (mut second, handle) =
        spawn_live_server(home.path(), Some(make_test_loader(endpoint))).await;
    second
        .call(
            "project.bot.hostConfigure",
            json!({"enabled":true,"heartbeatIntervalMs":120}),
        )
        .await;
    let new_card = direct_approval_card(&mut second, ws, conversation).await;
    assert_eq!(new_card["refs"]["turnId"], old_card["refs"]["turnId"]);
    assert_eq!(
        new_card["refs"]["toolCallId"],
        old_card["refs"]["toolCallId"]
    );
    assert_ne!(
        new_card["refs"]["approvalId"],
        old_card["refs"]["approvalId"]
    );
    let stale=second.call("project.bot.decideApproval",json!({"workspaceId":ws,"approvalId":old_card["refs"]["approvalId"],"decision":"approve","duration":"once"})).await;
    assert_eq!(stale["ok"], false, "{stale}");
    assert_ne!(old_owner, owner());
    assert_eq!(observed.lock().await.len(), 1);
    assert!(!checkout.path().join("handoff.txt").exists());
    let decision = second.call("project.bot.decideApproval", json!({
        "workspaceId":ws,"approvalId":new_card["refs"]["approvalId"],"decision":"approve","duration":"once",
    })).await;
    assert_eq!(decision["approval"]["state"], "approved", "{decision}");
    expect_thread_reply(
        &mut second,
        json!({"workspaceId":ws}),
        "The original write completed.",
    )
    .await;
    assert_eq!(
        fs::read_to_string(checkout.path().join("handoff.txt")).unwrap(),
        "one effect"
    );
    let reply = expect_direct_reply_step(
        &mut second,
        json!({"workspaceId":ws,"view":"interactions","presentationOnly":true}),
        "handoff.txt",
    )
    .await;
    assert_eq!(reply["turnId"], old_card["refs"]["turnId"]);
    assert_eq!(
        reply["directSteps"][0]["toolCallId"],
        old_card["refs"]["toolCallId"]
    );
    let approvals = second
        .call("project.bot.listApprovals", json!({"workspaceId":ws}))
        .await;
    assert_eq!(approvals["approvals"], json!([]), "{approvals}");
    let requests = observed.lock().await;
    assert_eq!(requests.len(), 2);
    assert!(
        requests[1]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| {
                message["role"] == "tool"
                    && message["tool_call_id"] == old_card["refs"]["toolCallId"]
            }),
        "{}",
        requests[1]["messages"]
    );
    second.shutdown(handle).await;
    stop.cancel();
}

#[tokio::test]
async fn global_bot_new_conversation_fences_live_approval_and_survives_restart() {
    const OLD: &str = "OLD_CONTEXT_SECRET_146";
    const NEXT: &str = "NEW_CONTEXT_QUESTION_146";
    let home = tempfile::tempdir().unwrap();
    let checkout = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let first_request = Arc::new(Notify::new());
    let release_first = Arc::new(Notify::new());
    let provider = {
        let first_request = first_request.clone();
        let release_first = release_first.clone();
        let checkout = checkout.path().canonicalize().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let request = read_http_request(&mut socket).await;
            assert!(request.contains(OLD));
            first_request.notify_one();
            release_first.notified().await;
            write_sse_reply(
                &mut socket,
                &sse_tool_call_response(
                    "old-segment-approval",
                    "create_project_bot",
                    &json!({"mode":"bind","folderPath":checkout,"displayName":"Fixture"})
                        .to_string(),
                ),
            )
            .await;
            let (mut socket, _) = listener.accept().await.unwrap();
            let request = read_http_request(&mut socket).await;
            assert!(!request.contains(NEXT));
            write_sse_reply(&mut socket, &sse_text_response("Original turn completed.")).await;
            let (mut socket, _) = listener.accept().await.unwrap();
            let request = read_http_request(&mut socket).await;
            assert!(request.contains(NEXT));
            assert!(
                !request.contains(OLD),
                "prior segment entered provider request"
            );
            assert!(!request.contains("OLD_COMPACTION_SUMMARY_146"));
            write_sse_reply(&mut socket, &sse_text_response("New turn completed.")).await;
        })
    };

    let (mut client, handle) =
        spawn_live_server(home.path(), Some(make_test_loader(endpoint.clone()))).await;
    let bot = client.call("project.bot.ensureGlobal", json!({})).await;
    let workspace = bot["workspaceId"].as_str().unwrap();
    let conversation = bot["profile"]["agentConversationId"].as_str().unwrap();
    let scope = json!({"workspaceId": workspace});
    let empty = client
        .call("project.bot.newConversation", scope.clone())
        .await;
    assert_eq!(empty["ok"], true, "{empty}");
    assert_eq!(empty["created"], false);
    assert!(empty["boundaryId"].is_null());

    let (mut contender, contender_handle) = spawn_live_server(home.path(), None).await;
    client
        .call("project.bot.hostConfigure", json!({"enabled": true}))
        .await;
    let result = client.call("project.bot.submitInput", json!({
        "workspaceId": workspace, "surface": "desktop", "inputId": "old-segment", "text": OLD,
    })).await;
    assert_eq!(result["ok"], true, "{result}");
    tokio::time::timeout(Duration::from_secs(10), first_request.notified())
        .await
        .unwrap();
    let busy = contender
        .call("project.bot.newConversation", scope.clone())
        .await;
    assert_eq!(busy, json!({"ok":false,"code":"LEASE_REQUIRED"}));

    release_first.notify_one();
    let approval = direct_approval_card(&mut client, workspace, conversation).await;
    let busy = client
        .call("project.bot.newConversation", scope.clone())
        .await;
    assert_eq!(busy, json!({"ok":false,"code":"BOT_TURN_IN_FLIGHT"}));
    let decision = client.call("project.bot.decideApproval", json!({
        "workspaceId": workspace, "approvalId": approval["refs"]["approvalId"], "decision": "deny",
    })).await;
    assert_eq!(decision["approval"]["state"], "denied", "{decision}");
    expect_thread_reply(&mut client, scope.clone(), "Original turn completed.").await;
    client.shutdown(handle).await;

    let fixture =
        NativeProjectHost::new_for_surface(home.path(), HostSurface::Desktop, "0.1.0-test", None)
            .unwrap();
    let l = fixture
        .logical_main(&fixture.profiles().read(workspace).unwrap())
        .unwrap();
    let turn = uuid::Uuid::new_v4().to_string();
    logical_fixture::claim(
        &fixture,
        workspace,
        "old-compact",
        "Previous input",
        &turn,
        |mut k, c| {
            k.record_foreground_execution(c,&json!({"id":"old-compaction","turnId":turn,"kind":"context_compaction","_compaction":{"summary":"OLD_COMPACTION_SUMMARY_146"}}),&[]).unwrap();
            k.seal_foreground_reply(
                c,
                &json!({"role":"assistant","kind":"agent_reply","content":"Confirmed"}),
            )
            .unwrap();
            k.finish_foreground_reply(
                c,
                &json!({"id":turn,"turnId":turn,"kind":"agent_turn"}),
                &[],
            )
            .unwrap();
            while k.commit_next_timeline_item(c.fence, &l).unwrap().is_some() {}
        },
    );
    fixture.release_all_leases();
    let db =
        rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE)).unwrap();
    let digest = || {
        db.query_row("SELECT payload_digest FROM timeline_outbox t JOIN input_admissions i ON t.deterministic_message_id=i.input_ref WHERE i.input_id='old-segment'",[],|r|r.get::<_,String>(0)).unwrap()
    };
    let original = digest();
    let created = contender
        .call("project.bot.newConversation", scope.clone())
        .await;
    assert_eq!(created["ok"], true, "{created}");
    assert_eq!(created["created"], true);
    assert!(created["boundaryId"].is_string() && created["timestamp"].is_string());
    let again = contender
        .call("project.bot.newConversation", scope.clone())
        .await;
    assert_eq!(again["created"], false);
    assert_eq!(again["boundaryId"], created["boundaryId"]);
    assert_eq!(again["revision"], created["revision"]);
    assert_eq!(digest(), original);
    assert!(
        !home
            .path()
            .join("conversations")
            .join(format!("{l}.jsonl"))
            .exists()
    );
    contender.shutdown(contender_handle).await;

    let (mut client, handle) =
        spawn_live_server(home.path(), Some(make_test_loader(endpoint))).await;
    let reopened = client.call("project.bot.ensureGlobal", json!({})).await;
    assert_eq!(reopened["workspaceId"], workspace);
    assert_eq!(reopened["profile"]["agentConversationId"], conversation);
    let read_scope =
        json!({"workspaceId": workspace, "view":"interactions", "presentationOnly":true});
    let page = client
        .call("project.bot.readConversation", read_scope.clone())
        .await;
    let messages = page["messages"].as_array().unwrap();
    assert!(messages.iter().any(|row| row["content"] == OLD));
    assert_eq!(
        messages
            .iter()
            .filter(|row| row["kind"] == peer_protocol::CONTEXT_BOUNDARY_KIND)
            .count(),
        1
    );
    assert!(
        messages
            .iter()
            .any(|row| row["id"] == created["boundaryId"])
    );
    client
        .call("project.bot.hostConfigure", json!({"enabled": true}))
        .await;
    let result = client.call("project.bot.submitInput", json!({
        "workspaceId": workspace, "surface": "desktop", "inputId": "new-segment", "text": NEXT,
    })).await;
    assert_eq!(result["ok"], true, "{result}");
    expect_thread_reply(&mut client, read_scope, "New turn completed.").await;
    provider.await.unwrap();
    client.shutdown(handle).await;
}

#[path = "project_bot_live/matter_dossier.rs"]
mod matter_dossier;
#[path = "project_bot_live/security.rs"]
mod security;

#[path = "project_bot_live/persistent_workspace.rs"]
mod persistent_workspace;

#[cfg(unix)]
#[tokio::test]
async fn acp_direct_typed_approval_uses_the_displayed_revision_and_once_receipt() {
    acp_fixture("explicit_approval").await
}

#[cfg(unix)]
#[tokio::test]
async fn acp_default_direct_turn_uses_core_approval_and_isolated_mounts() {
    acp_fixture("approval").await
}
#[cfg(unix)]
#[tokio::test]
async fn acp_external_stop_remains_unknown() {
    acp_fixture("stop").await
}
#[cfg(unix)]
#[tokio::test]
async fn acp_cold_resume_requires_completed_predecessor() {
    acp_fixture("cold").await
}
#[cfg(unix)]
async fn acp_fixture(case: &str) {
    use std::os::unix::fs::PermissionsExt;
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("data");
    let workspace = temp.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let executable = temp.path().join("acp-fixture");
    fs::write(
        &executable,
        include_str!("../../peer-runtime/tests/fixtures/harness-acp.py")
        .replace(r#"agentCapabilities={"loadSession": True,"mcpCapabilities":{"http":True}}"#,r#"agentCapabilities={"loadSession": True,"mcpCapabilities":{"http":True},"promptCapabilities":{"image":True}}"#)
        .replace(r#"assert separator and "Use only tools listed for this turn." in note"#,
            r#"assert separator and any(rule in note for rule in ("Use only tools listed for this turn.", "Use Peer Control MCP tools listed for this turn", "Use the managed peer CLI"))"#)
        // The model-only stop has no unresolved write and cannot exercise
        // the unknown-effect fence. Leave one observed edit without a result.
        .replace(r#"if mode in ("stop", "ignore_stop"):"#,
            r#"if mode in ("stop", "ignore_stop"):
            update("tool_call", toolCallId="pending-edit", title="Edit fixture", kind="edit", status="in_progress")"#)
        .replace(r#"mode = params["prompt"][0]["text"]"#,r#"mode = params["prompt"][-1]["text"]
        if "after-stop-image" in mode:
            assert params["prompt"][0]["type"] == "image" and params["prompt"][0]["data"] == "iVBORw0KGgo="
            pathlib.Path("image-received").touch()"#),
    )
    .unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();

    let acp_config_dir = home.join("fixture-acp-config");
    fs::create_dir_all(&acp_config_dir).unwrap();
    let (mut client, handle) = spawn_live_server(&home, None).await;
    let saved = client
        .call(
            "runtime.instances.upsert",
            json!({"instance": {
                "instanceId":"acp-test","manifestId":"opencode","displayName":"Fixture ACP",
                "enabled":true,"authMode":"byos","binaryPath":executable,
                "configDir":acp_config_dir,
            }}),
        )
        .await;
    let probe = client
        .call("runtime.instances.probe", json!({"instanceId":"acp-test"}))
        .await;
    assert_eq!(probe["probes"][0]["admitted"], true, "{probe}");
    let default = client
        .call(
            "runtime.instances.setDefault",
            json!({
                "instanceId":"acp-test","expectedRevision":saved["revision"],
            }),
        )
        .await;
    assert_eq!(default["defaultInstanceId"], "acp-test", "{default}");
    let created = client
        .call(
            "project.bot.create",
            json!({
                "path":workspace,"name":"ACP direct","startFamiliarize":false,
            }),
        )
        .await;
    assert_eq!(created["ok"], true, "{created}");
    let ws = created["profile"]["workspaceId"].as_str().unwrap();
    let bot = BotProfileStore::new(&home)
        .read(ws)
        .unwrap()
        .registration_id
        .unwrap();
    let conversation = peer_store::matter::v10::MatterKernelV10::open_live(&home)
        .unwrap()
        .logical_for_bot(ws, &bot)
        .unwrap()
        .unwrap();
    let db = rusqlite::Connection::open(home.join(peer_store::matter::MATTER_DATABASE)).unwrap();
    client
        .call("project.bot.hostConfigure", json!({"enabled":true}))
        .await;

    let mut managed_pids = std::collections::BTreeSet::new();
    let modes = match case {
        "explicit_approval" => vec![("deny", "deny"), ("allow", "allow_once")],
        "approval" => vec![("deny", "reject"), ("allow", "approve")],
        "stop" => vec![("stop", "")],
        _ => vec![("warm", "")],
    };
    // The in-process driver fixture has no signed desktop bundle. Check the
    // retired desktop envelope explicitly, then exercise the shared ACP
    // lifecycle via the supported TUI input. Decisions still go through the
    // real request codec and live approval handler.
    let id = client.next_id;
    client.next_id += 1;
    client.send(&json!({"jsonrpc":"2.0","id":id,"method":"project.bot.submitInput",
        "params":{"workspaceId":ws,"inputId":"unsigned","surface":"desktop","text":"unsigned"}
    })).await;
    loop {
        let msg = client.read_frame().await;
        if msg.get("id").and_then(Value::as_u64) == Some(id) {
            assert_eq!(msg["error"]["message"], "UPGRADE_REQUIRED", "{msg}");
            break;
        }
        client.notifications.push_back(msg);
    }
    let surface = "tui";
    for (mode, decision) in modes {
        let submitted = client
            .call(
                "project.bot.submitInput",
                json!({
                    "workspaceId":ws,"inputId":mode,"surface":surface,"text":mode,
                }),
            )
            .await;
        assert_eq!(submitted["ok"], true, "{submitted}");
        if mode == "stop" {
            let active = client
                .wait_for_notification(Duration::from_secs(10), "ACP responding", |n| {
                    n["method"] == "project.bot.activity"
                        && n["params"]["activity"]["replyText"] == "Working"
                })
                .await;
            let stopped = client
                .call(
                    "project.bot.stopResponse",
                    json!({"workspaceId": ws, "turnId":active["params"]["activity"]["turnId"]}),
                )
                .await;
            assert_eq!(stopped["ok"], true, "{stopped}");
            let mut state = db.prepare(
                "SELECT state,retryable,failure_cause_code FROM turn_attempts WHERE input_id='stop'"
            ).unwrap();
            let mut last = None;
            let stopped_at = tokio::time::Instant::now();
            while stopped_at.elapsed() < Duration::from_secs(10) {
                last = state
                    .query_row([], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, i64>(1)?,
                            r.get::<_, Option<String>>(2)?,
                        ))
                    })
                    .ok();
                if last.as_ref().is_some_and(|(s, _, _)| {
                    matches!(
                        s.as_str(),
                        "failed" | "effect_unknown" | "cancelled" | "answered"
                    )
                }) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            assert!(
                last.as_ref()
                    .is_some_and(|(s, retryable, _)| s == "effect_unknown" && *retryable == 0),
                "stop terminal record: {last:?}"
            );
            let retry = client
                .call(
                    "project.bot.retry",
                    json!({"workspaceId":ws,"turnId":active["params"]["activity"]["turnId"]}),
                )
                .await;
            assert_ne!(retry["ok"], true, "{retry}");
            assert!(workspace.join("acp-cancelled").exists());
            assert!(
                db.prepare(
                    "SELECT 1 FROM turn_attempts WHERE input_id='stop' AND state='effect_unknown'"
                )
                .unwrap()
                .exists([])
                .unwrap()
            );
            // The current admission contract refuses new work behind an
            // unresolved dispatch. Neither receipt nor image can appear yet.
            let image = json!({"workspaceId":ws,"inputId":"image","text":"after-stop-image","surface":surface,"attachments":[{"id":"image1","kind":"image","name":"sample.png","mimeType":"image/png","size":8,"dataUrl":"data:image/png;base64,iVBORw0KGgo="}]});
            let refused = client.call("project.bot.submitInput", image.clone()).await;
            assert_eq!(refused["ok"], false, "{refused}");
            assert_eq!(refused["code"], "EFFECT_UNKNOWN_REQUIRES_ACK", "{refused}");
            assert!(
                !db.prepare("SELECT 1 FROM input_admissions WHERE input_id='image'")
                    .unwrap()
                    .exists([])
                    .unwrap()
            );
            assert!(!workspace.join("image-received").exists());
            let (id, version): (String, i64) = db
                .query_row(
                    "SELECT attempt_id,version FROM turn_attempts WHERE input_id='stop'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            let result=client.call("project.bot.confirmSkipUnknown",json!({"workspaceId":ws,"botId":bot,"logicalConversationId":conversation,"actionId":format!("confirm_skip_unknown-{id}"),"attemptId":id,"expectedVersion":version,"operationId":"owner-skip","confirmed":true})).await;
            assert_eq!(result["status"], "committed", "{result}");
            let accepted = client.call("project.bot.submitInput", image).await;
            assert_eq!(accepted["ok"], true, "{accepted}");
            let frozen: String = db
                .query_row(
                    "SELECT binding_json FROM input_admissions WHERE input_id='image'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(frozen.contains("external:v2:"));
            fs::write(
                home.join("llm-providers.json"),
                r#"{"version":2,"channels":[],"models":[]}"#,
            )
            .unwrap();
            fs::write(home.join("credentials.vault.json"), "{}").unwrap();
            tokio::time::timeout(Duration::from_secs(12),async{
                while !db.prepare("SELECT 1 FROM turn_attempts WHERE input_id='image' AND state='answered'").unwrap().exists([]).unwrap(){
                    assert!(!db.prepare("SELECT 1 FROM turn_attempts WHERE input_id='image' AND failure_cause_code='MODEL_MISMATCH'").unwrap().exists([]).unwrap());
                    tokio::time::sleep(Duration::from_millis(25)).await
                }
            }).await.unwrap();
            assert!(workspace.join("image-received").exists());
            client.shutdown(handle).await;
            return;
        } else if !decision.is_empty() {
            let card =
                tokio::time::timeout(Duration::from_secs(10), async {
                    loop {
                        let pending = client.call("project.bot.listApprovals", json!({
                        "workspaceId":ws,"conversationId":conversation,"directTurn":true,
                    })).await;
                        if let Some(card) = pending["directCards"].as_array().and_then(|cards| {
                            cards.iter().find(|card| card["resolvedState"] == "open")
                        }) {
                            break card.clone();
                        }
                        tokio::time::sleep(Duration::from_millis(25)).await;
                    }
                })
                .await
                .expect("ACP must mount the Core direct approval card");
            assert!(!workspace.join("fixture-effect.txt").exists());
            let status = client.call("runtime.pool.status", json!({})).await;
            let slot = &status["slots"][0];
            assert_eq!(slot["state"], "busy", "{status}");
            let pid = slot["pid"].as_u64().unwrap();
            // Each MCP bearer and its child process belong to just one attempt.
            assert!(
                managed_pids.insert(pid),
                "stale managed ACP process was reused"
            );
            let busy = client
                .call("runtime.pool.release", json!({"all":true}))
                .await;
            assert_eq!(busy, json!({"releasedCount":0,"skippedBusyCount":1}));
            if mode == "deny" {
                external_approval::probe(
                    &db,
                    &home,
                    ws,
                    &conversation,
                    card["refs"]["approvalId"].as_str().unwrap(),
                )
            }
            if case == "explicit_approval" {
                let params = json!({
                    "workspaceId":ws,"approvalId":card["refs"]["approvalId"],"decision":decision,
                    "operationId":format!("nsh-{mode}"),"expectedPolicyRevision":card["policyRevision"],
                });
                let req: peer_contract::conversation::DecideApprovalRequest =
                    serde_json::from_value(params.clone()).unwrap();
                let frame = serde_json::to_value(req).unwrap();
                assert_eq!(frame, params);
                if decision == "allow_once" {
                    // What the old DTO would actually send for the same card.
                    let dropped = client.call("project.bot.decideApproval", json!({
                        "workspaceId":ws,"approvalId":card["refs"]["approvalId"],"decision":decision
                    })).await;
                    assert_eq!(dropped["code"], "INVALID_INPUT", "{dropped}");
                    assert!(!workspace.join("fixture-effect.txt").exists());
                }
                let mut stale = frame.clone();
                stale["operationId"] = json!(format!("nsh-old-{mode}"));
                stale["expectedPolicyRevision"] = json!("stale");
                let refused = client.call("project.bot.decideApproval", stale).await;
                assert_eq!(refused["code"], "REVISION_CONFLICT", "{refused}");
                assert!(!workspace.join("fixture-effect.txt").exists());
                let decided = client
                    .call("project.bot.decideApproval", frame.clone())
                    .await;
                assert_eq!(decided["ok"], true, "{decided}");
                let reply: peer_contract::responses::ApprovalDecision =
                    serde_json::from_value(decided.clone()).unwrap();
                let approved = reply.approval.expect("desktop typed decision");
                assert_eq!(approved.workspace_id.as_deref(), Some(ws));
                assert_eq!(
                    approved.approval_id.as_deref(),
                    card["refs"]["approvalId"].as_str()
                );
                assert_eq!(
                    approved.capability_id.as_deref(),
                    card["refs"]["capabilityId"].as_str()
                );
                assert!(approved.decided_at.is_some_and(|at| !at.is_empty()));
                assert!(reply.code.is_none());
                let original = &decided["approval"];
                assert_eq!(original["approvalId"], card["refs"]["approvalId"]);
                assert_eq!(original["policyRevision"], card["policyRevision"]);
                assert_eq!(original["conversationId"], conversation);
                assert_eq!(original["decidedBy"], "local_ui");
                assert_eq!(
                    original["state"],
                    if mode == "allow" {
                        "approved"
                    } else {
                        "denied"
                    }
                );
                assert!(original["decidedAt"].is_string());
                let replay = client.call("project.bot.decideApproval", frame).await;
                assert_eq!(replay, decided);
            } else {
                let decided = client.call("project.bot.decideApproval", json!({
                    "workspaceId":ws,"approvalId":card["refs"]["approvalId"],"decision":decision,"duration":"once",
                })).await;
                assert_eq!(decided["ok"], true, "{decided}");
                let replay=client.call("project.bot.decideApproval",json!({"workspaceId":ws,"approvalId":card["refs"]["approvalId"],"decision":decision,"duration":"once"})).await;
                assert_ne!(replay["ok"], true, "{replay}");
            }
        }
        let input_anchor = logical_fixture::admitted_anchor(&home, &conversation, mode);
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let page = client
                    .call("project.bot.readConversation", json!({"workspaceId":ws}))
                    .await;
                let found = page["messages"].as_array().is_some_and(|messages| {
                    messages.iter().any(|row| {
                        row["replyTo"] == json!([input_anchor])
                            && row["kind"] == "agent_reply"
                            && row["content"] == "Fixture reply"
                    })
                });
                if found {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
        if mode != "stop" {
            assert_eq!(
                workspace.join("fixture-effect.txt").exists(),
                mode == "allow"
            );
        }
    }
    let released = client
        .call("runtime.pool.release", json!({"instanceId":"acp-test"}))
        .await;
    // Managed children retire when the turn ends, before explicit pool release.
    assert_eq!(released, json!({"releasedCount":0,"skippedBusyCount":0}));
    assert_eq!(
        client.call("runtime.pool.status", json!({})).await,
        json!({"slots":[]})
    );
    let child = fs::read_to_string(workspace.join("acp-descendant")).unwrap();
    assert!(
        !Command::new("/bin/ps")
            .args(["-p", child.trim()])
            .output()
            .unwrap()
            .status
            .success()
    );

    if matches!(case, "approval" | "explicit_approval") {
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM external_protocol_approvals WHERE phase='closed'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            2
        );
        client.shutdown(handle).await;
        return;
    }
    let submitted = client
        .call(
            "project.bot.submitInput",
            json!({
                "workspaceId":ws,"inputId":"cold","surface":surface,"text":"cold",
            }),
        )
        .await;
    assert_eq!(submitted["ok"], true, "{submitted}");
    tokio::time::timeout(Duration::from_secs(10), async {
        while !workspace.join("acp-resumed").exists() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("next prompt must cold-start and load the persisted external session");
    for (before, input) in [
        ("cold", "recover-once"),
        ("recover-once", "next-turn"),
        ("next-turn", ""),
    ] {
        tokio::time::timeout(Duration::from_secs(25), async {
            loop {
                let page = client
                    .call("project.bot.readConversation", json!({"workspaceId":ws}))
                    .await;
                if page["messages"].as_array().unwrap().iter().any(|m| {
                    m["replyTo"]
                        == json!([logical_fixture::admitted_anchor(
                            &home,
                            &conversation,
                            before
                        )])
                        && m["kind"] == "agent_reply"
                }) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap();
        if input.is_empty() {
            break;
        }
        client
            .call("runtime.pool.release", json!({"instanceId":"acp-test"}))
            .await;
        if input == "recover-once" {
            fs::write(workspace.join("exercise-recovery"), "hang").unwrap();
        } else {
            let prompt = fs::read_to_string(workspace.join("recovery-prompt")).unwrap();
            assert!(
                prompt.contains("[Previous conversation context"),
                "{prompt}"
            );
            assert_eq!(prompt.matches("recover-once").count(), 1);
        }
        let result = client
            .call(
                "project.bot.submitInput",
                json!({"workspaceId":ws,"inputId":input,"surface":surface,"text":input}),
            )
            .await;
        assert_eq!(result["ok"], true, "{result}");
    }
    let log = fs::read_to_string(workspace.join("recovery.log")).unwrap();
    let calls: Vec<_> = log
        .lines()
        .filter(|line| !line.contains("session/close"))
        .map(|line| line.split_once(' ').unwrap())
        .collect();
    assert_eq!(
        calls.iter().map(|c| c.1).collect::<Vec<_>>(),
        [
            "initialize -",
            "session/load ses-fixture",
            "initialize -",
            "session/new -",
            "session/prompt replacement",
            "initialize -",
            "session/load replacement",
            "session/prompt replacement"
        ]
    );
    assert_ne!(calls[1].0, calls[3].0);
    assert!(
        !Command::new("/bin/ps")
            .args(["-p", calls[1].0])
            .output()
            .unwrap()
            .status
            .success()
    );
    let history = || logical_fixture::private_records(&home, &conversation);
    let rows = history();
    let recovered = rows
        .iter()
        .find(|m| {
            m["kind"] == "agent_turn"
                && m["replyTo"]
                    == json!([logical_fixture::admitted_anchor(
                        &home,
                        &conversation,
                        "recover-once"
                    )])
        })
        .unwrap();
    assert_eq!(
        recovered["meta"]["runtimeResumeDiagnostic"],
        "runtime_protocol_timeout"
    );
    assert_eq!(
        rows.iter()
            .filter(|m| m["turnId"] == recovered["turnId"]
                && m["runtimeProtocol"]["phase"] == "dispatch"
                && m["runtimeProtocol"]["sessionId"] == "replacement")
            .count(),
        1
    );
    client
        .call("runtime.pool.release", json!({"instanceId":"acp-test"}))
        .await;
    fs::write(workspace.join("exercise-recovery"), "double").unwrap();
    client
        .call(
            "project.bot.submitInput",
            json!({"workspaceId":ws,"inputId":"double","surface":surface,"text":"double"}),
        )
        .await;
    let failed = tokio::time::timeout(Duration::from_secs(45), async {
        loop {
            if let Some(row) = history().into_iter().find(|m| {
                m["kind"] == "agent_turn"
                    && m["replyTo"]
                        == json!([logical_fixture::admitted_anchor(
                            &home,
                            &conversation,
                            "double"
                        )])
            }) {
                break row;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await
    .unwrap();
    let facts = &failed["meta"]["diagnostic"];
    assert_eq!(
        facts["restoreTimeout"]["method"], "session/load",
        "{failed}"
    );
    assert_eq!(facts["timeout"]["method"], "session/new");
    assert_eq!(facts["timeout"]["budget_ms"], 15000);
    let log = fs::read_to_string(workspace.join("recovery.log")).unwrap();
    assert_eq!(log.matches("session/new").count(), 2);
    assert_eq!(log.matches("session/prompt").count(), 2);
    client.shutdown(handle).await;
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn adr160_restart_reconciles_reaped_worker_and_owner_review_replays_proof() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let ws_dir = temp.path().join("ws-obligation");
    fs::create_dir_all(&home).unwrap();
    seed_live_catalog(&home, &Some(make_test_loader(String::new())));
    fs::create_dir_all(&ws_dir).unwrap();
    init_committed_task_repo(&ws_dir);

    let host = NativeProjectHost::new_for_surface(&home, HostSurface::Desktop, "0.1.0-test", None)
        .unwrap();
    let (entry, _) = host.bind_workspace(&ws_dir, Some("Obl Bot")).unwrap();
    let ws_id = entry.workspace_id;
    let conv_id = anchor_main(&home, &ws_id);
    let policies = PolicyStore::new(&home);
    let at = "2026-11-20T10:00:00.000Z";
    policies
        .initialize(LocalAccessLevel::AskBeforeLocal, at, None)
        .unwrap();
    policies.read_or_register(&ws_id, at).unwrap();
    host.ensure_lease(&ws_id).unwrap();
    host.submit_user_input(&ws_id, "in-o1", "Run write task", None)
        .unwrap();
    host.inputs()
        .consume(&ws_id, &conv_id, host.conversations(), true)
        .unwrap();

    let spawned = host
        .supervisor()
        .spawn_session(
            SpawnSessionRequest {
                workspace_id: ws_id.clone(),
                workspace_path: ws_dir.clone(),
                parent_conversation_id: conv_id.clone(),
                anchor_message_ids: vec![logical_fixture::admitted_anchor(
                    &home, &conv_id, "in-o1",
                )],
                input_id: "in-o1".into(),
                surface: "desktop".into(),
                title: "Obligation Test".into(),
                brief: "Check close claim".into(),
                kind: "code".into(),
                read_only: false,
                resource_tags: Vec::new(),
                required_capabilities: vec!["local.file.write".into()],
                success_criteria: vec![SpawnCriterion {
                    id: Some("c1".into()),
                    kind: "file-exists".into(),
                    description: "ok".into(),
                    command: None,
                    path: Some("Cargo.toml".into()),
                    expect: None,
                }],
                priority: "normal".into(),
                depends_on: vec![],
                supersedes: None,
                objective_id: None,
                isolation: "worktree".into(),
                target_repo: None,
                base_ref: None,
                runtime_spec: None,
                worker_model_selection: json!({}),
            },
            true,
        )
        .unwrap();

    let plan = host.supervisor().read_plan(&spawned.plan_id).unwrap();
    let receipt = host.supervisor().fixture_abandoned_worker(&plan).await;
    assert_eq!(receipt["fenced"], true);
    assert!(receipt["stopProofRef"].is_string());
    host.release_all_leases();
    drop(host);
    let (mut client, handle) = spawn_live_server(&home, None).await;
    client
        .call("project.bot.hostConfigure", json!({"enabled":true}))
        .await;
    let store = peer_store::matter::MatterStore::new(&home);
    tokio::time::timeout(Duration::from_secs(10), async {
        while store
            .require(
                &ws_id,
                peer_store::matter::MatterQuery::has_unreconciled_fence(&spawned.session_id),
            )
            .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("host must reconcile the persisted receipt without a client request");
    let result = client
        .call(
            "project.bot.requestClaimClosure",
            json!({"workspaceId":ws_id,"sessionId":spawned.session_id}),
        )
        .await;
    assert_eq!(result["ok"], true, "{result}");
    let worker = &result["worker"];
    assert_eq!(worker["fenced"], false);
    assert_eq!(worker["disposition"], "abandoned");
    assert_eq!(worker["stopProofRef"], receipt["stopProofRef"]);
    assert_eq!(worker["generation"], receipt["generation"]);
    client.shutdown(handle).await;
}

#[path = "project_bot_live/handoff_card.rs"]
mod handoff_card;

#[path = "../../peer-project-agent/tests/support/logical_fixture.rs"]
#[allow(dead_code)]
mod logical_fixture;

fn anchor_main(home: &Path, w: &str) -> String {
    let profile = peer_project_agent::BotProfileStore::new(home)
        .read(w)
        .unwrap();
    peer_store::matter::v10::MatterKernelV10::open_live(home)
        .unwrap()
        .logical_for_bot(w, &profile.registration_id.unwrap())
        .unwrap()
        .unwrap()
}
fn anchor(home: &Path, w: &str, input: &str) -> String {
    let logical = anchor_main(home, w);
    logical_fixture::admitted_anchor(home, &logical, input)
}

#[cfg(unix)]
#[path = "support/external_approval.rs"]
mod external_approval;
