use crate::bots::matter::{detail_lines, list_items, list_lines, read};
use crossterm::event::KeyCode;
use peer_tui::terminal_text;
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Style},
    widgets::{Block, Borders, Clear, Paragraph, Wrap},
};
use serde_json::Value;
use std::path::Path;

#[derive(Default)]
pub(super) struct MatterPanel {
    pub(super) open: bool,
    selected: usize,
    scroll: u16,
    list: Value,
    detail: Option<Value>,
}

impl MatterPanel {
    pub(super) async fn toggle(&mut self, home: &Path, workspace: &str) {
        if self.open {
            self.open = false;
            return;
        }
        self.open = true;
        self.detail = None;
        self.selected = 0;
        self.scroll = 0;
        self.list = read(home, workspace, None).await;
    }

    pub(super) async fn key(&mut self, key: KeyCode, home: &Path, workspace: &str) -> bool {
        if !self.open {
            return false;
        }
        match key {
            KeyCode::Esc | KeyCode::Left => {
                if self.detail.take().is_some() {
                    self.scroll = 0;
                } else {
                    self.open = false;
                }
            }
            KeyCode::Up if self.detail.is_none() => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down if self.detail.is_none() => {
                self.selected =
                    (self.selected + 1).min(list_items(&self.list).count().saturating_sub(1));
            }
            KeyCode::Up | KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(1),
            KeyCode::Down | KeyCode::PageDown => self.scroll = self.scroll.saturating_add(1),
            KeyCode::Enter | KeyCode::Right if self.detail.is_none() => {
                if let Some(id) = list_items(&self.list)
                    .nth(self.selected)
                    .and_then(|item| item["matterId"].as_str())
                {
                    self.detail = Some(read(home, workspace, Some(id)).await);
                    self.scroll = 0;
                }
            }
            KeyCode::Char(_) | KeyCode::F(_) => {
                self.open = false;
                return false;
            }
            _ => return false,
        }
        true
    }

    pub(super) fn render(&self, frame: &mut Frame<'_>, bg: Color, fg: Color, border: Color) {
        let rect = frame.area();
        let width = (rect.width / 2).max(44).min(rect.width);
        let height = rect.height.saturating_sub(4);
        let area = Rect::new(
            rect.right().saturating_sub(width),
            rect.y + 1,
            width,
            height,
        );
        let lines = match &self.detail {
            Some(detail) => detail_lines(detail),
            None => list_lines(&self.list, Some(self.selected)),
        };
        let visible = height.saturating_sub(2);
        let scroll = if self.detail.is_some() {
            self.scroll.min(
                u16::try_from(lines.len())
                    .unwrap_or(u16::MAX)
                    .saturating_sub(1),
            )
        } else {
            let row = lines
                .iter()
                .position(|row| row.starts_with("› "))
                .unwrap_or_default();
            u16::try_from(row)
                .unwrap_or(u16::MAX)
                .saturating_sub(visible.saturating_sub(1))
        };
        let width = usize::from(width.saturating_sub(2)).max(1);
        let view = lines
            .into_iter()
            .map(|line| {
                terminal_text(&line)
                    .chars()
                    .take(width * 6)
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new(view)
                .style(Style::default().bg(bg).fg(fg))
                .wrap(Wrap { trim: false })
                .scroll((scroll, 0))
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(border))
                        .title(" Matter · F6 Close · Enter Details "),
                ),
            area,
        );
    }
}
