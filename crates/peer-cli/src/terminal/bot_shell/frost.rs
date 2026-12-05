//! Shell actions for the Frost views. Host mutation and navigation are kept
//! here, while Matter projection and keyboard focus live in the Matter panel.

use super::workspace::Location;
use super::{BotShellState, ShellOutcome, matter::Event as FrostEvent};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use peer_tui::{BotScreen, frost::WorkTarget};
use std::path::PathBuf;

impl BotShellState<'_> {
    pub(super) fn toggle_work_panel(&mut self) {
        self.matter_panel.toggle_work(self.terminal_cols);
    }

    pub(super) fn switch_bot(&mut self, index: usize) {
        self.process.clear_focus();
        let Some(row) = self.bots.get(index).cloned() else {
            return;
        };
        self.open_bot_by_id(&row.workspace_id);
        self.selected_bot = index;
    }

    pub(super) fn open_bot_by_id(&mut self, id: &str) {
        let Some(profile) = self
            .host
            .profiles()
            .read(id)
            .filter(peer_project_agent::BotProfile::is_active)
        else {
            self.notice = Some(
                if self.prefs.locale.is_zh() {
                    "此 Bot 已不可用。"
                } else {
                    "This bot is no longer available."
                }
                .to_owned(),
            );
            return;
        };
        let Ok(Some(entry)) = self.host.registry().get(id) else {
            return;
        };
        let is_global = profile.is_global();
        self.open_bot(
            entry.workspace_id,
            profile.display_name,
            is_global,
            PathBuf::from(entry.path),
        );
    }

    pub(super) fn open_bot(&mut self, id: String, name: String, is_global: bool, path: PathBuf) {
        if self.active_workspace_id.as_deref() == Some(&id)
            && self.screen == BotScreen::Conversation
        {
            return;
        }
        if let Some(old) = self.active_workspace_id.clone() {
            self.bot_drafts.insert(
                old.clone(),
                (
                    std::mem::take(&mut self.composer),
                    std::mem::take(&mut self.anchor),
                ),
            );
            self.release_idle_workspace(&old);
        }
        self.takeover_pending_since = None;

        self.card_focus = false;
        self.notice = None;
        self.active_workspace_id = Some(id.clone());
        self.active_bot_name = Some(name);
        self.active_is_global = is_global;
        self.workspace = path;
        self.screen = BotScreen::Conversation;
        self.coordination.leave();
        self.matter_panel.reset_scope();
        if !is_global {
            self.matter_panel.set_branch(&self.workspace);
        }
        self.interaction_limit = 40;
        self.messages.clear();
        self.project_open_actions.clear();
        self.wrap_cache.clear();
        if let Some((draft, anchor)) = self.bot_drafts.remove(&id) {
            self.composer = draft;
            self.anchor = anchor;
        }
        self.draft_revision = 0;
        self.has_persisted_draft = false;
        self.draft_warning = None;
        self.sync_role_model_badge();
        self.refresh_snapshot(true);
        self.trigger_if_pending();
    }

    pub(super) fn release_idle_workspace(&self, workspace: &str) {
        let active = self
            .foreground_ticks()
            .any(|tick| tick.workspace_id == workspace)
            || self
                .active_workers
                .values()
                .any(|worker| worker.workspace_id == workspace)
            || self.queued_ticks.iter().any(|queued| queued == workspace);
        if !active && self.host.holds_lease(workspace) {
            let _ = self.host.release_lease(workspace);
        }
    }

    async fn handle_frost_command(&mut self, command: &str) -> Option<ShellOutcome> {
        // Menu actions and Ctrl+T leave the current input untouched.
        let draft = std::mem::take(&mut self.composer);
        let persisted = std::mem::take(&mut self.has_persisted_draft);
        let outcome = self.handle_submit(command).await;
        self.composer = draft;
        self.has_persisted_draft = persisted;
        outcome
    }

    pub(super) async fn handle_frost_key(&mut self, key: KeyEvent) -> (bool, Option<ShellOutcome>) {
        if matches!(self.screen, BotScreen::BindWorkspace { .. }) || self.card_focus {
            return (false, None);
        }
        let workspace = self.active_workspace_id.clone();
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if self.directory.review_focused() {
            self.directory.key(key, &self.home, &self.bots).await;
            return (true, None);
        }
        if (ctrl && key.code == KeyCode::Char('b')) || key.code == KeyCode::F(2) {
            if !self.matter_panel.is_picking() {
                if workspace.is_some()
                    && self
                        .global_preferences
                        .as_ref()
                        .is_some_and(|pref| pref.visible)
                    && !self.bots.iter().any(|row| row.is_global)
                    && let Err(error) = super::global::ensure(&self.host).await
                {
                    self.notice = Some(error.to_string());
                }
                self.refresh_bots();
            }
            if self.directory.location() == Some(&Location::Navigation) {
                self.directory.close();
            } else {
                self.directory
                    .open(Location::Navigation, &self.home, &self.bots)
                    .await;
            }
            return (true, None);
        }
        if (ctrl && key.code == KeyCode::Char('p'))
            || (key.code == KeyCode::Char('?')
                && !self.matter_panel.is_picking()
                && self
                    .matter_panel
                    .composer()
                    .unwrap_or(&self.composer)
                    .draft()
                    .is_empty())
        {
            self.matter_panel.command_picker(
                &self.project_open_actions,
                self.active_is_global && self.matter_panel.is_chat(),
            );
            return (true, None);
        }
        if self.directory.active() && !self.matter_panel.is_picking() {
            if key.code == KeyCode::Char('c') && ctrl {
                self.directory.close();
                return (true, None);
            }
            match self.directory.key(key, &self.home, &self.bots).await {
                Some(Location::Bot(id)) => self.open_bot_by_id(&id),
                Some(Location::Matter(ws, id)) => {
                    self.open_bot_by_id(&ws);
                    if self.active_workspace_id.as_deref() == Some(&ws)
                        && let Err(error) = self.matter_panel.open(&self.host, &ws, &id)
                    {
                        self.notice = Some(error);
                    }
                }
                _ => (),
            }
            return (true, None);
        }
        if ctrl && key.code == KeyCode::Char('t') && workspace.is_some() {
            let outcome = self.handle_frost_command("/takeover").await;
            return (true, outcome);
        }
        if ctrl && matches!(key.code, KeyCode::Char('c' | 'd')) {
            return (false, None);
        }
        if workspace.is_none() && !self.matter_panel.is_picking() {
            return (false, None);
        }
        if self.matter_panel.is_chat()
            && self.screen == BotScreen::Conversation
            && key.code == KeyCode::Tab
            && !self.cards.is_empty()
            && !self.matter_panel.work_focus()
            && !self.matter_panel.work.visible
        {
            return (false, None);
        }
        let on_matter_surface = self.screen == BotScreen::Conversation;
        if on_matter_surface
            && !self.matter_panel.is_run()
            && !self.matter_panel.work_focus()
            && !self.matter_panel.is_picking()
        {
            if key.code == KeyCode::F(5)
                && (key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT)
            {
                let messages = self.matter_panel.thread().unwrap_or(&self.messages);
                return (
                    self.process
                        .toggle(messages, key.modifiers == KeyModifiers::SHIFT),
                    None,
                );
            }
            if matches!(
                key.code,
                KeyCode::Up
                    | KeyCode::Down
                    | KeyCode::PageUp
                    | KeyCode::PageDown
                    | KeyCode::Home
                    | KeyCode::End
            ) {
                self.process.clear_focus();
            }
        }
        if on_matter_surface
            && self.matter_panel.is_run()
            && !self.matter_panel.work_focus()
            && !self.matter_panel.is_picking()
        {
            let event = if key.code == KeyCode::Char('c') && key.modifiers.is_empty() {
                KeyEvent::new(KeyCode::F(5), KeyModifiers::NONE)
            } else {
                key
            };
            if self.coordination.handle_key(&self.home, event, true) {
                return (true, None);
            }
        }
        let event = self.matter_panel.key(
            key,
            &self.bots,
            self.terminal_cols,
            on_matter_surface,
            self.composer.draft(),
        );
        let workspace = workspace.as_deref().unwrap_or_default();
        match event {
            FrostEvent::Ignored => {
                return (on_matter_surface && !self.matter_panel.is_chat(), None);
            }
            FrostEvent::Handled => {}
            FrostEvent::Open(WorkTarget::Matter(id)) => {
                if let Some(card) = self.matter_panel.work_decision(&id).map(str::to_owned) {
                    self.focus_work_card(&card);
                } else if let Err(code) = self.matter_panel.open(&self.host, workspace, &id) {
                    self.notice = Some(format!("无法读取任务书（{code}）。"));
                }
            }
            FrostEvent::Open(WorkTarget::Session(id)) => {
                if let Some(card) = self.matter_panel.work_decision(&id).map(str::to_owned) {
                    self.focus_work_card(&card);
                } else {
                    self.open_task_report(workspace, &id);
                    self.matter_panel.work.focused = false;
                }
            }
            FrostEvent::Open(WorkTarget::Card(id)) => self.focus_work_card(&id),
            FrostEvent::Open(WorkTarget::Group(_) | WorkTarget::More(_)) => {}
            FrostEvent::Run(id, epoch) => {
                self.coordination
                    .select_run(&self.home, workspace, &id, epoch);
                self.matter_panel.refresh_detail(&self.host, workspace);
            }
            FrostEvent::Origin(id) => {
                self.directory
                    .open(
                        Location::Origin(workspace.into(), id),
                        &self.home,
                        &self.bots,
                    )
                    .await
            }
            FrostEvent::LeaveDetail => self.directory.resume(&self.home, &self.bots).await,
            FrostEvent::OlderActivity => self.matter_panel.older_activity(&self.host, workspace),
            FrostEvent::LeaveRun => self.coordination.leave(),
            FrostEvent::Answer(index) => self.submit_matter(workspace, Some(index)).await,
            FrostEvent::SubmitDraft => self.submit_matter(workspace, None).await,
            FrostEvent::StopRun(id) => {
                if let Some(worker) = self.active_workers.get(&id)
                    && self.matter_panel.run_id() == Some((&id, worker.epoch))
                {
                    worker.cancel.cancel();
                    self.notice = Some("正在停止当前 Run…".to_owned());
                } else {
                    self.notice = Some("当前终端没有可停止的此 Run。".to_owned());
                }
            }
            FrostEvent::SwitchBot(index) => self.switch_bot(index),
            FrostEvent::ToggleGlobalPreference(index) => self.toggle_global_preference(index).await,
            FrostEvent::OpenProjectBot(id) => {
                if self
                    .concierge
                    .actions(&self.host)
                    .iter()
                    .any(|(target, _)| *target == id)
                {
                    self.open_bot_by_id(&id);
                } else {
                    self.notice = Some(
                        if self.prefs.locale.is_zh() {
                            "此项目 Bot 已不可用。"
                        } else {
                            "This project bot is no longer available."
                        }
                        .to_owned(),
                    );
                }
            }
            FrostEvent::Command("/pages" | "/routines" | "/vault" | "/rules") => {
                let location = match event {
                    FrostEvent::Command("/pages") => Location::Pages,
                    FrostEvent::Command("/routines") => Location::Routines,
                    FrostEvent::Command("/rules") => Location::Rules,
                    _ => Location::Vault,
                };
                self.directory.open(location, &self.home, &self.bots).await;
            }
            FrostEvent::Command("/members") => {
                if let Some(Location::Group(id)) = self.directory.location().cloned() {
                    self.directory
                        .open(Location::Members(id), &self.home, &self.bots)
                        .await;
                } else {
                    self.notice = Some("Open a group chat to manage its members.".into());
                }
            }
            FrostEvent::Command("/expand") => self.matter_panel.expand_work(self.terminal_cols),
            FrostEvent::Command("/new") => self.start_new_conversation().await,
            FrostEvent::Command("/global-settings") => self.matter_panel.global_settings(),
            FrostEvent::Command("/bind") => {
                self.screen = BotScreen::BindWorkspace {
                    workspace_path: self.launch_workspace.to_string_lossy().into_owned(),
                    confirm_yes: true,
                };
            }
            FrostEvent::Command("/export") if !self.matter_panel.is_chat() => {
                self.export_matter(workspace)
            }
            FrostEvent::Command(command) => {
                return (true, self.handle_frost_command(command).await);
            }
        }
        (true, None)
    }

    fn focus_work_card(&mut self, id: &str) {
        if let Some(index) = self.cards.iter().position(|card| card.card_id == id) {
            self.selected_card = index;
            self.selected_card_option = 0;
            self.card_focus = true;
            self.matter_panel.work.focused = false;
        }
    }

    fn export_matter(&mut self, workspace: &str) {
        self.notice = Some(
            match self
                .matter_panel
                .export(&self.host, workspace, &self.workspace)
            {
                Ok(path) => format!("已导出 {}", path.display()),
                Err(error) => format!("导出失败（{error}）。"),
            },
        );
    }

    async fn submit_matter(&mut self, workspace: &str, option: Option<usize>) {
        match self.matter_panel.write(&self.host, workspace, option).await {
            Ok(()) => {
                self.notice = None;
                self.refresh_snapshot(false);
                self.trigger_if_pending();
            }
            Err(code) => self.notice = Some(format!("任务书操作未完成（{code}）。")),
        }
    }
}
