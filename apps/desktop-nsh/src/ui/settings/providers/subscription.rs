//! A receipt belongs to one attempt on one channel. The current session in
//! the directory is separate evidence, including when a re-login failed.
use super::*;
use crate::rpc::OAuthSessionPhase as Phase;
use crate::{state_wave4::edits::Source, ui::shell_wave4::SettingsDispatch};

pub(super) struct Actions<F> {
    pub start: Option<F>,
    pub cancel: Rc<dyn Fn(Option<String>)>,
    pub refresh: Option<SettingsDispatch>,
    pub source: Source,
}

pub(super) fn card(
    theme: Signal<FrostTheme>,
    zh: bool,
    provider: &LlmProviderRecord,
    session: Option<&OAuthSessionState>,
    online: bool,
    actions: Actions<impl Fn() + 'static>,
) -> View {
    let tr = |cn: &'static str, en: &'static str| if zh { cn } else { en };
    let shell = settings_section_card(theme, tr("订阅授权登录", "Subscription Sign-In"), None)
        .test_id("subscription-sign-in");
    if online && let Some(sess) = session.filter(|s| s.status == Phase::AwaitingAuthorization) {
        return shell.child(prompt(
            theme,
            zh,
            provider,
            sess,
            actions.source,
            actions.cancel,
        ));
    }

    let phase = session.map(|s| s.status);
    let status = provider.oauth_status.as_deref();
    let connected = status == Some("connected");
    let current = oauth_status_display_label(status, zh);
    let flow = oauth_flow_display_label(provider.oauth_flow.as_deref().unwrap_or("pkce"), zh);
    let waiting = matches!(phase, Some(Phase::SubmittingCode | Phase::Confirming));
    let review = !online
        || phase == Some(Phase::CheckRequired)
        || matches!(status, Some("recovery_required" | "unavailable"))
        || (phase == Some(Phase::Completed) && !connected);
    let success = connected && online && matches!(phase, None | Some(Phase::Completed));
    let previous = if connected {
        tr(
            "原账号当前仍显示已登录。",
            "The original account is still signed in.",
        )
    } else {
        ""
    };
    let (title, detail) = if !online {
        (
            tr("登录状态待核对", "Check sign-in"),
            tr(
                "本地服务已断开。重新连接后，请刷新状态。",
                "Reconnect to the local service, then refresh.",
            )
            .to_owned(),
        )
    } else if waiting {
        (
            tr("正在确认登录结果…", "Checking sign-in…"),
            tr(
                "已收到授权响应，无需再次登录。",
                "Response received. No need to sign in again.",
            )
            .to_owned(),
        )
    } else if review {
        (
            tr("登录结果待核对", "Check sign-in"),
            tr(
                "请刷新状态，确认本机登录结果。",
                "Refresh to verify the sign-in on this device.",
            )
            .to_owned(),
        )
    } else if phase == Some(Phase::Cancelled) {
        (
            tr("已取消本次登录", "Sign-in cancelled"),
            if connected { previous } else { current }.to_owned(),
        )
    } else if phase == Some(Phase::Failed) {
        let message = session
            .and_then(|s| s.message.as_deref())
            .unwrap_or_else(|| tr("请核对账号后再试。", "Check your account and try again."));
        (
            tr("本次登录未完成", "Sign-in unsuccessful"),
            format!("{message} {previous}").trim_end().to_owned(),
        )
    } else if success {
        if phase == Some(Phase::Completed) {
            (
                tr("登录成功", "Sign-in successful"),
                tr(
                    "已确认原账号，登录状态已更新。",
                    "Original account verified. Sign-in updated.",
                )
                .to_owned(),
            )
        } else {
            (
                current,
                tr(
                    "当前订阅账号已登录，无需重复授权。",
                    "Your subscription is signed in. No further action needed.",
                )
                .to_owned(),
            )
        }
    } else {
        (
            current,
            if zh {
                format!("{flow} · 仅限原账号")
            } else {
                format!("{flow} · original account only")
            },
        )
    };

    let control = if waiting && online {
        view()
    } else if review || actions.start.is_none() {
        match actions.refresh {
            Some(dispatch) => secondary_button(
                theme,
                tr("刷新状态", "Refresh status"),
                Some(PeerIconName::Refresh),
                move || (dispatch.0)(crate::state::AppCommand::RefreshSettings),
            )
            .test_id("check-subscription-status"),
            None => view(),
        }
    } else if let Some(start) = actions.start {
        let label = if connected {
            tr("重新登录", "Sign in again")
        } else if matches!(phase, Some(Phase::Cancelled | Phase::Failed)) {
            tr("重试登录", "Retry sign-in")
        } else {
            tr("启动授权登录", "Sign in")
        };
        secondary_button(theme, label, Some(PeerIconName::Lock), start)
            .test_id("channel-reauthorize")
    } else {
        view()
    };

    let row = settings_row(theme, title, Some(detail), control);
    if success {
        shell.child(
            view()
                .w_full()
                .flex_row()
                .gap(px(8.0))
                .items_center()
                .child(crate::ui::icons::peer_icon(
                    PeerIconName::Check,
                    18.,
                    theme.get().palette().state_success,
                ))
                .child(row.flex_1().min_w_0())
                .test_id("subscription-connected"),
        )
    } else {
        shell.child(row)
    }
}

fn prompt(
    theme: Signal<FrostTheme>,
    zh: bool,
    prov: &LlmProviderRecord,
    sess: &OAuthSessionState,
    source: Source,
    cancel_oauth_cb: Rc<dyn Fn(Option<String>)>,
) -> View {
    use crate::state::subscription::{Click, Outcome};
    let bridge = use_context::<std::sync::Arc<RuntimeBridge>>();
    let click = Click {
        source,
        session: sess.session_id.clone(),
        method: prov.auth_method.clone(),
        group: prov.group_id.clone(),
    };
    let opening = signal(None::<Outcome>);
    let sid_cancel = sess.session_id.clone();
    let sess_flow_human = oauth_flow_display_label(&sess.flow, zh);
    let phase_badge = if zh {
        "等待浏览器授权"
    } else {
        "Awaiting sign-in"
    };
    view()
        .w_full()
        .flex_col()
        .gap(px(8.0))
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    text(sess_flow_human)
                        .text_size(px(FONT_SIZE_MICRO))
                        .truncate()
                        .flex_1()
                        .text_color(move || theme.get().palette().graphite_soft),
                )
                .child(neutral_badge(theme, phase_badge)),
        )
        .when_some(sess.user_code.clone(), |c, code| {
            c.child(
                view()
                    .w_full()
                    .p(px(12.0))
                    .rounded(px(RADIUS_ROW))
                    .bg(move || theme.get().palette().paper_sunken)
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        text(if zh { "设备授权码" } else { "Device code" })
                            .text_size(px(FONT_SIZE_META))
                            .text_color(move || theme.get().palette().graphite_soft),
                    )
                    .child(
                        text(code)
                            .text_size(px(FONT_SIZE_TITLE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(move || theme.get().palette().graphite_base),
                    ),
            )
        })
        .when_some(sess.message.clone(), |c, msg| {
            c.child(
                text(msg)
                    .text_size(px(FONT_SIZE_META))
                    .text_color(move || theme.get().palette().graphite_soft),
            )
        })
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    primary_button(
                        theme,
                        if zh {
                            "在浏览器中登录"
                        } else {
                            "Continue in browser"
                        },
                        Some(PeerIconName::ExternalLink),
                        move || {
                            if opening.get_untracked() == Some(Outcome::Checking) {
                                return;
                            }
                            let Some(bridge) = bridge.clone() else {
                                opening.set(Some(Outcome::Stale));
                                return;
                            };
                            opening.set(Some(Outcome::Checking));
                            let request = click.clone();
                            let _job = spawn(async move {
                                let result = bridge
                                    .open_subscription(request, || {
                                        opening.try_get() == Some(Some(Outcome::Checking))
                                    })
                                    .await;
                                let _ = opening.try_set(Some(result));
                            });
                        },
                    )
                    .test_id("subscription-browser"),
                )
                .child(secondary_button(
                    theme,
                    if zh { "取消授权" } else { "Cancel" },
                    Some(PeerIconName::Close),
                    move || {
                        cancel_oauth_cb(Some(sid_cancel.clone()));
                    },
                )),
        )
        .child(dynamic(move || {
            view().w_full().when_some(opening.get(), |v, result| {
                v.child(
                    text(result.label(zh))
                        .text_size(px(FONT_SIZE_META))
                        .text_color(move || theme.get().palette().graphite_soft),
                )
            })
        }))
}
