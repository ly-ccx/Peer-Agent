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

mod subscription;

use peer_contract::directory::Action;
use std::rc::Rc;

use nsh_core::{
    element::{View, scroll},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{
        LlmProviderRecord, OAuthSessionState, auth_method_display_label, oauth_flow_display_label,
        oauth_status_display_label, protocol_display_label,
    },
    state::RuntimeBridge,
    ui::{
        airspace::OverlayAirspaceCoordinator,
        controls::{
            OverflowMenuAction, neutral_badge, primary_button, raised_section_card, recessed_input,
            secondary_button, settings_row, settings_section_card, stat_summary_cell, status_dot,
        },
        icons::{PeerIconName, llm_provider_brand_icon},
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
    pub on_save_provider:
        Rc<dyn Fn(LlmProviderRecord, crate::state_wave4::provider_save::ProviderSave)>,
    pub on_remove_provider: Rc<dyn Fn(crate::state_wave4::provider_save::ProviderSave)>,
    pub on_test_provider: Rc<dyn Fn(String)>,
    pub on_add_model: super::ModelCallback,
    pub on_remove_model: Rc<dyn Fn(String, crate::state_wave4::provider_save::ProviderSave)>,
    pub on_set_default_model: Rc<dyn Fn(String, String, String, crate::state_wave4::edits::Source)>,
    pub on_fetch_models: Rc<dyn Fn(String, String)>,
    pub on_start_oauth: Rc<dyn Fn(String, String, String, crate::state_wave4::edits::Source)>,
    pub on_submit_oauth_code: Rc<dyn Fn(String, String)>,
    pub on_cancel_oauth: Rc<dyn Fn(Option<String>)>,
    pub on_save_budget: super::BudgetCallback,
}

/// Read the operations advertised for this connection. These flags only
/// decide which controls to render. Core validates every submitted intent.
#[derive(Clone, Copy, PartialEq, Eq)]
struct ProviderControls {
    writable: bool,
    rename: bool,
    address: bool,
    add: bool,
    remove: bool,
    existing_only: bool,
}
impl ProviderControls {
    fn for_group(catalog: Option<&crate::rpc::directory::Catalog>, group: &str, live: bool) -> Self {
        let writable = !live || catalog.is_some_and(|c| {
            !c.scope.is_empty() && !c.unverified.contains(group)
                && c.group(group).is_some_and(|g| g.conditions.complete.is_some())
        });
        let allows = |a| writable && (!live || catalog.is_some_and(|c| c.allows(a)));
        Self {
            writable,
            rename: allows(Action::Rename),
            address: allows(Action::Address),
            add: allows(Action::AddModel),
            remove: allows(Action::RemoveRow),
            existing_only: live && !allows(Action::RemoveGroup),
        }
    }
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
    airspace: OverlayAirspaceCoordinator,
    _webview_available_override: Option<bool>,
    callbacks: ProvidersCallbacks,
) -> View {
    use super::channel::{ChannelDraft, Form};
    let fields = use_context::<crate::ui::runtime_fields::RuntimeFields>();
    let providers_load_error = fields.and_then(|f| {
        f.live
            .with_untracked(|s| s.settings_domain_errors.get("providers").cloned())
    });
    let providers_load_failed = providers_load_error.is_some() && providers.is_empty();
    let disconnected =
        fields.is_some_and(|f| f.live.with_untracked(|s| !s.connected || s.reconnecting));
    let checking = oauth_session.as_ref().is_some_and(|s| s.domain == "llm");
    // Losing a sign-in session must hide stale prompts. An explicit directory
    // failure without a login keeps its own diagnostic and refresh actions.
    if disconnected && (checking || !providers_load_failed) {
        let title = match (checking, zh) {
            (true, true) => "登录状态待核对",
            (true, false) => "Check sign-in",
            (false, true) => "模型提供商暂时不可用",
            (false, false) => "Model providers unavailable",
        };
        let detail = if zh {
            "本地服务已断开。重新连接后，请刷新状态。"
        } else {
            "Reconnect to the local service, then refresh."
        };
        return settings_section_card(theme, title, Some(detail.to_owned()));
    }
    let drafts = use_context::<ChannelDraft>().expect("settings owns channel inputs");
    let adding = drafts.adding;
    let source = drafts.source();
    let catalog = computed(move || {
        fields.and_then(|f| {
            f.live.with(|s| {
                (s.edits.source == source && !s.edits.uncertain)
                    .then(|| s.edits.catalog.clone())
                    .flatten()
            })
        })
    });
    if drafts.selected.get_untracked().is_none()
        && let Some(p) = providers.first()
    {
        drafts.choose(source, p, false, catalog.get_untracked());
    }
    let rows = computed(move || {
        fields
            .map(|f| f.live.with(|s| s.providers.clone()))
            .unwrap_or_else(|| providers.clone())
    });
    let stamps = computed(move || {
        fields
            .map(|f| f.live.with(|s| s.edits.conditions.clone()))
            .unwrap_or_default()
    });
    let feedback = computed(move || {
        fields
            .map(|f| f.live.with(|s| s.model_feedback.clone()))
            .unwrap_or_default()
    });
    let dispatch_ctx = use_context::<crate::ui::shell_wave4::SettingsDispatch>();
    let master_column = dynamic(move || {
        let providers = rows.get();
        let providers_for_add = providers.clone();
        let creation = catalog.get();
        let may_create = !disconnected
            && !providers_load_failed
            && (fields.is_none() || creation.as_ref().is_some_and(|c| c.allows(Action::Create)));
        let total_channels = providers.len();

        // Left 276pt master column (grouped by channel, 1:1 with v0.1.0 ProviderDirectory)
        let mut list_rows = view().w_full().flex_col().gap(px(4.0));
        for prov in &providers {
            let prov_clone = prov.clone();
            let (subtitle_text, tone) = provider_directory_subtitle(prov, zh);

            list_rows = list_rows.child(dynamic(move || {
                let pal = theme.get().palette();
                let dark = theme.get().is_dark();
                let is_sel = drafts
                    .selected
                    .get()
                    .is_some_and(|(_, k)| k == super::channel::identity(&prov_clone));
                let snap = prov_clone.clone();
                let shown = catalog.get();
                let sub = subtitle_text.clone();

                crate::ui::controls::PeerSelectableRow::new(
                    theme,
                    crate::ui::controls::RowSurface::Paper,
                    prov_clone.name.clone(),
                )
                .selected(is_sel)
                .radius(RADIUS_ROW)
                .on_press(move || {
                    drafts.choose(source, &snap, false, shown.clone());
                })
                .build()
                .px(px(10.0))
                .py(px(9.0))
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .when(is_sel, |r| r.bg(theme.get().selected_on_card()))
                .child(
                    view()
                        .w(px(30.0))
                        .h(px(30.0))
                        .rounded(px(crate::ui::theme::RADIUS_CHIP))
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

        view()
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
                        text(if providers_load_failed {
                            if zh {
                                "已接入提供商（待加载）".to_owned()
                            } else {
                                "Providers (unavailable)".to_owned()
                            }
                        } else if zh {
                            format!("已接入提供商（{total_channels}）")
                        } else {
                            format!("Providers ({total_channels})")
                        })
                        .text_size(px(FONT_SIZE_TITLE))
                        .font_weight(FontWeight::SEMIBOLD)
                        .truncate()
                        .flex_1()
                        .text_color(move || theme.get().palette().graphite_base),
                    )
                    .child(
                        crate::ui::controls::PeerButton::secondary(
                            theme, if zh { "新增渠道" } else { "Add" },
                        )
                        .icon_leading(PeerIconName::Plus, 14.0)
                        .disabled(!may_create)
                        .tooltip(match (zh, may_create) {
                            (true, false) => "当前仅支持管理已有渠道",
                            (false, false) => "Only existing providers can be managed",
                            (true, true) => "新增渠道",
                            (false, true) => "Add provider",
                        })
                        .on_press(move || {
                                let idx = providers_for_add.len() + 1;
                                let new_rec = LlmProviderRecord {
                                    id: crate::ui::shell::next_op_id("prov-custom"),
                                    group_id: format!("grp-custom-{idx}"),
                                    name: if zh {
                                        format!("OpenAI 兼容接口 #{idx}")
                                    } else {
                                        format!("OpenAI-compatible #{idx}")
                                    },
                                    channel_id: "openai-compatible".to_owned(),
                                    service_template_id: None,
                                    protocol: "openai".to_owned(),
                                    auth_method: "api_key".to_owned(),
                                    base_url: String::new(),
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
                                drafts.choose(source, &new_rec, true, creation.clone());
                        })
                        .build()
                        .test_id("providers-add-btn"),
                    ),
            )
            .child(
                raised_section_card(theme)
                    .w_full()
                    .p(px(8.0))
                    .child(scroll().max_h(px(560.0)).child(list_rows)),
            )
    });
    let detail_cbs = callbacks;
    // A sign-in update changes only its card. Keep the selected form, drafts and
    // scroll container mounted while the external browser has focus.
    let detail_oauth = computed(move || {
        fields
            .map(|f| {
                f.live.with(|s| {
                    (
                        s.ready && s.connected && !s.reconnecting && s.edits.source == source,
                        s.oauth_session.clone(),
                    )
                })
            })
            .unwrap_or_else(|| (true, oauth_session.clone()))
    });
    let detail_dispatch = dispatch_ctx.clone();

    let panel_access = computed(move || {
        let group = drafts.selected.get().map(|(_, k)| k);
        let providers = rows.get();
        let p = providers.iter().find(|p| group.as_ref() == Some(&super::channel::identity(p)));
        ProviderControls::for_group(
            catalog.get().as_deref(),
            p.map_or("", |p| p.group_id.as_str()),
            fields.is_some() && adding.get().is_none(),
        )
    });
    let detail_column = view().flex_1().min_w_0().flex_col().child(dynamic(move || {
        let access = panel_access.get();
        let detail_providers = rows.get_untracked();
        let draft=adding.get();
        let retained=drafts.retained();
        let Some(prov) = draft.as_ref().into_iter().chain(detail_providers.iter()).chain(retained.as_ref())
            .find(|pr| drafts.active(pr).is_some())

        else {
            return nsh_core::element::untracked(|| {
            if providers_load_failed {
                let detail_msg = match providers_load_error.as_deref() {
                    Some(reason) if !reason.trim().is_empty() => {
                        if zh {
                            format!("本地配置与密钥未被删除，请点击重试重新拉取。\n诊断：{reason}")
                        } else {
                            format!(
                                "Local configs and API keys were not deleted. Retry to reload.\nDetail: {reason}"
                            )
                        }
                    }
                    _ => {
                        if zh {
                            "本地配置与密钥未被删除，请点击重试重新拉取。".to_owned()
                        } else {
                            "Local configs and API keys were not deleted. Retry to reload."
                                .to_owned()
                        }
                    }
                };
                let copy_reason = providers_load_error
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| detail_msg.clone());
                let mut card = settings_section_card(
                    theme,
                    if zh {
                        "模型提供商暂时未能加载"
                    } else {
                        "Model providers failed to load"
                    },
                    Some(detail_msg),
                )
                .test_id("providers-load-error-card");
                let copy_bridge =
                    use_context::<std::sync::Arc<RuntimeBridge>>().unwrap_or_else(RuntimeBridge::global);
                let copied = signal(false);
                let mut actions = view().flex_row().items_center().gap(px(8.0)).pt(px(8.0));
                if let Some(ref d) = detail_dispatch {
                    let retry_d = d.clone();
                    actions = actions.child(
                        secondary_button(
                            theme,
                            if zh { "重试" } else { "Retry" },
                            Some(PeerIconName::Refresh),
                            move || (retry_d.0)(crate::state::AppCommand::RefreshSettings),
                        )
                        .test_id("providers-load-retry-btn"),
                    );
                }
                actions = actions.child(
                    crate::ui::controls::ghost_button(
                        theme,
                        if copied.get() {
                            if zh { "已复制" } else { "Copied" }
                        } else if zh {
                            "复制诊断"
                        } else {
                            "Copy diagnostic"
                        },
                        Some(if copied.get() {
                            PeerIconName::Check
                        } else {
                            PeerIconName::Copy
                        }),
                        move || {
                            crate::ui::action_feedback::copy_with_feedback(
                                copy_bridge.clone(),
                                copy_reason.clone(),
                                Some(copied),
                            );
                        },
                    )
                    .test_id("providers-load-copy-diagnostic-btn"),
                );
                card = card.child(actions);
                return card;
            }
            settings_section_card(
                theme,
                if zh {
                    "尚未配置模型渠道"
                } else {
                    "No providers configured"
                },
                Some(
                    if zh {
                        "点击左侧「新增渠道」接入 OpenAI 兼容接口。"
                    } else {
                        "Click Add on the left to connect a model provider."
                    }
                    .to_owned(),
                ),
            )
            });
        };

        let form=drafts.active(prov).expect("selected above");
        let selected=prov.clone();
        let is_new=draft.is_some();
        nsh_core::element::untracked(|| {
        let prov = &selected;
        let Form{original,editing_name,editing_url,editing_key,new_model_draft,budget_draft,dirty,..}=form;
        let selected=prov.clone();
        let current=computed(move ||rows.get().into_iter().find(|p|super::channel::identity(p)==super::channel::identity(&selected)).unwrap_or_else(||selected.clone()));
        let protocol_label=protocol_display_label(&prov.protocol,zh);
        let save_cb = Rc::clone(&detail_cbs.on_save_provider);
        let menu_cbs=detail_cbs.clone();
        let menu_entries=move || {
        let prov=current.get_untracked();
        let test_cb = Rc::clone(&menu_cbs.on_test_provider);
        let remove_cb = Rc::clone(&menu_cbs.on_remove_provider);
        let fetch_cb_menu = Rc::clone(&menu_cbs.on_fetch_models);
        let pid_test = prov.id.clone();
        let origin=rows.get_untracked().contains(&prov).then(||catalog.get_untracked()).flatten();
        let removal = ChannelDraft::removal(source,&prov,origin);
        let pid_fetch_menu = prov.id.clone();
        let gid_fetch_menu = prov.group_id.clone();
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
                on_select: Rc::new(move || remove_cb(removal.clone())),
            },
        ];
        overflow_items.into_iter().filter(|item| item.key != "remove" || !access.existing_only)
            .map(Into::into).collect()
        };

        // Header: Brand SVG + Name + human-readable auth badge + 1 primary CTA + `···` overflow menu
        let header = view()
            .w_full()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(dynamic(move || {
                let pal = theme.get().palette();
                let dark = theme.get().is_dark();
                let prov=&current.get();
                let auth_label=auth_method_display_label(&prov.auth_method,zh);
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
                            .rounded(px(crate::ui::theme::RADIUS_CONTROL))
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
                    )
            }))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .flex_shrink_0()
                    .when(!access.writable, |v| v.child(neutral_badge(
                        theme, if zh { "只读 · 请刷新状态" } else { "Read only · Refresh" },
                    )))
                    .when(access.rename, |v| v.child(primary_button(
                        theme,
                        if zh { "保存渠道" } else { "Save provider" },
                        Some(PeerIconName::Check),
                        move || {
                            let mut next = current.get_untracked(); if next.id.starts_with("prov-custom-"){let model=new_model_draft.get_untracked();if !model.trim().is_empty(){next.models.push(model.trim().to_owned());}}
                            next.name = editing_name.get_untracked();
                            next.base_url = editing_url.get_untracked();
                            next.api_key_masked=editing_key.get_untracked();
                            if let Some(edit)=drafts.begin(form,&next){
                                save_cb(next,edit);
                            }
                        },
                    )))
                    .when(!is_new, |v|v.child(crate::ui::native_menu::overflow_on_open(
                        theme,
                        airspace,
                        prov.id.clone(),
                        if zh { "更多操作" } else { "More actions" },
                        32.,
                        menu_entries,
                    ))),
            );

        // 3-column full-width summary grid (100% human-readable values)
        let summary=dynamic(move || {
        let prov=&current.get();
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
            ;

        view()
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
            ))
        });
        let overview=view().w_full().flex_col().gap(px(18.)).child(header).child(summary);

        // Connection form card
        let key_desc = if access.existing_only {
            if zh { "此版本保留原地址和密钥。" } else { "This build keeps the current URL and key." }.to_owned()
        } else if prov.api_key_configured {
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
            if !access.rename {
                view().child(text(prov.name.clone()).truncate().text_color(move || theme.get().palette().graphite_soft))
            } else { view().w(px(300.0)).child(recessed_input(
                theme,
                move || editing_name.get(),
                if zh { "输入渠道名称" } else { "Provider name" },
                "provider-name",
                move |v| {
                    editing_name.set(v.to_owned());
                    dirty.set(true);
                },
            )) },
        ))
        .child(settings_row(
            theme,
            if zh {
                "接口地址 (Base URL)"
            } else {
                "Base URL"
            },
            Some(protocol_label.to_owned()),
            if !access.address {
                view().w(px(300.0)).child(text(prov.base_url.clone()).truncate().text_color(move || theme.get().palette().graphite_soft))
            } else { view().w(px(300.0)).child(recessed_input(
                theme,
                move || editing_url.get(),
                "https://example.com/v1",
                "provider-url",
                move |v| {
                    editing_url.set(v.to_owned());
                    dirty.set(true);
                },
            )) },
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
                    .when(!access.existing_only, |v| v.child(view().flex_1().min_w_0().child(recessed_input(
                        theme,
                        move || editing_key.get(),
                        key_placeholder,
                        "provider-key",
                        move |v| {
                            editing_key.set(v.to_owned());
                            dirty.set(true);
                        },
                    )))),
            ));
        }

        // Channel Models management card (with Set Default / Test / Delete / Add Model / Fetch)
        let add_model_cb = Rc::clone(&detail_cbs.on_add_model);

        let mut models_card = settings_section_card(
            theme,
            move || {
                let count = current.with(|p| p.model_count);
                if zh {format!("渠道可用模型（{count}）")} else {format!("Channel Models ({count})")}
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

        let model_cbs=detail_cbs.clone();
        models_card=models_card.child(dynamic(move || {
        let pal = theme.get().palette();
        let dark = theme.get().is_dark();
        let detail_cbs=&model_cbs;
        let conditions=stamps.get();
        let prov=&current.get();
        let mut models_card=view().w_full().flex_col();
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
            let prov_save_for_removal=Rc::new(prov.clone());
            for entry in &prov.model_entries {
                let mid_default = entry.id.clone();
                let gid_default = prov.group_id.clone();
                let mid_test = entry.id.clone();
                let mid_remove = entry.id.clone();
                let shown=prov_save_for_removal.clone();
                let expected=conditions.get(&entry.id).map(|c|c.complete.clone()).unwrap_or_default();
                let set_def_cb = Rc::clone(&detail_cbs.on_set_default_model);
                let test_model_cb = Rc::clone(&detail_cbs.on_test_provider);
                let rm_model_cb = Rc::clone(&detail_cbs.on_remove_model);

                let mut meta_parts: Vec<String> = Vec::new();
                if let Some(result)=feedback.get().get(&entry.id){
                    meta_parts.push(if result["busy"]==true{if zh{"正在测试"}else{"Testing"}.into()}else if result["ok"]==true{format!("{} · {} ms",if zh{"连接成功"}else{"Connected"},result["ms"])}else if prov.supports_oauth {
                        if zh { "连接未通过，请核对订阅登录和模型权限" } else { "Check subscription sign-in and model access" }.into()
                    } else{if zh{"连接失败，请检查密钥和地址"}else{"Connection failed. Check the key and URL."}.into()});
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
                                .when(access.writable && !entry.is_default && entry.enabled, |r| {
                                    r.child(secondary_button(
                                        theme,
                                        if zh { "设为默认" } else { "Set default" },
                                        None,
                                        move || {
                                            set_def_cb(mid_default.clone(), gid_default.clone(),expected.clone(),source);
                                        },
                                    ).test_id(&format!("default-model-{}",entry.id)))
                                })
                                .child(secondary_button(
                                    theme,
                                    if zh { "测试" } else { "Test" },
                                    Some(PeerIconName::Refresh),
                                    move || test_model_cb(mid_test.clone()),
                                ).test_id(&format!("test-model-{}",entry.id)))
                                .when(access.remove && entry.is_default && access.existing_only, |r| r.child(
                                    text(if zh { "移除前请先更换默认模型" } else { "Change default to remove" })
                                        .text_size(px(FONT_SIZE_MICRO)).text_color(pal.graphite_soft)
                                ))
                                .when(access.remove && (!entry.is_default || !access.existing_only), |r| r.child(secondary_button(
                                    theme,
                                    if zh { "移除" } else { "Remove" },
                                    Some(PeerIconName::Trash),
                                    move || {
                                        if let Some(edit) = drafts.related(form, &shown) {
                                            rm_model_cb(mid_remove.clone(), edit);
                                        }
                                    },
                                ).test_id(&format!("remove-model-{}",entry.id)))),
                        ),
                );
            }
            models_card = models_card.child(rows_col);
        }

        models_card
        }));
        if draft.is_some(){
            models_card=models_card.child(text(if zh{"请输入首个模型标识，再保存渠道。"}else{"Enter the first model ID, then save the provider."}).text_color(move || theme.get().palette().graphite_soft).text_size(px(12.)));
        }
        // Inline add-model & fetch-catalog footer row
        let add=Rc::new(move|raw:&str|{
            let model=raw.trim();
            if adding.get_untracked().is_some(){return;}
            if !model.is_empty() && let Some(edit)=drafts.related(form,&current.get_untracked()){
                add_model_cb(edit,model.to_owned(),None);
            }
        });
        let enter=add.clone();
        let feedback_gid=prov.group_id.clone();
        models_card=models_card.child(dynamic(move ||{
        if let Some(result)=feedback.get().get(&feedback_gid){
            let msg=if result["busy"]==true{if zh{"正在拉取目录…"}else{"Fetching catalog…"}.into()}
            else if let Some(models)=result["models"].as_array(){
                let names=models.iter().filter_map(|m|m["id"].as_str().or(m.as_str())).take(6).collect::<Vec<_>>().join(", ");
                if zh{format!("已发现 {} 个模型  {names}",models.len())}else{format!("{} models found  {names}",models.len())}
            }else{if zh{"目录拉取失败，请检查渠道连接"}else{"Catalog unavailable. Check the connection."}.into()};
            view().child(text(msg).truncate().text_size(px(12.)).text_color(move || theme.get().palette().graphite_soft))
        }else{view()}
        }));
        models_card = models_card.when(access.add, |v| v.child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(view().flex_1().min_w_0().child(crate::ui::controls::recessed_input_action(
                    theme,
                    move || new_model_draft.get(),
                    if zh {
                        "输入渠道提供的模型标识…"
                    } else {
                        "Enter a model ID…"
                    },
                    "add-channel-model",
                    move |v| new_model_draft.set(v.to_owned()),||{},move|value|enter(value),
                )))
                .when(draft.is_none(),|v|v.child(secondary_button(
                    theme,
                    if zh { "添加模型" } else { "Add model" },
                    Some(PeerIconName::Plus),
                    move ||add(&new_model_draft.get_untracked()),
                ).test_id("channel-add-model")))
        ));

        // Conditional OAuth subscription panel — ONLY mounted when `prov.supports_oauth == true`!
        let oauth_section = prov.supports_oauth.then(|| {
            let start = Rc::clone(&detail_cbs.on_start_oauth);
            let cancel = Rc::clone(&detail_cbs.on_cancel_oauth);
            let refresh = detail_dispatch.clone();
            dynamic(move || {
                let active = current.get();
                let (online, latest) = detail_oauth.get();
                let session = latest.as_ref().filter(|s| s.for_channel(&active));
                let expected = stamps.get().get(&active.id)
                    .map(|c| c.complete.clone()).unwrap_or_default();
                let permitted = (!access.existing_only || (access.writable
                    && peer_core_rpc::subscription::flow(&active.auth_method).is_some()))
                    && (fields.is_none() || (!expected.is_empty() && !active.model_entries.is_empty()));
                let start = Rc::clone(&start);
                let id = active.id.clone();
                let group = active.group_id.clone();
                let actions = subscription::Actions {
                    start: permitted.then(move || move || start(id.clone(), group.clone(), expected.clone(), source)),
                    cancel: Rc::clone(&cancel),
                    refresh: refresh.clone(),
                    source,
                };
                subscription::card(theme, zh, &active, session, online, actions)
            })
        });

        // Core accepts USD limits for API-key groups only.
        let budget_gid = prov.group_id.clone();

        let budget_save_cb = Rc::clone(&detail_cbs.on_save_budget);
        let editable=prov.auth_method=="api_key" && (prov.monthly_budget_limit.is_none() || prov.budget_currency=="USD");
        let budget_card = settings_section_card(
            theme,
            if zh {"月度预算（USD）"}else{"Monthly budget (USD)"},None,
        )
        .when(access.writable && editable,|v|v.child(settings_row(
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
                .child(text("USD").text_color(move || theme.get().palette().graphite_soft))
                .child(view().w(px(110.0)).child(recessed_input(
                    theme,
                    move || budget_draft.get(),
                    "100.00",
                    "budget-limit",
                    move |v| {if let Some(mut prior)=original.get_untracked() && prior.budget.is_empty(){prior.budget=current.get_untracked().budget_revision;original.set(Some(prior));}budget_draft.set(v.to_owned());},
                )))
                .child(secondary_button(
                    theme,
                    if zh { "保存预算" } else { "Save budget" },
                    None,
                    move || {
                        if !form.budget_changed() { return; }
                        let Some(edit)=drafts.related(form,&current.get_untracked()) else { return; };
                        budget_save_cb(
                            budget_gid.clone(),
                            budget_draft.get_untracked(),
                            "USD".into(),
                            None,edit,
                        );
                    },
                )),
        )))
        .when(editable && !access.writable, |v| v.child(neutral_badge(theme, if zh { "只读" } else { "Read only" })))
        .when(!editable,|v|v.child(text(match (zh,prov.auth_method=="api_key"){
         (true,true)=>"原预算币种并非美元，已保留原值。",(true,false)=>"当前订阅不支持设置本机预算。",
         (false,true)=>"The existing non-USD limit was preserved.",(false,false)=>"This subscription does not support local budgets."
        }).text_color(move || theme.get().palette().graphite_soft)))
        .when_some(prov.billing_portal_url.clone().filter(|url|url.starts_with("https://")),|v,url|{
            let open=crate::ui::action_feedback::link(RuntimeBridge::global());
            v.child(secondary_button(theme,if zh{"账单链接"}else{"Billing link"},None,move || open(url.clone())))
        });

        view()
            .w_full()
            .flex_col()
            .gap(px(18.0))
            .child(overview)
            .child(form_card)
            .child(models_card)
            .when_some(oauth_section, |col, card| col.child(card))
            .when(draft.is_none(), |v|v.child(budget_card))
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
