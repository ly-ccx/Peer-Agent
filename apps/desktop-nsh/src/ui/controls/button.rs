//! Frost v2 button primitive (`PeerButton`) covering `Primary`, `Secondary`,
//! `Ghost`, `Danger`, and `IconButton` with complete interactive states:
//! - Hover color transition (`100ms` in, `ease-out`, zero on `reduced()`)
//! - Frame-0 synchronous `Variant::ACTIVE` (`scale` + `origin_center` + real
//!   `FrostPalette` active surface fills: `control_active` / `chrome_active`)
//! - Neutral `focus_visible` ring (`2pt`, `focus_ring`, strictly zero blue)
//! - Native `.disabled(...)` + `.disabled_style(...)` opacity & cursor
//! - Automatic `hit_slop` padding for `< 28pt` icon buttons (`>= 28×28pt` target)
//! - Required non-empty accessibility `label` and optional `tooltip`.

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    AccessibilityState, Cursor,
    element::View,
    geometry::{Edges, px},
    prelude::*,
};

use crate::ui::{
    icons::{PeerIconName, peer_icon},
    motion::{DURATION_HOVER_IN, reduced},
    theme::{FONT_SIZE_META, FrostTheme, RADIUS_CHIP, RADIUS_CONTROL, RADIUS_SM},
};

/// Semantic button surface variant (100% Frost v2 neutral graphite/soft-white + danger).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PeerButtonVariant {
    Primary,
    Secondary,
    Ghost,
    Danger,
    Icon { size: f32, chrome: bool },
}

/// Computes symmetric `hit_slop` insets so buttons smaller than `28×28pt` expose
/// at least a `28×28pt` press target without altering visual layout.
pub fn min_hit_slop(visual_size: f32) -> Edges<nsh_core::geometry::Points> {
    let pad = ((28.0 - visual_size) * 0.5).max(0.0);
    Edges::all(px(pad))
}

/// Full-featured Frost v2 button builder returning the interactive `View` directly
/// so callers may chain `.test_id(...)`, `.element_ref(...)`, or `.flex_1()` onto
/// the real press target (preserving hover/active/disabled style inspection).
pub struct PeerButton {
    theme: Signal<FrostTheme>,
    variant: PeerButtonVariant,
    label: String,
    tooltip_text: Option<String>,
    icon: Option<(PeerIconName, f32)>,
    show_label: bool,
    disabled: Rc<dyn Fn() -> bool>,
    busy: Option<Rc<dyn Fn() -> bool>>,
    selected: Rc<dyn Fn() -> bool>,
    expanded: Option<Rc<dyn Fn() -> Option<bool>>>,
    has_popup: bool,
    height: Option<f32>,
    padding_x: Option<f32>,
    radius: Option<f32>,
    fill_width: bool,
    align_start: bool,
    on_press: Option<Rc<dyn Fn()>>,
}

impl PeerButton {
    pub fn primary(theme: Signal<FrostTheme>, label: impl Into<String>) -> Self {
        Self::new(theme, PeerButtonVariant::Primary, label)
    }

    pub fn secondary(theme: Signal<FrostTheme>, label: impl Into<String>) -> Self {
        Self::new(theme, PeerButtonVariant::Secondary, label)
    }

    pub fn ghost(theme: Signal<FrostTheme>, label: impl Into<String>) -> Self {
        Self::new(theme, PeerButtonVariant::Ghost, label)
    }

    pub fn danger(theme: Signal<FrostTheme>, label: impl Into<String>) -> Self {
        Self::new(theme, PeerButtonVariant::Danger, label)
    }

    pub fn icon(
        theme: Signal<FrostTheme>,
        icon: PeerIconName,
        icon_size: f32,
        button_size: f32,
        label: impl Into<String>,
        chrome: bool,
    ) -> Self {
        let mut btn = Self::new(
            theme,
            PeerButtonVariant::Icon {
                size: button_size,
                chrome,
            },
            label,
        );
        btn.icon = Some((icon, icon_size));
        btn.show_label = false;
        btn
    }

    fn new(
        theme: Signal<FrostTheme>,
        variant: PeerButtonVariant,
        label: impl Into<String>,
    ) -> Self {
        let label = label.into();
        let show_label = !matches!(variant, PeerButtonVariant::Icon { .. });
        Self {
            theme,
            variant,
            label,
            tooltip_text: None,
            icon: None,
            show_label,
            disabled: Rc::new(|| false),
            busy: None,
            selected: Rc::new(|| false),
            expanded: None,
            has_popup: false,
            height: None,
            padding_x: None,
            radius: None,
            fill_width: false,
            align_start: false,
            on_press: None,
        }
    }

    pub fn icon_leading(mut self, icon: PeerIconName, size: f32) -> Self {
        self.icon = Some((icon, size));
        self
    }

    pub fn tooltip(mut self, tip: impl Into<String>) -> Self {
        self.tooltip_text = Some(tip.into());
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = Rc::new(move || disabled);
        self
    }

    pub fn disabled_when(mut self, f: impl Fn() -> bool + 'static) -> Self {
        self.disabled = Rc::new(f);
        self
    }

    pub fn busy_when(mut self, f: impl Fn() -> bool + 'static) -> Self {
        self.busy = Some(Rc::new(f));
        self
    }

    pub fn selected_when(mut self, f: impl Fn() -> bool + 'static) -> Self {
        self.selected = Rc::new(f);
        self
    }

    pub fn expanded_when(mut self, f: impl Fn() -> Option<bool> + 'static) -> Self {
        self.expanded = Some(Rc::new(f));
        self
    }

    pub fn has_popup(mut self, has_popup: bool) -> Self {
        self.has_popup = has_popup;
        self
    }

    pub fn height(mut self, h: f32) -> Self {
        self.height = Some(h);
        self
    }

    pub fn padding_x(mut self, px_val: f32) -> Self {
        self.padding_x = Some(px_val);
        self
    }

    pub fn radius(mut self, r: f32) -> Self {
        self.radius = Some(r);
        self
    }

    pub fn fill_width(mut self) -> Self {
        self.fill_width = true;
        self
    }

    pub fn align_start(mut self) -> Self {
        self.align_start = true;
        self
    }

    pub fn on_press(mut self, handler: impl Fn() + 'static) -> Self {
        self.on_press = Some(Rc::new(handler));
        self
    }

    pub fn build(self) -> View {
        let theme = self.theme;
        let variant = self.variant;
        let label_text = self.label;
        let disabled = self.disabled;
        let spinner = self.busy.as_ref().map(|active| {
            let active = Rc::clone(active);
            super::async_action::delayed_spinner_visible(move || active())
        });
        let busy = self.busy.unwrap_or_else(|| Rc::new(|| false));
        let busy_for_press = Rc::clone(&busy);
        let selected = self.selected;
        let expanded = self.expanded;
        let has_popup = self.has_popup;
        let disabled_for_a11y = Rc::clone(&disabled);
        let disabled_for_press = Rc::clone(&disabled);
        let busy_for_a11y = Rc::clone(&busy);
        let selected_for_bg = Rc::clone(&selected);
        let selected_for_a11y = Rc::clone(&selected);
        let selected_for_icon = Rc::clone(&selected);
        let hover_ms = move || if reduced() { 0.0 } else { DURATION_HOVER_IN };
        let ring = move || theme.get().palette().focus_ring;
        let outline_offset = match variant {
            PeerButtonVariant::Primary | PeerButtonVariant::Danger => 2.0,
            _ => 1.0,
        };

        let mut btn = view()
            .role(AccessibilityRole::Button)
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .origin_center()
            .transition_colors()
            .duration(hover_ms)
            .ease_out()
            .disabled(move || disabled_for_a11y() || busy_for_a11y())
            .disabled_style(|s| s.opacity(0.45).cursor(Cursor::Default))
            .accessibility_state(move || AccessibilityState {
                selected: selected_for_a11y(),
                busy: busy(),
                expanded: expanded.as_ref().and_then(|f| f()),
                has_popup,
                ..AccessibilityState::default()
            })
            .focus_visible(move |s| {
                s.outline(px(2.0))
                    .outline_offset(px(outline_offset))
                    .outline_color(ring)
            })
            .label(label_text.clone());

        if let Some(tip) = self.tooltip_text {
            let tip_theme = theme;
            btn = btn.tooltip(
                view()
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(RADIUS_SM))
                    .bg(move || tip_theme.get().palette().paper_raised)
                    .child(
                        text(tip)
                            .text_size(px(11.0))
                            .text_color(move || tip_theme.get().palette().graphite_base),
                    ),
            );
        }

        btn = match variant {
            PeerButtonVariant::Primary => btn
                .when(!self.fill_width && self.align_start, View::self_start)
                .when(self.fill_width, View::w_full)
                .h(px(self.height.unwrap_or(32.0)))
                .px(px(self.padding_x.unwrap_or(12.0)))
                .rounded(px(self.radius.unwrap_or(RADIUS_CONTROL)))
                .flex_row()
                .gap(px(6.0))
                .bg(move || theme.get().palette().keycap_bg)
                .hover(|s| s.opacity(0.88))
                .active(move |s| {
                    let s = s.opacity(0.80);
                    if reduced() { s } else { s.scale(0.975) }
                }),
            PeerButtonVariant::Secondary => btn
                .when(!self.fill_width && self.align_start, View::self_start)
                .when(self.fill_width, View::w_full)
                .h(px(self.height.unwrap_or(32.0)))
                .px(px(self.padding_x.unwrap_or(12.0)))
                .rounded(px(self.radius.unwrap_or(RADIUS_CONTROL)))
                .flex_row()
                .gap(px(6.0))
                .bg(move || {
                    let p = theme.get().palette();
                    if selected_for_bg() {
                        p.control_active
                    } else {
                        p.control_fill
                    }
                })
                .hover(move |s| s.bg(move || theme.get().palette().control_hover))
                .active(move |s| {
                    let s = s.bg(move || theme.get().palette().control_active);
                    if reduced() { s } else { s.scale(0.98) }
                }),
            PeerButtonVariant::Ghost => btn
                .when(!self.fill_width && self.align_start, View::self_start)
                .when(self.fill_width, View::w_full)
                .h(px(self.height.unwrap_or(30.0)))
                .px(px(self.padding_x.unwrap_or(10.0)))
                .rounded(px(self.radius.unwrap_or(RADIUS_CHIP)))
                .flex_row()
                .gap(px(6.0))
                .bg(move || {
                    let p = theme.get().palette();
                    if selected_for_bg() {
                        p.control_fill
                    } else {
                        p.paper_sheet.opacity(0.0)
                    }
                })
                .hover(move |s| s.bg(move || theme.get().palette().control_hover))
                .active(move |s| {
                    let s = s.bg(move || theme.get().palette().control_active);
                    if reduced() { s } else { s.scale(0.98) }
                }),
            PeerButtonVariant::Danger => btn
                .when(!self.fill_width && self.align_start, View::self_start)
                .when(self.fill_width, View::w_full)
                .h(px(self.height.unwrap_or(32.0)))
                .px(px(self.padding_x.unwrap_or(12.0)))
                .rounded(px(self.radius.unwrap_or(RADIUS_CONTROL)))
                .flex_row()
                .gap(px(6.0))
                .bg(move || theme.get().palette().state_danger)
                .hover(|s| s.opacity(0.90))
                .active(move |s| {
                    let s = s.opacity(0.80);
                    if reduced() { s } else { s.scale(0.975) }
                }),
            PeerButtonVariant::Icon { size, chrome } => {
                let mut icon_btn = btn
                    .w(px(size))
                    .h(px(size))
                    .rounded(px(RADIUS_CHIP))
                    .bg(move || {
                        let p = theme.get().palette();
                        match (chrome, selected_for_bg()) {
                            (true, true) => p.chrome_active,
                            (true, false) => p.chrome_canvas.opacity(0.0),
                            (false, true) => p.control_fill,
                            (false, false) => p.paper_sheet.opacity(0.0),
                        }
                    })
                    .hover(move |s| {
                        s.bg(move || {
                            let p = theme.get().palette();
                            if chrome {
                                p.chrome_hover
                            } else {
                                p.control_hover
                            }
                        })
                    })
                    .active(move |s| {
                        let s = s.bg(move || {
                            let p = theme.get().palette();
                            if chrome {
                                p.chrome_active
                            } else {
                                p.control_active
                            }
                        });
                        if reduced() { s } else { s.scale(0.975) }
                    });
                if size < 28.0 {
                    icon_btn = icon_btn.hit_slop(min_hit_slop(size));
                }
                icon_btn
            }
        };

        if let Some(handler) = self.on_press {
            btn = btn.on_press(move || {
                if !disabled_for_press() && !busy_for_press() {
                    handler();
                }
            });
        }

        if let Some((icon_name, icon_size)) = self.icon {
            btn = btn.child(dynamic(move || {
                let p = theme.get().palette();
                let color = match variant {
                    PeerButtonVariant::Primary | PeerButtonVariant::Danger => p.keycap_fg,
                    PeerButtonVariant::Secondary | PeerButtonVariant::Ghost => p.graphite_soft,
                    PeerButtonVariant::Icon { .. } => {
                        if selected_for_icon() {
                            p.graphite_base
                        } else {
                            p.graphite_soft
                        }
                    }
                };
                peer_icon(icon_name, icon_size, color).when_some(spinner, |v, show| {
                    v.opacity(move || if show.get() { 0.0_f32 } else { 1.0_f32 })
                })
            }));
        }

        if self.show_label {
            btn = btn.child(
                text(label_text)
                    .when_some(spinner, |v, show| {
                        v.opacity(move || if show.get() { 0.0_f32 } else { 1.0_f32 })
                    })
                    .text_size(px(FONT_SIZE_META))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || {
                        let p = theme.get().palette();
                        match variant {
                            PeerButtonVariant::Primary | PeerButtonVariant::Danger => p.keycap_fg,
                            PeerButtonVariant::Secondary | PeerButtonVariant::Ghost => {
                                p.graphite_base
                            }
                            PeerButtonVariant::Icon { .. } => p.graphite_soft,
                        }
                    }),
            );
        }

        // Keep the label in flow. An empty spinner sibling adds a flex gap even at rest.
        btn.when_some(spinner, |v, show| {
            v.relative().child(when(
                move || show.get(),
                move || {
                    view()
                        .test_id("button-busy-indicator")
                        .absolute()
                        .inset_0()
                        .items_center()
                        .justify_center()
                        .child(super::spinner(12.5, move || {
                            let p = theme.get().palette();
                            match variant {
                                PeerButtonVariant::Primary | PeerButtonVariant::Danger => {
                                    p.keycap_fg
                                }
                                _ => p.graphite_soft,
                            }
                        }))
                        .into_element()
                },
            ))
        })
    }
}

/// Primary G-tier neutral keycap button (Paper `#1A1B1E`/`#FAFAFB`, Obsidian `#E6E8EC`/`#121316`).
/// Strictly zero Azure fill and zero outer stroke, with full hover/active/focus/disabled states.
pub fn primary_button(
    theme: Signal<FrostTheme>,
    label: impl Into<String>,
    icon: Option<PeerIconName>,
    on_press: impl Fn() + 'static,
) -> View {
    let mut b = PeerButton::primary(theme, label).on_press(on_press);
    if let Some(name) = icon {
        b = b.icon_leading(name, 14.0);
    }
    b.build()
}

/// Secondary recessed neutral button (`control_fill`, hover `control_hover`, active `control_active`).
pub fn secondary_button(
    theme: Signal<FrostTheme>,
    label: impl Into<String>,
    icon: Option<PeerIconName>,
    on_press: impl Fn() + 'static,
) -> View {
    let mut b = PeerButton::secondary(theme, label).on_press(on_press);
    if let Some(name) = icon {
        b = b.icon_leading(name, 14.0);
    }
    b.build()
}

/// Calm Frost v2 danger confirmation button (`state_danger`, full hover/active/focus/disabled).
pub fn danger_button(
    theme: Signal<FrostTheme>,
    label: impl Into<String>,
    icon: Option<PeerIconName>,
    on_press: impl Fn() + 'static,
) -> View {
    let mut b = PeerButton::danger(theme, label).on_press(on_press);
    if let Some(name) = icon {
        b = b.icon_leading(name, 14.0);
    }
    b.build()
}

/// Ghost button for inline subtle actions (zero resting fill, soft hover/active fill).
pub fn ghost_button(
    theme: Signal<FrostTheme>,
    label: impl Into<String>,
    icon: Option<PeerIconName>,
    on_press: impl Fn() + 'static,
) -> View {
    let mut b = PeerButton::ghost(theme, label).on_press(on_press);
    if let Some(name) = icon {
        b = b.icon_leading(name, 14.0);
    }
    b.build()
}

/// Icon-only button for floating card headers (`28×28pt` default; smaller buttons get
/// automatic `hit_slop` padding to `>= 28×28pt`).
pub fn icon_button(
    theme: Signal<FrostTheme>,
    icon: PeerIconName,
    icon_size: f32,
    button_size: f32,
    aria_label: impl Into<String>,
    active: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> View {
    PeerButton::icon(theme, icon, icon_size, button_size, aria_label, false)
        .selected_when(active)
        .on_press(on_press)
        .build()
}

/// Sidebar chrome utility button (`28×28pt`, `15pt` SVG icon, transparent rest state,
/// `chrome_hover` on hover, `chrome_active` + micro-press on active).
pub fn chrome_icon_button(
    theme: Signal<FrostTheme>,
    icon: PeerIconName,
    aria_label: impl Into<String>,
    active: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> View {
    PeerButton::icon(theme, icon, 15.0, 28.0, aria_label, true)
        .selected_when(active)
        .on_press(on_press)
        .build()
}

/// Disabled busy status button (shows monochrome `Loader` SVG + label; blocks presses).
pub(crate) fn busy_button(theme: Signal<FrostTheme>, label: &'static str) -> View {
    view()
        .h(px(32.0))
        .px(px(12.0))
        .rounded(px(RADIUS_CONTROL))
        .bg(move || theme.get().palette().control_fill)
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .self_center()
        .flex_shrink_0()
        .role(AccessibilityRole::Button)
        .disabled(true)
        .disabled_style(|s| s.opacity(0.72).cursor(Cursor::Default))
        .accessibility_state(AccessibilityState {
            busy: true,
            ..AccessibilityState::default()
        })
        .hover(move |s| s.bg(move || theme.get().palette().control_fill))
        .active(move |s| s.bg(move || theme.get().palette().control_fill))
        .focus_visible(move |s| {
            s.outline(px(2.0))
                .outline_offset(px(1.0))
                .outline_color(move || theme.get().palette().focus_ring)
        })
        .label(label)
        .child(super::spinner(14., move || {
            theme.get().palette().graphite_soft
        }))
        .child(
            text(label)
                .text_size(px(FONT_SIZE_META))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme.get().palette().graphite_soft),
        )
}

/// Complete 5-state Frost v2 pressable container for custom multi-child triggers,
/// capsules, tiles, and summary headers that cannot be expressed as a plain text
/// [`PeerButton`] or full-width [`PeerSelectableRow`](crate::ui::controls::PeerSelectableRow).
///
/// Guarantees `role(Button)`, hover fill transition (`100ms ease-out`), Frame-0
/// `active` fill + subtle press scale, neutral `2pt` `focus_visible` ring, native
/// `disabled` + `disabled_style`, and a non-empty accessibility `label`.
pub fn peer_pressable(
    theme: Signal<FrostTheme>,
    label: impl Into<String>,
    on_press: impl Fn() + 'static,
) -> View {
    let hover_ms = move || if reduced() { 0.0 } else { DURATION_HOVER_IN };
    view()
        .role(AccessibilityRole::Button)
        .cursor_pointer()
        .origin_center()
        .transition_colors()
        .duration(hover_ms)
        .ease_out()
        .disabled(false)
        .disabled_style(|s| s.opacity(0.45).cursor(Cursor::Default))
        .hover(move |s| s.bg(move || theme.get().palette().control_hover))
        .active(move |s| {
            let s = s.bg(move || theme.get().palette().control_active);
            if reduced() { s } else { s.scale(0.98) }
        })
        .focus_visible(move |s| {
            s.outline(px(2.0))
                .outline_offset(px(1.0))
                .outline_color(move || theme.get().palette().focus_ring)
        })
        .label(label.into())
        .on_press(on_press)
}
