//! Decoupled Frost v2 feedback channels (`NoticeBus`, `PeerFeedbackToast`,
//! `InlineConfirmFeedback`) so positive confirmations such as `"已复制到剪贴板"`
//! never pollute `s.command_error` (amber banner / red settings text).

#![forbid(unsafe_code)]

use std::{
    cell::RefCell,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use nsh_core::{
    PointerEvents,
    element::{Spawned, View, animated_value, timer},
    geometry::px,
    prelude::*,
};

use crate::ui::{
    controls::{
        button::{ghost_button, icon_button},
        status_dot,
    },
    icons::{PeerIconName, peer_icon},
    motion::{DURATION_TOAST_SUCCESS_MS, Presence, reduced},
    theme::{FONT_SIZE_META, FrostTheme, RADIUS_CHIP, RADIUS_ROW, StatusTone, popover_shadow},
};

static NOTICE_SEQ: AtomicU64 = AtomicU64::new(1);

pub fn next_notice_id() -> u64 {
    NOTICE_SEQ.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeTone {
    Info,
    Success,
    Warning,
    Error,
}

impl NoticeTone {
    pub const fn status_tone(self) -> StatusTone {
        match self {
            Self::Info => StatusTone::Idle,
            Self::Success => StatusTone::Success,
            Self::Warning => StatusTone::Warning,
            Self::Error => StatusTone::Error,
        }
    }

    pub const fn auto_dismiss_ms(self) -> Option<u64> {
        match self {
            Self::Success | Self::Info => Some(DURATION_TOAST_SUCCESS_MS),
            Self::Warning | Self::Error => None,
        }
    }
}

/// Optional recovery action attached to a persistent warning/error notice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoticeAction {
    pub label: String,
    pub key: String,
}

/// Structured notice event decoupled from `RuntimeSnapshot::command_error`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoticeEvent {
    pub id: u64,
    pub tone: NoticeTone,
    pub message: String,
    pub action: Option<NoticeAction>,
    pub ttl_ms: Option<u64>,
}

impl NoticeEvent {
    pub fn success(message: impl Into<String>) -> Self {
        Self {
            id: next_notice_id(),
            tone: NoticeTone::Success,
            message: message.into(),
            action: None,
            ttl_ms: Some(DURATION_TOAST_SUCCESS_MS),
        }
    }

    pub fn info(message: impl Into<String>) -> Self {
        Self {
            id: next_notice_id(),
            tone: NoticeTone::Info,
            message: message.into(),
            action: None,
            ttl_ms: Some(DURATION_TOAST_SUCCESS_MS),
        }
    }

    pub fn warning(message: impl Into<String>, action: Option<NoticeAction>) -> Self {
        Self {
            id: next_notice_id(),
            tone: NoticeTone::Warning,
            message: sanitize_notice_text(message.into()),
            action,
            ttl_ms: None,
        }
    }

    pub fn error(message: impl Into<String>, action: Option<NoticeAction>) -> Self {
        Self {
            id: next_notice_id(),
            tone: NoticeTone::Error,
            message: sanitize_notice_text(message.into()),
            action,
            ttl_ms: None,
        }
    }
}

/// Strips accidental raw JSON blobs or RPC code prefixes from user-facing notices.
pub fn sanitize_notice_text(raw: String) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with('{') && trimmed.ends_with('}') {
        return "操作暂时没完成，请重试。".to_owned();
    }
    trimmed.to_owned()
}

/// Reactive UI-thread notice bus provided via NSH context in the shell and Settings Center.
#[derive(Clone, Copy)]
pub struct NoticeBus {
    current: Signal<Option<NoticeEvent>>,
}

impl NoticeBus {
    pub fn new() -> Self {
        Self {
            current: signal(None),
        }
    }

    pub fn provide() -> Self {
        let bus = Self::new();
        provide_context(bus);
        bus
    }

    pub fn current(self) -> Signal<Option<NoticeEvent>> {
        self.current
    }

    pub fn push(self, event: NoticeEvent) {
        let _ = self.current.try_set(Some(event));
    }

    pub fn success(self, message: impl Into<String>) {
        self.push(NoticeEvent::success(message));
    }

    pub fn info(self, message: impl Into<String>) {
        self.push(NoticeEvent::info(message));
    }

    pub fn warning(self, message: impl Into<String>, action: Option<NoticeAction>) {
        self.push(NoticeEvent::warning(message, action));
    }

    pub fn error(self, message: impl Into<String>, action: Option<NoticeAction>) {
        self.push(NoticeEvent::error(message, action));
    }

    pub fn dismiss(self, id: u64) {
        let matches = self
            .current
            .with_untracked(|cur| cur.as_ref().is_some_and(|e| e.id == id));
        if matches {
            let _ = self.current.try_set(None);
        }
    }

    pub fn clear(self) {
        let _ = self.current.try_set(None);
    }
}

impl Default for NoticeBus {
    fn default() -> Self {
        Self::new()
    }
}

/// Neutral Frost v2 toast layer backed by [`NoticeBus`]:
/// - `Success` / `Info`: `160ms` enter / `130ms` exit, auto-dismisses after `1800ms`,
///   `PointerEvents::None` so underlying controls remain clickable.
/// - `Warning` / `Error`: persists until dismissed or user clicks recovery action.
pub fn peer_feedback_toast(
    theme: Signal<FrostTheme>,
    bus: NoticeBus,
    zh: bool,
    on_action: Option<Rc<dyn Fn(NoticeEvent)>>,
) -> View {
    let last = signal(bus.current.get_untracked());
    let dismiss_timer: Rc<RefCell<Option<Spawned<()>>>> = Rc::new(RefCell::new(None));
    let dispose = Rc::clone(&dismiss_timer);
    cleanup(move || {
        if let Some(t) = dispose.borrow_mut().take() {
            t.cancel();
        }
    });
    effect(move || {
        if let Some(t) = dismiss_timer.borrow_mut().take() {
            t.cancel();
        }
        if let Some(ev) = bus.current.get() {
            last.set(Some(ev.clone()));
            if let Some(ttl) = ev.ttl_ms {
                let id = ev.id;
                let slot = Rc::clone(&dismiss_timer);
                let task = spawn(async move {
                    timer(Duration::from_millis(ttl)).await;
                    bus.dismiss(id);
                    let _ = slot.borrow_mut().take();
                });
                *dismiss_timer.borrow_mut() = Some(task);
            }
        }
    });

    let presence = Presence::toast(move || bus.current.with(Option::is_some));
    view()
        .pointer_events(move || {
            let interactive = bus
                .current
                .with(|cur| cur.as_ref().is_some_and(|e| e.ttl_ms.is_none()));
            if interactive {
                PointerEvents::Auto
            } else {
                PointerEvents::None
            }
        })
        .child(when(
            move || presence.mounted.get(),
            move || {
                let Some(ev) = last.get() else {
                    return view().into_element();
                };
                let p = theme.get().palette();
                let is_persistent = ev.ttl_ms.is_none();
                let id = ev.id;
                let tint = match ev.tone {
                    NoticeTone::Success | NoticeTone::Info => p
                        .paper_raised
                        .opacity(if theme.get().is_dark() { 0.45 } else { 0.65 }),
                    NoticeTone::Warning => p.state_warn_soft,
                    NoticeTone::Error => p.state_danger_soft,
                };
                let icon = match ev.tone {
                    NoticeTone::Success => Some((PeerIconName::Check, p.state_success)),
                    NoticeTone::Warning => Some((PeerIconName::Warning, p.state_warn)),
                    NoticeTone::Error => Some((PeerIconName::ShieldAlert, p.state_danger)),
                    NoticeTone::Info => None,
                };

                let shell = view()
                    .relative()
                    .test_id("peer-feedback-toast")
                    .px(px(12.0))
                    .py(px(7.0))
                    .rounded(px(RADIUS_ROW))
                    .style_with(move |s| s.shadow(popover_shadow(theme.get())))
                    .flex_row()
                    .items_center()
                    .gap(px(7.0));
                let mut pill =
                    crate::ui::surface_effects::floating_tinted(shell, theme.get(), tint)
                        .child(match icon {
                            Some((name, color)) => peer_icon(name, 13.5, color),
                            None => status_dot(ev.tone.status_tone(), 6.5, None, p),
                        })
                        .child(
                            text(ev.message.clone())
                                .text_size(px(FONT_SIZE_META))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.graphite_base),
                        );

                if let (Some(act), Some(cb)) = (ev.action.clone(), on_action.clone()) {
                    let ev_cb = ev.clone();
                    pill = pill.child(ghost_button(theme, act.label, None, move || {
                        cb(ev_cb.clone());
                    }));
                }

                if is_persistent {
                    pill = pill.child(icon_button(
                        theme,
                        PeerIconName::Close,
                        12.0,
                        24.0,
                        if zh { "关闭提示" } else { "Dismiss notice" },
                        || false,
                        move || bus.dismiss(id),
                    ));
                }

                presence.bind(pill).into_element()
            },
        ))
}

/// Inline check-pulse confirmation button (e.g. copy / quote / quick save).
/// `75ms` crossfade to green `Check` SVG + gentle scale pulse (`0.88 -> 1.04 -> 1.0`),
/// resets smoothly after `1500ms`. Zero global timers.
pub fn inline_confirm_icon(
    theme: Signal<FrostTheme>,
    rest_icon: PeerIconName,
    rest_label: &'static str,
    done_label: &'static str,
    fail_label: &'static str,
    state: Signal<Option<bool>>,
    on_press: impl Fn() + 'static,
) -> View {
    let alpha = animated_value(1.0);
    let scale = animated_value(1.0);
    effect(move || match state.get() {
        Some(true) if !reduced() => {
            scale.set(0.88);
            let _ = scale.timing(1.04, 90.0, nsh_core::element::Easing::EaseOut);
            let _ = alpha.timing(1.0, 75.0, nsh_core::element::Easing::EaseOut);
        }
        _ => {
            scale.set(1.0);
            alpha.set(1.0);
        }
    });
    let hover_ms = move || if reduced() { 0.0_f32 } else { 100.0_f32 };
    view()
        .w(px(24.0))
        .h(px(24.0))
        .hit_slop(super::button::min_hit_slop(24.0))
        .rounded(px(RADIUS_CHIP))
        .items_center()
        .justify_center()
        .cursor_pointer()
        .role(AccessibilityRole::Button)
        .transition_colors()
        .duration(hover_ms)
        .ease_out()
        .hover(move |s| s.bg(theme.get().palette().control_hover))
        .active(move |s| {
            let s = s.bg(theme.get().palette().control_active);
            if reduced() { s } else { s.scale(0.96) }
        })
        .focus_visible(move |s| {
            s.outline(px(2.0))
                .outline_offset(px(1.0))
                .outline_color(theme.get().palette().focus_ring)
        })
        .disabled(false)
        .disabled_style(|s| s.opacity(0.45))
        .label(move || {
            match state.get() {
                None => rest_label,
                Some(true) => done_label,
                Some(false) => fail_label,
            }
            .to_owned()
        })
        .bind_opacity(&alpha)
        .bind_scale(&scale)
        .on_press(on_press)
        .child(dynamic(move || {
            let p = theme.get().palette();
            match state.get() {
                None => peer_icon(rest_icon, 12.5, p.graphite_soft),
                Some(true) => {
                    peer_icon(PeerIconName::Check, 15.0, p.state_success).test_id(done_label)
                }
                Some(false) => peer_icon(PeerIconName::ShieldAlert, 14.5, p.state_danger),
            }
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn success_toast_auto_dismisses_and_error_persists() {
        #[component]
        fn Harness() -> impl IntoElement {
            let bus = NoticeBus::provide();
            let theme = signal(FrostTheme::Paper);
            view()
                .child(
                    view()
                        .on_press(move || bus.success("已复制"))
                        .child(text("emit-ok")),
                )
                .child(
                    view()
                        .on_press(move || bus.error("网络暂不可用，请重试", None))
                        .child(text("emit-err")),
                )
                .child(peer_feedback_toast(theme, bus, true, None))
                .child(text(move || {
                    format!("active={}", crate::ui::motion::active_count())
                }))
        }

        let mut config = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<Harness>());
        config.clock = nsh_engine::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let mut app = nsh_testing::Headless::start(config).unwrap();
        app.wait_for("emit-ok").unwrap();
        app.press("emit-ok").unwrap();
        app.wait_for("已复制").unwrap();
        app.wait(Duration::from_millis(1950)).unwrap();
        assert!(!app.shows("已复制"));
        app.wait_for("active=0").unwrap();

        app.press("emit-err").unwrap();
        app.wait_for("网络暂不可用，请重试").unwrap();
        app.wait(Duration::from_millis(2200)).unwrap();
        assert!(app.shows("网络暂不可用，请重试"));
    }
}
