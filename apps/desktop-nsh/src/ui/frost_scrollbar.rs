//! Calm Frost v2 overlay scrollbar that stays hidden during programmatic
//! positioning, streaming content growth, and dock resizes, and strictly
//! respects top/bottom insets so it never overlaps floating docks.
#![forbid(unsafe_code)]

use std::{cell::RefCell, collections::HashMap, time::Duration};

use nsh_core::{
    NodeId,
    element::{ElementRef, NodeRef, ScrollEvent, View},
    geometry::{Axis, px},
    prelude::*,
    time::{Instant, now},
};

use crate::ui::{motion, theme::FrostTheme};

const PROGRAMMATIC_SUPPRESS_MS: u64 = 160;

thread_local! {
    static PROGRAMMATIC_UNTIL: RefCell<HashMap<NodeId, Instant>> = RefCell::new(HashMap::new());
}

/// Mark the next scroll event(s) on `target` as programmatic so the calm
/// overlay scrollbar stays hidden instead of flashing for ~900 ms.
pub(crate) fn mark_programmatic(target: ElementRef) {
    if let Some(node) = target.node() {
        mark_programmatic_node(node);
    }
}

fn mark_programmatic_node(node: NodeId) {
    if let Some(until) = now().checked_add(Duration::from_millis(PROGRAMMATIC_SUPPRESS_MS)) {
        PROGRAMMATIC_UNTIL.with(|map| {
            let mut m = map.borrow_mut();
            let current = now();
            m.retain(|_, exp| *exp > current);
            m.insert(node, until);
        });
    }
}

fn is_programmatic_suppressed(node: Option<NodeId>) -> bool {
    let Some(node) = node else {
        return false;
    };
    let current = now();
    PROGRAMMATIC_UNTIL.with(|map| map.borrow().get(&node).is_some_and(|exp| *exp > current))
}

const TRACK_WIDTH: f32 = 10.0;
const TRACK_RIGHT: f32 = 2.0;
const THUMB_WIDTH: f32 = 5.0;
const MIN_THUMB_LEN: f32 = 32.0;
const IDLE_HIDE_MS: u64 = 900;
const FADE_OUT_MS: f32 = 240.0;

#[derive(Clone, Copy, PartialEq)]
struct DragState {
    from_thumb_pos: f32,
}

#[derive(Clone, Copy)]
struct Ctl {
    target: ElementRef,
    metrics: Signal<Option<ScrollEvent>>,
    rail: Signal<f32>,
    active: Signal<bool>,
    hovered: Signal<bool>,
    drag: Signal<Option<DragState>>,
    deadline: Stored<Option<Instant>>,
    opacity: AnimatedValue,
}

impl Ctl {
    fn node(self) -> Option<NodeId> {
        self.target.node()
    }

    fn along(self) -> Option<(f32, f32, f32)> {
        let m = self.metrics.get()?;
        Some((m.size.height.0, m.content_size.height.0, m.offset.y.0))
    }

    fn range(self) -> f32 {
        self.along()
            .map_or(0.0, |(view, content, _)| (content - view).max(0.0))
    }

    fn scrolls(self) -> bool {
        self.range() > 1.0
    }

    fn thumb_len(self) -> f32 {
        let rail = self.rail.get();
        if rail <= 0.0 {
            return MIN_THUMB_LEN;
        }
        let Some((view, content, _)) = self.along() else {
            return rail;
        };
        let min = MIN_THUMB_LEN.min(rail);
        (rail * view / content.max(1.0)).clamp(min, rail)
    }

    fn thumb_pos(self) -> f32 {
        let range = self.range();
        let Some((_, _, offset)) = self.along() else {
            return 0.0;
        };
        if range <= 0.0 {
            return 0.0;
        }
        (self.rail.get() - self.thumb_len()).max(0.0) * (offset / range).clamp(0.0, 1.0)
    }

    fn scroll_to_thumb(self, pos: f32) {
        let Some(node) = self.node() else {
            return;
        };
        let Some(m) = self.metrics.get_untracked() else {
            return;
        };
        let travel = (self.rail.get_untracked() - self.thumb_len()).max(0.0);
        if travel <= 0.0 {
            return;
        }
        let clamped = pos.clamp(0.0, travel);
        let target_y = (clamped / travel) * self.range();
        let mut to = m.offset;
        to.y = px(target_y);
        NodeRef(node).scroll_to(to, false);
        self.metrics.set(Some(ScrollEvent { offset: to, ..m }));
    }

    fn touch(self) {
        if !self.active.get_untracked() {
            self.active.set(true);
        }
        let Some(due) = now().checked_add(Duration::from_millis(IDLE_HIDE_MS)) else {
            self.deadline.replace(None);
            return;
        };
        if self.deadline.replace(Some(due)).is_none() {
            self.schedule_hide(Duration::from_millis(IDLE_HIDE_MS));
        }
    }

    fn schedule_hide(self, delay: Duration) {
        set_timeout(delay, move || {
            let Some(due) = self.deadline.get() else {
                return;
            };
            let left = due.saturating_duration_since(now());
            if left.is_zero() {
                self.deadline.replace(None);
                self.active.set(false);
            } else {
                self.schedule_hide(left);
            }
        });
    }

    fn shown(self) -> bool {
        self.scrolls() && (self.drag.get().is_some() || self.hovered.get() || self.active.get())
    }
}

/// Calm vertical scrollbar overlay inset cleanly within `[top_inset, bottom_inset]`.
/// Reveals only on genuine user scroll (`offset` moved while `size` and
/// `content_size` stayed constant), pointer hover over the rail, or thumb drag.
pub(crate) fn vertical(
    theme: Signal<FrostTheme>,
    target: ElementRef,
    top_inset: impl Fn() -> f32 + 'static,
    bottom_inset: impl Fn() -> f32 + 'static,
    test_id: &'static str,
) -> View {
    let capture_visible = test_id == "conversation-scrollbar"
        && crate::ui::surface_effects::capture()
        && matches!(
            std::env::var("PEER_NSH_CAPTURE_SUITE").as_deref(),
            Ok("r43-chat-scrollbar-inset-above-dock" | "r44-native-scrubber-and-chat-scroll")
        );
    let ctl = Ctl {
        target,
        metrics: signal(None),
        rail: signal(0.0),
        active: signal(capture_visible),
        hovered: signal(capture_visible),
        drag: signal(None),
        deadline: stored(None),
        opacity: animated_value(if capture_visible { 1.0 } else { 0.0 }),
    };
    let last_geometry_change = std::cell::Cell::new(None::<Instant>);
    watch_scroll(
        move || ctl.node(),
        move |e: &ScrollEvent| {
            let before = ctl.metrics.get_untracked();
            let mut next = *e;
            if let Some(prev) = before.filter(|_| ctl.drag.get_untracked().is_some()) {
                next.offset.y = prev.offset.y;
            }
            ctl.metrics.set(Some(next));
            let current_time = now();
            let geometry_changed = before.is_some_and(|prev| {
                (prev.content_size.height.0 - next.content_size.height.0).abs() >= 0.5
                    || (prev.size.height.0 - next.size.height.0).abs() >= 0.5
            });
            if geometry_changed {
                last_geometry_change.set(Some(current_time));
                return;
            }
            // Only reveal on real user scrolling — ignore initial mount positioning,
            // streaming content growth, `follow_end` auto-scroll on the frame immediately
            // after content growth (250ms quiet window), and viewport/dock resizes.
            // Upward user scrolling (`next.offset.y < prev.offset.y`) always reveals
            // immediately even while streaming is active (r45f Fix 15).
            let recent_growth = last_geometry_change.get().is_some_and(|ts| {
                current_time.saturating_duration_since(ts) < Duration::from_millis(250)
            });
            let user_scrolled = !is_programmatic_suppressed(ctl.node())
                && before.is_some_and(|prev| {
                    let dy = next.offset.y.0 - prev.offset.y.0;
                    if dy < -0.5 {
                        true
                    } else {
                        dy > 0.5 && !recent_growth
                    }
                });
            if user_scrolled {
                ctl.touch();
            }
        },
    );
    let shown = computed(move || ctl.shown());
    effect(move || {
        let visible = shown.get();
        let target_alpha = if visible { 1.0 } else { 0.0 };
        if motion::reduced() || visible {
            ctl.opacity.set(target_alpha);
        } else {
            drop(ctl.opacity.timing(
                target_alpha,
                FADE_OUT_MS,
                Easing::Curve(Curve::Cubic, EaseMode::In),
            ));
        }
    });
    let takes_pointer = move || {
        if ctl.scrolls() {
            PointerEvents::Auto
        } else {
            PointerEvents::None
        }
    };
    let thumb_color = move || {
        if theme.get().is_dark() {
            nsh_core::color::white().opacity(0.36)
        } else {
            nsh_core::color::black().opacity(0.28)
        }
    };
    let thumb = view()
        .w(px(THUMB_WIDTH))
        .rounded_full()
        .style_with(move |s| s.bg(thumb_color()))
        .h(move || px(ctl.thumb_len()))
        .translate_y(move || px(ctl.thumb_pos()))
        .claim_touches(TouchClaim::on_start().ask(|req: &ClaimRequest| req.claim()))
        .keep_touches(true)
        .on_responder_grant(move |_: &ResponderEvent| {
            let pos = untracked(|| ctl.thumb_pos());
            ctl.drag.set(Some(DragState {
                from_thumb_pos: pos,
            }));
        })
        .on_responder_move(move |e: &ResponderEvent| {
            if let Some(d) = ctl.drag.get_untracked() {
                ctl.scroll_to_thumb(d.from_thumb_pos + e.gesture.delta.y.0);
            }
        })
        .on_responder_release(move |_: &ResponderEvent| {
            ctl.drag.set(None);
            ctl.touch();
        })
        .on_responder_terminate(move |_: &ResponderEvent| {
            ctl.drag.set(None);
            ctl.touch();
        });
    let _ = Axis::Vertical;
    view()
        .test_id(test_id)
        .absolute()
        .right(px(TRACK_RIGHT))
        .top(move || px(top_inset()))
        .bottom(move || px(bottom_inset()))
        .w(px(TRACK_WIDTH))
        .flex_col()
        .items_center()
        .pointer_events(takes_pointer)
        .bind_opacity(&ctl.opacity)
        .on_layout(move |b: &nsh_core::Bounds<nsh_core::Points>| {
            let h = b.size.height.0.max(0.0);
            if (ctl.rail.get_untracked() - h).abs() > 0.5 {
                ctl.rail.set(h);
            }
        })
        .on_mouse_enter(move |_: &MouseEvent| {
            ctl.hovered.set(true);
            ctl.touch();
        })
        .on_mouse_leave(move |_: &MouseEvent| {
            ctl.hovered.set(false);
        })
        .child(thumb)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programmatic_scroll_suppress_window_tracks_node() {
        let id: NodeId = 42_424;
        assert!(!is_programmatic_suppressed(Some(id)));
        mark_programmatic_node(id);
        assert!(is_programmatic_suppressed(Some(id)));
        assert!(!is_programmatic_suppressed(Some(42_425)));
    }
}
