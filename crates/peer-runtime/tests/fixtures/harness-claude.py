#!/usr/bin/env python3
"""Claude wire fixture using the real peer-native hook from --settings."""
import json
import os
import sys


def arg(key):
    return sys.argv[sys.argv.index(key) + 1]


def receive():
    return json.loads(sys.stdin.readline())


def scenario_text(content):
    # Direct turns may include the lead note and a silent context bridge.
    if isinstance(content, str) and content.startswith("You are this project's lead."):
        _note, separator, content = content.partition("\n\n")
        assert separator, "missing direct prompt"
    if isinstance(content, str) and content.startswith("[Previous conversation context"):
        _bridge, separator, content = content.partition("\n[/Previous conversation context]\n\n")
        assert separator, "malformed context bridge"
    return content


def send(event_type, **data):
    print(json.dumps({"type": event_type, "session_id": session, **data}), flush=True)


assert arg("--input-format") == arg("--output-format") == "stream-json"
assert arg("--setting-sources") == "" and arg("--permission-mode") == "dontAsk"
assert "--strict-mcp-config" in sys.argv and "--include-partial-messages" in sys.argv
if "--settings" in sys.argv:
    tools = set(arg("--tools").split(","))
    disallowed = set(arg("--disallowedTools").split(","))
    assert "PowerShell" not in tools and "NotebookEdit" not in tools
    assert {"PowerShell", "NotebookEdit"}.issubset(disallowed)
    assert "Bash" not in tools and "Bash" in disallowed
    assert arg("--allowedTools") == ""
assert not any("API_KEY" in key for key in os.environ)
mode = "resume" if "--resume" in sys.argv else "new"
session = arg("--resume" if mode == "resume" else "--session-id") if "--settings" in sys.argv else ""
init = receive()
assert init["request"]["subtype"] == "initialize"
send("control_response", response={"subtype": "success", "request_id": init["request_id"]})
if "--mcp-config" in sys.argv:
    import urllib.request
    server = json.loads(arg("--mcp-config"))["mcpServers"]["peer_control"]
    assert "PEER_CLI_BIN" not in os.environ
    for method in ("initialize", "notifications/initialized", "tools/list"):
        payload = dict(jsonrpc="2.0",method=method,params={"protocolVersion":"2025-06-18"} if method=="initialize" else {})
        if method != "notifications/initialized": payload["id"]=1
        req=urllib.request.Request(server["url"],json.dumps(payload).encode(),{"Authorization":"Bearer "+os.environ["PEER_CONTROL_MCP_TOKEN"],"Content-Type":"application/json"})
        with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(req,timeout=3) as response:
            if method=="tools/list": assert json.load(response)["result"]["tools"]
line = sys.stdin.readline()
if not line:
    sys.exit(0)

# Only a real fixture turn needs the hook and process helpers.
import http.client
from pathlib import Path
import stat
import subprocess
import time
import uuid

message = json.loads(line)
assert message["type"] == "user" and message["session_id"] == session
scenario = scenario_text(message["message"]["content"])
if scenario == "after-stop":
    assert mode == "new"
    assert "\n[/Previous conversation context]\n\n" in message["message"]["content"]
worker = "worktrees" in Path.cwd().parts and "goal-plans" in Path.cwd().parts
if worker:
    scenario = "worker"
settings = Path(arg("--settings"))
token = os.environ["PEER_CLAUDE_HOOK_TOKEN"]
port = int(os.environ["PEER_CLAUDE_HOOK_PORT"])
assert len(token) == 64 and not any(token in arg for arg in sys.argv)
assert stat.S_IMODE(settings.stat().st_mode) == 0o600
raw_settings = settings.read_text()
assert token not in raw_settings and str(port) not in raw_settings
hook = json.loads(raw_settings)["hooks"]["PreToolUse"][0]["hooks"][0]
assert hook["onFailure"] == "block"
config = Path(os.environ["CLAUDE_CONFIG_DIR"])
assert config.is_dir()
cached = config / session
if mode == "new":
    assert not cached.exists()
    cached.touch()
else:
    assert cached.exists(), "the resumed session must belong to this config dir"

descendant = subprocess.Popen(["/bin/sleep", "60"]) if scenario == "stop" else None
if not worker:
    Path(f"trace-{scenario}.json").write_text(json.dumps({
        "pid": os.getpid(),
        "descendant": descendant.pid if descendant else None,
        "config": str(config),
        "mode": mode,
        "session": session,
        "settings": str(settings),
    }))
send("system", subtype="init", model="claude-fixture")
send("stream_event", event={"type": "message_start", "message": {"id": "m1"}})
send("stream_event", event={
    "type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "live "},
})
send("stream_event", event={
    "type": "content_block_delta", "index": 1, "delta": {"type": "thinking_delta", "thinking": "thinking"},
})
if scenario == "disconnect":
    sys.exit(0)
if scenario == "stop":
    receive()
    descendant.terminate()
    descendant.wait()
    sys.exit(0)

if scenario == "shell-denied":
    protected_args = {"command": "cat .env"}
    powershell_args = {"command": "touch shell-sentinel"}
    send("assistant", message={
        "id": "m1", "content": [
            {"type": "text", "text": "live "},
            {"type": "thinking", "thinking": "thinking"},
            {"type": "tool_use", "id": "shell_1", "name": "Bash", "input": protected_args},
            {"type": "tool_use", "id": "shell_2", "name": "PowerShell", "input": powershell_args},
        ],
    })
    for tool_id, tool, tool_args, expected_reason in [
        ("shell_1", "Bash", protected_args, "protected_command_denied"),
        ("shell_2", "PowerShell", powershell_args, "runtime_sandbox_unavailable"),
    ]:
        event = {
            "hook_event_name": "PreToolUse", "session_id": session, "cwd": os.getcwd(),
            "tool_use_id": tool_id, "tool_name": tool, "tool_input": tool_args,
        }
        for attempt in range(2):
            proc = subprocess.run(hook["command"], shell=True, input=json.dumps(event), text=True,
                                  capture_output=True, timeout=5, check=True)
            decision = json.loads(proc.stdout)["hookSpecificOutput"]
            if decision["permissionDecision"] == "allow":
                Path("shell-sentinel").touch()
            assert decision["permissionDecision"] == "deny", decision
            expected = expected_reason if attempt == 0 else "runtime_sandbox_unavailable"
            assert decision["permissionDecisionReason"] == expected, decision
        send("user", message={"content": [{
            "type": "tool_result", "tool_use_id": tool_id, "is_error": True, "content": "denied",
        }]})
    result = "shell-denied"
elif scenario in {"shell-allow", "shell-reject", "shell-readonly"}:
    shell_args = {"command": f"echo {scenario}"}
    tool_id = f"bash_{scenario.replace('-', '_')}"
    send("assistant", message={
        "id": "m1", "content": [
            {"type": "text", "text": "live "},
            {"type": "thinking", "thinking": "thinking"},
            {"type": "tool_use", "id": tool_id, "name": "Bash", "input": shell_args},
        ],
    })
    event = {
        "hook_event_name": "PreToolUse", "session_id": session, "cwd": os.getcwd(),
        "tool_use_id": tool_id, "tool_name": "Bash", "tool_input": shell_args,
    }
    proc = subprocess.run(hook["command"], shell=True, input=json.dumps(event), text=True,
                          capture_output=True, timeout=20, check=True)
    decision = json.loads(proc.stdout)["hookSpecificOutput"]
    approve = decision["permissionDecision"] == "allow"
    if scenario == "shell-readonly":
        assert not approve, decision
        assert decision["permissionDecisionReason"] == "runtime_shell_permission_tier_denied", decision
    replay = subprocess.run(hook["command"], shell=True, input=json.dumps(event), text=True,
                            capture_output=True, timeout=5, check=True)
    assert json.loads(replay.stdout)["hookSpecificOutput"]["permissionDecision"] == "deny"
    if approve:
        Path(f"{scenario}.txt").write_text("approved bash output")
    send(
        "user",
        message={"content": [{
            "type": "tool_result", "tool_use_id": tool_id, "is_error": not approve,
            "content": "approved bash output" if approve else "denied",
        }]},
        tool_use_result={"stdout": "approved bash output\n", "stderr": "", "exit_code": 0} if approve else None,
    )
    result = "shell-allowed" if approve else "shell-rejected"
elif scenario in {"allow", "deny", "wrong-token", "altered", "cancel", "outside", "readonly", "auto"}:
    target = Path.cwd() / f"{scenario}.txt"
    if scenario == "outside":
        target = Path.cwd() / "escape" / f"{scenario}.txt"
    args = {"file_path": str(target), "content": "approved file body"}
    tool_id = "tool_1"
    send("assistant", message={
        "id": "m1",
        "content": [
            {"type": "text", "text": "live "},
            {"type": "thinking", "thinking": "thinking"},
            {"type": "tool_use", "id": tool_id, "name": "Write", "input": args},
        ],
    })
    event = {
        "hook_event_name": "PreToolUse", "session_id": session, "cwd": os.getcwd(),
        "tool_use_id": tool_id, "tool_name": "Write", "tool_input": args,
    }
    if scenario == "wrong-token":
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
        conn.request("POST", "/pre-tool-use", json.dumps(event), {"Authorization": "Bearer " + "0" * 64})
        response = conn.getresponse()
        assert response.status == 401, response.status
        response.read()
        conn.close()
        approve = False
    else:
        payload = event if scenario != "altered" else {
            **event, "tool_input": {**args, "content": "unapproved replacement"},
        }
        proc = subprocess.run(hook["command"], shell=True, input=json.dumps(payload), text=True,
                              capture_output=True, timeout=20, check=True)
        approve = json.loads(proc.stdout)["hookSpecificOutput"]["permissionDecision"] == "allow"
        replay = subprocess.run(hook["command"], shell=True, input=json.dumps(event), text=True,
                                capture_output=True, timeout=5, check=True)
        assert json.loads(replay.stdout)["hookSpecificOutput"]["permissionDecision"] == "deny"
    if approve:
        target.write_text(args["content"])
    send("user", message={"content": [{
        "type": "tool_result", "tool_use_id": tool_id, "is_error": not approve,
        "content": "created" if approve else "denied",
    }]})
    result = "allowed" if approve else "denied"
else:
    send("assistant", message={"id": "m1", "content": [{"type": "text", "text": "live "}]})
    result = scenario
send(
    "result", subtype="success", is_error=False, result=result, uuid=str(uuid.uuid4()),
    usage={"input_tokens": 7, "output_tokens": 3, "cache_read_input_tokens": 2,
           "cache_creation_input_tokens": 1},
    total_cost_usd=0.004,
)
# Stay connected until the owner closes the lifetime channel.
sys.stdin.read()
