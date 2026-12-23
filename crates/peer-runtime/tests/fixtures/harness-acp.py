#!/usr/bin/env python3
"""Offline ACP v1 fixture with strict sequencing and a managed descendant."""
import json
import os
import pathlib
import re
import subprocess
import sys

if sys.argv[1:] == ["--version"]:
    print("fixture v2.4.5")
    sys.exit(0)
assert sys.argv[1:] in (
    ["acp"], ["acp-v2"], ["acp-catalog"], ["acp-speed"], ["acp-effort-id"], ["acp-effort"],
    ["acp-auth"], ["acp-v2-models"], ["acp-hang"], ["acp-close-hang"],
)
v2 = sys.argv[1] in ("acp-v2", "acp-v2-models")
effort_mode = sys.argv[1] if sys.argv[1] in ("acp-speed", "acp-catalog", "acp-effort-id", "acp-effort") else ""
auth_required = sys.argv[1] == "acp-auth"
v2_models = sys.argv[1] == "acp-v2-models"
hang = sys.argv[1] == "acp-hang"
close_hang = sys.argv[1] == "acp-close-hang"
def check_session_scope(params):
    # macOS temp roots can be spelled /var or /private/var. A different
    # directory, a relative path or an unexpected MCP server is still invalid.
    cwd = pathlib.Path(params["cwd"])
    assert cwd.is_absolute() and cwd.samefile(pathlib.Path.cwd())
    if params["mcpServers"]:
        import urllib.request
        [server] = params["mcpServers"]
        assert re.fullmatch(r"peer_control(?:_[0-9a-f]{12})?", server["name"]) and server["url"].startswith("http://127.0.0.1:")
        headers = {h["name"]: h["value"] for h in server["headers"]}
        headers["Content-Type"] = "application/json"
        for method in ("initialize","notifications/initialized","tools/list"):
            payload = dict(jsonrpc="2.0", method=method, params={"protocolVersion":"2025-06-18"} if method=="initialize" else {})
            if method != "notifications/initialized":
                payload["id"]=1
            request=urllib.request.Request(server["url"],json.dumps(payload).encode(),headers)
            with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(request,timeout=3) as response:
                if method=="tools/list": assert json.load(response)["result"]["tools"]



worker = "worktrees" in pathlib.Path.cwd().parts and "goal-plans" in pathlib.Path.cwd().parts
assert "OPENAI_API_KEY" not in os.environ
if pathlib.Path(sys.argv[0]).name == "omp":
    assert sys.argv[1:] == ["acp"] and "OPENCODE_CONFIG_CONTENT" not in os.environ
else:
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

def serve_effort(mode):
    """Offline ACP configOptions for thought level, including grouped select values."""
    model_name = "model-a"
    level = "medium"
    log = pathlib.Path("acp-config-log")

    def catalog_body():
        return {
            "sessionId": session,
            "configOptions": [
                {
                    "id": "model", "type": "select", "category": "model", "currentValue": "model-a",
                    "options": [
                        {"value": "model-a", "name": "Model A"}, {"value": "model-b"},
                        {"name": "Grouped", "options": [{"value": "model-c"}]},
                    ],
                },
                {
                    "id": "reasoning_effort", "type": "select", "category": "reasoning_effort",
                    "currentValue": "decoy", "options": [{"value": "decoy"}],
                },
                {
                    "id": "thought_level", "type": "select", "category": "thought_level",
                    "currentValue": "high",
                    "options": [
                        {"value": "ultra"}, {"value": "low"},
                        {"name": "Known", "options": [
                            {"value": "max"}, {"value": "minimal"}, {"value": "none"}, {"value": "high"},
                        ]},
                    ],
                },
            ],
        }

    def switched_catalog():
        body = catalog_body()
        model = body["configOptions"][0]
        model["currentValue"] = "model-b"
        thought = body["configOptions"][2]
        thought["currentValue"] = "ultra"
        thought["options"] = [{"value": "extended"}, {"value": "ultra"}]
        return body

    def id_body():
        return {
            "sessionId": session,
            "configOptions": [{
                "id": "reasoning_effort",
                "options": [{"value": "xhigh"}, {"value": "low"}, {"value": "extended"}],
            }],
        }

    def speed_body(speed):
        body = live_body()
        body["configOptions"].append({"id":"latency","type":"select","category":"speed",
            "currentValue": speed, "options":[{"value":"standard"},{"value":"fast"}]})
        return body

    def live_body():
        if model_name == "model-b":
            allowed = ("low", "high", "ultra", "max")
            choices = [
                {"value": "low"}, {"value": "high"}, {"value": "ultra"},
                {"name": "More", "options": [{"value": "max"}]},
            ]
            current = level if level in allowed else "low"
        else:
            allowed = ("low", "medium", "high", "minimal")
            choices = [
                {"value": "low"}, {"value": "medium"}, {"value": "high"},
                {"name": "More", "options": [{"value": "minimal"}]},
            ]
            current = level if level in allowed else "medium"
        return {
            "sessionId": session,
            "configOptions": [
                {
                    "id": "model", "type": "select", "category": "model", "currentValue": model_name,
                    "options": [{"value": "model-a"}, {"value": "model-b"}],
                },
                {
                    "id": "thought_level", "type": "select", "category": "Thought_Level",
                    "currentValue": current, "options": choices,
                },
            ],
        }

    for line in sys.stdin:
        frame = json.loads(line)
        method = frame.get("method")
        rpc_id = frame.get("id")
        params = frame.get("params", {})
        if method == "initialize":
            assert params["protocolVersion"] == 2
            reply(rpc_id, protocolVersion=1, agentInfo={"version": "2.4.5"}, agentCapabilities={"loadSession": True,"mcpCapabilities":{"http":True}})
        elif method == "session/new":
            check_session_scope(params)
            if mode == "acp-speed":
                reply(rpc_id, **speed_body("standard"))
            elif mode == "acp-catalog":
                reply(rpc_id, **catalog_body())
            elif mode == "acp-effort-id":
                reply(rpc_id, **id_body())
            else:
                reply(rpc_id, **live_body())
        elif method == "session/set_config_option":
            config_id = params["configId"]
            value = params["value"]
            with log.open("a", encoding="utf-8") as handle:
                handle.write(f"{config_id}={value}\n")
            if mode == "acp-speed":
                assert config_id == "latency" and value in ("fast","standard")
                reply(rpc_id, **speed_body(value))
            elif mode == "acp-catalog":
                assert config_id == "model" and value == "model-b"
                reply(rpc_id, **switched_catalog())
            elif mode == "acp-effort":
                if config_id == "model":
                    assert value in ("model-a", "model-b")
                    model_name = value
                    level = "low" if model_name == "model-b" else "medium"
                    reply(rpc_id, **live_body())
                elif config_id == "thought_level":
                    if value == "max":
                        level = value
                        reply(rpc_id)
                    else:
                        level = value
                        reply(rpc_id, **live_body())
                else:
                    reply(rpc_id)
            else:
                reply(rpc_id)
        elif method == "session/close":
            reply(rpc_id)
        else:
            reply(rpc_id)

if effort_mode:
    serve_effort(effort_mode)
    raise SystemExit(0)

for line in sys.stdin:
    frame = json.loads(line)
    method = frame.get("method")
    rpc_id = frame.get("id")
    params = frame.get("params", {})
    recovery = pathlib.Path("exercise-recovery")
    if recovery.exists():
        with open("recovery.log", "a") as log:
            print(os.getpid(), method, params.get("sessionId", "-"), file=log)
        if method == "session/load" and (params["sessionId"] == "ses-fixture" or recovery.read_text() == "double"):
            if recovery.read_text() == "slow":
                import time
                time.sleep(0.119)
            else:
                continue
        if method == "session/new" and recovery.read_text() == "models":
            reply(rpc_id, sessionId=session, models={"currentModelId": "default[]", "availableModels": [
                {"modelId": "default[]", "name": "Auto"},
                {"modelId": "variant[context=256k,reasoning_effort=high,fast=true]", "name": "Variant"}]})
            continue
        if method == "session/set_model":
            with open("model-wire", "a") as wire:
                print(params["modelId"], file=wire)
            reply(rpc_id)
            continue
        if method == "session/new":
            if recovery.read_text() == "double":
                continue
            session = "replacement"
        if method == "session/load" and params["sessionId"] == "replacement":
            session = "replacement"
        if method == "session/prompt":
            pathlib.Path("recovery-prompt").write_text(params["prompt"][0]["text"])
    if method == "initialize":
        assert params["protocolVersion"] == 2
        if v2:
            reply(rpc_id, protocolVersion=2, info={"name": "fixture", "version": "2.4.5"}, capabilities={"session": {}})
        else:
            reply(rpc_id, protocolVersion=1, agentInfo={"version": "2.4.5"}, agentCapabilities={"loadSession": True,"mcpCapabilities":{"http":True}})
    elif method in ("session/new", "session/load", "session/resume"):
        check_session_scope(params)
        if child is None and not worker:
            child = subprocess.Popen(["/bin/sleep", "60"], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            pathlib.Path("acp-descendant").write_text(str(child.pid))
        if method == "session/new":
            if auth_required:
                emit(id=rpc_id, error={"code": -32000, "message": "Authentication required"})
            elif hang:
                pass
            elif v2_models:
                reply(rpc_id, sessionId=session, models={
                    "currentModelId": "grok-4.7[context=256k,reasoning_effort=high,fast=true]",
                    "availableModels": [
                        {
                            "modelId": "grok-4.7[context=256k,reasoning_effort=high,fast=true]",
                            "name": "Grok 4.7",
                        },
                        {"id": "composer-2.5[fast=true]", "label": "Composer 2.5"},
                        {"modelId": "bad;id", "name": "Rejected"},
                    ],
                })
            else:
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
        # Direct turns prepend the lead note. Match only the actual user input.
        if not worker and mode.startswith("You are this project's lead."):
            note, separator, mode = mode.partition("\n\n")
            assert separator and "Use only tools listed for this turn." in note
        if worker and "write the fixture" in mode:
            mode = "allow"
        if v2:
            assert params["idempotencyKey"]
            reply(prompt, messageId="user-message", usage={"inputTokens":20,"outputTokens":5,"cachedReadTokens":13}, _meta={"usage":{"cachedWriteTokens":2,"thoughtTokens":3}})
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
        if not close_hang:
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
