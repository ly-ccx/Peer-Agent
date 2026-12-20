//! Mount before entering. Logical dismissal disables interaction immediately;
//! only a completed exit can unmount the retained visual.
#![forbid(unsafe_code)]
use nsh_core::{
    PointerEvents,
    element::{Easing, Motion, MotionChannel, View, motion, reduce_motion, spawn},
    prelude::*,
};
use std::time::Duration;

fn duration(open: bool, reduced: bool) -> Duration {
    if reduced {
        Duration::ZERO
    } else {
        Duration::from_millis(if open { 160 } else { 120 })
    }
}

#[derive(Clone, Copy)]
pub struct Presence {
    pub mounted: Signal<bool>,
    pub interactive: Signal<bool>,
    pub animation: Motion,
}
impl Presence {
    pub fn new(open: impl Fn() -> bool + 'static, horizontal: bool, distance: f32) -> Self {
        let mounted = signal(false);
        let interactive = signal(false);
        let animation = motion();
        let opacity = animation.value(MotionChannel::Opacity);
        let offset = animation.value(if horizontal {
            MotionChannel::TranslateX
        } else {
            MotionChannel::TranslateY
        });
        // Read unrelated hover changes outside the lifetime of the exit task.
        let desired = signal(false);
        effect(move || desired.set(open()));
        effect(move || {
            let visible = desired.get();
            let reduced = reduce_motion() || super::surface_effects::capture();
            interactive.set(visible);
            let ms = duration(visible, reduced).as_millis() as f32;
            let alpha = if visible { 1. } else { 0. };
            let to = if visible { 0. } else { distance };
            if ms == 0. || !visible && !mounted.get_untracked() {
                opacity.set(alpha);
                offset.set(to);
                mounted.set(visible);
                return;
            }
            if !mounted.get_untracked() {
                opacity.set(0.);
                offset.set(distance);
                mounted.set(true);
            }
            let easing = if visible {
                Easing::EaseOut
            } else {
                Easing::EaseIn
            };
            let _ = offset.timing(to, ms, easing);
            let done = opacity.timing(alpha, ms, easing);
            if !visible {
                spawn(async move {
                    if done.await && !interactive.get_untracked() {
                        mounted.set(false);
                    }
                });
            }
        });
        Self {
            mounted,
            interactive,
            animation,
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reduced_motion_has_no_visual_tail() {
        for visible in [false, true] {
            assert_eq!(duration(visible, true), Duration::ZERO);
        }
        assert_eq!(duration(true, false).as_millis(), 160);
        assert_eq!(duration(false, false).as_millis(), 120);
    }
}
