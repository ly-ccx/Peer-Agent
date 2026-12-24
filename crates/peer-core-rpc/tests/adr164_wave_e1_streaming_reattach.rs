//! ADR 164 Wave E1 · E03-E1 External 4-Engine Real-Time Streaming, Thinking
//! Visibility, Tool Boundary Deduplication & Multi-Checkpoint `reattach` Gate.
//!
//! Exercises the real `peer-core-rpc` `serve_io` + `ProjectHostRuntime` +
//! `WorkerConversationOutput` + `ClassicStreamRegistry` + `classic.chat.reattach`
//! + `classic.conversations.get` chain deterministically in isolated tempdirs:
//! - All 4 external engines (Codex `app-server`, Claude Code `stream-json`,
//!   OpenCode `acp`, generic ACP `gemini_cli`) emit Chinese + Emoji Thinking
//!   deltas, Chinese + Emoji multi-chunk Text deltas, a secret-bearing Tool
//!   lifecycle (`running` -> `completed` + `ToolFact`), and post-tool Thinking
//!   and Text, synchronized across 3 mid-stream `classic.chat.reattach`
//!   checkpoints (pre-tool, mid-tool, post-tool) plus terminal inspection.
//! - Mid-stream cancel (`aborted`) and mid-stream process crash (`effect_unknown`)
//!   both settle `ClassicStreamRegistry` cleanly (zero zombie `running = true`
//!   streams, dangling tools annotated with interruption notes, `retryable = 0`
//!   intact on `effect_unknown`).
//! - Oversize external output (> `MAX_STREAM_TEXT_BYTES`, > 2 MiB of multi-byte
//!   Chinese + Emoji) stays UTF-8 valid and memory-bounded inside
//!   `ClassicStreamRegistry` while Wave C `report_overflow` preservation remains
//!   intact.

#![cfg(unix)]

use peer_core_rpc::{CoreServerConfig, ModelLoader, PROTOCOL_VERSION, ResolvedTurnModel, serve_io};
use peer_project_agent::{
    NativeProjectHost,
    matter::{LiveDispatch, MatterService},
};
use peer_protocol::LocalAccessLevel;
use peer_runtime::{
    CancellationToken,
    model::{
        ModelConfig, NativeModel,
        wire::{ChatDialect, GenerationOptions, Wire},
    },
};
use peer_store::PolicyStore;
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

const THINKING_1_A: &str = "正在分析目录结构 ";
const THINKING_1_B: &str = "🔍…";
const THINKING_2: &str = "工具已返回，整理最终结论 🧠";
const TEXT_1_A: &str = "第一步：清理缓存目录 🚀";
const TEXT_1_B: &str = "✨，预计释放 ";
const TEXT_2: &str = "12.4 GB 空间。🎉";

const SECRET_BEARER: &str = "eyJ_E1_WAVE_SECRET_BEARER_999";
const SECRET_API_KEY: &str = "sk-1234567890abcdefghijklmnop";

struct RpcClient {
    reader: BufReader<tokio::io::ReadHalf<DuplexStream>>,
    writer: tokio::io::WriteHalf<DuplexStream>,
    next_id: u64,
    notifications: Vec<Value>,
}

impl RpcClient {
    async fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let mut line = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .expect("serialize request");
        line.push(b'\n');
        self.writer.write_all(&line).await.expect("write request");
        self.writer.flush().await.expect("flush request");
        loop {
            let msg = self.read_frame(Duration::from_secs(15)).await;
            if msg.get("id").and_then(Value::as_u64) == Some(id) && msg.get("method").is_none() {
                return msg;
            }
            self.notifications.push(msg);
        }
    }

    async fn read_frame(&mut self, timeout: Duration) -> Value {
        let mut raw = String::new();
        let n = tokio::time::timeout(timeout, self.reader.read_line(&mut raw))
            .await
            .unwrap_or_else(|e| {
                panic!(
                    "timed out waiting for RPC frame ({e}); received {} notifications: {:#?}",
                    self.notifications.len(),
                    self.notifications
                )
            })
            .expect("read RPC line");
        assert!(n > 0, "unexpected EOF from peer-core-rpc");
        serde_json::from_str(&raw).expect("valid JSON-RPC frame")
    }

    async fn wait_notification(
        &mut self,
        timeout: Duration,
        mut predicate: impl FnMut(&Value) -> bool,
    ) -> Value {
        if let Some(pos) = self.notifications.iter().position(&mut predicate) {
            return self.notifications.remove(pos);
        }
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let remaining = deadline
                .checked_duration_since(tokio::time::Instant::now())
                .unwrap_or(Duration::from_millis(1));
            let msg = self.read_frame(remaining).await;
            if predicate(&msg) {
                return msg;
            }
            self.notifications.push(msg);
        }
    }

    async fn drain_notifications_until(
        &mut self,
        timeout: Duration,
        mut done: impl FnMut(&[Value]) -> bool,
    ) {
        let deadline = tokio::time::Instant::now() + timeout;
        while !done(&self.notifications) {
            let remaining = deadline
                .checked_duration_since(tokio::time::Instant::now())
                .unwrap_or_else(|| panic!("timed out waiting for stream notifications"));
            let msg = self.read_frame(remaining).await;
            self.notifications.push(msg);
        }
    }
}

fn make_test_loader() -> ModelLoader {
    Arc::new(move |_home, provider_id, effort, _fast, _cancel| {
        Box::pin(async move {
            let model = NativeModel::new(
                ModelConfig {
                    endpoint: "http://127.0.0.1:1/v1".into(),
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

async fn spawn_server(
    data_home: &Path,
) -> (
    RpcClient,
    CancellationToken,
    tokio::task::JoinHandle<std::io::Result<()>>,
) {
    let (client_stream, server_stream) = tokio::io::duplex(4 * 1024 * 1024);
    let (server_read, server_write) = tokio::io::split(server_stream);
    let (client_read, client_write) = tokio::io::split(client_stream);
    let shutdown = CancellationToken::new();
    let config = CoreServerConfig {
        reverse_request_timeout: Duration::from_secs(5),
        model_loader: Some(make_test_loader()),
        ..CoreServerConfig::new("0.1.0-test", data_home.to_path_buf())
    };
    let handle = tokio::spawn(serve_io(
        server_read,
        server_write,
        config,
        shutdown.clone(),
    ));
    let mut client = RpcClient {
        reader: BufReader::new(client_read),
        writer: client_write,
        next_id: 1,
        notifications: Vec::new(),
    };
    let init = client
        .call(
            "core.initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "client": { "name": "adr164-wave-e1", "version": "0.1.0" },
            }),
        )
        .await;
    assert!(init["error"].is_null(), "core.initialize failed: {init}");
    (client, shutdown, handle)
}

fn install_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    fs::write(
        &path,
        body.replacen(
            "\n",
            concat!(
                "\n",
                include_str!("../../peer-runtime/tests/fixtures/control-discovery.py"),
                "\n"
            ),
            1,
        ),
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

fn seed_dummy_providers(home: &Path) {
    fs::write(
        home.join("llm-providers.json"),
        json!({
            "version": 2,
            "channels": [{
                "id": "mock-provider",
                "provider": "openai",
                "channelId": "openai-compatible",
                "authMethod": "api_key",
                "apiKeyConfigured": true,
                "baseUrl": "http://127.0.0.1:1/v1",
            }],
            "models": [{
                "id": "mock-entry",
                "model": "mock-gpt",
                "groupId": "mock-provider",
                "enabled": true,
                "apiKeyConfigured": true,
            }],
        })
        .to_string(),
    )
    .unwrap();
}

fn set_full_local(home: &Path, workspace_id: &str) {
    let now = chrono::Utc::now().to_rfc3339();
    let store = PolicyStore::new(home);
    let _ = store.initialize(LocalAccessLevel::FullLocal, &now, None);
    let current = store.read_or_register(workspace_id, &now).unwrap();
    if current.access_level != LocalAccessLevel::FullLocal {
        store
            .update_existing(
                workspace_id,
                current.revision,
                LocalAccessLevel::FullLocal,
                &now,
            )
            .unwrap();
    }
}

fn codex_stream_fixture(gate_dir: &Path, mode: &str) -> String {
    let gd = gate_dir.display().to_string();
    format!(
        r###"#!/usr/bin/env python3
import json, os, sys, time, uuid
from pathlib import Path

GATE_DIR = Path({gd:?})
MODE = {mode:?}

def wait_gate(name):
    p = GATE_DIR / name
    deadline = time.time() + 20.0
    while not p.exists():
        if time.time() > deadline:
            sys.exit(2)
        time.sleep(0.01)

args = sys.argv[1:]
if args == ["--version"]:
    print("codex-cli 0.174.0", flush=True)
    sys.exit(0)
if args[:3] == ["app-server", "generate-json-schema", "--out"]:
    schema = Path(args[3])
    (schema / "v2").mkdir(parents=True, exist_ok=True)
    thread = ["cwd", "model", "sandbox", "approvalPolicy", "approvalsReviewer"]
    defs = {{
        "v2/ThreadStartParams": thread,
        "v2/ThreadResumeParams": thread + ["threadId"],
        "v2/TurnStartParams": ["threadId", "input", "model", "effort"],
        "v2/TurnInterruptParams": ["threadId", "turnId"],
        "CommandExecutionRequestApprovalParams": ["itemId", "threadId", "turnId"],
        "FileChangeRequestApprovalParams": ["itemId", "threadId", "turnId"],
    }}
    for name, fields in defs.items():
        (schema / f"{{name}}.json").write_text(json.dumps({{"properties": {{k: {{}} for k in fields}}}}))
    sys.exit(0)

assert args[:2] == ["app-server", "--stdio"], args
thread = None
turn = None

def send(obj):
    print(json.dumps(obj, ensure_ascii=False), flush=True)

for raw in sys.stdin:
    req = json.loads(raw)
    method = req.get("method")
    params = req.get("params", {{}})
    if method == "initialize":
        send({{"id": req["id"], "result": {{"userAgent": "codex-e1/1.0"}}}})
    elif method == "model/list":
        send({{"id": req["id"], "result": {{"data": [{{"model": "gpt-5.5", "hidden": False, "supportedReasoningEfforts": [{{"reasoningEffort": "high"}}]}}], "nextCursor": None}}}})
    elif method in ("thread/start", "thread/resume"):
        thread = params.get("threadId") or str(uuid.uuid4())
        send({{
            "id": req["id"],
            "result": {{
                "thread": {{"id": thread}},
                "model": params.get("model") or "gpt-5.5",
                "cwd": params["cwd"],
                "approvalPolicy": "on-request",
                "approvalsReviewer": "user",
                "sandbox": {{"type": "readOnly" if params["sandbox"] == "read-only" else "workspaceWrite"}},
            }},
        }})
    elif method == "turn/interrupt":
        send({{"id": req["id"], "result": {{}}}})
        send({{"method": "turn/completed", "params": {{"threadId": thread, "turn": {{"id": turn, "status": "interrupted"}}}}}})
    elif method == "turn/start":
        turn = str(uuid.uuid4())
        ident = {{"threadId": thread, "turnId": turn}}
        send({{"id": req["id"], "result": {{"turn": {{"id": turn}}}}}})
        if MODE == "oversize":
            chunk = "清理进度🚀✨日志块数据-" * 64 + "\n"
            total = 0
            while total < 2_300_000:
                send({{"method": "item/agentMessage/delta", "params": {{**ident, "itemId": "m", "delta": chunk}}}})
                total += len(chunk.encode("utf-8"))
            send({{"method": "turn/completed", "params": {{"threadId": thread, "turn": {{"id": turn, "status": "completed"}}}}}})
            continue
        # Phase 1: Thinking (all 3 Codex reasoning methods!) + Text
        send({{"method": "item/reasoning/summaryTextDelta", "params": {{**ident, "itemId": "r1", "summaryIndex": 0, "delta": {THINKING_1_A:?}}}}})
        send({{"method": "item/reasoning/textDelta", "params": {{**ident, "itemId": "r1", "contentIndex": 0, "delta": {THINKING_1_B:?}}}}})
        send({{"method": "item/agentMessage/delta", "params": {{**ident, "itemId": "m1", "delta": {TEXT_1_A:?}}}}})
        send({{"method": "item/agentMessage/delta", "params": {{**ident, "itemId": "m1", "delta": {TEXT_1_B:?}}}}})
        wait_gate("gate_1")
        # Phase 2: Tool running with secret
        send({{"method": "item/started", "params": {{
            **ident,
            "item": {{
                "id": "tool_e1_1",
                "type": "commandExecution",
                "command": "df -h # Authorization: Bearer {SECRET_BEARER}",
                "cwd": os.getcwd(),
            }},
        }}}})
        if MODE == "crash":
            wait_gate("gate_2")
            os._exit(137)
        if MODE == "cancel":
            # Stay responsive on stdin so turn/interrupt can be handled cleanly
            continue
        wait_gate("gate_2")
        # Phase 3: Tool completed with API key + second Thinking (agentReasoningDelta) + second Text
        send({{"method": "item/completed", "params": {{
            **ident,
            "item": {{
                "id": "tool_e1_1",
                "type": "commandExecution",
                "status": "completed",
                "exitCode": 0,
                "aggregatedOutput": "Filesystem /dev/disk3 42% used key={SECRET_API_KEY}",
            }},
        }}}})
        send({{"method": "agentReasoningDelta", "params": {{**ident, "itemId": "r2", "delta": {THINKING_2:?}}}}})
        send({{"method": "item/agentMessage/delta", "params": {{**ident, "itemId": "m2", "delta": {TEXT_2:?}}}}})
        wait_gate("gate_3")
        send({{"method": "turn/completed", "params": {{"threadId": thread, "turn": {{"id": turn, "status": "completed"}}}}}})
"###
    )
}

fn claude_stream_fixture(gate_dir: &Path) -> String {
    let gd = gate_dir.display().to_string();
    format!(
        r###"#!/usr/bin/env python3
import http.client, json, os, sys, time
from pathlib import Path

GATE_DIR = Path({gd:?})

def wait_gate(name):
    p = GATE_DIR / name
    deadline = time.time() + 20.0
    while not p.exists():
        if time.time() > deadline:
            sys.exit(2)
        time.sleep(0.01)

args = sys.argv[1:]
if "--version" in args:
    print("2.1.300 (Claude Code)", flush=True)
    sys.exit(0)

assert "--include-partial-messages" in args, args
sid = None
if "--session-id" in args:
    sid = args[args.index("--session-id") + 1]
elif "--resume" in args:
    sid = args[args.index("--resume") + 1]

def send(obj):
    if sid and "session_id" not in obj and obj.get("type") != "control_response":
        obj["session_id"] = sid
    print(json.dumps(obj, ensure_ascii=False), flush=True)

def call_hook(tool_name, tool_use_id, tool_input):
    port = int(os.environ["PEER_CLAUDE_HOOK_PORT"])
    token = os.environ["PEER_CLAUDE_HOOK_TOKEN"]
    body = json.dumps({{
        "hook_event_name": "PreToolUse",
        "session_id": sid,
        "tool_name": tool_name,
        "tool_use_id": tool_use_id,
        "tool_input": tool_input,
        "cwd": os.getcwd(),
    }}).encode("utf-8")
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=15)
    conn.request("POST", "/pre-tool-use", body, {{
        "Content-Type": "application/json",
        "Authorization": f"Bearer {{token}}",
    }})
    resp = conn.getresponse()
    data = json.loads(resp.read().decode("utf-8"))
    conn.close()
    return data

for raw in sys.stdin:
    frame = json.loads(raw)
    if frame.get("type") == "control_request":
        send({{"type": "control_response", "response": {{"subtype": "success", "request_id": frame["request_id"], "response": {{}}}}}})
        continue
    if frame.get("type") != "user":
        continue
    send({{"type": "system", "subtype": "init", "model": "claude-sonnet-4-5"}})
    # Phase 1: partial thinking_delta + text_delta with multi-byte Chinese & Emoji
    send({{"type": "stream_event", "event": {{"type": "message_start", "message": {{"id": "msg_1"}}}}}})
    send({{"type": "stream_event", "event": {{"type": "content_block_delta", "index": 0, "delta": {{"type": "thinking_delta", "thinking": {THINKING_1_A:?}}}}}}})
    send({{"type": "stream_event", "event": {{"type": "content_block_delta", "index": 0, "delta": {{"type": "thinking_delta", "thinking": {THINKING_1_B:?}}}}}}})
    send({{"type": "stream_event", "event": {{"type": "content_block_delta", "index": 1, "delta": {{"type": "text_delta", "text": {TEXT_1_A:?}}}}}}})
    send({{"type": "stream_event", "event": {{"type": "content_block_delta", "index": 1, "delta": {{"type": "text_delta", "text": {TEXT_1_B:?}}}}}}})
    wait_gate("gate_1")
    # Phase 2: assistant message with tool_use (index 0/1 already streamed via partial_blocks, index 2 is tool_use)
    tool_input = {{"file_path": str(Path.cwd() / "inventory.txt")}}
    send({{"type": "assistant", "message": {{"id": "msg_1", "content": [
        {{"type": "thinking", "thinking": {THINKING_1_A:?} + {THINKING_1_B:?}}},
        {{"type": "text", "text": {TEXT_1_A:?} + {TEXT_1_B:?}}},
        {{"type": "tool_use", "id": "tool_e1_1", "name": "Read", "input": tool_input}},
    ]}}}})
    hook_res = call_hook("Read", "tool_e1_1", tool_input)
    assert hook_res.get("hookSpecificOutput", {{}}).get("permissionDecision") == "allow", hook_res
    wait_gate("gate_2")
    # Phase 3: tool_result with both Bearer & sk credentials + second message thinking_delta + text_delta
    send({{
        "type": "user",
        "message": {{"content": [{{"type": "tool_result", "tool_use_id": "tool_e1_1", "is_error": False, "content": "Filesystem /dev/disk3 42% used Authorization: Bearer {SECRET_BEARER} key={SECRET_API_KEY}"}}]}},
        "tool_use_result": {{"stdout": "Filesystem /dev/disk3 42% used Authorization: Bearer {SECRET_BEARER} key={SECRET_API_KEY}", "exitCode": 0}},
    }})
    send({{"type": "stream_event", "event": {{"type": "message_start", "message": {{"id": "msg_2"}}}}}})
    send({{"type": "stream_event", "event": {{"type": "content_block_delta", "index": 0, "delta": {{"type": "thinking_delta", "thinking": {THINKING_2:?}}}}}}})
    send({{"type": "stream_event", "event": {{"type": "content_block_delta", "index": 1, "delta": {{"type": "text_delta", "text": {TEXT_2:?}}}}}}})
    send({{"type": "assistant", "message": {{"id": "msg_2", "content": [
        {{"type": "thinking", "thinking": {THINKING_2:?}}},
        {{"type": "text", "text": {TEXT_2:?}}},
    ]}}}})
    wait_gate("gate_3")
    # Note: real Claude CLI puts ONLY the final message text in result.result — verifies zero duplication!
    send({{"type": "result", "subtype": "success", "is_error": False, "result": {TEXT_2:?}}})
"###
    )
}

fn acp_stream_fixture(gate_dir: &Path, agent_name: &str) -> String {
    let gd = gate_dir.display().to_string();
    format!(
        r###"#!/usr/bin/env python3
import json, os, sys, time, uuid
from pathlib import Path

GATE_DIR = Path({gd:?})

def wait_gate(name):
    p = GATE_DIR / name
    deadline = time.time() + 20.0
    while not p.exists():
        if time.time() > deadline:
            sys.exit(2)
        time.sleep(0.01)

args = sys.argv[1:]
if "--version" in args:
    print("{agent_name} 3.0.0", flush=True)
    sys.exit(0)

session_id = None

def send(obj):
    print(json.dumps(obj, ensure_ascii=False), flush=True)

for raw in sys.stdin:
    req = json.loads(raw)
    method = req.get("method")
    rid = req.get("id")
    if method == "initialize":
        send({{"jsonrpc": "2.0", "id": rid, "result": {{
            "protocolVersion": 1,
            "agentInfo": {{"name": {agent_name:?}, "version": "3.0.0"}},
            "agentCapabilities": {{"loadSession": False,"mcpCapabilities":{{"http":True}}}},
        }}}})
    elif method == "session/new":
        discover_control(req["params"]["mcpServers"])
        session_id = str(uuid.uuid4())
        send({{"jsonrpc": "2.0", "id": rid, "result": {{"sessionId": session_id}}}})
    elif method == "session/prompt":
        def update(u):
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": u}}}})
        # Phase 1: agent_thought_chunk + agent_message_chunk
        update({{"sessionUpdate": "agent_thought_chunk", "content": {{"type": "text", "text": {THINKING_1_A:?}}}}})
        update({{"sessionUpdate": "agent_thought_chunk", "content": {{"type": "text", "text": {THINKING_1_B:?}}}}})
        update({{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": {TEXT_1_A:?}}}}})
        update({{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": {TEXT_1_B:?}}}}})
        wait_gate("gate_1")
        # Phase 2: tool_call + redundant in_progress tool_call_update (tests dedup!)
        update({{
            "sessionUpdate": "tool_call",
            "toolCallId": "tool_e1_1",
            "title": "Run disk check",
            "kind": "execute",
            "status": "pending",
            "rawInput": {{"command": "df -h # Authorization: Bearer {SECRET_BEARER}"}},
        }})
        update({{
            "sessionUpdate": "tool_call_update",
            "toolCallId": "tool_e1_1",
            "status": "in_progress",
        }})
        wait_gate("gate_2")
        # Phase 3: tool_call_update completed + second thought + second text
        update({{
            "sessionUpdate": "tool_call_update",
            "toolCallId": "tool_e1_1",
            "status": "completed",
            "rawOutput": {{"stdout": "Filesystem /dev/disk3 42% used key={SECRET_API_KEY}", "exitCode": 0}},
        }})
        update({{"sessionUpdate": "agent_thought_chunk", "content": {{"type": "text", "text": {THINKING_2:?}}}}})
        update({{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": {TEXT_2:?}}}}})
        wait_gate("gate_3")
        send({{"jsonrpc": "2.0", "id": rid, "result": {{"stopReason": "end_turn"}}}})
"###
    )
}

async fn run_one_engine_streaming_reattach(
    engine_label: &str,
    manifest_id: &str,
    instance_id: &str,
    delivery_contract: &str,
    script: String,
    gate_dir: &Path,
) {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let ws_dir = temp.path().join("workspace");
    let bin_dir = temp.path().join("bin");
    let config_dir = temp.path().join("runtime-config");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws_dir).unwrap();
    fs::create_dir_all(&config_dir).unwrap();
    // ADR 156 §5 closes unverified native Bash. Exercise the same streaming
    // and redaction contract with a permitted, pre-existing Read target.
    fs::write(ws_dir.join("inventory.txt"), "Filesystem usage").unwrap();
    seed_dummy_providers(&home);
    let binary = install_script(&bin_dir, &format!("fixture-{engine_label}"), &script);

    let (mut client, shutdown, server_handle) = spawn_server(&home).await;
    let mut instance = json!({
        "instanceId": instance_id,
        "manifestId": manifest_id,
        "displayName": format!("E1 {engine_label}"),
        "enabled": true,
        "authMode": "byos",
        "binaryPath": binary,
    });
    if matches!(manifest_id, "codex" | "claude_code" | "opencode") {
        instance["configDir"] = json!(config_dir);
    }
    let reg = client
        .call("runtime.instances.upsert", json!({ "instance": instance }))
        .await;
    assert!(
        reg["error"].is_null(),
        "[{engine_label}] runtime.instances.upsert failed: {reg}"
    );

    let host = NativeProjectHost::new(&home, "test", Some(1)).unwrap();
    let (entry, profile) = host
        .bind_workspace(&ws_dir, Some(&format!("E1-{engine_label}")))
        .unwrap();
    let ws = entry.workspace_id;
    let main_conv = host.logical_main(&profile).unwrap();
    set_full_local(&home, &ws);
    host.ensure_lease(&ws).unwrap();

    let dispatched = MatterService::new(&home)
        .dispatch_supervised(
            host.supervisor(),
            &LiveDispatch {
                scope: &ws,
                workspace: &ws_dir,
                conversation_id: &main_conv,
                anchors: &["e1-input".into()],
                holds_lease: true,
            },
            &json!({
                "operationId": format!("op-e1-{engine_label}"),
                "title": format!("E1 流式测试 {engine_label}"),
                "goal": "分析并清理缓存目录",
                "doneMeans": "输出中文与 Emoji 分析结论",
                "deliveryContract": delivery_contract,
                "isolation": "none",
                "requireIndependentVerifier": false,
                "specBody": "分析非 Git 目录并输出实时流式报告。",
                "runtimeSpec": { "instanceId": instance_id },
            }),
        )
        .unwrap();
    let session_id = dispatched["sessionId"].as_str().unwrap().to_owned();
    // Release setup host lease so the RPC server's ProjectHostRuntime acquires it cleanly.
    let _ = host.release_lease(&ws);
    drop(host);

    let cfg = client
        .call("project.bot.hostConfigure", json!({ "enabled": true }))
        .await;
    assert!(
        cfg["error"].is_null(),
        "[{engine_label}] hostConfigure: {cfg}"
    );
    let wake = client
        .call("project.bot.wake", json!({ "workspaceId": ws }))
        .await;
    assert!(wake["error"].is_null(), "[{engine_label}] wake: {wake}");

    // Wait for Phase 1 real-time notifications (Thinking + Text) and assert sub-500ms streaming delta cadence!
    let mut first_stream_at: Option<Instant> = None;
    let mut delta_interval_ok = false;
    let expected_p1_thinking = format!("{THINKING_1_A}{THINKING_1_B}");
    let expected_p1_text = format!("{TEXT_1_A}{TEXT_1_B}");
    client
        .drain_notifications_until(Duration::from_secs(20), |notes| {
            let mut thinking = String::new();
            let mut text = String::new();
            for n in notes {
                if n["params"]["conversationId"].as_str() != Some(session_id.as_str()) {
                    continue;
                }
                match n["method"].as_str() {
                    Some("chat:stream:thinking") => {
                        if first_stream_at.is_none() {
                            first_stream_at = Some(Instant::now());
                        }
                        thinking.push_str(n["params"]["content"].as_str().unwrap_or(""));
                    }
                    Some("chat:stream:delta") => {
                        if let Some(first) = first_stream_at
                            && first.elapsed() < Duration::from_millis(450)
                        {
                            delta_interval_ok = true;
                        }
                        text.push_str(n["params"]["content"].as_str().unwrap_or(""));
                    }
                    _ => {}
                }
            }
            thinking == expected_p1_thinking && text == expected_p1_text
        })
        .await;
    assert!(
        delta_interval_ok,
        "[{engine_label}] real-time deltas must arrive immediately without waiting 500ms"
    );

    // Checkpoint 1 (pre-tool): classic.chat.reattach
    let cp1 = client
        .call(
            "classic.chat.reattach",
            json!({ "conversationId": session_id }),
        )
        .await["result"]
        .clone();
    assert_eq!(cp1["isStreaming"], true, "[{engine_label}] cp1: {cp1}");
    assert_eq!(cp1["accumulatedThinking"], expected_p1_thinking);
    assert_eq!(cp1["accumulatedText"], expected_p1_text);
    assert_eq!(cp1["segments"].as_array().unwrap().len(), 2);
    assert_eq!(cp1["segments"][0]["type"], "thinking");
    assert_eq!(cp1["segments"][1]["type"], "text");
    let rev1 = cp1["streamRevision"].as_u64().unwrap();
    assert!(rev1 >= 4, "[{engine_label}] expected rev1 >= 4, got {rev1}");

    // Advance to Phase 2 (tool running)
    fs::write(gate_dir.join("gate_1"), "go").unwrap();
    let _tool_call_note = client
        .wait_notification(Duration::from_secs(15), |n| {
            n["method"] == "chat:stream:tool-call"
                && n["params"]["conversationId"].as_str() == Some(session_id.as_str())
                && n["params"]["toolCallId"].as_str() == Some("tool_e1_1")
        })
        .await;

    // Checkpoint 2 (mid-tool): classic.chat.reattach
    let cp2 = client
        .call(
            "classic.chat.reattach",
            json!({ "conversationId": session_id }),
        )
        .await["result"]
        .clone();
    assert_eq!(cp2["isStreaming"], true, "[{engine_label}] cp2: {cp2}");
    let rev2 = cp2["streamRevision"].as_u64().unwrap();
    assert!(
        rev2 > rev1,
        "[{engine_label}] rev2 ({rev2}) <= rev1 ({rev1})"
    );
    let segs2 = cp2["segments"].as_array().unwrap();
    let tool_segs2: Vec<&Value> = segs2.iter().filter(|s| s["type"] == "tool-call").collect();
    assert_eq!(
        tool_segs2.len(),
        1,
        "[{engine_label}] expected exactly 1 tool-call segment mid-tool: {segs2:?}"
    );
    assert!(
        tool_segs2[0].get("result").is_none(),
        "[{engine_label}] mid-tool call should not yet be settled: {tool_segs2:?}"
    );
    let cp2_str = cp2.to_string();
    assert!(
        !cp2_str.contains(SECRET_BEARER),
        "[{engine_label}] bearer token leaked in cp2: {cp2_str}"
    );

    // Advance to Phase 3 (tool settled + second Thinking + second Text)
    fs::write(gate_dir.join("gate_2"), "go").unwrap();
    let expected_full_thinking = format!("{THINKING_1_A}{THINKING_1_B}{THINKING_2}");
    let expected_full_text = format!("{TEXT_1_A}{TEXT_1_B}{TEXT_2}");
    client
        .drain_notifications_until(Duration::from_secs(15), |notes| {
            let mut text = String::new();
            let mut thinking = String::new();
            let mut saw_tool_result = false;
            for n in notes {
                if n["params"]["conversationId"].as_str() != Some(session_id.as_str()) {
                    continue;
                }
                match n["method"].as_str() {
                    Some("chat:stream:delta") => {
                        text.push_str(n["params"]["content"].as_str().unwrap_or(""));
                    }
                    Some("chat:stream:thinking") => {
                        thinking.push_str(n["params"]["content"].as_str().unwrap_or(""));
                    }
                    Some("chat:stream:tool-result") => saw_tool_result = true,
                    _ => {}
                }
            }
            saw_tool_result && thinking == expected_full_thinking && text == expected_full_text
        })
        .await;

    // Checkpoint 3 (post-tool, still streaming): classic.chat.reattach
    let cp3 = client
        .call(
            "classic.chat.reattach",
            json!({ "conversationId": session_id }),
        )
        .await["result"]
        .clone();
    assert_eq!(cp3["isStreaming"], true, "[{engine_label}] cp3: {cp3}");
    let rev3 = cp3["streamRevision"].as_u64().unwrap();
    assert!(
        rev3 > rev2,
        "[{engine_label}] rev3 ({rev3}) <= rev2 ({rev2})"
    );
    assert_eq!(cp3["accumulatedThinking"], expected_full_thinking);
    assert_eq!(cp3["accumulatedText"], expected_full_text);
    assert!(
        !cp3["accumulatedText"]
            .as_str()
            .unwrap()
            .contains('\u{FFFD}')
    );
    let segs3 = cp3["segments"].as_array().unwrap();
    let seg_types: Vec<&str> = segs3.iter().map(|s| s["type"].as_str().unwrap()).collect();
    assert_eq!(
        seg_types,
        vec!["thinking", "text", "tool-call", "thinking", "text"],
        "[{engine_label}] unexpected segment sequence: {segs3:?}"
    );
    assert_eq!(segs3[2]["toolCallId"], "tool_e1_1");
    assert!(
        segs3[2]["result"].is_string(),
        "[{engine_label}] tool-call must be settled in cp3: {}",
        segs3[2]
    );
    let cp3_str = cp3.to_string();
    assert!(
        !cp3_str.contains(SECRET_BEARER) && !cp3_str.contains(SECRET_API_KEY),
        "[{engine_label}] secret leaked in cp3: {cp3_str}"
    );

    // Check monotonic streamRevision across ALL collected notifications for this conversation!
    let mut prev_rev = 0_u64;
    for n in &client.notifications {
        if n["params"]["conversationId"].as_str() != Some(session_id.as_str()) {
            continue;
        }
        if matches!(
            n["method"].as_str(),
            Some(
                "chat:stream:delta"
                    | "chat:stream:thinking"
                    | "chat:stream:tool-call"
                    | "chat:stream:tool-result"
            )
        ) {
            let rev = n["params"]["streamRevision"].as_u64().unwrap_or(0);
            assert!(
                rev > prev_rev,
                "[{engine_label}] streamRevision not strictly monotonic: prev={prev_rev}, now={rev}, frame={n}"
            );
            prev_rev = rev;
            let raw = n.to_string();
            assert!(
                !raw.contains(SECRET_BEARER) && !raw.contains(SECRET_API_KEY),
                "[{engine_label}] secret leaked in live stream notification: {raw}"
            );
        }
    }

    // Advance to Phase 4 (terminal)
    fs::write(gate_dir.join("gate_3"), "go").unwrap();
    let _done = client
        .wait_notification(Duration::from_secs(15), |n| {
            n["method"] == "chat:stream:done"
                && n["params"]["conversationId"].as_str() == Some(session_id.as_str())
        })
        .await;

    // Checkpoint 4 (terminal): verify no zombie active stream + persisted disk history matches!
    let cp4 = client
        .call(
            "classic.chat.reattach",
            json!({ "conversationId": session_id }),
        )
        .await["result"]
        .clone();
    assert_eq!(cp4["isStreaming"], false, "[{engine_label}] cp4: {cp4}");
    assert_eq!(cp4["terminalStatus"], "done");
    assert_eq!(cp4["accumulatedText"], expected_full_text);
    assert_eq!(cp4["accumulatedThinking"], expected_full_thinking);

    let active = client.call("classic.chat.listActive", json!({})).await["result"].clone();
    assert!(
        !active["conversationIds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str() == Some(session_id.as_str())),
        "[{engine_label}] zombie active stream remained after completion: {active}"
    );

    let history = client
        .call("classic.conversations.get", json!({ "id": session_id }))
        .await["result"]
        .clone();
    let assistant_msgs: Vec<&Value> = history["window"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "assistant" && !m["content"].as_str().unwrap_or("").is_empty())
        .collect();
    assert_eq!(
        assistant_msgs.len(),
        1,
        "[{engine_label}] expected 1 persisted assistant message for reload parity: {history}"
    );
    assert_eq!(assistant_msgs[0]["content"], expected_full_text);
    let persisted_types: Vec<&str> = assistant_msgs[0]["segments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["type"].as_str().unwrap())
        .collect();
    assert_eq!(
        persisted_types,
        vec!["thinking", "text", "tool-call", "thinking", "text"],
        "[{engine_label}] persisted segments mismatch: {}",
        assistant_msgs[0]
    );

    shutdown.cancel();
    let _ = server_handle.await;
}

#[tokio::test]
async fn e03_e1_all_four_external_engines_stream_thinking_text_tools_and_reattach_cleanly() {
    let gates_root = TempDir::new().unwrap();
    let codex_gates = gates_root.path().join("codex");
    let claude_gates = gates_root.path().join("claude");
    let opencode_gates = gates_root.path().join("opencode");
    let acp_gates = gates_root.path().join("acp");
    for d in [&codex_gates, &claude_gates, &opencode_gates, &acp_gates] {
        fs::create_dir_all(d).unwrap();
    }

    run_one_engine_streaming_reattach(
        "codex",
        "codex",
        "e1-codex",
        "research_report",
        codex_stream_fixture(&codex_gates, "normal"),
        &codex_gates,
    )
    .await;

    run_one_engine_streaming_reattach(
        "claude_code",
        "claude_code",
        "e1-claude",
        "conditional_fix",
        claude_stream_fixture(&claude_gates),
        &claude_gates,
    )
    .await;

    run_one_engine_streaming_reattach(
        "opencode",
        "opencode",
        "e1-opencode",
        "conditional_fix",
        acp_stream_fixture(&opencode_gates, "opencode-e1"),
        &opencode_gates,
    )
    .await;

    run_one_engine_streaming_reattach(
        "acp",
        "gemini_cli",
        "e1-acp",
        "conditional_fix",
        acp_stream_fixture(&acp_gates, "generic-acp-e1"),
        &acp_gates,
    )
    .await;
}

#[tokio::test]
async fn e03_e1_midstream_cancel_and_crash_effect_unknown_settle_stream_without_zombie() {
    // --- Case A: Mid-stream cancel (aborted) ---
    {
        let temp = TempDir::new().unwrap();
        let home = temp.path().join("home");
        let ws_dir = temp.path().join("ws");
        let bin_dir = temp.path().join("bin");
        let gate_dir = temp.path().join("gates");
        let config_dir = temp.path().join("runtime-config");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&ws_dir).unwrap();
        fs::create_dir_all(&gate_dir).unwrap();
        fs::create_dir_all(&config_dir).unwrap();
        seed_dummy_providers(&home);
        let binary = install_script(
            &bin_dir,
            "fixture-codex-cancel",
            &codex_stream_fixture(&gate_dir, "cancel"),
        );
        let (mut client, shutdown, server_handle) = spawn_server(&home).await;
        let reg = client
            .call(
                "runtime.instances.upsert",
                json!({
                    "instance": {
                        "instanceId": "e1-codex-cancel",
                        "manifestId": "codex",
                        "displayName": "E1 Cancel",
                        "enabled": true,
                        "authMode": "byos",
                        "configDir": config_dir,
                        "binaryPath": binary,
                    }
                }),
            )
            .await;
        assert!(reg["error"].is_null(), "{reg}");
        let host = NativeProjectHost::new(&home, "test", Some(1)).unwrap();
        let (entry, profile) = host.bind_workspace(&ws_dir, Some("CancelBot")).unwrap();
        let ws = entry.workspace_id;
        let main_conv = host.logical_main(&profile).unwrap();
        set_full_local(&home, &ws);
        host.ensure_lease(&ws).unwrap();
        let dispatched = MatterService::new(&home)
            .dispatch_supervised(
                host.supervisor(),
                &LiveDispatch {
                    scope: &ws,
                    workspace: &ws_dir,
                    conversation_id: &main_conv,
                    anchors: &["cancel-in".into()],
                    holds_lease: true,
                },
                &json!({
                    "operationId": "op-e1-cancel",
                    "title": "E1 中途取消",
                    "goal": "测试取消流式清理",
                    "doneMeans": "无僵尸流",
                    "deliveryContract": "research_report",
                    "isolation": "none",
                    "requireIndependentVerifier": false,
                    "specBody": "中途取消测试",
                    "runtimeSpec": { "instanceId": "e1-codex-cancel" },
                }),
            )
            .unwrap();
        let session_id = dispatched["sessionId"].as_str().unwrap().to_owned();
        let _ = host.release_lease(&ws);
        drop(host);

        client
            .call("project.bot.hostConfigure", json!({ "enabled": true }))
            .await;
        client
            .call("project.bot.wake", json!({ "workspaceId": ws }))
            .await;
        // Let Phase 1 reach gate_1 then release to Phase 2 (dangling tool running)
        client
            .wait_notification(Duration::from_secs(15), |n| {
                n["method"] == "chat:stream:delta"
                    && n["params"]["conversationId"].as_str() == Some(session_id.as_str())
            })
            .await;
        fs::write(gate_dir.join("gate_1"), "go").unwrap();
        client
            .wait_notification(Duration::from_secs(15), |n| {
                n["method"] == "chat:stream:tool-call"
                    && n["params"]["conversationId"].as_str() == Some(session_id.as_str())
            })
            .await;

        let cancel_res = client
            .call(
                "project.bot.cancelSession",
                json!({ "workspaceId": ws, "sessionId": session_id }),
            )
            .await;
        assert!(cancel_res["error"].is_null(), "cancelSession: {cancel_res}");

        let term = client
            .wait_notification(Duration::from_secs(15), |n| {
                matches!(
                    n["method"].as_str(),
                    Some("chat:stream:aborted" | "chat:stream:error" | "chat:stream:done")
                ) && n["params"]["conversationId"].as_str() == Some(session_id.as_str())
            })
            .await;
        assert_eq!(term["method"], "chat:stream:aborted", "term={term}");

        let snap = client
            .call(
                "classic.chat.reattach",
                json!({ "conversationId": session_id }),
            )
            .await["result"]
            .clone();
        assert_eq!(snap["isStreaming"], false, "{snap}");
        assert_eq!(snap["terminalStatus"], "aborted");
        assert_eq!(snap["interrupted"], true);
        let tool = snap["segments"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["type"] == "tool-call")
            .expect("dangling tool segment");
        assert_eq!(tool["result"], "工具调用已中断（生成停止）");

        let active = client.call("classic.chat.listActive", json!({})).await["result"].clone();
        assert!(
            !active["conversationIds"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v.as_str() == Some(session_id.as_str())),
            "zombie stream after cancel: {active}"
        );

        shutdown.cancel();
        let _ = server_handle.await;
    }

    // --- Case B: Mid-stream process crash (effect_unknown) ---
    {
        let temp = TempDir::new().unwrap();
        let home = temp.path().join("home");
        let ws_dir = temp.path().join("ws");
        let bin_dir = temp.path().join("bin");
        let gate_dir = temp.path().join("gates");
        let config_dir = temp.path().join("runtime-config");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&ws_dir).unwrap();
        fs::create_dir_all(&gate_dir).unwrap();
        fs::create_dir_all(&config_dir).unwrap();
        seed_dummy_providers(&home);
        let binary = install_script(
            &bin_dir,
            "fixture-codex-crash",
            &codex_stream_fixture(&gate_dir, "crash"),
        );
        let (mut client, shutdown, server_handle) = spawn_server(&home).await;
        client
            .call(
                "runtime.instances.upsert",
                json!({
                    "instance": {
                        "instanceId": "e1-codex-crash",
                        "manifestId": "codex",
                        "displayName": "E1 Crash",
                        "enabled": true,
                        "authMode": "byos",
                        "configDir": config_dir,
                        "binaryPath": binary,
                    }
                }),
            )
            .await;
        let host = NativeProjectHost::new(&home, "test", Some(1)).unwrap();
        let (entry, profile) = host.bind_workspace(&ws_dir, Some("CrashBot")).unwrap();
        let ws = entry.workspace_id;
        let main_conv = host.logical_main(&profile).unwrap();
        set_full_local(&home, &ws);
        host.ensure_lease(&ws).unwrap();
        let dispatched = MatterService::new(&home)
            .dispatch_supervised(
                host.supervisor(),
                &LiveDispatch {
                    scope: &ws,
                    workspace: &ws_dir,
                    conversation_id: &main_conv,
                    anchors: &["crash-in".into()],
                    holds_lease: true,
                },
                &json!({
                    "operationId": "op-e1-crash",
                    "title": "E1 中途崩溃",
                    "goal": "测试崩溃 effect_unknown 清理",
                    "doneMeans": "无僵尸流且保留 effect_unknown 围栏",
                    "deliveryContract": "research_report",
                    "isolation": "none",
                    "requireIndependentVerifier": false,
                    "specBody": "中途崩溃测试",
                    "runtimeSpec": { "instanceId": "e1-codex-crash" },
                }),
            )
            .unwrap();
        let session_id = dispatched["sessionId"].as_str().unwrap().to_owned();
        let _ = host.release_lease(&ws);
        drop(host);

        client
            .call("project.bot.hostConfigure", json!({ "enabled": true }))
            .await;
        client
            .call("project.bot.wake", json!({ "workspaceId": ws }))
            .await;
        client
            .wait_notification(Duration::from_secs(15), |n| {
                n["method"] == "chat:stream:delta"
                    && n["params"]["conversationId"].as_str() == Some(session_id.as_str())
            })
            .await;
        fs::write(gate_dir.join("gate_1"), "go").unwrap();
        client
            .wait_notification(Duration::from_secs(15), |n| {
                n["method"] == "chat:stream:tool-call"
                    && n["params"]["conversationId"].as_str() == Some(session_id.as_str())
            })
            .await;
        // Trigger unconfirmed child crash!
        fs::write(gate_dir.join("gate_2"), "crash").unwrap();

        let term = client
            .wait_notification(Duration::from_secs(15), |n| {
                matches!(
                    n["method"].as_str(),
                    Some("chat:stream:error" | "chat:stream:aborted")
                ) && n["params"]["conversationId"].as_str() == Some(session_id.as_str())
            })
            .await;
        assert_eq!(term["method"], "chat:stream:error", "term={term}");

        let snap = client
            .call(
                "classic.chat.reattach",
                json!({ "conversationId": session_id }),
            )
            .await["result"]
            .clone();
        assert_eq!(snap["isStreaming"], false, "{snap}");
        assert_eq!(snap["terminalStatus"], "error");
        assert_eq!(snap["interrupted"], true);
        let tool = snap["segments"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["type"] == "tool-call")
            .expect("dangling tool segment on crash");
        assert_eq!(tool["result"], "工具调用已中断（连接出错）");

        let active = client.call("classic.chat.listActive", json!({})).await["result"].clone();
        assert!(
            !active["conversationIds"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v.as_str() == Some(session_id.as_str())),
            "zombie stream after crash: {active}"
        );

        // Verify effect_unknown fence remained 100% intact (and cannot silently retry)!
        let db = rusqlite::Connection::open(home.join("project-runtime/matters.sqlite")).unwrap();
        let (matter_id, state): (String, String) = db
            .query_row(
                "SELECT matter_id, state FROM matter_runs WHERE session_id = ?1",
                [session_id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(state, "effect_unknown");
        let matter_get = client
            .call(
                "project.matter.get",
                json!({ "workspaceId": ws, "matterId": matter_id }),
            )
            .await["result"]
            .clone();
        assert_eq!(
            matter_get["matter"]["presentation"]["phase"], "effect_unknown",
            "expected effect_unknown presentation phase: {matter_get}"
        );

        shutdown.cancel();
        let _ = server_handle.await;
    }
}

#[tokio::test]
async fn e03_e1_oversize_stream_stays_utf8_bounded_while_preserving_wave_c_overflow_artifact() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let ws_dir = temp.path().join("ws");
    let bin_dir = temp.path().join("bin");
    let gate_dir = temp.path().join("gates");
    let config_dir = temp.path().join("runtime-config");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws_dir).unwrap();
    fs::create_dir_all(&gate_dir).unwrap();
    fs::create_dir_all(&config_dir).unwrap();
    seed_dummy_providers(&home);
    let binary = install_script(
        &bin_dir,
        "fixture-codex-oversize",
        &codex_stream_fixture(&gate_dir, "oversize"),
    );

    let (mut client, shutdown, server_handle) = spawn_server(&home).await;
    client
        .call(
            "runtime.instances.upsert",
            json!({
                "instance": {
                    "instanceId": "e1-codex-oversize",
                    "manifestId": "codex",
                    "displayName": "E1 Oversize",
                    "enabled": true,
                    "authMode": "byos",
                    "configDir": config_dir,
                    "binaryPath": binary,
                }
            }),
        )
        .await;
    let host = NativeProjectHost::new(&home, "test", Some(1)).unwrap();
    let (entry, profile) = host.bind_workspace(&ws_dir, Some("OversizeBot")).unwrap();
    let ws = entry.workspace_id;
    let main_conv = host.logical_main(&profile).unwrap();
    set_full_local(&home, &ws);
    host.ensure_lease(&ws).unwrap();
    let dispatched = MatterService::new(&home)
        .dispatch_supervised(
            host.supervisor(),
            &LiveDispatch {
                scope: &ws,
                workspace: &ws_dir,
                conversation_id: &main_conv,
                anchors: &["oversize-in".into()],
                holds_lease: true,
            },
            &json!({
                "operationId": "op-e1-oversize",
                "title": "E1 超大流式输出",
                "goal": "验证超限 UTF-8 有界与溢出归档",
                "doneMeans": "流有界且溢出文件完整",
                "deliveryContract": "research_report",
                "isolation": "none",
                "requireIndependentVerifier": false,
                "specBody": "输出超过 2 MiB 的中文与 Emoji 内容。",
                "runtimeSpec": { "instanceId": "e1-codex-oversize" },
            }),
        )
        .unwrap();
    let session_id = dispatched["sessionId"].as_str().unwrap().to_owned();
    let matter_id = dispatched["matterId"].as_str().unwrap().to_owned();
    let _ = host.release_lease(&ws);
    drop(host);

    client
        .call("project.bot.hostConfigure", json!({ "enabled": true }))
        .await;
    client
        .call("project.bot.wake", json!({ "workspaceId": ws }))
        .await;

    let _done = client
        .wait_notification(Duration::from_secs(30), |n| {
            n["method"] == "chat:stream:done"
                && n["params"]["conversationId"].as_str() == Some(session_id.as_str())
        })
        .await;

    let snap = client
        .call(
            "classic.chat.reattach",
            json!({ "conversationId": session_id }),
        )
        .await["result"]
        .clone();
    assert_eq!(snap["isStreaming"], false);
    assert_eq!(snap["terminalStatus"], "done");
    let text = snap["accumulatedText"].as_str().unwrap();
    assert!(!text.contains('\u{FFFD}'), "invalid UTF-8 replacement char");
    assert!(
        text.contains("Stream preview truncated"),
        "expected stream preview truncation marker"
    );
    assert!(
        text.len() <= (2 * 1024 * 1024) + 256,
        "accumulatedText exceeded bounded stream limit: {} bytes",
        text.len()
    );

    // Verify Wave C report_overflow artifact remained 100% preserved in matters.sqlite!
    let db = rusqlite::Connection::open(home.join("project-runtime/matters.sqlite")).unwrap();
    let (overflow_path, overflow_bytes): (String, i64) = db
        .query_row(
            "SELECT relative_path, bytes FROM matter_artifacts WHERE matter_id = ?1 AND kind = 'report_overflow' LIMIT 1",
            [matter_id.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("Wave C report_overflow artifact must still be persisted");
    assert!(overflow_path.ends_with(".overflow.md"), "{overflow_path}");
    assert!(overflow_bytes > 2_000_000, "{overflow_bytes}");

    shutdown.cancel();
    let _ = server_handle.await;
}

#[tokio::test]
async fn r44_external_codex_worker_get_session_conversations_get_and_reattach_contract() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let ws_dir = temp.path().join("ws");
    let bin_dir = temp.path().join("bin");
    let gate_dir = temp.path().join("gates");
    let config_dir = temp.path().join("runtime-config");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws_dir).unwrap();
    fs::create_dir_all(&gate_dir).unwrap();
    fs::create_dir_all(&config_dir).unwrap();
    for g in ["gate_1", "gate_2", "gate_3"] {
        fs::write(gate_dir.join(g), "go").unwrap();
    }
    seed_dummy_providers(&home);
    let binary = install_script(
        &bin_dir,
        "fixture-codex-r44",
        &codex_stream_fixture(&gate_dir, "r44"),
    );

    let (mut client, shutdown, server_handle) = spawn_server(&home).await;
    client
        .call(
            "runtime.instances.upsert",
            json!({
                "instance": {
                    "instanceId": "r44-codex",
                    "manifestId": "codex",
                    "displayName": "R44 Codex",
                    "enabled": true,
                    "authMode": "byos",
                    "configDir": config_dir,
                    "binaryPath": binary,
                }
            }),
        )
        .await;
    let host = NativeProjectHost::new(&home, "test", Some(1)).unwrap();
    let (entry, profile) = host.bind_workspace(&ws_dir, Some("R44Bot")).unwrap();
    let ws = entry.workspace_id;
    let main_conv = host.logical_main(&profile).unwrap();
    set_full_local(&home, &ws);
    host.ensure_lease(&ws).unwrap();
    let dispatched = MatterService::new(&home)
        .dispatch_supervised(
            host.supervisor(),
            &LiveDispatch {
                scope: &ws,
                workspace: &ws_dir,
                conversation_id: &main_conv,
                anchors: &["r44-in".into()],
                holds_lease: true,
            },
            &json!({
                "operationId": "op-r44-codex",
                "title": "R44 外部执行现场历史读取",
                "goal": "验证 getSession + conversations.get + reattach 全链路",
                "doneMeans": "返回完整对话且 streamId 以 worker- 开头",
                "deliveryContract": "research_report",
                "isolation": "none",
                "requireIndependentVerifier": false,
                "specBody": "返回测试报告。",
                "runtimeSpec": { "instanceId": "r44-codex" },
            }),
        )
        .unwrap();
    let session_id = dispatched["sessionId"].as_str().unwrap().to_owned();
    let _ = host.release_lease(&ws);
    drop(host);

    client
        .call("project.bot.hostConfigure", json!({ "enabled": true }))
        .await;
    client
        .call("project.bot.wake", json!({ "workspaceId": ws }))
        .await;
    let _done = client
        .wait_notification(Duration::from_secs(30), |n| {
            n["method"] == "chat:stream:done"
                && n["params"]["conversationId"].as_str() == Some(session_id.as_str())
        })
        .await;

    let gs = client
        .call(
            "project.bot.getSession",
            json!({ "sessionId": session_id, "detail": "report" }),
        )
        .await;
    assert_eq!(gs["result"]["ok"], true, "{gs}");
    let s = &gs["result"]["session"];
    let cid = s["conversationId"].as_str().expect("conversationId");
    assert_eq!(s["workspaceId"], ws);
    assert_eq!(s["sessionId"], session_id);
    assert!(s["code"].is_null(), "unexpected error code: {s}");

    let hist = client
        .call(
            "classic.conversations.get",
            json!({ "id": cid, "limit": 48 }),
        )
        .await;
    assert!(hist["error"].is_null(), "{hist}");
    assert_eq!(hist["result"]["meta"]["id"], cid);
    let rows = hist["result"]["window"].as_array().expect("window array");
    assert!(
        rows.iter().any(|r| r["role"] == "assistant"
            && r["content"].as_str().is_some_and(|c| !c.trim().is_empty())),
        "expected persisted assistant turn in {hist}"
    );

    let reattach = client
        .call("classic.chat.reattach", json!({ "conversationId": cid }))
        .await;
    assert!(reattach["error"].is_null(), "{reattach}");
    let tail = &reattach["result"];
    assert_eq!(tail["conversationId"], cid);
    let stream_id = tail["streamId"].as_str().expect("streamId");
    assert!(
        stream_id.starts_with("worker-"),
        "r44 regression: streamId must start with 'worker-' (got {stream_id})"
    );
    let assistant_msg_id = tail["assistantMessageId"]
        .as_str()
        .expect("assistantMessageId");
    assert!(
        assistant_msg_id.starts_with("external-worker-"),
        "assistantMessageId must preserve single bubble identity (got {assistant_msg_id})"
    );
    assert!(
        rows.iter()
            .any(|r| r["id"].as_str() == Some(assistant_msg_id)),
        "reattach assistantMessageId must match persisted row ID"
    );

    shutdown.cancel();
    let _ = server_handle.await;
}
