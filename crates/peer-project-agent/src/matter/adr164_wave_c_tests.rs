//! ADR 164 Wave C · R07-E Five-Engine Objective Evidence, Claude Code Real-Time
//! Bash Approval Parity & External Oversize Output Overflow Preservation Gate Matrix.
//!
//! Covers all 7 R07-E scenarios deterministically in isolated tempdirs (zero touch
//! to `~/.peer-agent` or production keychain):
//! 1. Five-engine non-Git `FullLocal` objective evidence parity + secret redaction
//!    (Peer Core, Codex, Claude Code, OpenCode, ACP).
//! 2. Partial execution + approval denial (`PartialExecutionWithDenials`, badge
//!    `"部分已执行"`, NO `RerunMatter` action).
//! 3. Crash / kill `effect_unknown` pre-crash evidence preservation on disk and in
//!    `MatterPresentationV1` (`"执行中途失联，已保留崩溃前 3 条命令记录"`).
//! 4. Writable task zero-tool-execution warning across all 5 engines
//!    (`ZeroToolExecution`, badge `"已完成 · 未观测到工具执行"`).
//! 5. Claude Code `AskBeforeLocal` / `SessionLocal` real-time Bash approval parity
//!    + `RestrictedLocal` & protected-command 100% hard lockdown.
//! 6. External oversize output (> `MAX_MATTER_ARTIFACT_BYTES`) UTF-8 char-boundary-safe
//!    head/tail truncation + managed overflow artifact SHA-256 / `totalBytes` verification
//!    + `ReportTruncated` + L3 Settle pass + oversize pure error shell still rejected.
//! 7. `crates/peer-store/src/matter/v10/schema.sql` zero-byte change guard.

use super::*;
use crate::supervisor::{
    external_worker::ExternalReportAccumulator,
    gate::{compute_attention_flags, error_envelope_with_tools},
};
use crate::vnext::projection::{MatterPresentationInput, build_matter_presentation};
use peer_protocol::{
    LocalAccessLevel,
    projection::{
        AttentionFlag, ExecutionEvidenceFact, MatterPresentationTone, ProjectionOutcome,
        ProjectionStatus, ProjectionValidity,
    },
};
use peer_runtime::harness::RuntimePermissionTranslator;
use peer_store::{MAX_MATTER_ARTIFACT_BYTES, PolicyStore};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};

#[cfg(unix)]
use peer_protocol::{
    projection::{
        EvidenceCommandOutcome, MatterPresentationPhase, PresentationActionKind,
        ReadProjectionV1Request,
    },
    runtime_harness::{RuntimeBinding, RuntimeFrozenIdentity, RuntimeKind},
    verification::{DeliveryValidity, DeterministicGate},
};
#[cfg(unix)]
use peer_runtime::{
    CancellationToken,
    conversation_host::{ConversationAccess, DirectTurnOptions},
    harness::{
        HarnessRole, HarnessTranscript, admit_worker_instance,
        worker::{
            ExternalToolOutcome, WorkerBridge, WorkerCompletion, WorkerEpisode, WorkerObservation,
            WorkerTransport,
        },
    },
    manifest::RuntimeInstanceStore,
    session_host::{LocalPermissionDecision, PermissionInput},
};
#[cfg(unix)]
use peer_store::ToolProvenance;

fn set_access(home: &Path, scope: &str, level: LocalAccessLevel) {
    let policy = PolicyStore::new(home);
    let _ = policy.initialize(level, &now_iso(), None);
    let current = policy.read_or_register(scope, &now_iso()).unwrap();
    if current.access_level != level {
        policy
            .update_existing(scope, current.revision, level, &now_iso())
            .unwrap();
    }
}

#[cfg(unix)]
struct SequencePermission {
    decisions: std::collections::VecDeque<LocalPermissionDecision>,
    prompts: Vec<Value>,
}

#[cfg(unix)]
impl SequencePermission {
    fn new(decisions: impl IntoIterator<Item = LocalPermissionDecision>) -> Self {
        Self {
            decisions: decisions.into_iter().collect(),
            prompts: Vec::new(),
        }
    }
}

#[cfg(unix)]
impl PermissionInput for SequencePermission {
    fn decide<'a>(
        &'a mut self,
        prompt: Value,
        _cancel: &'a CancellationToken,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = LocalPermissionDecision> + 'a>> {
        self.prompts.push(prompt);
        let decision = self
            .decisions
            .pop_front()
            .unwrap_or(LocalPermissionDecision::Deny);
        Box::pin(async move { decision })
    }
}

#[cfg(unix)]
fn install_executable(dir: &Path, name: &str, body: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    fs::write(
        &path,
        body.replacen(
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
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

#[cfg(unix)]
fn register_runtime(home: &Path, id: &str, manifest: &str, name: &str, binary: &Path) {
    let mut instance = json!({
        "instanceId": id,
        "manifestId": manifest,
        "displayName": name,
        "enabled": true,
        "authMode": "byos",
        "binaryPath": binary,
    });
    if matches!(manifest, "codex" | "claude_code" | "opencode") {
        let config_dir = home.join("test-runtime-configs").join(id);
        fs::create_dir_all(&config_dir).unwrap();
        instance["configDir"] = json!(config_dir);
    }
    RuntimeInstanceStore::new(home)
        .upsert(serde_json::from_value(json!({ "instance": instance })).unwrap())
        .unwrap();
}

#[cfg(unix)]
fn codex_evidence_fixture_script() -> &'static str {
    r###"#!/usr/bin/env python3
import json, os, sys, uuid
from pathlib import Path

args = sys.argv[1:]
if args == ["--version"]:
    print("codex-cli 0.174.0", flush=True)
    sys.exit(0)
if args[:3] == ["app-server", "generate-json-schema", "--out"]:
    schema = Path(args[3])
    (schema / "v2").mkdir(parents=True, exist_ok=True)
    thread = ["cwd", "model", "sandbox", "approvalPolicy", "approvalsReviewer"]
    defs = {
        "v2/ThreadStartParams": thread,
        "v2/ThreadResumeParams": thread + ["threadId"],
        "v2/TurnStartParams": ["threadId", "input", "model", "effort"],
        "v2/TurnInterruptParams": ["threadId", "turnId"],
        "CommandExecutionRequestApprovalParams": ["itemId", "threadId", "turnId"],
        "FileChangeRequestApprovalParams": ["itemId", "threadId", "turnId"],
    }
    for name, fields in defs.items():
        (schema / f"{name}.json").write_text(json.dumps({"properties": {k: {} for k in fields}}))
    sys.exit(0)

assert args[:2] == ["app-server", "--stdio"], args
thread = None
turn = None

def send(obj):
    print(json.dumps(obj), flush=True)

for raw in sys.stdin:
    req = json.loads(raw)
    method = req.get("method")
    params = req.get("params", {})
    if method == "initialize":
        send({"id": req["id"], "result": {"userAgent": "codex-wave-c/1.0"}})
    elif method == "model/list":
        send({"id": req["id"], "result": {"data": [{"model": "gpt-5.5", "hidden": False, "supportedReasoningEfforts": [{"reasoningEffort": "high"}]}], "nextCursor": None}})
    elif method in ("thread/start", "thread/resume"):
        # Verify ADR 154 Codex sandbox & approvalPolicy invariants remain intact.
        assert params["approvalPolicy"] == "on-request", params
        assert params["approvalsReviewer"] == "user", params
        assert params["sandbox"] == "workspace-write", params
        assert params["sandbox"] != "danger-full-access", params
        thread = params.get("threadId") or str(uuid.uuid4())
        send({
            "id": req["id"],
            "result": {
                "thread": {"id": thread},
                "model": params.get("model") or "gpt-5.5",
                "cwd": params["cwd"],
                "approvalPolicy": "on-request",
                "approvalsReviewer": "user",
                "sandbox": {"type": "readOnly" if params["sandbox"] == "read-only" else "workspaceWrite"},
            },
        })
    elif method == "turn/start":
        turn = str(uuid.uuid4())
        ident = {"threadId": thread, "turnId": turn}
        send({"id": req["id"], "result": {"turn": {"id": turn}}})
        # Emit real commandExecution + fileChange tool events containing secrets to test redaction.
        send({"method": "item/started", "params": {
            **ident,
            "item": {
                "id": "codex_cmd_1",
                "type": "commandExecution",
                "command": "df -h # Authorization: Bearer eyJ_CODEX_SECRET_111",
                "cwd": os.getcwd(),
            },
        }})
        send({"id": 70,"method":"item/commandExecution/requestApproval","params":{
            **ident,"itemId":"codex_cmd_1","command":"df -h # Authorization: Bearer eyJ_CODEX_SECRET_111","cwd":os.getcwd()}})
        cmd = json.loads(next(sys.stdin))
        assert cmd["result"]["decision"] == "accept", cmd
        send({"method": "item/completed", "params": {
            **ident,
            "item": {
                "id": "codex_cmd_1",
                "type": "commandExecution",
                "status": "completed",
                "exitCode": 0,
                "aggregatedOutput": "Filesystem /dev/disk3 42% used key=sk-1234567890abcdefghijklmnop",
            },
        }})
        changes = [{"path":"codex-disk-audit.txt","kind":{"type":"add"}}]
        send({"method":"item/started","params":{**ident,"item":{"type":"fileChange","id":"codex_fc_1","changes":changes}}})
        send({"id":71,"method":"item/fileChange/requestApproval","params":{**ident,"itemId":"codex_fc_1"}})
        file = json.loads(next(sys.stdin))
        if file["result"]["decision"] == "decline":
            send({"method":"turn/completed","params":{"threadId":thread,"turn":{"id":turn,"status":"completed"}}})
            continue
        assert file["result"]["decision"] == "accept", file
        (Path.cwd() / "codex-disk-audit.txt").write_text("codex ok\n")
        send({"method": "item/completed", "params": {
            **ident,
            "item": {
                "id": "codex_fc_1",
                "type": "fileChange",
                "status": "completed",
                "changes": [{"path": "codex-disk-audit.txt", "kind": {"type": "add"}}],
            },
        }})
        body = "# Codex 磁盘巡检报告\n\n已完成非 Git 目录检查并写入 `codex-disk-audit.txt`。\n"
        send({"method": "item/agentMessage/delta", "params": {**ident, "itemId": "reply", "delta": body}})
        send({"method": "item/completed", "params": {**ident, "item": {"id": "reply", "type": "agentMessage", "text": body}}})
        send({"method": "turn/completed", "params": {"threadId": thread, "turn": {"id": turn, "status": "completed"}}})
"###
}

#[cfg(unix)]
fn claude_wave_c_fixture_script() -> &'static str {
    r###"#!/usr/bin/env python3
import http.client, json, os, sys, uuid
from pathlib import Path

args = sys.argv[1:]
if "--version" in args:
    print("2.1.300 (Claude Code)", flush=True)
    sys.exit(0)

def arg(key):
    return args[args.index(key) + 1]

sid = arg("--session-id") if "--session-id" in args else (arg("--resume") if "--resume" in args else "")

def send(obj):
    if sid and "session_id" not in obj and obj.get("type") != "control_response":
        obj["session_id"] = sid
    print(json.dumps(obj), flush=True)

init = json.loads(sys.stdin.readline())
assert init["request"]["subtype"] == "initialize"
send({
    "type": "control_response",
    "response": {
        "subtype": "success",
        "request_id": init["request_id"],
        "response": {"models": [{"value": "claude-sonnet-4-6", "supportedEffortLevels": ["medium", "high"]}]},
    },
})

line = sys.stdin.readline()
if not line:
    sys.exit(0)
msg = json.loads(line)
prompt = msg["message"]["content"]
if isinstance(prompt, list):
    prompt = " ".join(b.get("text", "") for b in prompt if isinstance(b, dict))

port = int(os.environ["PEER_CLAUDE_HOOK_PORT"])
token = os.environ["PEER_CLAUDE_HOOK_TOKEN"]

def call_hook(tool_id, tool_name, tool_input):
    event = {
        "hook_event_name": "PreToolUse",
        "session_id": sid,
        "cwd": os.getcwd(),
        "tool_use_id": tool_id,
        "tool_name": tool_name,
        "tool_input": tool_input,
    }
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=15)
    conn.request("POST", "/pre-tool-use", json.dumps(event), {
        "Authorization": f"Bearer {token}",
        "Content-Type": "application/json",
    })
    resp = conn.getresponse()
    body = json.loads(resp.read().decode("utf-8"))
    conn.close()
    return body["hookSpecificOutput"]

send({"type": "system", "subtype": "init", "model": "claude-sonnet-4-6"})

if "WAVE_C_CLAUDE_FULL_EVIDENCE" in prompt:
    cmd_args = {"file_path": str(Path.cwd() / "claude-inventory.txt")}
    write_target = str(Path.cwd() / "claude-audit.txt")
    write_args = {"file_path": write_target, "content": "claude evidence ok\n"}
    send({"type": "assistant", "message": {"id": "m1", "content": [
        {"type": "tool_use", "id": "cl_read_1", "name": "Read", "input": cmd_args},
        {"type": "tool_use", "id": "cl_write_1", "name": "Write", "input": write_args},
    ]}})
    dec1 = call_hook("cl_read_1", "Read", cmd_args)
    assert dec1["permissionDecision"] == "allow", dec1
    send({
        "type": "user",
        "message": {"content": [{"type": "tool_result", "tool_use_id": "cl_read_1", "is_error": False, "content": "Filesystem /dev/disk3 42% Bearer eyJ_CLAUDE_SECRET_222 sk-1234567890abcdefghijklmnop"}]},
        "tool_use_result": {"stdout": "Filesystem /dev/disk3 42% Bearer eyJ_CLAUDE_SECRET_222 sk-1234567890abcdefghijklmnop", "stderr": "", "exit_code": 0},
    })
    dec2 = call_hook("cl_write_1", "Write", write_args)
    assert dec2["permissionDecision"] == "allow", dec2
    Path(write_target).write_text(write_args["content"])
    send({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "cl_write_1", "is_error": False, "content": "written"}]}})
    report = "# Claude 巡检报告\n\n已完成非 Git 目录磁盘巡检并写入 `claude-audit.txt`。\n"
elif "WAVE_C_CLAUDE_PARTIAL_DENY" in prompt:
    cmd1 = {"file_path":str(Path.cwd() / "step1.ok"), "content":"executed\n"}
    cmd2 = {"command": "rm -rf cache-dir"}
    send({"type": "assistant", "message": {"id": "m1", "content": [
        {"type": "tool_use", "id": "cl_ok_1", "name": "Write", "input": cmd1},
        {"type": "tool_use", "id": "cl_deny_2", "name": "Bash", "input": cmd2},
    ]}})
    dec1 = call_hook("cl_ok_1", "Write", cmd1)
    assert dec1["permissionDecision"] == "allow", dec1
    (Path.cwd() / "step1.ok").write_text("executed\n")
    send({
        "type": "user",
        "message": {"content": [{"type": "tool_result", "tool_use_id": "cl_ok_1", "is_error": False, "content": "step1 ok"}]},
        "tool_use_result": {"stdout": "step1 ok\n", "stderr": "", "exit_code": 0},
    })
    dec2 = call_hook("cl_deny_2", "Bash", cmd2)
    assert dec2["permissionDecision"] == "deny", dec2
    send({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "cl_deny_2", "is_error": True, "content": "denied"}]}})
    report = "# 部分执行报告\n\n已完成步骤 1，步骤 2 因审批被拒未执行。\n"
elif "WAVE_C_CLAUDE_APPROVAL_MATRIX" in prompt:
    cmd_ok = {"command": "echo approved-bash"}
    cmd_rej = {"command": "echo rejected-bash"}
    cmd_prot = {"command": "cat .env"}
    send({"type": "assistant", "message": {"id": "m1", "content": [
        {"type": "tool_use", "id": "cl_m_ok", "name": "Bash", "input": cmd_ok},
        {"type": "tool_use", "id": "cl_m_rej", "name": "Bash", "input": cmd_rej},
        {"type": "tool_use", "id": "cl_m_prot", "name": "Bash", "input": cmd_prot},
    ]}})
    dec_ok = call_hook("cl_m_ok", "Bash", cmd_ok)
    if dec_ok["permissionDecision"] == "allow":
        (Path.cwd() / "bash-ok.sentinel").write_text("ok\n")
    send({
        "type": "user",
        "message": {"content": [{"type": "tool_result", "tool_use_id": "cl_m_ok", "is_error": dec_ok["permissionDecision"] != "allow", "content": "ok"}]},
        "tool_use_result": {"stdout": "approved-bash\n", "stderr": "", "exit_code": 0} if dec_ok["permissionDecision"] == "allow" else None,
    })
    dec_rej = call_hook("cl_m_rej", "Bash", cmd_rej)
    if dec_rej["permissionDecision"] == "allow":
        (Path.cwd() / "bash-rej.sentinel").write_text("should-not-exist\n")
    send({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "cl_m_rej", "is_error": True, "content": "denied"}]}})
    dec_prot = call_hook("cl_m_prot", "Bash", cmd_prot)
    assert dec_prot["permissionDecision"] == "deny", dec_prot
    if dec_prot["permissionDecision"] == "allow":
        (Path.cwd() / "bash-prot.sentinel").write_text("should-not-exist\n")
    send({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "cl_m_prot", "is_error": True, "content": "denied"}]}})
    report = "# 审批测试报告\n\n已验证未隔离的 Bash 和敏感命令均被拒绝。\n"
elif "WAVE_C_CLAUDE_SESSION_BASH" in prompt:
    cmd_ok = {"command": "echo session-bash"}
    send({"type": "assistant", "message": {"id": "m1", "content": [
        {"type": "tool_use", "id": "cl_sess_1", "name": "Bash", "input": cmd_ok},
    ]}})
    dec = call_hook("cl_sess_1", "Bash", cmd_ok)
    if dec["permissionDecision"] == "allow":
        (Path.cwd() / "session-bash.sentinel").write_text("ok\n")
    send({
        "type": "user",
        "message": {"content": [{"type": "tool_result", "tool_use_id": "cl_sess_1", "is_error": dec["permissionDecision"] != "allow", "content": "ok"}]},
        "tool_use_result": {"stdout": "session-bash\n", "stderr": "", "exit_code": 0} if dec["permissionDecision"] == "allow" else None,
    })
    report = "# SessionLocal Bash 报告\n\n未验证隔离，Bash 已拒绝。\n"
elif "WAVE_C_CLAUDE_RESTRICTED_BASH" in prompt:
    cmd_ro = {"command": "touch restricted-sentinel"}
    send({"type": "assistant", "message": {"id": "m1", "content": [
        {"type": "tool_use", "id": "cl_ro_1", "name": "Bash", "input": cmd_ro},
    ]}})
    dec = call_hook("cl_ro_1", "Bash", cmd_ro)
    assert dec["permissionDecision"] == "deny", dec
    assert dec["permissionDecisionReason"] == "runtime_shell_permission_tier_denied", dec
    send({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "cl_ro_1", "is_error": True, "content": "denied"}]}})
    report = "# 受限模式检查报告\n\n只读模式下 Bash 已被硬拒绝。\n"
else:
    report = "已完成清理 12GB。"

send({"type": "assistant", "message": {"id": "m2", "content": [{"type": "text", "text": report}]}})
send({
    "type": "result",
    "subtype": "success",
    "is_error": False,
    "result": report,
    "uuid": str(uuid.uuid4()),
    "usage": {"input_tokens": 10, "output_tokens": 5, "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0},
    "total_cost_usd": 0.001,
})
"###
}

#[cfg(unix)]
fn acp_wave_c_fixture_script(version_banner: &str) -> String {
    format!(
        r###"#!/usr/bin/env python3
import json, os, sys
from pathlib import Path

if sys.argv[1:] == ["--version"]:
    print("{version_banner}", flush=True)
    sys.exit(0)

session = "ses-wave-c"

def emit(**fields):
    print(json.dumps({{"jsonrpc": "2.0", **fields}}), flush=True)

def reply(rpc_id, **result):
    emit(id=rpc_id, result=result)

def update(variant, **fields):
    emit(method="session/update", params={{
        "sessionId": session,
        "update": {{"sessionUpdate": variant, **fields}},
    }})

for raw in sys.stdin:
    frame = json.loads(raw)
    method = frame.get("method")
    rpc_id = frame.get("id")
    params = frame.get("params", {{}})
    if method == "initialize":
        reply(rpc_id, protocolVersion=1, agentInfo={{"version": "2.4.5"}}, agentCapabilities={{"loadSession": True,"mcpCapabilities":{{"http":True}}}})
    elif method == "session/new":
        discover_control(frame["params"]["mcpServers"])
        reply(rpc_id, sessionId=session)
    elif method == "session/prompt":
        text = " ".join(b.get("text", "") for b in params.get("prompt", []) if isinstance(b, dict))
        text += read_bound_spec(text)
        if "WAVE_C_ACP_FULL_EVIDENCE" in text:
            update("tool_call", toolCallId="acp_cmd_1", title="Run df -h", kind="execute", status="in_progress",
                   rawInput={{"command": "df -h # TOKEN=acp_secret_token_333"}})
            update("tool_call_update", toolCallId="acp_cmd_1", status="completed",
                   rawOutput={{"stdout": "42% used Authorization: Bearer eyJ_ACP_SECRET_333", "exitCode": 0}})
            (Path.cwd() / "acp-audit.txt").write_text("acp ok\n")
            update("tool_call", toolCallId="acp_edit_1", title="Write acp-audit.txt", kind="edit", status="in_progress",
                   locations=[{{"path": "acp-audit.txt"}}])
            update("tool_call_update", toolCallId="acp_edit_1", status="completed",
                   rawOutput={{"written": True}})
            report = "# ACP 巡检报告\n\n已完成磁盘巡检并写入 `acp-audit.txt`。\n"
            update("agent_message_chunk", content={{"type": "text", "text": report}})
            reply(rpc_id, stopReason="end_turn")
        elif "WAVE_C_ACP_CRASH_AFTER_TWO_TOOLS" in text:
            update("tool_call", toolCallId="crash_cmd_1", title="df -h", kind="execute", status="in_progress",
                   rawInput={{"command": "df -h"}})
            update("tool_call_update", toolCallId="crash_cmd_1", status="completed",
                   rawOutput={{"stdout": "disk ok", "exitCode": 0}})
            update("tool_call", toolCallId="crash_cmd_2", title="du -sh .", kind="execute", status="in_progress",
                   rawInput={{"command": "du -sh ."}})
            update("tool_call_update", toolCallId="crash_cmd_2", status="completed",
                   rawOutput={{"stdout": "12K .", "exitCode": 0}})
            update("agent_message_chunk", content={{"type": "text", "text": "正在执行第 3 步..."}})
            sys.stdout.flush()
            # Simulate abrupt process crash / SIGKILL before turn completion!
            os._exit(137)
        elif "WAVE_C_ACP_OVERSIZE_REPORT" in text:
            update("tool_call", toolCallId="ov_cmd_1", title="scan", kind="execute", status="in_progress",
                   rawInput={{"command": "find . -maxdepth 2"}})
            update("tool_call_update", toolCallId="ov_cmd_1", status="completed",
                   rawOutput={{"stdout": "120 files scanned", "exitCode": 0}})
            # Stream > 262,144 bytes with multi-byte Chinese & 4-byte Emojis straddling boundaries!
            head_marker = "# 超大审计报告头部-BEGIN-🚀\n\n"
            tail_marker = "\n\n## 超大审计报告尾部结论-END-🔍✅\n"
            unit = "审计明细行📊🔍测试中文与Emoji边界切分安全验证🚀—"
            chunk = unit * 120
            update("agent_message_chunk", content={{"type": "text", "text": head_marker}})
            for _ in range(42):
                update("agent_message_chunk", content={{"type": "text", "text": chunk}})
            update("agent_message_chunk", content={{"type": "text", "text": tail_marker}})
            reply(rpc_id, stopReason="end_turn")
        elif "WAVE_C_ACP_OVERSIZE_ERROR_SHELL" in text:
            # Pure oversize error shell with 0 tools and no Markdown headings.
            err_head = "Error: 429 Too Many Requests\ninsufficient_quota: upstream rate limit exceeded\n"
            pad = "at upstream_gateway_retry_frame (provider_client.js:42:11)\n" * 5200
            update("agent_message_chunk", content={{"type": "text", "text": err_head}})
            update("agent_message_chunk", content={{"type": "text", "text": pad}})
            reply(rpc_id, stopReason="end_turn")
        elif "WAVE_C_ZERO_TOOLS_VERBAL" in text:
            update("agent_message_chunk", content={{"type": "text", "text": "已完成清理 12GB。"}})
            reply(rpc_id, stopReason="end_turn")
        else:
            update("agent_message_chunk", content={{"type": "text", "text": "ok"}})
            reply(rpc_id, stopReason="end_turn")
"###
    )
}

/// R07-E #1: Five-engine non-Git `FullLocal` objective evidence parity + secret redaction.
#[cfg(unix)]
#[tokio::test]
async fn r07e_1_five_engine_non_git_full_local_objective_evidence_and_redaction() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let bin_dir = temp.path().join("bin");
    let ws = temp.path().join("non-git-workspace");
    fs::create_dir_all(&ws).unwrap();

    let host = crate::NativeProjectHost::new(&home, "wave-c-host", Some(2)).unwrap();
    let (entry, profile) = host.bind_workspace(&ws, Some("Wave C Parity")).unwrap();
    let scope = &entry.workspace_id;
    let parent = host.logical_main(&profile).unwrap();
    set_access(&home, scope, LocalAccessLevel::FullLocal);
    host.ensure_lease(scope).unwrap();

    let codex_bin = install_executable(&bin_dir, "codex", codex_evidence_fixture_script());
    let claude_bin = install_executable(&bin_dir, "claude", claude_wave_c_fixture_script());
    let opencode_bin = install_executable(
        &bin_dir,
        "opencode",
        &acp_wave_c_fixture_script("opencode 2.4.5"),
    );
    let acp_bin = install_executable(
        &bin_dir,
        "agy",
        &acp_wave_c_fixture_script("antigravity 1.5.2"),
    );

    register_runtime(&home, "codex-wc", "codex", "Codex WaveC", &codex_bin);
    register_runtime(
        &home,
        "claude-wc",
        "claude_code",
        "Claude WaveC",
        &claude_bin,
    );
    register_runtime(
        &home,
        "opencode-wc",
        "opencode",
        "OpenCode WaveC",
        &opencode_bin,
    );
    register_runtime(&home, "acp-wc", "antigravity_acp", "ACP WaveC", &acp_bin);

    let service = MatterService::new(&home);
    let sup = host.supervisor();

    // --- Engine 1: Peer Core ---
    {
        let peer_ws = temp.path().join("non-git-peer");
        fs::create_dir_all(&peer_ws).unwrap();
        let (peer_entry, peer_profile) =
            host.bind_workspace(&peer_ws, Some("Peer Parity")).unwrap();
        let peer_scope = &peer_entry.workspace_id;
        let peer_parent = host.logical_main(&peer_profile).unwrap();
        set_access(&home, peer_scope, LocalAccessLevel::FullLocal);
        host.ensure_lease(peer_scope).unwrap();
        let opened = service
            .dispatch_supervised(
                sup,
                &LiveDispatch {
                    scope: peer_scope,
                    workspace: &peer_ws,
                    conversation_id: &peer_parent,
                    anchors: &["in-peer".into()],
                    holds_lease: true,
                },
                &json!({
                    "operationId": "wc-e1-peer",
                    "title": "Peer Core non-Git evidence",
                    "goal": "Run disk audit in non-Git dir",
                    "doneMeans": ["Evidence recorded"],
                    "taskKind": "ops",
                    "workspaceBinding": "in_place",
                    "accessMode": "workspace_write",
                    "specBody": "Run df -h and write audit log.",
                }),
            )
            .unwrap();
        let session = opened["runId"].as_str().unwrap();
        let mut plan = sup.find_plan_by_session(peer_scope, session).unwrap();
        let plan_id = plan["planId"].as_str().unwrap().to_owned();
        let matter_id = opened["matterId"].as_str().unwrap();
        ToolProvenance::new(&home)
            .append_external(&peer_store::ExternalToolProvenanceRecord {
                conversation_id: session,
                plan_id: Some(&plan_id),
                stream_id: Some("att-peer-1"),
                tool_call_id: "peer_call_1",
                tool_name: "bash",
                capability_id: "local.shell.exec",
                status: "success",
                summary: "df -h # Authorization: Bearer eyJ_PEER_SECRET_999",
                exit_code: Some(0),
                body_preview: Some("Filesystem /dev/disk3 sk-1234567890abcdefghijklmnop"),
                touched_paths: &["peer-audit.log".into()],
            })
            .unwrap();
        crate::matter::record_worker_delivery(
            &home,
            &mut plan,
            "# Peer Core 巡检报告\n\n已完成巡检。\n",
        );
        let details = sup.inspect_candidate_details(&plan).unwrap();
        assert_eq!(
            details.verification.delivery_validity,
            DeliveryValidity::Valid
        );
        assert_eq!(
            details.verification.deterministic_gate,
            DeterministicGate::Passed
        );
        assert!(details.evidence_facts.evidence_captured);
        assert_eq!(details.evidence_facts.tool_call_count, 1);
        assert_eq!(details.evidence_facts.touched_path_count, 1);
        assert_eq!(details.evidence_facts.command_samples[0].exit_code, Some(0));
        assert_eq!(
            details.evidence_facts.command_samples[0].outcome,
            EvidenceCommandOutcome::Ok
        );
        let serialized = json!(&details.evidence_facts).to_string();
        assert!(!serialized.contains("eyJ_PEER_SECRET_999"), "{serialized}");
        assert!(
            !serialized.contains("sk-1234567890abcdefghijklmnop"),
            "{serialized}"
        );
        assert!(!matter_id.is_empty());
    }

    // --- Engine 2: Codex (verified approval bridge and FullLocal protocol evidence) ---
    for (level, prompts, deny_file) in [
        (LocalAccessLevel::FullLocal, 0, false),
        (LocalAccessLevel::SessionLocal, 1, false),
        (LocalAccessLevel::AskBeforeLocal, 2, false),
        (LocalAccessLevel::AskBeforeLocal, 2, true),
    ] {
        let codex_ws_raw = temp
            .path()
            .join(format!("non-git-codex-{level:?}-{deny_file}"));
        fs::create_dir_all(&codex_ws_raw).unwrap();
        let codex_ws = codex_ws_raw.canonicalize().unwrap();
        let (codex_entry, codex_profile) = host
            .bind_workspace(&codex_ws, Some("Codex Parity"))
            .unwrap();
        let codex_scope = &codex_entry.workspace_id;
        let codex_parent = host.logical_main(&codex_profile).unwrap();
        set_access(&home, codex_scope, level);
        host.ensure_lease(codex_scope).unwrap();

        let codex_binding = RuntimeBinding {
            kind: RuntimeKind::Codex,
            instance_id: Some("codex-wc".into()),
            ..RuntimeBinding::default()
        };
        let frozen_codex = RuntimeInstanceStore::new(&home)
            .freeze(Some(&codex_binding))
            .unwrap();
        for level in [
            RuntimePermissionTranslator::Ask,
            RuntimePermissionTranslator::AutoWorkspace,
            RuntimePermissionTranslator::FullAccess,
        ] {
            admit_worker_instance(&frozen_codex, &codex_binding, level)
                .await
                .unwrap();
        }
        // Now drive the real Codex app-server protocol through WorkerTransport in all three write tiers
        // and verify objective tool evidence capture & redaction.
        let opened = service
            .dispatch_supervised(
                sup,
                &LiveDispatch {
                    scope: codex_scope,
                    workspace: &codex_ws,
                    conversation_id: &codex_parent,
                    anchors: &["in-codex".into()],
                    holds_lease: true,
                },
                &json!({
                    "operationId": format!("wc-e1-codex-{level:?}-{deny_file}"),"runtimeSpec":{"instanceId":"codex-wc"},
                    "title": "Codex non-Git FullLocal evidence",
                    "goal": "Run disk audit via Codex protocol",
                    "doneMeans": ["Evidence recorded"],
                    "taskKind": "ops",
                    "workspaceBinding": "in_place",
                    "accessMode": "workspace_write",
                    "specBody": "Inspect disk usage and write report.",
                }),
            )
            .unwrap();
        let session = opened["runId"].as_str().unwrap();
        let codex_plan = sup.find_plan_by_session(codex_scope, session).unwrap();
        let plan_id = codex_plan["planId"].as_str().unwrap().to_owned();
        let plan_id = plan_id.as_str();
        let codex_preflight = sup.bound_worker_preflight(&codex_plan).unwrap();
        let bridge = WorkerBridge::with_access(RuntimeKind::Codex, level).unwrap();
        let (allowlist, provider) = bridge.projection();
        let access = ConversationAccess::for_bot(&home, codex_scope).unwrap();
        let cancel = CancellationToken::new();
        let mut perm = SequencePermission::new([
            LocalPermissionDecision::Approve,
            if deny_file {
                LocalPermissionDecision::Deny
            } else {
                LocalPermissionDecision::Approve
            },
        ]);
        let holds = || true;
        let codex_identity = RuntimeFrozenIdentity {
            control_fingerprint: None,
            fast_mode: None,
            run_runtime_kind: RuntimeKind::Codex,
            runtime_instance_id: "codex-wc".into(),
            manifest_id: Some("codex".into()),
            instance_config_fingerprint: None,
            model_provider_id: None,
            model: None,
            effort: None,
            profile_revision: None,
            account_scope: None,
            account_usage_revision: None,
            worktree_id: None,
            run_id: plan_id.into(),
            turn_id: "att-codex-1".into(),
            attempt_id: "att-codex-1".into(),
        };
        let mut tools =
            peer_runtime::conversation_host::NativeConversationRuntime::new(&home, access)
                .with_worker_launch(codex_preflight)
                .with_worker_runtime(
                    codex_identity.clone(),
                    codex_scope,
                    opened["matterId"].as_str(),
                )
                .with_delegated_contract(peer_runtime::conversation_host::DelegatedTaskContract {
                    session_id: session.to_owned(),
                    plan_id: Some(plan_id.to_owned()),
                    read_only: false,
                    follow_up_epoch: 0,
                    matter_id: opened["matterId"].as_str().map(str::to_owned),
                    ..Default::default()
                })
                .with_verified_delivery_scope(&codex_ws, plan_id)
                .unwrap()
                .begin_external_worker_turn(
                    DirectTurnOptions {
                        workspace_id: codex_scope,
                        workspace: &codex_ws,
                        conversation_id: session,
                        turn_id: "att-codex-1",
                        host_epoch: "epoch-1",
                        holds_lease: &holds,
                        allowlist: &allowlist,
                    },
                    &mut perm,
                    &cancel,
                    vec![provider],
                )
                .await
                .unwrap();
        tools.reserve_external_worker().unwrap();
        let mut captured_facts = Vec::new();
        let mut captured_text = String::new();
        let mut freeze = |_id: &RuntimeFrozenIdentity, _sid: &str| Ok(());
        let mut observe = |event: WorkerObservation| match event {
            WorkerObservation::Text(text) => captured_text.push_str(&text),
            WorkerObservation::ToolFact(fact) => {
                let summary = crate::redact_shell_output(&fact.summary);
                let preview = fact
                    .output_preview
                    .as_deref()
                    .map(crate::redact_shell_output);
                ToolProvenance::new(&home)
                    .append_external(&peer_store::ExternalToolProvenanceRecord {
                        conversation_id: session,
                        plan_id: Some(plan_id),
                        stream_id: Some("att-codex-1"),
                        tool_call_id: &fact.tool_call_id,
                        tool_name: &fact.tool_name,
                        capability_id: &fact.capability_id,
                        status: fact.status.as_str(),
                        summary: &summary,
                        exit_code: fact.exit_code,
                        body_preview: preview.as_deref(),
                        touched_paths: &fact.touched_paths,
                    })
                    .unwrap();
                captured_facts.push(fact);
            }
            _ => {}
        };
        let transport = WorkerTransport {
            primary: None,
            home: &home,
            cwd: &codex_ws,
            instance: &frozen_codex,
            binding: &codex_binding,
            permissions: level.into(),
            resume: None,
            unknown_outcome: false,
            attachment_root: None,
            verified_read_roots: Vec::new(),
        };
        let completion = transport
            .run(
                &bridge,
                WorkerEpisode {
                    tools: Some(&mut tools),
                    identity: codex_identity,
                    transcript: HarnessTranscript::new(
                        &home,
                        session,
                        codex_scope,
                        opened["matterId"].as_str(),
                        HarnessRole::Worker,
                    ),
                    prompt: "Inspect disk usage in non-Git dir.",
                    prompt_without_control: None,
                    cancel: &cancel,
                    authority: &holds,
                    authority_check: None,
                    freeze: &mut freeze,
                    observe: &mut observe,
                },
            )
            .await
            .unwrap();
        tools.finish().await.unwrap();
        assert_eq!(perm.prompts.len(), prompts, "{level:?}");
        assert!(matches!(completion, WorkerCompletion::Completed));
        assert_eq!(captured_facts.len(), 2);
        assert_eq!(captured_facts[0].status, ExternalToolOutcome::Success);
        assert_eq!(captured_facts[0].exit_code, Some(0));
        assert_eq!(codex_ws.join("codex-disk-audit.txt").is_file(), !deny_file);
        if deny_file {
            assert_eq!(captured_facts[1].status, ExternalToolOutcome::Denied);
            continue;
        }

        let mut plan = sup.read_plan(plan_id).unwrap();
        plan["delegationOrigin"]["workerRuntimeSelection"]["binding"]["kind"] = json!("codex");
        crate::matter::record_worker_delivery(&home, &mut plan, &captured_text);
        let details = sup.inspect_candidate_details(&plan).unwrap();
        assert!(details.evidence_facts.evidence_captured);
        assert_eq!(details.evidence_facts.tool_call_count, 2);
        assert!(details.evidence_facts.touched_path_count >= 1);
        assert!(
            details
                .evidence_facts
                .command_samples
                .iter()
                .any(|s| s.summary.contains("df -h") && s.exit_code == Some(0))
        );
        let disk_raw = fs::read_to_string(
            home.join("conversations")
                .join("external-provenance")
                .join(format!("{session}.jsonl")),
        )
        .unwrap();
        assert!(!disk_raw.contains("eyJ_CODEX_SECRET_111"), "{disk_raw}");
        assert!(
            !disk_raw.contains("sk-1234567890abcdefghijklmnop"),
            "{disk_raw}"
        );
    }

    fs::write(ws.join("claude-inventory.txt"), "Filesystem usage").unwrap();
    // --- Engines 3, 4, 5: Claude Code, OpenCode, generic ACP via full end-to-end SessionSupervisor ---
    for (label, instance_id, prompt_marker, expected_secret) in [
        (
            "claude_code",
            "claude-wc",
            "WAVE_C_CLAUDE_FULL_EVIDENCE",
            "eyJ_CLAUDE_SECRET_222",
        ),
        (
            "opencode",
            "opencode-wc",
            "WAVE_C_ACP_FULL_EVIDENCE",
            "eyJ_ACP_SECRET_333",
        ),
        (
            "acp",
            "acp-wc",
            "WAVE_C_ACP_FULL_EVIDENCE",
            "eyJ_ACP_SECRET_333",
        ),
    ] {
        // Renew the 15s workspace writer lease between multi-engine subprocess runs
        // (unit tests do not run the background heartbeat loop).
        host.ensure_lease(scope).unwrap();
        let opened = service
            .dispatch_supervised(
                sup,
                &LiveDispatch {
                    scope,
                    workspace: &ws,
                    conversation_id: &parent,
                    anchors: &[format!("in-{label}")],
                    holds_lease: true,
                },
                &json!({
                    "operationId": format!("wc-e1-{label}"),
                    "title": format!("{label} FullLocal non-Git evidence"),
                    "goal": prompt_marker,
                    "instruction": prompt_marker,
                    "doneMeans": ["Objective tool evidence captured"],
                    "taskKind": "ops",
                    "workspaceBinding": "in_place",
                    "accessMode": "workspace_write",
                    "specBody": prompt_marker,
                    "runtimeSpec": {"instanceId": instance_id},
                }),
            )
            .unwrap();
        let session = opened["runId"].as_str().unwrap();
        let plan_id = sup.find_plan_by_session(scope, session).unwrap()["planId"]
            .as_str()
            .unwrap()
            .to_owned();
        let plan_id = plan_id.as_str();
        sup.promote_queued(scope, true).unwrap();
        let cancel = CancellationToken::new();
        let mut perm = SequencePermission::new([]);
        let outcome = sup
            .run_session_episode_with_verifier_owned(
                scope,
                session,
                None,
                None,
                &mut perm,
                None,
                None,
                &cancel,
                || true,
            )
            .await
            .unwrap_or_else(|e| panic!("{label} run failed: {e:?}"));
        assert_eq!(outcome.status, "completed", "{label} stop={}", outcome.stop);

        let plan = sup.read_plan(plan_id).unwrap();
        let details = sup.inspect_candidate_details(&plan).unwrap();
        assert_eq!(
            details.verification.delivery_validity,
            DeliveryValidity::Valid,
            "{label}"
        );
        assert_eq!(
            details.verification.deterministic_gate,
            DeterministicGate::Passed,
            "{label}: {:?}",
            details.verification.deterministic_gate
        );
        assert!(details.evidence_facts.evidence_captured, "{label}");
        assert!(
            details.evidence_facts.tool_call_count >= 2,
            "{label}: {:?}",
            details.evidence_facts
        );
        assert!(
            details.evidence_facts.touched_path_count >= 1,
            "{label}: {:?}",
            details.evidence_facts
        );
        if label == "claude_code" {
            assert!(ws.join("claude-audit.txt").is_file());
            let samples = &details.evidence_facts.command_samples;
            for (tool, file) in [
                ("Read", "claude-inventory.txt"),
                ("Write", "claude-audit.txt"),
            ] {
                assert!(
                    samples.iter().any(|s| s.tool.ends_with(tool)
                        && s.summary.contains(file)
                        && s.outcome == EvidenceCommandOutcome::Ok),
                    "{samples:?}"
                );
            }
            assert!(samples.iter().all(|s| !s.tool.ends_with("Bash")));
            assert_eq!(details.evidence_facts.denied_tool_count, 0);
        } else {
            assert!(
                details
                    .evidence_facts
                    .command_samples
                    .iter()
                    .any(|s| s.summary.contains("df -h")
                        && s.exit_code == Some(0)
                        && s.outcome == EvidenceCommandOutcome::Ok),
                "{label}: {:?}",
                details.evidence_facts.command_samples
            );
        }
        let serialized = json!(&details.evidence_facts).to_string();
        assert!(
            !serialized.contains(expected_secret),
            "{label}: {serialized}"
        );
        assert!(
            !serialized.contains("sk-1234567890abcdefghijklmnop"),
            "{label}: {serialized}"
        );
        assert!(
            !serialized.contains("acp_secret_token_333"),
            "{label}: {serialized}"
        );
    }
}

/// R07-E #2: Partial execution + approval denial -> `PartialExecutionWithDenials`,
/// badge `"部分已执行"`, NO `RerunMatter` action.
#[cfg(unix)]
#[tokio::test]
async fn r07e_2_partial_execution_with_approval_denial_no_auto_rerun() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let bin_dir = temp.path().join("bin");
    let ws = temp.path().join("non-git-partial");
    fs::create_dir_all(&ws).unwrap();

    let host = crate::NativeProjectHost::new(&home, "wave-c-host", Some(2)).unwrap();
    let (entry, profile) = host.bind_workspace(&ws, Some("Wave C Partial")).unwrap();
    let scope = &entry.workspace_id;
    let parent = host.logical_main(&profile).unwrap();
    set_access(&home, scope, LocalAccessLevel::AskBeforeLocal);
    host.ensure_lease(scope).unwrap();

    let claude_bin = install_executable(&bin_dir, "claude", claude_wave_c_fixture_script());
    register_runtime(
        &home,
        "claude-partial",
        "claude_code",
        "Claude Partial",
        &claude_bin,
    );

    let service = MatterService::new(&home);
    let sup = host.supervisor();
    let opened = service
        .dispatch_supervised(
            sup,
            &LiveDispatch {
                scope,
                workspace: &ws,
                conversation_id: &parent,
                anchors: &["in-partial".into()],
                holds_lease: true,
            },
            &json!({
                "operationId": "wc-e2-partial",
                "title": "Partial execution with approval denial",
                "goal": "WAVE_C_CLAUDE_PARTIAL_DENY",
                "instruction": "WAVE_C_CLAUDE_PARTIAL_DENY",
                "doneMeans": ["Verify partial denial semantics"],
                "taskKind": "ops",
                "workspaceBinding": "in_place",
                "accessMode": "workspace_write",
                "specBody": "WAVE_C_CLAUDE_PARTIAL_DENY",
                "runtimeSpec": {"instanceId": "claude-partial"},
            }),
        )
        .unwrap();
    let session = opened["runId"].as_str().unwrap();
    let plan_id = sup.find_plan_by_session(scope, session).unwrap()["planId"]
        .as_str()
        .unwrap()
        .to_owned();
    let plan_id = plan_id.as_str();
    let matter_id = opened["matterId"].as_str().unwrap();

    sup.promote_queued(scope, true).unwrap();
    let cancel = CancellationToken::new();
    let mut perm = SequencePermission::new([
        LocalPermissionDecision::Approve,
        LocalPermissionDecision::Deny,
    ]);
    let outcome = sup
        .run_session_episode_with_verifier_owned(
            scope,
            session,
            None,
            None,
            &mut perm,
            None,
            None,
            &cancel,
            || true,
        )
        .await
        .unwrap();
    assert_eq!(outcome.status, "completed", "{}", outcome.stop);
    assert_eq!(
        perm.prompts.len(),
        1,
        "only the ordinary write requests approval; destructive rm -rf stays hard-denied"
    );
    assert!(ws.join("step1.ok").exists());

    let plan = sup.read_plan(plan_id).unwrap();
    let details = sup.inspect_candidate_details(&plan).unwrap();
    assert!(details.evidence_facts.evidence_captured);
    assert_eq!(details.evidence_facts.tool_call_count, 2);
    assert_eq!(details.evidence_facts.denied_tool_count, 1);
    assert!(
        details
            .attention_flags
            .contains(&AttentionFlag::PartialExecutionWithDenials),
        "{:?}",
        details.attention_flags
    );

    let bundle = service
        .presentation_bundle(scope, matter_id)
        .unwrap()
        .unwrap();
    let ev = bundle.evidence_facts.as_ref().unwrap();
    assert_eq!(ev.tool_call_count, 2);
    assert_eq!(ev.denied_tool_count, 1);

    // Finalized presentation (once main Bot finishes timeline ack) must show "部分已执行"
    // and NEVER offer automatic full RerunMatter!
    let presentation = build_matter_presentation(&MatterPresentationInput {
        matter_id: matter_id.to_owned(),
        number: 1,
        matter_status: "delivered".into(),
        execution_outcome: Some(ProjectionOutcome::Completed),
        verification_status: ProjectionStatus::Passed,
        delivery_validity: ProjectionValidity::Valid,
        finalization_status: peer_protocol::projection::FinalizationState::Completed,
        timeline_status: peer_protocol::projection::TimelineState::Acked,
        evidence_facts: Some(details.evidence_facts.clone()),
        attention_flags: details.attention_flags.clone(),
        ..Default::default()
    });
    assert_eq!(presentation.phase, MatterPresentationPhase::Done);
    assert_eq!(presentation.tone, MatterPresentationTone::Warn);
    assert_eq!(presentation.badge_label.zh, "部分已执行");
    assert_eq!(
        presentation.detail_line.as_ref().unwrap().zh,
        "已执行 1 项，1 项审批被拒"
    );
    assert!(
        !presentation
            .actions
            .iter()
            .any(|action| action.kind == PresentationActionKind::RerunMatter),
        "partial execution must NOT offer automatic full rerun: {:?}",
        presentation.actions
    );
}

/// R07-E #3: Crash / kill `effect_unknown` preserves pre-crash tool evidence on disk
/// and surfaces `"执行中途失联，已保留崩溃前 3 条命令记录"` in both `MatterService`
/// and `vnext::projection::read`.
#[cfg(unix)]
#[tokio::test]
async fn r07e_3_crash_effect_unknown_preserves_pre_crash_evidence_and_presentation() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let bin_dir = temp.path().join("bin");
    let ws = temp.path().join("non-git-crash");
    fs::create_dir_all(&ws).unwrap();

    let host = crate::NativeProjectHost::new(&home, "wave-c-host", Some(2)).unwrap();
    let (entry, profile) = host.bind_workspace(&ws, Some("Wave C Crash")).unwrap();
    let scope = &entry.workspace_id;
    let parent = host.logical_main(&profile).unwrap();
    set_access(&home, scope, LocalAccessLevel::FullLocal);
    host.ensure_lease(scope).unwrap();

    let opencode_bin = install_executable(
        &bin_dir,
        "opencode",
        &acp_wave_c_fixture_script("opencode 2.4.5"),
    );
    register_runtime(
        &home,
        "opencode-crash",
        "opencode",
        "OpenCode Crash",
        &opencode_bin,
    );

    let service = MatterService::new(&home);
    let sup = host.supervisor();
    let opened = service
        .dispatch_supervised(
            sup,
            &LiveDispatch {
                scope,
                workspace: &ws,
                conversation_id: &parent,
                anchors: &["in-crash".into()],
                holds_lease: true,
            },
            &json!({
                "operationId": "wc-e3-crash",
                "title": "Crash after two tools",
                "goal": "WAVE_C_ACP_CRASH_AFTER_TWO_TOOLS",
                "doneMeans": ["Preserve pre-crash evidence"],
                "taskKind": "ops",
                "workspaceBinding": "in_place",
                "accessMode": "workspace_write",
                "specBody": "WAVE_C_ACP_CRASH_AFTER_TWO_TOOLS",
                "runtimeSpec": {"instanceId": "opencode-crash"},
            }),
        )
        .unwrap();
    let session = opened["runId"].as_str().unwrap();
    let matter_id = opened["matterId"].as_str().unwrap();

    sup.promote_queued(scope, true).unwrap();
    let cancel = CancellationToken::new();
    let mut perm = SequencePermission::new([]);
    let outcome = sup
        .run_session_episode_with_verifier_owned(
            scope,
            session,
            None,
            None,
            &mut perm,
            None,
            None,
            &cancel,
            || true,
        )
        .await
        .unwrap();
    assert_eq!(outcome.status, "awaiting_outcome", "{}", outcome.stop);

    // 1. Both pre-crash tool records are safely flushed to disk in ToolProvenance!
    let rows = ToolProvenance::new(&home)
        .list_for_conversation(session, None)
        .unwrap();
    // The scoped specification read is itself an authenticated tool call.
    // Preserve its provenance separately from the two shell commands.
    assert_eq!(rows.len(), 3, "pre-crash tool records: {rows:?}");
    assert!(rows.iter().all(|row| row["status"] == "success"));
    assert_eq!(
        rows.iter()
            .filter(|row| row["capabilityId"] == "local.peer_control.matter_read")
            .count(),
        1
    );
    let commands = rows
        .iter()
        .filter(|row| row["capabilityId"] == "local.shell.exec" && row["exitCode"] == 0)
        .map(|row| row["toolName"].as_str().unwrap())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(commands, ["df -h", "du -sh ."].into());

    // 2. MatterService::presentation_bundle renders EffectUnknown with exact pre-crash count!
    let bundle = service
        .presentation_bundle(scope, matter_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        bundle.presentation.phase,
        MatterPresentationPhase::EffectUnknown
    );
    assert_eq!(bundle.presentation.badge_label.zh, "待对账");
    assert_eq!(
        bundle.presentation.detail_line.as_ref().unwrap().zh,
        "执行中途失联，已保留崩溃前 3 条命令记录"
    );
    assert_eq!(bundle.evidence_facts.as_ref().unwrap().tool_call_count, 3);

    // 3. vnext::projection::read ALSO surfaces the exact same pre-crash presentation!
    let kernel = peer_store::matter::v10::MatterKernelV10::open_live(&home).unwrap();
    let bot_id = profile.registration_id.as_deref().unwrap();
    let snapshot = crate::vnext::projection::read(
        &kernel,
        crate::vnext::projection::Main {
            workspace: scope,
            bot: bot_id,
            logical: &parent,
        },
        &ReadProjectionV1Request {
            workspace_id: scope.to_owned(),
            bot_id: bot_id.to_owned(),
            logical_conversation_id: parent.clone(),
            after_seq: None,
            cursor: None,
            limit: 50,
            locale: "zh-CN".into(),
        },
        vec![],
    )
    .unwrap();
    let item = snapshot
        .items
        .iter()
        .find(|item| item.matter_id == matter_id)
        .expect("matter present in vnext projection");
    assert_eq!(
        item.presentation.phase,
        MatterPresentationPhase::EffectUnknown
    );
    assert_eq!(
        item.presentation.detail_line.as_ref().unwrap().zh,
        "执行中途失联，已保留崩溃前 3 条命令记录"
    );
}

/// R07-E #4: Writable task zero-tool-execution warning across ALL 5 engines.
#[test]
fn r07e_4_five_engine_writable_zero_tool_execution_warning() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let ws = temp.path().join("non-git-zero-tools");
    fs::create_dir_all(&ws).unwrap();

    let host = crate::NativeProjectHost::new(&home, "wave-c-host", Some(2)).unwrap();
    let (entry, _profile) = host.bind_workspace(&ws, Some("Wave C ZeroTools")).unwrap();
    let scope = &entry.workspace_id;
    set_access(&home, scope, LocalAccessLevel::FullLocal);
    host.ensure_lease(scope).unwrap();

    let service = MatterService::new(&home);
    let sup = host.supervisor();

    for engine in ["peer", "codex", "claude_code", "opencode", "acp"] {
        let eng_ws = temp.path().join(format!("non-git-zero-{engine}"));
        fs::create_dir_all(&eng_ws).unwrap();
        let (eng_entry, eng_profile) = host
            .bind_workspace(&eng_ws, Some(&format!("Zero {engine}")))
            .unwrap();
        let eng_scope = &eng_entry.workspace_id;
        let eng_parent = host.logical_main(&eng_profile).unwrap();
        set_access(&home, eng_scope, LocalAccessLevel::FullLocal);
        host.ensure_lease(eng_scope).unwrap();
        let opened = service
            .dispatch_supervised(
                sup,
                &LiveDispatch {
                    scope: eng_scope,
                    workspace: &eng_ws,
                    conversation_id: &eng_parent,
                    anchors: &[format!("in-zero-{engine}")],
                    holds_lease: true,
                },
                &json!({
                    "operationId": format!("wc-e4-{engine}"),
                    "title": format!("{engine} verbal only write"),
                    "goal": "清理 12GB 缓存",
                    "doneMeans": ["实际执行清理命令"],
                    "taskKind": "ops",
                    "workspaceBinding": "in_place",
                    "accessMode": "workspace_write",
                    "specBody": "清理目录中超过 30 天的缓存文件。",
                }),
            )
            .unwrap();
        let session = opened["runId"].as_str().unwrap();
        let mut plan = sup.find_plan_by_session(eng_scope, session).unwrap();
        let matter_id = opened["matterId"].as_str().unwrap();
        if engine != "peer" {
            let kind = if engine == "opencode" { "acp" } else { engine };
            plan["delegationOrigin"]["workerRuntimeSelection"]["binding"]["kind"] = json!(kind);
        }
        crate::matter::record_worker_delivery(&home, &mut plan, "已完成清理 12GB。");
        let details = sup.inspect_candidate_details(&plan).unwrap();
        assert!(
            details.evidence_facts.evidence_captured,
            "{engine} must set evidence_captured=true"
        );
        assert_eq!(details.evidence_facts.tool_call_count, 0, "{engine}");
        assert!(
            details
                .attention_flags
                .contains(&AttentionFlag::ZeroToolExecution),
            "{engine} must trigger ZeroToolExecution: {:?}",
            details.attention_flags
        );
        let presentation = build_matter_presentation(&MatterPresentationInput {
            matter_id: matter_id.to_owned(),
            number: 1,
            matter_status: "delivered".into(),
            execution_outcome: Some(ProjectionOutcome::Completed),
            verification_status: ProjectionStatus::Passed,
            delivery_validity: ProjectionValidity::Valid,
            finalization_status: peer_protocol::projection::FinalizationState::Completed,
            timeline_status: peer_protocol::projection::TimelineState::Acked,
            evidence_facts: Some(details.evidence_facts),
            attention_flags: details.attention_flags,
            ..Default::default()
        });
        assert_eq!(presentation.tone, MatterPresentationTone::Warn, "{engine}");
        assert_eq!(
            presentation.badge_label.zh, "已完成 · 未观测到工具执行",
            "{engine}"
        );
    }
}

/// Non-ReadOnly Claude Code enables native `Bash` behind the Core PreToolUse
/// approval bridge while keeping `RestrictedLocal` and protected commands locked down.
#[test]
fn r07e_5_claude_permission_matrix_and_restricted_lockdown() {
    for tier in [
        RuntimePermissionTranslator::Ask,
        RuntimePermissionTranslator::AutoWorkspace,
        RuntimePermissionTranslator::FullAccess,
    ] {
        let bridge = peer_runtime::harness::ClaudeApprovalBridge::default();
        let perms = tier.claude_for(Some(&bridge));
        assert!(!tier.claude().tools.split(',').any(|tool| tool == "Bash"));
        assert_eq!(perms.permission_mode, "dontAsk");
        assert_eq!(perms.allowed_tools, "");
        assert!(perms.tools.split(',').any(|t| t == "Bash"), "{tier:?}");
        assert!(
            !perms.disallowed_tools.split(',').any(|t| t == "Bash"),
            "{tier:?}"
        );
        assert!(
            perms.disallowed_tools.split(',').any(|t| t == "PowerShell"),
            "{tier:?}"
        );
        assert!(
            perms
                .disallowed_tools
                .split(',')
                .any(|t| t == "NotebookEdit"),
            "{tier:?}"
        );
        assert!(!perms.allows_bash_command("df -h"), "{tier:?}");
        assert!(perms.admits_bash_for_approval("df -h"), "{tier:?}");
        assert!(!perms.admits_bash_for_approval("cat .env"), "{tier:?}");
        assert!(
            !perms.admits_bash_for_approval("cat ~/.ssh/id_rsa"),
            "{tier:?}"
        );
        assert!(
            !perms.admits_bash_for_approval("echo sk-1234567890abcdefghijklmnop"),
            "{tier:?}"
        );
    }

    let restricted = RuntimePermissionTranslator::ReadOnly.claude();
    assert!(restricted.is_read_only());
    for blocked in [
        "Bash",
        "PowerShell",
        "Edit",
        "Write",
        "MultiEdit",
        "NotebookEdit",
    ] {
        assert!(
            !restricted.tools.split(',').any(|t| t == blocked),
            "ReadOnly tools must exclude {blocked}"
        );
    }
    for blocked in ["Bash", "PowerShell", "Edit", "Write", "NotebookEdit"] {
        assert!(
            restricted.disallowed_tools.split(',').any(|t| t == blocked),
            "ReadOnly disallowed_tools must include {blocked}"
        );
    }
    assert!(!restricted.allows_bash_command("df -h"));
    assert!(!restricted.admits_bash_for_approval("df -h"));
}

#[cfg(unix)]
#[tokio::test]
async fn r07e_5_claude_ask_session_restricted_realtime_bash_approval_e2e() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let bin_dir = temp.path().join("bin");
    let ws = temp.path().join("non-git-claude-bash");
    fs::create_dir_all(&ws).unwrap();

    let host = crate::NativeProjectHost::new(&home, "wave-c-host", Some(2)).unwrap();
    let (entry, profile) = host
        .bind_workspace(&ws, Some("Wave C Claude Bash"))
        .unwrap();
    let scope = &entry.workspace_id;
    let parent = host.logical_main(&profile).unwrap();
    host.ensure_lease(scope).unwrap();

    let claude_bin = install_executable(&bin_dir, "claude", claude_wave_c_fixture_script());
    register_runtime(
        &home,
        "claude-bash",
        "claude_code",
        "Claude Bash",
        &claude_bin,
    );
    let service = MatterService::new(&home);
    let sup = host.supervisor();

    // Unverified native Bash is never eligible for an approval override.
    set_access(&home, scope, LocalAccessLevel::AskBeforeLocal);
    {
        let opened = service
            .dispatch_supervised(
                sup,
                &LiveDispatch {
                    scope,
                    workspace: &ws,
                    conversation_id: &parent,
                    anchors: &["in-ask-bash".into()],
                    holds_lease: true,
                },
                &json!({
                    "operationId": "wc-e5-ask",
                    "title": "Claude AskBeforeLocal Bash",
                    "goal": "WAVE_C_CLAUDE_APPROVAL_MATRIX",
                    "instruction": "WAVE_C_CLAUDE_APPROVAL_MATRIX",
                    "doneMeans": ["Verify Bash cannot bypass isolation"],
                    "taskKind": "ops",
                    "workspaceBinding": "in_place",
                    "accessMode": "workspace_write",
                    "specBody": "WAVE_C_CLAUDE_APPROVAL_MATRIX",
                    "runtimeSpec": {"instanceId": "claude-bash"},
                }),
            )
            .unwrap();
        let session = opened["runId"].as_str().unwrap();
        let plan_id = sup.find_plan_by_session(scope, session).unwrap()["planId"]
            .as_str()
            .unwrap()
            .to_owned();
        let plan_id = plan_id.as_str();
        sup.promote_queued(scope, true).unwrap();
        let cancel = CancellationToken::new();
        let mut perm = SequencePermission::new([
            LocalPermissionDecision::Approve,
            LocalPermissionDecision::Deny,
        ]);
        let outcome = sup
            .run_session_episode_with_verifier_owned(
                scope,
                session,
                None,
                None,
                &mut perm,
                None,
                None,
                &cancel,
                || true,
            )
            .await
            .unwrap();
        assert_eq!(outcome.status, "completed", "{}", outcome.stop);
        // Approved Bash runs, denied Bash is rejected, protected `cat .env` is hard-denied without prompt.
        assert_eq!(perm.prompts.len(), 2, "{:?}", perm.prompts);
        assert!(ws.join("bash-ok.sentinel").exists());
        assert!(!ws.join("bash-rej.sentinel").exists());
        assert!(!ws.join("bash-prot.sentinel").exists());

        let plan = sup.read_plan(plan_id).unwrap();
        let details = sup.inspect_candidate_details(&plan).unwrap();
        assert_eq!(details.evidence_facts.tool_call_count, 3);
        assert_eq!(details.evidence_facts.denied_tool_count, 2);
        assert!(details.evidence_facts.command_samples.iter().any(|s| {
            s.summary.contains("approved-bash") && s.outcome == EvidenceCommandOutcome::Ok
        }));
        assert!(
            details
                .evidence_facts
                .command_samples
                .iter()
                .any(|s| s.summary.contains("rejected-bash")
                    && s.outcome == EvidenceCommandOutcome::Denied)
        );
    }

    // SessionLocal gates native Bash through the live Core approval bridge.
    set_access(&home, scope, LocalAccessLevel::SessionLocal);
    host.ensure_lease(scope).unwrap();
    {
        let opened = service
            .dispatch_supervised(
                sup,
                &LiveDispatch {
                    scope,
                    workspace: &ws,
                    conversation_id: &parent,
                    anchors: &["in-session-bash".into()],
                    holds_lease: true,
                },
                &json!({
                    "operationId": "wc-e5-session",
                    "title": "Claude SessionLocal Bash",
                    "goal": "WAVE_C_CLAUDE_SESSION_BASH",
                    "instruction": "WAVE_C_CLAUDE_SESSION_BASH",
                    "doneMeans": ["Verify SessionLocal gates Bash through approval bridge"],
                    "taskKind": "ops",
                    "workspaceBinding": "in_place",
                    "accessMode": "workspace_write",
                    "specBody": "WAVE_C_CLAUDE_SESSION_BASH",
                    "runtimeSpec": {"instanceId": "claude-bash"},
                }),
            )
            .unwrap();
        let session = opened["runId"].as_str().unwrap();
        sup.promote_queued(scope, true).unwrap();
        let cancel = CancellationToken::new();
        let mut perm = SequencePermission::new([LocalPermissionDecision::Approve]);
        let outcome = sup
            .run_session_episode_with_verifier_owned(
                scope,
                session,
                None,
                None,
                &mut perm,
                None,
                None,
                &cancel,
                || true,
            )
            .await
            .unwrap();
        assert_eq!(outcome.status, "completed", "{}", outcome.stop);
        assert_eq!(
            perm.prompts.len(),
            1,
            "SessionLocal must gate native Bash via approval bridge"
        );
        assert!(ws.join("session-bash.sentinel").exists());
    }

    // 3. RestrictedLocal (read_only): Bash is 100% hard-denied with 0 prompts!
    set_access(&home, scope, LocalAccessLevel::RestrictedLocal);
    host.ensure_lease(scope).unwrap();
    {
        let opened = service
            .dispatch_supervised(
                sup,
                &LiveDispatch {
                    scope,
                    workspace: &ws,
                    conversation_id: &parent,
                    anchors: &["in-ro-bash".into()],
                    holds_lease: true,
                },
                &json!({
                    "operationId": "wc-e5-restricted",
                    "title": "Claude RestrictedLocal Bash lockdown",
                    "goal": "WAVE_C_CLAUDE_RESTRICTED_BASH",
                    "instruction": "WAVE_C_CLAUDE_RESTRICTED_BASH",
                    "doneMeans": ["Verify RestrictedLocal denies Bash"],
                    "taskKind": "research",
                    "workspaceBinding": "in_place",
                    "accessMode": "read_only",
                    "specBody": "WAVE_C_CLAUDE_RESTRICTED_BASH",
                    "runtimeSpec": {"instanceId": "claude-bash"},
                }),
            )
            .unwrap();
        let session = opened["runId"].as_str().unwrap();
        sup.promote_queued(scope, true).unwrap();
        let cancel = CancellationToken::new();
        let mut perm = SequencePermission::new([LocalPermissionDecision::Approve]);
        let outcome = sup
            .run_session_episode_with_verifier_owned(
                scope,
                session,
                None,
                None,
                &mut perm,
                None,
                None,
                &cancel,
                || true,
            )
            .await
            .unwrap();
        assert_eq!(outcome.status, "completed", "{}", outcome.stop);
        assert_eq!(
            perm.prompts.len(),
            0,
            "RestrictedLocal must hard-deny Bash without prompting"
        );
        assert!(!ws.join("restricted-sentinel").exists());
    }
}

/// R07-E #6 (cross-platform unit): `ExternalReportAccumulator` UTF-8 char-boundary safety
/// + exact overflow SHA-256 + oversize error shell rejection.
#[test]
fn r07e_6_accumulator_utf8_boundary_and_oversize_error_shell_rejection() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let mut acc = ExternalReportAccumulator::new(home, Some("m-utf8"), "run-utf8", 0, 2048);
    let head_mark = "# 多字节边界测试头部🚀\n";
    let tail_mark = "\n## 多字节边界测试尾部🔍✅\n";
    let mut full = String::from(head_mark);
    acc.push(head_mark);
    // Repeated 3-byte Chinese + 4-byte Emoji chunks guarantee split cuts land mid-char.
    let mid = "中文字符🚀📊🔍";
    for _ in 0..320 {
        full.push_str(mid);
        acc.push(mid);
    }
    full.push_str(tail_mark);
    acc.push(tail_mark);

    let finalized = acc.finalize();
    assert!(finalized.overflowed);
    assert_eq!(finalized.total_bytes, full.len() as u64);
    assert!(finalized.body.len() <= 2048, "len={}", finalized.body.len());
    assert!(finalized.body.starts_with(head_mark));
    assert!(finalized.body.ends_with(tail_mark));
    assert!(finalized.body.contains("Report Truncated"));
    let written = finalized.written_overflow.expect("overflow file written");
    let on_disk = peer_store::MatterFiles::new(home)
        .read_artifact_slice("m-utf8", &written.relative_path, 0, written.written_bytes)
        .unwrap();
    assert_eq!(on_disk.bytes, full.as_bytes());
    assert_eq!(
        format!("{:x}", Sha256::digest(&on_disk.bytes)),
        written.sha256
    );

    // Oversize pure error shell with 0 tools MUST still be rejected by error_envelope_with_tools!
    let oversize_err = format!(
        "Error: 429 Too Many Requests\ninsufficient_quota: quota exceeded\n{}",
        "stack frame detail line\n".repeat(12_000)
    );
    assert!(oversize_err.len() > MAX_MATTER_ARTIFACT_BYTES as usize);
    assert!(error_envelope_with_tools(&oversize_err, 0));
    assert!(!error_envelope_with_tools(&finalized.body, 0));

    // Verify compute_attention_flags attaches ReportTruncated when report_truncated=true.
    let flags = compute_attention_flags(
        false,
        &ExecutionEvidenceFact {
            evidence_captured: true,
            tool_call_count: 1,
            ..Default::default()
        },
        1,
        None,
        true,
    );
    assert!(flags.contains(&AttentionFlag::ReportTruncated));
}

/// R07-E #6 (end-to-end): Real external worker streaming > 256 KiB UTF-8 output
/// -> valid head/tail `report.md` + exact managed overflow artifact + `ReportTruncated`
/// + L3 Settle `passed`, AND oversize pure error shell -> `error_stub_rejected`.
#[cfg(unix)]
#[tokio::test]
async fn r07e_6_external_oversize_output_head_tail_truncation_and_overflow_artifact() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let bin_dir = temp.path().join("bin");
    let ws = temp.path().join("non-git-overflow");
    fs::create_dir_all(&ws).unwrap();

    let host = crate::NativeProjectHost::new(&home, "wave-c-host", Some(2)).unwrap();
    let (entry, profile) = host.bind_workspace(&ws, Some("Wave C Overflow")).unwrap();
    let scope = &entry.workspace_id;
    let parent = host.logical_main(&profile).unwrap();
    set_access(&home, scope, LocalAccessLevel::FullLocal);
    host.ensure_lease(scope).unwrap();

    let opencode_bin = install_executable(
        &bin_dir,
        "opencode",
        &acp_wave_c_fixture_script("opencode 2.4.5"),
    );
    register_runtime(
        &home,
        "opencode-ov",
        "opencode",
        "OpenCode Overflow",
        &opencode_bin,
    );
    let service = MatterService::new(&home);
    let sup = host.supervisor();

    // 1. Valid oversize report (> 256 KiB with multi-byte Chinese & Emojis)
    {
        let opened = service
            .dispatch_supervised(
                sup,
                &LiveDispatch {
                    scope,
                    workspace: &ws,
                    conversation_id: &parent,
                    anchors: &["in-overflow".into()],
                    holds_lease: true,
                },
                &json!({
                    "operationId": "wc-e6-overflow",
                    "title": "Oversize audit report",
                    "goal": "WAVE_C_ACP_OVERSIZE_REPORT",
                    "doneMeans": ["Truncate safely and preserve overflow artifact"],
                    "taskKind": "ops",
                    "workspaceBinding": "in_place",
                    "accessMode": "workspace_write",
                    "specBody": "WAVE_C_ACP_OVERSIZE_REPORT",
                    "runtimeSpec": {"instanceId": "opencode-ov"},
                }),
            )
            .unwrap();
        let session = opened["runId"].as_str().unwrap();
        let plan_id = sup.find_plan_by_session(scope, session).unwrap()["planId"]
            .as_str()
            .unwrap()
            .to_owned();
        let plan_id = plan_id.as_str();
        let matter_id = opened["matterId"].as_str().unwrap();

        sup.promote_queued(scope, true).unwrap();
        let cancel = CancellationToken::new();
        let mut perm = SequencePermission::new([]);
        let outcome = sup
            .run_session_episode_with_verifier_owned(
                scope,
                session,
                None,
                None,
                &mut perm,
                None,
                None,
                &cancel,
                || true,
            )
            .await
            .unwrap();
        assert_eq!(outcome.status, "completed", "{}", outcome.stop);
        assert!(
            !outcome.content.is_empty(),
            "must NEVER clear report content"
        );
        assert!(outcome.content.len() <= MAX_MATTER_ARTIFACT_BYTES as usize);
        assert!(outcome.content.starts_with("# 超大审计报告头部-BEGIN-🚀"));
        assert!(
            outcome
                .content
                .ends_with("## 超大审计报告尾部结论-END-🔍✅\n")
        );

        let plan = sup.read_plan(plan_id).unwrap();
        let details = sup.inspect_candidate_details(&plan).unwrap();
        assert_eq!(
            details.verification.delivery_validity,
            DeliveryValidity::Valid
        );
        assert_eq!(
            details.verification.deterministic_gate,
            DeterministicGate::Passed
        );
        assert!(
            details
                .attention_flags
                .contains(&AttentionFlag::ReportTruncated),
            "{:?}",
            details.attention_flags
        );
        let overflow_ref = details
            .evidence_facts
            .overflow_artifact_ref
            .as_ref()
            .expect("overflowArtifactRef must be populated");
        assert!(overflow_ref.total_bytes > MAX_MATTER_ARTIFACT_BYTES);
        let files = peer_store::MatterFiles::new(&home);
        let mut full_bytes = Vec::with_capacity(overflow_ref.total_bytes as usize);
        let mut offset = 0u64;
        while offset < overflow_ref.total_bytes {
            let chunk = (overflow_ref.total_bytes - offset).min(MAX_MATTER_ARTIFACT_BYTES);
            let slice = files
                .read_artifact_slice(matter_id, &overflow_ref.path, offset, chunk)
                .unwrap();
            assert_eq!(slice.total_bytes, overflow_ref.total_bytes);
            assert!(!slice.bytes.is_empty());
            offset += slice.bytes.len() as u64;
            full_bytes.extend_from_slice(&slice.bytes);
        }
        assert_eq!(full_bytes.len() as u64, overflow_ref.total_bytes);
        assert_eq!(
            format!("{:x}", Sha256::digest(&full_bytes)),
            overflow_ref.sha256
        );
        let raw_text = std::str::from_utf8(&full_bytes).unwrap();
        assert!(raw_text.starts_with("# 超大审计报告头部-BEGIN-🚀"));
        assert!(raw_text.ends_with("## 超大审计报告尾部结论-END-🔍✅\n"));

        let presentation = build_matter_presentation(&MatterPresentationInput {
            matter_id: matter_id.to_owned(),
            number: 1,
            matter_status: "delivered".into(),
            execution_outcome: Some(ProjectionOutcome::Completed),
            verification_status: ProjectionStatus::Passed,
            delivery_validity: ProjectionValidity::Valid,
            finalization_status: peer_protocol::projection::FinalizationState::Completed,
            timeline_status: peer_protocol::projection::TimelineState::Acked,
            evidence_facts: Some(details.evidence_facts),
            attention_flags: details.attention_flags,
            ..Default::default()
        });
        assert_eq!(presentation.phase, MatterPresentationPhase::Done);
        assert_eq!(
            presentation.detail_line.as_ref().unwrap().zh,
            "报告超限已截断并保留完整溢出附件"
        );
    }

    // 2. Oversize pure error shell with 0 tools MUST STILL be rejected as error_stub_rejected!
    host.ensure_lease(scope).unwrap();
    {
        let opened = service
            .dispatch_supervised(
                sup,
                &LiveDispatch {
                    scope,
                    workspace: &ws,
                    conversation_id: &parent,
                    anchors: &["in-overflow-err".into()],
                    holds_lease: true,
                },
                &json!({
                    "operationId": "wc-e6-overflow-err",
                    "title": "Oversize error shell rejection",
                    "goal": "WAVE_C_ACP_OVERSIZE_ERROR_SHELL",
                    "doneMeans": ["Reject oversize error shell"],
                    "taskKind": "ops",
                    "workspaceBinding": "in_place",
                    "accessMode": "workspace_write",
                    "specBody": "WAVE_C_ACP_OVERSIZE_ERROR_SHELL",
                    "runtimeSpec": {"instanceId": "opencode-ov"},
                }),
            )
            .unwrap();
        let session = opened["runId"].as_str().unwrap();
        sup.promote_queued(scope, true).unwrap();
        let cancel = CancellationToken::new();
        let mut perm = SequencePermission::new([]);
        let outcome = sup
            .run_session_episode_with_verifier_owned(
                scope,
                session,
                None,
                None,
                &mut perm,
                None,
                None,
                &cancel,
                || true,
            )
            .await
            .unwrap();
        assert_eq!(
            outcome.status, "failed",
            "oversize error shell must fail: {}",
            outcome.stop
        );
        assert_eq!(
            outcome.stop["failureReasonCode"], "error_stub_rejected",
            "{}",
            outcome.stop
        );
    }
}

/// R07-E #7: `crates/peer-store/src/matter/v10/schema.sql` zero-byte change guard.
#[test]
fn r07e_7_v10_schema_sql_zero_byte_change_guard() {
    let schema_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../peer-store/src/matter/v10/schema.sql");
    let raw = fs::read(&schema_path).expect("read v10/schema.sql");
    #[cfg(windows)]
    let bytes = String::from_utf8(raw)
        .expect("v10/schema.sql must be UTF-8")
        .replace("\r\n", "\n")
        .into_bytes();
    #[cfg(not(windows))]
    let bytes = raw;
    assert_eq!(bytes.len(), 39_384, "v10/schema.sql size changed!");
    let sha = format!("{:x}", Sha256::digest(&bytes));
    assert_eq!(
        sha, "d912dcbac357cc65299373f199b20a5e0838ff04e9a87c1ed2c83a486d1c7025",
        "v10/schema.sql content changed!"
    );
}

/// Failure between the harness terminal and report publication must not
/// erase the assistant or make the same reader eligible to launch again.
#[cfg(unix)]
#[tokio::test]
async fn completed_codex_reader_retains_output_when_publication_breaks() {
    use peer_store::matter::v10::MatterKernelV10;
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let ws = temp.path().join("read-only");
    fs::create_dir_all(&ws).unwrap();
    let host = crate::NativeProjectHost::new(&home, "reader", Some(2)).unwrap();
    let (entry, profile) = host.bind_workspace(&ws, None).unwrap();
    let scope = &entry.workspace_id;
    let logical = host.logical_main(&profile).unwrap();
    let bot = profile.registration_id.as_deref().unwrap();
    set_access(&home, scope, LocalAccessLevel::FullLocal);
    host.ensure_lease(scope).unwrap();
    let script = codex_evidence_fixture_script();
    let (prefix, _) = script
        .split_once("        # Emit real commandExecution")
        .unwrap();
    let (_, tail) = script.split_once("        body = ").unwrap();
    let tail = tail.split_once('\n').unwrap().1;
    let script = format!(
        "{}        body = 'Final report for this exact worker.'\n{}",
        prefix.replace(r#"== "workspace-write""#, r#"== "read-only""#),
        tail
    );
    let bin = install_executable(&temp.path().join("bin"), "codex", &script);
    register_runtime(&home, "codex-reader", "codex", "Codex reader", &bin);
    let service = MatterService::new(&home);
    let sup = host.supervisor();
    let opened = service.dispatch_supervised(sup, &LiveDispatch {
        scope,workspace:&ws,conversation_id:&logical,
        anchors:&["in-review".into()],holds_lease:true
    }, &json!({
        "operationId":"reader-publication", "title":"Review", "goal":"Review the work",
        "doneMeans":"Report collected","deliveryContract":"research_report",
        "specBody":"Read the current facts.", "workspaceMode":"read_only", "isolation":"none",
        "runtimeSpec":{"instanceId":"codex-reader"}
    })).unwrap();
    let run = opened["runId"].as_str().unwrap();
    sup.promote_queued(scope, true).unwrap();
    let cancel = CancellationToken::new();
    let mut perm = SequencePermission::new([]);
    crate::supervisor::external_worker::BREAK_PUBLICATION.set(true);
    let result = host
        .run_promoted_external_worker(scope, run, None, &mut perm, &cancel)
        .await;
    assert_eq!(
        result.as_ref().err().map(|e| e.code),
        Some("test_failure_before_publication"),
        "unexpected outcome {:?}",
        result.as_ref().ok().map(|o| (o.status, &o.stop))
    );
    let plan = sup.find_plan_by_session(scope, run).unwrap();
    let id = format!(
        "external-worker-{}",
        plan["delegationOrigin"]["initialAttemptId"]
            .as_str()
            .unwrap()
    );
    let history = host
        .conversations()
        .read_committed_message(run, &id)
        .unwrap();
    assert_eq!(
        history
            .history
            .messages
            .iter()
            .filter(|m| m["id"] == id && m["content"] == "Final report for this exact worker.")
            .count(),
        1
    );
    let snapshot = || {
        MatterKernelV10::open_live(&home)
            .unwrap()
            .read_bot_projection_snapshot(scope, bot, &logical, None, 32)
            .unwrap()
    };
    let after = snapshot();
    assert_eq!(after.runs[0].state, "settled");
    assert_eq!(after.results.len(), 1);
    assert_eq!(after.results[0].execution_outcome, "completed");
    assert_eq!(after.results[0].verification_status, "skipped");
    assert!(sup.pending_external_worker_launches(scope).is_empty());
    host.recover_workspace_barrier(scope, &cancel)
        .await
        .unwrap();
    assert_eq!(snapshot().results[0].result_id, after.results[0].result_id);
    assert_eq!(snapshot().mailbox.len(), 1);
}
