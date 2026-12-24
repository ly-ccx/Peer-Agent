//! `RosterPeekCard` hover preview state machine & Frost v2 popover view,
//! implementing the PR #791 ghost-peek elimination contract 1:1 with
//! `apps/desktop/renderer/src/project-agent/workspace/WorkspaceRoster.tsx`
//! and `WorkspaceRoster.test.ts`.

#![forbid(unsafe_code)]

use crate::rpc::types::BotPresentation;

use nsh_core::{element::View, geometry::px, prelude::*};

use crate::{
    rpc::BotListItem,
    ui::{
        cat_avatar::{AvatarCornerMarker, bot_avatar_view},
        controls::status_dot,
        i18n::UiStrings,
        icons::runtime_brand_label,
        roster::bot_preview,
        theme::{
            FONT_SIZE_META, FONT_SIZE_MICRO, FONT_SIZE_TITLE, FrostTheme, RADIUS_ROW, StatusTone,
        },
    },
};

/// Hover open debounce matching `WorkspaceRoster.tsx` (`200ms`).
pub const PEEK_OPEN_DELAY_MS: u64 = 200;
/// Pointer-leave grace window matching `WorkspaceRoster.tsx` (`120ms`).
pub const PEEK_CLOSE_DELAY_MS: u64 = 120;

/// Pure deterministic state machine for `RosterPeekCard`.
///
/// PR #791 non-negotiable invariant:
/// Any pointer-down, row click, selection change, context menu open/close focus
/// return, or window blur/resize MUST immediately clear all pending timers and
/// destroy the peek overlay so clicking an unpinned Bot can never leave a ghost
/// `RosterPeekCard` covering the center sheet.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RosterPeekState {
    pub open_key: Option<String>,
    pub pending_key: Option<String>,
    pub pending_open_at_ms: Option<u64>,
    pub pending_close_at_ms: Option<u64>,
    pub pointer_focus_suppressed: bool,
    pub menu_open: bool,
    pub generation: u64,
}

impl RosterPeekState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn active_key(&self) -> Option<&str> {
        self.open_key.as_deref()
    }

    /// Cancels all pending timers, closes any open peek card, and advances `generation`
    /// so in-flight delayed callbacks become no-ops.
    pub fn clear_peek(&mut self) {
        self.open_key = None;
        self.pending_key = None;
        self.pending_open_at_ms = None;
        self.pending_close_at_ms = None;
        self.generation = self.generation.wrapping_add(1);
    }

    /// Pointer entered a roster item at `now_ms`. Returns the schedule `generation` token.
    pub fn on_hover_enter(&mut self, key: impl Into<String>, now_ms: u64) -> u64 {
        if self.menu_open {
            return self.generation;
        }
        let key = key.into();
        self.pending_close_at_ms = None;
        if self.open_key.as_deref() == Some(key.as_str()) {
            self.pending_key = None;
            self.pending_open_at_ms = None;
            return self.generation;
        }
        self.generation = self.generation.wrapping_add(1);
        self.pending_key = Some(key);
        self.pending_open_at_ms = Some(now_ms.saturating_add(PEEK_OPEN_DELAY_MS));
        self.generation
    }

    /// Keyboard focus entered a roster item. Suppressed when focus originates from
    /// pointer-down / click / context-menu dismissal (PR #791).
    pub fn on_focus(&mut self, key: impl Into<String>, now_ms: u64) -> Option<u64> {
        if self.pointer_focus_suppressed || self.menu_open {
            return None;
        }
        Some(self.on_hover_enter(key, now_ms))
    }

    /// Pointer left a roster item.
    pub fn on_hover_leave(&mut self, now_ms: u64) {
        self.pending_key = None;
        self.pending_open_at_ms = None;
        if self.open_key.is_some() {
            self.pending_close_at_ms = Some(now_ms.saturating_add(PEEK_CLOSE_DELAY_MS));
        }
    }

    /// Pointer entered the floating peek card itself (cancels close grace timer).
    pub fn on_card_enter(&mut self) {
        self.pending_close_at_ms = None;
    }

    /// Pointer left the floating peek card.
    pub fn on_card_leave(&mut self, now_ms: u64) {
        if self.open_key.is_some() {
            self.pending_close_at_ms = Some(now_ms.saturating_add(PEEK_CLOSE_DELAY_MS));
        }
    }

    /// Primary or secondary pointer pressed on a roster row (PR #791).
    pub fn on_pointer_down(&mut self) {
        self.pointer_focus_suppressed = true;
        self.clear_peek();
    }

    /// User clicked to select a Bot or Group row (PR #791).
    pub fn on_row_click(&mut self) {
        self.pointer_focus_suppressed = true;
        self.clear_peek();
    }

    /// Active selection changed in the shell (PR #791).
    pub fn on_selection_change(&mut self) {
        self.clear_peek();
    }

    /// Context menu opened (PR #791).
    pub fn on_menu_open(&mut self) {
        self.menu_open = true;
        self.pointer_focus_suppressed = true;
        self.clear_peek();
    }

    /// Context menu closed (keeps pointer-focus suppression active so focus
    /// restoration onto the triggering row cannot resurrect a ghost peek).
    pub fn on_menu_close(&mut self) {
        self.menu_open = false;
        self.pointer_focus_suppressed = true;
        self.clear_peek();
    }

    /// Window resized or lost focus.
    pub fn on_window_resize_or_blur(&mut self) {
        self.clear_peek();
    }

    /// Explicit keyboard navigation re-enables keyboard-triggered peek focus.
    pub fn on_keyboard_nav(&mut self) {
        self.pointer_focus_suppressed = false;
    }

    /// Advances delayed open/close transitions at `now_ms`.
    pub fn tick(&mut self, now_ms: u64) {
        if self.menu_open {
            self.clear_peek();
            return;
        }
        if let Some(open_at) = self.pending_open_at_ms
            && now_ms >= open_at
        {
            self.open_key = self.pending_key.take();
            self.pending_open_at_ms = None;
        }
        if let Some(close_at) = self.pending_close_at_ms
            && now_ms >= close_at
        {
            self.open_key = None;
            self.pending_close_at_ms = None;
        }
    }

    /// Commits a scheduled open only if its `generation` still matches (prevents stale timers).
    pub fn commit_if_current(&mut self, scheduled_gen: u64) -> bool {
        if self.menu_open || self.generation != scheduled_gen {
            return false;
        }
        if let Some(key) = self.pending_key.take() {
            self.open_key = Some(key);
            self.pending_open_at_ms = None;
            true
        } else {
            false
        }
    }
}

/// Renders the Frost v2 floating `RosterPeekCard` preview for a hovered Bot.
pub fn roster_peek_card(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    bot: &BotListItem,
    custom_avatar: Option<&str>,
    on_enter: impl Fn() + 'static,
    on_leave: impl Fn() + 'static,
) -> View {
    let p = theme.get().palette();
    let dark = theme.get().is_dark();
    let (exec_kind, manifest_id) = bot.effective_runtime();
    let engine_label = runtime_brand_label(manifest_id.or(exec_kind).unwrap_or("peer"));
    let title = bot.display_name().to_owned();
    let subtitle = if bot.is_global() {
        strings.global_bot_scope.to_owned()
    } else if !bot.path.trim().is_empty() {
        bot.path.clone()
    } else {
        engine_label.clone()
    };

    let status_tone = bot.status_tone();
    let status_text = match status_tone {
        StatusTone::Warning => strings.state_needs_you,
        StatusTone::Running => strings.state_working,
        StatusTone::Error => strings.state_blocked,
        StatusTone::Success => strings.state_done_recent,
        StatusTone::Idle => strings.state_idle,
    };

    let preview_clean = bot_preview(bot, strings);
    let preview_line = if preview_clean.is_empty() {
        strings.no_preview.to_owned()
    } else {
        preview_clean
    };

    let active_summary = if bot.active_subtask_count() > 0 {
        Some(strings.working_count(bot.active_subtask_count()))
    } else {
        None
    };

    crate::ui::surface_effects::popover(theme, crate::ui::surface_effects::Panel::Peek)
        .w(px(272.0))
        .p(px(14.0))
        .flex_col()
        .gap(px(10.0))
        .on_mouse_enter(move |_: &nsh_core::MouseEvent| on_enter())
        .on_mouse_leave(move |_: &nsh_core::MouseEvent| on_leave())
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .child(bot_avatar_view(
                    bot.avatar_spec(),
                    custom_avatar,
                    40.0,
                    RADIUS_ROW,
                    dark,
                    bot.mood(),
                    exec_kind,
                    manifest_id,
                    if bot.is_global() {
                        AvatarCornerMarker::GlobalStar
                    } else {
                        AvatarCornerMarker::StatusDot(status_tone)
                    },
                    p.paper_raised,
                    p,
                ))
                .child(
                    view()
                        .flex_1()
                        .min_w_0()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            text(title)
                                .text_size(px(FONT_SIZE_TITLE))
                                .font_weight(FontWeight::SEMIBOLD)
                                .truncate()
                                .text_color(p.graphite_base),
                        )
                        .child(
                            text(subtitle)
                                .text_size(px(FONT_SIZE_MICRO))
                                .truncate()
                                .text_color(p.graphite_soft),
                        ),
                ),
        )
        .child(
            text(preview_line)
                .text_size(px(FONT_SIZE_META))
                .number_of_lines(2)
                .text_color(p.graphite_soft),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(status_dot(status_tone, 7.0, None, p))
                        .child(
                            text(match active_summary {
                                Some(ref count) => format!("{status_text} · {count}"),
                                None => format!("{status_text} · {engine_label}"),
                            })
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(p.graphite_soft),
                        ),
                )
                .child(
                    text(strings.peek_right_click_hint)
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.graphite_mute),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peek_opens_after_200ms_and_closes_after_120ms_leave_grace() {
        let mut state = RosterPeekState::new();
        let scheduled_gen = state.on_hover_enter("bot:ws-alpha", 1_000);
        assert_eq!(state.active_key(), None);

        state.tick(1_199);
        assert_eq!(state.active_key(), None);

        state.tick(1_200);
        assert_eq!(state.active_key(), Some("bot:ws-alpha"));
        assert!(!state.commit_if_current(scheduled_gen));

        state.on_hover_leave(1_300);
        state.tick(1_419);
        assert_eq!(state.active_key(), Some("bot:ws-alpha"));
        state.tick(1_420);
        assert_eq!(state.active_key(), None);
    }

    #[test]
    fn pr791_clicking_unpinned_bot_cancels_pending_peek_and_blocks_ghost_reopen() {
        let mut state = RosterPeekState::new();
        let scheduled_gen = state.on_hover_enter("bot:ws-unpinned", 100);

        // User presses pointer down, receives synthetic focus, clicks row, and selection changes.
        state.on_pointer_down();
        assert_eq!(state.on_focus("bot:ws-unpinned", 120), None);
        state.on_row_click();
        state.on_selection_change();

        // Even after waiting past 200ms and firing stale timer callbacks, no ghost peek appears.
        state.tick(1_000);
        assert!(!state.commit_if_current(scheduled_gen));
        assert_eq!(state.active_key(), None);
    }

    #[test]
    fn pr791_context_menu_dismissal_focus_return_cannot_resurrect_ghost_peek() {
        let mut state = RosterPeekState::new();
        state.on_hover_enter("bot:ws-alpha", 0);
        state.tick(250);
        assert_eq!(state.active_key(), Some("bot:ws-alpha"));

        state.on_menu_open();
        assert_eq!(state.active_key(), None);

        // Hover while menu is open does nothing.
        state.on_hover_enter("bot:ws-beta", 300);
        state.tick(600);
        assert_eq!(state.active_key(), None);

        // Menu closes and browser/OS returns focus to the triggering row.
        state.on_menu_close();
        assert_eq!(state.on_focus("bot:ws-alpha", 650), None);
        state.tick(1_200);
        assert_eq!(state.active_key(), None);

        // Explicit keyboard navigation re-enables focus peek.
        state.on_keyboard_nav();
        assert!(state.on_focus("bot:ws-alpha", 1_300).is_some());
        state.tick(1_500);
        assert_eq!(state.active_key(), Some("bot:ws-alpha"));
    }

    #[test]
    fn window_blur_or_resize_immediately_destroys_peek() {
        let mut state = RosterPeekState::new();
        state.on_hover_enter("bot:ws-alpha", 10);
        state.tick(250);
        assert_eq!(state.active_key(), Some("bot:ws-alpha"));

        state.on_window_resize_or_blur();
        assert_eq!(state.active_key(), None);
        state.tick(600);
        assert_eq!(state.active_key(), None);
    }
}
