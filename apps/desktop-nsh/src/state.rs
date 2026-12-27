//! Reactive state bridge between the pure-Rust NSH UI tree and the background
//! Tokio `PeerRpcClient` (`LocalCoreClient`) worker.

#![forbid(unsafe_code)]

mod notifications;
#[cfg(test)]
pub(crate) async fn dispatch_test_notification(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    method: &str,
    params: serde_json::Value,
) -> Result<(), serde_json::Error> {
    notifications::dispatch(rpc, bridge, method, params).await
}
mod ordered;
pub mod reads;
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
        SettingsSection, SubmitInputRequest, UnifiedUsageState, UpdateCenterState,
        UpdateChannelPreference, UpdateGroupChatRequest, WorkbenchDocumentState,
        WorkbenchPageDetail, WorkbenchPageFormat, WorkbenchPageRevision, WorkbenchPageSummary,
        WorkbenchPlanItem, WorkbenchWorkspaceState, WorkspaceAccessLevel, WorkspaceSummary,
        build_client_config, build_nsh_reverse_host_handler, detect_language_from_path,
    },
    ui::{
        cat_avatar::{CatBgTheme, CatCoat},
        resource_window::{ResourceWindowManager, ResourceWindowTab},
        theme::FrostTheme,
        workbench::{ExternalGateDecision, WorkbenchTabId, evaluate_external_gate},
    },
    updater::UpdaterSnapshot,
};
use reads::hydrate_conversation_window;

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

pub mod approvals;
pub(crate) mod decisions;
pub mod delivery;
pub(crate) mod drafts;
pub(crate) mod failure;
mod groups;
mod history;
mod shard;
pub use shard::Shard;
pub(crate) mod layout;
mod pages;
mod receipts;
pub(crate) mod send_check;
pub use history::History;
mod first_paint;
pub(crate) mod onboarding_gate;
mod runtime_picks;
mod startup;
pub mod subagent_roster;
pub(crate) mod usage_refresh;
mod workbench;
pub mod worker_queue;
pub(crate) mod worker_recovery;
mod worker_view;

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
    /// Full-width 10-section Settings Center (224pt nav + 100% full-width paper card, Wave 4).
    SettingsCenter,
    /// Full-window centered single-page first-run & quick-setup onboarding flow (Item #758).
    Onboarding,
}

/// Draft row for batch-hatching a dedicated project Bot from onboarding discovery (Item #758).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnboardingProjectDraft {
    pub path: String,
    pub display_name: String,
    pub avatar: BotAvatarModel,
}

/// Client state for explicit `workspace.discover_local_projects` scanning (Item #758).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OnboardingDiscoveryState {
    pub scanning: bool,
    pub scanned: bool,
    pub items: Vec<peer_contract::responses::DiscoveredLocalProject>,
    pub truncated: bool,
    pub skipped_bound_count: u32,
    pub error: Option<String>,
}

/// Input payload for `AppCommand::QuickAddProviderAndVerify` (Item #758).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickProviderConnectInput {
    pub service_template_id: String,
    pub channel_id: String,
    pub name: String,
    pub base_url: String,
    pub model: String,
    pub api_key: String,
}

/// Structured feedback for inline Peer Core quick-connect in onboarding / engine setup (Item #758).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickProviderFeedback {
    pub pending: bool,
    pub ok: bool,
    pub message: String,
}

/// Progress and outcome of `AppCommand::BatchCreateProjectBots` (Item #758).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BatchBotCreateOutcome {
    pub in_progress: bool,
    pub completed: usize,
    pub total: usize,
    pub created_paths: Vec<String>,
    pub failed_paths: Vec<(String, String)>,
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
    MatterChanges {
        matter_id: String,
        run_id: Option<String>,
        file: Option<String>,
    },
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
    pub pending: Arc<Vec<approvals::Pending>>,
    pub delivery_blocker: Option<crate::rpc::conversation::DeliveryBlocker>,
    pub delivery: Option<delivery::Notice>,
    pub logical_conversation_id: String,
    pub source_version: Option<String>,
    pub delta_cursor: Option<String>,
    pub has_older: bool,
    pub next_before: Option<String>,
    pub messages: History<ConversationMessage>,
    pub live_turn: Option<LiveTurnStreamState>,
    /// True while Core projection reports a Preparing/Running attempt without a
    /// committed assistant reply yet (replaces synthetic `processing:{input}` rows, ADR 176).
    pub has_preparing_attempt: bool,
    pub active_runtime: Option<RuntimeBinding>,
    pub decisions: Vec<DecisionGateCardModel>,
    pub decision_stamp: Option<(u64, u64, u64)>,
    pub settled: std::collections::BTreeMap<String, DecisionGateCardModel>,
    pub needs_you_banner: Option<NeedsYouBanner>,
    pub read: reads::Window,
    /// Optional prefilled composer quote (used by Quote action and verification fixtures).
    pub draft_quote: Option<QuoteReference>,
    /// Optional prefilled composer attachments (used by verification fixtures).
    pub draft_attachments: Vec<ComposerAttachmentPayload>,
    /// Original timeline anchors `(created_ms, anchor_after_message_id)` for local
    /// optimistic / failed user rows so failed messages stay at their send-time
    /// position instead of floating to the bottom underneath newer replies (r45f Fix 16B).
    pub local_failed_anchors: HashMap<String, (i64, Option<String>)>,
    /// User-dismissed failed input/message IDs filtered from timeline display without
    /// mutating Core's authoritative Evidence store (r45f Fix 16B).
    pub dismissed_failed_inputs: std::collections::HashSet<String>,
}

/// Complete client-side conversation state for one multi-Bot Group Chat.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GroupThreadState {
    pub events: History<GroupChatEventItem>,
    pub active_turn_id: Option<String>,
    pub streaming_bot_ids: Vec<String>,
    pub has_older: bool,
    pub next_before_cursor: Option<String>,
    pub latest_seq: u64,
    pub read: reads::Window,
}

/// Snapshot rendered by the desktop shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeSnapshot {
    pub revision: u64,
    pub draft_epoch: u64,
    pub(crate) send_checks: HashMap<String, send_check::Check>,
    pub connection_label: String,
    pub connected: bool,
    pub reconnecting: bool,
    pub generation: u64,
    pub server_version: String,
    pub daemon_pid: u32,
    pub locale: String,
    pub locale_revision: u64,
    pub pending_locale: Option<(String, String)>,
    pub bots: Vec<BotListItem>,
    pub groups: Vec<GroupChatView>,
    pub workspaces: Vec<WorkspaceSummary>,
    pub workspace_count: usize,
    pub global_pinned: bool,
    pub pin_order: Vec<String>,
    pub column_widths: Option<[u16; 2]>,
    pub host_activating: bool,
    pub host_error: Option<String>,
    pub host_status: HashMap<String, delivery::Status>,
    // A pending verification only controls visibility. Core revalidates each confirmation.
    pub recovering: std::collections::HashSet<String>,
    pub checked_turns: HashMap<String, delivery::Recovery>,
    pub fenced_checkouts: HashMap<String, Vec<serde_json::Value>>,
    pub checkout_reply: Option<(String, serde_json::Value)>,
    pub checkout_review_notice: Option<(u64, String, bool)>,
    pub settings_domain_errors: std::collections::BTreeMap<String, String>,
    pub model_feedback: HashMap<String, serde_json::Value>,
    pub projections: Shard<ProjectionSnapshot>,
    pub projection_reads: Shard<reads::Read>,
    pub conversations: Shard<ConversationThreadState>,
    pub group_threads: Shard<GroupThreadState>,
    pub runtime_catalog: RuntimeCatalogState,
    pub remembered_directories: HashMap<String, Vec<crate::rpc::VaultApprovalRuleItem>>,
    pub submitting_approvals: std::collections::HashSet<(String, String)>,
    pub access_revisions: HashMap<String, u64>,
    pub access_policies: HashMap<String, WorkspaceAccessLevel>,
    pub git_overviews: HashMap<String, GitOverviewState>,
    pub input_predictions: HashMap<String, InputPredictionCandidate>,
    pub custom_avatars: Shard<String>,
    pub matter_details: Shard<MatterDetailSnapshot>,
    /// Per-matter user-open load errors scoped strictly to right-panel `MatterDetailView`
    /// (never leaks into MainChat's global `command_error`, ADR 176 Domain 3).
    pub matter_detail_errors: HashMap<String, String>,
    pub workbench_workspaces: Shard<WorkbenchWorkspaceState>,
    pub resource_windows: ResourceWindowManager,
    // ── Wave 4 domain states ──
    pub settings_state: FullSettingsState,
    pub edits: crate::state_wave4::edits::Publication,
    pub appearance_seq: u64,
    pub runtime_directory: RuntimeDirectoryState,
    pub install_log: crate::state_wave4::InstallLog,
    pub installation: Option<crate::state_wave4::Installation>,
    pub probing_instance: Option<String>,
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
    pub subagent_rosters: HashMap<String, subagent_roster::RosterState>,
    pub bot_memories: HashMap<String, BotMemoryState>,
    pub automations: AutomationCenterState,
    pub capabilities: CapabilityWorkbenchState,
    pub resync_count: u64,
    pub last_notification: Option<String>,
    pub command_error: Option<String>,
    pub chat_error: Option<(delivery::Scope, String)>,
    /// Keep profile and runtime acknowledgments distinct even when snapshot updates coalesce.
    pub profile_results: HashMap<(String, bool), (std::time::Instant, bool)>,
    pub automation_created: Option<std::time::Instant>,
    pub automation_accepted: Option<std::time::Instant>,
    pub settings_saved: Option<std::time::Instant>,
    pub last_error: Option<String>,
    pub ready: bool,
    // ── Item #758 First-run & Quick-setup Onboarding states ──
    pub local_ollama: Option<peer_contract::responses::LocalOllamaProbe>,
    pub local_ollama_probing: bool,
    pub discovered_projects: OnboardingDiscoveryState,
    pub quick_provider_feedback: Option<QuickProviderFeedback>,
    pub batch_bot_progress: Option<BatchBotCreateOutcome>,
    pub onboarding_reentry: bool,
    pub onboarding_return_mode: ShellViewMode,
    pub active_view_mode: ShellViewMode,
}

impl RuntimeSnapshot {
    // A detached Matter panel shares the complete main-panel contract. Without
    // one the menu, tray, Dock, hotkeys and file windows need only these domains.
    fn window_projection(&self) -> Self {
        if self
            .resource_windows
            .windows
            .iter()
            .any(|w| w.open && w.active_tab().is_some_and(|t| t.matter_id.is_some()))
        {
            return self.clone();
        }
        let mut out = Self {
            locale: self.locale.clone(),
            bots: self.bots.clone(),
            custom_avatars: self.custom_avatars.clone(),
            resource_windows: self.resource_windows.clone(),
            os_permissions: self.os_permissions.clone(),
            updater_state: self.updater_state.clone(),
            ..Default::default()
        };
        out.settings_state
            .shortcuts
            .clone_from(&self.settings_state.shortcuts);
        out.settings_state.diff_style = self.settings_state.diff_style;
        out.security_state.computer_use_enabled = self.security_state.computer_use_enabled;
        out.security_state
            .emergency_stop_hotkey
            .clone_from(&self.security_state.emergency_stop_hotkey);
        out.automations
            .routines
            .clone_from(&self.automations.routines);
        for bot in &out.bots {
            if let Some(item) = self
                .projections
                .get(&bot.workspace_id)
                .and_then(|p| p.items.first())
            {
                out.projections
                    .entry(bot.workspace_id.clone())
                    .or_default()
                    .items
                    .push(item.clone());
            }
        }
        for w in out.resource_windows.windows.iter().filter(|w| w.open) {
            if let Some(state) = self.workbench_workspaces.get(&w.workspace_id) {
                out.workbench_workspaces
                    .insert(w.workspace_id.clone(), state.clone());
            }
        }
        out
    }
}
#[test]
fn window_subscription_excludes_chat_and_usage_but_observes_hotkeys() {
    let mut s = RuntimeSnapshot::default();
    let initial = s.window_projection();
    s.conversations.insert("w".into(), Default::default());
    s.usage_state.total_calls = 9;
    assert_eq!(initial, s.window_projection());
    s.security_state.computer_use_enabled = !s.security_state.computer_use_enabled;
    assert_ne!(initial, s.window_projection());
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
            locale_revision: 0,
            pending_locale: None,
            bots: Vec::new(),
            groups: Vec::new(),
            workspaces: Vec::new(),
            workspace_count: 0,
            global_pinned: true,
            pin_order: Vec::new(),
            column_widths: None,
            host_activating: false,
            host_error: None,
            host_status: HashMap::new(),
            recovering: Default::default(),
            checked_turns: HashMap::new(),
            fenced_checkouts: Default::default(),
            checkout_reply: None,
            checkout_review_notice: None,
            settings_domain_errors: std::collections::BTreeMap::new(),
            model_feedback: Default::default(),
            projections: Default::default(),
            projection_reads: Default::default(),
            conversations: Default::default(),
            group_threads: Default::default(),
            runtime_catalog: RuntimeCatalogState::default(),
            remembered_directories: Default::default(),
            submitting_approvals: Default::default(),
            access_revisions: HashMap::new(),
            access_policies: HashMap::new(),
            git_overviews: HashMap::new(),
            input_predictions: HashMap::new(),
            custom_avatars: Default::default(),
            matter_details: Default::default(),
            matter_detail_errors: HashMap::new(),
            workbench_workspaces: Default::default(),
            resource_windows: ResourceWindowManager::default(),
            settings_state: FullSettingsState::default(),
            edits: Default::default(),
            appearance_seq: 0,
            runtime_directory: RuntimeDirectoryState::default(),
            revision: 0,
            draft_epoch: 0,
            send_checks: HashMap::new(),
            install_log: Default::default(),
            installation: None,
            probing_instance: None,
            providers: Vec::new(),
            oauth_session: None,
            model_routing: ModelRoutingState::default(),
            usage_state: UnifiedUsageState::default(),
            security_state: SecurityCenterState::default(),
            remote_access: RemoteAccessState::default(),
            update_center: UpdateCenterState::default(),
            updater_state: UpdaterSnapshot::default(),
            os_permissions: OsPermissionSnapshot::default(),
            subagent_rosters: HashMap::new(),
            bot_memories: HashMap::new(),
            automations: AutomationCenterState::default(),
            capabilities: CapabilityWorkbenchState::default(),
            resync_count: 0,
            last_notification: None,
            command_error: None,
            chat_error: None,
            profile_results: HashMap::new(),
            automation_created: None,
            automation_accepted: None,
            settings_saved: None,
            last_error: None,
            ready: false,
            local_ollama: None,
            local_ollama_probing: false,
            discovered_projects: OnboardingDiscoveryState::default(),
            quick_provider_feedback: None,
            batch_bot_progress: None,
            onboarding_reentry: false,
            onboarding_return_mode: ShellViewMode::Main,
            active_view_mode: ShellViewMode::Main,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckoutAction {
    RemoveDirectory { allow_dirty: bool },
    ClearRecord,
}
impl CheckoutAction {
    pub fn accepted(self, receipt: &serde_json::Value) -> bool {
        receipt["ok"] == true
            && match self {
                Self::RemoveDirectory { .. } => receipt["directoryRemoved"] == true,
                Self::ClearRecord => {
                    receipt["recordCleared"] == true
                        && receipt["directoryRemoved"] == false
                        && receipt["auditRef"].as_str().is_some_and(|s| {
                            s.starts_with("owner_manual_attestation:")
                                && s.ends_with(":record_only")
                        })
                }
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
    OpenGroupReceipt(String, String),
    ToggleSidebar,
    ToggleWorkPanel,
    SetWorkPanelOpen(bool),
    TogglePin(String),
    SavePins(Vec<String>),
    SaveColumns([u16; 2]),
    RequestProjection(String),
    RequestConversation {
        workspace_id: String,
        before: Option<String>,
    },
    SendBotMessage {
        source: Option<send_check::ClickSource>,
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
    RetryDelivery(String),
    Recover(String, delivery::Recovery),
    RetryInput(String, String),
    RemoveFailedInput {
        workspace_id: String,
        input_id: String,
    },
    ClearAllFailedInputs {
        workspace_id: String,
    },
    RetryBotTurn {
        workspace_id: String,
        turn_id: String,
    },
    CloseGroupEditor(Option<String>),
    StartCurrentConversation,
    NewBotConversation(String),
    AnswerDecisionGate {
        workspace_id: String,
        matter_id: String,
        gate_id: String,
        question_id: String,
        option_id: Option<String>,
        text: Option<String>,
        binding: String,
    },
    ResolveApproval {
        id: String,
        row: approvals::Pending,
        action: String,
        path: Option<String>,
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
        selection: Option<peer_contract::params::ProviderSelection>,
        workspace_id: String,
        conversation_id: Option<String>,
        binding: RuntimeBinding,
    },
    SetAccessLevel {
        workspace_id: String,
        revision: Option<u64>,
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
    NewGroupConversation {
        group_chat_id: String,
        operation_id: String,
    },
    SendGroupMessage {
        attachments: Vec<crate::rpc::group::GroupImage>,
        answer_to: Option<crate::rpc::group::GroupAnswer>,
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
    MarkBotRead(String),
    MoreMatterEvents(String, String),
    StopMatterSession(String, String, String),
    ReverifyMatterSession {
        workspace_id: String,
        matter_id: String,
        params: serde_json::Value,
    },
    CheckChanges(String),
    LoadMatterDetail {
        workspace_id: String,
        matter_id: String,
    },
    CloseMatter {
        expected_revision: u64,
        workspace_id: String,
        matter_id: String,
        operation_id: String,
    },
    RequestCheckouts(String),
    OwnerRemoveCheckout(String, String, CheckoutAction, String),
    ReviewWorkerExit(String, String, Vec<String>),
    ForceCloseMatter {
        expected_revision: u64,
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
    LoadDirectory(String, String),
    LoadPage(String, String),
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
    RefreshSettings,
    DismissSettingsDomainError(String),
    DismissCommandError,
    SavePreferencesAt {
        seq: u64,
        edit: crate::state_wave4::edits::Intent,
    },
    SetLocale {
        revision: u64,
        locale: String,
    },
    LoginRuntime {
        id: String,
        manifest: String,
        revision: u64,
        copy: bool,
    },
    CopyLogin(String),
    ProbeInstance(String),
    SetDefaultRuntimeInstance(String),
    InstallManagedRuntime {
        revision: u64,
        instance_id: Option<String>,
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
    SaveProvider(
        Box<LlmProviderRecord>,
        crate::state_wave4::provider_save::ProviderSave,
    ),
    RemoveProvider(crate::state_wave4::provider_save::ProviderSave),
    TestProvider(String),
    AddProviderModel {
        edit: crate::state_wave4::provider_save::ProviderSave,
        model: String,
        label: Option<String>,
    },
    RemoveProviderModel {
        provider_id: String,
        edit: crate::state_wave4::provider_save::ProviderSave,
    },
    SetDefaultProviderModel {
        source: crate::state_wave4::edits::Source,
        expected: String,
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
        edit: crate::state_wave4::provider_save::ProviderSave,
        provider_id: String,
        monthly_limit: String,
        currency: String,
        calibration_note: Option<String>,
    },
    UpdateModelRouting {
        expected: String,
        slot_id: String,
        binding: RuntimeBinding,
    },
    RefreshUsage {
        force: bool,
    },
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
    PairingRefresh(String, Option<(String, String, bool)>),
    CreateRemotePairing,
    EnableRemoteAndCreatePairing,
    RevokeRemoteDevice(String),
    // ── Item #758 First-run & Quick-setup Onboarding commands ──
    OpenOnboardingWizard {
        return_mode: ShellViewMode,
    },
    CompleteOnboarding,
    ProbeLocalOllama,
    QuickAddProviderAndVerify(QuickProviderConnectInput),
    DiscoverLocalProjects,
    BatchCreateProjectBots(Vec<OnboardingProjectDraft>),
    SetSyncRuntimeQuotas(bool),
    SetUpdateChannel(UpdateChannelPreference),
    CheckForUpdates,
    ExportRedactedDiagnostics,
    UpdateBotProfile {
        edit: std::time::Instant,
        workspace_id: String,
        display_name: Option<String>,
        avatar: Option<BotAvatarModel>,
        avatar_source_path: Option<String>,
        runtime_binding: Option<RuntimeBinding>,
    },
    BotRoster(String, Option<serde_json::Value>),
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
    RefreshAutomations,
    RefreshCapabilities,
    ReadAccess(String),
    ReadAllAccess(Vec<String>),
    LoadMarket(bool),
    DeleteAutomation(String, u64),
    UninstallSkill(String, Option<String>),
    UninstallServer(String),
    UploadSkill(String, Option<String>),
    RebindFolder(String, String),
    ForgetMemory(String, String),
    DecideAutomationProposal {
        proposal_id: String,
        approve: bool,
    },
    ToggleSkillEnabled {
        skill_id: String,
        path: Option<String>,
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
    page_order: Mutex<std::collections::VecDeque<pages::Page>>,
    pub(crate) drafts: Mutex<drafts::Book>,
    pub(crate) stream_updates: tokio::sync::broadcast::Sender<String>,
    owner: std::sync::Weak<RuntimeBridge>,
    read_client: OnceLock<(PeerRpcClient, tokio::runtime::Handle)>,
    decision_requests: Mutex<std::collections::HashSet<(String, String)>>,
    checkout_requests: Mutex<std::collections::HashSet<String>>,
    pending_picks: Mutex<std::collections::VecDeque<(u64, bool, AppCommand)>>,
    ordered: Mutex<HashMap<String, ordered::OrderedProjectionStore>>,
    snapshot: Mutex<RuntimeSnapshot>,
    ui_tx: Sender<AppCommand>,
    ui_rx: Receiver<AppCommand>,
    native_tx: Sender<AppCommand>,
    native_rx: Receiver<AppCommand>,
    ui_wake: Arc<tokio::sync::Notify>,
    snapshot_version: std::sync::atomic::AtomicU64,
    worker_tx: Mutex<Option<tokio::sync::mpsc::UnboundedSender<AppCommand>>>,
    started: AtomicBool,
    shutdown_done: AtomicBool,
    pub(crate) login: crate::platform::login::Login,
    embedded_capture: AtomicBool,
    #[cfg(target_os = "macos")]
    capture_scene: OnceLock<Box<RuntimeSnapshot>>,
    pub(crate) last_probe: Mutex<Option<(u64, u64, std::time::Instant)>>,
    pub(crate) usage_generation: std::sync::atomic::AtomicU64,
    pub(crate) settings_loaded: Mutex<Option<std::time::Instant>>,
    notices: Mutex<std::collections::VecDeque<crate::ui::controls::feedback::NoticeEvent>>,
    pub(crate) decision_rpc_hops: std::sync::atomic::AtomicU64,
    dismissed_store_path: Mutex<Option<PathBuf>>,
    persisted_dismissals: Mutex<HashMap<String, std::collections::HashSet<String>>>,
    worker_history: Mutex<worker_transcript::Cache>,
    pub worker_queues: Arc<worker_queue::WorkerQueueStore>,
}

static BRIDGE: OnceLock<Arc<RuntimeBridge>> = OnceLock::new();

impl RuntimeBridge {
    pub fn global() -> Arc<Self> {
        Arc::clone(BRIDGE.get_or_init(Self::new_isolated))
    }

    pub(crate) fn new_isolated() -> Arc<Self> {
        let (ui_tx, ui_rx) = unbounded();
        let (native_tx, native_rx) = unbounded();
        let ui_wake = Arc::new(tokio::sync::Notify::new());
        let worker_queues = Arc::new(worker_queue::WorkerQueueStore::new());
        let wake_for_queues = Arc::clone(&ui_wake);
        worker_queues.set_wake_callback(Arc::new(move || wake_for_queues.notify_one()));
        Arc::new_cyclic(|owner| Self {
            owner: owner.clone(),
            snapshot: Mutex::new(RuntimeSnapshot::default()),
            decision_requests: Default::default(),
            checkout_requests: Default::default(),
            pending_picks: Default::default(),
            stream_updates: tokio::sync::broadcast::channel(64).0,
            read_client: OnceLock::new(),
            ordered: Default::default(),
            ui_tx,
            ui_rx,
            native_tx,
            native_rx,
            ui_wake,
            snapshot_version: std::sync::atomic::AtomicU64::new(1),
            worker_tx: Mutex::new(None),
            started: AtomicBool::new(false),
            shutdown_done: AtomicBool::new(false),
            page_order: Default::default(),
            drafts: Default::default(),
            login: Default::default(),
            embedded_capture: AtomicBool::new(false),
            #[cfg(target_os = "macos")]
            capture_scene: OnceLock::new(),
            last_probe: Default::default(),
            usage_generation: Default::default(),
            settings_loaded: Mutex::new(None),
            notices: Default::default(),
            decision_rpc_hops: Default::default(),
            dismissed_store_path: Mutex::new(None),
            persisted_dismissals: Default::default(),
            worker_history: Default::default(),
            worker_queues,
        })
    }

    pub(crate) fn has_rpc_client(&self) -> bool {
        self.read_client.get().is_some()
    }

    pub(crate) fn clone_handle(&self) -> Arc<Self> {
        self.owner.upgrade().unwrap_or_else(Self::global)
    }

    pub(crate) fn push_notice(&self, event: crate::ui::controls::feedback::NoticeEvent) {
        if let Ok(mut queue) = self.notices.lock() {
            if queue.len() >= 16 {
                queue.pop_front();
            }
            queue.push_back(event);
        }
        self.ui_wake.notify_one();
    }

    pub(crate) fn push_notice_localized(
        &self,
        tone: crate::ui::controls::feedback::NoticeTone,
        zh: &str,
        en: &str,
    ) {
        let is_zh = self
            .snapshot
            .lock()
            .map(|s| s.locale.starts_with("zh"))
            .unwrap_or(true);
        let msg = if is_zh { zh } else { en };
        let event = match tone {
            crate::ui::controls::feedback::NoticeTone::Success => {
                crate::ui::controls::feedback::NoticeEvent::success(msg)
            }
            crate::ui::controls::feedback::NoticeTone::Info => {
                crate::ui::controls::feedback::NoticeEvent::info(msg)
            }
            crate::ui::controls::feedback::NoticeTone::Warning => {
                crate::ui::controls::feedback::NoticeEvent::warning(msg, None)
            }
            crate::ui::controls::feedback::NoticeTone::Error => {
                crate::ui::controls::feedback::NoticeEvent::error(msg, None)
            }
        };
        self.push_notice(event);
    }

    pub(crate) fn drain_notices(&self) -> Vec<crate::ui::controls::feedback::NoticeEvent> {
        self.notices
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default()
    }

    /// Returns the event-driven wakeup notifier fired whenever a snapshot or UI command arrives
    /// (zero polling / zero idle timers).
    pub fn ui_wake(&self) -> Arc<tokio::sync::Notify> {
        Arc::clone(&self.ui_wake)
    }

    /// Monotonic version bumped whenever snapshot contents or pending runtime picks change.
    pub(crate) fn snapshot_version(&self) -> u64 {
        self.snapshot_version.load(Ordering::Acquire)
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

    pub(crate) fn window_snapshot(&self) -> RuntimeSnapshot {
        self.snapshot
            .lock()
            .map(|s| s.window_projection())
            .unwrap_or_default()
    }

    pub fn update_snapshot(&self, f: impl FnOnce(&mut RuntimeSnapshot)) {
        if let Ok(mut guard) = self.snapshot.lock() {
            let before = guard.clone();
            f(&mut guard);
            reads::changed(&before, &mut guard);
            self.worker_queues.invalidate(&before, &guard);
            subagent_roster::reconcile(&mut guard, &before);
            // Hydration and unrelated preference saves can finish after a selection.
            if let Some((_, choice)) = guard.pending_locale.clone() {
                guard.locale = choice.clone();
                guard.settings_state.locale = choice;
            }
            if *guard == before {
                return;
            }
            guard.revision = before.revision.saturating_add(1);
        }
        self.snapshot_version.fetch_add(1, Ordering::Release);
        self.ui_wake.notify_waiters();
    }

    pub(crate) fn choose_locale(&self, locale: String) {
        let mut revision = 0;
        self.update_snapshot(|s| {
            s.locale_revision += 1;
            revision = s.locale_revision;
            let saved = s
                .pending_locale
                .take()
                .map_or_else(|| s.locale.clone(), |p| p.0);
            s.pending_locale = Some((saved, locale.clone()));
        });
        self.send_worker_command(AppCommand::SetLocale { revision, locale });
    }
    pub(crate) fn locale_saved(&self, revision: u64, locale: String, success: bool) {
        self.update_snapshot(|s| {
            let Some((saved, _)) = &mut s.pending_locale else {
                return;
            };
            if success {
                *saved = locale
            }
            if revision != s.locale_revision {
                return;
            }
            s.locale = saved.clone();
            s.settings_state.locale = s.locale.clone();
            s.pending_locale = None;
            if !success {
                s.command_error = Some(
                    if s.locale.starts_with("zh") {
                        "语言未保存，已恢复上次选择"
                    } else {
                        "Language could not be saved. Previous selection restored."
                    }
                    .into(),
                );
            }
        });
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

    pub(crate) fn current_reader(&self, rpc: &PeerRpcClient) -> bool {
        self.read_client
            .get()
            .is_none_or(|(reader, _)| reader.instance() == rpc.instance())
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
                let branches = tokio::time::timeout(
                    std::time::Duration::from_secs(8),
                    rpc.git_branches(&ws, &repo.repo_key),
                )
                .await
                .ok()?
                .ok()?;
                git.candidate_branches = branches;
                Some(git)
            })
            .await
            .ok()?
    }

    pub(crate) async fn process_steps(
        &self,
        ws: String,
        id: String,
    ) -> Option<(
        Vec<crate::rpc::QuietStepItem>,
        crate::rpc::conversation::trace_timing::TraceTiming,
    )> {
        let (rpc, worker) = self.read_client.get()?;
        let rpc = rpc.clone();
        worker
            .spawn(async move {
                let mut req = conversation_request(&ws, None);
                req.process_for = Some(id.clone());
                let page_typed = rpc
                    .call::<peer_contract::registry::ProjectBotReadConversation>(&req)
                    .await
                    .ok()?;
                let page = serde_json::to_value(page_typed).ok()?;
                if page["ok"] != true || page["processMessageId"] != id {
                    return None;
                }
                let turn = page["messages"]
                    .as_array()?
                    .iter()
                    .find(|m| m["kind"] == "agent_turn")?;
                let segs: Option<Vec<peer_contract::events::Segment>> = page
                    .get("segments")
                    .and_then(|v| serde_json::from_value(v.clone()).ok());
                let timing = serde_json::from_value::<
                    crate::rpc::conversation::trace_timing::TimingInput,
                >(turn.clone())
                .ok()
                .map(|t| crate::rpc::conversation::trace_timing::TraceTiming::read_input(&t))
                .unwrap_or_default();
                Some((
                    crate::rpc::conversation::process_steps(segs.as_deref()),
                    timing,
                ))
            })
            .await
            .ok()
            .flatten()
    }
    /// Fetch only on explicit inspection. Never prepend history or move the list
    /// while collecting settled counters. An incomplete scan stays labelled partial.
    pub(crate) async fn older_reply_usage(
        &self,
        ws: String,
        logical: String,
        before: String,
    ) -> Option<Vec<crate::rpc::conversation::ReplyDetails>> {
        let (rpc, worker) = self.read_client.get()?;
        let rpc = rpc.clone();
        worker
            .spawn(async move {
                tokio::time::timeout(Duration::from_secs(15), async {
                    let mut cursor = before;
                    let mut seen = std::collections::HashSet::new();
                    let mut older = vec![];
                    while seen.insert(cursor.clone()) {
                        let mut req = conversation_request(&ws, Some(cursor));
                        req.limit = Some(100);
                        req.include_quiet_feed = Some(false);
                        req.conversation_id = Some(logical.clone());
                        let page = rpc.read_conversation(&req).await.ok()?;
                        if !page.ok || page.logical_conversation_id.as_deref() != Some(&logical) {
                            return None;
                        }
                        older.extend(
                            page.messages
                                .into_iter()
                                .rev()
                                .filter(|m| m.role == ConversationRole::Assistant && !m.streaming)
                                .map(|m| m.details),
                        );
                        if !page.has_older {
                            older.reverse();
                            return Some(older);
                        }
                        cursor = page.next_before?;
                    }
                    None
                })
                .await
                .ok()
                .flatten()
            })
            .await
            .ok()
            .flatten()
    }
    pub(crate) async fn usage_activity(
        &self,
        query: crate::rpc::usage::activity::ActivityQuery,
    ) -> Option<serde_json::Value> {
        // A staged capture should not race the empty, isolated host ledger.
        #[cfg(target_os = "macos")]
        if self.capture_scene.get().is_some()
            && matches!(
                std::env::var("PEER_NSH_CAPTURE_SUITE").as_deref(),
                Ok("r45-native-settings-usage" | "r45-native-settings-usage-bottom")
            )
        {
            return Some(crate::platform::r45_usage_activity_fixture(query.window));
        }
        #[cfg(target_os = "macos")]
        if self
            .capture_scene
            .get()
            .is_some_and(|s| s.usage_state.quota_loading)
        {
            return None;
        }
        let (rpc, worker) = self.read_client.get()?;
        let rpc = rpc.clone();
        worker
            .spawn(async move {
                rpc.usage_activity(&query)
                    .await
                    .ok()
                    .and_then(|v| serde_json::to_value(v).ok())
            })
            .await
            .ok()?
    }
    pub(crate) async fn export_matter(&self, ws: String, id: String) -> Option<String> {
        let (rpc, worker) = self.read_client.get()?;
        let rpc = rpc.clone();
        worker
            .spawn(async move { rpc.matter_export_markdown(&ws, &id).await.ok() })
            .await
            .ok()
            .flatten()
            .filter(|v| !v.is_empty())
    }
    pub(crate) async fn ingest_attachment_path(
        &self,
        ws: String,
        path: String,
        id: Option<String>,
        name: Option<String>,
        mime_type: Option<String>,
    ) -> Option<Result<ComposerAttachmentPayload, String>> {
        let (rpc, worker) = self.read_client.get()?;
        let rpc = rpc.clone();
        worker
            .spawn(async move {
                rpc.ingest_attachment_path(
                    &ws,
                    &path,
                    id.as_deref(),
                    name.as_deref(),
                    mime_type.as_deref(),
                )
                .await
            })
            .await
            .ok()
    }

    pub(crate) async fn input_image(
        &self,
        ws: String,
        digest: Option<String>,
        path: Option<String>,
        mime: String,
    ) -> Option<(String, String)> {
        let (rpc, worker) = self.read_client.get()?;
        let rpc = rpc.clone();
        worker
            .spawn(async move {
                let (digest, mime) = match digest {
                    Some(digest) => (digest, mime),
                    None => rpc.ingest_selected_image(&ws, path.as_deref()?).await?,
                };
                rpc.read_input_image(&ws, &digest, &mime)
                    .await
                    .map(|url| (digest, url))
            })
            .await
            .ok()
            .flatten()
    }

    #[cfg(test)]
    pub(crate) fn test_worker(&self) -> tokio::sync::mpsc::UnboundedReceiver<AppCommand> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        *self.worker_tx.lock().unwrap() = Some(tx);
        rx
    }

    pub(crate) fn load_persisted_dismissals(&self, data_home: &std::path::Path) {
        let path = data_home
            .join("desktop-ui-state")
            .join("dismissed-failures.json");
        if let Ok(mut guard) = self.dismissed_store_path.lock() {
            *guard = Some(path.clone());
        }
        let Ok(bytes) = std::fs::read(&path) else {
            return;
        };
        let Ok(map) =
            serde_json::from_slice::<HashMap<String, std::collections::HashSet<String>>>(&bytes)
        else {
            return;
        };
        if let Ok(mut guard) = self.persisted_dismissals.lock() {
            *guard = map.clone();
        }
        self.update_snapshot(|s| {
            for (ws, ids) in map {
                let conv = s.conversations.entry(ws).or_default();
                conv.dismissed_failed_inputs.extend(ids);
            }
        });
    }

    fn persist_dismissals(&self) {
        let path = self
            .dismissed_store_path
            .lock()
            .ok()
            .and_then(|g| g.clone());
        let Some(path) = path else {
            return;
        };
        let snapshot_map = self
            .persisted_dismissals
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_vec(&snapshot_map) {
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, &json).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }

    fn apply_persisted_dismissals_for(
        &self,
        workspace_id: &str,
        conv: &mut ConversationThreadState,
    ) {
        if let Ok(guard) = self.persisted_dismissals.lock()
            && let Some(ids) = guard.get(workspace_id)
        {
            conv.dismissed_failed_inputs.extend(ids.iter().cloned());
        }
    }

    /// Frame-0 removes a single failed user message and any linked failure card,
    /// persisting its dismissal so switches, refreshes, and restarts never resurrect it.
    pub fn remove_failed_input(&self, workspace_id: &str, input_id: &str) {
        let mut newly_dismissed = Vec::new();
        self.update_snapshot(|s| {
            if let Some(conv) = s.conversations.get_mut(workspace_id) {
                let mut targets = std::collections::HashSet::new();
                if !conv.messages.iter().any(|m| {
                    safely_dismissible(m)
                        && (m.id == input_id || m.input_id.as_deref() == Some(input_id))
                }) {
                    return;
                }
                targets.insert(input_id.to_owned());
                for m in &conv.messages {
                    if m.id == input_id || m.input_id.as_deref() == Some(input_id) {
                        targets.insert(m.id.clone());
                        if let Some(id) = &m.input_id {
                            targets.insert(id.clone());
                        }
                    }
                }
                conv.messages.retain(|m| {
                    if targets.contains(&m.id)
                        || m.input_id.as_ref().is_some_and(|id| targets.contains(id))
                    {
                        return false;
                    }
                    if m.role == ConversationRole::Assistant
                        && m.cards
                            .iter()
                            .any(|c| matches!(c, ConversationCard::Failure(_)))
                        && !m.reply_to.is_empty()
                        && m.reply_to.iter().all(|id| targets.contains(id))
                    {
                        return false;
                    }
                    true
                });
                for id in &targets {
                    conv.local_failed_anchors.remove(id);
                }
                for id in targets {
                    if conv.dismissed_failed_inputs.insert(id.clone()) {
                        newly_dismissed.push(id);
                    }
                }
            }
        });
        if !newly_dismissed.is_empty() {
            if let Ok(mut map) = self.persisted_dismissals.lock() {
                map.entry(workspace_id.to_owned())
                    .or_default()
                    .extend(newly_dismissed);
            }
            self.persist_dismissals();
        }
    }

    /// Hide only locally rejected sends. Unknown and server-side attempts remain visible.
    pub fn clear_all_failed_inputs(&self, workspace_id: &str) {
        let mut newly_dismissed = Vec::new();
        self.update_snapshot(|s| {
            if let Some(conv) = s.conversations.get_mut(workspace_id) {
                let mut targets = std::collections::HashSet::new();
                for m in &conv.messages {
                    if safely_dismissible(m) {
                        targets.insert(m.id.clone());
                        if let Some(id) = &m.input_id {
                            targets.insert(id.clone());
                        }
                    }
                }
                conv.messages.retain(|m| {
                    if targets.contains(&m.id)
                        || m.input_id.as_ref().is_some_and(|id| targets.contains(id))
                    {
                        return false;
                    }
                    if m.role == ConversationRole::Assistant
                        && m.cards
                            .iter()
                            .any(|c| matches!(c, ConversationCard::Failure(_)))
                        && !m.reply_to.is_empty()
                        && m.reply_to.iter().all(|id| targets.contains(id))
                    {
                        return false;
                    }
                    true
                });
                for id in &targets {
                    conv.local_failed_anchors.remove(id);
                }
                for id in targets {
                    if conv.dismissed_failed_inputs.insert(id.clone()) {
                        newly_dismissed.push(id);
                    }
                }
            }
        });
        if !newly_dismissed.is_empty() {
            if let Ok(mut map) = self.persisted_dismissals.lock() {
                map.entry(workspace_id.to_owned())
                    .or_default()
                    .extend(newly_dismissed);
            }
            self.persist_dismissals();
        }
    }

    pub fn send_worker_command(&self, cmd: AppCommand) {
        if let AppCommand::RemoveFailedInput {
            workspace_id,
            input_id,
        } = &cmd
        {
            self.remove_failed_input(workspace_id, input_id);
            return;
        }
        if let AppCommand::ClearAllFailedInputs { workspace_id } = &cmd {
            self.clear_all_failed_inputs(workspace_id);
            return;
        }
        if let AppCommand::OwnerRemoveCheckout(_, _, _, request) = &cmd {
            let sent = self
                .worker_tx
                .lock()
                .ok()
                .is_some_and(|tx| tx.as_ref().is_some_and(|tx| tx.send(cmd.clone()).is_ok()));
            if !sent {
                self.update_snapshot(|s| {
                    s.checkout_reply = Some((
                        request.clone(),
                        serde_json::json!({"ok":false,"code":"offline"}),
                    ))
                });
            }
            return;
        }
        if let AppCommand::RetryInput(workspace_id, id) = &cmd {
            let local_retry = self.snapshot.lock().ok().and_then(|s| {
                if s.send_checks.contains_key(id) { return None; }
                let conv = s.conversations.get(workspace_id)?;
                let msg = conv.messages.iter().find(|m| {
                    m.role == ConversationRole::User
                        && (m.id == *id || m.input_id.as_deref() == Some(id.as_str()))
                })?;
                if s.send_checks.contains_key(&msg.id)
                    || msg.input_id.as_ref().is_some_and(|key| s.send_checks.contains_key(key)) {
                    return None;
                }
                if safely_dismissible(msg) {
                    Some((
                        send_check::ClickSource::capture(&s, workspace_id),
                        msg.input_id.clone().unwrap_or_else(|| msg.id.clone()),
                        msg.content.clone(),
                        msg.quote.clone(),
                        msg.attachments.clone(),
                    ))
                } else {
                    None
                }
            });
            if let Some((source, input_id, text, quote, attachments)) = local_retry {
                self.send_worker_command(AppCommand::SendBotMessage {
                    source,
                    workspace_id: workspace_id.clone(),
                    input_id,
                    text,
                    quote,
                    attachments,
                    runtime_override: None,
                });
            }
            return;
        }
        static NEXT_PICK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        if matches!(
            &cmd,
            AppCommand::SaveProvider(..)
                | AppCommand::RemoveProvider(_)
                | AppCommand::RemoveProviderModel { .. }
                | AppCommand::AddProviderModel { .. }
                | AppCommand::SaveChannelBudget { .. }
        ) {
            use crate::state_wave4::provider_save::{Outcome, Writes};
            let tx = self.worker_tx.lock().ok().and_then(|tx| tx.clone());
            let mut preview =
                runtime_picks::previews(&cmd).then(|| self.pending_picks.lock().unwrap());
            self.update_snapshot(|s| {
                if Writes::admit_command(s, &cmd) {
                    if !tx.is_some_and(|tx| tx.send(cmd.clone()).is_ok()) {
                        Writes::finish(s, Outcome::Rejected);
                    } else if let Some(queue) = preview.as_mut() {
                        queue.push_back((NEXT_PICK.fetch_add(1, Ordering::Relaxed), false, cmd));
                    }
                }
            });
            return;
        }
        if matches!(
            cmd,
            AppCommand::SetDefaultProviderModel { .. } | AppCommand::UpdateModelRouting { .. }
        ) {
            self.update_snapshot(|s| s.edits.directory += 1);
        }
        let pick = runtime_picks::previews(&cmd);
        if let Ok(guard) = self.worker_tx.lock()
            && let Some(tx) = guard.as_ref()
        {
            if let AppCommand::ResolveApproval { id, row, .. } = &cmd {
                let key = (id.clone(), row.id.clone());
                let mut new = false;
                self.update_snapshot(|s| new = s.submitting_approvals.insert(key.clone()));
                if new && tx.send(cmd.clone()).is_err() {
                    self.update_snapshot(|s| {
                        s.submitting_approvals.remove(&key);
                    });
                }
                return;
            }
            if let AppCommand::AnswerDecisionGate {
                binding,
                question_id,
                ..
            } = &cmd
            {
                let key = (binding.clone(), question_id.clone());
                let mut queued = self
                    .decision_requests
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if !binding.is_empty()
                    && queued.insert(key.clone())
                    && tx.send(cmd.clone()).is_err()
                {
                    queued.remove(&key);
                }
                return;
            }
            if let AppCommand::RequestCheckouts(ws) = &cmd {
                let mut requests = self
                    .checkout_requests
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if requests.insert(ws.clone()) && tx.send(cmd.clone()).is_err() {
                    requests.remove(ws);
                }
                return;
            }
            if let AppCommand::SendBotMessage {
                workspace_id,
                input_id,
                text,
                quote,
                attachments,
                ..
            } = &cmd
            {
                if let Ok(mut s) = self.snapshot.lock() {
                    if tx.send(cmd.clone()).is_ok() {
                        optimistic_input(
                            &mut s,
                            workspace_id,
                            input_id,
                            text,
                            quote.clone(),
                            attachments,
                        );
                    } else {
                        if !s.send_checks.contains_key(input_id)
                            && let Ok(mut book) = self.drafts.lock()
                            && book.awaiting_bot(workspace_id, input_id)
                        {
                            book.settle(input_id, false);
                        }
                        s.command_error = Some(
                            if s.locale.starts_with("zh") {
                                "发送失败，连接已断开"
                            } else {
                                "Send failed. Disconnected."
                            }
                            .into(),
                        );
                    }
                }
                self.snapshot_version.fetch_add(1, Ordering::Release);
                self.ui_wake.notify_waiters();
                return;
            }
            if let AppCommand::InstallManagedRuntime {
                manifest_id,
                instance_id,
                ..
            } = &cmd
            {
                if let Ok(mut s) = self.snapshot.lock() {
                    use crate::state_wave4::Installation;
                    if let Some(Installation::Running(active, ..)) = &s.installation {
                        let name = s
                            .runtime_directory
                            .manifests
                            .iter()
                            .find(|m| m.0 == *active)
                            .map(|m| &m.1)
                            .unwrap_or(active);
                        s.command_error = Some(format!("当前正在安装 {name}，请稍候"));
                        self.snapshot_version.fetch_add(1, Ordering::Release);
                        self.ui_wake.notify_waiters();
                        return;
                    }
                    s.install_log = Default::default();
                    s.installation = Some(Installation::Running(
                        manifest_id.clone(),
                        instance_id.clone(),
                        None,
                    ));
                    if tx.send(cmd.clone()).is_err() {
                        s.installation =
                            Some(Installation::Failed(manifest_id.clone(), "offline".into()));
                    }
                }
                self.snapshot_version.fetch_add(1, Ordering::Release);
                self.ui_wake.notify_waiters();
                return;
            }
            if let AppCommand::Recover(ws, action) = &cmd {
                if let Ok(mut s) = self.snapshot.lock() {
                    if !delivery::begin_recovery(&mut s, ws, action) {
                        return;
                    }
                    if let Some((rpc, worker)) = self.read_client.get()
                        && let Some(bridge) = self.owner.upgrade()
                    {
                        let (rpc, ws, action) = (rpc.clone(), ws.clone(), action.clone());
                        worker.spawn(async move {
                            delivery::bounded(&rpc, &bridge, &ws, action).await;
                        });
                    } else if tx.send(cmd.clone()).is_err() {
                        s.recovering.remove(ws);
                    }
                }
                self.snapshot_version.fetch_add(1, Ordering::Release);
                self.ui_wake.notify_waiters();
                return;
            }
            if !pick {
                let _ = tx.send(cmd);
                return;
            }
            // Serialize admission with the worker's FIFO. Failed writes simply remove
            // their preview, revealing the latest confirmed or subsequently queued choice.
            if let Ok(mut queue) = self.pending_picks.lock()
                && tx.send(cmd.clone()).is_ok()
            {
                queue.push_back((NEXT_PICK.fetch_add(1, Ordering::Relaxed), false, cmd));
                self.snapshot_version.fetch_add(1, Ordering::Release);
                self.ui_wake.notify_waiters();
                return;
            }
        }
        if let AppCommand::SendBotMessage { workspace_id, input_id, .. } = &cmd {
            // There was no sender. Do not leave a nonexistent operation
            // holding the draft as if its outcome were unknown.
            send_check::refused(self, workspace_id, input_id);
            return;
        }
        if pick {
            self.update_snapshot(|s| {
                s.command_error = Some(
                    if s.locale.starts_with("zh") {
                        "暂时无法保存选择，请重试"
                    } else {
                        "Unable to save selection."
                    }
                    .into(),
                )
            });
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn install_capture_scene(&self, scene: RuntimeSnapshot) {
        assert!(self.is_embedded_capture());
        assert!(self.capture_scene.set(Box::new(scene)).is_ok());
        // The shell coalesces duplicate wakes by version. A frozen scene is
        // a presentation change even if no more Core events arrive.
        self.snapshot_version.fetch_add(1, Ordering::Release);
        self.ui_wake.notify_waiters();
    }

    pub(crate) fn presentation_snapshot(&self) -> RuntimeSnapshot {
        let queue = self.pending_picks.lock().unwrap();
        // Isolated visual fixtures must not race late bootstrap notifications.
        // Only the embedded Prohibited host sets this presentation-only scene.
        #[cfg(target_os = "macos")]
        let mut s = self
            .capture_scene
            .get()
            .map(|s| s.as_ref().clone())
            .unwrap_or_else(|| self.snapshot());
        #[cfg(not(target_os = "macos"))]
        let mut s = self.snapshot();
        receipts::present(&mut s);
        delivery::present(&mut s);
        for (_, _, pick) in queue.iter() {
            runtime_picks::preview(&mut s, pick);
        }
        s
    }

    fn claim_pick(&self) -> u64 {
        let mut pending = self.pending_picks.lock().unwrap();
        let Some((id, claimed, _)) = pending.iter_mut().find(|(_, claimed, _)| !*claimed) else {
            return 0;
        };
        *claimed = true;
        *id
    }
    #[cfg(test)]
    pub(crate) fn settle_pick(&self) {
        let id = self.claim_pick();
        self.finish_pick(id);
    }
    fn finish_pick(&self, id: u64) {
        self.pending_picks
            .lock()
            .unwrap()
            .retain(|(op, _, _)| *op != id);
        self.snapshot_version.fetch_add(1, Ordering::Release);
        self.ui_wake.notify_waiters();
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
        if let ConnectionState::Connected { generation, .. } = rpc.state() {
            bridge.update_snapshot(|s| {
                s.generation = generation;
                s.connected = true;
            });
        }
        let (tx, _) = crate::updater::bridge::start(bridge.clone(), Some(rpc), config);
        *bridge.worker_tx.lock().unwrap() = Some(tx);
        bridge
    }
    /// Starts the background Tokio worker connected to `peer-native` via `LocalCoreClient`.
    /// Safe to call multiple times (only spawns once).
    pub fn start_core_worker(self: &Arc<Self>) {
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }
        self.update_snapshot(|s| s.last_error = None);
        let Some(data_home) = resolve_data_home() else {
            self.boot_failed(peer_core_rpc::LocalCoreError::Disconnected {
                reason: "Data directory unavailable".into(),
            });
            return;
        };

        let bridge = Arc::clone(self);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<AppCommand>();
        if let Ok(mut guard) = self.worker_tx.lock() {
            *guard = Some(tx);
        }

        if thread::Builder::new()
            .name("peer-nsh-core".to_owned())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(4)
                    .thread_stack_size(8 * 1024 * 1024)
                    .enable_all()
                    .build()
                else {
                    bridge.boot_failed(peer_core_rpc::LocalCoreError::SpawnFailed{message:"runtime".into()});
                    return;
                };

                rt.block_on(Box::pin(async move {
                    let login_bridge = Arc::downgrade(&bridge);
                    let bridge_notify = Arc::clone(&bridge);
                    let handler = build_nsh_reverse_host_handler(
                        |_url| Ok(()),
                        move |note| {
                            bridge_notify.update_snapshot(|s| {
                                s.last_notification = Some(format!("{}: {}", note.title, note.body));
                            });
                        },
                    ).with_method("host.runtime.openLoginTerminal",move |plan|{
                        let b=login_bridge.upgrade();
                        async move{Ok(match b {Some(b) if !b.is_embedded_capture()=>b.login.reverse(plan).await,_=>serde_json::json!({"opened":false})})}
                    });
                    bridge.load_persisted_dismissals(&data_home);
                    let cfg = build_client_config(data_home, handler);
                    let daemon=matches!(cfg.transport,peer_core_rpc::TransportMode::Daemon);
                    let Some((rpc,mut events,snap))=first_paint::connect(cfg,&bridge).await else{return};
                    let initial_generation=snap.connection_generation.max(1);
                    let raw=snap.settings.raw_json.clone();
                    let bots_snapshot=snap.bots.clone();
                    bridge.attach_reader(&rpc);
                    let mut config = crate::updater::UpdaterConfig::from_compiled_defaults();
                    let staging = tempfile::Builder::new().prefix("peer-update-").tempdir();
                    if let Ok(dir) = &staging {
                        config.download_dir = dir.path().to_owned();
                    } else {
                        config.public_key.clear();
                    }
                    let host = Arc::new(tokio::sync::Mutex::new(startup::publish(&bridge,&rpc,snap)));
                    if let Some(raw)=raw {
                        config.channel_preference = crate::updater::UpdateChannelPreference::from_wire(raw.update_channel.as_deref().unwrap_or("auto"));
                        config.auto_check_enabled = raw.update_auto_check.unwrap_or(true) && !bridge.is_embedded_capture();
                    } else {config.auto_check_enabled=false;}
                    let (updates, update_worker) = crate::updater::bridge::start(bridge.clone(), Some(rpc.clone()), config);
                    let rpc_bg = rpc.clone();
                    let bridge_bg = Arc::clone(&bridge);
                    tokio::spawn(async move {
                        if daemon {
                            let rpc=rpc_bg.clone();
                            let b=bridge_bg.clone();
                            let initial=bots_snapshot.clone();
                            tokio::spawn(async move{
                                if let Ok(items)=rpc.roster_with_paths(&initial,None).await{
                                    b.update_snapshot(|s|if s.generation==initial_generation && s.bots==initial{s.bots=items});
                                }
                            });
                            let rpc=rpc_bg.clone();
                            let b=bridge_bg.clone();
                            tokio::spawn(async move {
                                if let Ok(groups)=rpc.list_groups().await && groups.ok {
                                    b.update_snapshot(|s|if s.generation==initial_generation {groups::merge(s,groups.items)});
                                }
                            });
                        }
                        hydrate_sidecars(&rpc_bg, &bridge_bg, bots_snapshot).await;
                    });

                    // One ordered consumer for preference intents. The event loop remains responsive.
                    let (preference_tx,mut preference_rx)=tokio::sync::mpsc::unbounded_channel();
                    let preference_bridge=bridge.clone();
                    let preference_rpc=rpc.clone();
                    tokio::spawn(async move{
                        while let Some(cmd)=preference_rx.recv().await{
                            Box::pin(crate::state_wave4::handle_wave4_worker_command(&preference_rpc,&preference_bridge,cmd)).await;
                        }
                    });
                    let mut leases = HashMap::<String, crate::rpc::editor::Lease>::new();
                    let failed=|cn:&str,en:&str|bridge.update_snapshot(|s|s.command_error=Some(if s.locale.starts_with("zh"){cn}else{en}.into()));
                    let echoes = Arc::new(Mutex::new(runtime_picks::Echoes::default()));
                    let mut dirty=decisions::index::Dirty::default();

                    loop {
                        tokio::select! {
                            biased;
                            cmd = rx.recv() => {
                                let mut pick=cmd.as_ref().is_some_and(runtime_picks::previews);
                                let pick_id=if pick{bridge.claim_pick()}else{0};
                                if pick {
                                    bridge.update_snapshot(|s| s.command_error = None);
                                }
                                match cmd {
                                    Some(AppCommand::Refresh) => {
                                        match rpc.state(){
                                            ConnectionState::Disconnected{..}=>{let _=rpc.probe_now().await;continue;}
                                            ConnectionState::Connected{..}=>{}
                                            _=>continue,
                                        }
                                        let rpc_c = rpc.clone();
                                        let bridge_c = Arc::clone(&bridge);
                                        tokio::spawn(async move {
                                            match rpc_c.bootstrap().await {
                                                Ok(snap)=>hydrate_bootstrap_and_sidecars(&rpc_c,&bridge_c,snap).await,
                                                Err(err)=>bridge_c.update_snapshot(|s|s.command_error=Some(startup::reason(&err,s.locale.starts_with("zh")).into()))
                                            }
                                        });
                                    }
                                    Some(AppCommand::WakeProbe) => {
                                        let rpc_c = rpc.clone();
                                        tokio::spawn(async move {
                                            let _ = rpc_c.probe_now().await;
                                            let _ = rpc_c.verify_or_rebind_bundle().await;
                                        });
                                    }
                                    Some(AppCommand::RequestConversation { .. } | AppCommand::RequestGroupWindow { .. } | AppCommand::RequestProjection(_))
                                        if matches!(rpc.state(), ConnectionState::Disconnected { .. }) => {
                                            // A successful probe delivers Connected, which rehydrates the selected window.
                                            let rpc_c = rpc.clone();
                                            tokio::spawn(async move { let _ = rpc_c.probe_now().await; });
                                        }
                                    Some(AppCommand::RequestProjection(workspace_id)) => {
                                        let rpc_c = rpc.clone();
                                        let bridge_c = Arc::clone(&bridge);
                                        tokio::spawn(async move {
                                            hydrate_single_projection(&rpc_c, &bridge_c, &workspace_id).await;
                                        });
                                    }
                                    Some(AppCommand::RequestConversation { workspace_id, before }) => {
                                        bridge.visit(pages::Page::Bot(workspace_id.clone()));
                                        let rpc_c = rpc.clone();
                                        let bridge_c = Arc::clone(&bridge);
                                        tokio::spawn(async move {
                                            hydrate_conversation_window(&rpc_c, &bridge_c, &workspace_id, before.clone()).await;
                                            if before.is_none(){hydrate_single_projection(&rpc_c, &bridge_c, &workspace_id).await;}
                                        });
                                    }
                                    Some(AppCommand::SendBotMessage {
                                        source,
                                        workspace_id,
                                        input_id,
                                        text,
                                        quote,
                                        attachments,
                                        runtime_override,
                                    }) => {
                                        // Concurrent high-priority send dispatch (r45f Fix 16A):
                                        // NEVER queue behind slow projections/hydrations or block `events.recv()`.
                                        let rpc_c = rpc.clone();
                                        let bridge_c = Arc::clone(&bridge);
                                        let host_c = Arc::clone(&host);
                                        tokio::spawn(async move {
                                            let snap_now = bridge_c.snapshot();
                                            let Some(scope) = send_check::identity(&snap_now, &workspace_id, &input_id)
                                                .filter(|_| source.is_some()
                                                    && source == send_check::ClickSource::capture(&snap_now, &workspace_id)
                                                    && rpc_c.supports_scoped_input())
                                            else {
                                                send_check::refused(&bridge_c, &workspace_id, &input_id);
                                                return;
                                            };
                                            let need_host_ensure = snap_now.host_activating
                                                || snap_now.host_error.is_some()
                                                || snap_now
                                                    .host_status
                                                    .get(&workspace_id)
                                                    .is_some_and(|st| st.is_disabled());
                                            let host_active = if need_host_ensure {
                                                let mut h = host_c.lock().await;
                                                tokio::time::timeout(
                                                    std::time::Duration::from_secs(3),
                                                    h.ensure(&rpc_c, &bridge_c, &workspace_id),
                                                )
                                                .await
                                                .unwrap_or(false)
                                            } else {
                                                true
                                            };
                                            let quote_refs = quote
                                                .as_ref()
                                                .map(|q| vec![q.message_id.clone(), q.excerpt.clone()])
                                                .unwrap_or_default();
                                            let attachments = attachments
                                                .into_iter()
                                                .map(|mut att| {
                                                    // Never send untrusted client path once Core has staged the file
                                                    // or the attachment already carries an inline body.
                                                    if (att.kind == AttachmentKind::File
                                                        && att.blob_digest.is_some())
                                                        || att.draft_blob_digest.is_some()
                                                        || att.data_url.is_some()
                                                        || att.text.is_some()
                                                    {
                                                        att.local_path = None;
                                                    }
                                                    att
                                                })
                                                .collect();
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
                                            let deadline = std::time::Duration::from_secs(25);
                                            let request = peer_contract::delivery_receipt::ScopedInputRequest {
                                                registration_id: scope.registration_id,
                                                conversation_id: scope.target_id,
                                                input: req,
                                            };
                                            if !bridge_c.current_reader(&rpc_c)
                                                || !send_check::same_source(&snap_now, &bridge_c.snapshot(), &workspace_id)
                                            {
                                                send_check::refused(&bridge_c, &workspace_id, &input_id);
                                                return;
                                            }
                                            let response = tokio::time::timeout(deadline,
                                                rpc_c.call::<peer_contract::delivery_receipt::ScopedInput>(&request))
                                                .await
                                                .unwrap_or_else(|_| Err(peer_core_rpc::LocalCoreError::Timeout {
                                                    method: "project.bot.submitInput".into(),
                                                    timeout: deadline,
                                                }));
                                            if matches!(&response, Err(peer_core_rpc::LocalCoreError::Protocol { message })
                                                if message == "UPGRADE_REQUIRED")
                                            {
                                                send_check::refused(&bridge_c, &workspace_id, &input_id);
                                                return;
                                            }
                                            // A lost answer is not evidence that the writer rolled back.
                                            let ambiguous = match &response {
                                                Err(_) => true,
                                                Ok(r) if r.ok => r.input_id.as_deref() != Some(input_id.as_str())
                                                    || r.code.is_some() || !bridge_c.current_reader(&rpc_c)
                                                    || !send_check::same_source(&snap_now, &bridge_c.snapshot(), &workspace_id),
                                                Ok(r) => r.input_id.as_deref() != Some(input_id.as_str())
                                                    || !bridge_c.current_reader(&rpc_c)
                                                    || !send_check::same_source(&snap_now, &bridge_c.snapshot(), &workspace_id)
                                                    || !matches!(r.code.as_deref(), Some(
                                                    "INVALID_INPUT" | "INVALID_INPUT_ID" | "INPUT_TOO_LARGE"
                                                    | "EMPTY_INPUT" | "RUNTIME_ATTACHMENT_UNSUPPORTED" | "UPGRADE_REQUIRED"
                                                )),
                                            };
                                            if ambiguous {
                                                send_check::unanswered(&rpc_c, &bridge_c, &snap_now, &workspace_id, &input_id).await;
                                                return;
                                            }
                                            bridge_c.settle_draft(&input_id, response.as_ref().is_ok_and(|v| v.ok));
                                            match response {
                                                Ok(resp) if resp.ok && resp.status.as_deref() == Some("queued_for_next_turn") => {
                                                    let target_conv_id = request.conversation_id;
                                                    bridge_c.update_snapshot(|s| {
                                                        if let Some(conv) = s.conversations.get_mut(&workspace_id) {
                                                            conv.local_failed_anchors.remove(&input_id);
                                                            conv.messages.retain(|m| {
                                                                m.id != input_id && m.input_id.as_deref() != Some(input_id.as_str())
                                                            });
                                                        }
                                                    });
                                                    bridge_c.hydrate_worker_queue(
                                                        crate::state::worker_queue::QueueTargetKey::main_chat(
                                                            workspace_id.clone(),
                                                            target_conv_id,
                                                        ),
                                                    );
                                                }
                                                Ok(resp) if resp.ok => {
                                                    bridge_c.update_snapshot(|s| {
                                                        if let Some(conv) = s.conversations.get_mut(&workspace_id) {
                                                            conv.local_failed_anchors.remove(&input_id);
                                                            if let Some(msg) = conv.messages.find_mut(|m| {
                                                                m.id == input_id || m.input_id.as_deref() == Some(input_id.as_str())
                                                            }) {
                                                                if !matches!(
                                                                    msg.delivery_state,
                                                                    DeliveryReceiptState::Responding
                                                                        | DeliveryReceiptState::Replied
                                                                ) {
                                                                    msg.delivery_state = if host_active {
                                                                        DeliveryReceiptState::Queued
                                                                    } else {
                                                                        DeliveryReceiptState::Blocked
                                                                    };
                                                                }
                                                                msg.cards.retain(|c| !matches!(c, ConversationCard::Failure(_)));
                                                                msg.turn_id = resp.turn_id.clone();
                                                            }
                                                        }
                                                    });
                                                    if !bridge_c.subscribed(&workspace_id) {
                                                        hydrate_single_projection(&rpc_c, &bridge_c, &workspace_id).await;
                                                    }
                                                }
                                                other => {
                                                    bridge_c.update_snapshot(|s| {
                                                        use peer_core_rpc::LocalCoreError as E;
                                                        let code = match &other {
                                                            Err(E::Rpc(r)) => format!("SUBMIT_RPC_{}", r.code),
                                                            Err(E::Timeout { .. }) => "SUBMIT_TIMEOUT".into(),
                                                            Err(E::Protocol { .. }) => "SUBMIT_PROTOCOL_ERROR".into(),
                                                            Err(E::Backpressure { .. }) => "SUBMIT_BACKPRESSURE".into(),
                                                            Err(_) => "SUBMIT_DISCONNECTED".into(),
                                                            Ok(v) => v.code.as_deref()
                                                                .filter(|c| c.len() <= 64 && c.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
                                                                .unwrap_or("SUBMIT_FAILED")
                                                                .to_owned(),
                                                        };
                                                        if let Some(conv) = s.conversations.get_mut(&workspace_id) {
                                                            // If Core already accepted/started this turn via live event or refresh,
                                                            // never regress it back into a local failure card.
                                                            let already_live = conv.live_turn.as_ref().is_some_and(|t| {
                                                                t.reply_to.iter().any(|r| r == &input_id)
                                                            });
                                                            if already_live {
                                                                return;
                                                            }
                                                            if let Some(msg) = conv.messages.find_mut(|m| {
                                                                m.id == input_id || m.input_id.as_deref() == Some(input_id.as_str())
                                                            }) {
                                                                if matches!(
                                                                    msg.delivery_state,
                                                                    DeliveryReceiptState::Queued
                                                                        | DeliveryReceiptState::WaitingForTurn
                                                                        | DeliveryReceiptState::Responding
                                                                        | DeliveryReceiptState::Replied
                                                                ) {
                                                                    return;
                                                                }
                                                                let retryable = code=="SUBMIT_BACKPRESSURE";
                                                                msg.delivery_state = DeliveryReceiptState::NeedsRecovery;
                                                                msg.cards = vec![ConversationCard::Failure(
                                                                    crate::rpc::FailureCardModel {
                                                                        cause_code: code,
                                                                        stage_label: "submit".into(),
                                                                        retryable,
                                                                        ..Default::default()
                                                                    },
                                                                )];
                                                            }
                                                        }
                                                    });
                                                }
                                            }
                                        });
                                    }
                                    Some(AppCommand::StopBotResponse {
                                        workspace_id,
                                        turn_id,
                                    }) => {
                                        let rpc_c = rpc.clone();
                                        let bridge_c = Arc::clone(&bridge);
                                        tokio::spawn(async move {
                                            let scope=delivery::Scope::bot(&bridge_c.snapshot(),&workspace_id);
                                            let result = if let Some(tid) = turn_id.as_deref() {
                                                rpc_c.stop_turn(&workspace_id, tid).await
                                            } else {
                                                rpc_c.stop_response(&workspace_id).await
                                            };
                                            scope.check(&bridge_c,result);
                                            hydrate_conversation_window(&rpc_c, &bridge_c, &workspace_id, None).await;
                                        });
                                    }
                                    Some(AppCommand::RetryInput(ws,id))=>{
                                        let rpc_c = rpc.clone();
                                        let bridge_c = Arc::clone(&bridge);
                                        let host_c = Arc::clone(&host);
                                        tokio::spawn(async move {
                                            let current=bridge_c.snapshot();
                                            let ensured = host_c.lock().await.ensure(&rpc_c,&bridge_c,&ws).await;
                                            if !ensured || !receipts::retry_input(&bridge_c,&rpc_c,&current,&ws,&id).await{
                                                bridge_c.update_snapshot(|s|s.chat_error=Some((delivery::Scope::bot(&current,&ws),if s.locale.starts_with("zh"){"重试状态已变更，正在刷新对话。"}else{"Retry state changed. Refreshing the conversation."}.into())));
                                            }
                                            hydrate_conversation_window(&rpc_c,&bridge_c,&ws,None).await;
                                            hydrate_single_projection(&rpc_c,&bridge_c,&ws).await;
                                        });
                                    }
                                    Some(AppCommand::RemoveFailedInput { .. } | AppCommand::ClearAllFailedInputs { .. }) => {}
                                    Some(AppCommand::RetryDelivery(ws))=>{
                                        let rpc_c = rpc.clone();
                                        let bridge_c = Arc::clone(&bridge);
                                        tokio::spawn(async move {
                                            let _ = delivery::recover(&rpc_c,&bridge_c,&ws,delivery::Recovery::Retry).await;
                                        });
                                    }
                                    Some(AppCommand::Recover(ws,action))=>{
                                        let rpc_c = rpc.clone();
                                        let bridge_c = Arc::clone(&bridge);
                                        tokio::spawn(async move {
                                            delivery::bounded(&rpc_c,&bridge_c,&ws,action).await;
                                        });
                                    }
                                    Some(AppCommand::RetryBotTurn {
                                        workspace_id,
                                        turn_id,
                                    }) => {
                                        if turn_id.trim().is_empty(){continue;}
                                        let rpc_c = rpc.clone();
                                        let bridge_c = Arc::clone(&bridge);
                                        tokio::spawn(async move {
                                            delivery::Scope::bot(&bridge_c.snapshot(),&workspace_id).check(&bridge_c,rpc_c.retry_turn(&workspace_id,&turn_id).await);
                                            hydrate_conversation_window(&rpc_c, &bridge_c, &workspace_id, None).await;
                                        });
                                    }
                                    Some(AppCommand::NewBotConversation(workspace_id)) => {
                                        if delivery::Scope::bot(&bridge.snapshot(),&workspace_id).check(&bridge,rpc.new_conversation(&workspace_id).await.map(|v|serde_json::json!({"ok":v.ok,"code":v.code}))) {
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
                                        binding,
                                    }) => {
                                        decisions::submit(&rpc,&bridge,AnswerDecisionRequest {binding:binding.clone(),workspace_id,matter_id,gate_id,question_id:question_id.clone(),option_id,text}).await;
                                        bridge.decision_requests.lock().unwrap_or_else(|e|e.into_inner()).remove(&(binding,question_id));
                                    }
                                    Some(AppCommand::ResolveApproval{id,row,action,path})=>{
                                        let key=(id.clone(),row.id.clone());
                                        approvals::decide(&rpc,&bridge,&id,row,action,path).await;
                                        bridge.update_snapshot(|s|{s.submitting_approvals.remove(&key);});
                                    }
                                    Some(AppCommand::DecideToolApproval {
                                        workspace_id,
                                        approval_id,
                                        is_obligation,
                                        decision,
                                    }) => {
                                        if is_obligation {
                                            delivery::Scope::bot(&bridge.snapshot(),&workspace_id).check(&bridge,rpc
                                                .decide_obligation(&DecideObligationRequest {
                                                    workspace_id: workspace_id.clone(),
                                                    grant_id: approval_id,
                                                    decision,
                                                })
                                                .await);
                                        } else {
                                            delivery::Scope::bot(&bridge.snapshot(),&workspace_id).check(&bridge,rpc
                                                .decide_approval(&DecideApprovalRequest {
                                                    workspace_id: workspace_id.clone(),
                                                    approval_id,
                                                    decision,
                                                    duration: None,
                                                })
                                                .await);
                                        }
                                        hydrate_conversation_window(&rpc, &bridge, &workspace_id, None).await;
                                    }
                                    Some(AppCommand::ActHandoff {
                                        workspace_id,
                                        handoff_id,
                                        action,
                                    }) => {
                                        delivery::Scope::bot(&bridge.snapshot(),&workspace_id).check(&bridge,rpc
                                            .act_handoff_card(&workspace_id, &handoff_id, &action)
                                            .await);
                                        hydrate_conversation_window(&rpc, &bridge, &workspace_id, None).await;
                                    }
                                    Some(AppCommand::SwitchConversationRuntime {
                                        selection,
                                        workspace_id,
                                        conversation_id,
                                        binding,
                                    }) => {
                                        let rpc_c = rpc.clone();
                                        let bridge_c = Arc::clone(&bridge);
                                        let echoes_c = Arc::clone(&echoes);
                                        pick = false;
                                        tokio::spawn(async move {
                                            let scope=delivery::Scope::bot(&bridge_c.snapshot(),&workspace_id);let clean_binding = binding.sanitized_for_rpc();
                                            let source=bridge_c.snapshot().edits.source;
                                            if clean_binding.kind=="peer" && clean_binding.model.is_some() && selection.is_none(){
                                                bridge_c.finish_pick(pick_id);
                                                bridge_c.update_snapshot(|s|s.chat_error=Some((scope,if s.locale.starts_with("zh"){"这个模型已不可用，请重新选择。"}else{"This model is no longer available. Choose again."}.into())));
                                                return;
                                            }
                                            let deadline=std::time::Duration::from_secs(10);
                                            let reply=tokio::time::timeout(deadline,rpc_c.set_conversation_runtime(&SetConversationRuntimeRequest{
                                                selection,
                                                workspace_id:workspace_id.clone(),
                                                conversation_id:conversation_id.clone(),
                                                runtime_binding:clean_binding.clone(),
                                            })).await.unwrap_or_else(|_|Err(peer_core_rpc::LocalCoreError::Timeout{method:"project.conversation.setRuntime".into(),timeout:deadline}));
                                            if !source.valid(&rpc_c,&bridge_c.snapshot()){
                                                bridge_c.finish_pick(pick_id);return;
                                            }
                                            match reply {
                                                Ok(v) if v.ok => {
                                                    let actual = v
                                                        .runtime_binding
                                                        .or(v.runtime_candidate)
                                                        .or_else(|| {
                                                            v.thread_runtime.and_then(|t| {
                                                                t.runtime_binding
                                                                    .or(t.runtime_candidate).or(t.locked_runtime)
                                                            })
                                                        })
                                                        .unwrap_or(clean_binding);
                                                    if let Ok(mut e) = echoes_c.lock() {
                                                        e.record(&workspace_id);
                                                    }
                                                    bridge_c.update_snapshot(|s|runtime_picks::bind(s,&workspace_id,conversation_id.as_deref(),&actual));
                                                    bridge_c.finish_pick(pick_id);
                                                }
                                                other=>{
                                                    bridge_c.finish_pick(pick_id);
                                                    bridge_c.update_snapshot(|s|{
                                                        let reason=match &other{
                                                            Ok(v)=>runtime_picks::rejection(v.code.as_deref().unwrap_or("SWITCH_REJECTED"),s.locale.starts_with("zh")),
                                                            Err(e)=>delivery::error(e, s.locale.starts_with("zh")),
                                                        };
                                                        s.chat_error=Some((scope,reason));
                                                    });
                                                    if other.is_err(){hydrate_conversation_window(&rpc_c,&bridge_c,&workspace_id,None).await;}
                                                }
                                            }
                                        });
                                    }
                                    Some(AppCommand::SetAccessLevel { workspace_id, level, revision }) => {
                                        save_access(&rpc, &bridge, &workspace_id, level, revision).await;
                                    }
                                    Some(AppCommand::ReadAllAccess(ids))=>{
                                        let mut tasks=tokio::task::JoinSet::new();
                                        for id in ids {
                                            let rpc=rpc.clone();let b=bridge.clone();
                                            tasks.spawn(async move{refresh_access(&rpc,&b,&id).await;});
                                            if tasks.len()>=8 {tasks.join_next().await;}
                                        }
                                        while tasks.join_next().await.is_some(){}
                                    }
                                    Some(AppCommand::BotRoster(ws,patch))=>{subagent_roster::load(&rpc,&bridge,&ws,patch,None).await;}
                                    Some(AppCommand::ReadAccess(ws))=>{refresh_access(&rpc,&bridge,&ws).await;}
                                    Some(AppCommand::SetGitDefaultBase {
                                        workspace_id,
                                        repo_key,
                                        base_ref,
                                    }) => {
                                        if delivery::check(&bridge,rpc
                                            .git_set_default_base(&workspace_id, &repo_key, &base_ref)
                                            .await) {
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
                                    Some(AppCommand::OpenGroupReceipt(ws,id))=>{
                                        if groups::refresh(&rpc,&bridge,&id,Some(&ws)).await{
                                            bridge.send_ui_command(AppCommand::SelectGroup(id.clone()));
                                            bridge.send_worker_command(AppCommand::RequestGroupWindow{group_chat_id:id,before_cursor:None});
                                        }else{failed("群聊已归档或当前不可访问，请刷新后重试。","Group archived or unavailable. Refresh and try again.");}
                                    }
                                    Some(AppCommand::RequestGroupWindow {
                                        group_chat_id,
                                        before_cursor,
                                    }) => {
                                        bridge.visit(pages::Page::Group(group_chat_id.clone()));
                                        let (rpc,bridge)=(rpc.clone(),bridge.clone());
                                        tokio::spawn(async move {hydrate_group_window(&rpc, &bridge, &group_chat_id, before_cursor.as_deref()).await;});
                                    }
                                    Some(AppCommand::NewGroupConversation{group_chat_id,operation_id})=>{
                                        if delivery::Scope::Group(group_chat_id.clone()).check(&bridge,rpc.new_group_conversation(&group_chat_id,&operation_id).await){
                                            if let Ok(mut book)=bridge.drafts.lock(){book.next_topic(&group_chat_id);}
                                            bridge.update_snapshot(|s|{s.group_threads.remove(&group_chat_id);s.draft_epoch=s.draft_epoch.wrapping_add(1);});
                                            bridge.send_worker_command(AppCommand::RequestGroupWindow{group_chat_id,before_cursor:None});
                                        }
                                    }
                                    Some(AppCommand::SendGroupMessage {
                                        attachments,
                                        answer_to,
                                        group_chat_id,
                                        operation_id,
                                        input_id,
                                        text,
                                        mentions,
                                    }) => {
                                        let accepted=delivery::Scope::Group(group_chat_id.clone()).check(&bridge,rpc
                                            .send_group_message(&SendGroupChatRequest {
                                                attachments,
                                                answer_to,
                                                group_chat_id: group_chat_id.clone(),
                                                operation_id,
                                                input_id:input_id.clone(),
                                                text,
                                                mentions,
                                                on_busy: "queue".to_owned(),
                                            })
                                            .await);
                                        bridge.settle_draft(&input_id,accepted);
                                        hydrate_group_window(&rpc, &bridge, &group_chat_id, None).await;
                                    }
                                    Some(AppCommand::StopGroupTurn {
                                        group_chat_id,
                                        turn_id,
                                    }) => {
                                        delivery::Scope::Group(group_chat_id.clone()).check(&bridge,rpc
                                            .cancel_group_turn(&CancelGroupTurnRequest {
                                                group_chat_id: group_chat_id.clone(),
                                                turn_id,
                                                scope: "turn".to_owned(),
                                            })
                                            .await);
                                        hydrate_group_window(&rpc, &bridge, &group_chat_id, None).await;
                                    }
                                    Some(AppCommand::CreateGroupChat {
                                        operation_id,
                                        title,
                                        description,
                                        member_bot_ids,
                                        coordinator_bot_id,
                                    }) => {
                                        if let Some(resp) = delivery::group(&bridge, rpc
                                            .create_group_chat(&CreateGroupChatRequest {
                                                operation_id,
                                                title,
                                                description,
                                                member_bot_ids,
                                                coordinator_bot_id,
                                            })
                                            .await) {
                                            bridge.send_ui_command(AppCommand::CloseGroupEditor(None));
                                            let snap = match rpc.bootstrap().await {
                                                Ok(s) => s,
                                                Err(e) => {
                                                    delivery::check::<serde_json::Value>(&bridge, Err(e));
                                                    continue;
                                                }
                                            };
                                            hydrate_bootstrap_and_sidecars(&rpc, &bridge, snap).await;
                                            if let Some(meta) = resp.meta {
                                                bridge.send_worker_command(AppCommand::RequestGroupWindow{group_chat_id:meta.id.clone(),before_cursor:None});bridge.send_ui_command(AppCommand::SelectGroup(meta.id));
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
                                        if delivery::group(&bridge, rpc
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
                                            .await).is_some() {
                                            bridge.send_ui_command(AppCommand::CloseGroupEditor(Some(group_chat_id.clone())));
                                            let snap = match rpc.bootstrap().await {
                                                Ok(s) => s,
                                                Err(e) => {
                                                    delivery::check::<serde_json::Value>(&bridge, Err(e));
                                                    continue;
                                                }
                                            };
                                            hydrate_bootstrap_and_sidecars(&rpc, &bridge, snap).await;
                                        }
                                    }
                                    Some(AppCommand::ArchiveGroupChat {
                                        group_chat_id,
                                        operation_id,
                                        expected_revision,
                                    }) => {
                                        if delivery::group(&bridge, rpc
                                            .archive_group_chat(&ArchiveGroupChatRequest {
                                                group_chat_id: group_chat_id.clone(),
                                                operation_id,
                                                expected_revision,
                                            })
                                            .await).is_some() {
                                            bridge.send_ui_command(AppCommand::CloseGroupEditor(Some(group_chat_id)));
                                            let snap = match rpc.bootstrap().await {
                                                Ok(s) => s,
                                                Err(e) => {
                                                    delivery::check::<serde_json::Value>(&bridge, Err(e));
                                                    continue;
                                                }
                                            };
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
                                            if let Ok(prefs) = rpc.update_global_preferences(None, Some(next_pinned)).await && prefs.ok {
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
                                    Some(AppCommand::CheckChanges(ws))=>{
                                        let rpc_c = rpc.clone();
                                        let bridge_c = Arc::clone(&bridge);
                                        tokio::spawn(async move { workbench::refresh_changes(&rpc_c,&bridge_c,&ws).await; });
                                    }
                                    Some(AppCommand::MoreMatterEvents(ws,id))=>{
                                        let rpc_c = rpc.clone();
                                        let bridge_c = Arc::clone(&bridge);
                                        tokio::spawn(async move { workbench::more_events(&rpc_c,&bridge_c,&ws,&id).await; });
                                    }
                                    Some(AppCommand::MarkBotRead(ws))=>{
                                        if delivery::check(&bridge,rpc.mark_read(&ws).await){
                                            bridge.update_snapshot(|s|if let Some(b)=s.bots.iter_mut().find(|b|b.workspace_id==ws){b.state.unread=0;});
                                        }
                                    }
                                    Some(AppCommand::ReverifyMatterSession {workspace_id,matter_id,params})=>{
                                        let ok = match serde_json::from_value::<peer_contract::responses::VerifySessionParams>(params) {
                                            Ok(req) => rpc.call::<peer_contract::registry::ProjectBotVerifySession>(&req).await.is_ok_and(|v| v.ok),
                                            Err(_) => false,
                                        };
                                        if !ok {failed("未能重新核验，请刷新任务书核对结果及核验状态。","Review not confirmed. Refresh the task to check its result.");}
                                        hydrate_matter_detail(&rpc,&bridge,&workspace_id,&matter_id,HydrationOrigin::BackgroundSync).await;
                                    }
                                    Some(AppCommand::StopMatterSession(ws,id,session))=>{
                                        let valid=bridge.snapshot().matter_details.get(&id).is_some_and(|d|d.workspace_id==ws && !session.is_empty() && d.runs.iter().any(|r|r.session_id==session && r.is_active()));
                                        if valid {
                                            delivery::check(&bridge, rpc.call::<peer_contract::registry::ProjectBotCancelSession>(&peer_contract::params::ProjectBotCancelSessionParams { workspace_id: Some(ws.clone()), session_id: Some(session), reason: None }).await);
                                        }else{failed("执行状态已变化，已请求刷新","Run state changed. Refresh requested.");}
                                        hydrate_matter_detail(&rpc,&bridge,&ws,&id,HydrationOrigin::BackgroundSync).await;
                                    }
                                    Some(AppCommand::LoadMatterDetail {
                                        workspace_id,
                                        matter_id,
                                    }) => {
                                        let rpc_c = rpc.clone();
                                        let bridge_c = Arc::clone(&bridge);
                                        tokio::spawn(async move {
                                            hydrate_matter_detail(&rpc_c, &bridge_c, &workspace_id, &matter_id, HydrationOrigin::UserOpen).await;
                                        });
                                    }
                                    Some(AppCommand::CloseMatter {
                                        expected_revision,
                                        workspace_id,
                                        matter_id,
                                        operation_id,
                                    }) => {
                                        let preview = match rpc.matter_close_preview(&workspace_id, &matter_id).await{Ok(v)=>Some(v),Err(e)=>{delivery::check::<serde_json::Value>(&bridge,Err(e));continue}};
                                        if !preview.as_ref().is_some_and(|p|p.ok && p.revision==expected_revision && p.closing_blockers.is_empty()) {
                                            hydrate_matter_detail(&rpc,&bridge,&workspace_id,&matter_id,HydrationOrigin::BackgroundSync).await;
                                            if let Some(code)=preview.and_then(|p|p.code){bridge.update_snapshot(|s|s.command_error=Some(delivery::safe_message(&code)))}else{failed("任务仍有未完成的结案条件","Outstanding requirements prevent closing this task")};
                                            continue;
                                        }
                                        let (rev, brief_rev) = preview
                                            .as_ref()
                                            .map(|p| (p.revision, p.brief_revision))
                                            .unwrap_or((1, None));
                                        delivery::check(&bridge,rpc
                                            .matter_close(&MatterCloseRequest {
                                                workspace_id: workspace_id.clone(),
                                                matter_id: matter_id.clone(),
                                                revision: rev,
                                                brief_revision: brief_rev,
                                                operation_id,
                                                summary: None,
                                            })
                                            .await);
                                        hydrate_matter_detail(&rpc, &bridge, &workspace_id, &matter_id, HydrationOrigin::BackgroundSync).await;
                                        hydrate_single_projection(&rpc, &bridge, &workspace_id).await;
                                    }
                                    Some(AppCommand::RequestCheckouts(ws))=>{
                                        let rpc_c = rpc.clone();
                                        let bridge_c = Arc::clone(&bridge);
                                        tokio::spawn(async move {
                                            refresh_checkouts(&rpc_c,&bridge_c,&ws).await;
                                            bridge_c.checkout_requests.lock().unwrap_or_else(|e|e.into_inner()).remove(&ws);
                                        });
                                    }
                                    Some(AppCommand::OwnerRemoveCheckout(ws,id,action,request))=>{
                                        remove_checkout(&rpc,&bridge,&ws,&id,action,request).await;
                                    }
                                    Some(AppCommand::ReviewWorkerExit(ws,id,sessions))=>{
                                        static REVIEW_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
                                        let mut ok_count = 0usize;
                                        let mut fail_count = 0usize;
                                        let mut fail_reasons = Vec::new();
                                        let session_count = sessions.len();
                                        for session in &sessions {
                                            match rpc.review_worker_exit(&ws, session).await {
                                                Ok(v) if v.ok => {
                                                    ok_count += 1;
                                                }
                                                Ok(v) => {
                                                    fail_count += 1;
                                                    if let Some(reason) = v.reason.or(v.code).filter(|s| !s.trim().is_empty()) {
                                                        fail_reasons.push(reason);
                                                    }
                                                }
                                                Err(e) => {
                                                    fail_count += 1;
                                                    fail_reasons.push(delivery::error(&e, true));
                                                }
                                            }
                                        }
                                        // Unconditionally refresh checkouts so candidates with a non-empty `matterId`
                                        // update immediately after review (r45 Chain F).
                                        refresh_checkouts(&rpc, &bridge, &ws).await;
                                        if !id.is_empty() {
                                            hydrate_matter_detail(&rpc, &bridge, &ws, &id, HydrationOrigin::BackgroundSync).await;
                                        }
                                        hydrate_single_projection(&rpc, &bridge, &ws).await;
                                        let seq = REVIEW_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                        let refreshed = bridge.snapshot().fenced_checkouts.get(&ws).and_then(|rows| {
                                            rows.iter().find(|r| {
                                                (!id.is_empty() && r["matterId"].as_str() == Some(id.as_str()))
                                                    || sessions.iter().any(|sid| {
                                                        r["fenceSessionIds"]
                                                            .as_array()
                                                            .is_some_and(|arr| arr.iter().any(|x| x.as_str() == Some(sid.as_str())))
                                                    })
                                            }).cloned()
                                        });
                                        let zh = bridge.snapshot().locale.starts_with("zh");
                                        let (msg, is_err) = if let Some(row) = refreshed {
                                            if row["canOwnerManualClear"] == true {
                                                let txt = if zh {
                                                    "复核完成：已无运行占用，可安全清理或解除记录"
                                                } else {
                                                    "Review complete: no live usage remains. Safe to clear."
                                                };
                                                (txt.to_owned(), false)
                                            } else {
                                                let mut blockers = Vec::new();
                                                if row["activeRunPresent"] == true {
                                                    blockers.push(if zh { "活跃运行" } else { "active run" });
                                                }
                                                if row["liveProcessDetected"] == true {
                                                    blockers.push(if zh { "存活进程" } else { "live process" });
                                                }
                                                if let Some(ports) = row["listeningPorts"].as_array().filter(|p| !p.is_empty()) {
                                                    let plist: Vec<String> = ports.iter().filter_map(|p| p.as_u64().map(|n| n.to_string())).take(4).collect();
                                                    if !plist.is_empty() {
                                                        blockers.push(if zh { "监听端口" } else { "listening ports" });
                                                    }
                                                }
                                                if blockers.is_empty() && row["legacyMissingProof"] == true {
                                                    blockers.push(if zh { "缺少退出证明" } else { "missing exit proof" });
                                                }
                                                let detail = if !blockers.is_empty() {
                                                    blockers.join(if zh { "、" } else { ", " })
                                                } else if !fail_reasons.is_empty() {
                                                    fail_reasons.join(" / ")
                                                } else if zh {
                                                    "仍需核实退出状态".into()
                                                } else {
                                                    "exit verification pending".into()
                                                };
                                                let txt = if zh {
                                                    format!("复核完成：仍受 {detail} 阻塞，目录保持隔离")
                                                } else {
                                                    format!("Review complete: still blocked by {detail}. Isolation remains.")
                                                };
                                                (txt, true)
                                            }
                                        } else if fail_count == 0 && (ok_count > 0 || session_count == 0) {
                                            let txt = if zh {
                                                "复核完成：已解除占用并刷新列表"
                                            } else {
                                                "Review complete: clearance verified and list refreshed."
                                            };
                                            (txt.to_owned(), false)
                                        } else {
                                            let txt = if zh {
                                                "尚未核实执行退出，目录继续隔离"
                                            } else {
                                                "Exit could not be verified. Isolation remains in place."
                                            };
                                            (txt.to_owned(), true)
                                        };
                                        bridge.update_snapshot(|s| {
                                            s.checkout_review_notice = Some((seq, msg, is_err));
                                        });
                                    }
                                    Some(AppCommand::ForceCloseMatter {
                                        expected_revision,
                                        workspace_id,
                                        matter_id,
                                        operation_id,
                                        force_reason,
                                    }) => {
                                        let preview = match rpc.matter_close_preview(&workspace_id, &matter_id).await{Ok(v)=>Some(v),Err(e)=>{delivery::check::<serde_json::Value>(&bridge,Err(e));continue}};
                                        if !preview.as_ref().is_some_and(|p|p.ok && p.revision>0 && p.revision==expected_revision && !p.closing_blockers.is_empty() && bridge.snapshot().matter_details.get(&matter_id).is_some_and(|d|d.workspace_id==workspace_id && d.revision==expected_revision && d.closing_blockers==p.closing_blockers)) {
                                            hydrate_matter_detail(&rpc,&bridge,&workspace_id,&matter_id,HydrationOrigin::BackgroundSync).await;
                                            if let Some(code)=preview.and_then(|p|p.code){bridge.update_snapshot(|s|s.command_error=Some(delivery::safe_message(&code)))}else{failed("任务仍有未完成的结案条件","Outstanding requirements prevent closing this task")};
                                            continue;
                                        }
                                        let (rev, brief_rev, _blockers) = preview
                                            .as_ref()
                                            .map(|p| (p.revision, p.brief_revision, p.closing_blockers.clone()))
                                            .unwrap_or((1, None, Vec::new()));
                                        delivery::check(&bridge,rpc
                                            .matter_force_close(&MatterForceCloseRequest {
                                                workspace_id: workspace_id.clone(),
                                                matter_id: matter_id.clone(),
                                                revision: rev,
                                                brief_revision: brief_rev,
                                                operation_id,
                                                force_reason: force_reason.clone(),
                                                reconcile_unknown: false,
                                            })
                                            .await);
                                        hydrate_matter_detail(&rpc, &bridge, &workspace_id, &matter_id, HydrationOrigin::BackgroundSync).await;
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
                                        hydrate_matter_detail(&rpc, &bridge, &workspace_id, &matter_id, HydrationOrigin::BackgroundSync).await;
                                    }
                                    Some(AppCommand::HandoffMatterRuntime {
                                        workspace_id,
                                        matter_id,
                                        operation_id,
                                        target_runtime,
                                        instruction,
                                    }) => {
                                        delivery::check(&bridge,rpc
                                            .matter_handoff_runtime(&MatterHandoffRuntimeRequest {
                                                workspace_id: workspace_id.clone(),
                                                matter_id: matter_id.clone(),
                                                operation_id,
                                                target_runtime,
                                                instruction,
                                                preview_token: None,
                                                revision:bridge.snapshot().matter_details.get(&matter_id).filter(|m|m.workspace_id==workspace_id).map(|m|m.revision),
                                            }).await);
                                        hydrate_matter_detail(&rpc, &bridge, &workspace_id, &matter_id, HydrationOrigin::BackgroundSync).await;
                                    }
                                    Some(AppCommand::ResolveWorktreeHandoff {
                                        workspace_id,
                                        matter_id,
                                        operation_id,
                                        action,
                                    }) => {
                                        delivery::check(&bridge,rpc
                                            .worktree_handoff_resolve(&MatterWorktreeHandoffRequest {
                                                workspace_id: workspace_id.clone(),
                                                matter_id: matter_id.clone(),
                                                operation_id,
                                                action: action.clone(),
                                                cleanup_worktree: action == "merge",
                                            })
                                            .await);
                                        hydrate_matter_detail(&rpc, &bridge, &workspace_id, &matter_id, HydrationOrigin::BackgroundSync).await;
                                        hydrate_single_projection(&rpc, &bridge, &workspace_id).await;
                                    }
                                    Some(AppCommand::RetryMatterFinalization {
                                        workspace_id,
                                        matter_id,
                                        operation_id,
                                    }) => {
                                        let data=decisions::finalization(&bridge.snapshot(),&workspace_id,&matter_id,&operation_id);
 let ok=if let Some(data)=data {
     match serde_json::from_value::<peer_contract::responses::ProjectionActionParams>(data) {
         Ok(req) => rpc.call::<peer_contract::registry::ProjectBotReopenFinalization>(&req).await.is_ok_and(|v| v.status.as_deref() == Some("committed")),
         Err(_) => false,
     }
 }else{false};
 if !ok {bridge.update_snapshot(|s|s.command_error=Some("收尾操作未确认，请刷新任务书核对。".into()));}
 hydrate_single_projection(&rpc,&bridge,&workspace_id).await;
                                        hydrate_matter_detail(&rpc, &bridge, &workspace_id, &matter_id, HydrationOrigin::BackgroundSync).await;
                                    }
                                    Some(AppCommand::LoadDirectory(ws,path))=>{
                                        let rpc_c = rpc.clone();
                                        let bridge_c = Arc::clone(&bridge);
                                        tokio::spawn(async move { workbench::load(&rpc_c,&bridge_c,&ws,&path).await; });
                                    }
                                    Some(AppCommand::LoadPage(ws,id))=>{
                                        let rpc_c = rpc.clone();
                                        let bridge_c = Arc::clone(&bridge);
                                        tokio::spawn(async move { workbench::page(&rpc_c,&bridge_c,&ws,&id).await; });
                                    }
                                    Some(AppCommand::OpenWorkspaceFile { workspace_id, path }) => {
                                        let rpc_c = rpc.clone();
                                        let bridge_c = Arc::clone(&bridge);
                                        tokio::spawn(async move {
                                            handle_open_workspace_file_rpc(&rpc_c, &bridge_c, &workspace_id, &path, false).await;
                                        });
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
                                            failed("外部文件预览请求已失效","External preview request expired")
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
                                            {
                                            let (lease, draft) = match rpc.open_editor(&workspace_id, &doc).await {
                                                Ok(result) => result,
                                                Err(error) => { edit_error(&bridge,error); continue; }
                                            };
                                            leases.insert(workspace_id.clone(), lease);
                                            bridge.update_snapshot(|s| {
                                                s.workbench_workspaces.entry(workspace_id).or_default().edit_draft = Some(draft)
                                            });
                                        } else {
                                            failed("无法打开编辑草稿，请核对文件版本","Cannot open draft. Check file version")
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
                                            {
                                            let rev = match lease.apply(&rpc, Some(&text), None).await {
                                                Ok(result) => result,
                                                Err(error) => { edit_error(&bridge,error); continue; }
                                            };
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
                                            failed("草稿未写入，请检查编辑会话和版本","Draft write failed. Check the edit session and version")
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
                                            {
                                            let _ = match lease.apply(&rpc, None, Some(&operation_id)).await {
                                                Ok(result) => result,
                                                Err(error) => { edit_error(&bridge,error); continue; }
                                            };
                                            bridge.update_snapshot(|s| {
                                                s.command_error =
                                                    Some(if s.locale.starts_with("zh"){"已提交，等待授权或执行结果"}else{"Submitted. Awaiting approval or execution."}.into())
                                            });
                                        } else {
                                            failed("无法提交，请先保存草稿并检查编辑会话","Cannot submit. Save the draft and check the editing session")
                                        }
                                    }
                                    Some(AppCommand::DiscardResourceEditDraft { workspace_id }) => {
                                        if let Some(lease) = leases.get_mut(&workspace_id)
                                            {
                                            let _ = match lease.apply(&rpc, None, None).await {
                                                Ok(result) => result,
                                                Err(error) => { edit_error(&bridge,error); continue; }
                                            };
                                            leases.remove(&workspace_id);
                                            bridge.update_snapshot(|s| {
                                                s.workbench_workspaces.entry(workspace_id).or_default().edit_draft = None
                                            });
                                        } else {
                                            failed("无法释放草稿，请检查编辑会话","Cannot release the draft. Check the editing session")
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
                                            s.command_error = Some(if s.locale.starts_with("zh"){"此结果暂不支持清理"}else{"Cleanup is unavailable for this result."}.into())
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
                                    Some(cmd @ (AppCommand::SavePreferencesAt{..}|AppCommand::SetLocale{..}|AppCommand::SetEmergencyStopHotkey(_)|AppCommand::SetSyncRuntimeQuotas(_)))=>{let _=preference_tx.send(cmd);}
                                    Some(AppCommand::SetTheme(mode)) => {
                                        let s=bridge.snapshot();
                                        let mut edit=crate::state_wave4::edits::Intent::new(s.edits.source);
                                        edit.push(&s.edits.revisions,"appearance.mode",serde_json::json!(if mode==FrostTheme::Paper{"light"}else{"dark"}));
                                        let _=preference_tx.send(AppCommand::SavePreferencesAt{seq:s.appearance_seq,edit});
                                    }
                                    Some(AppCommand::Shutdown { shutdown_if_last }) => {
                                        let _ = if shutdown_if_last {rpc.shutdown(true).await}else{rpc.shutdown_if_idle().await};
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
                                                .update_snapshot(|s| s.command_error = Some(if s.locale.starts_with("zh"){"更新服务不可用"}else{"Updates unavailable"}.into()));
                                        }
                                    }
                                    Some(
                                        cmd @ (AppCommand::SetTrayPopoverOpen(_)
                                        | AppCommand::HandleNotificationClick(_)
                                        | AppCommand::QuitApplication),
                                    ) => bridge.send_ui_command(cmd),
                                    Some(wave4_cmd) => {
                                        let rpc_c = rpc.clone();
                                        let bridge_c = Arc::clone(&bridge);
                                        let settle_after = pick;
                                        pick = false;
                                        tokio::spawn(async move {
                                            Box::pin(crate::state_wave4::handle_wave4_worker_command(
                                                &rpc_c, &bridge_c, wave4_cmd,
                                            ))
                                            .await;
                                            if settle_after {
                                                bridge_c.finish_pick(pick_id);
                                            }
                                        });
                                    }
                                }
                                if pick{bridge.finish_pick(pick_id);}
                            }
                            ev = events.recv() => {
                                if !matches!(ev,Ok(LocalCoreEvent::Notification{..}))
                                    && let Ok(mut e) = echoes.lock()
                                {
                                    *e = Default::default();
                                }
                                match ev {
                                    Ok(LocalCoreEvent::ResyncRequired { lagged }) => {
                                        let _=bridge.stream_updates.send(String::new());
                                        bridge.drop_subscriptions();
                                        bridge.update_snapshot(|s| {
                                            s.resync_count = s.resync_count.saturating_add(lagged.max(1));
                                        });
                                        let rpc_c = rpc.clone();
                                        let bridge_c = Arc::clone(&bridge);
                                        tokio::spawn(async move {
                                            match rpc_c.bootstrap().await {
                                                Ok(snap)=>{
                                                        resync_open_conversations(&rpc_c,&bridge_c,snap).await;
                                                        send_check::reconcile(&rpc_c, &bridge_c).await;
                                                    },
                                                Err(err)=>bridge_c.update_snapshot(|s|s.command_error=Some(startup::reason(&err,s.locale.starts_with("zh")).into()))
                                            }
                                        });
                                    }
                                    Ok(LocalCoreEvent::StateChanged(state)) => match state {
                                        ConnectionState::Connected {
                                            generation,
                                            pid,
                                            server_version,
                                            ..
                                        } => {
                                            host.lock().await.begin(&rpc,&bridge);
                                            bridge.update_snapshot(|s| {
                                                if generation<s.generation {return}
                                                s.connected = true;
                                                s.reconnecting = false;
                                                s.generation = generation;
                                                s.daemon_pid = pid;
                                                s.server_version = server_version;
                                                s.last_error = None;
                                            });
                                            let rpc_c = rpc.clone();
                                            let bridge_c = Arc::clone(&bridge);
                                            tokio::spawn(async move {
                                                match rpc_c.bootstrap().await {
                                                    Ok(snap)=>{
                                                        resync_open_conversations(&rpc_c,&bridge_c,snap).await;
                                                        send_check::reconcile(&rpc_c, &bridge_c).await;
                                                    },
                                                    Err(err)=>bridge_c.update_snapshot(|s|s.command_error=Some(startup::reason(&err,s.locale.starts_with("zh")).into()))
                                                }
                                            });
                                        }
                                        ConnectionState::Reconnecting { attempt } => {
                                            host.lock().await.reset();
                                            bridge.drop_subscriptions();
                                            bridge.update_snapshot(|s| {
                                                s.connected = false;
                                                s.reconnecting = true;
                                                s.connection_label = format!("reconnecting:{attempt}");
                                            });
                                        }
                                        ConnectionState::Disconnected { reason } => {
                                            bridge.drop_subscriptions();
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
                                        if method.starts_with("chat:stream:"){
                                            let _=bridge.stream_updates.send(params["conversationId"].as_str().unwrap_or_default().to_owned());
                                        }
                                        if method=="project.bot.changed" && params["changeKind"]=="subagent_roster"{
                                            if let Some(ws)=params["workspaceIds"][0].as_str().map(str::to_owned){
                                                let rpc_c = rpc.clone();
                                                let bridge_c = Arc::clone(&bridge);
                                                let receipt = subagent_roster::event_receipt(params);
                                                tokio::spawn(async move {
                                                    subagent_roster::load(&rpc_c,&bridge_c,&ws,None,receipt.as_ref()).await;
                                                });
                                            }
                                            continue;
                                        }
                                        if echoes.lock().is_ok_and(|mut e| e.consume(&method,&params)){continue;}
                                        if method=="settings.changed" && params["partial"].as_object().is_some_and(|m|m.len()==1 && (m.contains_key("desktopRosterPins")||m.contains_key("desktopColumnWidths"))){
                                            if let Ok(partial) = serde_json::from_value::<peer_contract::responses::UserSettings>(params["partial"].clone()) {
                                                bridge.update_snapshot(|s| layout::apply(s, &partial));
                                            }
                                            continue;
                                        }
                                        if method=="settings.changed" && params["partial"].as_object().is_some_and(|m|m.len()==1 && (m.contains_key("onboardingCompleted")||m.contains_key("syncRuntimeQuotas"))){
                                            if let Ok(partial) = serde_json::from_value::<peer_contract::responses::UserSettings>(params["partial"].clone()) {
                                                bridge.update_snapshot(|s| {
                                                    if let Some(v) = partial.onboarding_completed {
                                                        s.settings_state.onboarding_completed = Some(v);
                                                    }
                                                    if let Some(v) = partial.sync_runtime_quotas {
                                                        s.settings_state.sync_runtime_quotas = v;
                                                    }
                                                });
                                            }
                                            continue;
                                        }
                                        if method=="settings.changed" && params["partial"].as_object().is_some_and(|m|m.len()==1 && m.contains_key("modelRouting")){
                                            let rpc_c = rpc.clone();
                                            let bridge_c = Arc::clone(&bridge);
                                            tokio::spawn(async move {
                                                if let Ok(raw)=rpc_c.model_routing_get().await{
                                                    bridge_c.update_snapshot(|s|s.model_routing=crate::rpc::decode_model_routing(&raw,&s.model_routing));
                                                }
                                            });
                                            continue;
                                        }
                                        if matches!(method.as_str(),"project.bot.obligationGrants"|"project.bot.approvalChanged"|"project.bot.approvals"){
                                            if let Some(ws)=params["workspaceId"].as_str().map(str::to_owned){
                                                let rpc_c = rpc.clone();
                                                let bridge_c = Arc::clone(&bridge);
                                                tokio::spawn(async move { approvals::refresh(&rpc_c,&bridge_c,&ws).await; });
                                            }
                                            continue;
                                        }
                                        if method == crate::rpc::BOT_CHANGED {
                                            let rpc_c = rpc.clone();
                                            let bridge_c = Arc::clone(&bridge);
                                            let params_c = params.clone();
                                            tokio::spawn(async move {
                                                if let Ok(bots)=rpc_c.roster_with_paths(&bridge_c.snapshot().bots,None).await {
                                                    bridge_c.update_snapshot(|s|s.bots=bots);
                                                }
                                                delivery::changed(&rpc_c,&bridge_c,&params_c).await;
                                            });
                                        }
                                        if matches!(
                                            method.as_str(),
                                            peer_contract::registry::PROJECT_BOT_ACTIVITY
                                                | peer_contract::registry::PROJECT_BOT_PROJECTION_DELTA
                                                | peer_contract::registry::PROJECT_BOT_CONVERSATION_CHANGED
                                        ) {
                                            if let Err(err)=notifications::dispatch(&rpc,&bridge,&method,params).await {
                                                tracing::warn!(method=%method,error=%err,"invalid Core notification");
                                            }
                                        } else {
                                            let rpc_c = rpc.clone();
                                            let bridge_c = Arc::clone(&bridge);
                                            tokio::spawn(async move {
                                                if let Err(err)=notifications::dispatch(&rpc_c,&bridge_c,&method,params).await {
                                                    tracing::warn!(method=%method,error=%err,"invalid Core notification");
                                                    if let Ok(snap) = rpc_c.bootstrap().await {
                                                        resync_open_conversations(&rpc_c, &bridge_c, snap).await;
                                                    }
                                                }
                                            });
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
                            _ = tokio::task::yield_now(), if dirty.pending() => {dirty.drain_one(&rpc,&bridge).await;}
                        }
                    }
                }));
            })
            .is_err(){self.boot_failed(peer_core_rpc::LocalCoreError::SpawnFailed{message:"worker".into()});}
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

async fn resync_open_conversations(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    snap: BootstrapSnapshot,
) {
    if snap.connection_generation.max(1) < bridge.snapshot().generation {
        return;
    }
    let bots = snap.bots.clone();
    apply_bootstrap(bridge, snap);
    // Reconnect and lag recovery must also repair open threads outside the startup shortlist.
    let current = bridge.snapshot();
    for bot in bots.iter().skip(2).filter(|b| !b.is_global()) {
        let ws = &bot.workspace_id;
        if current
            .conversations
            .get(ws)
            .is_some_and(|c| c.read.confirmed)
        {
            hydrate_conversation_window(rpc, bridge, ws, None).await;
            hydrate_single_projection(rpc, bridge, ws).await;
        }
    }
    for (id, thread) in &current.group_threads {
        if thread.read.confirmed {
            hydrate_group_window(rpc, bridge, id, None).await;
        }
    }
    for detail in current.matter_details.values().filter(|d| !d.decision_only) {
        hydrate_matter_detail(
            rpc,
            bridge,
            &detail.workspace_id,
            &detail.matter_id,
            HydrationOrigin::BackgroundSync,
        )
        .await;
    }
    hydrate_sidecars(rpc, bridge, bots).await;
}

async fn hydrate_bootstrap_and_sidecars(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    snap: BootstrapSnapshot,
) {
    let bots_snapshot = snap.bots.clone();
    apply_bootstrap(bridge, snap);
    hydrate_sidecars(rpc, bridge, bots_snapshot).await;
}

pub(crate) fn default_bot(bots: &[BotListItem]) -> Option<&BotListItem> {
    bots.iter().find(|b| b.is_global()).or_else(|| bots.first())
}

async fn hydrate_sidecars(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    bots_snapshot: Vec<BotListItem>,
) {
    // The shell selects Peer by identity regardless of roster order. Load its
    // history before unrelated model discovery, projections or worktree probes.
    let primary = default_bot(&bots_snapshot);
    if let Some(bot) = primary {
        hydrate_conversation_window(rpc, bridge, &bot.workspace_id, None).await;
        hydrate_single_projection(rpc, bridge, &bot.workspace_id).await;
    }

    // Hydrate all Settings / Providers / Peer Core model catalog / Routing / Usage / Security /
    // Remote / Capabilities / Automations domains via 2-phase hydration (fast local-disk data
    // publishes in <50ms, then single external CLI probe enriches runtime capabilities).
    Box::pin(crate::state_wave4::hydrate_wave4_domains_rpc(rpc, bridge)).await;

    // Fetch authoritative Matter projections, initial conversation window, access policy,
    // git worktree baseline, and any custom avatars for the first few active Bots.
    for (idx, bot) in bots_snapshot.iter().take(6).enumerate() {
        let is_primary = primary.is_some_and(|current| current.workspace_id == bot.workspace_id);
        if !is_primary {
            if idx < 2 {
                hydrate_conversation_window(rpc, bridge, &bot.workspace_id, None).await;
            }
            hydrate_single_projection(rpc, bridge, &bot.workspace_id).await;
        }
        if idx < 2 {
            refresh_access(rpc, bridge, &bot.workspace_id).await;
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

fn conversation_request(workspace_id: &str, before: Option<String>) -> ReadConversationRequest {
    ReadConversationRequest {
        workspace_id: workspace_id.to_owned(),
        conversation_id: None,
        before,
        limit: Some(50),
        view: Some("interactions".to_owned()),
        include_quiet_feed: Some(true),
        source_version: None,
        delta_cursor: None,
        process_for: None,
    }
}

/// Local writer admission failed before enqueuing. A missing receipt is never this proof.
pub(crate) fn safely_dismissible(msg: &ConversationMessage) -> bool {
    is_local_submit_failure(msg)
        && !msg.id.is_empty()
        && matches!(msg.cards.as_slice(), [ConversationCard::Failure(f)] if f.cause_code=="SUBMIT_BACKPRESSURE" && f.retryable)
}

pub(crate) fn is_local_submit_failure(msg: &ConversationMessage) -> bool {
    msg.role == ConversationRole::User
        && msg.delivery_state == DeliveryReceiptState::NeedsRecovery
        && msg.cards.iter().any(|card| match card {
            ConversationCard::Failure(f) => {
                f.stage_label == "submit"
                    || f.stage_label == "project.bot.submitInput"
                    || f.cause_code.starts_with("SUBMIT_")
                    || matches!(
                        f.cause_code.as_str(),
                        "INPUT_QUEUE_UNAVAILABLE" | "PROJECT_IO_BUSY"
                    )
            }
            _ => false,
        })
}

pub(crate) fn optimistic_input(
    s: &mut RuntimeSnapshot,
    workspace_id: &str,
    input_id: &str,
    text: &str,
    quote: Option<QuoteReference>,
    attachments: &[ComposerAttachmentPayload],
) {
    let conv = s.conversations.entry(workspace_id.to_owned()).or_default();
    conv.dismissed_failed_inputs.remove(input_id);
    // In-place retry: reuse the existing user row slot so retrying NEVER stacks duplicate bubbles.
    if let Some(existing) = conv.messages.find_mut(|m| {
        m.role == ConversationRole::User
            && (m.id == input_id || m.input_id.as_deref() == Some(input_id))
    }) {
        existing.delivery_state = DeliveryReceiptState::Sending;
        existing
            .cards
            .retain(|c| !matches!(c, ConversationCard::Failure(_)));
        existing.content = text.to_owned();
        existing.quote = quote;
        existing.attachments = attachments.to_vec();
        return;
    }
    let now_ms = chrono::Utc::now().timestamp_millis();
    let anchor_after_id = conv
        .messages
        .iter()
        .rev()
        .find(|m| {
            !matches!(
                m.delivery_state,
                DeliveryReceiptState::NeedsRecovery | DeliveryReceiptState::Sending
            ) && !m.id.starts_with("live:")
        })
        .map(|m| m.id.clone());
    conv.local_failed_anchors
        .insert(input_id.to_owned(), (now_ms, anchor_after_id));
    let details = crate::rpc::conversation::ReplyDetails {
        created_ms: Some(now_ms),
        ..Default::default()
    };
    conv.messages.push(ConversationMessage {
        id: input_id.to_owned(),
        turn_id: None,
        input_id: Some(input_id.to_owned()),
        role: ConversationRole::User,
        content: text.to_owned(),
        timestamp_label: current_hhmm(),
        time_divider: None,
        quote,
        attachments: attachments.to_vec(),
        delivery_state: DeliveryReceiptState::Sending,
        quiet_steps: Vec::new(),
        quiet_elapsed_label: None,
        cards: Vec::new(),
        streaming: false,
        runtime_kind: None,
        runtime_manifest_id: None,
        details,
        reply_to: Vec::new(),
    });
}
impl GroupThreadState {
    pub fn answer_target(&self) -> Option<crate::rpc::group::GroupAnswer> {
        let turn = self.active_turn_id.as_ref()?;
        let row = self.events.iter().rev().find(|e| {
            e.turn_id.as_ref() == Some(turn)
                && (e.kind == crate::rpc::group::GroupEventKind::TurnState
                    || e.turn_state.as_deref() == Some("answer"))
        })?;
        if row.turn_state.as_deref() != Some("waiting_input") {
            return None;
        }
        Some(crate::rpc::group::GroupAnswer {
            turn_id: turn.clone(),
            question_id: row.question_id.clone()?,
        })
    }
    fn reconcile_activity(&mut self) {
        use crate::rpc::group::GroupEventKind;
        self.active_turn_id = None;
        self.streaming_bot_ids.clear();
        for e in &self.events {
            if e.kind == GroupEventKind::ContextBoundary {
                self.active_turn_id = None;
                self.streaming_bot_ids.clear();
                continue;
            }
            let Some(turn) = &e.turn_id else {
                continue;
            };
            if e.kind == GroupEventKind::TurnState
                || (e.kind == GroupEventKind::BotMessage
                    && e.author_kind == GroupEventAuthorKind::Bot
                    && e.author_bot_id.is_some()
                    && e.turn_state.as_deref() == Some("accepted"))
                || (e.kind == GroupEventKind::UserInput
                    && e.turn_state.as_deref() == Some("accepted"))
            {
                if matches!(
                    e.turn_state.as_deref(),
                    Some("completed" | "failed" | "cancelled" | "unknown")
                ) {
                    if self.active_turn_id.as_ref() == Some(turn) {
                        self.active_turn_id = None;
                        self.streaming_bot_ids.clear();
                    }
                    continue;
                }
                self.active_turn_id = Some(turn.clone());
                self.streaming_bot_ids.clear();
            }
            if self.active_turn_id.as_ref() == Some(turn)
                && let Some(bot) = &e.author_bot_id
                && !self.streaming_bot_ids.contains(bot)
            {
                self.streaming_bot_ids.push(bot.clone());
            }
        }
    }
}

async fn hydrate_group_window(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    group_chat_id: &str,
    before_cursor: Option<&str>,
) {
    let prepend = before_cursor.is_some();
    let gid = group_chat_id.to_owned();
    let mut start = None;
    bridge.update_snapshot(|s| {
        if !s.connected {
            return;
        }
        let id = s.revision + 1;
        let g = s.group_threads.entry(gid.clone()).or_default();
        if g.read
            .begin(id, before_cursor, g.next_before_cursor.as_deref())
        {
            start = Some(id)
        }
    });
    let Some(ticket) = start else { return };
    let win = rpc
        .read_group_window(group_chat_id, before_cursor, None, 60)
        .await
        .ok();
    bridge.update_snapshot(|s| {
        let Some(thread) = s.group_threads.get_mut(&gid) else {
            return;
        };
        let win = win.filter(|w| {
            w.ok && (prepend || w.latest_seq >= thread.latest_seq)
                && w.events
                    .iter()
                    .all(|e| e.group_id.is_empty() || e.group_id == gid)
        });
        if !thread.read.finish(
            ticket,
            before_cursor,
            thread.next_before_cursor.as_deref(),
            win.is_some(),
        ) {
            return;
        }
        if let Some(win) = win {
            if !prepend && win.events.is_empty() && !thread.events.is_empty() {
                return;
            }
            if prepend {
                let mut existing: std::collections::HashSet<String> =
                    thread.events.iter().map(|e| e.event_id.clone()).collect();
                let mut older = Vec::new();
                for ev in win.events {
                    if existing.insert(ev.event_id.clone()) {
                        older.push(ev);
                    }
                }
                older.append(&mut thread.events.take_rows());
                thread.events.replace(older);
                thread.reconcile_activity();
            } else {
                let mut events = win.events;
                let mut keep_cursor = false;
                if win.next_before_cursor.is_some()
                    && let Some(first) = events.first()
                    && let Some(index) = thread
                        .events
                        .iter()
                        .position(|e| e.event_id == first.event_id)
                    && index > 0
                {
                    events.splice(..0, thread.events.iter().take(index).cloned());
                    keep_cursor = true;
                }
                thread.events.replace(events);
                thread.reconcile_activity();
                if keep_cursor {
                    thread.latest_seq = thread.latest_seq.max(win.latest_seq);
                    return;
                }
            }
            thread.latest_seq = thread.latest_seq.max(win.latest_seq);
            thread.next_before_cursor = win.next_before_cursor;
            thread.has_older = thread.next_before_cursor.is_some();
        }
    });
}

fn current_hhmm() -> String {
    chrono::Local::now().format("%H:%M").to_string()
}

/// Merges an incremental `project.bot.activity` push notification into `snapshot`
/// with monotonic revision fencing, seamless reattach across Bot switches, and
/// automatic placeholder char-count dismissal once live streamed text arrives.
pub fn merge_bot_activity(snapshot: &mut RuntimeSnapshot, mut act: BotActivityNotification) {
    let conv = snapshot
        .conversations
        .entry(act.workspace_id.clone())
        .or_default();
    // A late activity frame must never reopen or overwrite a committed answer.
    if conv.messages.iter().any(|m| {
        m.role == ConversationRole::Assistant
            && !m.id.starts_with("live:")
            && !m.id.starts_with("processing:")
            && m.turn_id.as_ref() == Some(&act.turn_id)
    }) {
        return;
    }
    if let Some(current) = conv.live_turn.as_ref()
        && current.turn_id == act.turn_id
    {
        if current.finished || current.revision > act.revision {
            return;
        }
        // Tool-only frames omit the previously published text and steps.
        // Prefer O(1) incremental `textDelta` append when base length matches.
        if let (Some(base_len), Some(delta)) = (act.reply_text_base_len, act.text_delta.as_deref())
            && base_len == current.reply_text.len()
            && !delta.is_empty()
        {
            let mut merged = current.reply_text.clone();
            merged.push_str(delta);
            act.reply_text = merged;
        } else if act.reply_text.is_empty() || current.reply_text.starts_with(&act.reply_text) {
            act.reply_text.clone_from(&current.reply_text);
        }
        if act.telemetry.is_none() {
            act.telemetry.clone_from(&current.telemetry);
        }
        if act.reply_to.is_empty() {
            act.reply_to.clone_from(&current.reply_to);
        }
        if act.steps.is_empty() {
            act.steps.clone_from(&current.active_steps);
        }
    }

    for i in 0..conv.messages.len() {
        let row = &conv.messages[i];
        let matches_reply = row.role == ConversationRole::User
            && (act.reply_to.contains(&row.id)
                || row
                    .input_id
                    .as_ref()
                    .is_some_and(|id| act.reply_to.contains(id)));
        if matches_reply {
            // Late-receipt auto-reconciliation (r45f Fix 16A): if Core actually accepted
            // and started replying to an input that had previously timed out locally,
            // seamlessly clear the local failure card and converge into the live turn.
            if is_local_submit_failure(row) {
                let row_id = row.id.clone();
                let inp_id = row.input_id.clone();
                conv.messages[i]
                    .cards
                    .retain(|c| !matches!(c, ConversationCard::Failure(_)));
                conv.messages[i].delivery_state = if act.finished {
                    DeliveryReceiptState::Replied
                } else {
                    DeliveryReceiptState::Responding
                };
                conv.local_failed_anchors.remove(&row_id);
                if let Some(id) = inp_id {
                    conv.local_failed_anchors.remove(&id);
                }
            } else if !act.finished && row.delivery_state != DeliveryReceiptState::Responding {
                conv.messages[i].delivery_state = DeliveryReceiptState::Responding;
            }
        }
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

    if act.finished {
        receipts::end_steps(&mut act.steps);
        conv.has_preparing_attempt = false;
    }
    let mut details = act.telemetry.clone().unwrap_or_default();
    details.timing = act.timing;
    conv.live_turn = Some(LiveTurnStreamState {
        telemetry: act.telemetry,
        turn_id: act.turn_id.clone(),
        conversation_id: act.conversation_id.clone(),
        revision: act.revision,
        phase: act.phase.clone(),
        reply_text: act.reply_text.clone(),
        received_placeholder_chars: placeholder_chars,
        active_steps: act.steps.clone(),
        reply_to: act.reply_to.clone(),
        elapsed_label: None,
        finished: act.finished,
    });

    // Update or upsert the live streaming Assistant message row in place so
    // switching Bots and switching back reattaches without losing or duplicating text.
    // Any synthetic `processing:{input}` placeholder is strictly superseded by the
    // real `live:{turn_id}` stream row (never stack duplicate "正在处理…" indicators).
    let live_msg_id = format!("live:{}", act.turn_id);
    conv.messages.retain_mut(|m| {
        if m.id.starts_with("processing:") {
            return false;
        }
        if act.finished
            && m.role == ConversationRole::User
            && m.delivery_state == DeliveryReceiptState::Responding
            && (act.reply_to.contains(&m.id)
                || m.input_id
                    .as_ref()
                    .is_some_and(|id| act.reply_to.contains(id)))
        {
            m.delivery_state = if act.phase.eq_ignore_ascii_case("cancelled")
                || act.phase.eq_ignore_ascii_case("canceled")
                || act.phase.eq_ignore_ascii_case("stopped")
            {
                DeliveryReceiptState::Stopped
            } else {
                DeliveryReceiptState::Replied
            };
        }
        if !act.finished
            && m.role == ConversationRole::Assistant
            && m.streaming
            && m.id != live_msg_id
            && m.turn_id.as_deref() != Some(act.turn_id.as_str())
        {
            if m.content.trim().is_empty() && m.cards.is_empty() && m.quiet_steps.is_empty() {
                return false;
            }
            m.streaming = false;
            receipts::end_steps(&mut m.quiet_steps);
        }
        true
    });
    let index = conv.messages.iter().position(|m| {
        m.id == live_msg_id
            || m.turn_id.as_deref() == Some(act.turn_id.as_str())
                && m.role == ConversationRole::Assistant
    });
    if let Some(index) = index {
        let existing = &mut conv.messages[index];
        let reposition = existing.reply_to != act.reply_to;
        if let Some(r) = act.runtime.as_ref() {
            let (kind, manifest) = receipts::brand(&snapshot.runtime_catalog, Some(r));
            if kind != existing.runtime_kind || manifest.is_some() {
                existing.runtime_manifest_id = manifest;
            }
            existing.runtime_kind = kind;
        }
        if !act.reply_text.is_empty() {
            existing.content = act.reply_text;
        }
        if !act.steps.is_empty() {
            existing.quiet_steps = act.steps;
        }
        existing.reply_to.clone_from(&act.reply_to);
        existing.streaming = !act.finished;
        existing.details.timing.update(&details.timing);
        details.timing = std::mem::take(&mut existing.details.timing);
        existing.details = details;
        if !reposition {
            return;
        }
    } else if !act.finished || !act.reply_text.is_empty() || !act.steps.is_empty() {
        let binding = act
            .runtime
            .as_ref()
            .or(conv.active_runtime.as_ref())
            .or_else(|| receipts::bot_binding(&snapshot.bots, &act.workspace_id));
        let (runtime_kind, runtime_manifest_id) =
            receipts::brand(&snapshot.runtime_catalog, binding);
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
            runtime_kind,
            runtime_manifest_id,
            details,
            reply_to: act.reply_to,
        });
    }
    position_replies(conv.messages.edit());
    prune_history(&mut conv.messages);
}

fn prune_history(rows: &mut History<ConversationMessage>) {
    let valid: std::collections::HashSet<_> = rows
        .iter()
        .flat_map(|m| std::iter::once(m.id.clone()).chain(m.input_id.clone()))
        .collect();
    for i in 0..rows.len() {
        if rows[i].reply_to.iter().any(|id| !valid.contains(id)) {
            rows[i].reply_to.retain(|id| valid.contains(id));
        }
    }
}
// Core seq is append order, so later inputs may already precede the
// committed answer. Keep cursor order in Core and move only explicit replies
// across later user rows, preserving the order of replies to the same input.
fn position_replies(rows: &mut [Arc<ConversationMessage>]) {
    let mut inputs = std::collections::HashMap::new();
    let mut users = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        if row.role == ConversationRole::User {
            inputs.insert(row.id.clone(), users.len());
            if let Some(id) = &row.input_id {
                inputs.insert(id.clone(), users.len());
            }
            users.push(i);
        }
    }
    for i in 0..rows.len() {
        let row = &rows[i];
        if row.role != ConversationRole::Assistant {
            continue;
        }
        if let Some(anchor) = row
            .reply_to
            .iter()
            .filter_map(|id| inputs.get(id))
            .max()
            .copied()
            && let Some(&next) = users.get(anchor + 1)
            && next < i
        {
            rows[next..=i].rotate_right(1);
            for user in &mut users[anchor + 1..] {
                if *user >= i {
                    break;
                }
                *user += 1;
            }
        }
    }
}

/// Inserts a retained local (e.g. `NeedsRecovery` / `Sending`) user row back into its
/// original timeline position using its recorded `(created_ms, anchor_after_message_id)`
/// rather than blindly pinning old failed messages underneath newer replies (r45f Fix 16B).
fn insert_anchored_local_row(
    messages: &mut Vec<ConversationMessage>,
    row: ConversationMessage,
    anchor: Option<&(i64, Option<String>)>,
) {
    let row_ts = anchor.map(|(ts, _)| *ts).or(row.details.created_ms);
    if let Some((_, Some(after_id))) = anchor
        && let Some(pos) = messages
            .iter()
            .position(|m| m.id == *after_id || m.input_id.as_deref() == Some(after_id.as_str()))
    {
        let mut idx = pos + 1;
        while idx < messages.len() {
            let next = &messages[idx];
            if next.role == ConversationRole::Assistant
                && next.reply_to.iter().any(|r| r == after_id)
            {
                idx += 1;
            } else {
                break;
            }
        }
        messages.insert(idx, row);
        return;
    }
    if let Some(ts) = row_ts
        && let Some(idx) = messages
            .iter()
            .position(|m| m.details.created_ms.is_some_and(|t| t > ts))
    {
        messages.insert(idx, row);
        return;
    }
    messages.push(row);
}

/// Losslessly merges a fetched conversation page into `conv` (supporting both
/// top-prepend pagination and full `ResyncRequired` snapshots without duplication).
pub fn merge_conversation_page(
    conv: &mut ConversationThreadState,
    page: ReadConversationResponse,
    prepend: bool,
) {
    if !prepend {
        conv.delivery_blocker = page.delivery_blocker;
    }
    if let Some(cid) = page.logical_conversation_id {
        if !conv.logical_conversation_id.is_empty() && conv.logical_conversation_id != cid {
            if prepend {
                return;
            }
            conv.pending = Arc::default();
            conv.messages.clear();
            conv.local_failed_anchors.clear();
            conv.decisions.clear();
            conv.needs_you_banner = None;
            conv.decision_stamp = None;
            conv.settled.clear();
            conv.live_turn = None;
        }
        conv.logical_conversation_id = cid;
    }
    // An empty same-conversation refresh can precede admission/outbox
    // publication. Only an explicit identity change discards the mounted page.
    if !prepend && page.messages.is_empty() && !conv.messages.is_empty() {
        return;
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

    if prepend {
        let mut seen: std::collections::HashSet<String> =
            conv.messages.iter().map(|m| m.id.clone()).collect();
        let mut combined = Vec::with_capacity(page.messages.len() + conv.messages.len());
        for msg in page.messages {
            if seen.insert(msg.id.clone()) {
                combined.push(msg);
            }
        }
        combined.append(&mut conv.messages.take_rows());
        conv.messages.replace(combined);
        conv.has_older = page.has_older;
        conv.next_before = page.next_before;
    } else {
        // Preserve any unfinished live streaming row if not yet committed to server messages.
        // Strictly prefer a real `live:*` stream row over a synthetic `processing:*` placeholder
        // so refreshes during multi-step tool calls never drop quiet_steps or stack indicators.
        let active_live = conv
            .messages
            .iter()
            .rev()
            .find(|m| {
                m.role == ConversationRole::Assistant
                    && !m.id.starts_with("processing:")
                    && (m.streaming
                        || (m.id.starts_with("live:")
                            && !m.content.is_empty()
                            && conv.live_turn.as_ref().is_some_and(|t| {
                                t.turn_id == m.turn_id.as_deref().unwrap_or_default()
                                    && matches!(
                                        t.phase.as_str(),
                                        "done" | "completed" | "turnCompleted" | "responding"
                                    )
                            })))
            })
            .or_else(|| {
                conv.messages.iter().rev().find(|m| {
                    m.role == ConversationRole::Assistant
                        && m.id.starts_with("processing:")
                        && m.streaming
                })
            })
            .cloned();
        // Pending input summaries omit attachments. Keep the submitted row
        // only while Core still lists its ID and history hasn't superseded it.
        let mut messages = page.messages;
        let busy = conv.live_turn.as_ref().is_some_and(|turn| !turn.finished);
        let mut previous = conv.messages.take_rows();
        let overlap = messages
            .first()
            .filter(|_| page.has_older)
            .and_then(|first| {
                previous
                    .iter()
                    .position(|old| old.render_key() == first.render_key())
            })
            .unwrap_or(0);
        let mut older = previous.drain(..overlap).collect::<Vec<_>>();
        // Summary pages may omit historical steps after the next turn starts.
        // Carry only same-turn data within this logical conversation.
        for row in previous {
            if row.role == ConversationRole::Assistant
                && !row.quiet_steps.is_empty()
                && let Some(next) = messages.iter_mut().find(|m| {
                    m.role == row.role
                        && ((row.turn_id.is_some() && row.turn_id == m.turn_id)
                            || (row.id == m.id && row.turn_id == m.turn_id))
                })
                && next.quiet_steps.is_empty()
            {
                next.quiet_steps.clone_from(&row.quiet_steps);
                receipts::end_steps(&mut next.quiet_steps);
                let mut timing = row.details.timing.clone();
                timing.update(&next.details.timing);
                next.details.timing = timing;
                next.details.duration = next.details.duration.or(row.details.duration);
            }
            if row.role == ConversationRole::User
                && let Some(confirmed) = messages.iter_mut().find(|m| {
                    m.role == row.role
                        && ((m.input_id.is_some()
                            && m.input_id == row.input_id
                            && m.id != m.input_id.as_deref().unwrap_or_default())
                            || (is_local_submit_failure(&row)
                                && (m.id == row.id
                                    || (m.input_id.is_some() && m.input_id == row.input_id))))
                })
            {
                if confirmed.attachments.is_empty() {
                    confirmed.attachments = row.attachments;
                }
                if let (Some(new), Some(old)) = (&mut confirmed.quote, &row.quote)
                    && new.message_id == old.message_id
                    && new.sender_name.is_empty()
                {
                    new.sender_name.clone_from(&old.sender_name)
                }
                if confirmed.quote.is_none() {
                    confirmed.quote = row.quote;
                }
                conv.local_failed_anchors.remove(&row.id);
                if let Some(id) = &row.input_id {
                    conv.local_failed_anchors.remove(id);
                }
                continue;
            }
            if let Some(pending) = messages.iter_mut().find(|m| {
                m.input_id.is_some()
                    && m.input_id == row.input_id
                    && m.input_id.as_deref() == Some(m.id.as_str())
                    && m.input_id
                        .as_ref()
                        .is_some_and(|id| page.pending_input_ids.contains(id))
            }) {
                if busy && pending.delivery_state == DeliveryReceiptState::Queued {
                    pending.delivery_state = DeliveryReceiptState::WaitingForTurn;
                }
                pending.attachments = row.attachments;
                pending.quote = row.quote;
                conv.local_failed_anchors.remove(&row.id);
                if let Some(id) = &row.input_id {
                    conv.local_failed_anchors.remove(id);
                }
                continue;
            }
            if row.role == ConversationRole::User
                && row.input_id.as_ref().is_some_and(|id| {
                    !conv.dismissed_failed_inputs.contains(id)
                        && !conv.dismissed_failed_inputs.contains(&row.id)
                        && (page.pending_input_ids.contains(id)
                            || matches!(
                                row.delivery_state,
                                DeliveryReceiptState::Sending
                                    | DeliveryReceiptState::Queued
                                    | DeliveryReceiptState::WaitingForTurn
                                    | DeliveryReceiptState::Responding
                                    | DeliveryReceiptState::NeedsRecovery
                                    | DeliveryReceiptState::Blocked
                                    | DeliveryReceiptState::Uncertain
                            ))
                        && !messages
                            .iter()
                            .any(|m| m.input_id.as_ref() == Some(id) || m.id == *id)
                })
            {
                let anchor = row
                    .input_id
                    .as_ref()
                    .and_then(|id| conv.local_failed_anchors.get(id))
                    .or_else(|| conv.local_failed_anchors.get(&row.id))
                    .cloned();
                insert_anchored_local_row(&mut messages, row, anchor.as_ref());
            }
        }
        if let Some(live) = &active_live {
            for row in &mut messages {
                if row.delivery_state == DeliveryReceiptState::Received
                    && live.reply_to.contains(&row.id)
                {
                    row.delivery_state = DeliveryReceiptState::Responding;
                }
            }
        }
        // Refreshes return only the newest page. Retain older loaded history
        // when the windows overlap, never across an identity boundary.
        let kept_prefix = !older.is_empty();
        older.append(&mut messages);
        conv.messages.replace(older);
        if let Some(live) = conv.live_turn.as_mut()
            && let Some(final_row) = conv.messages.find_mut(|m| {
                m.role == ConversationRole::Assistant
                    && m.turn_id.as_ref() == Some(&live.turn_id)
                    && !m.id.starts_with("live:")
                    && !m.id.starts_with("processing:")
            })
        {
            if final_row.reply_to.is_empty() {
                final_row.reply_to.clone_from(&live.reply_to);
            }
            live.finished = true;
            receipts::end_steps(&mut live.active_steps);
            if final_row.quiet_steps.is_empty() {
                final_row.quiet_steps.clone_from(&live.active_steps);
            }
        }
        if let Some(live_row) = active_live {
            let is_placeholder = live_row.id.starts_with("processing:");
            let superseded_by_committed = is_placeholder
                && (conv.live_turn.as_ref().is_some_and(|t| t.finished)
                    || conv.messages.iter().any(|m| {
                        m.role == ConversationRole::Assistant
                            && !m.id.starts_with("processing:")
                            && (m.streaming
                                || (!live_row.reply_to.is_empty()
                                    && m.reply_to.iter().any(|id| live_row.reply_to.contains(id))))
                    }));
            let already_present = conv.messages.iter().any(|m| {
                m.id == live_row.id
                    || (m.turn_id.is_some()
                        && m.turn_id == live_row.turn_id
                        && m.role == ConversationRole::Assistant)
            });
            if !superseded_by_committed && !already_present {
                conv.messages.push(live_row);
            }
        }
        if !kept_prefix {
            conv.has_older = page.has_older;
            conv.next_before = page.next_before;
        }
    }
    receipts::reconcile_terminal(conv, None);
    position_replies(conv.messages.edit());
    prune_history(&mut conv.messages);
    if !prepend {
        conv.read.head = reads::Read::Confirmed;
        conv.read.confirmed = true;
    }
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
        for msg in conv.messages.iter_mut() {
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
        for msg in conv.messages.iter_mut() {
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

fn edit_error(bridge: &RuntimeBridge, reason: crate::rpc::editor::EditError) {
    use crate::rpc::editor::EditError;
    bridge.update_snapshot(|s| {
        let zh = s.locale.starts_with("zh");
        s.command_error = Some(match reason {
            EditError::Core(error) => delivery::error(&error, zh),
            EditError::Rejected(code) => {
                delivery::rejection(&serde_json::json!({"ok":false,"code":code}), zh)
            }
            EditError::Stale => if zh {
                "文件版本或编辑会话已失效，请重新打开"
            } else {
                "File version or editing session expired. Reopen the file."
            }
            .into(),
        });
    });
}

async fn save_access(
    rpc: &PeerRpcClient,
    b: &RuntimeBridge,
    ws: &str,
    level: WorkspaceAccessLevel,
    revision: Option<u64>,
) {
    // Use the revision observed when the menu opened, even if another window edits the policy.
    let result = if let Some(rev) = revision {
        Some(rpc.update_access_policy(ws, level, rev).await)
    } else {
        None
    };
    let actual = refresh_access(rpc, b, ws).await;
    b.update_snapshot(|s| {
        let zh = s.locale.starts_with("zh");
        s.command_error = match result {
            Some(Ok(v))
                if v.ok
                    && v.policy.as_ref().and_then(|p| p.access_level.as_deref())
                        == Some(level.as_api_str())
                    && actual == Some(level) =>
            {
                s.settings_saved = Some(std::time::Instant::now());
                None
            }
            Some(Err(e)) => Some(delivery::error(&e, zh)),
            Some(Ok(v)) if !v.ok => Some(delivery::rejection(
                &serde_json::to_value(&v).unwrap_or_default(),
                zh,
            )),
            _ => Some(
                if zh {
                    "无法核实最新权限，请检查后重试"
                } else {
                    "Could not verify the latest permissions. Check and retry."
                }
                .into(),
            ),
        };
    });
}

async fn refresh_access(
    rpc: &PeerRpcClient,
    b: &RuntimeBridge,
    ws: &str,
) -> Option<WorkspaceAccessLevel> {
    let (policy, path) = tokio::join!(rpc.access_revision(ws), rpc.project_folder(ws));
    let policy = policy.ok();
    b.update_snapshot(|s| {
        if let Ok(path) = path
            && let Some(bot) = s.bots.iter_mut().find(|b| b.workspace_id == ws)
        {
            bot.path = path;
        }

        if let Some((level, rev)) = policy {
            s.access_policies.insert(ws.into(), level);
            s.access_revisions.insert(ws.into(), rev);
        } else {
            s.access_revisions.remove(ws);
            s.access_policies.remove(ws);
        }
    });
    policy.map(|v| v.0)
}
async fn refresh_checkouts(rpc: &PeerRpcClient, bridge: &RuntimeBridge, ws: &str) {
    if let Ok(v) = rpc.fenced_checkouts(ws).await
        && let Some(rows_typed) = v.candidates
    {
        let rows: Vec<serde_json::Value> = rows_typed
            .into_iter()
            .filter_map(|r| serde_json::to_value(r).ok())
            .collect();
        bridge.update_snapshot(|s| {
            if s.fenced_checkouts.get(ws) == Some(&rows) {
                return;
            }
            if rows.is_empty() {
                s.fenced_checkouts.remove(ws);
            } else {
                s.fenced_checkouts.insert(ws.into(), rows);
            }
        });
    }
}
pub(crate) async fn remove_checkout(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    ws: &str,
    id: &str,
    action: CheckoutAction,
    request: String,
) {
    let v = rpc
        .owner_remove_checkout(ws, id, action)
        .await
        .ok()
        .and_then(|r| serde_json::to_value(r).ok())
        .unwrap_or_else(|| serde_json::json!({"ok":false,"code":"offline"}));
    bridge.update_snapshot(|s| {
        if action.accepted(&v)
            && let Some(rows) = s.fenced_checkouts.get_mut(ws)
        {
            rows.retain(|row| row["worktreeId"] != id);
        }
        s.checkout_reply = Some((request, v));
    });
    refresh_checkouts(rpc, bridge, ws).await;
    hydrate_single_projection(rpc, bridge, ws).await;
}

async fn hydrate_single_projection(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    workspace_id: &str,
) {
    hydrate_single_projection_inner(rpc, bridge, workspace_id, true).await;
}

async fn hydrate_single_projection_inner(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    workspace_id: &str,
    reconcile_all: bool,
) {
    let snap = bridge.snapshot();
    let Some(bot) = snap.bots.iter().find(|b| b.workspace_id == workspace_id) else {
        return;
    };
    let req = ReadProjectionRequest {
        after_seq: None,
        cursor: None,
        workspace_id: bot.workspace_id.clone(),
        bot_id: bot.effective_bot_id().to_owned(),
        logical_conversation_id: snap
            .main_runtime_conversation_id(workspace_id)
            .unwrap_or_default(),
        locale: snap.locale.clone(),
        limit: 20,
    };
    ordered::load(rpc, bridge, req).await;
    if reconcile_all {
        decisions::index::reconcile(rpc, bridge, workspace_id, None).await;
    }
    delivery::probe(rpc, bridge, workspace_id).await;
}

fn apply_bootstrap(bridge: &RuntimeBridge, snap: BootstrapSnapshot) {
    bridge.update_snapshot(|s| {
        if snap.connection_generation.max(1) < s.generation {
            return;
        }
        s.connected = true;
        s.reconnecting = false;
        s.generation = snap.connection_generation.max(1);
        s.server_version = snap.server_version;
        s.daemon_pid = snap.daemon_pid;
        if s.edits.preferences == 0 || s.edits.source.generation != s.generation {
            s.locale = snap.settings.effective_locale().to_owned();
            crate::rpc::apply_settings_json(
                &mut s.settings_state,
                snap.settings.raw_json.as_ref(),
                None,
            );
            if let Some(raw) = &snap.settings.raw_json {
                layout::apply(s, raw);
            }
            s.settings_state.locale = s.locale.clone();
            s.settings_state.appearance_mode = snap.settings.appearance.mode;
        }
        s.bots = snap.bots;
        groups::merge(s, snap.groups);
        s.workspace_count = snap.workspaces.len();
        s.workspaces = snap.workspaces;
        s.global_pinned = snap.global_preferences.pinned;
        s.last_error = None;
        s.ready = true;
    });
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
            ..BotProfileSummary::default()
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
        active_workers: vec![],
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
                fast_mode: None,
                kind: "codex".to_owned(),
                instance_id: Some("codex-default".to_owned()),
                model: Some("gpt-5.4".to_owned()),
                effort: Some("high".to_owned()),
                acp_product_id: None,
            }),
            engine: Some("codex".to_owned()),
            role_summary: Some("主仓 Rust Core 与协议演进".to_owned()),
            status: Some("active".to_owned()),
            ..BotProfileSummary::default()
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
        active_workers: vec![],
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
                fast_mode: None,
                kind: "claude_code".to_owned(),
                instance_id: Some("claude-default".to_owned()),
                model: Some("claude-sonnet-4".to_owned()),
                effort: None,
                acp_product_id: None,
            }),
            engine: Some("claude-code".to_owned()),
            role_summary: Some("设计系统与 Retina 视觉巡检".to_owned()),
            status: Some("active".to_owned()),
            ..BotProfileSummary::default()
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
        active_workers: vec![],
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
                fast_mode: None,
                kind: "acp".to_owned(),
                instance_id: Some("acp-opencode".to_owned()),
                model: None,
                effort: None,
                acp_product_id: Some("opencode".to_owned()),
            }),
            engine: Some("opencode".to_owned()),
            role_summary: Some("macOS / Windows / Linux 自动化门禁".to_owned()),
            status: Some("active".to_owned()),
            ..BotProfileSummary::default()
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
        active_workers: vec![],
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
                fast_mode: None,
                kind: "acp".to_owned(),
                instance_id: Some("acp-gemini".to_owned()),
                model: None,
                effort: None,
                acp_product_id: Some("gemini-cli".to_owned()),
            }),
            engine: Some("gemini-cli".to_owned()),
            role_summary: Some("架构决策同步与审计".to_owned()),
            status: Some("active".to_owned()),
            ..BotProfileSummary::default()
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
        active_workers: vec![],
        active_session_total: 0,
        history_session_total: 3,
    };

    snapshot.bots = vec![peer_bot, codex_bot, claude_bot, opencode_bot, gemini_bot];
    snapshot.global_pinned = true;
    snapshot.pin_order = vec![format!("bot:{global_ws}")];
    snapshot.workspace_count = snapshot.bots.len();

    snapshot.groups = vec![
        GroupChatView {
            bot_receipt: None,
            meta: GroupChatMeta {
                created_by_name: None,
                created_by_bot_id: None,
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
            bot_receipt: None,
            meta: GroupChatMeta {
                created_by_name: None,
                created_by_bot_id: None,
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
            wire: peer_contract::projection::ReadProjectionV1Response {
                generation: 1,
                snapshot_seq: 14,
                logical_conversation_id: format!("bot:{global_ws}"),
                archived_total: Some(7),
                has_more_archived: Some(true),
                ..Default::default()
            },
            items: vec![
                MatterProjectionItem {
                    action_ids: vec![],
                    result_id: None,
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
                    action_ids: vec![],
                    result_id: None,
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
                    action_ids: vec![],
                    result_id: None,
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
            wire: peer_contract::projection::ReadProjectionV1Response {
                generation: 1,
                snapshot_seq: 9,
                logical_conversation_id: "bot:ws-peer-agent".to_owned(),
                archived_total: Some(12),
                has_more_archived: Some(true),
                ..Default::default()
            },
            items: vec![
                MatterProjectionItem {
                    action_ids: vec![],
                    result_id: None,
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
                    action_ids: vec![],
                    result_id: None,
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
        roster_instances: None,
        loaded: true,
        engines: vec![
            RuntimeEngineOption {
                diagnostic: None,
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
                        supports_fast_mode: false,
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
                        supports_fast_mode: false,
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
                diagnostic: None,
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
                        supports_fast_mode: false,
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
                        supports_fast_mode: false,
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
                diagnostic: None,
                id: "local:claude".to_owned(),
                kind: "claude_code".to_owned(),
                display_name: "Claude Code".to_owned(),
                instance_id: Some("local:claude".to_owned()),
                acp_product_id: None,
                admitted: true,
                supported_efforts: vec!["medium".to_owned(), "high".to_owned()],
                models: vec![RuntimeModelOption {
                    supports_fast_mode: false,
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
                diagnostic: None,
                id: "acp-opencode".to_owned(),
                kind: "acp".to_owned(),
                display_name: "OpenCode".to_owned(),
                instance_id: Some("acp-opencode".to_owned()),
                acp_product_id: Some("opencode".to_owned()),
                admitted: true,
                supported_efforts: vec!["auto".to_owned(), "high".to_owned()],
                models: vec![RuntimeModelOption {
                    supports_fast_mode: false,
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
        delivery: None,
        delivery_blocker: None,
        has_preparing_attempt: false,
        logical_conversation_id: format!("bot:{global_ws}"),
        source_version: Some("v2-0942".to_owned()),
        delta_cursor: None,
        has_older: true,
        next_before: Some("msg-000".to_owned()),
        active_runtime: Some(RuntimeBinding {
            fast_mode: None,
            kind: "peer".to_owned(),
            instance_id: Some("local:peer".to_owned()),
            model: Some("claude-sonnet-4-6".to_owned()),
            effort: Some("high".to_owned()),
            acp_product_id: None,
        }),
        decisions: vec![],
        decision_stamp: None,
        settled: Default::default(),
        needs_you_banner: Some(NeedsYouBanner {
            matter_id: "matter-w1-02".to_owned(),
            action_id: "gate-w2-01".to_owned(),
            summary: "发版前是否启用离线流程图双键缓存 · 等你拍板".to_owned(),
            focus_decision: true,
        }),
        read: crate::state::reads::Window::ready(),
        draft_quote: Some(QuoteReference {
            message_id: "msg-bot-short".to_owned(),
            sender_name: "Peer".to_owned(),
            excerpt: "收到，马上核对双主题色阶与沙箱安全矩阵。".to_owned(),
        }),
        draft_attachments: vec![ComposerAttachmentPayload {
            text: None,
            blob_digest: None,
            draft_blob_digest: None,
            id: "att-w2-spec".to_owned(),
            name: "sandbox-audit.json".to_owned(),
            mime_type: "application/json".to_owned(),
            size_bytes: 18_432.into(),
            kind: AttachmentKind::File,
            local_path: None,
            data_url: None,
        }],
        live_turn: None,
        pending: Default::default(),
        local_failed_anchors: Default::default(),
        dismissed_failed_inputs: Default::default(),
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
                details: Default::default(),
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
                details: Default::default(),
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
                details: Default::default(),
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
                        trace: Default::default(),
                        id: "qs-1".to_owned(),
                        tool_name: "读取工作区基线".to_owned(),
                        args_summary: "project.git.overview (Peer-Agent)".to_owned(),
                        result_summary: "2 个托管工作树 · 基线 v0.2.0-rc1-train".to_owned(),
                        status: QuietStepStatus::Done,
                        duration_ms: Some(42),
                    },
                    QuietStepItem {
                        trace: Default::default(),
                        id: "qs-2".to_owned(),
                        tool_name: "校验离线沙箱边界".to_owned(),
                        args_summary: "CSP nonce + incognito + 512 KB 预算".to_owned(),
                        result_summary: "8/8 攻击向量全部拦截".to_owned(),
                        status: QuietStepStatus::Done,
                        duration_ms: Some(118),
                    },
                    QuietStepItem {
                        trace: Default::default(),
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
                    binding: String::new(),
                    created_at: String::new(),
                    number: 0,
                    source_turn: None,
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
                    selected_option_id: None,
                    rejected: false,
                })],
                streaming: false,
                runtime_kind: Some("peer".to_owned()),
                runtime_manifest_id: None,
                details: Default::default(),
                reply_to: vec!["msg-user-2".to_owned()],
            },
        ]
        .into(),
    };

    snapshot
        .conversations
        .insert(global_ws.clone(), global_conversation);

    // Rich multi-Bot group chat transcript for `grp-v020-train`.
    snapshot.group_threads.insert(
        "grp-v020-train".to_owned(),
        GroupThreadState {
            read: crate::state::reads::Window::ready(),
            latest_seq: 6,
            has_older: false,
            next_before_cursor: None,
            active_turn_id: None,
            streaming_bot_ids: Vec::new(),
            events: vec![
                GroupChatEventItem {
                    author_name:None,departed:false,creator:None,
                    attachments:vec![],
                    turn_state: None,
                    question_id: None,
                    approval_id: None,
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
                    author_name:None,departed:false,creator:None,
                    attachments:vec![],
                    turn_state: None,
                    question_id: None,
                    approval_id: None,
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
                    author_name:None,departed:false,creator:None,
                    attachments:vec![],
                    turn_state: None,
                    question_id: None,
                    approval_id: None,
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
                    author_name:None,departed:false,creator:None,
                    attachments:vec![],
                    turn_state: None,
                    question_id: None,
                    approval_id: None,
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
            ].into(),
        },
    );
}

/// Controls whether a matter hydration failure is user-visible inside right-panel
/// `MatterDetailView` (`UserOpen`) or silently logged without polluting MainChat's
/// global `command_error` banner (`BackgroundSync`, ADR 176 Domain 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HydrationOrigin {
    UserOpen,
    BackgroundSync,
}

async fn hydrate_matter_detail(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    workspace_id: &str,
    matter_id: &str,
    origin: HydrationOrigin,
) {
    let trimmed_ref = matter_id.trim();
    if trimmed_ref.is_empty() {
        return;
    }
    let generation = bridge.snapshot().generation;
    refresh_checkouts(rpc, bridge, workspace_id).await;
    let req = MatterGetRequest {
        workspace_id: workspace_id.to_owned(),
        matter_id: trimmed_ref.to_owned(),
        after_seq: None,
        activity_limit: 50,
        run_limit: 100,
    };
    if let Ok(Some(mut detail)) = rpc.matter_get(&req).await {
        let canonical_id = detail.matter_id.clone();
        if let Some(ref spec_art) = detail.spec_artifact
            && let Ok(spec_text) = rpc
                .matter_read_artifact(&MatterReadArtifactRequest {
                    workspace_id: workspace_id.to_owned(),
                    matter_id: canonical_id.clone(),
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
                    matter_id: canonical_id.clone(),
                    relative_path: rep_art.relative_path.clone(),
                    offset: 0,
                    max_bytes: 65_536,
                })
                .await
            && !rep_text.is_empty()
        {
            detail.report_markdown = rep_text;
        }
        if let Ok(preview) = rpc.matter_close_preview(workspace_id, &canonical_id).await
            && preview.ok
            && preview.revision == detail.revision
        {
            detail.close_preview_verified = true;
            detail.closing_blockers = preview.closing_blockers;
        }
        let matches_ref = canonical_id == trimmed_ref
            || format!("#{}", detail.number) == trimmed_ref
            || detail.number.to_string() == trimmed_ref;
        bridge.update_snapshot(|s| {
            if s.generation != generation || !matches_ref {
                return;
            }
            s.matter_detail_errors.remove(trimmed_ref);
            s.matter_detail_errors.remove(&canonical_id);
            detail.finalization_retryable =
                decisions::finalization(s, workspace_id, &canonical_id, "check").is_some();
            decisions::index::accept(s, detail);
        });
        approvals::refresh(rpc, bridge, workspace_id).await;
    } else if origin == HydrationOrigin::UserOpen {
        // Scope user-initiated matter read errors strictly to right-panel `MatterDetailView`
        // so MainChat's top banner never shows an unrelated error (ADR 176 Domain 3).
        let target_key = trimmed_ref.to_owned();
        bridge.update_snapshot(|s| {
            let msg = if s.locale.starts_with("zh") {
                "无法读取该任务书，请点击重试或返回列表。"
            } else {
                "Could not read this matter. Retry or return to the list."
            };
            s.matter_detail_errors.insert(target_key, msg.into());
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
                let Ok(result) = rpc
                    .file_request_preview(workspace_id, conversation, &canonical_path, challenge)
                    .await
                else {
                    bridge.update_snapshot(|s| {
                        s.command_error = Some("预览不可用 / Preview unavailable".into())
                    });
                    return;
                };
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
                            challenge: result.challenge,
                            approved_token: None,
                            approved: false,
                        })
                    });
                    return;
                }
                token = result.token;
                if token.is_none() {
                    bridge.update_snapshot(|s| {
                        s.command_error = Some(
                            if s.locale.starts_with("zh") {
                                "预览未获授权"
                            } else {
                                "Preview not authorized"
                            }
                            .into(),
                        )
                    });
                    return;
                }
            }
            ExternalGateDecision::RejectedInvalidPath => return,
            ExternalGateDecision::Allowed { .. } => {}
        }
    }
    let read = match rpc
        .document(workspace_id, requested_path, token.as_deref())
        .await
    {
        Ok(read) => read,
        Err(e) => return edit_error(bridge, e),
    };
    let content = read.content.unwrap_or_default();
    let version = read
        .observation
        .and_then(|i| i.content_version)
        .unwrap_or_default();
    let is_external = token.is_some() || read.truncated == Some(true) || version.is_empty();
    let diff_patch = if !is_external && !ws_root.is_empty() {
        let staged = snap
            .workbench_workspaces
            .get(workspace_id)
            .and_then(|w| w.git_changes.as_ref())
            .is_some_and(|g| g.files.iter().any(|f| f.path == requested_path && f.staged));
        let raw = rpc
            .call::<peer_contract::registry::GitDiff>(&peer_contract::params::GitDiffParams {
                comparison: Some(if staged { "staged" } else { "working" }.into()),
                rel_path: None,
                workspace_root: None,
                document_reference: Some(peer_contract::params::DocumentRefInput {
                    workspace_link: None,
                    workspace_id: Some(workspace_id.to_owned()),
                    kind: Some("file".into()),
                    path: Some(requested_path.to_owned()),
                    task: None,
                }),
            })
            .await;
        raw.ok().and_then(|r| r.diff_text).unwrap_or_default()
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
            actor: String::new(),
            facts: Default::default(),
            raw_body: None,
            reply_to: None,
            run_id: None,
            blocking: false,
            must_fix: vec![],
            artifact_path: None,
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
                action_ids: vec![],
                result_id: None,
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
        decision_only: false,
        other_human_gate: false,
        decision_syncing: false,
        submission: Default::default(),
        created_at: Default::default(),
        criterion_status: Default::default(),
        activity_cursor: Default::default(),
        review_target: None,
        run_times: Default::default(),
        worker_runs: Vec::new(),
        decision_source: Default::default(),
        decision_answers: Default::default(),
        fenced_sessions: vec![],
        cancel_settling: false,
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
            kind: Some("spec".to_owned()),
            run_id: None,
            relative_path: "spec.md".to_owned(),
            bytes: 2840,
            sha256: Some("sha256:7052f55b33bb82d9".to_owned()),
            updated_at: Some("10:02".to_owned()),
        }),
        report_artifact: Some(MatterArtifactMeta {
            kind: Some("report".to_owned()),
            run_id: None,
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
                approval_id: None,
                worker_conversation_id: None,
                plan_id: None,
                effort: None,
                attempt_id: None,
                result_id: None,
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
                        trace: Default::default(),
                        id: "st-1".to_owned(),
                        tool_name: "核验 Core RPC 契约".to_owned(),
                        args_summary: "project.matter.* / fs.* / page.* / resource_edit.*"
                            .to_owned(),
                        result_summary: "全部注册方法与字段对齐".to_owned(),
                        status: QuietStepStatus::Done,
                        duration_ms: Some(120),
                    },
                    QuietStepItem {
                        trace: Default::default(),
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
                approval_id: None,
                worker_conversation_id: None,
                plan_id: None,
                effort: None,
                attempt_id: None,
                result_id: None,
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
                actor: String::new(),
                facts: Default::default(),
                raw_body: None,
                reply_to: None,
                run_id: None,
                blocking: false,
                must_fix: vec![],
                artifact_path: None,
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
                actor: String::new(),
                facts: Default::default(),
                raw_body: None,
                reply_to: None,
                run_id: None,
                blocking: false,
                must_fix: vec![],
                artifact_path: None,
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
        close_preview_verified: true,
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
        preview_path:None,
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
pub(crate) mod matter_input;
pub(crate) mod worker_transcript;
pub(crate) mod workspace_link;
