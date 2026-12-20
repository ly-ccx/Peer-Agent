//! Reactive state bridge between the pure-Rust NSH UI tree and the background
//! Tokio `PeerRpcClient` (`LocalCoreClient`) worker.

use crate::{
    rpc::{
        BootstrapSnapshot, BotListItem, PeerRpcClient, SettingsAppearanceMode, build_client_config,
        build_nsh_reverse_host_handler,
    },
    ui::theme::FrostTheme,
};
use crossbeam_channel::{Receiver, Sender, unbounded};
use peer_core_rpc::{ConnectionState, LocalCoreEvent};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

/// Snapshot rendered by the Wave 0 Frost v2 three-card shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeSnapshot {
    pub connection_label: String,
    pub connected: bool,
    pub generation: u64,
    pub server_version: String,
    pub daemon_pid: u32,
    pub locale: String,
    pub bots: Vec<BotListItem>,
    pub workspace_count: usize,
    pub resync_count: u64,
    pub last_notification: Option<String>,
    pub last_error: Option<String>,
    pub ready: bool,
}

impl Default for RuntimeSnapshot {
    fn default() -> Self {
        Self {
            connection_label: "Connecting to Peer Core".to_owned(),
            connected: false,
            generation: 0,
            server_version: String::new(),
            daemon_pid: 0,
            locale: "zh-CN".to_owned(),
            bots: Vec::new(),
            workspace_count: 0,
            resync_count: 0,
            last_notification: None,
            last_error: None,
            ready: false,
        }
    }
}

/// Commands emitted from UI / platform lifecycle into the Core worker or UI tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppCommand {
    Refresh,
    WakeProbe,
    SetTheme(FrostTheme),
    ToggleTheme,
    ToggleCanvas,
    SelectBot(usize),
    Shutdown { shutdown_if_last: bool },
}

/// Shared process-level runtime bridge used by the desktop shell and offscreen capture mode.
pub struct RuntimeBridge {
    snapshot: Mutex<RuntimeSnapshot>,
    ui_tx: Sender<AppCommand>,
    ui_rx: Receiver<AppCommand>,
    ui_wake: Arc<tokio::sync::Notify>,
    worker_tx: Mutex<Option<tokio::sync::mpsc::UnboundedSender<AppCommand>>>,
    started: AtomicBool,
    shutdown_done: AtomicBool,
    embedded_capture: AtomicBool,
}

static BRIDGE: OnceLock<Arc<RuntimeBridge>> = OnceLock::new();

impl RuntimeBridge {
    pub fn global() -> Arc<Self> {
        Arc::clone(BRIDGE.get_or_init(Self::new_isolated))
    }

    fn new_isolated() -> Arc<Self> {
        let (ui_tx, ui_rx) = unbounded();
        Arc::new(Self {
            snapshot: Mutex::new(RuntimeSnapshot::default()),
            ui_tx,
            ui_rx,
            ui_wake: Arc::new(tokio::sync::Notify::new()),
            worker_tx: Mutex::new(None),
            started: AtomicBool::new(false),
            shutdown_done: AtomicBool::new(false),
            embedded_capture: AtomicBool::new(false),
        })
    }

    /// Returns the event-driven wakeup notifier fired whenever a snapshot or UI command arrives
    /// (zero polling / zero idle timers).
    pub fn ui_wake(&self) -> Arc<tokio::sync::Notify> {
        Arc::clone(&self.ui_wake)
    }

    pub fn set_embedded_capture(&self, enabled: bool) {
        self.embedded_capture.store(enabled, Ordering::SeqCst);
    }

    pub fn is_embedded_capture(&self) -> bool {
        self.embedded_capture.load(Ordering::SeqCst)
    }

    pub fn snapshot(&self) -> RuntimeSnapshot {
        self.snapshot.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn update_snapshot(&self, f: impl FnOnce(&mut RuntimeSnapshot)) {
        if let Ok(mut guard) = self.snapshot.lock() {
            f(&mut guard);
        }
        self.ui_wake.notify_waiters();
    }

    pub fn send_ui_command(&self, cmd: AppCommand) {
        let _ = self.ui_tx.send(cmd);
        self.ui_wake.notify_waiters();
    }

    pub fn drain_ui_commands(&self) -> Vec<AppCommand> {
        let mut out = Vec::new();
        while let Ok(cmd) = self.ui_rx.try_recv() {
            out.push(cmd);
        }
        out
    }

    pub fn send_worker_command(&self, cmd: AppCommand) {
        if let Ok(guard) = self.worker_tx.lock()
            && let Some(tx) = guard.as_ref()
        {
            let _ = tx.send(cmd);
        }
    }

    pub fn is_shutdown_done(&self) -> bool {
        self.shutdown_done.load(Ordering::SeqCst)
    }

    /// Starts the background Tokio worker connected to `peer-native` via `LocalCoreClient`.
    /// Safe to call multiple times (only spawns once).
    pub fn start_core_worker(self: &Arc<Self>) {
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let Some(data_home) = resolve_data_home() else {
            self.update_snapshot(|s| {
                s.connection_label = "Isolated offline preview".to_owned();
                s.ready = true;
            });
            return;
        };

        let bridge = Arc::clone(self);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<AppCommand>();
        if let Ok(mut guard) = self.worker_tx.lock() {
            *guard = Some(tx);
        }

        thread::Builder::new()
            .name("peer-nsh-core".to_owned())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                else {
                    bridge.update_snapshot(|s| {
                        s.connection_label = "Runtime init failed".to_owned();
                        s.last_error = Some("failed creating tokio runtime".to_owned());
                        s.ready = true;
                    });
                    return;
                };

                rt.block_on(async move {
                    let bridge_notify = Arc::clone(&bridge);
                    let handler = build_nsh_reverse_host_handler(
                        |_url| Ok(()),
                        move |note| {
                            bridge_notify.update_snapshot(|s| {
                                s.last_notification = Some(format!("{}: {}", note.title, note.body));
                            });
                        },
                    );
                    let cfg = build_client_config(data_home, handler);
                    let rpc = match PeerRpcClient::connect(cfg).await {
                        Ok(rpc) => rpc,
                        Err(err) => {
                            bridge.update_snapshot(|s| {
                                s.connection_label = "Core unavailable".to_owned();
                                s.connected = false;
                                s.last_error = Some(err.to_string());
                                s.ready = true;
                            });
                            return;
                        }
                    };

                    if let Ok(snap) = rpc.bootstrap().await {
                        apply_bootstrap(&bridge, snap);
                    } else {
                        bridge.update_snapshot(|s| {
                            s.connection_label = "Connected".to_owned();
                            s.connected = true;
                            s.ready = true;
                        });
                    }

                    let mut events = rpc.subscribe_events();
                    loop {
                        tokio::select! {
                            biased;
                            cmd = rx.recv() => {
                                match cmd {
                                    Some(AppCommand::Refresh) => {
                                        if let Ok(snap) = rpc.bootstrap().await {
                                            apply_bootstrap(&bridge, snap);
                                        }
                                    }
                                    Some(AppCommand::WakeProbe) => {
                                        let _ = rpc.probe_now().await;
                                        let _ = rpc.verify_or_rebind_bundle().await;
                                    }
                                    Some(AppCommand::Shutdown { shutdown_if_last }) => {
                                        let _ = rpc.shutdown(shutdown_if_last).await;
                                        bridge.shutdown_done.store(true, Ordering::SeqCst);
                                        return;
                                    }
                                    None => {
                                        let _ = rpc.shutdown(false).await;
                                        bridge.shutdown_done.store(true, Ordering::SeqCst);
                                        return;
                                    }
                                    _ => {}
                                }
                            }
                            ev = events.recv() => {
                                match ev {
                                    Ok(LocalCoreEvent::ResyncRequired { lagged }) => {
                                        bridge.update_snapshot(|s| {
                                            s.resync_count = s.resync_count.saturating_add(lagged.max(1));
                                        });
                                        if let Ok(snap) = rpc.bootstrap().await {
                                            apply_bootstrap(&bridge, snap);
                                        }
                                    }
                                    Ok(LocalCoreEvent::StateChanged(state)) => {
                                        match state {
                                            ConnectionState::Connected { generation, pid, server_version, .. } => {
                                                bridge.update_snapshot(|s| {
                                                    s.connected = true;
                                                    s.generation = generation;
                                                    s.daemon_pid = pid;
                                                    s.server_version = server_version;
                                                    s.connection_label = format!("Connected · gen {generation}");
                                                    s.last_error = None;
                                                });
                                                if let Ok(snap) = rpc.bootstrap().await {
                                                    apply_bootstrap(&bridge, snap);
                                                }
                                            }
                                            ConnectionState::Reconnecting { attempt } => {
                                                bridge.update_snapshot(|s| {
                                                    s.connected = false;
                                                    s.connection_label = format!("Reconnecting (attempt {attempt})");
                                                });
                                            }
                                            ConnectionState::Disconnected { reason } => {
                                                bridge.update_snapshot(|s| {
                                                    s.connected = false;
                                                    s.connection_label = "Disconnected".to_owned();
                                                    s.last_error = Some(reason);
                                                });
                                            }
                                            ConnectionState::Shutdown => {
                                                bridge.update_snapshot(|s| {
                                                    s.connected = false;
                                                    s.connection_label = "Shutdown".to_owned();
                                                });
                                                bridge.shutdown_done.store(true, Ordering::SeqCst);
                                                return;
                                            }
                                            ConnectionState::Connecting => {}
                                        }
                                    }
                                    Ok(LocalCoreEvent::Notification { method, params }) => {
                                        if method == "host.notification.show"
                                            && let Some(note) = peer_core_rpc::HostNotificationEvent::from_notification(&method, &params)
                                        {
                                            bridge.update_snapshot(|s| {
                                                s.last_notification = Some(format!("{}: {}", note.title, note.body));
                                            });
                                        } else if matches!(
                                            method.as_str(),
                                            "settings.changed"
                                                | "project.bot.changed"
                                                | "workspace.changed"
                                        ) && let Ok(snap) = rpc.bootstrap().await
                                        {
                                            apply_bootstrap(&bridge, snap);
                                        }
                                    }
                                    Err(_) => return,
                                }
                            }
                        }
                    }
                });
            })
            .ok();
    }

    /// Requests graceful shutdown of the background `LocalCoreClient` and waits up to `timeout`.
    pub fn shutdown_blocking(&self, shutdown_if_last: bool, timeout: Duration) {
        if !self.started.load(Ordering::SeqCst) {
            self.shutdown_done.store(true, Ordering::SeqCst);
            return;
        }
        self.send_worker_command(AppCommand::Shutdown { shutdown_if_last });
        let deadline = std::time::Instant::now() + timeout;
        while !self.is_shutdown_done() && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
    }
}

fn apply_bootstrap(bridge: &RuntimeBridge, snap: BootstrapSnapshot) {
    let default_theme = match snap.settings.appearance.mode {
        SettingsAppearanceMode::Dark => Some(FrostTheme::Obsidian),
        SettingsAppearanceMode::Light => Some(FrostTheme::Paper),
        SettingsAppearanceMode::System => None,
    };
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = snap.connection_generation.max(1);
        s.server_version = snap.server_version;
        s.daemon_pid = snap.daemon_pid;
        s.locale = snap.settings.effective_locale().to_owned();
        s.bots = snap.bots;
        s.workspace_count = snap.workspaces.len();
        s.connection_label = format!("Connected · gen {}", s.generation);
        s.last_error = None;
        s.ready = true;
    });
    if let Some(theme) = default_theme
        && !bridge.is_embedded_capture()
    {
        bridge.send_ui_command(AppCommand::SetTheme(theme));
    }
}

/// Resolves the Peer Core data home strictly from `PEER_AGENT_HOME` or `PEER_DATA_HOME`
/// when provided (ensuring tests and capture runs never touch `~/.peer-agent`).
/// In interactive desktop runs without overrides, falls back to `$HOME/.peer-agent`.
pub fn resolve_data_home() -> Option<PathBuf> {
    if std::env::var_os("PEER_NSH_OFFLINE").is_some() {
        return None;
    }
    for key in ["PEER_AGENT_HOME", "PEER_DATA_HOME"] {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(PathBuf::from(trimmed));
            }
        }
    }
    // Never default to user ~/.peer-agent when running in automated capture or smoke modes.
    if std::env::var_os("PEER_NSH_CAPTURE_DIR").is_some()
        || std::env::args().any(|a| a == "--smoke")
    {
        return None;
    }
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|home| PathBuf::from(home).join(".peer-agent"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn ui_wake_enable_before_drain_prevents_lost_notify_waiters() {
        let bridge = RuntimeBridge::new_isolated();
        let wake = bridge.ui_wake();

        // Simulate the exact race window: register waiter via `enable()`, drain empty state,
        // and receive concurrent `update_snapshot()` + `send_ui_command()` BEFORE `notified.await`.
        let notified = wake.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

        assert!(bridge.drain_ui_commands().is_empty());
        assert_eq!(bridge.snapshot().generation, 0);

        bridge.update_snapshot(|s| {
            s.connected = true;
            s.generation = 7;
            s.ready = true;
        });
        bridge.send_ui_command(AppCommand::SetTheme(FrostTheme::Obsidian));

        tokio::time::timeout(Duration::from_millis(500), notified)
            .await
            .expect("enabled waiter must wake immediately without losing notify_waiters()");

        assert_eq!(bridge.snapshot().generation, 7);
        assert_eq!(
            bridge.drain_ui_commands(),
            vec![AppCommand::SetTheme(FrostTheme::Obsidian)]
        );
    }

    #[tokio::test]
    async fn ui_wake_enable_loop_delivers_all_concurrent_updates_from_worker_thread() {
        const TOTAL_UPDATES: u64 = 200;
        let bridge = RuntimeBridge::new_isolated();
        let wake = bridge.ui_wake();

        let producer_bridge = Arc::clone(&bridge);
        let producer = std::thread::spawn(move || {
            for seq in 1..=TOTAL_UPDATES {
                producer_bridge.update_snapshot(|s| {
                    s.generation = seq;
                    s.connected = true;
                    s.ready = true;
                });
                producer_bridge.send_ui_command(AppCommand::SelectBot(seq as usize));
                if seq % 7 == 0 {
                    std::thread::yield_now();
                }
            }
        });

        let received_commands = tokio::time::timeout(Duration::from_secs(3), async move {
            let mut count = 0usize;
            loop {
                let notified = wake.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();

                count += bridge.drain_ui_commands().len();
                let snap = bridge.snapshot();
                if snap.generation == TOTAL_UPDATES && count == TOTAL_UPDATES as usize {
                    return count;
                }
                notified.await;
            }
        })
        .await
        .expect("consumer loop must observe final update without stalling on lost wakeup");

        producer.join().expect("producer thread must exit cleanly");
        assert_eq!(received_commands, TOTAL_UPDATES as usize);
    }
}
