#!/usr/bin/python3
"""Invoke the actual Peer command hook and obey its decision in an owned fixture."""
import json
import os
import shlex
import subprocess
import sys
import time

def arg(key):
    return sys.argv[sys.argv.index(key)+1]

def send(data):
    print(json.dumps(data),flush=True)

def receive():
    return json.loads(sys.stdin.readline())

assert not any("API_KEY" in key for key in os.environ)
assert arg("--permission-mode")=="dontAsk" and arg("--tools")=="Read"
assert arg("--max-turns")=="1" and "--strict-mcp-config" in sys.argv
assert arg("--setting-sources")==""
session=arg("--resume" if "--resume" in sys.argv else "--session-id")
settings=json.loads(arg("--settings"))
helper=shlex.split(settings["hooks"]["PreToolUse"][0]["hooks"][0]["command"])
init=receive()
send({"type":"control_response","response":{"subtype":"success","request_id":init["request_id"]}})
msg=receive()
mode=msg["message"]["content"]
if mode=="disconnect":
    sys.exit(0)
if mode=="cancel":
    receive()
    sys.exit(0)
args={"file_path":os.path.join(os.getcwd(),"approved.txt")}
block={"type":"tool_use","id":"read1","name":"Read","input":args}
send({"type":"assistant","session_id":session,"message":{"id":"msg-fixture","content":[block]}})
def run(arguments):
    event={"hook_event_name":"PreToolUse","session_id":session,"cwd":os.getcwd(),"tool_use_id":"read1","tool_name":"Read","tool_input":arguments}
    p=subprocess.run(helper,input=json.dumps(event),text=True,capture_output=True,timeout=5,check=True)
    return json.loads(p.stdout)["hookSpecificOutput"]["permissionDecision"]

if mode=="expired":
    time.sleep(2.15)
allowed=run({"file_path":"altered"} if mode=="altered" else args)
if allowed=="allow":
    with open(args["file_path"],encoding="utf-8") as file:
        content=file.read()
else:
    content="denied"
replay=run(args)
assert replay=="deny"
send({"type":"result","subtype":"success","session_id":session,"result":content,"usage":{"input_tokens":3,"output_tokens":1}})
