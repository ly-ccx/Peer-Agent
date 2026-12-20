//! Frost v2 atomic UI primitives: floating cards, borderless segmented controls,
//! G-tier neutral keycap buttons, boolean switch/checkbox controls, choice strips,
//! status dots, and empty states.
//!
//! All colors come exclusively from [`FrostPalette`] (zero bare hex literals,
//! zero blue focus rings, zero Azure CTA fills, zero borders on segmented
//! controls, chips, badges, or popup menu items).

#![forbid(unsafe_code)]

use nsh_core::{color::Hsla, element::View, geometry::px, prelude::*};

use crate::ui::{
    icons::{PeerIconName, peer_icon},
    theme::{
        FONT_SIZE_BODY, FONT_SIZE_META, FONT_SIZE_MICRO, FONT_SIZE_TITLE, FrostPalette, FrostTheme,
        RADIUS_CHIP, RADIUS_CONTROL, RADIUS_DETAIL, RADIUS_PANEL, RADIUS_PILL, RADIUS_POPOVER,
        RADIUS_ROW, RADIUS_SHEET, StatusTone, card_shadow, popover_shadow, segment_active_shadow,
    },
};

/// Floating Paper/Obsidian surface card (center chat sheet or right `工作现场` panel)
/// with reactive Frost v2 Scene 1 shadow (`--shadow-card`).
pub fn floating_card(theme: Signal<FrostTheme>) -> View {
    view()
        .rounded(px(RADIUS_PANEL))
        .bg(move || theme.get().palette().paper_sheet)
        .border_1()
        .border_color(move || theme.get().palette().hairline)
        .overflow_hidden()
        .style_with(move |s| s.shadow(card_shadow(theme.get())))
}

/// Floating popover card (peek preview, context menu, dropdown) with reactive
/// Frost v2 Scene 2 shadow (`--shadow-popover`) and zero hard border box-in-box.
pub fn popover_card(theme: Signal<FrostTheme>) -> View {
    view()
        .rounded(px(RADIUS_POPOVER))
        .bg(move || theme.get().palette().paper_raised)
        .overflow_hidden()
        .style_with(move |s| s.shadow(popover_shadow(theme.get())))
}

/// Raised inner card section inside the right work panel or center paper surface
/// (zero shadow, calm 1px hairline, `14pt` sheet radius).
pub fn raised_section_card(theme: Signal<FrostTheme>) -> View {
    view()
        .rounded(px(RADIUS_SHEET))
        .bg(move || theme.get().palette().paper_raised)
        .border_1()
        .border_color(move || theme.get().palette().hairline)
        .overflow_hidden()
}

/// Icon-only button for floating card headers (`28×28pt` default, zero hard border,
/// hover soft fill, neutral Frost v2 focus ring, pure SVG icon).
pub fn icon_button(
    theme: Signal<FrostTheme>,
    icon: PeerIconName,
    icon_size: f32,
    button_size: f32,
    aria_label: impl Into<String>,
    active: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> View {
    let label_str = aria_label.into();
    let hover_bg = move || theme.get().palette().control_hover;
    let ring = move || theme.get().palette().focus_ring;

    view()
        .w(px(button_size))
        .h(px(button_size))
        .rounded(px(RADIUS_CHIP))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .bg(move || {
            let p = theme.get().palette();
            if active() {
                p.control_fill
            } else {
                p.paper_sheet.opacity(0.0)
            }
        })
        .hover(move |s| s.bg(hover_bg()))
        .focus_visible(move |s| {
            s.outline(px(2.0))
                .outline_offset(px(1.0))
                .outline_color(ring())
        })
        .on_press(on_press)
        .label(label_str)
        .child(dynamic(move || {
            let p = theme.get().palette();
            let color = if active() {
                p.graphite_base
            } else {
                p.graphite_soft
            };
            peer_icon(icon, icon_size, color)
        }))
}

/// Sidebar chrome utility button (`28×28pt`, `15pt` SVG icon, transparent rest state,
/// `chrome_hover` on hover, zero hard border).
pub fn chrome_icon_button(
    theme: Signal<FrostTheme>,
    icon: PeerIconName,
    aria_label: impl Into<String>,
    active: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> View {
    let label_str = aria_label.into();
    let hover_bg = move || theme.get().palette().chrome_hover;
    let ring = move || theme.get().palette().focus_ring;

    view()
        .w(px(28.0))
        .h(px(28.0))
        .rounded(px(RADIUS_CHIP))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .bg(move || {
            let p = theme.get().palette();
            if active() {
                p.chrome_active
            } else {
                p.chrome_canvas.opacity(0.0)
            }
        })
        .hover(move |s| s.bg(hover_bg()))
        .focus_visible(move |s| {
            s.outline(px(2.0))
                .outline_offset(px(1.0))
                .outline_color(ring())
        })
        .on_press(on_press)
        .label(label_str)
        .child(dynamic(move || {
            let p = theme.get().palette();
            let color = if active() {
                p.graphite_base
            } else {
                p.graphite_soft
            };
            peer_icon(icon, 15.0, color)
        }))
}

/// Primary G-tier neutral keycap button (Paper `#1A1B1E`/`#FAFAFB`, Obsidian `#E6E8EC`/`#121316`).
/// Strictly zero Azure fill and zero outer stroke.
pub fn primary_button(
    theme: Signal<FrostTheme>,
    label: impl Into<String>,
    icon: Option<PeerIconName>,
    on_press: impl Fn() + 'static,
) -> View {
    let label_text = label.into();
    let ring = move || theme.get().palette().focus_ring;
    let mut btn = view()
        .h(px(32.0))
        .px(px(12.0))
        .rounded(px(RADIUS_CONTROL))
        .bg(move || theme.get().palette().keycap_bg)
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .cursor_pointer()
        .focus_visible(move |s| {
            s.outline(px(2.0))
                .outline_offset(px(2.0))
                .outline_color(ring())
        })
        .on_press(on_press)
        .label(label_text.clone());

    if let Some(icon_name) = icon {
        btn = btn.child(dynamic(move || {
            peer_icon(icon_name, 14.0, theme.get().palette().keycap_fg)
        }));
    }

    btn.child(
        text(label_text)
            .text_size(px(FONT_SIZE_META))
            .font_weight(FontWeight::MEDIUM)
            .text_color(move || theme.get().palette().keycap_fg),
    )
}

/// Secondary recessed neutral button (`control_fill`, hover `control_hover`, zero border).
pub fn secondary_button(
    theme: Signal<FrostTheme>,
    label: impl Into<String>,
    icon: Option<PeerIconName>,
    on_press: impl Fn() + 'static,
) -> View {
    let label_text = label.into();
    let hover_bg = move || theme.get().palette().control_hover;
    let ring = move || theme.get().palette().focus_ring;
    let mut btn = view()
        .h(px(32.0))
        .px(px(12.0))
        .rounded(px(RADIUS_CONTROL))
        .bg(move || theme.get().palette().control_fill)
        .hover(move |s| s.bg(hover_bg()))
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .cursor_pointer()
        .focus_visible(move |s| {
            s.outline(px(2.0))
                .outline_offset(px(1.0))
                .outline_color(ring())
        })
        .on_press(on_press)
        .label(label_text.clone());

    if let Some(icon_name) = icon {
        btn = btn.child(dynamic(move || {
            peer_icon(icon_name, 14.0, theme.get().palette().graphite_soft)
        }));
    }

    btn.child(
        text(label_text)
            .text_size(px(FONT_SIZE_META))
            .font_weight(FontWeight::MEDIUM)
            .text_color(move || theme.get().palette().graphite_base),
    )
}

/// Frost v2 segmented control: soft borderless track + solid active fill chip
/// with subtle 1px lift and strictly zero stroke.
pub fn segmented_control<T: Copy + Eq + 'static>(
    theme: Signal<FrostTheme>,
    selected: Signal<T>,
    options: Vec<(T, String)>,
) -> View {
    let mut track = view()
        .p(px(3.0))
        .rounded(px(RADIUS_CONTROL))
        .bg(move || theme.get().palette().segment_track)
        .flex_row()
        .items_center()
        .gap(px(2.0));

    for (value, label_text) in options {
        let chip = view()
            .px(px(10.0))
            .py(px(4.0))
            .rounded(px(RADIUS_CHIP))
            .cursor_pointer()
            .bg(move || {
                let p = theme.get().palette();
                if selected.get() == value {
                    p.segment_active_bg
                } else {
                    p.segment_track.opacity(0.0)
                }
            })
            .style_with(move |s| {
                if selected.get() == value {
                    s.shadow(segment_active_shadow(theme.get()))
                } else {
                    s
                }
            })
            .on_press(move || selected.set(value))
            .label(label_text.clone())
            .child(
                text(label_text)
                    .text_size(px(FONT_SIZE_META))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || {
                        let p = theme.get().palette();
                        if selected.get() == value {
                            p.segment_active_fg
                        } else {
                            p.graphite_soft
                        }
                    }),
            );
        track = track.child(chip);
    }

    track
}

/// Frost v2 borderless choice strip (`ChoiceStrip.tsx` 1:1): G-tier keycap active pill
/// and soft recessed inactive pills, zero stroke.
pub fn choice_strip<T: Copy + Eq + 'static>(
    theme: Signal<FrostTheme>,
    selected: Signal<T>,
    options: Vec<(T, String)>,
) -> View {
    let mut row = view().flex_row().items_center().gap(px(6.0));
    for (value, label_text) in options {
        let item = view()
            .px(px(12.0))
            .py(px(5.0))
            .rounded(px(RADIUS_PILL))
            .cursor_pointer()
            .bg(move || {
                let p = theme.get().palette();
                if selected.get() == value {
                    p.keycap_bg
                } else {
                    p.control_fill
                }
            })
            .on_press(move || selected.set(value))
            .label(label_text.clone())
            .child(
                text(label_text)
                    .text_size(px(FONT_SIZE_META))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || {
                        let p = theme.get().palette();
                        if selected.get() == value {
                            p.keycap_fg
                        } else {
                            p.graphite_soft
                        }
                    }),
            );
        row = row.child(item);
    }
    row
}

/// Frost v2 boolean switch (`boolean-controls/Switch.tsx` 1:1):
/// neutral graphite/soft-white track (`36×20pt`), crisp `16×16pt` thumb, zero blue.
pub fn frost_switch(
    theme: Signal<FrostTheme>,
    checked: Signal<bool>,
    label_text: impl Into<String>,
) -> View {
    let title = label_text.into();
    let ring = move || theme.get().palette().focus_ring;

    view()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .cursor_pointer()
        .on_press(move || checked.update(|v| *v = !*v))
        .focus_visible(move |s| {
            s.outline(px(2.0))
                .outline_offset(px(2.0))
                .outline_color(ring())
        })
        .label(title.clone())
        .child(
            view()
                .w(px(36.0))
                .h(px(20.0))
                .p(px(2.0))
                .rounded(px(RADIUS_PILL))
                .flex_row()
                .items_center()
                .bg(move || {
                    let p = theme.get().palette();
                    if checked.get() {
                        p.switch_track_on
                    } else {
                        p.switch_track_off
                    }
                })
                .child(dynamic(move || {
                    let p = theme.get().palette();
                    let on = checked.get();
                    view()
                        .w_full()
                        .flex_row()
                        .items_center()
                        .when(on, |v| v.justify_end())
                        .when(!on, |v| v.justify_start())
                        .child(
                            view()
                                .w(px(16.0))
                                .h(px(16.0))
                                .rounded(px(RADIUS_PILL))
                                .bg(p.switch_thumb),
                        )
                })),
        )
        .child(
            text(title)
                .text_size(px(FONT_SIZE_META))
                .text_color(move || theme.get().palette().graphite_base),
        )
}

/// Frost v2 boolean checkbox (`boolean-controls/Checkbox.tsx` 1:1):
/// neutral charcoal/soft-white box with crisp SVG check icon, zero blue.
pub fn frost_checkbox(
    theme: Signal<FrostTheme>,
    checked: Signal<bool>,
    label_text: impl Into<String>,
) -> View {
    let title = label_text.into();
    let ring = move || theme.get().palette().focus_ring;

    view()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .cursor_pointer()
        .on_press(move || checked.update(|v| *v = !*v))
        .focus_visible(move |s| {
            s.outline(px(2.0))
                .outline_offset(px(2.0))
                .outline_color(ring())
        })
        .label(title.clone())
        .child(dynamic(move || {
            let p = theme.get().palette();
            let on = checked.get();
            if on {
                view()
                    .w(px(16.0))
                    .h(px(16.0))
                    .rounded(px(RADIUS_DETAIL))
                    .bg(p.keycap_bg)
                    .items_center()
                    .justify_center()
                    .child(peer_icon(PeerIconName::Check, 11.0, p.keycap_fg))
            } else {
                view()
                    .w(px(16.0))
                    .h(px(16.0))
                    .rounded(px(RADIUS_DETAIL))
                    .bg(p.paper_raised)
                    .border_1()
                    .border_color(p.hairline_strong)
            }
        }))
        .child(
            text(title)
                .text_size(px(FONT_SIZE_META))
                .text_color(move || theme.get().palette().graphite_base),
        )
}

/// Solid semantic status dot with optional surface cutout ring (for avatar corners
/// and Matter status indicators).
pub fn status_dot(
    tone: StatusTone,
    size_pt: f32,
    ring_color: Option<Hsla>,
    palette: FrostPalette,
) -> View {
    let dot = view()
        .w(px(size_pt))
        .h(px(size_pt))
        .rounded(px(RADIUS_PILL))
        .flex_shrink_0()
        .bg(palette.status_color(tone));

    if let Some(ring) = ring_color {
        view()
            .p(px(2.0))
            .rounded(px(RADIUS_PILL))
            .bg(ring)
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .child(dot)
    } else {
        dot
    }
}

/// Borderless neutral count/tag badge (`badge_neutral_bg` / `badge_neutral_fg`).
pub fn neutral_badge(theme: Signal<FrostTheme>, label_text: impl Into<String>) -> View {
    let text_val = label_text.into();
    view()
        .px(px(7.0))
        .py(px(2.0))
        .rounded(px(RADIUS_PILL))
        .bg(move || theme.get().palette().badge_neutral_bg)
        .items_center()
        .justify_center()
        .child(
            text(text_val)
                .text_size(px(FONT_SIZE_MICRO))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme.get().palette().badge_neutral_fg),
        )
}

/// Centered empty state (`EmptyState.tsx`) with subtle recessed icon tile and
/// two-line graphite hierarchy.
pub fn empty_state(
    theme: Signal<FrostTheme>,
    icon: PeerIconName,
    title: impl Into<String>,
    subtitle: impl Into<String>,
) -> View {
    let heading = title.into();
    let body = subtitle.into();

    view()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(8.0))
        .p(px(24.0))
        .child(
            view()
                .w(px(40.0))
                .h(px(40.0))
                .rounded(px(RADIUS_ROW))
                .bg(move || theme.get().palette().paper_sunken)
                .items_center()
                .justify_center()
                .child(dynamic(move || {
                    peer_icon(icon, 20.0, theme.get().palette().graphite_soft)
                })),
        )
        .child(
            text(heading)
                .text_size(px(FONT_SIZE_TITLE))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || theme.get().palette().graphite_base),
        )
        .child(
            text(body)
                .text_size(px(FONT_SIZE_BODY))
                .text_color(move || theme.get().palette().graphite_soft),
        )
}
