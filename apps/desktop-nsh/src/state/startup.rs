//! Only a successful roster read can release the startup surface. Host activation
//! belongs to this connection generation and never owns the first paint.
use super::*;
use peer_core_rpc::{FilteredEventReceiver, LocalCoreClientConfig, LocalCoreError};
use tokio::{task::JoinHandle, time::timeout};

pub(super) fn reason(err: &LocalCoreError, zh: bool) -> &'static str {
    use LocalCoreError::*;
    let (cn, en) = match err {
        Timeout { .. } => ("连接超时，请稍后重试。", "Connection timed out. Try again."),
        VersionMismatch { .. } | MemoryWriterFloorUnsupported { .. } => (
            "本地服务版本不兼容，请更新 Peer。",
            "The local service is incompatible. Update Peer.",
        ),
        DaemonHandoffFailed { .. } => (
            "正在等待旧服务退出，请稍后重试。",
            "Waiting for the previous service to exit. Try again shortly.",
        ),
        Protocol { message } if message == "Roster unavailable" => (
            "工作区资料暂时无法读取，请稍后重试。",
            "Workspace details are unavailable. Try again shortly.",
        ),
        Protocol { .. } => (
            "无法识别本地服务返回的数据，请重试。",
            "Could not read the local service response. Try again.",
        ),
        Rpc(_) => (
            "本地数据暂时无法读取，请稍后重试。",
            "Local data is temporarily unavailable. Try again shortly.",
        ),
        BundleBindingInvalid { .. } => (
            "本地服务身份验证失败，请检查安装版本。",
            "Could not verify the local service. Check your installation.",
        ),
        OfflineCutoverRequired { .. } => (
            "旧数据需要先完成离线迁移。",
            "Legacy data needs an offline migration first.",
        ),
        BinaryNotFound { .. } | SpawnFailed { .. } => (
            "无法启动本地服务，请检查安装。",
            "Cannot start the local service. Check your installation.",
        ),
        _ => (
            "无法连接本地服务，请重试。",
            "Cannot reach the local service. Try again.",
        ),
    };
    if zh { cn } else { en }
}

impl RuntimeBridge {
    pub(super) fn boot_failed(&self, err: LocalCoreError) {
        self.started.store(false, Ordering::SeqCst);
        self.update_snapshot(|s| {
            s.connected = false;
            s.reconnecting = false;
            s.last_error = Some(reason(&err, s.locale.starts_with("zh")).into());
        });
    }
}

pub(super) async fn connect(
    cfg: LocalCoreClientConfig,
    bridge: &RuntimeBridge,
) -> Result<(PeerRpcClient, FilteredEventReceiver, BootstrapSnapshot), LocalCoreError> {
    let result = async {
        let rpc = PeerRpcClient::connect(cfg).await?;
        let events = rpc.subscribe_events();
        let ensured = rpc.ensure_global_bot().await;
        let snap = rpc.bootstrap().await?;
        if !ensured.as_ref().is_ok_and(|r| r.ok) {
            if snap.bots.is_empty() {
                return Err(ensured.err().unwrap_or(LocalCoreError::Protocol {
                    message: "Peer initialization failed".into(),
                }));
            }
            tracing::warn!("Could not initialize Peer, preserving existing roster");
        }
        if let Some(bot) = default_bot(&snap.bots) {
            let page = rpc
                .read_conversation(&super::conversation_request(&bot.workspace_id, None))
                .await?;
            if !page.ok {
                return Err(LocalCoreError::Protocol {
                    message: "Conversation unavailable".into(),
                });
            }
            bridge.update_snapshot(|s| {
                merge_conversation_page(
                    s.conversations.entry(bot.workspace_id.clone()).or_default(),
                    page,
                    false,
                )
            });
        }
        Ok((rpc, events, snap))
    };
    let limit = Duration::from_secs(15);
    timeout(limit, result)
        .await
        .map_err(|_| LocalCoreError::Timeout {
            method: "startup".into(),
            timeout: limit,
        })?
}

#[derive(Default)]
pub(super) struct Host {
    pending: Option<JoinHandle<bool>>,
}
pub(super) fn publish(
    bridge: &Arc<RuntimeBridge>,
    rpc: &PeerRpcClient,
    snap: BootstrapSnapshot,
) -> Host {
    apply_bootstrap(bridge, snap);
    crate::state::onboarding_gate::evaluate_after_bootstrap(rpc.clone(), bridge.clone());
    let mut host = Host::default();
    host.begin(rpc, bridge);
    host
}
impl Host {
    pub(super) fn begin(&mut self, rpc: &PeerRpcClient, bridge: &Arc<RuntimeBridge>) {
        self.reset();
        if !bridge.is_embedded_capture() {
            bridge.update_snapshot(|s| s.host_activating = true);
            let bridge = bridge.clone();
            let rpc = rpc.clone();
            self.pending = Some(tokio::spawn(async move { activate(&rpc, &bridge).await }));
        }
    }
    pub(super) fn reset(&mut self) {
        if let Some(job) = self.pending.take() {
            job.abort();
        }
    }
    pub(super) async fn ensure(
        &mut self,
        rpc: &PeerRpcClient,
        bridge: &RuntimeBridge,
        ws: &str,
    ) -> bool {
        if let Some(job) = self.pending.take() {
            let _ = job.await;
        }
        delivery::status(rpc, bridge, ws).await == Some(true) || activate(rpc, bridge).await
    }
}
pub(super) async fn activate(rpc: &PeerRpcClient, bridge: &RuntimeBridge) -> bool {
    let outcome = rpc.activate_bot_host().await;
    if outcome.is_ok() {
        // Refresh any projections and pending obligation/approval caches that hydrated
        // before `hostConfigure` finished startup worker recovery and zero-effect retirement.
        let targets: Vec<String> = {
            let snap = bridge.snapshot();
            let mut ids: Vec<String> = snap
                .projections
                .keys()
                .chain(snap.conversations.keys())
                .cloned()
                .collect();
            ids.sort();
            ids.dedup();
            ids
        };
        for ws in targets {
            hydrate_single_projection(rpc, bridge, &ws).await;
            approvals::refresh(rpc, bridge, &ws).await;
        }
    }
    bridge.update_snapshot(|s| {
        s.host_activating = false;
        s.host_error = outcome.as_ref().err().map(|e| match e {
            LocalCoreError::Protocol { message } if message == "Bot host inactive" => {
                if s.locale.starts_with("zh") {
                    "宿主未启用".into()
                } else {
                    "Host disabled".into()
                }
            }
            _ => delivery::error(e, s.locale.starts_with("zh")),
        });
        if outcome.is_ok() {
            s.host_status.clear();
        }
    });
    outcome.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use peer_core_rpc::{
        CoreCapabilitiesSummary, InitializeResult, PROTOCOL_VERSION, ServerInfo, TransportMode,
    };
    use serde_json::{Value, json};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    #[tokio::test]
    async fn slow_then_rejected_host_cannot_delay_roster_and_send_retries() {
        let tmp = tempfile::tempdir().unwrap();
        let (client, server) = tokio::io::duplex(65536);
        let (read, write) = tokio::io::split(client);
        let (sr, mut sw) = tokio::io::split(server);
        let (began, mut wait) = tokio::sync::mpsc::unbounded_channel();
        let (release, mut released) = tokio::sync::mpsc::unbounded_channel();
        let handle = tokio::spawn(async move {
            let mut lines = BufReader::new(sr).lines();
            let mut calls = 0;
            while let Some(line) = lines.next_line().await.unwrap() {
                let msg: Value = serde_json::from_str(&line).unwrap();
                let result = match msg["method"].as_str().unwrap() {
                    "core.initialize" => json!(InitializeResult {
                        bound_cdhash: None,
                        protocol_version: PROTOCOL_VERSION,
                        server: ServerInfo {
                            name: "peer-core".into(),
                            version: "0.2.0-rc.1".into()
                        },
                        pid: 4242,
                        capabilities: CoreCapabilitiesSummary {
                            project_session_coordination_version: Some(1),
                            domains: vec!["core".into(), "project".into()],
                            planned_domains: vec![],
                            bidirectional_host_calls: true,
                            registered_external_capabilities: vec![]
                        },
                        memory_writer_guard: None
                    }),
                    "project.bot.list" => {
                        json!({"ok":true,"items":[{"workspaceId":"peer","botId":"peer","logicalConversationId":"cid","profile":{"displayName":"Peer","kind":"global"}}]})
                    }
                    "project.bot.hostConfigure" => {
                        calls += 1;
                        if calls == 1 {
                            began.send(()).unwrap();
                            released.recv().await.unwrap();
                        }
                        json!({"enabled":calls==1||calls>3})
                    }
                    "project.bot.hostStatus" => {
                        json!({"ok":true,"enabled":calls==1||calls>3,"ownedWorkspaces":["peer"]})
                    }
                    "project.bot.readConversation" => {
                        json!({"ok":true,"logicalConversationId":"cid","messages":[{"id":"m","inputId":"i","role":"user","content":"hi"}]})
                    }
                    "project.bot.readProjectionV1" if msg["params"]["cursor"] == "older" => {
                        json!({"schemaVersion":1,"generation":1,"snapshotSeq":46,"logicalConversationId":"cid","segmentNo":1,"sourceWatermarks":{},"items":[],"attempts":[{"inputId":"earlier","attemptId":"old","state":"effect_unknown","version":7,"retryable":false,"actionIds":["verify"]}],"rail":[],"actions":[],"tombstones":[],"resetRequired":false})
                    }
                    "project.bot.readProjectionV1" if calls > 3 => {
                        json!({"schemaVersion":1,"generation":1,"snapshotSeq":46,"logicalConversationId":"cid","segmentNo":1,"sourceWatermarks":{},"items":[],"attempts":[{"inputId":"i","attemptId":"a1","state":"queued","version":1,"retryable":false,"actionIds":[]},{"inputId":"earlier","attemptId":"old","state":"effect_unknown","version":7,"retryable":false,"actionIds":["verify"]}],"rail":[],"actions":[{"kind":"reconcile","actionId":"verify","display":{"zh":"核验","en":"Verify"},"target":"old","enabled":true,"subject":{"attemptId":"old"},"version":7,"priority":1}],"tombstones":[],"resetRequired":false})
                    }
                    "project.bot.readProjectionV1" => {
                        json!({"schemaVersion":1,"generation":1,"snapshotSeq":45,"logicalConversationId":"cid","segmentNo":1,"sourceWatermarks":{},"items":[],"attempts":[{"inputId":"i","attemptId":"a1","state":"queued","version":1,"retryable":false,"actionIds":[]}],"rail":[],"actions":[],"tombstones":[],"resetRequired":false})
                    }
                    "settings.get" => json!({"locale":"zh-CN"}),
                    "workspace.list" => json!([]),
                    _ => json!({"ok":true}),
                };
                let out = json!({"jsonrpc":"2.0","id":msg["id"],"result":result});
                sw.write_all(format!("{out}\n").as_bytes()).await.unwrap();
            }
        });
        let rpc = PeerRpcClient::connect_io(
            read,
            write,
            LocalCoreClientConfig::new(tmp.path())
                .with_transport(TransportMode::Stdio)
                .with_heartbeat_interval(None),
        )
        .await
        .unwrap();
        let bridge = RuntimeBridge::new_isolated();
        let mut host = publish(&bridge, &rpc, rpc.bootstrap().await.unwrap());
        timeout(Duration::from_secs(2), wait.recv())
            .await
            .unwrap()
            .unwrap();
        let s = bridge.snapshot();
        assert!(s.ready && s.connected && s.last_error.is_none());
        assert_eq!(default_bot(&s.bots).unwrap().display_name(), "Peer");
        tokio::time::sleep(Duration::from_millis(5150)).await;
        assert!(!host.pending.as_ref().unwrap().is_finished());
        release.send(()).unwrap();
        assert!(host.ensure(&rpc, &bridge, "peer").await);
        host.begin(&rpc, &bridge);
        assert!(!host.pending.take().unwrap().await.unwrap());
        assert!(bridge.snapshot().host_error.is_some());
        assert!(!host.ensure(&rpc, &bridge, "peer").await);
        bridge.update_snapshot(|s| s.conversations.entry("peer".into()).or_default().loaded = true);
        delivery::changed(&rpc, &bridge, &json!({"workspaceIds":["peer"]})).await;
        let failed = bridge.presentation_snapshot();
        assert_eq!(failed.projections["peer"].snapshot_seq, 45);
        assert_eq!(
            failed.conversations["peer"].messages[0].delivery_state,
            DeliveryReceiptState::Queued
        );
        assert!(
            failed.conversations["peer"]
                .delivery
                .as_ref()
                .unwrap()
                .reason
                .contains("激活")
        );
        assert!(host.ensure(&rpc, &bridge, "peer").await);
        assert!(bridge.snapshot().host_error.is_none());
        delivery::changed(&rpc, &bridge, &json!({"workspaceIds":["peer"]})).await;
        let restored = bridge.presentation_snapshot();
        assert_eq!(restored.projections["peer"].attempts.len(), 2);
        assert!(matches!(
            restored.conversations["peer"]
                .delivery
                .as_ref()
                .unwrap()
                .action,
            Some(delivery::Recovery::Reconcile { version: 7, .. })
        ));
        handle.abort();
    }
}
