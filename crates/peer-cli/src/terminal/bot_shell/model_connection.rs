//! Local setup cannot write a shared directory or compensate by deleting keys.
use super::BotShellState;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use peer_tui::{TuiLocale, TuiPalette};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::Line,
    widgets::{Block, Borders, Clear, Paragraph, Wrap},
};

/// Standalone TUI has no exclusive owner. Do not collect a secret or start
/// an OAuth flow which this host cannot commit or compensate safely.
#[derive(Default)]
pub(super) struct ModelConnection {
    open: bool,
}
impl ModelConnection {
    pub(super) fn is_open(&self) -> bool {
        self.open
    }
    pub(super) fn open(&mut self) {
        self.open = true;
    }
    pub(super) fn key(&mut self, key: KeyEvent) {
        if matches!(key.code, KeyCode::Esc | KeyCode::Enter)
            || key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL)
        {
            self.open = false;
        }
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

        let lines = vec![
            Line::styled(
                if zh {
                    "模型目录只读"
                } else {
                    "The model directory is read-only"
                },
                bold,
            ),
            Line::styled(
                if zh {
                    "终端无法确认只有一个程序能修改目录。你仍可选择已配置的模型。"
                } else {
                    "The terminal cannot verify exclusive access. You can still select a configured model."
                },
                quiet,
            ),
            Line::raw(if zh { "Esc 返回" } else { "Esc to return" }),
        ];
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
    }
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
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn read_only_setup_ignores_typing_and_can_be_dismissed() {
        let mut view = ModelConnection::default();
        view.open();
        view.key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
        assert!(view.is_open());
        view.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!view.is_open());
    }
}
