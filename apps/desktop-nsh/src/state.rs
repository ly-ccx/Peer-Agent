//! Reactive state bridge between the pure-Rust NSH UI tree and the background
//! Tokio `PeerRpcClient` (`LocalCoreClient`) worker.

#![forbid(unsafe_code)]

use crate::{
    rpc::{
        AnswerDecisionRequest, ApprovalDecisionState, ArchiveGroupChatRequest, AttachmentKind,
        BootstrapSnapshot, BotActivityNotification, BotAvatarModel, BotKind, BotListItem,
        BotListSession, BotProfileSummary, BotStateSummary, CancelGroupTurnRequest,
        ComposerAttachmentPayload, ConversationCard, ConversationMessage, ConversationRole,
        CreateGroupChatRequest, DecideApprovalRequest, DecideObligationRequest,
        DecisionGateCardModel, DecisionGateOption, DecisionGateStatus, DeliveryReceiptState,
        GitOverviewState, GitRepoSummary, GroupChatEventItem, GroupChatMeta, GroupChatPatch,
        GroupChatView, GroupEventAuthorKind, GroupEventKind, GroupMentionSpan,
        InputPredictionCandidate, InputPredictionRequest, LiveTurnStreamState, LocalizedText,
        ManagedWorktreeItem, MatterPresentationPhase, MatterPresentationTone, MatterPresentationV1,
        MatterProjectionItem, NeedsYouBanner, PeerRpcClient, ProjectionSnapshot, QuietStepItem,
        QuietStepStatus, QuoteReference, ReadConversationRequest, ReadConversationResponse,
        ReadProjectionRequest, RuntimeBinding, RuntimeCatalogState, RuntimeEngineOption,
        RuntimeModelOption, SendGroupChatRequest, SetConversationRuntimeRequest,
        SettingsAppearanceMode, SubmitInputRequest, UpdateGroupChatRequest, WorkspaceAccessLevel,
        WorkspaceSummary, build_client_config, build_nsh_reverse_host_handler,
        prune_dangling_reply_refs,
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

/// Deterministic popover mode used by Wave 2 visual QA capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CapturePopoverMode {
    #[default]
    None,
    MentionPicker,
    RuntimeCapsule,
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
            conversations: HashMap::new(),
            group_threads: HashMap::new(),
            runtime_catalog: RuntimeCatalogState::default(),
            access_policies: HashMap::new(),
            git_overviews: HashMap::new(),
            input_predictions: HashMap::new(),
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
    Shutdown {
        shutdown_if_last: bool,
    },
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
                                    Some(AppCommand::RequestConversation { workspace_id, before }) => {
                                        hydrate_conversation_window(
                                            &rpc,
                                            &bridge,
                                            &workspace_id,
                                            before,
                                        )
                                        .await;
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
                                            runtime_override,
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
                                    Some(AppCommand::StopBotResponse { workspace_id, turn_id }) => {
                                        let _ = if let Some(tid) = turn_id.as_deref() {
                                            rpc.stop_turn(&workspace_id, tid).await
                                        } else {
                                            rpc.stop_response(&workspace_id).await
                                        };
                                        bridge.update_snapshot(|s| {
                                            if let Some(conv) = s.conversations.get_mut(&workspace_id)
                                                && let Some(live) = conv.live_turn.as_mut()
                                            {
                                                live.finished = true;
                                                live.phase = "stopped".to_owned();
                                            }
                                        });
                                    }
                                    Some(AppCommand::RetryBotTurn { workspace_id, turn_id }) => {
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
                                        summary,
                                    }) => {
                                        bridge.update_snapshot(|s| {
                                            apply_local_decision_answer(
                                                s,
                                                &workspace_id,
                                                &gate_id,
                                                &summary,
                                                &current_hhmm(),
                                            );
                                        });
                                        let _ = rpc
                                            .answer_decision_gate(&AnswerDecisionRequest {
                                                workspace_id: workspace_id.clone(),
                                                matter_id,
                                                gate_id,
                                                question_id,
                                                option_id,
                                                text,
                                            })
                                            .await;
                                        hydrate_single_projection(&rpc, &bridge, &workspace_id).await;
                                    }
                                    Some(AppCommand::DecideToolApproval {
                                        workspace_id,
                                        approval_id,
                                        is_obligation,
                                        decision,
                                    }) => {
                                        let next_state = match decision.as_str() {
                                            "allow_once" | "confirm" => ApprovalDecisionState::ApprovedOnce,
                                            "allow_always" => ApprovalDecisionState::ApprovedSession,
                                            _ => ApprovalDecisionState::Denied,
                                        };
                                        bridge.update_snapshot(|s| {
                                            apply_local_approval_decision(
                                                s,
                                                &workspace_id,
                                                &approval_id,
                                                next_state,
                                            );
                                        });
                                        if is_obligation {
                                            let _ = rpc
                                                .decide_obligation(&DecideObligationRequest {
                                                    workspace_id,
                                                    grant_id: approval_id,
                                                    decision,
                                                })
                                                .await;
                                        } else {
                                            let _ = rpc
                                                .decide_approval(&DecideApprovalRequest {
                                                    workspace_id,
                                                    approval_id,
                                                    decision,
                                                    duration: None,
                                                })
                                                .await;
                                        }
                                    }
                                    Some(AppCommand::ActHandoff {
                                        workspace_id,
                                        handoff_id,
                                        action,
                                    }) => {
                                        let _ = rpc.act_handoff_card(&workspace_id, &handoff_id, &action).await;
                                        bridge.update_snapshot(|s| {
                                            if let Some(conv) = s.conversations.get_mut(&workspace_id) {
                                                for msg in &mut conv.messages {
                                                    for card in &mut msg.cards {
                                                        if let ConversationCard::Handoff(h) = card
                                                            && h.handoff_id == handoff_id
                                                        {
                                                            h.resolved = true;
                                                            h.resolved_label = Some("已接手处理".to_owned());
                                                        }
                                                    }
                                                }
                                            }
                                        });
                                    }
                                    Some(AppCommand::SwitchConversationRuntime {
                                        workspace_id,
                                        conversation_id,
                                        binding,
                                    }) => {
                                        bridge.update_snapshot(|s| {
                                            if let Some(bot) = s.bots.iter_mut().find(|b| b.workspace_id == workspace_id) {
                                                bot.active_runtime_binding = Some(binding.clone());
                                            }
                                            let conv = s.conversations.entry(workspace_id.clone()).or_default();
                                            conv.active_runtime = Some(binding.clone());
                                        });
                                        let _ = rpc
                                            .set_conversation_runtime(&SetConversationRuntimeRequest {
                                                workspace_id,
                                                conversation_id,
                                                runtime_binding: binding,
                                            })
                                            .await;
                                    }
                                    Some(AppCommand::SetAccessLevel { workspace_id, level }) => {
                                        bridge.update_snapshot(|s| {
                                            s.access_policies.insert(workspace_id.clone(), level);
                                        });
                                        let _ = rpc.update_access_policy(&workspace_id, level).await;
                                    }
                                    Some(AppCommand::SetGitDefaultBase {
                                        workspace_id,
                                        repo_key,
                                        base_ref,
                                    }) => {
                                        bridge.update_snapshot(|s| {
                                            let entry = s.git_overviews.entry(workspace_id.clone()).or_default();
                                            entry.default_bases.insert(repo_key.clone(), base_ref.clone());
                                        });
                                        let _ = rpc
                                            .git_set_default_base(&workspace_id, &repo_key, &base_ref)
                                            .await;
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
                                        bridge.update_snapshot(|s| {
                                            let thread = s.group_threads.entry(group_chat_id.clone()).or_default();
                                            let next_seq = thread.latest_seq.saturating_add(1);
                                            thread.latest_seq = next_seq;
                                            thread.events.push(GroupChatEventItem {
                                                group_id: group_chat_id.clone(),
                                                seq: next_seq,
                                                event_id: input_id.clone(),
                                                turn_id: None,
                                                author_kind: GroupEventAuthorKind::User,
                                                author_bot_id: None,
                                                message_id: Some(input_id.clone()),
                                                at: current_hhmm(),
                                                kind: GroupEventKind::UserInput,
                                                text: text.clone(),
                                                mentions: mentions.clone(),
                                                streaming: false,
                                            });
                                        });
                                        let _ = rpc
                                            .send_group_message(&SendGroupChatRequest {
                                                group_chat_id: group_chat_id.clone(),
                                                operation_id,
                                                input_id,
                                                text,
                                                mentions,
                                                on_busy: "queue".to_owned(),
                                            })
                                            .await;
                                        hydrate_group_window(&rpc, &bridge, &group_chat_id, None).await;
                                    }
                                    Some(AppCommand::StopGroupTurn {
                                        group_chat_id,
                                        turn_id,
                                    }) => {
                                        let _ = rpc
                                            .cancel_group_turn(&CancelGroupTurnRequest {
                                                group_chat_id: group_chat_id.clone(),
                                                turn_id,
                                                scope: "turn".to_owned(),
                                            })
                                            .await;
                                        bridge.update_snapshot(|s| {
                                            if let Some(t) = s.group_threads.get_mut(&group_chat_id) {
                                                t.active_turn_id = None;
                                                t.streaming_bot_ids.clear();
                                                for ev in &mut t.events {
                                                    ev.streaming = false;
                                                }
                                            }
                                        });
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
                                        } else if matches!(
                                            method.as_str(),
                                            "settings.changed"
                                                | "project.bot.changed"
                                                | "workspace.changed"
                                                | "project.matter.changed"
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

    // Hydrate dynamic runtime/model/effort catalog from Peer Core (zero hardcoded models).
    if let Ok(catalog) = rpc.load_runtime_catalog().await {
        bridge.update_snapshot(|s| {
            s.runtime_catalog = catalog;
        });
    }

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
            hydrate_conversation_window(rpc, bridge, &bot.workspace_id, None).await;
            if let Ok(level) = rpc.read_access_policy(&bot.workspace_id).await {
                let ws_id = bot.workspace_id.clone();
                bridge.update_snapshot(|s| {
                    s.access_policies.insert(ws_id, level);
                });
            }
            if !bot.is_global()
                && let Ok(mut git) = rpc.git_overview(&bot.workspace_id).await
            {
                if let Some(first_repo) = git.repos.first()
                    && let Ok(branches) = rpc
                        .git_branches(&bot.workspace_id, &first_repo.repo_key)
                        .await
                {
                    git.candidate_branches = branches;
                }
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
    bridge.update_snapshot(|s| {
        s.ready = true;
    });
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
        s.bots = snap.bots;
        s.groups = snap.groups;
        s.workspace_count = snap.workspaces.len();
        s.workspaces = snap.workspaces;
        s.global_pinned = snap.global_preferences.pinned;
        s.last_error = None;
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
    if let Some(proj) = snapshot.projections.get_mut(&global_ws) {
        for item in &mut proj.items {
            item.title = item.title.replace("Frost v2 ", "");
            if let Some(d) = item.display.as_mut() {
                d.zh = d.zh.replace("Frost v2 ", "");
                d.en = d.en.replace("Frost v2 ", "");
            }
        }
    }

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
                        label: "Claude Sonnet 4.6".to_owned(),
                        provider_label: Some("Anthropic".to_owned()),
                        supported_efforts: vec![
                            "low".to_owned(),
                            "medium".to_owned(),
                            "high".to_owned(),
                            "xhigh".to_owned(),
                        ],
                        default_effort: Some("high".to_owned()),
                    },
                    RuntimeModelOption {
                        id: "gpt-5.4".to_owned(),
                        label: "GPT-5.4".to_owned(),
                        provider_label: Some("OpenAI".to_owned()),
                        supported_efforts: vec![
                            "low".to_owned(),
                            "medium".to_owned(),
                            "high".to_owned(),
                        ],
                        default_effort: Some("medium".to_owned()),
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
                        label: "GPT-5.4".to_owned(),
                        provider_label: Some("Codex CLI".to_owned()),
                        supported_efforts: vec![
                            "low".to_owned(),
                            "medium".to_owned(),
                            "high".to_owned(),
                            "xhigh".to_owned(),
                        ],
                        default_effort: Some("high".to_owned()),
                    },
                    RuntimeModelOption {
                        id: "gpt-5.3-codex".to_owned(),
                        label: "GPT-5.3 Codex".to_owned(),
                        provider_label: Some("Codex CLI".to_owned()),
                        supported_efforts: vec!["medium".to_owned(), "high".to_owned()],
                        default_effort: Some("high".to_owned()),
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
                    label: "Claude Opus 4.6".to_owned(),
                    provider_label: Some("Claude CLI".to_owned()),
                    supported_efforts: vec!["medium".to_owned(), "high".to_owned()],
                    default_effort: Some("high".to_owned()),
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
                    label: "OpenCode Default".to_owned(),
                    provider_label: Some("ACP".to_owned()),
                    supported_efforts: vec!["auto".to_owned(), "high".to_owned()],
                    default_effort: Some("auto".to_owned()),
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
