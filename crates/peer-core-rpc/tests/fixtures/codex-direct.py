#!/usr/bin/env python3
"""Offline Codex app-server fixture for the production Bot RPC path."""
import json
import os
from pathlib import Path
import sys
import uuid

worker = "worktrees" in Path.cwd().parts and "goal-plans" in Path.cwd().parts

args = sys.argv[1:]
if args == ["--version"]:
    print("codex-cli 0.174.0")
    sys.exit(0)
if args[:3] == ["app-server", "generate-json-schema", "--out"]:
    schema = Path(args[3])
    (schema / "v2").mkdir()
    thread = ["cwd", "model", "sandbox", "approvalPolicy", "approvalsReviewer"]
    definitions = {
        "v2/ThreadStartParams": thread,
        "v2/ThreadResumeParams": thread + ["threadId"],
        "v2/TurnStartParams": ["threadId", "input", "model", "effort"],
        "v2/TurnInterruptParams": ["threadId", "turnId"],
        "CommandExecutionRequestApprovalParams": ["itemId", "threadId", "turnId"],
        "FileChangeRequestApprovalParams": ["itemId", "threadId", "turnId"],
    }
    for filename, fields in definitions.items():
        (schema / (filename + ".json")).write_text(json.dumps({
            "properties": {field: {} for field in fields},
        }))
    sys.exit(0)
assert args[:2] == ["app-server", "--stdio"]
control_endpoint = None
# The current managed CLI passes a read-only profile with a private
# control directory. Validate the exact launch, not just the -c count.
spool = None
if args[2:4] == ["-c", 'default_permissions="peer"']:
    socket = Path(os.environ["PEER_CONTROL_SOCKET"])
    assert socket.is_absolute() and socket.name == "c.sock" and socket.is_socket()
    spool = socket.parent
    alias = os.environ["PEER_CLI_BIN"]
    assert alias == os.environ["PEER_CLI_COMMAND"] and Path(alias).is_absolute()
    shell = {
        "PEER_CONTROL_SOCKET": str(socket),
        "PEER_CLI_BIN": alias, "PEER_CLI_COMMAND": alias,
        "PEER_AGENT_HOME": str(Path.cwd() / ".peer-managed-unavailable"),
    }
    if "PEER_WORKER_SCRATCH_DIR" in os.environ:
        shell["PEER_WORKER_SCRATCH_DIR"] = os.environ["PEER_WORKER_SCRATCH_DIR"]
    env_args = ", ".join(k + " = " + json.dumps(v, ensure_ascii=False) for k, v in shell.items())
    assert args[4:] == [
        "-c", 'permissions.peer.filesystem={ "/" = "read", ' + json.dumps(str(spool), ensure_ascii=False) + ' = "write" }',
        "-c", "shell_environment_policy.set={ " + env_args + " }",
    ]
elif len(args) > 2:
    assert len(args) == 8 and args[2] == args[4] == args[6] == "-c"
    assert args[3].startswith("mcp_servers.peer_control.url=")
    assert args[5] == 'mcp_servers.peer_control.bearer_token_env_var="PEER_CONTROL_MCP_TOKEN"'
    assert args[7] == 'mcp_servers.peer_control.default_tools_approval_mode="approve"'
    control_endpoint = json.loads(args[3].split("=", 1)[1])
    assert control_endpoint.startswith("http://127.0.0.1:") and control_endpoint.endswith("/mcp")
    assert len(os.environ["PEER_CONTROL_MCP_TOKEN"]) == 43
    assert os.environ["PEER_CONTROL_MCP_TOKEN"] not in " ".join(args)
assert "OPENAI_API_KEY" not in os.environ
assert "PEER_MODEL_API_KEY" not in os.environ
assert uuid.UUID(os.environ["PEER_RUNTIME_CONTAINMENT_ID"])

def check_control_read(discover_only=False):
    from http.client import HTTPConnection
    from urllib.parse import urlsplit
    parsed = urlsplit(control_endpoint)

    def request(method, params, notification=False):
        body = {"jsonrpc": "2.0", "method": method, "params": params}
        if not notification:
            body["id"] = 1
        client = HTTPConnection(parsed.hostname, parsed.port, timeout=8)
        try:
            client.request("POST", parsed.path, json.dumps(body), {
                "Authorization": "Bearer " + os.environ["PEER_CONTROL_MCP_TOKEN"],
                "Content-Type": "application/json",
            })
            response = client.getresponse()
            assert response.status in (200, 202)
            raw = response.read()
            return json.loads(raw) if raw else None
        finally:
            client.close()

    ready = request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
        "clientInfo": {"name": "codex-fixture", "version": "1"}})
    assert ready["result"]["protocolVersion"] == "2025-06-18"
    request("notifications/initialized", {}, notification=True)
    tools = request("tools/list", {})["result"]["tools"]
    names = {tool["name"] for tool in tools}
    if discover_only:
        assert names
        return
    assert "workspace_read" in names and names.issubset(
        {
            "workspace_read",
            "workspace_list",
            "workspace_search",
            "git_query",
            "readonly_exec",
            "memory_read",
            "matter_read",
            "matter_list",
            "matter_diagnostics",
        }
    ), names
    denied = request("tools/call", {"name": "workspace_read", "arguments": {"path": "../peer-private"}})
    assert "RESOURCE_DENIED" in json.dumps(denied)
    result = request("tools/call", {"name": "workspace_read", "arguments": {"path": "fixture-control.txt"}})
    assert "Core-scoped MCP read" in result.get("result", {}).get("structuredContent", {}).get("output", {}).get("content", ""), result
    assert result["result"]["structuredContent"]["evidenceRef"]

def frame(value):
    print(json.dumps(value), flush=True)

def reply(request, value):
    frame({"id": request["id"], "result": value})

def notify(method, params):
    frame({"method": method, "params": params})

def finish(status, error=None):
    notify("turn/completed", {"threadId": thread, "turn": {"id": turn, "status": status, "error": error}})

def user_prompt(text):
    # Direct turns prepend DIRECT_LEAD_NOTE and a blank line. The fixture
    # classifies the caller's scenario, not that note.
    if isinstance(text, str) and text.startswith("You are this project's lead."):
        _note, separator, prompt = text.partition("\n\n")
        if separator:
            if prompt.startswith("[Previous conversation context") and "ALPHA42 continue" not in prompt:
                return prompt.partition("[/Previous conversation context]\n\n")[2]
            return prompt
    return text

def text_reply(text):
    notify("item/agentMessage/delta", {**identity, "itemId": "reply", "delta": text[:5]})
    notify("item/agentMessage/delta", {**identity, "itemId": "reply", "delta": text[5:]})
    notify("item/completed", {**identity, "item": {"id": "reply", "type": "agentMessage", "text": text}})
    counts = {"inputTokens": 13, "cachedInputTokens": 5, "outputTokens": 4}
    notify("thread/tokenUsage/updated", {**identity, "tokenUsage": {"modelContextWindow": 258400, "last": counts, "total": counts}})
    finish("completed")

thread = None
turn = None
holding = None
sandbox = None
for line in sys.stdin:
    request = json.loads(line)
    method = request.get("method")
    params = request.get("params", {})
    if method == "initialize":
        reply(request, {"userAgent": "codex-direct-fixture"})
    elif method == "model/list":
        reply(request, {"data": [{"model": "gpt-5.5", "hidden": False, "supportedReasoningEfforts": [{"reasoningEffort": "high"}]}], "nextCursor": None})
    elif method in ("thread/start", "thread/resume"):
        if control_endpoint: check_control_read(True)
        assert params["cwd"] == os.getcwd()
        assert params["approvalPolicy"] == "on-request"
        assert params["approvalsReviewer"] == "user"
        if spool is not None:
            assert "sandbox" not in params
            sandbox = "read-only"
            effective = {"type": "workspaceWrite", "writableRoots": [str(spool)],
                         "excludeTmpdirEnvVar": True, "excludeSlashTmp": True, "networkAccess": False}
        else:
            sandbox = params["sandbox"]
            assert sandbox in ("read-only", "workspace-write")
            effective = {"type": "readOnly" if sandbox == "read-only" else "workspaceWrite"}
        trace = Path.cwd() / "fixture-thread-requests"
        saved_id = trace.read_text().splitlines()[-1].split()[-1] if trace.exists() else None
        if method == "thread/resume":
            assert saved_id == params["threadId"]
            thread = params["threadId"]
        else:
            if saved_id:
                # The test explicitly changed permissions. Never resume the prior thread.
                assert Path("fixture-policy-reset").exists()
                Path("fixture-policy-reset").unlink()
            thread = str(uuid.uuid4())
        if not worker:
            with trace.open("a") as trace_file:
                print(method, thread, file=trace_file)
        reply(request, {"thread": {"id": thread}, "model": params.get("model", "gpt-5.5"),
            "cwd": params["cwd"], "approvalPolicy": "on-request", "approvalsReviewer": "user",
            "sandbox": effective})
    elif method == "turn/start":
        turn = str(uuid.uuid4())
        identity = {"threadId": thread, "turnId": turn}
        prompt = user_prompt(params["input"][0]["text"])
        if "ALPHA42 continue" in prompt:
            bridge, end, _ = prompt.partition("[/Previous conversation context]")
            Path("fixture-422-bridge").write_text(bridge + end)
        reply(request, {"turn": {"id": turn}})
        if prompt.startswith("interrupt-test-"):
            import time
            with Path("starts").open("a") as log:
                print(turn, file=log)
            secret = "/private/sk-CANARY"
            print(secret, file=sys.stderr)
            if prompt.endswith("exit"):
                os._exit(17)
            if prompt.endswith("disconnect"):
                os.close(1)
                time.sleep(5)
            elif prompt.endswith("limit"):
                print("x" * 140000, flush=True)
            elif prompt.endswith("invalid"):
                print("{bad", flush=True)
            else:
                retry = prompt.endswith("slow")
                notify("error", {**identity, "willRetry": retry, "error": {"message": secret}})
                if retry:
                    time.sleep(36)
                    text_reply("Long observation completed")
            continue
        if worker and "wait for stop" in prompt:
            notify("item/agentMessage/delta", {**identity, "itemId": "reply", "delta": "STARTED"})
        elif worker and "disconnect the worker" in prompt:
            os._exit(0)
        elif worker:
            if Path("fixture-control.txt").exists():
                assert control_endpoint is not None
                try:
                    check_control_read()
                except Exception as failure:
                    notify("item/agentMessage/delta", {**identity, "itemId": "reply", "delta":
                        "Peer Control fixture failure: " + str(failure)[:240]})
                    finish("failed")
                    continue
            text_reply("Verified fixture Worker reply")
        elif prompt == "fixture unauthorized":
            finish("failed", {"codexErrorInfo": {"httpConnectionFailed": {"httpStatusCode": 401}}})
        elif prompt == "fixture stop":
            notify("item/agentMessage/delta", {**identity, "itemId": "reply", "delta": "STARTED"})
        elif prompt.startswith("fixture approval"):
            command = {"id": "command", "type": "commandExecution", "command": "/usr/bin/printf '%s\\n' 'fixture command'", "cwd": str(Path.cwd() / "nested")}
            notify("item/started", {**identity, "item": command})
            frame({"id": "review", "method": "item/commandExecution/requestApproval",
                "params": {**identity, "itemId": command["id"], "command": command["command"], "cwd": command["cwd"],
                    "availableDecisions": ["accept", "acceptForSession", "decline", "cancel"],
                    "proposedExecpolicyAmendment": ["/usr/bin/printf"]}})
            if prompt == "fixture approval disconnect":
                import time
                for _ in range(1000):
                    if Path("fixture-drop-transport").exists():
                        os._exit(1)
                    time.sleep(.01)
                raise AssertionError("permission prompt never appeared")
            holding = command
        elif prompt.startswith("fixture file"):
            assert sandbox == ("read-only" if prompt.endswith("readonly") else "workspace-write")
            target = Path.cwd() / "reviewed.txt"
            if prompt.endswith("outside"):
                target = Path.cwd().parent / "outside-review.txt"
            if prompt.startswith("fixture file vault "):
                target = Path(prompt.removeprefix("fixture file vault "))
            holding = {"id": "file", "type": "fileChange", "changes": [{
                "path": str(target), "kind": {"type": "add"}, "diff": "+fixture content",
            }]}
            notify("item/started", {**identity, "item": holding})
            frame({"id": "review", "method": "item/fileChange/requestApproval",
                "params": {**identity, "itemId": holding["id"]}})
        else:
            text_reply(prompt)
    elif method == "turn/interrupt":
        assert params == identity
        reply(request, {})
        finish("interrupted")
    elif request.get("id") == "review":
        decision = request["result"]["decision"]
        assert holding and decision in ("accept", "decline")
        if holding["type"] == "fileChange" and decision == "accept":
            assert prompt == "fixture file workspace" and sandbox == "workspace-write"
            target = Path(holding["changes"][0]["path"])
            assert target == Path.cwd() / "reviewed.txt"
            target.write_text("fixture content")
        notify("item/completed", {**identity, "item": {**holding, "status": "completed" if decision == "accept" else "declined", "exitCode": 0}})
        if prompt == "fixture approval stop":
            (Path.cwd() / "fixture-approval-stop").write_text(decision)
        else:
            text_reply("APPROVAL_" + decision.upper())
