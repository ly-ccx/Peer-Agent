//! Frost v2 atomic UI primitives: floating cards, borderless segmented controls,
//! G-tier neutral keycap buttons, boolean switch/checkbox controls, choice strips,
//! status dots, and empty states.
//!
//! All colors come exclusively from [`FrostPalette`] (zero bare hex literals,
//! zero blue focus rings, zero Azure CTA fills, zero borders on segmented
//! controls, chips, badges, or popup menu items).

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    color::Hsla,
    element::{View, input},
    geometry::{px, relative},
    prelude::*,
};

use crate::ui::{
    icons::{PeerIconName, peer_icon},
    theme::{
        FONT_SIZE_BODY, FONT_SIZE_META, FONT_SIZE_MICRO, FONT_SIZE_TITLE, FrostPalette, FrostTheme,
        RADIUS_CHIP, RADIUS_CONTROL, RADIUS_DETAIL, RADIUS_PANEL, RADIUS_PILL, RADIUS_POPOVER,
        RADIUS_ROW, RADIUS_SHEET, StatusTone, card_shadow, popover_shadow, segment_active_shadow,
    },
};

#[cfg(test)]
pub(crate) static LOADING_ANIMATIONS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// The 24-unit track and arc share a center. Rotate only the square icon,
/// never the button, label, or engine logo.
pub(crate) fn spinner(size: f32, color: Hsla) -> View {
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

/// Floating Paper/Obsidian surface card (center chat sheet or right `工作现场` panel)
/// with reactive Frost v2 Scene 1 shadow (`--shadow-card`).
pub fn floating_card(theme: Signal<FrostTheme>) -> View {
    view()
        .rounded(px(RADIUS_PANEL))
        .border_curve(crate::ui::theme::CURVE)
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
        .border_curve(crate::ui::theme::CURVE)
        .bg(move || theme.get().palette().paper_raised)
        .overflow_hidden()
        .style_with(move |s| s.shadow(popover_shadow(theme.get())))
}

/// Raised inner card section inside the right work panel or center paper surface
/// (zero shadow, calm 1px hairline, `14pt` sheet radius).
pub fn raised_section_card(theme: Signal<FrostTheme>) -> View {
    view()
        .rounded(px(RADIUS_SHEET))
        .border_curve(crate::ui::theme::CURVE)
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
        .active(|s| s.opacity(0.8))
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
        .active(|s| s.opacity(0.8))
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
        .self_start()
        .h(px(32.0))
        .px(px(12.0))
        .rounded(px(RADIUS_CONTROL))
        .bg(move || theme.get().palette().keycap_bg)
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .cursor_pointer()
        .active(|s| s.opacity(0.8))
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
    let mut btn = secondary_surface(theme)
        .self_start()
        .hover(move |s| s.bg(hover_bg()))
        .cursor_pointer()
        .active(|s| s.opacity(0.8))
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

fn secondary_surface(theme: Signal<FrostTheme>) -> View {
    view()
        .h(px(32.0))
        .px(px(12.0))
        .rounded(px(RADIUS_CONTROL))
        .bg(move || theme.get().palette().control_fill)
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(6.0))
}

/// Status only, without a press handler or hover treatment.
pub(crate) fn busy_button(theme: Signal<FrostTheme>, label: &'static str) -> View {
    let p = theme.get().palette();
    secondary_surface(theme)
        .self_center()
        .flex_shrink_0()
        .label(label)
        .child(spinner(14., p.graphite_soft))
        .child(
            text(label)
                .text_size(px(FONT_SIZE_META))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.graphite_soft),
        )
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

pub fn segmented_with_palette<T: Copy + Eq + 'static>(
    theme: Signal<FrostTheme>,
    palette: fn(FrostTheme) -> FrostPalette,
    selected: Signal<T>,
    options: Vec<(T, String)>,
    on_change: Rc<dyn Fn(T)>,
) -> View {
    let mut track = view()
        .self_start()
        .max_w(percentage(1.0))
        .p(px(3.0))
        .rounded(px(RADIUS_CONTROL))
        .bg(move || palette(theme.get()).segment_track)
        .flex_row()
        .items_center()
        .gap(px(2.0));

    for (value, label_text) in options {
        let cb = Rc::clone(&on_change);
        let highlight = super::motion::follow(
            move || if selected.get() == value { 1. } else { 0. },
            super::motion::DURATION_FAST,
        );
        let chip = view()
            .bind_opacity(&highlight.interpolate(&[0., 1.], &[0.86, 1.]))
            .px(px(if label_text.chars().count() >= 5 {
                14.
            } else {
                10.
            }))
            .py(px(4.0))
            .rounded(px(RADIUS_CHIP))
            .cursor_pointer()
            .active(|s| s.opacity(0.8))
            .bg(move || {
                let p = palette(theme.get());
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
        let item = view()
            .px(px(12.0))
            .py(px(5.0))
            .rounded(px(RADIUS_PILL))
            .cursor_pointer()
            .active(|s| s.opacity(0.8))
            .bg(move || {
                let p = theme.get().palette();
                if selected.get() == value {
                    p.keycap_bg
                } else {
                    p.control_fill
                }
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
    let palette = theme.get_untracked().palette();
    let title = label_text.into();
    let ring = move || theme.get().palette().focus_ring;

    view()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .cursor_pointer()
        .active(|s| s.opacity(0.8))
        .on_press(move || {
            let next = !checked.get_untracked();
            checked.set(next);
            on_change(next);
        })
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
                .bind_background(&slide.interpolate_colors(
                    &[0., 1.],
                    &[palette.switch_track_off, palette.switch_track_on],
                ))
                .child(
                    view()
                        .w(px(16.))
                        .h(px(16.))
                        .rounded(px(RADIUS_PILL))
                        .bg(move || theme.get().palette().switch_thumb)
                        .bind_translate_x(&slide.interpolate(&[0., 1.], &[0., 16.])),
                ),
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
        .active(|s| s.opacity(0.8))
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

/// Centered empty state (`EmptyState.tsx`) with subtle recessed icon tile and
/// two-line graphite hierarchy.
pub(crate) fn confirm_removal(
    theme: Signal<FrostTheme>,
    zh: bool,
    uninstall: bool,
    cmd: crate::state::AppCommand,
) -> View {
    let dispatch = use_context::<crate::ui::shell_wave4::SettingsDispatch>();
    let pending = signal(false);
    view().child(dynamic(move || {
        let cmd = cmd.clone();
        let dispatch = dispatch.clone();
        let confirm = pending.get();
        let label = match (zh, confirm, uninstall) {
            (true, false, true) => "卸载",
            (true, false, false) => "删除",
            (true, true, true) => "确认卸载",
            (true, true, false) => "确认删除",
            (false, true, _) => "Confirm",
            (false, false, true) => "Uninstall",
            (false, false, false) => "Delete",
        };
        view()
            .flex_row()
            .gap(px(4.))
            .when(confirm, |v| {
                v.child(secondary_button(
                    theme,
                    if zh { "取消" } else { "Cancel" },
                    None,
                    move || pending.set(false),
                ))
            })
            .child(secondary_button(theme, label, None, move || {
                pending.set(!confirm);
                if confirm && let Some(cb) = &dispatch {
                    (cb.0)(cmd.clone())
                }
            }))
    }))
}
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
            .placeholder_color(move || theme.get().palette().graphite_mute)
            .caret_color(move || theme.get().palette().graphite_base)
            .focus_visible(move |s| s.bg(theme.get().palette().control_hover))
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
                    text(format!("{cur}{unit_suffix}"))
                        .w(px(42.0))
                        .text_size(px(FONT_SIZE_META))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.get().palette().graphite_soft)
                }))
                .child(
                    view()
                        .cursor_pointer()
                        .label(aria)
                        .h(px(26.))
                        .w(px(48.))
                        .rounded(px(8.))
                        .justify_center()
                        .items_center()
                        .bg(move || theme.get().palette().control_fill)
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
    title: impl Into<String>,
    description: Option<String>,
) -> View {
    let heading = title.into();
    let p = theme.get().palette();
    let mut header = view().w_full().flex_col().gap(px(3.0)).child(
        text(heading)
            .text_size(px(FONT_SIZE_TITLE))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(p.graphite_base),
    );
    if let Some(desc) = description
        && !desc.trim().is_empty()
    {
        header = header.child(
            text(desc)
                .text_size(px(FONT_SIZE_META))
                .text_color(p.graphite_soft),
        );
    }

    raised_section_card(theme)
        .w_full()
        .p(px(18.0))
        .flex_col()
        .gap(px(14.0))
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
    let p = theme.get().palette();
    let mut copy = view().flex_1().min_w_0().flex_col().gap(px(2.0)).child(
        text(label_text.into())
            .text_size(px(FONT_SIZE_BODY))
            .font_weight(FontWeight::MEDIUM)
            .text_color(p.graphite_base),
    );
    if let Some(sub) = subtitle
        && !sub.trim().is_empty()
    {
        copy = copy.child(
            text(sub)
                .text_size(px(FONT_SIZE_META))
                .text_color(p.graphite_soft),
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
pub fn stat_summary_cell(
    theme: Signal<FrostTheme>,
    key_label: impl Into<String>,
    value_label: impl Into<String>,
    sub_label: Option<String>,
) -> View {
    let p = theme.get().palette();
    let mut cell = raised_section_card(theme)
        .flex_1()
        .min_w_0()
        .p(px(14.0))
        .flex_col()
        .gap(px(5.0))
        .child(
            text(key_label.into())
                .text_size(px(FONT_SIZE_MICRO))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.graphite_soft),
        )
        .child(
            text(value_label.into())
                .text_size(px(FONT_SIZE_TITLE))
                .font_weight(FontWeight::SEMIBOLD)
                .truncate()
                .text_color(p.graphite_base),
        );
    if let Some(sub) = sub_label
        && !sub.trim().is_empty()
    {
        cell = cell.child(
            text(sub)
                .text_size(px(FONT_SIZE_MICRO))
                .truncate()
                .text_color(p.graphite_fade),
        );
    }
    cell
}

/// Borderless progress bar used by Usage Quota windows and budget meters.
pub fn quota_meter_bar(theme: Signal<FrostTheme>, percent: f32, tone: StatusTone) -> View {
    let p = theme.get().palette();
    let clamped = percent.clamp(0.0, 100.0);
    let fill_color = match tone {
        StatusTone::Error => p.state_danger,
        StatusTone::Warning => p.state_warn,
        StatusTone::Success => p.state_success,
        StatusTone::Running => p.keycap_bg,
        StatusTone::Idle => p.graphite_soft,
    };
    view()
        .w_full()
        .h(px(5.0))
        .rounded(px(RADIUS_PILL))
        .bg(p.slider_track)
        .overflow_hidden()
        .child(
            view()
                .w(relative(clamped / 100.0))
                .h(px(5.0))
                .rounded(px(RADIUS_PILL))
                .bg(fill_color),
        )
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
            "column badge with explicit .self_start() must stay fit-content: col={col:?} badge={col_badge:?}"
        );
    }
}
