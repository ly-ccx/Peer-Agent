//! Right-edge conversation scrubber rail, floating 7-row frosted preview lens,
//! and inline conversation search pill (Item #719 · Frost v2).
//!
//! Strictly event-driven (zero background timers), hidden on short conversations
//! (< 4 clean user turns), and uses monochrome SVG icons exclusively.

#![forbid(unsafe_code)]

use std::{cell::RefCell, collections::HashSet, rc::Rc, time::Duration};

use nsh_core::{
    PointerEvents,
    element::{View, input, watch_measure},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{AttachmentKind, ConversationMessage, ConversationRole},
    state::History,
    ui::{
        i18n::UiStrings,
        icons::{PeerIconName, peer_icon},
        theme::{
            CURVE, FONT_SIZE_META, FONT_SIZE_MICRO, FrostTheme, RADIUS_DETAIL, RADIUS_INSET,
            RADIUS_PILL, RADIUS_ROW, StatusTone,
        },
    },
};

pub(crate) const MIN_TURNS_TO_SHOW: usize = 4;
pub(crate) const MAX_VISIBLE_TICKS: usize = 19;
pub(crate) const LENS_RADIUS: usize = 3;
pub(crate) const RAIL_RIGHT_INSET: f32 = 8.0;
pub(crate) const RAIL_WIDTH: f32 = 34.0;
/// Right content inset when the scrubber rail is visible (`RAIL_RIGHT_INSET + RAIL_WIDTH + 20pt`
/// breathing gutter, adding `42pt` over the default `20pt` symmetric padding).
pub(crate) const SCRUBBER_CONTENT_RIGHT_INSET: f32 = 62.0;

pub(crate) const SCRUBBER_HOVER_DWELL_MS: u64 = 140;
pub(crate) const SCRUBBER_CLOSE_GRACE_MS: u64 = 110;

#[derive(Clone, Copy)]
pub(crate) struct ScrubberVisible(pub Memo<bool>);

pub(super) mod viewport;

#[derive(Clone, Copy)]
pub(super) struct ConversationScope(pub Signal<String>);

type MessageKey = (bool, String);

fn key(msg: &ConversationMessage) -> MessageKey {
    let (input, id) = msg.render_key();
    (input, id.to_owned())
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Idle,
    Waiting,
    Open,
    Bridging,
    Dragging,
}

/// The shell and the overlay dismiss the same pending or visible interaction.
#[derive(Clone, Copy)]
pub(crate) struct ScrubberLensState {
    phase: Signal<Phase>,
    preview: Signal<Option<MessageKey>>,
    inside_press: Signal<bool>,
}

impl ScrubberLensState {
    pub fn new() -> Self {
        Self {
            phase: signal(Phase::Idle),
            preview: signal(None),
            inside_press: signal(false),
        }
    }
    pub fn active(self) -> bool {
        self.phase.get_untracked() != Phase::Idle
    }
    pub fn dismiss(self) {
        self.phase.try_set(Phase::Idle);
        self.preview.try_set(None);
        self.inside_press.try_set(false);
    }
    pub fn mouse_up(self) {
        if self.inside_press.get_untracked() {
            self.inside_press.set(false);
        } else {
            self.dismiss();
        }
    }
    fn enter(self) {
        match self.phase.get_untracked() {
            Phase::Idle => self.phase.set(Phase::Waiting),
            Phase::Bridging => self.phase.set(Phase::Open),
            _ => {}
        }
    }
    fn leave(self) {
        match self.phase.get_untracked() {
            Phase::Waiting => self.dismiss(),
            Phase::Open => self.phase.set(Phase::Bridging),
            _ => {}
        }
    }
    fn install(self) {
        // This owner observes only phase. A new phase disposes its one-shot task.
        // Changing the pointed message never restarts a dwell.
        effect(move || {
            let phase = self.phase.get();
            let delay = match phase {
                Phase::Waiting => SCRUBBER_HOVER_DWELL_MS,
                Phase::Bridging => SCRUBBER_CLOSE_GRACE_MS,
                _ => return,
            };
            let task = set_timeout(Duration::from_millis(delay), move || {
                if self.phase.get_untracked() == phase {
                    if phase == Phase::Waiting {
                        self.phase.set(Phase::Open);
                    } else {
                        self.dismiss();
                    }
                }
            });
            cleanup(move || task.cancel());
        });
        let active = computed(move || self.phase.get() != Phase::Idle);
        effect(move || {
            if active.get() {
                // KeyDown only bubbles from a focused descendant. Hover must
                // also be dismissible without taking focus from the composer.
                nsh_core::element::on_key("escape", move |_| self.dismiss());
            }
        });
        nsh_core::element::desktop::current_window().on_focus_change(move |focused| {
            if !focused {
                self.dismiss();
            }
        });
        cleanup(move || self.dismiss());
    }
}

pub(crate) fn has_scrubber_turns(messages: &History<ConversationMessage>) -> bool {
    messages
        .iter()
        .filter_map(clean_prompt)
        .nth(MIN_TURNS_TO_SHOW - 1)
        .is_some()
}

fn clean_prompt(msg: &ConversationMessage) -> Option<(bool, String)> {
    if msg.role != ConversationRole::User || is_noise_user_message(&msg.content) {
        return None;
    }
    let image = msg
        .attachments
        .iter()
        .any(|a| a.kind == AttachmentKind::Image);
    let (has_image, mut summary) = extract_image_and_summary(&msg.content, image);
    if summary.is_empty() {
        if !has_image {
            return None;
        }
        summary = "图片".to_owned();
    }
    Some((has_image, summary))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TurnEntry {
    key: MessageKey,
    pub message_index: usize,
    pub message_id: String,
    pub ordinal: usize,
    pub summary: String,
    pub timestamp_label: String,
    pub has_image: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TickTier {
    Active,
    Near1,
    Near2,
    Normal,
    Edge1,
    Edge2,
    Matched,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SearchHit {
    key: MessageKey,
    pub message_index: usize,
    pub message_id: String,
    pub turn_index: Option<usize>,
}

pub(crate) fn should_show_scrubber(turn_count: usize) -> bool {
    turn_count >= MIN_TURNS_TO_SHOW
}

pub(crate) fn is_noise_user_message(content: &str) -> bool {
    let trimmed = content.trim();
    trimmed.starts_with("[Your SOUL.md was updated")
        || trimmed.starts_with("──── From:")
        || trimmed.starts_with("[Agent mail.")
        || trimmed.starts_with("[System")
        || trimmed.starts_with("[Tool ")
        || trimmed.starts_with("<system")
        || trimmed.starts_with("<SYSTEM_MESSAGE>")
}

pub(crate) fn extract_image_and_summary(
    content: &str,
    has_attachment_image: bool,
) -> (bool, String) {
    let mut has_image = has_attachment_image;
    let mut cleaned = String::with_capacity(content.len());
    let mut rest = content;
    while let Some(start) = rest.find("[Image #") {
        cleaned.push_str(&rest[..start]);
        let after = &rest[start + 8..];
        if let Some(end) = after.find(']') {
            let digits = &after[..end];
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                has_image = true;
                cleaned.push(' ');
                rest = &after[end + 1..];
                continue;
            }
        }
        cleaned.push_str("[Image #");
        rest = after;
    }
    cleaned.push_str(rest);
    let compact = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let summary = if compact.chars().count() > 96 {
        let mut s: String = compact.chars().take(95).collect();
        s.push('…');
        s
    } else {
        compact
    };
    (has_image, summary)
}

#[cfg(test)]
pub(crate) fn build_turn_index(messages: &[ConversationMessage]) -> Vec<TurnEntry> {
    build_turn_index_iter(messages)
}

#[cfg(test)]
pub(crate) fn tick_window(
    total: usize,
    focus: usize,
    matched_turns: &HashSet<usize>,
    max_ticks: usize,
) -> Vec<(usize, TickTier)> {
    if total == 0 || max_ticks == 0 {
        return Vec::new();
    }
    let focus = focus.min(total - 1);
    let visible = total.min(max_ticks);
    let start = window_start(total, focus, visible);
    tick_tiers(total, focus, matched_turns, start, visible)
}

fn window_start(total: usize, focus: usize, visible: usize) -> usize {
    if total <= visible {
        0
    } else {
        let half = visible / 2;
        focus.saturating_sub(half).min(total - visible)
    }
}

fn tick_tiers(
    total: usize,
    focus: usize,
    matched_turns: &HashSet<usize>,
    start: usize,
    visible: usize,
) -> Vec<(usize, TickTier)> {
    let end = start + visible;
    let has_before = start > 0;
    let has_after = end < total;

    (start..end)
        .enumerate()
        .map(|(slot, turn_idx)| {
            let tier = if turn_idx == focus {
                TickTier::Active
            } else if matched_turns.contains(&turn_idx) {
                TickTier::Matched
            } else if (has_before && slot == 0) || (has_after && slot + 1 == visible) {
                TickTier::Edge2
            } else if (has_before && slot == 1) || (has_after && slot + 2 == visible) {
                TickTier::Edge1
            } else {
                match turn_idx.abs_diff(focus) {
                    1 => TickTier::Near1,
                    2 => TickTier::Near2,
                    _ => TickTier::Normal,
                }
            };
            (turn_idx, tier)
        })
        .collect()
}

pub(crate) fn lens_window(total: usize, focus: usize) -> Vec<(usize, usize)> {
    if total == 0 {
        return Vec::new();
    }
    let focus = focus.min(total - 1);
    let len = total.min(2 * LENS_RADIUS + 1);
    let start = focus.saturating_sub(LENS_RADIUS).min(total - len);
    let end = start + len;
    (start..end).map(|i| (i, i.abs_diff(focus))).collect()
}

pub(crate) fn lens_row_opacity(dist: usize) -> f32 {
    match dist {
        0 => 1.0,
        1 => 0.82,
        2 => 0.64,
        _ => 0.46,
    }
}

pub(crate) fn build_turn_index_iter<'a>(
    messages: impl IntoIterator<Item = &'a ConversationMessage>,
) -> Vec<TurnEntry> {
    let mut out = Vec::new();
    for (message_index, msg) in messages.into_iter().enumerate() {
        let Some((has_image, summary)) = clean_prompt(msg) else {
            continue;
        };
        out.push(TurnEntry {
            key: key(msg),
            message_index,
            message_id: msg.id.clone(),
            ordinal: out.len() + 1,
            summary,
            timestamp_label: msg.timestamp_label.clone(),
            has_image,
        });
    }
    out
}

pub(crate) fn search_matches_iter<'a>(
    messages: impl IntoIterator<Item = &'a ConversationMessage>,
    query: &str,
    turns: &[TurnEntry],
) -> Vec<SearchHit> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for (message_index, msg) in messages.into_iter().enumerate() {
        if (msg.role != ConversationRole::User || !is_noise_user_message(&msg.content))
            && msg.content.to_lowercase().contains(&needle)
        {
            let turn_index = turns
                .partition_point(|t| t.message_index <= message_index)
                .checked_sub(1);
            hits.push(SearchHit {
                key: key(msg),
                message_index,
                message_id: msg.id.clone(),
                turn_index,
            });
        }
    }
    hits
}

#[cfg(test)]
pub(crate) fn search_matches(
    messages: &[ConversationMessage],
    query: &str,
    turns: &[TurnEntry],
) -> Vec<SearchHit> {
    search_matches_iter(messages, query, turns)
}

pub(crate) fn cycle_match(current: Option<usize>, len: usize, forward: bool) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let next = match (current, forward) {
        (None, true) => 0,
        (None, false) => len - 1,
        (Some(i), true) => (i + 1) % len,
        (Some(i), false) => {
            if i == 0 {
                len - 1
            } else {
                i - 1
            }
        }
    };
    Some(next)
}

fn tick_metrics(tier: TickTier) -> (f32, f32, f32) {
    match tier {
        TickTier::Active => (21.0, 2.2, 1.0),
        TickTier::Matched => (14.0, 1.9, 0.95),
        TickTier::Near1 => (15.0, 1.75, 0.96),
        TickTier::Near2 => (13.0, 1.75, 0.85),
        TickTier::Normal => (11.0, 1.75, 0.65),
        TickTier::Edge1 => (9.0, 1.75, 0.55),
        TickTier::Edge2 => (7.0, 1.75, 0.34),
    }
}

pub fn scrubber_overlay(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    messages: Signal<History<ConversationMessage>>,
    list_ref: ElementRef,
    highlighted_id: Signal<Option<String>>,
    search_open: Signal<bool>,
) -> View {
    let capture_lens = crate::ui::surface_effects::capture()
        && matches!(
            std::env::var("PEER_NSH_CAPTURE_SUITE").as_deref(),
            Ok("r41-scrubber-lens-hover" | "r44-native-scrubber-and-chat-scroll")
        );
    let capture_search = crate::ui::surface_effects::capture()
        && matches!(
            std::env::var("PEER_NSH_CAPTURE_SUITE").as_deref(),
            Ok("r41-scrubber-search-active" | "r44-native-scrubber-and-chat-scroll")
        );
    if capture_search {
        search_open.set(true);
    }

    // History shares unchanged rows. Compare every prompt identity, including
    // replacements in the middle, without re-parsing prompts for stream deltas.
    let cache = RefCell::new(None::<(History<ConversationMessage>, Rc<Vec<TurnEntry>>)>);
    let turns = computed(move || {
        messages.with(|rows| {
            let mut prev = cache.borrow_mut();
            if let Some((old, index)) = prev.as_ref()
                && old.len() == rows.len()
                && old.iter().zip(rows.iter()).all(|(a, b)| {
                    std::ptr::eq(a, b)
                        || (a.role != ConversationRole::User && b.role != ConversationRole::User)
                })
            {
                return index.clone();
            }
            let index = Rc::new(build_turn_index_iter(rows.iter()));
            *prev = Some((rows.clone(), index.clone()));
            index
        })
    });
    let viewport = use_context::<viewport::Viewport>().expect("conversation list viewport");
    let reading = computed(move || {
        turns.with(|list| {
            viewport
                .reading(list)
                .unwrap_or_else(|| list.len().saturating_sub(1))
        })
    });
    let lens = use_context::<ScrubberLensState>().unwrap_or_else(ScrubberLensState::new);
    lens.dismiss();
    lens.install();
    let hover_open = computed(move || {
        capture_lens
            || matches!(
                lens.phase.get(),
                Phase::Open | Phase::Bridging | Phase::Dragging
            )
    });
    let focus = computed(move || {
        if capture_lens {
            return 13;
        }
        lens.preview
            .with(|preview| {
                preview
                    .as_ref()
                    .and_then(|k| turns.with(|rows| rows.iter().position(|r| &r.key == k)))
            })
            .unwrap_or_else(|| reading.get())
    });
    let visible = computed(move || turns.with(|rows| should_show_scrubber(rows.len())));
    effect(move || {
        if !visible.get() {
            lens.dismiss()
        }
    });
    let mark_inside_press = move || lens.inside_press.set(true);

    let query = signal(if capture_search {
        "Frost".to_owned()
    } else {
        String::new()
    });
    let active_hit = signal(None::<MessageKey>);
    if let Some(scope) = use_context::<ConversationScope>() {
        let previous = RefCell::new(scope.0.get_untracked());
        effect(move || {
            let next = scope.0.get();
            if *previous.borrow() != next {
                previous.replace(next);
                lens.dismiss();
                query.set(String::new());
                active_hit.set(None);
                highlighted_id.set(None);
                search_open.set(false);
            }
        });
    }

    let hits = computed(move || {
        let q = query.get();
        if q.trim().is_empty() {
            return Vec::new();
        }
        turns.with(|t| messages.with(|hist| search_matches_iter(hist.iter(), &q, t)))
    });
    let matched_turns = computed(move || {
        hits.with(|h| {
            h.iter()
                .filter_map(|item| item.turn_index)
                .collect::<HashSet<_>>()
        })
    });

    let hit_position = computed(move || {
        active_hit.with(|k| {
            k.as_ref()
                .and_then(|key| hits.with(|h| h.iter().position(|hit| &hit.key == key)))
        })
    });
    if capture_search {
        active_hit.set(hits.with_untracked(|h| h.first().map(|hit| hit.key.clone())));
    }
    let jump_to_turn = move |target: &MessageKey, animated: bool| {
        if let Some(entry) =
            turns.with_untracked(|list| list.iter().find(|r| &r.key == target).cloned())
            && let Ok(index) = u32::try_from(entry.message_index)
        {
            list_ref.scroll_to_index(index, percentage(0.35), px(0.), animated);
            highlighted_id.set(Some(entry.message_id));
        }
    };
    let jump_to_hit = move |hit_idx: usize| {
        if let Some(hit) = hits.with_untracked(|list| list.get(hit_idx).cloned())
            && let Ok(index) = u32::try_from(hit.message_index)
        {
            lens.dismiss();
            active_hit.set(Some(hit.key));
            list_ref.scroll_to_index(index, percentage(0.35), px(0.), true);
            highlighted_id.set(Some(hit.message_id));
        }
    };
    let step_hit = move |forward: bool| {
        let len = hits.with_untracked(|h| h.len());
        if let Some(next) = cycle_match(hit_position.get_untracked(), len, forward) {
            jump_to_hit(next);
        }
    };

    let close_search = move || {
        query.set(String::new());
        active_hit.set(None);
        search_open.set(false);
    };

    // Floating inline search pill directly beneath the top-right header island.
    let search_pill = when(
        move || search_open.get(),
        move || {
            let t = theme.get();
            let p = crate::ui::surface_effects::panel_palette(
                t,
                crate::ui::surface_effects::Panel::Search,
            );
            let zh = strings.locale.is_zh();
            crate::ui::surface_effects::popover(theme, crate::ui::surface_effects::Panel::Search)
                .absolute()
                .top(px(62.0))
                .right(px(48.0))
                .w(px(300.0))
                .h(px(36.0))
                .flex_row()
                .items_center()
                .pl(px(10.0))
                .pr(px(6.0))
                .gap(px(6.0))
                .on_key_down(move |ev: &KeyEvent| match ev.key.as_str() {
                    "Escape" => close_search(),
                    "Enter" => step_hit(!ev.modifiers.shift),
                    _ => {}
                })
                .child(peer_icon(PeerIconName::Search, 14.0, p.graphite_soft))
                .child(
                    input()
                        .test_id("scrubber-search-input")
                        .flex_1()
                        .min_w_0()
                        .value(query.get_untracked())
                        .placeholder(if zh {
                            "搜索对话…"
                        } else {
                            "Search chat…"
                        })
                        .text_size(px(12.5))
                        .text_color(p.graphite_base)
                        .on_change(move |next: &str| {
                            query.set(next.to_owned());
                            let len = hits.with_untracked(|h| h.len());
                            if len > 0 {
                                jump_to_hit(0);
                            } else {
                                active_hit.set(None);
                            }
                        }),
                )
                .child(dynamic(move || {
                    let q = query.get();
                    if q.trim().is_empty() {
                        return view();
                    }
                    let len = hits.with(|h| h.len());
                    let cur = hit_position.get().filter(|i| *i < len).map_or(0, |i| i + 1);
                    view().px(px(4.0)).flex_shrink_0().child(
                        text(format!("{cur} / {len}"))
                            .text_size(px(11.0))
                            .text_color(p.graphite_soft),
                    )
                }))
                .child(crate::ui::controls::icon_button(
                    theme,
                    PeerIconName::ChevronUp,
                    13.0,
                    24.0,
                    if zh { "上一处" } else { "Previous match" },
                    || false,
                    move || step_hit(false),
                ))
                .child(crate::ui::controls::icon_button(
                    theme,
                    PeerIconName::ChevronDown,
                    13.0,
                    24.0,
                    if zh { "下一处" } else { "Next match" },
                    || false,
                    move || step_hit(true),
                ))
                .child(crate::ui::controls::icon_button(
                    theme,
                    PeerIconName::Close,
                    13.0,
                    24.0,
                    if zh { "关闭搜索" } else { "Close search" },
                    || false,
                    close_search,
                ))
                .into_element()
        },
    );

    // Transparent outside-click dismissal layer mounted ONLY while the preview lens
    // is open, strictly BEHIND the compact pill & lens card so clicking any blank
    // canvas area closes the lens on Frame-0.

    let outside_backdrop = when(
        move || hover_open.get() && !capture_lens,
        move || {
            crate::ui::controls::PeerOverlayBackdrop::transparent(move || lens.dismiss())
                .build()
                .test_id("scrubber-outside-backdrop")
                .into_element()
        },
    );

    // Right-edge scrubber rail + attached 7-row hover preview lens:
    // Outer positioning column is strictly `PointerEvents::BoxNone` with ZERO mouse
    // listeners so empty space above/below the compact pill passes 100% through.
    let rail_and_lens = when(
        move || visible.get(),
        move || {
            let rail_anchor = view()
                .absolute()
                .top(px(56.0))
                .bottom(px(24.0))
                .right(px(RAIL_RIGHT_INSET))
                .justify_center()
                .items_end()
                .pointer_events(PointerEvents::BoxNone);

            let total = computed(move || turns.with(|list| list.len()));
            // Keep slot identities fixed while pointing, even as the read head
            // moves during a drag. A new page re-resolves the held identities.
            let pointing = computed(move || lens.phase.get() != Phase::Idle);
            let start = computed(move || {
                let n = total.get();
                let anchor = if pointing.get() {
                    reading.get_untracked()
                } else {
                    focus.get()
                };
                window_start(n, anchor, MAX_VISIBLE_TICKS)
            });
            let ticks = computed(move || {
                matched_turns.with(|matches| {
                    let n = total.get();
                    tick_tiers(
                        n,
                        focus.get(),
                        matches,
                        start.get(),
                        n.min(MAX_VISIBLE_TICKS),
                    )
                })
            });
            let track = nsh_core::element::element_ref();
            let origin = signal(0.);
            watch_measure(
                move || track.node(),
                move |m, _| origin.set(m.page.y.0 + 2.),
            );
            let drag = move |e: &ResponderEvent| {
                if lens.phase.get_untracked() != Phase::Dragging {
                    return;
                }
                let slot = ((e.page.y.0 - origin.get_untracked()) / 11.)
                    .floor()
                    .max(0.) as usize;
                let i = start.get_untracked() + slot.min(MAX_VISIBLE_TICKS - 1);
                if let Some(target) = turns.with_untracked(|t| {
                    t.get(i.min(t.len().saturating_sub(1)))
                        .map(|row| row.key.clone())
                }) && lens.preview.with_untracked(|p| p.as_ref() != Some(&target))
                {
                    jump_to_turn(&target, false);
                    lens.preview.set(Some(target));
                }
            };
            let ticks_col = view()
                .flex_col()
                .items_center()
                .justify_center()
                .py(px(2.))
                .element_ref(&track)
                .claim_touches(TouchClaim::on_start().ask(|r: &ClaimRequest| r.claim()))
                .keep_touches(true)
                .on_responder_grant(move |e: &ResponderEvent| {
                    lens.phase.set(Phase::Dragging);
                    lens.preview.set(None);
                    drag(e);
                })
                .on_responder_move(drag)
                .on_responder_release(move |_: &ResponderEvent| {
                    lens.dismiss();
                })
                .on_responder_terminate(move |_: &ResponderEvent| lens.dismiss())
                .child(dynamic(move || {
                    let mut col = view().flex_col().items_center();
                    let rows = turns.get();
                    for (slot, row) in rows
                        .iter()
                        .skip(start.get())
                        .take(MAX_VISIBLE_TICKS)
                        .enumerate()
                    {
                        let target = row.key.clone();
                        let preview = target.clone();
                        col = col.child(
                            crate::ui::controls::peer_pressable(
                                theme,
                                row.ordinal.to_string(),
                                move || {
                                    jump_to_turn(&target, true);
                                    lens.dismiss();
                                },
                            )
                            .test_id(&format!("scrubber-tick-{}", row.ordinal))
                            .w(px(26.))
                            .h(px(11.))
                            .rounded(px(RADIUS_DETAIL))
                            .items_center()
                            .justify_center()
                            .on_mouse_enter(move |_: &nsh_core::MouseEvent| {
                                if matches!(
                                    lens.phase.get_untracked(),
                                    Phase::Waiting | Phase::Open
                                ) {
                                    lens.preview.set(Some(preview.clone()));
                                }
                            })
                            .child(
                                view().rounded(px(RADIUS_PILL)).style_with(move |s| {
                                    let tier = ticks.with(|list| {
                                        list.get(slot).map_or(TickTier::Normal, |(_, t)| *t)
                                    });
                                    let (w, h, opacity) = tick_metrics(tier);
                                    let t = theme.get();
                                    let p = t.palette();
                                    let color = match tier {
                                        TickTier::Active if t.is_dark() => nsh_core::color::white(),
                                        TickTier::Active => p.graphite_base,
                                        TickTier::Matched => p.dot_color(StatusTone::Running),
                                        TickTier::Near1 | TickTier::Near2 => p.graphite_soft,
                                        _ => p.graphite_mute,
                                    };
                                    s.w(px(w)).h(px(h)).bg(color.opacity(opacity))
                                }),
                            ),
                        );
                    }
                    col
                }));
            let rail = view()
                .test_id("scrubber-rail-pill")
                .pointer_events(PointerEvents::Auto)
                .w(px(RAIL_WIDTH))
                .py(px(8.0))
                .px(px(3.0))
                .rounded(px(RADIUS_INSET))
                .border_curve(CURVE)
                .bg(move || {
                    let p = theme.get().palette();
                    if hover_open.get() {
                        p.scrubber_rail_hover_bg
                    } else {
                        p.paper_raised.opacity(0.)
                    }
                })
                .flex_col()
                .items_center()
                .gap(px(8.0))
                .on_mouse_up(move |_: &nsh_core::MouseEvent| mark_inside_press())
                .on_mouse_enter(move |_: &nsh_core::MouseEvent| lens.enter())
                .on_mouse_leave(move |_: &nsh_core::MouseEvent| lens.leave())
                .child(
                    crate::ui::controls::icon_button(
                        theme,
                        PeerIconName::Search,
                        14.0,
                        26.0,
                        if strings.locale.is_zh() {
                            "搜索当前对话"
                        } else {
                            "Search conversation"
                        },
                        move || search_open.get(),
                        move || {
                            lens.dismiss();
                            let next = !search_open.get_untracked();
                            search_open.set(next);
                            if !next {
                                query.set(String::new());
                                active_hit.set(None);
                            }
                        },
                    )
                    .test_id("scrubber-search-button"),
                )
                .child(
                    text(move || (focus.get() + 1).to_string())
                        .test_id("scrubber-current")
                        .text_size(px(10.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || {
                            let p = theme.get().palette();
                            if hover_open.get() {
                                p.graphite_base
                            } else {
                                p.graphite_mute
                            }
                        }),
                )
                .child(ticks_col)
                .child(
                    text(move || total.get().to_string())
                        .text_size(px(10.5))
                        .text_color(move || theme.get().palette().graphite_mute),
                );
            let card_view = when(
                move || hover_open.get(),
                move || {
                    let p = theme.get().palette();
                    let hover_bg = p.scrubber_search_btn_hover_bg;
                    let active_bg = p.scrubber_lens_active_bg;
                    dynamic(move || {
                        let rows = turns.get();
                        if rows.is_empty() {
                            return view();
                        }
                        let cur_focus = focus.get().min(rows.len() - 1);
                        let window = lens_window(rows.len(), cur_focus);
                        let mut card = crate::ui::surface_effects::popover(
                            theme,
                            crate::ui::surface_effects::Panel::Search,
                        )
                        .test_id("scrubber-lens-popover")
                        .pointer_events(PointerEvents::Auto)
                        .w(px(376.0))
                        .p(px(8.0))
                        .flex_col()
                        .gap(px(2.0))
                        .on_mouse_up(move |_: &nsh_core::MouseEvent| {
                            mark_inside_press();
                        })
                        .on_mouse_enter(move |_: &nsh_core::MouseEvent| {
                            lens.enter();
                        })
                        .on_mouse_leave(move |_: &nsh_core::MouseEvent| lens.leave());
                        for (turn_idx, dist) in window {
                            let Some(entry) = rows.get(turn_idx) else {
                                continue;
                            };
                            let op = lens_row_opacity(dist);
                            let is_active = dist == 0;
                            let target = entry.key.clone();
                            let mut row = crate::ui::controls::PeerSelectableRow::new(
                                theme,
                                crate::ui::controls::RowSurface::Paper,
                                entry.summary.clone(),
                            )
                            .selected(is_active)
                            .radius(RADIUS_ROW)
                            .on_press(move || {
                                jump_to_turn(&target, true);
                                lens.dismiss();
                            })
                            .build()
                            .px(px(if is_active { 12.0 } else { 11.0 }))
                            .py(px(match dist {
                                0 => 9.0,
                                1 => 6.0,
                                2 => 5.0,
                                _ => 4.0,
                            }))
                            .flex_row()
                            .items_start()
                            .gap(px(8.0))
                            .test_id(&format!("scrubber-row-{}", entry.ordinal));
                            if is_active {
                                row = row.bg(active_bg).my(px(2.0));
                            } else {
                                row = row.hover(move |s| s.bg(hover_bg));
                            }
                            let mut summary_row = view()
                                .flex_1()
                                .min_w_0()
                                .flex_row()
                                .items_center()
                                .gap(px(5.0));
                            if entry.has_image {
                                summary_row = summary_row.child(peer_icon(
                                    PeerIconName::Image,
                                    13.0,
                                    p.graphite_soft.opacity(op),
                                ));
                            }
                            let summary_text = text(entry.summary.clone())
                                .text_size(px(match dist {
                                    0 => 13.0,
                                    1 => 12.5,
                                    2 => 12.2,
                                    _ => 12.0,
                                }))
                                .font_weight(if is_active {
                                    FontWeight::MEDIUM
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(p.graphite_base.opacity(op));
                            let summary_text = if is_active {
                                summary_text
                            } else {
                                summary_text.truncate()
                            };
                            summary_row = summary_row.child(summary_text.flex_1().min_w_0());

                            row = row
                                .child(
                                    view().w(px(20.0)).pt(px(2.0)).flex_shrink_0().child(
                                        text(format!("{}", entry.ordinal))
                                            .text_size(px(FONT_SIZE_MICRO))
                                            .font_weight(if is_active {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .text_color(p.graphite_soft.opacity(op)),
                                    ),
                                )
                                .child(summary_row)
                                .when(!entry.timestamp_label.is_empty(), |v| {
                                    v.child(
                                        view().flex_shrink_0().pt(px(2.0)).child(
                                            text(entry.timestamp_label.clone())
                                                .text_size(px(FONT_SIZE_META - 1.0))
                                                .text_color(p.graphite_soft.opacity(op)),
                                        ),
                                    )
                                });
                            card = card.child(row);
                        }
                        card
                    })
                    .into_element()
                },
            );

            rail_anchor
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .pointer_events(PointerEvents::BoxNone)
                        .child(card_view)
                        .child(rail),
                )
                .into_element()
        },
    );

    view()
        .absolute()
        .top(px(0.0))
        .right(px(0.0))
        .bottom(px(0.0))
        .left(px(0.0))
        .pointer_events(PointerEvents::BoxNone)
        .child(outside_backdrop)
        .child(search_pill)
        .child(rail_and_lens)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(id: &str, role: ConversationRole, content: &str, ts: &str) -> ConversationMessage {
        ConversationMessage {
            id: id.into(),
            role,
            content: content.into(),
            timestamp_label: ts.into(),
            ..Default::default()
        }
    }

    #[test]
    fn short_conversation_stays_hidden() {
        let msgs = vec![
            msg("u1", ConversationRole::User, "第一轮", "10:00"),
            msg("a1", ConversationRole::Assistant, "回复1", "10:00"),
            msg("u2", ConversationRole::User, "第二轮", "10:01"),
            msg("u3", ConversationRole::User, "第三轮", "10:02"),
        ];
        let turns = build_turn_index(&msgs);
        assert_eq!(turns.len(), 3);
        assert!(!should_show_scrubber(turns.len()));
    }

    #[test]
    fn filters_noise_and_marks_images_without_emoji() {
        let msgs = vec![
            msg(
                "n1",
                ConversationRole::User,
                "[Your SOUL.md was updated; ...]",
                "10:00",
            ),
            msg(
                "n2",
                ConversationRole::User,
                "──── From: ORCA:ITEMS ────",
                "10:01",
            ),
            msg(
                "n3",
                ConversationRole::User,
                "<SYSTEM_MESSAGE>hi</SYSTEM_MESSAGE>",
                "10:02",
            ),
            msg(
                "u1",
                ConversationRole::User,
                "[Image #1] 这个空白是什么？",
                "10:03",
            ),
            msg(
                "u2",
                ConversationRole::User,
                "检查 Frost 主题对比度",
                "10:04",
            ),
            msg("u3", ConversationRole::User, "补齐测试", "10:05"),
            msg("u4", ConversationRole::User, "打包签名", "10:06"),
        ];
        let turns = build_turn_index(&msgs);
        assert_eq!(turns.len(), 4);
        assert!(should_show_scrubber(turns.len()));
        assert!(turns[0].has_image);
        assert_eq!(turns[0].summary, "这个空白是什么？");
        assert_eq!(turns[0].ordinal, 1);
        assert_eq!(turns[0].timestamp_label, "10:03");
        assert_eq!(turns[0].message_index, 3);
    }

    #[test]
    fn long_conversation_sliding_tick_window_and_lens_tiers() {
        let mut msgs = Vec::new();
        for i in 0..28 {
            msgs.push(msg(
                &format!("u-{i}"),
                ConversationRole::User,
                &format!("第 {i} 轮讨论 Frost 导航尺"),
                "12:00",
            ));
        }
        let turns = build_turn_index(&msgs);
        assert_eq!(turns.len(), 28);
        let matched = HashSet::from([2_usize, 14_usize]);
        let ticks = tick_window(turns.len(), 14, &matched, MAX_VISIBLE_TICKS);
        assert_eq!(ticks.len(), 19);
        assert_eq!(ticks.first().unwrap().1, TickTier::Edge2);
        assert_eq!(ticks[1].1, TickTier::Edge1);
        assert_eq!(ticks.last().unwrap().1, TickTier::Edge2);
        assert!(
            ticks
                .iter()
                .any(|(i, t)| *i == 14 && *t == TickTier::Active)
        );
        assert!(ticks.iter().any(|(i, t)| *i == 13 && *t == TickTier::Near1));
        assert!(ticks.iter().any(|(i, t)| *i == 12 && *t == TickTier::Near2));

        let lens = lens_window(turns.len(), 14);
        assert_eq!(lens.len(), 7);
        assert_eq!(lens[3], (14, 0));
        assert_eq!(lens_row_opacity(0), 1.0);
        assert_eq!(lens_row_opacity(1), 0.82);
        assert_eq!(lens_row_opacity(2), 0.64);
        assert_eq!(lens_row_opacity(3), 0.46);
        // Right gutter keeps >= 12pt breathing room left of the scrubber rail.
        const {
            assert!(SCRUBBER_CONTENT_RIGHT_INSET - (RAIL_RIGHT_INSET + RAIL_WIDTH) >= 12.0);
        }
    }

    #[test]
    fn search_matches_and_cycles_wrap_cleanly() {
        let msgs = vec![
            msg("u1", ConversationRole::User, "开始排查", "10:00"),
            msg(
                "a1",
                ConversationRole::Assistant,
                "Frost v2 已对齐",
                "10:00",
            ),
            msg("u2", ConversationRole::User, "继续检查 frost 动画", "10:01"),
            msg("a2", ConversationRole::Assistant, "无异常", "10:01"),
        ];
        let turns = build_turn_index(&msgs);
        let hits = search_matches(&msgs, "FROST", &turns);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].message_id, "a1");
        assert_eq!(hits[0].turn_index, Some(0));
        assert_eq!(hits[1].message_id, "u2");
        assert_eq!(hits[1].turn_index, Some(1));
        assert_eq!(cycle_match(None, 2, true), Some(0));
        assert_eq!(cycle_match(Some(0), 2, false), Some(1));
        assert_eq!(cycle_match(Some(1), 2, true), Some(0));
        assert_eq!(cycle_match(None, 0, true), None);
    }
}

#[cfg(test)]
mod interaction;
