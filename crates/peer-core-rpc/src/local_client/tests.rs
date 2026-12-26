use super::*;
use crate::protocol::{CoreCapabilitiesSummary, MemoryWriterGuard, PROTOCOL_VERSION, ServerInfo};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    sync::mpsc,
};

fn mock_init_result(version: &str, writer_floor: u32, read_only: bool) -> InitializeResult {
    InitializeResult {
        bound_cdhash: None,
        protocol_version: PROTOCOL_VERSION,
        server: ServerInfo {
            name: "peer-core".to_owned(),
            version: version.to_owned(),
        },
        pid: std::process::id(),
        capabilities: CoreCapabilitiesSummary {
            project_session_coordination_version: Some(1),
            domains: vec!["core".to_owned()],
            planned_domains: vec![],
            bidirectional_host_calls: true,
            registered_external_capabilities: vec![],
        },
        memory_writer_guard: Some(MemoryWriterGuard {
            writer_floor,
            status: if read_only {
                "published".to_owned()
            } else {
                "legacy".to_owned()
            },
            read_only,
        }),
    }
}

async fn write_json_line<W: AsyncWriteExt + Unpin>(writer: &mut W, value: &Value) {
    let mut bytes = serde_json::to_vec(value).expect("serialize frame");
    bytes.push(b'\n');
    writer.write_all(&bytes).await.expect("write frame");
    writer.flush().await.expect("flush frame");
}

#[tokio::test]
async fn t3_duplex_interleaved_reverse_calls_out_of_order_responses_and_typed_events() {
    let tmp = TempDir::new().expect("tempdir");
    let (client_stream, server_stream) = tokio::io::duplex(256 * 1024);
    let (client_read, client_write) = tokio::io::split(client_stream);
    let (server_read, mut server_write) = tokio::io::split(server_stream);

    let opened_urls: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let opened_clone = Arc::clone(&opened_urls);
    let host_handler = Arc::new(
        DefaultReverseHostHandler::new()
            .with_surface("nsh-native-test")
            .with_open_external(move |url| {
                let opened = Arc::clone(&opened_clone);
                async move {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                    opened.lock().expect("lock").push(url);
                    Ok(())
                }
            })
            .with_method("host.browser.ping", |params| async move {
                Ok(json!({ "pong": params["seq"] }))
            }),
    );

    let (reverse_reply_tx, mut reverse_reply_rx) = mpsc::unbounded_channel::<Value>();
    let server_task = tokio::spawn(async move {
        let mut reader = BufReader::new(server_read);
        let mut line = String::new();

        // 1. Complete core.initialize.
        line.clear();
        let n = reader.read_line(&mut line).await.expect("read init");
        assert!(n > 0);
        let init_req: Value = serde_json::from_str(&line).expect("parse init");
        assert_eq!(init_req["method"], "core.initialize");
        let init_res = mock_init_result("0.1.0-rc.55", 16, false);
        write_json_line(
            &mut server_write,
            &json!({
                "jsonrpc": "2.0",
                "id": init_req["id"],
                "result": serde_json::to_value(init_res).expect("init json"),
            }),
        )
        .await;

        // 2. Receive 4 concurrent work requests before answering ANY of them.
        let mut work_reqs = Vec::new();
        while work_reqs.len() < 4 {
            line.clear();
            let n = reader.read_line(&mut line).await.expect("read work");
            assert!(n > 0);
            let msg: Value = serde_json::from_str(&line).expect("parse work");
            work_reqs.push(msg);
        }

        // 3. Interleave reverse host requests + notifications + out-of-order responses.
        write_json_line(
            &mut server_write,
            &json!({
                "jsonrpc": "2.0",
                "id": "rev-ping-1",
                "method": "host.ping",
                "params": {},
            }),
        )
        .await;
        write_json_line(
            &mut server_write,
            &json!({
                "jsonrpc": "2.0",
                "id": "rev-open-2",
                "method": "host.openExternal",
                "params": { "url": "https://auth.example.test/authorize?state=abc" },
            }),
        )
        .await;
        write_json_line(
            &mut server_write,
            &json!({
                "jsonrpc": "2.0",
                "id": "rev-browser-3",
                "method": "host.browser.ping",
                "params": { "seq": 77 },
            }),
        )
        .await;
        write_json_line(
            &mut server_write,
            &json!({
                "jsonrpc": "2.0",
                "id": "rev-missing-4",
                "method": "host.notImplemented",
                "params": {},
            }),
        )
        .await;

        // Emit typed notifications while reverse calls are in flight.
        write_json_line(
            &mut server_write,
            &json!({
                "jsonrpc": "2.0",
                "method": "llm.oauth.prompt",
                "params": {
                    "sessionId": "oauth-sess-1",
                    "providerId": "openai-sub",
                    "authMethod": "oauth_chatgpt",
                    "flow": "pkce",
                    "authorizationUrl": "https://auth.openai.example/pkce",
                },
            }),
        )
        .await;
        write_json_line(
            &mut server_write,
            &json!({
                "jsonrpc": "2.0",
                "method": "host.notification.show",
                "params": {
                    "id": "task-1#1",
                    "title": "Task completed",
                    "body": "Build finished",
                    "routePayload": { "kind": "bot", "workspaceId": "ws-1" },
                },
            }),
        )
        .await;
        write_json_line(
            &mut server_write,
            &json!({
                "jsonrpc": "2.0",
                "method": "settings.changed",
                "params": { "mirror": { "locale": "en-US" } },
            }),
        )
        .await;

        // Reply to the 4 business requests in reverse order (3, 2, 1, 0).
        for req in work_reqs.into_iter().rev() {
            let tag = req["params"]["tag"].clone();
            write_json_line(
                &mut server_write,
                &json!({
                    "jsonrpc": "2.0",
                    "id": req["id"],
                    "result": { "echoTag": tag },
                }),
            )
            .await;
        }

        // Collect all 4 reverse responses from the client.
        let mut received = 0usize;
        while received < 4 {
            line.clear();
            let n = reader.read_line(&mut line).await.expect("read rev reply");
            if n == 0 {
                break;
            }
            let msg: Value = serde_json::from_str(&line).expect("parse rev reply");
            if msg.get("method").is_none() {
                let _ = reverse_reply_tx.send(msg);
                received += 1;
            } else if msg["method"] == "core.shutdown" {
                write_json_line(
                    &mut server_write,
                    &json!({ "jsonrpc": "2.0", "id": msg["id"], "result": { "ok": true } }),
                )
                .await;
                break;
            }
        }

        // Drain optional shutdown frame cleanly.
        loop {
            line.clear();
            let n = reader.read_line(&mut line).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            if let Ok(msg) = serde_json::from_str::<Value>(&line)
                && msg.get("method").and_then(Value::as_str) == Some("core.shutdown")
            {
                write_json_line(
                    &mut server_write,
                    &json!({ "jsonrpc": "2.0", "id": msg["id"], "result": { "ok": true } }),
                )
                .await;
                break;
            }
        }
    });

    let cfg = LocalCoreClientConfig::new(tmp.path())
        .with_transport(TransportMode::Stdio)
        .with_host_handler(host_handler);
    let client = LocalCoreClient::connect_io(client_read, client_write, cfg)
        .await
        .expect("connect_io");

    let mut filtered = client
        .subscribe_prefixes(vec![
            "llm.oauth.".to_owned(),
            "host.notification.".to_owned(),
        ])
        .with_state_changes(false);

    let mut set = tokio::task::JoinSet::new();
    for idx in 0..4usize {
        let c = client.clone();
        set.spawn(async move {
            let res = c
                .request("work.echo", json!({ "tag": format!("job-{idx}") }))
                .await
                .expect("work.echo ok");
            (idx, res["echoTag"].as_str().unwrap_or("").to_owned())
        });
    }

    let mut seen = Vec::new();
    while let Some(joined) = set.join_next().await {
        seen.push(joined.expect("join"));
    }
    seen.sort_by_key(|(idx, _)| *idx);
    assert_eq!(
        seen,
        vec![
            (0, "job-0".to_owned()),
            (1, "job-1".to_owned()),
            (2, "job-2".to_owned()),
            (3, "job-3".to_owned()),
        ]
    );

    let mut rev_replies = Vec::new();
    for _ in 0..4 {
        let reply = tokio::time::timeout(Duration::from_secs(3), reverse_reply_rx.recv())
            .await
            .expect("reverse reply timeout")
            .expect("reverse reply value");
        rev_replies.push(reply);
    }
    let find_rev = |id: &str| {
        rev_replies
            .iter()
            .find(|r| r["id"] == id)
            .cloned()
            .expect("missing reverse reply")
    };
    assert_eq!(find_rev("rev-ping-1")["result"]["ok"], true);
    assert_eq!(
        find_rev("rev-ping-1")["result"]["surface"],
        "nsh-native-test"
    );
    assert_eq!(find_rev("rev-open-2")["result"]["ok"], true);
    assert_eq!(find_rev("rev-browser-3")["result"]["pong"], 77);
    assert_eq!(
        find_rev("rev-missing-4")["error"]["code"],
        crate::protocol::CODE_METHOD_NOT_FOUND
    );
    assert_eq!(
        opened_urls.lock().expect("lock").as_slice(),
        ["https://auth.example.test/authorize?state=abc"]
    );

    // Filtered stream must yield llm.oauth.prompt and host.notification.show,
    // and skip settings.changed.
    let ev1 = tokio::time::timeout(Duration::from_secs(2), filtered.recv())
        .await
        .expect("ev1 timeout")
        .expect("ev1");
    let oauth = ev1.as_oauth_prompt().expect("OAuthPromptEvent");
    assert_eq!(oauth.domain, "llm");
    assert_eq!(oauth.session_id, "oauth-sess-1");
    assert_eq!(oauth.flow, "pkce");
    assert_eq!(oauth.authorization_url, "https://auth.openai.example/pkce");

    let ev2 = tokio::time::timeout(Duration::from_secs(2), filtered.recv())
        .await
        .expect("ev2 timeout")
        .expect("ev2");
    let note = ev2.as_host_notification().expect("HostNotificationEvent");
    assert_eq!(note.id, "task-1#1");
    assert_eq!(note.title, "Task completed");
    assert_eq!(note.body, "Build finished");
    assert_eq!(note.route_payload.expect("route")["workspaceId"], "ws-1");

    // settings.changed must have been filtered out.
    assert!(filtered.try_recv().is_err());

    client.shutdown(false).await.expect("shutdown");
    let _ = tokio::time::timeout(Duration::from_secs(2), server_task).await;
}

#[tokio::test]
async fn request_cancellable_emits_cancel_notification_and_preserves_stream() {
    let tmp = TempDir::new().expect("tempdir");
    let (client_stream, server_stream) = tokio::io::duplex(64 * 1024);
    let (client_read, client_write) = tokio::io::split(client_stream);
    let (server_read, mut server_write) = tokio::io::split(server_stream);

    let (cancel_seen_tx, cancel_seen_rx) = oneshot::channel::<Value>();
    let server_task = tokio::spawn(async move {
        let mut reader = BufReader::new(server_read);
        let mut line = String::new();

        // core.initialize
        line.clear();
        reader.read_line(&mut line).await.expect("init");
        let init_req: Value = serde_json::from_str(&line).expect("parse init");
        write_json_line(
            &mut server_write,
            &json!({
                "jsonrpc": "2.0",
                "id": init_req["id"],
                "result": serde_json::to_value(mock_init_result("0.1.0-rc.55", 16, false)).unwrap(),
            }),
        )
        .await;

        // Receive slow request but intentionally delay answering it.
        line.clear();
        reader.read_line(&mut line).await.expect("slow req");
        let slow_req: Value = serde_json::from_str(&line).expect("parse slow");
        let slow_id = slow_req["id"].clone();

        // Expect $/cancelRequest for slow_id.
        line.clear();
        reader.read_line(&mut line).await.expect("cancel notice");
        let cancel_msg: Value = serde_json::from_str(&line).expect("parse cancel");
        let _ = cancel_seen_tx.send(cancel_msg);

        // Send a late response for the already-cancelled request — client must ignore it cleanly.
        write_json_line(
            &mut server_write,
            &json!({ "jsonrpc": "2.0", "id": slow_id, "result": { "late": true } }),
        )
        .await;

        // Next request must succeed normally on the same stream.
        line.clear();
        reader.read_line(&mut line).await.expect("followup");
        let followup: Value = serde_json::from_str(&line).expect("parse followup");
        write_json_line(
            &mut server_write,
            &json!({
                "jsonrpc": "2.0",
                "id": followup["id"],
                "result": { "healthy": true },
            }),
        )
        .await;
    });

    let cfg = LocalCoreClientConfig::new(tmp.path()).with_transport(TransportMode::Stdio);
    let client = LocalCoreClient::connect_io(client_read, client_write, cfg)
        .await
        .expect("connect_io");

    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        cancel_trigger.cancel();
    });

    let err = client
        .request_cancellable("slow.op", json!({}), cancel)
        .await
        .expect_err("expected cancellation");
    assert_eq!(err, LocalCoreError::Cancelled);

    let cancel_notice = tokio::time::timeout(Duration::from_secs(2), cancel_seen_rx)
        .await
        .expect("cancel notice timeout")
        .expect("cancel notice");
    assert_eq!(cancel_notice["method"], "$/cancelRequest");
    assert!(cancel_notice["params"]["id"].is_u64());

    let ok = client
        .request("followup.ping", json!({}))
        .await
        .expect("followup ok");
    assert_eq!(ok["healthy"], true);

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(2), server_task).await;
}

#[tokio::test]
async fn slow_subscriber_lags_without_blocking_reader_or_rpcs() {
    let tmp = TempDir::new().expect("tempdir");
    let (client_stream, server_stream) = tokio::io::duplex(64 * 1024);
    let (client_read, client_write) = tokio::io::split(client_stream);
    let (server_read, mut server_write) = tokio::io::split(server_stream);

    let server_task = tokio::spawn(async move {
        let mut reader = BufReader::new(server_read);
        let mut line = String::new();
        reader.read_line(&mut line).await.expect("init");
        let init_req: Value = serde_json::from_str(&line).expect("parse init");
        write_json_line(
            &mut server_write,
            &json!({
                "jsonrpc": "2.0",
                "id": init_req["id"],
                "result": serde_json::to_value(mock_init_result("0.1.0-rc.55", 16, false)).unwrap(),
            }),
        )
        .await;

        line.clear();
        reader.read_line(&mut line).await.expect("burst req");
        let req: Value = serde_json::from_str(&line).expect("parse burst");
        for i in 0..32u32 {
            write_json_line(
                &mut server_write,
                &json!({
                    "jsonrpc": "2.0",
                    "method": "project.bot.tick",
                    "params": { "seq": i },
                }),
            )
            .await;
        }
        write_json_line(
            &mut server_write,
            &json!({ "jsonrpc": "2.0", "id": req["id"], "result": { "done": 32 } }),
        )
        .await;
    });

    let cfg = LocalCoreClientConfig::new(tmp.path())
        .with_transport(TransportMode::Stdio)
        .with_event_channel_capacity(4);
    let client = LocalCoreClient::connect_io(client_read, client_write, cfg)
        .await
        .expect("connect_io");

    // Subscribe and intentionally do not read until after the burst finishes.
    let mut slow_rx = client.subscribe();
    let res = client
        .request("burst.trigger", json!({}))
        .await
        .expect("rpc must not block on slow subscriber");
    assert_eq!(res["done"], 32);

    let lagged = slow_rx.recv().await;
    assert!(
        matches!(lagged, Err(broadcast::error::RecvError::Lagged(n)) if n > 0),
        "expected Lagged error, got {lagged:?}"
    );

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(2), server_task).await;
}

#[tokio::test]
async fn timeout_triggers_health_probe_and_tears_down_unresponsive_connection() {
    let tmp = TempDir::new().expect("tempdir");
    let (client_stream, server_stream) = tokio::io::duplex(64 * 1024);
    let (client_read, client_write) = tokio::io::split(client_stream);
    let (server_read, mut server_write) = tokio::io::split(server_stream);

    let (ping_seen_tx, ping_seen_rx) = oneshot::channel::<bool>();
    let server_task = tokio::spawn(async move {
        let mut reader = BufReader::new(server_read);
        let mut line = String::new();
        reader.read_line(&mut line).await.expect("init");
        let init_req: Value = serde_json::from_str(&line).expect("parse init");
        write_json_line(
            &mut server_write,
            &json!({
                "jsonrpc": "2.0",
                "id": init_req["id"],
                "result": serde_json::to_value(mock_init_result("0.1.0-rc.55", 16, false)).unwrap(),
            }),
        )
        .await;

        // Read hung business request and ignore it.
        line.clear();
        reader.read_line(&mut line).await.expect("hung req");
        // Expect automatic core.ping health probe; ignore it too so connection resets.
        line.clear();
        let n = reader.read_line(&mut line).await.unwrap_or(0);
        if n > 0
            && let Ok(msg) = serde_json::from_str::<Value>(&line)
            && msg["method"] == "core.ping"
        {
            let _ = ping_seen_tx.send(true);
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    });

    let mut cfg = LocalCoreClientConfig::new(tmp.path())
        .with_transport(TransportMode::Daemon)
        .with_request_timeout(Duration::from_millis(80))
        .with_max_reconnect_attempts(0);
    cfg.health_probe_timeout = Duration::from_millis(80);
    let client = LocalCoreClient::connect_io(client_read, client_write, cfg)
        .await
        .expect("connect_io");
    let mut events = client.subscribe();

    let err = client
        .request("hung.method", json!({}))
        .await
        .expect_err("expected timeout");
    assert!(matches!(err, LocalCoreError::Timeout { .. }), "{err:?}");

    assert!(
        tokio::time::timeout(Duration::from_secs(2), ping_seen_rx)
            .await
            .expect("ping probe timeout")
            .expect("ping probe seen")
    );

    let disconnected = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(LocalCoreEvent::StateChanged(ConnectionState::Disconnected { .. })) =
                events.recv().await
            {
                return true;
            }
        }
    })
    .await
    .expect("expected Disconnected state after failed health probe");
    assert!(disconnected);

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(2), server_task).await;
}

#[tokio::test]
async fn t6_rebind_bundle_contract_and_mismatch_fail_closed() {
    let tmp = TempDir::new().expect("tempdir");
    let (client_stream, server_stream) = tokio::io::duplex(64 * 1024);
    let (client_read, client_write) = tokio::io::split(client_stream);
    let (server_read, mut server_write) = tokio::io::split(server_stream);

    let valid_cdhash = "0123456789abcdef0123456789abcdef01234567";
    let expected_bundle = BundleIdentity {
        executable: PathBuf::from("/Applications/Peer Agent.app/Contents/MacOS/Peer Agent"),
        resources: PathBuf::from("/Applications/Peer Agent.app/Contents/Resources"),
        native_cdhash: valid_cdhash.to_owned(),
    };
    let wire = serde_json::to_value(&expected_bundle).expect("serialize bundle");
    assert_eq!(
        wire,
        json!({
            "executable": "/Applications/Peer Agent.app/Contents/MacOS/Peer Agent",
            "resources": "/Applications/Peer Agent.app/Contents/Resources",
            "nativeCdhash": valid_cdhash,
        })
    );

    let server_task = tokio::spawn(async move {
        let mut reader = BufReader::new(server_read);
        let mut line = String::new();
        reader.read_line(&mut line).await.expect("init");
        let init_req: Value = serde_json::from_str(&line).expect("parse init");
        write_json_line(
            &mut server_write,
            &json!({
                "jsonrpc": "2.0",
                "id": init_req["id"],
                "result": serde_json::to_value(mock_init_result("0.1.0-rc.55", 16, false)).unwrap(),
            }),
        )
        .await;

        // First rebind succeeds with matching boundCdhash.
        line.clear();
        reader.read_line(&mut line).await.expect("rebind 1");
        let req1: Value = serde_json::from_str(&line).expect("parse rebind 1");
        assert_eq!(req1["method"], "core.rebindBundle");
        assert_eq!(req1["params"]["nativeCdhash"], valid_cdhash);
        write_json_line(
            &mut server_write,
            &json!({
                "jsonrpc": "2.0",
                "id": req1["id"],
                "result": { "boundCdhash": valid_cdhash },
            }),
        )
        .await;

        // Second rebind returns mismatched boundCdhash -> client must fail closed!
        line.clear();
        reader.read_line(&mut line).await.expect("rebind 2");
        let req2: Value = serde_json::from_str(&line).expect("parse rebind 2");
        write_json_line(
            &mut server_write,
            &json!({
                "jsonrpc": "2.0",
                "id": req2["id"],
                "result": { "boundCdhash": "ffffffffffffffffffffffffffffffffffffffff" },
            }),
        )
        .await;
    });

    let cfg = LocalCoreClientConfig::new(tmp.path()).with_transport(TransportMode::Stdio);
    let client = LocalCoreClient::connect_io(client_read, client_write, cfg)
        .await
        .expect("connect_io");

    let ok = client
        .rebind_bundle(expected_bundle.clone())
        .await
        .expect("matching rebind must succeed");
    assert_eq!(ok["boundCdhash"], valid_cdhash);

    let err = client
        .rebind_bundle(expected_bundle)
        .await
        .expect_err("mismatched boundCdhash must fail closed");
    assert!(
        matches!(err, LocalCoreError::BundleBindingInvalid { .. }),
        "expected BundleBindingInvalid, got {err:?}"
    );

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(2), server_task).await;
}

#[test]
fn t6_p01_bundle_non_bundle_paths_parsers_and_negative_tamper_guards() {
    // 1. Non-bundle dev/test paths safely return Ok(None).
    assert_eq!(
        collect_current_bundle_identity(DEFAULT_MACOS_TEAM_OU, None).expect("dev test path"),
        None
    );
    assert_eq!(
        p01_bundle::validate_bundle_layout_paths(Path::new("/usr/local/bin/peer-native"))
            .expect("cli path"),
        None
    );
    assert_eq!(
        collect_bundle_identity_for_executable(
            Path::new("/tmp/target/debug/peer-native"),
            DEFAULT_MACOS_TEAM_OU,
            None,
        )
        .expect("non-bundle path"),
        None
    );

    // 2. Traversal and relative bundle paths fail closed.
    assert!(matches!(
        p01_bundle::validate_bundle_layout_paths(Path::new(
            "/Applications/Peer Agent.app/Contents/MacOS/../MacOS/Peer Agent"
        )),
        Err(LocalCoreError::BundleBindingInvalid { .. })
    ));
    assert!(matches!(
        p01_bundle::validate_bundle_layout_paths(Path::new(
            "Peer Agent.app/Contents/MacOS/Peer Agent"
        )),
        Err(LocalCoreError::BundleBindingInvalid { .. })
    ));

    // 3. Codesign dvv parser & validator positive + negative cases.
    let valid_dvv = "\
Executable=/Applications/Peer Agent.app/Contents/Resources/bin/peer-native
Identifier=peer-native
Format=Mach-O thin (arm64)
CodeDirectory v=20500 size=1234 flags=0x10000(runtime) hashes=32+7 location=embedded
CDHash=A1B2C3D4E5F60718293A4B5C6D7E8F9012345678
TeamIdentifier=82672N97RP
";
    let parsed = p01_bundle::parse_codesign_dvv(valid_dvv);
    assert_eq!(parsed.identifier.as_deref(), Some("peer-native"));
    assert_eq!(parsed.team_identifier.as_deref(), Some("82672N97RP"));
    assert_eq!(
        parsed.cdhash.as_deref(),
        Some("a1b2c3d4e5f60718293a4b5c6d7e8f9012345678")
    );
    assert_eq!(
        p01_bundle::validate_codesign_info(&parsed, DEFAULT_MACOS_TEAM_OU, "peer-native")
            .expect("valid codesign info"),
        "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678"
    );

    // Wrong Team OU rejected.
    assert!(matches!(
        p01_bundle::validate_codesign_info(&parsed, "WRONGTEAM9", "peer-native"),
        Err(LocalCoreError::BundleBindingInvalid { .. })
    ));
    // Wrong identifier rejected.
    assert!(matches!(
        p01_bundle::validate_codesign_info(&parsed, DEFAULT_MACOS_TEAM_OU, "other-bin"),
        Err(LocalCoreError::BundleBindingInvalid { .. })
    ));
    // Ad-hoc (TeamIdentifier=not set) rejected.
    let adhoc_dvv = "\
Identifier=peer-native
CDHash=a1b2c3d4e5f60718293a4b5c6d7e8f9012345678
TeamIdentifier=not set
";
    let adhoc = p01_bundle::parse_codesign_dvv(adhoc_dvv);
    assert!(adhoc.team_identifier.is_none());
    assert!(matches!(
        p01_bundle::validate_codesign_info(&adhoc, DEFAULT_MACOS_TEAM_OU, "peer-native"),
        Err(LocalCoreError::BundleBindingInvalid { .. })
    ));
    // Malformed CDHash rejected.
    let bad_hash = p01_bundle::parse_codesign_dvv(
        "Identifier=peer-native\nTeamIdentifier=82672N97RP\nCDHash=not-a-valid-hash\n",
    );
    assert!(matches!(
        p01_bundle::validate_codesign_info(&bad_hash, DEFAULT_MACOS_TEAM_OU, "peer-native"),
        Err(LocalCoreError::BundleBindingInvalid { .. })
    ));

    // 4. lipo archs & helper version marker checks.
    assert!(p01_bundle::validate_lipo_archs("arm64\n", "arm64").is_ok());
    assert!(p01_bundle::validate_lipo_archs("x86_64 arm64\n", "arm64").is_err());
    assert!(
        p01_bundle::validate_helper_version_marker(
            b"\0peer-helper-version:0.1.0-rc.55!\0",
            "0.1.0-rc.55"
        )
        .is_ok()
    );
    assert!(
        p01_bundle::validate_helper_version_marker(b"tampered-helper-binary", "0.1.0-rc.55")
            .is_err()
    );

    // 5. Fake .app layout with missing / symlinked / non-executable siblings fails closed.
    let tmp = TempDir::new().expect("tempdir");
    let root = fs::canonicalize(tmp.path()).expect("canonicalize");
    let app = root.join("Peer Agent.app");
    let host_exe = app.join("Contents/MacOS/Peer Agent");
    let bin_dir = app.join("Contents/Resources/bin");
    fs::create_dir_all(host_exe.parent().expect("macos dir")).expect("mkdir macos");
    fs::create_dir_all(&bin_dir).expect("mkdir bin");
    fs::write(&host_exe, b"fake-host").expect("write host");

    let paths = p01_bundle::validate_bundle_layout_paths(&host_exe)
        .expect("layout ok")
        .expect("bundle paths");
    assert_eq!(paths.native, bin_dir.join("peer-native"));
    assert_eq!(paths.helper, bin_dir.join("peer-credential-helper"));

    // Missing peer-native & peer-credential-helper fail check_regular_executable.
    assert!(p01_bundle::check_regular_executable(&paths.native).is_err());
    assert!(p01_bundle::check_regular_executable(&paths.helper).is_err());

    #[cfg(unix)]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};
        // Non-executable file fails.
        fs::write(&paths.native, b"not-exec").expect("write native");
        fs::set_permissions(&paths.native, fs::Permissions::from_mode(0o600)).expect("chmod 600");
        assert!(p01_bundle::check_regular_executable(&paths.native).is_err());

        // Group/world-writable executable fails.
        fs::set_permissions(&paths.native, fs::Permissions::from_mode(0o777)).expect("chmod 777");
        assert!(p01_bundle::check_regular_executable(&paths.native).is_err());

        // Symlinked helper fails.
        symlink(&paths.native, &paths.helper).expect("symlink helper");
        assert!(p01_bundle::check_regular_executable(&paths.helper).is_err());

        // On macOS, even a complete fake bundle with unsigned/ad-hoc executables fails closed.
        #[cfg(target_os = "macos")]
        {
            fs::remove_file(&paths.helper).expect("rm symlink");
            fs::copy("/bin/sleep", &host_exe).expect("copy host");
            fs::copy("/bin/sleep", &paths.native).expect("copy native");
            fs::copy("/bin/sleep", &paths.helper).expect("copy helper");
            fs::set_permissions(&host_exe, fs::Permissions::from_mode(0o700)).expect("chmod");
            fs::set_permissions(&paths.native, fs::Permissions::from_mode(0o700)).expect("chmod");
            fs::set_permissions(&paths.helper, fs::Permissions::from_mode(0o700)).expect("chmod");
            let err = collect_bundle_identity_for_executable(
                &host_exe,
                DEFAULT_MACOS_TEAM_OU,
                Some("0.1.0-rc.55"),
            )
            .expect_err("unsigned fake macOS bundle must fail closed");
            assert!(
                matches!(err, LocalCoreError::BundleBindingInvalid { .. }),
                "expected BundleBindingInvalid, got {err:?}"
            );
        }
    }
}

#[test]
fn lifecycle_semver_cutover_preflight_writer_floor_and_start_time_checks() {
    use std::cmp::Ordering;

    // SemVer 2.0.0 comparison.
    assert_eq!(
        lifecycle::compare_semver("0.1.0-rc.54", "0.1.0-rc.55"),
        Some(Ordering::Less)
    );
    assert_eq!(
        lifecycle::compare_semver("0.1.0-rc.55", "0.1.0"),
        Some(Ordering::Less)
    );
    assert_eq!(
        lifecycle::compare_semver("v0.1.0-rc.55+abc", "0.1.0-rc.55"),
        Some(Ordering::Equal)
    );
    assert!(lifecycle::daemon_version_is_older(
        "0.1.0-rc.54",
        "0.1.0-rc.55"
    ));
    assert!(!lifecycle::daemon_version_is_older(
        "0.1.0-rc.55",
        "0.1.0-rc.55"
    ));
    assert!(!lifecycle::daemon_version_is_older(
        "0.2.0-rc.1",
        "0.1.0-rc.55"
    ));

    // Offline cutover line parser.
    assert!(
        lifecycle::parse_offline_cutover_line(
            r#"peer core --daemon: {"code":"offline_cutover_required","userVersion":9}"#
        )
        .is_some()
    );
    assert!(
        lifecycle::parse_offline_cutover_line(
            r#"peer: {"code":"offline_cutover_required","userVersion":1}"#
        )
        .is_some()
    );
    assert!(
        lifecycle::parse_offline_cutover_line(
            r#"peer: {"code":"offline_cutover_required","userVersion":10}"#
        )
        .is_none()
    );

    // Offline cutover read-only preflight must detect v1..v9 without creating any sidecars.
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("project-runtime");
    fs::create_dir_all(&runtime_dir).expect("mkdir");
    let db_path = runtime_dir.join("matters.sqlite");
    let mut header = [0u8; 100];
    header[..16].copy_from_slice(b"SQLite format 3\0");
    header[60..64].copy_from_slice(&9i32.to_be_bytes());
    fs::write(&db_path, header).expect("write legacy header");

    let err = lifecycle::check_offline_cutover_preflight(tmp.path())
        .expect_err("legacy v9 matters.sqlite must trigger OfflineCutoverRequired");
    assert!(matches!(err, LocalCoreError::OfflineCutoverRequired { .. }));
    assert_eq!(fs::read(&db_path).expect("read header"), header);
    assert_eq!(
        fs::read_dir(&runtime_dir).expect("readdir").count(),
        1,
        "preflight must not create any SQLite sidecars"
    );

    // Version 10 passes preflight cleanly.
    header[60..64].copy_from_slice(&10i32.to_be_bytes());
    fs::write(&db_path, header).expect("write v10 header");
    assert!(lifecycle::check_offline_cutover_preflight(tmp.path()).is_ok());

    // Memory writer guard floor check.
    let init_low = mock_init_result("0.1.0-rc.40", 12, false);
    assert!(matches!(
        lifecycle::validate_memory_writer_guard(tmp.path(), &init_low, 16),
        Err(LocalCoreError::MemoryWriterFloorUnsupported {
            required: 16,
            actual: Some(12),
        })
    ));
    let init_ok = mock_init_result("0.1.0-rc.55", 16, false);
    assert!(lifecycle::validate_memory_writer_guard(tmp.path(), &init_ok, 16).is_ok());

    // ps lstart UTC matching.
    assert!(lifecycle::matches_recorded_start(
        "Sat Dec 19 04:10:15 2026",
        "2026-12-19T04:10:19.250Z"
    ));
    assert!(!lifecycle::matches_recorded_start(
        "Sat Dec 19 02:10:15 2026",
        "2026-12-19T04:10:19.250Z"
    ));

    // Unix PID identity guard must refuse self PID and unrelated processes.
    #[cfg(unix)]
    {
        let self_desc = DaemonDescriptor {
            version: 1,
            pid: std::process::id(),
            server_version: "0.1.0-rc.54".to_owned(),
            transport: "unix".to_owned(),
            endpoint: "/tmp/nonexistent.sock".to_owned(),
            auth_token: "token".to_owned(),
            started_at: chrono::Utc::now().to_rfc3339(),
        };
        assert!(lifecycle::unix_handoff::verify_unix_daemon_identity_sync(&self_desc).is_none());
    }
}

#[test]
fn host_handler_parsers_and_unconfigured_open_external_return_structured_error() {
    // Unconfigured openExternal must return structured error, not panic.
    let handler = DefaultReverseHostHandler::new();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let err = rt
        .block_on(handler.handle(
            "host.openExternal",
            json!({ "url": "https://example.test" }),
        ))
        .expect_err("unconfigured openExternal must error");
    assert_eq!(err.code, crate::protocol::CODE_HOST_CALL_FAILED);

    let invalid = rt
        .block_on(handler.handle("host.openExternal", json!({})))
        .expect_err("missing url must return invalid_params");
    assert_eq!(invalid.code, crate::protocol::CODE_INVALID_PARAMS);

    // Device OAuth prompt + authorizeUrl alias parsing.
    let ev = LocalCoreEvent::Notification {
        method: "llm.oauth.prompt".to_owned(),
        params: json!({
            "sessionId": "dev-sess-9",
            "flow": "device",
            "authorizeUrl": "https://accounts.example/device",
            "userCode": "ABCD-1234",
            "expiresAt": "2026-12-19T05:00:00Z",
        }),
    };
    let parsed = ev.as_oauth_prompt().expect("device oauth prompt");
    assert_eq!(parsed.flow, "device");
    assert_eq!(parsed.user_code.as_deref(), Some("ABCD-1234"));
    assert_eq!(parsed.authorization_url, "https://accounts.example/device");
}

struct GatedWriter<W> {
    inner: W,
    gate: Arc<tokio::sync::Notify>,
    paused: Arc<std::sync::atomic::AtomicBool>,
    pause_after_first_write: bool,
    wrote_once: bool,
}

impl<W> GatedWriter<W> {
    fn new(
        inner: W,
        paused: Arc<std::sync::atomic::AtomicBool>,
        gate: Arc<tokio::sync::Notify>,
    ) -> Self {
        Self {
            inner,
            gate,
            paused,
            pause_after_first_write: false,
            wrote_once: false,
        }
    }

    fn pause_after_handshake(mut self) -> Self {
        self.pause_after_first_write = true;
        self
    }
}

impl<W: tokio::io::AsyncWrite + Unpin> tokio::io::AsyncWrite for GatedWriter<W> {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        if self.paused.load(std::sync::atomic::Ordering::SeqCst) {
            let fut = self.gate.notified();
            tokio::pin!(fut);
            let _ = std::future::Future::poll(fut, cx);
            if self.paused.load(std::sync::atomic::Ordering::SeqCst) {
                return std::task::Poll::Pending;
            }
        }
        let res = std::pin::Pin::new(&mut self.inner).poll_write(cx, buf);
        if matches!(res, std::task::Poll::Ready(Ok(n)) if n > 0)
            && self.pause_after_first_write
            && !self.wrote_once
        {
            self.wrote_once = true;
        }
        res
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        if self.paused.load(std::sync::atomic::Ordering::SeqCst) {
            let fut = self.gate.notified();
            tokio::pin!(fut);
            let _ = std::future::Future::poll(fut, cx);
            if self.paused.load(std::sync::atomic::Ordering::SeqCst) {
                return std::task::Poll::Pending;
            }
        }
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[tokio::test]
async fn w0_priority_control_lane_preempts_normal_queue_and_applies_bounded_backpressure() {
    assert!(is_priority_control_method("project.bot.stopResponse"));
    assert!(is_priority_control_method("project.bot.cancelSession"));
    assert!(is_priority_control_method("$/cancelRequest"));
    assert!(is_priority_control_method("core.ping"));
    assert!(is_priority_control_method("core.shutdown"));
    assert!(!is_priority_control_method("file.read"));
    assert!(!is_priority_control_method("project.bot.list"));

    let tmp = TempDir::new().expect("tempdir");
    let (client_stream, server_stream) = tokio::io::duplex(256 * 1024);
    let (client_read, client_write) = tokio::io::split(client_stream);
    let (server_read, mut server_write) = tokio::io::split(server_stream);

    let paused = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let gate = Arc::new(tokio::sync::Notify::new());
    let gated_write = GatedWriter::new(client_write, Arc::clone(&paused), Arc::clone(&gate))
        .pause_after_handshake();

    let (observed_tx, observed_rx) = oneshot::channel::<Vec<String>>();
    let server_task = tokio::spawn(async move {
        let mut reader = BufReader::new(server_read);
        let mut line = String::new();
        reader.read_line(&mut line).await.expect("init");
        let init_req: Value = serde_json::from_str(&line).expect("parse init");
        write_json_line(
            &mut server_write,
            &json!({
                "jsonrpc": "2.0",
                "id": init_req["id"],
                "result": serde_json::to_value(mock_init_result("0.1.0-rc.55", 16, false)).unwrap(),
            }),
        )
        .await;

        let mut methods = Vec::new();
        while methods.len() < 4 {
            line.clear();
            let n = reader.read_line(&mut line).await.expect("read msg");
            if n == 0 {
                break;
            }
            let msg: Value = serde_json::from_str(&line).expect("parse msg");
            if let Some(m) = msg.get("method").and_then(Value::as_str) {
                methods.push(m.to_owned());
            }
            if let Some(id) = msg.get("id") {
                write_json_line(
                    &mut server_write,
                    &json!({ "jsonrpc": "2.0", "id": id, "result": { "ok": true } }),
                )
                .await;
            }
        }
        let _ = observed_tx.send(methods);
    });

    let cfg = LocalCoreClientConfig::new(tmp.path())
        .with_transport(TransportMode::Stdio)
        .with_heartbeat_interval(None)
        .with_write_enqueue_timeout(Duration::from_millis(40));
    let client = LocalCoreClient::connect_io_with_writer_limits(
        client_read,
        gated_write,
        cfg,
        1,
        4,
        1024 * 1024,
        1024 * 1024,
    )
    .await
    .expect("connect_io_with_writer_limits");

    // Pause the underlying writer so queued frames accumulate deterministically.
    paused.store(true, std::sync::atomic::Ordering::SeqCst);

    // 1st normal frame is dequeued by the writer task and blocks on the paused sink.
    client
        .notify("work.bulk.1", json!({ "idx": 1 }))
        .await
        .expect("bulk 1 enters in-flight write");
    tokio::time::sleep(Duration::from_millis(15)).await;

    // 2nd normal frame fills the capacity=1 normal channel.
    client
        .notify("work.bulk.2", json!({ "idx": 2 }))
        .await
        .expect("bulk 2 fills bounded normal queue");

    // 3rd normal frame MUST hit explicit bounded backpressure instead of hanging/OOMing.
    let bp = client
        .notify("work.bulk.3", json!({ "idx": 3 }))
        .await
        .expect_err("expected Backpressure when bounded normal queue is full");
    assert!(
        matches!(bp, LocalCoreError::Backpressure { ref method, .. } if method == "work.bulk.3"),
        "expected Backpressure for work.bulk.3, got {bp:?}"
    );

    // High-priority control frames MUST enqueue even while normal queue is full
    // AND preempt work.bulk.2 once the writer resumes!
    client
        .notify("project.bot.stopResponse", json!({ "workspaceId": "ws-1" }))
        .await
        .expect("stopResponse must use dedicated priority lane");
    client
        .notify("$/cancelRequest", json!({ "id": 99 }))
        .await
        .expect("$/cancelRequest must use dedicated priority lane");

    paused.store(false, std::sync::atomic::Ordering::SeqCst);
    gate.notify_waiters();

    let order = tokio::time::timeout(Duration::from_secs(2), observed_rx)
        .await
        .expect("observed order timeout")
        .expect("observed order");
    assert_eq!(order[0], "work.bulk.1", "in-flight frame completes first");
    assert_eq!(
        order[1], "project.bot.stopResponse",
        "priority stopResponse must preempt queued work.bulk.2: {order:?}"
    );
    assert_eq!(
        order[2], "$/cancelRequest",
        "priority $/cancelRequest must preempt queued work.bulk.2: {order:?}"
    );
    assert_eq!(order[3], "work.bulk.2");

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(2), server_task).await;
}

#[tokio::test]
async fn w0_background_idle_heartbeat_and_probe_now_liveness_and_teardown() {
    let tmp = TempDir::new().expect("tempdir");
    let (client_stream, server_stream) = tokio::io::duplex(64 * 1024);
    let (client_read, client_write) = tokio::io::split(client_stream);
    let (server_read, mut server_write) = tokio::io::split(server_stream);

    let (ping_count_tx, mut ping_count_rx) = mpsc::unbounded_channel::<u32>();
    let hang_pings = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let hang_clone = Arc::clone(&hang_pings);

    let server_task = tokio::spawn(async move {
        let mut reader = BufReader::new(server_read);
        let mut line = String::new();
        reader.read_line(&mut line).await.expect("init");
        let init_req: Value = serde_json::from_str(&line).expect("parse init");
        write_json_line(
            &mut server_write,
            &json!({
                "jsonrpc": "2.0",
                "id": init_req["id"],
                "result": serde_json::to_value(mock_init_result("0.1.0-rc.55", 16, false)).unwrap(),
            }),
        )
        .await;

        let mut pings = 0u32;
        loop {
            line.clear();
            let n = reader.read_line(&mut line).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            if let Ok(msg) = serde_json::from_str::<Value>(&line)
                && msg.get("method").and_then(Value::as_str) == Some("core.ping")
            {
                pings += 1;
                let _ = ping_count_tx.send(pings);
                if !hang_clone.load(std::sync::atomic::Ordering::SeqCst) {
                    write_json_line(
                        &mut server_write,
                        &json!({ "jsonrpc": "2.0", "id": msg["id"], "result": { "ok": true } }),
                    )
                    .await;
                }
            }
        }
    });

    let mut cfg = LocalCoreClientConfig::new(tmp.path())
        .with_transport(TransportMode::Daemon)
        .with_heartbeat_interval(Some(Duration::from_millis(45)))
        .with_max_reconnect_attempts(0);
    cfg.health_probe_timeout = Duration::from_millis(70);

    let client = LocalCoreClient::connect_io(client_read, client_write, cfg)
        .await
        .expect("connect_io");
    let mut events = client.subscribe_events();

    // Wait for automatic idle heartbeat core.ping.
    let first_ping = tokio::time::timeout(Duration::from_secs(2), ping_count_rx.recv())
        .await
        .expect("idle heartbeat timeout")
        .expect("idle heartbeat count");
    assert_eq!(first_ping, 1);

    // Explicit OS-wake probe_now() succeeds when connection is healthy.
    client
        .probe_now()
        .await
        .expect("probe_now succeeds on healthy connection");

    // Simulate dead socket after OS sleep: server ignores pings -> probe_now fails & tears down.
    hang_pings.store(true, std::sync::atomic::Ordering::SeqCst);
    let err = client
        .probe_now()
        .await
        .expect_err("probe_now must fail on dead connection");
    assert!(matches!(err, LocalCoreError::Timeout { .. }), "{err:?}");

    let saw_disconnected = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(LocalCoreEvent::StateChanged(ConnectionState::Disconnected { .. })) =
                events.recv().await
            {
                return true;
            }
        }
    })
    .await
    .expect("expected Disconnected after failed probe_now");
    assert!(saw_disconnected);

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(2), server_task).await;
}

#[tokio::test]
async fn w0_filtered_receiver_emits_resync_required_on_lag_and_connected_exposes_generation() {
    let tmp = TempDir::new().expect("tempdir");
    let (client_stream, server_stream) = tokio::io::duplex(64 * 1024);
    let (client_read, client_write) = tokio::io::split(client_stream);
    let (server_read, mut server_write) = tokio::io::split(server_stream);

    let server_task = tokio::spawn(async move {
        let mut reader = BufReader::new(server_read);
        let mut line = String::new();
        reader.read_line(&mut line).await.expect("init");
        let init_req: Value = serde_json::from_str(&line).expect("parse init");
        write_json_line(
            &mut server_write,
            &json!({
                "jsonrpc": "2.0",
                "id": init_req["id"],
                "result": serde_json::to_value(mock_init_result("0.1.0-rc.55", 16, false)).unwrap(),
            }),
        )
        .await;

        line.clear();
        reader.read_line(&mut line).await.expect("burst req");
        let req: Value = serde_json::from_str(&line).expect("parse burst");
        for seq in 0..24u32 {
            write_json_line(
                &mut server_write,
                &json!({
                    "jsonrpc": "2.0",
                    "method": "project.bot.delta",
                    "params": { "seq": seq },
                }),
            )
            .await;
        }
        write_json_line(
            &mut server_write,
            &json!({ "jsonrpc": "2.0", "id": req["id"], "result": { "ok": true } }),
        )
        .await;
    });

    let cfg = LocalCoreClientConfig::new(tmp.path())
        .with_transport(TransportMode::Stdio)
        .with_heartbeat_interval(None)
        .with_event_channel_capacity(4);
    let client = LocalCoreClient::connect_io(client_read, client_write, cfg)
        .await
        .expect("connect_io");

    // Verify initial Connected generation == 1.
    assert!(
        matches!(
            client.state(),
            ConnectionState::Connected { generation: 1, .. }
        ),
        "expected generation 1, got {:?}",
        client.state()
    );

    let mut events_async = client.subscribe_events().with_state_changes(false);
    let mut events_sync = client
        .subscribe_prefixes(vec!["project.bot.".to_owned()])
        .with_state_changes(false);

    client
        .request("burst.fire", json!({}))
        .await
        .expect("burst request");

    // Both recv() and try_recv() MUST surface LocalCoreEvent::ResyncRequired { lagged }.
    let ev_async = tokio::time::timeout(Duration::from_secs(2), events_async.recv())
        .await
        .expect("resync timeout")
        .expect("resync event");
    assert!(
        matches!(ev_async, LocalCoreEvent::ResyncRequired { lagged } if lagged > 0),
        "expected ResyncRequired from recv(), got {ev_async:?}"
    );

    let ev_sync = events_sync.try_recv().expect("try_recv resync");
    assert!(
        matches!(ev_sync, LocalCoreEvent::ResyncRequired { lagged } if lagged > 0),
        "expected ResyncRequired from try_recv(), got {ev_sync:?}"
    );

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(2), server_task).await;
}

#[cfg(unix)]
#[tokio::test]
async fn w0_macos_bundle_fingerprint_fast_path_relocation_rebind_and_fail_closed() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().expect("tempdir");
    let root = fs::canonicalize(tmp.path()).expect("canonicalize");
    let app_a = root.join("Peer Agent.app");
    let exe_a = app_a.join("Contents/MacOS/Peer Agent");
    let res_a = app_a.join("Contents/Resources");
    let bin_a = res_a.join("bin");
    fs::create_dir_all(exe_a.parent().expect("macos")).expect("mkdir macos");
    fs::create_dir_all(&bin_a).expect("mkdir bin");
    for f in [
        &exe_a,
        &bin_a.join(p01_bundle::NATIVE_BINARY_IDENTIFIER),
        &bin_a.join(p01_bundle::HELPER_BINARY_IDENTIFIER),
    ] {
        fs::write(f, b"#!/bin/sh\n").expect("write bin");
        fs::set_permissions(f, fs::Permissions::from_mode(0o700)).expect("chmod 700");
    }

    let valid_cdhash = "0123456789abcdef0123456789abcdef01234567";
    let host_cdhash = "1111111111111111111111111111111111111111";
    let helper_cdhash = "2222222222222222222222222222222222222222";
    let identity_a = BundleIdentity {
        executable: exe_a.clone(),
        resources: res_a.clone(),
        native_cdhash: valid_cdhash.to_owned(),
    };
    let fp_a = compute_bundle_fingerprint(&identity_a).expect("fp_a");

    let (client_stream, server_stream) = tokio::io::duplex(64 * 1024);
    let (client_read, client_write) = tokio::io::split(client_stream);
    let (server_read, mut server_write) = tokio::io::split(server_stream);

    let rebind_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let rebind_calls_srv = Arc::clone(&rebind_calls);
    let server_task = tokio::spawn(async move {
        let mut reader = BufReader::new(server_read);
        let mut line = String::new();
        reader.read_line(&mut line).await.expect("init");
        let init_req: Value = serde_json::from_str(&line).expect("parse init");
        write_json_line(
            &mut server_write,
            &json!({
                "jsonrpc": "2.0",
                "id": init_req["id"],
                "result": serde_json::to_value(mock_init_result("0.1.0-rc.55", 16, false)).unwrap(),
            }),
        )
        .await;

        loop {
            line.clear();
            let n = reader.read_line(&mut line).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            if let Ok(msg) = serde_json::from_str::<Value>(&line)
                && msg.get("method").and_then(Value::as_str) == Some("core.rebindBundle")
            {
                rebind_calls_srv.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                write_json_line(
                    &mut server_write,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": msg["id"],
                        "result": { "boundCdhash": msg["params"]["nativeCdhash"] },
                    }),
                )
                .await;
            }
        }
    });

    let cfg = LocalCoreClientConfig::new(tmp.path())
        .with_transport(TransportMode::Stdio)
        .with_heartbeat_interval(None);
    let client = LocalCoreClient::connect_io(client_read, client_write, cfg)
        .await
        .expect("connect_io");

    client.seed_verified_bundle(VerifiedBundleRecord {
        identity: identity_a.clone(),
        host_cdhash: Some(host_cdhash.to_owned()),
        helper_cdhash: Some(helper_cdhash.to_owned()),
        fingerprint: fp_a,
    });

    // 1. Unchanged bundle hits O(1) stat fast path without calling resolver or RPC.
    let unchanged = client
        .verify_or_rebind_bundle_with(|| {
            Err(LocalCoreError::BundleBindingInvalid {
                message: "resolver must not run on O(1) fingerprint hit".to_owned(),
            })
        })
        .await
        .expect("unchanged fast path");
    assert_eq!(
        unchanged,
        BundleRebindOutcome::Unchanged {
            executable: exe_a.clone()
        }
    );
    assert_eq!(rebind_calls.load(std::sync::atomic::Ordering::SeqCst), 0);

    // 2. Relocate/rename .app on disk -> fingerprint misses -> re-verify & core.rebindBundle.
    let app_b = root.join("Peer Agent Moved.app");
    fs::rename(&app_a, &app_b).expect("rename app");
    let exe_b = app_b.join("Contents/MacOS/Peer Agent");
    let res_b = app_b.join("Contents/Resources");
    let identity_b = BundleIdentity {
        executable: exe_b.clone(),
        resources: res_b.clone(),
        native_cdhash: valid_cdhash.to_owned(),
    };
    let fp_b = compute_bundle_fingerprint(&identity_b).expect("fp_b");

    let record_b = VerifiedBundleRecord {
        identity: identity_b.clone(),
        host_cdhash: Some(host_cdhash.to_owned()),
        helper_cdhash: Some(helper_cdhash.to_owned()),
        fingerprint: fp_b,
    };
    let rebound = client
        .verify_or_rebind_bundle_with(move || Ok(Some(record_b)))
        .await
        .expect("relocated bundle must rebind");
    assert_eq!(
        rebound,
        BundleRebindOutcome::Rebound {
            previous_executable: exe_a,
            identity: identity_b.clone(),
        }
    );
    assert_eq!(rebind_calls.load(std::sync::atomic::Ordering::SeqCst), 1);

    // Subsequent call at new path hits O(1) fast path again.
    let unchanged_b = client
        .verify_or_rebind_bundle_with(|| Ok(None))
        .await
        .expect("new path fast path");
    assert_eq!(
        unchanged_b,
        BundleRebindOutcome::Unchanged {
            executable: exe_b.clone()
        }
    );

    // 3. Move again and fail closed on tampered CDHash (0 extra RPCs sent).
    let app_c = root.join("Peer Agent Tampered.app");
    fs::rename(&app_b, &app_c).expect("rename app c");
    let tampered_identity = BundleIdentity {
        executable: app_c.join("Contents/MacOS/Peer Agent"),
        resources: app_c.join("Contents/Resources"),
        native_cdhash: "ffffffffffffffffffffffffffffffffffffffff".to_owned(),
    };
    let fp_c = compute_bundle_fingerprint(&tampered_identity).expect("fp_c");
    let tampered_err = client
        .verify_or_rebind_bundle_with(move || {
            Ok(Some(VerifiedBundleRecord {
                identity: tampered_identity,
                host_cdhash: Some(host_cdhash.to_owned()),
                helper_cdhash: Some(helper_cdhash.to_owned()),
                fingerprint: fp_c,
            }))
        })
        .await
        .expect_err("tampered CDHash must fail closed");
    assert!(matches!(
        tampered_err,
        LocalCoreError::BundleBindingInvalid { .. }
    ));
    assert_eq!(rebind_calls.load(std::sync::atomic::Ordering::SeqCst), 1);

    // 4. Resolver failure or missing bundle also fails closed.
    let missing_err = client
        .verify_or_rebind_bundle_with(|| Ok(None))
        .await
        .expect_err("disappeared bundle must fail closed");
    assert!(matches!(
        missing_err,
        LocalCoreError::BundleBindingInvalid { .. }
    ));

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(2), server_task).await;
}

#[test]
fn w0_three_platform_packaged_binary_path_resolution() {
    // macOS .app layout preserves Contents/Resources/bin/peer-native first, then same dir,
    // then resources/bin and bin.
    let mac_candidates = lifecycle::candidate_binary_paths_for_exe(
        Path::new("/Applications/Peer Agent.app/Contents/MacOS/Peer Agent"),
        "",
    );
    assert_eq!(
        mac_candidates[0],
        PathBuf::from("/Applications/Peer Agent.app/Contents/Resources/bin/peer-native")
    );
    assert_eq!(
        mac_candidates[1],
        PathBuf::from("/Applications/Peer Agent.app/Contents/MacOS/peer-native")
    );
    assert_eq!(
        mac_candidates[2],
        PathBuf::from("/Applications/Peer Agent.app/Contents/MacOS/resources/bin/peer-native")
    );
    assert_eq!(
        mac_candidates[3],
        PathBuf::from("/Applications/Peer Agent.app/Contents/MacOS/bin/peer-native")
    );

    // Windows packaged layout checks same-dir, <exe_dir>/resources/bin, <exe_dir>/bin.
    let win_candidates = lifecycle::candidate_binary_paths_for_exe(
        Path::new("C:/Program Files/Peer Agent/Peer Agent.exe"),
        ".exe",
    );
    assert_eq!(
        win_candidates[0],
        PathBuf::from("C:/Program Files/Peer Agent/peer-native.exe")
    );
    assert_eq!(
        win_candidates[1],
        PathBuf::from("C:/Program Files/Peer Agent/resources/bin/peer-native.exe")
    );
    assert_eq!(
        win_candidates[2],
        PathBuf::from("C:/Program Files/Peer Agent/bin/peer-native.exe")
    );

    // Linux packaged layout checks same-dir, <exe_dir>/resources/bin, <exe_dir>/bin.
    let linux_candidates =
        lifecycle::candidate_binary_paths_for_exe(Path::new("/opt/peer-agent/peer-nsh"), "");
    assert_eq!(
        linux_candidates[0],
        PathBuf::from("/opt/peer-agent/peer-native")
    );
    assert_eq!(
        linux_candidates[1],
        PathBuf::from("/opt/peer-agent/resources/bin/peer-native")
    );
    assert_eq!(
        linux_candidates[2],
        PathBuf::from("/opt/peer-agent/bin/peer-native")
    );
}

#[tokio::test]
async fn w0_all_six_reverse_host_categories_and_external_capabilities_builder() {
    // 1. DesktopExternalCapabilities starts empty and rejects duplicates/invalid entries.
    let mut caps = DesktopExternalCapabilities::new();
    assert!(caps.is_empty());
    let cap_manifest = ExternalCapabilityManifest {
        alias: "canvas_snapshot".to_owned(),
        capability_id: "local.nsh.canvas.snapshot".to_owned(),
        manifest: json!({ "name": "canvas_snapshot", "parameters": { "type": "object" } }),
    };
    caps.register(cap_manifest.clone())
        .expect("register valid capability");
    assert_eq!(caps.len(), 1);
    assert!(
        caps.register(cap_manifest.clone()).is_err(),
        "duplicate alias must be rejected"
    );

    // 2. Unregistered handler advertises ZERO external capabilities (honest subtraction).
    let minimal = DefaultReverseHostHandler::new();
    assert!(minimal.external_capabilities().is_empty());
    assert_eq!(minimal.registered_host_methods(), vec!["host.ping"]);
    assert_eq!(
        minimal
            .handle("host.lease", json!({}))
            .await
            .expect_err("unregistered host.lease")
            .code,
        crate::protocol::CODE_METHOD_NOT_FOUND
    );

    // 3. Register all 6 reverse host.* categories and verify dispatch + honest capability declaration.
    let notified = Arc::new(Mutex::new(Vec::<String>::new()));
    let notified_clone = Arc::clone(&notified);
    let handler = DefaultReverseHostHandler::new()
        .with_surface("nsh-desktop-v020")
        .with_open_external(|_url| async { Ok(()) })
        .with_notification_show(move |ev| {
            let store = Arc::clone(&notified_clone);
            async move {
                store.lock().expect("lock").push(ev.id);
                Ok(())
            }
        })
        .with_browser_method("status", |_params| async {
            Ok(json!({ "attached": false }))
        })
        .expect("browser status")
        .with_browser_handler(|action, params| async move {
            Ok(json!({ "action": action, "echo": params }))
        })
        .with_capability(cap_manifest.clone(), |req| async move {
            Ok(HostCapabilityExecuteResult::success(json!({
                "toolCallId": req.tool_call_id,
                "alias": req.alias,
            })))
        })
        .expect("register capability")
        .with_lease_handler(|params| async move {
            Ok(json!({ "leased": true, "workspaceId": params["workspaceId"] }))
        })
        .with_yield_handler(|params| async move {
            Ok(json!({ "yielded": true, "workspaceId": params["workspaceId"] }))
        });

    assert_eq!(handler.external_capabilities(), vec![cap_manifest]);
    let registered = handler.registered_host_methods();
    for expected in [
        "host.ping",
        "host.openExternal",
        "host.notification.show",
        "host.browser.*",
        "host.browser.status",
        "host.capability.execute",
        "host.lease",
        "host.yield",
    ] {
        assert!(
            registered.iter().any(|m| m == expected),
            "missing registered method '{expected}' in {registered:?}"
        );
    }

    // Exercise all 6 categories.
    assert_eq!(
        handler.handle("host.ping", json!({})).await.expect("ping")["surface"],
        "nsh-desktop-v020"
    );
    assert_eq!(
        handler
            .handle(
                "host.openExternal",
                json!({ "url": "https://peer.example" })
            )
            .await
            .expect("openExternal")["ok"],
        true
    );
    assert_eq!(
        handler
            .handle(
                "host.notification.show",
                json!({ "id": "n-1", "title": "Ready", "body": "Done" })
            )
            .await
            .expect("notification")["ok"],
        true
    );
    assert_eq!(notified.lock().expect("lock").as_slice(), ["n-1"]);
    assert_eq!(
        handler
            .handle("host.browser.status", json!({}))
            .await
            .expect("browser.status")["attached"],
        false
    );
    assert_eq!(
        handler
            .handle("host.browser.navigate", json!({ "url": "about:blank" }))
            .await
            .expect("browser.navigate")["action"],
        "navigate"
    );
    let cap_out = handler
        .handle(
            "host.capability.execute",
            json!({
                "toolCallId": "tc-1",
                "capabilityId": "local.nsh.canvas.snapshot",
                "alias": "canvas_snapshot",
                "arguments": {}
            }),
        )
        .await
        .expect("capability.execute");
    assert_eq!(cap_out["status"], "success");
    assert_eq!(cap_out["output"]["toolCallId"], "tc-1");
    assert_eq!(
        handler
            .handle("host.lease", json!({ "workspaceId": "ws-1" }))
            .await
            .expect("lease")["leased"],
        true
    );
    assert_eq!(
        handler
            .handle("host.yield", json!({ "workspaceId": "ws-1" }))
            .await
            .expect("yield")["yielded"],
        true
    );

    // HostLeaseEvent parser check.
    let lease_ev = LocalCoreEvent::Notification {
        method: "lease.changed".to_owned(),
        params: json!({ "kind": "host.lease.released", "bot": "ws-42" }),
    };
    let parsed_lease = lease_ev.as_host_lease().expect("HostLeaseEvent");
    assert_eq!(parsed_lease.kind, "host.lease.released");
    assert_eq!(parsed_lease.workspace_id.as_deref(), Some("ws-42"));

    // Verify with_reverse_host aligns LocalCoreClientConfig.external_capabilities automatically.
    let tmp = TempDir::new().expect("tempdir");
    let cfg = LocalCoreClientConfig::new(tmp.path()).with_reverse_host(handler);
    assert_eq!(cfg.external_capabilities.len(), 1);
    assert_eq!(cfg.external_capabilities[0].alias, "canvas_snapshot");
}

#[cfg(unix)]
#[tokio::test]
async fn silent_same_generation_writer_gets_one_handshake_only() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let _writer = crate::daemon::lock_daemon_lifetime(root.path()).unwrap();
    let path = root.path().join("core.sock");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(crate::daemon::daemon_descriptor_path(root.path()),serde_json::to_vec(&json!({
        "version":1,"pid":std::process::id(),"serverVersion":env!("CARGO_PKG_VERSION"),
        "transport":"unix","endpoint":path,"authToken":"silent-test","startedAt":"2026-12-23T00:00:00Z"
    })).unwrap()).unwrap();
    let mut config = LocalCoreClientConfig::new(root.path());
    config.auto_collect_macos_bundle = false;
    config.daemon_ready_timeout = Duration::from_millis(200);
    config.handoff_timeout = Duration::from_millis(100);
    let begin = std::time::Instant::now();
    let result = lifecycle::connect_or_spawn_daemon(&config, None).await;
    assert!(matches!(result, Err(LocalCoreError::Timeout { .. })));
    assert!(begin.elapsed() < Duration::from_secs(1));
    let _first = tokio::time::timeout(Duration::from_millis(100), listener.accept())
        .await
        .unwrap()
        .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(50), listener.accept())
            .await
            .is_err()
    );
}

#[test]
fn r43_p01_native_parsers_negative_guards_and_security_framework_bench() {
    // 1. Mach-O thin LE64 & Fat header parser (replaces `/usr/bin/lipo -archs`).
    let mut thin_arm64 = [0u8; 32];
    thin_arm64[0..4].copy_from_slice(&0xfeed_facfu32.to_le_bytes());
    thin_arm64[4..8].copy_from_slice(&0x0100_000cu32.to_le_bytes());
    assert_eq!(
        p01_bundle::parse_macho_archs_bytes(&thin_arm64).unwrap(),
        "arm64"
    );
    let mut thin_x64 = [0u8; 32];
    thin_x64[0..4].copy_from_slice(&0xfeed_facfu32.to_le_bytes());
    thin_x64[4..8].copy_from_slice(&0x0100_0007u32.to_le_bytes());
    assert_eq!(
        p01_bundle::parse_macho_archs_bytes(&thin_x64).unwrap(),
        "x86_64"
    );
    let mut fat = [0u8; 48];
    fat[0..4].copy_from_slice(&0xcafe_babeu32.to_be_bytes());
    fat[4..8].copy_from_slice(&2u32.to_be_bytes());
    fat[8..12].copy_from_slice(&0x0100_0007u32.to_be_bytes());
    fat[28..32].copy_from_slice(&0x0100_000cu32.to_be_bytes());
    assert_eq!(
        p01_bundle::parse_macho_archs_bytes(&fat).unwrap(),
        "x86_64 arm64"
    );
    // Reject truncated, bad magic, and Java .class (0xcafebabe with huge nfat).
    assert!(p01_bundle::parse_macho_archs_bytes(&[0u8; 2]).is_err());
    assert!(p01_bundle::parse_macho_archs_bytes(&[0x7f, b'E', b'L', b'F', 0, 0, 0, 0]).is_err());
    let mut java_class = [0u8; 16];
    java_class[0..4].copy_from_slice(&0xcafe_babeu32.to_be_bytes());
    java_class[4..8].copy_from_slice(&0x0000_0034u32.to_be_bytes());
    assert!(p01_bundle::parse_macho_archs_bytes(&java_class).is_err());

    // 2. XML Info.plist parser (replaces `/usr/libexec/PlistBuddy`).
    let plist_ok = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <!-- Nested dict key must NOT shadow top-level CFBundleShortVersionString -->
  <key>Nested</key>
  <dict>
    <key>CFBundleShortVersionString</key>
    <string>9.9.9-spoof</string>
  </dict>
  <key>CFBundleShortVersionString</key>
  <string>0.2.0-rc.1</string>
</dict>
</plist>"#;
    assert_eq!(
        p01_bundle::parse_plist_short_version_xml(plist_ok).unwrap(),
        "0.2.0-rc.1"
    );
    assert!(p01_bundle::parse_plist_short_version_xml("<plist><dict></dict></plist>").is_err());
    assert!(
        p01_bundle::parse_plist_short_version_xml(
            "<plist><dict><key>CFBundleShortVersionString</key><string></string></dict></plist>"
        )
        .is_err()
    );
    assert!(
        p01_bundle::parse_plist_short_version_xml(
            "<plist><dict><key>CFBundleShortVersionString</key><string>1.0</string><key>CFBundleShortVersionString</key><string>2.0</string></dict></plist>"
        )
        .is_err()
    );
    assert!(
        p01_bundle::parse_plist_short_version_xml(
            "<plist><dict><key>CFBundleShortVersionString</key><integer>1</integer></dict></plist>"
        )
        .is_err()
    );

    // 3. Group-writable 0775 file & parent directory must fail closed.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let tmp = TempDir::new().unwrap();
        let dir = fs::canonicalize(tmp.path()).unwrap().join("bin");
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("peer-native");
        fs::write(&exe, b"#!/bin/sh\n").unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o775)).unwrap();
        assert!(p01_bundle::check_regular_executable(&exe).is_err());
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o775)).unwrap();
        assert!(p01_bundle::check_regular_executable(&exe).is_err());
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(p01_bundle::check_regular_executable(&exe).is_ok());
    }

    // 4. Real macOS Security.framework + libproc checks & latency benchmark against `/bin/sleep`.
    #[cfg(target_os = "macos")]
    {
        let self_path =
            libproc::libproc::proc_pid::pidpath(std::process::id() as i32).expect("libproc self");
        assert_eq!(
            fs::canonicalize(&self_path).unwrap(),
            fs::canonicalize(std::env::current_exe().unwrap()).unwrap()
        );
        // Wrong CDHash against live process must fail closed.
        assert!(
            p01_bundle::verify_loaded_process_cdhash(
                std::process::id(),
                "0000000000000000000000000000000000000000",
            )
            .is_err()
        );

        let t0 = std::time::Instant::now();
        let sleep_url = core_foundation::url::CFURL::from_path("/bin/sleep", false).unwrap();
        let sc = security_framework::os::macos::code_signing::SecStaticCode::from_path(
            &sleep_url,
            security_framework::os::macos::code_signing::Flags::NONE,
        )
        .unwrap();
        let apple_req: security_framework::os::macos::code_signing::SecRequirement =
            "anchor apple".parse().unwrap();
        sc.check_validity(
            security_framework::os::macos::code_signing::Flags::STRICT_VALIDATE,
            &apple_req,
        )
        .expect("/bin/sleep must validate as anchor apple");
        let native_ms = t0.elapsed().as_secs_f64() * 1_000.0;

        // Wrong TeamOU requirement must reject /bin/sleep.
        let wrong_team_req: security_framework::os::macos::code_signing::SecRequirement = format!(
            "anchor apple generic and certificate leaf[subject.OU] = \"{DEFAULT_MACOS_TEAM_OU}\""
        )
        .parse()
        .unwrap();
        assert!(
            sc.check_validity(
                security_framework::os::macos::code_signing::Flags::STRICT_VALIDATE,
                &wrong_team_req,
            )
            .is_err()
        );
        // `codesign -R` leading `=` must NEVER be passed directly to `SecRequirement::parse`.
        let bad_cli_prefix: Result<security_framework::os::macos::code_signing::SecRequirement, _> =
            "=anchor apple generic and certificate leaf[subject.OU] = \"82672N97RP\"".parse();
        assert!(
            bad_cli_prefix.is_err(),
            "SecRequirementCreateWithString rejects codesign -R leading '='"
        );

        // Compare latency with subprocess `/usr/bin/codesign --verify --strict /bin/sleep`.
        let t1 = std::time::Instant::now();
        let status = std::process::Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict", "/bin/sleep"])
            .status()
            .unwrap();
        assert!(status.success());
        let cli_ms = t1.elapsed().as_secs_f64() * 1_000.0;
        eprintln!("BENCH p01_verify_sleep: native={native_ms:.2}ms cli={cli_ms:.2}ms");

        // Tampered copy of /bin/sleep must fail closed via Security.framework.
        // Flip a byte inside the code region (not trailing padding past the signature).
        let tmp = TempDir::new().unwrap();
        let tampered = tmp.path().join("sleep-tampered");
        let mut bytes = fs::read("/bin/sleep").unwrap();
        let mid = bytes.len() / 2;
        bytes[mid] ^= 0xff;
        fs::write(&tampered, &bytes).unwrap();
        let t_url = core_foundation::url::CFURL::from_path(&tampered, false).unwrap();
        let t_sc = security_framework::os::macos::code_signing::SecStaticCode::from_path(
            &t_url,
            security_framework::os::macos::code_signing::Flags::NONE,
        )
        .unwrap();
        assert!(
            t_sc.check_validity(
                security_framework::os::macos::code_signing::Flags::STRICT_VALIDATE
                    | security_framework::os::macos::code_signing::Flags::CHECK_ALL_ARCHITECTURES,
                &apple_req,
            )
            .is_err(),
            "tampered binary must be rejected"
        );
    }
}

#[test]
fn raw_projection_actions_reject_escaped_duplicate_keys_before_value_conversion() {
    let action = r#"{"actionId":"reconcile-m","kind":"reconcile","target":"m","display":{"zh":"核对","en":"Check"},"priority":1,"version":1,"enabled":true,"subject":{"matterId":"m"}}"#;
    for envelope in [
        r#"{"result":{"actions":[ACTION]}}"#,
        r#"{"result":{"projection":{"actions":[ACTION]}}}"#,
        r#"{"params":{"actions":[ACTION]}}"#,
    ] {
        let valid = envelope.replace("ACTION", action);
        assert!(super::unique_action_lists(valid.as_bytes()));
        for extra in [r#""matterId":"other","#, r#""ma\u0074terId":"m","#] {
            let malformed =
                valid.replace(r#""matterId":"m""#, &format!(r#"{extra}"matterId":"m""#));
            assert!(!super::unique_action_lists(malformed.as_bytes()));
        }
    }
}

#[tokio::test]
async fn directory_unattributed_errors_do_not_consume_strict_waiters() {
    use peer_contract::directory::*;
    for mode in ["single", "multiple", "timeout", "disconnect"] {
        let home = TempDir::new().unwrap();
        let (client, server) = tokio::io::duplex(65536);
        let (cr, cw) = tokio::io::split(client);
        let (sr, mut sw) = tokio::io::split(server);
        let mut lines = BufReader::new(sr).lines();
        let cfg = LocalCoreClientConfig::new(home.path())
            .with_heartbeat_interval(None)
            .with_max_reconnect_attempts(0)
            .with_request_timeout(Duration::from_millis(if mode == "timeout" {
                100
            } else {
                3000
            }));
        let init = async {
            let msg: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            write_json_line(&mut sw,&json!({"jsonrpc":"2.0","id":msg["id"],"result":mock_init_result("0.1.0-rc.55",16,false)})).await;
        };
        let (c, _) = tokio::join!(LocalCoreClient::connect_io(cr, cw, cfg), init);
        let client = c.unwrap();
        let ConnectionState::Connected { generation, .. } = client.state() else {
            panic!()
        };
        let count = if mode == "multiple" { 2 } else { 1 };
        let mut tasks = tokio::task::JoinSet::new();
        for operation in 1..=count {
            let client = client.clone();
            tasks.spawn(async move {
                let req = DirectoryMutation {
                    version: Version::V1,
                    scope: "s".into(),
                    target: "t".into(),
                    operation,
                    change: Change::RemoveRow {},
                };
                (
                    operation,
                    client
                        .mutate_directory(generation, &req, CancellationToken::new())
                        .await,
                )
            });
        }
        let mut requests = vec![];
        for _ in 0..count {
            let msg: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(msg["method"], peer_contract::registry::MUTATE_DIRECTORY);
            requests.push(msg);
        }
        for msg in [
            json!({"jsonrpc":"2.0","error":{"code":-32603,"message":"unowned"}}),
            json!({"jsonrpc":"2.0","id":null,"error":{"code":-32603,"message":"unowned"}}),
        ] {
            write_json_line(&mut sw, &msg).await;
        }
        if mode == "timeout" {
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        if mode == "disconnect" {
            sw.shutdown().await.unwrap();
        } else {
            for msg in requests.iter().rev() {
                write_json_line(&mut sw,&json!({"jsonrpc":"2.0","id":msg["id"],"result":{"version":"v1","scope":"s","target":"t","operation":msg["params"]["operation"],"action":"removeRow","outcome":{"status":"rejected","reason":"stale"}}})).await;
            }
        }
        while let Some(job) = tasks.join_next().await {
            let (operation, result) = job.unwrap();
            match mode {
                "timeout" => assert!(
                    matches!(result, Err(LocalCoreError::Timeout { .. })),
                    "{result:?}"
                ),
                "disconnect" => assert!(
                    matches!(result, Err(LocalCoreError::Disconnected { .. })),
                    "{result:?}"
                ),
                _ => assert_eq!(result.unwrap().operation, operation),
            }
        }
        let next = tokio::time::timeout(Duration::from_millis(15), lines.next_line()).await;
        assert!(
            !matches!(next, Ok(Ok(Some(_)))),
            "unexpected replay {next:?}"
        );
        println!("unowned error {mode} writes={count} replay=0");
        let _ = client.shutdown(false).await;
    }
}

#[tokio::test]
async fn stage3_joint_local_client_strict_and_read_until_coexist() {
    use peer_contract::directory::*;
    let home = TempDir::new().unwrap();
    let (client_stream, server_stream) = tokio::io::duplex(65536);
    let (cr, cw) = tokio::io::split(client_stream);
    let (sr, mut sw) = tokio::io::split(server_stream);
    let mut lines = BufReader::new(sr).lines();
    let cfg = LocalCoreClientConfig::new(home.path())
        .with_heartbeat_interval(None)
        .with_max_reconnect_attempts(0)
        .with_request_timeout(Duration::from_secs(3));
    let init = async {
        let msg: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        write_json_line(
            &mut sw,
            &json!({"jsonrpc":"2.0","id":msg["id"],"result":mock_init_result("0.1.0-rc.55",16,false)}),
        )
        .await;
    };
    let (c, _) = tokio::join!(LocalCoreClient::connect_io(cr, cw, cfg), init);
    let client = c.unwrap();
    let ConnectionState::Connected { generation, .. } = client.state() else {
        panic!()
    };

    // 1. Wrong generation fails closed immediately without transmitting any frame.
    let stale_gen = client.read_directory(generation + 1).await;
    assert!(
        matches!(stale_gen, Err(LocalCoreError::Cancelled)),
        "{stale_gen:?}"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(20), lines.next_line())
            .await
            .is_err(),
        "wrong generation must not write any frame"
    );

    // 2. Concurrent #809 strict directory mutation + #815 bounded PROJECT_ACCESS_READ timeout on same connection:
    //    (a) #815 read times out at short deadline without touching strict waiter.
    //    (b) Unattributed id:null error frame while only strict waiter remains does NOT drop strict waiter.
    //    (c) Late reply for the timed-out #815 read is ignored cleanly; strict waiter receives its own reply.
    let strict_client = client.clone();
    let strict_task = tokio::spawn(async move {
        let req = DirectoryMutation {
            version: Version::V1,
            scope: "s1".into(),
            target: "t1".into(),
            operation: 7,
            change: Change::RemoveRow {},
        };
        strict_client
            .mutate_directory(generation, &req, CancellationToken::new())
            .await
    });
    let read_client = client.clone();
    let read_task = tokio::spawn(async move {
        read_client
            .request_with_timeout(
                peer_contract::registry::PROJECT_ACCESS_READ,
                json!({"workspaceId": "ws-1"}),
                Duration::from_millis(60),
            )
            .await
    });

    let mut strict_req = None;
    let mut read_req = None;
    for _ in 0..2 {
        let msg: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        if msg["method"] == peer_contract::registry::MUTATE_DIRECTORY {
            strict_req = Some(msg);
        } else if msg["method"] == peer_contract::registry::PROJECT_ACCESS_READ {
            read_req = Some(msg);
        }
    }
    let strict_req = strict_req.expect("strict request");
    let read_req = read_req.expect("bounded read request");

    // Wait for #815 bounded read to expire cleanly.
    let read_res = read_task.await.unwrap();
    assert!(
        matches!(read_res, Err(LocalCoreError::Timeout { .. })),
        "expected read_until timeout, got {read_res:?}"
    );

    // Send unattributed id:null error frame while strict waiter is now the sole entry in PendingMap.
    write_json_line(
        &mut sw,
        &json!({"jsonrpc":"2.0","id":null,"error":{"code":-32603,"message":"unowned"}}),
    )
    .await;
    // Send late reply for the already-timed-out read request (must be ignored safely).
    write_json_line(
        &mut sw,
        &json!({"jsonrpc":"2.0","id":read_req["id"],"result":{"ok":true,"late":true}}),
    )
    .await;
    // Now deliver valid strict response matching request id/scope/target/operation.
    write_json_line(
        &mut sw,
        &json!({
            "jsonrpc":"2.0",
            "id":strict_req["id"],
            "result":{
                "version":"v1",
                "scope":"s1",
                "target":"t1",
                "operation":7,
                "action":"removeRow",
                "outcome":{"status":"rejected","reason":"stale"}
            }
        }),
    )
    .await;

    let strict_res = strict_task.await.unwrap().unwrap();
    assert_eq!(strict_res.operation, 7);
    assert_eq!(strict_res.scope, "s1");

    // 3. Invalid strict frame (notify banned on directory method) rejected without writing.
    let banned = client
        .notify(
            peer_contract::registry::MUTATE_DIRECTORY,
            json!({"version": "v1"}),
        )
        .await;
    assert!(
        matches!(banned, Err(LocalCoreError::Protocol { .. })),
        "{banned:?}"
    );

    let _ = client.shutdown(false).await;
}
