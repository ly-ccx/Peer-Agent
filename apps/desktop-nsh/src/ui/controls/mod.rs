//! Frost v2 atomic UI primitives and unified micro-interaction library:
//! - [`button`][] — `PeerButton` (`Primary`/`Secondary`/`Ghost`/`Danger`/`Icon`) + legacy button helpers
//! - [`row`][] — `PeerSelectableRow` (5-state selectable rows, zero left accent bars)
//! - [`async_action`][] — `PeerAsyncAction` / `async_button` (5-state async machine + 180ms spinner delay)
//! - [`presence`][] — `PeerPresence` / `peer_collapse` / `peer_state_morph`
//! - [`feedback`][] — `NoticeBus` / `peer_feedback_toast` / `inline_confirm_icon`
//!
//! All colors come exclusively from [`FrostPalette`] (zero bare hex literals,
//! zero blue focus rings, zero Azure CTA fills, zero borders on segmented
//! controls, chips, badges, or popup menu items).

#![forbid(unsafe_code)]

pub mod async_action;
pub mod button;
pub mod feedback;
pub(crate) mod field_keys;
pub mod presence;
pub mod row;
#[cfg(test)]
mod theme_tests;

pub use async_action::{AsyncActionState, PeerAsyncAction, async_button, delayed_spinner};
pub(crate) use button::busy_button;
pub use button::{
    PeerButton, PeerButtonVariant, chrome_icon_button, danger_button, ghost_button, icon_button,
    min_hit_slop, peer_pressable, primary_button, secondary_button,
};
pub use feedback::{
    NoticeAction, NoticeBus, NoticeEvent, NoticeTone, inline_confirm_icon, peer_feedback_toast,
};
pub use presence::{
    PeerOverlayBackdrop, PeerPresence, peer_collapse, peer_collapse_with_header,
    peer_inline_presence, peer_overlay_content, peer_state_morph,
};
pub use row::{PeerSelectableRow, RowDensity, RowSurface};

// Peer Native OS Design System aliases (ADR 174, Item #739).
pub use self::{
    frost_checkbox as native_checkbox, frost_checkbox_on_change as native_checkbox_on_change,
    frost_slider as native_slider, frost_switch as native_switch,
    frost_switch_on_change as native_switch_on_change, raised_section_card as native_section_card,
};

use std::rc::Rc;

use nsh_core::{
    AccessibilityState, Cursor,
    color::Hsla,
    element::{View, input},
    geometry::{px, relative},
    prelude::*,
};

use crate::ui::{
    icons::{PeerIconName, peer_icon},
    motion::{DURATION_HOVER_IN, reduced},
    theme::{
        CURVE, CURVE_PILL, FONT_SIZE_BODY, FONT_SIZE_META, FONT_SIZE_MICRO, FONT_SIZE_TITLE,
        FrostPalette, FrostTheme, RADIUS_CHIP, RADIUS_CONTROL, RADIUS_DETAIL, RADIUS_INSET,
        RADIUS_PANEL, RADIUS_PILL, RADIUS_ROW, RADIUS_SHEET, StatusTone, glass_pill_shadow,
        popover_shadow, rim, segment_active_shadow,
    },
};

#[cfg(test)]
pub(crate) static LOADING_ANIMATIONS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// The 24-unit track and arc share a center. Rotate only the square icon,
/// never the button, label, or engine logo.
pub(crate) fn spinner(size: f32, color: impl IntoReactive<AdaptiveColor>) -> View {
    loading_motion(peer_icon(PeerIconName::Loader, size, color), true)
}

pub(crate) fn loading_pulse(node: View) -> View {
    loading_motion(node, false)
}

// NSH animation handles belong to the mounted loading branch. No global ticker.
pub(crate) fn motion_visible() -> bool {
    nsh_core::element::lifecycle() != nsh_core::platform::Lifecycle::Background
        && nsh_core::element::desktop::window_state().is_none_or(|s| s.visible && !s.minimized)
}

fn run_visible(anim: nsh_core::element::Animation) {
    effect(move || {
        if motion_visible() {
            drop(anim.start());
            let running = anim.clone();
            cleanup(move || running.stop());
        }
    });
}

fn loading_motion(node: View, rotate: bool) -> View {
    use nsh_core::element::{Animation, Easing, Timing, animated_value};
    if nsh_core::element::reduce_motion() {
        return node;
    }
    let value = animated_value(if rotate { 0. } else { 1. });
    let leg =
        |to, easing| Animation::timing(&value, to, Timing::new(1000., easing).frame_rate(30.));
    let anim = if rotate {
        leg(360., Easing::Linear)
    } else {
        Animation::sequence([leg(0.48, Easing::EaseInOut), leg(1., Easing::EaseInOut)])
    }
    .looped(None);
    run_visible(anim);
    #[cfg(test)]
    LOADING_ANIMATIONS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    cleanup(move || {
        #[cfg(test)]
        LOADING_ANIMATIONS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    });
    if rotate {
        node.bind_rotate(&value)
    } else {
        node.bind_opacity(&value)
    }
}

/// Floating Paper/Obsidian surface card (standalone resource window / showcase)
/// with borderless Peer Native OS lift and subtle top specular rim.
pub fn floating_card(theme: Signal<FrostTheme>) -> View {
    view()
        .rounded(px(RADIUS_PANEL))
        .border_curve(crate::ui::theme::CURVE)
        .bg(move || theme.get().palette().paper_sheet)
        .overflow_hidden()
        .style_with(move |s| {
            let t = theme.get();
            let p_sh = popover_shadow(t);
            let r_sh = rim(t);
            s.shadow([p_sh[0], p_sh[1], r_sh[0]])
        })
}

/// Floating popover card (modals, drawers, dropdowns) backed by native OS glass/material
/// with reactive fallback to solid `paper_raised` + `popover_shadow` (zero hard border).
pub fn popover_card(theme: Signal<FrostTheme>) -> View {
    crate::ui::surface_effects::popover(theme, crate::ui::surface_effects::Panel::Composer)
}

/// Raised borderless L1 section card inside Settings Center, drawers, or content surfaces
/// (zero hard border, crisp luminance lift over `paper_sheet`, `14pt` sheet radius).
pub fn raised_section_card(theme: Signal<FrostTheme>) -> View {
    view()
        .rounded(px(RADIUS_SHEET))
        .border_curve(crate::ui::theme::CURVE)
        .bg(move || theme.get().palette().paper_raised)
        .overflow_hidden()
}

/// Frost v2 segmented control: soft borderless track + solid active fill chip
/// with subtle 1px lift and strictly zero stroke.
pub fn segmented_control<T: Copy + Eq + 'static>(
    theme: Signal<FrostTheme>,
    selected: Signal<T>,
    options: Vec<(T, String)>,
) -> View {
    segmented_control_on_change(theme, selected, options, Rc::new(|_| {}))
}

/// Frost v2 borderless segmented control with an explicit synchronous `on_change` callback
/// fired whenever the user selects an option (avoids outer `.on_press` wrappers that get
/// consumed by inner buttons).
pub fn segmented_control_on_change<T: Copy + Eq + 'static>(
    theme: Signal<FrostTheme>,
    selected: Signal<T>,
    options: Vec<(T, String)>,
    on_change: Rc<dyn Fn(T)>,
) -> View {
    segmented_with_palette(theme, FrostTheme::palette, selected, options, on_change)
}

thread_local! {
    static NEXT_SEGMENT_GLASS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Borderless segmented control for opaque paper surfaces (Settings / Workbench) whose
/// sliding active thumb uses single-layer interactive Liquid Glass on macOS 26+ (`#6571`).
/// Never use inside a `popover` / `popover_card` (those already own a glass surface).
pub fn segmented_glass_on_change<T: Copy + Eq + 'static>(
    theme: Signal<FrostTheme>,
    selected: Signal<T>,
    options: Vec<(T, String)>,
    on_change: Rc<dyn Fn(T)>,
) -> View {
    NEXT_SEGMENT_GLASS.with(|c| c.set(true));
    segmented_with_palette(theme, FrostTheme::palette, selected, options, on_change)
}

pub fn segmented_with_palette<T: Copy + Eq + 'static>(
    theme: Signal<FrostTheme>,
    palette: fn(FrostTheme) -> FrostPalette,
    selected: Signal<T>,
    options: Vec<(T, String)>,
    on_change: Rc<dyn Fn(T)>,
) -> View {
    let glass_thumb = NEXT_SEGMENT_GLASS.with(|c| c.replace(false));
    static NEXT_SEG_SCOPE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let scope_id: std::sync::Arc<str> = format!(
        "seg-{}",
        NEXT_SEG_SCOPE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
    .into();
    let thumb_key: std::sync::Arc<str> = "active-thumb".into();
    let morph =
        nsh_core::LayoutTransition::new(nsh_core::LayoutCurve::bezier(0.22, 1.0, 0.36, 1.0), 200.0);

    let mut track = view()
        .self_start()
        .max_w(percentage(1.0))
        .p(px(3.0))
        .rounded(px(RADIUS_CONTROL))
        .border_curve(CURVE)
        .shared_scope(Some(scope_id))
        .bg(move || palette(theme.get()).segment_track)
        .flex_row()
        .items_center()
        .gap(px(2.0));

    for (value, label_text) in options {
        let cb = Rc::clone(&on_change);
        let key = std::sync::Arc::clone(&thumb_key);
        let hover_ms = move || if reduced() { 0.0 } else { DURATION_HOVER_IN };
        let chip = view()
            .relative()
            .role(AccessibilityRole::Button)
            .px(px(if label_text.chars().count() >= 5 {
                14.
            } else {
                10.
            }))
            .py(px(4.0))
            .rounded(px(RADIUS_CHIP))
            .border_curve(CURVE)
            .cursor_pointer()
            .origin_center()
            .transition_colors()
            .duration(hover_ms)
            .ease_out()
            .disabled(false)
            .disabled_style(|s| s.opacity(0.45).cursor(Cursor::NotAllowed))
            .bg(move || palette(theme.get()).segment_track.opacity(0.0))
            // Keep the hover layer present even when selected. Removing it
            // loses a stationary pointer until the next mouse event.
            .hover(move |s| {
                s.bg(move || {
                    let p = palette(theme.get());
                    if selected.get() == value {
                        p.segment_track.opacity(0.0)
                    } else {
                        p.control_hover
                    }
                })
            })
            .active(move |s| {
                let s = s.bg(move || palette(theme.get()).control_active);
                if reduced() { s } else { s.scale(0.975) }
            })
            .focus_visible(move |s| {
                s.outline(px(2.0))
                    .outline_offset(px(1.0))
                    .outline_color(move || palette(theme.get()).focus_ring)
            })
            .accessibility_state(move || AccessibilityState {
                selected: selected.get() == value,
                ..AccessibilityState::default()
            })
            .on_press(move || {
                selected.set(value);
                cb(value);
            })
            .label(label_text.clone())
            .child(when(
                move || selected.get() == value,
                move || {
                    // The branch is mounted only when selection flips. Keep
                    // its shared bounds and bind each paint value in place.
                    let pill = view()
                        .test_id("segment-active-thumb")
                        .absolute()
                        .inset_0()
                        .rounded(px(RADIUS_CHIP))
                        .border_curve(CURVE)
                        .pointer_events(nsh_core::PointerEvents::None)
                        .shared_bounds(Some(std::sync::Arc::clone(&key)))
                        .shared_transition(Some(morph));
                    if glass_thumb
                        && crate::ui::surface_effects::SurfaceEffectPolicy::current(
                            theme.get_untracked(),
                        )
                        .glass()
                    {
                        pill.glass_effect(crate::ui::surface_effects::interactive_regular_glass())
                            .glass_tint_color(move || {
                                Some(
                                    crate::ui::surface_effects::interactive_glass_tint(theme.get())
                                        .into(),
                                )
                            })
                            .style_with(move |s| s.shadow(glass_pill_shadow(theme.get())))
                            // AppKit can keep a light material when Peer overrides the
                            // system appearance. Tint alone does not set the fill.
                            .child(
                                view()
                                    .absolute()
                                    .inset_0()
                                    .rounded(px(RADIUS_CHIP))
                                    .border_curve(CURVE)
                                    .pointer_events(nsh_core::PointerEvents::None)
                                    .bg(move || {
                                        palette(theme.get()).segment_active_bg.opacity(0.76)
                                    }),
                            )
                            .into_element()
                    } else {
                        pill.bg(move || palette(theme.get()).segment_active_bg)
                            .style_with(move |s| s.shadow(segment_active_shadow(theme.get())))
                            .into_element()
                    }
                },
            ))
            .child(
                text(label_text)
                    .text_size(px(FONT_SIZE_META))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || {
                        let p = palette(theme.get());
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
    choice_strip_on_change(theme, selected, options, Rc::new(|_| {}))
}

/// Frost v2 borderless choice strip with synchronous `on_change` callback.
pub fn choice_strip_on_change<T: Copy + Eq + 'static>(
    theme: Signal<FrostTheme>,
    selected: Signal<T>,
    options: Vec<(T, String)>,
    on_change: Rc<dyn Fn(T)>,
) -> View {
    let mut row = view()
        .self_start()
        .max_w(percentage(1.0))
        .flex_row()
        .items_center()
        .gap(px(6.0));
    for (value, label_text) in options {
        let cb = Rc::clone(&on_change);
        let hover_ms = move || if reduced() { 0.0 } else { DURATION_HOVER_IN };
        let item = view()
            .role(AccessibilityRole::Button)
            .px(px(12.0))
            .py(px(5.0))
            .rounded(px(RADIUS_PILL))
            .border_curve(CURVE_PILL)
            .cursor_pointer()
            .origin_center()
            .transition_colors()
            .duration(hover_ms)
            .ease_out()
            .disabled(false)
            .disabled_style(|s| s.opacity(0.45).cursor(Cursor::NotAllowed))
            .bg(move || {
                let p = theme.get().palette();
                if selected.get() == value {
                    p.keycap_bg
                } else {
                    p.control_fill
                }
            })
            .hover(move |s| {
                s.style_with(move |s| {
                    if selected.get() == value {
                        s.opacity(0.88)
                    } else {
                        s.bg(theme.get().palette().control_hover)
                    }
                })
            })
            .active(move |s| {
                let s = s.style_with(move |s| {
                    if selected.get() == value {
                        s.opacity(0.80)
                    } else {
                        s.bg(theme.get().palette().control_active)
                    }
                });
                if reduced() { s } else { s.scale(0.975) }
            })
            .focus_visible(move |s| {
                s.outline(px(2.0))
                    .outline_offset(px(1.0))
                    .outline_color(move || theme.get().palette().focus_ring)
            })
            .accessibility_state(move || AccessibilityState {
                selected: selected.get() == value,
                ..AccessibilityState::default()
            })
            .on_press(move || {
                selected.set(value);
                cb(value);
            })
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
    frost_switch_on_change(theme, checked, label_text, Rc::new(|_| {}))
}

/// Frost v2 boolean switch with synchronous `on_change(next_checked)` callback.
pub fn frost_switch_on_change(
    theme: Signal<FrostTheme>,
    checked: Signal<bool>,
    label_text: impl Into<String>,
    on_change: Rc<dyn Fn(bool)>,
) -> View {
    let slide = super::motion::follow(move || if checked.get() { 1. } else { 0. }, 150.);
    let title = label_text.into();
    let ring = move || theme.get().palette().focus_ring;
    let hover_ms = move || if reduced() { 0.0 } else { DURATION_HOVER_IN };

    view()
        .role(AccessibilityRole::Button)
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .px(px(4.0))
        .py(px(2.0))
        .rounded(px(RADIUS_CHIP))
        .cursor_pointer()
        .origin_center()
        .transition_colors()
        .duration(hover_ms)
        .ease_out()
        .disabled(false)
        .disabled_style(|s| s.opacity(0.45).cursor(Cursor::Default))
        .hover(move |s| s.bg(move || theme.get().palette().control_hover.opacity(0.55)))
        .active(move |s| {
            let s = s.bg(move || theme.get().palette().control_active.opacity(0.75));
            if reduced() { s } else { s.scale(0.985) }
        })
        .on_press(move || {
            let next = !checked.get_untracked();
            checked.set(next);
            on_change(next);
        })
        .focus_visible(move |s| {
            s.outline(px(2.0))
                .outline_offset(px(2.0))
                .outline_color(ring)
        })
        .accessibility_state(move || AccessibilityState {
            selected: checked.get(),
            ..AccessibilityState::default()
        })
        .label(title.clone())
        // Interpolation endpoints are constants. Rebind only the matched
        // track subtree on palette changes, retaining the slide and button.
        .child(dynamic(move || {
            let palette = theme.get().palette();
            view()
                .w(px(36.0))
                .h(px(20.0))
                .p(px(2.0))
                .rounded(px(RADIUS_PILL))
                .border_curve(CURVE_PILL)
                .flex_row()
                .items_center()
                .bind_background(&slide.interpolate_colors(
                    &[0., 1.],
                    &[palette.switch_track_off, palette.switch_track_on],
                ))
                .child(
                    view()
                        .w(px(16.))
                        .h(px(16.))
                        .rounded(px(RADIUS_PILL))
                        .border_curve(CURVE_PILL)
                        .bg(palette.switch_thumb)
                        .bind_translate_x(&slide.interpolate(&[0., 1.], &[0., 16.])),
                )
        }))
        .child(
            text(title)
                .text_size(px(FONT_SIZE_META))
                .text_color(move || theme.get().palette().graphite_base),
        )
}

/// Frost v2 boolean checkbox with `on_change(next_checked)` notification.
pub fn frost_checkbox_on_change(
    theme: Signal<FrostTheme>,
    checked: Signal<bool>,
    label_text: impl Into<String>,
    on_change: Rc<dyn Fn(bool)>,
) -> View {
    let prev = std::cell::Cell::new(checked.get_untracked());
    effect(move || {
        let next = checked.get();
        if prev.replace(next) != next {
            on_change(next);
        }
    });
    frost_checkbox(theme, checked, label_text)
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
    let hover_ms = move || if reduced() { 0.0 } else { DURATION_HOVER_IN };

    view()
        .role(AccessibilityRole::Button)
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .px(px(4.0))
        .py(px(2.0))
        .rounded(px(RADIUS_CHIP))
        .cursor_pointer()
        .origin_center()
        .transition_colors()
        .duration(hover_ms)
        .ease_out()
        .disabled(false)
        .disabled_style(|s| s.opacity(0.45).cursor(Cursor::Default))
        .hover(move |s| s.bg(move || theme.get().palette().control_hover.opacity(0.55)))
        .active(move |s| {
            let s = s.bg(move || theme.get().palette().control_active.opacity(0.75));
            if reduced() { s } else { s.scale(0.985) }
        })
        .on_press(move || checked.update(|v| *v = !*v))
        .focus_visible(move |s| {
            s.outline(px(2.0))
                .outline_offset(px(2.0))
                .outline_color(ring)
        })
        .accessibility_state(move || AccessibilityState {
            selected: checked.get(),
            ..AccessibilityState::default()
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
                    .border_curve(crate::ui::theme::CURVE)
                    .bg(p.keycap_bg)
                    .items_center()
                    .justify_center()
                    .child(peer_icon(PeerIconName::Check, 11.0, p.keycap_fg))
            } else {
                view()
                    .w(px(16.0))
                    .h(px(16.0))
                    .rounded(px(RADIUS_DETAIL))
                    .border_curve(crate::ui::theme::CURVE)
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

/// Pure reference-counted state machine for the shared running-dot pulse clock.
/// Starts exactly once on `0 -> 1` visible mount, never restarts on `N -> N±1`,
/// and stops immediately on `1 -> 0` so idle windows keep zero active timers.
#[derive(Debug, Default)]
pub(crate) struct PulseLedger {
    pub(crate) refs: usize,
    pub(crate) visible_refs: usize,
    pub(crate) running: bool,
    pub(crate) handle_id: u64,
    pub(crate) starts: u64,
    pub(crate) stops: u64,
}

impl PulseLedger {
    /// Registers a mounted dot lifetime. Returns `true` if a new handle was created.
    pub(crate) fn acquire_ref(&mut self) -> bool {
        let created = self.refs == 0;
        if created {
            self.handle_id = self.handle_id.wrapping_add(1);
        }
        self.refs += 1;
        created
    }

    /// Marks one mounted dot as visible. Returns `true` if the animation should start.
    pub(crate) fn enter_visible(&mut self) -> bool {
        self.visible_refs += 1;
        if !self.running {
            self.running = true;
            self.starts += 1;
            true
        } else {
            false
        }
    }

    /// Marks one mounted dot as no longer visible. Returns `true` if the animation should stop.
    pub(crate) fn leave_visible(&mut self) -> bool {
        if self.visible_refs > 0 {
            self.visible_refs -= 1;
            if self.visible_refs == 0 && self.running {
                self.running = false;
                self.stops += 1;
                return true;
            }
        }
        false
    }

    /// Unregisters a mounted dot lifetime. Returns `(should_stop, should_drop_handle)`.
    pub(crate) fn release_ref(&mut self) -> (bool, bool) {
        if self.refs > 0 {
            self.refs -= 1;
        }
        if self.refs == 0 {
            let stop = self.running;
            if stop {
                self.running = false;
                self.stops += 1;
            }
            self.visible_refs = 0;
            (stop, true)
        } else {
            (false, false)
        }
    }
}

struct SharedPulse {
    opacity: nsh_core::element::AnimatedValue,
    anim: nsh_core::element::Animation,
    ledger: PulseLedger,
}

thread_local! {
    static SHARED_PULSE: std::cell::RefCell<Option<SharedPulse>> =
        const { std::cell::RefCell::new(None) };
}

fn acquire_shared_pulse() -> nsh_core::element::AnimatedValue {
    use nsh_core::element::{Animation, Easing, Timing, animated_value};
    let opacity = SHARED_PULSE.with(|slot| {
        let mut guard = slot.borrow_mut();
        if let Some(existing) = guard.as_mut() {
            existing.ledger.acquire_ref();
            return existing.opacity;
        }
        let opacity = animated_value(1.);
        let fade = |to| {
            Animation::timing(
                &opacity,
                to,
                Timing::new(1000., Easing::EaseInOut).frame_rate(60.),
            )
        };
        let anim = Animation::sequence([fade(0.68), fade(1.)]).looped(None);
        let mut ledger = PulseLedger::default();
        ledger.acquire_ref();
        *guard = Some(SharedPulse {
            opacity,
            anim,
            ledger,
        });
        opacity
    });
    cleanup(|| {
        SHARED_PULSE.with(|slot| {
            let mut guard = slot.borrow_mut();
            let should_drop = if let Some(pulse) = guard.as_mut() {
                let (should_stop, drop_handle) = pulse.ledger.release_ref();
                if should_stop {
                    pulse.anim.stop();
                }
                drop_handle
            } else {
                false
            };
            if should_drop {
                *guard = None;
            }
        });
    });
    effect(move || {
        if motion_visible() {
            SHARED_PULSE.with(|slot| {
                if let Some(pulse) = slot.borrow_mut().as_mut()
                    && pulse.ledger.enter_visible()
                {
                    drop(pulse.anim.start());
                }
            });
            cleanup(|| {
                SHARED_PULSE.with(|slot| {
                    if let Some(pulse) = slot.borrow_mut().as_mut()
                        && pulse.ledger.leave_visible()
                    {
                        pulse.anim.stop();
                    }
                });
            });
        }
    });
    opacity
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
        .border_curve(CURVE_PILL)
        .flex_shrink_0()
        .bg(palette.dot_color(tone));
    let dot = if tone == StatusTone::Running
        && !nsh_core::element::reduce_motion()
        && !crate::ui::surface_effects::capture()
    {
        let opacity = acquire_shared_pulse();
        dot.bind_opacity(&opacity)
    } else {
        dot
    };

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
        .flex_shrink_0()
        .px(px(7.0))
        .py(px(2.0))
        .rounded(px(RADIUS_PILL))
        .border_curve(CURVE_PILL)
        .bg(move || theme.get().palette().badge_neutral_bg)
        .items_center()
        .justify_center()
        .child(
            text(text_val)
                .text_size(px(FONT_SIZE_MICRO))
                .line_height(px(14.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme.get().palette().badge_neutral_fg),
        )
}

/// Two-step removal confirmation wired to [`PeerAsyncAction`]:
/// clicking `"确认删除"` / `"确认卸载"` enters a locked in-flight state (with `180ms`
/// delayed monochrome `Loader` SVG) instead of snapping back to `"删除"` immediately.
/// Unlocks cleanly if an error arrives so the user can retry without losing context.
pub(crate) fn confirm_removal(
    theme: Signal<FrostTheme>,
    zh: bool,
    uninstall: bool,
    cmd: crate::state::AppCommand,
) -> View {
    let dispatch = use_context::<crate::ui::shell_wave4::SettingsDispatch>();
    let fields = use_context::<crate::ui::runtime_fields::RuntimeFields>();
    let pending = signal(false);
    let action = PeerAsyncAction::new();
    let initial_err = fields.and_then(|f| f.error.get_untracked());
    let watch_action = action.clone();
    if let Some(f) = fields {
        effect(move || {
            let err = f.error.get();
            if err.is_some()
                && err != initial_err
                && watch_action
                    .state
                    .with_untracked(AsyncActionState::is_locked)
            {
                watch_action.reset();
            }
        });
    }
    view().child(dynamic(move || {
        let cmd = cmd.clone();
        let dispatch = dispatch.clone();
        let confirm = pending.get();
        let action_btn = action.clone();
        let label = match (zh, confirm, uninstall) {
            (true, false, true) => "卸载",
            (true, false, false) => "删除",
            (true, true, true) => "确认卸载",
            (true, true, false) => "确认删除",
            (false, true, _) => "Confirm",
            (false, false, true) => "Uninstall",
            (false, false, false) => "Delete",
        };
        let locked = action.is_locked();
        view()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .when(confirm && !locked, |v| {
                v.child(secondary_button(
                    theme,
                    if zh { "取消" } else { "Cancel" },
                    None,
                    move || pending.set(false),
                ))
            })
            .child(if confirm {
                async_button(
                    theme,
                    PeerButtonVariant::Danger,
                    action_btn,
                    label,
                    None,
                    move |_op_id| {
                        if let Some(cb) = &dispatch {
                            (cb.0)(cmd.clone());
                        }
                    },
                )
            } else {
                secondary_button(theme, label, None, move || pending.set(true))
            })
    }))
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
        .child(dynamic(move || {
            if icon == PeerIconName::AgentOrbit {
                return super::cat_avatar::welcome_cat(
                    super::cat_avatar::BotAvatarSpec::generated_for_key("Peer"),
                    theme.get().is_dark(),
                    68.,
                );
            }
            view()
                .w(px(40.))
                .h(px(40.))
                .rounded(px(RADIUS_ROW))
                .bg(theme.get().palette().paper_sunken)
                .items_center()
                .justify_center()
                .child(peer_icon(icon, 20., theme.get().palette().graphite_soft))
        }))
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

/// Soft concave borderless Frost v2 text input (`control_fill`, `32pt` height,
/// zero hard stroke, neutral graphite focus ring).
#[derive(Clone, Copy)]
pub(crate) struct RosterForm;

pub fn recessed_input(
    theme: Signal<FrostTheme>,
    value: impl Fn() -> String + Copy + 'static,
    placeholder_text: impl Into<String>,
    aria_label: impl Into<String>,
    on_change: impl Fn(&str) + 'static,
) -> View {
    recessed_input_with_blur(theme, value, placeholder_text, aria_label, on_change, || {})
}

pub(crate) fn recessed_input_with_blur(
    theme: Signal<FrostTheme>,
    value: impl Fn() -> String + Copy + 'static,
    placeholder_text: impl Into<String>,
    aria_label: impl Into<String>,
    on_change: impl Fn(&str) + 'static,
    on_blur: impl Fn() + 'static,
) -> View {
    recessed_input_action(
        theme,
        value,
        placeholder_text,
        aria_label,
        on_change,
        on_blur,
        |_| {},
    )
}

pub(crate) fn recessed_input_action(
    theme: Signal<FrostTheme>,
    value: impl Fn() -> String + Copy + 'static,
    placeholder_text: impl Into<String>,
    aria_label: impl Into<String>,
    on_change: impl Fn(&str) + 'static,
    on_blur: impl Fn() + 'static,
    submit: impl Fn(&str) + 'static,
) -> View {
    let ph = placeholder_text.into();
    let lbl = aria_label.into();
    let roster = use_context::<RosterForm>().is_some();
    view().w_full().child(
        input()
            .w_full()
            .h(px(32.0))
            .px(px(10.0))
            .rounded(px(RADIUS_CONTROL))
            .bg(move || {
                let t = theme.get();
                if roster && !t.is_dark() {
                    t.palette().control_composer
                } else {
                    t.palette().control_fill
                }
            })
            .text_size(px(FONT_SIZE_BODY))
            .text_color(move || theme.get().palette().graphite_base)
            .placeholder(ph)
            .placeholder_color(move || theme.get().palette().input_placeholder)
            .caret_color(move || theme.get().palette().graphite_base)
            .focus_visible(move |s| s.bg(move || theme.get().palette().control_hover))
            .value(value)
            .on_change(on_change)
            .on_submit(submit)
            .on_blur(on_blur)
            .label(lbl),
    )
}

/// Strictly neutral Frost v2 slider (zero blue fill/thumb!): uses neutral graphite /
/// warm-white track fill and solid circular thumb, with `-` / `+` accessible step controls.
#[allow(clippy::too_many_arguments)]
pub fn frost_slider(
    theme: Signal<FrostTheme>,
    label_text: impl Into<String>,
    value: Signal<i32>,
    reset: i32,
    reset_label: &'static str,
    min_val: i32,
    max_val: i32,
    step: i32,
    unit_suffix: &'static str,
    on_change: Rc<dyn Fn(i32)>,
    on_end: Rc<dyn Fn()>,
) -> View {
    use nsh_base::{SliderValue, slider};
    let title = label_text.into();
    let adjust = {
        let preview = on_change.clone();
        let finish = on_end.clone();
        Rc::new(move |delta: i32| {
            let next = (value.get_untracked() + delta).clamp(min_val, max_val);
            if next != value.get_untracked() {
                value.set(next);
                preview(next);
                finish();
            }
        })
    };
    let dec = adjust.clone();
    let restore = adjust.clone();
    let aria = format!("{title} {reset_label}");
    let hover_ms = move || if reduced() { 0.0 } else { DURATION_HOVER_IN };

    view()
        .w_full()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            text(title.clone())
                .text_size(px(FONT_SIZE_BODY))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme.get().palette().graphite_base),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(icon_button(
                    theme,
                    PeerIconName::Minus,
                    12.0,
                    24.0,
                    format!("{title} -"),
                    || false,
                    move || dec(-step),
                ))
                .child(
                    slider()
                        .min(f64::from(min_val))
                        .max(f64::from(max_val))
                        .step(f64::from(step))
                        .value(move || SliderValue::Single(f64::from(value.get())))
                        .accessibility_label(title.clone())
                        .track_style(|s| s.w(px(148.)).h(px(26.)).justify_center().cursor_pointer())
                        .indicator_style(move |s| {
                            s.h(px(4.))
                                .rounded(px(RADIUS_PILL))
                                .bg(theme.get().palette().slider_track)
                        })
                        .range_style(move |s| {
                            s.rounded(px(RADIUS_PILL))
                                .bg(theme.get().palette().slider_fill)
                        })
                        .thumb_style(move |s| {
                            s.size(px(14.))
                                .rounded(px(RADIUS_PILL))
                                .bg(theme.get().palette().slider_thumb)
                        })
                        .on_change(move |v: &SliderValue| {
                            let next = v.start().round() as i32;
                            value.set(next);
                            on_change(next);
                        })
                        .on_change_end(move |_: &SliderValue| on_end()),
                )
                .child(icon_button(
                    theme,
                    PeerIconName::Plus,
                    12.0,
                    24.0,
                    format!("{title} +"),
                    || false,
                    move || adjust(step),
                ))
                .child(dynamic(move || {
                    let cur = value.get();
                    nsh_core::element::untracked(|| {
                        text(format!("{cur}{unit_suffix}"))
                            .w(px(42.0))
                            .text_size(px(FONT_SIZE_META))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(move || theme.get().palette().graphite_soft)
                    })
                }))
                .child(
                    view()
                        .role(AccessibilityRole::Button)
                        .cursor_pointer()
                        .label(aria)
                        .h(px(26.))
                        .w(px(48.))
                        .hit_slop(min_hit_slop(26.0))
                        .rounded(px(RADIUS_CHIP))
                        .justify_center()
                        .items_center()
                        .origin_center()
                        .transition_colors()
                        .duration(hover_ms)
                        .ease_out()
                        .disabled(move || value.get() == reset)
                        .disabled_style(|s| s.opacity(0.45).cursor(Cursor::Default))
                        .bg(move || theme.get().palette().control_fill)
                        .hover(move |s| s.bg(move || theme.get().palette().control_hover))
                        .active(move |s| {
                            let s = s.bg(move || theme.get().palette().control_active);
                            if reduced() { s } else { s.scale(0.975) }
                        })
                        .focus_visible(move |s| {
                            s.outline(px(2.0))
                                .outline_offset(px(1.0))
                                .outline_color(move || theme.get().palette().focus_ring)
                        })
                        .on_press(move || restore(reset - value.get_untracked()))
                        .child(text(reset_label).text_size(px(12.)).text_color(move || {
                            if value.get() == reset {
                                theme.get().palette().graphite_mute
                            } else {
                                theme.get().palette().graphite_base
                            }
                        })),
                )
                .pr(px(8.)),
        )
}

/// Entry inside a strictly borderless Frost v2 overflow (`···`) popover menu.
#[derive(Clone)]
pub struct OverflowMenuAction {
    pub key: String,
    pub label: String,
    pub icon: Option<PeerIconName>,
    pub danger: bool,
    pub on_select: Rc<dyn Fn()>,
}

/// Frost v2 paper-card section container for Settings Center & Bot Drawer
/// (`raised_section_card`, generous breathing padding, zero horizontal divider rules).
pub fn settings_section_card(
    theme: Signal<FrostTheme>,
    title: impl IntoReactive<SharedString>,
    description: Option<String>,
) -> View {
    settings_section_card_with_hint(theme, title, description.filter(|s| !s.trim().is_empty()))
}

pub(crate) fn settings_section_card_with_hint(
    theme: Signal<FrostTheme>,
    title: impl IntoReactive<SharedString>,
    description: Option<impl IntoReactive<SharedString>>,
) -> View {
    let mut header = view().w_full().flex_col().gap(px(3.0)).child(
        text(title)
            .text_size(px(FONT_SIZE_TITLE))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(move || theme.get().palette().graphite_base),
    );
    if let Some(desc) = description {
        header = header.child(
            text(desc)
                .text_size(px(FONT_SIZE_META))
                .text_color(move || theme.get().palette().graphite_soft),
        );
    }

    raised_section_card(theme)
        .w_full()
        .p(px(16.0))
        .flex_col()
        .gap(px(12.0))
        .child(header)
}

/// Single aligned row inside a Settings or Bot Drawer card (zero horizontal border lines,
/// uniform vertical alignment between copy and control).
pub fn settings_row(
    theme: Signal<FrostTheme>,
    label_text: impl Into<String>,
    subtitle: Option<String>,
    control: View,
) -> View {
    let mut copy = view().flex_1().min_w_0().flex_col().gap(px(2.0)).child(
        text(label_text.into())
            .text_size(px(FONT_SIZE_BODY))
            .font_weight(FontWeight::MEDIUM)
            .text_color(move || theme.get().palette().graphite_base),
    );
    if let Some(sub) = subtitle
        && !sub.trim().is_empty()
    {
        copy = copy.child(
            text(sub)
                .text_size(px(FONT_SIZE_META))
                .text_color(move || theme.get().palette().graphite_soft),
        );
    }
    view()
        .w_full()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(16.0))
        .child(copy)
        .child(view().flex_shrink_0().child(control))
}

/// Single equal-width cell inside a 3-column full-width Settings summary grid.
/// Uses a borderless recessed L3 well (`control_fill`) so nested cells never draw box-in-box.
pub fn stat_summary_cell(
    theme: Signal<FrostTheme>,
    key_label: impl Into<String>,
    value_label: impl Into<String>,
    sub_label: Option<String>,
) -> View {
    let mut cell = view()
        .flex_1()
        .min_w_0()
        .p(px(14.0))
        .rounded(px(RADIUS_INSET))
        .border_curve(crate::ui::theme::CURVE)
        .bg(move || theme.get().palette().control_fill)
        .overflow_hidden()
        .flex_col()
        .gap(px(5.0))
        .child(
            text(key_label.into())
                .text_size(px(FONT_SIZE_MICRO))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme.get().palette().graphite_soft),
        )
        .child(
            text(value_label.into())
                .text_size(px(FONT_SIZE_TITLE))
                .font_weight(FontWeight::SEMIBOLD)
                .truncate()
                .text_color(move || theme.get().palette().graphite_base),
        );
    if let Some(sub) = sub_label
        && !sub.trim().is_empty()
    {
        cell = cell.child(
            text(sub)
                .text_size(px(FONT_SIZE_MICRO))
                .truncate()
                .text_color(move || theme.get().palette().graphite_fade),
        );
    }
    cell
}

/// Borderless progress bar used by Usage Quota windows and budget meters.
pub fn quota_meter_bar(theme: Signal<FrostTheme>, percent: f32, tone: StatusTone) -> View {
    let clamped = percent.clamp(0.0, 100.0);
    view()
        .w_full()
        .h(px(5.0))
        .rounded(px(RADIUS_PILL))
        .bg(move || theme.get().palette().slider_track)
        .overflow_hidden()
        .child(
            view()
                .w(relative(clamped / 100.0))
                .h(px(5.0))
                .rounded(px(RADIUS_PILL))
                .bg(move || {
                    let p = theme.get().palette();
                    match tone {
                        StatusTone::Error => p.state_danger,
                        StatusTone::Warning => p.state_warn,
                        StatusTone::Success => p.state_success,
                        StatusTone::Running => p.keycap_bg,
                        StatusTone::Idle => p.graphite_soft,
                    }
                }),
        )
}

#[cfg(test)]
mod pulse_ledger_tests {
    use super::PulseLedger;

    #[test]
    fn shared_pulse_refcount_never_restarts_and_stops_when_idle() {
        let mut l = PulseLedger::default();
        // 0 -> 1
        assert!(l.acquire_ref());
        assert!(l.enter_visible());
        assert_eq!(
            (
                l.refs,
                l.visible_refs,
                l.running,
                l.handle_id,
                l.starts,
                l.stops
            ),
            (1, 1, true, 1, 1, 0)
        );
        // 1 -> 2
        assert!(!l.acquire_ref());
        assert!(!l.enter_visible());
        assert_eq!(
            (
                l.refs,
                l.visible_refs,
                l.running,
                l.handle_id,
                l.starts,
                l.stops
            ),
            (2, 2, true, 1, 1, 0)
        );
        // Rebuild one dot while the other remains mounted: zero restart, zero handle churn.
        assert!(!l.leave_visible());
        assert_eq!(l.release_ref(), (false, false));
        assert!(!l.acquire_ref());
        assert!(!l.enter_visible());
        assert_eq!(
            (
                l.refs,
                l.visible_refs,
                l.running,
                l.handle_id,
                l.starts,
                l.stops
            ),
            (2, 2, true, 1, 1, 0)
        );
        // Window goes background: stops animation but preserves handle while refs > 0.
        assert!(!l.leave_visible());
        assert!(l.leave_visible());
        assert_eq!(
            (
                l.refs,
                l.visible_refs,
                l.running,
                l.handle_id,
                l.starts,
                l.stops
            ),
            (2, 0, false, 1, 1, 1)
        );
        // Back to foreground: restarts same handle once.
        assert!(l.enter_visible());
        assert!(!l.enter_visible());
        assert_eq!(
            (
                l.refs,
                l.visible_refs,
                l.running,
                l.handle_id,
                l.starts,
                l.stops
            ),
            (2, 2, true, 1, 2, 1)
        );
        // 2 -> 1 -> 0: stops immediately on zero and signals handle drop.
        assert!(!l.leave_visible());
        assert_eq!(l.release_ref(), (false, false));
        assert!(l.leave_visible());
        assert_eq!(l.release_ref(), (false, true));
        assert_eq!(
            (
                l.refs,
                l.visible_refs,
                l.running,
                l.handle_id,
                l.starts,
                l.stops
            ),
            (0, 0, false, 1, 2, 2)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neutral_badge_centers_vertically_in_row_and_fits_content_when_self_start_in_col() {
        #[component]
        fn Harness() -> impl IntoElement {
            let theme = signal(FrostTheme::Paper);
            view()
                .flex_col()
                .w(px(240.0))
                .gap(px(8.0))
                .child(
                    view()
                        .test_id("badge-row")
                        .w(px(200.0))
                        .h(px(40.0))
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(text("Row title").text_size(px(FONT_SIZE_BODY)))
                        .child(neutral_badge(theme, "3").test_id("row-badge")),
                )
                .child(
                    view().test_id("badge-col").w(px(200.0)).flex_col().child(
                        neutral_badge(theme, "2/3 verified")
                            .self_start()
                            .test_id("col-badge"),
                    ),
                )
        }

        let root = nsh_testing::windowed_root::<Harness>();
        let mut app = nsh_testing::Headless::start(nsh_engine::EngineConfig::new(root)).unwrap();
        app.wait_for("Row title").unwrap();

        let screen = app.screen();
        let nodes = screen.layout_nodes();
        let find = |id: &str| {
            nodes
                .iter()
                .find(|n| n.test_id.as_deref() == Some(id))
                .unwrap_or_else(|| panic!("missing test_id {id}"))
                .bounds
        };

        let row = find("badge-row");
        let row_badge = find("row-badge");
        let row_mid = row.origin.y.0 + row.size.height.0 / 2.0;
        let badge_mid = row_badge.origin.y.0 + row_badge.size.height.0 / 2.0;
        assert!(
            (row_mid - badge_mid).abs() <= 1.5,
            "neutral_badge must vertically center inside flex_row().items_center(): row={row:?} badge={row_badge:?}"
        );
        assert!(
            row_badge.origin.y.0 > row.origin.y.0 + 4.0,
            "neutral_badge must not stick to top edge of row: row={row:?} badge={row_badge:?}"
        );

        let col = find("badge-col");
        let col_badge = find("col-badge");
        assert!(
            col_badge.size.width.0 < col.size.width.0 - 40.0,
            "neutral_badge with .self_start() must fit text content instead of stretching full column width: col={col:?} badge={col_badge:?}"
        );
    }

    #[test]
    fn confirm_removal_locks_in_flight_instead_of_snapping_back() {
        #[component]
        fn Harness() -> impl IntoElement {
            let theme = signal(FrostTheme::Paper);
            let calls = signal(0u32);
            provide_context(crate::ui::shell_wave4::SettingsDispatch(Rc::new(
                move |_| {
                    calls.update(|v| *v += 1);
                },
            )));
            view()
                .child(confirm_removal(
                    theme,
                    true,
                    false,
                    crate::state::AppCommand::DeleteAutomation("r1".into(), 1),
                ))
                .child(text(move || format!("calls={}", calls.get())))
        }

        let mut config = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<Harness>());
        config.clock = nsh_engine::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let mut app = nsh_testing::Headless::start(config).unwrap();
        app.wait_for("删除").unwrap();
        app.press("删除").unwrap();
        app.wait_for("确认删除").unwrap();
        app.press("确认删除").unwrap();
        assert!(
            app.press("确认删除").is_err(),
            "second press while deleting must be blocked as disabled"
        );
        app.wait_for("calls=1").unwrap();
        assert!(
            !app.shows("删除"),
            "must stay locked in confirmation, never snap back to 删除"
        );
        assert!(
            app.shows("确认删除"),
            "must stay showing 确认删除 while waiting for Core"
        );
    }
}
