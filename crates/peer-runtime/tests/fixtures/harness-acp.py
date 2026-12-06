#!/usr/bin/env python3
"""Offline ACP v1 fixture with strict sequencing and a managed descendant."""
import json
import os
import pathlib
import subprocess
import sys

if sys.argv[1:] == ["--version"]:
    print("fixture v2.4.5")
    sys.exit(0)
assert sys.argv[1:] in (["acp"], ["acp-v2"])
v2 = sys.argv[1] == "acp-v2"
worker = "worktrees" in pathlib.Path.cwd().parts and "goal-plans" in pathlib.Path.cwd().parts
assert "OPENAI_API_KEY" not in os.environ
assert "OPENCODE_CONFIG_CONTENT" in os.environ
child = None
session = "ses-fixture"
prompt = None

def emit(**fields):
    print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)

def reply(id_, **result):
    emit(id=id_, result=result)

def update(variant, **fields):
    emit(method="session/update", params={
        "sessionId": session, "update": {"sessionUpdate": variant, **fields},
    })

def finish(reason):
    if v2:
        update("state_update", state="idle", stopReason=reason)
    elif worker:
        reply(prompt, stopReason=reason, _meta={"usage": {
            "inputTokens": 11, "outputTokens": 3, "providerRequestCount": 1,
        }})
    else:
        reply(prompt, stopReason=reason)

for line in sys.stdin:
    frame = json.loads(line)
    method = frame.get("method")
    rpc_id = frame.get("id")
    params = frame.get("params", {})
    if method == "initialize":
        assert params["protocolVersion"] == 2
        if v2:
            reply(rpc_id, protocolVersion=2, info={"name": "fixture", "version": "2.4.5"}, capabilities={"session": {}})
        else:
            reply(rpc_id, protocolVersion=1, agentInfo={"version": "2.4.5"}, agentCapabilities={"loadSession": True})
    elif method in ("session/new", "session/load", "session/resume"):
        assert not params["mcpServers"] and pathlib.Path(params["cwd"]) == pathlib.Path.cwd()
        if child is None and not worker:
            child = subprocess.Popen(["/bin/sleep", "60"], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            pathlib.Path("acp-descendant").write_text(str(child.pid))
        if method == "session/new":
            reply(rpc_id, sessionId=session)
        else:
            assert params["sessionId"] == session
            pathlib.Path("acp-resumed").touch()
            update("agent_message_chunk", content={"type": "text", "text": "Replay must stay hidden"})
            reply(rpc_id)
    elif method == "session/prompt":
        assert params["sessionId"] == session and prompt is None
        prompt = rpc_id
        mode = params["prompt"][0]["text"]
        if worker and "write the fixture" in mode:
            mode = "allow"
        if v2:
            assert params["idempotencyKey"]
            reply(prompt, messageId="user-message")
            update("state_update", state="running")
        if mode == "disconnect":
            os._exit(0)
        if mode in ("stop", "ignore_stop"):
            update("agent_message_chunk", content={"type": "text", "text": "Working"})
            continue
        update("agent_thought_chunk", content={"type": "text", "text": "Thought"})
        update("usage_update", used=5, size=200)
        if mode in ("allow", "deny"):
            path = str(pathlib.Path("fixture-effect.txt").resolve())
            tool = {
                "toolCallId": "edit-1", "title": "Create fixture file", "kind": "edit",
                "content": [{"type": "diff", "path": path, "newText": "applied"}],
                "locations": [{"path": path}],
            }
            update("tool_call", **tool)
            emit(id="ask-1", method="session/request_permission", params={
                "sessionId": session, "toolCall": tool,
                "options": [
                    {"optionId": "allow-for-turn", "kind": "allow_once", "name": "Allow"},
                    {"optionId": "allow-persisted", "kind": "allow_always", "name": "Always"},
                    {"optionId": "reject-for-turn", "kind": "reject_once", "name": "Reject"},
                ],
            })
        else:
            update("agent_message_chunk", content={"type": "text", "text": "Fixture reply"})
            finish("end_turn")
            prompt = None
    elif method == "session/cancel":
        assert "id" not in frame and params["sessionId"] == session
        pathlib.Path("acp-cancelled").touch()
        if mode != "ignore_stop":
            finish("cancelled")
            prompt = None
    elif method == "session/close":
        reply(rpc_id)
    elif rpc_id == "ask-1":
        outcome = frame["result"]["outcome"]
        selected = outcome.get("optionId")
        assert selected == ("allow-for-turn" if mode == "allow" else "reject-for-turn")
        if selected == "allow-for-turn":
            pathlib.Path("fixture-effect.txt").write_text("applied")
        update("tool_call_update", toolCallId="edit-1", status="completed" if mode == "allow" else "failed")
        update("agent_message_chunk", content={"type": "text", "text": "Fixture reply"})
        finish("end_turn")
        prompt = None
