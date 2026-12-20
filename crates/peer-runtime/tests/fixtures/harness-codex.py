#!/usr/bin/python3
"""Offline JSON-RPC fixture. No user config, project files or inference."""
import json
import os
import sys

def read():
    return json.loads(sys.stdin.readline())

def send(message):
    print(json.dumps(message), flush=True)

def request(method):
    msg = read()
    assert msg["method"] == method
    return msg

def ack(msg, result):
    send({"id": msg["id"], "result": result})

def event(method, **params):
    send({"method": method, "params": {"threadId": "t", "turnId": "u", **params}})

assert sys.argv[1:] == ["app-server", "--stdio"]
assert not any("API_KEY" in k for k in os.environ)
ack(request("initialize"), {"userAgent": "fixture/1.0"})
request("initialized")
msg = read()
if msg["method"] == "model/list":
    assert msg["params"]["includeHidden"] is False and msg["params"]["cursor"] is None

    def model(slug, *efforts, hidden=False):
        return {"model": slug, "hidden": hidden, "supportedReasoningEfforts": [
            {"reasoningEffort": effort, "description": "fixture"} for effort in efforts
        ]}

    ack(msg, {"data": [model("codex-b", "xhigh", "high", "low", "medium"), model("hidden", hidden=True)], "nextCursor": "page-2"})
    msg = request("model/list")
    assert msg["params"]["cursor"] == "page-2"
    ack(msg, {"data": [model("codex-a", "low", "medium", "high", "max", "xhigh")], "extraField": "allowed"})
    sys.exit(0)

assert msg["method"] in ["thread/start", "thread/resume"]
assert msg["params"]["approvalPolicy"] == "on-request"
assert msg["params"]["approvalsReviewer"] == "user"
reviewer = "user"
if msg["method"] == "thread/resume":
    thread = msg["params"]["threadId"]
    assert msg["params"]["excludeTurns"] is True
    if thread == "gone":
        send({"id": msg["id"], "error": {"code": -32600, "message": "no rollout found for thread id gone"}})
        msg = request("thread/start")
        assert "threadId" not in msg["params"] and "excludeTurns" not in msg["params"]
        assert "model" not in msg["params"]
    elif thread == "error":
        send({"id": msg["id"], "error": {"code": -32600, "message": "thread directory unreadable"}})
        # A rejected resume without a missing-rollout receipt must not open a thread.
        sys.exit(0 if not sys.stdin.readline() else 1)
    elif thread == "wrong-reviewer":
        reviewer = "auto_review"
        assert msg["params"]["approvalsReviewer"] == "user"
    else:
        assert thread == "t"
assert msg["params"]["sandbox"] == "read-only"
ack(msg, {"thread": {"id": "wrong-reviewer" if reviewer != "user" else "t"}, "model": "fixture", "cwd": os.getcwd(),
          "sandbox": {"type": "readOnly"}, "approvalPolicy": "on-request", "approvalsReviewer": reviewer})
msg = request("turn/start")
mode = msg["params"]["input"][0]["text"]
if mode == "disconnect":
    sys.exit(0)
ack(msg, {"turn": {"id": "u"}})
if mode in ("unauthorized", "unauthorized-http"):
    assert "model" not in msg["params"] and "effort" not in msg["params"]
    info = "unauthorized" if mode == "unauthorized" else {"httpConnectionFailed": {"httpStatusCode": 401}}
    event("turn/completed", turn={"id": "u", "status": "failed", "error": {"message": "authentication failed", "codexErrorInfo": info}})
    sys.exit(0)
if mode.startswith("managed-"):
    path = "artifact.txt" if mode != "managed-escape" else os.path.join(os.getcwd(), "..", "escape.txt")
    proposal = {"id": "edit", "type": "fileChange", "changes":[{"path":path, "kind":{"type":"update"}, "diff":"-base\n+reviewed candidate\n"}]}
    event("item/started",item=proposal)
    send({"id":130,"method":"item/fileChange/requestApproval","params":{"threadId":"t","turnId":"u","itemId":"edit","startedAtMs":1}})
    decision=read()["result"]["decision"]
    assert (decision=="accept")==(mode=="managed-allow")
    if decision=="accept":
        with open(path, "w", encoding="utf-8") as artifact:
            artifact.write("reviewed candidate\n")
    event("item/completed",item=proposal)
    event("turn/completed",turn={"id":"u","status":"completed"})
    sys.exit(0)
ack(request("turn/steer"), {"turnId": "u"})
event("item/agentMessage/delta", itemId="i", delta="candidate")
event("item/reasoning/summaryTextDelta", itemId="other", turnId="previous", summaryIndex=0, delta="ignore stale")
event("item/reasoning/summaryTextDelta", itemId="reason", summaryIndex=2, delta="summary")
event("thread/tokenUsage/updated", tokenUsage={
    "last": {"inputTokens": 3, "cachedInputTokens": 2, "outputTokens": 1, "reasoningOutputTokens": 0, "totalTokens": 4},
    "total": {"inputTokens": 23, "cachedInputTokens": 12, "outputTokens": 11, "reasoningOutputTokens": 5, "totalTokens": 34},
    "modelContextWindow": 100000,
})
send({"method":"account/rateLimits/updated","params":{"rateLimits":{"primary":{"usedPercent":87}}}})
item = {"id":"i","type":"commandExecution","command":"pwd","cwd":os.getcwd()}
event("item/started", item=item)
params={"threadId":"t","turnId":"u","itemId":"i","startedAtMs":1,"command":"pwd","cwd":os.getcwd()}
for idx, cmd, expected in [(120,"pwd","accept"),(120,"pwd","decline"),(121,"altered","decline"),(122,"pwd","decline")]:
    send({"id":idx,"method":"item/commandExecution/requestApproval","params":{**params,"command":cmd}})
    answer=read()
    assert answer["id"]==idx and answer["result"]["decision"]==expected
event("item/commandExecution/outputDelta", itemId="i", delta="work")
event("item/completed", item=item)
ack(request("turn/interrupt"), {})
event("turn/completed", turn={"id":"u","status":"interrupted"})
