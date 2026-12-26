//! Multi-Bot Group Chat thread view (`group_thread.rs`):
//! - Overlapping stacked member cat avatars for the center header;
//! - Virtualized multi-Bot conversation stream distinguishing human messages
//!   and each member Bot's original `bot_avatar_view`, name, coordinator tag,
//!   and `fit-content; max-width: 100%` Markdown/KaTeX/code/Canvas reply bubble;
//! - Group Composer with multiline IME guard, live `@mention` autocomplete
//!   popover (keyboard `Up`/`Down`/`Enter`/`Tab`/`Escape` + mouse click, linked
//!   to [`OverlayAirspaceCoordinator`]), and high-priority Stop (`group.chat.cancel`).

#![forbid(unsafe_code)]

use crate::rpc::types::BotPresentation;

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
            FONT_SIZE_BODY, FONT_SIZE_META, FONT_SIZE_MICRO, FrostTheme, RADIUS_CHIP, RADIUS_PILL,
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

type SendGroup = Rc<dyn Fn(String, Vec<GroupMentionSpan>, Vec<crate::rpc::group::GroupImage>)>;

/// Callback bundle wired from `shell.rs` into [`group_thread_view`].
#[derive(Clone)]
pub struct GroupThreadCallbacks {
    pub on_send_message: SendGroup,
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
            .rounded(px(RADIUS_CHIP))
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

    use crate::ui::first_read::Phase;
    let visible = |thread: &crate::state::GroupThreadState| {
        thread
            .events
            .iter()
            .filter(|ev| {
                ev.creator.is_some()
                    || !ev.text.trim().is_empty()
                    || ev.streaming
                    || !ev.attachments.is_empty()
            })
            .cloned()
            .collect::<Vec<_>>()
    };
    let turn = signal(thread.active_turn_id.clone());
    let answering = signal(thread.answer_target().is_some());
    let streaming = signal(thread.streaming_bot_ids.clone());
    let events_sig = signal(visible(thread));
    let read = signal(thread.read.clone());
    let next_before = signal(thread.next_before_cursor.clone());
    let has_older_sig = signal(thread.has_older);
    let live = use_context::<crate::ui::runtime_fields::RuntimeFields>();
    if let Some(fields) = live {
        let id = group.meta.id.clone();
        let current = computed(move || {
            fields
                .live
                .with(|s| s.group_threads.get(&id).cloned().unwrap_or_default())
        });
        effect(move || {
            current.with(|g| {
                batch(|| {
                    let events = visible(g);
                    if events_sig.with_untracked(|old| old != &events) {
                        events_sig.set(events)
                    }
                    if turn.get_untracked() != g.active_turn_id {
                        turn.set(g.active_turn_id.clone())
                    }
                    answering.set(g.answer_target().is_some());
                    if streaming.get_untracked() != g.streaming_bot_ids {
                        streaming.set(g.streaming_bot_ids.clone())
                    }
                    read.set(g.read.clone());
                    next_before.set(g.next_before_cursor.clone());
                    has_older_sig.set(g.has_older);
                })
            })
        });
    }
    let phase = computed(move || {
        read.with(|r| {
            Phase::from_window(r, !events_sig.with(Vec::is_empty) || has_older_sig.get())
                .for_selection(live)
        })
    });
    let alpha = crate::ui::motion::first_content(phase);
    let retry = callbacks.on_load_older.clone();
    let feedback = crate::ui::first_read::feedback(
        theme,
        strings.locale.is_zh(),
        phase,
        116.,
        "group-retry",
        move || {
            let older = read.with_untracked(|r| r.older == crate::state::reads::Read::Failed);
            retry(if older {
                next_before.get_untracked()
            } else {
                None
            })
        },
    );
    let initial_draft = if initial_mention_open {
        "@".to_owned()
    } else {
        String::new()
    };
    let key = use_context::<std::sync::Arc<crate::state::RuntimeBridge>>()
        .and_then(|b| Some(b.drafts.lock().ok()?.group(&group.meta.id)))
        .unwrap_or_else(|| crate::state::drafts::Key::Group(group.meta.id.clone(), 0));
    let stored = crate::ui::drafts::bind(
        key,
        crate::state::drafts::Draft {
            text: initial_draft,
            ..Default::default()
        },
    );
    let (draft, mentions_sig, images) = (stored.text, stored.mentions, stored.images);
    let mention_index = signal(0usize);
    let mention_dismissed = signal(false);
    let ime_guard = signal(ImeCompositionGuard::new());
    let list_ref = element_ref();

    let generating = computed(move || turn.with(Option::is_some));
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
            on_load_older(next_before.get_untracked());
        }
    });

    // Multi-Bot streaming footer indicator when one or more member Bots are replying.
    let avatars = custom_avatars.clone();
    let streaming_bar = dynamic(move || {
        if answering.get() {
            Some(
                view().child(
                    text(if strings.locale.is_zh() {
                        "正在回复上方追问"
                    } else {
                        "Replying to the question above"
                    })
                    .text_size(px(FONT_SIZE_MICRO))
                    .text_color(p.graphite_base),
                ),
            )
        } else if !streaming.with(Vec::is_empty) {
            let mut row = view()
                .w_full()
                .max_w(px(760.0))
                .px(px(4.0))
                .flex_row()
                .items_center()
                .gap(px(8.0));
            for bid in &streaming.get() {
                if let Some(bot) = bot_map.get(bid) {
                    let (exec_kind, manifest_id) = bot.effective_runtime();
                    row = row.child(bot_avatar_view(
                        bot.avatar_spec(),
                        avatars.get(bid).map(String::as_str),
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
        }
    });

    // Send & stop actions.
    let send_action = {
        let on_send = Rc::clone(&callbacks.on_send_message);
        Rc::new(move || {
            if generating.get_untracked() && !answering.get_untracked() {
                return;
            }
            let text_val = draft.get_untracked();
            if text_val.trim().is_empty() {
                return;
            }
            let spans = mentions_sig.get_untracked();
            on_send(text_val, spans, images.get_untracked());
            batch(|| {
                draft.set(String::new());
                mentions_sig.set(Vec::new());
                images.set(Vec::new());
            });
            mention_index.set(0);
            mention_dismissed.set(false);
        })
    };
    let send_on_submit = Rc::clone(&send_action);
    let send_on_button = Rc::clone(&send_action);
    let stop_cb = Rc::clone(&callbacks.on_stop_turn);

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

    let picker = group_images(theme, &group.meta.member_bot_ids, images);
    let editor = element_ref();
    let paste_warning = signal(false);
    let group_composer = view()
        .w_full()
        .flex_shrink_0()
        .flex_col()
        .gap(px(6.0))
        .child(when(
            move || paste_warning.get(),
            move || {
                text(if strings.locale.is_zh() {
                    "群聊仅支持引用成员会话中的图片。"
                } else {
                    "Choose images from member conversations for this group."
                })
                .text_size(px(FONT_SIZE_META))
                .text_color(p.state_danger)
            },
        ))
        .child(picker)
        .child(
            crate::ui::composer::dock_card(theme, signal(false))
                .child(
                    input()
                        .element_ref(&editor)
                        .paste_behavior(nsh_core::PasteBehavior::Report)
                        .paste_max_size(crate::ui::composer::attachments::MAX_ATTACHMENT_BYTES)
                        .on_paste(move |ev: &PasteEvent| {
                            use crate::ui::composer::attachments::{
                                attachments_from_paste, paste_text,
                            };
                            // GroupImage requires an existing member/message binding.
                            let (items, large) = attachments_from_paste(ev, "group");
                            paste_warning.set(large || !items.is_empty());
                            let text = paste_text(ev, &items);
                            if !text.is_empty() {
                                editor.insert_text(text);
                            }
                        })
                        .w_full()
                        .min_h(px(36.0))
                        .max_h(px(130.0))
                        .multiline(true)
                        .submit_behavior(SubmitBehavior::Submit)
                        .text_size(px(FONT_SIZE_BODY))
                        .text_color(p.graphite_base)
                        .placeholder(if answering.get_untracked() {
                            if strings.locale.is_zh() {
                                "回复上方追问"
                            } else {
                                "Reply to the question above"
                            }
                        } else {
                            strings.group_composer_placeholder
                        })
                        .placeholder_color(p.input_placeholder)
                        .caret_color(p.graphite_base)
                        .focus_visible(|s| s.outline(px(0.)))
                        .value(move || draft.get())
                        .on_composition_change(move |comp: &Composition| {
                            ime_guard.update(|g| g.on_composition_change(comp, now_ms()));
                        })
                        .on_change(move |next: &str| {
                            let prior = draft.get_untracked();
                            mentions_sig.update(|spans| {
                                super::mention_picker::adjust_spans(spans, &prior, next)
                            });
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
                                            mention_index
                                                .update(|i| *i = (*i + 1) % filtered.len());
                                        }
                                        "ArrowUp" => {
                                            mention_index.update(|i| {
                                                *i = if *i == 0 {
                                                    filtered.len() - 1
                                                } else {
                                                    *i - 1
                                                };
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
                            let allow = ime_guard.with_untracked(|g| {
                                g.should_submit_on_enter(false, false, now_ms())
                            });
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
                        .child(dynamic(move || {
                            let turn_id = turn.get()?;
                            let stop_cb = stop_cb.clone();
                            let stopping = signal(false);
                            Some(
                                crate::ui::controls::peer_pressable(
                                    theme,
                                    strings.composer_stop,
                                    move || {
                                        if !stopping.get_untracked() {
                                            stopping.set(true);
                                            stop_cb(turn_id.clone());
                                        }
                                    },
                                )
                                .flex_row()
                                .gap(px(5.))
                                .px(px(10.))
                                .h(px(30.0))
                                .rounded(px(RADIUS_PILL))
                                .bg(p.keycap_bg)
                                .flex_shrink_0()
                                .items_center()
                                .justify_center()
                                .disabled(move || stopping.get())
                                .hover(|s| s.opacity(0.88))
                                .active(move |s| {
                                    let s = s.opacity(0.80);
                                    if crate::ui::motion::reduced() {
                                        s
                                    } else {
                                        s.scale(0.95)
                                    }
                                })
                                .child(dynamic(move || {
                                    if stopping.get() {
                                        crate::ui::controls::delayed_spinner(
                                            move || stopping.get(),
                                            12.0,
                                            p.keycap_fg,
                                        )
                                    } else {
                                        peer_icon(PeerIconName::Stop, 12.0, p.keycap_fg)
                                    }
                                }))
                                .child(
                                    text(move || {
                                        if stopping.get() {
                                            if strings.composer_stop.is_ascii() {
                                                "Stopping…"
                                            } else {
                                                "正在停止…"
                                            }
                                        } else if strings.composer_stop.is_ascii() {
                                            "Stop"
                                        } else {
                                            "停止"
                                        }
                                    })
                                    .text_size(px(FONT_SIZE_META))
                                    .text_color(p.keycap_fg),
                                ),
                            )
                        }))
                        .child(when(
                            move || !generating.get() || answering.get(),
                            move || {
                                let send_on_button = send_on_button.clone();
                                crate::ui::controls::peer_pressable(
                                    theme,
                                    strings.composer_send,
                                    move || send_on_button(),
                                )
                                .w(px(30.0))
                                .h(px(30.0))
                                .rounded(px(RADIUS_PILL))
                                .bg(p.keycap_bg)
                                .flex_shrink_0()
                                .items_center()
                                .justify_center()
                                .hover(|s| s.opacity(0.88))
                                .active(move |s| {
                                    let s = s.opacity(0.80);
                                    if crate::ui::motion::reduced() {
                                        s
                                    } else {
                                        s.scale(0.95)
                                    }
                                })
                                .child(peer_icon(
                                    PeerIconName::ArrowUp,
                                    14.5,
                                    p.keycap_fg,
                                ))
                            },
                        )),
                ),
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
                .child(streaming_bar)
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
        .relative()
        .child(crate::ui::ambient::stage(
            theme,
            crate::ui::cat_avatar::BotAvatarSpec::global_peer()
                .theme
                .color_key(),
            computed(move || events_sig.with(Vec::is_empty)),
            signal(thread.events.iter().any(|e| e.streaming)),
        ))
        .child(list_view.bind_opacity(&alpha))
        .child(feedback)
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
                        text(sanitize_visible_prose(
                            &ev.creator
                                .as_ref()
                                .map(|name| {
                                    if strings.locale.is_zh() {
                                        format!("由{name}创建")
                                    } else {
                                        format!("Created by {name}")
                                    }
                                })
                                .unwrap_or_else(|| ev.text.clone()),
                        ))
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(if ev.creator.is_some() {
                            p.graphite_soft
                        } else {
                            p.graphite_mute
                        }),
                    ),
            )
        }
        GroupEventAuthorKind::User => {
            // Right-aligned human message bubble
            let mut bubble = view()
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
            if let Some(fields) = use_context::<crate::ui::runtime_fields::RuntimeFields>() {
                for image in &ev.attachments {
                    if !bot_map.contains_key(&image.workspace_id) {
                        continue;
                    }
                    let source = fields.live.with_untracked(|s| {
                        s.conversations
                            .get(&image.workspace_id)?
                            .messages
                            .iter()
                            .find(|msg| {
                                msg.id == image.message_id
                                    && msg.role == crate::rpc::ConversationRole::User
                            })?
                            .attachments
                            .iter()
                            .find(|att| {
                                att.id == image.attachment_id
                                    && att.kind == crate::rpc::AttachmentKind::Image
                            })
                            .cloned()
                    });
                    if let Some(att) = source {
                        provide_context(crate::ui::composer::attachments::ImageWorkspace(
                            image.workspace_id.clone(),
                        ));
                        if let Some(v) =
                            crate::ui::composer::attachments::thumbnail(theme, &att, None)
                        {
                            bubble = bubble.child(v);
                        }
                    } else {
                        bubble = bubble.child(
                            text("图片暂不可用")
                                .text_size(px(FONT_SIZE_META))
                                .text_color(p.graphite_soft),
                        );
                    }
                }
            }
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
            let zh = strings.locale.is_zh();
            let mut sender_name = ev
                .author_bot_id
                .as_ref()
                .and(ev.author_name.as_deref())
                .filter(|n| !n.trim().is_empty())
                .or_else(|| bot_opt.map(|b| b.display_name()))
                .unwrap_or(if zh { "历史成员" } else { "Former member" })
                .to_owned();
            if ev.departed {
                sender_name.push_str(if zh {
                    " · 已离群"
                } else {
                    " · Left the group"
                });
            }
            if bot_map
                .values()
                .filter(|b| b.display_name() == sender_name)
                .count()
                > 1
                && let Some(id) = &ev.author_bot_id
            {
                sender_name.push_str(&format!(" ({id})"));
            }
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
                    .rounded(px(RADIUS_CHIP))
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
                .when(!ev.text.contains("```") && !ev.text.contains("~~~"), |v| {
                    v.px(px(14.0)).py(px(10.0)).rounded(px(RADIUS_SHEET)).bg(
                        crate::ui::conversation::reply_bubble::bot_bubble_bg(theme.get()),
                    )
                })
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

// Group send accepts committed user-upload references only. Core verifies membership again.
fn group_images(
    theme: Signal<FrostTheme>,
    members: &[String],
    selected: Signal<Vec<crate::rpc::group::GroupImage>>,
) -> View {
    let Some(fields) = use_context::<crate::ui::runtime_fields::RuntimeFields>() else {
        return view();
    };
    let mut choices = Vec::new();
    fields.live.with_untracked(|s| {
        for ws in members {
            let Some(thread) = s.conversations.get(ws) else {
                continue;
            };
            for msg in thread
                .messages
                .iter()
                .rev()
                .filter(|m| m.role == crate::rpc::ConversationRole::User)
            {
                for att in msg.attachments.iter().filter(|att| {
                    att.kind == crate::rpc::AttachmentKind::Image && att.blob_digest.is_some()
                }) {
                    choices.push((
                        att.name.clone(),
                        crate::rpc::group::GroupImage {
                            workspace_id: ws.clone(),
                            message_id: msg.id.clone(),
                            attachment_id: att.id.clone(),
                        },
                    ));
                    if choices.len() >= 16 {
                        return;
                    }
                }
            }
        }
    });
    let open = signal(false);
    let p = theme.get().palette();
    view()
        .flex_col()
        .gap(px(4.))
        .child(
            crate::ui::controls::PeerButton::ghost(
                theme,
                format!("成员会话图片 ({})", selected.with_untracked(Vec::len)),
            )
            .icon_leading(PeerIconName::Image, 14.0)
            .height(24.0)
            .padding_x(6.0)
            .on_press(move || open.update(|o| *o = !*o))
            .build(),
        )
        .child(dynamic(move || {
            if !open.get() {
                return view();
            }
            let mut list = view().flex_row().flex_wrap().gap(px(6.));
            if choices.is_empty() {
                return list.child(
                    text("当前成员会话中没有可引用的图片")
                        .text_size(px(FONT_SIZE_META))
                        .text_color(p.graphite_soft),
                );
            }
            for (name, image) in &choices {
                let active = selected.with(|v| v.contains(image));
                let key = image.clone();
                list = list.child(
                    if active {
                        crate::ui::controls::PeerButton::primary(theme, name.clone())
                    } else {
                        crate::ui::controls::PeerButton::secondary(theme, name.clone())
                    }
                    .height(26.0)
                    .padding_x(8.0)
                    .radius(RADIUS_ROW)
                    .selected_when(move || active)
                    .on_press(move || {
                        selected.update(|v| {
                            if let Some(i) = v.iter().position(|r| r == &key) {
                                v.remove(i);
                            } else if v.len() < 8 {
                                v.push(key.clone());
                            }
                        })
                    })
                    .build(),
                );
            }
            list
        }))
}
