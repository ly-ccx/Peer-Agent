//! Reactive state bridge between the pure-Rust NSH UI tree and the background
//! Tokio `PeerRpcClient` (`LocalCoreClient`) worker.

#![forbid(unsafe_code)]

use crate::{
    platform::permissions::OsPermissionSnapshot,
    rpc::{
        AnswerDecisionRequest, ApprovalDecisionState, ArchiveGroupChatRequest, AttachmentKind,
        AutomationCenterState, AutomationRoutineItem, BootstrapSnapshot, BotActivityNotification,
        BotAvatarModel, BotKind, BotListItem, BotListSession, BotMemoryState, BotProfileSummary,
        BotStateSummary, CancelGroupTurnRequest, CapabilityWorkbenchState,
        ComposerAttachmentPayload, ControlledPreviewState, ConversationCard, ConversationMessage,
        ConversationRole, CreateGroupChatRequest, DecideApprovalRequest, DecideObligationRequest,
        DecisionGateCardModel, DecisionGateOption, DecisionGateStatus, DeliveryReceiptState,
        ExpandedCanvasArtifact, ExternalPreviewRequest, FsDirEntry, FullSettingsState,
        GitChangedFile, GitChangesSnapshot, GitOverviewState, GitRepoSummary, GroupChatEventItem,
        GroupChatMeta, GroupChatPatch, GroupChatView, GroupEventAuthorKind, GroupEventKind,
        GroupMentionSpan, InputPredictionCandidate, InputPredictionRequest, LiveTurnStreamState,
        LlmProviderRecord, LocalizedText, ManagedWorktreeItem, MatterArtifactMeta,
        MatterCloseRequest, MatterClosingBlocker, MatterCollaborationEvent,
        MatterDeliveryCandidate, MatterDetailSnapshot, MatterDiffSummary, MatterForceCloseRequest,
        MatterGetRequest, MatterHandoffRuntimeRequest, MatterPresentationPhase,
        MatterPresentationTone, MatterPresentationV1, MatterProjectionItem,
        MatterReadArtifactRequest, MatterRunItem, MatterWaitKind, MatterWaitLinkItem,
        MatterWaitState, MatterWorktreeFacts, MatterWorktreeHandoffRequest, McpServerRecord,
        ModelRoutingState, NeedsYouBanner, OAuthSessionState, OpenUiFieldRow, OpenUiResultState,
        PeerRpcClient, ProjectionSnapshot, QuietStepItem, QuietStepStatus, QuoteReference,
        ReadConversationRequest, ReadConversationResponse, ReadProjectionRequest,
        RemoteAccessState, ResourceEditDraftState, RuntimeBinding, RuntimeCatalogState,
        RuntimeDirectoryState, RuntimeEngineOption, RuntimeModelOption, SecurityCenterState,
        SelectionFeedbackItem, SendGroupChatRequest, SetConversationRuntimeRequest,
        SettingsAppearanceMode, SettingsSection, SubmitInputRequest, UnifiedUsageState,
        UpdateCenterState, UpdateChannelPreference, UpdateGroupChatRequest, WorkbenchDocumentState,
        WorkbenchPageDetail, WorkbenchPageFormat, WorkbenchPageRevision, WorkbenchPageSummary,
        WorkbenchPlanItem, WorkbenchWorkspaceState, WorkspaceAccessLevel, WorkspaceSummary,
        build_client_config, build_nsh_reverse_host_handler, detect_language_from_path,
        prune_dangling_reply_refs,
    },
    ui::{
        cat_avatar::{CatBgTheme, CatCoat},
        resource_window::{ResourceWindowManager, ResourceWindowTab},
        theme::FrostTheme,
        workbench::{ExternalGateDecision, WorkbenchTabId, evaluate_external_gate},
    },
    updater::UpdaterSnapshot,
};

pub use crate::state_wave4::{
    apply_wave4_verification_fixture, apply_wave5_downloading_fixture,
    apply_wave5_verification_fixture, derive_pairing_fingerprint,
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
    /// Standalone NativeResourceWindow full-bleed workbench & DiffView preview (Wave 3 L2 capture).
    ResourceWindowPreview,
    /// Full-width 11-section Settings Center (224pt nav + 100% full-width paper card, Wave 4).
    SettingsCenter,
}

/// Active right-column route inside the main floating shell.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum RightPanelRoute {
    /// Default `工作现场` overview (active matters, workbench links, history/archive).
    #[default]
    Overview,
    /// Three-zone single-focus `MatterDetailView` for `matter_id`.
    MatterDetail(String),
    /// Dedicated child-run `TaskWorkspaceView`.
    TaskWorkspace { matter_id: String, run_id: String },
    /// Embedded inline Workbench panel focused on a specific tab.
    Workbench(WorkbenchTabId),
}

/// Deterministic popover mode used by visual QA capture suites.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CapturePopoverMode {
    #[default]
    None,
    MentionPicker,
    RuntimeCapsule,
    TrayPopover,
    FdaGuide,
}

/// Complete client-side conversation state for one Bot workspace.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConversationThreadState {
    pub logical_conversation_id: String,
    pub source_version: Option<String>,
    pub delta_cursor: Option<String>,
    pub has_older: bool,
    pub next_before: Option<String>,
    pub messages: Vec<ConversationMessage>,
    pub live_turn: Option<LiveTurnStreamState>,
    pub active_runtime: Option<RuntimeBinding>,
    pub needs_you_banner: Option<NeedsYouBanner>,
    pub loaded: bool,
    /// Optional prefilled composer quote (used by Quote action and verification fixtures).
    pub draft_quote: Option<QuoteReference>,
    /// Optional prefilled composer attachments (used by verification fixtures).
    pub draft_attachments: Vec<ComposerAttachmentPayload>,
}

/// Complete client-side conversation state for one multi-Bot Group Chat.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GroupThreadState {
    pub events: Vec<GroupChatEventItem>,
    pub active_turn_id: Option<String>,
    pub streaming_bot_ids: Vec<String>,
    pub has_older: bool,
    pub next_before_cursor: Option<String>,
    pub latest_seq: u64,
    pub loaded: bool,
}

/// Snapshot rendered by the desktop shell.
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
    pub conversations: HashMap<String, ConversationThreadState>,
    pub group_threads: HashMap<String, GroupThreadState>,
    pub runtime_catalog: RuntimeCatalogState,
    pub access_policies: HashMap<String, WorkspaceAccessLevel>,
    pub git_overviews: HashMap<String, GitOverviewState>,
    pub input_predictions: HashMap<String, InputPredictionCandidate>,
    pub custom_avatars: HashMap<String, String>,
    pub matter_details: HashMap<String, MatterDetailSnapshot>,
    pub workbench_workspaces: HashMap<String, WorkbenchWorkspaceState>,
    pub resource_windows: ResourceWindowManager,
    // ── Wave 4 domain states ──
    pub settings_state: FullSettingsState,
    pub runtime_directory: RuntimeDirectoryState,
    pub providers: Vec<LlmProviderRecord>,
    pub oauth_session: Option<OAuthSessionState>,
    pub model_routing: ModelRoutingState,
    pub usage_state: UnifiedUsageState,
    pub security_state: SecurityCenterState,
    pub remote_access: RemoteAccessState,
    pub update_center: UpdateCenterState,
    // ── Wave 5 native updater & OS integration states ──
    pub updater_state: UpdaterSnapshot,
    pub os_permissions: OsPermissionSnapshot,
    pub bot_memories: HashMap<String, BotMemoryState>,
    pub automations: AutomationCenterState,
    pub capabilities: CapabilityWorkbenchState,
    pub resync_count: u64,
    pub last_notification: Option<String>,
    pub command_error: Option<String>,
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
            conversations: HashMap::new(),
            group_threads: HashMap::new(),
            runtime_catalog: RuntimeCatalogState::default(),
            access_policies: HashMap::new(),
            git_overviews: HashMap::new(),
            input_predictions: HashMap::new(),
            custom_avatars: HashMap::new(),
            matter_details: HashMap::new(),
            workbench_workspaces: HashMap::new(),
            resource_windows: ResourceWindowManager::default(),
            settings_state: FullSettingsState::default(),
            runtime_directory: RuntimeDirectoryState::default(),
            providers: Vec::new(),
            oauth_session: None,
            model_routing: ModelRoutingState::default(),
            usage_state: UnifiedUsageState::default(),
            security_state: SecurityCenterState::default(),
            remote_access: RemoteAccessState::default(),
            update_center: UpdateCenterState::default(),
            updater_state: UpdaterSnapshot::default(),
            os_permissions: OsPermissionSnapshot::default(),
            bot_memories: HashMap::new(),
            automations: AutomationCenterState::default(),
            capabilities: CapabilityWorkbenchState::default(),
            resync_count: 0,
            last_notification: None,
            command_error: None,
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
    SetCapturePopover(CapturePopoverMode),
    SelectBot(usize),
    SelectWorkspace(String),
    SelectGroup(String),
    ToggleSidebar,
    ToggleWorkPanel,
    SetWorkPanelOpen(bool),
    TogglePin(String),
    RequestProjection(String),
    RequestConversation {
        workspace_id: String,
        before: Option<String>,
    },
    SendBotMessage {
        workspace_id: String,
        input_id: String,
        text: String,
        quote: Option<QuoteReference>,
        attachments: Vec<ComposerAttachmentPayload>,
        runtime_override: Option<RuntimeBinding>,
    },
    StopBotResponse {
        workspace_id: String,
        turn_id: Option<String>,
    },
    RetryBotTurn {
        workspace_id: String,
        turn_id: String,
    },
    NewBotConversation(String),
    AnswerDecisionGate {
        workspace_id: String,
        matter_id: String,
        gate_id: String,
        question_id: String,
        option_id: Option<String>,
        text: Option<String>,
        summary: String,
    },
    DecideToolApproval {
        workspace_id: String,
        approval_id: String,
        is_obligation: bool,
        decision: String,
    },
    ActHandoff {
        workspace_id: String,
        handoff_id: String,
        action: String,
    },
    SwitchConversationRuntime {
        workspace_id: String,
        conversation_id: Option<String>,
        binding: RuntimeBinding,
    },
    SetAccessLevel {
        workspace_id: String,
        level: WorkspaceAccessLevel,
    },
    SetGitDefaultBase {
        workspace_id: String,
        repo_key: String,
        base_ref: String,
    },
    RequestInputPrediction(InputPredictionRequest),
    CancelInputPrediction(String),
    RequestGroupWindow {
        group_chat_id: String,
        before_cursor: Option<String>,
    },
    SendGroupMessage {
        group_chat_id: String,
        operation_id: String,
        input_id: String,
        text: String,
        mentions: Vec<GroupMentionSpan>,
    },
    StopGroupTurn {
        group_chat_id: String,
        turn_id: String,
    },
    CreateGroupChat {
        operation_id: String,
        title: String,
        description: Option<String>,
        member_bot_ids: Vec<String>,
        coordinator_bot_id: Option<String>,
    },
    UpdateGroupChat {
        group_chat_id: String,
        operation_id: String,
        expected_revision: u64,
        title: String,
        description: Option<String>,
        member_bot_ids: Vec<String>,
        coordinator_bot_id: Option<String>,
    },
    ArchiveGroupChat {
        group_chat_id: String,
        operation_id: String,
        expected_revision: u64,
    },
    DeleteBot(String),
    // ── Wave 3: Right-column navigation, Matter lifecycle, Workbench & Multi-Window ──
    SetRightPanelRoute(RightPanelRoute),
    LoadMatterDetail {
        workspace_id: String,
        matter_id: String,
    },
    CloseMatter {
        workspace_id: String,
        matter_id: String,
        operation_id: String,
    },
    ForceCloseMatter {
        workspace_id: String,
        matter_id: String,
        operation_id: String,
        force_reason: String,
    },
    ReopenMatter {
        workspace_id: String,
        matter_id: String,
        operation_id: String,
        reason: String,
    },
    HandoffMatterRuntime {
        workspace_id: String,
        matter_id: String,
        operation_id: String,
        target_runtime: RuntimeBinding,
        instruction: String,
    },
    ResolveWorktreeHandoff {
        workspace_id: String,
        matter_id: String,
        operation_id: String,
        action: String,
    },
    RetryMatterFinalization {
        workspace_id: String,
        matter_id: String,
        operation_id: String,
    },
    OpenWorkspaceFile {
        workspace_id: String,
        path: String,
    },
    ApproveExternalPreview {
        workspace_id: String,
        canonical_path: String,
    },
    CancelExternalPreview {
        workspace_id: String,
    },
    StartResourceEditDraft {
        workspace_id: String,
    },
    UpdateResourceEditDraft {
        workspace_id: String,
        text: String,
    },
    SaveResourceEditDraft {
        workspace_id: String,
        text: String,
    },
    SubmitResourceEditDraft {
        workspace_id: String,
        operation_id: String,
    },
    DiscardResourceEditDraft {
        workspace_id: String,
    },
    InjectSelectionFeedback {
        workspace_id: String,
        feedback: SelectionFeedbackItem,
    },
    ExpandCanvasInWorkbench {
        workspace_id: String,
        artifact: ExpandedCanvasArtifact,
    },
    CleanupOpenUiResult {
        workspace_id: String,
        result_id: String,
    },
    OpenResourceWindow {
        workspace_id: String,
        title: String,
        tab: ResourceWindowTab,
    },
    CloseResourceWindow(String),
    ActivateResourceWindowTab {
        window_id: String,
        tab_id: String,
    },
    CloseResourceWindowTab {
        window_id: String,
        tab_id: String,
    },
    AddResourceWindowTab {
        window_id: String,
        tab: ResourceWindowTab,
    },
    NavigateResourceWindowBack(String),
    NavigateResourceWindowForward(String),
    // ── Wave 4: Settings Center, Bot Drawer, Usage, Search, Onboarding, Automations, Skills/MCP ──
    OpenSettingsSection(SettingsSection),
    CloseSettings,
    SetBotDrawerOpen(bool),
    SetUsageModalOpen(bool),
    SetSearchModalOpen(bool),
    SetOnboardingModalOpen(bool),
    SetAutomationsOpen(bool),
    SetCapabilitiesOpen(bool),
    HydrateWave4Domains,
    RefreshSettingsIfStale,
    SaveFullSettings(FullSettingsState),
    SetLocale(String),
    SetDefaultRuntimeInstance(String),
    InstallManagedRuntime {
        manifest_id: String,
    },
    SaveRuntime {
        revision: u64,
        instance: serde_json::Value,
    },
    DeleteRuntime {
        revision: u64,
        id: String,
    },
    ReleaseIdleRuntimePool,
    SaveProvider(LlmProviderRecord),
    RemoveProvider(String),
    TestProvider(String),
    AddProviderModel {
        group_id: String,
        model: String,
        label: Option<String>,
    },
    RemoveProviderModel {
        provider_id: String,
        group_id: String,
    },
    SetDefaultProviderModel {
        provider_id: String,
        group_id: String,
    },
    FetchProviderModels {
        provider_id: String,
        group_id: String,
    },
    StartOAuthFlow {
        domain: String,
        target_id: String,
        flow: String,
    },
    SubmitOAuthCode {
        session_id: String,
        code: String,
    },
    CancelOAuthFlow {
        session_id: Option<String>,
    },
    SaveChannelBudget {
        provider_id: String,
        monthly_limit: String,
        currency: String,
        calibration_note: Option<String>,
    },
    UpdateModelRouting {
        slot_id: String,
        binding: RuntimeBinding,
    },
    SetUsageCurrency(String),
    SetComputerUseEnabled(bool),
    SetEmergencyStopHotkey(String),
    TriggerComputerUseEmergencyStop,
    RevokeVaultRule(String),
    SetRemoteAccessConfig {
        enabled: bool,
        lan_discovery_enabled: bool,
        relay_enabled: bool,
        relay_url: String,
    },
    CreateRemotePairing,
    RevokeRemoteDevice(String),
    SetUpdateChannel(UpdateChannelPreference),
    CheckForUpdates,
    ExportRedactedDiagnostics,
    UpdateBotProfile {
        workspace_id: String,
        display_name: Option<String>,
        role: Option<String>,
        avatar: Option<BotAvatarModel>,
        custom_avatar_data_url: Option<Option<String>>,
        runtime_binding: Option<RuntimeBinding>,
    },
    LoadBotMemory(String),
    SetBotMemorySwitches {
        workspace_id: String,
        global_enabled: bool,
        project_enabled: bool,
    },
    ResolveBotMemoryCandidate {
        workspace_id: String,
        candidate_id: String,
        approve: bool,
    },
    CreateOnboardingBot {
        display_name: String,
        folder_path: Option<String>,
        avatar: BotAvatarModel,
    },
    CreateAutomation(AutomationRoutineItem),
    ToggleAutomationPaused {
        routine_id: String,
        paused: bool,
    },
    RunAutomationNow(String),
    DecideAutomationProposal {
        proposal_id: String,
        approve: bool,
    },
    ToggleSkillEnabled {
        skill_id: String,
        enabled: bool,
    },
    InstallMarketSkill {
        market: String,
        slug: String,
        workspace_id: Option<String>,
    },
    ToggleMcpServerEnabled {
        server_id: String,
        enabled: bool,
    },
    RefreshMcpServer(String),
    RegisterMcpServer(McpServerRecord),
    // ── Wave 5: Tray, OS Integration, Deep Links, Notifications & Native Updater ──
    SetUpdateAutoCheck(bool),
    StartUpdateDownload {
        force_full: bool,
    },
    InstallUpdateAndRestart,
    RefreshOsPermissions,
    SetFdaGuideOpen(bool),
    SetTrayPopoverOpen(bool),
    HandleDeepLink(String),
    HandleNotificationClick(String),
    ToggleAllAutomations(bool),
    QuitApplication,
    Shutdown {
        shutdown_if_last: bool,
    },
}

/// Shared process-level runtime bridge used by the desktop shell and offscreen capture mode.
pub struct RuntimeBridge {
    snapshot: Mutex<RuntimeSnapshot>,
    ui_tx: Sender<AppCommand>,
    ui_rx: Receiver<AppCommand>,
    native_tx: Sender<AppCommand>,
    native_rx: Receiver<AppCommand>,
    ui_wake: Arc<tokio::sync::Notify>,
    worker_tx: Mutex<Option<tokio::sync::mpsc::UnboundedSender<AppCommand>>>,
    read_client: OnceLock<(PeerRpcClient, tokio::runtime::Handle)>,
    started: AtomicBool,
    shutdown_done: AtomicBool,
    embedded_capture: AtomicBool,
    pub(crate) settings_loaded: Mutex<Option<std::time::Instant>>,
}

static BRIDGE: OnceLock<Arc<RuntimeBridge>> = OnceLock::new();

impl RuntimeBridge {
    pub fn global() -> Arc<Self> {
        Arc::clone(BRIDGE.get_or_init(Self::new_isolated))
    }

    pub(crate) fn new_isolated() -> Arc<Self> {
        let (ui_tx, ui_rx) = unbounded();
        let (native_tx, native_rx) = unbounded();
        Arc::new(Self {
            snapshot: Mutex::new(RuntimeSnapshot::default()),
            ui_tx,
            ui_rx,
            native_tx,
            native_rx,
            ui_wake: Arc::new(tokio::sync::Notify::new()),
            worker_tx: Mutex::new(None),
            read_client: OnceLock::new(),
            started: AtomicBool::new(false),
            shutdown_done: AtomicBool::new(false),
            embedded_capture: AtomicBool::new(false),
            settings_loaded: Mutex::new(None),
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
        let target = match cmd {
            AppCommand::SetTrayPopoverOpen(_)
            | AppCommand::HandleNotificationClick(_)
            | AppCommand::QuitApplication => &self.native_tx,
            _ => &self.ui_tx,
        };
        let _ = target.send(cmd);
        self.ui_wake.notify_waiters();
    }

    pub(crate) fn drain_native_commands(&self) -> Vec<AppCommand> {
        self.native_rx.try_iter().collect()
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

    #[cfg(debug_assertions)]
    pub fn updater_test_bridge(config: crate::updater::UpdaterConfig) -> Arc<Self> {
        let bridge = Self::new_isolated();
        let (tx, _) = crate::updater::bridge::start(bridge.clone(), None, config);
        *bridge.worker_tx.lock().unwrap() = Some(tx);
        bridge
    }

    #[cfg(debug_assertions)]
    pub fn updater_settings_bridge(rpc: PeerRpcClient) -> Arc<Self> {
        let bridge = Self::new_isolated();
        let mut config = crate::updater::UpdaterConfig::from_compiled_defaults();
        config.auto_check_enabled = false;
        let (tx, _) = crate::updater::bridge::start(bridge.clone(), Some(rpc), config);
        *bridge.worker_tx.lock().unwrap() = Some(tx);
        bridge
    }

    pub(crate) fn attach_reader(&self, rpc: &PeerRpcClient) {
        let _ = self
            .read_client
            .set((rpc.clone(), tokio::runtime::Handle::current()));
    }

    pub(crate) async fn git_menu(
        &self,
        ws: String,
        mut git: GitOverviewState,
    ) -> Option<GitOverviewState> {
        let (rpc, worker) = self.read_client.get()?;
        let rpc = rpc.clone();
        worker
            .spawn(async move {
                let repo = git.repos.first_mut()?;
                let (head, branches) = tokio::time::timeout(
                    std::time::Duration::from_secs(8),
                    rpc.git_branches(&ws, &repo.repo_key),
                )
                .await
                .ok()?
                .ok()?;
                repo.head_ref = head;
                git.candidate_branches = branches;
                Some(git)
            })
            .await
            .ok()?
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
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .thread_stack_size(8 * 1024 * 1024)
                    .enable_all()
                    .build()
                else {
                    bridge.update_snapshot(|s| {
                        s.last_error = Some("failed creating tokio runtime".to_owned());
                        s.ready = true;
                    });
                    return;
                };

                rt.block_on(Box::pin(async move {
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

                    bridge.attach_reader(&rpc);
                    let mut config = crate::updater::UpdaterConfig::from_compiled_defaults();
                    let staging = tempfile::Builder::new().prefix("peer-update-").tempdir();
                    if let Ok(dir) = &staging {
                        config.download_dir = dir.path().to_owned();
                    } else {
                        config.public_key.clear();
                    }
                    match rpc.get_settings_raw().await {
                        Ok(raw) => {
                            config.channel_preference = crate::updater::UpdateChannelPreference::from_wire(
                                raw["updateChannel"].as_str().unwrap_or("auto"),
                            );
                            config.auto_check_enabled =
                                raw["updateAutoCheck"].as_bool().unwrap_or(true) && !bridge.is_embedded_capture();
                        }
                        Err(_) => config.auto_check_enabled = false,
                    }
                    let (updates, update_worker) = crate::updater::bridge::start(bridge.clone(), Some(rpc.clone()), config);
                    // Ensure global Peer Bot exists on fresh isolated environments.
                    let _ = rpc.ensure_global_bot().await;

                    if let Ok(snap) = rpc.bootstrap().await {
                        let locale = snap.settings.effective_locale().to_owned();
                        let bots_snapshot = snap.bots.clone();
                        apply_bootstrap(&bridge, snap);
                        let rpc_bg = rpc.clone();
                        let bridge_bg = Arc::clone(&bridge);
                        tokio::spawn(async move {
                            hydrate_sidecars(&rpc_bg, &bridge_bg, locale, bots_snapshot).await;
                        });
                    } else {
                        bridge.update_snapshot(|s| {
                            s.connected = true;
                            s.reconnecting = false;
                            s.ready = true;
                        });
                    }

                    let mut leases = HashMap::<String, crate::rpc::editor::Lease>::new();
                    let confirmed = |v: &serde_json::Value| v["ok"] != false && v["success"] != false;
                    let failed = || {
                        bridge.update_snapshot(|s| {
                            s.command_error = Some("操作未确认，请刷新后重试 / Change unconfirmed. Refresh and retry.".into())
                        })
                    };
                    let mut events = rpc.subscribe_events();
                    loop {
                        tokio::select! {
                            biased;
                            cmd = rx.recv() => {
                                if cmd.is_some() {
                                    bridge.update_snapshot(|s| s.command_error = None);
                                }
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
                                    Some(AppCommand::RequestConversation { workspace_id, before }) => {
                                        hydrate_conversation_window(&rpc, &bridge, &workspace_id, before).await;
                                    }
                                    Some(AppCommand::SendBotMessage {
                                        workspace_id,
                                        input_id,
                                        text,
                                        quote,
                                        attachments,
                                        runtime_override,
                                    }) => {
                                        let quote_refs = quote
                                            .as_ref()
                                            .map(|q| vec![q.message_id.clone(), q.excerpt.clone()])
                                            .unwrap_or_default();
                                        // Optimistically append human message so the feed responds instantaneously.
                                        bridge.update_snapshot(|s| {
                                            let conv = s.conversations.entry(workspace_id.clone()).or_default();
                                            conv.messages.push(ConversationMessage {
                                                id: input_id.clone(),
                                                turn_id: None,
                                                input_id: Some(input_id.clone()),
                                                role: ConversationRole::User,
                                                content: text.clone(),
                                                timestamp_label: current_hhmm(),
                                                time_divider: None,
                                                quote: quote.clone(),
                                                attachments: attachments.clone(),
                                                delivery_state: DeliveryReceiptState::Sending,
                                                quiet_steps: Vec::new(),
                                                quiet_elapsed_label: None,
                                                cards: Vec::new(),
                                                streaming: false,
                                                runtime_kind: None,
                                                runtime_manifest_id: None,
                                                reply_to: Vec::new(),
                                            });
                                        });
                                        let req = SubmitInputRequest {
                                            workspace_id: workspace_id.clone(),
                                            input_id: input_id.clone(),
                                            surface: "desktop".to_owned(),
                                            text,
                                            quote_refs,
                                            attachments,
                                            runtime_override: runtime_override.map(|b| b.sanitized_for_rpc()),
                                            answer_to: None,
                                        };
                                        match rpc.submit_input(&req).await {
                                            Ok(resp) if resp.ok => {
                                                bridge.update_snapshot(|s| {
                                                    if let Some(conv) = s.conversations.get_mut(&workspace_id)
                                                        && let Some(msg) = conv.messages.iter_mut().find(|m| m.id == input_id)
                                                    {
                                                        msg.delivery_state = DeliveryReceiptState::Queued;
                                                        msg.turn_id = resp.turn_id.clone();
                                                    }
                                                });
                                            }
                                            _ => {
                                                bridge.update_snapshot(|s| {
                                                    if let Some(conv) = s.conversations.get_mut(&workspace_id)
                                                        && let Some(msg) = conv.messages.iter_mut().find(|m| m.id == input_id)
                                                    {
                                                        msg.delivery_state = DeliveryReceiptState::NeedsRecovery;
                                                    }
                                                });
                                            }
                                        }
                                    }
                                    Some(AppCommand::StopBotResponse {
                                        workspace_id,
                                        turn_id,
                                    }) => {
                                        let result = if let Some(tid) = turn_id.as_deref() {
                                            rpc.stop_turn(&workspace_id, tid).await
                                        } else {
                                            rpc.stop_response(&workspace_id).await
                                        };
                                        if !result.as_ref().is_ok_and(confirmed) {
                                            failed()
                                        }
                                        hydrate_conversation_window(&rpc, &bridge, &workspace_id, None).await;
                                    }
                                    Some(AppCommand::RetryBotTurn {
                                        workspace_id,
                                        turn_id,
                                    }) => {
                                        let _ = rpc.retry_turn(&workspace_id, &turn_id).await;
                                        hydrate_conversation_window(&rpc, &bridge, &workspace_id, None).await;
                                    }
                                    Some(AppCommand::NewBotConversation(workspace_id)) => {
                                        if rpc.new_conversation(&workspace_id).await.is_ok() {
                                            hydrate_conversation_window(&rpc, &bridge, &workspace_id, None).await;
                                        }
                                    }
                                    Some(AppCommand::AnswerDecisionGate {
                                        workspace_id,
                                        matter_id,
                                        gate_id,
                                        question_id,
                                        option_id,
                                        text,
                                        summary: _,
                                    }) => {
                                        if !rpc
                                            .answer_decision_gate(&AnswerDecisionRequest {
                                                workspace_id: workspace_id.clone(),
                                                matter_id,
                                                gate_id,
                                                question_id,
                                                option_id,
                                                text,
                                            })
                                            .await
                                            .as_ref()
                                            .is_ok_and(confirmed)
                                        {
                                            failed();
                                        }
                                        hydrate_conversation_window(&rpc, &bridge, &workspace_id, None).await;
                                        hydrate_single_projection(&rpc, &bridge, &workspace_id).await;
                                    }
                                    Some(AppCommand::DecideToolApproval {
                                        workspace_id,
                                        approval_id,
                                        is_obligation,
                                        decision,
                                    }) => {
                                        if is_obligation {
                                            if !rpc
                                                .decide_obligation(&DecideObligationRequest {
                                                    workspace_id: workspace_id.clone(),
                                                    grant_id: approval_id,
                                                    decision,
                                                })
                                                .await
                                                .as_ref()
                                                .is_ok_and(confirmed)
                                            {
                                                failed();
                                            }
                                        } else {
                                            if !rpc
                                                .decide_approval(&DecideApprovalRequest {
                                                    workspace_id: workspace_id.clone(),
                                                    approval_id,
                                                    decision,
                                                    duration: None,
                                                })
                                                .await
                                                .as_ref()
                                                .is_ok_and(confirmed)
                                            {
                                                failed();
                                            }
                                        }
                                        hydrate_conversation_window(&rpc, &bridge, &workspace_id, None).await;
                                    }
                                    Some(AppCommand::ActHandoff {
                                        workspace_id,
                                        handoff_id,
                                        action,
                                    }) => {
                                        if !rpc
                                            .act_handoff_card(&workspace_id, &handoff_id, &action)
                                            .await
                                            .as_ref()
                                            .is_ok_and(confirmed)
                                        {
                                            failed();
                                        }
                                        hydrate_conversation_window(&rpc, &bridge, &workspace_id, None).await;
                                    }
                                    Some(AppCommand::SwitchConversationRuntime {
                                        workspace_id,
                                        conversation_id,
                                        binding,
                                    }) => {
                                        let clean_binding = binding.sanitized_for_rpc();
                                        if !rpc
                                            .set_conversation_runtime(&SetConversationRuntimeRequest {
                                                workspace_id: workspace_id.clone(),
                                                conversation_id,
                                                runtime_binding: clean_binding.clone(),
                                            })
                                            .await
                                            .as_ref()
                                            .is_ok_and(confirmed)
                                        {
                                            failed();
                                        } else {
                                            bridge.update_snapshot(|s| {
                                                if let Some(bot) = s.bots.iter_mut().find(|b| b.workspace_id == workspace_id) {
                                                    bot.active_runtime_binding = Some(clean_binding.clone());
                                                }
                                                let conv = s.conversations.entry(workspace_id.clone()).or_default();
                                                conv.active_runtime = Some(clean_binding.clone());
                                            });
                                        }
                                    }
                                    Some(AppCommand::SetAccessLevel { workspace_id, level }) => {
                                        if !rpc
                                            .update_access_policy(&workspace_id, level)
                                            .await
                                            .as_ref()
                                            .is_ok_and(confirmed)
                                        {
                                            failed();
                                        } else {
                                            bridge.update_snapshot(|s| {
                                                s.access_policies.insert(workspace_id.clone(), level);
                                            });
                                        }
                                    }
                                    Some(AppCommand::SetGitDefaultBase {
                                        workspace_id,
                                        repo_key,
                                        base_ref,
                                    }) => {
                                        if !rpc
                                            .git_set_default_base(&workspace_id, &repo_key, &base_ref)
                                            .await
                                            .as_ref()
                                            .is_ok_and(confirmed)
                                        {
                                            failed();
                                        } else {
                                            bridge.update_snapshot(|s| {
                                                let entry = s.git_overviews.entry(workspace_id.clone()).or_default();
                                                entry.default_bases.insert(repo_key.clone(), base_ref.clone());
                                            });
                                        }
                                    }
                                    Some(AppCommand::RequestInputPrediction(req)) => {
                                        let ws = req.workspace_id.clone();
                                        if let Ok(Some(cand)) = rpc.request_input_prediction(&req).await {
                                            bridge.update_snapshot(|s| {
                                                s.input_predictions.insert(ws, cand);
                                            });
                                        }
                                    }
                                    Some(AppCommand::CancelInputPrediction(composer_id)) => {
                                        let _ = rpc.cancel_input_prediction(&composer_id).await;
                                    }
                                    Some(AppCommand::RequestGroupWindow {
                                        group_chat_id,
                                        before_cursor,
                                    }) => {
                                        hydrate_group_window(&rpc, &bridge, &group_chat_id, before_cursor.as_deref()).await;
                                    }
                                    Some(AppCommand::SendGroupMessage {
                                        group_chat_id,
                                        operation_id,
                                        input_id,
                                        text,
                                        mentions,
                                    }) => {
                                        if !rpc
                                            .send_group_message(&SendGroupChatRequest {
                                                group_chat_id: group_chat_id.clone(),
                                                operation_id,
                                                input_id,
                                                text,
                                                mentions,
                                                on_busy: "queue".to_owned(),
                                            })
                                            .await
                                            .as_ref()
                                            .is_ok_and(confirmed)
                                        {
                                            failed();
                                        }
                                        hydrate_group_window(&rpc, &bridge, &group_chat_id, None).await;
                                    }
                                    Some(AppCommand::StopGroupTurn {
                                        group_chat_id,
                                        turn_id,
                                    }) => {
                                        if !rpc
                                            .cancel_group_turn(&CancelGroupTurnRequest {
                                                group_chat_id: group_chat_id.clone(),
                                                turn_id,
                                                scope: "turn".to_owned(),
                                            })
                                            .await
                                            .as_ref()
                                            .is_ok_and(confirmed)
                                        {
                                            failed();
                                        }
                                        hydrate_group_window(&rpc, &bridge, &group_chat_id, None).await;
                                    }
                                    Some(AppCommand::CreateGroupChat {
                                        operation_id,
                                        title,
                                        description,
                                        member_bot_ids,
                                        coordinator_bot_id,
                                    }) => {
                                        if let Ok(resp) = rpc
                                            .create_group_chat(&CreateGroupChatRequest {
                                                operation_id,
                                                title,
                                                description,
                                                member_bot_ids,
                                                coordinator_bot_id,
                                            })
                                            .await
                                            && resp.ok
                                            && let Ok(snap) = rpc.bootstrap().await
                                        {
                                            hydrate_bootstrap_and_sidecars(&rpc, &bridge, snap).await;
                                            if let Some(meta) = resp.meta {
                                                bridge.send_ui_command(AppCommand::SelectGroup(meta.id));
                                            }
                                        }
                                    }
                                    Some(AppCommand::UpdateGroupChat {
                                        group_chat_id,
                                        operation_id,
                                        expected_revision,
                                        title,
                                        description,
                                        member_bot_ids,
                                        coordinator_bot_id,
                                    }) => {
                                        if rpc
                                            .update_group_chat(&UpdateGroupChatRequest {
                                                group_chat_id: group_chat_id.clone(),
                                                operation_id,
                                                expected_revision,
                                                patch: GroupChatPatch {
                                                    title: Some(title),
                                                    description,
                                                    member_bot_ids: Some(member_bot_ids),
                                                    coordinator_bot_id,
                                                },
                                            })
                                            .await
                                            .is_ok()
                                            && let Ok(snap) = rpc.bootstrap().await
                                        {
                                            hydrate_bootstrap_and_sidecars(&rpc, &bridge, snap).await;
                                        }
                                    }
                                    Some(AppCommand::ArchiveGroupChat {
                                        group_chat_id,
                                        operation_id,
                                        expected_revision,
                                    }) => {
                                        if rpc
                                            .archive_group_chat(&ArchiveGroupChatRequest {
                                                group_chat_id,
                                                operation_id,
                                                expected_revision,
                                            })
                                            .await
                                            .is_ok()
                                            && let Ok(snap) = rpc.bootstrap().await
                                        {
                                            hydrate_bootstrap_and_sidecars(&rpc, &bridge, snap).await;
                                        }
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
                                            if let Ok(prefs) = rpc.update_global_preferences(None, Some(next_pinned)).await {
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
                                    Some(AppCommand::LoadMatterDetail {
                                        workspace_id,
                                        matter_id,
                                    }) => {
                                        hydrate_matter_detail(&rpc, &bridge, &workspace_id, &matter_id).await;
                                    }
                                    Some(AppCommand::CloseMatter {
                                        workspace_id,
                                        matter_id,
                                        operation_id,
                                    }) => {
                                        let preview = rpc.matter_close_preview(&workspace_id, &matter_id).await.ok();
                                        if preview.is_none() {
                                            failed();
                                            continue;
                                        }
                                        let (rev, brief_rev) = preview
                                            .as_ref()
                                            .map(|p| (p.revision, p.brief_revision))
                                            .unwrap_or((1, None));
                                        let _ = rpc
                                            .matter_close(&MatterCloseRequest {
                                                workspace_id: workspace_id.clone(),
                                                matter_id: matter_id.clone(),
                                                revision: rev,
                                                brief_revision: brief_rev,
                                                operation_id,
                                                summary: None,
                                            })
                                            .await;
                                        hydrate_matter_detail(&rpc, &bridge, &workspace_id, &matter_id).await;
                                        hydrate_single_projection(&rpc, &bridge, &workspace_id).await;
                                    }
                                    Some(AppCommand::ForceCloseMatter {
                                        workspace_id,
                                        matter_id,
                                        operation_id,
                                        force_reason,
                                    }) => {
                                        let preview = rpc.matter_close_preview(&workspace_id, &matter_id).await.ok();
                                        if preview.is_none() {
                                            failed();
                                            continue;
                                        }
                                        let (rev, brief_rev, _blockers) = preview
                                            .as_ref()
                                            .map(|p| (p.revision, p.brief_revision, p.closing_blockers.clone()))
                                            .unwrap_or((1, None, Vec::new()));
                                        if !rpc
                                            .matter_force_close(&MatterForceCloseRequest {
                                                workspace_id: workspace_id.clone(),
                                                matter_id: matter_id.clone(),
                                                revision: rev,
                                                brief_revision: brief_rev,
                                                operation_id,
                                                force_reason: force_reason.clone(),
                                                reconcile_unknown: false,
                                            })
                                            .await
                                            .as_ref()
                                            .is_ok_and(confirmed)
                                        {
                                            failed();
                                        }
                                        hydrate_matter_detail(&rpc, &bridge, &workspace_id, &matter_id).await;
                                        hydrate_single_projection(&rpc, &bridge, &workspace_id).await;
                                    }
                                    Some(AppCommand::ReopenMatter {
                                        workspace_id,
                                        matter_id,
                                        operation_id,
                                        reason,
                                    }) => {
                                        let (rev, brief_rev) = bridge
                                            .snapshot()
                                            .matter_details
                                            .get(&matter_id)
                                            .map(|d| (d.revision, Some(d.brief_revision)))
                                            .unwrap_or((1, None));
                                        let _ = rpc
                                            .matter_reopen(&workspace_id, &matter_id, rev, brief_rev, &operation_id, &reason)
                                            .await;
                                        hydrate_matter_detail(&rpc, &bridge, &workspace_id, &matter_id).await;
                                    }
                                    Some(AppCommand::HandoffMatterRuntime {
                                        workspace_id,
                                        matter_id,
                                        operation_id,
                                        target_runtime,
                                        instruction,
                                    }) => {
                                        let _ = rpc
                                            .matter_handoff_runtime(&MatterHandoffRuntimeRequest {
                                                workspace_id: workspace_id.clone(),
                                                matter_id: matter_id.clone(),
                                                operation_id,
                                                target_runtime,
                                                instruction,
                                                preview_token: None,
                                                revision: None,
                                            })
                                            .await;
                                        hydrate_matter_detail(&rpc, &bridge, &workspace_id, &matter_id).await;
                                    }
                                    Some(AppCommand::ResolveWorktreeHandoff {
                                        workspace_id,
                                        matter_id,
                                        operation_id,
                                        action,
                                    }) => {
                                        if !rpc
                                            .worktree_handoff_resolve(&MatterWorktreeHandoffRequest {
                                                workspace_id: workspace_id.clone(),
                                                matter_id: matter_id.clone(),
                                                operation_id,
                                                action: action.clone(),
                                                cleanup_worktree: action == "merge",
                                            })
                                            .await
                                            .as_ref()
                                            .is_ok_and(confirmed)
                                        {
                                            failed();
                                        }
                                        hydrate_matter_detail(&rpc, &bridge, &workspace_id, &matter_id).await;
                                        hydrate_single_projection(&rpc, &bridge, &workspace_id).await;
                                    }
                                    Some(AppCommand::RetryMatterFinalization {
                                        workspace_id,
                                        matter_id,
                                        operation_id,
                                    }) => {
                                        let _ = rpc
                                            .matter_retry_finalization(&workspace_id, &matter_id, &operation_id)
                                            .await;
                                        hydrate_matter_detail(&rpc, &bridge, &workspace_id, &matter_id).await;
                                    }
                                    Some(AppCommand::OpenWorkspaceFile { workspace_id, path }) => {
                                        handle_open_workspace_file_rpc(&rpc, &bridge, &workspace_id, &path, false).await;
                                    }
                                    Some(AppCommand::ApproveExternalPreview {
                                        workspace_id,
                                        canonical_path,
                                    }) => {
                                        if bridge
                                            .snapshot()
                                            .workbench_workspaces
                                            .get(&workspace_id)
                                            .and_then(|w| w.pending_external_gate.as_ref())
                                            .is_some_and(|g| g.canonical_path == canonical_path)
                                        {
                                            handle_open_workspace_file_rpc(&rpc, &bridge, &workspace_id, &canonical_path, true).await;
                                        } else {
                                            failed()
                                        }
                                    }
                                    Some(AppCommand::CancelExternalPreview { workspace_id }) => {
                                        bridge.update_snapshot(|s| {
                                            if let Some(wb) = s.workbench_workspaces.get_mut(&workspace_id) {
                                                wb.pending_external_gate = None;
                                            }
                                        });
                                    }
                                    Some(AppCommand::StartResourceEditDraft { workspace_id }) => {
                                        if !leases.contains_key(&workspace_id)
                                            && let Some(doc) = bridge
                                                .snapshot()
                                                .workbench_workspaces
                                                .get(&workspace_id)
                                                .and_then(|w| w.active_document.clone())
                                            && let Some((lease, draft)) = rpc.open_editor(&workspace_id, &doc).await
                                        {
                                            leases.insert(workspace_id.clone(), lease);
                                            bridge.update_snapshot(|s| {
                                                s.workbench_workspaces.entry(workspace_id).or_default().edit_draft = Some(draft)
                                            });
                                        } else {
                                            failed()
                                        }
                                    }
                                    Some(AppCommand::UpdateResourceEditDraft { workspace_id, text }) => {
                                        bridge.update_snapshot(|s| {
                                            if let Some(wb) = s.workbench_workspaces.get_mut(&workspace_id)
                                                && let Some(draft) = wb.edit_draft.as_mut()
                                            {
                                                draft.update_text(text);
                                            }
                                        });
                                    }
                                    Some(AppCommand::SaveResourceEditDraft { workspace_id, text }) => {
                                        if let Some(lease) = leases.get_mut(&workspace_id)
                                            && let Some(rev) = lease.apply(&rpc, Some(&text), None).await
                                        {
                                            bridge.update_snapshot(|s| {
                                                if let Some(d) = s
                                                    .workbench_workspaces
                                                    .entry(workspace_id)
                                                    .or_default()
                                                    .edit_draft
                                                    .as_mut()
                                                {
                                                    d.draft_text = text;
                                                    d.revision = rev;
                                                    d.dirty = false;
                                                }
                                            });
                                        } else {
                                            failed()
                                        }
                                    }
                                    Some(AppCommand::SubmitResourceEditDraft {
                                        workspace_id,
                                        operation_id,
                                    }) => {
                                        let dirty = bridge
                                            .snapshot()
                                            .workbench_workspaces
                                            .get(&workspace_id)
                                            .and_then(|w| w.edit_draft.as_ref())
                                            .is_none_or(|d| d.dirty);
                                        if !dirty
                                            && let Some(lease) = leases.get_mut(&workspace_id)
                                            && lease.apply(&rpc, None, Some(&operation_id)).await.is_some()
                                        {
                                            bridge.update_snapshot(|s| {
                                                s.command_error =
                                                    Some("已提交，等待授权或执行结果 / Submitted. Awaiting approval or execution.".into())
                                            });
                                        } else {
                                            failed()
                                        }
                                    }
                                    Some(AppCommand::DiscardResourceEditDraft { workspace_id }) => {
                                        if let Some(lease) = leases.get_mut(&workspace_id)
                                            && lease.apply(&rpc, None, None).await.is_some()
                                        {
                                            leases.remove(&workspace_id);
                                            bridge.update_snapshot(|s| {
                                                s.workbench_workspaces.entry(workspace_id).or_default().edit_draft = None
                                            });
                                        } else {
                                            failed()
                                        }
                                    }
                                    Some(AppCommand::InjectSelectionFeedback {
                                        workspace_id,
                                        feedback,
                                    }) => {
                                        bridge.update_snapshot(|s| {
                                            apply_local_selection_feedback(s, &workspace_id, &feedback);
                                        });
                                    }
                                    Some(AppCommand::ExpandCanvasInWorkbench {
                                        workspace_id,
                                        artifact,
                                    }) => {
                                        bridge.update_snapshot(|s| {
                                            let wb = s.workbench_workspaces.entry(workspace_id).or_default();
                                            wb.expanded_canvas = Some(artifact);
                                        });
                                    }
                                    Some(AppCommand::CleanupOpenUiResult { .. }) => {
                                        bridge.update_snapshot(|s| {
                                            s.command_error = Some("此结果暂不支持清理 / Cleanup is unavailable for this result.".into())
                                        });
                                    }
                                    Some(AppCommand::OpenResourceWindow {
                                        workspace_id,
                                        title,
                                        tab,
                                    }) => {
                                        bridge.update_snapshot(|s| {
                                            s.resource_windows.open_window(workspace_id, title, tab);
                                        });
                                    }
                                    Some(AppCommand::CloseResourceWindow(win_id)) => {
                                        bridge.update_snapshot(|s| {
                                            s.resource_windows.close_window(&win_id);
                                        });
                                    }
                                    Some(AppCommand::ActivateResourceWindowTab { window_id, tab_id }) => {
                                        bridge.update_snapshot(|s| {
                                            s.resource_windows.activate_tab(&window_id, &tab_id);
                                        });
                                    }
                                    Some(AppCommand::CloseResourceWindowTab { window_id, tab_id }) => {
                                        bridge.update_snapshot(|s| {
                                            s.resource_windows.close_tab(&window_id, &tab_id);
                                        });
                                    }
                                    Some(AppCommand::AddResourceWindowTab { window_id, tab }) => {
                                        bridge.update_snapshot(|s| {
                                            s.resource_windows.add_tab(&window_id, tab);
                                        });
                                    }
                                    Some(AppCommand::NavigateResourceWindowBack(window_id)) => {
                                        bridge.update_snapshot(|s| {
                                            let _ = s.resource_windows.go_back(&window_id);
                                        });
                                    }
                                    Some(AppCommand::NavigateResourceWindowForward(window_id)) => {
                                        bridge.update_snapshot(|s| {
                                            let _ = s.resource_windows.go_forward(&window_id);
                                        });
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
                                    Some(
                                        cmd @ (AppCommand::CheckForUpdates
                                        | AppCommand::StartUpdateDownload { .. }
                                        | AppCommand::InstallUpdateAndRestart
                                        | AppCommand::SetUpdateChannel(_)
                                        | AppCommand::SetUpdateAutoCheck(_)),
                                    ) => {
                                        if updates.send(cmd).is_err() {
                                            bridge
                                                .update_snapshot(|s| s.command_error = Some("更新服务不可用 / Updates unavailable".into()));
                                        }
                                    }
                                    Some(
                                        cmd @ (AppCommand::SetTrayPopoverOpen(_)
                                        | AppCommand::HandleNotificationClick(_)
                                        | AppCommand::QuitApplication),
                                    ) => bridge.send_ui_command(cmd),
                                    Some(wave4_cmd) => {
                                        Box::pin(crate::state_wave4::handle_wave4_worker_command(
                                            &rpc, &bridge, wave4_cmd,
                                        ))
                                        .await;
                                    }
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
                                    Ok(LocalCoreEvent::StateChanged(state)) => match state {
                                        ConnectionState::Connected {
                                            generation,
                                            pid,
                                            server_version,
                                            ..
                                        } => {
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
                                            if bridge.snapshot().updater_state.phase == crate::updater::UpdaterPhase::Installing {
                                                drop(updates);
                                                let _ = update_worker.await;
                                            }
                                            bridge.update_snapshot(|s| {
                                                s.connected = false;
                                                s.reconnecting = false;
                                            });
                                            bridge.shutdown_done.store(true, Ordering::SeqCst);
                                            return;
                                        }
                                        ConnectionState::Connecting => {}
                                    },
                                    Ok(LocalCoreEvent::Notification { method, params }) => {
                                        if let Some(oauth_ev) = peer_core_rpc::OAuthPromptEvent::from_notification(&method, &params) {
                                            bridge.update_snapshot(|s| {
                                                s.oauth_session = Some(OAuthSessionState::from_prompt_event(&oauth_ev));
                                            });
                                        } else if matches!(
                                            method.as_str(),
                                            "mcp.oauth.completed" | "llm.oauth.completed" | "llm.oauth.failed" | "mcp.oauth.failed"
                                        ) {
                                            bridge.update_snapshot(|s| {
                                                if let Some(session) = s
                                                    .oauth_session
                                                    .as_mut()
                                                    .filter(|session| params["sessionId"] == session.session_id)
                                                {
                                                    session.status = if method.ends_with(".completed") {
                                                        crate::rpc::OAuthSessionPhase::Completed
                                                    } else {
                                                        crate::rpc::OAuthSessionPhase::Failed
                                                    };
                                                }
                                            });
                                        } else if method == "host.notification.show"
                                            && let Some(note) = peer_core_rpc::HostNotificationEvent::from_notification(&method, &params)
                                        {
                                            bridge.update_snapshot(|s| {
                                                s.last_notification = Some(format!("{}: {}", note.title, note.body));
                                            });
                                        } else if method == "project.bot.activity"
                                            && let Some(activity) = BotActivityNotification::from_params(&params)
                                        {
                                            let ws_id = activity.workspace_id.clone();
                                            let finished = activity.finished;
                                            bridge.update_snapshot(|s| {
                                                merge_bot_activity(s, activity);
                                            });
                                            if finished {
                                                hydrate_conversation_window(&rpc, &bridge, &ws_id, None).await;
                                                hydrate_single_projection(&rpc, &bridge, &ws_id).await;
                                            }
                                        } else if method == "project.bot.conversationChanged" {
                                            if let Some(ws_id) = params.get("workspaceId").and_then(serde_json::Value::as_str) {
                                                hydrate_conversation_window(&rpc, &bridge, ws_id, None).await;
                                                hydrate_single_projection(&rpc, &bridge, ws_id).await;
                                            }
                                        } else if method == "group.chat.changed" {
                                            if let Some(gid) = params
                                                .get("groupChatId")
                                                .or_else(|| params.get("groupId"))
                                                .and_then(serde_json::Value::as_str)
                                            {
                                                hydrate_group_window(&rpc, &bridge, gid, None).await;
                                            }
                                            if let Ok(snap) = rpc.bootstrap().await {
                                                hydrate_bootstrap_and_sidecars(&rpc, &bridge, snap).await;
                                            }
                                        } else if method == "project.matter.changed" {
                                            if let (Some(ws_id), Some(matter_id)) = (
                                                params.get("workspaceId").and_then(serde_json::Value::as_str),
                                                params.get("matterId").and_then(serde_json::Value::as_str),
                                            ) {
                                                hydrate_matter_detail(&rpc, &bridge, ws_id, matter_id).await;
                                                hydrate_single_projection(&rpc, &bridge, ws_id).await;
                                            } else if let Ok(snap) = rpc.bootstrap().await {
                                                hydrate_bootstrap_and_sidecars(&rpc, &bridge, snap).await;
                                            }
                                        } else if method == "page.updated" {
                                            if let Ok(pages) = rpc.page_list(None).await {
                                                bridge.update_snapshot(|s| {
                                                    for wb in s.workbench_workspaces.values_mut() {
                                                        wb.pages = pages.clone();
                                                    }
                                                });
                                            }
                                        } else if method == "fs.dir_changed" || method == "resource_edit.changed" {
                                            if let Some(ws_id) = params.get("workspaceId").and_then(serde_json::Value::as_str) {
                                                hydrate_single_projection(&rpc, &bridge, ws_id).await;
                                            }
                                        } else if method == "llm.providers.changed" {
                                            Box::pin(crate::state_wave4::refresh_providers_and_catalog(&rpc, &bridge)).await;
                                        } else if matches!(
                                            method.as_str(),
                                            "routine.changed" | "vault.changed" | "remoteAccess.changed"
                                        ) {
                                            Box::pin(crate::state_wave4::hydrate_wave4_domains_rpc(&rpc, &bridge)).await;
                                        } else if matches!(
                                            method.as_str(),
                                            "settings.changed"
                                                | "project.bot.changed"
                                                | "workspace.changed"
                                                | "project.bot.globalPreferences.changed"
                                        ) && let Ok(snap) = rpc.bootstrap().await
                                        {
                                            Box::pin(hydrate_bootstrap_and_sidecars(&rpc, &bridge, snap)).await;
                                        }
                                    }
                                    Err(_) => {
                                        if bridge.snapshot().updater_state.phase == crate::updater::UpdaterPhase::Installing {
                                            drop(updates);
                                            let _ = update_worker.await;
                                        }
                                        return;
                                    }
                                }
                            }
                        }
                    }
                }));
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
    hydrate_sidecars(rpc, bridge, locale, bots_snapshot).await;
}

pub(crate) fn default_bot(bots: &[BotListItem]) -> Option<&BotListItem> {
    bots.iter().find(|b| b.is_global()).or_else(|| bots.first())
}

async fn hydrate_sidecars(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    locale: String,
    bots_snapshot: Vec<BotListItem>,
) {
    // The shell selects Peer by identity regardless of roster order. Load its
    // history before unrelated model discovery, projections or worktree probes.
    let primary = default_bot(&bots_snapshot);
    if let Some(bot) = primary {
        hydrate_conversation_window(rpc, bridge, &bot.workspace_id, None).await;
    }

    // Hydrate all Settings / Providers / Peer Core model catalog / Routing / Usage / Security /
    // Remote / Capabilities / Automations domains via 2-phase hydration (fast local-disk data
    // publishes in <50ms, then single external CLI probe enriches runtime capabilities).
    Box::pin(crate::state_wave4::hydrate_wave4_domains_rpc(rpc, bridge)).await;

    // Fetch authoritative Matter projections, initial conversation window, access policy,
    // git worktree baseline, and any custom avatars for the first few active Bots.
    for (idx, bot) in bots_snapshot.iter().take(6).enumerate() {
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
        if idx < 2 {
            if primary.is_none_or(|current| current.workspace_id != bot.workspace_id) {
                hydrate_conversation_window(rpc, bridge, &bot.workspace_id, None).await;
            }
            if let Ok(level) = rpc.read_access_policy(&bot.workspace_id).await {
                let ws_id = bot.workspace_id.clone();
                bridge.update_snapshot(|s| {
                    s.access_policies.insert(ws_id, level);
                });
            }
            if !bot.is_global()
                && let Ok(git) = rpc.git_overview(&bot.workspace_id).await
            {
                let ws_id = bot.workspace_id.clone();
                bridge.update_snapshot(|s| {
                    s.git_overviews.insert(ws_id, git);
                });
            }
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

async fn hydrate_conversation_window(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    workspace_id: &str,
    before: Option<String>,
) {
    let prepend = before.is_some();
    let req = ReadConversationRequest {
        workspace_id: workspace_id.to_owned(),
        conversation_id: None,
        before,
        limit: Some(50),
        view: Some("interactions".to_owned()),
        include_quiet_feed: Some(true),
        source_version: None,
        delta_cursor: None,
    };
    if let Ok(page) = rpc.read_conversation(&req).await
        && page.ok
    {
        let ws = workspace_id.to_owned();
        bridge.update_snapshot(|s| {
            let conv = s.conversations.entry(ws).or_default();
            merge_conversation_page(conv, page, prepend);
        });
    }
}

async fn hydrate_group_window(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    group_chat_id: &str,
    before_cursor: Option<&str>,
) {
    let prepend = before_cursor.is_some();
    if let Ok(win) = rpc
        .read_group_window(group_chat_id, before_cursor, None, 60)
        .await
        && win.ok
    {
        let gid = group_chat_id.to_owned();
        bridge.update_snapshot(|s| {
            let thread = s.group_threads.entry(gid).or_default();
            if prepend {
                let mut existing: std::collections::HashSet<String> =
                    thread.events.iter().map(|e| e.event_id.clone()).collect();
                let mut older = Vec::new();
                for ev in win.events {
                    if existing.insert(ev.event_id.clone()) {
                        older.push(ev);
                    }
                }
                older.append(&mut thread.events);
                thread.events = older;
            } else {
                thread.events = win.events;
            }
            thread.latest_seq = thread.latest_seq.max(win.latest_seq);
            thread.next_before_cursor = win.next_before_cursor;
            thread.has_older = thread.next_before_cursor.is_some();
            thread.loaded = true;
        });
    }
}

fn current_hhmm() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mins_today = (secs / 60) % (24 * 60);
    format!("{:02}:{:02}", mins_today / 60, mins_today % 60)
}

/// Merges an incremental `project.bot.activity` push notification into `snapshot`
/// with monotonic revision fencing, seamless reattach across Bot switches, and
/// automatic placeholder char-count dismissal once live streamed text arrives.
pub fn merge_bot_activity(snapshot: &mut RuntimeSnapshot, act: BotActivityNotification) {
    let conv = snapshot
        .conversations
        .entry(act.workspace_id.clone())
        .or_default();
    if let Some(current) = conv.live_turn.as_ref()
        && current.turn_id == act.turn_id
        && current.revision > act.revision
    {
        return;
    }

    let prev_placeholder = conv
        .live_turn
        .as_ref()
        .filter(|t| t.turn_id == act.turn_id)
        .map(|t| t.received_placeholder_chars)
        .unwrap_or(0);
    let live_chars = act.reply_text.chars().count();
    let placeholder_chars = if live_chars > 0 {
        // Real streaming text has begun: hide placeholder count immediately.
        0
    } else {
        prev_placeholder
    };

    conv.live_turn = Some(LiveTurnStreamState {
        turn_id: act.turn_id.clone(),
        conversation_id: act.conversation_id.clone(),
        revision: act.revision,
        phase: act.phase.clone(),
        reply_text: act.reply_text.clone(),
        received_placeholder_chars: placeholder_chars,
        active_steps: act.steps.clone(),
        elapsed_label: None,
        finished: act.finished,
    });

    // Update or upsert the live streaming Assistant message row in place so
    // switching Bots and switching back reattaches without losing or duplicating text.
    let live_msg_id = format!("live:{}", act.turn_id);
    if let Some(existing) = conv.messages.iter_mut().find(|m| {
        m.id == live_msg_id
            || m.turn_id.as_deref() == Some(act.turn_id.as_str())
                && m.role == ConversationRole::Assistant
    }) {
        if !act.reply_text.is_empty() {
            existing.content = act.reply_text;
        }
        if !act.steps.is_empty() {
            existing.quiet_steps = act.steps;
        }
        existing.streaming = !act.finished;
    } else if !act.reply_text.is_empty() || !act.steps.is_empty() {
        conv.messages.push(ConversationMessage {
            id: live_msg_id,
            turn_id: Some(act.turn_id),
            input_id: None,
            role: ConversationRole::Assistant,
            content: act.reply_text,
            timestamp_label: current_hhmm(),
            time_divider: None,
            quote: None,
            attachments: Vec::new(),
            delivery_state: DeliveryReceiptState::Replied,
            quiet_steps: act.steps,
            quiet_elapsed_label: None,
            cards: Vec::new(),
            streaming: !act.finished,
            runtime_kind: None,
            runtime_manifest_id: None,
            reply_to: act.reply_to,
        });
    }
    prune_dangling_reply_refs(&mut conv.messages);
}

/// Losslessly merges a fetched conversation page into `conv` (supporting both
/// top-prepend pagination and full `ResyncRequired` snapshots without duplication).
pub fn merge_conversation_page(
    conv: &mut ConversationThreadState,
    page: ReadConversationResponse,
    prepend: bool,
) {
    if let Some(cid) = page.logical_conversation_id {
        conv.logical_conversation_id = cid;
    }
    if page.source_version.is_some() {
        conv.source_version = page.source_version;
    }
    if page.delta_cursor.is_some() {
        conv.delta_cursor = page.delta_cursor;
    }
    if page.active_runtime.is_some() {
        conv.active_runtime = page.active_runtime;
    }
    if page.needs_you_banner.is_some() {
        conv.needs_you_banner = page.needs_you_banner;
    }

    if prepend {
        let mut seen: std::collections::HashSet<String> =
            conv.messages.iter().map(|m| m.id.clone()).collect();
        let mut combined = Vec::with_capacity(page.messages.len() + conv.messages.len());
        for msg in page.messages {
            if seen.insert(msg.id.clone()) {
                combined.push(msg);
            }
        }
        combined.append(&mut conv.messages);
        conv.messages = combined;
        conv.has_older = page.has_older;
        conv.next_before = page.next_before;
    } else {
        // Preserve any unfinished live streaming row if not yet committed to server messages.
        let active_live = conv.messages.iter().find(|m| m.streaming).cloned();
        conv.messages = page.messages;
        if let Some(live_row) = active_live
            && !conv.messages.iter().any(|m| {
                m.id == live_row.id
                    || (m.turn_id.is_some()
                        && m.turn_id == live_row.turn_id
                        && m.role == ConversationRole::Assistant)
            })
        {
            conv.messages.push(live_row);
        }
        conv.has_older = page.has_older;
        conv.next_before = page.next_before;
    }
    prune_dangling_reply_refs(&mut conv.messages);
    conv.loaded = true;
}

/// Immediately settles a 「需要你拍板」 decision gate card into its compact answered bar.
pub fn apply_local_decision_answer(
    snapshot: &mut RuntimeSnapshot,
    workspace_id: &str,
    gate_id: &str,
    summary: &str,
    hhmm: &str,
) {
    if let Some(conv) = snapshot.conversations.get_mut(workspace_id) {
        for msg in &mut conv.messages {
            for card in &mut msg.cards {
                if let ConversationCard::DecisionGate(g) = card
                    && g.gate_id == gate_id
                {
                    g.status = DecisionGateStatus::Answered;
                    g.answered_summary = Some(summary.to_owned());
                    g.answered_time = Some(hhmm.to_owned());
                }
            }
        }
        if conv
            .needs_you_banner
            .as_ref()
            .is_some_and(|b| b.action_id == gate_id)
        {
            conv.needs_you_banner = None;
        }
    }
}

/// Immediately settles a tool approval or obligation grant card locally.
pub fn apply_local_approval_decision(
    snapshot: &mut RuntimeSnapshot,
    workspace_id: &str,
    approval_id: &str,
    state: ApprovalDecisionState,
) {
    if let Some(conv) = snapshot.conversations.get_mut(workspace_id) {
        for msg in &mut conv.messages {
            for card in &mut msg.cards {
                if let ConversationCard::ToolApproval(a) = card
                    && a.approval_id == approval_id
                {
                    a.state = state;
                }
            }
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
        crate::rpc::apply_settings_json(
            &mut s.settings_state,
            snap.settings.raw_json.as_ref(),
            None,
        );
        s.settings_state.locale = s.locale.clone();
        s.settings_state.appearance_mode = snap.settings.appearance.mode;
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
        preview: "已完成双主题对比度核验，正在同步右栏工作现场。".to_owned(),
        last_preview_card: None,
        last_active_at: Some("2026-12-20T13:49:13.826Z".to_owned()),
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
        last_preview_card: None,
        last_active_at: Some("2026-12-15T13:44:27.687Z".to_owned()),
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
        last_preview_card: None,
        last_active_at: Some("2026-12-14T07:06:41.384Z".to_owned()),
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
        last_preview_card: None,
        last_active_at: Some("2026-11-11T16:53:29.739Z".to_owned()),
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
            role_summary: Some("架构决策同步与审计".to_owned()),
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
        preview: "核心验收条款与对比度标准已同步完成。".to_owned(),
        last_preview_card: None,
        last_active_at: Some("2026-11-10T16:53:29.739Z".to_owned()),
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
                description: Some("桌面端多端联调与视觉核验".to_owned()),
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
                title: "视觉走查小组".to_owned(),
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
                    title: "双主题三浮卡主壳与侧栏联调".to_owned(),
                    display: Some(LocalizedText::new(
                        "双主题三浮卡主壳与侧栏联调",
                        "Dual-theme three-card shell & roster",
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

/// Builds the rich Wave 2 verification dataset covering:
/// - Single-Bot rich conversation (compact short Bot bubble, User bubble with quote,
///   full-width Markdown + native KaTeX + syntax-highlighted Rust code block,
///   collapsed quiet orchestration rail, 「需要你拍板」 decision gate card,
///   and inline offline Mermaid / Canvas sandbox preview card);
/// - Full Composer state (active quote chip, attachment chip, worktree baseline,
///   dynamic multi-engine runtime/model/effort catalog);
/// - Multi-Bot Group Chat with 4 member Bots and collaborative streaming replies.
///   Zero internal terms (`ADR xxx`, `Frost v2`, `19°`, `Peer 内置引擎`) or raw English status enums.
pub fn apply_wave2_verification_fixture(snapshot: &mut RuntimeSnapshot) {
    apply_wave1_verification_fixture(snapshot);

    let global_ws = snapshot
        .bots
        .iter()
        .find(|b| b.is_global())
        .map(|b| b.workspace_id.clone())
        .unwrap_or_else(|| "__global__".to_owned());

    // Keep user-facing names and previews strictly free of internal codenames/ADR numbers.
    for bot in &mut snapshot.bots {
        if bot.is_global() {
            bot.preview = "已完成离线沙箱与对话流核验，等你确认下一步发版节奏。".to_owned();
        } else if bot.workspace_id == "ws-peer-agent" {
            bot.preview = "需要你确认核心协议与渲染层切分方案。".to_owned();
        } else if bot.workspace_id == "ws-frost-design" {
            bot.profile.display_name = "视觉巡检师".to_owned();
            bot.name = Some("视觉巡检师".to_owned());
            bot.preview = "浅色与深色双主题对比度已达标。".to_owned();
        } else if bot.workspace_id == "ws-knowledge" {
            bot.profile.role_summary = Some("架构决策同步与证据审计".to_owned());
            bot.preview = "核心设计边界与验收条款已同步完成。".to_owned();
        }
    }
    for group in &mut snapshot.groups {
        if group.meta.id == "grp-v020-train" {
            group.meta.title = "桌面端发版协同群".to_owned();
            group.meta.description = Some("核心对话流、离线沙箱与多端联调".to_owned());
            group.preview = "Peer：离线流程图与对话流已完成联调。".to_owned();
        } else if group.meta.id == "grp-design-qa" {
            group.meta.title = "视觉细节走查群".to_owned();
            group.meta.description = Some("双主题排版、气泡宽度与图标验收".to_owned());
        }
    }
    let _ = &global_ws;

    // Dynamic multi-engine runtime/model/effort catalog (populated as if probed from Core).
    snapshot.runtime_catalog = RuntimeCatalogState {
        loaded: true,
        engines: vec![
            RuntimeEngineOption {
                id: "local:peer".to_owned(),
                kind: "peer".to_owned(),
                display_name: "Peer Core".to_owned(),
                instance_id: Some("local:peer".to_owned()),
                acp_product_id: None,
                admitted: true,
                supported_efforts: vec![
                    "low".to_owned(),
                    "medium".to_owned(),
                    "high".to_owned(),
                    "xhigh".to_owned(),
                ],
                models: vec![
                    RuntimeModelOption {
                        id: "claude-sonnet-4-6".to_owned(),
                        entry_id: None,
                        label: "Claude Sonnet 4.6".to_owned(),
                        provider_label: Some("Anthropic".to_owned()),
                        model_slug: Some("claude-sonnet-4-6".to_owned()),
                        supported_efforts: vec![
                            "low".to_owned(),
                            "medium".to_owned(),
                            "high".to_owned(),
                            "xhigh".to_owned(),
                        ],
                        default_effort: Some("high".to_owned()),
                        is_default: true,
                    },
                    RuntimeModelOption {
                        id: "gpt-5.4".to_owned(),
                        entry_id: None,
                        label: "GPT-5.4".to_owned(),
                        provider_label: Some("OpenAI".to_owned()),
                        model_slug: Some("gpt-5.4".to_owned()),
                        supported_efforts: vec![
                            "low".to_owned(),
                            "medium".to_owned(),
                            "high".to_owned(),
                        ],
                        default_effort: Some("medium".to_owned()),
                        is_default: false,
                    },
                ],
            },
            RuntimeEngineOption {
                id: "local:codex".to_owned(),
                kind: "codex".to_owned(),
                display_name: "Codex".to_owned(),
                instance_id: Some("local:codex".to_owned()),
                acp_product_id: None,
                admitted: true,
                supported_efforts: vec![
                    "low".to_owned(),
                    "medium".to_owned(),
                    "high".to_owned(),
                    "xhigh".to_owned(),
                ],
                models: vec![
                    RuntimeModelOption {
                        id: "gpt-5.4".to_owned(),
                        entry_id: None,
                        label: "GPT-5.4".to_owned(),
                        provider_label: Some("Codex CLI".to_owned()),
                        model_slug: Some("gpt-5.4".to_owned()),
                        supported_efforts: vec![
                            "low".to_owned(),
                            "medium".to_owned(),
                            "high".to_owned(),
                            "xhigh".to_owned(),
                        ],
                        default_effort: Some("high".to_owned()),
                        is_default: true,
                    },
                    RuntimeModelOption {
                        id: "gpt-5.3-codex".to_owned(),
                        entry_id: None,
                        label: "GPT-5.3 Codex".to_owned(),
                        provider_label: Some("Codex CLI".to_owned()),
                        model_slug: Some("gpt-5.3-codex".to_owned()),
                        supported_efforts: vec!["medium".to_owned(), "high".to_owned()],
                        default_effort: Some("high".to_owned()),
                        is_default: false,
                    },
                ],
            },
            RuntimeEngineOption {
                id: "local:claude".to_owned(),
                kind: "claude_code".to_owned(),
                display_name: "Claude Code".to_owned(),
                instance_id: Some("local:claude".to_owned()),
                acp_product_id: None,
                admitted: true,
                supported_efforts: vec!["medium".to_owned(), "high".to_owned()],
                models: vec![RuntimeModelOption {
                    id: "claude-opus-4-6".to_owned(),
                    entry_id: None,
                    label: "Claude Opus 4.6".to_owned(),
                    provider_label: Some("Claude CLI".to_owned()),
                    model_slug: Some("claude-opus-4-6".to_owned()),
                    supported_efforts: vec!["medium".to_owned(), "high".to_owned()],
                    default_effort: Some("high".to_owned()),
                    is_default: true,
                }],
            },
            RuntimeEngineOption {
                id: "acp-opencode".to_owned(),
                kind: "acp".to_owned(),
                display_name: "OpenCode".to_owned(),
                instance_id: Some("acp-opencode".to_owned()),
                acp_product_id: Some("opencode".to_owned()),
                admitted: true,
                supported_efforts: vec!["auto".to_owned(), "high".to_owned()],
                models: vec![RuntimeModelOption {
                    id: "opencode-default".to_owned(),
                    entry_id: None,
                    label: "OpenCode Default".to_owned(),
                    provider_label: Some("ACP".to_owned()),
                    model_slug: Some("opencode-default".to_owned()),
                    supported_efforts: vec!["auto".to_owned(), "high".to_owned()],
                    default_effort: Some("auto".to_owned()),
                    is_default: true,
                }],
            },
        ],
    };

    snapshot
        .access_policies
        .insert(global_ws.clone(), WorkspaceAccessLevel::SessionOnly);
    snapshot
        .access_policies
        .insert("ws-peer-agent".to_owned(), WorkspaceAccessLevel::FullAccess);

    let mut default_bases = HashMap::new();
    default_bases.insert(".".to_owned(), "PeerAgent/v0.2.0-rc1-train".to_owned());
    let git_sample = GitOverviewState {
        mode: "single".to_owned(),
        repos: vec![GitRepoSummary {
            repo_key: ".".to_owned(),
            name: "Peer-Agent".to_owned(),
            head_ref: Some("PeerAgent/v0.2.0-rc1-train".to_owned()),
            default_base: Some("PeerAgent/v0.2.0-rc1-train".to_owned()),
            dirty: false,
        }],
        default_bases,
        candidate_branches: vec![
            "PeerAgent/v0.2.0-rc1-train".to_owned(),
            "main".to_owned(),
            "release/v0.2.0".to_owned(),
        ],
        managed_worktrees: vec![
            ManagedWorktreeItem {
                id: "wt-conv".to_owned(),
                branch: "feat/conversation-stream".to_owned(),
                repo_name: "Peer-Agent".to_owned(),
                task_title: Some("核心对话流与虚拟列表".to_owned()),
                active: true,
            },
            ManagedWorktreeItem {
                id: "wt-canvas".to_owned(),
                branch: "feat/offline-canvas-sandbox".to_owned(),
                repo_name: "Peer-Agent".to_owned(),
                task_title: Some("离线沙箱与流程图插件".to_owned()),
                active: true,
            },
        ],
    };
    snapshot
        .git_overviews
        .insert(global_ws.clone(), git_sample.clone());
    snapshot
        .git_overviews
        .insert("ws-peer-agent".to_owned(), git_sample);

    // Rich conversation showcasing every Wave 2 visual and interactive requirement cleanly
    // above the fold: compact `fit-content` short Bot reply, User bubble with quote,
    // full-width Markdown + native KaTeX + highlighted Rust code + offline Mermaid card +
    // collapsed quiet rail + 「需要你拍板」 decision gate card.
    let rich_markdown = concat!(
        "已完成 **增量 Markdown**、公式 $E = mc^2$、代码高亮与离线流程图：\n\n",
        "```rust\n",
        "pub async fn stop_turn(rpc: &PeerRpcClient, ws: &str) { rpc.stop_response(ws).await; }\n",
        "```\n\n",
        "```mermaid\n",
        "flowchart LR\n",
        "    A[用户发送消息] --> B[本地 Peer Core]\n",
        "    B --> C[离线沙箱渲染]\n",
        "    B --> D[高优控制停止]\n",
        "```"
    );

    let global_conversation = ConversationThreadState {
        logical_conversation_id: format!("bot:{global_ws}"),
        source_version: Some("v2-0942".to_owned()),
        delta_cursor: None,
        has_older: true,
        next_before: Some("msg-000".to_owned()),
        active_runtime: Some(RuntimeBinding {
            kind: "peer".to_owned(),
            instance_id: Some("local:peer".to_owned()),
            model: Some("claude-sonnet-4-6".to_owned()),
            effort: Some("high".to_owned()),
            acp_product_id: None,
        }),
        needs_you_banner: Some(NeedsYouBanner {
            matter_id: "matter-w1-02".to_owned(),
            action_id: "gate-w2-01".to_owned(),
            summary: "发版前是否启用离线流程图双键缓存 · 等你拍板".to_owned(),
            focus_decision: true,
        }),
        loaded: true,
        draft_quote: Some(QuoteReference {
            message_id: "msg-bot-short".to_owned(),
            sender_name: "Peer".to_owned(),
            excerpt: "收到，马上核对双主题色阶与沙箱安全矩阵。".to_owned(),
        }),
        draft_attachments: vec![ComposerAttachmentPayload {
            id: "att-w2-spec".to_owned(),
            name: "sandbox-audit.json".to_owned(),
            mime_type: "application/json".to_owned(),
            size_bytes: 18_432,
            kind: AttachmentKind::File,
            local_path: None,
            data_url: None,
        }],
        live_turn: None,
        messages: vec![
            ConversationMessage {
                id: "msg-user-1".to_owned(),
                turn_id: Some("turn-01".to_owned()),
                input_id: Some("inp-01".to_owned()),
                role: ConversationRole::User,
                content: "请核验对话流增量渲染、数学公式、离线流程图以及拍板卡片。".to_owned(),
                timestamp_label: "09:36".to_owned(),
                time_divider: Some("今天 09:36".to_owned()),
                quote: None,
                attachments: Vec::new(),
                delivery_state: DeliveryReceiptState::Replied,
                quiet_steps: Vec::new(),
                quiet_elapsed_label: None,
                cards: Vec::new(),
                streaming: false,
                runtime_kind: None,
                runtime_manifest_id: None,
                reply_to: Vec::new(),
            },
            ConversationMessage {
                id: "msg-bot-short".to_owned(),
                turn_id: Some("turn-01".to_owned()),
                input_id: None,
                role: ConversationRole::Assistant,
                content: "收到，马上核对双主题色阶与沙箱安全矩阵。".to_owned(),
                timestamp_label: "09:36".to_owned(),
                time_divider: None,
                quote: None,
                attachments: Vec::new(),
                delivery_state: DeliveryReceiptState::Replied,
                quiet_steps: Vec::new(),
                quiet_elapsed_label: None,
                cards: Vec::new(),
                streaming: false,
                runtime_kind: Some("peer".to_owned()),
                runtime_manifest_id: None,
                reply_to: vec!["msg-user-1".to_owned()],
            },
            ConversationMessage {
                id: "msg-user-2".to_owned(),
                turn_id: Some("turn-02".to_owned()),
                input_id: Some("inp-02".to_owned()),
                role: ConversationRole::User,
                content:
                    "把公式、Rust 高优停止代码和离线流程图一并展示出来，顺便给出缓存策略选项。"
                        .to_owned(),
                timestamp_label: "09:40".to_owned(),
                time_divider: None,
                quote: Some(QuoteReference {
                    message_id: "msg-bot-short".to_owned(),
                    sender_name: "Peer".to_owned(),
                    excerpt: "收到，马上核对双主题色阶与沙箱安全矩阵。".to_owned(),
                }),
                attachments: Vec::new(),
                delivery_state: DeliveryReceiptState::Replied,
                quiet_steps: Vec::new(),
                quiet_elapsed_label: None,
                cards: Vec::new(),
                streaming: false,
                runtime_kind: None,
                runtime_manifest_id: None,
                reply_to: Vec::new(),
            },
            ConversationMessage {
                id: "msg-bot-rich".to_owned(),
                turn_id: Some("turn-02".to_owned()),
                input_id: None,
                role: ConversationRole::Assistant,
                content: rich_markdown.to_owned(),
                timestamp_label: "09:42".to_owned(),
                time_divider: None,
                quote: None,
                attachments: Vec::new(),
                delivery_state: DeliveryReceiptState::Replied,
                quiet_steps: vec![
                    QuietStepItem {
                        id: "qs-1".to_owned(),
                        tool_name: "读取工作区基线".to_owned(),
                        args_summary: "project.git.overview (Peer-Agent)".to_owned(),
                        result_summary: "2 个托管工作树 · 基线 v0.2.0-rc1-train".to_owned(),
                        status: QuietStepStatus::Done,
                        duration_ms: Some(42),
                    },
                    QuietStepItem {
                        id: "qs-2".to_owned(),
                        tool_name: "校验离线沙箱边界".to_owned(),
                        args_summary: "CSP nonce + incognito + 512 KB 预算".to_owned(),
                        result_summary: "8/8 攻击向量全部拦截".to_owned(),
                        status: QuietStepStatus::Done,
                        duration_ms: Some(118),
                    },
                    QuietStepItem {
                        id: "qs-3".to_owned(),
                        tool_name: "核验虚拟列表增量更新".to_owned(),
                        args_summary: "10,000 条消息滚动窗口".to_owned(),
                        result_summary: "单条追加 O(1) 有界重绘".to_owned(),
                        status: QuietStepStatus::Done,
                        duration_ms: Some(86),
                    },
                ],
                quiet_elapsed_label: Some("0.2s".to_owned()),
                cards: vec![ConversationCard::DecisionGate(DecisionGateCardModel {
                    gate_id: "gate-w2-01".to_owned(),
                    matter_id: "matter-w1-02".to_owned(),
                    question_id: "q-cache-mode".to_owned(),
                    prompt: "离线流程图与 HTML 预览沙箱应采用哪一种缓存与恢复策略？".to_owned(),
                    context_md: None,
                    options: vec![
                        DecisionGateOption {
                            id: "opt-dual-key".to_owned(),
                            label: "启用内容哈希 + 主题双键缓存，浮层展开时平滑挂起".to_owned(),
                            recommended: true,
                        },
                        DecisionGateOption {
                            id: "opt-source-only".to_owned(),
                            label: "仅默认展示源码块，点击后再按需装载沙箱".to_owned(),
                            recommended: false,
                        },
                    ],
                    allow_free_text: true,
                    status: DecisionGateStatus::Open,
                    answered_summary: None,
                    answered_time: None,
                })],
                streaming: false,
                runtime_kind: Some("peer".to_owned()),
                runtime_manifest_id: None,
                reply_to: vec!["msg-user-2".to_owned()],
            },
        ],
    };

    snapshot
        .conversations
        .insert(global_ws.clone(), global_conversation);

    // Rich multi-Bot group chat transcript for `grp-v020-train`.
    snapshot.group_threads.insert(
        "grp-v020-train".to_owned(),
        GroupThreadState {
            loaded: true,
            latest_seq: 6,
            has_older: false,
            next_before_cursor: None,
            active_turn_id: None,
            streaming_bot_ids: Vec::new(),
            events: vec![
                GroupChatEventItem {
                    group_id: "grp-v020-train".to_owned(),
                    seq: 1,
                    event_id: "gev-1".to_owned(),
                    turn_id: Some("gturn-1".to_owned()),
                    author_kind: GroupEventAuthorKind::User,
                    author_bot_id: None,
                    message_id: Some("gmsg-1".to_owned()),
                    at: "09:30".to_owned(),
                    kind: GroupEventKind::UserInput,
                    text: "@Peer Core 架构师 @视觉巡检师 请分别确认高优停止控制车道和深浅色气泡宽度。".to_owned(),
                    mentions: vec![
                        GroupMentionSpan {
                            bot_id: "ws-peer-agent".to_owned(),
                            start: 0,
                            end: 14,
                        },
                        GroupMentionSpan {
                            bot_id: "ws-frost-design".to_owned(),
                            start: 15,
                            end: 21,
                        },
                    ],
                    streaming: false,
                },
                GroupChatEventItem {
                    group_id: "grp-v020-train".to_owned(),
                    seq: 2,
                    event_id: "gev-2".to_owned(),
                    turn_id: Some("gturn-1".to_owned()),
                    author_kind: GroupEventAuthorKind::Bot,
                    author_bot_id: Some("ws-peer-agent".to_owned()),
                    message_id: Some("gmsg-2".to_owned()),
                    at: "09:31".to_owned(),
                    kind: GroupEventKind::BotMessage,
                    text: "已核对完毕：`project.bot.stopResponse` 与 `group.chat.cancel` 均走高优控制车道，大包阻塞时也能毫秒级中断。".to_owned(),
                    mentions: Vec::new(),
                    streaming: false,
                },
                GroupChatEventItem {
                    group_id: "grp-v020-train".to_owned(),
                    seq: 3,
                    event_id: "gev-3".to_owned(),
                    turn_id: Some("gturn-1".to_owned()),
                    author_kind: GroupEventAuthorKind::Bot,
                    author_bot_id: Some("ws-frost-design".to_owned()),
                    message_id: Some("gmsg-3".to_owned()),
                    at: "09:32".to_owned(),
                    kind: GroupEventKind::BotMessage,
                    text: "短回复已按内容自然收缩，长回复与代码块最大铺满 100%，所有焦点环保持中性石墨/柔白。".to_owned(),
                    mentions: Vec::new(),
                    streaming: false,
                },
                GroupChatEventItem {
                    group_id: "grp-v020-train".to_owned(),
                    seq: 4,
                    event_id: "gev-4".to_owned(),
                    turn_id: Some("gturn-1".to_owned()),
                    author_kind: GroupEventAuthorKind::Bot,
                    author_bot_id: Some(global_ws),
                    message_id: Some("gmsg-4".to_owned()),
                    at: "09:33".to_owned(),
                    kind: GroupEventKind::BotMessage,
                    text: "收到，所有结论已沉淀至右侧工作现场。接下来可以在下方输入 `@` 随时呼唤任意成员接力。".to_owned(),
                    mentions: Vec::new(),
                    streaming: false,
                },
            ],
        },
    );
}

async fn hydrate_matter_detail(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    workspace_id: &str,
    matter_id: &str,
) {
    let req = MatterGetRequest {
        workspace_id: workspace_id.to_owned(),
        matter_id: matter_id.to_owned(),
        after_seq: None,
        activity_limit: 50,
        run_limit: 20,
    };
    if let Ok(Some(mut detail)) = rpc.matter_get(&req).await {
        if let Some(ref spec_art) = detail.spec_artifact
            && let Ok(spec_text) = rpc
                .matter_read_artifact(&MatterReadArtifactRequest {
                    workspace_id: workspace_id.to_owned(),
                    matter_id: matter_id.to_owned(),
                    relative_path: spec_art.relative_path.clone(),
                    offset: 0,
                    max_bytes: 65_536,
                })
                .await
            && !spec_text.is_empty()
        {
            detail.spec_markdown = spec_text;
        }
        if let Some(ref rep_art) = detail.report_artifact
            && let Ok(rep_text) = rpc
                .matter_read_artifact(&MatterReadArtifactRequest {
                    workspace_id: workspace_id.to_owned(),
                    matter_id: matter_id.to_owned(),
                    relative_path: rep_art.relative_path.clone(),
                    offset: 0,
                    max_bytes: 65_536,
                })
                .await
            && !rep_text.is_empty()
        {
            detail.report_markdown = rep_text;
        }
        if let Ok(preview) = rpc.matter_close_preview(workspace_id, matter_id).await
            && preview.ok
        {
            detail.closing_blockers = preview.closing_blockers;
        }
        let key = detail.matter_id.clone();
        bridge.update_snapshot(|s| {
            s.matter_details.insert(key, detail);
        });
    }
}

async fn handle_open_workspace_file_rpc(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    workspace_id: &str,
    requested_path: &str,
    confirm: bool,
) {
    let snap = bridge.snapshot();
    let ws_root = snap
        .workbench_workspaces
        .get(workspace_id)
        .map(|w| w.workspace_root.clone())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            snap.bots
                .iter()
                .find(|b| b.workspace_id == workspace_id)
                .map(|b| b.path.clone())
        })
        .unwrap_or_default();
    let mut token = None;
    let resolved_target = if PathBuf::from(requested_path).is_absolute() || ws_root.is_empty() {
        requested_path.to_owned()
    } else {
        format!(
            "{}/{}",
            ws_root.trim_end_matches(['/', '\\']),
            requested_path.trim_start_matches(['/', '\\'])
        )
    };

    if !ws_root.is_empty() && PathBuf::from(&ws_root).is_absolute() {
        match evaluate_external_gate(&ws_root, &resolved_target, &[]) {
            ExternalGateDecision::RequiresConfirmation { canonical_path } => {
                let conversation = snap
                    .conversations
                    .get(workspace_id)
                    .map(|c| c.logical_conversation_id.as_str())
                    .unwrap_or_default();
                let challenge = snap
                    .workbench_workspaces
                    .get(workspace_id)
                    .and_then(|w| w.pending_external_gate.as_ref())
                    .filter(|g| confirm && g.canonical_path == canonical_path)
                    .and_then(|g| g.challenge.as_deref());
                let result = rpc
                    .file_request_preview(workspace_id, conversation, &canonical_path, challenge)
                    .await
                    .unwrap_or_default();
                if !confirm {
                    bridge.update_snapshot(|s| {
                        s.workbench_workspaces
                            .entry(workspace_id.into())
                            .or_default()
                            .pending_external_gate = Some(ExternalPreviewRequest {
                            workspace_id: workspace_id.into(),
                            workspace_root: ws_root.clone(),
                            requested_path: requested_path.into(),
                            canonical_path,
                            challenge: result["challenge"].as_str().map(String::from),
                            approved_token: None,
                            approved: false,
                        })
                    });
                    return;
                }
                token = result["token"].as_str().map(String::from);
                if token.is_none() {
                    bridge.update_snapshot(|s| {
                        s.command_error = Some("预览未获授权 / Preview not authorized".into())
                    });
                    return;
                }
            }
            ExternalGateDecision::RejectedInvalidPath => return,
            ExternalGateDecision::Allowed { .. } => {}
        }
    }
    let Some(read) = rpc
        .document(workspace_id, requested_path, token.as_deref())
        .await
    else {
        bridge
            .update_snapshot(|s| s.command_error = Some("文件无法读取 / File unavailable".into()));
        return;
    };
    let content = read["content"].as_str().unwrap_or_default().to_owned();
    let version = read["observation"]["contentVersion"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let is_external = token.is_some() || read["truncated"] == true || version.is_empty();
    let diff_patch = if !is_external && !ws_root.is_empty() {
        rpc.git_diff(&ws_root, Some(requested_path), Some("working"))
            .await
            .unwrap_or_default()
    } else {
        String::new()
    };
    let display_name = requested_path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(requested_path)
        .to_owned();
    let lang = detect_language_from_path(requested_path).to_owned();
    let is_markdown = lang == "markdown";
    let ws = workspace_id.to_owned();

    bridge.update_snapshot(|s| {
        let wb = s.workbench_workspaces.entry(ws).or_default();
        wb.pending_external_gate = None;
        wb.active_document = Some(WorkbenchDocumentState {
            path: requested_path.to_owned(),
            display_name,
            language: lang,
            content,
            base_version: version,
            is_markdown,
            is_external_readonly: is_external,
            diff_patch,
        });
    });
}

/// Immediately records local force-close state while preserving all active closing blockers.
pub fn apply_local_force_close(
    snapshot: &mut RuntimeSnapshot,
    matter_id: &str,
    force_reason: &str,
    extra_blockers: &[MatterClosingBlocker],
) {
    if let Some(detail) = snapshot.matter_details.get_mut(matter_id) {
        let mut kept = detail.closing_blockers.clone();
        for b in extra_blockers {
            if !kept.contains(b) {
                kept.push(b.clone());
            }
        }
        detail.status = "cancelled".to_owned();
        detail.lifecycle_state = "cancelled".to_owned();
        detail.cancel_reason = Some(force_reason.to_owned());
        detail.forced_close_blockers = kept.clone();
        detail.can_reopen = true;
        let next_seq = detail.latest_seq + 1;
        detail.latest_seq = next_seq;
        detail.activities.push(MatterCollaborationEvent {
            seq: next_seq,
            activity_id: format!("act-force-{next_seq}"),
            kind: "matter_force_closed".to_owned(),
            actor_label: "你".to_owned(),
            body: force_reason.to_owned(),
            created_at: current_hhmm(),
            evidence_refs: Vec::new(),
            closing_blockers: kept,
        });
    }
}

/// Immediately updates local Matter worktree integration state after `merge` / `resolve_conflicts`.
pub fn apply_local_worktree_resolution(
    snapshot: &mut RuntimeSnapshot,
    matter_id: &str,
    action: &str,
) {
    if let Some(detail) = snapshot.matter_details.get_mut(matter_id) {
        if action == "resolve_conflicts" {
            if let Some(wt) = detail.worktree_facts.as_mut() {
                wt.has_conflicts = false;
                wt.conflict_files.clear();
            }
        } else if action == "merge" || action == "accept" {
            if let Some(wt) = detail.worktree_facts.as_mut() {
                wt.has_conflicts = false;
                wt.conflict_files.clear();
                wt.dirty_count = 0;
                wt.untracked_count = 0;
                wt.ahead_commits = 0;
            }
            if let Some(del) = detail.delivery.as_mut() {
                del.accepted = true;
                del.integrated = true;
            }
            detail.status = "delivered".to_owned();
            detail.lifecycle_state = "done".to_owned();
            detail.can_reopen = true;
        }
    }
}

/// Opens a ResourceEdit draft from the workspace's active document.
pub fn apply_local_start_edit_draft(snapshot: &mut RuntimeSnapshot, workspace_id: &str) {
    if let Some(wb) = snapshot.workbench_workspaces.get_mut(workspace_id)
        && let Some(ref doc) = wb.active_document
    {
        wb.edit_draft = Some(ResourceEditDraftState::open(
            format!("draft-{}", doc.display_name),
            workspace_id,
            &doc.path,
            &doc.base_version,
            &doc.content,
        ));
    }
}

/// Injects structured selection feedback directly into the active Bot conversation Composer quote.
pub fn apply_local_selection_feedback(
    snapshot: &mut RuntimeSnapshot,
    workspace_id: &str,
    feedback: &SelectionFeedbackItem,
) {
    let conv = snapshot
        .conversations
        .entry(workspace_id.to_owned())
        .or_default();
    conv.draft_quote = Some(QuoteReference {
        message_id: format!(
            "ref:{}:{}-{}",
            feedback.file_path, feedback.start_line, feedback.end_line
        ),
        sender_name: feedback.source_label.clone(),
        excerpt: feedback.format_quote_excerpt(),
    });
}

/// Builds a rich Wave 3 verification dataset covering:
/// - Right-column `MatterDetailView` three-zone single-focus (breadcrumb, merge-ready DeliveryReview hero,
///   `spec.md`/`report.md` dossier, clickable evidence refs, 2 parallel runs, collaboration log, PR wait link);
/// - Full Workbench & `NativeResourceWindow` (multi-tab strip, collapsible file tree with Git micro-badges,
///   line-numbered virtualized `DiffView` with calm Paper/Obsidian semantic colors, active `引用反馈` capsule,
///   versioned Pages with revision history, and native OpenUI result with cleanup receipt).
pub fn apply_wave3_verification_fixture(snapshot: &mut RuntimeSnapshot) {
    apply_wave2_verification_fixture(snapshot);

    let global_ws = snapshot
        .bots
        .iter()
        .find(|b| b.is_global())
        .map(|b| b.workspace_id.clone())
        .unwrap_or_else(|| "__global__".to_owned());

    let matter_id = "matter-w3-593".to_owned();

    // Put #593 at the top of active projection items so roster & work panel align seamlessly.
    if let Some(proj) = snapshot.projections.get_mut(&global_ws) {
        proj.items.insert(
            0,
            MatterProjectionItem {
                matter_id: matter_id.clone(),
                number: Some(593),
                title: "右栏任务书详情、工作台对比视图与独立资源窗".to_owned(),
                display: Some(LocalizedText::new(
                    "右栏任务书详情、工作台对比视图与独立资源窗",
                    "Matter detail view, workbench DiffView & independent resource window",
                )),
                presentation: Some(MatterPresentationV1 {
                    phase: MatterPresentationPhase::NeedsUser,
                    tone: MatterPresentationTone::Good,
                    badge_label: LocalizedText::new("待合回验收", "Ready to merge"),
                    detail_line: Some(LocalizedText::new(
                        "2 笔提交在隔离工作树中已核验通过，可直接查看差异并合回",
                        "2 verified commits in isolated worktree ready to merge",
                    )),
                    duration_ms: Some(420_000),
                }),
                updated_at: Some("10:18".to_owned()),
                elapsed_label: Some("7m".to_owned()),
                archived: false,
            },
        );
    }

    let detail = MatterDetailSnapshot {
        workspace_id: global_ws.clone(),
        matter_id: matter_id.clone(),
        number: 593,
        title: "右栏任务书详情、工作台对比视图与独立资源窗".to_owned(),
        goal: "补齐右栏三区单焦点任务书详情、7 类工作台标签、虚拟化大补丁 Diff 与独立多开资源窗。"
            .to_owned(),
        done_means: vec![
            "单焦点主卡槽严格互斥，任意时刻仅展示 1 张高优行动卡".to_owned(),
            "5,000 行大补丁 DiffView 保持 O(1) 窗口化滚动与高可读低饱和配色".to_owned(),
            "工作区外路径只读门禁与外部编辑器零 Shell 拼接唤起全绿".to_owned(),
        ],
        status: "active".to_owned(),
        lifecycle_state: "review".to_owned(),
        revision: 6,
        brief_revision: 2,
        latest_seq: 14,
        presentation: Some(MatterPresentationV1 {
            phase: MatterPresentationPhase::NeedsUser,
            tone: MatterPresentationTone::Good,
            badge_label: LocalizedText::new("候选交付就绪", "Delivery ready"),
            detail_line: Some(LocalizedText::new(
                "隔离工作树干净，4/4 自动核验全部通过",
                "Isolated worktree clean; 4/4 checks verified",
            )),
            duration_ms: Some(420_000),
        }),
        open_gate: None,
        last_answered_gate: None,
        spec_artifact: Some(MatterArtifactMeta {
            relative_path: "spec.md".to_owned(),
            bytes: 2840,
            sha256: Some("sha256:7052f55b33bb82d9".to_owned()),
            updated_at: Some("10:02".to_owned()),
        }),
        report_artifact: Some(MatterArtifactMeta {
            relative_path: "report.md".to_owned(),
            bytes: 4120,
            sha256: Some("sha256:4683120930602e06".to_owned()),
            updated_at: Some("10:18".to_owned()),
        }),
        spec_markdown: concat!(
            "### 目标范围\n\n",
            "- 三区单焦点任务书视图（面包屑 / 唯一高优行动卡 / 档案与并行运行）\n",
            "- 原生虚拟化 `DiffView` 支持统一与分栏视图及行级划词反馈\n",
            "- 独立多开资源窗共享进程内 `LocalCoreClient`，关窗不中断后台任务"
        )
        .to_owned(),
        report_markdown: concat!(
            "已完成核心实现与三端自检：\n\n",
            "- `focus_slot.rs` 覆盖 5 级单焦点优先级互斥矩阵\n",
            "- `diff_view.rs` 在 **5,000 行补丁**下保持 O(1) 有界 `list_binds`\n",
            "- `editors.rs` 全量采用直接参数数组唤起，彻底消除命令注入"
        )
        .to_owned(),
        diff_summary: Some(MatterDiffSummary {
            diff_status: "ready".to_owned(),
            files_changed: 8,
            insertions: 184,
            deletions: 42,
            base_ref: Some("PeerAgent/v0.2.0-rc1-train".to_owned()),
            head_sha: Some("9c4e21af08b7".to_owned()),
        }),
        worktree_facts: Some(MatterWorktreeFacts {
            worktree_id: Some("wt-593-wave3".to_owned()),
            worktree_path: Some("/Users/workspace/Peer-Agent/.worktrees/wave3-matter".to_owned()),
            branch: Some("feat/v020-wave3-matter-workbench-resource-window".to_owned()),
            base_ref: Some("PeerAgent/v0.2.0-rc1-train".to_owned()),
            base_sha: Some("7052f55b33bb82d9217d152b58e657da1f76b184".to_owned()),
            head_sha: Some("9c4e21af08b73e11".to_owned()),
            dirty_count: 0,
            untracked_count: 0,
            ahead_commits: 2,
            conflict_files: Vec::new(),
            has_conflicts: false,
        }),
        delivery: Some(MatterDeliveryCandidate {
            review_id: Some("rev-593-01".to_owned()),
            status: "ready".to_owned(),
            summary: "全部单测、静态规范与对比度门禁已通过，可一键合回目标分支。".to_owned(),
            verified_count: 4,
            total_checks: 4,
            waived_count: 0,
            accepted: false,
            integrated: false,
            evidence_refs: vec![
                "apps/desktop-nsh/src/ui/matter/focus_slot.rs".to_owned(),
                "apps/desktop-nsh/src/ui/workbench/diff_view.rs".to_owned(),
                "apps/desktop-nsh/src/platform/editors.rs".to_owned(),
            ],
            report_path: Some("report.md".to_owned()),
        }),
        runs: vec![
            MatterRunItem {
                run_id: "run-593-write".to_owned(),
                session_id: "sess-593-write".to_owned(),
                follow_up_epoch: 1,
                role_label: "隔离工作树主实现".to_owned(),
                executor_kind: "codex".to_owned(),
                manifest_id: None,
                model: Some("gpt-5.4".to_owned()),
                state: "done".to_owned(),
                host_status: Some("done".to_owned()),
                is_read_only: false,
                worktree_path: Some(
                    "/Users/workspace/Peer-Agent/.worktrees/wave3-matter".to_owned(),
                ),
                base_sha: Some("7052f55b33bb82d9217d152b58e657da1f76b184".to_owned()),
                summary: "实现三区单焦点详情、虚拟化 DiffView 与独立多开资源窗。".to_owned(),
                report_path: Some("runs/sess-593-write/report.md".to_owned()),
                changed_files: vec![
                    "apps/desktop-nsh/src/ui/matter/focus_slot.rs".to_owned(),
                    "apps/desktop-nsh/src/ui/workbench/diff_view.rs".to_owned(),
                    "apps/desktop-nsh/src/ui/resource_window.rs".to_owned(),
                    "apps/desktop-nsh/src/platform/editors.rs".to_owned(),
                ],
                steps: vec![
                    QuietStepItem {
                        id: "st-1".to_owned(),
                        tool_name: "核验 Core RPC 契约".to_owned(),
                        args_summary: "project.matter.* / fs.* / page.* / resource_edit.*"
                            .to_owned(),
                        result_summary: "全部注册方法与字段对齐".to_owned(),
                        status: QuietStepStatus::Done,
                        duration_ms: Some(120),
                    },
                    QuietStepItem {
                        id: "st-2".to_owned(),
                        tool_name: "运行 5,000 行 Diff 性能断言".to_owned(),
                        args_summary: "Headless::work_counts()".to_owned(),
                        result_summary: "O(1) 窗口绑定稳定通过".to_owned(),
                        status: QuietStepStatus::Done,
                        duration_ms: Some(240),
                    },
                ],
                finalization_kind: Some("completed".to_owned()),
                failure_code: None,
                failure_message: None,
                diagnostic_id: None,
                elapsed_label: Some("5m 12s".to_owned()),
            },
            MatterRunItem {
                run_id: "run-593-audit".to_owned(),
                session_id: "sess-593-audit".to_owned(),
                follow_up_epoch: 1,
                role_label: "三端安全与对比度巡检".to_owned(),
                executor_kind: "claude_code".to_owned(),
                manifest_id: None,
                model: Some("claude-sonnet-4-6".to_owned()),
                state: "done".to_owned(),
                host_status: Some("done".to_owned()),
                is_read_only: true,
                worktree_path: None,
                base_sha: Some("7052f55b33bb82d9217d152b58e657da1f76b184".to_owned()),
                summary: "核验深浅双主题 Diff 对比度 >= 4.5:1，外部编辑器命令零 Shell 拼接。"
                    .to_owned(),
                report_path: None,
                changed_files: Vec::new(),
                steps: Vec::new(),
                finalization_kind: Some("completed".to_owned()),
                failure_code: None,
                failure_message: None,
                diagnostic_id: None,
                elapsed_label: Some("1m 48s".to_owned()),
            },
        ],
        activities: vec![
            MatterCollaborationEvent {
                seq: 12,
                activity_id: "act-593-12".to_owned(),
                kind: "decision_answered".to_owned(),
                actor_label: "你".to_owned(),
                body: "确认工作台预览保持单面板按需挂载，不复刻多标签浏览器。".to_owned(),
                created_at: "10:05".to_owned(),
                evidence_refs: Vec::new(),
                closing_blockers: Vec::new(),
            },
            MatterCollaborationEvent {
                seq: 14,
                activity_id: "act-593-14".to_owned(),
                kind: "delivered".to_owned(),
                actor_label: "Peer".to_owned(),
                body: "候选交付已完成全部 4 项门禁核验，工作树干净待合回。".to_owned(),
                created_at: "10:18".to_owned(),
                evidence_refs: vec![
                    "apps/desktop-nsh/src/ui/workbench/diff_view.rs".to_owned(),
                    "apps/desktop-nsh/src/platform/editors.rs".to_owned(),
                ],
                closing_blockers: Vec::new(),
            },
        ],
        has_more_activities: false,
        next_activity_seq: None,
        wait_links: vec![
            MatterWaitLinkItem {
                wait_id: "wait-pr-593".to_owned(),
                kind: MatterWaitKind::Pr,
                label: "Draft PR · 纯 Rust 右栏与工作台".to_owned(),
                state: MatterWaitState::Armed,
                url: Some("https://github.com/ly-ccx/Peer-Agent/pull/812".to_owned()),
                deadline_at: Some("待审阅合入".to_owned()),
            },
            MatterWaitLinkItem {
                wait_id: "wait-ci-593".to_owned(),
                kind: MatterWaitKind::WorkflowRun,
                label: "三端构建与视觉对比度门禁".to_owned(),
                state: MatterWaitState::Fired,
                url: Some("https://github.com/ly-ccx/Peer-Agent/actions/runs/904218".to_owned()),
                deadline_at: None,
            },
        ],
        closing_blockers: Vec::new(),
        evidence_refs: vec![
            "apps/desktop-nsh/src/ui/matter/focus_slot.rs".to_owned(),
            "apps/desktop-nsh/src/ui/workbench/diff_view.rs".to_owned(),
            "apps/desktop-nsh/src/platform/editors.rs".to_owned(),
        ],
        failure_card: None,
        finalization_retryable: false,
        can_reopen: false,
        cancel_reason: None,
        forced_close_blockers: Vec::new(),
    };

    snapshot.matter_details.insert(matter_id.clone(), detail);

    let sample_diff = concat!(
        "diff --git a/apps/desktop-nsh/src/ui/workbench/diff_view.rs b/apps/desktop-nsh/src/ui/workbench/diff_view.rs\n",
        "--- a/apps/desktop-nsh/src/ui/workbench/diff_view.rs\n",
        "+++ b/apps/desktop-nsh/src/ui/workbench/diff_view.rs\n",
        "@@ -42,14 +42,22 @@ pub fn virtualized_diff_view(\n",
        "     let parsed = computed(move || parse_unified_diff(&patch.get()));\n",
        "     let split_rows = computed(move || build_split_rows(&parsed.with(|d| d.rows.clone())));\n",
        "-    let body = render_naive_column(&parsed.get().rows);\n",
        "+    // Windowed O(1) virtualized list bounds work_counts even on 5,000+ line patches.\n",
        "+    let body = dynamic(move || match mode.get() {\n",
        "+        DiffDisplayMode::Unified => unified_virtual_list(theme, parsed, selected_range),\n",
        "+        DiffDisplayMode::Split => split_virtual_list(theme, split_rows, selected_range),\n",
        "+    });\n",
        " \n",
        "     view()\n",
        "         .flex_1()\n",
        "         .min_h_0()\n",
        "         .w_full()\n",
        "         .flex_col()\n",
        "-        .gap(px(12.0))\n",
        "+        .gap(px(6.0))\n",
        "         .child(header_bar)\n",
        "         .child(body)\n",
        " }\n",
        "@@ -118,9 +126,14 @@ fn render_unified_row(\n",
        "     let (row_bg, gutter_bg, fg, marker) = match row.kind {\n",
        "-        DiffLineKind::Added => (p.state_success_soft, p.paper_sunken, p.state_success, \"+\"),\n",
        "-        DiffLineKind::Removed => (p.state_danger_soft, p.paper_sunken, p.state_danger, \"-\"),\n",
        "+        // Restrained Paper/Obsidian semantic diff palette (WCAG AA >= 4.5:1 verified).\n",
        "+        DiffLineKind::Added => (p.diff_add_bg, p.diff_add_gutter, p.diff_add_fg, \"+\"),\n",
        "+        DiffLineKind::Removed => (p.diff_del_bg, p.diff_del_gutter, p.diff_del_fg, \"-\"),\n",
        "         _ => (p.paper_base, p.paper_sunken, p.graphite_base, \" \"),\n",
        "     };\n",
        "+    let effective_bg = if is_selected { p.diff_select_bg } else { row_bg };\n",
        "     let old_txt = row.old_line.map(|n| format!(\"{n:>4}\")).unwrap_or_default();\n",
        "     let new_txt = row.new_line.map(|n| format!(\"{n:>4}\")).unwrap_or_default();\n",
        "     view().w_full().min_h(px(21.0)).bg(effective_bg)\n",
        "diff --git a/apps/desktop-nsh/src/platform/editors.rs b/apps/desktop-nsh/src/platform/editors.rs\n",
        "--- a/apps/desktop-nsh/src/platform/editors.rs\n",
        "+++ b/apps/desktop-nsh/src/platform/editors.rs\n",
        "@@ -95,6 +95,12 @@ pub fn plan_reveal_in_file_manager(\n",
        "     let valid = validate_target_path(target_path, platform)?;\n",
        "+    // Direct argv execution without shell interpolation on all three desktop platforms.\n",
        "     let spec = match platform {\n",
        "         EditorPlatform::MacOs => LaunchCommandSpec {\n",
        "             program: \"/usr/bin/open\".to_owned(),\n",
        "             args: vec![\"-R\".to_owned(), valid],\n",
        "         },\n",
        "+        EditorPlatform::Windows => LaunchCommandSpec {\n",
        "+            program: \"explorer.exe\".to_owned(),\n",
        "+            args: vec![format!(\"/select,{valid}\")],\n",
        "+        },\n",
        "         EditorPlatform::Linux => LaunchCommandSpec {\n",
        "             program: \"xdg-open\".to_owned(),\n",
        "             args: vec![resolve_parent_dir(&valid, is_dir, platform)],\n",
        "         },\n",
        "     };\n",
    );

    let sample_source = concat!(
        "//! Native Virtualized DiffView built on nsh_core::element::list.\n\n",
        "pub fn virtualized_diff_view(theme: Signal<FrostTheme>, patch: Signal<String>) -> View {\n",
        "    let parsed = computed(move || parse_unified_diff(&patch.get()));\n",
        "    view().flex_1().child(unified_virtual_list(theme, parsed))\n",
        "}\n"
    );

    let ws_state = WorkbenchWorkspaceState {
        workspace_root: "/Users/workspace/Peer-Agent".to_owned(),
        plan_title: "任务书 #593 执行计划".to_owned(),
        plan_goal: "交付右栏三区单焦点详情、全量工作台标签与独立多开资源窗。".to_owned(),
        plan_items: vec![
            WorkbenchPlanItem {
                id: "p-1".to_owned(),
                title: "类型化 Matter 与 Workbench Core RPC 门面".to_owned(),
                done: true,
                verification_note: Some("对齐 peer-core-rpc 注册方法与增量刷新".to_owned()),
            },
            WorkbenchPlanItem {
                id: "p-2".to_owned(),
                title: "三区单焦点 MatterDetailView 与 TaskWorkspaceView".to_owned(),
                done: true,
                verification_note: Some("5 级优先级互斥矩阵单测全绿".to_owned()),
            },
            WorkbenchPlanItem {
                id: "p-3".to_owned(),
                title: "全量 7 类工作台标签、虚拟化 DiffView 与资源编辑连续性".to_owned(),
                done: true,
                verification_note: Some("5,000 行补丁 O(1) 绑定与基线冲突拦截已核验".to_owned()),
            },
            WorkbenchPlanItem {
                id: "p-4".to_owned(),
                title: "独立多开 NativeResourceWindow 与跨平台编辑器安全唤起".to_owned(),
                done: true,
                verification_note: Some("零 Shell 拼接与关窗不退后台已通过验证".to_owned()),
            },
        ],
        dir_entries: vec![
            FsDirEntry {
                name: "apps".to_owned(),
                is_dir: true,
                abs_path: "/Users/workspace/Peer-Agent/apps".to_owned(),
                rel_path: "apps".to_owned(),
                depth: 0,
                git_status: None,
            },
            FsDirEntry {
                name: "desktop-nsh".to_owned(),
                is_dir: true,
                abs_path: "/Users/workspace/Peer-Agent/apps/desktop-nsh".to_owned(),
                rel_path: "apps/desktop-nsh".to_owned(),
                depth: 1,
                git_status: None,
            },
            FsDirEntry {
                name: "matter".to_owned(),
                is_dir: true,
                abs_path: "/Users/workspace/Peer-Agent/apps/desktop-nsh/src/ui/matter".to_owned(),
                rel_path: "apps/desktop-nsh/src/ui/matter".to_owned(),
                depth: 2,
                git_status: None,
            },
            FsDirEntry {
                name: "focus_slot.rs".to_owned(),
                is_dir: false,
                abs_path: "/Users/workspace/Peer-Agent/apps/desktop-nsh/src/ui/matter/focus_slot.rs".to_owned(),
                rel_path: "apps/desktop-nsh/src/ui/matter/focus_slot.rs".to_owned(),
                depth: 3,
                git_status: Some("A".to_owned()),
            },
            FsDirEntry {
                name: "detail_view.rs".to_owned(),
                is_dir: false,
                abs_path: "/Users/workspace/Peer-Agent/apps/desktop-nsh/src/ui/matter/detail_view.rs".to_owned(),
                rel_path: "apps/desktop-nsh/src/ui/matter/detail_view.rs".to_owned(),
                depth: 3,
                git_status: Some("A".to_owned()),
            },
            FsDirEntry {
                name: "workbench".to_owned(),
                is_dir: true,
                abs_path: "/Users/workspace/Peer-Agent/apps/desktop-nsh/src/ui/workbench".to_owned(),
                rel_path: "apps/desktop-nsh/src/ui/workbench".to_owned(),
                depth: 2,
                git_status: None,
            },
            FsDirEntry {
                name: "diff_view.rs".to_owned(),
                is_dir: false,
                abs_path: "/Users/workspace/Peer-Agent/apps/desktop-nsh/src/ui/workbench/diff_view.rs".to_owned(),
                rel_path: "apps/desktop-nsh/src/ui/workbench/diff_view.rs".to_owned(),
                depth: 3,
                git_status: Some("M".to_owned()),
            },
            FsDirEntry {
                name: "external_gate.rs".to_owned(),
                is_dir: false,
                abs_path: "/Users/workspace/Peer-Agent/apps/desktop-nsh/src/ui/workbench/external_gate.rs".to_owned(),
                rel_path: "apps/desktop-nsh/src/ui/workbench/external_gate.rs".to_owned(),
                depth: 3,
                git_status: Some("A".to_owned()),
            },
            FsDirEntry {
                name: "resource_window.rs".to_owned(),
                is_dir: false,
                abs_path: "/Users/workspace/Peer-Agent/apps/desktop-nsh/src/ui/resource_window.rs".to_owned(),
                rel_path: "apps/desktop-nsh/src/ui/resource_window.rs".to_owned(),
                depth: 2,
                git_status: Some("A".to_owned()),
            },
            FsDirEntry {
                name: "editors.rs".to_owned(),
                is_dir: false,
                abs_path: "/Users/workspace/Peer-Agent/apps/desktop-nsh/src/platform/editors.rs".to_owned(),
                rel_path: "apps/desktop-nsh/src/platform/editors.rs".to_owned(),
                depth: 2,
                git_status: Some("A".to_owned()),
            },
        ],
        active_document: Some(WorkbenchDocumentState {
            path: "/Users/workspace/Peer-Agent/apps/desktop-nsh/src/ui/workbench/diff_view.rs".to_owned(),
            display_name: "diff_view.rs".to_owned(),
            language: "rust".to_owned(),
            content: sample_source.to_owned(),
            base_version: "sha256:7052f55b33bb82d9".to_owned(),
            is_markdown: false,
            is_external_readonly: false,
            diff_patch: sample_diff.to_owned(),
        }),
        git_changes: Some(GitChangesSnapshot {
            ok: true,
            repo_name: "Peer-Agent".to_owned(),
            branch: "feat/v020-wave3-matter-workbench-resource-window".to_owned(),
            base_ref: "PeerAgent/v0.2.0-rc1-train".to_owned(),
            base_sha: "7052f55b33bb82d9217d152b58e657da1f76b184".to_owned(),
            head_sha: "9c4e21af08b7".to_owned(),
            files: vec![
                GitChangedFile {
                    path: "apps/desktop-nsh/src/ui/workbench/diff_view.rs".to_owned(),
                    status: "M".to_owned(),
                    insertions: 96,
                    deletions: 18,
                    staged: false,
                },
                GitChangedFile {
                    path: "apps/desktop-nsh/src/ui/matter/focus_slot.rs".to_owned(),
                    status: "A".to_owned(),
                    insertions: 52,
                    deletions: 0,
                    staged: false,
                },
                GitChangedFile {
                    path: "apps/desktop-nsh/src/platform/editors.rs".to_owned(),
                    status: "A".to_owned(),
                    insertions: 36,
                    deletions: 24,
                    staged: false,
                },
            ],
            patch_text: sample_diff.to_owned(),
            pre_merge_ready: true,
        }),
        pages: vec![
            WorkbenchPageSummary {
                id: "page-593-dossier".to_owned(),
                title: "验收报告 · 右栏与工作台".to_owned(),
                format: WorkbenchPageFormat::Markdown,
                revision: 2,
                updated_at: "10:18".to_owned(),
                pinned: true,
                archived: false,
            },
            WorkbenchPageSummary {
                id: "page-593-arch".to_owned(),
                title: "多窗共享连接说明".to_owned(),
                format: WorkbenchPageFormat::Markdown,
                revision: 1,
                updated_at: "09:50".to_owned(),
                pinned: false,
                archived: false,
            },
        ],
        active_page: Some(WorkbenchPageDetail {
            summary: WorkbenchPageSummary {
                id: "page-593-dossier".to_owned(),
                title: "验收报告 · 右栏与工作台".to_owned(),
                format: WorkbenchPageFormat::Markdown,
                revision: 2,
                updated_at: "10:18".to_owned(),
                pinned: true,
                archived: false,
            },
            content: "## 验收结论\n\n- 虚拟化大补丁滚动保持 O(1) 有界重绘\n- 独立多开资源窗与主窗共享进程内连接".to_owned(),
            revisions: vec![
                WorkbenchPageRevision {
                    revision: 1,
                    title: "验收报告 · 初稿".to_owned(),
                    format: WorkbenchPageFormat::Markdown,
                    sha256: "sha256:1111aaaa".to_owned(),
                    updated_at: "09:45".to_owned(),
                    content: "## 验收结论\n\n- 虚拟化大补丁滚动待核验".to_owned(),
                },
                WorkbenchPageRevision {
                    revision: 2,
                    title: "验收报告 · 右栏与工作台".to_owned(),
                    format: WorkbenchPageFormat::Markdown,
                    sha256: "sha256:2222bbbb".to_owned(),
                    updated_at: "10:18".to_owned(),
                    content: "## 验收结论\n\n- 虚拟化大补丁滚动保持 O(1) 有界重绘\n- 独立多开资源窗与主窗共享进程内连接".to_owned(),
                },
            ],
            comparing_revision: None,
        }),
        expanded_canvas: None,
        edit_draft: None,
        openui_results: vec![OpenUiResultState {
            result_id: "oui-593-check".to_owned(),
            title: "合回前自动核验摘要".to_owned(),
            content_version: "sha256:4683120930602e06".to_owned(),
            summary: "所有静态规范、安全边界与对比度门禁已结构化确认。".to_owned(),
            status: "verified".to_owned(),
            fields: vec![
                OpenUiFieldRow {
                    key: "diff_perf".to_owned(),
                    label: "5,000 行 Diff 绑定".to_owned(),
                    value: "O(1) bounded".to_owned(),
                    status_tag: Some("通过".to_owned()),
                },
                OpenUiFieldRow {
                    key: "editor_launch".to_owned(),
                    label: "外部编辑器唤起".to_owned(),
                    value: "direct argv".to_owned(),
                    status_tag: Some("零 Shell".to_owned()),
                },
            ],
            cleanup_receipt: Some("receipt:clean-593".to_owned()),
            cleaned: true,
        }],
        controlled_preview: Some(ControlledPreviewState {
            title: "受控单面板预览".to_owned(),
            html_content: "<section style='padding:12px'><h3>Peer Preview</h3><p>Incognito single-pane preview.</p></section>".to_owned(),
            summary_fallback: "单面板受控预览就绪（incognito · 零宿主全量桥）。".to_owned(),
            mounted: true,
        }),
        pending_external_gate: None,
        approved_external_paths: Vec::new(),
    };

    snapshot
        .workbench_workspaces
        .insert(global_ws.clone(), ws_state.clone());
    snapshot
        .workbench_workspaces
        .insert("ws-peer-agent".to_owned(), ws_state);

    // Pre-seed one rich multi-tab NativeResourceWindow for deterministic Wave 3 workbench captures.
    let mut mgr = ResourceWindowManager::default();
    let wid = mgr.open_window(
        global_ws,
        "Peer 资源工作台 · diff_view.rs",
        ResourceWindowTab {
            id: "tab-diff-view".to_owned(),
            title: "diff_view.rs · 对比".to_owned(),
            kind: WorkbenchTabId::Documents,
            file_path: Some("apps/desktop-nsh/src/ui/workbench/diff_view.rs".to_owned()),
            matter_id: Some(matter_id),
        },
    );
    let _ = mgr.add_tab(
        &wid,
        ResourceWindowTab {
            id: "tab-changes".to_owned(),
            title: "变更 (3)".to_owned(),
            kind: WorkbenchTabId::Changes,
            file_path: None,
            matter_id: None,
        },
    );
    let _ = mgr.add_tab(
        &wid,
        ResourceWindowTab {
            id: "tab-pages".to_owned(),
            title: "验收报告 r2".to_owned(),
            kind: WorkbenchTabId::Pages,
            file_path: None,
            matter_id: None,
        },
    );
    let _ = mgr.activate_tab(&wid, "tab-diff-view");
    snapshot.resource_windows = mgr;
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

    #[test]
    fn default_history_follows_global_identity_beyond_prefetch_window() {
        let mut bots = vec![BotListItem::default(); 8];
        bots[7].profile.kind = crate::rpc::BotKind::Global;
        bots[7].workspace_id = "peer-workspace".into();
        assert_eq!(default_bot(&bots), Some(&bots[7]));
        assert_eq!(default_bot(&bots[..7]), Some(&bots[0]));
        assert!(default_bot(&[]).is_none());
    }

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
