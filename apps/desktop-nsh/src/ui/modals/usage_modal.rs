//! `UsageQuotaModal` opened from the sidebar footer trend icon (`UsageChart`):
//! Shares the exact multi-window [`quota_channel_cards_view`] and [`daily_activity_chart_view`]
//! components with Settings -> Usage, sorted tightest-first, with a period picker and channel navigation,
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
        controls::{icon_button, popover_card, primary_button, segmented_control},
        icons::PeerIconName,
        settings::usage::{UsageChartMetric, daily_activity_chart_view, grouped_board},
        theme::{FONT_SIZE_META, FONT_SIZE_TITLE, FrostTheme, RADIUS_PANEL},
    },
};

/// Callback bundle for [`usage_quota_modal_overlay`].
#[derive(Clone)]
pub struct UsageModalCallbacks {
    pub on_refresh: Rc<dyn Fn()>,
    pub on_close: Rc<dyn Fn()>,
    pub on_open_full_settings: Rc<dyn Fn()>,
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
    let initial_order = std::cell::RefCell::new(Vec::<String>::new());
    let usage = computed(move || {
        let mut data = usage.get();
        let mut order = initial_order.borrow_mut();
        data.channels
            .sort_by_key(|c| (c.runtime_kind == "peer", !c.has_reading()));
        for row in &data.channels {
            if !order.contains(&row.id) {
                order.push(row.id.clone())
            }
        }
        data.channels.sort_by_key(|r| {
            (
                r.runtime_kind == "peer",
                order.iter().position(|id| id == &r.id),
            )
        });
        data
    });
    let loading = computed(move || usage.with(|s| s.quota_loading));
    let status = computed(move || usage.with(|s| (s.quota_loading, s.quota_error)));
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
        crate::rpc::usage::activity::ActivityQuery {
            window: Some(["7d", "14d", "30d"][period_idx.get()]),
            engine: channel
                .as_ref()
                .filter(|c| c.runtime_kind != "peer")
                .map(|c| peer_core_rpc::canonical_runtime(&c.channel_id).to_owned()),
            group: channel.filter(|c| c.runtime_kind == "peer").map(|c| c.id),
            ..Default::default()
        }
    });
    let refresh = signal(0);
    let totals = crate::ui::settings::usage_filters::activity(usage, query, signal(0), refresh);
    let reload = callbacks.on_refresh;
    let cards = computed(move || {
        let mut rows = totals.with(|u| u.channels.clone());
        if let Some(id) = selected.get() {
            rows.retain(|r| r.id == id)
        }
        rows
    });
    let chart =
        computed(move || totals.with(|u| (u.data_source_note.clone(), u.daily_points.clone())));
    let nav_cards = computed(move || usage.with(|s| s.channels.clone()));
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
            let mut previous = None;
            for row in std::iter::once(None).chain(nav_cards.get().into_iter().map(Some)) {
                if let Some(c) = &row {
                    let peer = c.runtime_kind == "peer";
                    if previous != Some(peer) {
                        menu =
                            menu.child(crate::ui::settings::usage::quota_heading(theme, zh, peer));
                        previous = Some(peer);
                    }
                }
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
                    text(if pending.is_some() || !u.priced {
                        "—".into()
                    } else {
                        u.total_cost.label()
                    })
                    .text_size(px(24.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.graphite_base),
                )
                .child(
                    text(pending.map(str::to_owned).unwrap_or_else(|| {
                        format!(
                            "{} Tokens · {} {}%",
                            crate::rpc::format_compact_tokens(u.total_tokens),
                            if zh { "缓存命中" } else { "Cache hits" },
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
                        .truncate()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(FONT_SIZE_TITLE))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.graphite_base)
                }))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .flex_shrink_0()
                        .test_id("usage-header-actions")
                        .child(dynamic(move || {
                            let label = match (status.get(), zh) {
                                ((true, _), true) => "正在刷新额度…",
                                ((true, _), false) => "Refreshing quotas…",
                                ((_, true), true) => "部分额度未能刷新",
                                ((_, true), false) => "Some quotas could not refresh",
                                _ => "",
                            };
                            view()
                                .w(px(if zh { 138. } else { 218. }))
                                .h(px(30.))
                                .justify_end()
                                .flex_row()
                                .items_center()
                                .gap(px(6.))
                                .when(loading.get(), |v| {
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
                        .child(segmented_control(
                            theme,
                            period_idx,
                            vec![
                                (0, if zh { "7 天" } else { "7d" }.into()),
                                (1, if zh { "14 天" } else { "14d" }.into()),
                                (2, if zh { "30 天" } else { "30d" }.into()),
                            ],
                        ))
                        .child(dynamic(move || {
                            let reload = reload.clone();
                            if loading.get() {
                                return view()
                                    .w(px(30.))
                                    .h(px(30.))
                                    .flex_shrink_0()
                                    .items_center()
                                    .justify_center()
                                    .label(if zh {
                                        "正在刷新额度与用量"
                                    } else {
                                        "Refreshing usage and quotas"
                                    })
                                    .test_id("usage-refreshing")
                                    .child(crate::ui::controls::spinner(
                                        14.,
                                        theme.get().palette().graphite_soft,
                                    ));
                            }
                            icon_button(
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
                            )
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
            scroll().test_id("usage-scroll").flex_1().w_full().child(
                view()
                    .w_full()
                    .flex_col()
                    .gap(px(14.))
                    .pb(px(10.))
                    .child(grouped_board(theme, zh, cards, loading))
                    .child(dynamic(move || {
                        let (note, points) = chart.get();
                        daily_activity_chart_view(theme, zh, &note, false, points, metric_sig)
                    })),
            ),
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
