//! Settings Center `providers` panel (`276pt` master list + 100% full-width detail):
//! - Provider CRUD + connectivity test + dynamic model listing;
//! - Restrained header: strictly `1 primary button + ··· borderless overflow menu`;
//! - Unified `oauth.prompt` interactive loop (ChatGPT PKCE / Grok Device Flow: auth link,
//!   device code badge, waiting state, manual code/callback submission, cancel);
//! - ADR 142 Channel Budget & Isolated Billing Calibration (`incognito(true)` WebView
//!   gated behind explicit consent, coordinated with `OverlayAirspaceCoordinator`, honest
//!   fallback when WebKitGTK is unavailable, syncing ONLY through host RPCs).

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    element::{View, WebNavigation, scroll, web_view},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{LlmProviderRecord, OAuthSessionPhase, OAuthSessionState},
    state::RuntimeBridge,
    ui::{
        airspace::{
            OVERLAY_BILLING_CALIBRATION, OVERLAY_OVERFLOW_MENU, OVERLAY_SETTINGS_CENTER,
            OverlayAirspaceCoordinator,
        },
        controls::{
            OverflowMenuAction, neutral_badge, overflow_ellipsis_menu, primary_button,
            raised_section_card, recessed_input, secondary_button, segmented_control, settings_row,
            settings_section_card, stat_summary_cell, status_dot,
        },
        icons::{PeerIconName, peer_icon},
        theme::{
            FONT_SIZE_BODY, FONT_SIZE_DISPLAY, FONT_SIZE_META, FONT_SIZE_MICRO, FONT_SIZE_TITLE,
            FrostTheme, RADIUS_PILL, RADIUS_ROW, SETTINGS_MASTER_WIDTH, StatusTone,
        },
    },
};

/// Render state for ADR 142 Isolated Billing Calibration WebView.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BillingCalibrationRenderState {
    ConsentRequired,
    AirspaceSuspended,
    WebViewUnavailableFallback,
    LiveIsolatedWebView,
}

/// Pure deterministic resolver for ADR 142 isolated billing calibration surface.
pub fn resolve_billing_calibration_state(
    consent_confirmed: bool,
    airspace_blocked_by_other_overlay: bool,
    webview_available: bool,
    embedded_capture: bool,
) -> BillingCalibrationRenderState {
    if !consent_confirmed {
        BillingCalibrationRenderState::ConsentRequired
    } else if airspace_blocked_by_other_overlay {
        BillingCalibrationRenderState::AirspaceSuspended
    } else if embedded_capture || !webview_available {
        BillingCalibrationRenderState::WebViewUnavailableFallback
    } else {
        BillingCalibrationRenderState::LiveIsolatedWebView
    }
}

/// Callback bundle for the Model Providers (`providers`) settings section.
#[derive(Clone)]
pub struct ProvidersCallbacks {
    pub on_save_provider: Rc<dyn Fn(LlmProviderRecord)>,
    pub on_remove_provider: Rc<dyn Fn(String)>,
    pub on_test_provider: Rc<dyn Fn(String)>,
    pub on_start_oauth: Rc<dyn Fn(String, String)>,
    pub on_submit_oauth_code: Rc<dyn Fn(String, String)>,
    pub on_cancel_oauth: Rc<dyn Fn(Option<String>)>,
    pub on_save_budget: Rc<dyn Fn(String, String, String, Option<String>)>,
}

/// Renders the `276pt` provider master list + 100% full-width provider detail page.
#[allow(clippy::too_many_arguments)]
pub fn providers_settings_view(
    theme: Signal<FrostTheme>,
    zh: bool,
    providers: Vec<LlmProviderRecord>,
    oauth_session: Option<OAuthSessionState>,
    dirty: Signal<bool>,
    airspace: OverlayAirspaceCoordinator,
    webview_available_override: Option<bool>,
    callbacks: ProvidersCallbacks,
) -> View {
    let initial_id = providers
        .first()
        .map(|pr| pr.id.clone())
        .unwrap_or_default();
    let selected_id = signal(initial_id);
    let editing_name = signal(
        providers
            .first()
            .map(|pr| pr.name.clone())
            .unwrap_or_default(),
    );
    let editing_url = signal(
        providers
            .first()
            .map(|pr| pr.base_url.clone())
            .unwrap_or_default(),
    );
    let editing_key = signal(
        providers
            .first()
            .map(|pr| pr.api_key_masked.clone())
            .unwrap_or_default(),
    );
    let budget_draft = signal(
        providers
            .first()
            .and_then(|pr| pr.monthly_budget_limit.clone())
            .unwrap_or_else(|| "100.00".to_owned()),
    );
    let budget_currency_idx = signal(
        if providers
            .first()
            .is_some_and(|pr| pr.budget_currency.eq_ignore_ascii_case("CNY"))
        {
            1usize
        } else {
            0usize
        },
    );
    let oauth_code_input = signal(String::new());
    let calibration_consent = signal(false);
    let overflow_open = signal(false);

    let embedded_capture = RuntimeBridge::global().is_embedded_capture();
    let wv_avail = signal(webview_available_override.unwrap_or(false));
    if webview_available_override.is_none() && !embedded_capture {
        let _probe = spawn(async move {
            let avail = web_view_available().await;
            let _ = wv_avail.try_set(avail);
        });
    }

    let p = theme.get().palette();
    let providers_for_add = providers.clone();
    let add_cb = Rc::clone(&callbacks.on_save_provider);

    // Left 276pt master column
    let mut list_rows = view().w_full().flex_col().gap(px(4.0));
    for prov in &providers {
        let pid = prov.id.clone();
        let prov_clone = prov.clone();
        let hover_bg = p.paper_hover;
        let tone = if prov.connected {
            StatusTone::Good
        } else {
            StatusTone::Warn
        };

        list_rows = list_rows.child(dynamic(move || {
            let pal = theme.get().palette();
            let is_sel = selected_id.get() == pid;
            let snap = prov_clone.clone();

            view()
                .w_full()
                .px(px(10.0))
                .py(px(10.0))
                .rounded(px(RADIUS_ROW))
                .flex_col()
                .gap(px(4.0))
                .cursor_pointer()
                .bg(if is_sel {
                    pal.paper_raised
                } else {
                    pal.paper_sunken.opacity(0.0)
                })
                .when(is_sel, |v| v.border_1().border_color(pal.hairline))
                .hover(move |s| if is_sel { s } else { s.bg(hover_bg) })
                .on_press(move || {
                    overflow_open.set(false);
                    calibration_consent.set(false);
                    airspace.set_open(OVERLAY_OVERFLOW_MENU, false);
                    airspace.set_open(OVERLAY_BILLING_CALIBRATION, false);
                    selected_id.set(snap.id.clone());
                    editing_name.set(snap.name.clone());
                    editing_url.set(snap.base_url.clone());
                    editing_key.set(snap.api_key_masked.clone());
                    budget_draft.set(
                        snap.monthly_budget_limit
                            .clone()
                            .unwrap_or_else(|| "100.00".to_owned()),
                    );
                    budget_currency_idx.set(usize::from(
                        snap.budget_currency.eq_ignore_ascii_case("CNY"),
                    ));
                    dirty.set(false);
                })
                .label(prov_clone.name.clone())
                .child(
                    view()
                        .w_full()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .child(
                            text(prov_clone.name.clone())
                                .text_size(px(FONT_SIZE_BODY))
                                .font_weight(if is_sel {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .truncate()
                                .flex_1()
                                .text_color(pal.graphite_base),
                        )
                        .when(prov_clone.is_default, |r| {
                            r.child(neutral_badge(theme, if zh { "默认" } else { "Default" }))
                        }),
                )
                .child(
                    view()
                        .w_full()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .child(
                            text(prov_clone.protocol.clone())
                                .text_size(px(FONT_SIZE_MICRO))
                                .whitespace_nowrap()
                                .text_color(pal.graphite_fade),
                        )
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(4.0))
                                .flex_shrink_0()
                                .child(status_dot(tone, 6.0, None, pal))
                                .child(
                                    text(if zh {
                                        format!("{} 模型", prov_clone.model_count)
                                    } else {
                                        format!("{} models", prov_clone.model_count)
                                    })
                                    .text_size(px(FONT_SIZE_MICRO))
                                    .whitespace_nowrap()
                                    .text_color(pal.graphite_soft),
                                ),
                        ),
                )
        }));
    }

    let master_column = view()
        .w(px(SETTINGS_MASTER_WIDTH))
        .flex_shrink_0()
        .flex_col()
        .gap(px(12.0))
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    text(if zh {
                        "模型提供商"
                    } else {
                        "Model Providers"
                    })
                    .text_size(px(FONT_SIZE_TITLE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.graphite_base),
                )
                .child(secondary_button(
                    theme,
                    if zh { "新增渠道" } else { "Add" },
                    Some(PeerIconName::Plus),
                    move || {
                        let idx = providers_for_add.len() + 1;
                        let new_rec = LlmProviderRecord {
                            id: format!("prov-custom-{idx}"),
                            group_id: format!("grp-custom-{idx}"),
                            name: if zh {
                                format!("自定义兼容接口 #{idx}")
                            } else {
                                format!("Custom Provider #{idx}")
                            },
                            channel_id: "custom".to_owned(),
                            protocol: "openai_compatible".to_owned(),
                            auth_method: "api_key".to_owned(),
                            base_url: "https://api.example.com/v1".to_owned(),
                            api_key_masked: String::new(),
                            is_default: false,
                            connected: false,
                            model_count: 0,
                            models: Vec::new(),
                            supports_oauth: false,
                            oauth_flow: None,
                            last_test_summary: None,
                            monthly_budget_limit: Some("50.00".to_owned()),
                            budget_currency: "USD".to_owned(),
                            budget_revision: String::new(),
                            billing_portal_url: None,
                            last_calibration_note: None,
                        };
                        selected_id.set(new_rec.id.clone());
                        editing_name.set(new_rec.name.clone());
                        editing_url.set(new_rec.base_url.clone());
                        editing_key.set(String::new());
                        add_cb(new_rec);
                    },
                )),
        )
        .child(
            raised_section_card(theme)
                .w_full()
                .p(px(8.0))
                .child(scroll().max_h(px(520.0)).child(list_rows)),
        );

    let detail_providers = providers;
    let detail_cbs = callbacks;
    let detail_oauth = oauth_session;

    let detail_column = view().flex_1().min_w_0().flex_col().child(dynamic(move || {
        let pal = theme.get().palette();
        let cur_id = selected_id.get();
        let Some(prov) = detail_providers
            .iter()
            .find(|pr| pr.id == cur_id)
            .or_else(|| detail_providers.first())
        else {
            return settings_section_card(
                theme,
                if zh { "尚未配置模型渠道" } else { "No providers configured" },
                Some(
                    if zh {
                        "点击左侧「新增渠道」接入 OpenAI / Anthropic / GLM / Grok 或兼容服务。"
                    } else {
                        "Click Add on the left to connect a provider."
                    }
                    .to_owned(),
                ),
            );
        };

        let prov_save = prov.clone();
        let save_cb = Rc::clone(&detail_cbs.on_save_provider);
        let test_cb = Rc::clone(&detail_cbs.on_test_provider);
        let remove_cb = Rc::clone(&detail_cbs.on_remove_provider);
        let pid_test = prov.id.clone();
        let pid_remove = prov.id.clone();

        let overflow_items = vec![
            OverflowMenuAction {
                key: "test".to_owned(),
                label: if zh { "测试连通性" } else { "Test connection" }.to_owned(),
                icon: Some(PeerIconName::Refresh),
                danger: false,
                on_select: Rc::new(move || test_cb(pid_test.clone())),
            },
            OverflowMenuAction {
                key: "remove".to_owned(),
                label: if zh { "删除该渠道" } else { "Remove provider" }.to_owned(),
                icon: Some(PeerIconName::Trash),
                danger: true,
                on_select: Rc::new(move || remove_cb(pid_remove.clone())),
            },
        ];

        // Header: 1 primary CTA + `···` borderless overflow menu
        let header = view()
            .w_full()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                view()
                    .flex_col()
                    .min_w_0()
                    .flex_1()
                    .gap(px(3.0))
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                text(prov.name.clone())
                                    .text_size(px(FONT_SIZE_DISPLAY))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .text_color(pal.graphite_base),
                            )
                            .child(neutral_badge(theme, prov.auth_method.clone())),
                    )
                    .child(
                        text(
                            prov.last_test_summary
                                .clone()
                                .unwrap_or_else(|| prov.base_url.clone()),
                        )
                        .text_size(px(FONT_SIZE_META))
                        .truncate()
                        .text_color(pal.graphite_soft),
                    ),
            )
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .flex_shrink_0()
                    .child(primary_button(
                        theme,
                        if zh { "保存渠道" } else { "Save provider" },
                        Some(PeerIconName::Check),
                        move || {
                            let mut next = prov_save.clone();
                            next.name = editing_name.get_untracked();
                            next.base_url = editing_url.get_untracked();
                            next.api_key_masked = editing_key.get_untracked();
                            dirty.set(false);
                            save_cb(next);
                        },
                    ))
                    .child(overflow_ellipsis_menu(
                        theme,
                        overflow_open,
                        if zh { "更多操作" } else { "More actions" },
                        overflow_items,
                        Rc::new(move |is_open| {
                            airspace.set_open(OVERLAY_OVERFLOW_MENU, is_open);
                        }),
                    )),
            );

        // 3-column full-width summary grid
        let summary_grid = view()
            .w_full()
            .flex_row()
            .items_stretch()
            .gap(px(12.0))
            .child(stat_summary_cell(
                theme,
                if zh { "连接状态" } else { "Status" },
                if prov.connected {
                    if zh { "已连接" } else { "Connected" }
                } else if zh {
                    "待验证"
                } else {
                    "Unverified"
                },
                Some(prov.protocol.clone()),
            ))
            .child(stat_summary_cell(
                theme,
                if zh { "已发现模型" } else { "Discovered models" },
                format!("{}", prov.model_count),
                prov.models.first().cloned(),
            ))
            .child(stat_summary_cell(
                theme,
                if zh { "月度预算上限" } else { "Monthly budget" },
                format!(
                    "{} {}",
                    prov.budget_currency,
                    prov.monthly_budget_limit.as_deref().unwrap_or("--")
                ),
                prov.last_calibration_note.clone(),
            ));

        // Connection form card
        let form_card = settings_section_card(
            theme,
            if zh { "渠道连接配置" } else { "Connection Settings" },
            None,
        )
        .child(settings_row(
            theme,
            if zh { "渠道名称" } else { "Provider name" },
            None,
            view().w(px(300.0)).child(recessed_input(
                theme,
                move || editing_name.get(),
                "Provider name",
                "provider-name",
                move |v| {
                    editing_name.set(v.to_owned());
                    dirty.set(true);
                },
            )),
        ))
        .child(settings_row(
            theme,
            if zh { "接口地址 (Base URL)" } else { "Base URL" },
            None,
            view().w(px(300.0)).child(recessed_input(
                theme,
                move || editing_url.get(),
                "https://api.openai.com/v1",
                "provider-url",
                move |v| {
                    editing_url.set(v.to_owned());
                    dirty.set(true);
                },
            )),
        ))
        .child(settings_row(
            theme,
            if zh { "API 密钥（本机加密存储）" } else { "API Key (local keychain)" },
            None,
            view().w(px(300.0)).child(recessed_input(
                theme,
                move || editing_key.get(),
                "sk-...",
                "provider-key",
                move |v| {
                    editing_key.set(v.to_owned());
                    dirty.set(true);
                },
            )),
        ));

        // Unified `oauth.prompt` interactive panel (PKCE / Device Flow)
        let start_oauth_cb = Rc::clone(&detail_cbs.on_start_oauth);
        let submit_oauth_cb = Rc::clone(&detail_cbs.on_submit_oauth_code);
        let cancel_oauth_cb = Rc::clone(&detail_cbs.on_cancel_oauth);
        let oauth_pid = prov.id.clone();
        let oauth_flow = prov
            .oauth_flow
            .clone()
            .unwrap_or_else(|| "pkce".to_owned());

        let mut oauth_card = settings_section_card(
            theme,
            if zh {
                "OAuth 订阅授权（oauth.prompt 统一回路）"
            } else {
                "OAuth Subscription Flow (oauth.prompt)"
            },
            Some(
                if zh {
                    "支持 ChatGPT PKCE 与 Grok Device Flow：展示授权链接与设备验证码、等待态、手动回填及取消。"
                } else {
                    "Supports ChatGPT PKCE & Grok Device Flow with auth link, device code, manual submit, and cancel."
                }
                .to_owned(),
            ),
        );

        let matching_session = detail_oauth
            .as_ref()
            .filter(|s| s.provider_or_server_id == prov.id || s.domain == "llm");

        if let Some(sess) = matching_session {
            let sid_submit = sess.session_id.clone();
            let sid_cancel = sess.session_id.clone();
            let phase_badge = match sess.status {
                OAuthSessionPhase::AwaitingAuthorization => {
                    if zh { "等待浏览器授权" } else { "Awaiting browser sign-in" }
                }
                OAuthSessionPhase::SubmittingCode => {
                    if zh { "提交中…" } else { "Submitting…" }
                }
                OAuthSessionPhase::Completed => {
                    if zh { "授权已完成" } else { "Authorized" }
                }
                OAuthSessionPhase::Cancelled => {
                    if zh { "已取消" } else { "Cancelled" }
                }
                OAuthSessionPhase::Failed => {
                    if zh { "授权失败" } else { "Failed" }
                }
            };
            oauth_card = oauth_card
                .child(
                    view()
                        .w_full()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            text(format!("{} · {}", sess.flow, sess.authorization_url))
                                .text_size(px(FONT_SIZE_MICRO))
                                .truncate()
                                .flex_1()
                                .text_color(pal.graphite_soft),
                        )
                        .child(neutral_badge(theme, phase_badge)),
                )
                .when_some(sess.user_code.clone(), |c, code| {
                    c.child(
                        view()
                            .w_full()
                            .p(px(12.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(pal.paper_sunken)
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                text(if zh { "设备授权码" } else { "Device code" })
                                    .text_size(px(FONT_SIZE_META))
                                    .text_color(pal.graphite_soft),
                            )
                            .child(
                                text(code)
                                    .text_size(px(FONT_SIZE_TITLE))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.graphite_base),
                            ),
                    )
                })
                .when_some(sess.message.clone(), |c, msg| {
                    c.child(
                        text(msg)
                            .text_size(px(FONT_SIZE_META))
                            .text_color(pal.graphite_soft),
                    )
                })
                .child(
                    view()
                        .w_full()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(view().flex_1().child(recessed_input(
                            theme,
                            move || oauth_code_input.get(),
                            if zh {
                                "粘贴授权验证码或回调 URL…"
                            } else {
                                "Paste authorization code or callback URL…"
                            },
                            "oauth-code-input",
                            move |v| oauth_code_input.set(v.to_owned()),
                        )))
                        .child(primary_button(
                            theme,
                            if zh { "提交授权码" } else { "Submit code" },
                            Some(PeerIconName::Check),
                            move || {
                                submit_oauth_cb(sid_submit.clone(), oauth_code_input.get_untracked());
                            },
                        ))
                        .child(secondary_button(
                            theme,
                            if zh { "取消授权" } else { "Cancel" },
                            Some(PeerIconName::Close),
                            move || {
                                cancel_oauth_cb(Some(sid_cancel.clone()));
                            },
                        )),
                );
        } else {
            let flow_btn = oauth_flow.clone();
            oauth_card = oauth_card.child(settings_row(
                theme,
                if zh { "发起本机 OAuth 登录" } else { "Start OAuth sign-in" },
                Some(if zh {
                    format!("协议模式：{flow_btn}（凭据仅存本机安全库）")
                } else {
                    format!("Flow: {flow_btn} (tokens stored locally)")
                }),
                secondary_button(
                    theme,
                    if zh { "启动 OAuth 授权" } else { "Start OAuth" },
                    Some(PeerIconName::Lock),
                    move || start_oauth_cb(oauth_pid.clone(), flow_btn.clone()),
                ),
            ));
        }

        // ADR 142 Budget & Isolated Billing Calibration card
        let budget_pid = prov.id.clone();
        let budget_save_cb = Rc::clone(&detail_cbs.on_save_budget);
        let cal_pid = prov.id.clone();
        let cal_save_cb = Rc::clone(&detail_cbs.on_save_budget);
        let portal_url = prov
            .billing_portal_url
            .clone()
            .unwrap_or_else(|| "https://platform.openai.com/usage".to_owned());
        let other_overlay_open = airspace
            .has_overlay_other_than(&[OVERLAY_SETTINGS_CENTER, OVERLAY_BILLING_CALIBRATION]);
        let cal_state = resolve_billing_calibration_state(
            calibration_consent.get(),
            other_overlay_open,
            wv_avail.get(),
            embedded_capture,
        );

        let calibration_surface = match cal_state {
            BillingCalibrationRenderState::ConsentRequired => view()
                .w_full()
                .p(px(12.0))
                .rounded(px(RADIUS_ROW))
                .bg(pal.paper_sunken)
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(
                    text(if zh {
                        "ADR 142 隔离账单校准默认关闭。确认后按需挂载独立 incognito WebView，仅经宿主 RPC 同步校准结果。"
                    } else {
                        "ADR 142 isolated billing calibration mounts an ephemeral incognito WebView only after explicit consent."
                    })
                    .text_size(px(FONT_SIZE_META))
                    .flex_1()
                    .text_color(pal.graphite_soft),
                )
                .child(secondary_button(
                    theme,
                    if zh { "确认并启动校准视图" } else { "Confirm & open" },
                    Some(PeerIconName::ShieldCheck),
                    move || {
                        calibration_consent.set(true);
                        airspace.set_open(OVERLAY_BILLING_CALIBRATION, true);
                    },
                )),
            BillingCalibrationRenderState::AirspaceSuspended => view()
                .w_full()
                .p(px(12.0))
                .rounded(px(RADIUS_ROW))
                .bg(pal.paper_sunken)
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(peer_icon(PeerIconName::Monitor, 14.0, pal.graphite_soft))
                .child(
                    text(if zh {
                        "浮层展开中 · 隔离账单 WebView 已自动挂起避免遮挡"
                    } else {
                        "Overlay active · isolated billing WebView paused to avoid airspace occlusion"
                    })
                    .text_size(px(FONT_SIZE_META))
                    .text_color(pal.graphite_soft),
                ),
            BillingCalibrationRenderState::WebViewUnavailableFallback => view()
                .w_full()
                .p(px(12.0))
                .rounded(px(RADIUS_ROW))
                .bg(pal.paper_sunken)
                .flex_col()
                .gap(px(8.0))
                .child(
                    text(if zh {
                        "当前环境未检测到可用 WebKitGTK / 原生 WebView，已诚实降级为手动校准录入（仅通过宿主 usage.channelBudget RPC 写回）。"
                    } else {
                        "WebKitGTK / WebView unavailable; degraded cleanly to manual budget calibration via host RPC."
                    })
                    .text_size(px(FONT_SIZE_META))
                    .text_color(pal.graphite_base),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(primary_button(
                            theme,
                            if zh { "写回校准基线" } else { "Commit calibration" },
                            Some(PeerIconName::Check),
                            move || {
                                let cur_code = if budget_currency_idx.get_untracked() == 1 {
                                    "CNY".to_owned()
                                } else {
                                    "USD".to_owned()
                                };
                                cal_save_cb(
                                    cal_pid.clone(),
                                    budget_draft.get_untracked(),
                                    cur_code,
                                    Some("已通过宿主 RPC 完成隔离账单校准写回".to_owned()),
                                );
                                calibration_consent.set(false);
                                airspace.set_open(OVERLAY_BILLING_CALIBRATION, false);
                            },
                        ))
                        .child(secondary_button(
                            theme,
                            if zh { "关闭隔离会话" } else { "Close session" },
                            None,
                            move || {
                                calibration_consent.set(false);
                                airspace.set_open(OVERLAY_BILLING_CALIBRATION, false);
                            },
                        )),
                ),
            BillingCalibrationRenderState::LiveIsolatedWebView => view()
                .w_full()
                .flex_col()
                .gap(px(8.0))
                .child(
                    view()
                        .w_full()
                        .h(px(220.0))
                        .rounded(px(RADIUS_ROW))
                        .overflow_hidden()
                        .child(
                            web_view(portal_url.clone())
                                .incognito(true)
                                .on_load(|_: &WebNavigation| {})
                                .on_error(|_: &str| {})
                                .flex_1(),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(primary_button(
                            theme,
                            if zh { "同步校准结果" } else { "Sync calibration" },
                            Some(PeerIconName::Check),
                            move || {
                                let cur_code = if budget_currency_idx.get_untracked() == 1 {
                                    "CNY".to_owned()
                                } else {
                                    "USD".to_owned()
                                };
                                cal_save_cb(
                                    cal_pid.clone(),
                                    budget_draft.get_untracked(),
                                    cur_code,
                                    Some("ADR 142 隔离账单校准已通过宿主 RPC 同步".to_owned()),
                                );
                                calibration_consent.set(false);
                                airspace.set_open(OVERLAY_BILLING_CALIBRATION, false);
                            },
                        ))
                        .child(secondary_button(
                            theme,
                            if zh { "关闭隔离视图" } else { "Close view" },
                            None,
                            move || {
                                calibration_consent.set(false);
                                airspace.set_open(OVERLAY_BILLING_CALIBRATION, false);
                            },
                        )),
                ),
        };

        let budget_card = settings_section_card(
            theme,
            if zh {
                "ADR 142 渠道预算与隔离账单校准"
            } else {
                "ADR 142 Channel Budget & Isolated Calibration"
            },
            Some(
                if zh {
                    "按渠道设置月度预算上限（USD / CNY），账单核对严格运行在按需隔离会话内。"
                } else {
                    "Configure monthly USD/CNY spend budgets with isolated billing calibration."
                }
                .to_owned(),
            ),
        )
        .child(settings_row(
            theme,
            if zh { "月度预算上限" } else { "Monthly spend cap" },
            None,
            view()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(segmented_control(
                    theme,
                    budget_currency_idx,
                    vec![(0usize, "USD".to_owned()), (1usize, "CNY".to_owned())],
                ))
                .child(view().w(px(110.0)).child(recessed_input(
                    theme,
                    move || budget_draft.get(),
                    "100.00",
                    "budget-limit",
                    move |v| budget_draft.set(v.to_owned()),
                )))
                .child(secondary_button(
                    theme,
                    if zh { "保存预算" } else { "Save budget" },
                    None,
                    move || {
                        let cur_code = if budget_currency_idx.get_untracked() == 1 {
                            "CNY".to_owned()
                        } else {
                            "USD".to_owned()
                        };
                        budget_save_cb(
                            budget_pid.clone(),
                            budget_draft.get_untracked(),
                            cur_code,
                            None,
                        );
                    },
                )),
        ))
        .child(calibration_surface);

        // Models chip list
        let mut model_chips = view().w_full().flex_row().flex_wrap().gap(px(6.0));
        for m in &prov.models {
            model_chips = model_chips.child(
                view()
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded(px(RADIUS_PILL))
                    .bg(pal.paper_sunken)
                    .child(
                        text(m.clone())
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(pal.graphite_base),
                    ),
            );
        }

        view()
            .w_full()
            .flex_col()
            .gap(px(18.0))
            .child(header)
            .child(summary_grid)
            .child(form_card)
            .child(oauth_card)
            .child(budget_card)
            .when(!prov.models.is_empty(), |col| {
                col.child(
                    settings_section_card(
                        theme,
                        if zh { "渠道可用模型" } else { "Channel Models" },
                        None,
                    )
                    .child(model_chips),
                )
            })
    }));

    view()
        .w_full()
        .flex_row()
        .items_start()
        .gap(px(24.0))
        .child(master_column)
        .child(detail_column)
}
