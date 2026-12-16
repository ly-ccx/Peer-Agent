//! Local SSE and project fixtures shared by Rust unit and integration tests.

use peer_project_agent::{NativeProjectHost, SpawnCriterion, SpawnSessionRequest};
use peer_runtime::{
    CancellationToken,
    model::{
        ModelConfig, NativeModel,
        wire::{GenerationOptions, Wire},
    },
    session_host::{LocalPermissionDecision, PermissionInput},
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    net::TcpListener,
    sync::{Arc, Mutex},
    time::Duration,
};

pub(crate) struct AutoAllowPermission;

impl PermissionInput for AutoAllowPermission {
    fn decide<'a>(
        &'a mut self,
        _prompt: Value,
        _cancel: &'a CancellationToken,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = LocalPermissionDecision> + 'a>> {
        Box::pin(async { LocalPermissionDecision::Approve })
    }
}

pub(crate) type ScriptHandler = Box<dyn Fn(&Value) -> String + Send>;
pub(crate) type HttpScriptHandler = Box<dyn Fn(&Value) -> (u16, &'static str, String) + Send>;

pub(crate) struct MockModelServer {
    pub(crate) endpoint: String,
    pub(crate) requests: Arc<Mutex<Vec<Value>>>,
    _thread: std::thread::JoinHandle<()>,
}

pub(crate) fn sse_tool_call(id: &str, name: &str, args: &Value) -> String {
    let args_str = serde_json::to_string(args).unwrap();
    let chunk = json!({
        "choices": [{
            "index": 0,
            "delta": {
                "tool_calls": [{
                    "index": 0,
                    "id": id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": args_str
                    }
                }]
            },
            "finish_reason": "tool_calls"
        }]
    });
    let usage = json!({
        "choices": [],
        "usage": {"prompt_tokens": 20, "completion_tokens": 5, "total_tokens": 25}
    });
    format!("data: {chunk}\n\ndata: {usage}\n\ndata: [DONE]\n\n")
}

pub(crate) fn sse_text(text: &str) -> String {
    let chunk = json!({
        "choices": [{
            "index": 0,
            "delta": {"content": text},
            "finish_reason": "stop"
        }]
    });
    let usage = json!({
        "choices": [],
        "usage": {"prompt_tokens": 15, "completion_tokens": 4, "total_tokens": 19}
    });
    format!("data: {chunk}\n\ndata: {usage}\n\ndata: [DONE]\n\n")
}

fn read_http_request(mut reader: impl Read) -> io::Result<Value> {
    let mut header = Vec::new();
    let mut byte = [0];
    while !header.ends_with(b"\r\n\r\n") {
        reader.read_exact(&mut byte)?;
        header.push(byte[0]);
        assert!(header.len() < 65536);
    }
    let header = String::from_utf8(header).unwrap();
    let len = header
        .lines()
        .find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse().ok())
                .flatten()
        })
        .unwrap_or(0);
    let mut body = vec![0; len];
    reader.read_exact(&mut body)?;
    Ok(serde_json::from_slice(&body).unwrap_or_else(|_| json!({})))
}

pub(crate) fn start_http_mock_server(handlers: Vec<HttpScriptHandler>) -> MockModelServer {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/chat/completions", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&requests);
    let mut queue: VecDeque<HttpScriptHandler> = handlers.into();
    let thread = std::thread::spawn(move || {
        while let Some(handler) = queue.pop_front() {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let req_json = match read_http_request(&mut socket) {
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::UnexpectedEof
                            | io::ErrorKind::ConnectionReset
                            | io::ErrorKind::ConnectionAborted
                            | io::ErrorKind::BrokenPipe
                            | io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                    ) =>
                {
                    queue.push_front(handler);
                    continue;
                }
                other => other.unwrap(),
            };
            captured.lock().unwrap().push(req_json.clone());
            let (status, content_type, resp_body) = handler(&req_json);
            let reason = if status == 200 { "OK" } else { "Error" };
            let resp = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                resp_body.len(),
                resp_body
            );
            match socket.write_all(resp.as_bytes()) {
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
                    ) => {}
                other => other.unwrap(),
            }
        }
    });
    MockModelServer {
        endpoint,
        requests,
        _thread: thread,
    }
}

pub(crate) fn start_mock_server(handlers: Vec<ScriptHandler>) -> MockModelServer {
    let wrapped = handlers
        .into_iter()
        .map(|h| {
            Box::new(move |req: &Value| (200u16, "text/event-stream", h(req))) as HttpScriptHandler
        })
        .collect();
    start_http_mock_server(wrapped)
}

pub(crate) fn mock_model_with_wire(endpoint: &str, wire: Wire) -> NativeModel {
    mock_model_with_deadline(endpoint, wire, Duration::from_secs(10))
}

pub(crate) fn mock_model_with_deadline(
    endpoint: &str,
    wire: Wire,
    deadline: Duration,
) -> NativeModel {
    NativeModel::new(
        ModelConfig {
            endpoint: endpoint.to_owned(),
            model: "mock-e2e-model".into(),
            provider: "openai".into(),
            wire,
            generation: GenerationOptions::default(),
        },
        None,
        deadline,
    )
    .unwrap()
}

pub(crate) fn mock_model(endpoint: &str) -> NativeModel {
    mock_model_with_wire(endpoint, Wire::Chat)
}

pub(crate) fn extract_spawned_session_id(req: &Value) -> Option<String> {
    req["messages"]
        .as_array()?
        .iter()
        .rev()
        .filter(|m| m["role"] == "tool")
        .find_map(|m| {
            let content = m["content"].as_str()?;
            let parsed: Value = serde_json::from_str(content).ok()?;
            parsed["sessionId"].as_str().map(str::to_owned)
        })
}

pub(crate) fn last_tool_result_json(req: &Value) -> Option<Value> {
    let raw = req["messages"]
        .as_array()?
        .iter()
        .rev()
        .find(|m| m["role"] == "tool")?["content"]
        .as_str()?;
    serde_json::from_str(raw).ok()
}

pub(crate) struct StubBridge;
impl peer_project_agent::InteractiveContentBridge for StubBridge {
    fn validate_draft(
        &self,
        draft: Value,
        bindings: Value,
        _cancel: CancellationToken,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = Result<Value, peer_project_agent::InteractiveValidationError>,
                > + Send,
        >,
    > {
        Box::pin(async move {
            Ok(json!({
                "schemaVersion": 1,
                "libraryVersion": "peer-basic-1",
                "title": draft["title"],
                "textFallback": draft["textFallback"],
                "program": draft["program"],
                "specHash": "sha256:37505cc28779ca4e18facf09edb86db7a01a64d58b0acc22841b168707dc3d24",
                "stateSchemaHash": "sha256:44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a",
                "stateSchema": {},
                "initialValues": {},
                "bindings": bindings,
            }))
        })
    }

    fn evaluate_content(
        &self,
        _content: Value,
        _values: Value,
        _cancel: CancellationToken,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = Result<Value, peer_project_agent::InteractiveValidationError>,
                > + Send,
        >,
    > {
        Box::pin(
            async move { Ok(json!({ "projection": { "text": "metric=99", "truncated": false } })) },
        )
    }

    fn catalog_prompt(&self) -> Option<String> {
        Some("Peer interactive catalog stub".to_owned())
    }
}

pub(crate) fn spawn_autonomy_fixture(
    host: &NativeProjectHost,
    workspace_id: &str,
    parent_id: &str,
    workspace_path: &std::path::Path,
) -> peer_project_agent::WorkSessionSummary {
    spawn_readme_session(host, workspace_id, parent_id, workspace_path, false)
}

pub(crate) fn spawn_readme_session(
    host: &NativeProjectHost,
    workspace_id: &str,
    parent_id: &str,
    workspace_path: &std::path::Path,
    worktree: bool,
) -> peer_project_agent::WorkSessionSummary {
    use peer_store::matter::v10 as db;
    let profile = host.profiles().read(workspace_id).unwrap();
    let logical = host.logical_main(&profile).unwrap();
    assert!(parent_id == logical || profile.agent_conversation_id.as_deref() == Some(parent_id));
    if !host.data_home().join("llm-providers.json").exists() {
        seed_injected_model(host.data_home());
    }
    host.ensure_lease(workspace_id).unwrap();
    let input = format!("auto-{}", uuid::Uuid::new_v4());
    host.submit_user_input(workspace_id, &input, "Check the project readme.", None)
        .unwrap();
    let mut k = db::MatterKernelV10::open_live(host.data_home()).unwrap();
    let writer = k.workspace_writer_state(workspace_id).unwrap().unwrap();
    let now = peer_project_agent::parse_iso_ms(&peer_project_agent::now_iso()).unwrap();
    let fence = db::Fence {
        workspace: workspace_id,
        owner: host.host_id(),
        generation: writer.generation,
        now,
    };
    let a = k
        .claim_next_due_input(
            db::Operation {
                fence,
                key: &format!("claim-{input}"),
            },
            &logical,
            now + 120000,
        )
        .unwrap()
        .unwrap();
    assert_eq!(a.input_id, input);
    let turn = uuid::Uuid::new_v4().to_string();
    k.transition_attempt(
        db::Operation {
            fence,
            key: &format!("run-{input}"),
        },
        &a.attempt_id,
        a.version,
        db::Transition::Running(&turn),
    )
    .unwrap();
    let session = spawn_readme_at_anchor(
        host,
        workspace_id,
        &logical,
        workspace_path,
        worktree,
        a.input_ref,
        &input,
    );
    let c = db::ForegroundExecution {
        fence,
        bot: profile.registration_id.as_deref().unwrap(),
        logical: &logical,
        generation: k
            .foreground_head(
                workspace_id,
                profile.registration_id.as_deref().unwrap(),
                &logical,
            )
            .unwrap()
            .generation,
        attempt: &a.attempt_id,
        turn: &turn,
        lease_generation: a.lease_generation,
    };
    k.seal_foreground_reply(c,&json!({
        "kind":"agent_reply","role":"assistant","content":"I’ve started the README research.","sources":[session.session_id],
        "meta":{"reportFactKeys":[format!("session:{}:queued:{}",session.session_id,session.updated_at)],
            "sessionStates":[{"sessionId":session.session_id,"status":"queued","sourceRevision":session.updated_at}]}
    })).unwrap();
    k.finish_foreground_reply(
        c,
        &json!({"id":turn,"turnId":turn,"kind":"agent_turn"}),
        &[],
    )
    .unwrap();
    while k
        .commit_next_timeline_item(fence, &logical)
        .unwrap()
        .is_some()
    {}
    session
}

pub(crate) fn spawn_readme_at_anchor(
    host: &NativeProjectHost,
    workspace_id: &str,
    parent_id: &str,
    workspace_path: &std::path::Path,
    worktree: bool,
    anchor: String,
    input: &str,
) -> peer_project_agent::WorkSessionSummary {
    host.supervisor()
        .spawn_session(
            SpawnSessionRequest {
                workspace_id: workspace_id.into(),
                workspace_path: workspace_path.into(),
                parent_conversation_id: parent_id.into(),
                anchor_message_ids: vec![anchor],
                input_id: input.into(),
                surface: "desktop".into(),
                title: "Check the readme".into(),
                brief: "Check whether readme.md exists.".into(),
                kind: if worktree { "code" } else { "research" }.into(),
                read_only: !worktree,
                resource_tags: Vec::new(),
                required_capabilities: vec!["local.file.read".into()],
                success_criteria: vec![SpawnCriterion {
                    id: Some("readme".into()),
                    kind: "file-exists".into(),
                    description: "readme.md exists".into(),
                    path: Some("readme.md".into()),
                    expect: None,
                    command: None,
                }],
                priority: "normal".into(),
                depends_on: vec![],
                supersedes: None,
                objective_id: None,
                isolation: if worktree { "worktree" } else { "auto" }.into(),
                target_repo: None,
                base_ref: None,
                runtime_spec: None,
                worker_model_selection: json!({}),
            },
            true,
        )
        .unwrap()
}

pub(crate) fn spawn_readme_for_natural_reply() -> String {
    sse_tool_call(
        "spawn-readme",
        "spawn_session",
        &json!({
            "title": "Inspect README",
            "brief": "Read README.md",
            "kind": "research",
            "readOnly": true,
            "capabilityPreset": "read_only",
            "successCriteria": [{"kind": "file-exists", "path": "README.md", "description": "README exists"}]
        }),
    )
}

pub(crate) fn seed_injected_model(home: &std::path::Path) {
    std::fs::write(home.join("llm-providers.json"),serde_json::json!({"version":2,
    "channels":[{"id":"openai","provider":"openai","channelId":"openai-compatible","authMethod":"api_key","apiKeyConfigured":true,"baseUrl":"http://127.0.0.1:1/v1"}],
    "models":[{"id":"mock-entry","model":"mock-e2e-model","groupId":"openai","enabled":true,"apiKeyConfigured":true}]}).to_string()).unwrap();
}
