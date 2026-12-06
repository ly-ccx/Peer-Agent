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
assert args == ["app-server", "--stdio"]
assert "OPENAI_API_KEY" not in os.environ
assert "PEER_MODEL_API_KEY" not in os.environ
assert uuid.UUID(os.environ["PEER_RUNTIME_CONTAINMENT_ID"])

def frame(value):
    print(json.dumps(value), flush=True)

def reply(request, value):
    frame({"id": request["id"], "result": value})

def notify(method, params):
    frame({"method": method, "params": params})

def finish(status, error=None):
    notify("turn/completed", {"threadId": thread, "turn": {"id": turn, "status": status, "error": error}})

def text_reply(text):
    notify("item/agentMessage/delta", {**identity, "itemId": "reply", "delta": text[:5]})
    notify("item/agentMessage/delta", {**identity, "itemId": "reply", "delta": text[5:]})
    notify("item/completed", {**identity, "item": {"id": "reply", "type": "agentMessage", "text": text}})
    counts = {"inputTokens": 13, "cachedInputTokens": 5, "outputTokens": 4}
    notify("thread/tokenUsage/updated", {**identity, "tokenUsage": {"last": counts, "total": counts}})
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
        assert params["cwd"] == os.getcwd()
        assert params["approvalPolicy"] == "on-request"
        assert params["approvalsReviewer"] == "user"
        assert params["sandbox"] in ("read-only", "workspace-write")
        sandbox = params["sandbox"]
        trace = Path.cwd() / "fixture-thread-requests"
        saved_id = trace.read_text().splitlines()[0].split()[-1] if trace.exists() else None
        if method == "thread/resume":
            assert saved_id == params["threadId"]
            thread = params["threadId"]
        else:
            assert not saved_id
            thread = str(uuid.uuid4())
        if not worker:
            with trace.open("a") as trace_file:
                print(method, thread, file=trace_file)
        reply(request, {"thread": {"id": thread}, "model": params.get("model", "gpt-5.5"),
            "cwd": params["cwd"], "approvalPolicy": "on-request", "approvalsReviewer": "user",
            "sandbox": {"type": "readOnly" if params["sandbox"] == "read-only" else "workspaceWrite"}})
    elif method == "turn/start":
        turn = str(uuid.uuid4())
        identity = {"threadId": thread, "turnId": turn}
        prompt = params["input"][0]["text"]
        reply(request, {"turn": {"id": turn}})
        if worker and "wait for stop" in prompt:
            notify("item/agentMessage/delta", {**identity, "itemId": "reply", "delta": "STARTED"})
        elif worker and "disconnect the worker" in prompt:
            os._exit(0)
        elif worker:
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
        notify("item/completed", {**identity, "item": {**holding, "status": "completed" if decision == "accept" else "declined", "exitCode": 0}})
        if prompt == "fixture approval stop":
            (Path.cwd() / "fixture-approval-stop").write_text(decision)
        else:
            text_reply("APPROVAL_" + decision.upper())
