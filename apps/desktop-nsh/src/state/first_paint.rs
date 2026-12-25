use super::*;
use peer_core_rpc::{
    FilteredEventReceiver, LocalCoreClientConfig, LocalCoreError, TransportMode,
    local_client::start_phase::{OBSERVER, StartPhase, enter},
};
use std::time::Instant;

fn hint(phase: StartPhase, zh: bool) -> &'static str {
    use StartPhase::*;
    let (cn, en) = match phase {
        Signature => (
            "正在验证本地服务，请点重试。",
            "Verifying the local service. Try again.",
        ),
        Handoff => (
            "正在完成版本切换，请点重试。",
            "Switching versions. Try again.",
        ),
        Discovery | Launch => (
            "本地服务仍在启动，请点重试。",
            "The local service is starting. Try again.",
        ),
        Handshake => (
            "本地服务未响应，请点重试。",
            "The local service did not respond. Try again.",
        ),
        GlobalBot => ("正在恢复机器人，请点重试。", "Restoring Peer. Try again."),
        Roster => (
            "读取工作区超时，请点重试。",
            "Loading workspaces timed out. Try again.",
        ),
    };
    if zh { cn } else { en }
}

async fn daemon(
    cfg: LocalCoreClientConfig,
) -> Result<(PeerRpcClient, FilteredEventReceiver, BootstrapSnapshot), LocalCoreError> {
    let rpc = PeerRpcClient::connect(cfg).await?;
    let events = rpc.subscribe_events();
    enter(StartPhase::GlobalBot);
    let ensured = rpc.ensure_global_bot().await;
    enter(StartPhase::Roster);
    let snapshot = rpc.initial_roster().await;
    let snap = match (ensured, snapshot) {
        (Ok(global), Ok(snap))
            if global.ok
                && !snap.bots.is_empty()
                && (global.workspace_id.is_empty()
                    || snap
                        .bots
                        .iter()
                        .any(|b| b.workspace_id == global.workspace_id)) =>
        {
            snap
        }
        (global, snapshot) => {
            if let Ok(global) = &global
                && !global.ok
            {
                let code = global
                    .code
                    .as_deref()
                    .filter(|code| {
                        matches!(
                            *code,
                            "GLOBAL_BOT_IDENTITY_CONFLICT"
                                | "BACKGROUND_VERSION_CHANGED"
                                | "STORE_LOCK_BUSY"
                                | "REGISTRATION_CONFLICT"
                                | "MATTER_STORE_UNAVAILABLE"
                        )
                    })
                    .unwrap_or("rejected");
                eprintln!("START_FAILURE method=project.bot.ensureGlobal code={code}");
            }
            let _ = rpc.shutdown_if_idle().await;
            return Err(global.err().or_else(|| snapshot.err()).unwrap_or_else(|| {
                LocalCoreError::Protocol {
                    message: "Roster unavailable".into(),
                }
            }));
        }
    };
    Ok((rpc, events, snap))
}

pub(super) async fn connect(
    cfg: LocalCoreClientConfig,
    b: &RuntimeBridge,
) -> Option<(PeerRpcClient, FilteredEventReceiver, BootstrapSnapshot)> {
    static ATTEMPT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let id = ATTEMPT.fetch_add(1, Ordering::Relaxed);
    let phase = Arc::new(std::sync::Mutex::new((
        StartPhase::Signature,
        Instant::now(),
    )));
    let watch = phase.clone();
    let observer = Arc::new(move |next: StartPhase| {
        let mut current = watch.lock().unwrap_or_else(|e| e.into_inner());
        tracing::debug!(id,phase=?current.0,elapsed_ms=current.1.elapsed().as_millis() as u64,?next,"Peer startup");
        *current = (next, Instant::now());
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    let result = OBSERVER
        .scope(observer, async {
            if matches!(cfg.transport, TransportMode::Stdio) {
                return startup::connect(cfg, b).await;
            }
            let limit = Duration::from_secs(15);
            tokio::time::timeout_at(deadline, daemon(cfg))
                .await
                .unwrap_or_else(|_| {
                    Err(LocalCoreError::Timeout {
                        method: "startup".into(),
                        timeout: limit,
                    })
                })
        })
        .await;
    let (last, start) = *phase.lock().unwrap_or_else(|e| e.into_inner());
    tracing::debug!(id,phase=?last,elapsed_ms=start.elapsed().as_millis() as u64,ok=result.is_ok(),"Peer startup ended");
    match result {
        Ok(connected) => Some(connected),
        Err(err) => {
            let kind = match &err {
                LocalCoreError::Rpc(_) => "Rpc",
                LocalCoreError::Timeout { .. } => "Timeout",
                LocalCoreError::Backpressure { .. } => "Backpressure",
                LocalCoreError::Cancelled => "Cancelled",
                LocalCoreError::Disconnected { .. } => "Disconnected",
                LocalCoreError::Shutdown => "Shutdown",
                LocalCoreError::OfflineCutoverRequired { .. } => "OfflineCutoverRequired",
                LocalCoreError::MemoryWriterFloorUnsupported { .. } => {
                    "MemoryWriterFloorUnsupported"
                }
                LocalCoreError::VersionMismatch { .. } => "VersionMismatch",
                LocalCoreError::DaemonHandoffFailed { .. } => "DaemonHandoffFailed",
                LocalCoreError::BundleBindingInvalid { .. } => "BundleBindingInvalid",
                LocalCoreError::BinaryNotFound { .. } => "BinaryNotFound",
                LocalCoreError::SpawnFailed { .. } => "SpawnFailed",
                LocalCoreError::Io { .. } => "Io",
                LocalCoreError::Protocol { .. } => "Protocol",
            };
            eprintln!("START_FAILURE phase={last:?} kind={kind}");
            if let Ok(mut slot) = b.worker_tx.lock() {
                *slot = None;
            }
            b.update_snapshot(|s| {
                s.connected = false;
                s.reconnecting = false;
                let zh = s.locale.starts_with("zh");
                s.last_error = Some(
                    if matches!(err, LocalCoreError::Timeout { .. }) {
                        hint(last, zh)
                    } else {
                        match &err {
                            LocalCoreError::DaemonHandoffFailed { message } if message == "other_copy" => {
                                if zh {
                                    "另一份 Peer 正在使用本地服务。请先退出那份应用，再从同一位置打开。"
                                } else {
                                    "Quit the other copy of Peer, then reopen this one."
                                }
                            }
                            LocalCoreError::Rpc(r) if r.message == "ROSTER_UNAVAILABLE" => {
                                if zh {
                                    "工作区资料暂时无法读取，请稍后重试。"
                                } else {
                                    "Workspace details are unavailable. Try again shortly."
                                }
                            }
                            _ => startup::reason(&err, zh),
                        }
                    }
                    .into(),
                );
            });
            b.started.store(false, Ordering::SeqCst);
            None
        }
    }
}

#[tokio::test]
async fn delayed_handoff_retains_its_own_phase() {
    let (tx, rx) = tokio::sync::watch::channel(StartPhase::Discovery);
    let waiting = OBSERVER.scope(
        Arc::new(move |p| {
            tx.send_replace(p);
        }),
        async {
            enter(StartPhase::Handoff);
            std::future::pending::<()>().await
        },
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(10), waiting)
            .await
            .is_err()
    );
    assert_eq!(hint(*rx.borrow(), true), "正在完成版本切换，请点重试。");
}
