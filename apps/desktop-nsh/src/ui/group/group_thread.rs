//! Multi-Bot Group Chat thread view (`group_thread.rs`):
//! - Overlapping stacked member cat avatars for the center header;
//! - Virtualized multi-Bot conversation stream distinguishing human messages
//!   and each member Bot's original `bot_avatar_view`, name, coordinator tag,
//!   and `fit-content; max-width: 100%` Markdown/KaTeX/code/Canvas reply bubble;
//! - Group Composer with multiline IME guard, live `@mention` autocomplete
//!   popover (keyboard `Up`/`Down`/`Enter`/`Tab`/`Escape` + mouse click, linked
//!   to [`OverlayAirspaceCoordinator`]), and high-priority Stop (`group.chat.cancel`).

#![forbid(unsafe_code)]

use std::{
    collections::HashMap,
    rc::Rc,
    time::{SystemTime, UNIX_EPOCH},
};

use nsh_core::{
    element::{ListAlignment, View, input},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{
        BotListItem, GroupChatEventItem, GroupChatView, GroupEventAuthorKind, GroupEventKind,
        GroupMentionSpan,
    },
    state::GroupThreadState,
    ui::{
        airspace::{OVERLAY_MENTION_PICKER, OverlayAirspaceCoordinator},
        cat_avatar::{AvatarCornerMarker, bot_avatar_view},
        composer::ime::ImeCompositionGuard,
        controls::neutral_badge,
        conversation::markdown::{
            provide_frost_text_view_theme, rich_markdown_view, sanitize_visible_prose,
        },
        group::mention_picker::{
            extract_mention_query, filter_mention_candidates, insert_mention,
            mention_picker_popover,
        },
        i18n::UiStrings,
        icons::{PeerIconName, peer_icon},
        theme::{
            FONT_SIZE_BODY, FONT_SIZE_META, FONT_SIZE_MICRO, FrostTheme, RADIUS_PANEL, RADIUS_PILL,
            RADIUS_ROW, RADIUS_SHEET,
        },
    },
};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Callback bundle wired from `shell.rs` into [`group_thread_view`].
#[derive(Clone)]
pub struct GroupThreadCallbacks {
    pub on_send_message: Rc<dyn Fn(String, Vec<GroupMentionSpan>)>,
    pub on_stop_turn: Rc<dyn Fn(String)>,
    pub on_load_older: Rc<dyn Fn(Option<String>)>,
    pub on_open_link: Rc<dyn Fn(String)>,
    pub on_expand_canvas: crate::ui::canvas::ExpandCanvas,
}

/// Renders the overlapping stacked member cat avatar cluster for the group chat header.
pub fn stacked_member_avatars(
    theme: Signal<FrostTheme>,
    members: &[&BotListItem],
    custom_avatars: &HashMap<String, String>,
) -> View {
    let p = theme.get().palette();
    let dark = theme.get().is_dark();
    let max_shown = 4usize;

    let mut cluster = view().flex_row().items_center().flex_shrink_0();
    for (idx, bot) in members.iter().take(max_shown).enumerate() {
        let (exec_kind, manifest_id) = bot.effective_runtime();
        let ring_wrap = view()
            .p(px(1.5))
            .rounded(px(9.0))
            .bg(p.paper_sheet)
            .when(idx > 0, |v| v.ml(px(-8.0)))
            .child(bot_avatar_view(
                bot.avatar_spec(),
                custom_avatars.get(&bot.workspace_id).map(String::as_str),
                24.0,
                7.0,
                dark,
                bot.mood(),
                exec_kind,
                manifest_id,
                AvatarCornerMarker::None,
                p.paper_sheet,
                p,
            ));
        cluster = cluster.child(ring_wrap);
    }

    if members.len() > max_shown {
        let extra = members.len() - max_shown;
        cluster = cluster.child(
            view()
                .ml(px(4.0))
                .child(neutral_badge(theme, format!("+{extra}"))),
        );
    }
    cluster
}

/// Renders the complete multi-Bot group conversation stream + `@mention` Composer.
#[allow(clippy::too_many_arguments)]
pub fn group_thread_view(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    group: &GroupChatView,
    thread: &GroupThreadState,
    all_bots: &[BotListItem],
    custom_avatars: &HashMap<String, String>,
    initial_mention_open: bool,
    airspace: OverlayAirspaceCoordinator,
    callbacks: GroupThreadCallbacks,
) -> View {
    provide_frost_text_view_theme(theme);

    let bot_map: HashMap<String, BotListItem> = all_bots
        .iter()
        .map(|b| (b.workspace_id.clone(), b.clone()))
        .collect();
    let member_bots: Vec<BotListItem> = group
        .meta
        .member_bot_ids
        .iter()
        .filter_map(|id| bot_map.get(id).cloned())
        .collect();

    let events_sig = signal(
        thread
            .events
            .iter()
            .filter(|ev| !ev.text.trim().is_empty() || ev.streaming)
            .cloned()
            .collect::<Vec<_>>(),
    );
    let has_older_sig = signal(thread.has_older);
    let initial_draft = if initial_mention_open {
        "@".to_owned()
    } else {
        String::new()
    };
    let draft = signal(initial_draft);
    let mentions_sig = signal(Vec::<GroupMentionSpan>::new());
    let mention_index = signal(0usize);
    let mention_dismissed = signal(false);
    let ime_guard = signal(ImeCompositionGuard::new());
    let list_ref = element_ref();

    let generating = thread.active_turn_id.is_some()
        || !thread.streaming_bot_ids.is_empty()
        || thread.events.iter().any(|e| e.streaming);
    let active_turn_id = thread.active_turn_id.clone().unwrap_or_else(|| {
        thread
            .events
            .iter()
            .rev()
            .find_map(|e| e.turn_id.clone())
            .unwrap_or_default()
    });

    // Keep OverlayAirspaceCoordinator synchronized with the `@mention` popover state.
    effect(move || {
        let cur = draft.get();
        let open = !mention_dismissed.get() && extract_mention_query(&cur).is_some();
        airspace.set_open(OVERLAY_MENTION_PICKER, open);
    });
    cleanup(move || {
        airspace.set_open(OVERLAY_MENTION_PICKER, false);
    });

    let p = theme.get().palette();
    let dark = theme.get().is_dark();
    let coordinator_id = group.meta.coordinator_bot_id.clone();
    let custom_avatars_list = custom_avatars.clone();
    let custom_avatars_picker = custom_avatars.clone();
    let bot_map_list = bot_map.clone();
    let on_open_link = Rc::clone(&callbacks.on_open_link);
    let on_expand_canvas = callbacks.on_expand_canvas.clone();
    let next_before = thread.next_before_cursor.clone();
    let on_load_older = Rc::clone(&callbacks.on_load_older);

    let list_view = list(
        move || events_sig.with(Vec::len),
        move |pos: Position| {
            let idx = pos.index();
            let ev_opt = events_sig.with(|rows| rows.get(idx).cloned());
            let Some(ev) = ev_opt else {
                return view().into_element();
            };
            group_event_row(
                theme,
                strings,
                &ev,
                &bot_map_list,
                coordinator_id.as_deref(),
                &custom_avatars_list,
                airspace,
                Rc::clone(&on_open_link),
                on_expand_canvas.clone(),
            )
            .into_element()
        },
    )
    .key_at(move |idx| {
        events_sig.with(|rows| {
            rows.get(idx)
                .map(|e| format!("gev-{}-{}", e.seq, e.event_id))
                .unwrap_or_else(|| format!("gev-missing-{idx}"))
        })
    })
    .element_ref(&list_ref)
    .flex_1()
    .min_h_0()
    .w_full()
    .estimated_item_size(px(96.0))
    .alignment(ListAlignment::Bottom)
    .follow_end(px(48.0))
    .on_load_more_at_start(move || {
        if has_older_sig.get_untracked() {
            on_load_older(next_before.clone());
        }
    });

    // Multi-Bot streaming footer indicator when one or more member Bots are replying.
    let streaming_bar = if !thread.streaming_bot_ids.is_empty() {
        let mut row = view()
            .w_full()
            .max_w(px(760.0))
            .px(px(4.0))
            .flex_row()
            .items_center()
            .gap(px(8.0));
        for bid in &thread.streaming_bot_ids {
            if let Some(bot) = bot_map.get(bid) {
                let (exec_kind, manifest_id) = bot.effective_runtime();
                row = row.child(bot_avatar_view(
                    bot.avatar_spec(),
                    custom_avatars.get(bid).map(String::as_str),
                    20.0,
                    6.0,
                    dark,
                    bot.mood(),
                    exec_kind,
                    manifest_id,
                    AvatarCornerMarker::None,
                    p.paper_sheet,
                    p,
                ));
            }
        }
        row = row.child(
            text(strings.group_streaming_indicator)
                .text_size(px(FONT_SIZE_MICRO))
                .text_color(p.graphite_soft),
        );
        Some(row)
    } else {
        None
    };

    // Send & stop actions.
    let send_action = {
        let on_send = Rc::clone(&callbacks.on_send_message);
        Rc::new(move || {
            if generating {
                return;
            }
            let text_val = draft.get_untracked();
            if text_val.trim().is_empty() {
                return;
            }
            let spans = mentions_sig.get_untracked();
            on_send(text_val, spans);
            draft.set(String::new());
            mentions_sig.set(Vec::new());
            mention_index.set(0);
            mention_dismissed.set(false);
        })
    };
    let send_on_submit = Rc::clone(&send_action);
    let send_on_button = Rc::clone(&send_action);
    let stop_cb = Rc::clone(&callbacks.on_stop_turn);
    let stop_turn_id = active_turn_id;

    let member_bots_key = member_bots.clone();
    let member_bots_picker = member_bots.clone();
    let coord_for_picker = group.meta.coordinator_bot_id.clone();

    let pick_member: Rc<dyn Fn(BotListItem)> = Rc::new(move |bot: BotListItem| {
        let cur = draft.get_untracked();
        if let Some(q) = extract_mention_query(&cur) {
            let (next_text, span) = insert_mention(&cur, &q, &bot);
            draft.set(next_text);
            mentions_sig.update(|list| list.push(span));
            mention_index.set(0);
            mention_dismissed.set(false);
        }
    });
    let pick_member_key = Rc::clone(&pick_member);
    let pick_member_popover = Rc::clone(&pick_member);

    let mention_popover = dynamic(move || {
        let cur = draft.get();
        if mention_dismissed.get() {
            return view();
        }
        let Some(q) = extract_mention_query(&cur) else {
            return view();
        };
        let refs: Vec<&BotListItem> = member_bots_picker.iter().collect();
        let filtered = filter_mention_candidates(&refs, &q.query);
        let sel_idx = mention_index.get();
        view().w_full().pb(px(6.0)).child(mention_picker_popover(
            theme,
            strings,
            &filtered,
            coord_for_picker.as_deref(),
            sel_idx,
            &custom_avatars_picker,
            Rc::clone(&pick_member_popover),
        ))
    });

    let group_composer = view()
        .w_full()
        .pl(px(12.0))
        .pr(px(10.0))
        .py(px(10.0))
        .rounded(px(RADIUS_PANEL))
        .bg(p.control_composer)
        .border_1()
        .border_color(p.hairline)
        .focus_within(move |s| s.border_color(p.hairline_strong))
        .flex_col()
        .gap(px(8.0))
        .child(
            input()
                .w_full()
                .min_h(px(36.0))
                .max_h(px(130.0))
                .multiline(true)
                .submit_behavior(SubmitBehavior::Submit)
                .text_size(px(FONT_SIZE_BODY))
                .text_color(p.graphite_base)
                .placeholder(strings.group_composer_placeholder)
                .placeholder_color(p.graphite_mute)
                .caret_color(p.graphite_base)
                .focus_visible(|s| s.outline(px(0.)))
                .value(move || draft.get())
                .on_composition_change(move |comp: &Composition| {
                    ime_guard.update(|g| g.on_composition_change(comp, now_ms()));
                })
                .on_change(move |next: &str| {
                    draft.set(next.to_owned());
                    mention_dismissed.set(false);
                    mention_index.set(0);
                })
                .on_key_down(move |ev: &KeyEvent| {
                    let cur = draft.get_untracked();
                    let active_q = if mention_dismissed.get_untracked() {
                        None
                    } else {
                        extract_mention_query(&cur)
                    };
                    if let Some(q) = active_q {
                        let refs: Vec<&BotListItem> = member_bots_key.iter().collect();
                        let filtered = filter_mention_candidates(&refs, &q.query);
                        if !filtered.is_empty() {
                            match ev.key.as_str() {
                                "ArrowDown" => {
                                    mention_index.update(|i| *i = (*i + 1) % filtered.len());
                                }
                                "ArrowUp" => {
                                    mention_index.update(|i| {
                                        *i = if *i == 0 { filtered.len() - 1 } else { *i - 1 };
                                    });
                                }
                                "Tab" => {
                                    let idx = mention_index
                                        .get_untracked()
                                        .min(filtered.len().saturating_sub(1));
                                    if let Some(bot) = filtered.get(idx) {
                                        pick_member_key((*bot).clone());
                                    }
                                }
                                "Escape" => {
                                    mention_dismissed.set(true);
                                }
                                _ => {}
                            }
                        } else if ev.key == "Escape" {
                            mention_dismissed.set(true);
                        }
                    }
                })
                .on_submit(move |_t: &str| {
                    // If `@mention` picker is currently open with a match, Enter picks the highlighted
                    // Bot instead of sending an incomplete `@...` draft.
                    let cur = draft.get_untracked();
                    if !mention_dismissed.get_untracked()
                        && let Some(q) = extract_mention_query(&cur)
                    {
                        let refs: Vec<&BotListItem> = member_bots.iter().collect();
                        let filtered = filter_mention_candidates(&refs, &q.query);
                        if !filtered.is_empty() {
                            let idx = mention_index
                                .get_untracked()
                                .min(filtered.len().saturating_sub(1));
                            if let Some(bot) = filtered.get(idx) {
                                pick_member((*bot).clone());
                                return;
                            }
                        }
                    }
                    let allow = ime_guard
                        .with_untracked(|g| g.should_submit_on_enter(false, false, now_ms()));
                    if allow {
                        send_on_submit();
                    }
                })
                .label(strings.group_composer_placeholder),
        )
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(peer_icon(PeerIconName::Users, 13.5, p.graphite_soft))
                        .child(
                            text(strings.member_count(group.meta.member_bot_ids.len()))
                                .text_size(px(FONT_SIZE_MICRO))
                                .text_color(p.graphite_soft),
                        ),
                )
                .child(if generating {
                    view()
                        .w(px(30.0))
                        .h(px(30.0))
                        .rounded(px(RADIUS_PILL))
                        .bg(p.keycap_bg)
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_press(move || stop_cb(stop_turn_id.clone()))
                        .label(strings.composer_stop)
                        .child(peer_icon(PeerIconName::Stop, 12.0, p.keycap_fg))
                } else {
                    view()
                        .w(px(30.0))
                        .h(px(30.0))
                        .rounded(px(RADIUS_PILL))
                        .bg(p.keycap_bg)
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_press(move || send_on_button())
                        .label(strings.composer_send)
                        .child(peer_icon(PeerIconName::ArrowUp, 14.5, p.keycap_fg))
                }),
        );

    let bottom_dock = view()
        .w_full()
        .items_center()
        .px(px(16.0))
        .pb(px(14.0))
        .pt(px(6.0))
        .flex_shrink_0()
        .child(
            view()
                .w_full()
                .max_w(px(760.0))
                .flex_col()
                .gap(px(6.0))
                .when_some(streaming_bar, |col, bar| col.child(bar))
                .child(
                    view().w_full().relative().child(group_composer).child(
                        view()
                            .absolute()
                            .bottom(nsh_core::geometry::relative(1.))
                            .left(px(0.))
                            .right(px(0.))
                            .child(mention_popover),
                    ),
                ),
        );

    view()
        .flex_1()
        .min_h_0()
        .w_full()
        .flex_col()
        .child(list_view)
        .child(bottom_dock)
}

#[allow(clippy::too_many_arguments)]
fn group_event_row(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    ev: &GroupChatEventItem,
    bot_map: &HashMap<String, BotListItem>,
    coordinator_id: Option<&str>,
    custom_avatars: &HashMap<String, String>,
    airspace: OverlayAirspaceCoordinator,
    on_open_link: Rc<dyn Fn(String)>,
    on_expand_canvas: crate::ui::canvas::ExpandCanvas,
) -> View {
    let p = theme.get().palette();
    let dark = theme.get().is_dark();

    let inner = match ev.author_kind {
        GroupEventAuthorKind::System
            if matches!(
                ev.kind,
                GroupEventKind::MemberChanged | GroupEventKind::ContextBoundary
            ) =>
        {
            view().w_full().items_center().py(px(6.0)).child(
                view()
                    .px(px(10.0))
                    .py(px(3.0))
                    .rounded(px(RADIUS_PILL))
                    .bg(p.paper_sunken)
                    .child(
                        text(sanitize_visible_prose(&ev.text))
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(p.graphite_mute),
                    ),
            )
        }
        GroupEventAuthorKind::User => {
            // Right-aligned human message bubble
            let bubble = view()
                .px(px(14.0))
                .py(px(10.0))
                .rounded(px(RADIUS_SHEET))
                .bg(p.paper_sunken)
                .max_w(px(600.0))
                .flex_col()
                .gap(px(4.0))
                .child(
                    text(sanitize_visible_prose(&ev.text))
                        .text_size(px(FONT_SIZE_BODY))
                        .text_color(p.graphite_base),
                );
            view()
                .w_full()
                .flex_col()
                .items_end()
                .gap(px(4.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            text(strings.you_sender)
                                .text_size(px(FONT_SIZE_MICRO))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.graphite_soft),
                        )
                        .when(!ev.at.is_empty(), |v| {
                            v.child(
                                text(crate::local_time::date_time(&ev.at))
                                    .text_size(px(FONT_SIZE_MICRO))
                                    .text_color(p.graphite_mute),
                            )
                        }),
                )
                .child(bubble)
        }
        _ => {
            // Member Bot reply with original cat avatar + name + `fit-content; max-width: 100%` bubble
            let bot_opt = ev.author_bot_id.as_deref().and_then(|id| bot_map.get(id));
            let sender_name = bot_opt
                .map(|b| b.display_name().to_owned())
                .unwrap_or_else(|| "Peer".to_owned());
            let is_coord = ev
                .author_bot_id
                .as_deref()
                .is_some_and(|id| coordinator_id == Some(id));

            let avatar_view = if let Some(bot) = bot_opt {
                let (exec_kind, manifest_id) = bot.effective_runtime();
                bot_avatar_view(
                    bot.avatar_spec(),
                    custom_avatars.get(&bot.workspace_id).map(String::as_str),
                    28.0,
                    8.0,
                    dark,
                    bot.mood(),
                    exec_kind,
                    manifest_id,
                    AvatarCornerMarker::None,
                    p.paper_sheet,
                    p,
                )
            } else {
                view()
                    .w(px(28.0))
                    .h(px(28.0))
                    .rounded(px(8.0))
                    .bg(p.paper_sunken)
                    .items_center()
                    .justify_center()
                    .child(peer_icon(PeerIconName::AgentOrbit, 14.0, p.graphite_soft))
            };

            let rich_body = rich_markdown_view(
                theme,
                strings,
                &ev.text,
                ev.streaming,
                airspace,
                on_open_link,
                on_expand_canvas,
            );

            // Bot text bubble shrinks to fit short prose and expands up to 100% width for
            // long replies / code blocks / diagrams (`fit-content; max-width: 100%`).
            let bubble = view()
                .px(px(14.0))
                .py(px(10.0))
                .rounded(px(RADIUS_SHEET))
                .bg(p.paper_raised)
                .border_1()
                .border_color(p.hairline)
                .max_w(percentage(1.0))
                .child(rich_body);

            view()
                .w_full()
                .flex_row()
                .items_start()
                .gap(px(10.0))
                .child(avatar_view)
                .child(
                    view()
                        .flex_1()
                        .min_w_0()
                        .flex_col()
                        .items_start()
                        .gap(px(5.0))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    text(sender_name)
                                        .text_size(px(FONT_SIZE_META))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(p.graphite_base),
                                )
                                .when(is_coord, |v| {
                                    v.child(neutral_badge(theme, strings.group_coordinator_badge))
                                })
                                .when(!ev.at.is_empty(), |v| {
                                    v.child(
                                        text(crate::local_time::date_time(&ev.at))
                                            .text_size(px(FONT_SIZE_MICRO))
                                            .text_color(p.graphite_mute),
                                    )
                                }),
                        )
                        .child(bubble),
                )
        }
    };

    view()
        .w_full()
        .items_center()
        .px(px(20.0))
        .py(px(6.0))
        .child(
            view()
                .w_full()
                .max_w(px(760.0))
                .rounded(px(RADIUS_ROW))
                .child(inner),
        )
}
