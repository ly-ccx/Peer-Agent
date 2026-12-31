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
        conversation::actions,
        conversation::{
            cards::{CardCallbacks, anchored_cards},
            markdown::{contains_wide_markdown_blocks, rich_markdown_view, sanitize_visible_prose},
            quiet_rail::quiet_orchestration_rail,
        },
        i18n::UiStrings,
        icons::{PeerIconName, peer_icon},
        theme::{
            FONT_SIZE_BODY, FONT_SIZE_MICRO, FrostTheme, RADIUS_CHIP, RADIUS_ROW, RADIUS_SHEET,
        },
    },
};

/// Callbacks for user/bot message row actions (quote, jump, copy, details, retry, links).
#[derive(Clone)]
pub struct MessageRowCallbacks {
    pub on_retry_delivery: Rc<dyn Fn()>,
    pub on_check_status: Rc<dyn Fn()>,
    pub on_retry_input: Rc<dyn Fn(String)>,
    pub on_quote: Rc<dyn Fn(QuoteReference)>,
    pub on_jump_message: Rc<dyn Fn(String)>,
    pub on_open_link: Rc<dyn Fn(String)>,
    pub on_expand_canvas: crate::ui::canvas::ExpandCanvas,
    pub cards: CardCallbacks,
}

/// Structurally unique bottom processing slot (`正在处理…`) rendered inside
/// `virtualized_message_list.footer(...)` for MainChat (ADR 176 Domain 1) and
/// as a single fallback inside worker transcripts when no steps exist yet.
///
/// Uses `nsh v0.11.0` native `backgroundClip: "text"` (`.bg_clip_text()`, `#7362`) to sweep
/// a restrained, strictly neutral monochrome shimmer (Paper graphite-silver / Obsidian
/// platinum soft-white; zero rainbow/neon/blue) across the status glyphs while keeping the
/// left engine brand SVG untouched. Falls back immediately to static solid monochrome text
/// with zero timers under Reduce Motion or when the window is hidden/inactive.
pub(crate) fn preparing_reply_indicator(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    runtime_kind: Option<&str>,
    runtime_manifest_id: Option<&str>,
) -> View {
    let p = theme.get().palette();
    let label = if strings.locale.is_zh() {
        "正在处理…"
    } else {
        "Working…"
    };
    let capture_shimmer_preview = crate::ui::surface_effects::capture()
        && std::env::var("PEER_NSH_CAPTURE_SHIMMER").as_deref() == Ok("1");
    let animate = computed(move || {
        !crate::ui::surface_effects::capture()
            && crate::ui::controls::motion_visible()
            && nsh_core::element::desktop::window_state().is_none_or(|w| w.focused)
            && !crate::ui::motion::reduced()
    });
    let phase = signal(if capture_shimmer_preview {
        0.5_f32
    } else {
        0.0_f32
    });
    effect(move || {
        if !animate.get() {
            return;
        }
        let start = nsh_core::time::now();
        phase.set(0.);
        crate::ui::motion::display_frames(move |at| {
            phase.set((at.saturating_duration_since(start).as_secs_f32() / 2.2).fract());
            true
        });
    });
    let icon_view = view()
        .opacity(move || {
            if !animate.get() {
                1.0
            } else {
                0.72 + 0.24 * (phase.get() * std::f32::consts::TAU).cos()
            }
        })
        .child(crate::ui::icons::executor_brand_icon(
            runtime_kind.unwrap_or("peer"),
            runtime_manifest_id,
            14.,
            theme.get().is_dark(),
        ));
    let label_view = dynamic(move || {
        if animate.get() || capture_shimmer_preview {
            // Restrained monochrome metallic sheen strictly from WCAG AA theme tokens
            // (`graphite_mute` <-> `graphite_base`; RGB spread <= 6, zero blue/rainbow).
            let base_ink = p.graphite_mute;
            let sheen_ink = p.graphite_base;
            let center = move || (phase.get() * 1.5 - 0.25).clamp(0.0, 1.0);
            text(label)
                .test_id("thinking-shimmer-text")
                .text_size(px(FONT_SIZE_MICRO))
                .font_weight(FontWeight::MEDIUM)
                .text_color(nsh_core::color::transparent_black())
                .bg_linear_to_r()
                .gradient_from(base_ink)
                .gradient_from_position(move || percentage((center() - 0.28).clamp(0.0, 1.0)))
                .gradient_via(sheen_ink)
                .gradient_via_position(move || percentage(center()))
                .gradient_to(base_ink)
                .gradient_to_position(move || percentage((center() + 0.28).clamp(0.0, 1.0)))
                .bg_clip_text()
        } else {
            text(label)
                .test_id("thinking-static-text")
                .text_size(px(FONT_SIZE_MICRO))
                .text_color(p.graphite_soft)
        }
    });
    view()
        .test_id("conversation-processing-slot")
        .flex_row()
        .items_center()
        .gap(px(6.))
        .child(icon_view)
        .child(label_view)
}

fn preparing_reply(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    msg: &ConversationMessage,
) -> View {
    preparing_reply_indicator(
        theme,
        strings,
        msg.runtime_kind.as_deref(),
        msg.runtime_manifest_id.as_deref(),
    )
}

fn quote_link(
    theme: Signal<FrostTheme>,
    author: &str,
    quote: &QuoteReference,
    test_id: &str,
    jump_cb: Rc<dyn Fn(String)>,
) -> View {
    let p = theme.get().palette();
    let id = quote.message_id.clone();
    crate::ui::controls::peer_pressable(
        theme,
        format!("{} · {}", author, quote.excerpt),
        move || jump_cb(id.clone()),
    )
    .test_id(test_id)
    .self_start()
    .max_w(percentage(1.))
    .h(px(30.))
    .px(px(9.))
    .rounded(px(RADIUS_CHIP))
    .overflow_hidden()
    .flex_row()
    .items_center()
    .gap(px(5.))
    .bg(p.graphite_base.opacity(0.06))
    .hover(move |s| s.bg(p.graphite_base.opacity(0.10)))
    .active(|s| s.bg(p.graphite_base.opacity(0.14)))
    .child(super::quote::bar(p, author, &quote.excerpt, None).flex_shrink(1.))
    .child(peer_icon(PeerIconName::ArrowUpRight, 12., p.graphite_fade))
}

/// Renders a right-aligned human message bubble with optional clickable quote chip,
/// attachment chips, honest delivery receipt, and borderless action bar.
pub(super) fn user_message_bubble(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    user: Memo<Option<ConversationMessage>>,
    highlighted: bool,
    callbacks: &MessageRowCallbacks,
) -> View {
    let Some(initial) = user.get_untracked() else {
        return view();
    };
    let id = initial.input_id.as_ref().unwrap_or(&initial.id);
    let body = computed(move || {
        user.with(|row| row.as_ref().map(|m| (m.content.clone(), m.quote.clone())))
    });
    // The attachment identity survives promotion from inline bytes to a Core blob.
    // Keep the mounted image and its decoded source across that transport change.
    let attachments = computed(move || {
        user.with(|row| {
            row.iter()
                .flat_map(|m| &m.attachments)
                .map(|a| {
                    let image = a.kind == AttachmentKind::Image;
                    let digest = if image {
                        a.blob_digest.clone().or_else(|| {
                            a.data_url
                                .as_deref()
                                .and_then(crate::ui::composer::attachments::inline_key)
                        })
                    } else {
                        None
                    };
                    (
                        a.id.clone(),
                        a.kind,
                        a.name.clone(),
                        a.mime_type.clone(),
                        a.size_bytes,
                        digest,
                    )
                })
                .collect::<Vec<_>>()
        })
    });
    let jump = callbacks.on_jump_message.clone();
    let cbs = callbacks.clone();
    let p = theme.get().palette();
    let mut outer = view()
        .test_id(&format!("bubble-{id}"))
        .w_full()
        .flex_col()
        .items_end()
        .gap(px(4.));
    if let Some(ref divider) = initial.time_divider {
        outer = outer.child(timeline_divider_view(divider, p));
    }
    let quoted = initial.quote.is_some();
    let content_box = view()
        .self_end()
        .test_id(&format!("user-body-{id}"))
        .max_w(move || {
            percentage(if !quoted {
                0.78
            } else if nsh_core::element::desktop::window_state()
                .is_some_and(|w| w.content_bounds.size.width.0 <= 1100.)
            {
                0.88
            } else {
                0.8
            })
        })
        .min_w_0()
        .px(px(if quoted { 16. } else { 14. }))
        .py(px(if quoted { 12. } else { 10. }))
        .rounded(px(if quoted {
            crate::ui::theme::RADIUS_PANEL
        } else {
            RADIUS_SHEET
        }))
        .bg(if highlighted {
            p.paper_active
        } else {
            p.paper_hover
        })
        .flex_col()
        .gap(px(if quoted { 10. } else { 6. }))
        .child(dynamic(move || {
            let (reply, quote) = body.get()?;
            let quote = quote?;
            let jump_cb = jump.clone();
            let author = match quote.sender_name.trim() {
                "" if strings.locale.is_zh() => "引用",
                "" => "Quote",
                name => name,
            };
            Some(
                quote_link(theme, author, &quote, "user-quote", jump_cb)
                    // Cap the nowrap contribution without overriding the narrow column limit.
                    .when(reply.trim().chars().count() <= 8, |bar| {
                        view()
                            .flex_row()
                            .self_start()
                            .max_w(percentage(1.))
                            .child(bar.max_w(px(260.)).flex_shrink(1.))
                    }),
            )
        }))
        .child(dynamic(move || {
            if attachments.with(Vec::is_empty) {
                return None;
            }
            let items = user.get_untracked()?.attachments;
            let mut att_row = view().flex_row().flex_wrap().gap(px(6.0));
            for att in &items {
                if let Some(tile) = crate::ui::composer::attachments::thumbnail(theme, att, None) {
                    att_row = att_row.child(tile);
                    continue;
                }
                let icon = crate::ui::composer::attachments::attachment_icon(att);
                let size_str = match att.size_bytes.0 {
                    Some(n) if n > 0 => crate::ui::composer::attachments::format_attachment_size(n),
                    _ => String::new(),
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
                        )
                        .when(!size_str.is_empty(), |r| {
                            r.child(
                                text(size_str)
                                    .text_size(px(FONT_SIZE_MICRO))
                                    .text_color(p.graphite_mute),
                            )
                        }),
                );
            }

            Some(att_row)
        }))
        .child(dynamic(move || {
            let (content, _) = body.get()?;
            (!content.trim().is_empty()).then(|| {
                let sizes = use_context::<super::markdown::ChatSizes>();
                text(sanitize_visible_prose(&content))
                    .test_id("user-prose")
                    .min_w_0()
                    .text_size(move || px(sizes.map_or(FONT_SIZE_BODY, |s| s.body())))
                    .when(quoted, |v| {
                        v.self_start()
                            .text_size(move || px(sizes.map_or(14., |s| s.body()) + 1.))
                            .font_weight(FontWeight::MEDIUM)
                            .line_height(move || px((sizes.map_or(14., |s| s.body()) + 1.) * 1.7))
                    })
                    .text_color(p.graphite_base)
            })
        }));
    let retry_offer = super::recovery::Retry::watch(user);
    outer.child(content_box).child(dynamic(move || {
        let msg = user.get()?;
        let _ = retry_offer.get();
        Some(user_footer(theme, strings, &msg, &cbs))
    }))
}
fn user_footer(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    msg: &ConversationMessage,
    callbacks: &MessageRowCallbacks,
) -> View {
    let p = theme.get().palette();
    let failure_card = msg.cards.iter().find_map(|card| match card {
        crate::rpc::ConversationCard::Failure(f) => Some(f),
        _ => None,
    });
    let stage = failure_card.map(|f| f.stage_label.as_str());
    let receipt_text = match msg.delivery_state {
        DeliveryReceiptState::Replied => strings.receipt_replied,
        DeliveryReceiptState::Sending => strings.receipt_sending,
        DeliveryReceiptState::Queued => strings.receipt_queued,
        DeliveryReceiptState::Responding => {
            if strings.locale.is_zh() {
                "正在回复"
            } else {
                "Responding"
            }
        }
        DeliveryReceiptState::Uncertain => {
            if strings.locale.is_zh() {
                "执行中断，结果待核对"
            } else {
                "Turn interrupted. Outcome unconfirmed."
            }
        }
        DeliveryReceiptState::Stopped => {
            if strings.locale.is_zh() {
                "已停止"
            } else {
                "Stopped"
            }
        }
        DeliveryReceiptState::Received => {
            if strings.locale.is_zh() {
                "正在等待回复"
            } else {
                "Waiting for a reply"
            }
        }
        DeliveryReceiptState::Held => {
            if strings.locale.is_zh() {
                "其他窗口正在处理此会话"
            } else {
                "Another host owns this conversation"
            }
        }
        DeliveryReceiptState::ModelUnavailable => {
            if strings.locale.is_zh() {
                "模型不可用，请检查账号和额度"
            } else {
                "Check model access and quota"
            }
        }
        DeliveryReceiptState::WaitingForTurn => {
            if strings.locale.is_zh() {
                "等待前一条回复完成"
            } else {
                "Waiting for the previous reply"
            }
        }
        DeliveryReceiptState::Blocked => {
            if strings.locale.is_zh() {
                "暂时无法处理，请检查引擎或会话状态"
            } else {
                "Waiting for the engine or conversation to recover"
            }
        }
        DeliveryReceiptState::NeedsRecovery => match (stage, strings.locale.is_zh()) {
            (Some("paused"), true) => "已暂停",
            (Some("paused"), false) => "Paused",
            (Some("submit"), true) => "未发出",
            (Some("submit"), false) => "Not sent",
            _ => strings.receipt_needs_recovery,
        },
    };

    let fields = use_context::<crate::ui::runtime_fields::RuntimeFields>();
    let scope = use_context::<crate::state::drafts::Key>();
    let original = msg.input_id.clone().unwrap_or_else(|| msg.id.clone());
    let provisional = matches!(
        msg.delivery_state,
        DeliveryReceiptState::Sending | DeliveryReceiptState::Uncertain
    );
    let zh = strings.locale.is_zh();
    let copy_text = msg.content.clone();
    let quote_cb = Rc::clone(&callbacks.on_quote);
    let quote_ref = QuoteReference {
        message_id: msg.id.clone(),
        sender_name: strings.you_sender.to_owned(),
        excerpt: if msg.content.trim().is_empty() {
            msg.attachments
                .iter()
                .map(|a| a.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        } else {
            msg.content.chars().take(120).collect()
        },
    };

    let failed_remove = crate::state::safely_dismissible(msg)
        .then(use_context::<super::recovery::FailedInputActions>)
        .flatten()
        .map(|actions| {
            let target = msg.input_id.clone().unwrap_or_else(|| msg.id.clone());
            (target, actions.unsent, Rc::clone(&actions.remove))
        });

    let failure = failure_card.map(|fail| {
        let id = msg.input_id.clone().unwrap_or_else(|| msg.id.clone());
        let retry = callbacks.on_retry_input.clone();
        super::cards::failure_parts(
            theme,
            strings,
            fail.clone(),
            Rc::new(move |_| retry(id.clone())),
            Some(msg.id.clone()),
            msg.input_id.clone(),
            msg.protected_command_diagnostic
                .as_ref()
                .filter(|d| {
                    fail.cause_code == "protected_command_denied" && d.id == fail.diagnostic_id
                })
                .and_then(|d| d.steps),
        )
    });
    let (controls, details) = failure
        .map(|parts| ((parts.title, parts.controls), parts.details))
        .unzip();
    let show_status = controls.is_none() || stage == Some("paused");
    let mut result = view().w_full().flex_col().items_end().child(
        view()
            .test_id("message-receipt")
            .max_w_full()
            .flex_row()
            .flex_wrap()
            .items_center()
            .justify_end()
            .gap(px(6.0))
            .px(px(4.0))
            .when(show_status, |r| {
                r.child(
                    text(move || {
                        if provisional
                            && let Some(fields) = fields
                            && let Some(crate::state::drafts::Key::Bot(ws, _)) = &scope
                            && let Some(label) = fields
                                .live
                                .with(|s| crate::state::send_check::label(s, ws, &original, zh))
                        {
                            return label;
                        }
                        receipt_text
                    })
                    .text_size(px(FONT_SIZE_MICRO))
                    .text_color(
                        if msg.delivery_state == DeliveryReceiptState::NeedsRecovery {
                            p.state_danger
                        } else {
                            p.graphite_fade
                        },
                    ),
                )
            })
            .when_some(controls.as_ref().map(|(title, _)| *title), |r, title| {
                r.child(
                    text(title)
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.state_danger),
                )
            })
            .when(!msg.timestamp_label.is_empty(), |r| {
                r.child(
                    text(msg.timestamp_label.clone())
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.graphite_fade),
                )
            })
            .when_some(controls, |r, (_, buttons)| r.child(buttons))
            .when(!copy_text.trim().is_empty(), |r| {
                r.child(actions::copy_button(
                    theme,
                    strings,
                    copy_text,
                    strings.action_copy,
                ))
            })
            .child(actions::quote_button(theme, strings, quote_ref, quote_cb))
            .when_some(failed_remove, |r, (target, unsent, remove_cb)| {
                let tip = if strings.locale.is_zh() {
                    "移除失败消息"
                } else {
                    "Remove failed message"
                };
                r.child(dynamic(move || {
                    if !unsent.with(|ids| ids.contains(&target)) {
                        return view();
                    }
                    let target = target.clone();
                    let remove_cb = remove_cb.clone();
                    crate::ui::controls::peer_pressable(theme, tip, move || {
                        remove_cb(target.clone())
                    })
                    .test_id("bubble-remove-failed")
                    .cursor_pointer()
                    .w(px(22.0))
                    .h(px(22.0))
                    .rounded(px(crate::ui::theme::RADIUS_CHIP))
                    .items_center()
                    .justify_center()
                    .hover(move |s| s.bg(p.paper_hover))
                    .child(peer_icon(
                        PeerIconName::Trash,
                        12.0,
                        p.graphite_mute,
                    ))
                }))
            }),
    );
    if let Some(input) = msg.input_id.clone()
        && let Some(check) = use_context::<super::recovery::InlineCheck>()
    {
        result = result.child(super::recovery::inline_check(
            theme,
            strings.locale.is_zh(),
            input,
            check,
        ));
    }
    if let Some(details) = details {
        result = result.child(details);
    }
    result
}

#[derive(Clone, Copy)]
pub(crate) struct LiveMarkdown {
    pub(super) wide: bool,
    pub(super) source: Memo<Option<String>>,
    pub(super) prefix: Memo<Vec<super::markdown::KeyedSegment>>,
    pub(super) raw: Memo<String>,
}
/// Shared translucent bot reply bubble surface for main chat, group threads, and workers.
pub(crate) fn bot_bubble_bg(theme: FrostTheme) -> nsh_core::color::Hsla {
    nsh_core::color::white().opacity(if theme.is_dark() { 0.045 } else { 0.72 })
}

/// Renders a Bot reply row:
/// - Plain text bubble uses `fit-content; max-width: 100%` (`.self_start().max_w_full()`)
///   so short replies hug their text without stretching empty boxes;
/// - Rich Markdown / tables / code / Canvas / Mermaid expand up to 100% width;
/// - Structured cards (`DecisionGate`, `ToolApproval`, `MatterAnchor`, `Handoff`, `Failure`)
///   are strictly `w_full()`;
/// - Includes collapsed ADR 162 quiet orchestration rail & borderless `MessageActionBar`.
#[allow(clippy::too_many_arguments)]
pub(super) fn bot_message_bubble(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    bot_name: &str,
    msg: &ConversationMessage,
    highlighted: bool,
    live_placeholder_chars: Option<usize>,
    live: Option<LiveMarkdown>,
    airspace: OverlayAirspaceCoordinator,
    callbacks: &MessageRowCallbacks,
) -> View {
    reply_content(
        theme,
        strings,
        bot_name,
        msg,
        highlighted,
        live_placeholder_chars,
        live,
        airspace,
        callbacks.on_open_link.clone(),
        callbacks.on_expand_canvas.clone(),
        callbacks.on_quote.clone(),
        callbacks.on_jump_message.clone(),
        Some(&callbacks.cards),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn reply_content(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    bot_name: &str,
    msg: &ConversationMessage,
    highlighted: bool,
    live_placeholder_chars: Option<usize>,
    live: Option<LiveMarkdown>,
    airspace: OverlayAirspaceCoordinator,
    on_open_link: Rc<dyn Fn(String)>,
    on_expand_canvas: crate::ui::canvas::ExpandCanvas,
    quote_cb: Rc<dyn Fn(QuoteReference)>,
    jump: Rc<dyn Fn(String)>,
    cards: Option<&CardCallbacks>,
) -> View {
    let p = theme.get().palette();

    let wide = live.map_or_else(|| contains_wide_markdown_blocks(&msg.content), |m| m.wide);
    let trimmed = msg.content.trim();
    let has_text = live.is_some() || !trimmed.is_empty();

    let mut outer = view()
        .test_id(&format!("bubble-{}", msg.id))
        .w_full()
        .flex_col()
        .items_start()
        .gap(px(8.0));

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
                bot_bubble_bg(theme.get())
            })
            .flex_col()
            .gap(px(6.0));
        if wide {
            bubble = bubble.w_full();
        }
        if let Some(quote) = &msg.quote {
            let author = if strings.locale.is_zh() { "你" } else { "You" };
            bubble = bubble.child(quote_link(
                theme,
                author,
                quote,
                &format!("reply-quote-{}", msg.id),
                jump,
            ));
        }
        bubble = if let Some(active) = live {
            bubble.child(super::markdown::streaming_segments_view(
                theme,
                strings,
                active.prefix,
                active.source,
                airspace,
                on_open_link.clone(),
                on_expand_canvas.clone(),
            ))
        } else {
            bubble.child(rich_markdown_view(
                theme,
                strings,
                &msg.content,
                msg.streaming,
                airspace,
                on_open_link,
                on_expand_canvas,
            ))
        };
        outer = outer.child(bubble);
    } else if msg.streaming && msg.cards.is_empty() && cards.is_none() && msg.quiet_steps.is_empty()
    {
        outer = outer.child(preparing_reply(theme, strings, msg));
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
            msg,
            effective_placeholder,
        ));
    }

    // Structured cards always take 100% width.
    if !msg.cards.is_empty()
        && let Some(cards) = cards
    {
        outer = outer.child(anchored_cards(
            theme,
            strings,
            &msg.cards,
            cards,
            msg.reply_to.first().cloned(),
        ));
    }

    // Borderless MessageActionBar (copy, quote reply, toggle details — zero borders).
    let copy_text = msg.content.clone();

    let quote_ref = QuoteReference {
        message_id: msg.id.clone(),
        sender_name: bot_name.to_owned(),
        excerpt: sanitize_visible_prose(&msg.content)
            .chars()
            .take(120)
            .collect(),
    };
    let ts_label = msg.timestamp_label.clone();
    if has_text {
        let (copy, quote) = if let Some(active) = live {
            actions::streaming_actions(theme, strings, active.raw, quote_ref, quote_cb)
        } else {
            (
                actions::copy_button(theme, strings, copy_text, strings.action_copy),
                actions::quote_button(theme, strings, quote_ref, quote_cb),
            )
        };
        outer = outer.child(
            view()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .px(px(2.0))
                .child(copy)
                .child(quote)
                .child(actions::details(theme, strings, msg, airspace))
                .when(!ts_label.is_empty(), |r| {
                    r.child(
                        text(ts_label)
                            .pl(px(4.0))
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(p.graphite_fade),
                    )
                }),
        );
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

#[cfg(test)]
mod shimmer_tests {
    use super::*;
    use nsh_core::MountItem;
    use std::time::Duration;

    #[component]
    fn PreparingHarness() -> impl IntoElement {
        let theme = signal(FrostTheme::Paper);
        let strings = crate::ui::i18n::UiStrings::for_locale(crate::ui::i18n::Locale::ZhCn);
        let msg = ConversationMessage {
            id: "pending-1".into(),
            role: crate::rpc::ConversationRole::Assistant,
            runtime_kind: Some("claude".into()),
            ..ConversationMessage::default()
        };
        preparing_reply(theme, strings, &msg)
    }

    #[test]
    fn preparing_reply_uses_bg_clip_text_shimmer_and_falls_back_under_reduce_motion() {
        for reduced_motion in [false, true] {
            let mut cfg =
                nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<PreparingHarness>());
            cfg.environment.os = nsh_core::platform::Os::MacOs;
            cfg.environment.os_version = (26, 0);
            cfg.environment.reduce_motion = reduced_motion;
            // Freeze display frames while inspecting the first committed style.
            // An active shimmer need never grant a 40ms gap between updates.
            cfg.clock = nsh_engine::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
            let mut app = nsh_testing::Headless::start(cfg).unwrap();
            let mut styles = std::collections::HashMap::new();
            let mut batch = app.next_batch(Duration::from_secs(2));
            while let Some(b) = batch {
                for item in b.items {
                    if let MountItem::ViewStyle { id, style } = item {
                        styles.insert(id, style);
                    }
                }
                batch = app.next_batch(Duration::from_millis(40));
            }
            let nodes = app.screen().layout_nodes();
            let shimmer = nodes
                .iter()
                .find(|n| n.test_id.as_deref() == Some("thinking-shimmer-text"));
            let static_node = nodes
                .iter()
                .find(|n| n.test_id.as_deref() == Some("thinking-static-text"));
            if reduced_motion {
                assert!(shimmer.is_none(), "reduce motion must disable shimmer text");
                let node = static_node.expect("static thinking label mounted");
                assert!(
                    styles
                        .get(&node.id)
                        .and_then(|s| s.effects.as_ref())
                        .is_none_or(|e| !e.background_clip_text)
                );
            } else {
                let node = shimmer.expect("shimmer thinking label mounted");
                assert!(static_node.is_none());
                let style = styles.get(&node.id).expect("shimmer text style recorded");
                assert!(
                    style
                        .effects
                        .as_ref()
                        .is_some_and(|e| e.background_clip_text),
                    "shimmer label must enable native background_clip_text (#7362)"
                );
            }
        }
    }
}
