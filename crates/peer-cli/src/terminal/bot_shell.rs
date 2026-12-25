//! Full native Bot-list & Bot-conversation Ratatui shell (ADR 80, ADR 84, ADR 85, ADR 122, ADR 130).
//!
//! Composes `NativeProjectHost` with pure `peer_tui::render_bot_shell`, enforcing:
//! - Zero premature disk writes when browsing `BindWorkspace` or `BotList`.
//! - ADR 122 chrome: `"Peer"` on list page, `"Peer · <Name>"` inside bot, caret selection,
//!   full-width divider + composer, draft restore warnings NEVER blocking typing.
//! - Single-host lease awareness: shows quiet takeover banner when another host holds lease,
//!   runs `NativeProjectHost::tick` asynchronously without blocking keyboard/navigation/cancel.
//! - Full Bot slash commands (`/bots`, `/tasks`, `/task N`, `/cards`, `/approve N`, `/deny N`,
//!   `/answer N ...`, `/memory`, `/objectives`, `/model`, `/takeover`, `/older`, `/latest`,
//!   `/new`, `/save-draft`, `/classic`, `/help`, `/quit`) + `F2` Bot switch + `F3` model setup.

mod approval;
mod browser;
mod bus;
mod concierge;
mod coordination;
mod foreground;
mod frost;
mod global;
mod matter;
mod model_connection;
mod workspace;

use self::{
    coordination::TaskCoordination,
    foreground::{DirectPermission, ForegroundTick},
};
use super::{
    InteractiveMode, ShellOutcome, TerminalGuard,
    model_picker_adapter::load_picker_groups,
    resumed::ports::{Approval, Display, OutputPort, PermissionPort},
    theme_store::{self, TerminalPreferences},
};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use peer_project_agent::{
    BotProfile, DraftBody, DraftWriteRequest, FamiliarizeKind, ForegroundTickReport,
    GlobalBotPreferences, LeaseStatus, NativeProjectHost, PendingProbe, QuestionState, TurnEndKind,
    input_delivery::{InputDeliveryBlocker, InputDeliveryStage},
    load_local_image_attachment,
    matter::ConversationThreadTarget,
    now_iso, parse_iso_ms, project_reply_questions, project_reply_questions_with_queued,
    task_result_references,
};
use peer_protocol::interactive_result::{InteractiveAvailability, InteractiveOwner};
use peer_runtime::{
    CancellationToken,
    model_catalog::{ExecSelection, ExecSelectionError, has_role_model_config, resolve_exec},
    session_host::LocalPermissionDecision,
};
use peer_tui::{
    Action, BOT_SLASH_ITEMS, BotCardRow, BotMessageView, BotProcessDisclosure, BotRowView,
    BotScreen, BotShellView, BotSubView, BotTaskRow, ByteBudgetLru, CardNumbers, CardOperation,
    ClassicOverlay, Composer, Effect, MARKDOWN_WRAP_CACHE_BYTES, ModelPickerEvent,
    ModelPickerState, ProjectCommand, ReadingAnchor, RenderedBlock, ThemeMode, TuiLocale,
    WORDMARK_ANIMATION_TICK_MS, WORKING_ANIMATION_INTERVAL_MS, WrapCacheKey, action_for_event,
    filter_slash_items,
    frost::{frost_ansi, frost_palette, human_output, terminal_supports_truecolor},
    merge_received_inputs, parse_project_command, render_bot_shell_with_links, terminal_text,
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    sync::{Mutex as AsyncMutex, mpsc, watch},
    task::{JoinHandle, LocalSet},
};

struct ActiveTick {
    workspace_id: String,
    cancel: CancellationToken,
    task: JoinHandle<Result<Option<ForegroundTickReport>, InputDeliveryBlocker>>,
    foreground: Rc<ForegroundTick>,
}

struct ActiveWorker {
    epoch: u64,
    workspace_id: String,
    display: watch::Receiver<Display>,
    cancel: CancellationToken,
    task: JoinHandle<Result<(), String>>,
}

#[derive(Debug, Clone)]
enum BotCardAction {
    StartFamiliarize,
    AnswerQuestion { card_id: String, text: String },
    ConfirmResult { session_id: String },
    HandoffWorktree { session_id: String, merge: bool },
    RetryTurn { stopped_anchor: Option<String> },
    DecideObjectiveProposal { action_id: String, approve: bool },
    DecideObligationGrant { grant_id: String, confirm: bool },
    Command(String),
}

fn memory_policy_lines(
    policy: &peer_project_agent::memory::policy::EffectiveMemoryPolicy,
) -> Vec<String> {
    let state = |flag: Option<bool>| match flag {
        Some(true) => "on",
        Some(false) => "off",
        None => "unknown",
    };
    let mut lines = vec![
        format!("Memory v{}", policy.policy_epoch),
        format!(
            "Global {} · Project {} · Curate {} · Learn {}",
            state(policy.global_enabled),
            state(policy.project_enabled),
            state(policy.raw_auto_curate),
            state(policy.raw_learn_preferences),
        ),
        format!(
            "Effective use {} · collect {} · curate {} · learn {}",
            state(Some(policy.use_memory)),
            state(Some(policy.collect_episodes)),
            state(Some(policy.auto_curate)),
            state(Some(policy.learn_preferences)),
        ),
    ];
    lines.extend(
        policy
            .reason_codes
            .iter()
            .map(|reason| (*reason).to_owned()),
    );
    lines
}

fn is_transient_nav_command(raw: &str) -> bool {
    matches!(
        parse_project_command(raw),
        ProjectCommand::Classic
            | ProjectCommand::Quit
            | ProjectCommand::Bus(_)
            | ProjectCommand::Help
            | ProjectCommand::Version
            | ProjectCommand::TogglePanel
            | ProjectCommand::View(_)
            | ProjectCommand::Model
            | ProjectCommand::Theme(_)
            | ProjectCommand::Language(_)
            | ProjectCommand::Older
            | ProjectCommand::Latest
            | ProjectCommand::NewConversation
    )
}

struct BotShellState<'a> {
    home: PathBuf,
    workspace: PathBuf,
    launch_workspace: PathBuf,
    active_is_global: bool,
    project_open_actions: Vec<(String, String)>,
    concierge: concierge::ConciergeHistory,
    global_preferences: Option<GlobalBotPreferences>,
    prefs: &'a mut TerminalPreferences,
    host: Arc<NativeProjectHost>,
    screen: BotScreen,
    bots: Vec<BotRowView>,
    selected_bot: usize,
    active_workspace_id: Option<String>,
    active_bot_name: Option<String>,
    lease_banner: Option<String>,
    bot_bus: bus::BusPanel,
    messages: Vec<BotMessageView>,
    process: BotProcessDisclosure,
    tasks: Vec<BotTaskRow>,
    memory_policy: Vec<String>,
    memories: Vec<String>,
    objectives: Vec<String>,
    cards: Vec<BotCardRow>,
    card_actions: Vec<Vec<BotCardAction>>,
    card_numbers: CardNumbers,
    card_focus: bool,
    selected_card: usize,
    selected_card_option: usize,
    slash_selected: usize,
    animation_frame: usize,
    last_anim_tick: Instant,
    wordmark_started_at: Instant,
    last_wordmark_tick: Instant,
    anchor: ReadingAnchor,
    composer: Composer,
    draft_revision: u64,
    has_persisted_draft: bool,
    draft_warning: Option<String>,
    notice: Option<String>,
    delivery_notices: HashMap<String, InputDeliveryBlocker>,
    pending_scope: Option<String>,
    pending_messages: Vec<BotMessageView>,
    selected_provider: Option<String>,
    selected_model: Option<String>,
    selected_display_name: Option<String>,
    selected_effort: Option<String>,
    user_pinned_model: bool,
    model_picker: ModelPickerState,
    model_connection: model_connection::ModelConnection,
    approval: Option<Approval>,
    direct_approval_hidden: bool,
    overlay: ClassicOverlay,
    wrap_cache: ByteBudgetLru<WrapCacheKey, RenderedBlock>,
    active_tick: Option<ActiveTick>,
    parked_ticks: Vec<ActiveTick>,
    foreground_gate: Arc<AsyncMutex<()>>,
    active_workers: HashMap<String, ActiveWorker>,
    worker_prompt_tx: mpsc::Sender<Approval>,
    worker_prompt_rx: mpsc::Receiver<Approval>,
    worker_display_tx: watch::Sender<Display>,
    worker_display_rx: watch::Receiver<Display>,
    queued_ticks: VecDeque<String>,
    takeover_pending_since: Option<Instant>,
    browser_lease_handoffs: HashSet<String>,
    yielded_until: HashMap<String, Instant>,
    last_activity_revision: u64,
    last_refresh: Instant,
    last_maintenance: Instant,
    interaction_limit: usize,
    active_task_results: Vec<(String, String)>,
    coordination: TaskCoordination,
    matter_panel: matter::MatterPanel,
    directory: workspace::WorkspaceView,
    truecolor: bool,
    bot_drafts: HashMap<String, (Composer, ReadingAnchor)>,
    terminal_cols: u16,
}

impl<'a> BotShellState<'a> {
    async fn open(
        home: PathBuf,
        launch_workspace: PathBuf,
        mode: InteractiveMode,
        prefs: &'a mut TerminalPreferences,
    ) -> io::Result<Self> {
        let host = Arc::new(
            NativeProjectHost::new(&home, crate::VERSION.trim(), None)
                .map_err(|e| io::Error::other(e.to_string()))?,
        );
        let preferences = global::load(&home).await;
        let initial =
            global::startup(&host, &launch_workspace, mode, preferences.as_ref().ok()).await;
        let mut notice = preferences.as_ref().err().map(ToString::to_string);
        let initial = match initial {
            Ok(initial) => initial,
            Err(error) if mode == InteractiveMode::Global => return Err(error),
            Err(error) => {
                notice = Some(error.to_string());
                None
            }
        };
        let (workspace, active) = initial
            .map(|(path, profile)| (path, Some(profile)))
            .unwrap_or_else(|| (launch_workspace.clone(), None));
        let active_is_global = active.as_ref().is_some_and(BotProfile::is_global);
        let active_ws = active.as_ref().map(|profile| profile.workspace_id.clone());
        let active_name = active.map(|profile| profile.display_name);
        let initial_screen = if active_ws.is_some() {
            BotScreen::Conversation
        } else {
            BotScreen::BotList
        };

        let mut selected_provider = None;
        let mut selected_model = None;
        let mut selected_display_name = None;
        let mut selected_effort = None;
        let initial_resolved = match active_ws.as_deref() {
            Some(ws_id) => {
                host.resolve_bot_model_selection(ws_id, "project_agent", None, None, None, false)
            }
            None => resolve_exec(&home, None, None, None, false),
        };
        if let Ok(resolved) = initial_resolved {
            selected_provider = Some(resolved.entry.provider_id);
            selected_model = Some(resolved.entry.model_id);
            selected_display_name = Some(resolved.entry.display_name);
            selected_effort = resolved.selection["reasoningEffort"]
                .as_str()
                .map(str::to_owned);
        }

        let (worker_prompt_tx, worker_prompt_rx) = mpsc::channel(8);
        let (worker_display_tx, worker_display_rx) = watch::channel(Display::default());
        host.runner().set_direct_permission_factory(Arc::new({
            let requests = worker_prompt_tx.clone();
            let display = worker_display_tx.clone();
            move |_| {
                Box::new(DirectPermission(PermissionPort {
                    requests: requests.clone(),
                    display: display.clone(),
                }))
            }
        }));
        let mut state = Self {
            bot_bus: bus::BusPanel::new(&home),
            home,
            workspace,
            launch_workspace,
            active_is_global,
            project_open_actions: Vec::new(),
            concierge: concierge::ConciergeHistory::default(),
            global_preferences: preferences.ok(),
            prefs,
            host,
            screen: initial_screen,
            bots: Vec::new(),
            selected_bot: 0,
            active_workspace_id: active_ws,
            active_bot_name: active_name,
            lease_banner: None,
            messages: Vec::new(),
            process: BotProcessDisclosure::default(),
            tasks: Vec::new(),
            memory_policy: Vec::new(),
            memories: Vec::new(),
            objectives: Vec::new(),
            cards: Vec::new(),
            card_actions: Vec::new(),
            card_numbers: CardNumbers::default(),
            card_focus: false,
            selected_card: 0,
            selected_card_option: 0,
            slash_selected: 0,
            animation_frame: 0,
            last_anim_tick: Instant::now(),
            wordmark_started_at: Instant::now(),
            last_wordmark_tick: Instant::now(),
            anchor: ReadingAnchor::FollowingLatest,
            composer: Composer::default(),
            draft_revision: 0,
            has_persisted_draft: false,
            draft_warning: None,
            notice,
            delivery_notices: HashMap::new(),
            pending_scope: None,
            pending_messages: Vec::new(),
            selected_provider,
            selected_model,
            selected_display_name,
            selected_effort,
            user_pinned_model: false,
            model_picker: ModelPickerState::default(),
            model_connection: model_connection::ModelConnection::default(),
            approval: None,
            direct_approval_hidden: false,
            overlay: ClassicOverlay::None,
            wrap_cache: ByteBudgetLru::new(MARKDOWN_WRAP_CACHE_BYTES, 512),
            active_tick: None,
            parked_ticks: Vec::new(),
            foreground_gate: Arc::new(AsyncMutex::new(())),
            active_workers: HashMap::new(),
            worker_prompt_tx,
            worker_prompt_rx,
            worker_display_tx,
            worker_display_rx,
            queued_ticks: VecDeque::new(),
            takeover_pending_since: None,
            browser_lease_handoffs: HashSet::new(),
            yielded_until: HashMap::new(),
            last_activity_revision: 0,
            last_refresh: Instant::now(),
            last_maintenance: Instant::now(),
            interaction_limit: 40,
            active_task_results: Vec::new(),
            coordination: TaskCoordination::default(),
            directory: workspace::WorkspaceView::default(),
            matter_panel: matter::MatterPanel::default(),
            truecolor: terminal_supports_truecolor(std::env::var("COLORTERM").ok().as_deref()),
            bot_drafts: HashMap::new(),
            terminal_cols: crossterm::terminal::size()
                .map(|(cols, _)| cols)
                .unwrap_or(120),
        };
        state.matter_panel.resize(state.terminal_cols);
        if state.active_workspace_id.is_some() && !state.active_is_global {
            state.matter_panel.set_branch(&state.workspace);
        }
        state.refresh_snapshot(true);
        Ok(state)
    }

    fn resolve_role_selection(&self, role: &str) -> Result<ExecSelection, ExecSelectionError> {
        self.resolve_role_selection_for(self.active_workspace_id.as_deref(), role)
    }

    fn resolve_role_selection_for(
        &self,
        workspace: Option<&str>,
        role: &str,
    ) -> Result<ExecSelection, ExecSelectionError> {
        let (p, m, e) = if role == "project_agent"
            && self.user_pinned_model
            && workspace == self.active_workspace_id.as_deref()
        {
            (
                self.selected_provider.as_deref(),
                self.selected_model.as_deref(),
                self.selected_effort.as_deref(),
            )
        } else {
            (None, None, None)
        };
        match workspace {
            Some(ws_id) => self
                .host
                .resolve_bot_model_selection(ws_id, role, p, m, e, false),
            None => resolve_exec(&self.home, p, m, e, false),
        }
    }

    fn sync_role_model_badge(&mut self) {
        if self.user_pinned_model {
            return;
        }
        if let Ok(resolved) = self.resolve_role_selection("project_agent") {
            self.selected_provider = Some(resolved.entry.provider_id);
            self.selected_model = Some(resolved.entry.model_id);
            self.selected_display_name = Some(resolved.entry.display_name);
            self.selected_effort = resolved.selection["reasoningEffort"]
                .as_str()
                .map(str::to_owned);
        } else {
            self.selected_provider = None;
            self.selected_model = None;
            self.selected_display_name = None;
            self.selected_effort = None;
        }
    }

    fn refresh_bots(&mut self) {
        let by_ws = self.host.supervisor().list_all_bot_sessions();
        let listed = self.host.directory().list(&by_ws);
        let previous = self
            .bots
            .get(self.selected_bot)
            .map(|row| row.workspace_id.clone());
        let pref = self.global_preferences.as_ref();
        let old = std::mem::take(&mut self.bots);
        let mut listed: Vec<_> = listed
            .into_iter()
            .filter(|item| !item.profile.is_global() || pref.is_some_and(|p| p.visible))
            .collect();
        if pref.is_some_and(|p| p.pinned)
            && let Some(index) = listed.iter().position(|item| item.profile.is_global())
        {
            listed[..=index].rotate_right(1);
        }
        self.bots = listed.into_iter().map(|item| {
            let matters = peer_core_rpc::request_local_project_matter(
                &self.host,
                "project.matter.list",
                serde_json::json!({"version":1,"workspaceId":item.workspace_id,"page":{"limit":100,"deliveredLimit":1}}),
            );
            BotRowView {
                is_global: item.profile.is_global(),
                pinned: item.profile.is_global() && pref.is_some_and(|p| p.pinned),
                workspace_id: item.workspace_id,
                display_name: item.profile.display_name,
                last_activity: (!item.last_active_at.is_empty()).then_some(item.last_active_at),
                needs_you: matters["needsYou"].as_array().map_or(item.state.needs_you, Vec::len),
                running: matters["activeCount"].as_u64().map_or(item.state.running, |n| n as usize),
                unread: item.state.unread,
                preview: (!item.preview.is_empty()).then_some(item.preview),
            }
        }).collect();
        self.selected_bot = previous
            .as_ref()
            .and_then(|id| self.bots.iter().position(|row| &row.workspace_id == id))
            .unwrap_or_else(|| self.selected_bot.min(self.bots.len().saturating_sub(1)));
        self.matter_panel.refresh_bot_selection(&old, &self.bots);
    }

    fn open_task_report(&mut self, workspace: &str, session_id: &str) {
        match self.host.supervisor().read_report(workspace, session_id) {
            Ok(rep) => {
                let result_refs = task_result_references(&rep.evidence_refs);
                self.active_task_results = result_refs
                    .iter()
                    .map(|r| (session_id.to_owned(), r.clone()))
                    .collect();
                let results_section = if result_refs.is_empty() {
                    String::new()
                } else {
                    let lines: Vec<String> = result_refs
                        .iter()
                        .enumerate()
                        .map(|(i, r)| format!("  /result {} -> {r}", i + 1))
                        .collect();
                    format!("\n\n固定结果 (/result N):\n{}", lines.join("\n"))
                };
                let isolation = rep
                    .delivery_binding
                    .as_ref()
                    .map(|binding| {
                        crate::bots::matter::delivery_binding_lines(
                            binding,
                            self.prefs.locale.is_zh(),
                        )
                        .join("\n")
                    })
                    .filter(|details| !details.is_empty())
                    .map(|details| format!("\n\n{details}"))
                    .unwrap_or_default();
                let body = format!(
                    "状态: {}\n核验结论: {}（独立核验: {}）\n签收: {}\n证据引用 ({}): {}\n\n变更文件 ({}): {}\n\n摘要:\n{}{results_section}{isolation}",
                    rep.summary.status,
                    rep.verdict_outcome,
                    rep.independent_verifier,
                    if rep.summary.accepted {
                        rep.summary.accepted_by.as_deref().unwrap_or("已签收")
                    } else {
                        "未签收"
                    },
                    rep.evidence_refs.len(),
                    rep.evidence_refs.join(", "),
                    rep.changed_files.len(),
                    rep.changed_files.join(", "),
                    rep.worker_output
                );
                self.coordination.select(&self.home, workspace, session_id);
                self.screen = BotScreen::TaskDetail {
                    title: rep.summary.title,
                    body,
                };
            }
            Err(err) => {
                self.notice = Some(format!("无法读取任务详情（{}）。", err.code));
            }
        }
    }

    fn refresh_snapshot(&mut self, load_draft: bool) {
        self.last_refresh = Instant::now();
        match &self.screen {
            BotScreen::BindWorkspace { .. } => return,
            BotScreen::BotList => {
                self.refresh_bots();
                return;
            }
            _ => {}
        }

        let Some(ws_id) = self.active_workspace_id.clone() else {
            return;
        };

        self.lease_banner = self
            .host
            .active_lease(&ws_id)
            .ok()
            .flatten()
            .filter(|owner| owner.host_id != self.host.host_id())
            .map(|owner| {
                match owner.surface {
                    peer_protocol::HostSurface::Desktop => "desktop",
                    peer_protocol::HostSurface::Tui => "tui",
                }
                .to_owned()
            });
        if self.pending_scope.as_deref() != Some(&ws_id) {
            self.pending_scope = Some(ws_id.clone());
            self.pending_messages.clear();
            self.messages.clear();
        }
        let queue = self
            .host
            .directory()
            .pending_input_projection(&ws_id, &ConversationThreadTarget::MainChat);
        if let Some(pending) = queue["pendingInputs"].as_array() {
            self.pending_messages = pending
                .iter()
                .filter_map(|row| {
                    Some(BotMessageView::received_input(
                        row["inputId"].as_str()?,
                        row["text"].as_str()?.to_owned(),
                        row["createdAt"].as_str()?.to_owned(),
                    ))
                })
                .collect();
            if self
                .delivery_notices
                .get(&ws_id)
                .is_some_and(|value| value.stage == InputDeliveryStage::Queue)
            {
                self.delivery_notices.remove(&ws_id);
            }
        } else if let Some(code) = queue["pendingInputsErrorCode"].as_str() {
            let stage = if code.starts_with("BACKGROUND_HISTORY_") {
                InputDeliveryStage::Commit
            } else {
                InputDeliveryStage::Queue
            };
            self.delivery_notices
                .insert(ws_id.clone(), InputDeliveryBlocker::new(stage, code, None));
        }

        // Load recoverable draft on initial open; failure sets warning without blocking typing (ADR 122 §3).
        if load_draft {
            match self.host.drafts().read(&ws_id, "tui", false) {
                Ok(snap) => {
                    self.draft_revision = snap.revision;
                    self.draft_warning = None;
                    self.has_persisted_draft = !snap.draft.text.is_empty();
                    if self.composer.draft().is_empty()
                        && !snap.draft.text.is_empty()
                        && !is_transient_nav_command(&snap.draft.text)
                    {
                        self.composer.apply(Action::Insert(snap.draft.text));
                    }
                }
                Err(err) => {
                    self.draft_warning = Some(format!(
                        "草稿恢复失败（{}），仍可正常输入或运行 /save-draft",
                        err.code
                    ));
                }
            }
        }

        // Load bounded paginated bot interactions
        let mut familiarize_offer = None;
        let mut raw_messages = Vec::new();
        if let Ok(page) =
            self.host
                .directory()
                .read_interactions(&ws_id, self.interaction_limit, None)
        {
            familiarize_offer = page.familiarize_offer;
            if self.active_is_global {
                self.concierge
                    .refresh(&self.host, &ws_id, &page.source_version);
                self.project_open_actions = self.concierge.actions(&self.host);
            }
            raw_messages = page.messages;
            self.matter_panel
                .refresh_deliveries(&self.host, &ws_id, &raw_messages);
            let by_id: HashMap<String, String> = raw_messages
                .iter()
                .filter_map(|m| {
                    let id = m["id"].as_str()?;
                    let content = m["content"].as_str().unwrap_or("");
                    (!id.is_empty() && !content.is_empty())
                        .then(|| (id.to_owned(), content.to_owned()))
                })
                .collect();
            self.messages = raw_messages
                .iter()
                .map(|m| {
                    let reply_to_echo = m["replyTo"]
                        .as_array()
                        .or_else(|| m["meta"]["replyTo"].as_array())
                        .and_then(|arr| arr.first())
                        .and_then(|v| v.as_str())
                        .and_then(|rid| by_id.get(rid))
                        .cloned();
                    let marks: Vec<String> = m["marks"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|mk| {
                            mk["outcome"]
                                .as_str()
                                .or_else(|| mk["state"].as_str())
                                .map(str::to_owned)
                        })
                        .collect();
                    let card_number = m["cards"]
                        .as_array()
                        .and_then(|arr| arr.first())
                        .filter(|c| c["kind"] != "matter_delivery")
                        .and_then(|c| c["cardId"].as_str())
                        .map(|cid| self.card_numbers.assign(&ws_id, cid));
                    let card_summary = m["cards"]
                        .as_array()
                        .and_then(|arr| arr.first())
                        .and_then(|c| c["content"].as_str())
                        .map(str::to_owned);
                    let mut reply = BotMessageView {
                        reply_to_echo,
                        marks,
                        card_number,
                        card_summary,
                        ..bot_message(m)
                    };
                    if self.active_is_global {
                        self.concierge
                            .decorate_reply(m, &mut reply, &self.project_open_actions);
                    }
                    reply
                })
                .collect();
        }

        merge_received_inputs(&mut self.messages, &self.pending_messages);

        // Tasks
        let sessions = self.host.supervisor().list_sessions(&ws_id);
        self.tasks = sessions
            .iter()
            .enumerate()
            .map(|(i, s)| BotTaskRow {
                number: i + 1,
                session_id: s.session_id.clone(),
                title: s.title.clone(),
                status: s.status.clone(),
                accepted: s.accepted,
                updated_at: s.updated_at.clone(),
            })
            .collect();

        // Pending cards (plan approvals, open reply questions, un-superseded unavailable retry, familiarize offer)
        let zh = self.prefs.locale.is_zh();
        let mut cards = Vec::new();
        let mut card_actions = Vec::new();
        for s in &sessions {
            if let Some(ref aid) = s.approval_id
                && s.phase == "awaiting_approval"
            {
                let num = self.card_numbers.assign(&ws_id, aid);
                cards.push(BotCardRow {
                    number: num,
                    card_id: aid.clone(),
                    kind: if zh { "计划批准" } else { "Approval" }.to_owned(),
                    title: s.title.clone(),
                    summary: if zh {
                        format!("委派会话 {} 等待计划批准", s.session_id)
                    } else {
                        format!("Work session {} awaits plan approval", s.session_id)
                    },
                    actions: vec![
                        if zh { "批准" } else { "Approve" }.to_owned(),
                        if zh { "拒绝" } else { "Deny" }.to_owned(),
                    ],
                });
                card_actions.push(vec![
                    BotCardAction::Command(format!("/approve {num}")),
                    BotCardAction::Command(format!("/deny {num}")),
                ]);
            }
            if s.status == "result_ready" && !s.accepted {
                let card_id = format!("card:confirm:{}", s.session_id);
                let num = self.card_numbers.assign(&ws_id, &card_id);
                cards.push(BotCardRow {
                    number: num,
                    card_id,
                    kind: if zh {
                        "待确认结果"
                    } else {
                        "Confirm Result"
                    }
                    .to_owned(),
                    title: s.title.clone(),
                    summary: if zh {
                        format!("委派会话 {} 已完成，等待确认接收", s.session_id)
                    } else {
                        format!(
                            "Work session {} completed and awaits confirmation",
                            s.session_id
                        )
                    },
                    actions: vec![if zh { "确认接收" } else { "Confirm" }.to_owned()],
                });
                card_actions.push(vec![BotCardAction::ConfirmResult {
                    session_id: s.session_id.clone(),
                }]);
            }
            if s.accepted
                && s.worktree_path.is_some()
                && !matches!(
                    s.handoff_status.as_deref(),
                    Some("delivered" | "discarded" | "nothing_to_merge")
                )
            {
                let card_id = format!("card:handoff:{}", s.session_id);
                let num = self.card_numbers.assign(&ws_id, &card_id);
                cards.push(BotCardRow {
                    number: num,
                    card_id,
                    kind: if zh {
                        "变更交付"
                    } else {
                        "Worktree Handoff"
                    }
                    .to_owned(),
                    title: s.title.clone(),
                    summary: if zh {
                        format!("隔离分支变更待处理（{}）", s.session_id)
                    } else {
                        format!(
                            "Isolated worktree changes ready for handoff ({})",
                            s.session_id
                        )
                    },
                    actions: vec![
                        if zh { "合并变更" } else { "Merge" }.to_owned(),
                        if zh { "丢弃分支" } else { "Discard" }.to_owned(),
                    ],
                });
                card_actions.push(vec![
                    BotCardAction::HandoffWorktree {
                        session_id: s.session_id.clone(),
                        merge: true,
                    },
                    BotCardAction::HandoffWorktree {
                        session_id: s.session_id.clone(),
                        merge: false,
                    },
                ]);
            }
        }
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        let base_q_states = project_reply_questions(&raw_messages, now_ms);
        let q_states = if base_q_states
            .values()
            .any(|st| st.state == QuestionState::Open)
        {
            let queued = self
                .host
                .inputs()
                .list_unconsumed_meta(&ws_id)
                .unwrap_or_default();
            if queued.is_empty() {
                base_q_states
            } else {
                project_reply_questions_with_queued(&raw_messages, &queued, now_ms)
            }
        } else {
            base_q_states
        };
        for m in &raw_messages {
            if m["kind"] == "agent_reply"
                && m["question"].is_object()
                && let Some(msg_id) = m["id"].as_str().filter(|s| !s.is_empty())
                && q_states
                    .get(msg_id)
                    .is_some_and(|st| st.state == QuestionState::Open)
            {
                let card_id = format!("card:question:reply:{msg_id}");
                let num = self.card_numbers.assign(&ws_id, &card_id);
                let prompt = m["question"]["prompt"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let content = m["content"].as_str().map(str::trim).unwrap_or("");
                let title: String = prompt.unwrap_or(content).chars().take(120).collect();
                let summary = match prompt {
                    Some(p) if !content.is_empty() && p != content => {
                        content.chars().take(180).collect()
                    }
                    _ => String::new(),
                };
                let options: Vec<String> = m["question"]["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| {
                        v.as_str()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                    })
                    .collect();
                let (actions, acts) = if !options.is_empty() {
                    let acts = options
                        .iter()
                        .map(|opt| BotCardAction::AnswerQuestion {
                            card_id: card_id.clone(),
                            text: opt.clone(),
                        })
                        .collect();
                    (options, acts)
                } else {
                    (
                        vec![if zh { "回复此问题" } else { "Reply" }.to_owned()],
                        vec![BotCardAction::Command(format!("/answer {num} "))],
                    )
                };
                cards.push(BotCardRow {
                    number: num,
                    card_id,
                    kind: if zh { "等待选择" } else { "Question" }.to_owned(),
                    title,
                    summary,
                    actions,
                });
                card_actions.push(acts);
            }
        }
        if let Some(retry_idx) = raw_messages.iter().rposition(|m| {
            m["kind"] == "system_card"
                && matches!(
                    m["card"].as_str(),
                    Some("agent_unavailable" | "agent_stopped")
                )
        }) {
            let superseded = raw_messages[retry_idx + 1..]
                .iter()
                .any(|m| matches!(m["kind"].as_str(), Some("agent_reply" | "user_input")));
            if !superseded {
                let m = &raw_messages[retry_idx];
                let card_kind = m["card"].as_str().unwrap_or("agent_unavailable");
                let turn_id = m["turnId"]
                    .as_str()
                    .or_else(|| m["id"].as_str())
                    .unwrap_or("retry");
                let card_id = format!("card:{card_kind}:{turn_id}");
                let num = self.card_numbers.assign(&ws_id, &card_id);
                let stopped = card_kind == "agent_stopped";
                let title: String = m["content"]
                    .as_str()
                    .unwrap_or(if stopped {
                        if zh {
                            "回复已停止"
                        } else {
                            "Reply stopped"
                        }
                    } else if zh {
                        "代理暂时不可用"
                    } else {
                        "Agent unavailable"
                    })
                    .chars()
                    .take(120)
                    .collect();
                let stopped_anchor = if stopped {
                    m["replyTo"]
                        .as_array()
                        .and_then(|a| a.first())
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned)
                } else {
                    None
                };
                cards.push(BotCardRow {
                    number: num,
                    card_id,
                    kind: if stopped {
                        if zh { "已停止" } else { "Stopped" }
                    } else if zh {
                        "代理异常"
                    } else {
                        "Unavailable"
                    }
                    .to_owned(),
                    title,
                    summary: String::new(),
                    actions: vec![if zh { "重试" } else { "Retry" }.to_owned()],
                });
                card_actions.push(vec![BotCardAction::RetryTurn { stopped_anchor }]);
            }
        }
        for prop in self.host.objective_actions().pending(&ws_id) {
            let card_id = peer_project_agent::objective_action_card_id(&prop.action_id);
            let num = self.card_numbers.assign(&ws_id, &card_id);
            let title = prop.input["title"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&prop.objective_id)
                .chars()
                .take(120)
                .collect();
            cards.push(BotCardRow {
                number: num,
                card_id,
                kind: if zh { "目标提案" } else { "Proposal" }.to_owned(),
                title,
                summary: if zh {
                    format!("目标 {} 触发执行提案", prop.objective_id)
                } else {
                    format!("Objective {} proposed task execution", prop.objective_id)
                },
                actions: vec![
                    if zh { "批准执行" } else { "Approve" }.to_owned(),
                    if zh { "忽略" } else { "Decline" }.to_owned(),
                ],
            });
            card_actions.push(vec![
                BotCardAction::DecideObjectiveProposal {
                    action_id: prop.action_id.clone(),
                    approve: true,
                },
                BotCardAction::DecideObjectiveProposal {
                    action_id: prop.action_id,
                    approve: false,
                },
            ]);
        }
        let mut obligation_titles: Vec<String> = Vec::new();
        for grant in self.host.pending_obligation_grants(&ws_id) {
            if let Some(grant_id) = grant["grantId"].as_str().filter(|s| !s.is_empty()) {
                let card_id = format!("card:obligation:{grant_id}");
                let num = self.card_numbers.assign(&ws_id, &card_id);
                let title: String = grant["items"][0]["title"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(grant_id)
                    .chars()
                    .take(120)
                    .collect();
                obligation_titles.push(title.clone());
                cards.push(BotCardRow {
                    number: num,
                    card_id,
                    kind: if zh {
                        "上次操作中途中断，待你确认"
                    } else {
                        "Interrupted action"
                    }
                    .to_owned(),
                    title,
                    summary: if zh {
                        "确认工作区现场无误后即可继续后续对话。".to_owned()
                    } else {
                        "Confirm the workspace looks right to continue.".to_owned()
                    },
                    actions: vec![
                        if zh {
                            "确认并继续"
                        } else {
                            "Confirm & continue"
                        }
                        .to_owned(),
                        if zh { "暂不处理" } else { "Not now" }.to_owned(),
                    ],
                });
                card_actions.push(vec![
                    BotCardAction::DecideObligationGrant {
                        grant_id: grant_id.to_owned(),
                        confirm: true,
                    },
                    BotCardAction::DecideObligationGrant {
                        grant_id: grant_id.to_owned(),
                        confirm: false,
                    },
                ]);
            }
        }
        if familiarize_offer.is_some() {
            let card_id = format!("offer:familiarize:{ws_id}");
            let num = self.card_numbers.assign(&ws_id, &card_id);
            cards.push(BotCardRow {
                number: num,
                card_id,
                kind: String::new(),
                title: if zh {
                    "要我先熟悉一下这个项目吗？"
                } else {
                    "Shall I familiarize myself with this project?"
                }
                .to_owned(),
                summary: String::new(),
                actions: vec![
                    if zh {
                        "先熟悉一下项目"
                    } else {
                        "Familiarize with project"
                    }
                    .to_owned(),
                ],
            });
            card_actions.push(vec![BotCardAction::StartFamiliarize]);
        }
        self.cards = cards;
        self.card_actions = card_actions;
        if self.cards.is_empty() {
            self.card_focus = false;
            self.selected_card = 0;
            self.selected_card_option = 0;
        } else {
            if self.selected_card >= self.cards.len() {
                self.selected_card = self.cards.len() - 1;
                self.selected_card_option = 0;
            }
            let act_len = self.cards[self.selected_card].actions.len();
            if act_len == 0 {
                self.selected_card_option = 0;
            } else if self.selected_card_option >= act_len {
                self.selected_card_option = act_len - 1;
            }
        }

        // Memories & Objectives (lazy-loaded when their subview is open)
        if self.screen == BotScreen::Memory {
            let policy = self.host.memory_policy(&ws_id);
            self.memory_policy = memory_policy_lines(&policy);
            self.memories = if policy.allows_legacy_read() {
                self.host
                    .memory()
                    .visible_search_items(Some(&ws_id))
                    .into_iter()
                    .take(50)
                    .map(|m| format!("[{}/{}] {}", m.scope, m.kind, m.text))
                    .collect()
            } else {
                Vec::new()
            };
        }
        let all_objectives = self.host.objectives().list(&ws_id).unwrap_or_default();
        if self.screen == BotScreen::Objectives {
            self.objectives = all_objectives
                .into_iter()
                .take(50)
                .map(|o| format!("[{}] {} — {}", o.status, o.title, o.outcome))
                .collect();
        }

        self.matter_panel
            .refresh_list(&self.host, &ws_id, &sessions, &self.cards, zh);
        self.matter_panel.refresh_detail(&self.host, &ws_id);

        let mut outputs = Vec::new();
        let mut seen = HashSet::new();
        if let Some(conversation_id) = self
            .host
            .profiles()
            .read(&ws_id)
            .and_then(|p| p.agent_conversation_id)
        {
            let owner = InteractiveOwner {
                workspace_id: ws_id.clone(),
                conversation_id,
            };
            if let Ok(items) = self.host.interactive_results().list_for_owner(&owner) {
                for item in items
                    .into_iter()
                    .filter(|item| item["cleaned"] != true)
                    .take(4)
                {
                    if let Some(title) = item["title"].as_str()
                        && human_output(title)
                        && seen.insert(title.to_owned())
                    {
                        outputs.push(title.to_owned());
                    }
                }
            }
        }
        for session in sessions.iter().take(3) {
            if let Ok(report) = self
                .host
                .supervisor()
                .read_report(&ws_id, &session.session_id)
            {
                for path in report
                    .changed_files
                    .into_iter()
                    .filter(|path| human_output(path))
                {
                    if seen.insert(path.clone()) {
                        outputs.push(path);
                    }
                }
            }
        }
        self.matter_panel.work.outputs = outputs;

        // Mark read when viewing latest conversation messages.
        if self.screen == BotScreen::Conversation
            && self.matter_panel.is_chat()
            && self.anchor.is_following()
        {
            let _ = self.host.directory().mark_read(&ws_id, None);
        }
    }

    fn clear_persisted_draft(&mut self) {
        if !self.has_persisted_draft {
            return;
        }
        let Some(ws_id) = self.active_workspace_id.as_deref() else {
            return;
        };
        if self
            .host
            .drafts()
            .write(DraftWriteRequest {
                workspace_id: ws_id,
                surface: "tui",
                revision: self.draft_revision,
                draft: DraftBody::default(),
                pending: vec![],
                uploads: vec![],
            })
            .is_ok()
        {
            self.has_persisted_draft = false;
            if let Ok(snap) = self.host.drafts().read(ws_id, "tui", false) {
                self.draft_revision = snap.revision;
            }
        }
    }

    fn save_draft(&mut self) {
        let Some(ref ws_id) = self.active_workspace_id else {
            return;
        };
        match self.host.drafts().write(DraftWriteRequest {
            workspace_id: ws_id,
            surface: "tui",
            revision: self.draft_revision,
            draft: DraftBody {
                text: self.composer.draft().to_owned(),
                ..Default::default()
            },
            pending: vec![],
            uploads: vec![],
        }) {
            Ok(rev) => {
                self.draft_revision = rev;
                self.has_persisted_draft = !self.composer.draft().is_empty();
                self.draft_warning = None;
                self.notice = Some("草稿已保存。".to_owned());
            }
            Err(err) => {
                self.draft_warning =
                    Some(format!("草稿保存失败（{}），本地编辑已保留。", err.code));
            }
        }
    }

    async fn execute_card_action(
        &mut self,
        card_idx: usize,
        opt_idx: usize,
    ) -> Option<ShellOutcome> {
        let action = self
            .card_actions
            .get(card_idx)
            .and_then(|acts| acts.get(opt_idx))
            .cloned()?;
        self.card_focus = false;
        match action {
            BotCardAction::StartFamiliarize => {
                let ws_id = self.active_workspace_id.clone()?;
                let selection = self
                    .resolve_role_selection("session_worker")
                    .or_else(|_| self.resolve_role_selection("project_agent"))
                    .map(|r| r.selection)
                    .unwrap_or(serde_json::Value::Null);
                match self.host.start_familiarize(&ws_id, selection) {
                    Ok(res) => {
                        self.screen = BotScreen::Conversation;
                        match res.kind {
                            FamiliarizeKind::Skipped => (),
                            FamiliarizeKind::Research { .. } => {
                                self.notice = Some(
                                    if res.reused {
                                        "项目熟悉任务已在进行中。"
                                    } else {
                                        "已开始只读熟悉项目，正在后台推进…"
                                    }
                                    .to_owned(),
                                );
                                self.refresh_snapshot(false);
                                self.trigger_background_tick();
                            }
                            FamiliarizeKind::Blank => {
                                self.notice = Some("已询问项目职责。".to_owned());
                                self.refresh_snapshot(false);
                            }
                        }
                    }
                    Err(err) => {
                        if err.code == "desktop_approval_required" {
                            self.notice =
                                Some("请在桌面处理这个操作（当前终端为只读客户端）。".to_owned());
                        } else {
                            self.notice = Some(format!("启动熟悉项目失败（{}）。", err.code));
                        }
                    }
                }
                None
            }
            BotCardAction::AnswerQuestion { card_id, text } => {
                let ws_id = self.active_workspace_id.clone()?;
                if self.active_is_global && self.resolve_role_selection("project_agent").is_err() {
                    self.notice = Some(
                        if self.prefs.locale.is_zh() {
                            "请先按 F3 连接模型。草稿已保留。"
                        } else {
                            "Press F3 to connect a model. Your draft is still here."
                        }
                        .to_owned(),
                    );
                    return None;
                }
                let input_id = uuid::Uuid::new_v4().to_string();
                match self
                    .host
                    .submit_user_input(&ws_id, &input_id, &text, Some(card_id))
                {
                    Ok(_) => {
                        self.anchor.jump_to_latest();
                        self.screen = BotScreen::Conversation;
                        self.notice = Some("已提交选择，正在推进…".to_owned());
                        self.refresh_snapshot(false);
                        self.trigger_background_tick();
                    }
                    Err(err) => {
                        self.notice = Some(format!("提交回答失败（{}）。", err.code));
                    }
                }
                None
            }
            BotCardAction::ConfirmResult { session_id } => {
                let ws_id = self.active_workspace_id.clone()?;
                match self.host.confirm_session_result(&ws_id, &session_id, None) {
                    Ok(decision) if decision.accepted_by.is_some() => {
                        self.notice = Some(format!("已确认接收会话 {} 的结果。", session_id));
                    }
                    Ok(decision) => {
                        let reasons = if decision.reasons.is_empty() {
                            "close_gate_unmet".to_owned()
                        } else {
                            decision.reasons.join(", ")
                        };
                        self.notice = Some(format!("结果暂未满足接收条件（{reasons}）。"));
                    }
                    Err(err) => {
                        self.notice = Some(format!("确认结果失败（{}）。", err.code));
                    }
                }
                self.refresh_snapshot(false);
                None
            }
            BotCardAction::HandoffWorktree { session_id, merge } => {
                let ws_id = self.active_workspace_id.clone()?;
                match self
                    .host
                    .handoff_session_worktree(&ws_id, &session_id, merge)
                {
                    Ok(res) => {
                        let status = res["status"].as_str().unwrap_or("unknown");
                        self.notice = Some(match status {
                            "delivered" => format!("已合并会话 {} 的分支变更。", session_id),
                            "nothing_to_merge" => {
                                format!("会话 {} 没有可合并的变更。", session_id)
                            }
                            "discarded" => format!("已丢弃会话 {} 的隔离分支。", session_id),
                            "stopped" => format!(
                                "无法合并分支（{}）。",
                                res["reason"].as_str().unwrap_or("stopped")
                            ),
                            _ => format!("分支处理状态：{status}"),
                        });
                    }
                    Err(err) => {
                        self.notice = Some(format!("处理工作区分支失败（{}）。", err.code));
                    }
                }
                self.refresh_snapshot(false);
                None
            }
            BotCardAction::RetryTurn { stopped_anchor } => {
                let ws_id = self.active_workspace_id.clone()?;
                self.host.runner().reset_circuit_breaker_for(&ws_id);
                if let Some(anchor) = stopped_anchor
                    && let Err(err) = self.host.retry_stopped_input(&ws_id, &anchor)
                {
                    self.notice = Some(format!("重新排队失败（{}）。", err.code));
                    return None;
                }
                self.notice = Some("已触发重试…".to_owned());
                self.refresh_snapshot(false);
                self.trigger_background_tick();
                None
            }
            BotCardAction::DecideObjectiveProposal { action_id, approve } => {
                let ws_id = self.active_workspace_id.clone()?;
                match self
                    .host
                    .decide_objective_proposal(&ws_id, &action_id, approve)
                {
                    Ok(_) => {
                        self.notice = Some(
                            if approve {
                                "已批准目标提案并排队执行…"
                            } else {
                                "已忽略该目标提案。"
                            }
                            .to_owned(),
                        );
                        self.refresh_snapshot(false);
                        if approve {
                            self.trigger_background_tick();
                        }
                    }
                    Err(err) => {
                        self.notice = Some(format!("处理目标提案失败（{}）。", err.code));
                    }
                }
                None
            }
            BotCardAction::DecideObligationGrant { grant_id, confirm } => {
                let ws_id = self.active_workspace_id.clone()?;
                match self
                    .host
                    .confirm_obligation_grant(&ws_id, &grant_id, confirm)
                {
                    Ok(_) => {
                        self.notice = Some(
                            if confirm {
                                "已确认，正在恢复后续处理…"
                            } else {
                                "已暂不处理该中断确认。"
                            }
                            .to_owned(),
                        );
                        self.refresh_snapshot(false);
                        if confirm {
                            self.trigger_background_tick();
                        }
                    }
                    Err(_) => {
                        self.notice = Some("提交确认状态失败，请稍后重试。".to_owned());
                    }
                }
                None
            }
            BotCardAction::Command(cmd) => {
                if cmd.ends_with(' ') {
                    self.composer.accepted();
                    self.composer.apply(Action::Insert(cmd));
                    None
                } else {
                    Box::pin(self.handle_submit(&cmd)).await
                }
            }
        }
    }

    fn trigger_background_tick(&mut self) {
        if let Some(workspace) = self.active_workspace_id.clone() {
            self.enqueue_tick(&workspace);
            self.start_next_tick();
        }
    }

    fn enqueue_tick(&mut self, workspace: &str) {
        let now = Instant::now();
        self.yielded_until.retain(|_, until| *until > now);
        if !self.yielded_until.contains_key(workspace)
            && !self.queued_ticks.iter().any(|queued| queued == workspace)
        {
            self.queued_ticks.push_back(workspace.to_owned());
        }
    }

    fn start_next_tick(&mut self) {
        while self.active_tick.is_none() {
            let Some(workspace) = self.queued_ticks.pop_front() else {
                break;
            };
            let selected = self.active_workspace_id.as_deref() == Some(&workspace);
            if selected || self.host.holds_lease(&workspace) {
                self.start_workspace_tick(workspace.clone());
            }
            if !selected {
                self.release_idle_workspace(&workspace);
            }
        }
    }

    fn start_workspace_tick(&mut self, ws_id: String) {
        let requested = (self.user_pinned_model
            && self.active_workspace_id.as_deref() == Some(&ws_id))
        .then(|| {
            (
                self.selected_provider.clone(),
                self.selected_model.clone(),
                self.selected_effort.clone(),
            )
        });
        let home = self.home.clone();
        let host = Arc::clone(&self.host);
        let cancel = CancellationToken::new();
        let task_cancel = cancel.clone();
        let workspace_id = ws_id.clone();
        let foreground = Rc::new(ForegroundTick::new(
            Arc::clone(&host),
            ws_id.clone(),
            Arc::clone(&self.foreground_gate),
        ));
        let task = tokio::task::spawn_local(Rc::clone(&foreground).run(async move {
            use InputDeliveryStage::*;
            let blocked = |stage, code: &str| {
                InputDeliveryBlocker::new(stage, code, host.inputs().pending_probe(&ws_id).count())
            };
            match host
                .ensure_lease(&ws_id)
                .map_err(|error| blocked(Lease, error.code))?
            {
                LeaseStatus::HeldByOther(_) => return Ok(None),
                LeaseStatus::Acquired { .. } => {}
            }
            if let PendingProbe::Blocked { code } = host.inputs().pending_probe(&ws_id) {
                return Err(blocked(Queue, code));
            }
            if !host.recovery().is_ready(&ws_id, host.holds_lease(&ws_id)) {
                host.recover_workspace_barrier(&ws_id, &task_cancel)
                    .await
                    .map_err(|error| blocked(Recovery, error.code))?;
            }
            let prepared = host.prepare_input_delivery(&ws_id).map_err(|error| {
                blocked(
                    match error.code {
                        "INPUT_COMMIT_FAILED"
                        | "BACKGROUND_HISTORY_CORRUPT"
                        | "BACKGROUND_HISTORY_LIMIT"
                        | "BACKGROUND_VERSION_CHANGED" => Commit,
                        _ => Consume,
                    },
                    error.code,
                )
            })?;
            let (provider, model, effort) = requested.unwrap_or_default();
            let prepare = async {
                let profile = host.profiles().read(&ws_id);
                let binding = prepared
                    .first_runtime_override()
                    .or_else(|| profile.as_ref().and_then(|p| p.runtime_binding.as_ref()));
                if binding.is_some_and(|binding| {
                    binding.kind == peer_protocol::runtime_harness::RuntimeKind::Codex
                }) {
                    return Ok((None, serde_json::Value::Null, None));
                }
                let resolved = host
                    .resolve_bot_model_selection(
                        &ws_id,
                        "project_agent",
                        provider.as_deref(),
                        model.as_deref(),
                        effort.as_deref(),
                        false,
                    )
                    .map_err(|_| blocked(Model, "MODEL_UNAVAILABLE"))?;
                let model = peer_runtime::model_config::load_model(
                    &home,
                    &resolved.selection,
                    &task_cancel,
                )
                .await
                .map_err(|_| blocked(Model, "MODEL_UNAVAILABLE"))?;
                let worker = host
                    .resolve_bot_model_selection(&ws_id, "session_worker", None, None, None, false)
                    .map_or(resolved.selection, |resolved| resolved.selection);
                let verifier = if has_role_model_config(
                    &home,
                    "verifier",
                    profile.as_ref().and_then(|p| p.model_policy.as_ref()),
                ) {
                    match host
                        .resolve_bot_model_selection(&ws_id, "verifier", None, None, None, false)
                    {
                        Ok(resolved) => peer_runtime::model_config::load_model(
                            &home,
                            &resolved.selection,
                            &task_cancel,
                        )
                        .await
                        .ok(),
                        Err(_) => None,
                    }
                } else {
                    None
                };
                Ok((Some(model), worker, verifier))
            };
            let (model, worker, verifier) = tokio::select! {
                biased;
                _ = task_cancel.cancelled() => return Ok(None),
                result = tokio::time::timeout(Duration::from_secs(20), prepare) => {
                    match result {
                        Ok(result) => result?,
                        Err(_) => {
                            task_cancel.cancel();
                            return Err(blocked(Model, "MODEL_PREPARATION_TIMEOUT"));
                        }
                    }
                },
            };
            host.tick_foreground_after_delivery(
                &ws_id,
                (model.as_ref(), verifier.as_ref()),
                worker,
                &task_cancel,
                Some(prepared),
            )
            .await
            .map(Some)
            .map_err(|error| {
                blocked(
                    if error.code == "INPUT_COMMIT_FAILED" {
                        Commit
                    } else {
                        Execution
                    },
                    error.code,
                )
            })
        }));
        self.active_tick = Some(ActiveTick {
            workspace_id,
            cancel,
            task,
            foreground,
        });
    }

    fn spawn_background_worker(&mut self, ws_id: String, session_id: String) {
        if self.active_workers.contains_key(&session_id) {
            return;
        }
        let Some(plan) = self
            .host
            .supervisor()
            .find_plan_by_session(&ws_id, &session_id)
        else {
            return;
        };
        let worker_selection = match peer_project_agent::supervisor::frozen_worker_selection(
            &plan["delegationOrigin"],
        ) {
            Some(selection) => selection.clone(),
            None => match self
                .resolve_role_selection_for(Some(&ws_id), "session_worker")
                .or_else(|_| self.resolve_role_selection_for(Some(&ws_id), "project_agent"))
            {
                Ok(resolved) => resolved.selection,
                Err(err) => {
                    self.notice = Some(format!(
                        "后台任务无法启动模型（{}）；可按 `/model` 检查配置。",
                        err.detail
                    ));
                    return;
                }
            },
        };
        let verifier_selection = self
            .resolve_role_selection_for(Some(&ws_id), "verifier")
            .ok()
            .map(|r| r.selection)
            .filter(|verifier| {
                [
                    "providerId",
                    "modelId",
                    "family",
                    "reasoningEffort",
                    "fastMode",
                ]
                .iter()
                .any(|key| verifier[*key] != worker_selection[*key])
                    || verifier["modelProviderId"]
                        .as_str()
                        .or_else(|| verifier["providerId"].as_str())
                        != worker_selection["modelProviderId"]
                            .as_str()
                            .or_else(|| worker_selection["providerId"].as_str())
            });
        let home = self.home.clone();
        let host = Arc::clone(&self.host);
        let cancel = CancellationToken::new();
        let task_cancel = cancel.clone();
        let prompt_tx = self.worker_prompt_tx.clone();
        let display_tx = self.worker_display_tx.clone();
        let (worker_output, display) = watch::channel(Display::default());
        let sid = session_id.clone();
        let workspace_id = ws_id.clone();
        let task = tokio::task::spawn_local(async move {
            let worker_model =
                peer_runtime::model_config::load_model(&home, &worker_selection, &task_cancel)
                    .await
                    .map_err(|e| e.code.to_owned())?;
            let verifier_model = match verifier_selection {
                Some(ref vsel) => peer_runtime::model_config::load_model(&home, vsel, &task_cancel)
                    .await
                    .ok(),
                None => None,
            };
            let mut perm = PermissionPort {
                requests: prompt_tx,
                display: display_tx,
            };
            let mut output = OutputPort(worker_output);
            Box::pin(host.run_promoted_session_with_output(
                &ws_id,
                &sid,
                &worker_model,
                verifier_model.as_ref(),
                &mut perm,
                Some(&mut output),
                peer_project_agent::DEFAULT_WORKER_MAX_TURNS,
                &task_cancel,
            ))
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
        });
        self.active_workers.insert(
            session_id,
            ActiveWorker {
                epoch: plan["delegationOrigin"]["followUpEpoch"]
                    .as_u64()
                    .unwrap_or_default(),
                workspace_id,
                display,
                cancel,
                task,
            },
        );
    }

    async fn shutdown_background_tasks(&mut self) {
        self.model_connection.shutdown().await;
        self.approval = None;
        self.queued_ticks.clear();
        let ticks: Vec<_> = self
            .active_tick
            .take()
            .into_iter()
            .chain(self.parked_ticks.drain(..))
            .collect();
        for tick in &ticks {
            tick.cancel.cancel();
        }
        for tick in ticks {
            let _ = tick.task.await;
        }
        let workers: Vec<ActiveWorker> = self.active_workers.drain().map(|(_, w)| w).collect();
        for worker in workers {
            worker.cancel.cancel();
            let _ = worker.task.await;
        }
    }

    async fn yield_workspace(&mut self, workspace: &str) {
        self.queued_ticks.retain(|queued| queued != workspace);
        let mut ticks = Vec::new();
        if self
            .active_tick
            .as_ref()
            .is_some_and(|tick| tick.workspace_id == workspace)
            && let Some(tick) = self.active_tick.take()
        {
            ticks.push(tick);
        }
        let mut index = 0;
        while index < self.parked_ticks.len() {
            if self.parked_ticks[index].workspace_id == workspace {
                ticks.push(self.parked_ticks.remove(index));
            } else {
                index += 1;
            }
        }
        for tick in &ticks {
            tick.cancel.cancel();
        }
        for tick in ticks {
            let _ = tick.task.await;
        }
        let sessions: Vec<_> = self
            .active_workers
            .iter()
            .filter(|(_, worker)| worker.workspace_id == workspace)
            .map(|(id, _)| id.clone())
            .collect();
        for id in sessions {
            if let Some(worker) = self.active_workers.remove(&id) {
                worker.cancel.cancel();
                let _ = worker.task.await;
            }
        }
        let _ = self.host.release_lease(workspace);
        self.yielded_until.insert(
            workspace.to_owned(),
            Instant::now() + Duration::from_millis(peer_store::HOST_LEASE_STALE_MS as u64),
        );
        if self.approval.as_ref().is_some_and(Approval::expired) {
            self.approval = None;
        }
    }

    async fn finish_tick(&mut self, done: ActiveTick) {
        let workspace = done.workspace_id;
        let selected = self.active_workspace_id.as_deref() == Some(&workspace);
        let issue = match done.task.await {
            Ok(Ok(Some(report))) if report.held_lease => {
                self.delivery_notices.remove(&workspace);
                if report.delivery_commit_failed {
                    self.delivery_notices.insert(
                        workspace.clone(),
                        InputDeliveryBlocker::new(
                            InputDeliveryStage::Commit,
                            "INPUT_COMMIT_FAILED",
                            self.host.inputs().pending_probe(&workspace).count(),
                        ),
                    );
                }
                for session in &report.promoted_session_ids {
                    self.spawn_background_worker(workspace.clone(), session.clone());
                }
                if peer_project_agent::input_delivery::should_stack_execution_failure_banner(
                    &report,
                ) {
                    self.delivery_notices.insert(
                        workspace.clone(),
                        InputDeliveryBlocker::new(
                            InputDeliveryStage::Execution,
                            "INPUT_EXECUTION_FAILED",
                            self.host.inputs().pending_probe(&workspace).count(),
                        ),
                    );
                }
                let issue = match report.last_turn.as_ref().map(|turn| &turn.end) {
                    Some(TurnEndKind::Failed { code }) => Some(format!(
                        "回复未完成（{}）；可检查 /model 或重新发送重试。",
                        terminal_text(code)
                    )),
                    Some(TurnEndKind::CircuitOpen) => {
                        Some("代理连续失败，已暂停自动推进；可稍后再试。".to_owned())
                    }
                    Some(TurnEndKind::UserStopped) => Some("已停止本轮回复。".to_owned()),
                    _ => None,
                };
                let made_progress = report.inputs_consumed > 0
                    || report.bot_turns_run > 0
                    || !report.promoted_session_ids.is_empty()
                    || report.wake_turns_run > 0;
                if report.continue_user_inputs || (issue.is_none() && made_progress) {
                    self.queue_owned_work(&workspace);
                    None
                } else {
                    issue
                }
            }
            Ok(Ok(_)) => {
                Some("已提交消息，但另一宿主持有执行权；可输入 /takeover 接管。".to_owned())
            }
            Ok(Err(blocker)) => {
                self.delivery_notices.insert(workspace.clone(), blocker);
                None
            }
            Err(_) => Some("后台推进任务中断。".to_owned()),
        };
        if issue.is_some() {
            self.queued_ticks.retain(|queued| queued != &workspace);
        }
        if selected {
            self.notice = issue;
            self.refresh_snapshot(false);
        } else {
            self.release_idle_workspace(&workspace);
        }
    }

    fn queue_owned_work(&mut self, workspace: &str) {
        if self.host.holds_lease(workspace) && self.host.has_pending_work(workspace) {
            self.enqueue_tick(workspace);
        }
    }

    fn trigger_if_pending(&mut self) {
        if self.screen == BotScreen::Conversation
            && self.lease_banner.is_none()
            && self
                .active_workspace_id
                .as_deref()
                .is_some_and(|ws| self.host.has_pending_work(ws))
        {
            self.trigger_background_tick();
        }
    }

    async fn handle_submit(&mut self, text: &str) -> Option<ShellOutcome> {
        let trimmed = text.trim();
        if trimmed == "/browser" || trimmed.starts_with("/browser ") {
            self.browser_command(trimmed).await;
            return None;
        }
        if trimmed == "/attach"
            || trimmed
                .strip_prefix("/attach")
                .is_some_and(|rest| rest.starts_with(char::is_whitespace))
        {
            return self.handle_attach_command(trimmed);
        }
        match parse_project_command(text) {
            ProjectCommand::Bus(command) => {
                self.composer.accepted();
                self.clear_persisted_draft();
                self.bot_bus
                    .command(&self.home, &self.bots, command, self.prefs.locale.is_zh())
                    .await;
                None
            }
            ProjectCommand::NewConversation => {
                self.composer.accepted();
                self.clear_persisted_draft();
                self.start_new_conversation().await;
                None
            }
            ProjectCommand::Text(body) => {
                if body.is_empty() {
                    return None;
                }
                let Some(ws_id) = self.active_workspace_id.clone() else {
                    self.notice = Some("请先打开或绑定一个项目机器人。".to_owned());
                    return None;
                };
                if !self.local_browser_handoff_ready(&ws_id) {
                    return None;
                }
                let input_id = uuid::Uuid::new_v4().to_string();
                match self.host.submit_user_input(&ws_id, &input_id, &body, None) {
                    Ok(_) => {
                        self.composer.accepted();
                        // Clear persisted draft after durable commit receipt.
                        self.has_persisted_draft = true;
                        self.clear_persisted_draft();
                        self.anchor.jump_to_latest();
                        self.screen = BotScreen::Conversation;
                        self.notice = Some(
                            if self.active_tick.is_some() {
                                "已加入队列，等待当前任务完成后自动回复…"
                            } else {
                                "已接收，正在推进…"
                            }
                            .to_owned(),
                        );
                        self.refresh_snapshot(false);
                        self.trigger_background_tick();
                    }
                    Err(err) => {
                        self.notice = Some(format!("发送失败（{}），草稿已保留。", err.code));
                    }
                }
                None
            }
            ProjectCommand::SaveDraft => {
                self.save_draft();
                None
            }
            ProjectCommand::RetryDelivery => {
                let workspace = self.active_workspace_id.clone()?;
                if self
                    .host
                    .retry_input_delivery(&workspace, &ConversationThreadTarget::MainChat)
                    .is_ok()
                {
                    self.composer.accepted();
                    self.delivery_notices.remove(&workspace);
                    self.trigger_background_tick();
                }
                None
            }
            ProjectCommand::RetryInput(id) => {
                self.notice = Some(format!("已触发重试输入 {id}…"));
                self.composer.accepted();
                self.clear_persisted_draft();
                self.trigger_background_tick();
                None
            }
            ProjectCommand::View(sub) => {
                self.composer.accepted();
                self.clear_persisted_draft();
                self.screen = match sub {
                    BotSubView::Bots => BotScreen::BotList,
                    BotSubView::Tasks => BotScreen::Tasks,
                    BotSubView::Memory => BotScreen::Memory,
                    BotSubView::Objectives => BotScreen::Objectives,
                    BotSubView::Cards | BotSubView::Diagnostics => BotScreen::Cards,
                };
                self.refresh_snapshot(false);
                None
            }
            ProjectCommand::Task(num) => {
                self.composer.accepted();
                self.clear_persisted_draft();
                let ws_id = self.active_workspace_id.as_deref()?;
                let Some(row) = self.tasks.iter().find(|t| t.number == num) else {
                    self.notice = Some(format!("未找到任务 #{num}。"));
                    return None;
                };
                let workspace = ws_id.to_owned();
                let session_id = row.session_id.clone();
                self.open_task_report(&workspace, &session_id);
                None
            }
            ProjectCommand::Result(num) => {
                self.composer.accepted();
                self.clear_persisted_draft();
                let Some(ws_id) = self.active_workspace_id.clone() else {
                    self.notice = Some("请先打开或绑定一个项目机器人。".to_owned());
                    return None;
                };
                let Some(idx) = num.checked_sub(1) else {
                    self.notice = Some("结果序号需为从 1 开始的正整数。".to_owned());
                    return None;
                };
                let summary_res = if let Some((sid, locator)) = self.active_task_results.get(idx) {
                    self.host.read_task_result(&ws_id, sid, locator)
                } else {
                    let conv_id = self
                        .host
                        .profiles()
                        .read(&ws_id)
                        .and_then(|p| p.agent_conversation_id);
                    if let Some(cid) = conv_id {
                        let owner = InteractiveOwner {
                            workspace_id: ws_id.clone(),
                            conversation_id: cid,
                        };
                        match self.host.interactive_results().list_for_owner(&owner) {
                            Ok(items) => match items.get(idx).and_then(|v| v["ref"].as_str()) {
                                Some(locator) => {
                                    self.host.read_interactive_result_summary(&ws_id, locator)
                                }
                                None => Err(peer_project_agent::ProjectError::code(
                                    "interactive_result_unavailable",
                                )),
                            },
                            Err(err) => Err(err),
                        }
                    } else {
                        Err(peer_project_agent::ProjectError::code(
                            "interactive_result_unavailable",
                        ))
                    }
                };
                match summary_res {
                    Ok(summary) => {
                        let avail_label = match summary.availability {
                            InteractiveAvailability::Available => "available",
                            InteractiveAvailability::Cleaned => "cleaned",
                            InteractiveAvailability::OriginOnly => "origin_only",
                        };
                        let cleaned_line = summary
                            .cleaned_at
                            .as_deref()
                            .map(|at| format!("\n清理时间: {at}"))
                            .unwrap_or_default();
                        let trunc_note = if summary.truncated {
                            "\n（文本已按安全上限截断，可通过 `peer result` CLI 查看完整记录）"
                        } else {
                            ""
                        };
                        let body = format!(
                            "引用: {}\n状态: {avail_label}\n数据级别: {}{cleaned_line}\n\n{}{trunc_note}",
                            summary.locator,
                            summary.data_level.as_deref().unwrap_or("unknown"),
                            summary.text_fallback.text,
                        );
                        self.coordination.leave();
                        self.screen = BotScreen::TaskDetail {
                            title: summary.title,
                            body,
                        };
                    }
                    Err(err) => {
                        self.notice = Some(format!("无法读取固定结果 #{num}（{}）。", err.code));
                    }
                }
                None
            }
            ProjectCommand::Card {
                operation,
                number,
                text: answer_text,
            } => {
                let ws_id = self.active_workspace_id.clone()?;
                let Some(card_idx) = self.cards.iter().position(|c| c.number == number) else {
                    self.notice = Some(format!("未找到待处理卡片 #{number}。"));
                    return None;
                };
                let card = self.cards[card_idx].clone();
                match operation {
                    CardOperation::Approve | CardOperation::Deny => {
                        let holds = matches!(
                            self.host.ensure_lease(&ws_id),
                            Ok(LeaseStatus::Acquired { .. })
                        );
                        let approved = matches!(operation, CardOperation::Approve);
                        let label = if approved { "已批准" } else { "已拒绝" };
                        match self.host.supervisor().decide_plan_approval(
                            &ws_id,
                            &card.card_id,
                            approved,
                            holds,
                        ) {
                            Ok(_) => {
                                self.composer.accepted();
                                self.clear_persisted_draft();
                                self.notice = Some(format!("卡片 #{number} {label}。"));
                                self.refresh_snapshot(false);
                                if approved {
                                    self.trigger_background_tick();
                                }
                            }
                            Err(err) => {
                                self.notice = Some(format!("卡片决定失败（{}）。", err.code));
                            }
                        }
                    }
                    CardOperation::Answer => {
                        let input_id = uuid::Uuid::new_v4().to_string();
                        if self
                            .host
                            .submit_user_input(&ws_id, &input_id, &answer_text, Some(card.card_id))
                            .is_ok()
                        {
                            self.composer.accepted();
                            self.clear_persisted_draft();
                            self.notice = Some(format!("已回复卡片 #{number}。"));
                            self.refresh_snapshot(false);
                            self.trigger_background_tick();
                        }
                    }
                    CardOperation::Action { option } => {
                        let Some(opt_idx) = option.checked_sub(1) else {
                            self.notice = Some(format!("卡片 #{number} 不存在选项 {option}。"));
                            return None;
                        };
                        if self
                            .card_actions
                            .get(card_idx)
                            .and_then(|acts| acts.get(opt_idx))
                            .is_none()
                        {
                            self.notice = Some(format!("卡片 #{number} 不存在选项 {option}。"));
                            return None;
                        }
                        self.composer.accepted();
                        self.clear_persisted_draft();
                        return self.execute_card_action(card_idx, opt_idx).await;
                    }
                }
                None
            }
            ProjectCommand::Takeover => {
                self.composer.accepted();
                self.clear_persisted_draft();
                if let Some(ws_id) = self.active_workspace_id.clone() {
                    self.yielded_until.remove(&ws_id);
                    match self.host.ensure_lease(&ws_id) {
                        Ok(LeaseStatus::Acquired { .. }) => {
                            self.lease_banner = None;
                            self.takeover_pending_since = None;
                            self.notice = Some("已取得当前工作区执行权。".to_owned());
                            self.refresh_snapshot(false);
                            self.trigger_if_pending();
                        }
                        Ok(LeaseStatus::HeldByOther(_)) => match self.host.request_takeover(&ws_id)
                        {
                            Ok(true) => {
                                self.takeover_pending_since = Some(Instant::now());
                                self.notice = Some(
                                    "已发送接管请求（host.yield），等待原宿主让出执行权…"
                                        .to_owned(),
                                );
                            }
                            Ok(false) => match self.host.ensure_lease(&ws_id) {
                                Ok(LeaseStatus::Acquired { .. }) => {
                                    self.lease_banner = None;
                                    self.takeover_pending_since = None;
                                    self.notice = Some("已取得当前工作区执行权。".to_owned());
                                    self.refresh_snapshot(false);
                                    self.trigger_if_pending();
                                }
                                Ok(LeaseStatus::HeldByOther(_)) => {
                                    self.notice = Some(
                                        "另一宿主持有执行权，请稍后再试 /takeover。".to_owned(),
                                    );
                                }
                                Err(err) => {
                                    self.notice = Some(format!("接管失败（{}）。", err.code));
                                }
                            },
                            Err(err) => {
                                self.notice = Some(format!("发送接管请求失败（{}）。", err.code));
                            }
                        },
                        Err(err) => {
                            self.notice = Some(format!("接管失败（{}）。", err.code));
                        }
                    }
                }
                None
            }
            ProjectCommand::Classic => {
                self.composer.accepted();
                self.clear_persisted_draft();
                Some(ShellOutcome::SwitchToClassic)
            }
            ProjectCommand::Model => {
                self.composer.accepted();
                self.clear_persisted_draft();
                self.open_model_picker();
                None
            }
            ProjectCommand::Theme(arg) => {
                self.composer.accepted();
                self.clear_persisted_draft();
                match arg {
                    Some(raw) => match ThemeMode::parse(&raw) {
                        Some(m) => self.apply_theme_mode(m),
                        None => {
                            self.notice = Some("主题仅支持 dark / light / system。".to_owned());
                        }
                    },
                    None => {
                        let sel = match self.prefs.mode {
                            ThemeMode::Dark => 0,
                            ThemeMode::Light => 1,
                            ThemeMode::System => 2,
                        };
                        self.overlay = ClassicOverlay::Theme { selected: sel };
                    }
                }
                None
            }
            ProjectCommand::Language(arg) => {
                self.composer.accepted();
                self.clear_persisted_draft();
                match arg {
                    Some(raw) => match TuiLocale::parse(&raw) {
                        Some(l) => self.apply_locale(l),
                        None => {
                            self.notice = Some("语言仅支持 zh-CN / en-US。".to_owned());
                        }
                    },
                    None => {
                        let sel = if self.prefs.locale.is_zh() { 0 } else { 1 };
                        self.overlay = ClassicOverlay::Language { selected: sel };
                    }
                }
                None
            }
            ProjectCommand::Older => {
                self.composer.accepted();
                self.clear_persisted_draft();
                self.interaction_limit = (self.interaction_limit + 40).min(400);
                self.refresh_snapshot(false);
                self.anchor.scroll_up(12, 10_000, None);
                None
            }
            ProjectCommand::Latest => {
                self.composer.accepted();
                self.clear_persisted_draft();
                self.anchor.jump_to_latest();
                self.screen = BotScreen::Conversation;
                self.refresh_snapshot(false);
                None
            }
            ProjectCommand::Help => {
                self.composer.accepted();
                self.clear_persisted_draft();
                self.matter_panel.command_picker(
                    &self.project_open_actions,
                    self.active_is_global && self.matter_panel.is_chat(),
                );
                self.slash_selected = 0;
                self.screen = BotScreen::Conversation;
                None
            }
            ProjectCommand::Version => {
                self.composer.accepted();
                self.clear_persisted_draft();
                self.notice = Some(format!("peer {}", crate::VERSION.trim()));
                None
            }
            ProjectCommand::TogglePanel => {
                self.composer.accepted();
                self.clear_persisted_draft();
                self.toggle_work_panel();
                None
            }
            ProjectCommand::Quit => {
                self.composer.accepted();
                self.clear_persisted_draft();
                Some(ShellOutcome::Quit)
            }
            ProjectCommand::Invalid => {
                self.notice = Some(
                    if self.prefs.locale.is_zh() {
                        "命令无效或卡片已过期。输入 / 查看命令。"
                    } else {
                        "Invalid command or expired card. Type / for commands."
                    }
                    .to_owned(),
                );
                None
            }
        }
    }

    fn handle_attach_command(&mut self, trimmed: &str) -> Option<ShellOutcome> {
        let Some(ws_id) = self.active_workspace_id.clone() else {
            self.notice = Some("请先打开或绑定一个项目机器人。".to_owned());
            return None;
        };
        if !self.local_browser_handoff_ready(&ws_id) {
            return None;
        }
        let rest = trimmed.strip_prefix("/attach").unwrap_or("").trim();
        if rest.is_empty() {
            self.notice = Some("用法: /attach <图片路径> [附带说明]".to_owned());
            return None;
        }
        let (raw_path, prompt) = match rest.split_once(char::is_whitespace) {
            Some((p, t)) => (p.trim(), t.trim()),
            None => (rest, ""),
        };
        let ws_root = self
            .host
            .registry()
            .get(&ws_id)
            .ok()
            .flatten()
            .map(|e| PathBuf::from(e.path))
            .unwrap_or_else(|| self.workspace.clone());
        let att = match load_local_image_attachment(&ws_root, raw_path, None) {
            Ok(a) => a,
            Err(err) => {
                self.notice = Some(format!("附件读取失败（{}）。", err.code));
                return None;
            }
        };
        let input_id = uuid::Uuid::new_v4().to_string();
        match self.host.submit_user_input_with_attachments(
            &ws_id,
            &input_id,
            prompt,
            None,
            vec![att],
        ) {
            Ok(_) => {
                self.composer.accepted();
                self.has_persisted_draft = true;
                self.clear_persisted_draft();
                self.anchor.jump_to_latest();
                self.screen = BotScreen::Conversation;
                self.notice = Some("已接收图片附件并加入队列，正在推进…".to_owned());
                self.refresh_snapshot(false);
                self.trigger_background_tick();
            }
            Err(err) => {
                self.notice = Some(format!("附件发送失败（{}），草稿已保留。", err.code));
            }
        }
        None
    }

    fn apply_theme_mode(&mut self, next_mode: ThemeMode) {
        match theme_store::save_theme_mode(&self.home, next_mode) {
            Ok(scheme) => {
                self.prefs.mode = next_mode;
                self.prefs.scheme = scheme;
                self.wrap_cache.clear();
                self.notice = Some(format!(
                    "主题已切换为 {}（配色: {}）。",
                    next_mode.as_str(),
                    scheme.as_str()
                ));
            }
            Err(err) => {
                self.notice = Some(format!("保存主题失败：{err}"));
            }
        }
    }

    fn apply_locale(&mut self, next_locale: TuiLocale) {
        match theme_store::save_locale(&self.home, next_locale) {
            Ok(()) => {
                self.prefs.locale = next_locale;
                self.notice = Some(format!("界面语言已切换为 {}。", next_locale.as_str()));
            }
            Err(err) => {
                self.notice = Some(format!("保存语言失败：{err}"));
            }
        }
    }

    fn handle_overlay_key(&mut self, code: KeyCode) -> bool {
        match &mut self.overlay {
            ClassicOverlay::Theme { selected } => match code {
                KeyCode::Esc => {
                    self.overlay = ClassicOverlay::None;
                    true
                }
                KeyCode::Up | KeyCode::Left => {
                    *selected = (*selected + 2) % 3;
                    true
                }
                KeyCode::Down | KeyCode::Right | KeyCode::Tab => {
                    *selected = (*selected + 1) % 3;
                    true
                }
                KeyCode::Char('1') => {
                    self.overlay = ClassicOverlay::None;
                    self.apply_theme_mode(ThemeMode::Dark);
                    true
                }
                KeyCode::Char('2') => {
                    self.overlay = ClassicOverlay::None;
                    self.apply_theme_mode(ThemeMode::Light);
                    true
                }
                KeyCode::Char('3') => {
                    self.overlay = ClassicOverlay::None;
                    self.apply_theme_mode(ThemeMode::System);
                    true
                }
                KeyCode::Enter => {
                    let chosen = match *selected % 3 {
                        0 => ThemeMode::Dark,
                        1 => ThemeMode::Light,
                        _ => ThemeMode::System,
                    };
                    self.overlay = ClassicOverlay::None;
                    self.apply_theme_mode(chosen);
                    true
                }
                _ => false,
            },
            ClassicOverlay::Language { selected } => match code {
                KeyCode::Esc => {
                    self.overlay = ClassicOverlay::None;
                    true
                }
                KeyCode::Up | KeyCode::Left => {
                    *selected = (*selected + 1) % 2;
                    true
                }
                KeyCode::Down | KeyCode::Right | KeyCode::Tab => {
                    *selected = (*selected + 1) % 2;
                    true
                }
                KeyCode::Char('1') => {
                    self.overlay = ClassicOverlay::None;
                    self.apply_locale(TuiLocale::ZhCn);
                    true
                }
                KeyCode::Char('2') => {
                    self.overlay = ClassicOverlay::None;
                    self.apply_locale(TuiLocale::EnUs);
                    true
                }
                KeyCode::Enter => {
                    let chosen = if *selected % 2 == 0 {
                        TuiLocale::ZhCn
                    } else {
                        TuiLocale::EnUs
                    };
                    self.overlay = ClassicOverlay::None;
                    self.apply_locale(chosen);
                    true
                }
                _ => false,
            },
            _ => false,
        }
    }

    fn draw(&mut self, terminal: &mut TerminalGuard) -> io::Result<()> {
        let zh = self.prefs.locale.is_zh();
        let active_act = self.host.runner().current_activity().filter(|act| {
            act.finished_at.is_none()
                && self.active_workspace_id.as_deref() == Some(act.workspace_id.as_str())
        });
        let phase_label = |phase: &str| -> String {
            match (phase, zh) {
                ("thinking", true) => "思考中…".to_owned(),
                ("thinking", false) => "Thinking…".to_owned(),
                ("responding", true) => "输出中…".to_owned(),
                ("responding", false) => "Responding…".to_owned(),
                ("tool", true) => "调用工具中…".to_owned(),
                ("tool", false) => "Running tools…".to_owned(),
                (_, true) => "正在推进…".to_owned(),
                (_, false) => "Working…".to_owned(),
            }
        };
        let live_activity = active_act.as_ref().map(|act| {
            let reply_text = peer_project_agent::without_growing_quiet_marker(&act.reply_text);
            if !reply_text.is_empty() {
                reply_text.to_owned()
            } else {
                phase_label(&act.phase)
            }
        });
        let is_host = self.lease_banner.is_none();
        let is_running = self.is_running_activity();
        let model_badge = self
            .selected_display_name
            .as_deref()
            .or(self.selected_model.as_deref())
            .unwrap_or("");
        let effort_badge = self.selected_effort.as_deref().unwrap_or("default");
        let ws_str = self.workspace.to_string_lossy();
        let palette = frost_palette(self.prefs.scheme);
        let scheme_id = self.prefs.scheme.cache_id();
        let locale = self.prefs.locale;
        let wordmark_elapsed_ms = (self.screen == BotScreen::Conversation
            && self.messages.is_empty()
            && live_activity.is_none())
        .then(|| self.wordmark_started_at.elapsed().as_millis() as u64);
        let current_approval = self.approval.as_ref().filter(|approval| {
            approval.workspace_id.is_none() || approval.workspace_id == self.active_workspace_id
        });
        let review = current_approval.filter(|_| !self.direct_approval_hidden);
        let pending_review = self.current_approval().is_some() && self.direct_approval_hidden;
        let approval_view = current_approval
            .filter(|approval| !approval.card.once_only)
            .map(|approval| (&approval.card, approval.selected));
        let coordination = self.coordination.view(locale.is_zh());
        let worker = self
            .matter_panel
            .run_id()
            .and_then(|(id, epoch)| self.active_workers.get_mut(id).filter(|w| w.epoch == epoch));
        let can_stop_run = worker.is_some();
        let live = worker.map(|worker| worker.display.borrow_and_update());
        let live = live
            .as_ref()
            .map(|display| display.live.as_str())
            .filter(|text| !text.is_empty());
        let host_notice = self.active_workspace_id.as_deref().and_then(|ws| {
            let zh = locale.is_zh();
            if let Some(surface) = self.lease_banner.as_deref() {
                return self.host.inputs().has_pending(ws).then(|| {
                    match (surface, zh) {
                        ("desktop", true) => "桌面端持有执行权 · 消息等待处理 · /takeover",
                        ("desktop", false) => {
                            "Desktop holds execution · Messages waiting · /takeover"
                        }
                        (_, true) => "他端持有执行权 · 消息等待处理 · /takeover",
                        _ => "Another host holds execution · Messages waiting · /takeover",
                    }
                    .to_owned()
                });
            }
            let blocker = self.delivery_notices.get(ws).cloned().or_else(|| {
                self.host
                    .input_failure_hold(ws, &ConversationThreadTarget::MainChat)
            })?;
            Some(match (blocker.stage, zh) {
                (InputDeliveryStage::Model, true) => {
                    "模型不可用 · 消息已保存 · /model 或 /retry".to_owned()
                }
                (InputDeliveryStage::Model, false) => {
                    "Model unavailable · Messages saved · /model or /retry".to_owned()
                }
                (_, true) => format!("投递暂受阻（{}） · /retry", blocker.error_code),
                (_, false) => format!("Delivery blocked ({}) · /retry", blocker.error_code),
            })
        });
        let mut frost = self.matter_panel.view(
            live,
            can_stop_run,
            self.global_preferences.as_ref(),
            self.notice.as_deref(),
        );
        frost.host_notice = host_notice.as_deref();
        let bus_badge = self.bot_bus.badge(&self.bots, zh);
        frost.host_lease = bus_badge.as_ref().map(|badge| badge.view());
        frost.bus_muted = self.bot_bus.muted();
        if let Some(lines) = self.bot_bus.report.as_deref() {
            frost.overlay = Some(peer_tui::frost::FrostOverlay::Bus {
                lines,
                scroll: self.bot_bus.scroll,
            });
        }
        let mut composer = &self.composer;
        if self.screen == BotScreen::Conversation {
            composer = self.matter_panel.composer().unwrap_or(composer);
        } else {
            frost.page = peer_tui::frost::FrostPage::Chat;
            frost.input_focused = true;
        }
        let notice = if pending_review {
            Some(if zh {
                "授权待决定 · F4 查看"
            } else {
                "Approval pending · F4 to review"
            })
        } else {
            self.notice.as_deref()
        };
        let mut shown_size = None;
        let mut displayed_scroll = None;
        #[cfg(unix)]
        terminal.review_keys(review.is_some() || self.directory.review_focused())?;
        terminal.draw_frame_with_links(&self.workspace, |frame, links| {
            if self.directory.active() && review.is_none() && !self.matter_panel.is_picking() {
                self.directory.render(frame, palette, locale);
                if !self.truecolor {
                    frost_ansi(frame.buffer_mut(), self.prefs.scheme);
                }
                return;
            }
            if let Some(approval) = review {
                let size = (frame.area().width, frame.area().height);
                if size.0 < 30 || size.1 < 10 {
                    let prompt = if locale.is_zh() {
                        "扩大终端后审阅范围\n3 拒绝 · Esc 收起\nCtrl+C 取消"
                    } else {
                        "Enlarge terminal to review scope\n3 Deny · Esc Hide\nCtrl+C Cancel"
                    };
                    frame.render_widget(
                        ratatui::widgets::Paragraph::new(prompt)
                            .wrap(ratatui::widgets::Wrap { trim: false }),
                        frame.area(),
                    );
                    return;
                }
                if let Some(project) = &approval.project_review {
                    displayed_scroll = Some(peer_tui::frost::render_project_review(
                        frame,
                        project,
                        approval.scroll,
                        locale,
                        palette,
                    ));
                    shown_size = peer_tui::frost::project_review_fits(size).then_some(size);
                    if !self.truecolor {
                        frost_ansi(frame.buffer_mut(), self.prefs.scheme);
                    }
                    return;
                }
                let reason = (!approval.allows_persistent() && !approval.allows_task).then(|| {
                    approval.row["persistentRuleBlockedReason"]
                        .as_str()
                        .unwrap_or("ONCE_ONLY_SCOPE")
                });
                let mut text = approval.text.clone();
                if let Some(notice) = self.notice.as_deref() {
                    text = format!("{notice}\n{text}");
                }
                displayed_scroll = Some(peer_tui::frost::render_tool_review(
                    frame,
                    &text,
                    reason,
                    approval.allows_task,
                    approval.scroll,
                    locale,
                    palette,
                ));
                shown_size = Some(size);
                if !self.truecolor {
                    frost_ansi(frame.buffer_mut(), self.prefs.scheme);
                }
                return;
            }
            render_bot_shell_with_links(
                frame,
                BotShellView {
                    screen: &self.screen,
                    coordination: coordination.as_ref(),
                    palette,
                    scheme_id,
                    current_theme: self.prefs.mode,
                    locale,
                    is_host,
                    bots: &self.bots,
                    selected_bot: if matches!(self.screen, BotScreen::BotList) {
                        self.selected_bot
                    } else {
                        self.bots
                            .iter()
                            .position(|bot| {
                                Some(bot.workspace_id.as_str())
                                    == self.active_workspace_id.as_deref()
                            })
                            .unwrap_or(self.bots.len())
                    },
                    ascii: std::env::var("TERM").is_ok_and(|term| term == "dumb"),
                    connect_model: self.active_is_global && self.selected_model.is_none(),

                    active_bot_name: self.active_bot_name.as_deref(),
                    workspace_path: (!self.active_is_global).then_some(ws_str.as_ref()),
                    model_badge,
                    effort_badge,
                    is_running,
                    lease_banner: self.lease_banner.as_deref(),
                    messages: &self.messages,
                    process: Some(&self.process),
                    live_activity: live_activity.as_deref(),
                    tasks: &self.tasks,
                    memory_policy: &self.memory_policy,
                    memories: &self.memories,
                    objectives: &self.objectives,
                    cards: &self.cards,
                    card_focus: self.card_focus,
                    selected_card: self.selected_card,
                    selected_card_option: self.selected_card_option,
                    slash_selected: self.slash_selected,
                    animation_frame: self.animation_frame,
                    anchor: &self.anchor,
                    composer,
                    draft_warning: self.draft_warning.as_deref(),
                    notice,
                    model_picker: &self.model_picker,
                    approval: approval_view,
                    overlay: Some(&self.overlay),
                    work_panel: None,
                    frost: Some(&frost),
                    wordmark_elapsed_ms,
                    wrap_cache: &mut self.wrap_cache,
                },
                links,
            );
            if self.model_connection.is_open() {
                links.clear();
                self.model_connection.draw(frame, locale, palette);
            }
            if !self.truecolor {
                frost_ansi(frame.buffer_mut(), self.prefs.scheme);
            }
        })?;
        if let Some(approval) = self.approval.as_mut() {
            approval.shown_at = shown_size;
            if let Some(scroll) = displayed_scroll {
                approval.scroll = scroll;
            }
        }
        Ok(())
    }

    fn is_hero_wordmark_visible(&self) -> bool {
        self.screen == BotScreen::Conversation
            && self.messages.is_empty()
            && self.approval.is_none()
            && !self.model_picker.open
            && !self.overlay.is_open()
            && self
                .host
                .runner()
                .current_activity()
                .is_none_or(|a| a.finished_at.is_some())
    }

    fn current_approval(&self) -> Option<&Approval> {
        self.approval.as_ref().filter(|approval| {
            approval.workspace_id.is_none()
                || approval.workspace_id.as_deref() == self.active_workspace_id.as_deref()
        })
    }

    fn handle_approval_key(&mut self, key: KeyEvent, terminal_size: (u16, u16)) -> bool {
        let Some(approval) = self.approval.as_mut() else {
            return false;
        };
        if key.kind == KeyEventKind::Release {
            return false;
        }
        if key.kind != KeyEventKind::Press {
            return true;
        }
        if self.direct_approval_hidden
            && !(key.code == KeyCode::Char('c') && key.modifiers == KeyModifiers::CONTROL)
        {
            return false;
        }
        let concierge = approval.project_review.is_some();
        match key.code {
            KeyCode::Esc => {
                self.direct_approval_hidden = true;
                approval.shown_at = None;
                self.matter_panel.focus_composer();
                true
            }
            KeyCode::PageUp | KeyCode::Up => {
                approval.scroll =
                    approval
                        .scroll
                        .saturating_sub(if key.code == KeyCode::Up { 1 } else { 8 });
                true
            }
            KeyCode::PageDown | KeyCode::Down => {
                approval.scroll = approval
                    .scroll
                    .saturating_add(if key.code == KeyCode::Down { 1 } else { 8 })
                    .min(8192);
                true
            }
            KeyCode::Char(c @ ('1' | '2' | '3' | 'y' | 'Y' | 'n' | 'N'))
                if key.modifiers.is_empty() =>
            {
                if !concierge && !c.is_ascii_digit() {
                    return true;
                }
                let decision = match c {
                    '3' | 'n' | 'N' => LocalPermissionDecision::Deny,
                    '2' if concierge => LocalPermissionDecision::Cancel,
                    '2' if approval.allows_task => LocalPermissionDecision::ApproveSession,
                    '2' => LocalPermissionDecision::ApprovePersistent,
                    _ => LocalPermissionDecision::Approve,
                };
                if c != '3'
                    && !(concierge && matches!(c, 'n' | 'N'))
                    && (terminal_size.0 < 30
                        || terminal_size.1 < 10
                        || approval.shown_at != Some(terminal_size))
                {
                    return true;
                }
                if approval.expired() {
                    self.notice = Some("APPROVAL_NOT_LIVE".into());
                    return true;
                }
                if matches!(
                    decision,
                    LocalPermissionDecision::Approve | LocalPermissionDecision::ApprovePersistent
                ) && !concierge
                {
                    let persistent = decision == LocalPermissionDecision::ApprovePersistent;
                    if persistent && !approval.allows_persistent() {
                        self.notice = Some("PERSISTENT_RULE_NOT_ALLOWED".into());
                        return true;
                    }
                    if approval.row["policyRevision"].is_string()
                        && peer_store::ApprovalStore::is_project_turn(&approval.row)
                    {
                        let current = self.approval.as_ref().expect("pending approval");
                        if let Err(reason) = self.validate_review(current, persistent) {
                            self.notice = Some(reason);
                            return true;
                        }
                    } else if persistent {
                        return true;
                    }
                }
                if let Some(a) = self.approval.take() {
                    let _ = a.reply.send(decision);
                }
                true
            }
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(a) = self.approval.take() {
                    if let Some(turn) = a.turn_id.as_deref()
                        && let Some(tick) = self
                            .foreground_ticks()
                            .find(|tick| tick.foreground.parked_turn().as_deref() == Some(turn))
                    {
                        tick.cancel.cancel();
                    }
                    let _ = a.reply.send(LocalPermissionDecision::Cancel);
                }
                true
            }
            _ => false,
        }
    }

    fn has_running_session(&self) -> bool {
        self.tasks.iter().any(|t| {
            matches!(
                t.status.as_str(),
                "queued" | "starting" | "running" | "verifying"
            )
        })
    }

    fn is_running_activity(&self) -> bool {
        self.foreground_ticks().next().is_some()
            || !self.active_workers.is_empty()
            || self.has_running_session()
    }

    fn foreground_ticks(&self) -> impl Iterator<Item = &ActiveTick> {
        self.active_tick.iter().chain(self.parked_ticks.iter())
    }

    async fn run(
        mut self,
        terminal: &mut TerminalGuard,
        shutdown: &CancellationToken,
    ) -> io::Result<ShellOutcome> {
        self.trigger_if_pending();
        self.draw(terminal)?;
        loop {
            if shutdown.is_cancelled() {
                self.shutdown_background_tasks().await;
                self.host.close();
                return Ok(ShellOutcome::Quit);
            }

            if !matches!(self.screen, BotScreen::TaskDetail { .. }) && !self.matter_panel.is_run() {
                self.coordination.leave();
            }
            let mut dirty = self.coordination.receive(&self.home).await;
            dirty |= self.bot_bus.refresh();
            dirty |= self.poll_model_connection().await;
            dirty |= self.directory.refresh_group(&self.home, &self.bots).await;
            if self
                .matter_panel
                .run_id()
                .and_then(|(id, epoch)| self.active_workers.get(id).filter(|w| w.epoch == epoch))
                .is_some_and(|worker| worker.display.has_changed().unwrap_or(false))
            {
                dirty = true;
            }

            if self.worker_display_rx.has_changed().unwrap_or(false)
                && let Some(n) = self.worker_display_rx.borrow_and_update().notice
            {
                self.notice = Some(n.to_owned());
                dirty = true;
            }
            if self.approval.is_none()
                && let Ok(req) = self.worker_prompt_rx.try_recv()
            {
                self.direct_approval_hidden = req.workspace_id.is_some()
                    && req.workspace_id != self.active_workspace_id
                    || self.model_connection.is_open()
                    || self.model_picker.open
                    || self.overlay.is_open();
                self.approval = Some(req);
                self.card_focus = false;
                dirty = true;
            }

            if self
                .active_tick
                .as_ref()
                .is_some_and(|tick| tick.foreground.parked_turn().is_some())
                && let Some(tick) = self.active_tick.take()
            {
                self.queue_owned_work(&tick.workspace_id);
                self.parked_ticks.push(tick);
            }
            let mut index = 0;
            while index < self.parked_ticks.len() {
                if self.parked_ticks[index].task.is_finished() {
                    let completed = self.parked_ticks.remove(index);
                    self.finish_tick(completed).await;
                    dirty = true;
                } else {
                    index += 1;
                }
            }
            if let Some(active) = self.active_tick.as_ref()
                && active.task.is_finished()
                && let Some(done) = self.active_tick.take()
            {
                self.finish_tick(done).await;
                dirty = true;
            }

            let finished_sids: Vec<String> = self
                .active_workers
                .iter()
                .filter(|&(_sid, w)| w.task.is_finished())
                .map(|(sid, _)| sid.clone())
                .collect();
            if !finished_sids.is_empty() {
                let mut any_error: Option<String> = None;
                for sid in finished_sids {
                    if let Some(worker) = self.active_workers.remove(&sid) {
                        let selected = self.active_workspace_id.as_deref()
                            == Some(worker.workspace_id.as_str());
                        let result = worker.task.await;
                        self.queue_owned_work(&worker.workspace_id);
                        if selected {
                            match result {
                                Ok(Err(err)) if err != "CANCELLED" => any_error = Some(err),
                                Err(_) => any_error = Some("worker_panicked".to_owned()),
                                _ => {}
                            }
                        } else {
                            self.release_idle_workspace(&worker.workspace_id);
                        }
                    }
                }
                self.refresh_snapshot(false);
                if let Some(err) = any_error {
                    self.notice = Some(format!("后台任务暂停（{}）。", terminal_text(&err)));
                }
                self.trigger_if_pending();
                dirty = true;
            }
            self.start_next_tick();

            if self.approval.as_ref().is_some_and(Approval::expired) {
                self.approval = None;
                dirty = true;
            }

            // Live streaming activity revision check (redraws streamed reply deltas without waiting).
            let activity_rev = self
                .host
                .runner()
                .current_activity()
                .map_or(0, |a| a.revision);
            if activity_rev != self.last_activity_revision {
                self.last_activity_revision = activity_rev;
                dirty = true;
            }

            // Periodic low-frequency refresh & lease takeover/yield handshake.
            let refresh_interval = if self.foreground_ticks().next().is_some()
                || !self.active_workers.is_empty()
                || self.takeover_pending_since.is_some()
            {
                Duration::from_millis(250)
            } else {
                Duration::from_secs(1)
            };
            if self.last_refresh.elapsed() >= refresh_interval {
                let previous = self.global_preferences.take();
                self.global_preferences =
                    peer_project_agent::global_bot_preferences(&self.home).ok();
                if previous != self.global_preferences
                    || self.screen == BotScreen::BotList
                    || self.matter_panel.is_picking()
                {
                    self.refresh_bots();
                    dirty = true;
                }
                let other_workspaces: HashSet<_> = self
                    .active_workers
                    .values()
                    .map(|worker| worker.workspace_id.clone())
                    .chain(
                        self.foreground_ticks()
                            .map(|tick| tick.workspace_id.clone()),
                    )
                    .filter(|id| Some(id.as_str()) != self.active_workspace_id.as_deref())
                    .collect();
                for workspace in other_workspaces {
                    if self.host.holds_lease(&workspace) && self.host.takeover_requested(&workspace)
                    {
                        self.yield_workspace(&workspace).await;
                        dirty = true;
                    }
                }
                if let Some(ws_id) = self.active_workspace_id.clone() {
                    if self.host.holds_lease(&ws_id) && self.host.takeover_requested(&ws_id) {
                        self.yield_workspace(&ws_id).await;
                        self.refresh_snapshot(false);
                        self.notice = Some(
                            "另一宿主请求接管，本终端已让出执行权（已切换为客户端模式）。"
                                .to_owned(),
                        );
                        dirty = true;
                    } else if let Some(since) = self.takeover_pending_since {
                        match self.host.ensure_lease(&ws_id) {
                            Ok(LeaseStatus::Acquired { .. }) => {
                                self.takeover_pending_since = None;
                                self.lease_banner = None;
                                self.notice = Some("已成功接管当前工作区执行权。".to_owned());
                                self.refresh_snapshot(false);
                                self.trigger_if_pending();
                                dirty = true;
                            }
                            _ if since.elapsed() >= Duration::from_secs(10) => {
                                self.takeover_pending_since = None;
                                self.notice = Some(
                                    "接管超时：原宿主未在 10 秒内让出执行权，可稍后再试 /takeover。"
                                        .to_owned(),
                                );
                                dirty = true;
                            }
                            _ => {}
                        }
                    }
                }
                if self.screen == BotScreen::Conversation {
                    if self.active_is_global {
                        self.sync_role_model_badge();
                    }
                    self.coordination.refresh(&self.home);
                    self.refresh_snapshot(false);
                    if self.active_tick.is_none()
                        && self.active_workspace_id.as_deref().is_some_and(|ws| {
                            !self.delivery_notices.get(ws).is_some_and(|notice| {
                                matches!(
                                    notice.stage,
                                    InputDeliveryStage::Model | InputDeliveryStage::Execution
                                )
                            }) || matches!(
                                self.host.inputs().pending_probe(ws),
                                PendingProbe::Pending { unread: 1.., .. }
                            )
                        })
                    {
                        self.trigger_if_pending();
                    }
                    self.start_next_tick();
                    dirty = true;
                } else {
                    self.coordination.refresh(&self.home);
                    self.last_refresh = Instant::now();
                }
            }

            if self.last_maintenance.elapsed() >= Duration::from_secs(15) {
                self.last_maintenance = Instant::now();
                if let Some(ws_id) = self.active_workspace_id.clone()
                    && self.host.holds_lease(&ws_id)
                    && self.active_tick.is_none()
                    && let Ok(mrep) = Box::pin(self.host.run_background_maintenance(
                        &ws_id,
                        &now_iso(),
                        None,
                        shutdown,
                    ))
                    .await
                    && (mrep.watchdog_events > 0 || mrep.watch_signals > 0 || mrep.flushed_digest)
                {
                    self.refresh_snapshot(false);
                    self.trigger_if_pending();
                    dirty = true;
                }
            }

            if self.screen == BotScreen::Conversation
                && (self.is_running_activity()
                    || self.matter_panel.work.groups.iter().any(|group| {
                        group
                            .rows
                            .iter()
                            .any(|row| matches!(row.status.as_str(), "running" | "in_progress"))
                    }))
                && self.last_anim_tick.elapsed()
                    >= Duration::from_millis(WORKING_ANIMATION_INTERVAL_MS)
            {
                self.animation_frame = self.animation_frame.wrapping_add(1);
                self.last_anim_tick = Instant::now();
                dirty = true;
            }
            if self.is_hero_wordmark_visible()
                && self.last_wordmark_tick.elapsed()
                    >= Duration::from_millis(WORDMARK_ANIMATION_TICK_MS)
            {
                self.last_wordmark_tick = Instant::now();
                dirty = true;
            }

            // Crossterm's Unix TTY source needs a positive poll budget to read the fd.
            let poll_ms = if self.active_tick.is_some()
                || !self.active_workers.is_empty()
                || (self.screen == BotScreen::Conversation && self.is_running_activity())
            {
                15
            } else {
                25
            };
            if event::poll(Duration::from_millis(poll_ms))? {
                match event::read()? {
                    Event::Resize(cols, _) => {
                        self.directory.resized();
                        if let Some(approval) = self.approval.as_mut() {
                            approval.shown_at = None;
                            approval.scroll = 0;
                        }
                        self.terminal_cols = cols;
                        self.matter_panel.resize(cols);
                        dirty = true;
                    }
                    Event::Paste(pasted) => {
                        if self.bot_bus.report.is_some() {
                            continue;
                        }
                        if self.directory.active()
                            && self.current_approval().is_none()
                            && !self.matter_panel.is_picking()
                        {
                            self.directory.paste(pasted);
                            dirty = true;
                        } else if self.model_connection.is_open() {
                            self.model_connection.paste(pasted);
                            dirty = true;
                        } else if (self.current_approval().is_none() || self.direct_approval_hidden)
                            && !self.model_picker.open
                            && !self.overlay.is_open()
                            && !matches!(
                                self.screen,
                                BotScreen::BotList | BotScreen::BindWorkspace { .. }
                            )
                        {
                            if self.matter_panel.uses_composer() {
                                self.matter_panel
                                    .composer_mut()
                                    .apply(Action::Insert(pasted));
                            } else if self.matter_panel.is_chat() && !self.matter_panel.is_picking()
                            {
                                self.composer.apply(Action::Insert(pasted));
                            }
                            dirty = true;
                        }
                    }
                    Event::Key(key) if key.kind != KeyEventKind::Release => {
                        if self.bot_bus.report.is_some()
                            && !matches!(
                                (key.code, key.modifiers),
                                (KeyCode::Char('c'), KeyModifiers::CONTROL)
                            )
                        {
                            match key.code {
                                KeyCode::Esc => self.bot_bus.report = None,
                                KeyCode::Up => {
                                    self.bot_bus.scroll = self.bot_bus.scroll.saturating_sub(1)
                                }
                                KeyCode::Down => {
                                    let bound = self
                                        .bot_bus
                                        .report
                                        .as_ref()
                                        .map_or(0, |lines| lines.len().saturating_sub(1));
                                    self.bot_bus.scroll = self
                                        .bot_bus
                                        .scroll
                                        .saturating_add(1)
                                        .min(u16::try_from(bound).unwrap_or(u16::MAX));
                                }
                                _ => {}
                            }
                            self.draw(terminal)?;
                            continue;
                        }
                        let reviewing = (self.current_approval().is_some()
                            && !self.direct_approval_hidden)
                            || self.directory.review_focused();
                        if reviewing
                            && !peer_tui::frost::project_review_fits(
                                crossterm::terminal::size().unwrap_or_default(),
                            )
                            && !matches!(
                                (key.code, key.modifiers),
                                (KeyCode::Esc | KeyCode::Char('3'), KeyModifiers::NONE)
                                    | (KeyCode::Char('c'), KeyModifiers::CONTROL)
                            )
                        {
                            continue;
                        }
                        if self.model_connection.is_open() {
                            self.model_connection.key(key, &self.home);
                            dirty = true;
                        } else if self.model_picker.open {
                            if key.code == KeyCode::Char('n')
                                && key.modifiers == KeyModifiers::CONTROL
                            {
                                self.model_picker.close();
                                self.model_connection.open();
                                self.draw(terminal)?;
                                continue;
                            }
                            match self.model_picker.handle_key(key, self.prefs.locale) {
                                ModelPickerEvent::None => {}
                                ModelPickerEvent::Close => {}
                                ModelPickerEvent::Select {
                                    provider_id,
                                    model_id,
                                    effort,
                                } => {
                                    let label = self
                                        .model_picker
                                        .current_display_label()
                                        .unwrap_or_else(|| model_id.clone());
                                    self.selected_provider = Some(provider_id);
                                    self.selected_model = Some(model_id);
                                    self.selected_display_name = Some(label.clone());
                                    self.selected_effort = effort;
                                    self.user_pinned_model = true;
                                    self.model_picker.close();
                                    self.notice = Some(format!("本终端会话模型已设为 {label}。"));
                                    if let Some(ws) = self.active_workspace_id.as_deref() {
                                        self.host.clear_workspace_failure_holds(ws);
                                        if self.host.holds_lease(ws) {
                                            self.host.runner().reset_circuit_breaker_for(ws);
                                        }
                                        self.delivery_notices.remove(ws);
                                    }
                                    self.trigger_if_pending();
                                }
                            }
                            dirty = true;
                        } else if key.code == KeyCode::F(4) && self.current_approval().is_some() {
                            self.direct_approval_hidden = !self.direct_approval_hidden;
                            if self.direct_approval_hidden {
                                self.matter_panel.focus_composer();
                            }
                            if let Some(approval) = self.approval.as_mut() {
                                approval.scroll = 0;
                                approval.shown_at = None;
                            }
                            dirty = true;
                        } else if self.current_approval().is_some()
                            && (!self.direct_approval_hidden
                                || (key.code == KeyCode::Char('c')
                                    && key.modifiers.contains(KeyModifiers::CONTROL)))
                        {
                            let size = crossterm::terminal::size().unwrap_or((0, 0));
                            if self.handle_approval_key(key, size) {
                                dirty = true;
                            }
                        } else if self.overlay.is_open() {
                            if self.handle_overlay_key(key.code) {
                                dirty = true;
                            }
                        } else if let (true, outcome) = self.handle_frost_key(key).await {
                            if let Some(outcome) = outcome {
                                self.shutdown_background_tasks().await;
                                self.host.close();
                                return Ok(outcome);
                            }
                            dirty = true;
                        } else if key.code == KeyCode::F(3) {
                            self.open_model_picker();
                            dirty = true;
                        } else if key.code == KeyCode::Char('d')
                            && key.modifiers.contains(KeyModifiers::CONTROL)
                            && self.composer.draft().is_empty()
                        {
                            self.shutdown_background_tasks().await;
                            self.host.close();
                            return Ok(ShellOutcome::Quit);
                        } else if matches!(self.screen, BotScreen::TaskDetail { .. })
                            && self.coordination.handle_key(
                                &self.home,
                                key,
                                self.composer.draft().is_empty(),
                            )
                        {
                            dirty = true;
                        } else {
                            match &mut self.screen {
                                BotScreen::BindWorkspace { confirm_yes, .. } => match key.code {
                                    KeyCode::Up
                                    | KeyCode::Down
                                    | KeyCode::Left
                                    | KeyCode::Right
                                    | KeyCode::Tab => {
                                        *confirm_yes = !*confirm_yes;
                                        dirty = true;
                                    }
                                    code if matches!(
                                        code,
                                        KeyCode::Char('n' | 'N') | KeyCode::Esc
                                    ) || (code == KeyCode::Enter && !*confirm_yes) =>
                                    {
                                        self.screen = if self.active_workspace_id.is_some() {
                                            BotScreen::Conversation
                                        } else {
                                            BotScreen::BotList
                                        };
                                        dirty = true;
                                    }
                                    KeyCode::Char('y' | 'Y') | KeyCode::Enter => {
                                        match self.host.bind_workspace(&self.launch_workspace, None)
                                        {
                                            Ok((entry, profile)) => {
                                                self.open_bot(
                                                    entry.workspace_id,
                                                    profile.display_name,
                                                    false,
                                                    PathBuf::from(entry.path),
                                                );
                                            }
                                            Err(err) => {
                                                self.notice =
                                                    Some(format!("绑定失败（{}）。", err.code));
                                            }
                                        }
                                        dirty = true;
                                    }
                                    KeyCode::Char('c')
                                        if key.modifiers.contains(KeyModifiers::CONTROL) =>
                                    {
                                        self.shutdown_background_tasks().await;
                                        self.host.close();
                                        return Ok(ShellOutcome::Quit);
                                    }
                                    _ => {}
                                },
                                BotScreen::BotList => match key.code {
                                    KeyCode::Up => {
                                        self.selected_bot = self.selected_bot.saturating_sub(1);
                                        dirty = true;
                                    }
                                    KeyCode::Down => {
                                        if self.selected_bot + 1 < self.bots.len() {
                                            self.selected_bot += 1;
                                        }
                                        dirty = true;
                                    }
                                    KeyCode::Home | KeyCode::End => {
                                        self.selected_bot = if key.code == KeyCode::Home {
                                            0
                                        } else {
                                            self.bots.len().saturating_sub(1)
                                        };
                                        dirty = true;
                                    }
                                    KeyCode::Enter => {
                                        self.switch_bot(self.selected_bot);
                                        dirty = true;
                                    }
                                    KeyCode::Esc => {
                                        if self.active_workspace_id.is_some() {
                                            self.screen = BotScreen::Conversation;
                                            dirty = true;
                                        }
                                    }
                                    KeyCode::Char('c')
                                        if key.modifiers.contains(KeyModifiers::CONTROL) =>
                                    {
                                        self.shutdown_background_tasks().await;
                                        self.host.close();
                                        return Ok(ShellOutcome::Quit);
                                    }
                                    _ => {}
                                },
                                _ => {
                                    // Conversation & sub-views
                                    let slash_count =
                                        filter_slash_items(self.composer.draft(), BOT_SLASH_ITEMS)
                                            .len();
                                    if self.card_focus && self.screen == BotScreen::Conversation {
                                        match key.code {
                                            KeyCode::Esc | KeyCode::Tab => {
                                                self.card_focus = false;
                                                dirty = true;
                                            }
                                            KeyCode::Up => {
                                                self.selected_card =
                                                    self.selected_card.saturating_sub(1);
                                                self.selected_card_option = 0;
                                                dirty = true;
                                            }
                                            KeyCode::Down => {
                                                if self.selected_card + 1 < self.cards.len() {
                                                    self.selected_card += 1;
                                                    self.selected_card_option = 0;
                                                }
                                                dirty = true;
                                            }
                                            KeyCode::Left => {
                                                self.selected_card_option =
                                                    self.selected_card_option.saturating_sub(1);
                                                dirty = true;
                                            }
                                            KeyCode::Right => {
                                                if let Some(c) = self.cards.get(self.selected_card)
                                                    && self.selected_card_option + 1
                                                        < c.actions.len()
                                                {
                                                    self.selected_card_option += 1;
                                                }
                                                dirty = true;
                                            }
                                            KeyCode::Enter => {
                                                if let Some(outcome) = self
                                                    .execute_card_action(
                                                        self.selected_card,
                                                        self.selected_card_option,
                                                    )
                                                    .await
                                                {
                                                    self.shutdown_background_tasks().await;
                                                    self.host.close();
                                                    return Ok(outcome);
                                                }
                                                dirty = true;
                                            }
                                            KeyCode::Backspace => {
                                                self.card_focus = false;
                                                dirty = true;
                                            }
                                            KeyCode::Char(c)
                                                if !key.modifiers.intersects(
                                                    KeyModifiers::CONTROL | KeyModifiers::ALT,
                                                ) =>
                                            {
                                                self.card_focus = false;
                                                self.composer.apply(Action::Insert(c.to_string()));
                                                self.slash_selected = 0;
                                                dirty = true;
                                            }
                                            _ => {}
                                        }
                                    } else if self.screen == BotScreen::Cards
                                        && self.composer.draft().is_empty()
                                        && !self.cards.is_empty()
                                        && matches!(
                                            key.code,
                                            KeyCode::Up
                                                | KeyCode::Down
                                                | KeyCode::Left
                                                | KeyCode::Right
                                                | KeyCode::Enter
                                                | KeyCode::Tab
                                        )
                                    {
                                        match key.code {
                                            KeyCode::Up => {
                                                self.selected_card =
                                                    self.selected_card.saturating_sub(1);
                                                self.selected_card_option = 0;
                                                dirty = true;
                                            }
                                            KeyCode::Down => {
                                                if self.selected_card + 1 < self.cards.len() {
                                                    self.selected_card += 1;
                                                    self.selected_card_option = 0;
                                                }
                                                dirty = true;
                                            }
                                            KeyCode::Left => {
                                                self.selected_card_option =
                                                    self.selected_card_option.saturating_sub(1);
                                                dirty = true;
                                            }
                                            KeyCode::Right => {
                                                if let Some(c) = self.cards.get(self.selected_card)
                                                    && self.selected_card_option + 1
                                                        < c.actions.len()
                                                {
                                                    self.selected_card_option += 1;
                                                }
                                                dirty = true;
                                            }
                                            KeyCode::Tab => {
                                                self.screen = BotScreen::Conversation;
                                                dirty = true;
                                            }
                                            KeyCode::Enter => {
                                                if let Some(outcome) = self
                                                    .execute_card_action(
                                                        self.selected_card,
                                                        self.selected_card_option,
                                                    )
                                                    .await
                                                {
                                                    self.shutdown_background_tasks().await;
                                                    self.host.close();
                                                    return Ok(outcome);
                                                }
                                                dirty = true;
                                            }
                                            _ => {}
                                        }
                                    } else if slash_count > 0
                                        && matches!(
                                            key.code,
                                            KeyCode::Up
                                                | KeyCode::Down
                                                | KeyCode::Tab
                                                | KeyCode::Esc
                                                | KeyCode::Enter
                                        )
                                    {
                                        match key.code {
                                            KeyCode::Up => {
                                                self.slash_selected = if self.slash_selected == 0 {
                                                    slash_count.saturating_sub(1)
                                                } else {
                                                    self.slash_selected - 1
                                                };
                                                dirty = true;
                                            }
                                            KeyCode::Down => {
                                                self.slash_selected =
                                                    (self.slash_selected + 1) % slash_count;
                                                dirty = true;
                                            }
                                            KeyCode::Esc => {
                                                self.composer.accepted();
                                                self.slash_selected = 0;
                                                dirty = true;
                                            }
                                            KeyCode::Tab => {
                                                let completed = {
                                                    let items = filter_slash_items(
                                                        self.composer.draft(),
                                                        BOT_SLASH_ITEMS,
                                                    );
                                                    items[self.slash_selected.min(items.len() - 1)]
                                                        .command
                                                        .to_owned()
                                                };
                                                self.composer.accepted();
                                                self.composer.apply(Action::Insert(completed));
                                                self.slash_selected = 0;
                                                dirty = true;
                                            }
                                            KeyCode::Enter => {
                                                let draft = self.composer.draft().to_owned();
                                                let cmd = if !matches!(
                                                    parse_project_command(&draft),
                                                    ProjectCommand::Invalid
                                                ) {
                                                    draft
                                                } else {
                                                    let items =
                                                        filter_slash_items(&draft, BOT_SLASH_ITEMS);
                                                    items[self.slash_selected.min(items.len() - 1)]
                                                        .command
                                                        .to_owned()
                                                };
                                                if cmd.ends_with(' ') {
                                                    self.composer.accepted();
                                                    self.composer.apply(Action::Insert(cmd));
                                                } else if let Some(outcome) =
                                                    self.handle_submit(&cmd).await
                                                {
                                                    self.shutdown_background_tasks().await;
                                                    self.host.close();
                                                    return Ok(outcome);
                                                }
                                                self.slash_selected = 0;
                                                dirty = true;
                                            }
                                            _ => {}
                                        }
                                    } else if key.code == KeyCode::Tab
                                        && self.screen == BotScreen::Conversation
                                        && self.composer.draft().is_empty()
                                        && !self.cards.is_empty()
                                    {
                                        self.card_focus = true;
                                        self.selected_card_option = 0;
                                        dirty = true;
                                    } else if key.code == KeyCode::Esc
                                        && self.composer.draft().starts_with('/')
                                    {
                                        self.composer.accepted();
                                        self.slash_selected = 0;
                                        dirty = true;
                                    } else if key.code == KeyCode::Esc
                                        && self.screen != BotScreen::Conversation
                                    {
                                        self.screen = BotScreen::Conversation;
                                        dirty = true;
                                    } else if key.code == KeyCode::Up
                                        && self.composer.draft().is_empty()
                                    {
                                        self.anchor.scroll_up(3, 10_000, None);
                                        dirty = true;
                                    } else if key.code == KeyCode::Down
                                        && self.composer.draft().is_empty()
                                    {
                                        self.anchor.scroll_down(3);
                                        dirty = true;
                                    } else if key.code == KeyCode::PageUp {
                                        self.anchor.scroll_up(12, 10_000, None);
                                        dirty = true;
                                    } else if key.code == KeyCode::PageDown {
                                        self.anchor.scroll_down(12);
                                        dirty = true;
                                    } else if key.code == KeyCode::End
                                        && self.composer.draft().is_empty()
                                    {
                                        self.anchor.jump_to_latest();
                                        dirty = true;
                                    } else if key.code == KeyCode::Char('c')
                                        && key.modifiers.contains(KeyModifiers::CONTROL)
                                        && self.active_workspace_id.as_deref().is_some_and(
                                            |workspace| {
                                                self.foreground_ticks()
                                                    .any(|tick| tick.workspace_id == workspace)
                                                    || self.active_workers.values().any(|worker| {
                                                        worker.workspace_id == workspace
                                                    })
                                            },
                                        )
                                    {
                                        let workspace =
                                            self.active_workspace_id.as_deref().unwrap_or_default();
                                        let target = self
                                            .current_approval()
                                            .and_then(|item| item.turn_id.as_deref());
                                        let turn_cancel = self
                                            .foreground_ticks()
                                            .filter(|tick| tick.workspace_id == workspace)
                                            .find(|tick| match target {
                                                Some(turn) => {
                                                    tick.foreground.parked_turn().as_deref()
                                                        == Some(turn)
                                                }
                                                None => tick.foreground.holds_permit(),
                                            })
                                            .map(|tick| tick.cancel.clone());
                                        if let Some(cancel) = turn_cancel {
                                            cancel.cancel();
                                            self.notice = Some("正在停止本轮回复…".to_owned());
                                        } else if !self
                                            .foreground_ticks()
                                            .any(|tick| tick.workspace_id == workspace)
                                        {
                                            for worker in self
                                                .active_workers
                                                .values()
                                                .filter(|worker| worker.workspace_id == workspace)
                                            {
                                                worker.cancel.cancel();
                                            }
                                            self.notice = Some("正在停止后台任务…".to_owned());
                                        }
                                        dirty = true;
                                    } else if let Some(action) = action_for_event(Event::Key(key)) {
                                        match action {
                                            Action::Submit => {
                                                let text = self.composer.draft().to_owned();
                                                if let Some(outcome) =
                                                    self.handle_submit(&text).await
                                                {
                                                    self.shutdown_background_tasks().await;
                                                    self.host.close();
                                                    return Ok(outcome);
                                                }
                                                dirty = true;
                                            }
                                            other => match self.composer.apply(other) {
                                                Effect::Quit => {
                                                    self.shutdown_background_tasks().await;
                                                    self.host.close();
                                                    return Ok(ShellOutcome::Quit);
                                                }
                                                Effect::Redraw => {
                                                    self.slash_selected = 0;
                                                    dirty = true;
                                                }
                                                Effect::None => {}
                                            },
                                        }
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }

            if dirty {
                self.draw(terminal)?;
                tokio::task::yield_now().await;
            } else if self.active_tick.is_some() || !self.active_workers.is_empty() {
                tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => {}
                    _ = tokio::time::sleep(Duration::from_millis(20)) => {}
                }
            } else {
                tokio::task::yield_now().await;
            }
        }
    }
}

pub(super) async fn run_bot_shell(
    home: PathBuf,
    workspace: PathBuf,
    mode: InteractiveMode,
    matter: Option<(&str, &str)>,
    prefs: &mut TerminalPreferences,
    terminal: &mut TerminalGuard,
    shutdown: &CancellationToken,
) -> io::Result<ShellOutcome> {
    let mut state = BotShellState::open(home, workspace, mode, prefs).await?;
    if let Some((workspace, id)) = matter {
        state.open_bot_by_id(workspace);
        if state.active_workspace_id.as_deref() != Some(workspace) {
            return Err(io::Error::other("Matter workspace unavailable"));
        }
        state
            .matter_panel
            .open(&state.host, workspace, id)
            .map_err(io::Error::other)?;
    }
    LocalSet::new()
        .run_until(state.run(terminal, shutdown))
        .await
}

fn bot_message(row: &serde_json::Value) -> BotMessageView {
    let kind = row["kind"].as_str().unwrap_or("agent_reply");
    BotMessageView {
        direct_evidence: Vec::new(),
        open_projects: Vec::new(),
        id: row["id"].as_str().unwrap_or_default().to_owned(),
        revision: 1,
        role: row["role"].as_str().unwrap_or("assistant").to_owned(),
        kind: kind.to_owned(),
        content: row["content"].as_str().unwrap_or_default().to_owned(),
        created_at: row["createdAt"].as_str().map(str::to_owned),
        reply_to_echo: None,
        marks: Vec::new(),
        card_number: None,
        card_summary: None,
        direct_steps: row["directSteps"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|step| serde_json::from_value(step.clone()).ok())
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ActiveTick, Arc, BotShellState, CancellationToken, ForegroundTick, ForegroundTickReport,
        Rc, is_transient_nav_command, theme_store,
    };

    #[tokio::test]
    async fn global_startup_and_settings_keep_the_builtin_identity_and_draft() {
        use super::{BotScreen, InteractiveMode};
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        use peer_tui::Action;

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("data");
        let launch = dir.path().join("launch");
        std::fs::create_dir_all(&launch).unwrap();
        let mut prefs = theme_store::load_preferences(&home);
        let mut shell = BotShellState::open(
            home.clone(),
            launch.clone(),
            InteractiveMode::Auto,
            &mut prefs,
        )
        .await
        .unwrap();
        let global = shell.active_workspace_id.clone().unwrap();
        assert!(shell.active_is_global);
        assert_eq!(
            shell.workspace,
            home.join("global-workspace").canonicalize().unwrap()
        );
        assert!(
            shell
                .host
                .registry()
                .find_by_path(&launch.to_string_lossy())
                .unwrap()
                .is_none()
        );
        let (project, _) = shell.host.bind_workspace(&launch, Some("Project")).unwrap();
        shell
            .composer
            .apply(Action::Insert("keep this draft".into()));
        shell.refresh_bots();
        assert_eq!(shell.bots[0].workspace_id, global);
        assert!(shell.bots[0].pinned);

        let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        let press = |code| KeyEvent::new(code, KeyModifiers::NONE);
        assert!(shell.handle_frost_key(ctrl('p')).await.0);
        assert!(shell.handle_frost_key(press(KeyCode::Enter)).await.0);
        shell.handle_frost_key(press(KeyCode::Down)).await;
        shell.handle_frost_key(press(KeyCode::Char(' '))).await;
        assert!(shell.bots.iter().any(|row| row.is_global && !row.pinned));
        shell.handle_frost_key(press(KeyCode::Up)).await;
        shell.handle_frost_key(press(KeyCode::Enter)).await;
        shell.handle_frost_key(press(KeyCode::Esc)).await;
        assert!(shell.bots.iter().all(|row| !row.is_global));
        assert_eq!(shell.active_workspace_id.as_deref(), Some(global.as_str()));
        assert_eq!(shell.composer.draft(), "keep this draft");
        shell.host.close();
        drop(shell);

        let bound = BotShellState::open(
            home.clone(),
            launch.clone(),
            InteractiveMode::Auto,
            &mut prefs,
        )
        .await
        .unwrap();
        assert_eq!(
            bound.active_workspace_id.as_deref(),
            Some(project.workspace_id.as_str())
        );
        bound.host.close();
        drop(bound);
        let other = dir.path().join("other");
        std::fs::create_dir(&other).unwrap();
        let mut hidden = BotShellState::open(
            home.clone(),
            other.clone(),
            InteractiveMode::Auto,
            &mut prefs,
        )
        .await
        .unwrap();
        assert_eq!(hidden.screen, BotScreen::BotList);
        assert!(hidden.active_workspace_id.is_none());
        assert!(hidden.handle_frost_key(ctrl('p')).await.0);
        hidden.handle_frost_key(press(KeyCode::Enter)).await;
        hidden.handle_frost_key(press(KeyCode::Char(' '))).await;
        assert!(hidden.bots.iter().any(|row| row.workspace_id == global));
        hidden.toggle_global_preference(0).await;
        hidden.host.close();
        drop(hidden);

        let explicit = BotShellState::open(home, other, InteractiveMode::Global, &mut prefs)
            .await
            .unwrap();
        assert_eq!(
            explicit.active_workspace_id.as_deref(),
            Some(global.as_str())
        );
        let preferences = explicit.global_preferences.as_ref().unwrap();
        assert!(!preferences.visible && !preferences.pinned);
        explicit.host.close();
    }

    #[tokio::test]
    async fn creation_review_accepts_only_a_rendered_once_press() {
        use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
        use peer_runtime::session_host::{LocalPermissionDecision, PermissionInput};
        use serde_json::json;

        let dir = tempfile::tempdir().unwrap();
        let mut prefs = theme_store::load_preferences(dir.path());
        let mut shell = BotShellState::open(
            dir.path().join("data"),
            dir.path().to_owned(),
            super::InteractiveMode::Global,
            &mut prefs,
        )
        .await
        .unwrap();
        let mut port = super::PermissionPort {
            requests: shell.worker_prompt_tx.clone(),
            display: shell.worker_display_tx.clone(),
        };
        let cancel = CancellationToken::new();
        let path = dir.path().join("长目录".repeat(18));
        let result = port.decide(json!({
            "approval": {
                "approvalId":"creation-approval","turnId":"direct-turn","toolCallId":"direct-call",
                "workspaceId":shell.active_workspace_id,"conversationId":"fixture-chat","planId":null,"sessionId":null
            },
            "toolCallId":"direct-call","tool":"create_project_bot",
            "scopes":[{
                "kind":"project_bot_creation","mode":"bind","path":path,"displayName":"Reviewed project",
                "avatar":{"kind":"generated","shape":"star","color":"#6474e5","variant":0,"head":"none","neck":"moon","backdrop":true},
                "localAccessLevel":"ask_before_local"
            }]
        }), &cancel);
        let decide = async {
            let mut prompt = shell.worker_prompt_rx.recv().await.unwrap();
            assert_eq!(
                prompt.project_review.as_ref().unwrap().path,
                path.to_str().unwrap()
            );
            prompt.shown_at = Some((80, 24));
            shell.approval = Some(prompt);
            let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
            assert!(shell.handle_approval_key(key(KeyCode::Char('1')), (29, 9)));
            assert!(!shell.handle_approval_key(key(KeyCode::Enter), (80, 24)));
            let repeat = KeyEvent::new_with_kind(
                KeyCode::Char('y'),
                KeyModifiers::NONE,
                KeyEventKind::Repeat,
            );
            assert!(shell.handle_approval_key(repeat, (80, 24)));
            assert!(shell.handle_approval_key(key(KeyCode::Char('y')), (30, 10)));
            assert!(shell.approval.is_some());
            shell.approval.as_mut().unwrap().shown_at = Some((30, 10));
            assert!(shell.handle_approval_key(key(KeyCode::Char('1')), (30, 10)));
        };
        assert_eq!(
            tokio::join!(result, decide).0,
            LocalPermissionDecision::Approve
        );
        shell.host.close();
    }

    #[tokio::test]
    async fn hidden_generic_card_cannot_approve_or_grant_persistence() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        use peer_runtime::session_host::{LocalPermissionDecision, PermissionInput};
        use serde_json::json;

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("data");
        let workspace = dir.path().join("checkout");
        std::fs::create_dir(&workspace).unwrap();
        let mut prefs = theme_store::load_preferences(&home);
        let mut shell =
            BotShellState::open(home, workspace, super::InteractiveMode::Bots, &mut prefs)
                .await
                .unwrap();
        let mut port = super::PermissionPort {
            requests: shell.worker_prompt_tx.clone(),
            display: shell.worker_display_tx.clone(),
        };
        let cancel = CancellationToken::new();
        let result = port.decide(json!({
            "approval":{
                "approvalId":"direct-approval","turnId":"direct-turn","toolCallId":"direct-call",
                "workspaceId":"fixture","conversationId":"fixture-chat","planId":null,"sessionId":null
            },
            "toolCallId":"direct-call","tool":"write_file",
            "arguments":{"path":"marker.txt","content":"approved only once"}
        }), &cancel);
        let decide =
            async {
                let prompt = shell.worker_prompt_rx.recv().await.unwrap();
                assert!(prompt.card.once_only);
                assert!(prompt.text.contains("marker.txt"));
                shell.approval = Some(prompt);
                assert!(shell.handle_approval_key(
                    KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
                    (100, 30)
                ));
                assert!(shell.direct_approval_hidden && shell.approval.is_some());
                assert!(!shell.handle_approval_key(
                    KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE),
                    (100, 30)
                ));
                shell.direct_approval_hidden = false;
                assert!(shell.handle_approval_key(
                    KeyEvent::new(KeyCode::Char('3'), KeyModifiers::NONE),
                    (29, 9)
                ));
            };
        let (decision, ()) = tokio::join!(result, decide);
        assert_eq!(decision, LocalPermissionDecision::Deny);
    }

    #[tokio::test]
    async fn background_tick_keeps_the_lease_until_queued_work_can_continue() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("data");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("llm-providers.json"),r#"{"version":2,"channels":[{"id":"openai","provider":"openai","channelId":"openai-compatible","authMethod":"api_key","apiKeyConfigured":true,"baseUrl":"http://127.0.0.1:1/v1"}],"models":[{"id":"mock-entry","model":"mock-e2e-model","groupId":"openai","enabled":true,"apiKeyConfigured":true}]}"#).unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        let mut prefs = theme_store::load_preferences(&home);
        let mut shell =
            BotShellState::open(home, b.clone(), super::InteractiveMode::Bots, &mut prefs)
                .await
                .unwrap();
        let (a, _) = shell.host.bind_workspace(&a, Some("Background")).unwrap();
        let (b, _) = shell.host.bind_workspace(&b, Some("Selected")).unwrap();
        shell.active_workspace_id = Some(b.workspace_id.clone());
        let workspace = a.workspace_id;
        shell.host.ensure_lease(&workspace).unwrap();
        shell
            .host
            .submit_user_input(&workspace, "pending", "Finish this task", None)
            .unwrap();
        let report = ForegroundTickReport {
            workspace_id: workspace.clone(),
            held_lease: true,
            inputs_consumed: 0,
            delivery_commit_failed: false,
            bot_turns_run: 0,
            promoted_session_ids: Vec::new(),
            wake_turns_run: 1,
            last_turn: None,
            continue_user_inputs: false,
        };
        shell
            .finish_tick(ActiveTick {
                workspace_id: workspace.clone(),
                cancel: CancellationToken::new(),
                task: tokio::spawn(async move { Ok(Some(report)) }),
                foreground: Rc::new(ForegroundTick::new(
                    Arc::clone(&shell.host),
                    workspace.clone(),
                    Arc::clone(&shell.foreground_gate),
                )),
            })
            .await;
        // Both a foreground slice and a worker completion can observe pending work.
        shell.queue_owned_work(&workspace);
        assert_eq!(shell.queued_ticks.iter().collect::<Vec<_>>(), [&workspace]);
        assert!(shell.host.holds_lease(&workspace));
        assert_eq!(
            shell.active_workspace_id.as_deref(),
            Some(b.workspace_id.as_str())
        );
        shell.host.close();
    }

    #[tokio::test]
    async fn yielding_tui_does_not_reacquire_before_the_requesting_host() {
        let directory = tempfile::tempdir().unwrap();
        let home = directory.path().join("data");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("llm-providers.json"),r#"{"version":2,"channels":[{"id":"openai","provider":"openai","channelId":"openai-compatible","authMethod":"api_key","apiKeyConfigured":true,"baseUrl":"http://127.0.0.1:1/v1"}],"models":[{"id":"mock-entry","model":"mock-e2e-model","groupId":"openai","enabled":true,"apiKeyConfigured":true}]}"#).unwrap();
        let workspace = directory.path().join("project");
        std::fs::create_dir(&workspace).unwrap();
        let mut prefs = theme_store::load_preferences(&home);
        let mut shell = BotShellState::open(
            home.clone(),
            workspace.clone(),
            super::InteractiveMode::Bots,
            &mut prefs,
        )
        .await
        .unwrap();
        let (entry, _) = shell
            .host
            .bind_workspace(&workspace, Some("Handoff"))
            .unwrap();
        let ws = entry.workspace_id;
        shell.active_workspace_id = Some(ws.clone());
        shell.host.ensure_lease(&ws).unwrap();
        shell
            .host
            .submit_user_input(&ws, "waiting", "?", None)
            .unwrap();
        let desktop = peer_project_agent::NativeProjectHost::new_for_surface(
            &home,
            peer_protocol::HostSurface::Desktop,
            "test",
            None,
        )
        .unwrap();
        assert!(desktop.request_takeover(&ws).unwrap());
        shell.yield_workspace(&ws).await;
        shell.enqueue_tick(&ws);
        shell.start_next_tick();
        assert!(shell.active_tick.is_none());
        assert!(!shell.host.holds_lease(&ws));
        assert!(matches!(
            desktop.ensure_lease(&ws),
            Ok(peer_project_agent::LeaseStatus::Acquired { .. })
        ));
    }

    #[test]
    fn transient_nav_commands_are_not_restored_as_composer_drafts() {
        assert!(is_transient_nav_command("/classic"));
        assert!(is_transient_nav_command("/bots"));
        assert!(is_transient_nav_command("/panel"));
        assert!(is_transient_nav_command("/help"));
        assert!(is_transient_nav_command("/model"));
        assert!(!is_transient_nav_command("请继续"));
        assert!(!is_transient_nav_command("/answer 1 好的"));
        assert!(!is_transient_nav_command("/approve 1"));
        assert!(!is_transient_nav_command("/action 1 1"));
    }
}
