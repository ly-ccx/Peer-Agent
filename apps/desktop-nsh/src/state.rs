//! Reactive state bridge between the pure-Rust NSH UI tree and the background
//! Tokio `PeerRpcClient` (`LocalCoreClient`) worker.

#![forbid(unsafe_code)]

use crate::{
    rpc::{
        BootstrapSnapshot, BotAvatarModel, BotKind, BotListItem, BotListSession, BotProfileSummary,
        BotStateSummary, GroupChatMeta, GroupChatView, LocalizedText, MatterPresentationPhase,
        MatterPresentationTone, MatterPresentationV1, MatterProjectionItem, PeerRpcClient,
        ProjectionSnapshot, ReadProjectionRequest, RuntimeBinding, SettingsAppearanceMode,
        WorkspaceSummary, build_client_config, build_nsh_reverse_host_handler,
    },
    ui::{
        cat_avatar::{CatBgTheme, CatCoat},
        theme::FrostTheme,
    },
};
use crossbeam_channel::{Receiver, Sender, unbounded};
use peer_core_rpc::{ConnectionState, LocalCoreEvent};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

/// Active top-level presentation mode for the desktop shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShellViewMode {
    /// Production three-floating-card WorkspaceRoster + Center Paper + Work Panel shell.
    #[default]
    Main,
    /// Visual-ruler specimen view displaying all 8 cat coats × 5 moods × accessories,
    /// engine badges vs Peer Core blank corner, all 98 PeerIcons, and Frost v2 controls.
    Showcase,
}

/// Snapshot rendered by the Frost v2 three-card desktop shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeSnapshot {
    pub connection_label: String,
    pub connected: bool,
    pub reconnecting: bool,
    pub generation: u64,
    pub server_version: String,
    pub daemon_pid: u32,
    pub locale: String,
    pub bots: Vec<BotListItem>,
    pub groups: Vec<GroupChatView>,
    pub workspaces: Vec<WorkspaceSummary>,
    pub workspace_count: usize,
    pub global_pinned: bool,
    pub pin_order: Vec<String>,
    pub projections: HashMap<String, ProjectionSnapshot>,
    pub custom_avatars: HashMap<String, String>,
    pub resync_count: u64,
    pub last_notification: Option<String>,
    pub last_error: Option<String>,
    pub ready: bool,
}

impl Default for RuntimeSnapshot {
    fn default() -> Self {
        Self {
            connection_label: String::new(),
            connected: false,
            reconnecting: false,
            generation: 0,
            server_version: String::new(),
            daemon_pid: 0,
            locale: "zh-CN".to_owned(),
            bots: Vec::new(),
            groups: Vec::new(),
            workspaces: Vec::new(),
            workspace_count: 0,
            global_pinned: true,
            pin_order: Vec::new(),
            projections: HashMap::new(),
            custom_avatars: HashMap::new(),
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
    SetViewMode(ShellViewMode),
    SelectBot(usize),
    SelectWorkspace(String),
    SelectGroup(String),
    ToggleSidebar,
    ToggleWorkPanel,
    SetWorkPanelOpen(bool),
    TogglePin(String),
    RequestProjection(String),
    DeleteBot(String),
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
                s.connected = false;
                s.reconnecting = false;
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
                                s.connected = false;
                                s.reconnecting = false;
                                s.last_error = Some(err.to_string());
                                s.ready = true;
                            });
                            return;
                        }
                    };

                    // Ensure global Peer Bot exists on fresh isolated environments.
                    let _ = rpc.ensure_global_bot().await;

                    if let Ok(snap) = rpc.bootstrap().await {
                        hydrate_bootstrap_and_sidecars(&rpc, &bridge, snap).await;
                    } else {
                        bridge.update_snapshot(|s| {
                            s.connected = true;
                            s.reconnecting = false;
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
                                            hydrate_bootstrap_and_sidecars(&rpc, &bridge, snap).await;
                                        }
                                    }
                                    Some(AppCommand::WakeProbe) => {
                                        let _ = rpc.probe_now().await;
                                        let _ = rpc.verify_or_rebind_bundle().await;
                                    }
                                    Some(AppCommand::RequestProjection(workspace_id)) => {
                                        hydrate_single_projection(&rpc, &bridge, &workspace_id).await;
                                    }
                                    Some(AppCommand::TogglePin(roster_key)) => {
                                        let global_id = bridge
                                            .snapshot()
                                            .bots
                                            .iter()
                                            .find(|b| b.is_global())
                                            .map(|b| b.roster_key());
                                        if global_id.as_deref() == Some(roster_key.as_str()) {
                                            let next_pinned = !bridge.snapshot().global_pinned;
                                            if let Ok(prefs) = rpc
                                                .update_global_preferences(None, Some(next_pinned))
                                                .await
                                            {
                                                bridge.update_snapshot(|s| {
                                                    s.global_pinned = prefs.pinned;
                                                });
                                            }
                                        }
                                    }
                                    Some(AppCommand::DeleteBot(workspace_id)) => {
                                        if rpc.delete_bot(&workspace_id).await.is_ok()
                                            && let Ok(snap) = rpc.bootstrap().await
                                        {
                                            hydrate_bootstrap_and_sidecars(&rpc, &bridge, snap).await;
                                        }
                                    }
                                    Some(AppCommand::SetTheme(mode)) => {
                                        let api_mode = match mode {
                                            FrostTheme::Paper => SettingsAppearanceMode::Light,
                                            FrostTheme::Obsidian => SettingsAppearanceMode::Dark,
                                        };
                                        let _ = rpc.update_appearance_mode(api_mode).await;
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
                                            hydrate_bootstrap_and_sidecars(&rpc, &bridge, snap).await;
                                        }
                                    }
                                    Ok(LocalCoreEvent::StateChanged(state)) => {
                                        match state {
                                            ConnectionState::Connected { generation, pid, server_version, .. } => {
                                                bridge.update_snapshot(|s| {
                                                    s.connected = true;
                                                    s.reconnecting = false;
                                                    s.generation = generation;
                                                    s.daemon_pid = pid;
                                                    s.server_version = server_version;
                                                    s.last_error = None;
                                                });
                                                if let Ok(snap) = rpc.bootstrap().await {
                                                    hydrate_bootstrap_and_sidecars(&rpc, &bridge, snap).await;
                                                }
                                            }
                                            ConnectionState::Reconnecting { attempt } => {
                                                bridge.update_snapshot(|s| {
                                                    s.connected = false;
                                                    s.reconnecting = true;
                                                    s.connection_label = format!("reconnecting:{attempt}");
                                                });
                                            }
                                            ConnectionState::Disconnected { reason } => {
                                                bridge.update_snapshot(|s| {
                                                    s.connected = false;
                                                    s.reconnecting = false;
                                                    s.last_error = Some(reason);
                                                });
                                            }
                                            ConnectionState::Shutdown => {
                                                bridge.update_snapshot(|s| {
                                                    s.connected = false;
                                                    s.reconnecting = false;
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
                                                | "project.matter.changed"
                                                | "group.chat.changed"
                                                | "project.bot.globalPreferences.changed"
                                        ) && let Ok(snap) = rpc.bootstrap().await
                                        {
                                            hydrate_bootstrap_and_sidecars(&rpc, &bridge, snap).await;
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

async fn hydrate_bootstrap_and_sidecars(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    snap: BootstrapSnapshot,
) {
    let locale = snap.settings.effective_locale().to_owned();
    let bots_snapshot = snap.bots.clone();
    apply_bootstrap(bridge, snap);

    // Fetch authoritative Matter projections for the first few active Bots + any custom avatars.
    for bot in bots_snapshot.iter().take(6) {
        let req = ReadProjectionRequest {
            workspace_id: bot.workspace_id.clone(),
            bot_id: bot.effective_bot_id().to_owned(),
            logical_conversation_id: bot.effective_conversation_id(),
            locale: locale.clone(),
            limit: 20,
        };
        if let Ok(proj) = rpc.read_projection_v1(&req).await {
            let ws_id = bot.workspace_id.clone();
            bridge.update_snapshot(|s| {
                s.projections.insert(ws_id, proj);
            });
        }
        if bot.has_custom_image_avatar()
            && let Ok(resp) = rpc.read_avatar(&bot.workspace_id).await
            && resp.ok
            && let Some(data_url) = resp.data_url
        {
            let ws_id = bot.workspace_id.clone();
            bridge.update_snapshot(|s| {
                s.custom_avatars.insert(ws_id, data_url);
            });
        }
    }
}

async fn hydrate_single_projection(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    workspace_id: &str,
) {
    let snap = bridge.snapshot();
    let Some(bot) = snap.bots.iter().find(|b| b.workspace_id == workspace_id) else {
        return;
    };
    let req = ReadProjectionRequest {
        workspace_id: bot.workspace_id.clone(),
        bot_id: bot.effective_bot_id().to_owned(),
        logical_conversation_id: bot.effective_conversation_id(),
        locale: snap.locale.clone(),
        limit: 20,
    };
    if let Ok(proj) = rpc.read_projection_v1(&req).await {
        let key = workspace_id.to_owned();
        bridge.update_snapshot(|s| {
            s.projections.insert(key, proj);
        });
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
        s.reconnecting = false;
        s.generation = snap.connection_generation.max(1);
        s.server_version = snap.server_version;
        s.daemon_pid = snap.daemon_pid;
        s.locale = snap.settings.effective_locale().to_owned();
        s.bots = snap.bots;
        s.groups = snap.groups;
        s.workspace_count = snap.workspaces.len();
        s.workspaces = snap.workspaces;
        s.global_pinned = snap.global_preferences.pinned;
        s.last_error = None;
        s.ready = true;
    });
    if let Some(theme) = default_theme
        && !bridge.is_embedded_capture()
    {
        bridge.send_ui_command(AppCommand::SetTheme(theme));
    }
}

/// Builds a rich, realistic multi-Bot + active Matters + Group Chats dataset for
/// Wave 1 automated verification screenshots and headless integration tests, while
/// keeping real `peer-native` connection metadata intact.
pub fn apply_wave1_verification_fixture(snapshot: &mut RuntimeSnapshot) {
    let global_ws = snapshot
        .bots
        .iter()
        .find(|b| b.is_global())
        .map(|b| b.workspace_id.clone())
        .unwrap_or_else(|| "__global__".to_owned());

    let peer_bot = BotListItem {
        workspace_id: global_ws.clone(),
        bot_id: global_ws.clone(),
        logical_conversation_id: format!("bot:{global_ws}"),
        path: String::new(),
        name: Some("Peer".to_owned()),
        profile: BotProfileSummary {
            display_name: "Peer".to_owned(),
            kind: BotKind::Global,
            avatar: Some(BotAvatarModel::Generated {
                shape: CatCoat::Silver.shape_key().to_owned(),
                color: CatBgTheme::Indigo.color_key().to_owned(),
                variant: Some(0),
                head: Some("none".to_owned()),
                neck: Some("moon".to_owned()),
                backdrop: Some(true),
            }),
            runtime_binding: None,
            engine: None,
            role_summary: Some("全局总管 · 跨项目协调".to_owned()),
            status: Some("active".to_owned()),
        },
        active_runtime_binding: None,
        state: BotStateSummary {
            phase: Some("working".to_owned()),
            agent_status: Some("thinking".to_owned()),
            needs_you: 0,
            unread: 0,
            running: 1,
            attention_expires_at: None,
        },
        preview: "已完成 Wave 1 Frost v2 主题对比度核验，正在同步右栏工作现场。".to_owned(),
        last_active_at: Some("09:42".to_owned()),
        active_sessions: vec![
            BotListSession {
                session_id: "sess-w1-theme".to_owned(),
                title: "核对 Paper / Obsidian 双主题语义色阶".to_owned(),
                status: "running".to_owned(),
                updated_at: None,
                elapsed_label: Some("3m".to_owned()),
                needs_you: 0,
                matter_id: Some("matter-w1-01".to_owned()),
            },
            BotListSession {
                session_id: "sess-w1-icons".to_owned(),
                title: "校验 98 枚 PeerIcon 与 47 枚官方引擎图标".to_owned(),
                status: "done".to_owned(),
                updated_at: None,
                elapsed_label: Some("12m".to_owned()),
                needs_you: 0,
                matter_id: Some("matter-w1-02".to_owned()),
            },
        ],
        active_session_total: 2,
        history_session_total: 6,
    };

    let codex_bot = BotListItem {
        workspace_id: "ws-peer-agent".to_owned(),
        bot_id: "bot-peer-agent".to_owned(),
        logical_conversation_id: "bot:ws-peer-agent".to_owned(),
        path: "~/Workspace/Peer-Agent".to_owned(),
        name: Some("Peer Core 架构师".to_owned()),
        profile: BotProfileSummary {
            display_name: "Peer Core 架构师".to_owned(),
            kind: BotKind::Project,
            avatar: Some(BotAvatarModel::Generated {
                shape: CatCoat::Calico.shape_key().to_owned(),
                color: CatBgTheme::Amber.color_key().to_owned(),
                variant: Some(0),
                head: Some("glasses".to_owned()),
                neck: Some("bowtie".to_owned()),
                backdrop: Some(true),
            }),
            runtime_binding: Some(RuntimeBinding {
                kind: "codex".to_owned(),
                instance_id: Some("codex-default".to_owned()),
                model: Some("gpt-5.4".to_owned()),
                effort: Some("high".to_owned()),
                acp_product_id: None,
            }),
            engine: Some("codex".to_owned()),
            role_summary: Some("主仓 Rust Core 与协议演进".to_owned()),
            status: Some("active".to_owned()),
        },
        active_runtime_binding: None,
        state: BotStateSummary {
            phase: Some("needs_you".to_owned()),
            agent_status: Some("needs_you".to_owned()),
            needs_you: 1,
            unread: 1,
            running: 1,
            attention_expires_at: None,
        },
        preview: "需要你确认 PR #791 幽灵浮窗回归用例是否并入 Wave 1 门禁。".to_owned(),
        last_active_at: Some("09:38".to_owned()),
        active_sessions: vec![
            BotListSession {
                session_id: "sess-roster-peek".to_owned(),
                title: "根治 RosterPeek 选行闪现回归测试".to_owned(),
                status: "needs_you".to_owned(),
                updated_at: None,
                elapsed_label: Some("6m".to_owned()),
                needs_you: 1,
                matter_id: Some("matter-core-01".to_owned()),
            },
            BotListSession {
                session_id: "sess-rpc-facade".to_owned(),
                title: "接入 project.bot.readProjectionV1 权威状态".to_owned(),
                status: "running".to_owned(),
                updated_at: None,
                elapsed_label: Some("18m".to_owned()),
                needs_you: 0,
                matter_id: Some("matter-core-02".to_owned()),
            },
        ],
        active_session_total: 2,
        history_session_total: 9,
    };

    let claude_bot = BotListItem {
        workspace_id: "ws-frost-design".to_owned(),
        bot_id: "bot-frost-design".to_owned(),
        logical_conversation_id: "bot:ws-frost-design".to_owned(),
        path: "~/Workspace/Frost-UI".to_owned(),
        name: Some("Frost 视觉评审".to_owned()),
        profile: BotProfileSummary {
            display_name: "Frost 视觉评审".to_owned(),
            kind: BotKind::Project,
            avatar: Some(BotAvatarModel::Generated {
                shape: CatCoat::Ginger.shape_key().to_owned(),
                color: CatBgTheme::Coral.color_key().to_owned(),
                variant: Some(0),
                head: Some("beret".to_owned()),
                neck: Some("scarf".to_owned()),
                backdrop: Some(true),
            }),
            runtime_binding: Some(RuntimeBinding {
                kind: "claude_code".to_owned(),
                instance_id: Some("claude-default".to_owned()),
                model: Some("claude-sonnet-4".to_owned()),
                effort: None,
                acp_product_id: None,
            }),
            engine: Some("claude-code".to_owned()),
            role_summary: Some("设计系统与 Retina 视觉巡检".to_owned()),
            status: Some("active".to_owned()),
        },
        active_runtime_binding: None,
        state: BotStateSummary {
            phase: Some("working".to_owned()),
            agent_status: Some("thinking".to_owned()),
            needs_you: 0,
            unread: 0,
            running: 1,
            attention_expires_at: None,
        },
        preview: "Paper 与 Obsidian 阴影与发丝线间距已按 16pt/10pt 精确对齐。".to_owned(),
        last_active_at: Some("09:15".to_owned()),
        active_sessions: vec![],
        active_session_total: 0,
        history_session_total: 4,
    };

    let opencode_bot = BotListItem {
        workspace_id: "ws-release-ci".to_owned(),
        bot_id: "bot-release-ci".to_owned(),
        logical_conversation_id: "bot:ws-release-ci".to_owned(),
        path: "~/Workspace/Release-Train".to_owned(),
        name: Some("三端 CI 守望".to_owned()),
        profile: BotProfileSummary {
            display_name: "三端 CI 守望".to_owned(),
            kind: BotKind::Project,
            avatar: Some(BotAvatarModel::Generated {
                shape: CatCoat::Siamese.shape_key().to_owned(),
                color: CatBgTheme::Mint.color_key().to_owned(),
                variant: Some(0),
                head: Some("headphones".to_owned()),
                neck: Some("none".to_owned()),
                backdrop: Some(true),
            }),
            runtime_binding: Some(RuntimeBinding {
                kind: "acp".to_owned(),
                instance_id: Some("acp-opencode".to_owned()),
                model: None,
                effort: None,
                acp_product_id: Some("opencode".to_owned()),
            }),
            engine: Some("opencode".to_owned()),
            role_summary: Some("macOS / Windows / Linux 自动化门禁".to_owned()),
            status: Some("active".to_owned()),
        },
        active_runtime_binding: None,
        state: BotStateSummary {
            phase: Some("idle".to_owned()),
            agent_status: Some("idle".to_owned()),
            needs_you: 0,
            unread: 0,
            running: 0,
            attention_expires_at: None,
        },
        preview: "三端构建与 0 QuickJS / 0 私有 API 审计全部通过。".to_owned(),
        last_active_at: Some("昨天".to_owned()),
        active_sessions: vec![],
        active_session_total: 0,
        history_session_total: 11,
    };

    let gemini_bot = BotListItem {
        workspace_id: "ws-knowledge".to_owned(),
        bot_id: "bot-knowledge".to_owned(),
        logical_conversation_id: "bot:ws-knowledge".to_owned(),
        path: "~/Workspace/Peer-Knowledge".to_owned(),
        name: Some("架构知识库".to_owned()),
        profile: BotProfileSummary {
            display_name: "架构知识库".to_owned(),
            kind: BotKind::Project,
            avatar: Some(BotAvatarModel::Generated {
                shape: CatCoat::Tuxedo.shape_key().to_owned(),
                color: CatBgTheme::Lavender.color_key().to_owned(),
                variant: Some(0),
                head: Some("crown".to_owned()),
                neck: Some("cape".to_owned()),
                backdrop: Some(true),
            }),
            runtime_binding: Some(RuntimeBinding {
                kind: "acp".to_owned(),
                instance_id: Some("acp-gemini".to_owned()),
                model: None,
                effort: None,
                acp_product_id: Some("gemini-cli".to_owned()),
            }),
            engine: Some("gemini-cli".to_owned()),
            role_summary: Some("ADR 166 决策同步与审计".to_owned()),
            status: Some("active".to_owned()),
        },
        active_runtime_binding: None,
        state: BotStateSummary {
            phase: Some("idle".to_owned()),
            agent_status: Some("idle".to_owned()),
            needs_you: 0,
            unread: 0,
            running: 0,
            attention_expires_at: None,
        },
        preview: "ADR 166 Wave 1 验收条款与对比度红线已同步。".to_owned(),
        last_active_at: Some("昨天".to_owned()),
        active_sessions: vec![],
        active_session_total: 0,
        history_session_total: 3,
    };

    snapshot.bots = vec![peer_bot, codex_bot, claude_bot, opencode_bot, gemini_bot];
    snapshot.global_pinned = true;
    snapshot.pin_order = vec![format!("bot:{global_ws}")];
    snapshot.workspace_count = snapshot.bots.len();

    snapshot.groups = vec![
        GroupChatView {
            meta: GroupChatMeta {
                id: "grp-v020-train".to_owned(),
                title: "v0.2.0-rc.1 纯 Rust 发版群".to_owned(),
                description: Some("ADR 166 全波次联调与三端视觉核验".to_owned()),
                member_bot_ids: vec![
                    global_ws.clone(),
                    "ws-peer-agent".to_owned(),
                    "ws-frost-design".to_owned(),
                    "ws-release-ci".to_owned(),
                ],
                coordinator_bot_id: Some(global_ws.clone()),
                updated_at: Some("09:40".to_owned()),
                archived: false,
                revision: 5,
            },
            latest_seq: 28,
            preview: "Peer：Wave 1 视觉与对比度门禁已就绪。".to_owned(),
            unread: 0,
        },
        GroupChatView {
            meta: GroupChatMeta {
                id: "grp-design-qa".to_owned(),
                title: "Frost v2 走查小组".to_owned(),
                description: Some("猫猫头像与精工 SVG 像素验收".to_owned()),
                member_bot_ids: vec!["ws-frost-design".to_owned(), "ws-knowledge".to_owned()],
                coordinator_bot_id: Some("ws-frost-design".to_owned()),
                updated_at: Some("昨天".to_owned()),
                archived: false,
                revision: 2,
            },
            latest_seq: 9,
            preview: "8 毛色 × 5 表情对照图已归档。".to_owned(),
            unread: 0,
        },
    ];

    snapshot.projections.insert(
        global_ws.clone(),
        ProjectionSnapshot {
            schema_version: 1,
            generation: 1,
            snapshot_seq: 14,
            logical_conversation_id: format!("bot:{global_ws}"),
            archived_total: 7,
            has_more_archived: true,
            items: vec![
                MatterProjectionItem {
                    matter_id: "matter-w1-01".to_owned(),
                    number: Some(166),
                    title: "Frost v2 双主题三浮卡主壳与侧栏联调".to_owned(),
                    display: Some(LocalizedText::new(
                        "Frost v2 双主题三浮卡主壳与侧栏联调",
                        "Frost v2 dual-theme three-card shell & roster",
                    )),
                    presentation: Some(MatterPresentationV1 {
                        phase: MatterPresentationPhase::Running,
                        tone: MatterPresentationTone::Active,
                        badge_label: LocalizedText::new("执行中", "Running"),
                        detail_line: Some(LocalizedText::new(
                            "Paper / Obsidian 语义色阶与动态阴影实时切换",
                            "Paper / Obsidian tokens & reactive shadows",
                        )),
                        duration_ms: Some(185_000),
                    }),
                    updated_at: Some("09:42".to_owned()),
                    elapsed_label: Some("3m".to_owned()),
                    archived: false,
                },
                MatterProjectionItem {
                    matter_id: "matter-w1-02".to_owned(),
                    number: Some(167),
                    title: "字节同源 SVG 猫猫引擎与 98 枚精工图标".to_owned(),
                    display: Some(LocalizedText::new(
                        "字节同源 SVG 猫猫引擎与 98 枚精工图标",
                        "Byte-identical SVG cat engine & 98 crafted icons",
                    )),
                    presentation: Some(MatterPresentationV1 {
                        phase: MatterPresentationPhase::NeedsUser,
                        tone: MatterPresentationTone::Warn,
                        badge_label: LocalizedText::new("等你确认", "Needs you"),
                        detail_line: Some(LocalizedText::new(
                            "请核验 2x Retina 标尺图与外部引擎徽章留白",
                            "Review 2x Retina specimen & blank Peer Core badge",
                        )),
                        duration_ms: Some(720_000),
                    }),
                    updated_at: Some("09:35".to_owned()),
                    elapsed_label: Some("12m".to_owned()),
                    archived: false,
                },
                MatterProjectionItem {
                    matter_id: "matter-w1-03".to_owned(),
                    number: Some(168),
                    title: "自动化 WCAG 对比度与 0 私有 API 门禁".to_owned(),
                    display: Some(LocalizedText::new(
                        "自动化 WCAG 对比度与 0 私有 API 门禁",
                        "WCAG contrast & zero private API CI gates",
                    )),
                    presentation: Some(MatterPresentationV1 {
                        phase: MatterPresentationPhase::Settling,
                        tone: MatterPresentationTone::Good,
                        badge_label: LocalizedText::new("收尾核验", "Verifying"),
                        detail_line: Some(LocalizedText::new(
                            "Obsidian 通道偏色 <= 7，三端静默抓图零弹窗",
                            "Obsidian RGB spread <= 7, silent offscreen capture",
                        )),
                        duration_ms: Some(46_000),
                    }),
                    updated_at: Some("09:20".to_owned()),
                    elapsed_label: Some("46s".to_owned()),
                    archived: false,
                },
            ],
        },
    );

    snapshot.projections.insert(
        "ws-peer-agent".to_owned(),
        ProjectionSnapshot {
            schema_version: 1,
            generation: 1,
            snapshot_seq: 9,
            logical_conversation_id: "bot:ws-peer-agent".to_owned(),
            archived_total: 12,
            has_more_archived: true,
            items: vec![
                MatterProjectionItem {
                    matter_id: "matter-core-01".to_owned(),
                    number: Some(791),
                    title: "根治非置顶 Bot 点击后幽灵 RosterPeek 遮挡".to_owned(),
                    display: Some(LocalizedText::new(
                        "根治非置顶 Bot 点击后幽灵 RosterPeek 遮挡",
                        "Eliminate ghost RosterPeek overlay after click",
                    )),
                    presentation: Some(MatterPresentationV1 {
                        phase: MatterPresentationPhase::NeedsUser,
                        tone: MatterPresentationTone::Warn,
                        badge_label: LocalizedText::new("等你确认", "Needs you"),
                        detail_line: None,
                        duration_ms: Some(360_000),
                    }),
                    updated_at: Some("09:38".to_owned()),
                    elapsed_label: Some("6m".to_owned()),
                    archived: false,
                },
                MatterProjectionItem {
                    matter_id: "matter-core-02".to_owned(),
                    number: Some(792),
                    title: "接入 project.bot.readProjectionV1 权威状态机".to_owned(),
                    display: Some(LocalizedText::new(
                        "接入 project.bot.readProjectionV1 权威状态机",
                        "Wire authoritative project.bot.readProjectionV1",
                    )),
                    presentation: Some(MatterPresentationV1 {
                        phase: MatterPresentationPhase::Running,
                        tone: MatterPresentationTone::Active,
                        badge_label: LocalizedText::new("执行中", "Running"),
                        detail_line: None,
                        duration_ms: Some(1_080_000),
                    }),
                    updated_at: Some("09:21".to_owned()),
                    elapsed_label: Some("18m".to_owned()),
                    archived: false,
                },
            ],
        },
    );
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
