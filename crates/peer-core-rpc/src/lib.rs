#![forbid(unsafe_code)]

//! Cross-platform bidirectional NDJSON JSON-RPC 2.0 host bridge for Peer Core.
//!
//! Exposes the local Rust runtime to thin UI shells (`peer core --stdio`) while
//! keeping capability projection, permission gates, storage and Evidence local.

mod bot_bus_rpc;
mod browser_control;
mod classic_compat;
pub use classic_compat::classic;
pub(crate) use classic_compat::classic_conversations;
pub(crate) use classic_compat::classic_goal;
pub(crate) use classic_compat::classic_llm;
pub(crate) use classic_compat::classic_skills;
pub(crate) use classic_compat::classic_streams;
pub use peer_store::usage_queries::canonical_runtime;
pub mod client;
mod computer_use_rpc;
mod control;
pub mod daemon;
mod diagnostics_rpc;
mod external_provider;
mod fs_rpc;
mod group_chat;
mod input_prediction_rpc;
mod interactive_rpc;
mod llm_coordinator;
pub use peer_runtime::model_auth::subscription;
pub mod local_client;
mod mcp_coordinator;
mod model_routing_rpc;
mod notifications_rpc;
mod obligation_log;
mod pages;
mod project;
mod project_attachments_rpc;
mod project_bot;
mod project_bot_live;
mod project_bot_ops;
mod project_bot_read;
mod project_host;
mod project_io;
mod project_matter;
mod project_worktree;
pub mod protocol;
mod recovery;
mod remote_access_rpc;
mod resource_edit_rpc;
mod routines;
mod runtime_rpc;
mod sandbox_rpc;
mod selection_rpc;
pub mod server;
mod settings_rpc;
mod task_overview_rpc;
mod transport;
mod vault;
mod verification;
mod delivery_receipt;
#[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
pub use peer_protocol::delivery_receipt::{followup_digest, queued_item_digest, tray_digest};
mod worker_delivery_rpc;
mod workspace;
mod workspace_discover;
mod workspace_rpc;

pub(crate) use classic::WorkerConversationOutput;
pub use classic::{ModelLoader, ResolvedTurnModel};
pub(crate) use classic_streams::ClassicStreamRegistry;
pub use client::{DaemonClient, HostRequestHandler, RawDaemonConnection};
pub use computer_use_rpc::ComputerUseRuntimeConfig;
pub use daemon::{
    DaemonDescriptor, DaemonOptions, DaemonReadyCallback, cleanup_stale_descriptor,
    daemon_descriptor_path, read_daemon_descriptor, resolve_daemon_endpoint, serve_daemon,
};
pub use local_client::{
    BundleFingerprint, BundleRebindOutcome, ConnectionState, DefaultReverseHostHandler,
    DesktopExternalCapabilities, FileFingerprint, FilteredEventReceiver,
    HostCapabilityExecuteRequest, HostCapabilityExecuteResult, HostLeaseEvent,
    HostNotificationEvent, LocalCoreClient, LocalCoreClientConfig, LocalCoreError, LocalCoreEvent,
    OAuthPromptEvent, ReverseHostFuture, ReverseHostHandler, TransportMode, VerifiedBundleRecord,
    is_priority_control_method,
};
pub use project_matter::request_local_project_matter;
pub use protocol::{
    BundleIdentity, CODE_UNAUTHORIZED, ClientInfo, CoreCapabilitiesSummary,
    DEFAULT_REVERSE_TIMEOUT, DaemonStatusResult, ExternalCapabilityManifest, InitializeParams,
    InitializeResult, MAX_EXTERNAL_CAPABILITIES, MAX_FRAME_BYTES, PROTOCOL_VERSION, PingParams,
    PingResult, RpcError, ServerInfo, ShutdownResult,
};
pub use server::{
    CoreEngine, CoreServerConfig, DaemonRuntimeMeta, RpcPeer, serve_connection, serve_io,
    serve_stdio,
};

#[cfg(test)]
mod tests {
    use super::*;
    use peer_runtime::CancellationToken;
    use serde_json::{Value, json};
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

    struct TestClient {
        reader: BufReader<tokio::io::ReadHalf<DuplexStream>>,
        writer: tokio::io::WriteHalf<DuplexStream>,
    }

    impl TestClient {
        async fn send(&mut self, value: &Value) {
            let mut line = serde_json::to_vec(value).expect("serialize request");
            line.push(b'\n');
            self.writer.write_all(&line).await.expect("write line");
            self.writer.flush().await.expect("flush line");
        }

        async fn send_raw(&mut self, bytes: &[u8]) {
            self.writer.write_all(bytes).await.expect("write raw");
            self.writer.flush().await.expect("flush raw");
        }

        async fn recv(&mut self) -> Option<Value> {
            let mut line = String::new();
            let n = self.reader.read_line(&mut line).await.expect("read line");
            if n == 0 {
                return None;
            }
            Some(serde_json::from_str(&line).expect("parse response"))
        }
    }

    #[tokio::test]
    async fn stdio_rejects_offline_upgrade_and_holds_guard_through_drain() {
        use peer_store::matter::v10::cutover::Cutover;
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("project-runtime");
        let config = || CoreServerConfig::new("test", home.path().to_owned());
        let (client, server) = tokio::io::duplex(4096);
        let (read, write) = tokio::io::split(server);
        let shutdown = CancellationToken::new();
        let handle = tokio::spawn(serve_io(read, write, config(), shutdown.clone()));
        let (read, writer) = tokio::io::split(client);
        let mut client = TestClient {
            reader: BufReader::new(read),
            writer,
        };
        client
            .send(&json!({"jsonrpc":"2.0","id":1,"method":"core.ping","params":{}}))
            .await;
        assert_eq!(client.recv().await.unwrap()["id"], 1);
        assert!(Cutover::acquire(&root).is_err());
        drop(client);
        shutdown.cancel();
        handle.await.unwrap().unwrap();
        let _exclusive = Cutover::acquire(&root).unwrap();
        assert!(
            serve_io(
                tokio::io::empty(),
                tokio::io::sink(),
                config(),
                CancellationToken::new()
            )
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn stdio_rejects_legacy_header_without_creating_sqlite_sidecars() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("project-runtime");
        std::fs::create_dir(&root).unwrap();
        let path = root.join("matters.sqlite");
        for version in 1i32..=9 {
            let mut header = [0u8; 100];
            header[..16].copy_from_slice(b"SQLite format 3\0");
            header[60..64].copy_from_slice(&version.to_be_bytes());
            std::fs::write(&path, header).unwrap();
            let error = serve_io(
                tokio::io::empty(),
                tokio::io::sink(),
                CoreServerConfig::new("test", home.path().to_owned()),
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
            let result: Value = serde_json::from_str(&error.to_string()).unwrap();
            assert_eq!(
                result,
                json!({"code":"offline_cutover_required","userVersion":version})
            );
            assert_eq!(std::fs::read(&path).unwrap(), header);
            assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
        }
    }

    fn spawn_server(
        timeout: Duration,
    ) -> (
        TestClient,
        CancellationToken,
        tokio::task::JoinHandle<std::io::Result<()>>,
    ) {
        let (client_stream, server_stream) = tokio::io::duplex(256 * 1024);
        let (server_read, server_write) = tokio::io::split(server_stream);
        let (client_read, client_write) = tokio::io::split(client_stream);
        let shutdown = CancellationToken::new();
        let config = CoreServerConfig {
            reverse_request_timeout: timeout,
            ..CoreServerConfig::new("0.1.0-test", tempfile::tempdir().expect("tempdir").keep())
        };
        let handle = tokio::spawn(serve_io(
            server_read,
            server_write,
            config,
            shutdown.clone(),
        ));
        (
            TestClient {
                reader: BufReader::new(client_read),
                writer: client_write,
            },
            shutdown,
            handle,
        )
    }

    #[tokio::test]
    async fn initialize_ping_capabilities_and_graceful_shutdown() {
        let (mut client, _shutdown, server_handle) = spawn_server(Duration::from_secs(5));

        client
            .send(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "core.initialize",
                "params": {
                    "protocolVersion": PROTOCOL_VERSION,
                    "client": { "name": "peer-desktop", "version": "0.1.0-test" },
                    "externalCapabilities": [
                        {
                            "alias": "browser_external_open",
                            "capabilityId": "local.web.external.open",
                            "manifest": { "description": "Legacy desktop browser" }
                        },
                        {
                            "alias": "browser_open",
                            "capabilityId": "local.web.control.open",
                            "manifest": {
                                "capabilityId": "local.web.control.open",
                                "description": "Open webview"
                            }
                        }
                    ]
                }
            }))
            .await;

        let init = client.recv().await.expect("init reply");
        assert_eq!(init["id"], 1);
        assert_eq!(init["result"]["protocolVersion"], PROTOCOL_VERSION);
        assert_eq!(init["result"]["server"]["name"], "peer-core");
        assert_eq!(init["result"]["server"]["version"], "0.1.0-test");
        assert_eq!(
            init["result"]["capabilities"]["registeredExternalCapabilities"],
            json!(["browser_open"])
        );

        client
            .send(&json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "core.ping",
                "params": { "probeHost": false }
            }))
            .await;
        let ping = client.recv().await.expect("ping reply");
        assert_eq!(ping["id"], 2);
        assert_eq!(ping["result"]["ok"], true);
        assert!(ping["result"]["hostProbe"].is_null());

        client
            .send(&json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "core.capabilities.list",
                "params": {}
            }))
            .await;
        let caps = client.recv().await.expect("caps reply");
        assert_eq!(caps["id"], 3);
        assert_eq!(
            caps["result"]["domains"],
            json!([
                "core",
                "classic.chat",
                "classic.goal",
                "classic.conversations",
                "classic.usage",
                "classic.skills",
                "routine",
                "group.chat",
                "classic.mcp",
                "classic.llm",
                "project.memory",
                "project.objectives",
                "project.profile",
                "project.access",
                "project.bot",
                "project.matter"
            ])
        );
        assert_eq!(
            caps["result"]["externalCapabilities"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            caps["result"]["externalCapabilities"][0]["alias"],
            "browser_open"
        );

        client
            .send(&json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "core.shutdown",
                "params": {}
            }))
            .await;
        let shutdown_reply = client.recv().await.expect("shutdown reply");
        assert_eq!(shutdown_reply["id"], 4);
        assert_eq!(shutdown_reply["result"]["ok"], true);
        assert_eq!(shutdown_reply["result"]["draining"], true);
        assert!(client.recv().await.is_none());

        server_handle
            .await
            .expect("join")
            .expect("clean server exit");
    }

    #[tokio::test]
    async fn uninitialized_requests_rejected_and_double_init_rejected() {
        let (mut client, _shutdown, server_handle) = spawn_server(Duration::from_secs(5));

        client
            .send(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "core.ping",
                "params": {}
            }))
            .await;
        let uninit = client.recv().await.expect("uninitialized error");
        assert_eq!(uninit["id"], 1);
        assert_eq!(uninit["error"]["code"], protocol::CODE_NOT_INITIALIZED);

        client
            .send(&json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "core.initialize",
                "params": {
                    "protocolVersion": PROTOCOL_VERSION,
                    "client": { "name": "test", "version": "1.0.0" }
                }
            }))
            .await;
        let ok_init = client.recv().await.expect("first init ok");
        assert!(ok_init["result"]["protocolVersion"].is_u64());

        client
            .send(&json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "core.initialize",
                "params": {
                    "protocolVersion": PROTOCOL_VERSION,
                    "client": { "name": "test", "version": "1.0.0" }
                }
            }))
            .await;
        let double_init = client.recv().await.expect("second init rejected");
        assert_eq!(double_init["id"], 3);
        assert_eq!(
            double_init["error"]["code"],
            protocol::CODE_ALREADY_INITIALIZED
        );

        client
            .send(&json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "core.unknown",
                "params": {}
            }))
            .await;
        let unknown = client.recv().await.expect("unknown method");
        assert_eq!(unknown["error"]["code"], protocol::CODE_METHOD_NOT_FOUND);

        drop(client);
        server_handle.await.expect("join").expect("clean eof exit");
    }

    #[tokio::test]
    async fn bidirectional_host_probe_roundtrip_and_host_error_propagation() {
        let (mut client, _shutdown, server_handle) = spawn_server(Duration::from_secs(5));

        client
            .send(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "core.initialize",
                "params": {
                    "protocolVersion": PROTOCOL_VERSION,
                    "client": { "name": "peer-desktop", "version": "0.1.0" }
                }
            }))
            .await;
        assert!(client.recv().await.is_some());

        // Trigger bidirectional ping -> server calls host.ping -> client replies -> server returns ping result.
        client
            .send(&json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "core.ping",
                "params": { "probeHost": true }
            }))
            .await;

        let reverse_req = client.recv().await.expect("host.ping request from core");
        assert_eq!(reverse_req["method"], "host.ping");
        let rev_id = reverse_req["id"].clone();
        assert!(rev_id.as_str().unwrap().starts_with("core-"));

        client
            .send(&json!({
                "jsonrpc": "2.0",
                "id": rev_id,
                "result": { "ok": true, "surface": "desktop-test" }
            }))
            .await;

        let ping_ok = client.recv().await.expect("ping response with hostProbe");
        assert_eq!(ping_ok["id"], 2);
        assert_eq!(
            ping_ok["result"]["hostProbe"],
            json!({ "ok": true, "surface": "desktop-test" })
        );

        // Now verify host error propagation.
        client
            .send(&json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "core.ping",
                "params": { "probeHost": true }
            }))
            .await;
        let reverse_req_2 = client.recv().await.expect("second host.ping");
        client
            .send(&json!({
                "jsonrpc": "2.0",
                "id": reverse_req_2["id"],
                "error": { "code": -32099, "message": "host simulated failure" }
            }))
            .await;

        let ping_err = client.recv().await.expect("ping error response");
        assert_eq!(ping_err["id"], 3);
        assert_eq!(ping_err["error"]["code"], protocol::CODE_HOST_CALL_FAILED);
        assert!(
            ping_err["error"]["message"]
                .as_str()
                .unwrap()
                .contains("host simulated failure")
        );

        drop(client);
        server_handle.await.expect("join").expect("clean exit");
    }

    #[tokio::test]
    async fn oversized_frame_and_invalid_json_handled_safely() {
        let (mut client, _shutdown, server_handle) = spawn_server(Duration::from_secs(5));

        client.send_raw(b"{not-valid-json}\n").await;
        let parse_err = client.recv().await.expect("parse error");
        assert_eq!(parse_err["error"]["code"], protocol::CODE_PARSE_ERROR);

        let mut huge = vec![b'a'; MAX_FRAME_BYTES + 16];
        huge.push(b'\n');
        let _ = client.writer.write_all(&huge).await;
        let _ = client.writer.flush().await;

        let frame_err = client.recv().await.expect("oversized frame error");
        assert_eq!(frame_err["error"]["code"], protocol::CODE_INVALID_REQUEST);

        let result = server_handle.await.expect("join");
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn duplicate_external_capability_alias_rejected() {
        let (mut client, _shutdown, server_handle) = spawn_server(Duration::from_secs(5));

        client
            .send(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "core.initialize",
                "params": {
                    "protocolVersion": PROTOCOL_VERSION,
                    "client": { "name": "peer-desktop", "version": "0.1.0" },
                    "externalCapabilities": [
                        { "alias": "dup", "capabilityId": "a", "manifest": {} },
                        { "alias": "dup", "capabilityId": "b", "manifest": {} }
                    ]
                }
            }))
            .await;

        let reply = client.recv().await.expect("duplicate alias error");
        assert_eq!(reply["id"], 1);
        assert_eq!(reply["error"]["code"], protocol::CODE_INVALID_PARAMS);

        drop(client);
        server_handle.await.expect("join").expect("clean exit");
    }

    struct FailAfterOneWrite {
        writes: usize,
        sink: tokio::io::DuplexStream,
    }

    impl tokio::io::AsyncWrite for FailAfterOneWrite {
        fn poll_write(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            if self.writes >= 1 {
                return std::task::Poll::Ready(Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "simulated writer failure",
                )));
            }
            self.writes += 1;
            std::pin::Pin::new(&mut self.sink).poll_write(cx, buf)
        }

        fn poll_flush(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.sink).poll_flush(cx)
        }

        fn poll_shutdown(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.sink).poll_shutdown(cx)
        }
    }

    #[tokio::test]
    async fn serve_connection_exits_when_writer_fails_while_reader_open() {
        let (client_write, server_read) = tokio::io::duplex(64 * 1024);
        let (server_write_sink, _client_read) = tokio::io::duplex(64 * 1024);
        let flaky_writer = FailAfterOneWrite {
            writes: 0,
            sink: server_write_sink,
        };
        let shutdown = CancellationToken::new();
        let config = CoreServerConfig {
            reverse_request_timeout: Duration::from_secs(5),
            ..CoreServerConfig::new("0.1.0-test", tempfile::tempdir().expect("tempdir").keep())
        };
        let engine = CoreEngine::new(config, shutdown, None).expect("core engine");
        let server_handle =
            tokio::spawn(async move { serve_connection(engine, server_read, flaky_writer).await });

        let mut writer = client_write;
        // First request (core.initialize) succeeds on write #1.
        let init_line = serde_json::to_string(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "core.initialize",
            "params": {
                "protocolVersion": PROTOCOL_VERSION,
                "client": { "name": "peer-desktop", "version": "0.1.0" },
                "externalCapabilities": []
            }
        }))
        .unwrap();
        writer
            .write_all(format!("{init_line}\n").as_bytes())
            .await
            .unwrap();
        // Second request runs in spawned task; its write fails with BrokenPipe.
        let ping_line = serde_json::to_string(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "core.ping",
            "params": {}
        }))
        .unwrap();
        writer
            .write_all(format!("{ping_line}\n").as_bytes())
            .await
            .unwrap();
        writer.flush().await.unwrap();

        // Keep `writer` open so reader does NOT receive EOF — serve_connection must still exit promptly!
        let result = tokio::time::timeout(Duration::from_secs(2), server_handle)
            .await
            .expect("serve_connection must terminate promptly when writer dies")
            .expect("join");
        assert!(result.is_err());
        drop(writer);
    }

    #[tokio::test]
    async fn multi_megabyte_request_accepted_and_limit_error_preserves_caller_id() {
        let (mut client, _shutdown, server_handle) = spawn_server(Duration::from_secs(5));

        client
            .send(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "core.initialize",
                "params": {
                    "protocolVersion": PROTOCOL_VERSION,
                    "client": { "name": "peer-desktop", "version": "0.1.0" },
                    "externalCapabilities": []
                }
            }))
            .await;
        let init = client.recv().await.expect("init reply");
        assert_eq!(init["id"], 1);
        assert!(init.get("result").is_some());

        // Previously rejected when cumulative strings exceeded 1 MiB.
        let chunk = "A".repeat(900 * 1024);
        client
            .send(&json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "core.ping",
                "params": { "a": chunk, "b": chunk }
            }))
            .await;
        let big_reply = client.recv().await.expect("multi-megabyte ping reply");
        assert_eq!(big_reply["id"], 2);
        assert!(big_reply.get("result").is_some());

        // Trigger JsonDecodeError::LimitExceeded via nesting depth > 64 and verify caller id is preserved.
        let mut deep = String::from(r#"{"jsonrpc":"2.0","id":42,"method":"core.ping","params":"#);
        for _ in 0..80 {
            deep.push('[');
        }
        for _ in 0..80 {
            deep.push(']');
        }
        deep.push_str("}\n");
        client.send_raw(deep.as_bytes()).await;
        let limit_err = client.recv().await.expect("limit error reply");
        assert_eq!(limit_err["id"], 42);
        assert_eq!(limit_err["error"]["code"], protocol::CODE_INVALID_REQUEST);

        drop(client);
        server_handle.await.expect("join").expect("clean exit");
    }
}
pub mod vnext_projection;
