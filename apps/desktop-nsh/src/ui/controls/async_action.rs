//! Five-state async action controller (`PeerAsyncAction` / `AsyncButton`) with:
//! - Frame-0 press locking (`.disabled(true)`) & monotonic idempotent `op_id`
//! - `180 ms` delayed monochrome `Loader` spinner (zero flicker on `< 180 ms` ops)
//! - Honest authority boundary (`OptimisticInFlight` never claims committed truth)
//! - Graceful rollback with preserved context & one-click retry on error/unknown.

#![forbid(unsafe_code)]

use std::{
    cell::Cell,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use nsh_core::{
    AccessibilityState, Cursor,
    element::{Spawned, View, timer},
    geometry::px,
    prelude::*,
};

use crate::ui::{
    controls::{button::PeerButtonVariant, feedback::NoticeTone, spinner},
    icons::{PeerIconName, peer_icon},
    motion::{DURATION_HOVER_IN, DURATION_SPINNER_DELAY_MS, reduced},
    theme::{FONT_SIZE_META, FrostTheme, RADIUS_CONTROL},
};

static NEXT_OP_ID: AtomicU64 = AtomicU64::new(1);

pub fn next_async_op_id() -> u64 {
    NEXT_OP_ID.fetch_add(1, Ordering::Relaxed)
}

/// Five-state async lifecycle per Frost micro-interaction contract.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AsyncActionState {
    Idle,
    Pressed,
    OptimisticInFlight {
        op_id: u64,
        spinner_visible: bool,
        label_override: Option<String>,
    },
    SettlingSuccess {
        summary: Option<String>,
    },
    HonestErrorRollback {
        tone: NoticeTone,
        human_message: String,
        retryable: bool,
        unknown_effect: bool,
    },
}

impl AsyncActionState {
    pub fn is_locked(&self) -> bool {
        matches!(self, Self::Pressed | Self::OptimisticInFlight { .. })
    }

    pub fn spinner_visible(&self) -> bool {
        matches!(
            self,
            Self::OptimisticInFlight {
                spinner_visible: true,
                ..
            }
        )
    }

    pub fn op_id(&self) -> Option<u64> {
        match self {
            Self::OptimisticInFlight { op_id, .. } => Some(*op_id),
            _ => None,
        }
    }
}

/// Pure controller handle backing `AsyncButton`, decision gates, approval buttons,
/// and deletion confirmations.
#[derive(Clone)]
pub struct PeerAsyncAction {
    pub state: Signal<AsyncActionState>,
    timer_slot: Rc<std::cell::RefCell<Option<Spawned<()>>>>,
    delay_ms: u64,
    timeout: Option<Duration>,
    active_op: Rc<Cell<u64>>,
}

impl PeerAsyncAction {
    pub fn new() -> Self {
        Self::with_spinner_delay(DURATION_SPINNER_DELAY_MS)
    }

    pub fn with_spinner_delay(delay_ms: u64) -> Self {
        let timer_slot: Rc<std::cell::RefCell<Option<Spawned<()>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let dispose = Rc::clone(&timer_slot);
        cleanup(move || {
            if let Some(t) = dispose.borrow_mut().take() {
                t.cancel();
            }
        });
        Self {
            state: signal(AsyncActionState::Idle),
            timer_slot,
            delay_ms,
            timeout: None,
            active_op: Rc::new(Cell::new(0)),
        }
    }

    /// Limit the local press lock even if a fast rollback was coalesced
    /// before the next render. The RPC owner still settles the real operation.
    pub(crate) fn with_lock_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// Attempts to enter `OptimisticInFlight` with a fresh idempotent `op_id`.
    /// Returns `None` if an action is already locked in-flight (re-entrancy guard).
    pub fn begin(&self, label_override: Option<String>) -> Option<u64> {
        if self.state.with_untracked(AsyncActionState::is_locked) {
            return None;
        }
        let op_id = next_async_op_id();
        self.active_op.set(op_id);
        self.state.set(AsyncActionState::OptimisticInFlight {
            op_id,
            spinner_visible: false,
            label_override: label_override.clone(),
        });
        self.schedule_spinner(op_id, label_override);
        Some(op_id)
    }

    /// Drives the controller from an external authoritative flag (e.g. `submitting_approvals`
    /// or `DecisionGateStatus::Pending`), showing the spinner only after `delay_ms`.
    pub fn sync_external_busy(&self, busy: bool, label_override: Option<String>) {
        if busy {
            if !self.state.with_untracked(AsyncActionState::is_locked) {
                let op_id = next_async_op_id();
                self.active_op.set(op_id);
                let _ = self.state.try_set(AsyncActionState::OptimisticInFlight {
                    op_id,
                    spinner_visible: false,
                    label_override: label_override.clone(),
                });
                self.schedule_spinner(op_id, label_override);
            }
        } else if self.state.with_untracked(AsyncActionState::is_locked) {
            self.cancel_timer();
            self.active_op.set(0);
            let _ = self.state.try_set(AsyncActionState::Idle);
        }
    }

    /// Commits success only when `op_id` matches the active operation (drops stale receipts).
    pub fn settle_success(&self, op_id: u64, summary: Option<String>) -> bool {
        if self.active_op.get() != op_id {
            return false;
        }
        self.cancel_timer();
        let _ = self
            .state
            .try_set(AsyncActionState::SettlingSuccess { summary });
        true
    }

    /// Transitions to honest rollback when `op_id` matches the active operation.
    pub fn settle_error(
        &self,
        op_id: u64,
        human_message: String,
        retryable: bool,
        unknown_effect: bool,
    ) -> bool {
        if self.active_op.get() != op_id {
            return false;
        }
        self.cancel_timer();
        let tone = if unknown_effect {
            NoticeTone::Warning
        } else {
            NoticeTone::Error
        };
        let _ = self.state.try_set(AsyncActionState::HonestErrorRollback {
            tone,
            human_message,
            retryable,
            unknown_effect,
        });
        true
    }

    pub fn reset(&self) {
        self.cancel_timer();
        self.active_op.set(0);
        let _ = self.state.try_set(AsyncActionState::Idle);
    }

    pub fn is_locked(&self) -> bool {
        self.state.with(AsyncActionState::is_locked)
    }

    pub fn spinner_visible(&self) -> bool {
        self.state.with(AsyncActionState::spinner_visible)
    }

    fn cancel_timer(&self) {
        if let Some(t) = self.timer_slot.borrow_mut().take() {
            t.cancel();
        }
    }

    fn schedule_spinner(&self, op_id: u64, label_override: Option<String>) {
        self.cancel_timer();
        let delay = Duration::from_millis(self.delay_ms);
        let timeout = self.timeout;
        let state = self.state;
        let active_op = Rc::clone(&self.active_op);
        let slot = Rc::clone(&self.timer_slot);
        let task = spawn(async move {
            timer(delay).await;
            if active_op.get() == op_id
                && state
                    .try_get()
                    .is_some_and(|cur| cur.op_id() == Some(op_id))
            {
                let _ = state.try_set(AsyncActionState::OptimisticInFlight {
                    op_id,
                    spinner_visible: true,
                    label_override,
                });
            }
            if let Some(timeout) = timeout {
                timer(timeout.saturating_sub(delay)).await;
                if active_op.get() == op_id
                    && state.try_get().is_some_and(|s| s.op_id() == Some(op_id))
                {
                    active_op.set(0);
                    let _ = state.try_set(AsyncActionState::Idle);
                }
            }
            let _ = slot.borrow_mut().take();
        });
        *self.timer_slot.borrow_mut() = Some(task);
    }
}

impl Default for PeerAsyncAction {
    fn default() -> Self {
        Self::new()
    }
}

/// Async-aware button wired to a [`PeerAsyncAction`].
/// Locks on press at `0ms`, keeps layout width steady, and fades in a monochrome
/// `Loader` SVG strictly after `180 ms` if the request is still in flight.
pub fn async_button(
    theme: Signal<FrostTheme>,
    variant: PeerButtonVariant,
    action: PeerAsyncAction,
    label: impl Into<String>,
    icon: Option<PeerIconName>,
    on_trigger: impl Fn(u64) + 'static,
) -> View {
    let base_label = label.into();
    let label_for_a11y = base_label.clone();
    let action_dis = action.clone();
    let action_busy = action.clone();
    let action_press = action.clone();
    let action_content = action.clone();
    let hover_ms = move || if reduced() { 0.0 } else { DURATION_HOVER_IN };
    let ring = move || theme.get().palette().focus_ring;
    let is_primary = matches!(variant, PeerButtonVariant::Primary);
    let is_danger = matches!(variant, PeerButtonVariant::Danger);

    view()
        .self_start()
        .h(px(32.0))
        .px(px(12.0))
        .rounded(px(RADIUS_CONTROL))
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .flex_shrink_0()
        .cursor_pointer()
        .origin_center()
        .transition_colors()
        .duration(hover_ms)
        .ease_out()
        .role(AccessibilityRole::Button)
        .disabled(move || action_dis.is_locked())
        .disabled_style(|s| s.opacity(0.68).cursor(Cursor::Default))
        .accessibility_state(move || AccessibilityState {
            busy: action_busy.is_locked(),
            ..AccessibilityState::default()
        })
        .bg(move || {
            let p = theme.get().palette();
            match variant {
                PeerButtonVariant::Primary => p.keycap_bg,
                PeerButtonVariant::Danger => p.state_danger,
                PeerButtonVariant::Ghost => p.paper_sheet.opacity(0.0),
                _ => p.control_fill,
            }
        })
        .hover(move |s| match variant {
            PeerButtonVariant::Primary | PeerButtonVariant::Danger => s.opacity(0.88),
            _ => s.bg(move || theme.get().palette().control_hover),
        })
        .active(move |s| {
            let s = match variant {
                PeerButtonVariant::Primary | PeerButtonVariant::Danger => s.opacity(0.80),
                _ => s.bg(move || theme.get().palette().control_active),
            };
            if reduced() { s } else { s.scale(0.975) }
        })
        .focus_visible(move |s| {
            s.outline(px(2.0))
                .outline_offset(px(if is_primary || is_danger { 2.0 } else { 1.0 }))
                .outline_color(ring)
        })
        .label(label_for_a11y)
        .on_press(move || {
            if let Some(op_id) = action_press.begin(None) {
                on_trigger(op_id);
            }
        })
        .child(dynamic(move || {
            let p = theme.get().palette();
            let fg = if is_primary {
                p.keycap_fg
            } else if is_danger {
                p.paper_raised
            } else {
                p.graphite_base
            };
            let icon_fg = if is_primary {
                p.keycap_fg
            } else if is_danger {
                p.paper_raised
            } else {
                p.graphite_soft
            };
            let st = action_content.state.get();
            let shown_label = match &st {
                AsyncActionState::OptimisticInFlight {
                    label_override: Some(l),
                    ..
                } => l.clone(),
                _ => base_label.clone(),
            };
            let mut inner = view().flex_row().items_center().gap(px(6.0));
            if st.spinner_visible() {
                inner = inner.child(spinner(13.0, icon_fg));
            } else if let Some(name) = icon {
                inner = inner.child(peer_icon(name, 14.0, icon_fg));
            }
            inner.child(
                text(shown_label)
                    .text_size(px(FONT_SIZE_META))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(fg),
            )
        }))
}

/// Inline delayed monochrome spinner (`0ms..180ms` invisible, fades in after `180ms`).
pub fn delayed_spinner(
    active: impl Fn() -> bool + 'static,
    size: f32,
    color: nsh_core::color::Hsla,
) -> View {
    let show = delayed_spinner_visible(active);
    view().child(when(
        move || show.get(),
        move || spinner(size, color).into_element(),
    ))
}

pub(super) fn delayed_spinner_visible(active: impl Fn() -> bool + 'static) -> Signal<bool> {
    let show = signal(false);
    let slot: Rc<std::cell::RefCell<Option<Spawned<()>>>> = Rc::new(std::cell::RefCell::new(None));
    let dispose = Rc::clone(&slot);
    cleanup(move || {
        if let Some(t) = dispose.borrow_mut().take() {
            t.cancel();
        }
    });
    let active_sig = computed(active);
    effect(move || {
        if let Some(t) = slot.borrow_mut().take() {
            t.cancel();
        }
        if active_sig.get() {
            let slot_inner = Rc::clone(&slot);
            let task = spawn(async move {
                timer(Duration::from_millis(DURATION_SPINNER_DELAY_MS)).await;
                if active_sig.try_get() == Some(true) {
                    let _ = show.try_set(true);
                }
                let _ = slot_inner.borrow_mut().take();
            });
            *slot.borrow_mut() = Some(task);
        } else {
            let _ = show.try_set(false);
        }
    });
    show
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn async_action_locks_against_double_click_and_ignores_stale_receipts() {
        #[component]
        fn Harness() -> impl IntoElement {
            let act = PeerAsyncAction::with_spinner_delay(180);
            let count = signal(0u32);
            let seen_spinner_early = signal(false);
            let seen_spinner_late = signal(false);
            let stale_ignored = signal(false);
            let done = signal(false);
            let a_press = act.clone();
            let a_fast = act.clone();
            let btn = async_button(
                signal(FrostTheme::Paper),
                PeerButtonVariant::Primary,
                act.clone(),
                "提交",
                None,
                move |op_id| {
                    count.update(|v| *v += 1);
                    let a_check = a_press.clone();
                    spawn(async move {
                        timer(Duration::from_millis(50)).await;
                        seen_spinner_early.set(a_check.spinner_visible());
                        timer(Duration::from_millis(180)).await;
                        seen_spinner_late.set(a_check.spinner_visible());
                        stale_ignored.set(!a_check.settle_success(op_id + 99, None));
                        assert!(a_check.settle_success(op_id, None));
                        done.set(true);
                    });
                },
            )
            .test_id("async-btn");
            view().child(btn).child(
                view()
                    .on_press(move || {
                        if let Some(op) = a_fast.begin(None) {
                            count.update(|v| *v += 1);
                            assert!(a_fast.settle_success(op, None));
                        }
                    })
                    .child(text(move || {
                        format!(
                            "cnt={} early={} late={} stale={} done={}",
                            count.get(),
                            seen_spinner_early.get(),
                            seen_spinner_late.get(),
                            stale_ignored.get(),
                            done.get()
                        )
                    })),
            )
        }

        let mut config = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<Harness>());
        config.clock = nsh_engine::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let mut app = nsh_testing::Headless::start(config).unwrap();
        app.wait_for("提交").unwrap();
        // Double click synchronously: second press must be blocked as disabled!
        app.press("提交").unwrap();
        assert!(
            app.press("提交").is_err(),
            "second press while in-flight must be blocked as disabled"
        );
        app.wait(Duration::from_millis(60)).unwrap();
        app.wait_for("cnt=1 early=false late=false stale=false done=false")
            .unwrap();
        app.wait(Duration::from_millis(200)).unwrap();
        app.wait_for("cnt=1 early=false late=true stale=true done=true")
            .unwrap();
    }
}
