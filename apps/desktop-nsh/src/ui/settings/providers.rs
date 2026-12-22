//! Settings Center `providers` panel (`276pt` master list + 100% full-width detail):
//! - Grouped channel directory (`groupId` 1:1 with `v0.1.0` `ProviderDirectory.tsx`),
//!   official vendored brand SVG marks, accurate model counts, and human-readable
//!   protocol & authentication labels (zero raw internal enums or RPC names);
//! - Full per-channel model management (view configured models, add model, remove model,
//!   set default model, test connectivity, refresh remote catalog);
//! - Conditional OAuth subscription sign-in panel (ONLY shown for genuine OAuth channels
//!   such as ChatGPT / Grok subscription; hidden on pure API-key channels);
//! - Channel monthly budget & isolated billing calibration (`incognito(true)` WebView
//!   gated behind explicit consent and coordinated with `OverlayAirspaceCoordinator`).

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    element::{View, WebNavigation, scroll, web_view},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{
        LlmProviderRecord, OAuthSessionPhase, OAuthSessionState, auth_method_display_label,
        oauth_flow_display_label, oauth_status_display_label, protocol_display_label,
    },
    state::RuntimeBridge,
    ui::{
        airspace::{
            OVERLAY_BILLING_CALIBRATION, OVERLAY_SETTINGS_CENTER, OverlayAirspaceCoordinator,
        },
        controls::{
            OverflowMenuAction, neutral_badge, primary_button, raised_section_card, recessed_input,
            secondary_button, segmented_control, settings_row, settings_section_card,
            stat_summary_cell, status_dot,
        },
        icons::{PeerIconName, llm_provider_brand_icon, peer_icon},
        theme::{
            FONT_SIZE_BODY, FONT_SIZE_DISPLAY, FONT_SIZE_META, FONT_SIZE_MICRO, FONT_SIZE_TITLE,
            FrostTheme, RADIUS_ROW, SETTINGS_MASTER_WIDTH, StatusTone,
        },
    },
};

/// Render state for isolated billing calibration WebView.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BillingCalibrationRenderState {
    ConsentRequired,
    AirspaceSuspended,
    WebViewUnavailableFallback,
    LiveIsolatedWebView,
}

/// Pure deterministic resolver for isolated billing calibration surface.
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
    pub on_add_model: Rc<dyn Fn(String, String, Option<String>)>,
    pub on_remove_model: Rc<dyn Fn(String, String)>,
    pub on_set_default_model: Rc<dyn Fn(String, String)>,
    pub on_fetch_models: Rc<dyn Fn(String, String)>,
    pub on_start_oauth: Rc<dyn Fn(String, String)>,
    pub on_submit_oauth_code: Rc<dyn Fn(String, String)>,
    pub on_cancel_oauth: Rc<dyn Fn(Option<String>)>,
    pub on_save_budget: Rc<dyn Fn(String, String, String, Option<String>)>,
}

fn provider_directory_subtitle(prov: &LlmProviderRecord, zh: bool) -> (String, StatusTone) {
    let signed_out = prov.supports_oauth && prov.oauth_status.as_deref() != Some("connected");
    if signed_out {
        return (
            oauth_status_display_label(prov.oauth_status.as_deref(), zh).to_owned(),
            StatusTone::Warning,
        );
    }
    let failures = prov
        .model_entries
        .iter()
        .filter(|m| {
            matches!(
                m.connection_state.as_deref(),
                Some("unavailable" | "needs_attention")
            )
        })
        .count();
    if failures > 0 {
        let label = if zh {
            format!("{failures} 个模型连接异常")
        } else if failures == 1 {
            "1 model connection issue".to_owned()
        } else {
            format!("{failures} model connection issues")
        };
        return (label, StatusTone::Error);
    }
    let auth_lbl = auth_method_display_label(&prov.auth_method, zh);
    let label = if zh {
        format!("{auth_lbl} · {} 个模型", prov.model_count)
    } else if prov.model_count == 1 {
        format!("{auth_lbl} · 1 model")
    } else {
        format!("{auth_lbl} · {} models", prov.model_count)
    };
    let tone = if prov.connected || prov.api_key_configured {
        StatusTone::Success
    } else {
        StatusTone::Warning
    };
    (label, tone)
}

fn format_context_window(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        format!("{}M", tokens / 1_000_000)
    } else if tokens >= 1_000 {
        format!("{}K", tokens / 1_000)
    } else {
        tokens.to_string()
    }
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
    use super::session::ChannelDraft;
    let ChannelDraft {
        selected_group_id,
        editing_name,
        editing_url,
        editing_key,
        new_model_draft,
        budget_draft,
        budget_currency_idx,
        calibration_consent,
        adding,
    } = use_context::<ChannelDraft>().unwrap_or_else(ChannelDraft::new);
    if adding.get_untracked().is_none()
        && !providers
            .iter()
            .any(|p| p.group_id == selected_group_id.get_untracked())
        && let Some(p) = providers.first()
    {
        selected_group_id.set(p.group_id.clone());
        editing_name.set(p.name.clone());
        editing_url.set(p.base_url.clone());
        editing_key.set(String::new());
        budget_draft.set(p.monthly_budget_limit.clone().unwrap_or_default());
        budget_currency_idx.set(usize::from(p.budget_currency.eq_ignore_ascii_case("CNY")));
    }
    let fields = use_context::<crate::ui::runtime_fields::RuntimeFields>();
    let feedback = computed(move || {
        fields
            .map(|f| f.live.with(|s| s.model_feedback.clone()))
            .unwrap_or_default()
    });
    effect(move || {
        if let Some(new) = adding.get()
            && let Some(saved) = feedback.get().get(&new.id)
            && let Some(gid) = saved["savedGroup"].as_str()
        {
            selected_group_id.set(gid.to_owned());
            editing_key.set(String::new());
            adding.set(None);
        }
    });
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

    let total_channels = providers.len();

    // Left 276pt master column (grouped by channel, 1:1 with v0.1.0 ProviderDirectory)
    let mut list_rows = view().w_full().flex_col().gap(px(4.0));
    for prov in &providers {
        let gid = prov.group_id.clone();
        let prov_clone = prov.clone();
        let hover_bg = p.paper_hover;
        let (subtitle_text, tone) = provider_directory_subtitle(prov, zh);

        list_rows = list_rows.child(dynamic(move || {
            let pal = theme.get().palette();
            let dark = theme.get().is_dark();
            let is_sel = selected_group_id.get() == gid;
            let snap = prov_clone.clone();
            let sub = subtitle_text.clone();

            view()
                .w_full()
                .px(px(10.0))
                .py(px(9.0))
                .rounded(px(RADIUS_ROW))
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .cursor_pointer()
                .bg(if is_sel {
                    theme.get().selected_on_card()
                } else {
                    pal.paper_sunken.opacity(0.0)
                })
                .hover(move |s| if is_sel { s } else { s.bg(hover_bg) })
                .on_press(move || {
                    calibration_consent.set(false);
                    airspace.set_open(OVERLAY_BILLING_CALIBRATION, false);
                    adding.set(None);
                    selected_group_id.set(snap.group_id.clone());
                    editing_name.set(snap.name.clone());
                    editing_url.set(snap.base_url.clone());
                    editing_key.set(String::new());
                    new_model_draft.set(String::new());
                    budget_draft.set(snap.monthly_budget_limit.clone().unwrap_or_default());
                    budget_currency_idx.set(usize::from(
                        snap.budget_currency.eq_ignore_ascii_case("CNY"),
                    ));
                    dirty.set(false);
                })
                .label(prov_clone.name.clone())
                .child(
                    view()
                        .w(px(30.0))
                        .h(px(30.0))
                        .rounded(px(8.0))
                        .bg(if is_sel {
                            pal.control_fill
                        } else {
                            pal.paper_sunken
                        })
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .child(llm_provider_brand_icon(
                            Some(prov_clone.channel_id.as_str()),
                            Some(prov_clone.name.as_str()),
                            prov_clone.service_template_id.as_deref(),
                            Some(prov_clone.base_url.as_str()),
                            None,
                            18.0,
                            dark,
                        )),
                )
                .child(
                    view()
                        .flex_1()
                        .min_w_0()
                        .flex_col()
                        .gap(px(3.0))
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
                                    r.child(neutral_badge(
                                        theme,
                                        if zh { "默认" } else { "Default" },
                                    ))
                                }),
                        )
                        .child(
                            view()
                                .w_full()
                                .flex_row()
                                .items_center()
                                .gap(px(5.0))
                                .child(status_dot(tone, 6.0, None, pal))
                                .child(
                                    text(sub)
                                        .text_size(px(FONT_SIZE_MICRO))
                                        .truncate()
                                        .flex_1()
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
                .gap(px(8.0))
                .child(
                    text(if zh {
                        format!("已接入提供商（{total_channels}）")
                    } else {
                        format!("Providers ({total_channels})")
                    })
                    .text_size(px(FONT_SIZE_TITLE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate()
                    .flex_1()
                    .text_color(p.graphite_base),
                )
                .child(secondary_button(
                    theme,
                    if zh { "新增渠道" } else { "Add" },
                    Some(PeerIconName::Plus),
                    move || {
                        let idx = providers_for_add.len() + 1;
                        let new_rec = LlmProviderRecord {
                            id: crate::ui::shell::next_op_id("prov-custom"),
                            group_id: format!("grp-custom-{idx}"),
                            name: if zh {
                                format!("自定义兼容接口 #{idx}")
                            } else {
                                format!("Custom Provider #{idx}")
                            },
                            channel_id: "openai-compatible".to_owned(),
                            service_template_id: None,
                            protocol: "openai".to_owned(),
                            auth_method: "api_key".to_owned(),
                            base_url: "https://api.openai.com/v1".to_owned(),
                            api_key_configured: false,
                            api_key_masked: String::new(),
                            is_default: false,
                            connected: false,
                            model_count: 0,
                            models: Vec::new(),
                            model_entries: Vec::new(),
                            supports_oauth: false,
                            oauth_flow: None,
                            oauth_status: None,
                            last_test_summary: None,
                            monthly_budget_limit: None,
                            estimated_spend_usd: None,
                            budget_percent_used: None,
                            budget_currency: "USD".to_owned(),
                            budget_revision: String::new(),
                            billing_portal_url: None,
                            last_calibration_note: None,
                        };
                        selected_group_id.set(new_rec.group_id.clone());
                        editing_name.set(new_rec.name.clone());
                        editing_url.set(new_rec.base_url.clone());
                        editing_key.set(String::new());
                        new_model_draft.set(String::new());
                        budget_draft.set(String::new());
                        adding.set(Some(new_rec));
                    },
                )),
        )
        .child(
            raised_section_card(theme)
                .w_full()
                .p(px(8.0))
                .child(scroll().max_h(px(560.0)).child(list_rows)),
        );

    let detail_providers = providers;
    let detail_cbs = callbacks;
    let detail_oauth = oauth_session;

    let detail_column = view().flex_1().min_w_0().flex_col().child(dynamic(move || {
        let pal = theme.get().palette();
        let dark = theme.get().is_dark();
        let cur_gid = selected_group_id.get();
        let draft=adding.get();
        let Some(prov) = draft.as_ref().into_iter().chain(detail_providers.iter())
            .find(|pr| pr.group_id == cur_gid || pr.id == cur_gid)
            .or_else(|| detail_providers.first())
        else {
            return settings_section_card(
                theme,
                if zh {
                    "尚未配置模型渠道"
                } else {
                    "No providers configured"
                },
                Some(
                    if zh {
                        "点击左侧「新增渠道」接入 DeepSeek / 智谱 GLM / OpenCode / Google Gemini / OpenAI 等模型服务。"
                    } else {
                        "Click Add on the left to connect a model provider."
                    }
                    .to_owned(),
                ),
            );
        };

        let prov_save = prov.clone();
        let save_cb = Rc::clone(&detail_cbs.on_save_provider);
        let test_cb = Rc::clone(&detail_cbs.on_test_provider);
        let remove_cb = Rc::clone(&detail_cbs.on_remove_provider);
        let fetch_cb_menu = Rc::clone(&detail_cbs.on_fetch_models);
        let pid_test = prov.id.clone();
        let gid_remove = prov.group_id.clone();
        let pid_fetch_menu = prov.id.clone();
        let gid_fetch_menu = prov.group_id.clone();

        let protocol_label = protocol_display_label(&prov.protocol, zh);
        let auth_label = auth_method_display_label(&prov.auth_method, zh);

        let overflow_items = vec![
            OverflowMenuAction {
                key: "test".to_owned(),
                label: if zh { "测试连通性" } else { "Test connection" }.to_owned(),
                icon: Some(PeerIconName::Refresh),
                danger: false,
                on_select: Rc::new(move || test_cb(pid_test.clone())),
            },
            OverflowMenuAction {
                key: "fetch".to_owned(),
                label: if zh { "拉取远端模型目录" } else { "Refresh model catalog" }.to_owned(),
                icon: Some(PeerIconName::Download),
                danger: false,
                on_select: Rc::new(move || {
                    fetch_cb_menu(pid_fetch_menu.clone(), gid_fetch_menu.clone());
                }),
            },
            OverflowMenuAction {
                key: "remove".to_owned(),
                label: if zh { "删除该渠道" } else { "Remove provider" }.to_owned(),
                icon: Some(PeerIconName::Trash),
                danger: true,
                on_select: Rc::new(move || remove_cb(gid_remove.clone())),
            },
        ];

        // Header: Brand SVG + Name + human-readable auth badge + 1 primary CTA + `···` overflow menu
        let header = view()
            .w_full()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(12.0))
                    .min_w_0()
                    .flex_1()
                    .child(
                        view()
                            .w(px(38.0))
                            .h(px(38.0))
                            .rounded(px(10.0))
                            .bg(pal.paper_sunken)
                            .flex_shrink_0()
                            .items_center()
                            .justify_center()
                            .child(llm_provider_brand_icon(
                                Some(prov.channel_id.as_str()),
                                Some(prov.name.as_str()),
                                prov.service_template_id.as_deref(),
                                Some(prov.base_url.as_str()),
                                None,
                                22.0,
                                dark,
                            )),
                    )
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
                                    .child(neutral_badge(theme, auth_label)),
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
                            let mut next = prov_save.clone(); if next.id.starts_with("prov-custom-"){let model=new_model_draft.get_untracked();if !model.trim().is_empty(){next.models.push(model.trim().to_owned());}}
                            next.name = editing_name.get_untracked();
                            next.base_url = editing_url.get_untracked();
                            let entered_key = editing_key.get_untracked();
                            if !entered_key.trim().is_empty() {
                                next.api_key_masked = entered_key;
                                next.api_key_configured = true;
                            }
                            dirty.set(false);
                            save_cb(next);
                        },
                    ))
                    .child(crate::ui::native_menu::overflow(
                        theme,
                        airspace,
                        prov.id.clone(),
                        if zh { "更多操作" } else { "More actions" },
                        32.,
                        overflow_items.into_iter().map(Into::into).collect(),
                    )),
            );

        // 3-column full-width summary grid (100% human-readable values)
        let status_value = if prov.supports_oauth {
            oauth_status_display_label(prov.oauth_status.as_deref(), zh)
        } else if prov.connected {
            if zh { "已连接" } else { "Connected" }
        } else if prov.api_key_configured {
            if zh { "已配置" } else { "Configured" }
        } else if zh {
            "待配置密钥"
        } else {
            "Key required"
        };
        let budget_value = match prov.monthly_budget_limit.as_deref() {
            Some(lim) if !lim.trim().is_empty() => format!("{} {lim}", prov.budget_currency),
            _ => {
                if zh {
                    "未设置上限".to_owned()
                } else {
                    "No cap".to_owned()
                }
            }
        };
        let budget_sub = prov
            .estimated_spend_usd
            .as_deref()
            .map(|spend| match prov.budget_percent_used {
                Some(pct) => {
                    if zh {
                        format!("本月已用 ${spend} · {pct}%")
                    } else {
                        format!("Month spend ${spend} ({pct}%)")
                    }
                }
                None => {
                    if zh {
                        format!("本月估算 ${spend}")
                    } else {
                        format!("Estimated ${spend}")
                    }
                }
            })
            .or_else(|| prov.last_calibration_note.clone());

        let summary_grid = view()
            .w_full()
            .flex_row()
            .items_stretch()
            .gap(px(12.0))
            .child(stat_summary_cell(
                theme,
                if zh { "连接状态" } else { "Status" },
                status_value,
                Some(protocol_label.to_owned()),
            ))
            .child(stat_summary_cell(
                theme,
                if zh { "已配置模型" } else { "Configured models" },
                format!("{}", prov.model_count),
                prov.models.first().cloned().or_else(|| {
                    Some(
                        if zh {
                            "在下方添加可用模型"
                        } else {
                            "Add a model below"
                        }
                        .to_owned(),
                    )
                }),
            ))
            .child(stat_summary_cell(
                theme,
                if zh { "月度预算上限" } else { "Monthly budget" },
                budget_value,
                budget_sub,
            ));

        // Connection form card
        let key_desc = if prov.api_key_configured {
            let masked_hint = if !prov.api_key_masked.is_empty() {
                prov.api_key_masked.clone()
            } else {
                "sk-••••••••".to_owned()
            };
            if zh {
                format!("已加密保存本机密钥（{masked_hint}），留空保持不变，输入新密钥即可替换")
            } else {
                format!("Saved securely ({masked_hint}); leave empty to keep or enter a new key")
            }
        } else if zh {
            "密钥仅保存在本机系统安全钥匙串中，不上传云端".to_owned()
        } else {
            "Stored exclusively in your local OS keychain".to_owned()
        };
        let key_placeholder = if prov.api_key_configured {
            if zh {
                "已保存密钥 · 输入新密钥以替换"
            } else {
                "Key saved · enter new key to replace"
            }
        } else {
            "sk-..."
        };

        let mut form_card = settings_section_card(
            theme,
            if zh {
                "渠道连接配置"
            } else {
                "Connection Settings"
            },
            None,
        )
        .child(settings_row(
            theme,
            if zh { "渠道名称" } else { "Provider name" },
            None,
            view().w(px(300.0)).child(recessed_input(
                theme,
                move || editing_name.get(),
                if zh { "输入渠道名称" } else { "Provider name" },
                "provider-name",
                move |v| {
                    editing_name.set(v.to_owned());
                    dirty.set(true);
                },
            )),
        ))
        .child(settings_row(
            theme,
            if zh {
                "接口地址 (Base URL)"
            } else {
                "Base URL"
            },
            Some(protocol_label.to_owned()),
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
        ));

        if !prov.supports_oauth {
            form_card = form_card.child(settings_row(
                theme,
                if zh {
                    "API 密钥（本机加密存储）"
                } else {
                    "API Key (local keychain)"
                },
                Some(key_desc),
                view()
                    .w(px(300.0))
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .when(prov.api_key_configured, |r| {
                        r.child(neutral_badge(
                            theme,
                            if zh { "已配置" } else { "Configured" },
                        ))
                    })
                    .child(view().flex_1().min_w_0().child(recessed_input(
                        theme,
                        move || editing_key.get(),
                        key_placeholder,
                        "provider-key",
                        move |v| {
                            editing_key.set(v.to_owned());
                            dirty.set(true);
                        },
                    ))),
            ));
        }

        // Channel Models management card (with Set Default / Test / Delete / Add Model / Fetch)
        let add_model_cb = Rc::clone(&detail_cbs.on_add_model);
        let fetch_models_cb = Rc::clone(&detail_cbs.on_fetch_models);
        let gid_for_add = prov.group_id.clone();
        let pid_for_fetch = prov.id.clone();
        let gid_for_fetch = prov.group_id.clone();

        let mut models_card = settings_section_card(
            theme,
            if zh {
                format!("渠道可用模型（{}）", prov.model_count)
            } else {
                format!("Channel Models ({})", prov.model_count)
            },
            Some(
                if zh {
                    "管理此渠道下暴露给 Peer Core 对话与模型分工的具体模型，支持设为默认、单模型测试与增删。"
                } else {
                    "Manage individual models under this channel: set default, test, add, or remove."
                }
                .to_owned(),
            ),
        );

        if prov.model_entries.is_empty() {
            models_card = models_card.child(
                view()
                    .w_full()
                    .p(px(12.0))
                    .rounded(px(RADIUS_ROW))
                    .bg(pal.paper_sunken)
                    .child(
                        text(if zh {
                            "该渠道尚未添加模型，请在下方输入模型标识添加或拉取远端模型目录。"
                        } else {
                            "No models configured yet. Enter a model ID below or fetch from remote."
                        })
                        .text_size(px(FONT_SIZE_META))
                        .text_color(pal.graphite_soft),
                    ),
            );
        } else {
            let mut rows_col = view().w_full().flex_col().gap(px(6.0));
            for entry in &prov.model_entries {
                let mid_default = entry.id.clone();
                let gid_default = prov.group_id.clone();
                let mid_test = entry.id.clone();
                let mid_remove = entry.id.clone();
                let gid_remove = prov.group_id.clone();
                let set_def_cb = Rc::clone(&detail_cbs.on_set_default_model);
                let test_model_cb = Rc::clone(&detail_cbs.on_test_provider);
                let rm_model_cb = Rc::clone(&detail_cbs.on_remove_model);

                let mut meta_parts: Vec<String> = Vec::new();
                if let Some(result)=feedback.get().get(&entry.id){
                    meta_parts.push(if result["busy"]==true{if zh{"正在测试"}else{"Testing"}.into()}else if result["ok"]==true{format!("{} · {} ms",if zh{"连接成功"}else{"Connected"},result["ms"])}else{if zh{"连接失败，请检查密钥和地址"}else{"Connection failed. Check the key and URL."}.into()});
                }
                if entry.model != entry.label && !entry.model.is_empty() {
                    meta_parts.push(entry.model.clone());
                }
                if let Some(ctx) = entry.context_window
                    && ctx > 0
                {
                    meta_parts.push(format!("{} {}", format_context_window(ctx),if zh{"上下文"}else{"context"}));
                }
                if entry.supports_reasoning {
                    meta_parts.push(if zh { "深度推理" } else { "Reasoning" }.to_owned());
                }
                if entry.supports_vision {
                    meta_parts.push(if zh { "视觉理解" } else { "Vision" }.to_owned());
                }
                let meta_line = meta_parts.join(" · ");

                rows_col = rows_col.child(
                    view()
                        .w_full()
                        .px(px(12.0))
                        .py(px(10.0))
                        .rounded(px(RADIUS_ROW))
                        .bg(pal.paper_sunken)
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(10.0))
                                .min_w_0()
                                .flex_1()
                                .child(llm_provider_brand_icon(
                                    Some(prov.channel_id.as_str()),
                                    Some(prov.name.as_str()),
                                    prov.service_template_id.as_deref(),
                                    Some(prov.base_url.as_str()),
                                    Some(entry.model.as_str()),
                                    18.0,
                                    dark,
                                ))
                                .child(
                                    view()
                                        .flex_col()
                                        .min_w_0()
                                        .flex_1()
                                        .gap(px(2.0))
                                        .child(
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(6.0))
                                                .child(
                                                    text(entry.label.clone())
                                                        .text_size(px(FONT_SIZE_BODY))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .truncate()
                                                        .text_color(pal.graphite_base),
                                                )
                                                .when(entry.is_default, |r| {
                                                    r.child(neutral_badge(
                                                        theme,
                                                        if zh { "默认" } else { "Default" },
                                                    ))
                                                }),
                                        )
                                        .when(!meta_line.is_empty(), |c| {
                                            c.child(
                                                text(meta_line)
                                                    .text_size(px(FONT_SIZE_MICRO))
                                                    .truncate()
                                                    .text_color(pal.graphite_soft),
                                            )
                                        }),
                                ),
                        )
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .flex_shrink_0()
                                .when(!entry.is_default, |r| {
                                    r.child(secondary_button(
                                        theme,
                                        if zh { "设为默认" } else { "Set default" },
                                        None,
                                        move || {
                                            set_def_cb(mid_default.clone(), gid_default.clone());
                                        },
                                    ).test_id(&format!("default-model-{}",entry.id)))
                                })
                                .child(secondary_button(
                                    theme,
                                    if zh { "测试" } else { "Test" },
                                    Some(PeerIconName::Refresh),
                                    move || test_model_cb(mid_test.clone()),
                                ).test_id(&format!("test-model-{}",entry.id)))
                                .child(secondary_button(
                                    theme,
                                    if zh { "移除" } else { "Remove" },
                                    Some(PeerIconName::Trash),
                                    move || rm_model_cb(mid_remove.clone(), gid_remove.clone()),
                                ).test_id(&format!("remove-model-{}",entry.id))),
                        ),
                );
            }
            models_card = models_card.child(rows_col);
        }

        if draft.is_some(){
            models_card=models_card.child(text(if zh{"请输入首个模型标识，再保存渠道。"}else{"Enter the first model ID, then save the provider."}).text_color(pal.graphite_soft).text_size(px(12.)));
        }
        // Inline add-model & fetch-catalog footer row
        let add=Rc::new(move|raw:&str|{
            let model=raw.trim();
            if adding.get_untracked().is_some(){return;}
            if !model.is_empty(){
                add_model_cb(gid_for_add.clone(),model.to_owned(),None);
                new_model_draft.set(String::new());
            }
        });
        let enter=add.clone();
        if let Some(result)=feedback.get().get(&prov.group_id){
            let msg=if result["busy"]==true{if zh{"正在拉取目录…"}else{"Fetching catalog…"}.into()}
            else if let Some(models)=result["models"].as_array(){
                let names=models.iter().filter_map(|m|m["id"].as_str().or(m.as_str())).take(6).collect::<Vec<_>>().join(", ");
                if zh{format!("已发现 {} 个模型  {names}",models.len())}else{format!("{} models found  {names}",models.len())}
            }else{if zh{"目录拉取失败，请检查渠道连接"}else{"Catalog unavailable. Check the connection."}.into()};
            models_card=models_card.child(text(msg).truncate().text_size(px(12.)).text_color(pal.graphite_soft));
        }
        models_card = models_card.child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(view().flex_1().min_w_0().child(crate::ui::controls::recessed_input_action(
                    theme,
                    move || new_model_draft.get(),
                    if zh {
                        "输入模型标识（如 deepseek-chat、glm-5、gpt-5.4）…"
                    } else {
                        "Enter model ID (e.g. deepseek-chat, gpt-5.4)…"
                    },
                    "add-channel-model",
                    move |v| new_model_draft.set(v.to_owned()),||{},move|value|enter(value),
                )))
                .child(secondary_button(
                    theme,
                    if zh { "添加模型" } else { "Add model" },
                    Some(PeerIconName::Plus),
                    move ||add(&new_model_draft.get_untracked()),
                ).test_id("channel-add-model"))
                .child(secondary_button(
                    theme,
                    if zh { "拉取目录" } else { "Fetch models" },
                    Some(PeerIconName::Download),
                    move || fetch_models_cb(pid_for_fetch.clone(), gid_for_fetch.clone()),
                )),
        );

        // Conditional OAuth subscription panel — ONLY mounted when `prov.supports_oauth == true`!
        let oauth_section = if prov.supports_oauth {
            let start_oauth_cb = Rc::clone(&detail_cbs.on_start_oauth);

            let cancel_oauth_cb = Rc::clone(&detail_cbs.on_cancel_oauth);
            let oauth_pid = prov.id.clone();
            let oauth_flow = prov
                .oauth_flow
                .clone()
                .unwrap_or_else(|| "pkce".to_owned());
            let flow_human = oauth_flow_display_label(&oauth_flow, zh);

            let mut oauth_card = settings_section_card(
                theme,
                if zh {
                    "订阅授权登录"
                } else {
                    "Subscription Sign-In"
                },
                Some(
                    if zh {
                        "通过官方浏览器授权或设备码完成订阅账号登录，令牌仅加密保存在本机安全钥匙串中。"
                    } else {
                        "Sign in with your subscription account via browser or device code. Tokens stay on this device."
                    }
                    .to_owned(),
                ),
            );

            let matching_session = detail_oauth.as_ref().filter(|s| {
                s.provider_or_server_id == prov.id
                    || s.provider_or_server_id == prov.group_id
                    || s.domain == "llm"
            });

            if let Some(sess) = matching_session {
                let authorization_url=sess.authorization_url.clone();
                let sid_cancel = sess.session_id.clone();
                let sess_flow_human = oauth_flow_display_label(&sess.flow, zh);
                let phase_badge = match sess.status {
                    OAuthSessionPhase::AwaitingAuthorization => {
                        if zh {
                            "等待浏览器授权"
                        } else {
                            "Awaiting sign-in"
                        }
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
                            .gap(px(8.0))
                            .child(
                                text(format!("{sess_flow_human} · {}", sess.authorization_url))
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
                            .child(primary_button(
                              theme, if zh{"在浏览器中登录"}else{"Continue in browser"},Some(PeerIconName::ExternalLink),
                              move ||{
                                if reqwest::Url::parse(&authorization_url).is_ok_and(|url|url.scheme()=="https" && url.host_str().is_some()){
                                  std::mem::drop(nsh_core::element::open_url(authorization_url.clone()));
                                }
                              }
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
                    if zh {
                        "发起订阅账号登录"
                    } else {
                        "Start subscription sign-in"
                    },
                    Some(if zh {
                        format!("{flow_human} · 凭据仅存本机安全钥匙串")
                    } else {
                        format!("{flow_human} · tokens stored locally")
                    }),
                    secondary_button(
                        theme,
                        if zh { "启动授权登录" } else { "Sign in" },
                        Some(PeerIconName::Lock),
                        move || start_oauth_cb(oauth_pid.clone(), flow_btn.clone()),
                    ),
                ));
            }
            Some(oauth_card)
        } else {
            None
        };

        // Channel Budget & Isolated Billing Calibration card
        let budget_gid = prov.group_id.clone();
        let budget_save_cb = Rc::clone(&detail_cbs.on_save_budget);
        let cal_gid = prov.group_id.clone();
        let cal_save_cb = Rc::clone(&detail_cbs.on_save_budget);
        let portal_url = prov
            .billing_portal_url
            .clone()
            .unwrap_or_else(|| "https://platform.openai.com/usage".to_owned());
        // Suspending the billing WebView must not remount the native menu's anchor.
        let calibration_surface = dynamic(move || {
            let cal_save_cb = Rc::clone(&cal_save_cb);
            let cal_gid = cal_gid.clone();
            let other_overlay_open = airspace
                .has_overlay_other_than(&[OVERLAY_SETTINGS_CENTER, OVERLAY_BILLING_CALIBRATION]);
            let cal_state = resolve_billing_calibration_state(
                calibration_consent.get(),
                other_overlay_open,
                wv_avail.get(),
                embedded_capture,
            );

            match cal_state {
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
                            "隔离账单校准默认关闭。确认后按需开启独立无痕视图，仅将校准结果同步到本地账本。"
                        } else {
                            "Isolated billing calibration opens an ephemeral incognito view only after explicit consent."
                        })
                        .text_size(px(FONT_SIZE_META))
                        .flex_1()
                        .text_color(pal.graphite_soft),
                    )
                    .child(secondary_button(
                        theme,
                        if zh {
                            "确认并启动校准视图"
                        } else {
                            "Confirm & open"
                        },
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
                            "浮层展开中 · 隔离账单视图已自动挂起避免遮挡"
                        } else {
                            "Overlay active · isolated billing view paused"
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
                            "当前环境未检测到可用内嵌浏览器组件，已切换为手动预算校准录入并安全写回本地账本。"
                        } else {
                            "Embedded browser component unavailable; switched cleanly to manual budget calibration."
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
                                if zh {
                                    "写回校准基线"
                                } else {
                                    "Commit calibration"
                                },
                                Some(PeerIconName::Check),
                                move || {
                                    let cur_code = if budget_currency_idx.get_untracked() == 1 {
                                        "CNY".to_owned()
                                    } else {
                                        "USD".to_owned()
                                    };
                                    cal_save_cb(
                                        cal_gid.clone(),
                                        budget_draft.get_untracked(),
                                        cur_code,
                                        Some("已完成本地账单基线校准".to_owned()),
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
                                if zh {
                                    "同步校准结果"
                                } else {
                                    "Sync calibration"
                                },
                                Some(PeerIconName::Check),
                                move || {
                                    let cur_code = if budget_currency_idx.get_untracked() == 1 {
                                        "CNY".to_owned()
                                    } else {
                                        "USD".to_owned()
                                    };
                                    cal_save_cb(
                                        cal_gid.clone(),
                                        budget_draft.get_untracked(),
                                        cur_code,
                                        Some("隔离账单校准已同步".to_owned()),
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
            }
        });

        let budget_card = settings_section_card(
            theme,
            if zh {
                "渠道预算与隔离账单校准"
            } else {
                "Channel Budget & Isolated Calibration"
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
            if zh {
                "月度预算上限"
            } else {
                "Monthly spend cap"
            },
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
                            budget_gid.clone(),
                            budget_draft.get_untracked(),
                            cur_code,
                            None,
                        );
                    },
                )),
        ))
        .child(calibration_surface);

        view()
            .w_full()
            .flex_col()
            .gap(px(18.0))
            .child(header)
            .child(summary_grid)
            .child(form_card)
            .child(models_card)
            .when_some(oauth_section, |col, card| col.child(card))
            .child(budget_card)
    }));

    view()
        .w_full()
        .flex_row()
        .items_start()
        .gap(px(24.0))
        .child(master_column)
        .child(detail_column)
}
