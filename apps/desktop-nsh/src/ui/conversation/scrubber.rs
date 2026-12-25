//! Right-edge conversation scrubber rail, floating 7-row frosted preview lens,
//! and inline conversation search pill (Item #719 · Frost v2).
//!
//! Strictly event-driven (zero background timers), hidden on short conversations
//! (< 4 clean user turns), and uses monochrome SVG icons exclusively.

#![forbid(unsafe_code)]

use std::{cell::RefCell, collections::HashSet, rc::Rc, time::Duration};

use nsh_core::{
    PointerEvents,
    element::{Spawned, View, input, timer},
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

/// Shared shell-level handle to the active scrubber preview lens state so
/// `Escape` and clicks outside the center column (sidebar / right panel / header)
/// dismiss the lens on Frame-0.
#[derive(Clone, Copy)]
pub(crate) struct ScrubberLensState {
    pub open: Signal<bool>,
    pub inside_press: Signal<bool>,
}

impl ScrubberLensState {
    pub fn new() -> Self {
        Self {
            open: signal(false),
            inside_press: signal(false),
        }
    }
}

pub(crate) fn has_scrubber_turns(messages: &History<ConversationMessage>) -> bool {
    let mut count = 0_usize;
    for msg in messages.iter() {
        if msg.role != ConversationRole::User || is_noise_user_message(&msg.content) {
            continue;
        }
        let has_att_img = msg
            .attachments
            .iter()
            .any(|a| a.kind == AttachmentKind::Image);
        let (has_image, summary) = extract_image_and_summary(&msg.content, has_att_img);
        if summary.is_empty() && !has_image {
            continue;
        }
        count += 1;
        if count >= MIN_TURNS_TO_SHOW {
            return true;
        }
    }
    false
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TurnEntry {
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
    let mut out = Vec::new();
    for (message_index, msg) in messages.iter().enumerate() {
        if msg.role != ConversationRole::User {
            continue;
        }
        if is_noise_user_message(&msg.content) {
            continue;
        }
        let has_att_img = msg
            .attachments
            .iter()
            .any(|a| a.kind == AttachmentKind::Image);
        let (has_image, summary) = extract_image_and_summary(&msg.content, has_att_img);
        if summary.is_empty() && !has_image {
            continue;
        }
        let summary = if summary.is_empty() && has_image {
            "图片".to_owned()
        } else {
            summary
        };
        out.push(TurnEntry {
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
    let start = if total <= visible {
        0
    } else {
        let half = visible / 2;
        focus.saturating_sub(half).min(total - visible)
    };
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
    let start = focus.saturating_sub(LENS_RADIUS);
    let end = (focus + LENS_RADIUS + 1).min(total);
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
        if msg.role != ConversationRole::User || is_noise_user_message(&msg.content) {
            continue;
        }
        let has_att_img = msg
            .attachments
            .iter()
            .any(|a| a.kind == AttachmentKind::Image);
        let (has_image, summary) = extract_image_and_summary(&msg.content, has_att_img);
        if summary.is_empty() && !has_image {
            continue;
        }
        let summary = if summary.is_empty() && has_image {
            "图片".to_owned()
        } else {
            summary
        };
        out.push(TurnEntry {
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
        if msg.content.to_lowercase().contains(&needle) {
            let turn_index = turns.iter().rposition(|t| t.message_index <= message_index);
            hits.push(SearchHit {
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
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for (message_index, msg) in messages.iter().enumerate() {
        if msg.content.to_lowercase().contains(&needle) {
            let turn_index = turns.iter().rposition(|t| t.message_index <= message_index);
            hits.push(SearchHit {
                message_index,
                message_id: msg.id.clone(),
                turn_index,
            });
        }
    }
    hits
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

    // O(1) incremental turn-index key: skips scanning history when assistant tokens
    // stream in place (hist length unchanged and tail message is unchanged Assistant).
    let turn_cache = std::rc::Rc::new(std::cell::RefCell::new(
        None::<(usize, String, String, (usize, usize, String, String))>,
    ));
    let scrubber_rebuilds = std::rc::Rc::new(std::cell::Cell::new(0u64));
    let rebuild_counter = std::rc::Rc::clone(&scrubber_rebuilds);
    let turn_key = computed(move || {
        messages.with(|hist| {
            let len = hist.len();
            let first_msg_id = hist.get(0).map(|m| m.id.as_str()).unwrap_or("");
            let last_msg = hist.last();
            let last_msg_id = last_msg.map(|m| m.id.as_str()).unwrap_or("");
            let last_is_assistant = last_msg.is_some_and(|m| m.role != ConversationRole::User);
            if last_is_assistant
                && let Some((clen, cfirst, clast, key)) = turn_cache.borrow().as_ref()
                && *clen == len
                && cfirst == first_msg_id
                && clast == last_msg_id
            {
                return key.clone();
            }
            let mut count = 0usize;
            let mut last_user_id = String::new();
            let mut first_user_id = String::new();
            for m in hist.iter() {
                if m.role == ConversationRole::User {
                    if first_user_id.is_empty() {
                        first_user_id.clone_from(&m.id);
                    }
                    last_user_id.clone_from(&m.id);
                    count += 1;
                }
            }
            let key = (len, count, first_user_id, last_user_id);
            *turn_cache.borrow_mut() = Some((
                len,
                first_msg_id.to_owned(),
                last_msg_id.to_owned(),
                key.clone(),
            ));
            key
        })
    });
    let turns = computed(move || {
        let _ = turn_key.get();
        rebuild_counter.set(rebuild_counter.get() + 1);
        messages.with_untracked(|hist| build_turn_index_iter(hist.iter()))
    });
    let focus = signal(if capture_lens { 13_usize } else { usize::MAX });
    let shell_lens = use_context::<ScrubberLensState>();
    let hover_open = shell_lens.map_or_else(|| signal(capture_lens), |s| s.open);
    if capture_lens {
        hover_open.set(true);
    } else if shell_lens.is_some() {
        hover_open.set(false);
    }
    let rail_hovered = signal(false);
    let lens_hovered = signal(false);
    let open_timer: Rc<RefCell<Option<Spawned<()>>>> = Rc::new(RefCell::new(None));
    let close_timer: Rc<RefCell<Option<Spawned<()>>>> = Rc::new(RefCell::new(None));
    {
        let ot = Rc::clone(&open_timer);
        let ct = Rc::clone(&close_timer);
        cleanup(move || {
            if let Some(t) = ot.borrow_mut().take() {
                t.cancel();
            }
            if let Some(t) = ct.borrow_mut().take() {
                t.cancel();
            }
            if !capture_lens {
                let _ = hover_open.try_set(false);
            }
        });
    }

    let dismiss_lens_now: Rc<dyn Fn()> = {
        let ot = Rc::clone(&open_timer);
        let ct = Rc::clone(&close_timer);
        Rc::new(move || {
            if let Some(t) = ot.borrow_mut().take() {
                t.cancel();
            }
            if let Some(t) = ct.borrow_mut().take() {
                t.cancel();
            }
            rail_hovered.set(false);
            lens_hovered.set(false);
            if !capture_lens {
                hover_open.set(false);
            }
        })
    };

    let schedule_hover_open: Rc<dyn Fn()> = {
        let ot = Rc::clone(&open_timer);
        let ct = Rc::clone(&close_timer);
        Rc::new(move || {
            if capture_lens {
                return;
            }
            if let Some(t) = ct.borrow_mut().take() {
                t.cancel();
            }
            if hover_open.get_untracked() {
                return;
            }
            if let Some(t) = ot.borrow_mut().take() {
                t.cancel();
            }
            let slot = Rc::clone(&ot);
            let task = spawn(async move {
                timer(Duration::from_millis(SCRUBBER_HOVER_DWELL_MS)).await;
                if rail_hovered.get_untracked() || lens_hovered.get_untracked() {
                    let _ = hover_open.try_set(true);
                }
                let _ = slot.borrow_mut().take();
            });
            *ot.borrow_mut() = Some(task);
        })
    };

    let schedule_hover_close: Rc<dyn Fn()> = {
        let ot = Rc::clone(&open_timer);
        let ct = Rc::clone(&close_timer);
        Rc::new(move || {
            if capture_lens {
                return;
            }
            if let Some(t) = ot.borrow_mut().take() {
                t.cancel();
            }
            if let Some(t) = ct.borrow_mut().take() {
                t.cancel();
            }
            let slot = Rc::clone(&ct);
            let task = spawn(async move {
                timer(Duration::from_millis(SCRUBBER_CLOSE_GRACE_MS)).await;
                if !rail_hovered.get_untracked() && !lens_hovered.get_untracked() {
                    let _ = hover_open.try_set(false);
                }
                let _ = slot.borrow_mut().take();
            });
            *ct.borrow_mut() = Some(task);
        })
    };

    let mark_inside_press = move || {
        if let Some(state) = shell_lens {
            state.inside_press.set(true);
        }
    };

    let query = signal(if capture_search {
        "Frost".to_owned()
    } else {
        String::new()
    });
    let active_hit = signal(if capture_search { Some(0_usize) } else { None });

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

    let dismiss_on_jump = Rc::clone(&dismiss_lens_now);
    let jump_to_turn: Rc<dyn Fn(usize)> = Rc::new(move |turn_idx: usize| {
        let target = turns.with_untracked(|list| list.get(turn_idx).cloned());
        if let Some(entry) = target
            && let Ok(idx_u32) = u32::try_from(entry.message_index)
        {
            focus.set(turn_idx);
            list_ref.scroll_to_index(idx_u32, percentage(0.35), px(0.0), true);
            highlighted_id.set(Some(entry.message_id));
            dismiss_on_jump();
        }
    });

    let jump_to_hit = move |hit_idx: usize| {
        let target = hits.with_untracked(|list| list.get(hit_idx).cloned());
        if let Some(hit) = target
            && let Ok(idx_u32) = u32::try_from(hit.message_index)
        {
            active_hit.set(Some(hit_idx));
            if let Some(ti) = hit.turn_index {
                focus.set(ti);
            }
            list_ref.scroll_to_index(idx_u32, percentage(0.35), px(0.0), true);
            highlighted_id.set(Some(hit.message_id));
        }
    };

    let step_hit = move |forward: bool| {
        let len = hits.with_untracked(|h| h.len());
        if let Some(next) = cycle_match(active_hit.get_untracked(), len, forward) {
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
                    let cur = active_hit.get().filter(|i| *i < len).map_or(0, |i| i + 1);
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
    let dismiss_backdrop_cb = Rc::clone(&dismiss_lens_now);
    let outside_backdrop = when(
        move || hover_open.get() && !capture_lens,
        move || {
            let dismiss = Rc::clone(&dismiss_backdrop_cb);
            crate::ui::controls::PeerOverlayBackdrop::transparent(move || dismiss())
                .build()
                .test_id("scrubber-outside-backdrop")
                .into_element()
        },
    );

    // Right-edge scrubber rail + attached 7-row hover preview lens:
    // Outer positioning column is strictly `PointerEvents::BoxNone` with ZERO mouse
    // listeners so empty space above/below the compact pill passes 100% through.
    let open_for_rail = Rc::clone(&schedule_hover_open);
    let close_for_rail = Rc::clone(&schedule_hover_close);
    let jump_for_rail = Rc::clone(&jump_to_turn);
    let dismiss_for_search = Rc::clone(&dismiss_lens_now);
    let open_for_lens = Rc::clone(&open_timer);
    let close_for_lens_cancel = Rc::clone(&close_timer);
    let close_for_lens = Rc::clone(&schedule_hover_close);
    let jump_for_lens = Rc::clone(&jump_to_turn);
    let rail_and_lens = when(
        move || turns.with(|t| should_show_scrubber(t.len())),
        move || {
            let rail_anchor = view()
                .absolute()
                .top(px(56.0))
                .bottom(px(24.0))
                .right(px(RAIL_RIGHT_INSET))
                .justify_center()
                .items_end()
                .pointer_events(PointerEvents::BoxNone);

            let open_r = Rc::clone(&open_for_rail);
            let close_r = Rc::clone(&close_for_rail);
            let jump_r = Rc::clone(&jump_for_rail);
            let dismiss_s = Rc::clone(&dismiss_for_search);
            let rail = dynamic(move || {
                let t = theme.get();
                let p = t.palette();
                let open = hover_open.get();
                let s_open = search_open.get();
                let total = turns.with(|list| list.len());
                if total == 0 {
                    return view();
                }
                let cur_focus = focus.get().min(total - 1);
                let matched = matched_turns.get();
                let ticks = tick_window(total, cur_focus, &matched, MAX_VISIBLE_TICKS);
                let _hover_bg = p.scrubber_search_btn_hover_bg;
                let rail_bg = if open {
                    p.scrubber_rail_hover_bg
                } else {
                    p.paper_raised.opacity(0.0)
                };
                let match_color = p.dot_color(StatusTone::Running);
                let active_color = if t.is_dark() {
                    nsh_core::color::hsla(0.0, 0.0, 1.0, 1.0)
                } else {
                    p.graphite_base
                };

                let mut ticks_col = view()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .py(px(2.0));
                for (turn_idx, tier) in ticks {
                    let (w, h, op) = tick_metrics(tier);
                    let color = match tier {
                        TickTier::Active => active_color,
                        TickTier::Matched => match_color,
                        TickTier::Near1 | TickTier::Near2 => p.graphite_soft,
                        _ => p.graphite_mute,
                    };
                    let jump_tick = Rc::clone(&jump_r);
                    let open_tick = Rc::clone(&open_r);
                    ticks_col = ticks_col.child(
                        crate::ui::controls::peer_pressable(
                            theme,
                            format!("{}", turn_idx + 1),
                            move || {
                                mark_inside_press();
                                jump_tick(turn_idx);
                            },
                        )
                        .w(px(26.0))
                        .h(px(11.0))
                        .rounded(px(RADIUS_DETAIL))
                        .items_center()
                        .justify_center()
                        .on_mouse_enter(move |_: &nsh_core::MouseEvent| {
                            focus.set(turn_idx);
                            rail_hovered.set(true);
                            open_tick();
                        })
                        .child(
                            view()
                                .w(px(w))
                                .h(px(h))
                                .rounded(px(RADIUS_PILL))
                                .bg(color.opacity(op)),
                        ),
                    );
                }

                let open_pill = Rc::clone(&open_r);
                let close_pill = Rc::clone(&close_r);
                let dismiss_on_search = Rc::clone(&dismiss_s);
                view()
                    .test_id("scrubber-rail-pill")
                    .pointer_events(PointerEvents::Auto)
                    .w(px(RAIL_WIDTH))
                    .py(px(8.0))
                    .px(px(3.0))
                    .rounded(px(RADIUS_INSET))
                    .border_curve(CURVE)
                    .bg(rail_bg)
                    .flex_col()
                    .items_center()
                    .gap(px(8.0))
                    .on_mouse_up(move |_: &nsh_core::MouseEvent| {
                        mark_inside_press();
                    })
                    .on_mouse_enter(move |_: &nsh_core::MouseEvent| {
                        rail_hovered.set(true);
                        open_pill();
                    })
                    .on_mouse_leave(move |_: &nsh_core::MouseEvent| {
                        rail_hovered.set(false);
                        close_pill();
                    })
                    .child(crate::ui::controls::icon_button(
                        theme,
                        PeerIconName::Search,
                        14.0,
                        26.0,
                        if strings.locale.is_zh() {
                            "搜索当前对话"
                        } else {
                            "Search conversation"
                        },
                        move || s_open,
                        move || {
                            mark_inside_press();
                            let next = !search_open.get_untracked();
                            search_open.set(next);
                            if next {
                                dismiss_on_search();
                            } else {
                                query.set(String::new());
                                active_hit.set(None);
                            }
                        },
                    ))
                    .child(
                        text(format!("{}", cur_focus + 1))
                            .text_size(px(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if open {
                                p.graphite_base
                            } else {
                                p.graphite_mute
                            }),
                    )
                    .child(ticks_col)
                    .child(
                        text(format!("{total}"))
                            .text_size(px(10.5))
                            .text_color(p.graphite_mute),
                    )
            });

            let ot_lens = Rc::clone(&open_for_lens);
            let ct_lens = Rc::clone(&close_for_lens_cancel);
            let close_l = Rc::clone(&close_for_lens);
            let jump_l = Rc::clone(&jump_for_lens);
            let lens = when(
                move || hover_open.get(),
                move || {
                    let t = theme.get();
                    let p = t.palette();
                    let hover_bg = p.scrubber_search_btn_hover_bg;
                    let active_bg = p.scrubber_lens_active_bg;
                    let ot_l = Rc::clone(&ot_lens);
                    let ct_l = Rc::clone(&ct_lens);
                    let cl_l = Rc::clone(&close_l);
                    let jp_l = Rc::clone(&jump_l);
                    dynamic(move || {
                        let rows = turns.get();
                        if rows.is_empty() {
                            return view();
                        }
                        let cur_focus = focus.get().min(rows.len() - 1);
                        let window = lens_window(rows.len(), cur_focus);
                        let ot_card = Rc::clone(&ot_l);
                        let ct_card = Rc::clone(&ct_l);
                        let cl_card = Rc::clone(&cl_l);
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
                            lens_hovered.set(true);
                            if let Some(t) = ot_card.borrow_mut().take() {
                                t.cancel();
                            }
                            if let Some(t) = ct_card.borrow_mut().take() {
                                t.cancel();
                            }
                        })
                        .on_mouse_leave(move |_: &nsh_core::MouseEvent| {
                            lens_hovered.set(false);
                            cl_card();
                        });
                        for (turn_idx, dist) in window {
                            let Some(entry) = rows.get(turn_idx) else {
                                continue;
                            };
                            let op = lens_row_opacity(dist);
                            let is_active = dist == 0;
                            let jump_row = Rc::clone(&jp_l);
                            let mut row = crate::ui::controls::PeerSelectableRow::new(
                                theme,
                                crate::ui::controls::RowSurface::Paper,
                                entry.summary.clone(),
                            )
                            .selected(is_active)
                            .radius(RADIUS_ROW)
                            .on_press(move || {
                                mark_inside_press();
                                jump_row(turn_idx);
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
                            .on_mouse_enter(
                                move |_: &nsh_core::MouseEvent| {
                                    focus.set(turn_idx);
                                },
                            );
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
                        .child(lens)
                        .child(rail),
                )
                .into_element()
        },
    );

    let dismiss_key = Rc::clone(&dismiss_lens_now);
    view()
        .absolute()
        .top(px(0.0))
        .right(px(0.0))
        .bottom(px(0.0))
        .left(px(0.0))
        .pointer_events(PointerEvents::BoxNone)
        .on_key_down(move |ev: &KeyEvent| {
            if ev.key.as_str() == "Escape" && hover_open.get_untracked() {
                dismiss_key();
            }
        })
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

    #[test]
    fn r45f_timeline_scrubber_strict_pill_hitbox_and_outside_click_dismiss() {
        #[component]
        fn ScrubberHarness() -> impl IntoElement {
            let theme = signal(FrostTheme::Paper);
            let strings = UiStrings::for_locale(crate::ui::i18n::Locale::ZhCn);
            let mut rows = Vec::new();
            for i in 1..=22 {
                rows.push(msg(
                    &format!("u-{i}"),
                    ConversationRole::User,
                    &format!("第 {i} 轮：排查消息时间轴悬浮与点击关闭"),
                    "16:20",
                ));
                rows.push(msg(
                    &format!("a-{i}"),
                    ConversationRole::Assistant,
                    &format!("回复 {i}"),
                    "16:20",
                ));
            }
            let messages: Signal<History<ConversationMessage>> = signal(rows.into());
            let list_ref = nsh_core::element::element_ref();
            let highlighted = signal(None::<String>);
            let search_open = signal(false);
            let lens_state = ScrubberLensState::new();
            provide_context(lens_state);

            // Background probes positioned in the SAME right column (right=8, w=34)
            // strictly ABOVE (top=70) and BELOW (bottom=40) the vertically-centered compact pill,
            // plus a blank canvas probe on the left side.
            view()
                .w_full()
                .h_full()
                .relative()
                .on_key_down(move |ev: &KeyEvent| {
                    if ev.key.as_str() == "Escape" && lens_state.open.get_untracked() {
                        lens_state.open.set(false);
                    }
                })
                .child(view().test_id("blank-chat-canvas").absolute().inset_0())
                .child(
                    view()
                        .test_id("scrubber-col-empty-above")
                        .absolute()
                        .top(px(70.0))
                        .right(px(RAIL_RIGHT_INSET))
                        .w(px(RAIL_WIDTH))
                        .h(px(28.0)),
                )
                .child(
                    view()
                        .test_id("scrubber-col-empty-below")
                        .absolute()
                        .bottom(px(40.0))
                        .right(px(RAIL_RIGHT_INSET))
                        .w(px(RAIL_WIDTH))
                        .h(px(28.0)),
                )
                .child(scrubber_overlay(
                    theme,
                    strings,
                    messages,
                    list_ref,
                    highlighted,
                    search_open,
                ))
        }

        let mut cfg =
            nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<ScrubberHarness>());
        cfg.environment.os = nsh_core::platform::Os::MacOs;
        cfg.environment.os_version = (26, 0);
        cfg.viewport = nsh_core::geometry::size(px(1100.0), px(820.0));
        cfg.clock = nsh_engine::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let mut app = nsh_testing::Headless::start(cfg).unwrap();
        app.set_viewport(nsh_core::geometry::size(px(1100.0), px(820.0)))
            .unwrap();
        app.wait_for("id:scrubber-rail-pill").unwrap();

        // 1. Assert compact pill geometry (never full-height column!).
        let pill_bounds = app
            .screen()
            .layout_nodes()
            .into_iter()
            .find(|n| n.test_id.as_deref() == Some("scrubber-rail-pill"))
            .expect("compact scrubber pill must exist")
            .bounds;
        assert!(
            pill_bounds.size.height.0 < 820.0 * 0.65,
            "scrubber pill must be compact fit-content, got height={}",
            pill_bounds.size.height.0
        );
        // Verify our empty-above & empty-below column probes sit strictly outside pill vertical span!
        let above_bounds = app
            .screen()
            .layout_nodes()
            .into_iter()
            .find(|n| n.test_id.as_deref() == Some("scrubber-col-empty-above"))
            .unwrap()
            .bounds;
        let below_bounds = app
            .screen()
            .layout_nodes()
            .into_iter()
            .find(|n| n.test_id.as_deref() == Some("scrubber-col-empty-below"))
            .unwrap()
            .bounds;
        assert!(
            above_bounds.origin.y.0 + above_bounds.size.height.0 + 30.0 <= pill_bounds.origin.y.0,
            "above probe must be >= 30pt above pill top"
        );
        assert!(
            below_bounds.origin.y.0 >= pill_bounds.origin.y.0 + pill_bounds.size.height.0 + 30.0,
            "below probe must be >= 30pt below pill bottom"
        );

        // 2. Hover empty column space above AND below the pill past dwell time -> lens MUST NOT open!
        app.hover("id:scrubber-col-empty-above").unwrap();
        app.wait(Duration::from_millis(SCRUBBER_HOVER_DWELL_MS + 120))
            .unwrap();
        assert!(
            !app.shows("id:scrubber-lens-popover"),
            "hovering empty space above the scrubber pill must NOT open the preview lens"
        );
        app.hover("id:scrubber-col-empty-below").unwrap();
        app.wait(Duration::from_millis(SCRUBBER_HOVER_DWELL_MS + 120))
            .unwrap();
        assert!(
            !app.shows("id:scrubber-lens-popover"),
            "hovering empty space below the scrubber pill must NOT open the preview lens"
        );

        // 3. Hover the compact pill itself: stays closed during quick sweep (< dwell), opens after dwell!
        app.hover("id:scrubber-rail-pill").unwrap();
        app.wait(Duration::from_millis(50)).unwrap();
        assert!(
            !app.shows("id:scrubber-lens-popover"),
            "fast horizontal sweep (< 140ms dwell) must NOT flash open the preview lens"
        );
        app.wait(Duration::from_millis(SCRUBBER_HOVER_DWELL_MS))
            .unwrap();
        app.wait_for("id:scrubber-lens-popover").unwrap();

        let lens_bounds = app
            .screen()
            .layout_nodes()
            .into_iter()
            .find(|n| n.test_id.as_deref() == Some("scrubber-lens-popover"))
            .expect("preview lens must be visible")
            .bounds;
        assert!(lens_bounds.origin.x.0 > 200.0);

        // 4. Click outside blank area strictly outside both pill_bounds and lens_bounds -> Frame-0 dismiss!
        app.press_at(
            "id:scrubber-outside-backdrop",
            nsh_core::geometry::point(px(120.0), px(200.0)),
        )
        .unwrap();
        assert!(
            !app.shows("id:scrubber-lens-popover"),
            "clicking outside blank area must immediately dismiss the preview lens"
        );

        // 5. Re-open by hovering pill, then press Escape -> Frame-0 dismiss!
        app.hover("id:blank-chat-canvas").unwrap();
        app.wait(Duration::from_millis(SCRUBBER_CLOSE_GRACE_MS + 30))
            .unwrap();
        app.hover("id:scrubber-rail-pill").unwrap();
        app.wait(Duration::from_millis(SCRUBBER_HOVER_DWELL_MS + 60))
            .unwrap();
        app.wait_for("id:scrubber-lens-popover").unwrap();
        app.press_key("Escape").unwrap();
        assert!(
            !app.shows("id:scrubber-lens-popover"),
            "pressing Escape must immediately dismiss the preview lens"
        );
    }
}
