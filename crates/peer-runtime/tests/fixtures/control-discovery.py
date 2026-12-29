# Shared by the inline ACP, Codex and Claude offline peers. Exercise the real
# authenticated handshake before accepting user input, including on resume.
import json, os, sys


def discover_control(servers, *, cli=False):
    if not servers:
        return
    import urllib.request
    global control_connection
    [server] = servers
    assert server["url"].startswith("http://127.0.0.1:")
    if "headers" in server and isinstance(server["headers"], list):
        headers = {h["name"]: h["value"] for h in server["headers"]}
    else:
        headers = {"Authorization": "Bearer " + os.environ["PEER_CONTROL_MCP_TOKEN"]}
    headers["Content-Type"] = "application/json"
    client = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    control_connection = (client, server["url"], headers)
    for method in ("initialize", "notifications/initialized", "tools/list"):
        params = {"protocolVersion": "2025-06-18"} if method == "initialize" else {}
        payload = dict(jsonrpc="2.0", method=method, params=params)
        if method != "notifications/initialized":
            payload["id"] = 1
        req = urllib.request.Request(server["url"], json.dumps(payload).encode(), headers)
        with client.open(req, timeout=3) as response:
            if cli and method == "initialize":
                assert "matter_read" in json.load(response)["result"]["peerCommands"]
            if method == "tools/list":
                tools = json.load(response)["result"]["tools"]
                if cli:
                    assert tools == []
                else:
                    assert tools


if "--mcp-config" in sys.argv:
    config = json.loads(sys.argv[sys.argv.index("--mcp-config") + 1])
    discover_control([config["mcpServers"]["peer_control"]])
for arg in sys.argv:
    if arg.startswith("mcp_servers.peer_control.url="):
        discover_control([{"url": json.loads(arg.split("=", 1)[1])}])

def read_bound_spec(prompt):
    if '"$PEER_CLI_BIN" matter read --include-spec' in prompt:
        # In-process fixtures use the test executable as an alias. Exercise
        # the same scoped server and digest check without spawning libtest.
        discover_control([{"url": os.environ["PEER_CONTROL_MCP_ENDPOINT"]}], cli=True)
    elif "First call matter_read" not in prompt:
        return ""
    import hashlib
    import urllib.request
    client, url, headers = control_connection
    spec = ""
    offset = 0
    for turn in range(128):
        args = dict(include_spec=True, spec_offset=offset)
        params = dict(name="matter_read", arguments=args)
        payload = dict(jsonrpc="2.0", id=turn + 2, method="tools/call", params=params)
        req = urllib.request.Request(url, json.dumps(payload).encode(), headers)
        with client.open(req, timeout=8) as response:
            out = json.load(response)["result"]["structuredContent"]["output"]
        spec += out["specContent"]
        offset = out["specNextOffset"]
        if offset is None:
            digest = hashlib.sha256(spec.encode()).hexdigest()
            assert digest == out["specArtifact"]["sha256"] and digest in prompt
            return spec
    raise RuntimeError("incomplete specification")
