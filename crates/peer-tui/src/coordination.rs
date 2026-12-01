//! Presentation state for the task detail coordination disclosure.
//!
//! The shell supplies the Core wire payloads. This reducer owns the disclosure,
//! request identity, numeric ordering, and reading position.

use crate::{TuiLocale, TuiPalette, terminal_text};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::Line,
    widgets::Paragraph,
};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CoordinationLoad {
    Decision,
    Preview,
    Latest,
    Older,
    Refresh,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CoordinationRequest {
    serial: u64,
    pub workspace: String,
    pub session: String,
    pub load: CoordinationLoad,
    pub before_cursor: Option<String>,
    // An older page cursor from this view can be revalidated against Core when
    // refreshing, along with the latest page. Its contents remain opaque here.
    pub scope_cursor: Option<String>,
}

pub struct CoordinationPage<T> {
    pub items: Vec<(String, T)>,
    pub next_cursor: Option<String>,
    pub high_watermark: String,
}

pub struct CoordinationResponse<T, D> {
    pub page: Option<Result<CoordinationPage<T>, String>>,
    pub decision: Result<Option<D>, String>,
}

#[derive(Default, Debug, Eq, PartialEq)]
pub enum CoordinationInput {
    #[default]
    Ignored,
    Redraw,
    Load(CoordinationRequest),
}

pub struct CoordinationState<T, D> {
    scope: Option<(String, String)>,
    expanded: bool,
    serial: u64,
    pending: Option<CoordinationRequest>,
    items: BTreeMap<u64, T>,
    decision: Option<D>,
    next_cursor: Option<String>,
    scope_cursor: Option<String>,
    high_watermark: Option<String>,
    error: Option<String>,
    newer: bool,
    focus: Option<u64>,
    line_offset: u16,
    preview_enabled: bool,
    preview_count: Option<(usize, bool)>,
}

impl<T, D> Default for CoordinationState<T, D> {
    fn default() -> Self {
        Self {
            scope: None,
            expanded: false,
            serial: 0,
            pending: None,
            items: BTreeMap::new(),
            decision: None,
            next_cursor: None,
            scope_cursor: None,
            high_watermark: None,
            error: None,
            newer: false,
            focus: None,
            line_offset: 0,
            preview_enabled: false,
            preview_count: None,
        }
    }
}

impl<T, D> CoordinationState<T, D> {
    pub fn select(&mut self, workspace: &str, session: &str) -> Option<CoordinationRequest> {
        self.leave();
        self.scope = Some((workspace.into(), session.into()));
        self.request(CoordinationLoad::Decision)
    }

    pub fn select_preview(
        &mut self,
        workspace: &str,
        session: &str,
    ) -> Option<CoordinationRequest> {
        self.leave();
        self.scope = Some((workspace.into(), session.into()));
        self.preview_enabled = true;
        self.request(CoordinationLoad::Preview)
    }

    pub fn leave(&mut self) {
        *self = Self {
            serial: self.serial,
            ..Self::default()
        };
    }

    pub fn has_scope(&self) -> bool {
        self.scope.is_some()
    }

    pub fn is_expanded(&self) -> bool {
        self.expanded
    }

    pub fn items(&self) -> impl Iterator<Item = &T> {
        self.items.values()
    }

    pub fn decision(&self) -> Option<&D> {
        self.decision.as_ref()
    }

    pub fn next_cursor(&self) -> Option<&str> {
        self.next_cursor.as_deref()
    }

    pub fn high_watermark(&self) -> Option<&str> {
        self.high_watermark.as_deref()
    }

    pub fn refresh(&mut self) -> Option<CoordinationRequest> {
        if self.pending.is_some() {
            return None;
        }
        if !self.expanded {
            let load = if self.preview_enabled {
                CoordinationLoad::Preview
            } else {
                CoordinationLoad::Decision
            };
            return self.request(load);
        }
        if self.error.is_some() {
            return self.request(CoordinationLoad::Decision);
        }
        self.request(CoordinationLoad::Refresh)
    }

    fn request(&mut self, load: CoordinationLoad) -> Option<CoordinationRequest> {
        let (workspace, session) = self.scope.as_ref()?;
        self.serial = self.serial.wrapping_add(1);
        let request = CoordinationRequest {
            serial: self.serial,
            workspace: workspace.clone(),
            session: session.clone(),
            load,
            before_cursor: (load == CoordinationLoad::Older)
                .then(|| self.next_cursor.clone())
                .flatten(),
            scope_cursor: (load == CoordinationLoad::Refresh)
                .then(|| self.scope_cursor.clone())
                .flatten(),
        };
        self.pending = Some(request.clone());
        Some(request)
    }

    fn clear_page(&mut self) {
        self.items.clear();
        self.next_cursor = None;
        self.scope_cursor = None;
        self.high_watermark = None;
        self.error = None;
        self.newer = false;
        self.focus = None;
        self.line_offset = 0;
    }

    pub fn handle_key(&mut self, key: KeyEvent, draft_empty: bool) -> CoordinationInput {
        if self.scope.is_none() || (!draft_empty && key.code != KeyCode::F(5)) {
            return CoordinationInput::Ignored;
        }
        let load = match (key.code, key.modifiers) {
            (KeyCode::F(5), KeyModifiers::NONE) => {
                self.expanded = !self.expanded;
                self.pending = None;
                self.clear_page();
                if !self.expanded {
                    return CoordinationInput::Redraw;
                }
                CoordinationLoad::Latest
            }
            (KeyCode::PageUp, KeyModifiers::NONE) if self.expanded => {
                if self.pending.as_ref().is_some_and(|pending| {
                    matches!(
                        pending.load,
                        CoordinationLoad::Latest | CoordinationLoad::Older
                    )
                }) || self.next_cursor.is_none()
                {
                    return CoordinationInput::Redraw;
                }
                CoordinationLoad::Older
            }
            (KeyCode::Char('r'), KeyModifiers::CONTROL) if self.expanded => {
                self.clear_page();
                CoordinationLoad::Latest
            }
            (KeyCode::Up | KeyCode::Down, KeyModifiers::NONE) if self.expanded => {
                if let Some(seq) = self.focus {
                    let next = if key.code == KeyCode::Up {
                        self.items.range(..seq).next_back()
                    } else {
                        self.items
                            .range((std::ops::Bound::Excluded(seq), std::ops::Bound::Unbounded))
                            .next()
                    };
                    if let Some((&seq, _)) = next {
                        self.focus = Some(seq);
                        self.line_offset = 0;
                    }
                }
                return CoordinationInput::Redraw;
            }
            (KeyCode::PageDown, KeyModifiers::NONE) if self.expanded => {
                self.line_offset = self.line_offset.saturating_add(4);
                return CoordinationInput::Redraw;
            }
            (KeyCode::Home, KeyModifiers::NONE) if self.expanded => {
                self.line_offset = 0;
                return CoordinationInput::Redraw;
            }
            _ => return CoordinationInput::Ignored,
        };
        self.request(load)
            .map_or(CoordinationInput::Ignored, CoordinationInput::Load)
    }

    pub fn apply(
        &mut self,
        request: &CoordinationRequest,
        response: CoordinationResponse<T, D>,
    ) -> bool {
        if self.pending.as_ref() != Some(request) {
            return false;
        }
        self.pending = None;
        match response.decision {
            Ok(decision) => self.decision = decision,
            Err(error) => {
                self.decision = None;
                self.preview_count = None;
                if self.expanded {
                    self.clear_page();
                    self.error = Some(error);
                }
                return true;
            }
        }
        let Some(page) = response.page else {
            return true;
        };
        match page.and_then(validate_page) {
            Ok(page) if request.load == CoordinationLoad::Preview => {
                self.preview_count = Some((page.items.len(), page.next_cursor.is_some()));
            }
            Ok(page) => {
                if self.preview_enabled && request.load == CoordinationLoad::Latest {
                    self.preview_count = Some((page.items.len(), page.next_cursor.is_some()));
                }
                self.apply_page(request, page);
            }
            Err(error) => {
                self.preview_count = None;
                self.clear_page();
                self.error = Some(error);
            }
        }
        true
    }

    fn apply_page(&mut self, request: &CoordinationRequest, page: ValidatedPage<T>) {
        let ValidatedPage {
            items,
            next_cursor,
            high_watermark,
        } = page;
        match request.load {
            CoordinationLoad::Older => {
                if self.high_watermark.as_deref() != Some(&high_watermark)
                    || items
                        .last_key_value()
                        .zip(self.items.first_key_value())
                        .is_some_and(|((last, _), (first, _))| last >= first)
                    || (next_cursor.is_some() && next_cursor == request.before_cursor)
                {
                    self.clear_page();
                    self.error = Some("coordination_page_invalid".into());
                    return;
                }
                self.items.extend(items);
                self.next_cursor = next_cursor;
            }
            CoordinationLoad::Refresh if !self.items.is_empty() => {
                self.newer = self.high_watermark.as_deref() != Some(&high_watermark);
                if self.scope_cursor.is_none() {
                    // Without a snapshot cursor, Core can only vouch for rows
                    // still present in the latest page.
                    if self.items.keys().any(|seq| !items.contains_key(seq)) {
                        self.clear_page();
                        self.error = Some("coordination_snapshot_changed".into());
                        return;
                    }
                    self.scope_cursor = next_cursor;
                }
                // Refresh existing rows without moving the reader or mixing
                // in rows from a different pagination watermark.
                for (seq, item) in items {
                    if let Some(existing) = self.items.get_mut(&seq) {
                        *existing = item;
                    }
                }
            }
            _ => {
                self.clear_page();
                self.items = items;
                self.scope_cursor = next_cursor.clone();
                self.next_cursor = next_cursor;
                self.high_watermark = Some(high_watermark);
            }
        }
        self.focus = self
            .focus
            .or_else(|| self.items.first_key_value().map(|(&seq, _)| seq));
    }

    pub fn view(
        &self,
        item_lines: impl Fn(&T) -> Vec<String>,
        decision_lines: impl FnOnce(&D, bool) -> Vec<String>,
    ) -> Option<CoordinationView> {
        self.scope.as_ref()?;
        let decision = self
            .decision
            .as_ref()
            .map(|decision| decision_lines(decision, self.expanded))
            .unwrap_or_default();
        let records: Vec<_> = self
            .focus
            .into_iter()
            .flat_map(|seq| self.items.range(seq..))
            .take(8)
            .map(|(_, item)| item_lines(item))
            .collect();
        Some(CoordinationView {
            expanded: self.expanded,
            loading: self.pending.as_ref().is_some_and(|request| {
                matches!(
                    request.load,
                    CoordinationLoad::Latest | CoordinationLoad::Older
                )
            }),
            more: self.next_cursor.is_some(),
            error: self.error.clone(),
            newer: self.newer,
            decision,
            records,
            has_earlier: self
                .focus
                .is_some_and(|seq| self.items.range(..seq).next().is_some()),
            has_later: self.focus.is_some_and(|seq| {
                self.items
                    .range((std::ops::Bound::Excluded(seq), std::ops::Bound::Unbounded))
                    .next()
                    .is_some()
            }),
            line_offset: self.line_offset,
            disclosure_count: self.preview_count.or_else(|| {
                self.expanded
                    .then_some((self.items.len(), self.next_cursor.is_some()))
            }),
        })
    }
}

struct ValidatedPage<T> {
    items: BTreeMap<u64, T>,
    next_cursor: Option<String>,
    high_watermark: String,
}

fn validate_page<T>(page: CoordinationPage<T>) -> Result<ValidatedPage<T>, String> {
    let invalid = || "coordination_page_invalid".to_owned();
    let high = page.high_watermark.parse::<u64>().map_err(|_| invalid())?;
    let mut items = BTreeMap::new();
    for (seq, item) in page.items {
        let seq = seq.parse::<u64>().map_err(|_| invalid())?;
        if seq == 0 || seq > high || items.insert(seq, item).is_some() {
            return Err(invalid());
        }
    }
    Ok(ValidatedPage {
        items,
        next_cursor: page.next_cursor,
        high_watermark: page.high_watermark,
    })
}

pub struct CoordinationView {
    expanded: bool,
    loading: bool,
    more: bool,
    error: Option<String>,
    decision: Vec<String>,
    newer: bool,
    records: Vec<Vec<String>>,
    has_earlier: bool,
    has_later: bool,
    line_offset: u16,
    disclosure_count: Option<(usize, bool)>,
}

impl CoordinationView {
    pub(crate) fn is_expanded(&self) -> bool {
        self.expanded
    }
}

pub(crate) fn render_coordination(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &CoordinationView,
    locale: TuiLocale,
    palette: &TuiPalette,
) -> u16 {
    render_coordination_with_hint(frame, area, view, locale, palette, "F5")
}

pub(crate) fn render_coordination_with_hint(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &CoordinationView,
    locale: TuiLocale,
    palette: &TuiPalette,
    shortcut: &str,
) -> u16 {
    let zh = locale.is_zh();
    let label = |en, cn| if zh { cn } else { en };
    let disclosure = if view.expanded { "▾" } else { "▸" };
    let count = if shortcut == "c" {
        view.disclosure_count
            .map_or_else(String::new, |(count, more)| {
                format!(" ({count}{})", if more { "+" } else { "" })
            })
    } else {
        String::new()
    };
    let heading = format!(
        "{disclosure} {}{count}  [{shortcut}]",
        label("Coordination Log", "协同记录")
    );
    let mut lines = vec![Line::styled(
        heading,
        Style::new().fg(palette.accent).add_modifier(Modifier::BOLD),
    )];

    if view.expanded {
        let mut keys = Vec::new();
        if view.loading {
            lines.push(Line::from(label(
                "Loading coordination records…",
                "正在读取协同记录…",
            )));
        } else if let Some(error) = &view.error {
            let message = match error.as_str() {
                "coordination_cursor_invalid" => label("Cursor expired.", "游标已失效。"),
                "coordination_snapshot_changed" => {
                    label("The latest records changed.", "最新协同记录已变化。")
                }
                _ => label("Unable to read coordination records.", "无法读取协同记录。"),
            };
            lines.push(Line::styled(
                format!("{message} ({})", terminal_text(error)),
                Style::new().fg(palette.warning),
            ));
            keys.push(label("[Ctrl+R] Retry", "[Ctrl+R] 重试"));
        } else if view.records.is_empty() {
            lines.push(Line::from(label(
                "No coordination records.",
                "暂无协同记录。",
            )));
        }
        if view.has_earlier || view.has_later {
            keys.push(label("[↑↓] Records", "[↑↓] 记录"));
        }
        if view.more {
            keys.push(label("[PgUp] Load older", "[PgUp] 加载更早记录"));
        }
        if !view.records.is_empty() || view.decision.len() > 1 {
            keys.push(label(
                "[PgDn / Home] Scroll / top",
                "[PgDn / Home] 滚动 / 顶部",
            ));
        }
        if view.newer {
            keys.push(label("[Ctrl+R] Load latest", "[Ctrl+R] 加载最新记录"));
        }
        let key_style = Style::new().fg(palette.muted);
        let mut key_row = String::new();
        for key in keys {
            if !key_row.is_empty() {
                if crate::display_width(&key_row) + 2 + crate::display_width(key)
                    > usize::from(area.width)
                {
                    lines.push(Line::styled(std::mem::take(&mut key_row), key_style));
                } else {
                    key_row.push_str("  ");
                }
            }
            key_row.push_str(key);
        }
        if !key_row.is_empty() {
            lines.push(Line::styled(key_row, key_style));
        }
    }

    let height = area.height.min(lines.len() as u16);
    frame.render_widget(Paragraph::new(lines), Rect { height, ..area });
    let content = Rect {
        y: area.y + height,
        height: area.height.saturating_sub(height),
        ..area
    };
    if content.height == 0 {
        return height;
    }
    let mut lines = Vec::new();
    let record_lines = view
        .records
        .iter()
        .flat_map(|row| row.iter().map(String::as_str).chain(std::iter::once("")));
    for text in view.decision.iter().map(String::as_str).chain(record_lines) {
        for line in terminal_text(text).split('\n') {
            crate::markdown::wrap_plain_into(
                line,
                usize::from(content.width),
                Style::new().fg(palette.text),
                &mut lines,
                usize::MAX,
            );
        }
    }
    let offset =
        usize::from(view.line_offset).min(lines.len().saturating_sub(usize::from(content.height)));
    let lines: Vec<_> = lines
        .iter()
        .skip(offset)
        .take(usize::from(content.height))
        .map(crate::StyledLine::to_ratatui_line)
        .collect();
    let used = lines.len() as u16;
    frame.render_widget(
        Paragraph::new(lines),
        Rect {
            height: used,
            ..content
        },
    );
    height + used
}

#[cfg(test)]
mod tests;
