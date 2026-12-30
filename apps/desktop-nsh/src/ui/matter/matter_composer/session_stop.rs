//! A running detail may precede getSession or survive a reconnect.
//! Render and dispatch from the same identity check. A retry is read-only.
use super::*;
use crate::rpc::worker_conversation::RunKey;
use crate::ui::matter::worker_stream::SessionReload;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Availability {
    Inactive,
    MissingAccess,
    MissingSession,
    Ready,
}

pub(super) fn available(
    status: Option<Memo<live_status::Status>>,
    readable: Memo<bool>,
    run: Option<(RunKey, Signal<Value>)>,
) -> Memo<Availability> {
    computed(move || {
        if !status.is_some_and(|s| s.get().can_stop) {
            Availability::Inactive
        } else if !readable.get() {
            Availability::MissingAccess
        } else if run.as_ref().is_some_and(|(target, session)| {
            serde_json::from_value::<peer_contract::responses::WorkerSessionView>(session.get())
                .ok()
                .and_then(|s| target.verified_session(&s))
                .is_some()
        }) {
            Availability::Ready
        } else {
            Availability::MissingSession
        }
    })
}

pub(super) fn notice(
    theme: Signal<FrostTheme>,
    zh: bool,
    availability: Memo<Availability>,
    stopping: Memo<bool>,
    scope: String,
    access: Arc<RuntimeBridge>,
) -> impl IntoElement {
    let reload = use_context::<SessionReload>();
    let retry_failed = signal(false);
    dynamic(move || {
        let state = availability.get();
        if matches!(state, Availability::Inactive | Availability::Ready) || stopping.get() {
            return None;
        }
        let fetching = reload.as_ref().is_some_and(|r| r.reading.get());
        let (cn, en) = if retry_failed.get() {
            (
                "暂时无法刷新，请重新打开子线程。",
                "Reopen the worker to refresh its session.",
            )
        } else if state == Availability::MissingAccess {
            (
                "尚未确认会话权限，暂时无法停止。",
                "Check access before stopping.",
            )
        } else if fetching {
            ("正在核对执行会话…", "Checking worker session…")
        } else {
            (
                "尚未确认执行会话，暂时无法停止。",
                "Verify the worker session before stopping.",
            )
        };
        let retry = reload.clone();
        let b = access.clone();
        let w = scope.clone();
        Some(
            view()
                .w_full()
                .flex_row()
                .gap(px(6.))
                .items_center()
                .test_id("worker-stop-notice")
                .child(
                    text(if zh { cn } else { en })
                        .flex_1()
                        .min_w_0()
                        .text_size(px(crate::ui::theme::FONT_SIZE_META))
                        .text_color(move || theme.get().palette().graphite_soft),
                )
                .when(!fetching, move |v| {
                    v.child(
                        secondary_button(
                            theme,
                            if zh { "刷新会话" } else { "Refresh" },
                            None,
                            move || {
                                if stopping.get_untracked() || state != availability.get_untracked()
                                {
                                    return;
                                }
                                if state == Availability::MissingAccess {
                                    b.send_worker_command(AppCommand::ReadAccess(w.clone()));
                                }
                                retry_failed
                                    .set(!retry.as_ref().is_some_and(|r| r.enqueue_refresh()));
                            },
                        )
                        .test_id("worker-stop-refresh"),
                    )
                }),
        )
    })
}
