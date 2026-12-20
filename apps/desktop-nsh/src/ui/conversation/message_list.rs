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
    rpc::{ConversationMessage, ConversationRole},
    ui::{
        airspace::OverlayAirspaceCoordinator,
        conversation::reply_bubble::{
            MessageRowCallbacks, bot_message_bubble, timeline_divider_view, user_message_bubble,
        },
        i18n::UiStrings,
        icons::{PeerIconName, peer_icon},
        theme::{FONT_SIZE_META, FrostTheme, RADIUS_PILL, RADIUS_ROW, popover_shadow},
    },
};

/// Renders the virtualized message timeline (`nsh_core::prelude::list`) with:
/// - `key_at` O(1) per-index key hashing (zero O(N) cloning across 10k rows);
/// - `ListAlignment::Bottom` + `follow_end(px(48.0))` for smart streaming auto-stick;
/// - Floating 「回到底部」 pill when user scrolls up reading history;
/// - Top load-older button & `on_load_more_at_start` trigger;
/// - Quote-jump scrolling (`scroll_to_index`) with neutral transient highlight.
#[allow(clippy::too_many_arguments)]
pub fn virtualized_message_list(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    bot_name: String,
    messages: Signal<Vec<ConversationMessage>>,
    has_older: Signal<bool>,
    live_placeholder_chars: Signal<Option<usize>>,
    highlighted_id: Signal<Option<String>>,
    list_ref: ElementRef,
    airspace: OverlayAirspaceCoordinator,
    on_load_older: Rc<dyn Fn()>,
    callbacks: MessageRowCallbacks,
) -> View {
    let scrolled_away = signal(false);
    let load_older_scroll = Rc::clone(&on_load_older);
    let load_older_btn = Rc::clone(&on_load_older);

    let jump_list_ref = list_ref;
    let jump_messages = messages;
    let jump_highlight = highlighted_id;
    let wrapped_callbacks = MessageRowCallbacks {
        on_jump_message: Rc::new(move |target_id: String| {
            let idx_opt =
                jump_messages.with_untracked(|rows| rows.iter().position(|m| m.id == target_id));
            if let Some(idx) = idx_opt
                && let Ok(idx_u32) = u32::try_from(idx)
            {
                jump_list_ref.scroll_to_index(idx_u32, percentage(0.35), px(0.0), true);
                jump_highlight.set(Some(target_id));
            }
        }),
        ..callbacks
    };

    let row_bot_name = bot_name;
    let row_callbacks = wrapped_callbacks;

    let virtual_feed = list(
        move || messages.with(Vec::len),
        move |at: Position| {
            let bname = row_bot_name.clone();
            let cbs = row_callbacks.clone();
            // Fine-grained per-row memo ensures streaming a single message delta only
            // invalidates THAT row rather than re-rendering every visible row in the viewport.
            let row_state = computed(move || {
                let idx = at.index();
                let (msg_opt, is_last) =
                    messages.with(|rows| (rows.get(idx).cloned(), idx + 1 == rows.len()));
                let is_hl = msg_opt
                    .as_ref()
                    .is_some_and(|m| highlighted_id.with(|h| h.as_deref() == Some(m.id.as_str())));
                let placeholder = if is_last {
                    live_placeholder_chars.get()
                } else {
                    None
                };
                (msg_opt, is_hl, placeholder)
            });
            view().w_full().items_center().px(px(20.0)).child(
                view()
                    .w_full()
                    .max_w(px(760.0))
                    .py(px(6.0))
                    .child(dynamic(move || {
                        let (msg_opt, is_hl, placeholder) = row_state.get();
                        let Some(msg) = msg_opt else {
                            return view();
                        };
                        match msg.role {
                            ConversationRole::User => {
                                user_message_bubble(theme, strings, &msg, is_hl, &cbs)
                            }
                            ConversationRole::Assistant => bot_message_bubble(
                                theme,
                                strings,
                                &bname,
                                &msg,
                                is_hl,
                                placeholder,
                                airspace,
                                &cbs,
                            ),
                            ConversationRole::System => {
                                let p = theme.get().palette();
                                timeline_divider_view(&msg.content, p)
                            }
                        }
                    })),
            )
        },
    )
    .key_at(move |idx| {
        messages.with(|rows| {
            rows.get(idx)
                .map(|m| m.id.clone())
                .unwrap_or_else(|| format!("row-{idx}"))
        })
    })
    .estimated_item_size(px(96.0))
    .alignment(ListAlignment::Bottom)
    .follow_end(px(48.0))
    .content_padding_y(px(12.0))
    .element_ref(&list_ref)
    .on_load_more_at_start(move || {
        if has_older.get_untracked() {
            load_older_scroll();
        }
    })
    .on_scroll(move |ev: &ScrollEvent| {
        let distance_from_bottom =
            (ev.content_size.height.0 - ev.size.height.0 - ev.offset.y.0).max(0.0);
        let away = distance_from_bottom > 96.0;
        if scrolled_away.get_untracked() != away {
            scrolled_away.set(away);
        }
    })
    .header(when(
        move || has_older.get(),
        move || {
            let p = theme.get().palette();
            let hover_bg = p.control_hover;
            let cb = Rc::clone(&load_older_btn);
            view()
                .w_full()
                .py(px(8.0))
                .items_center()
                .justify_center()
                .child(
                    view()
                        .px(px(12.0))
                        .py(px(5.0))
                        .rounded(px(RADIUS_ROW))
                        .bg(p.control_fill)
                        .hover(move |s| s.bg(hover_bg))
                        .cursor_pointer()
                        .on_press(move || cb())
                        .label(strings.load_older_messages)
                        .child(
                            text(strings.load_older_messages)
                                .text_size(px(FONT_SIZE_META))
                                .text_color(p.graphite_soft),
                        ),
                )
                .into_element()
        },
    ))
    .flex_1()
    .min_h_0()
    .w_full();

    // Floating 「回到底部」 capsule when scrolled away from bottom
    let back_to_bottom = when(
        move || scrolled_away.get(),
        move || {
            let t = theme.get();
            let p = t.palette();
            let hover_bg = p.control_hover;
            let ring = p.focus_ring;
            view()
                .absolute()
                .bottom(px(14.0))
                .right(px(20.0))
                .px(px(12.0))
                .py(px(6.0))
                .rounded(px(RADIUS_PILL))
                .bg(p.paper_raised)
                .hover(move |s| s.bg(hover_bg))
                .focus_visible(move |s| {
                    s.outline(px(2.0))
                        .outline_offset(px(1.0))
                        .outline_color(ring)
                })
                .style_with(move |s| s.shadow(popover_shadow(t)))
                .flex_row()
                .items_center()
                .gap(px(5.0))
                .cursor_pointer()
                .on_press(move || {
                    list_ref.scroll_to_end(true);
                    scrolled_away.set(false);
                })
                .label(strings.back_to_bottom)
                .child(peer_icon(PeerIconName::ArrowDown, 13.0, p.graphite_base))
                .child(
                    text(strings.back_to_bottom)
                        .text_size(px(FONT_SIZE_META))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.graphite_base),
                )
                .into_element()
        },
    );

    view()
        .relative()
        .flex_1()
        .min_h_0()
        .w_full()
        .flex_col()
        .child(virtual_feed)
        .child(back_to_bottom)
}
