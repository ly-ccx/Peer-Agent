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
//!   `/save-draft`, `/classic`, `/help`, `/quit`) + `F2` Classic switch + `F3` ModelPicker.

mod coordination;
mod matter;

use self::coordination::TaskCoordination;
use super::{
    ShellOutcome, TerminalGuard,
    model_picker_adapter::load_picker_groups,
    resumed::ports::{Approval, Display, PermissionPort},
    theme_store::{self, TerminalPreferences},
};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use peer_project_agent::{
    BotProfile, DraftBody, DraftWriteRequest, FamiliarizeKind, ForegroundTickReport, LeaseStatus,
    NativeProjectHost, QuestionState, TurnEndKind, load_local_image_attachment, now_iso,
    parse_iso_ms, project_reply_questions, project_reply_questions_with_queued,
    task_result_references,
};
use peer_protocol::interactive_result::{InteractiveAvailability, InteractiveOwner};
use peer_runtime::{
    CancellationToken,
    model_catalog::{ExecSelection, ExecSelectionError, has_role_model_config, resolve_exec},
    session_host::LocalPermissionDecision,
};
use peer_tui::{
    Action, BOT_SLASH_ITEMS, BotCardRow, BotMessageView, BotRowView, BotScreen, BotShellView,
    BotSubView, BotTaskRow, BotWorkMaterialItem, BotWorkPanelView, BotWorkTaskItem, ByteBudgetLru,
    CardNumbers, CardOperation, ClassicOverlay, Composer, Effect, MARKDOWN_WRAP_CACHE_BYTES,
    ModelPickerEvent, ModelPickerState, ProjectCommand, ReadingAnchor, RenderedBlock, ThemeMode,
    TuiLocale, WORDMARK_ANIMATION_TICK_MS, WORKING_ANIMATION_INTERVAL_MS, WrapCacheKey,
    action_for_event, filter_slash_items, goal_side_panel_width, parse_project_command,
    render_bot_shell_with_links, terminal_text,
};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    sync::{mpsc, watch},
    task::{JoinHandle, LocalSet},
};

struct ActiveTick {
    cancel: CancellationToken,
    task: JoinHandle<Result<ForegroundTickReport, String>>,
}

struct ActiveWorker {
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
            | ProjectCommand::Help
            | ProjectCommand::Version
            | ProjectCommand::TogglePanel
            | ProjectCommand::View(_)
            | ProjectCommand::Model
            | ProjectCommand::Theme(_)
            | ProjectCommand::Language(_)
            | ProjectCommand::Older
            | ProjectCommand::Latest
    )
}

fn push_plan_leaf_stats(
    tasks: &[serde_json::Value],
    completed: &mut usize,
    total: &mut usize,
    active_step: &mut Option<String>,
    pending_step: &mut Option<String>,
    blocked: &mut bool,
) {
    for task in tasks {
        if let Some(subs) = task["subtasks"].as_array().filter(|a| !a.is_empty()) {
            push_plan_leaf_stats(subs, completed, total, active_step, pending_step, blocked);
            continue;
        }
        *total += 1;
        let status = task["status"].as_str().unwrap_or("pending");
        if status == "completed" {
            *completed += 1;
        }
        if matches!(status, "failed" | "blocked" | "waiting_user") {
            *blocked = true;
        }
        let title = task["title"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if active_step.is_none()
            && matches!(
                status,
                "running" | "executing" | "waiting_user" | "blocked" | "failed"
            )
        {
            *active_step = title;
        } else if pending_step.is_none() && status == "pending" {
            *pending_step = title;
        }
    }
}

fn extract_plan_step_progress(plan: &serde_json::Value) -> (usize, usize, Option<String>, bool) {
    let mut completed = 0usize;
    let mut total = 0usize;
    let mut active_step = None;
    let mut pending_step = None;
    let mut blocked = plan["delegationOrigin"]["phase"] == "awaiting_approval"
        || plan["runner"]["status"] == "blocked";
    if let Some(tasks) = plan["tasks"].as_array() {
        push_plan_leaf_stats(
            tasks,
            &mut completed,
            &mut total,
            &mut active_step,
            &mut pending_step,
            &mut blocked,
        );
    }
    (completed, total, active_step.or(pending_step), blocked)
}

fn is_follow_up_panel_session(status: &str, accepted: bool) -> bool {
    if status == "result_ready" {
        return !accepted;
    }
    matches!(
        status,
        "waiting_user"
            | "waiting_agent"
            | "running"
            | "starting"
            | "stopping"
            | "awaiting_outcome"
            | "verifying"
            | "queued"
    )
}

fn panel_attention_rank(status: &str) -> usize {
    match status {
        "waiting_user" => 0,
        "waiting_agent" => 1,
        "result_ready" => 2,
        "running" => 3,
        "starting" => 4,
        "stopping" => 5,
        "awaiting_outcome" => 6,
        "verifying" => 7,
        "queued" => 8,
        _ => 9,
    }
}

struct BotShellState<'a> {
    home: PathBuf,
    workspace: PathBuf,
    prefs: &'a mut TerminalPreferences,
    host: Arc<NativeProjectHost>,
    screen: BotScreen,
    bots: Vec<BotRowView>,
    selected_bot: usize,
    active_workspace_id: Option<String>,
    active_bot_name: Option<String>,
    lease_banner: Option<String>,
    messages: Vec<BotMessageView>,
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
    selected_provider: Option<String>,
    selected_model: Option<String>,
    selected_display_name: Option<String>,
    selected_effort: Option<String>,
    user_pinned_model: bool,
    model_picker: ModelPickerState,
    approval: Option<Approval>,
    overlay: ClassicOverlay,
    wrap_cache: ByteBudgetLru<WrapCacheKey, RenderedBlock>,
    active_tick: Option<ActiveTick>,
    active_workers: HashMap<String, ActiveWorker>,
    worker_prompt_tx: mpsc::Sender<Approval>,
    worker_prompt_rx: mpsc::Receiver<Approval>,
    worker_display_tx: watch::Sender<Display>,
    worker_display_rx: watch::Receiver<Display>,
    pending_tick_retrigger: bool,
    takeover_pending_since: Option<Instant>,
    last_activity_revision: u64,
    last_refresh: Instant,
    last_maintenance: Instant,
    interaction_limit: usize,
    active_task_results: Vec<(String, String)>,
    coordination: TaskCoordination,
    matter_panel: matter::MatterPanel,
    work_panel_open: bool,
    work_panel: BotWorkPanelView,
}

impl<'a> BotShellState<'a> {
    fn open(
        home: PathBuf,
        workspace: PathBuf,
        force_list: bool,
        prefs: &'a mut TerminalPreferences,
    ) -> io::Result<Self> {
        let host = Arc::new(
            NativeProjectHost::new(&home, crate::VERSION.trim(), None)
                .map_err(|e| io::Error::other(e.to_string()))?,
        );
        let bound_entry = host
            .registry()
            .find_by_path(&workspace.to_string_lossy())
            .ok()
            .flatten();
        let bound_profile = bound_entry
            .as_ref()
            .and_then(|e| host.profiles().read(&e.workspace_id))
            .filter(BotProfile::is_active);

        let (initial_screen, active_ws, active_name) = if force_list {
            (BotScreen::BotList, None, None)
        } else if let (Some(entry), Some(profile)) = (bound_entry, bound_profile) {
            (
                BotScreen::Conversation,
                Some(entry.workspace_id),
                Some(profile.display_name),
            )
        } else {
            (
                BotScreen::BindWorkspace {
                    workspace_path: workspace.to_string_lossy().into_owned(),
                    confirm_yes: true,
                },
                None,
                None,
            )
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
        let mut state = Self {
            home,
            workspace,
            prefs,
            host,
            screen: initial_screen,
            bots: Vec::new(),
            selected_bot: 0,
            active_workspace_id: active_ws,
            active_bot_name: active_name,
            lease_banner: None,
            messages: Vec::new(),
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
            notice: None,
            selected_provider,
            selected_model,
            selected_display_name,
            selected_effort,
            user_pinned_model: false,
            model_picker: ModelPickerState::default(),
            approval: None,
            overlay: ClassicOverlay::None,
            wrap_cache: ByteBudgetLru::new(MARKDOWN_WRAP_CACHE_BYTES, 512),
            active_tick: None,
            active_workers: HashMap::new(),
            worker_prompt_tx,
            worker_prompt_rx,
            worker_display_tx,
            worker_display_rx,
            pending_tick_retrigger: false,
            takeover_pending_since: None,
            last_activity_revision: 0,
            last_refresh: Instant::now(),
            last_maintenance: Instant::now(),
            interaction_limit: 40,
            active_task_results: Vec::new(),
            coordination: TaskCoordination::default(),
            matter_panel: matter::MatterPanel::default(),
            work_panel_open: true,
            work_panel: BotWorkPanelView::default(),
        };
        if !matches!(state.screen, BotScreen::BindWorkspace { .. }) {
            state.refresh_snapshot(true);
        }
        Ok(state)
    }

    fn resolve_role_selection(&self, role: &str) -> Result<ExecSelection, ExecSelectionError> {
        let (p, m, e) = if role == "project_agent" && self.user_pinned_model {
            (
                self.selected_provider.as_deref(),
                self.selected_model.as_deref(),
                self.selected_effort.as_deref(),
            )
        } else {
            (None, None, None)
        };
        match self.active_workspace_id.as_deref() {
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
        }
    }

    fn refresh_snapshot(&mut self, load_draft: bool) {
        self.last_refresh = Instant::now();
        match &self.screen {
            BotScreen::BindWorkspace { .. } => return,
            BotScreen::BotList => {
                // Refresh full bot directory list only when browsing `/bots` (single supervisor scan).
                let by_ws = self.host.supervisor().list_all_bot_sessions();
                let listed = self.host.directory().list(&by_ws);
                self.bots = listed
                    .into_iter()
                    .map(|item| BotRowView {
                        workspace_id: item.workspace_id,
                        display_name: item.profile.display_name,
                        last_activity: (!item.last_active_at.is_empty())
                            .then_some(item.last_active_at),
                        needs_you: item.state.needs_you,
                        running: item.state.running,
                        unread: item.state.unread,
                        preview: (!item.preview.is_empty()).then_some(item.preview),
                    })
                    .collect();
                if self.selected_bot >= self.bots.len() && !self.bots.is_empty() {
                    self.selected_bot = self.bots.len() - 1;
                }
                return;
            }
            _ => {}
        }

        let Some(ws_id) = self.active_workspace_id.clone() else {
            return;
        };

        // Check lease status passively (only inspect; never steal lease unless user runs /takeover or sends input).
        self.lease_banner = match self.host.leases_status_readonly(&ws_id) {
            Some(owner) if !self.host.holds_lease(&ws_id) => Some(format!(
                "另一宿主（{}）当前持有执行权 · 仍可发送消息，输入 `/takeover` 接管",
                terminal_text(&owner)
            )),
            _ => None,
        };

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
            raw_messages = page.messages;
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
                    let id = m["id"].as_str().unwrap_or("").to_owned();
                    let role = m["role"].as_str().unwrap_or("assistant").to_owned();
                    let kind = m["kind"].as_str().unwrap_or("agent_reply").to_owned();
                    let content = m["content"].as_str().unwrap_or("").to_owned();
                    let created_at = m["createdAt"].as_str().map(str::to_owned);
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
                        .and_then(|c| c["cardId"].as_str())
                        .map(|cid| self.card_numbers.assign(&ws_id, cid));
                    let card_summary = m["cards"]
                        .as_array()
                        .and_then(|arr| arr.first())
                        .and_then(|c| c["content"].as_str())
                        .map(str::to_owned);
                    BotMessageView {
                        id,
                        revision: 1,
                        role,
                        kind,
                        content,
                        created_at,
                        reply_to_echo,
                        marks,
                        card_number,
                        card_summary,
                    }
                })
                .collect();
        }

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
                        "执行处置授权"
                    } else {
                        "Obligation"
                    }
                    .to_owned(),
                    title,
                    summary: if zh {
                        "确认收尾/释放未settled执行跟随或占用".to_owned()
                    } else {
                        "Confirm disposition or claim closure for unsettled session".to_owned()
                    },
                    actions: vec![
                        if zh { "确认授权" } else { "Confirm" }.to_owned(),
                        if zh { "拒绝" } else { "Revoke" }.to_owned(),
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
        let active_objectives_count = all_objectives
            .iter()
            .filter(|o| o.status == "active")
            .count();
        if self.screen == BotScreen::Objectives {
            self.objectives = all_objectives
                .into_iter()
                .take(50)
                .map(|o| format!("[{}] {} — {}", o.status, o.title, o.outcome))
                .collect();
        }

        // Work panel snapshot (aligned with Desktop BotWorkPanel)
        let mut ranked_sessions: Vec<(usize, &_)> = sessions
            .iter()
            .enumerate()
            .filter(|(_, s)| is_follow_up_panel_session(&s.status, s.accepted))
            .collect();
        ranked_sessions.sort_by_key(|(idx, s)| (panel_attention_rank(&s.status), *idx));
        let mut panel_tasks = Vec::new();
        for (idx, s) in ranked_sessions.into_iter().take(8) {
            let (completed_steps, total_steps, current_step, plan_blocked) =
                if !s.plan_id.is_empty() {
                    self.host
                        .supervisor()
                        .read_plan(&s.plan_id)
                        .map(|p| extract_plan_step_progress(&p))
                        .unwrap_or((0, 0, None, false))
                } else {
                    (0, 0, None, false)
                };
            let needs_user =
                s.status == "waiting_user" || (s.status == "result_ready" && !s.accepted);
            let blocked = needs_user || plan_blocked;
            panel_tasks.push(BotWorkTaskItem {
                number: idx + 1,
                session_id: s.session_id.clone(),
                title: s.title.clone(),
                status: s.status.clone(),
                accepted: s.accepted,
                needs_user,
                blocked,
                completed_steps,
                total_steps,
                current_step,
                read_only: s.read_only,
            });
        }
        let blocker_count = panel_tasks
            .iter()
            .filter(|t| t.needs_user || t.blocked)
            .count();

        let mut materials = Vec::new();
        let mut seen_materials: HashSet<(String, String)> = HashSet::new();
        if let Some(conv_id) = self
            .host
            .profiles()
            .read(&ws_id)
            .and_then(|p| p.agent_conversation_id)
        {
            let owner = InteractiveOwner {
                workspace_id: ws_id.clone(),
                conversation_id: conv_id,
            };
            if let Ok(ir_items) = self.host.interactive_results().list_for_owner(&owner) {
                for item in ir_items.into_iter().take(4) {
                    if item["cleaned"] == true {
                        continue;
                    }
                    let title = item["title"].as_str().unwrap_or("").trim();
                    if title.is_empty() {
                        continue;
                    }
                    if seen_materials.insert(("result".to_owned(), title.to_owned())) {
                        materials.push(BotWorkMaterialItem {
                            label: title.to_owned(),
                            kind: "result".to_owned(),
                            detail: None,
                        });
                    }
                }
            }
        }
        for s in sessions.iter().take(3) {
            if materials.len() >= 8 {
                break;
            }
            if let Ok(rep) = self.host.supervisor().read_report(&ws_id, &s.session_id) {
                for path in rep.changed_files {
                    if materials.len() >= 8 {
                        break;
                    }
                    if seen_materials.insert(("output".to_owned(), path.clone())) {
                        materials.push(BotWorkMaterialItem {
                            label: path,
                            kind: "output".to_owned(),
                            detail: None,
                        });
                    }
                }
                for ev in rep.evidence_refs {
                    if materials.len() >= 8 {
                        break;
                    }
                    if ev.starts_with("interactive-result://") {
                        continue;
                    }
                    if seen_materials.insert(("artifact".to_owned(), ev.clone())) {
                        materials.push(BotWorkMaterialItem {
                            label: ev,
                            kind: "artifact".to_owned(),
                            detail: None,
                        });
                    }
                }
            }
        }
        let obligation_count = obligation_titles.len();
        self.work_panel = BotWorkPanelView {
            attention_label: self.work_panel.attention_label.clone(),
            attention_detail: self.work_panel.attention_detail.clone(),
            recovering: self.lease_banner.is_some(),
            obligation_count,
            obligation_titles,
            pending_cards_count: self.cards.len(),
            tasks: panel_tasks,
            blocker_count,
            materials,
            total_tasks_count: self.tasks.len(),
            active_objectives_count,
        };

        // Mark read when viewing latest conversation messages.
        if self.screen == BotScreen::Conversation && self.anchor.is_following() {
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

    fn execute_card_action(&mut self, card_idx: usize, opt_idx: usize) -> Option<ShellOutcome> {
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
                                "已确认执行处置授权，正在恢复处理…"
                            } else {
                                "已拒绝该执行处置授权。"
                            }
                            .to_owned(),
                        );
                        self.refresh_snapshot(false);
                        if confirm {
                            self.trigger_background_tick();
                        }
                    }
                    Err(err) => {
                        self.notice = Some(format!("处理处置授权失败（{}）。", err.code));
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
                    self.handle_submit(&cmd)
                }
            }
        }
    }

    fn trigger_background_tick(&mut self) {
        if self.active_tick.is_some() {
            self.pending_tick_retrigger = true;
            return;
        }
        self.pending_tick_retrigger = false;
        let Some(ws_id) = self.active_workspace_id.clone() else {
            return;
        };
        let resolved = match self.resolve_role_selection("project_agent") {
            Ok(s) => s,
            Err(err) => {
                self.notice = Some(format!(
                    "已持久提交输入，但当前未配置模型（{}）；可按 `/model` 配置或由其他宿主处理。",
                    err.detail
                ));
                return;
            }
        };
        if !self.user_pinned_model {
            self.selected_provider = Some(resolved.entry.provider_id.clone());
            self.selected_model = Some(resolved.entry.model_id.clone());
            self.selected_display_name = Some(resolved.entry.display_name.clone());
            self.selected_effort = resolved.selection["reasoningEffort"]
                .as_str()
                .map(str::to_owned);
        }
        let worker_selection = self
            .resolve_role_selection("session_worker")
            .map(|r| r.selection)
            .unwrap_or_else(|_| resolved.selection.clone());
        let profile = self.host.profiles().read(&ws_id);
        let verifier_selection = has_role_model_config(
            &self.home,
            "verifier",
            profile.as_ref().and_then(|p| p.model_policy.as_ref()),
        )
        .then(|| self.resolve_role_selection("verifier").ok())
        .flatten()
        .map(|r| r.selection);
        let home = self.home.clone();
        let host = Arc::clone(&self.host);
        let cancel = CancellationToken::new();
        let task_cancel = cancel.clone();
        let selection = resolved.selection;
        let task = tokio::task::spawn_local(async move {
            let model = peer_runtime::model_config::load_model(&home, &selection, &task_cancel)
                .await
                .map_err(|e| e.code.to_owned())?;
            let verifier = if let Some(selection) = verifier_selection {
                peer_runtime::model_config::load_model(&home, &selection, &task_cancel)
                    .await
                    .ok()
            } else {
                None
            };
            host.tick_foreground_with_verifier(
                &ws_id,
                &model,
                verifier.as_ref(),
                worker_selection,
                &task_cancel,
            )
            .await
            .map_err(|e| e.to_string())
        });
        self.active_tick = Some(ActiveTick { cancel, task });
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
                .resolve_role_selection("session_worker")
                .or_else(|_| self.resolve_role_selection("project_agent"))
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
            .resolve_role_selection("verifier")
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
        let sid = session_id.clone();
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
            Box::pin(host.run_promoted_session(
                &ws_id,
                &sid,
                &worker_model,
                verifier_model.as_ref(),
                &mut perm,
                peer_project_agent::DEFAULT_WORKER_MAX_TURNS,
                &task_cancel,
            ))
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
        });
        self.active_workers
            .insert(session_id, ActiveWorker { cancel, task });
    }

    async fn shutdown_background_tasks(&mut self) {
        self.approval = None;
        if let Some(active) = self.active_tick.take() {
            active.cancel.cancel();
            let _ = active.task.await;
        }
        let workers: Vec<ActiveWorker> = self.active_workers.drain().map(|(_, w)| w).collect();
        for worker in workers {
            worker.cancel.cancel();
            let _ = worker.task.await;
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

    fn handle_submit(&mut self, text: &str) -> Option<ShellOutcome> {
        let trimmed = text.trim();
        if trimmed == "/attach"
            || trimmed
                .strip_prefix("/attach")
                .is_some_and(|rest| rest.starts_with(char::is_whitespace))
        {
            return self.handle_attach_command(trimmed);
        }
        match parse_project_command(text) {
            ProjectCommand::Text(body) => {
                if body.is_empty() {
                    return None;
                }
                let Some(ws_id) = self.active_workspace_id.clone() else {
                    self.notice = Some("请先打开或绑定一个项目机器人。".to_owned());
                    return None;
                };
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
                match self.host.supervisor().read_report(ws_id, &row.session_id) {
                    Ok(rep) => {
                        let result_refs = task_result_references(&rep.evidence_refs);
                        self.active_task_results = result_refs
                            .iter()
                            .map(|r| (row.session_id.clone(), r.clone()))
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
                        let body = format!(
                            "状态: {}\n核验结论: {}（独立核验: {}）\n签收: {}\n证据引用 ({}): {}\n\n变更文件 ({}): {}\n\n摘要:\n{}{results_section}",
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
                        self.coordination.select(&self.home, ws_id, &row.session_id);
                        self.screen = BotScreen::TaskDetail {
                            title: rep.summary.title,
                            body,
                        };
                    }
                    Err(err) => {
                        self.notice = Some(format!("无法读取任务详情（{}）。", err.code));
                    }
                }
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
                        return self.execute_card_action(card_idx, opt_idx);
                    }
                }
                None
            }
            ProjectCommand::Takeover => {
                self.composer.accepted();
                self.clear_persisted_draft();
                if let Some(ws_id) = self.active_workspace_id.clone() {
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
                match load_picker_groups(&self.home) {
                    Ok(groups) => {
                        self.model_picker.open_with(
                            groups,
                            self.selected_provider.clone(),
                            self.selected_model.clone(),
                            self.selected_effort.clone(),
                        );
                    }
                    Err(code) => {
                        self.notice = Some(format!("无法读取模型配置（{code}）。"));
                    }
                }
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
                self.composer.apply(Action::Insert("/".to_owned()));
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

    fn toggle_work_panel(&mut self) {
        self.work_panel_open = !self.work_panel_open;
        let cols = crossterm::terminal::size().map(|(w, _)| w).unwrap_or(120);
        if !self.work_panel_open {
            self.notice = Some("已收起右侧工作现场面板（按 F4 或 /panel 重新展开）。".to_owned());
        } else if goal_side_panel_width(cols) == 0 {
            self.notice =
                Some("已开启工作现场面板（终端宽度需 ≥ 120 列才会在右侧展示）。".to_owned());
        } else {
            self.notice = Some("已展开右侧工作现场面板（按 F4 或 /panel 收起）。".to_owned());
        }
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
        let active_act = self
            .host
            .runner()
            .current_activity()
            .filter(|act| act.finished_at.is_none());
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
        let mut live_panel = self.work_panel.clone();
        if let Some(ref act) = active_act {
            live_panel.attention_label = Some(phase_label(&act.phase));
            let trimmed = peer_project_agent::without_growing_quiet_marker(&act.reply_text).trim();
            live_panel.attention_detail =
                (!trimmed.is_empty()).then(|| trimmed.chars().take(120).collect());
        } else {
            live_panel.attention_label = None;
            live_panel.attention_detail = None;
        }
        live_panel.recovering = self.lease_banner.is_some();
        let work_panel_ref = self.work_panel_open.then_some(&live_panel);
        let is_host = self.lease_banner.is_none();
        let is_running = self.is_running_activity();
        let model_badge = self
            .selected_display_name
            .as_deref()
            .or(self.selected_model.as_deref())
            .unwrap_or("");
        let effort_badge = self.selected_effort.as_deref().unwrap_or("default");
        let ws_str = self.workspace.to_string_lossy();
        let palette = self.prefs.palette();
        let scheme_id = self.prefs.scheme.cache_id();
        let locale = self.prefs.locale;
        let wordmark_elapsed_ms = (self.screen == BotScreen::Conversation
            && self.messages.is_empty()
            && live_activity.is_none())
        .then(|| self.wordmark_started_at.elapsed().as_millis() as u64);
        let approval_view = self.approval.as_ref().map(|a| (&a.card, a.selected));
        let coordination = self.coordination.view(locale.is_zh());
        let mut shown_size = None;
        terminal.draw_frame_with_links(&self.workspace, |frame, links| {
            shown_size = Some((frame.area().width, frame.area().height));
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
                    selected_bot: self.selected_bot,
                    active_bot_name: self.active_bot_name.as_deref(),
                    workspace_path: Some(ws_str.as_ref()),
                    model_badge,
                    effort_badge,
                    is_running,
                    lease_banner: self.lease_banner.as_deref(),
                    messages: &self.messages,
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
                    composer: &self.composer,
                    draft_warning: self.draft_warning.as_deref(),
                    notice: self.notice.as_deref(),
                    model_picker: &self.model_picker,
                    approval: approval_view,
                    overlay: Some(&self.overlay),
                    work_panel: work_panel_ref,
                    wordmark_elapsed_ms,
                    wrap_cache: &mut self.wrap_cache,
                },
                links,
            );
            if self.matter_panel.open
                && self.approval.is_none()
                && !self.model_picker.open
                && !self.overlay.is_open()
            {
                self.matter_panel
                    .render(frame, palette.panel, palette.text, palette.border);
            }
        })?;
        if let (Some(approval), Some(size)) = (self.approval.as_mut(), shown_size) {
            approval.shown_at = Some(size);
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

    fn handle_approval_key(&mut self, key: KeyEvent, terminal_size: (u16, u16)) -> bool {
        let Some(approval) = self.approval.as_mut() else {
            return false;
        };
        if key.kind == KeyEventKind::Release {
            return false;
        }
        let no_ctrl_alt = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        let check_viewport = |state: &mut Self| -> bool {
            if terminal_size.0 < 30 || terminal_size.1 < 10 {
                state.notice = Some(
                    "终端视口过小，无法完整核验授权详情，请调大窗口或按 n / 3 / Esc 拒绝。"
                        .to_owned(),
                );
                false
            } else {
                true
            }
        };
        match key.code {
            KeyCode::Up | KeyCode::Left => {
                approval.selected = (approval.selected + 2) % 3;
                true
            }
            KeyCode::Down | KeyCode::Right | KeyCode::Tab => {
                approval.selected = (approval.selected + 1) % 3;
                true
            }
            KeyCode::Char('1') | KeyCode::Char('y') | KeyCode::Char('Y') if no_ctrl_alt => {
                if !check_viewport(self) {
                    return true;
                }
                if let Some(a) = self.approval.take() {
                    let _ = a.reply.send(LocalPermissionDecision::Approve);
                }
                true
            }
            KeyCode::Char('2') if no_ctrl_alt => {
                if !check_viewport(self) {
                    return true;
                }
                if let Some(a) = self.approval.take() {
                    let _ = a.reply.send(LocalPermissionDecision::ApproveSession);
                }
                true
            }
            KeyCode::Char('3') | KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc
                if no_ctrl_alt =>
            {
                if let Some(a) = self.approval.take() {
                    let _ = a.reply.send(LocalPermissionDecision::Deny);
                }
                true
            }
            KeyCode::Enter if key.modifiers.is_empty() => {
                let decision = match approval.selected.min(2) {
                    0 => LocalPermissionDecision::Approve,
                    1 => LocalPermissionDecision::ApproveSession,
                    _ => LocalPermissionDecision::Deny,
                };
                if decision != LocalPermissionDecision::Deny && !check_viewport(self) {
                    return true;
                }
                if let Some(a) = self.approval.take() {
                    let _ = a.reply.send(decision);
                }
                true
            }
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(a) = self.approval.take() {
                    let _ = a.reply.send(LocalPermissionDecision::Cancel);
                }
                if let Some(active) = self.active_tick.as_ref() {
                    active.cancel.cancel();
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
        self.active_tick.is_some() || !self.active_workers.is_empty() || self.has_running_session()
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

            if !matches!(self.screen, BotScreen::TaskDetail { .. }) {
                self.coordination.leave();
            }
            let mut dirty = self.coordination.receive(&self.home).await;

            if self.worker_display_rx.has_changed().unwrap_or(false)
                && let Some(n) = self.worker_display_rx.borrow_and_update().notice
            {
                self.notice = Some(n.to_owned());
                dirty = true;
            }
            if self.approval.is_none()
                && let Ok(req) = self.worker_prompt_rx.try_recv()
            {
                self.approval = Some(req);
                self.card_focus = false;
                dirty = true;
            }

            if let Some(active) = self.active_tick.as_ref()
                && active.task.is_finished()
                && let Some(done) = self.active_tick.take()
            {
                if self.active_workers.is_empty() {
                    self.approval = None;
                }
                match done.task.await {
                    Ok(Ok(report)) => {
                        for sid in &report.promoted_session_ids {
                            self.spawn_background_worker(report.workspace_id.clone(), sid.clone());
                        }
                        self.refresh_snapshot(false);
                        if !report.held_lease {
                            self.pending_tick_retrigger = false;
                            self.notice = Some(
                                "已提交消息，但另一宿主持有执行权；可输入 /takeover 接管。"
                                    .to_owned(),
                            );
                        } else {
                            match report.last_turn.as_ref().map(|t| &t.end) {
                                Some(TurnEndKind::Failed { code }) => {
                                    self.pending_tick_retrigger = false;
                                    self.notice = Some(format!(
                                        "回复未完成（{}）；可检查 /model 或重新发送重试。",
                                        terminal_text(code)
                                    ));
                                }
                                Some(TurnEndKind::CircuitOpen) => {
                                    self.pending_tick_retrigger = false;
                                    self.notice = Some(
                                        "代理连续失败，已暂停自动推进；可稍后再试。".to_owned(),
                                    );
                                }
                                Some(TurnEndKind::UserStopped) => {
                                    self.pending_tick_retrigger = false;
                                    self.notice = Some("已停止本轮回复。".to_owned());
                                }
                                _ => {
                                    self.notice = None;
                                    let made_progress = report.inputs_consumed > 0
                                        || report.bot_turns_run > 0
                                        || !report.promoted_session_ids.is_empty()
                                        || report.wake_turns_run > 0;
                                    let has_more = self
                                        .active_workspace_id
                                        .as_deref()
                                        .is_some_and(|ws| self.host.has_pending_work(ws));
                                    if self.pending_tick_retrigger || (made_progress && has_more) {
                                        self.pending_tick_retrigger = false;
                                        self.trigger_background_tick();
                                    }
                                }
                            }
                        }
                    }
                    Ok(Err(err)) => {
                        self.pending_tick_retrigger = false;
                        self.notice = Some(format!("推进暂停（{}）。", terminal_text(&err)));
                        self.refresh_snapshot(false);
                    }
                    Err(_) => {
                        self.pending_tick_retrigger = false;
                        self.notice = Some("后台推进任务中断。".to_owned());
                        self.refresh_snapshot(false);
                    }
                }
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
                        match worker.task.await {
                            Ok(Err(err)) if err != "CANCELLED" => any_error = Some(err),
                            Err(_) => any_error = Some("worker_panicked".to_owned()),
                            _ => {}
                        }
                    }
                }
                if self.active_workers.is_empty() && self.active_tick.is_none() {
                    self.approval = None;
                }
                self.refresh_snapshot(false);
                if let Some(err) = any_error {
                    self.notice = Some(format!("后台任务暂停（{}）。", terminal_text(&err)));
                }
                self.trigger_if_pending();
                dirty = true;
            }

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
            let refresh_interval = if self.active_tick.is_some()
                || !self.active_workers.is_empty()
                || self.takeover_pending_since.is_some()
            {
                Duration::from_millis(250)
            } else {
                Duration::from_secs(1)
            };
            if self.last_refresh.elapsed() >= refresh_interval {
                if let Some(ws_id) = self.active_workspace_id.clone() {
                    if self.host.holds_lease(&ws_id) && self.host.takeover_requested(&ws_id) {
                        self.pending_tick_retrigger = false;
                        self.shutdown_background_tasks().await;
                        let _ = self.host.release_lease(&ws_id);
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
                    self.refresh_snapshot(false);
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
                && self.is_running_activity()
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
                    Event::Resize(_, _) => {
                        dirty = true;
                    }
                    Event::Paste(pasted) => {
                        if self.approval.is_none()
                            && !self.model_picker.open
                            && !self.overlay.is_open()
                            && !matches!(
                                self.screen,
                                BotScreen::BotList | BotScreen::BindWorkspace { .. }
                            )
                        {
                            self.composer.apply(Action::Insert(pasted));
                            dirty = true;
                        }
                    }
                    Event::Key(key) if key.kind != KeyEventKind::Release => {
                        if self.model_picker.open {
                            match self.model_picker.handle_key(key) {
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
                                }
                            }
                            dirty = true;
                        } else if self.approval.is_some() {
                            let size = crossterm::terminal::size().unwrap_or((80, 24));
                            if self.handle_approval_key(key, size) {
                                dirty = true;
                            }
                        } else if self.overlay.is_open() {
                            if self.handle_overlay_key(key.code) {
                                dirty = true;
                            }
                        } else if key.code == KeyCode::F(2) {
                            self.shutdown_background_tasks().await;
                            self.host.close();
                            return Ok(ShellOutcome::SwitchToClassic);
                        } else if key.code == KeyCode::F(3) {
                            self.matter_panel.open = false;
                            if let Ok(groups) = load_picker_groups(&self.home) {
                                self.model_picker.open_with(
                                    groups,
                                    self.selected_provider.clone(),
                                    self.selected_model.clone(),
                                    self.selected_effort.clone(),
                                );
                                dirty = true;
                            }
                        } else if key.code == KeyCode::F(6)
                            && let Some(workspace) = self.active_workspace_id.as_deref()
                        {
                            self.matter_panel.toggle(&self.home, workspace).await;
                            dirty = true;
                        } else if key.modifiers.is_empty()
                            && let Some(workspace) = self.active_workspace_id.as_deref()
                            && self.matter_panel.key(key.code, &self.home, workspace).await
                        {
                            dirty = true;
                        } else if key.code == KeyCode::F(4) {
                            self.matter_panel.open = false;
                            self.toggle_work_panel();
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
                                        self.shutdown_background_tasks().await;
                                        self.host.close();
                                        return Ok(ShellOutcome::SwitchToClassic);
                                    }
                                    KeyCode::Char('y' | 'Y') | KeyCode::Enter => {
                                        match self.host.bind_workspace(&self.workspace, None) {
                                            Ok((entry, profile)) => {
                                                self.active_workspace_id = Some(entry.workspace_id);
                                                self.active_bot_name = Some(profile.display_name);
                                                self.screen = BotScreen::Conversation;
                                                self.sync_role_model_badge();
                                                self.refresh_snapshot(true);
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
                                    KeyCode::Enter => {
                                        if let Some(row) = self.bots.get(self.selected_bot).cloned()
                                        {
                                            self.active_workspace_id = Some(row.workspace_id);
                                            self.active_bot_name = Some(row.display_name);
                                            self.anchor.jump_to_latest();
                                            self.screen = BotScreen::Conversation;
                                            self.sync_role_model_badge();
                                            self.refresh_snapshot(true);
                                            self.trigger_if_pending();
                                            dirty = true;
                                        }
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
                                                if let Some(outcome) = self.execute_card_action(
                                                    self.selected_card,
                                                    self.selected_card_option,
                                                ) {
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
                                                if let Some(outcome) = self.execute_card_action(
                                                    self.selected_card,
                                                    self.selected_card_option,
                                                ) {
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
                                                    self.handle_submit(&cmd)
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
                                        && (self.active_tick.is_some()
                                            || !self.active_workers.is_empty())
                                    {
                                        if let Some(active) = self.active_tick.as_ref() {
                                            active.cancel.cancel();
                                            self.notice = Some("正在停止本轮回复…".to_owned());
                                        } else {
                                            for worker in self.active_workers.values() {
                                                worker.cancel.cancel();
                                            }
                                            self.notice = Some("正在停止后台任务…".to_owned());
                                        }
                                        dirty = true;
                                    } else if let Some(action) = action_for_event(Event::Key(key)) {
                                        match action {
                                            Action::Submit => {
                                                let text = self.composer.draft().to_owned();
                                                if let Some(outcome) = self.handle_submit(&text) {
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
    force_list: bool,
    prefs: &mut TerminalPreferences,
    terminal: &mut TerminalGuard,
    shutdown: &CancellationToken,
) -> io::Result<ShellOutcome> {
    let state = BotShellState::open(home, workspace, force_list, prefs)?;
    LocalSet::new()
        .run_until(state.run(terminal, shutdown))
        .await
}

#[cfg(test)]
mod tests {
    use super::{extract_plan_step_progress, is_transient_nav_command};
    use serde_json::json;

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

    #[test]
    fn extract_plan_step_progress_counts_nested_leaves_and_active_step() {
        let plan = json!({
            "delegationOrigin": { "phase": "running" },
            "tasks": [
                {
                    "taskId": "p1",
                    "title": "Parent",
                    "subtasks": [
                        { "taskId": "s1", "title": "Done step", "status": "completed" },
                        { "taskId": "s2", "title": "Active step", "status": "running" }
                    ]
                },
                { "taskId": "p2", "title": "Blocked step", "status": "waiting_user" }
            ]
        });
        let (done, total, cur, blocked) = extract_plan_step_progress(&plan);
        assert_eq!(done, 1);
        assert_eq!(total, 3);
        assert_eq!(cur.as_deref(), Some("Active step"));
        assert!(blocked);
    }
}
