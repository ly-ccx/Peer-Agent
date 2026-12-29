//! ADR 164 natural-timeline virtualized conversation list supporting 10,000+ rows
//! with O(1) incremental appends, top load-older pagination preserving anchor,
//! smart bottom stickiness + floating 「回到底部」 capsule, and quote-jump highlighting.

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    element::{View, list},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{ConversationMessage, ConversationRole, DeliveryReceiptState},
    ui::{
        airspace::OverlayAirspaceCoordinator,
        conversation::reply_bubble::{
            MessageRowCallbacks, bot_message_bubble, timeline_divider_view, user_message_bubble,
        },
        i18n::UiStrings,
        icons::{PeerIconName, peer_icon},
        theme::{FONT_SIZE_META, FrostTheme, RADIUS_PILL, RADIUS_ROW},
    },
};

#[derive(Clone, Copy)]
pub(super) struct DockHeight(pub Signal<f32>);

// The main input and every timeline row share one content column. The
// worker and matter composers intentionally keep their own pane geometry.
pub(super) fn column() -> View {
    view().w_full().min_w_0().max_w(px(760.)).flex_col()
}

pub(super) fn frame(rail: Option<super::scrubber::ScrubberVisible>) -> View {
    view()
        .w_full()
        .items_center()
        .pl(px(20.))
        .style_with(move |s| {
            let right = if rail.is_some_and(|v| v.0.get()) {
                super::scrubber::SCRUBBER_CONTENT_RIGHT_INSET
            } else {
                20.
            };
            s.pr(px(right))
        })
}

#[derive(Clone, Copy)]
pub(super) struct StreamingTurn(pub Signal<Option<String>>);

/// Renders the virtualized message timeline (`nsh_core::prelude::list`) with:
/// - `key_at` O(1) per-index key hashing (zero O(N) cloning across 10k rows);
/// - `ListAlignment::Bottom` + `follow_end(px(48.0))` for smart streaming auto-stick;
/// - Floating 「回到底部」 pill when user scrolls up reading history;
/// - Top load-older button & `on_load_more_at_start` trigger;
/// - Quote-jump scrolling (`scroll_to_index`) with neutral transient highlight.
#[allow(clippy::too_many_arguments)]
pub fn virtualized_message_list(
    theme: Signal<FrostTheme>,
    workspace: String,
    strings: UiStrings,
    bot_name: String,
    messages: Signal<crate::state::History<ConversationMessage>>,
    busy: Signal<bool>,
    show_processing: Memo<bool>,
    processing_brand: Memo<(Option<String>, Option<String>)>,
    has_older: Signal<bool>,
    live_placeholder_chars: Signal<Option<usize>>,
    highlighted_id: Signal<Option<String>>,
    list_ref: ElementRef,
    airspace: OverlayAirspaceCoordinator,
    on_load_older: Rc<dyn Fn()>,
    cancel_quote_search: Rc<dyn Fn()>,
    callbacks: MessageRowCallbacks,
) -> View {
    #[cfg(test)]
    if let Some(probe) = use_context::<crate::ui::runtime_fields::MountProbe>() {
        probe
            .center_scroll_mounts
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    const ROW_INSET: f32 = 6.;
    const END_GAP: f32 = 16.;
    const BOTTOM_MARGIN: f32 = 14.;
    let dock = use_context::<DockHeight>();
    let scrubber_visible = use_context::<super::scrubber::ScrubberVisible>();
    let turn = use_context::<StreamingTurn>();
    let processing_row = computed(move || {
        if !show_processing.get() {
            return None;
        }
        let active = turn.and_then(|s| s.0.get());
        messages.with(|rows| {
            rows.iter()
                .rev()
                .find(|m| {
                    m.role == ConversationRole::Assistant
                        && m.streaming
                        && m.content.trim().is_empty()
                        && active
                            .as_ref()
                            .is_none_or(|id| m.turn_id.as_ref() == Some(id))
                        && !m.quiet_steps.is_empty()
                })
                .cloned()
        })
    });
    let is_back_to_bottom_capture = crate::ui::surface_effects::capture()
        && std::env::var("PEER_NSH_CAPTURE_SUITE").as_deref() == Ok("r45-native-back-to-bottom");
    // Exercise both scroll edges in the offscreen fixture, with real rows and list geometry.
    if crate::ui::surface_effects::capture()
        && matches!(
            std::env::var("PEER_NSH_CAPTURE_SUITE").as_deref(),
            Ok("tahoe-chat" | "r24-scroll" | "r45-native-back-to-bottom")
        )
    {
        let fixture = std::env::var("PEER_NSH_CAPTURE_SUITE").as_deref() == Ok("r24-scroll")
            || is_back_to_bottom_capture;
        if fixture {
            // Let the virtual list measure these same rows before moving upward.
            let settle = set_timeout(std::time::Duration::from_millis(200), move || {
                list_ref.scroll_to_index(
                    if is_back_to_bottom_capture { 2 } else { 5 },
                    percentage(0.2),
                    px(0.),
                    false,
                );
            });
            cleanup(move || settle.cancel());
        }
        let scroll = set_timeout(
            std::time::Duration::from_millis(if fixture { 480 } else { 220 }),
            move || {
                list_ref.scroll_to_index(
                    if is_back_to_bottom_capture { 2 } else { 5 },
                    percentage(0.4),
                    px(0.),
                    false,
                );
            },
        );
        cleanup(move || scroll.cancel());
    }
    let scrolled_away = signal(is_back_to_bottom_capture);
    let last_scroll = std::cell::Cell::new(None::<(f32, f32, f32)>);
    let load_older_scroll = Rc::clone(&on_load_older);
    let load_older_btn = Rc::clone(&on_load_older);

    let row_bot_name = bot_name;
    let row_callbacks = callbacks;

    let state = use_context::<crate::ui::runtime_fields::RuntimeFields>();
    let viewport = use_context::<super::scrubber::viewport::Viewport>();
    let virtual_feed = list(
        move || messages.with(crate::state::History::len),
        move |at: Position| {
            let bname = row_bot_name.clone();
            let ws = workspace.clone();
            let cbs = row_callbacks.clone();
            // Fine-grained per-row memo ensures streaming a single message delta only
            // invalidates THAT row rather than re-rendering every visible row in the viewport.
            // Keep the TextView, copy acknowledgement and step expansion mounted
            // while only the source of one Markdown segment changes.
            let raw = computed(move || {
                messages.with(|rows| {
                    rows.get(at.index())
                        .filter(|m| m.streaming)
                        .map(|m| m.content.clone())
                        .unwrap_or_default()
                })
            });
            let parts =
                computed(move || super::markdown::split_streaming_segments(&raw.get(), true));
            let prefix = computed(move || {
                parts.with(|list| {
                    if matches!(
                        list.last().map(|s| &s.segment),
                        Some(super::markdown::MessageSegment::Markdown(_))
                    ) {
                        list[..list.len() - 1].to_vec()
                    } else {
                        list.clone()
                    }
                })
            });
            let source = computed(move || {
                parts.with(|list| match list.last().map(|s| &s.segment) {
                    Some(super::markdown::MessageSegment::Markdown(text)) => Some(text.clone()),
                    _ => None,
                })
            });
            // Only the footer consumes the mutable receipt and server id.
            let author = bname.clone();
            let user = computed(move || {
                messages.with(|rows| {
                    let mut row = rows
                        .get(at.index())
                        .filter(|m| m.role == ConversationRole::User)
                        .cloned()?;
                    // Legacy [id, excerpt] quotes carry no display name. Use only loaded anchors.
                    if let Some(q) = &mut row.quote
                        && q.sender_name.trim().is_empty()
                        && let Some(source) = rows.iter().find(|m| m.id == q.message_id)
                    {
                        q.sender_name = match source.role {
                            ConversationRole::User => strings.you_sender.to_owned(),
                            ConversationRole::Assistant => author.clone(),
                            ConversationRole::System => String::new(),
                        };
                    }
                    // A local worker has accepted this follow-up. Only project
                    // the queue label here until Core returns its own receipt.
                    if row.delivery_state == DeliveryReceiptState::Sending
                        && row.input_id.as_deref() == Some(&row.id)
                        && busy.get()
                    {
                        row.delivery_state = DeliveryReceiptState::Queued;
                    }
                    Some(row)
                })
            });
            let row_state = computed(move || {
                let idx = at.index();
                let (mut msg_opt, is_last) =
                    messages.with(|rows| (rows.get(idx).cloned(), idx + 1 == rows.len()));
                let is_hl = msg_opt
                    .as_ref()
                    .is_some_and(|m| highlighted_id.with(|h| h.as_deref() == Some(m.id.as_str())));
                if msg_opt
                    .as_ref()
                    .is_some_and(|m| m.role == ConversationRole::User)
                {
                    // The keyed user row owns its children independently.
                    return (None, is_hl, None, None);
                }
                let placeholder = if is_last && msg_opt.as_ref().is_some_and(|m| m.streaming) {
                    live_placeholder_chars.get()
                } else {
                    None
                };
                // Usage updates have their own leaves (inspector and composer).
                // They must not remount the placeholder or streaming renderer.
                if let Some(m) = msg_opt.as_mut().filter(|m| m.streaming) {
                    if processing_row.with(|r| r.as_ref().is_some_and(|r| r.id == m.id)) {
                        m.quiet_steps.clear();
                    }
                    m.details = Default::default();
                }
                let live_width = if let Some(m) = &mut msg_opt
                    && m.streaming
                    && !m.content.trim().is_empty()
                    && source.with(Option::is_some)
                {
                    let wide = super::markdown::contains_wide_markdown_blocks(&m.content);
                    m.content.clear();
                    Some(wide)
                } else {
                    None
                };
                (msg_opt, is_hl, placeholder, live_width)
            });
            frame(scrubber_visible)
                .when_some(viewport, move |v, tracker| {
                    v.element_ref(&tracker.track(at))
                })
                .when(crate::state::reads::tracing_enabled(), |v| {
                    v.on_layout(|b: &nsh_core::Bounds<nsh_core::Points>| {
                        if b.size.height.0 > 0. {
                            crate::state::reads::trace("row-layout");
                        }
                    })
                })
                .child(column().py(px(ROW_INSET)).child(dynamic(move || {
                    let (msg_opt, is_hl, placeholder, live_width) = row_state.get();
                    let Some(msg) = msg_opt else {
                        let bubble = user_message_bubble(theme, strings, user, is_hl, &cbs);
                        let ws = ws.clone();
                        let name = bname.clone();
                        // A changed input id or a new receipt must never remount the user's attachments.
                        let receipts = computed(move || {
                            let Some(fields) = state else {
                                return Vec::new();
                            };
                            fields.subagents.with(|map| {
                                let Some(rows) =
                                    map.get(&ws).map(|s| &s.receipts).filter(|r| !r.is_empty())
                                else {
                                    return Vec::new();
                                };
                                user.with(|m| {
                                    rows.iter()
                                        .filter(|r| {
                                            m.as_ref().is_some_and(|m| {
                                                r["inputId"].as_str().is_some_and(|id| {
                                                    id == m.id || Some(id) == m.input_id.as_deref()
                                                })
                                            })
                                        })
                                        .cloned()
                                        .collect::<Vec<_>>()
                                })
                            })
                        });
                        return view()
                            .w_full()
                            .flex_col()
                            .when(is_hl, |v| v.test_id("highlighted-user"))
                            .child(bubble)
                            .child(dynamic(move || {
                                let mut cards = view().w_full().flex_col();
                                for receipt in receipts.get() {
                                    cards = cards.child(
                                        crate::ui::bot_settings::subagent_roster::receipt(
                                            theme, strings, &name, &receipt,
                                        )
                                        .mt(px(8.)),
                                    );
                                }
                                cards
                            }));
                    };
                    match msg.role {
                        ConversationRole::User => unreachable!(),
                        ConversationRole::Assistant => bot_message_bubble(
                            theme,
                            strings,
                            &bname,
                            &msg,
                            is_hl,
                            placeholder,
                            live_width.map(|wide| super::reply_bubble::LiveMarkdown {
                                wide,
                                raw,
                                prefix,
                                source,
                            }),
                            airspace,
                            &cbs,
                        ),
                        ConversationRole::System if !msg.cards.is_empty() => {
                            let focus = nsh_core::element::element_ref();
                            let id = msg.id.clone();
                            super::cards::anchored_cards(
                                theme, strings, &msg.cards, &cbs.cards, None,
                            )
                            .element_ref(&focus)
                            .focusable(true)
                            .on_layout(
                                move |_: &nsh_core::Bounds<nsh_core::Points>| {
                                    if is_hl
                                        && highlighted_id
                                            .with_untracked(|v| v.as_ref() == Some(&id))
                                    {
                                        focus.focus();
                                        highlighted_id.set(None);
                                    }
                                },
                            )
                        }
                        ConversationRole::System => {
                            let p = theme.get().palette();
                            timeline_divider_view(&msg.content, p)
                        }
                    }
                })))
        },
    )
    .test_id("conversation-list")
    .when_some(dock, |feed, h| {
        crate::ui::surface_effects::dock_fade(feed, move || h.0.get() + BOTTOM_MARGIN)
    })
    .scrollbar(false)
    .key_at(move |idx| {
        messages.with(|rows| {
            rows.get(idx)
                .map(|m| {
                    let (input, id) = m.render_key();
                    (input, id.to_owned())
                })
                .unwrap_or_else(|| (false, format!("row-{idx}")))
        })
    })
    .estimated_item_size(px(96.0))
    .alignment(ListAlignment::Bottom)
    .follow_end(px(48.0))
    .content_padding_top(px(crate::ui::theme::CARD_HEADER_HEIGHT
        + crate::ui::surface_effects::HEADER_FADE
        + 4.))
    // A row already owns ROW_INSET below the bubble. Reserve the current
    // card stack once, measured independently of the list and floating menu.
    .content_padding_bottom(move || {
        px(dock.map_or(12., |h| h.0.get() + BOTTOM_MARGIN + END_GAP - ROW_INSET))
    })
    .element_ref(&list_ref)
    .on_load_more_at_start(move || {
        if has_older.get_untracked() {
            load_older_scroll();
        }
    })
    .on_scroll(move |ev: &ScrollEvent| {
        let distance_from_bottom =
            (ev.content_size.height.0 - ev.size.height.0 - ev.offset.y.0).max(0.0);
        let sample = (ev.offset.y.0, ev.content_size.height.0, ev.size.height.0);
        let previous = last_scroll.replace(Some(sample));
        if previous.is_some_and(|(y, h, v)| sample.0 != y && h == sample.1 && v == sample.2) {
            cancel_quote_search();
        }
        let moved_up =
            previous.is_some_and(|(y, h, v)| sample.0 < y && h == sample.1 && v == sample.2);
        let away = distance_from_bottom > 48.0 && (scrolled_away.get_untracked() || moved_up);
        if scrolled_away.get_untracked() != away {
            scrolled_away.set(away);
        }
    })
    .header(when(
        move || has_older.get(),
        move || {
            let p = theme.get().palette();
            let _hover_bg = p.control_hover;
            let cb = Rc::clone(&load_older_btn);
            view()
                .w_full()
                .py(px(8.0))
                .items_center()
                .justify_center()
                .child(
                    crate::ui::controls::PeerButton::secondary(theme, strings.load_older_messages)
                        .height(28.0)
                        .padding_x(12.0)
                        .radius(RADIUS_ROW)
                        .on_press(move || cb())
                        .build(),
                )
                .into_element()
        },
    ))
    .footer(when(
        move || show_processing.get(),
        move || {
            let (kind, manifest) = processing_brand.get();
            frame(scrubber_visible)
                .child(
                    column()
                        .py(px(ROW_INSET))
                        .test_id("main-processing-column")
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(4.))
                                .child(
                                    super::reply_bubble::preparing_reply_indicator(
                                        theme,
                                        strings,
                                        kind.as_deref(),
                                        manifest.as_deref(),
                                    )
                                    .flex_shrink_0(),
                                )
                                .child(dynamic(move || {
                                    let msg = processing_row.get()?;
                                    Some(
                                        super::quiet_rail::quiet_orchestration_rail(
                                            theme, strings, &msg, None,
                                        )
                                        .flex_1()
                                        .min_w_0(),
                                    )
                                })),
                        ),
                )
                .into_element()
        },
    ))
    .flex_1()
    .min_h_0()
    .w_full();

    // Floating 「回到底部」 capsule when scrolled away from bottom.
    // Keep `.absolute()` on an outer wrapper so `floating_tinted` can never overwrite positioning
    // or stretch the pill across the flex_col chat column (r45 Owner Screenshot #3).
    let back_to_bottom = when(
        move || scrolled_away.get(),
        move || {
            let t = theme.get();
            let p = t.palette();
            let btn =
                crate::ui::controls::peer_pressable(theme, strings.back_to_bottom, move || {
                    list_ref.scroll_to_end(true);
                    scrolled_away.set(false);
                })
                .relative()
                .flex_shrink_0()
                .px(px(12.0))
                .py(px(6.0))
                .rounded(px(RADIUS_PILL))
                .flex_row()
                .items_center()
                .gap(px(5.0))
                .test_id("back-to-bottom");
            let pill = crate::ui::surface_effects::interactive_glass_pill(btn, t)
                .pointer_events(nsh_core::PointerEvents::Auto)
                .child(peer_icon(PeerIconName::ArrowDown, 13.0, p.graphite_base))
                .child(
                    text(strings.back_to_bottom)
                        .text_size(px(FONT_SIZE_META))
                        .whitespace_nowrap()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.graphite_base),
                );
            view()
                .test_id("back-to-bottom-anchor")
                .absolute()
                .left(px(0.0))
                .right(px(0.0))
                .bottom(move || px(dock.map_or(14., |h| h.0.get() + BOTTOM_MARGIN + 10.)))
                .pointer_events(nsh_core::PointerEvents::BoxNone)
                .flex_row()
                .justify_center()
                .child(pill)
                .into_element()
        },
    );

    let calm_scrollbar = crate::ui::frost_scrollbar::vertical(
        theme,
        list_ref,
        || crate::ui::theme::CARD_HEADER_HEIGHT + 4.0,
        move || dock.map_or(12.0, |h| h.0.get() + BOTTOM_MARGIN + 6.0),
        "conversation-scrollbar",
    );

    view()
        .relative()
        .flex_1()
        .min_h_0()
        .w_full()
        .flex_col()
        .child(virtual_feed)
        .child(calm_scrollbar)
        .child(back_to_bottom)
}

#[cfg(test)]
mod r45_back_to_bottom_tests {
    use super::*;

    #[test]
    fn back_to_bottom_capsule_stays_compact_and_inside_chat_column() {
        #[component]
        fn Harness() -> impl IntoElement {
            let theme = signal(FrostTheme::Obsidian);
            let scrolled = signal(true);
            view()
                .test_id("chat-column")
                .relative()
                .w(px(600.0))
                .h(px(400.0))
                .flex_col()
                .child(view().flex_1().w_full())
                .child(when(
                    move || scrolled.get(),
                    move || {
                        let t = theme.get();
                        let p = t.palette();
                        let btn = crate::ui::controls::peer_pressable(theme, "回到底部", || {})
                            .relative()
                            .flex_shrink_0()
                            .px(px(12.0))
                            .py(px(6.0))
                            .rounded(px(RADIUS_PILL))
                            .flex_row()
                            .items_center()
                            .gap(px(5.0))
                            .test_id("back-to-bottom");
                        let pill = crate::ui::surface_effects::interactive_glass_pill(btn, t)
                            .pointer_events(nsh_core::PointerEvents::Auto)
                            .child(peer_icon(PeerIconName::ArrowDown, 13.0, p.graphite_base))
                            .child(
                                text("回到底部")
                                    .text_size(px(FONT_SIZE_META))
                                    .whitespace_nowrap()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.graphite_base),
                            );
                        view()
                            .test_id("back-to-bottom-anchor")
                            .absolute()
                            .left(px(0.0))
                            .right(px(0.0))
                            .bottom(px(80.0))
                            .pointer_events(nsh_core::PointerEvents::BoxNone)
                            .flex_row()
                            .justify_center()
                            .child(pill)
                            .into_element()
                    },
                ))
        }
        let root = nsh_testing::windowed_root::<Harness>();
        let mut cfg = nsh_engine::EngineConfig::new(root);
        cfg.viewport = nsh_core::geometry::size(px(600.0), px(400.0));
        let mut app = nsh_testing::Headless::start(cfg).unwrap();
        app.wait(std::time::Duration::from_millis(40)).unwrap();
        let nodes = app.screen().layout_nodes();
        let find = |tid: &str| {
            nodes
                .iter()
                .find(|n| n.test_id.as_deref() == Some(tid))
                .unwrap_or_else(|| panic!("missing layout node: {tid}"))
                .bounds
        };
        let col = find("chat-column");
        let pill = find("back-to-bottom");
        let anchor = find("back-to-bottom-anchor");
        assert!(
            pill.size.width.0 > 40.0 && pill.size.width.0 < 140.0,
            "back-to-bottom pill must stay compact (was {:.1}pt)",
            pill.size.width.0
        );
        assert!(
            pill.origin.x.0 >= col.origin.x.0
                && (pill.origin.x.0 + pill.size.width.0) <= (col.origin.x.0 + col.size.width.0),
            "pill {pill:?} escaped chat column {col:?}"
        );
        let _ = anchor;
        let col_cx = col.origin.x.0 + col.size.width.0 * 0.5;
        let pill_cx = pill.origin.x.0 + pill.size.width.0 * 0.5;
        assert!(
            (pill_cx - col_cx).abs() <= 2.0,
            "back-to-bottom pill must be horizontally centered above composer (col_cx={col_cx:.1}, pill_cx={pill_cx:.1})"
        );
    }
}
