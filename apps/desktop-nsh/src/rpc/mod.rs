//! Strongly typed Wave 0–1 domain RPC facade directly over
//! [`peer_core_rpc::LocalCoreClient`] (zero hand-written JSON-RPC transport).

pub mod types;

pub use types::{
    BootstrapSnapshot, BotListItem, BotListResponse, BotProfileSummary, BotStateSummary,
    CorePingResult, HostProbeResult, ProjectionSnapshot, ReadProjectionRequest, SettingsAppearance,
    SettingsAppearanceMode, SettingsSnapshot, WorkspaceSummary,
};

use peer_core_rpc::{
    BundleRebindOutcome, ConnectionState, DefaultReverseHostHandler, FilteredEventReceiver,
    HostNotificationEvent, LocalCoreClient, LocalCoreClientConfig, LocalCoreError, RpcError,
    TransportMode,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc};
use tokio::io::{AsyncRead, AsyncWrite};

/// Reverse host surface identifier declared by the pure-Rust NSH desktop shell.
pub const NSH_HOST_SURFACE: &str = "peer-desktop-nsh";

/// Strongly typed domain RPC client wrapping [`LocalCoreClient`].
#[derive(Clone, Debug)]
pub struct PeerRpcClient {
    inner: LocalCoreClient,
}

impl PeerRpcClient {
    /// Connects directly to `peer-native` using [`LocalCoreClient::connect`].
    pub async fn connect(config: LocalCoreClientConfig) -> Result<Self, LocalCoreError> {
        let inner = LocalCoreClient::connect(config).await?;
        Ok(Self { inner })
    }

    /// Connects over an arbitrary bidirectional byte stream (used by tests).
    pub async fn connect_io<R, W>(
        reader: R,
        writer: W,
        config: LocalCoreClientConfig,
    ) -> Result<Self, LocalCoreError>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let inner = LocalCoreClient::connect_io(reader, writer, config).await?;
        Ok(Self { inner })
    }

    /// Wraps an already-connected [`LocalCoreClient`].
    pub fn from_client(inner: LocalCoreClient) -> Self {
        Self { inner }
    }

    /// Exposes the underlying [`LocalCoreClient`].
    pub fn inner(&self) -> &LocalCoreClient {
        &self.inner
    }

    /// Current connection lifecycle state (including reconnect `generation`).
    pub fn state(&self) -> ConnectionState {
        self.inner.state()
    }

    /// Subscribes to all Core events, state transitions, and explicit
    /// `LocalCoreEvent::ResyncRequired { lagged }` signals.
    pub fn subscribe_events(&self) -> FilteredEventReceiver {
        self.inner.subscribe_events()
    }

    /// Sends `core.ping` on the high-priority control write lane.
    pub async fn ping(&self, probe_host: bool) -> Result<CorePingResult, LocalCoreError> {
        self.call_typed("core.ping", json!({ "probeHost": probe_host }))
            .await
    }

    /// Immediately probes liveness (for example on OS sleep/wake).
    pub async fn probe_now(&self) -> Result<(), LocalCoreError> {
        self.inner.probe_now().await
    }

    /// Verifies cached macOS `.app` bundle fingerprint in O(1) or re-verifies and
    /// calls `core.rebindBundle` on runtime relocation.
    pub async fn verify_or_rebind_bundle(&self) -> Result<BundleRebindOutcome, LocalCoreError> {
        self.inner.verify_or_rebind_bundle().await
    }

    /// Reads persisted settings (`settings.get`), including theme mode and locale.
    pub async fn get_settings(&self) -> Result<SettingsSnapshot, LocalCoreError> {
        self.call_typed("settings.get", json!({})).await
    }

    /// Persists the selected Frost v2 appearance mode (`settings.update`).
    pub async fn update_appearance_mode(
        &self,
        mode: SettingsAppearanceMode,
    ) -> Result<SettingsSnapshot, LocalCoreError> {
        self.call_typed("settings.update", json!({ "appearance": { "mode": mode } }))
            .await
    }

    /// Lists all configured Project Agent Bots (`project.bot.list`).
    pub async fn list_bots(&self) -> Result<BotListResponse, LocalCoreError> {
        self.call_typed("project.bot.list", json!({})).await
    }

    /// Reads the canonical v10 Bot projection (`project.bot.readProjectionV1`).
    pub async fn read_projection_v1(
        &self,
        req: &ReadProjectionRequest,
    ) -> Result<ProjectionSnapshot, LocalCoreError> {
        let params = serde_json::to_value(req).map_err(|err| LocalCoreError::Protocol {
            message: format!("failed serializing ReadProjectionRequest: {err}"),
        })?;
        self.call_typed("project.bot.readProjectionV1", params)
            .await
    }

    /// Lists registered workspaces (`workspace.list`).
    pub async fn list_workspaces(&self) -> Result<Vec<WorkspaceSummary>, LocalCoreError> {
        let raw = self.inner.request("workspace.list", json!({})).await?;
        let array = if let Some(arr) = raw.as_array() {
            arr.clone()
        } else if let Some(arr) = raw.get("items").and_then(Value::as_array) {
            arr.clone()
        } else if let Some(arr) = raw.get("workspaces").and_then(Value::as_array) {
            arr.clone()
        } else {
            Vec::new()
        };
        serde_json::from_value(Value::Array(array)).map_err(|err| LocalCoreError::Protocol {
            message: format!("failed decoding workspace.list: {err}"),
        })
    }

    /// Cancels an active Bot generation on the high-priority control write lane.
    pub async fn stop_response(&self, workspace_id: &str) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "project.bot.stopResponse",
                json!({ "workspaceId": workspace_id }),
            )
            .await
    }

    /// Hydrates a complete idempotent bootstrap snapshot (used on initial connect,
    /// reconnect generation bump, and `ResyncRequired`).
    pub async fn bootstrap(&self) -> Result<BootstrapSnapshot, LocalCoreError> {
        let (server_version, daemon_pid, connection_generation) = match self.state() {
            ConnectionState::Connected {
                generation,
                pid,
                server_version,
                ..
            } => (server_version, pid, generation),
            _ => {
                let init = self.inner.initialize_result();
                let ver = init
                    .as_ref()
                    .map(|i| i.server.version.clone())
                    .unwrap_or_default();
                let pid = init.as_ref().map(|i| i.pid).unwrap_or(0);
                (ver, pid, 0)
            }
        };

        let (settings_res, bots_res, workspaces_res) = tokio::join!(
            self.get_settings(),
            self.list_bots(),
            self.list_workspaces(),
        );

        let settings = settings_res?;
        let bots = bots_res?.items;
        let workspaces = workspaces_res.unwrap_or_default();

        Ok(BootstrapSnapshot {
            server_version,
            daemon_pid,
            connection_generation,
            settings,
            bots,
            workspaces,
        })
    }

    /// Gracefully shuts down the client (and isolated daemon if `shutdown_if_last`).
    pub async fn shutdown(&self, shutdown_if_last: bool) -> Result<(), LocalCoreError> {
        self.inner.shutdown(shutdown_if_last).await
    }

    async fn call_typed<T: DeserializeOwned>(
        &self,
        method: &str,
        params: Value,
    ) -> Result<T, LocalCoreError> {
        let value = self.inner.request(method, params).await?;
        serde_json::from_value(value).map_err(|err| LocalCoreError::Protocol {
            message: format!("failed decoding '{method}' response: {err}"),
        })
    }
}

/// Builds the honest NSH reverse `host.*` handler:
/// registers `host.ping`, `host.openExternal`, and `host.notification.show`,
/// and advertises ZERO unconfigured external capabilities.
pub fn build_nsh_reverse_host_handler<F, N>(
    open_external: F,
    on_notification: N,
) -> DefaultReverseHostHandler
where
    F: Fn(String) -> Result<(), RpcError> + Send + Sync + 'static,
    N: Fn(HostNotificationEvent) + Send + Sync + 'static,
{
    let open_fn = Arc::new(open_external);
    let notify_fn = Arc::new(on_notification);
    DefaultReverseHostHandler::new()
        .with_surface(NSH_HOST_SURFACE)
        .with_open_external(move |url| {
            let f = Arc::clone(&open_fn);
            async move { f(url) }
        })
        .with_notification_show(move |event| {
            let f = Arc::clone(&notify_fn);
            async move {
                f(event);
                Ok(())
            }
        })
}

/// Resolves the isolated `LocalCoreClientConfig` for the NSH desktop shell from
/// environment variables (`PEER_AGENT_HOME` / `PEER_DATA_HOME`, `PEER_CORE_BINARY_PATH`,
/// `PEER_NSH_TRANSPORT`). Never hardcodes user home paths.
pub fn build_client_config(
    data_home: PathBuf,
    host_handler: DefaultReverseHostHandler,
) -> LocalCoreClientConfig {
    let transport = match std::env::var("PEER_NSH_TRANSPORT")
        .ok()
        .as_deref()
        .map(str::trim)
    {
        Some("stdio") => TransportMode::Stdio,
        _ => TransportMode::Daemon,
    };

    let mut cfg = LocalCoreClientConfig::new(data_home)
        .with_transport(transport)
        .with_client_info(NSH_HOST_SURFACE, env!("CARGO_PKG_VERSION"))
        .with_reverse_host(host_handler);

    if let Ok(bin) = std::env::var("PEER_CORE_BINARY_PATH") {
        let trimmed = bin.trim();
        if !trimmed.is_empty() {
            cfg = cfg.with_binary_path(PathBuf::from(trimmed));
        }
    }

    cfg
}

#[cfg(test)]
mod tests {
    use super::*;
    use peer_core_rpc::{CoreCapabilitiesSummary, InitializeResult, PROTOCOL_VERSION, ServerInfo};
    use tempfile::TempDir;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    async fn send_frame<W: AsyncWriteExt + Unpin>(writer: &mut W, payload: &Value) {
        let mut bytes = serde_json::to_vec(payload).expect("serialize");
        bytes.push(b'\n');
        writer.write_all(&bytes).await.expect("write");
        writer.flush().await.expect("flush");
    }

    #[tokio::test]
    async fn typed_rpc_facade_hydrates_bootstrap_projection_and_stop_response() {
        let tmp = TempDir::new().expect("tempdir");
        let (client_stream, server_stream) = tokio::io::duplex(64 * 1024);
        let (client_read, client_write) = tokio::io::split(client_stream);
        let (server_read, mut server_write) = tokio::io::split(server_stream);

        let server = tokio::spawn(async move {
            let mut reader = BufReader::new(server_read);
            let mut line = String::new();
            loop {
                line.clear();
                let n = reader.read_line(&mut line).await.expect("read");
                if n == 0 {
                    break;
                }
                let msg: Value = serde_json::from_str(&line).expect("json");
                let id = msg["id"].clone();
                let method = msg["method"].as_str().unwrap_or("");
                let result = match method {
                    "core.initialize" => {
                        let init = InitializeResult {
                            bound_cdhash: None,
                            protocol_version: PROTOCOL_VERSION,
                            server: ServerInfo {
                                name: "peer-core".to_owned(),
                                version: "0.1.0-rc.55".to_owned(),
                            },
                            pid: 4242,
                            capabilities: CoreCapabilitiesSummary {
                                project_session_coordination_version: Some(1),
                                domains: vec!["core".to_owned(), "project".to_owned()],
                                planned_domains: vec![],
                                bidirectional_host_calls: true,
                                registered_external_capabilities: vec![],
                            },
                            memory_writer_guard: None,
                        };
                        serde_json::to_value(init).expect("init")
                    }
                    "core.ping" => json!({
                        "ok": true,
                        "hostProbe": { "ok": true, "surface": NSH_HOST_SURFACE }
                    }),
                    "settings.get" => json!({
                        "locale": "zh-CN",
                        "localAccessLevel": "ask_before_local",
                        "appearance": { "mode": "dark" }
                    }),
                    "project.bot.list" => json!({
                        "ok": true,
                        "items": [
                            {
                                "workspaceId": "ws-alpha",
                                "botId": "bot-alpha",
                                "logicalConversationId": "conv-alpha",
                                "path": "/tmp/ws-alpha",
                                "profile": { "name": "Alpha Cat", "engine": "peer" },
                                "state": { "phase": "idle", "needsYou": false }
                            }
                        ]
                    }),
                    "workspace.list" => json!([
                        { "id": "ws-alpha", "path": "/tmp/ws-alpha", "name": "Alpha" }
                    ]),
                    "project.bot.readProjectionV1" => json!({
                        "schemaVersion": 1,
                        "logicalConversationId": "conv-alpha",
                        "items": [{ "matterId": "m-1" }]
                    }),
                    "project.bot.stopResponse" => json!({ "ok": true, "stopped": true }),
                    "core.shutdown" => {
                        send_frame(
                            &mut server_write,
                            &json!({ "jsonrpc": "2.0", "id": id, "result": { "ok": true } }),
                        )
                        .await;
                        break;
                    }
                    _ => json!({ "ok": true }),
                };
                send_frame(
                    &mut server_write,
                    &json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                )
                .await;
            }
        });

        let handler = build_nsh_reverse_host_handler(|_| Ok(()), |_| {});
        assert!(
            handler.external_capabilities().is_empty(),
            "NSH host must not advertise unregistered external capabilities"
        );
        let cfg = LocalCoreClientConfig::new(tmp.path())
            .with_transport(TransportMode::Stdio)
            .with_heartbeat_interval(None)
            .with_reverse_host(handler);

        let rpc = PeerRpcClient::connect_io(client_read, client_write, cfg)
            .await
            .expect("connect_io");

        let ping = rpc.ping(true).await.expect("ping");
        assert!(ping.ok);
        assert_eq!(
            ping.host_probe.and_then(|p| p.surface).as_deref(),
            Some(NSH_HOST_SURFACE)
        );

        let snap = rpc.bootstrap().await.expect("bootstrap");
        assert_eq!(snap.server_version, "0.1.0-rc.55");
        assert_eq!(snap.daemon_pid, 4242);
        assert_eq!(snap.connection_generation, 1);
        assert_eq!(snap.settings.appearance.mode, SettingsAppearanceMode::Dark);
        assert_eq!(snap.settings.effective_locale(), "zh-CN");
        assert_eq!(snap.bots.len(), 1);
        assert_eq!(snap.bots[0].display_name(), "Alpha Cat");
        assert_eq!(snap.workspaces.len(), 1);

        let proj = rpc
            .read_projection_v1(&ReadProjectionRequest {
                workspace_id: "ws-alpha".to_owned(),
                bot_id: "bot-alpha".to_owned(),
                logical_conversation_id: "conv-alpha".to_owned(),
                locale: "zh-CN".to_owned(),
                limit: 20,
            })
            .await
            .expect("projection");
        assert_eq!(proj.schema_version, 1);
        assert_eq!(proj.items.len(), 1);

        let stop = rpc.stop_response("ws-alpha").await.expect("stop");
        assert_eq!(stop["stopped"], true);

        rpc.shutdown(false).await.expect("shutdown");
        let _ = server.await;
    }
}
