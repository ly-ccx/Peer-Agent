//! Serialize update jobs independently of the Core command loop (including emergency stop).
use super::*;
use crate::{
    rpc::UpdateChannelPreference as Channel,
    state::{AppCommand, RuntimeBridge},
};
use std::sync::Arc;
use tokio::sync::mpsc;

pub(crate) fn start(
    bridge: Arc<RuntimeBridge>,
    rpc: Option<PeerRpcClient>,
    config: UpdaterConfig,
) -> (
    mpsc::UnboundedSender<AppCommand>,
    tokio::task::JoinHandle<()>,
) {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let worker = tokio::spawn(async move {
        let mut service = match UpdaterService::new(config) {
            Ok(s) => s,
            Err(e) => {
                failure(&bridge, UpdaterSnapshot::default(), e);
                return;
            }
        };
        publish(&bridge, service.snapshot());
        let mut next = tokio::time::Instant::now();
        loop {
            let cmd = tokio::select! {
                biased;
                cmd = rx.recv() => match cmd { Some(c) => c, None => break },
                _ = tokio::time::sleep_until(next), if service.config.auto_check_enabled => {
                    next = tokio::time::Instant::now() + service.config.check_interval;
                    if !service.scheduler.is_due(Instant::now(), service.snapshot.phase) {
                        continue;
                    }
                    AppCommand::CheckForUpdates
                }
            };
            if matches!(
                cmd,
                AppCommand::SetUpdateAutoCheck(_) | AppCommand::SetUpdateChannel(_)
            ) {
                bridge.update_snapshot(|s| s.command_error = None);
            }
            let patch = match &cmd {
                AppCommand::SetUpdateChannel(c) => {
                    Some(serde_json::json!({"updateChannel":c.as_api_str()}))
                }
                AppCommand::SetUpdateAutoCheck(b) => Some(serde_json::json!({"updateAutoCheck":b})),
                _ => None,
            };
            if let (Some(client), Some(patch)) = (&rpc, patch)
                && !client
                    .update_settings_patch(patch.clone())
                    .await
                    .is_ok_and(|raw| {
                        patch
                            .as_object()
                            .unwrap()
                            .iter()
                            .all(|(k, v)| raw.get(k) == Some(v))
                    })
            {
                bridge.update_snapshot(|s| {
                    s.command_error =
                        Some("更新设置未保存 / Update preferences were not saved".into())
                });
                continue;
            }
            let result = match cmd {
                AppCommand::SetUpdateChannel(channel) => {
                    let pref = UpdateChannelPreference::from_wire(channel.as_api_str());
                    if pref != service.config.channel_preference {
                        service.set_channel_preference(pref);
                        reset(&mut service);
                    }
                    Ok(())
                }
                AppCommand::SetUpdateAutoCheck(enabled) => {
                    service.set_auto_check_enabled(enabled);
                    if enabled {
                        next = tokio::time::Instant::now();
                    }
                    Ok(())
                }
                AppCommand::CheckForUpdates => {
                    if should_skip_update_check(service.snapshot.phase) {
                        continue;
                    }
                    reset(&mut service);
                    service.snapshot.phase = UpdaterPhase::Checking;
                    publish(&bridge, service.snapshot());
                    service.scheduler.record_check(Instant::now());
                    next = tokio::time::Instant::now() + service.config.check_interval;
                    service.check_for_updates().await.map(|_| ())
                }
                AppCommand::StartUpdateDownload { force_full } => {
                    if service.snapshot.phase == UpdaterPhase::ReadyToRestart {
                        continue;
                    }
                    let target = target();
                    let root = match &target {
                        Some(InstallTarget::Directory { root, .. }) => Some(root.as_path()),
                        _ => None,
                    };
                    service
                        .download_update(root, force_full, |s| publish(&bridge, s))
                        .await
                        .map(|_| ())
                }
                AppCommand::InstallUpdateAndRestart => {
                    if let (Some(client), Some(install)) = (&rpc, target()) {
                        let mut installing = service.snapshot.clone();
                        if installing.phase != UpdaterPhase::ReadyToRestart {
                            continue;
                        }
                        installing.phase = UpdaterPhase::Installing;
                        publish(&bridge, &installing);
                        match service
                            .install_and_restart(
                                || shutdown_peer_daemon_gracefully(client, Duration::from_secs(15)),
                                install,
                            )
                            .await
                        {
                            Ok(out) => {
                                match std::process::Command::new(out.restart_executable).spawn() {
                                    Ok(_) => std::process::exit(0),
                                    Err(e) => Err(UpdaterError::Install(e.to_string())),
                                }
                            }
                            Err(e) => Err(e),
                        }
                    } else {
                        Err(UpdaterError::Install(
                            "Please use the installed application to restart.".into(),
                        ))
                    }
                }
                _ => continue,
            };
            if result.is_err() && service.snapshot.phase != UpdaterPhase::Stalled {
                service.snapshot.phase = UpdaterPhase::Error;
            }
            match result {
                Ok(()) => publish(&bridge, service.snapshot()),
                Err(e) => failure(&bridge, service.snapshot.clone(), e),
            }
        }
    });
    (tx, worker)
}

fn reset(service: &mut UpdaterService) {
    service.available = None;
    service.partial_full_buffer.clear();
    service.snapshot = UpdaterSnapshot {
        current_version: service.config.current_version.clone(),
        channel_preference: service.config.channel_preference,
        auto_check_enabled: service.config.auto_check_enabled,
        ..Default::default()
    };
}
fn target() -> Option<InstallTarget> {
    if cfg!(target_os = "linux") {
        return AppImageInstaller::from_env()
            .ok()
            .map(InstallTarget::AppImage);
    }
    let executable = std::env::current_exe().ok()?;
    let root = if cfg!(target_os = "macos") {
        executable
            .ancestors()
            .find(|p| p.extension().is_some_and(|v| v == "app"))?
            .to_owned()
    } else {
        let dir = executable.parent()?;
        if !dir.join("peer-native.exe").is_file() {
            return None;
        }
        dir.to_owned()
    };
    Some(InstallTarget::Directory { root, executable })
}
fn failure(bridge: &RuntimeBridge, mut s: UpdaterSnapshot, e: UpdaterError) {
    if s.phase != UpdaterPhase::Stalled {
        s.phase = UpdaterPhase::Error;
    }
    s.signature_verified = false;
    let zh = bridge.snapshot().locale.starts_with("zh");
    let message = match (e, zh) {
        (UpdaterError::Config(_), true) => "更新配置或验证密钥不可用",
        (UpdaterError::Config(_), false) => "Update configuration or verification key unavailable",
        (UpdaterError::SignatureRejected(_) | UpdaterError::Manifest(_), true) => "无法验证更新",
        (UpdaterError::SignatureRejected(_) | UpdaterError::Manifest(_), false) => {
            "Update verification failed"
        }
        (UpdaterError::DaemonShutdownFailed(_) | UpdaterError::Install(_), true) => {
            "安装中断，请重新打开应用"
        }
        (UpdaterError::DaemonShutdownFailed(_) | UpdaterError::Install(_), false) => {
            "Installation interrupted. Reopen the app."
        }
        (_, true) => "更新失败，请检查网络与可用空间后重试",
        (_, false) => "Check your connection and free space, then retry.",
    };
    s.error = Some(message.into());
    publish(bridge, &s);
}
fn publish(bridge: &RuntimeBridge, s: &UpdaterSnapshot) {
    bridge.update_snapshot(|state| {
        let center = &mut state.update_center;
        center.current_version.clone_from(&s.current_version);
        center.channel = Channel::from_api_str(s.channel_preference.as_str());
        state.settings_state.update_channel = center.channel;
        center.latest_version.clone_from(&s.available_version);
        center.release_notes = s.release_notes.clone().unwrap_or_default();
        center.phase = s.phase.as_str().into();
        center.last_checked_label = s.last_checked_at_ms.map(|t| t.to_string());
        state.updater_state = s.clone();
    });
}
