if engine == "claude":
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

    send({"type":"system","subtype":"init","model":"claude-sonnet-4-6"})
    report = "# VERIFIED-CLAUDE\n\nThe investigation is complete."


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
    sys.exit(0)

if engine == "acp":
    import json, os, sys
    from pathlib import Path

    if sys.argv[1:] == ["--version"]:
        print("opencode 2.4.5", flush=True)
        sys.exit(0)

    session = "ses-wave-c"

    def emit(**fields):
        print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)

    def reply(rpc_id, **result):
        emit(id=rpc_id, result=result)

    def update(variant, **fields):
        emit(method="session/update", params={
            "sessionId": session,
            "update": {"sessionUpdate": variant, **fields},
        })

    for raw in sys.stdin:
        frame = json.loads(raw)
        method = frame.get("method")
        rpc_id = frame.get("id")
        params = frame.get("params", {})
        if method == "initialize":
            reply(rpc_id, protocolVersion=1, agentInfo={"version": "2.4.5"}, agentCapabilities={"loadSession": True,"mcpCapabilities":{"http":True}})
        elif method == "session/new":
            discover_control(frame["params"]["mcpServers"])
            reply(rpc_id, sessionId=session)
        elif method == "session/prompt":
            text = " ".join(b.get("text", "") for b in params.get("prompt", []) if isinstance(b, dict))
            text += read_bound_spec(text)
            update("agent_message_chunk", content={"type":"text","text":"# VERIFIED-ACP\n\nThe investigation is complete."})
            reply(rpc_id, stopReason="end_turn")
    sys.exit(0)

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
        assert params["sandbox"] in ("read-only","workspace-write"), params
        assert params["sandbox"] != "danger-full-access", params
        thread = params.get("threadId") or str(uuid.uuid4())
        send({
            "id": req["id"],
            "result": {
                "thread": {"id": thread},
                "model": "gpt-5.5-2026-12-01",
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
        import time, urllib.request

        def tool(name, **arguments):
            conn = globals().get("control_connection")
            if conn is None:
                # ADR 176 / r45h CliFirst: workspace-write Codex mounts 0 MCP servers
                # (tools/list is empty) and exposes the authenticated local control bridge
                # + scratch dir via env. Perform MCP initialize + notifications/initialized
                # (same frames as peer CLI's managed_transport) before calling tools/call.
                assert os.environ.get("PEER_CONTROL_URL"), "missing PEER_CONTROL_URL in CliFirst"
                assert os.environ.get("PEER_CONTROL_TOKEN"), "missing PEER_CONTROL_TOKEN in CliFirst"
                assert os.environ.get("PEER_WORKER_SCRATCH_DIR"), "missing PEER_WORKER_SCRATCH_DIR in CliFirst"
                client = urllib.request.build_opener(urllib.request.ProxyHandler({}))
                url = os.environ["PEER_CONTROL_URL"]
                headers = {
                    "Authorization": "Bearer " + os.environ["PEER_CONTROL_TOKEN"],
                    "Content-Type": "application/json",
                }
                for init_payload in (
                    {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}},
                    {"jsonrpc": "2.0", "method": "notifications/initialized", "params": {}},
                ):
                    req_init = urllib.request.Request(url, json.dumps(init_payload).encode(), headers)
                    with client.open(req_init, timeout=5) as resp_init:
                        resp_init.read()
                conn = (client, url, headers)
                globals()["control_connection"] = conn
            client, url, headers = conn
            payload = dict(jsonrpc="2.0", id=82, method="tools/call",
                           params=dict(name=name, arguments=arguments))
            request = urllib.request.Request(url, json.dumps(payload).encode(), headers)
            with client.open(request, timeout=10) as response:
                result = json.load(response)["result"]
                assert not result.get("isError"), result
                return result

        body = "# VERIFIED-CODEX\n\nRead the original workspace and verified the baseline."
        if scenario in ("explicit", "natural"):
            Path("app.txt").write_text("after\n")
            tool("commit_task_changes", paths=["app.txt"], message="Update isolated fixture")
            if scenario == "explicit":
                tool("matter_submit", short_summary="Verified", operation_id="submit-754",
                     report_body="# VERIFIED-EXPLICIT\n\nImplemented and verified the isolated change.")
                body = "Submitted the requested report."
        else:
            for step in range(2):
                item = dict(id="read-"+str(step), type="commandExecution",
                            command="cat app.txt", cwd=os.getcwd())
                send({"method":"item/started","params":{**ident,"item":item}})
                if scenario == "long" and step == 1:
                    time.sleep(62)
                if scenario == "long":
                    assert tool("matter_read", include_spec=True, spec_offset=0)["structuredContent"]["output"]["specContent"]
                item.update(status="completed",exitCode=0,aggregatedOutput=Path("app.txt").read_text())
                send({"method":"item/completed","params":{**ident,"item":item}})
            if scenario == "disconnect":
                sys.exit(1)
        send({"method":"item/agentMessage/delta","params":{**ident,"itemId":"reply","delta":body}})
        send({"method":"item/completed","params":{**ident,"item":{"id":"reply","type":"agentMessage","text":body}}})
        send({"method":"turn/completed","params":{"threadId":thread,"turn":{"id":turn,"status":"completed"}}})
