//! Acknowledgement belongs to the mounted action, never to a list index.
use crate::{
    rpc::{ConversationMessage, QuoteReference},
    ui::{
        airspace::OverlayAirspaceCoordinator,
        controls::icon_button,
        i18n::UiStrings,
        icons::{PeerIconName as Icon, peer_icon},
        surface_effects::{Panel, panel_palette, popover},
        theme::{FONT_SIZE_META, FONT_SIZE_MICRO, FrostTheme, RADIUS_CHIP},
    },
};
use nsh_core::{
    element::{ClipboardWrite, Spawned, View, overlay, timer},
    prelude::*,
};
use std::{cell::RefCell, rc::Rc, time::Duration};

enum Action {
    Copy(Box<dyn Fn() -> String>),
    Quote(Box<dyn Fn() -> QuoteReference>, Rc<dyn Fn(QuoteReference)>),
}
pub(crate) fn copy_button(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    content: String,
    label: &'static str,
) -> View {
    feedback(
        theme,
        strings,
        label,
        Action::Copy(Box::new(move || content.clone())),
    )
}
pub(crate) fn quote_button(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    mut quote: QuoteReference,
    submit: Rc<dyn Fn(QuoteReference)>,
) -> View {
    quote.excerpt = quote
        .excerpt
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    feedback(
        theme,
        strings,
        strings.action_quote,
        Action::Quote(Box::new(move || quote.clone()), submit),
    )
}
pub(super) fn streaming_actions(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    body: Memo<String>,
    mut_quote: QuoteReference,
    submit: Rc<dyn Fn(QuoteReference)>,
) -> (View, View) {
    let copy = feedback(
        theme,
        strings,
        strings.action_copy,
        Action::Copy(Box::new(move || body.get_untracked())),
    );
    let quote = feedback(
        theme,
        strings,
        strings.action_quote,
        Action::Quote(
            Box::new(move || {
                let mut q = mut_quote.clone();
                q.excerpt = super::markdown::sanitize_visible_prose(&body.get_untracked())
                    .chars()
                    .take(120)
                    .collect::<String>()
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                q
            }),
            submit,
        ),
    );
    (copy, quote)
}
fn feedback(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    label: &'static str,
    action: Action,
) -> View {
    let zh = strings.locale.is_zh();
    let (icon, success) = match action {
        Action::Copy(_) => (Icon::Copy, if zh { "已复制" } else { "Copied" }),
        Action::Quote(..) => (Icon::Quote, if zh { "已引用" } else { "Quoted" }),
    };
    let quoting = matches!(action, Action::Quote(..));
    let owner = match use_context::<crate::state::drafts::Key>() {
        Some(crate::state::drafts::Key::Bot(ws, _)) if quoting => {
            crate::ui::drafts::Resident::current(&ws)
        }
        _ => None,
    };
    let state = signal(None::<bool>);
    let opacity = nsh_core::element::animated_value(1.);
    let reduced = nsh_core::element::reduce_motion();
    let task = Rc::new(RefCell::new(None::<Spawned<()>>));
    let dispose = task.clone();
    cleanup(move || {
        if let Some(t) = dispose.take() {
            t.cancel()
        }
    });
    let press = move || {
        if let Some(t) = task.take() {
            t.cancel()
        }
        let alpha = opacity;
        alpha.set(1.);
        let mut selected = false;
        let write = match &action {
            Action::Quote(q, submit) => {
                let quote = q();
                submit(quote.clone());
                selected = owner.as_ref().is_none_or(|owner| owner.has_quote(&quote));
                None
            }
            Action::Copy(content) => {
                let s = content();
                Some((set_clipboard_text(s.clone()), s))
            }
        };
        task.replace(Some(spawn(async move {
            let ok = match write {
                None => selected,
                Some((answer, expected)) => match answer.await {
                    ClipboardWrite::Written => true,
                    ClipboardWrite::Requested => clipboard_text().await == expected,
                    _ => false,
                },
            };
            if state.try_set(Some(ok)) {
                timer(Duration::from_millis(1500)).await;
                if !reduced {
                    alpha
                        .timing(0.15, 75., nsh_core::element::Easing::EaseOut)
                        .await;
                }
                state.try_set(None);
                if !reduced {
                    alpha
                        .timing(1., 75., nsh_core::element::Easing::EaseOut)
                        .await;
                }
            }
        })));
    };
    let _ = (theme, state, icon, label, success, zh, opacity);
    crate::ui::controls::peer_pressable(theme, label, press)
        .w(px(24.))
        .h(px(24.))
        .hit_slop(crate::ui::controls::min_hit_slop(24.))
        .rounded(px(RADIUS_CHIP))
        .items_center()
        .justify_center()
        .active(move |s| {
            let s = s.bg(theme.get().palette().control_active);
            if crate::ui::motion::reduced() {
                s
            } else {
                s.scale(0.96)
            }
        })
        .label(move || {
            match state.get() {
                None => label,
                Some(true) => success,
                Some(false) if quoting => {
                    if zh {
                        "会话已变化，请重新引用"
                    } else {
                        "Conversation changed. Quote again."
                    }
                }
                Some(false) => {
                    if zh {
                        "复制失败"
                    } else {
                        "Copy failed"
                    }
                }
            }
            .to_owned()
        })
        .bind_opacity(&opacity)
        .child(dynamic(move || {
            let p = theme.get().palette();
            match state.get() {
                None => peer_icon(icon, 12.5, p.graphite_soft),
                Some(true) => peer_icon(Icon::Check, 16., p.state_success).test_id(success),
                Some(false) => peer_icon(Icon::ShieldAlert, 15., p.state_danger),
            }
        }))
}

pub(super) fn details(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    msg: &ConversationMessage,
    airspace: OverlayAirspaceCoordinator,
) -> View {
    let open = signal(false);
    let anchor = element_ref();
    let zh = strings.locale.is_zh();
    let rows = msg.details.rows(
        strings,
        msg.runtime_manifest_id
            .as_deref()
            .or(msg.runtime_kind.as_deref()),
        &msg.timestamp_label,
    );
    let close = move || {
        open.set(false);
        airspace.set_open("reply-details", false);
    };

    let pop_motion = crate::ui::motion::Presence::popover(move || open.get());
    let button = icon_button(
        theme,
        Icon::Info,
        12.5,
        24.,
        strings.action_details,
        move || open.get(),
        move || {
            if open.get_untracked() {
                close()
            } else {
                airspace.set_open("reply-details", true);
                open.set(true)
            }
        },
    )
    .element_ref(&anchor);
    button.child(when(
        move || pop_motion.mounted.get(),
        move || {
            cleanup(move || airspace.set_open("reply-details", false));
            let anchor_pos = signal(None);
            let height = signal(0_f32);
            effect(move || {
                let _viewport = nsh_core::element::window();
                let _task = spawn(async move {
                    anchor_pos.try_set(anchor.measure().await);
                });
            });
            let p = panel_palette(theme.get(), Panel::Composer);
            let mut card = popover(theme, Panel::Composer)
                .w_full()
                .flex_col()
                .p(px(15.))
                .gap(px(12.))
                .child(
                    text(if zh { "回复详情" } else { "Reply details" })
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.graphite_base),
                );
            for (name, value) in &rows {
                card = card.child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(12.))
                        .child(
                            text(*name)
                                .text_color(p.graphite_soft)
                                .text_size(px(FONT_SIZE_MICRO)),
                        )
                        .child(
                            view().flex_1().min_w_0().items_end().child(
                                text(value.clone())
                                    .text_size(px(FONT_SIZE_META))
                                    .text_color(p.graphite_base),
                            ),
                        ),
                );
            }
            overlay()
                .w_full()
                .h_full()
                .on_cancel(close)
                .child(
                    crate::ui::controls::PeerOverlayBackdrop::transparent(close)
                        .build()
                        .test_id("details-dismiss"),
                )
                .child(
                    view()
                        .absolute()
                        .test_id("reply-details")
                        .w(|| px(306_f32.min(nsh_core::element::window().width.0 - 20.)))
                        .on_layout(move |b: &nsh_core::Bounds<nsh_core::Points>| {
                            height.set(b.size.height.0)
                        })
                        .opacity(move || {
                            if anchor_pos.get().is_some() && height.get() > 0. {
                                1_f32
                            } else {
                                0_f32
                            }
                        })
                        .left(move || {
                            px(anchor_pos.get().map_or(10., |m| {
                                (m.page.x.0 - 12.).clamp(
                                    10.,
                                    (nsh_core::element::window().width.0 - 316.).max(10.),
                                )
                            }))
                        })
                        .top(move || {
                            px(anchor_pos.get().map_or(10., |m| {
                                let max =
                                    (nsh_core::element::window().height.0 - height.get() - 10.)
                                        .max(10.);
                                let below = m.page.y.0 + m.frame.size.height.0 + 6.;
                                if below <= max {
                                    below.max(10.)
                                } else {
                                    (m.page.y.0 - height.get() - 6.).clamp(10., max)
                                }
                            }))
                        })
                        .child(pop_motion.bind(card)),
                )
                .into_element()
        },
    ))
}
