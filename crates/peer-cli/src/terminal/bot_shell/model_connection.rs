//! Local setup cannot write a shared directory or compensate by deleting keys.
use super::BotShellState;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use peer_runtime::CancellationToken;
use peer_tui::{Action, Composer, TuiLocale, TuiPalette, action_for_event, clip_bot_line};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::Line,
    widgets::{Block, Borders, Clear, Paragraph, Wrap},
};
use std::path::Path;
use tokio::task::JoinHandle;

const KEY_BYTES: usize = 8192;

struct MaskedKey(Vec<u8>);

impl Default for MaskedKey {
    fn default() -> Self {
        Self(Vec::with_capacity(KEY_BYTES))
    }
}

impl MaskedKey {
    fn append(&mut self, value: &str) {
        if self.0.len() + value.len() <= KEY_BYTES && value.bytes().all(|c| c.is_ascii_graphic()) {
            self.0.extend_from_slice(value.as_bytes());
        }
    }

    fn backspace(&mut self) {
        if let Some(last) = self.0.last_mut() {
            *last = 0;
            self.0.pop();
        }
    }
}

impl Drop for MaskedKey {
    fn drop(&mut self) {
        self.0.fill(0);
        std::hint::black_box(&mut self.0);
    }
}

type Connected = (String, String);
type Result = std::result::Result<Connected, &'static str>;

#[derive(Default)]
enum Stage {
    #[default]
    Closed,
    Choose(usize),
    Endpoint(Composer),
    Model {
        endpoint: String,
        input: Composer,
    },
    Secret {
        endpoint: String,
        model: String,
        key: MaskedKey,
    },
    Saving {
        task: JoinHandle<Result>,
        cancel: CancellationToken,
    },
}

#[derive(Default)]
pub(super) struct ModelConnection {
    stage: Stage,
    error: Option<&'static str>,
}

impl ModelConnection {
    pub(super) fn is_open(&self) -> bool {
        !matches!(self.stage, Stage::Closed)
    }

    pub(super) fn open(&mut self) {
        self.stage = Stage::Choose(0);
        self.error = None;
    }

    pub(super) fn cancel(&mut self) {
        if let Stage::Saving { cancel, .. } = &self.stage {
            cancel.cancel();
        } else {
            self.stage = Stage::Closed;
        }
    }

    pub(super) async fn shutdown(&mut self) {
        if let Stage::Saving { task, cancel } = std::mem::take(&mut self.stage) {
            cancel.cancel();
            let _ = task.await;
        }
    }

    pub(super) fn paste(&mut self, value: String) {
        match &mut self.stage {
            Stage::Secret { key, .. } => key.append(&value),
            Stage::Endpoint(input) | Stage::Model { input, .. }
                if value.len() <= 2048 && !value.chars().any(char::is_control) =>
            {
                input.apply(Action::Insert(value));
            }
            _ => {}
        }
    }

    pub(super) fn key(&mut self, key: KeyEvent, home: &Path) {
        if matches!(key.code, KeyCode::Esc)
            || key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL)
        {
            self.cancel();
            return;
        }
        if key.code == KeyCode::Enter && key.kind == KeyEventKind::Press && key.modifiers.is_empty()
        {
            self.advance(home);
            return;
        }
        match &mut self.stage {
            Stage::Choose(selected) => match key.code {
                KeyCode::Up | KeyCode::Home => *selected = 0,
                KeyCode::Down | KeyCode::End => *selected = 1,
                _ => {}
            },
            Stage::Endpoint(input) | Stage::Model { input, .. } => {
                if key.code == KeyCode::Char('u') && key.modifiers == KeyModifiers::CONTROL {
                    input.accepted();
                } else if let Some(action) = action_for_event(Event::Key(key)) {
                    input.apply(action);
                }
            }
            Stage::Secret { key: secret, .. }
                if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT =>
            {
                match key.code {
                    KeyCode::Char(ch) if ch.is_ascii_graphic() => {
                        secret.append(ch.encode_utf8(&mut [0; 4]));
                    }
                    KeyCode::Backspace => secret.backspace(),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn advance(&mut self, home: &Path) {
        if peer_runtime::model_config::require_direct_writer().is_err() {
            self.error = Some("model_directory_isolation_required");
            return;
        }
        self.error = None;
        self.stage = match std::mem::take(&mut self.stage) {
            Stage::Choose(0) => {
                let mut endpoint = Composer::default();
                endpoint.apply(Action::Insert("https://api.openai.com/v1".to_owned()));
                Stage::Endpoint(endpoint)
            }
            Stage::Choose(_) => spawn(home, Authorization::ChatGpt),
            Stage::Endpoint(input)
                if !input.draft().trim().is_empty() && input.draft().len() <= 2048 =>
            {
                Stage::Model {
                    endpoint: input.draft().trim().to_owned(),
                    input: Composer::default(),
                }
            }
            Stage::Model { endpoint, input }
                if !input.draft().trim().is_empty() && input.draft().len() <= 200 =>
            {
                Stage::Secret {
                    endpoint,
                    model: input.draft().trim().to_owned(),
                    key: MaskedKey::default(),
                }
            }
            Stage::Secret {
                endpoint,
                model,
                key,
            } if !key.0.is_empty() => spawn(
                home,
                Authorization::ApiKey {
                    endpoint,
                    model,
                    key,
                },
            ),
            stage => stage,
        };
    }

    pub(super) async fn poll(&mut self) -> Option<Result> {
        if !matches!(&self.stage, Stage::Saving { task, .. } if task.is_finished()) {
            return None;
        }
        let Stage::Saving { task, .. } = std::mem::take(&mut self.stage) else {
            return None;
        };
        let result = task.await.unwrap_or(Err("model_connection_failed"));
        if let Err(code) = result {
            self.stage = Stage::Choose(0);
            self.error = Some(code);
        }
        Some(result)
    }

    pub(super) fn draw(&self, frame: &mut Frame<'_>, locale: TuiLocale, palette: &TuiPalette) {
        if !self.is_open() {
            return;
        }
        let zh = locale.is_zh();
        let bounds = frame.area();
        let w = bounds.width.min(72);
        let h = bounds.height.min(11);
        let area = Rect::new(
            bounds.x + (bounds.width - w) / 2,
            bounds.y + (bounds.height - h) / 2,
            w,
            h,
        );
        let block = Block::default()
            .title(if zh {
                " 连接模型 "
            } else {
                " Connect a model "
            })
            .borders(Borders::ALL)
            .border_style(Style::new().fg(palette.border_focus))
            .style(Style::new().fg(palette.text).bg(palette.panel_raised));
        let inner = block.inner(area);
        frame.render_widget(Clear, area);
        frame.render_widget(block, area);
        let bold = Style::new().fg(palette.text).add_modifier(Modifier::BOLD);
        let quiet = Style::new().fg(palette.text_soft);
        let prompt = |label, value: &str| {
            vec![
                Line::styled(label, bold),
                Line::raw(clip_bot_line(value, usize::from(inner.width))),
            ]
        };
        let mut lines = match &self.stage {
            Stage::Choose(selected) => [
                if zh {
                    "OpenAI 兼容 API Key"
                } else {
                    "OpenAI-compatible API key"
                },
                if zh {
                    "登录 ChatGPT 订阅"
                } else {
                    "Sign in with ChatGPT"
                },
            ]
            .into_iter()
            .enumerate()
            .map(|(i, item)| {
                Line::styled(
                    format!("{} {item}", if i == *selected { ">" } else { " " }),
                    if i == *selected { bold } else { quiet },
                )
            })
            .collect(),
            Stage::Endpoint(input) => prompt(
                if zh {
                    "API 基础地址"
                } else {
                    "API base URL"
                },
                input.draft(),
            ),
            Stage::Model { input, .. } => {
                prompt(if zh { "模型 ID" } else { "Model ID" }, input.draft())
            }
            Stage::Secret { key, .. } => prompt(
                if zh {
                    "输入 API Key（已遮蔽）"
                } else {
                    "API key (masked)"
                },
                &"*".repeat(key.0.len().min(32)),
            ),
            Stage::Saving { .. } => vec![Line::styled(
                if zh {
                    "正在连接。若已打开浏览器，请在那里完成登录。"
                } else {
                    "Connecting. If a browser opened, complete sign-in there."
                },
                quiet,
            )],
            Stage::Closed => return,
        };
        if let Some(error) = self.error {
            lines.push(Line::styled(
                format!(
                    "{} ({error})",
                    if zh {
                        "连接未完成"
                    } else {
                        "Connection incomplete"
                    }
                ),
                Style::new().fg(palette.warning),
            ));
        }
        lines.push(Line::styled(
            if zh {
                "Enter 继续 · Esc 返回"
            } else {
                "Enter to continue · Esc to return"
            },
            quiet,
        ));
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
    }
}

enum Authorization {
    ApiKey {
        endpoint: String,
        model: String,
        key: MaskedKey,
    },
    ChatGpt,
}

fn spawn(home: &Path, authorization: Authorization) -> Stage {
    let home = home.to_owned();
    let cancel = CancellationToken::new();
    let task = tokio::spawn({
        let cancel = cancel.clone();
        async move { connect(&home, authorization, &cancel).await }
    });
    Stage::Saving { task, cancel }
}

async fn connect(_home: &Path, authorization: Authorization, cancel: &CancellationToken) -> Result {
    if cancel.is_cancelled() {
        return Err("CANCELLED");
    }
    if let Authorization::ApiKey {
        endpoint,
        model,
        key,
    } = authorization
    {
        drop((endpoint, model, key));
    }
    peer_runtime::model_config::require_direct_writer().map_err(|e| e.code)?;
    Err("CONDITIONAL_EDIT_REQUIRED")
}

impl BotShellState<'_> {
    pub(super) fn open_model_picker(&mut self) {
        match super::load_picker_groups(&self.home) {
            Ok(groups)
                if groups
                    .iter()
                    .any(|group| group.models.iter().any(|model| model.available)) =>
            {
                self.model_picker.open_with(
                    groups,
                    self.selected_provider.clone(),
                    self.selected_model.clone(),
                    self.selected_effort.clone(),
                );
            }
            _ => self.model_connection.open(),
        }
    }

    pub(super) async fn poll_model_connection(&mut self) -> bool {
        let Some(result) = self.model_connection.poll().await else {
            return false;
        };
        if let Ok((provider, model)) = result {
            self.selected_provider = Some(provider);
            self.selected_model = Some(model.clone());
            self.selected_display_name = Some(model);
            self.selected_effort = None;
            self.user_pinned_model = true;
            self.notice = None;
            if let Some(id) = self.active_workspace_id.as_ref() {
                self.host.clear_workspace_failure_holds(id);
                if self.host.holds_lease(id) {
                    self.host.runner().reset_circuit_breaker_for(id);
                }
                self.delivery_notices.remove(id);
            }
            self.trigger_if_pending();
        }
        true
    }
}
