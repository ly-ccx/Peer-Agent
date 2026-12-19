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
