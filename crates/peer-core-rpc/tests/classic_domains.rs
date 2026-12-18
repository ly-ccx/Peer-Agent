use peer_core_rpc::{CoreServerConfig, PROTOCOL_VERSION, ResolvedTurnModel, serve_io};
use peer_runtime::{
    CancellationToken,
    model::{
        ModelConfig, NativeModel,
        wire::{ChatDialect, GenerationOptions, Wire},
    },
};
use peer_store::ToolArtifactStore;
use serde_json::{Value, json};
use std::{fs, path::Path, sync::Arc, time::Duration};
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, DuplexStream},
    net::TcpListener,
    sync::Mutex,
};

struct DomainTestClient {
    reader: BufReader<tokio::io::ReadHalf<DuplexStream>>,
    writer: tokio::io::WriteHalf<DuplexStream>,
    next_id: u64,
}

impl DomainTestClient {
    async fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let mut line = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .expect("serialize request");
        line.push(b'\n');
        self.writer.write_all(&line).await.expect("write line");
        self.writer.flush().await.expect("flush line");

        loop {
            let mut raw = String::new();
            let n = self.reader.read_line(&mut raw).await.expect("read line");
            assert!(n > 0, "unexpected EOF waiting for reply to {method}");
            let msg: Value = serde_json::from_str(&raw).expect("parse rpc frame");
            if msg.get("id").and_then(Value::as_u64) == Some(id) && msg.get("method").is_none() {
                return msg;
            }
        }
    }
}

async fn spawn_server(
    data_home: &Path,
    model_loader: Option<peer_core_rpc::ModelLoader>,
) -> (
    DomainTestClient,
    CancellationToken,
    tokio::task::JoinHandle<std::io::Result<()>>,
) {
    let (client_stream, server_stream) = tokio::io::duplex(512 * 1024);
    let (server_read, server_write) = tokio::io::split(server_stream);
    let (client_read, client_write) = tokio::io::split(client_stream);
    let shutdown = CancellationToken::new();
    let config = CoreServerConfig {
        reverse_request_timeout: Duration::from_secs(5),
        model_loader,
        ..CoreServerConfig::new("0.1.0-test", data_home.to_path_buf())
    };
    let handle = tokio::spawn(serve_io(
        server_read,
        server_write,
        config,
        shutdown.clone(),
    ));
    let mut client = DomainTestClient {
        reader: BufReader::new(client_read),
        writer: client_write,
        next_id: 1,
    };
    let init = client
        .call(
            "core.initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "client": { "name": "domain-test", "version": "0.1.0" },
            }),
        )
        .await;
    assert!(init["error"].is_null(), "init failed: {init}");
    (client, shutdown, handle)
}

async fn read_http_request(socket: &mut tokio::net::TcpStream) -> String {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        let n = socket.read(&mut tmp).await.unwrap_or(0);
        if n == 0 {
            return String::from_utf8_lossy(&buf).into_owned();
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let headers = String::from_utf8_lossy(&buf[..header_end]).to_ascii_lowercase();
    let content_len = headers
        .lines()
        .find_map(|line| {
            line.strip_prefix("content-length:")
                .and_then(|v| v.trim().parse::<usize>().ok())
        })
        .unwrap_or(0);
    while buf.len() < header_end + content_len {
        let n = socket.read(&mut tmp).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    String::from_utf8_lossy(&buf).into_owned()
}

#[tokio::test]
async fn classic_conversations_lifecycle_windowing_and_cascade_delete() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let ws = temp.path().join("workspace");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws).unwrap();

    let (mut client, _shutdown, server_handle) = spawn_server(&home, None).await;

    let c1 = client
        .call(
            "classic.conversations.create",
            json!({ "title": "", "workspacePath": ws.to_string_lossy(), "mode": "plan", "fastMode": true }),
        )
        .await["result"]
        .clone();
    let c1_id = c1["id"].as_str().unwrap().to_owned();
    assert_eq!(c1["mode"], "plan");
    assert_eq!(c1["fastMode"], true);

    let c2 = client
        .call(
            "classic.conversations.create",
            json!({ "title": "Old Archive Target", "workspacePath": ws.to_string_lossy(), "mode": "chat" }),
        )
        .await["result"]
        .clone();
    let c2_id = c2["id"].as_str().unwrap().to_owned();

    let appended = client
        .call(
            "classic.conversations.appendMessage",
            json!({
                "id": c1_id,
                "message": { "id": "m-user-1", "role": "user", "content": "Inspect deployment scripts" }
            }),
        )
        .await["result"]
        .clone();
    assert!(appended.get("messages").is_none());
    assert_eq!(appended["messageCount"], 1);
    assert_eq!(appended["title"], "Inspect deployme…");

    let _ = client
        .call(
            "classic.conversations.appendMessage",
            json!({
                "id": c1_id,
                "message": { "id": "m-assistant-1", "role": "assistant", "content": "Draft" }
            }),
        )
        .await;

    let updated_last = client
        .call(
            "classic.conversations.updateLastMessage",
            json!({ "id": c1_id, "content": "Updated reply" }),
        )
        .await["result"]
        .clone();
    assert_eq!(updated_last["messages"][1]["content"], "Updated reply");

    let page = client
        .call(
            "classic.conversations.get",
            json!({ "id": c1_id, "limit": 1 }),
        )
        .await["result"]
        .clone();
    assert_eq!(page["window"].as_array().unwrap().len(), 1);
    assert_eq!(page["window"][0]["id"], "m-assistant-1");
    assert_eq!(page["hasMore"], true);

    let older_page = client
        .call(
            "classic.conversations.get",
            json!({ "id": c1_id, "limit": 1, "before": page["cursor"] }),
        )
        .await["result"]
        .clone();
    assert_eq!(older_page["window"][0]["id"], "m-user-1");

    // Empty replace refused without allowEmpty
    let replace_err = client
        .call(
            "classic.conversations.replaceMessages",
            json!({ "id": c1_id, "messages": [], "allowEmpty": false }),
        )
        .await;
    assert!(replace_err["error"].is_object());

    let replace_ok = client
        .call(
            "classic.conversations.replaceMessages",
            json!({ "id": c1_id, "messages": [{ "id": "m-only", "role": "user", "content": "Compact" }] }),
        )
        .await["result"]
        .clone();
    assert_eq!(replace_ok["messageCount"], 1);

    let _ = client
        .call(
            "classic.conversations.updateTitle",
            json!({ "id": c1_id, "title": "Renamed Topic", "source": "manual" }),
        )
        .await;
    let _ = client
        .call(
            "classic.conversations.updateMode",
            json!({ "id": c1_id, "mode": "goal" }),
        )
        .await;
    let _ = client
        .call(
            "classic.conversations.updateFastMode",
            json!({ "id": c1_id, "fastMode": false }),
        )
        .await;
    let _ = client
        .call(
            "classic.conversations.updatePreferredExecutionIsolation",
            json!({ "id": c1_id, "preferredExecutionIsolation": "worktree" }),
        )
        .await;
    let me = client
        .call(
            "classic.conversations.updateModelEffort",
            json!({ "id": c1_id, "modelProviderId": "prov::m1", "effort": "high" }),
        )
        .await["result"]
        .clone();
    assert_eq!(me["modelProviderId"], "prov::m1");
    assert_eq!(me["effort"], "high");

    // Omitting modelProviderId keeps prov::m1
    let me2 = client
        .call(
            "classic.conversations.updateModelEffort",
            json!({ "id": c1_id, "effort": "low" }),
        )
        .await["result"]
        .clone();
    assert_eq!(me2["modelProviderId"], "prov::m1");
    assert_eq!(me2["effort"], "low");

    let search = client
        .call(
            "classic.conversations.search",
            json!({ "query": "renamed" }),
        )
        .await["result"]
        .clone();
    assert_eq!(search.as_array().unwrap().len(), 1);
    assert_eq!(search[0]["id"], c1_id);

    let _ = client
        .call("classic.conversations.pin", json!({ "id": c1_id }))
        .await;
    let _ = client
        .call(
            "classic.conversations.reorderPinned",
            json!({ "ids": [c1_id] }),
        )
        .await;
    let _ = client
        .call("classic.conversations.unpin", json!({ "id": c1_id }))
        .await;

    let paginated = client
        .call(
            "classic.conversations.list",
            json!({ "workspacePath": ws.to_string_lossy(), "limit": 1, "paginated": true }),
        )
        .await["result"]
        .clone();
    assert_eq!(paginated["total"], 2);
    assert_eq!(paginated["hasMore"], true);

    let archived = client
        .call("classic.conversations.archive", json!({ "id": c2_id }))
        .await["result"]
        .clone();
    assert_eq!(archived["status"], "archived");
    let restored = client
        .call("classic.conversations.restore", json!({ "id": c2_id }))
        .await["result"]
        .clone();
    assert_eq!(restored["status"], "active");

    let auto_arc = client
        .call(
            "classic.conversations.autoArchive",
            json!({ "before": "2099-01-01T00:00:00Z", "excludeIds": [c1_id] }),
        )
        .await["result"]
        .clone();
    assert_eq!(auto_arc["archivedCount"], 1);
    assert_eq!(auto_arc["archivedIds"], json!([c2_id]));

    let usage = client
        .call(
            "classic.conversations.addUsage",
            json!({ "id": c1_id, "usage": { "inputTokens": 42, "outputTokens": 8 } }),
        )
        .await["result"]
        .clone();
    assert_eq!(usage["inputTokens"], 42);

    // Seed goal plan & tool artifact under c1_id, then verify delete cascades and cleans up
    let plan_id = "plan-cascade-1";
    fs::create_dir_all(home.join("goal-plans")).unwrap();
    fs::write(
        home.join("goal-plans/index.jsonl"),
        format!(
            "{}\n",
            json!({
                "planId": plan_id,
                "conversationId": c1_id,
                "status": "completed",
                "title": "Cascaded goal",
            })
        ),
    )
    .unwrap();
    let plan_path = home.join("goal-plans").join(format!("{plan_id}.json"));
    fs::write(
        &plan_path,
        serde_json::to_vec(&json!({
            "planId": plan_id,
            "conversationId": c1_id,
            "status": "completed",
            "title": "Cascaded goal",
            "runner": { "status": "completed" },
        }))
        .unwrap(),
    )
    .unwrap();
    let artifact_ref = ToolArtifactStore::new(&home)
        .publish_utf8(&c1_id, "large output", &|| false)
        .unwrap();
    let artifact_path = ToolArtifactStore::new(&home)
        .path(&c1_id, &artifact_ref)
        .unwrap();
    assert!(artifact_path.exists());

    let remaining = client
        .call("classic.conversations.delete", json!({ "id": c1_id }))
        .await["result"]
        .clone();
    assert_eq!(remaining.as_array().unwrap().len(), 1);
    assert_eq!(remaining[0]["id"], c2_id);
    assert!(!artifact_path.exists());
    assert!(!plan_path.exists());

    let _ = client.call("core.shutdown", json!({})).await;
    server_handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn classic_usage_skills_mcp_and_llm_domains_roundtrip() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let ws = temp.path().join("workspace");
    let borrow = temp.path().join("borrow");
    fs::create_dir_all(home.join("usage")).unwrap();
    fs::create_dir_all(ws.join("skills/ws-skill")).unwrap();
    fs::create_dir_all(home.join("skills/global-skill")).unwrap();
    fs::create_dir_all(borrow.join("borrow-skill")).unwrap();

    // 1. Seed Usage request log + provider pricing/label
    fs::write(
        home.join("llm-providers.json"),
        serde_json::to_vec(&json!({
            "version": 2,
            "channels": [{
                "id": "prov-1",
                "groupId": "prov-1",
                "name": "OpenAI",
                "authMethod": "api_key",
                "apiKeyConfigured": true,
                "enabled": true
            }],
            "models": [{
                "id": "prov-1::gpt-5",
                "groupId": "prov-1",
                "model": "gpt-5",
                "modelLabel": "GPT 5 Pro",
                "reasoningEffortLevels": ["xhigh", "high", "off", "default", "low"],
                "enabled": true
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        home.join("usage/requests.jsonl"),
        format!(
            "{}\n{}\n",
            json!({
                "id": "u1",
                "at": "2026-11-21T02:00:00Z",
                "conversationId": "conv-u",
                "modelProviderId": "prov-1::gpt-5",
                "model": "gpt-5",
                "providerName": "OpenAI",
                "inputTokens": 100,
                "outputTokens": 20,
                "cacheReadTokens": 0,
                "cacheWriteTokens": 0,
                "estimatedCostUsd": 0.02,
                "pricingSource": "manual"
            }),
            json!({
                "id": "u2",
                "at": "2026-11-21T02:01:00Z",
                "conversationId": "conv-u",
                "modelProviderId": "prov-1::gpt-5",
                "model": "gpt-5",
                "providerName": "OpenAI",
                "inputTokens": 50,
                "outputTokens": 10,
                "cacheReadTokens": 150,
                "cacheWriteTokens": 0,
                "estimatedCostUsd": 0.01,
                "pricingSource": "manual"
            }),
        ),
    )
    .unwrap();

    // 2. Seed Skills
    fs::write(
        home.join("skills/global-skill/SKILL.md"),
        "---\ndescription: Global helper skill\n---\nGlobal body\n",
    )
    .unwrap();
    fs::write(
        ws.join("skills/ws-skill/SKILL.md"),
        "---\ndescription: Workspace helper skill\n---\nWorkspace body\n",
    )
    .unwrap();
    fs::write(
        borrow.join("borrow-skill/SKILL.md"),
        "---\ndescription: Borrowed helper skill\n---\nBorrowed body\n",
    )
    .unwrap();

    // 3. Seed redacted MCP credential (sha256("mcp-cred:demo") precomputed)
    let cred_ref = "mcp-cred:demo";
    let vault_key = format!(
        "mcp/843e2c2ce99608efcd48c7739f727f417f50c243bcf0c4a25df62bbc573d44aa/{}",
        uuid::Uuid::new_v4()
    );
    fs::write(
        home.join("mcp-credentials.json"),
        serde_json::to_vec(&json!({
            "version": 2,
            "credentials": [{
                "id": "demo",
                "credentialRef": cred_ref,
                "kind": "http_bearer",
                "target": "header",
                "label": "Demo Bearer",
                "vaultKey": vault_key,
                "lastFour": "abcd",
                "createdAt": "2026-11-21T00:00:00Z",
                "updatedAt": "2026-11-21T00:00:00Z",
                "storage": "vault"
            }]
        }))
        .unwrap(),
    )
    .unwrap();

    // 4. Mock OpenAI SSE server for classic.llm.complete
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let endpoint = format!("http://{addr}/v1/chat/completions");
    let bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let bodies_ref = Arc::clone(&bodies);
    let mock_http = tokio::spawn(async move {
        if let Ok((mut socket, _)) = listener.accept().await {
            let req = read_http_request(&mut socket).await;
            if let Some((_, body)) = req.split_once("\r\n\r\n")
                && let Ok(parsed) = serde_json::from_str::<Value>(body)
            {
                bodies_ref.lock().await.push(parsed);
            }
            let sse = [
                format!(
                    "data: {}\n\n",
                    json!({ "id": "c1", "choices": [{ "index": 0, "delta": { "role": "assistant", "content": "One-shot ok" }, "finish_reason": null }] })
                ),
                format!(
                    "data: {}\n\n",
                    json!({ "id": "c1", "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }] })
                ),
                "data: [DONE]\n\n".to_owned(),
            ]
            .join("");
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                sse.len(),
                sse
            );
            let _ = socket.write_all(resp.as_bytes()).await;
        }
    });

    let endpoint_for_loader = endpoint.clone();
    let loader: peer_core_rpc::ModelLoader = Arc::new(move |_, _, _, _, _| {
        let ep = endpoint_for_loader.clone();
        Box::pin(async move {
            let generation = GenerationOptions {
                chat_dialect: ChatDialect::Environment,
                ..Default::default()
            };
            let model = NativeModel::new(
                ModelConfig {
                    endpoint: ep,
                    model: "gpt-5".into(),
                    provider: "mock-openai".into(),
                    wire: Wire::Chat,
                    generation,
                },
                None,
                Duration::from_secs(10),
            )
            .unwrap();
            Ok(ResolvedTurnModel {
                provider_id: "prov-1::gpt-5".into(),
                effort: "default".into(),
                model,
            })
        })
    });

    let (mut client, _shutdown, server_handle) = spawn_server(&home, Some(loader)).await;

    // Usage checks
    let stats = client.call("classic.usage.stats", json!({})).await["result"].clone();
    assert_eq!(stats["notes"]["scope"], "request_snapshot");
    assert_eq!(stats["byModel"][0]["label"], "GPT 5 Pro");

    let daily = client
        .call(
            "classic.usage.daily",
            json!({ "range": "7d", "now": "2026-11-21T03:00:00Z", "localOffsetMinutes": 0 }),
        )
        .await["result"]
        .clone();
    assert_eq!(daily["totals"]["activeDayCount"], 1);

    let day = client
        .call(
            "classic.usage.day",
            json!({ "date": "2026-11-21", "now": "2026-11-21T03:00:00Z", "localOffsetMinutes": 0 }),
        )
        .await["result"]
        .clone();
    assert_eq!(day["hours"][2]["requestCount"], 2);

    let snapshot = client
        .call("usage.snapshot", json!({"schemaVersion":1}))
        .await["result"]
        .clone();
    assert_eq!(snapshot["schemaVersion"], 1);
    let totals = &snapshot["l1"]["page"]["totals"];
    assert_eq!(
        totals["providerRequestCount"],
        day["hours"][2]["requestCount"]
    );
    assert_eq!(totals["inputTokens"], 150);
    assert_eq!(totals["outputTokens"], 30);
    assert_eq!(totals["unknownRequestCounts"], 0);
    assert!(snapshot.get("daily").is_none());
    assert!(snapshot.get("activity").is_none());
    let projection = client
        .call(
            "usage.snapshot",
            json!({
                "includeDaily":true, "includeActivity":true, "timezone":"UTC",
                "filters":{"runtimeKind":"peer","from":"2026-11-21T00:00:00Z","until":"2026-11-22T00:00:00Z","limit":1}
            }),
        )
        .await;
    let buckets = projection["result"]["daily"].as_array().unwrap();
    assert_eq!(buckets.len(), 1);
    assert_eq!(buckets[0]["date"], "2026-11-21");
    assert_eq!(buckets[0]["bySource"]["peer"]["inputTokens"], 150);
    assert_eq!(buckets[0]["bySource"]["peer"]["observations"], 2);
    let result = &projection["result"];
    assert_eq!(result["l1"]["page"]["rows"].as_array().unwrap().len(), 1);
    let activity = &result["activity"];
    assert_eq!(activity["totals"]["observations"], 2);
    assert_eq!(activity["totals"]["inputTokens"], 150);
    assert_eq!(
        activity["trend"][0]["inputTokens"],
        activity["totals"]["inputTokens"]
    );
    assert_eq!(activity["byRuntime"][0]["key"], "peer");
    assert_eq!(
        activity["byRuntime"][0]["inputTokens"],
        activity["totals"]["inputTokens"]
    );
    assert_eq!(
        activity["byModel"][0]["inputTokens"],
        activity["totals"]["inputTokens"]
    );
    let catalog = client.call("runtime.list", json!({})).await;
    assert_eq!(
        catalog["result"]["kinds"],
        json!(["peer", "codex", "claude_code"])
    );
    let native = client.call("runtime.probe", json!({"kind":"peer"})).await;
    assert_eq!(native["result"]["capabilities"]["supportsDirectChat"], true);
    assert_eq!(
        native["result"]["capabilities"]["efforts"],
        json!(["off", "low", "default", "high", "xhigh"])
    );
    assert_eq!(native["result"]["admitted"], true);
    let reserved = client.call("runtime.probe", json!({"kind":"acp"})).await;
    assert_eq!(reserved["result"]["admitted"], false);
    assert_eq!(reserved["result"]["admissionCode"], "runtime_kind_reserved");

    let cache = client.call("classic.usage.cacheHitRate", json!({})).await["result"].clone();
    assert_eq!(cache["byForm"]["first"]["count"], 1);
    assert_eq!(cache["byForm"]["steady"]["count"], 1);

    // Skills checks
    let skills = client
        .call(
            "classic.skills.list",
            json!({ "activeWorkspace": ws.to_string_lossy() }),
        )
        .await["result"]
        .clone();
    assert_eq!(skills.as_array().unwrap().len(), 2);

    let disabled_skills = client
        .call(
            "classic.skills.disable",
            json!({ "skillId": "ws-skill", "activeWorkspace": ws.to_string_lossy() }),
        )
        .await["result"]
        .clone();
    assert_eq!(
        disabled_skills
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["skillId"] == "ws-skill")
            .unwrap()["enabled"],
        false
    );

    let avail = client
        .call(
            "classic.skills.listAvailable",
            json!({ "sourceRoots": [borrow.to_string_lossy()] }),
        )
        .await["result"]
        .clone();
    assert_eq!(avail[0]["skillId"], "borrow-skill");

    let linked = client
        .call(
            "classic.skills.link",
            json!({ "skillId": "borrow-skill", "sourceRoots": [borrow.to_string_lossy()] }),
        )
        .await["result"]
        .clone();
    assert_eq!(linked["ok"], true);

    let detail = client
        .call(
            "classic.skills.getDetail",
            json!({ "skillId": "borrow-skill", "activeWorkspace": ws.to_string_lossy() }),
        )
        .await["result"]
        .clone();
    assert_eq!(detail["instructions"], "Borrowed body\n");

    let unlinked = client
        .call(
            "classic.skills.unlink",
            json!({ "skillId": "borrow-skill" }),
        )
        .await["result"]
        .clone();
    assert_eq!(unlinked["ok"], true);

    let uninstall_ws = client
        .call(
            "classic.skills.uninstall",
            json!({ "skillId": "ws-skill", "activeWorkspace": ws.to_string_lossy() }),
        )
        .await["result"]
        .clone();
    assert_eq!(uninstall_ws["error"], "workspace-skill-not-uninstallable");

    // MCP checks
    let mcp_added = client
        .call(
            "classic.mcp.upsertServer",
            json!({
                "displayName": "Test MCP",
                "url": "https://example.invalid/mcp",
                "headers": { "Authorization": "Bearer secret" },
                "auth": { "mode": "http_bearer", "credentialRef": "demo" },
                "tools": [{ "name": "ping", "description": "Ping" }]
            }),
        )
        .await["result"]
        .clone();
    let mcp_id = mcp_added["id"].as_str().unwrap().to_owned();
    assert!(mcp_added.get("headers").is_none());

    let mcp_creds = client.call("classic.mcp.listCredentials", json!({})).await["result"].clone();
    assert_eq!(mcp_creds[0]["credentialRef"], "mcp-cred:demo");
    assert!(mcp_creds[0].get("vaultKey").is_none());

    let mcp_caps = client.call("classic.mcp.listCapabilities", json!({})).await["result"].clone();
    assert_eq!(mcp_caps.as_array().unwrap().len(), 1);

    let _ = client
        .call(
            "classic.mcp.setToolVisibility",
            json!({ "serverId": mcp_id, "toolName": "ping", "visible": false }),
        )
        .await;
    let caps_hidden =
        client.call("classic.mcp.listCapabilities", json!({})).await["result"].clone();
    assert_eq!(caps_hidden, json!([]));

    let mcp_removed = client
        .call("classic.mcp.uninstall", json!({ "serverId": mcp_id }))
        .await["result"]
        .clone();
    assert_eq!(mcp_removed["servers"], json!([]));
    assert_eq!(mcp_removed["boundCredentialRef"], "mcp-cred:demo");

    // LLM catalog & completion checks
    let catalog = client.call("classic.llm.catalog", json!({})).await["result"].clone();
    assert_eq!(catalog.as_array().unwrap().len(), 1);
    assert_eq!(catalog[0]["modelId"], "gpt-5");

    let empty_complete = client
        .call("classic.llm.complete", json!({ "prompt": "   " }))
        .await["result"]
        .clone();
    assert_eq!(empty_complete["success"], false);

    let complete = client
        .call(
            "classic.llm.complete",
            json!({ "id": "prov-1::gpt-5", "prompt": "Say hello", "maxTokens": 120 }),
        )
        .await["result"]
        .clone();
    assert_eq!(complete["success"], true);
    assert_eq!(complete["text"], "One-shot ok");
    assert_eq!(bodies.lock().await.len(), 1);

    let _ = client.call("core.shutdown", json!({})).await;
    server_handle.await.unwrap().unwrap();
    let _ = mock_http.await;
}

#[tokio::test]
async fn channel_budget_write_is_immediately_observable_and_revision_fenced() {
    let home = tempfile::tempdir().unwrap();
    fs::write(
        home.path().join("llm-providers.json"),
        json!({"version":2,"models":[],"channels":[
            {"id":"gemini","authMethod":"api_key","channelId":"google-ai"}
        ]})
        .to_string(),
    )
    .unwrap();
    let (mut client, shutdown, handle) = spawn_server(home.path(), None).await;
    let params = json!({"groupId":"gemini"});
    let get = "classic.usage.channelBudget";
    let save = "classic.usage.saveChannelBudget";
    let initial = client.call(get, params.clone()).await;
    let initial = &initial["result"];
    assert!(initial["localBudget"].is_null());
    let update = json!({"groupId":"gemini","revision":initial["revision"],
        "config":{"monthlyLimitUsd":"00200.000","policy":"warn_only"}});
    let receipt = client.call(save, update.clone()).await;
    assert!(receipt["error"].is_null(), "{receipt}");
    let current = client.call(get, params.clone()).await;
    let current = &current["result"];
    assert_eq!(current["revision"], receipt["result"]["revision"]);
    assert_eq!(current["localBudget"]["effectiveLimitUsd"], "200");
    assert_eq!(
        current["localBudget"]["resetTimezone"],
        "America/Los_Angeles"
    );

    let stale = client.call(save, update).await;
    assert_eq!(stale["error"]["message"], "BACKGROUND_VERSION_CHANGED");
    for config in [
        json!({"monthlyLimitUsd":"-1"}),
        json!({"anchor":{"periodKey":"2099-01","amountUsd":"1","capturedAtUtc":"2099-01-01T10:00:00Z","source":"manual"}}),
    ] {
        let invalid = client
            .call(
                save,
                json!({"groupId":"gemini","revision":current["revision"],"config":config}),
            )
            .await;
        assert!(invalid["error"].is_object(), "{invalid}");
    }
    let calibrated = client.call(save, json!({"groupId":"gemini","revision":current["revision"],
        "config":{"monthlyLimitUsd":"200","anchor":{"periodKey":current["periodKey"],
            "amountUsd":"102.58","capturedAtUtc":current["localBudget"]["windowStartUtc"],"source":"manual"}}})).await;
    assert!(calibrated["error"].is_null(), "{calibrated}");
    let anchored = client.call(get, params).await;
    assert_eq!(
        anchored["result"]["localBudget"]["estimatedSpendUsd"],
        "102.58"
    );
    assert_eq!(
        anchored["result"]["localBudget"]["sourceKind"],
        "manual_anchor_plus_local"
    );
    shutdown.cancel();
    handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn runtime_instances_rpc_enforces_cas_and_preserves_read_only_discovery() {
    let data = tempfile::tempdir().unwrap();
    let (mut client, shutdown, handle) = spawn_server(data.path(), None).await;
    let catalog = client.call("runtime.manifests.list", json!({})).await;
    let manifests = catalog["result"]["manifests"].as_array().unwrap();
    assert_eq!(
        manifests.len(),
        peer_runtime::manifest::ManifestCatalog::list().len()
    );
    assert!(
        manifests
            .iter()
            .any(|row| row["id"] == "github_copilot_cli")
    );
    let initial = client.call("runtime.instances.list", json!({})).await;
    assert_eq!(initial["result"]["revision"], 0);
    assert_eq!(initial["result"]["defaultInstanceId"], "peer-builtin");
    assert_eq!(initial["result"]["instances"].as_array().unwrap().len(), 1);
    assert!(!data.path().join("runtime-instances.json").exists());
    let peer = client
        .call(
            "runtime.instances.probe",
            json!({"instanceId":"peer-builtin"}),
        )
        .await;
    assert_eq!(peer["result"]["probes"][0]["transport"], "peer_native");
    assert_eq!(peer["result"]["probes"][0]["admitted"], true);
    let bad_query = client
        .call(
            "runtime.instances.probe",
            json!({"instanceId":"peer-builtin","all":true}),
        )
        .await;
    assert_eq!(bad_query["error"]["code"], -32602);
    let instance = json!({"instanceId":"codex-work","manifestId":"codex","authMode":"byos","displayName":"Work","enabled":false});
    let mut secret = instance.clone();
    secret["apiKey"] = json!("synthetic-value");
    let error = client
        .call(
            "runtime.instances.upsert",
            json!({"expectedRevision":0,"instance":secret}),
        )
        .await;
    assert_eq!(error["error"]["code"], -32602);
    assert!(!error.to_string().contains("synthetic-value"));
    let stored = client
        .call(
            "runtime.instances.upsert",
            json!({"expectedRevision":0,"instance":instance}),
        )
        .await;
    assert_eq!(stored["result"]["revision"], 1);
    assert_eq!(stored["result"]["instance"]["idleReleaseMinutes"], 60);
    let conflict = client
        .call(
            "runtime.instances.delete",
            json!({"instanceId":"codex-work","expectedRevision":0}),
        )
        .await;
    assert_eq!(
        conflict["error"]["message"],
        "RUNTIME_INSTANCE_REVISION_CONFLICT"
    );
    assert_eq!(conflict["error"]["data"]["currentRevision"], 1);
    let disabled = client
        .call(
            "runtime.instances.setDefault",
            json!({"instanceId":"codex-work","expectedRevision":1}),
        )
        .await;
    assert_eq!(disabled["error"]["message"], "RUNTIME_INSTANCE_DISABLED");
    let status = client
        .call(
            "runtime.instances.probe",
            json!({"instanceId":"codex-work"}),
        )
        .await;
    assert_eq!(
        status["result"]["probes"][0]["admissionCode"],
        "runtime_instance_disabled"
    );
    let deleted = client
        .call(
            "runtime.instances.delete",
            json!({"instanceId":"codex-work","expectedRevision":1}),
        )
        .await;
    assert_eq!(deleted["result"]["revision"], 2);
    assert_eq!(deleted["result"]["defaultInstanceId"], "peer-builtin");
    shutdown.cancel();
    handle.await.unwrap().unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn runtime_probe_uses_the_selected_executable_account_directory_and_args() {
    use std::os::unix::fs::PermissionsExt;
    let data = tempfile::tempdir().unwrap();
    let account = data.path().join("work-account");
    fs::create_dir(&account).unwrap();
    fs::write(account.join("fixture"), b"marker").unwrap();
    let codex = data.path().join("codex-fixture");
    // The fixture checks the selected account while the probe's HOME and cwd
    // remain temporary. Its deliberate lack of a handshake blocks admission.
    fs::write(
        &codex,
        br#"#!/bin/sh
if [ "$1" = app-server ] && [ "$2" = --stdio ]; then
  [ -f "$CODEX_HOME/fixture" ] && [ "$HOME" != "$CODEX_HOME" ] && touch "$CODEX_HOME/observed"
  exit 1
fi
[ "$1" = --version ] && [ ! -f "$CODEX_HOME/fixture" ] || exit 2
printf 'codex-cli 0.174.0\n'
"#,
    )
    .unwrap();
    fs::set_permissions(&codex, fs::Permissions::from_mode(0o700)).unwrap();
    let acp = data.path().join("custom-fixture");
    fs::write(
        &acp,
        br#"#!/bin/sh
[ "$1" = --version ] && [ "$2" = --acp ] || exit 1
printf 'custom v2.4.5\n'
"#,
    )
    .unwrap();
    fs::set_permissions(&acp, fs::Permissions::from_mode(0o700)).unwrap();

    let (mut client, shutdown, handle) = spawn_server(data.path(), None).await;
    for (id, manifest, command, config, args, version) in [
        (
            "codex-work",
            "codex",
            codex,
            Some(account),
            vec![],
            "0.174.0",
        ),
        (
            "acp-custom-1",
            "custom_acp",
            acp,
            None,
            vec!["--acp"],
            "2.4.5",
        ),
    ] {
        let saved = client
            .call(
                "runtime.instances.upsert",
                json!({"instance":{
                    "instanceId":id,"manifestId":manifest,"authMode":"byos","displayName":id,
                    "enabled":true,"binaryPath":command,"configDir":config,"launchArgs":args
                }}),
            )
            .await;
        assert!(saved["error"].is_null(), "{saved}");
        let response = client
            .call("runtime.instances.probe", json!({"instanceId":id}))
            .await;
        let probe = &response["result"]["probes"][0];
        assert_eq!(probe["version"], version, "{response}");
        assert_eq!(probe["manifestId"], manifest);
        if manifest == "codex" {
            assert!(data.path().join("work-account/observed").is_file());
        }
        assert_eq!(probe["admitted"], false);
        assert_eq!(
            probe["installationPath"],
            json!(command.canonicalize().unwrap())
        );
        let refusal = client
            .call("runtime.instances.setDefault", json!({"instanceId":id}))
            .await;
        assert_eq!(refusal["error"]["message"], "RUNTIME_INSTANCE_NOT_ADMITTED");
    }
    shutdown.cancel();
    handle.await.unwrap().unwrap();
}

// ---------------------------------------------------------------------------
// Item #592 · ADR 165 Wave 1A: LLM CRUD / OAuth / Models / Connectivity / Usage
// ---------------------------------------------------------------------------

struct Wave1aClient {
    reader: BufReader<tokio::io::ReadHalf<DuplexStream>>,
    writer: tokio::io::WriteHalf<DuplexStream>,
    next_id: u64,
    buffered_notifications: Vec<Value>,
}

impl Wave1aClient {
    async fn connect(
        data_home: &Path,
    ) -> (
        Self,
        CancellationToken,
        tokio::task::JoinHandle<std::io::Result<()>>,
    ) {
        let (client_stream, server_stream) = tokio::io::duplex(512 * 1024);
        let (server_read, server_write) = tokio::io::split(server_stream);
        let (client_read, client_write) = tokio::io::split(client_stream);
        let shutdown = CancellationToken::new();
        let config = CoreServerConfig {
            reverse_request_timeout: Duration::from_secs(5),
            ..CoreServerConfig::new("0.1.0-test", data_home.to_path_buf())
        };
        let handle = tokio::spawn(serve_io(
            server_read,
            server_write,
            config,
            shutdown.clone(),
        ));
        let mut client = Self {
            reader: BufReader::new(client_read),
            writer: client_write,
            next_id: 1,
            buffered_notifications: Vec::new(),
        };
        let init = client
            .call(
                "core.initialize",
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "client": { "name": "wave1a-test", "version": "0.1.0" },
                }),
            )
            .await;
        assert!(init["error"].is_null(), "init failed: {init}");
        (client, shutdown, handle)
    }

    async fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let mut line = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .expect("serialize request");
        line.push(b'\n');
        self.writer.write_all(&line).await.expect("write line");
        self.writer.flush().await.expect("flush line");

        loop {
            let mut raw = String::new();
            let n = self.reader.read_line(&mut raw).await.expect("read line");
            assert!(n > 0, "unexpected EOF waiting for reply to {method}");
            let msg: Value = serde_json::from_str(&raw).expect("parse rpc frame");
            if msg.get("id").and_then(Value::as_u64) == Some(id) && msg.get("method").is_none() {
                return msg;
            }
            if msg.get("method").is_some() && msg.get("id").is_none() {
                self.buffered_notifications.push(msg);
            }
        }
    }

    async fn wait_notification(&mut self, method: &str, timeout: Duration) -> Value {
        if let Some(pos) = self
            .buffered_notifications
            .iter()
            .position(|n| n["method"].as_str() == Some(method))
        {
            return self.buffered_notifications.remove(pos);
        }
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let mut raw = String::new();
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            let read = tokio::time::timeout(remaining, self.reader.read_line(&mut raw))
                .await
                .unwrap_or_else(|_| {
                    panic!(
                        "timed out waiting for notification {method}; buffered={:?}",
                        self.buffered_notifications
                    )
                })
                .expect("read notification line");
            assert!(read > 0, "EOF waiting for notification {method}");
            let msg: Value = serde_json::from_str(&raw).expect("parse notification");
            if msg["method"].as_str() == Some(method) {
                return msg;
            }
            if msg.get("method").is_some() && msg.get("id").is_none() {
                self.buffered_notifications.push(msg);
            }
        }
    }
}

fn init_wave1a_home() -> TempDir {
    let dir = TempDir::new().expect("tempdir");
    fs::write(dir.path().join(".native-cli-fixture"), "isolated").unwrap();
    fs::write(dir.path().join(".synthetic-vault-key"), [37u8; 32]).unwrap();
    dir
}

#[tokio::test]
async fn classic_llm_crud_never_writes_plaintext_secrets_and_enforces_adr136() {
    let home = init_wave1a_home();
    let (mut client, shutdown, handle) = Wave1aClient::connect(home.path()).await;

    let channels = client.call("classic.llm.channels.list", json!({})).await;
    assert!(channels["error"].is_null(), "{channels}");
    let ch_arr = channels["result"].as_array().unwrap();
    assert!(ch_arr.iter().any(|c| c["id"] == "openai"));
    assert!(ch_arr.iter().all(|c| c["id"] != "qoder"));

    let templates = client
        .call("classic.llm.service_templates.list", json!({}))
        .await;
    assert!(templates["error"].is_null(), "{templates}");
    assert!(templates["result"].as_array().unwrap().len() >= 15);

    // ADR 136 negative checks: retired Gemini OAuth & Qoder must be refused.
    for retired in [
        json!({ "name": "Bad Qoder", "channelId": "qoder", "authMethod": "qoder_local_auth" }),
        json!({ "name": "Bad Gemini OAuth", "channelId": "google-ai", "authMethod": "oauth_google" }),
        json!({ "name": "Bad Cloudcode", "channelId": "openai-compatible", "baseUrl": "https://cloudcode-pa.googleapis.com/v1" }),
    ] {
        let resp = client.call("classic.llm.providers.add", retired).await;
        assert!(resp["error"].is_object(), "ADR 136 should reject: {resp}");
    }
    let bad_oauth = client
        .call(
            "classic.llm.oauth.start",
            json!({ "draft": { "channelId": "google-ai", "authMethod": "oauth_google" } }),
        )
        .await;
    assert!(
        bad_oauth["error"].is_object(),
        "ADR 136 should reject oauth_google"
    );

    let secret = "sk-wave1a-vault-only-secret-00112233";
    let added = client
        .call(
            "classic.llm.providers.add",
            json!({
                "name": "Primary Gateway",
                "channelId": "openai-compatible",
                "authMethod": "api_key",
                "baseUrl": "http://127.0.0.1:18080/v1",
                "model": "gpt-demo-1",
                "apiKey": secret,
            }),
        )
        .await;
    assert!(added["error"].is_null(), "{added}");
    let id = added["result"]["id"].as_str().unwrap().to_owned();
    let group_id = added["result"]["groupId"].as_str().unwrap().to_owned();
    assert_eq!(added["result"]["apiKeyConfigured"], true);
    assert!(added["result"].get("apiKey").is_none());

    // Confirm raw llm-providers.json has 0 occurrences of the secret.
    let raw = fs::read_to_string(home.path().join("llm-providers.json")).unwrap();
    assert!(!raw.contains(secret), "secret leaked to llm-providers.json");

    // Add model, duplicate model, update, set_default, duplicate, remove, remove_group.
    let added_model = client
        .call(
            "classic.llm.providers.add_model",
            json!({ "groupId": group_id, "patch": { "model": "gpt-demo-2" } }),
        )
        .await;
    assert!(added_model["error"].is_null(), "{added_model}");
    let list = added_model["result"].as_array().unwrap();
    assert_eq!(list.len(), 2);
    let second_id = list.iter().find(|p| p["model"] == "gpt-demo-2").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let updated = client
        .call(
            "classic.llm.providers.update",
            json!({ "id": second_id, "patch": { "modelLabel": "Demo 2 Custom" } }),
        )
        .await;
    assert!(updated["error"].is_null(), "{updated}");
    assert_eq!(updated["result"]["modelLabel"], "Demo 2 Custom");

    let defaulted = client
        .call(
            "classic.llm.providers.set_default",
            json!({ "id": second_id }),
        )
        .await;
    assert!(defaulted["error"].is_null(), "{defaulted}");
    assert_eq!(
        defaulted["result"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == second_id)
            .unwrap()["isDefault"],
        true
    );

    let dup_model = client
        .call("classic.llm.providers.duplicate_model", json!({ "id": id }))
        .await;
    assert!(dup_model["error"].is_null(), "{dup_model}");
    assert_eq!(dup_model["result"].as_array().unwrap().len(), 3);

    let dup_group = client
        .call("classic.llm.providers.duplicate", json!({ "id": id }))
        .await;
    assert!(dup_group["error"].is_null(), "{dup_group}");
    assert_eq!(dup_group["result"].as_array().unwrap().len(), 4);

    let groups = client.call("classic.llm.providers.groups", json!({})).await;
    assert!(groups["error"].is_null(), "{groups}");
    let group_rows = groups["result"].as_array().unwrap();
    assert_eq!(group_rows.len(), 4);
    let distinct_groups: std::collections::HashSet<&str> = group_rows
        .iter()
        .filter_map(|r| r["groupId"].as_str())
        .collect();
    assert_eq!(distinct_groups.len(), 2);

    let after_rm = client
        .call("classic.llm.providers.remove", json!({ "id": second_id }))
        .await;
    assert!(after_rm["error"].is_null(), "{after_rm}");
    assert_eq!(after_rm["result"].as_array().unwrap().len(), 3);

    let after_rm_group = client
        .call(
            "classic.llm.providers.remove_group",
            json!({ "groupId": group_id }),
        )
        .await;
    assert!(after_rm_group["error"].is_null(), "{after_rm_group}");
    assert_eq!(after_rm_group["result"].as_array().unwrap().len(), 1);

    shutdown.cancel();
    handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn classic_llm_concurrent_providers_list_never_hits_lock_busy_with_expired_oauth() {
    let home = init_wave1a_home();
    // Seed an expired ChatGPT OAuth channel to ensure read paths NEVER acquire the write lock.
    let expired_doc = json!({
        "version": 2,
        "channels": [{
            "id": "expired-oauth-ch",
            "name": "Expired ChatGPT",
            "channelId": "openai",
            "authMethod": "oauth_chatgpt",
            "baseUrl": "https://chatgpt.com/backend-api/codex",
            "oauthConfigured": true,
            "oauthAccountId": "acct_expired",
            "oauthExpires": 1000
        }],
        "models": [{
            "id": "expired-oauth-ch::gpt-6.2-astra",
            "groupId": "expired-oauth-ch",
            "model": "gpt-6.2-astra",
            "enabled": true,
            "isDefault": true
        }]
    });
    fs::write(
        home.path().join("llm-providers.json"),
        serde_json::to_string(&expired_doc).unwrap(),
    )
    .unwrap();

    // Point token refresh at a dead loopback port so background refresh won't hit the internet.
    let dead_port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    fs::write(
        home.path().join(".native-model-oauth-fixture.json"),
        json!({
            "modelBaseUrl": format!("http://127.0.0.1:{dead_port}"),
            "tokenUrl": format!("http://127.0.0.1:{dead_port}/token")
        })
        .to_string(),
    )
    .unwrap();

    let (client_stream, server_stream) = tokio::io::duplex(512 * 1024);
    let (server_read, server_write) = tokio::io::split(server_stream);
    let (client_read, mut client_write) = tokio::io::split(client_stream);
    let shutdown = CancellationToken::new();
    let config = CoreServerConfig::new("0.1.0-test", home.path().to_path_buf());
    let server_handle = tokio::spawn(serve_io(
        server_read,
        server_write,
        config,
        shutdown.clone(),
    ));
    let mut reader = BufReader::new(client_read);

    // Initialize first.
    let init_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "core.initialize",
        "params": {
            "protocolVersion": PROTOCOL_VERSION,
            "client": { "name": "storm-test", "version": "0.1.0" }
        }
    });
    let mut line = serde_json::to_vec(&init_req).unwrap();
    line.push(b'\n');
    client_write.write_all(&line).await.unwrap();
    client_write.flush().await.unwrap();
    let mut raw = String::new();
    reader.read_line(&mut raw).await.unwrap();
    let init_resp: Value = serde_json::from_str(&raw).unwrap();
    assert!(init_resp["error"].is_null(), "{init_resp}");

    // Pipeline 20 concurrent classic.llm.providers.list calls without waiting between sends.
    let mut batch = Vec::new();
    for id in 2..=21u64 {
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "classic.llm.providers.list",
            "params": {}
        });
        batch.extend_from_slice(&serde_json::to_vec(&req).unwrap());
        batch.push(b'\n');
    }
    client_write.write_all(&batch).await.unwrap();
    client_write.flush().await.unwrap();

    let mut received = 0usize;
    while received < 20 {
        let mut frame = String::new();
        let n = tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut frame))
            .await
            .expect("concurrent list timed out")
            .unwrap();
        assert!(n > 0);
        let msg: Value = serde_json::from_str(&frame).unwrap();
        if msg.get("id").and_then(Value::as_u64).is_some() && msg.get("method").is_none() {
            assert!(
                msg["error"].is_null(),
                "must never return model_config_lock_busy: {msg}"
            );
            let rows = msg["result"].as_array().unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["oauthStatus"]["status"], "expired");
            received += 1;
        }
    }

    shutdown.cancel();
    server_handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn classic_llm_oauth_pkce_loopback_end_to_end_and_cancel_frees_port() {
    let home = init_wave1a_home();

    // Start mock OAuth token server on loopback.
    let token_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let token_addr = token_listener.local_addr().unwrap();
    let token_secret = "pkce_live_access_token_secret_98765";
    let refresh_secret = "pkce_live_refresh_token_secret_54321";
    let token_task = tokio::spawn(async move {
        let (mut socket, _) = token_listener.accept().await.unwrap();
        let req = read_http_request(&mut socket).await;
        assert!(req.contains("grant_type=authorization_code"), "{req}");
        assert!(req.contains("code=test_pkce_code_42"), "{req}");
        let body = json!({
            "access_token": token_secret,
            "refresh_token": refresh_secret,
            "token_type": "Bearer",
            "expires_in": 3600,
            "account_id": "acct_pkce_e2e_1"
        })
        .to_string();
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        socket.write_all(resp.as_bytes()).await.unwrap();
    });

    // Reserve an ephemeral callback port and release it for oauth_callback::listen.
    let callback_port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    fs::write(
        home.path().join(".native-model-login-fixture.json"),
        json!({
            "authorizationUrl": format!("http://{token_addr}/oauth/authorize"),
            "tokenUrl": format!("http://{token_addr}/oauth/token"),
            "callbackPort": callback_port,
            "waitMs": 15000
        })
        .to_string(),
    )
    .unwrap();

    let (mut client, shutdown, handle) = Wave1aClient::connect(home.path()).await;

    let started = client
        .call(
            "classic.llm.oauth.start",
            json!({
                "draft": {
                    "name": "ChatGPT E2E",
                    "channelId": "openai",
                    "authMethod": "oauth_chatgpt"
                }
            }),
        )
        .await;
    assert!(started["error"].is_null(), "oauth.start failed: {started}");
    let session_id = started["result"]["sessionId"].as_str().unwrap().to_owned();
    assert_eq!(started["result"]["flow"], "pkce");

    let prompt_notif = client
        .wait_notification("llm.oauth.prompt", Duration::from_secs(5))
        .await;
    assert_eq!(prompt_notif["params"]["sessionId"], session_id);
    assert_eq!(prompt_notif["params"]["flow"], "pkce");
    let auth_url = prompt_notif["params"]["authorizationUrl"].as_str().unwrap();
    let parsed_auth = url::Url::parse(auth_url).unwrap();
    let state = parsed_auth
        .query_pairs()
        .find(|(k, _)| k == "state")
        .map(|(_, v)| v.into_owned())
        .expect("PKCE state param");

    // Simulate browser callback hitting loopback localhost:<callback_port>/auth/callback
    let mut cb_stream = tokio::net::TcpStream::connect(("127.0.0.1", callback_port))
        .await
        .expect("connect to loopback callback listener");
    let cb_req = format!(
        "GET /auth/callback?code=test_pkce_code_42&state={state} HTTP/1.1\r\nHost: localhost:{callback_port}\r\nConnection: close\r\n\r\n"
    );
    cb_stream.write_all(cb_req.as_bytes()).await.unwrap();
    let mut cb_resp = String::new();
    cb_stream.read_to_string(&mut cb_resp).await.unwrap();
    assert!(cb_resp.contains("HTTP/1.1 200 OK"), "{cb_resp}");
    assert!(cb_resp.contains("text/html; charset=utf-8"), "{cb_resp}");
    assert!(cb_resp.contains("<!doctype html>"), "{cb_resp}");
    assert!(cb_resp.contains("Authorization Complete"), "{cb_resp}");

    let completed = client
        .wait_notification("llm.oauth.completed", Duration::from_secs(10))
        .await;
    assert_eq!(completed["params"]["sessionId"], session_id);
    assert_eq!(completed["params"]["provider"]["apiKeyConfigured"], true);
    assert_eq!(
        completed["params"]["provider"]["oauthStatus"]["status"],
        "connected"
    );
    assert_eq!(
        completed["params"]["provider"]["oauthStatus"]["accountId"],
        "acct_pkce_e2e_1"
    );
    let _changed = client
        .wait_notification("llm.providers.changed", Duration::from_secs(5))
        .await;
    token_task.await.unwrap();

    // Ensure ZERO OAuth tokens appear anywhere in llm-providers.json or notifications.
    let raw_disk = fs::read_to_string(home.path().join("llm-providers.json")).unwrap();
    assert!(!raw_disk.contains(token_secret));
    assert!(!raw_disk.contains(refresh_secret));
    let notif_str = completed.to_string();
    assert!(!notif_str.contains(token_secret));
    assert!(!notif_str.contains(refresh_secret));

    // Verify classic.llm.oauth.cancel immediately frees the loopback listener port!
    let started2 = client
        .call(
            "classic.llm.oauth.start",
            json!({
                "draft": {
                    "name": "ChatGPT Cancel Test",
                    "channelId": "openai",
                    "authMethod": "oauth_chatgpt"
                }
            }),
        )
        .await;
    assert!(started2["error"].is_null(), "{started2}");
    let session_id2 = started2["result"]["sessionId"].as_str().unwrap().to_owned();
    assert!(
        std::net::TcpListener::bind(("127.0.0.1", callback_port)).is_err(),
        "callback port should be actively bound while PKCE session is pending"
    );

    let cancelled = client
        .call(
            "classic.llm.oauth.cancel",
            json!({ "sessionId": session_id2 }),
        )
        .await;
    assert_eq!(cancelled["result"]["success"], true);

    // Port MUST be immediately bindable after cancel returns!
    let rebound = std::net::TcpListener::bind(("127.0.0.1", callback_port));
    assert!(
        rebound.is_ok(),
        "callback port must be released immediately on cancel: {:?}",
        rebound.err()
    );
    drop(rebound);

    let failed = client
        .wait_notification("llm.oauth.failed", Duration::from_secs(5))
        .await;
    assert_eq!(failed["params"]["sessionId"], session_id2);
    assert_eq!(failed["params"]["code"], "CANCELLED");

    shutdown.cancel();
    handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn classic_llm_oauth_grok_device_flow_loopback_end_to_end() {
    let home = init_wave1a_home();

    let server_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server_addr = server_listener.local_addr().unwrap();
    let base = format!("http://{server_addr}");
    let base_for_server = base.clone();
    let grok_access = "grok_device_access_token_secret_7777";
    let grok_refresh = "grok_device_refresh_token_secret_8888";

    let server_task = tokio::spawn(async move {
        let mut poll_count = 0usize;
        for _ in 0..5 {
            let Ok(Ok((mut socket, _))) =
                tokio::time::timeout(Duration::from_secs(10), server_listener.accept()).await
            else {
                break;
            };
            let req = read_http_request(&mut socket).await;
            let first_line = req.lines().next().unwrap_or("");
            let (status, body) = if first_line.starts_with("POST /device ") {
                (
                    "200 OK",
                    json!({
                        "device_code": "dev_code_opaque_123",
                        "user_code": "GRK-9421",
                        "verification_uri": format!("{base_for_server}/verify"),
                        "verification_uri_complete": format!("{base_for_server}/verify?code=GRK-9421"),
                        "expires_in": 300,
                        "interval": 1
                    })
                    .to_string(),
                )
            } else if first_line.starts_with("POST /token ") {
                poll_count += 1;
                if poll_count == 1 {
                    (
                        "400 Bad Request",
                        json!({ "error": "authorization_pending" }).to_string(),
                    )
                } else {
                    (
                        "200 OK",
                        json!({
                            "access_token": grok_access,
                            "refresh_token": grok_refresh,
                            "token_type": "Bearer",
                            "expires_in": 3600,
                            "scope": "api:access offline_access"
                        })
                        .to_string(),
                    )
                }
            } else if first_line.starts_with("GET /userinfo ") {
                (
                    "200 OK",
                    json!({ "sub": "grok_user_42", "email": "grok@example.test" }).to_string(),
                )
            } else if first_line.starts_with("GET /v1/models ") {
                (
                    "200 OK",
                    json!({
                        "data": [
                            {
                                "id": "grok-4.5",
                                "display_name": "Grok 4.5 Dynamic",
                                "context_window": 500000,
                                "supports_vision": true,
                                "supports_reasoning": true
                            }
                        ]
                    })
                    .to_string(),
                )
            } else {
                ("404 Not Found", json!({ "error": "not_found" }).to_string())
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(resp.as_bytes()).await.unwrap();
        }
    });

    fs::write(
        home.path().join(".native-model-login-fixture.json"),
        json!({
            "deviceUrl": format!("{base}/device"),
            "tokenUrl": format!("{base}/token"),
            "userinfoUrl": format!("{base}/userinfo"),
            "waitMs": 20000
        })
        .to_string(),
    )
    .unwrap();

    let (mut client, shutdown, handle) = Wave1aClient::connect(home.path()).await;

    let started = client
        .call(
            "classic.llm.oauth.start",
            json!({
                "draft": {
                    "name": "Grok E2E",
                    "channelId": "grok",
                    "authMethod": "oauth_grok",
                    "baseUrl": format!("{base}/v1")
                }
            }),
        )
        .await;
    assert!(
        started["error"].is_null(),
        "grok oauth.start failed: {started}"
    );
    assert_eq!(started["result"]["flow"], "device");
    assert_eq!(started["result"]["userCode"], "GRK-9421");
    assert!(started["result"]["expiresAt"].as_str().is_some());

    let prompt = client
        .wait_notification("llm.oauth.prompt", Duration::from_secs(5))
        .await;
    assert_eq!(prompt["params"]["userCode"], "GRK-9421");

    let completed = client
        .wait_notification("llm.oauth.completed", Duration::from_secs(15))
        .await;
    assert_eq!(completed["params"]["provider"]["apiKeyConfigured"], true);
    assert_eq!(
        completed["params"]["provider"]["oauthStatus"]["status"],
        "connected"
    );
    assert_eq!(completed["params"]["provider"]["model"], "grok-4.5");
    assert_eq!(
        completed["params"]["models"].as_array().unwrap()[0]["label"],
        "Grok 4.5 Dynamic"
    );

    let raw_disk = fs::read_to_string(home.path().join("llm-providers.json")).unwrap();
    assert!(!raw_disk.contains(grok_access));
    assert!(!raw_disk.contains(grok_refresh));
    assert!(!completed.to_string().contains(grok_access));

    shutdown.cancel();
    handle.await.unwrap().unwrap();
    let _ = server_task.await;
}

#[tokio::test]
async fn classic_llm_models_fetch_connectivity_test_redaction_and_account_usage() {
    let home = init_wave1a_home();
    let secret = "sk-echoed-secret-must-redact-123456";

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}/v1");

    let server_task = tokio::spawn(async move {
        for _ in 0..3 {
            let Ok(Ok((mut socket, _))) =
                tokio::time::timeout(Duration::from_secs(10), listener.accept()).await
            else {
                break;
            };
            let req = read_http_request(&mut socket).await;
            let first_line = req.lines().next().unwrap_or("");
            let (status, body) = if first_line.starts_with("GET /v1/models") {
                (
                    "200 OK",
                    json!({
                        "data": [
                            { "id": "custom-chat-v2", "created": 1735000000 },
                            { "id": "text-embedding-3-small", "created": 1735000001 }
                        ]
                    })
                    .to_string(),
                )
            } else if first_line.starts_with("POST /v1/chat/completions") {
                (
                    "401 Unauthorized",
                    json!({
                        "error": {
                            "message": format!("Invalid API key provided: {secret}")
                        }
                    })
                    .to_string(),
                )
            } else {
                ("404 Not Found", "{}".to_owned())
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(resp.as_bytes()).await.unwrap();
        }
    });

    let (mut client, shutdown, handle) = Wave1aClient::connect(home.path()).await;

    // 1. Dynamic model fetch via draft config (filters out embedding model).
    let fetched = client
        .call(
            "classic.llm.models.fetch",
            json!({
                "channelId": "openai-compatible",
                "baseUrl": base,
                "apiKey": secret,
            }),
        )
        .await;
    assert!(fetched["error"].is_null(), "{fetched}");
    assert_eq!(fetched["result"]["success"], true, "{fetched}");
    assert_eq!(fetched["result"]["source"], "remote");
    let models = fetched["result"]["models"].as_array().unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0]["id"], "custom-chat-v2");

    // 2. Add provider, list models dynamically, run connectivity test & verify secret redaction.
    let added = client
        .call(
            "classic.llm.providers.add",
            json!({
                "name": "Local Mock Gateway",
                "channelId": "openai-compatible",
                "authMethod": "api_key",
                "baseUrl": base,
                "model": "custom-chat-v2",
                "apiKey": secret,
            }),
        )
        .await;
    let id = added["result"]["id"].as_str().unwrap().to_owned();

    let listed = client
        .call("classic.llm.models.list", json!({ "id": id }))
        .await;
    assert_eq!(listed["result"]["success"], true);
    assert_eq!(listed["result"]["models"][0]["id"], "custom-chat-v2");

    let tested = client
        .call("classic.llm.providers.test", json!({ "id": id }))
        .await;
    assert!(tested["error"].is_null(), "{tested}");
    assert_eq!(tested["result"]["success"], false);
    assert_eq!(tested["result"]["errorCategory"], "credential_invalid");
    assert!(
        !tested.to_string().contains(secret),
        "connectivity test diagnostic must redact echoed API key: {tested}"
    );

    // 3. Account usage aggregates local rows and preserves revision.
    let usage_dir = home.path().join("usage");
    fs::create_dir_all(&usage_dir).unwrap();
    fs::write(
        usage_dir.join("requests.jsonl"),
        format!(
            "{}\n",
            json!({
                "at": "2026-12-18T11:00:00Z",
                "modelProviderId": id,
                "inputTokens": 420,
                "outputTokens": 80,
                "cacheReadTokens": 0,
                "cacheWriteTokens": 0,
                "estimatedCostUsd": 0.005
            })
        ),
    )
    .unwrap();
    let usage = client
        .call(
            "classic.llm.account_usage",
            json!({ "id": id, "force": false }),
        )
        .await;
    assert!(usage["error"].is_null(), "{usage}");
    assert_eq!(usage["result"]["status"], "unsupported");
    assert_eq!(usage["result"]["localUsage"]["inputTokens"], 420);
    assert_eq!(usage["result"]["localUsage"]["outputTokens"], 80);

    shutdown.cancel();
    handle.await.unwrap().unwrap();
    let _ = server_task.await;
}

// ---------------------------------------------------------------------------
// Item #592 · ADR 165 Wave 1B: MCP CRUD / Vault-only / Client / OAuth2
// ---------------------------------------------------------------------------

#[tokio::test]
async fn wave1b_t1_mcp_crud_vault_only_credentials_and_atomic_uninstall_cleanup() {
    let home = init_wave1a_home();
    let (mut client, shutdown, handle) = Wave1aClient::connect(home.path()).await;

    let bearer_secret = "mcp-bearer-ultra-secret-wave1b-4455";
    let header_secret = "mcp-header-ultra-secret-wave1b-6677";

    // 1. Put bearer credential via Rust RPC -> encrypted in Vault, zero plaintext in JSON.
    let put_bearer = client
        .call(
            "classic.mcp.credential_put",
            json!({
                "id": "demo-bearer",
                "label": "Demo Bearer",
                "kind": "http_bearer",
                "secret": bearer_secret,
            }),
        )
        .await;
    assert!(put_bearer["error"].is_null(), "{put_bearer}");
    assert_eq!(
        put_bearer["result"]["credentialRef"],
        "mcp-cred:demo-bearer"
    );
    assert_eq!(put_bearer["result"]["lastFour"], "4455");
    assert_eq!(put_bearer["result"]["storage"], "vault");
    assert!(put_bearer["result"].get("vaultKey").is_none());
    assert!(put_bearer["result"].get("secret").is_none());

    let put_header = client
        .call(
            "classic.mcp.credential_put",
            json!({
                "id": "demo-header",
                "label": "Demo Header",
                "kind": "http_header",
                "headerName": "X-Custom-Key",
                "secret": header_secret,
            }),
        )
        .await;
    assert!(put_header["error"].is_null(), "{put_header}");
    assert_eq!(put_header["result"]["headerName"], "X-Custom-Key");

    // Verify zero plaintext secret on disk in mcp-credentials.json, and Vault exists.
    let creds_raw = fs::read_to_string(home.path().join("mcp-credentials.json")).unwrap();
    assert!(!creds_raw.contains(bearer_secret));
    assert!(!creds_raw.contains(header_secret));
    let vault_before = fs::read_to_string(home.path().join("credentials.vault.json")).unwrap();
    assert!(!vault_before.contains(bearer_secret));
    assert!(!vault_before.contains(header_secret));
    let vault_json_before: Value = serde_json::from_str(&vault_before).unwrap();
    let vault_entries_before = vault_json_before["entries"]
        .as_object()
        .or_else(|| vault_json_before["records"].as_object())
        .map_or(0, |m| m.len());
    assert_eq!(
        vault_entries_before, 2,
        "vault should hold 2 encrypted slots: {vault_before}"
    );

    // 2. Upsert server bound to demo-bearer, toggle enabled/tool visibility.
    let server = client
        .call(
            "classic.mcp.upsert_server",
            json!({
                "displayName": "Wave1B Secured Server",
                "transport": "streamable_http",
                "url": "https://mcp.example.invalid/mcp",
                "auth": { "mode": "http_bearer", "credentialRef": "mcp-cred:demo-bearer" },
                "tools": [
                    { "name": "alpha", "description": "Alpha tool" },
                    { "name": "beta", "description": "Beta tool" }
                ]
            }),
        )
        .await;
    assert!(server["error"].is_null(), "{server}");
    let server_id = server["result"]["id"].as_str().unwrap().to_owned();

    let listed = client.call("classic.mcp.list_installed", json!({})).await;
    assert_eq!(listed["result"].as_array().unwrap().len(), 1);

    let toggled_vis = client
        .call(
            "classic.mcp.set_tool_visibility",
            json!({ "serverId": server_id, "toolName": "beta", "visible": false }),
        )
        .await;
    assert_eq!(toggled_vis["result"]["visibleToolsCount"], 1);
    let caps = client
        .call("classic.mcp.list_capabilities", json!({}))
        .await;
    assert_eq!(caps["result"].as_array().unwrap().len(), 1);

    let disabled = client
        .call(
            "classic.mcp.set_enabled",
            json!({ "serverId": server_id, "enabled": false }),
        )
        .await;
    assert_eq!(disabled["result"]["enabled"], false);
    let caps_disabled = client
        .call("classic.mcp.list_capabilities", json!({}))
        .await;
    assert_eq!(caps_disabled["result"], json!([]));

    // 3. Uninstall server -> atomically removes bound credential from BOTH mcp-credentials.json AND Vault!
    let uninstalled = client
        .call("classic.mcp.uninstall", json!({ "serverId": server_id }))
        .await;
    assert!(uninstalled["error"].is_null(), "{uninstalled}");
    assert_eq!(uninstalled["result"]["servers"], json!([]));
    assert_eq!(
        uninstalled["result"]["boundCredentialRef"],
        "mcp-cred:demo-bearer"
    );
    assert_eq!(uninstalled["result"]["credentialDeleted"], true);

    let creds_after_uninstall = client.call("classic.mcp.list_credentials", json!({})).await;
    let remaining_creds = creds_after_uninstall["result"].as_array().unwrap();
    assert_eq!(remaining_creds.len(), 1);
    assert_eq!(remaining_creds[0]["credentialRef"], "mcp-cred:demo-header");

    let vault_mid: Value = serde_json::from_str(
        &fs::read_to_string(home.path().join("credentials.vault.json")).unwrap(),
    )
    .unwrap();
    let vault_entries_mid = vault_mid["entries"]
        .as_object()
        .or_else(|| vault_mid["records"].as_object())
        .map_or(0, |m| m.len());
    assert_eq!(
        vault_entries_mid, 1,
        "uninstall must delete bound slot from Vault: {vault_mid}"
    );

    // 4. Explicit credential_delete removes the remaining credential from both files.
    let del = client
        .call(
            "classic.mcp.credential_delete",
            json!({ "credentialRef": "mcp-cred:demo-header" }),
        )
        .await;
    assert!(del["error"].is_null(), "{del}");
    assert_eq!(del["result"]["deleted"], true);

    let creds_final = client.call("classic.mcp.list_credentials", json!({})).await;
    assert_eq!(creds_final["result"], json!([]));
    let vault_final: Value = serde_json::from_str(
        &fs::read_to_string(home.path().join("credentials.vault.json")).unwrap(),
    )
    .unwrap();
    let vault_entries_final = vault_final["entries"]
        .as_object()
        .or_else(|| vault_final["records"].as_object())
        .map_or(0, |m| m.len());
    assert_eq!(
        vault_entries_final, 0,
        "credential_delete must clear Vault slot: {vault_final}"
    );

    shutdown.cancel();
    handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn wave1b_t2_mcp_loopback_probe_refresh_connect_resource_prompt_and_redaction() {
    let home = init_wave1a_home();
    let secret_token = "wave1b-loopback-bearer-secret-998877";

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let base = format!("http://127.0.0.1:{port}");
    let expected_auth = format!("authorization: bearer {secret_token}");

    let server_task = tokio::spawn(async move {
        for _ in 0..48 {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let req = read_http_request(&mut socket).await;
            let first_line = req.lines().next().unwrap_or("");
            let path = first_line.split_whitespace().nth(1).unwrap_or("/");
            let lower = req.to_ascii_lowercase();
            let body_str = req.split("\r\n\r\n").nth(1).unwrap_or("");

            if path == "/auth-required" {
                let body = r#"{"error":"unauthorized"}"#;
                let resp = format!(
                    "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Bearer realm=\"mcp\"\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                continue;
            }

            if path == "/secured" && !lower.contains(&expected_auth) {
                let body = r#"{"error":"missing_bearer"}"#;
                let resp = format!(
                    "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                continue;
            }

            let rpc: Value = serde_json::from_str(body_str).unwrap_or(Value::Null);
            let method = rpc["method"].as_str().unwrap_or("");
            let id = rpc.get("id").cloned().unwrap_or(Value::Null);

            if method.starts_with("notifications/") {
                let resp =
                    "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                let _ = socket.write_all(resp.as_bytes()).await;
                continue;
            }

            let result = match method {
                "initialize" => json!({
                    "protocolVersion": "2025-11-25",
                    "capabilities": { "tools": {}, "resources": {}, "prompts": {} },
                    "serverInfo": {
                        "name": "loopback-mcp",
                        "title": "Loopback MCP",
                        "version": "2.1.0"
                    }
                }),
                "tools/list" => json!({
                    "tools": [
                        { "name": "echo", "description": "Echo tool", "inputSchema": { "type": "object" } },
                        { "name": "status", "description": "Status tool", "inputSchema": { "type": "object" } }
                    ]
                }),
                "resources/list" => json!({
                    "resources": [
                        { "uri": "file:///notes.md", "name": "notes.md", "description": "Notes", "mimeType": "text/markdown" }
                    ]
                }),
                "prompts/list" => json!({
                    "prompts": [
                        { "name": "summarize", "description": "Summarize input", "arguments": [] }
                    ]
                }),
                "resources/read" => json!({
                    "contents": [
                        {
                            "uri": "file:///notes.md",
                            "mimeType": "text/markdown",
                            "text": format!("Note content with echoed token {secret_token}")
                        }
                    ]
                }),
                "prompts/get" => json!({
                    "description": "Summarize prompt",
                    "messages": [
                        {
                            "role": "user",
                            "content": { "type": "text", "text": format!("Prompt text echoing {secret_token}") }
                        }
                    ]
                }),
                _ => json!({}),
            };

            let reply = json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": result,
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
            let _ = socket.write_all(resp.as_bytes()).await;
        }
    });

    let (mut client, shutdown, handle) = Wave1aClient::connect(home.path()).await;

    // 1. Invalid URL schemes rejected by connect_and_register.
    let bad_scheme = client
        .call(
            "classic.mcp.connect_and_register",
            json!({ "serverUrl": "file:///etc/passwd", "serverName": "Bad" }),
        )
        .await;
    assert!(
        bad_scheme["error"].is_object(),
        "file:// must be rejected: {bad_scheme}"
    );

    // 2. connect_and_register against 401 server -> state == needs_auth.
    let needs_auth = client
        .call(
            "classic.mcp.connect_and_register",
            json!({ "serverUrl": format!("{base}/auth-required"), "serverName": "Auth Needed" }),
        )
        .await;
    assert!(needs_auth["error"].is_null(), "{needs_auth}");
    assert_eq!(needs_auth["result"]["state"], "needs_auth", "{needs_auth}");
    assert_eq!(needs_auth["result"]["success"], false);
    assert_eq!(needs_auth["result"]["auth"]["type"], "oauth");

    // 3. connect_and_register against open loopback MCP server -> discovers tools/resources/prompts.
    let connected = client
        .call(
            "classic.mcp.connect_and_register",
            json!({ "serverUrl": format!("{base}/open"), "serverName": "Open Loopback" }),
        )
        .await;
    assert!(connected["error"].is_null(), "{connected}");
    assert_eq!(connected["result"]["state"], "connected", "{connected}");
    assert_eq!(connected["result"]["success"], true);
    assert_eq!(connected["result"]["toolsCount"], 2);
    assert_eq!(connected["result"]["toolCount"], 2);
    assert_eq!(connected["result"]["resourcesCount"], 1);
    assert_eq!(connected["result"]["promptsCount"], 1);
    assert_eq!(connected["result"]["view"]["displayName"], "Loopback MCP");
    assert_eq!(connected["result"]["view"]["reportedVersion"], "2.1.0");

    // 4. Secured server with Vault bearer token: test_connection, refresh_manifest, read_resource, get_prompt.
    let cred = client
        .call(
            "classic.mcp.credential_put",
            json!({
                "id": "sec-cred",
                "label": "Secured Loopback",
                "kind": "http_bearer",
                "secret": secret_token,
            }),
        )
        .await;
    assert!(cred["error"].is_null(), "{cred}");

    let secured = client
        .call(
            "classic.mcp.upsert_server",
            json!({
                "id": "secured-loopback",
                "displayName": "Secured Loopback",
                "transport": "streamable_http",
                "url": format!("{base}/secured"),
                "auth": { "mode": "http_bearer", "credentialRef": "mcp-cred:sec-cred" },
            }),
        )
        .await;
    assert!(secured["error"].is_null(), "{secured}");

    let tested = client
        .call(
            "classic.mcp.test_connection",
            json!({ "serverId": "secured-loopback" }),
        )
        .await;
    assert!(tested["error"].is_null(), "{tested}");
    assert_eq!(tested["result"]["ok"], true, "{tested}");
    assert_eq!(tested["result"]["toolsCount"], 2);

    let refreshed = client
        .call(
            "classic.mcp.refresh_manifest",
            json!({ "serverId": "secured-loopback" }),
        )
        .await;
    assert!(refreshed["error"].is_null(), "{refreshed}");
    assert_eq!(refreshed["result"]["state"], "connected");
    assert_eq!(refreshed["result"]["view"]["toolsCount"], 2);

    let resource = client
        .call(
            "classic.mcp.read_resource",
            json!({ "serverId": "secured-loopback", "uri": "file:///notes.md" }),
        )
        .await;
    assert!(resource["error"].is_null(), "{resource}");
    let resource_str = resource["result"].to_string();
    assert!(
        resource_str.contains("[REDACTED]"),
        "echoed bearer must be redacted: {resource_str}"
    );
    assert!(
        !resource_str.contains(secret_token),
        "raw secret leaked in resource: {resource_str}"
    );

    let prompt = client
        .call(
            "classic.mcp.get_prompt",
            json!({ "serverId": "secured-loopback", "name": "summarize", "arguments": {} }),
        )
        .await;
    assert!(prompt["error"].is_null(), "{prompt}");
    let prompt_str = prompt["result"].to_string();
    assert!(
        prompt_str.contains("[REDACTED]"),
        "echoed bearer must be redacted: {prompt_str}"
    );
    assert!(
        !prompt_str.contains(secret_token),
        "raw secret leaked in prompt: {prompt_str}"
    );

    shutdown.cancel();
    handle.await.unwrap().unwrap();
    server_task.abort();
}

#[tokio::test]
async fn wave1b_t3_mcp_oauth2_shell_agnostic_prompt_callback_cancel_and_manual_finish() {
    let home = init_wave1a_home();
    let access_secret = "mcp-oauth-access-secret-wave1b-1111";
    let refresh_secret = "mcp-oauth-refresh-secret-wave1b-2222";
    let client_secret = "mcp-oauth-client-secret-wave1b-3333";

    let oauth_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let oauth_port = oauth_listener.local_addr().unwrap().port();
    let base = format!("http://127.0.0.1:{oauth_port}");
    let issuer = format!("{base}/issuer");

    // Pick a free loopback port for fixed redirect_uri to verify cancel releases it!
    let callback_port = {
        let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
        probe.local_addr().unwrap().port()
    };
    let redirect_url = format!("http://127.0.0.1:{callback_port}/mcp/oauth/callback");

    let issuer_for_srv = issuer.clone();
    let base_for_srv = base.clone();
    let oauth_server_task = tokio::spawn(async move {
        for _ in 0..80 {
            let Ok((mut socket, _)) = oauth_listener.accept().await else {
                break;
            };
            let req = read_http_request(&mut socket).await;
            let first = req.lines().next().unwrap_or("");
            let method = first.split_whitespace().next().unwrap_or("");
            let path = first.split_whitespace().nth(1).unwrap_or("/");
            let lower = req.to_ascii_lowercase();
            let body_str = req.split("\r\n\r\n").nth(1).unwrap_or("");

            if method == "GET" && path == "/mcp" {
                let resp = format!(
                    "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Bearer resource_metadata=\"{base_for_srv}/.well-known/oauth-protected-resource\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                continue;
            }
            if path.contains("oauth-protected-resource") {
                let body = json!({
                    "resource": format!("{base_for_srv}/mcp"),
                    "authorization_servers": [issuer_for_srv],
                    "scopes_supported": ["mcp.read"],
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                continue;
            }
            if path.contains("oauth-authorization-server") || path.contains("openid-configuration")
            {
                let body = json!({
                    "issuer": issuer_for_srv,
                    "authorization_endpoint": format!("{base_for_srv}/authorize"),
                    "token_endpoint": format!("{base_for_srv}/token"),
                    "response_types_supported": ["code"],
                    "grant_types_supported": ["authorization_code", "refresh_token"],
                    "code_challenge_methods_supported": ["S256"],
                    "scopes_supported": ["mcp.read"],
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                continue;
            }
            if method == "POST" && path == "/token" {
                let body = json!({
                    "access_token": access_secret,
                    "refresh_token": refresh_secret,
                    "token_type": "Bearer",
                    "expires_in": 3600,
                    "scope": "mcp.read",
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                continue;
            }
            if method == "POST" && path == "/mcp" {
                if !lower.contains(&format!("authorization: bearer {access_secret}")) {
                    let resp = "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = socket.write_all(resp.as_bytes()).await;
                    continue;
                }
                let rpc: Value = serde_json::from_str(body_str).unwrap_or(Value::Null);
                let rpc_method = rpc["method"].as_str().unwrap_or("");
                let id = rpc.get("id").cloned().unwrap_or(Value::Null);
                if rpc_method.starts_with("notifications/") {
                    let resp =
                        "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = socket.write_all(resp.as_bytes()).await;
                    continue;
                }
                let result = match rpc_method {
                    "initialize" => json!({
                        "protocolVersion": "2025-11-25",
                        "capabilities": { "tools": {} },
                        "serverInfo": { "name": "oauth-mcp", "version": "1.0.0" }
                    }),
                    "tools/list" => json!({
                        "tools": [{ "name": "secure_ping", "description": "Ping", "inputSchema": { "type": "object" } }]
                    }),
                    "resources/list" => json!({ "resources": [] }),
                    "prompts/list" => json!({ "prompts": [] }),
                    _ => json!({}),
                };
                let reply = json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                continue;
            }
            let resp = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = socket.write_all(resp.as_bytes()).await;
        }
    });

    let (mut client, shutdown, handle) = Wave1aClient::connect(home.path()).await;

    // Seed OAuth2 credential + server via RPC.
    let put_cred = client
        .call(
            "classic.mcp.credential_put",
            json!({
                "id": "oauth-demo",
                "label": "OAuth Demo",
                "kind": "oauth2",
                "oauth": {
                    "clientId": "prereg-client",
                    "clientSecret": client_secret,
                    "scopes": ["mcp.read"],
                    "redirectUrl": redirect_url,
                }
            }),
        )
        .await;
    assert!(put_cred["error"].is_null(), "{put_cred}");
    assert_eq!(put_cred["result"]["oauth"]["clientSecretConfigured"], true);
    assert_eq!(put_cred["result"]["oauth"]["tokenStatus"], "missing");

    let upsert = client
        .call(
            "classic.mcp.upsert_server",
            json!({
                "id": "oauth-server",
                "displayName": "OAuth MCP",
                "transport": "streamable_http",
                "url": format!("{base}/mcp"),
                "auth": { "mode": "oauth2", "credentialRef": "mcp-cred:oauth-demo" },
            }),
        )
        .await;
    assert!(upsert["error"].is_null(), "{upsert}");

    // 3A: Start OAuth -> receive mcp.oauth.prompt -> verify port bound -> cancel releases port!
    let started_cancel = client
        .call(
            "classic.mcp.oauth_start",
            json!({ "serverId": "oauth-server" }),
        )
        .await;
    assert!(started_cancel["error"].is_null(), "{started_cancel}");
    let cancel_sid = started_cancel["result"]["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(started_cancel["result"]["flow"], "pkce");

    let prompt_1 = client
        .wait_notification("mcp.oauth.prompt", Duration::from_secs(5))
        .await;
    assert_eq!(prompt_1["params"]["sessionId"], cancel_sid);
    assert_eq!(prompt_1["params"]["serverId"], "oauth-server");
    assert_eq!(prompt_1["params"]["flow"], "pkce");

    // Port must be held while OAuth session is active.
    assert!(
        TcpListener::bind(("127.0.0.1", callback_port))
            .await
            .is_err(),
        "callback port must be bound while OAuth session is active"
    );

    let cancelled = client
        .call(
            "classic.mcp.oauth_cancel",
            json!({ "sessionId": cancel_sid }),
        )
        .await;
    assert_eq!(cancelled["result"]["success"], true);
    let failed_1 = client
        .wait_notification("mcp.oauth.failed", Duration::from_secs(5))
        .await;
    assert_eq!(failed_1["params"]["code"], "CANCELLED");

    // Port MUST be released immediately after oauth_cancel!
    let rebind = TcpListener::bind(("127.0.0.1", callback_port)).await;
    assert!(
        rebind.is_ok(),
        "oauth_cancel must release callback port immediately"
    );
    drop(rebind);

    // 3B: Start OAuth -> hit loopback callback -> Frost CSP HTML -> Vault commit -> mcp.oauth.completed!
    let started_cb = client
        .call(
            "classic.mcp.oauth_start",
            json!({ "serverId": "oauth-server" }),
        )
        .await;
    assert!(started_cb["error"].is_null(), "{started_cb}");
    let cb_sid = started_cb["result"]["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();
    let prompt_2 = client
        .wait_notification("mcp.oauth.prompt", Duration::from_secs(5))
        .await;
    assert_eq!(prompt_2["params"]["sessionId"], cb_sid);
    let state_2 = prompt_2["params"]["state"].as_str().unwrap().to_owned();

    let mut cb_sock = tokio::net::TcpStream::connect(("127.0.0.1", callback_port))
        .await
        .expect("connect to loopback MCP OAuth callback");
    let get_req = format!(
        "GET /mcp/oauth/callback?code=wave1b-loopback-code&state={state_2} HTTP/1.1\r\nHost: 127.0.0.1:{callback_port}\r\nConnection: close\r\n\r\n"
    );
    cb_sock.write_all(get_req.as_bytes()).await.unwrap();
    let mut cb_resp = String::new();
    cb_sock.read_to_string(&mut cb_resp).await.unwrap();
    assert!(cb_resp.starts_with("HTTP/1.1 200 OK"), "{cb_resp}");
    assert!(
        cb_resp.contains("Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'")
    );
    assert!(cb_resp.contains("Authorization Complete"));

    let completed_2 = client
        .wait_notification("mcp.oauth.completed", Duration::from_secs(10))
        .await;
    assert_eq!(completed_2["params"]["sessionId"], cb_sid);
    assert_eq!(completed_2["params"]["oauth"], "connected");
    assert_eq!(completed_2["params"]["state"], "connected");
    assert_eq!(completed_2["params"]["toolsCount"], 1);

    // Verify ZERO plaintext secrets in JSON metadata files.
    let creds_text = fs::read_to_string(home.path().join("mcp-credentials.json")).unwrap();
    let reg_text = fs::read_to_string(home.path().join("mcp-registry.json")).unwrap();
    for secret in [
        access_secret,
        refresh_secret,
        client_secret,
        "wave1b-loopback-code",
    ] {
        assert!(
            !creds_text.contains(secret),
            "secret leaked into mcp-credentials.json"
        );
        assert!(
            !reg_text.contains(secret),
            "secret leaked into mcp-registry.json"
        );
    }
    let creds_list = client.call("classic.mcp.list_credentials", json!({})).await;
    assert_eq!(creds_list["result"][0]["oauth"]["tokenStatus"], "available");

    // 3C: Start OAuth -> complete via manual classic.mcp.oauth_finish (no loopback hit)!
    let started_manual = client
        .call(
            "classic.mcp.oauth_start",
            json!({ "serverId": "oauth-server" }),
        )
        .await;
    assert!(started_manual["error"].is_null(), "{started_manual}");
    let manual_sid = started_manual["result"]["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();
    let _prompt_3 = client
        .wait_notification("mcp.oauth.prompt", Duration::from_secs(5))
        .await;

    let finished = client
        .call(
            "classic.mcp.oauth_finish",
            json!({ "serverId": "oauth-server", "authorizationCode": "manual-pasted-code-777" }),
        )
        .await;
    assert!(finished["error"].is_null(), "{finished}");
    assert_eq!(finished["result"]["ok"], true);

    let completed_3 = client
        .wait_notification("mcp.oauth.completed", Duration::from_secs(10))
        .await;
    assert_eq!(completed_3["params"]["sessionId"], manual_sid);
    assert_eq!(completed_3["params"]["oauth"], "connected");

    // Port must be released after manual finish too!
    let rebind_after_manual = TcpListener::bind(("127.0.0.1", callback_port)).await;
    assert!(
        rebind_after_manual.is_ok(),
        "manual oauth_finish must release callback port"
    );

    shutdown.cancel();
    handle.await.unwrap().unwrap();
    oauth_server_task.abort();
}
