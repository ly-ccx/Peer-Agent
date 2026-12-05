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
assert msg["method"] in ["thread/start", "thread/resume"]
assert msg["params"]["sandbox"] == "read-only"
ack(msg, {"thread": {"id": "t"}, "model": "fixture", "cwd": os.getcwd(), "sandbox":{"type":"readOnly"}})
msg = request("turn/start")
mode = msg["params"]["input"][0]["text"]
if mode == "disconnect":
    sys.exit(0)
ack(msg, {"turn": {"id": "u"}})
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
event("thread/tokenUsage/updated", tokenUsage={"total":{"inputTokens":3,"outputTokens":1}})
send({"method":"account/rateLimits/updated","params":{"rateLimits":{"primary":{"usedPercent":87}}}})
item = {"id":"i","type":"commandExecution","command":"pwd","cwd":os.getcwd()}
event("item/started", item=item)
params={"threadId":"t","turnId":"u","itemId":"i","startedAtMs":1,"command":"pwd","cwd":os.getcwd()}
for idx, cmd, expected in [(120,"pwd","accept"),(120,"pwd","decline"),(121,"altered","decline"),(122,"pwd","decline")]:
    send({"id":idx,"method":"item/commandExecution/requestApproval","params":{**params,"command":cmd}})
    answer=read()
    assert answer["id"]==idx and answer["result"]["decision"]==expected
event("item/completed", item=item)
ack(request("turn/interrupt"), {})
event("turn/completed", turn={"id":"u","status":"interrupted"})
