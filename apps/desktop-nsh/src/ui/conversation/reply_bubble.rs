//! Frost v2 conversation bubbles (`UserBubble` + `ReplyBubble` + `MessageActionBar`).
//!
//! Bubble width invariant:
//! - Bot plain-text replies MUST size via `fit-content; max-width: 100%` (`.self_start().max_w_full()`),
//!   so short replies hug their text naturally without stretching empty box space, while
//!   long Markdown / code blocks / tables expand smoothly up to 100% width;
//! - Structured cards (decision gate, approval, handoff, failure, Canvas, Mermaid) always
//!   fill 100% column width (`w_full()`).

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{element::View, geometry::px, prelude::*};

use crate::{
    rpc::{AttachmentKind, ConversationMessage, DeliveryReceiptState, QuoteReference},
    ui::{
        airspace::OverlayAirspaceCoordinator,
        controls::icon_button,
        conversation::{
            cards::{CardCallbacks, conversation_cards_view},
            markdown::{contains_wide_markdown_blocks, rich_markdown_view, sanitize_visible_prose},
            quiet_rail::quiet_orchestration_rail,
        },
        i18n::UiStrings,
        icons::{PeerIconName, peer_icon},
        theme::{
            FONT_SIZE_BODY, FONT_SIZE_MICRO, FrostTheme, RADIUS_CHIP, RADIUS_INSET, RADIUS_ROW,
            RADIUS_SHEET,
        },
    },
};

/// Callbacks for user/bot message row actions (quote, jump, copy, details, retry, links).
#[derive(Clone)]
pub struct MessageRowCallbacks {
    pub on_quote: Rc<dyn Fn(QuoteReference)>,
    pub on_jump_message: Rc<dyn Fn(String)>,
    pub on_open_link: Rc<dyn Fn(String)>,
    pub on_expand_canvas: Rc<dyn Fn()>,
    pub cards: CardCallbacks,
}

/// Renders a right-aligned human message bubble with optional clickable quote chip,
/// attachment chips, honest delivery receipt, and borderless action bar.
pub fn user_message_bubble(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    msg: &ConversationMessage,
    highlighted: bool,
    callbacks: &MessageRowCallbacks,
) -> View {
    let p = theme.get().palette();
    let receipt_text = match msg.delivery_state {
        DeliveryReceiptState::Replied => strings.receipt_replied,
        DeliveryReceiptState::Sending => strings.receipt_sending,
        DeliveryReceiptState::Queued => strings.receipt_queued,
        DeliveryReceiptState::NeedsRecovery => strings.receipt_needs_recovery,
    };

    let mut content_box = view()
        .self_end()
        .max_w(percentage(82.0))
        .min_w_0()
        .px(px(14.0))
        .py(px(10.0))
        .rounded(px(RADIUS_SHEET))
        .bg(if highlighted {
            p.paper_active
        } else {
            p.paper_hover
        })
        .flex_col()
        .gap(px(7.0));

    // Clickable QuoteChip inside UserBubble jumping back to quoted target
    if let Some(ref quote) = msg.quote {
        let jump_cb = Rc::clone(&callbacks.on_jump_message);
        let target_id = quote.message_id.clone();
        let hover_bg = p.control_hover;
        let excerpt = sanitize_visible_prose(&quote.excerpt);
        content_box = content_box.child(
            view()
                .px(px(9.0))
                .py(px(5.0))
                .rounded(px(RADIUS_CHIP))
                .bg(p.control_fill)
                .hover(move |s| s.bg(hover_bg))
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .cursor_pointer()
                .on_press(move || jump_cb(target_id.clone()))
                .label(excerpt.clone())
                .child(peer_icon(PeerIconName::Quote, 11.5, p.graphite_soft))
                .child(
                    text(excerpt)
                        .text_size(px(FONT_SIZE_MICRO))
                        .truncate()
                        .text_color(p.graphite_soft),
                ),
        );
    }

    // Attachment chips sent with the message
    if !msg.attachments.is_empty() {
        let mut att_row = view().flex_row().flex_wrap().gap(px(6.0));
        for att in &msg.attachments {
            let icon = match att.kind {
                AttachmentKind::Image => PeerIconName::Image,
                AttachmentKind::Folder => PeerIconName::Folder,
                AttachmentKind::File => PeerIconName::FileText,
            };
            att_row = att_row.child(
                view()
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(RADIUS_CHIP))
                    .bg(p.paper_raised)
                    .flex_row()
                    .items_center()
                    .gap(px(5.0))
                    .child(peer_icon(icon, 12.0, p.graphite_soft))
                    .child(
                        text(att.name.clone())
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(p.graphite_base),
                    ),
            );
        }
        content_box = content_box.child(att_row);
    }

    if !msg.content.trim().is_empty() {
        content_box = content_box.child(
            text(sanitize_visible_prose(&msg.content))
                .text_size(px(FONT_SIZE_BODY))
                .text_color(p.graphite_base),
        );
    }

    let copy_text = msg.content.clone();
    let quote_cb = Rc::clone(&callbacks.on_quote);
    let quote_ref = QuoteReference {
        message_id: msg.id.clone(),
        sender_name: strings.you_sender.to_owned(),
        excerpt: msg.content.chars().take(120).collect(),
    };

    let mut outer = view().w_full().flex_col().items_end().gap(px(4.0));

    if let Some(ref divider) = msg.time_divider {
        outer = outer.child(timeline_divider_view(divider, p));
    }

    outer.child(content_box).child(
        view()
            .flex_row()
            .items_center()
            .justify_end()
            .gap(px(6.0))
            .px(px(4.0))
            .child(
                text(receipt_text)
                    .text_size(px(FONT_SIZE_MICRO))
                    .text_color(
                        if msg.delivery_state == DeliveryReceiptState::NeedsRecovery {
                            p.state_danger
                        } else {
                            p.graphite_mute
                        },
                    ),
            )
            .when(!msg.timestamp_label.is_empty(), |r| {
                r.child(
                    text(msg.timestamp_label.clone())
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.graphite_mute),
                )
            })
            .child(icon_button(
                theme,
                PeerIconName::Copy,
                12.0,
                22.0,
                strings.action_copy,
                || false,
                move || {
                    drop(set_clipboard_text(copy_text.clone()));
                },
            ))
            .child(icon_button(
                theme,
                PeerIconName::Quote,
                12.0,
                22.0,
                strings.action_quote,
                || false,
                move || quote_cb(quote_ref.clone()),
            )),
    )
}

/// Renders a Bot reply row:
/// - Plain text bubble uses `fit-content; max-width: 100%` (`.self_start().max_w_full()`)
///   so short replies hug their text without stretching empty boxes;
/// - Rich Markdown / tables / code / Canvas / Mermaid expand up to 100% width;
/// - Structured cards (`DecisionGate`, `ToolApproval`, `MatterAnchor`, `Handoff`, `Failure`)
///   are strictly `w_full()`;
/// - Includes collapsed ADR 162 quiet orchestration rail & borderless `MessageActionBar`.
#[allow(clippy::too_many_arguments)]
pub fn bot_message_bubble(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    bot_name: &str,
    msg: &ConversationMessage,
    highlighted: bool,
    live_placeholder_chars: Option<usize>,
    airspace: OverlayAirspaceCoordinator,
    callbacks: &MessageRowCallbacks,
) -> View {
    let p = theme.get().palette();
    let details_open = signal(false);

    let wide = contains_wide_markdown_blocks(&msg.content);
    let trimmed = msg.content.trim();
    let has_text = !trimmed.is_empty();

    let mut outer = view().w_full().flex_col().items_start().gap(px(8.0));

    if let Some(ref divider) = msg.time_divider {
        outer = outer.child(timeline_divider_view(divider, p));
    }

    // Bot reply bubble: `fit-content` (`self_start().max_w_full()`) for short/plain replies,
    // expanding naturally up to `100%` (`w_full()`) when wide Markdown blocks appear.
    if has_text {
        let mut bubble = view()
            .self_start()
            .max_w(percentage(1.0))
            .min_w_0()
            .px(px(14.0))
            .py(px(10.0))
            .rounded(px(RADIUS_SHEET))
            .bg(if highlighted {
                p.paper_active
            } else {
                p.paper_raised
            })
            .border_1()
            .border_color(p.hairline)
            .flex_col()
            .gap(px(6.0));
        if wide {
            bubble = bubble.w_full();
        }
        bubble = bubble.child(rich_markdown_view(
            theme,
            strings,
            &msg.content,
            msg.streaming,
            airspace,
            Rc::clone(&callbacks.on_open_link),
            Rc::clone(&callbacks.on_expand_canvas),
        ));
        outer = outer.child(bubble);
    }

    // ADR 162 quiet orchestration rail (collapsed by default, placeholder auto-hidden on live text).
    let effective_placeholder = if has_text {
        None
    } else {
        live_placeholder_chars
    };
    if !msg.quiet_steps.is_empty() || effective_placeholder.is_some() {
        outer = outer.child(quiet_orchestration_rail(
            theme,
            strings,
            msg.quiet_steps.clone(),
            msg.quiet_elapsed_label.clone(),
            effective_placeholder,
        ));
    }

    // Structured cards always take 100% width.
    if !msg.cards.is_empty() {
        outer = outer.child(conversation_cards_view(
            theme,
            strings,
            &msg.cards,
            &callbacks.cards,
        ));
    }

    // Borderless MessageActionBar (copy, quote reply, toggle details — zero borders).
    let copy_text = msg.content.clone();
    let quote_cb = Rc::clone(&callbacks.on_quote);
    let quote_ref = QuoteReference {
        message_id: msg.id.clone(),
        sender_name: bot_name.to_owned(),
        excerpt: sanitize_visible_prose(&msg.content)
            .chars()
            .take(120)
            .collect(),
    };
    let ts_label = msg.timestamp_label.clone();
    let msg_id_for_details = msg.id.clone();
    let turn_id_for_details = msg.turn_id.clone();

    if has_text {
        outer = outer.child(
            view()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .px(px(2.0))
                .child(icon_button(
                    theme,
                    PeerIconName::Copy,
                    12.5,
                    24.0,
                    strings.action_copy,
                    || false,
                    move || {
                        drop(set_clipboard_text(copy_text.clone()));
                    },
                ))
                .child(icon_button(
                    theme,
                    PeerIconName::Quote,
                    12.5,
                    24.0,
                    strings.action_quote,
                    || false,
                    move || quote_cb(quote_ref.clone()),
                ))
                .child(icon_button(
                    theme,
                    PeerIconName::Info,
                    12.5,
                    24.0,
                    strings.action_details,
                    move || details_open.get(),
                    move || details_open.update(|v| *v = !*v),
                ))
                .when(!ts_label.is_empty(), |r| {
                    r.child(
                        text(ts_label)
                            .pl(px(4.0))
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(p.graphite_mute),
                    )
                }),
        );

        outer = outer.child(when(
            move || details_open.get(),
            move || {
                let pal = theme.get().palette();
                let meta = match turn_id_for_details.as_deref() {
                    Some(tid) => format!("{} · {}", msg_id_for_details, tid),
                    None => msg_id_for_details.clone(),
                };
                view()
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(RADIUS_INSET))
                    .bg(pal.paper_sunken)
                    .child(
                        text(meta)
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(pal.graphite_soft),
                    )
                    .into_element()
            },
        ));
    }

    outer
}

/// Centered natural timeline separator (ADR 164, e.g. `今天 09:36`).
pub fn timeline_divider_view(label: &str, p: crate::ui::theme::FrostPalette) -> View {
    view()
        .w_full()
        .py(px(4.0))
        .items_center()
        .justify_center()
        .child(
            view()
                .px(px(10.0))
                .py(px(2.0))
                .rounded(px(RADIUS_ROW))
                .child(
                    text(label.to_owned())
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.graphite_fade),
                ),
        )
}
