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
    pub on_close: Rc<dyn Fn()>,
    pub on_open_full_settings: Rc<dyn Fn()>,
    pub on_set_currency: Rc<dyn Fn(String)>,
}

/// Renders the Frost v2 `UsageQuotaModal` overlay.
pub fn usage_quota_modal_overlay(
    theme: Signal<FrostTheme>,
    zh: bool,
    usage: UnifiedUsageState,
    callbacks: UsageModalCallbacks,
) -> AnyElement {
    let p = theme.get().palette();
    let runtime_filter_idx = signal(0usize); // 0 = all, 1 = peer, 2 = codex, 3 = claude_code
    let period_idx = signal(1usize); // 0 = 7d, 1 = 14d, 2 = 30d
    let metric_sig = signal(UsageChartMetric::Cost);

    let close_bg = Rc::clone(&callbacks.on_close);
    let close_x = Rc::clone(&callbacks.on_close);
    let open_full = Rc::clone(&callbacks.on_open_full_settings);

    let channels = usage.channels.clone();
    let daily = usage.daily_points.clone();
    let currency = usage.currency_catalog.clone();

    let modal_card = popover_card(theme)
        .w(px(720.0))
        .max_h(px(680.0))
        .rounded(px(RADIUS_PANEL))
        .p(px(20.0))
        .flex_col()
        .gap(px(14.0))
        .child(
            view()
                .w_full()
                .flex_shrink_0()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    view()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            text(if zh { "额度与用量" } else { "Usage & Quotas" })
                                .text_size(px(FONT_SIZE_TITLE))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.graphite_base),
                        )
                        .child(
                            text(if zh {
                                "最紧可用度渠道置顶展示 · 点击任意渠道展开各独立窗口重置时间"
                            } else {
                                "Tightest availability channels pinned first · expand for per-window reset times"
                            })
                            .text_size(px(FONT_SIZE_META))
                            .text_color(p.graphite_soft),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(primary_button(
                            theme,
                            if zh { "查看完整统计" } else { "Full statistics" },
                            Some(PeerIconName::ArrowRight),
                            move || open_full(),
                        ))
                        .child(icon_button(
                            theme,
                            PeerIconName::Close,
                            14.0,
                            30.0,
                            if zh { "关闭" } else { "Close" },
                            || false,
                            move || close_x(),
                        )),
                ),
        )
        // Filter strip: engine & period borderless segmented controls
        .child(
            view()
                .w_full()
                .flex_shrink_0()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(segmented_control(
                    theme,
                    runtime_filter_idx,
                    vec![
                        (0usize, if zh { "全部渠道" } else { "All" }.to_owned()),
                        (1usize, "Peer".to_owned()),
                        (2usize, "Codex".to_owned()),
                        (3usize, "Claude".to_owned()),
                    ],
                ))
                .child(segmented_control(
                    theme,
                    period_idx,
                    vec![
                        (0usize, if zh { "7 天" } else { "7d" }.to_owned()),
                        (1usize, if zh { "14 天" } else { "14d" }.to_owned()),
                        (2usize, if zh { "30 天" } else { "30d" }.to_owned()),
                    ],
                )),
        )
        // Scrollable shared quota cards + daily activity chart
        .child(scroll().flex_1().w_full().child(dynamic(move || {
            let filter_str = match runtime_filter_idx.get() {
                1 => "peer",
                2 => "codex",
                3 => "claude_code",
                _ => "all",
            };
            let take_days = match period_idx.get() {
                0 => 5usize,
                1 => 7usize,
                _ => daily.len().max(7),
            };
            let filtered_points: Vec<_> = daily
                .iter()
                .filter(|pt| filter_str == "all" || pt.runtime_kind == filter_str)
                .rev()
                .take(take_days)
                .cloned()
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();

            view()
                .w_full()
                .flex_col()
                .gap(px(14.0))
                .child(quota_channel_cards_view(
                    theme,
                    zh,
                    channels.clone(),
                    filter_str,
                ))
                .child(daily_activity_chart_view(
                    theme,
                    zh,
                    if filtered_points.is_empty() {
                        daily.clone()
                    } else {
                        filtered_points
                    },
                    currency.clone(),
                    metric_sig,
                ))
        })))
        .child(
            view()
                .w_full()
                .flex_shrink_0()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    text(usage.currency_catalog.source_label)
                        .text_size(px(FONT_SIZE_META))
                        .text_color(p.graphite_fade),
                )
                .child({
                    let cur_cb = Rc::clone(&callbacks.on_set_currency);
                    let is_cny = usage
                        .currency_catalog
                        .display_currency
                        .eq_ignore_ascii_case("CNY");
                    secondary_button(
                        theme,
                        if is_cny { "切换为 USD" } else { "切换为 CNY" },
                        None,
                        move || {
                            cur_cb(if is_cny {
                                "USD".to_owned()
                            } else {
                                "CNY".to_owned()
                            });
                        },
                    )
                }),
        );

    overlay()
        .w_full()
        .h_full()
        .child(
            view()
                .absolute()
                .inset_0()
                .bg(p.modal_scrim)
                .items_center()
                .justify_center()
                .on_press(move || close_bg())
                .child(view().on_press(|| {}).child(modal_card)),
        )
        .into_element()
}
