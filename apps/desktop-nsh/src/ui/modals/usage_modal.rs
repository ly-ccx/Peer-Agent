//! `UsageQuotaModal` opened from the sidebar footer trend icon (`UsageChart`):
//! Shares the exact multi-window [`quota_channel_cards_view`] and [`daily_activity_chart_view`]
//! components with Settings -> Usage, sorted tightest-first, with period/engine filters,
//! cost/token switching, and a one-click jump into the full Settings -> Usage page.

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    element::{AnyElement, overlay, scroll},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::UnifiedUsageState,
    ui::{
        controls::{
            icon_button, popover_card, primary_button, secondary_button, segmented_control,
        },
        icons::PeerIconName,
        settings::usage::{UsageChartMetric, daily_activity_chart_view, quota_channel_cards_view},
        theme::{FONT_SIZE_META, FONT_SIZE_TITLE, FrostTheme, RADIUS_PANEL},
    },
};

/// Callback bundle for [`usage_quota_modal_overlay`].
#[derive(Clone)]
pub struct UsageModalCallbacks {
    pub on_refresh: Rc<dyn Fn()>,
    pub on_close: Rc<dyn Fn()>,
    pub on_open_full_settings: Rc<dyn Fn()>,
    pub on_set_currency: Rc<dyn Fn(String)>,
}

/// Renders the Frost v2 `UsageQuotaModal` overlay.
pub fn usage_quota_modal_overlay(
    presence: crate::ui::motion::Presence,
    theme: Signal<FrostTheme>,
    zh: bool,
    usage: Memo<UnifiedUsageState>,
    callbacks: UsageModalCallbacks,
) -> AnyElement {
    let p = theme.get().palette();
    let runtime_filter_idx = signal(0usize); // 0 = all, 1 = peer, 2 = codex, 3 = claude_code
    let period_idx = signal(1usize); // 0 = 7d, 1 = 14d, 2 = 30d
    let metric_sig = signal(UsageChartMetric::Cost);

    let close_bg = Rc::clone(&callbacks.on_close);
    let close_x = Rc::clone(&callbacks.on_close);
    let open_full = Rc::clone(&callbacks.on_open_full_settings);

    let selected = signal(None::<String>);
    let query = computed(move || {
        let picked = selected.get();
        let channel = usage.with(|u| {
            u.channels
                .iter()
                .find(|c| Some(&c.id) == picked.as_ref())
                .cloned()
        });
        let engine = match runtime_filter_idx.get() {
            1 => Some("peer"),
            2 => Some("codex"),
            3 => Some("claude_code"),
            4 => Some("acp"),
            _ => None,
        };
        crate::rpc::usage::activity::ActivityQuery {
            window: Some(["7d", "14d", "30d"][period_idx.get()]),
            engine: channel
                .as_ref()
                .filter(|c| c.runtime_kind != "peer")
                .map(|c| peer_core_rpc::canonical_runtime(&c.channel_id).to_owned())
                .or_else(|| {
                    if channel.is_none() {
                        engine.map(String::from)
                    } else {
                        None
                    }
                }),
            group: channel.filter(|c| c.runtime_kind == "peer").map(|c| c.id),
            ..Default::default()
        }
    });
    let refresh = signal(0);
    let totals = crate::ui::settings::usage_filters::activity(usage, query, signal(0), refresh);
    let reload = callbacks.on_refresh;
    let nav = view()
        .w(px(212.))
        .flex_shrink_0()
        .h_full()
        .p(px(14.))
        .flex_col()
        .gap(px(14.))
        .bg(p.paper_sunken)
        .child(
            text(if zh {
                "额度与用量"
            } else {
                "Usage & Quotas"
            })
            .text_size(px(FONT_SIZE_TITLE))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(p.graphite_base),
        )
        .child(scroll().flex_1().w_full().child(dynamic(move || {
            let mut menu = view().flex_col().gap(px(4.)).w_full();
            let current = selected.get();
            for row in std::iter::once(None).chain(usage.get().channels.into_iter().map(Some)) {
                let id = row.as_ref().map(|r| r.id.clone());
                let label = row
                    .as_ref()
                    .map(|r| r.name.clone())
                    .unwrap_or_else(|| if zh { "用量总览" } else { "Overview" }.into());
                let pct = row
                    .as_ref()
                    .and_then(|r| r.effective_availability_pct)
                    .map(|n| format!("{n}%"))
                    .unwrap_or_default();
                let picked = current == id;
                let icon = if let Some(c) = row {
                    crate::ui::settings::usage::channel_brand(&c, theme.get().is_dark())
                } else {
                    crate::ui::icons::peer_icon(PeerIconName::UsageChart, 16., p.graphite_base)
                };
                menu = menu.child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(7.))
                        .p(px(9.))
                        .rounded(px(9.))
                        .cursor_pointer()
                        .when(picked, |r| r.bg(p.paper_raised))
                        .hover(move |r| if picked { r } else { r.bg(p.control_hover) })
                        .label(format!("{} · {}", label, if zh { "查看" } else { "View" }))
                        .on_press(move || {
                            runtime_filter_idx.set(0);
                            selected.set(id.clone());
                        })
                        .child(icon)
                        .child(
                            text(label)
                                .truncate()
                                .flex_1()
                                .text_size(px(FONT_SIZE_META))
                                .text_color(p.graphite_base),
                        )
                        .child(
                            text(pct)
                                .text_size(px(FONT_SIZE_META))
                                .text_color(p.graphite_soft),
                        ),
                );
            }
            menu
        })))
        .child(dynamic(move || {
            let u = totals.get();
            let pending = match (u.data_source_note.as_str(), zh) {
                ("loading", true) => Some("正在统计…"),
                ("loading", false) => Some("Calculating…"),
                ("unavailable", true) => Some("统计暂不可用"),
                ("unavailable", false) => Some("Usage unavailable"),
                _ => None,
            };
            view()
                .flex_col()
                .gap(px(6.))
                .child(
                    text(if zh {
                        "本期估算费用"
                    } else {
                        "Estimated spend"
                    })
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_soft),
                )
                .child(
                    text(
                        if pending.is_some() || (u.total_calls > 0 && u.total_cost_usd_cents == 0) {
                            "—".into()
                        } else {
                            u.currency_catalog.format_usd_cents(u.total_cost_usd_cents)
                        },
                    )
                    .text_size(px(24.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.graphite_base),
                )
                .child(
                    text(pending.map(str::to_owned).unwrap_or_else(|| {
                        format!(
                            "{} Tokens · {}%",
                            crate::rpc::format_compact_tokens(u.total_tokens),
                            u.cache_hit_rate_pct
                        )
                    }))
                    .text_color(p.graphite_soft)
                    .text_size(px(FONT_SIZE_META)),
                )
        }))
        .child(primary_button(
            theme,
            if zh {
                "查看完整统计"
            } else {
                "Full statistics"
            },
            Some(PeerIconName::ArrowRight),
            move || open_full(),
        ));
    let cur_cb = callbacks.on_set_currency;
    let body = view()
        .flex_1()
        .min_w_0()
        .h_full()
        .p(px(18.))
        .flex_col()
        .gap(px(14.))
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .child(dynamic(move || {
                    let id = selected.get();
                    let label = usage
                        .with(|u| {
                            u.channels
                                .iter()
                                .find(|c| Some(&c.id) == id.as_ref())
                                .map(|c| c.name.clone())
                        })
                        .unwrap_or_else(|| if zh { "用量总览" } else { "Overview" }.into());
                    text(label)
                        .text_size(px(FONT_SIZE_TITLE))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.graphite_base)
                }))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .child(dynamic(move || {
                            let label =
                                usage.with(|u| match (u.quota_loading, u.quota_error, zh) {
                                    (true, _, true) => "正在刷新额度…",
                                    (true, _, false) => "Refreshing quotas…",
                                    (_, true, true) => "部分额度未能刷新",
                                    (_, true, false) => "Some quotas could not refresh",
                                    _ => "",
                                });
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(6.))
                                .when(usage.with(|u| u.quota_loading), |v| {
                                    v.child(crate::ui::controls::status_dot(
                                        crate::ui::theme::StatusTone::Running,
                                        7.,
                                        None,
                                        p,
                                    ))
                                })
                                .child(
                                    text(label)
                                        .text_color(p.graphite_soft)
                                        .text_size(px(FONT_SIZE_META)),
                                )
                        }))
                        .child(dynamic(move || {
                            let reload = reload.clone();
                            let button = icon_button(
                                theme,
                                PeerIconName::Refresh,
                                14.,
                                30.,
                                if zh {
                                    "刷新额度与用量"
                                } else {
                                    "Refresh usage and quotas"
                                },
                                || false,
                                move || {
                                    if !usage.get_untracked().quota_loading {
                                        reload();
                                        refresh.update(|n| *n += 1)
                                    }
                                },
                            );
                            if usage.with(|u| u.quota_loading) {
                                crate::ui::settings::usage::loading_motion(
                                    button.test_id("usage-refreshing"),
                                    true,
                                )
                            } else {
                                button
                            }
                        }))
                        .child(icon_button(
                            theme,
                            PeerIconName::Close,
                            14.,
                            30.,
                            if zh { "关闭" } else { "Close" },
                            || false,
                            move || close_x(),
                        )),
                ),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .child(when(
                    move || selected.get().is_none(),
                    move || {
                        crate::ui::controls::segmented_control_on_change(
                            theme,
                            runtime_filter_idx,
                            vec![
                                (0, if zh { "全部渠道" } else { "All" }.into()),
                                (1, "Peer".into()),
                                (2, "Codex".into()),
                                (3, "Claude".into()),
                                (4, "ACP".into()),
                            ],
                            Rc::new(move |_| selected.set(None)),
                        )
                    },
                ))
                .child(segmented_control(
                    theme,
                    period_idx,
                    vec![
                        (0, if zh { "7 天" } else { "7d" }.into()),
                        (1, if zh { "14 天" } else { "14d" }.into()),
                        (2, if zh { "30 天" } else { "30d" }.into()),
                    ],
                )),
        )
        .child(scroll().flex_1().w_full().child(dynamic(move || {
            let mut shown = totals.get();
            if let Some(id) = selected.get() {
                shown.channels.retain(|c| c.id == id);
            }
            view()
                .w_full()
                .flex_col()
                .gap(px(14.))
                .pb(px(10.))
                .child(quota_channel_cards_view(
                    theme,
                    zh,
                    shown.channels,
                    "all",
                    shown.quota_loading,
                ))
                .child(daily_activity_chart_view(
                    theme,
                    zh,
                    &shown.data_source_note,
                    shown.daily_points,
                    shown.currency_catalog,
                    metric_sig,
                ))
        })))
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    text(usage.get_untracked().currency_catalog.source_label)
                        .text_size(px(FONT_SIZE_META))
                        .text_color(p.graphite_fade),
                )
                .child(dynamic(move || {
                    let cb = cur_cb.clone();
                    let code = if usage.get().currency_catalog.display_currency == "CNY" {
                        "USD"
                    } else {
                        "CNY"
                    };
                    secondary_button(
                        theme,
                        format!("{} {code}", if zh { "切换为" } else { "Switch to" }),
                        None,
                        move || cb(code.into()),
                    )
                })),
        );
    let modal_card = popover_card(theme)
        .w(move || px((nsh_core::element::window().width.0 - 64.).clamp(400., 920.)))
        .h(move || px((nsh_core::element::window().height.0 - 64.).clamp(280., 680.)))
        .rounded(px(RADIUS_PANEL))
        .overflow_hidden()
        .flex_row()
        .items_stretch()
        .child(nav)
        .child(body);

    overlay()
        .pointer_events(move || presence.pointer())
        .accessibility_elements_hidden(move || !presence.interactive.get())
        .on_cancel(move || (callbacks.on_close)())
        .w_full()
        .h_full()
        .child(
            view()
                .absolute()
                .inset_0()
                .child(
                    view()
                        .absolute()
                        .inset_0()
                        .bg(p.modal_scrim)
                        .bind_opacity(&presence.scrim)
                        .pointer_events(nsh_core::PointerEvents::None),
                )
                .items_center()
                .justify_center()
                .on_press(move || close_bg())
                .child(presence.bind(view().on_press(|| {}).child(modal_card))),
        )
        .into_element()
}
