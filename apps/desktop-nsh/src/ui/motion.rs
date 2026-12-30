//! Finite NSH drivers. The host retargets from the current visual value.
//! Logical dismissal precedes the retained visual's final frame.
#![forbid(unsafe_code)]
use nsh_core::{
    PointerEvents,
    element::{
        AnimatedValue, Curve, EaseMode, Easing, Motion, MotionChannel, Timing, View,
        animated_value, cleanup, motion, spawn,
    },
    prelude::*,
};
use std::{
    cell::Cell,
    rc::Rc,
    sync::atomic::{AtomicUsize, Ordering},
};

pub const DURATION_HOVER_IN: f32 = 100.;
pub const DURATION_HOVER_OUT: f32 = 120.;
pub const DURATION_FAST: f32 = 120.;
pub const DURATION_POPOVER: f32 = 140.;
pub const DURATION_MORPH_MS: f32 = 140.;
pub const DURATION_INLINE_IN: f32 = 150.;
pub const DURATION_INLINE_OUT: f32 = 120.;
pub const DURATION_TOAST_IN: f32 = 160.;
pub const DURATION_TOAST_OUT: f32 = 130.;
pub const DURATION_TOAST_SUCCESS_MS: u64 = 1800;
pub const DURATION_SPINNER_DELAY_MS: u64 = 180;
pub const DURATION_COLLAPSE_MS: f32 = 190.;
pub const DURATION_MODAL_IN: f32 = 180.;
pub const DURATION_MODAL_OUT: f32 = 130.;
pub const DURATION_DRAWER_IN: f32 = 200.;
pub const DURATION_DRAWER_OUT: f32 = 150.;
pub fn ease_out_cubic(t: f32) -> f32 {
    1. - (1. - t.clamp(0., 1.)).powi(3)
}
pub fn ease_out_quint(t: f32) -> f32 {
    1. - (1. - t.clamp(0., 1.)).powi(5)
}
pub fn ease_in_out_cubic(t: f32) -> f32 {
    if t < 0.5 {
        4. * t.max(0.).powi(3)
    } else {
        1. - 4. * (1. - t.min(1.)).powi(3)
    }
}
const OUT: Easing = Easing::Curve(Curve::Cubic, EaseMode::Out);
const QUINT: Easing = Easing::Curve(Curve::Poly(5.), EaseMode::Out);
const BOTH: Easing = Easing::Curve(Curve::Cubic, EaseMode::InOut);
thread_local! {static ACTIVE:Cell<usize>=const{Cell::new(0)};}
// Across engine threads, available to the offscreen platform probe without
// scheduling an engine message, display link or periodic observer.
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);
static STARTED: AtomicUsize = AtomicUsize::new(0);
pub fn counters() -> (usize, usize) {
    (
        STARTED.load(Ordering::Relaxed),
        IN_FLIGHT.load(Ordering::Relaxed),
    )
}
fn retire() {
    ACTIVE.set(ACTIVE.get() - 1);
    IN_FLIGHT.fetch_sub(1, Ordering::Relaxed);
}
pub fn active_count() -> usize {
    ACTIVE.get()
}

/// Layout owns the final width. Offset only the canvas during the change,
/// leaving the editor, its draft and its scroll position mounted.
pub fn canvas(wide: Signal<bool>) -> AnimatedValue {
    let offset = animated_value(0.);
    let last = Cell::new(wide.get_untracked());
    effect(move || {
        let next = wide.get();
        if last.replace(next) != next && !reduced() {
            offset.set(if next { 32. } else { -24. });
            run(
                offset,
                0.,
                if next {
                    DURATION_DRAWER_IN
                } else {
                    DURATION_DRAWER_OUT
                },
                QUINT,
                || {},
            );
        } else {
            offset.set(0.);
        }
    });
    offset
}

#[cfg(test)]
#[derive(Clone, Copy)]
pub(crate) struct SystemReduceMotionOverride(pub bool);

pub(crate) fn is_reduced_from(
    manual_reduced: bool,
    system_reduced: bool,
    capture_mode: bool,
) -> bool {
    manual_reduced || system_reduced || capture_mode
}

#[cfg(test)]
pub(crate) fn reduced_with_system(system_override: Option<SystemReduceMotionOverride>) -> bool {
    is_reduced_from(
        nsh_core::element::reduce_motion(),
        system_override.map_or_else(crate::platform::reduce_motion, |v| v.0),
        super::surface_effects::capture(),
    )
}

pub fn reduced() -> bool {
    is_reduced_from(
        nsh_core::element::reduce_motion(),
        crate::platform::reduce_motion(),
        super::surface_effects::capture(),
    )
}
/// Canvas shapes and gradient positions have no animated property binding.
/// Sample them on display frames, using the engine's own monotonic time (also
/// in a manual test clock). A hidden, replaced or completed view owns no pump.
pub(super) fn display_frames(mut sample: impl FnMut(nsh_core::time::Instant) -> bool + 'static) {
    let job = spawn(async move { while sample(nsh_core::element::next_frame().await) {} });
    cleanup(move || job.cancel());
}

pub(super) fn run(
    value: AnimatedValue,
    target: f32,
    ms: f32,
    easing: Easing,
    finish: impl FnOnce() + 'static,
) {
    if ms == 0. {
        value.set(target);
        finish();
        return;
    }
    let done = value.timing_with(target, Timing::new(ms, easing).frame_rate(120.));
    ACTIVE.set(ACTIVE.get() + 1);
    IN_FLIGHT.fetch_add(1, Ordering::Relaxed);
    STARTED.fetch_add(1, Ordering::Relaxed);
    let live = Rc::new(Cell::new(true));
    let token = live.clone();
    cleanup(move || {
        if token.replace(false) {
            retire();
            value.stop();
        }
    });
    spawn(async move {
        let completed = done.await;
        if live.replace(false) {
            retire();
            if completed {
                finish()
            }
        }
    });
}
/// A stable value shared by the switch thumb and track, or a moving anchor.
pub fn follow(target: impl Fn() -> f32 + 'static, ms: f32) -> AnimatedValue {
    let desired = computed(target);
    let start = desired.get_untracked();
    let value = animated_value(start);
    let last = Cell::new(start);
    effect(move || {
        let next = desired.get();
        if reduced() || last.replace(next) == next {
            value.set(next)
        } else {
            run(value, next, ms, OUT, || {})
        }
        last.set(next);
    });
    value
}
pub fn tab<T: PartialEq + Clone + 'static>(key: impl Fn() -> T + 'static) -> AnimatedValue {
    let alpha = animated_value(1.);
    let desired = computed(key);
    let prev = std::cell::RefCell::new(desired.get_untracked());
    effect(move || {
        let next = desired.get();
        if prev.replace(next.clone()) != next && !reduced() {
            alpha.set(0.74);
            run(alpha, 1., DURATION_FAST, OUT, || {});
        } else {
            alpha.set(1.)
        }
    });
    alpha
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransitionPresence {
    Closed,
    Opening,
    Open,
    Closing,
}
#[derive(Clone, Copy)]
pub struct Presence {
    pub mounted: Signal<bool>,
    pub interactive: Signal<bool>,
    pub phase: Signal<TransitionPresence>,
    pub animation: Motion,
    pub scrim: AnimatedValue,
}
impl Presence {
    pub fn modal(open: impl Fn() -> bool + 'static) -> Self {
        Self::new(open, false, 10.)
    }
    pub fn popover(open: impl Fn() -> bool + 'static) -> Self {
        Self::new(open, false, 5.)
    }
    pub fn inline(open: impl Fn() -> bool + 'static) -> Self {
        Self::panel(open, false, 4., DURATION_INLINE_IN, DURATION_INLINE_OUT)
    }
    pub fn toast(open: impl Fn() -> bool + 'static) -> Self {
        Self::panel(open, false, 4., DURATION_TOAST_IN, DURATION_TOAST_OUT)
    }
    pub fn new(open: impl Fn() -> bool + 'static, horizontal: bool, distance: f32) -> Self {
        let (enter, exit) = if horizontal {
            (DURATION_DRAWER_IN, DURATION_DRAWER_OUT)
        } else if distance == 5. {
            (DURATION_POPOVER, 110.)
        } else {
            (DURATION_MODAL_IN, DURATION_MODAL_OUT)
        };
        Self::panel(open, horizontal, distance, enter, exit)
    }
    pub fn panel(
        open: impl Fn() -> bool + 'static,
        horizontal: bool,
        distance: f32,
        enter: f32,
        exit: f32,
    ) -> Self {
        use TransitionPresence::*;
        let mounted = signal(false);
        let interactive = signal(false);
        let phase = signal(Closed);
        let animation = motion();
        let scrim = animated_value(0.);
        let opacity = animation.value(MotionChannel::Opacity);
        let offset = animation.value(if horizontal {
            MotionChannel::TranslateX
        } else {
            MotionChannel::TranslateY
        });
        let desired = computed(open);
        effect(move || {
            let visible = desired.get();
            let instant = reduced() || !visible && !mounted.get_untracked();
            interactive.set(visible);
            let ms = if instant {
                0.
            } else if visible {
                enter
            } else {
                exit
            };
            let alpha = if visible { 1. } else { 0. };
            let to = if visible { 0. } else { distance };
            if visible && !mounted.get_untracked() {
                opacity.set(0.);
                offset.set(distance);
                mounted.set(true)
            }
            phase.set(if visible { Opening } else { Closing });
            let easing = if horizontal {
                QUINT
            } else if visible {
                OUT
            } else {
                BOTH
            };
            if !horizontal && enter == DURATION_MODAL_IN {
                run(
                    scrim,
                    alpha,
                    ms.min(if visible { 150. } else { 120. }),
                    OUT,
                    || {},
                );
            }
            run(offset, to, ms, easing, || {});
            run(opacity, alpha, ms, easing, move || {
                phase.set(if visible { Open } else { Closed });
                mounted.set(visible);
            });
        });
        Self {
            mounted,
            interactive,
            animation,
            phase,
            scrim,
        }
    }
    pub fn bind(self, view: View) -> View {
        view.bind_motion(&self.animation)
            .pointer_events(move || self.pointer())
            .accessibility_elements_hidden(move || !self.interactive.get())
    }
    pub fn pointer(self) -> PointerEvents {
        if self.interactive.get() {
            PointerEvents::Auto
        } else {
            PointerEvents::None
        }
    }
}

/// Only the first transition from no readable window to real rows animates.
/// A cache hit, subsequent pushes and paging always start at full contrast.
pub(super) fn first_content(phase: Memo<super::first_read::Phase>) -> AnimatedValue {
    use super::first_read::Phase;
    let alpha = animated_value(1.);
    let armed = Cell::new(matches!(
        phase.get_untracked(),
        Phase::Waiting | Phase::Failed
    ));
    effect(move || match phase.get() {
        Phase::Content | Phase::RefreshFailed if armed.replace(false) && !reduced() => {
            alpha.set(0.84);
            run(alpha, 1., DURATION_FAST, OUT, || {});
        }
        Phase::Empty => armed.set(false),
        _ => {}
    });
    alpha
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn display_frame_loop_follows_the_host_and_retires_with_its_owner() {
        #[component]
        fn ManualFrames() -> impl IntoElement {
            let count = signal(0u32);
            effect(move || {
                if !nsh_core::element::reduce_motion() {
                    display_frames(move |_| {
                        count.update(|n| *n += 1);
                        count.get_untracked() < 6
                    });
                }
            });
            text(move || format!("samples {}", count.get()))
        }

        let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<ManualFrames>());
        cfg.clock = nsh_engine::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        cfg.environment.reduce_motion = false;
        let mut app = nsh_testing::Headless::start(cfg).unwrap();
        app.pause_clock().unwrap();
        app.first_render().unwrap();
        let tick = Duration::from_nanos(8_333_333);
        for n in 1..=3 {
            app.run_for(tick).unwrap();
            assert!(
                app.shows(&format!("samples {n}")),
                "{:?}",
                app.screen().texts()
            );
        }
        app.set_environment("reduce", |e| e.reduce_motion = true)
            .unwrap();
        app.run_for(Duration::from_millis(100)).unwrap();
        assert!(app.shows("samples 3"));
        app.set_environment("resume", |e| e.reduce_motion = false)
            .unwrap();
        app.run_for(Duration::from_millis(200)).unwrap();
        assert!(app.shows("samples 6"));
    }

    #[test]
    fn easing_has_exact_endpoints_and_monotonic_follow() {
        for f in [ease_out_cubic, ease_out_quint, ease_in_out_cubic] {
            assert_eq!(f(0.), 0.);
            assert_eq!(f(1.), 1.);
            assert!((1..=120).all(|n| f(n as f32 / 120.) >= f((n - 1) as f32 / 120.)));
        }
    }
    #[component]
    fn Panels() -> impl IntoElement {
        let open = signal(false);
        let modal = Presence::modal(move || open.get());
        let drawer = Presence::new(move || open.get(), true, 24.);
        let menu = Presence::popover(move || open.get());
        let peek = Presence::popover(move || open.get());
        let anchor = follow(move || if open.get() { 90. } else { 10. }, 130.);
        let seen = Cell::new(0u8);
        let mut root = view()
            .flex_col()
            .child(
                view()
                    .on_press(move || {
                        open.set(false);
                        drop(set_timeout(Duration::from_millis(40), move || {
                            open.set(true)
                        }));
                    })
                    .child(text("reverse")),
            )
            .child(
                view()
                    .on_press(move || open.update(|v| *v = !*v))
                    .child(text("change")),
            );
        for p in [modal, drawer, menu, peek] {
            root = root.child(when(
                move || p.mounted.get(),
                move || p.bind(view().child(text("mounted"))),
            ));
        }
        root.child(view().bind_translate_y(&anchor).child(text(move || {
            let states = [modal, drawer, menu, peek].map(|p| p.phase.get());
            let interactive = [modal, drawer, menu, peek]
                .iter()
                .all(|p| p.pointer() == PointerEvents::Auto);
            // Headless advances finite drivers to completion inside press().
            // Preserve intermediate observations from the engine thread.
            if active_count() > 0 && [modal, drawer, menu, peek].iter().all(|p| p.mounted.get()) {
                if states == [TransitionPresence::Opening; 4] && interactive {
                    seen.set(seen.get() | 1);
                }
                if states == [TransitionPresence::Closing; 4]
                    && [modal, drawer, menu, peek]
                        .iter()
                        .all(|p| p.pointer() == PointerEvents::None)
                {
                    seen.set(seen.get() | 2);
                }
            }
            format!("{states:?} {interactive} {} {}", active_count(), seen.get())
        })))
    }
    #[test]
    fn panels_retarget_and_retire_without_interception() {
        for instant in [false, true] {
            let mut config = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<Panels>());
            config.environment.reduce_motion = instant;
            config.clock = nsh_engine::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
            let mut app = nsh_testing::Headless::start(config).unwrap();
            app.wait_for("change").unwrap();
            app.press("change").unwrap();
            let opening = if instant { 0 } else { 1 };
            let both = if instant { 0 } else { 3 };
            app.wait_for(&format!("[Open, Open, Open, Open] true 0 {opening}"))
                .unwrap();
            if !instant {
                app.press("reverse").unwrap();
                app.wait(Duration::from_millis(250)).unwrap();
                app.wait_for("[Open, Open, Open, Open] true 0 3").unwrap();
            }
            app.press("change").unwrap();
            app.wait_for(&format!("[Closed, Closed, Closed, Closed] false 0 {both}"))
                .unwrap();
            assert!(!app.shows("mounted"));
        }
    }

    #[test]
    fn r4_reduced_motion_combines_manual_system_and_capture_without_mutating_prefs() {
        assert!(!is_reduced_from(false, false, false));
        assert!(is_reduced_from(true, false, false));
        assert!(is_reduced_from(false, true, false));
        assert!(is_reduced_from(false, false, true));
        assert!(is_reduced_from(true, true, false));
    }
}
