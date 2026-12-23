//! Right-edge conversation scrubber rail, floating 7-row frosted preview lens,
//! and inline conversation search pill (Item #719 · Frost v2).
//!
//! Strictly event-driven (zero background timers), hidden on short conversations
//! (< 4 clean user turns), and uses monochrome SVG icons exclusively.

#![forbid(unsafe_code)]

use std::collections::HashSet;

use nsh_core::{
    element::{View, input},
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
            CURVE, FONT_SIZE_META, FONT_SIZE_MICRO, FrostTheme, RADIUS_PILL, RADIUS_ROW,
            StatusTone, floating_overlay_shadow,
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

#[derive(Clone, Copy)]
pub(crate) struct ScrubberVisible(pub Memo<bool>);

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
        && std::env::var("PEER_NSH_CAPTURE_SUITE").as_deref() == Ok("r41-scrubber-lens-hover");
    let capture_search = crate::ui::surface_effects::capture()
        && std::env::var("PEER_NSH_CAPTURE_SUITE").as_deref() == Ok("r41-scrubber-search-active");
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
    let hover_open = signal(capture_lens);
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

    let jump_to_turn = move |turn_idx: usize| {
        let target = turns.with_untracked(|list| list.get(turn_idx).cloned());
        if let Some(entry) = target
            && let Ok(idx_u32) = u32::try_from(entry.message_index)
        {
            focus.set(turn_idx);
            list_ref.scroll_to_index(idx_u32, percentage(0.35), px(0.0), true);
            highlighted_id.set(Some(entry.message_id));
            if !capture_lens {
                hover_open.set(false);
            }
        }
    };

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
            let p = t.palette();
            let zh = strings.locale.is_zh();
            let hover_bg = p.scrubber_search_btn_hover_bg;
            view()
                .absolute()
                .top(px(58.0))
                .right(px(48.0))
                .w(px(300.0))
                .h(px(36.0))
                .rounded(px(11.0))
                .border_curve(CURVE)
                .bg(p.scrubber_surface_bg)
                .border_1()
                .border_color(p.scrubber_surface_border)
                .style_with(move |s| s.shadow(floating_overlay_shadow(t)))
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
                .child(
                    view()
                        .w(px(24.0))
                        .h(px(24.0))
                        .rounded(px(7.0))
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .label(if zh { "上一处" } else { "Previous match" })
                        .on_press(move || step_hit(false))
                        .child(peer_icon(PeerIconName::ChevronUp, 13.0, p.graphite_soft)),
                )
                .child(
                    view()
                        .w(px(24.0))
                        .h(px(24.0))
                        .rounded(px(7.0))
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .label(if zh { "下一处" } else { "Next match" })
                        .on_press(move || step_hit(true))
                        .child(peer_icon(PeerIconName::ChevronDown, 13.0, p.graphite_soft)),
                )
                .child(
                    view()
                        .w(px(24.0))
                        .h(px(24.0))
                        .rounded(px(7.0))
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .label(if zh { "关闭搜索" } else { "Close search" })
                        .on_press(close_search)
                        .child(peer_icon(PeerIconName::Close, 13.0, p.graphite_soft)),
                )
                .into_element()
        },
    );

    // Right-edge scrubber rail + attached 7-row hover preview lens inside ONE hover
    // wrapper so moving the pointer from the rail into the lens never flickers or
    // needs a background timer.
    let rail_and_lens = when(
        move || turns.with(|t| should_show_scrubber(t.len())),
        move || {
            let hover_zone = view()
                .absolute()
                .top(px(56.0))
                .bottom(px(24.0))
                .right(px(RAIL_RIGHT_INSET))
                .justify_center()
                .items_end()
                .on_mouse_enter(move |_: &nsh_core::MouseEvent| {
                    if !capture_lens {
                        hover_open.set(true);
                    }
                })
                .on_mouse_leave(move |_: &nsh_core::MouseEvent| {
                    if !capture_lens {
                        hover_open.set(false);
                    }
                });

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
                let hover_bg = p.scrubber_search_btn_hover_bg;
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
                    ticks_col = ticks_col.child(
                        view()
                            .w(px(26.0))
                            .h(px(11.0))
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .on_mouse_enter(move |_: &nsh_core::MouseEvent| {
                                focus.set(turn_idx);
                                hover_open.set(true);
                            })
                            .on_press(move || jump_to_turn(turn_idx))
                            .child(
                                view()
                                    .w(px(w))
                                    .h(px(h))
                                    .rounded(px(RADIUS_PILL))
                                    .bg(color.opacity(op)),
                            ),
                    );
                }

                view()
                    .w(px(RAIL_WIDTH))
                    .py(px(8.0))
                    .px(px(3.0))
                    .rounded(px(13.0))
                    .border_curve(CURVE)
                    .bg(rail_bg)
                    .flex_col()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        view()
                            .w(px(26.0))
                            .h(px(26.0))
                            .rounded(px(8.0))
                            .bg(if s_open {
                                p.scrubber_search_btn_active_bg
                            } else {
                                p.control_fill.opacity(0.0)
                            })
                            .hover(move |s| s.bg(hover_bg))
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .label(if strings.locale.is_zh() {
                                "搜索当前对话"
                            } else {
                                "Search conversation"
                            })
                            .on_press(move || {
                                let next = !search_open.get_untracked();
                                search_open.set(next);
                                if !next {
                                    query.set(String::new());
                                    active_hit.set(None);
                                }
                            })
                            .child(peer_icon(
                                PeerIconName::Search,
                                14.0,
                                if s_open {
                                    p.graphite_base
                                } else {
                                    p.graphite_soft
                                },
                            )),
                    )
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

            let lens = when(
                move || hover_open.get(),
                move || {
                    let t = theme.get();
                    let p = t.palette();
                    let hover_bg = p.scrubber_search_btn_hover_bg;
                    let active_bg = p.scrubber_lens_active_bg;
                    dynamic(move || {
                        let rows = turns.get();
                        if rows.is_empty() {
                            return view();
                        }
                        let cur_focus = focus.get().min(rows.len() - 1);
                        let window = lens_window(rows.len(), cur_focus);
                        let mut card = view()
                            .w(px(376.0))
                            .rounded(px(15.0))
                            .border_curve(CURVE)
                            .p(px(8.0))
                            .bg(p.scrubber_lens_bg)
                            .border_1()
                            .border_color(p.scrubber_lens_border)
                            .style_with(move |s| s.shadow(floating_overlay_shadow(t)))
                            .flex_col()
                            .gap(px(2.0));
                        for (turn_idx, dist) in window {
                            let Some(entry) = rows.get(turn_idx) else {
                                continue;
                            };
                            let op = lens_row_opacity(dist);
                            let is_active = dist == 0;
                            let mut row = view()
                                .w_full()
                                .rounded(px(RADIUS_ROW))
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
                                .cursor_pointer()
                                .on_mouse_enter(move |_: &nsh_core::MouseEvent| {
                                    focus.set(turn_idx);
                                })
                                .on_press(move || jump_to_turn(turn_idx));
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

            hover_zone
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(lens)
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
        .pointer_events(nsh_core::PointerEvents::BoxNone)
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
