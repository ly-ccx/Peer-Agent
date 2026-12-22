#!/usr/bin/env python3
"""Isolated ACP v1 Worker that exercises the production HTTP control tools."""

import hashlib
import json
import os
import pathlib
import re
import subprocess
import sys
import traceback
import urllib.request

if sys.argv[1:] == ["--version"]:
    print("opencode v2.6.6")
    sys.exit(0)

mount = None
cwd = pathlib.Path.cwd()

def report_fixture_error(kind, error, frames):
    # Keep diagnostics outside the checkout and omit HTTP request headers.
    pathlib.Path(__file__).with_suffix(".error").write_text(
        "".join(traceback.format_exception(kind, error, frames))
    )


sys.excepthook = report_fixture_error


def emit(**message):
    print(json.dumps({"jsonrpc": "2.0", **message}), flush=True)


def rpc(method, params=None, rpc_id=None):
    frame = {"jsonrpc": "2.0", "method": method}
    if params is not None:
        frame["params"] = params
    if rpc_id is not None:
        frame["id"] = rpc_id
    assert mount is not None and mount["url"].startswith("http://127.0.0.1:")
    headers = {item["name"]: item["value"] for item in mount["headers"]}
    headers.update({"Content-Type": "application/json", "Accept": "application/json"})
    request = urllib.request.Request(mount["url"], json.dumps(frame).encode(), headers)
    with urllib.request.urlopen(request, timeout=8) as response:
        data = response.read()
    return json.loads(data) if data else None


def tool(name, **arguments):
    response = rpc("tools/call", {"name": name, "arguments": arguments}, 2)
    result = response["result"]
    assert json.loads(result["content"][0]["text"]) == result["structuredContent"]
    return result


def message(text):
    emit(method="session/update", params={"sessionId": "fixture-matter", "update": {
        "sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text},
    }})


for line in sys.stdin:
    frame = json.loads(line)
    method = frame.get("method")
    rpc_id = frame.get("id")
    params = frame.get("params", {})
    if method == "initialize":
        emit(id=rpc_id, result={"protocolVersion": 1, "agentInfo": {"version": "2.6.6"},
                               "agentCapabilities": {"mcpCapabilities": {"http": True}}})
    elif method == "session/new":
        assert pathlib.Path(params["cwd"]).resolve() == cwd
        # No writable MCP registration. This in-process test implements the
        # managed CLI wire client. The signed CLI is exercised separately.
        assert not params["mcpServers"]
        if "PEER_CLI_BIN" in os.environ:
            alias = pathlib.Path(os.environ["PEER_CLI_BIN"])
            assert alias.is_file() and alias.name == "peer"
            assert pathlib.Path(os.environ["PATH"].split(os.pathsep)[0]) == alias.parent
            mount = {"url": os.environ["PEER_CONTROL_MCP_ENDPOINT"],
                     "headers": [{"name": "Authorization",
                                  "value": "Bearer " + os.environ["PEER_CONTROL_MCP_TOKEN"]}]}
        emit(id=rpc_id, result={"sessionId": "fixture-matter"})
    elif method == "session/prompt":
        prompt = params["prompt"][0]["text"]
        resumed = "REPLY-422-canary" in prompt
        if "Resume Item 381" not in prompt and not resumed:
            # A known terminal with no delivery creates the failed source Run.
            emit(id=rpc_id, result={"stopReason": "end_turn"})
            continue
        assert "Continue from the stored Matter files." not in prompt
        assert ".peer-agent" not in prompt and "absolutePath" not in prompt
        assert "peer matter read --include-spec --json" in prompt
        projection = rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                 "clientInfo": {"name": "fixture", "version": "1.0"}}, 1)["result"]
        assert "matter_read" in projection["peerCommands"]
        rpc("notifications/initialized")
        assert not rpc("tools/list", {}, 3)["result"]["tools"]
        response = tool("matter_read", include_spec=True)
        assert not response.get("isError"), response
        read = response["structuredContent"]["output"]
        assert read["specNextOffset"] is None
        sha = hashlib.sha256(read["specContent"].encode()).hexdigest()
        assert sha == read["specArtifact"]["sha256"] and sha in prompt
        branch = subprocess.check_output(["git", "branch", "--show-current"], text=True).strip()
        assert re.fullmatch(r"PeerAgent/task/task-[0-9a-f]{16}", branch), branch
        assert read["latestRun"]["branch"] == branch
        if "commit before submission" not in prompt or read["activeRun"] is not None:
            assert "worktreePath" not in read["activeRun"]
        assert "worktreePath" not in read["latestRun"]
        withheld = tool("workspace_read", path="fixture-credential.txt")
        assert withheld["isError"] and withheld["structuredContent"]["error"] == "POST_HOOK_BLOCKED", withheld
        assert withheld["structuredContent"]["evidenceRef"].startswith("tool-result://mcp-")
        assert "SYNTHETIC_KEY_MATERIAL" not in json.dumps(withheld)
        if "blocked scenario" in prompt and not resumed:
            question = tool("matter_post", kind="question", blocking=True, operation_id="fixture-question",
                            body="Which expected behavior should the new work cover?")
            assert not question.get("isError"), question
            message(f"I am waiting for a reply on {branch}.")
        else:
            if resumed:
                pathlib.Path("reply-received.txt").write_text("REPLY-422-canary")
            pathlib.Path("handoff-canary.txt").write_text("Item 381 verified authoritative specification\n")
            subprocess.run(["git", "diff", "--check"], check=True, stdout=subprocess.DEVNULL)
            report = f"Verified the Matter handoff and edited the managed checkout on {branch}."
            paths = ["handoff-canary.txt"] + (["reply-received.txt"] if resumed else [])
            subprocess.run(["git", "add", *paths], check=True)
            subprocess.run(["git", "-c", "user.name=Fixture", "-c", "user.email=test@example.test",
                            "-c", "commit.gpgsign=false", "commit", "-m", "Unmerged canary"],
                           check=True, stdout=subprocess.DEVNULL)
            report += "\nGit diff checks passed."
            if "explicit scenario" in prompt:
                invalid = tool("matter_submit", operation_id="fixture-invalid-submit",
                               short_summary="Invalid fixture", report_body="invalid\u0007body")
                assert invalid["isError"] and invalid["structuredContent"]["error"] == "INVALID_INPUT", invalid
                result = tool("matter_submit", operation_id="fixture-submit", short_summary="Verified checkout",
                              report_body=report)
                assert not result.get("isError"), result
            message(report)
        emit(id=rpc_id, result={"stopReason": "end_turn"})
    elif rpc_id is not None:
        emit(id=rpc_id, result={})
