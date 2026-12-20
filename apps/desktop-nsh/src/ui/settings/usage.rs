//! Settings Center `usage` panel AND shared quota channel cards / daily cost-token
//! activity chart reused 1:1 by [`crate::ui::modals::usage_modal`].
//!
//! Covers:
//! - Multi-window channel quota cards sorted strictly tightest-first (Codex single-window
//!   independent reset, GLM 5h + weekly dual dimensions, Grok weekly cycle), expandable
//!   to inspect every window & independent reset countdown;
//! - Daily Cost / Token toggleable activity bar chart with period & runtime filters and
//!   click/hover day breakdown;
//! - 4-layer attribution table, 28-day activity heatmap, and ADR 142 offline USD/CNY catalog.

#![forbid(unsafe_code)]

use std::{collections::HashSet, rc::Rc};

use nsh_core::{element::View, geometry::px, prelude::*};

use crate::{
    rpc::{
        CurrencyRateCatalog, DailyActivityPoint, QuotaChannelCard, UnifiedUsageState,
        format_compact_tokens, sort_quota_channels,
    },
    ui::{
        controls::{
            neutral_badge, quota_meter_bar, raised_section_card, segmented_control_on_change,
            settings_row, settings_section_card, stat_summary_cell, status_dot,
        },
        icons::{PeerIconName, executor_brand_icon, peer_icon},
        theme::{
            FONT_SIZE_BODY, FONT_SIZE_DISPLAY, FONT_SIZE_META, FONT_SIZE_MICRO, FONT_SIZE_TITLE,
            FrostTheme, RADIUS_CHIP, RADIUS_DETAIL, RADIUS_ROW,
        },
    },
};

/// Metric display mode for the daily activity chart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UsageChartMetric {
    #[default]
    Cost,
    Tokens,
}

/// Renders the sorted channel quota cards shared between `UsageQuotaModal` and `Settings -> Usage`.
/// Channels are strictly ordered tightest-first; each card expands cleanly to show every
/// individual quota window and its independent reset countdown.
pub fn quota_channel_cards_view(
    theme: Signal<FrostTheme>,
    zh: bool,
    mut channels: Vec<QuotaChannelCard>,
    runtime_filter: &str,
) -> View {
    sort_quota_channels(&mut channels);
    let expanded_ids = signal(HashSet::<String>::new());
    let filter_norm = runtime_filter.trim().to_ascii_lowercase();

    let filtered: Vec<QuotaChannelCard> = channels
        .into_iter()
        .filter(|c| {
            filter_norm.is_empty()
                || filter_norm == "all"
                || c.runtime_kind.eq_ignore_ascii_case(&filter_norm)
                || c.channel_id.eq_ignore_ascii_case(&filter_norm)
        })
        .collect();

    if filtered.is_empty() {
        return raised_section_card(theme).w_full().p(px(16.0)).child(
            text(if zh {
                "当前筛选条件下暂无渠道额度窗口。"
            } else {
                "No quota channels match the current filter."
            })
            .text_size(px(FONT_SIZE_META))
            .text_color(theme.get().palette().graphite_soft),
        );
    }

    view()
        .w_full()
        .flex_col()
        .gap(px(10.0))
        .child(dynamic(move || {
            let pal = theme.get().palette();
            let dark = theme.get().is_dark();
            let expanded = expanded_ids.get();
            let mut list = view().w_full().flex_col().gap(px(10.0));

            for ch in &filtered {
                let cid = ch.id.clone();
                let is_expanded = expanded.contains(&cid) || ch.windows.len() <= 2;
                let avail_text = ch
                    .effective_availability_pct
                    .map(|v| format!("{v}%"))
                    .or_else(|| ch.balance_display.clone())
                    .unwrap_or_else(|| "--".to_owned());
                let tone = ch.health.tone();
                let cid_toggle = cid.clone();
                let hover_bg = pal.paper_hover;

                let mut card = raised_section_card(theme)
                    .w_full()
                    .p(px(14.0))
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        view()
                            .w_full()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .cursor_pointer()
                            .rounded(px(RADIUS_CHIP))
                            .hover(move |s| s.bg(hover_bg))
                            .on_press(move || {
                                expanded_ids.update(|set| {
                                    if !set.remove(&cid_toggle) {
                                        set.insert(cid_toggle.clone());
                                    }
                                });
                            })
                            .label(ch.name.clone())
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(9.0))
                                    .min_w_0()
                                    .flex_1()
                                    .child(executor_brand_icon(&ch.runtime_kind, None, 16.0, dark))
                                    .child(
                                        view()
                                            .flex_col()
                                            .min_w_0()
                                            .gap(px(2.0))
                                            .child(
                                                view()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(px(6.0))
                                                    .child(
                                                        text(ch.name.clone())
                                                            .text_size(px(FONT_SIZE_BODY))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .truncate()
                                                            .text_color(pal.graphite_base),
                                                    )
                                                    .when_some(ch.plan_tier.clone(), |r, tier| {
                                                        r.child(neutral_badge(theme, tier))
                                                    }),
                                            )
                                            .child(
                                                text(ch.summary_line.clone())
                                                    .text_size(px(FONT_SIZE_MICRO))
                                                    .truncate()
                                                    .text_color(pal.graphite_soft),
                                            ),
                                    ),
                            )
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .flex_shrink_0()
                                    .child(status_dot(tone, 7.0, None, pal))
                                    .child(
                                        text(avail_text)
                                            .text_size(px(FONT_SIZE_TITLE))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .whitespace_nowrap()
                                            .text_color(pal.graphite_base),
                                    )
                                    .child(peer_icon(
                                        if is_expanded {
                                            PeerIconName::ChevronUp
                                        } else {
                                            PeerIconName::ChevronDown
                                        },
                                        13.0,
                                        pal.graphite_mute,
                                    )),
                            ),
                    );

                if is_expanded {
                    let mut win_col = view().w_full().flex_col().gap(px(8.0));
                    for w in &ch.windows {
                        let rem = w.remaining_pct.unwrap_or(0);
                        let w_tone = w.health.tone();
                        win_col = win_col.child(
                            view()
                                .w_full()
                                .p(px(10.0))
                                .rounded(px(RADIUS_ROW))
                                .bg(pal.paper_sunken)
                                .flex_col()
                                .gap(px(6.0))
                                .child(
                                    view()
                                        .w_full()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(8.0))
                                        .child(
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(6.0))
                                                .child(
                                                    text(w.label.clone())
                                                        .text_size(px(FONT_SIZE_META))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(pal.graphite_base),
                                                )
                                                .when(w.is_bottleneck, |r| {
                                                    r.child(neutral_badge(
                                                        theme,
                                                        if zh {
                                                            "当前最紧"
                                                        } else {
                                                            "Tightest"
                                                        },
                                                    ))
                                                }),
                                        )
                                        .child(
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(10.0))
                                                .child(
                                                    text(w.reset_countdown.clone())
                                                        .text_size(px(FONT_SIZE_MICRO))
                                                        .whitespace_nowrap()
                                                        .text_color(pal.graphite_fade),
                                                )
                                                .child(
                                                    text(format!("{rem}%"))
                                                        .text_size(px(FONT_SIZE_META))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .whitespace_nowrap()
                                                        .text_color(pal.graphite_base),
                                                ),
                                        ),
                                )
                                .child(quota_meter_bar(theme, f32::from(rem), w_tone)),
                        );
                    }
                    card = card.child(win_col);
                }

                list = list.child(card);
            }

            list
        }))
}

/// Renders the shared Cost / Token daily activity bar chart with selectable day breakdown.
pub fn daily_activity_chart_view(
    theme: Signal<FrostTheme>,
    zh: bool,
    points: Vec<DailyActivityPoint>,
    currency_catalog: CurrencyRateCatalog,
    metric: Signal<UsageChartMetric>,
) -> View {
    let selected_idx = signal(points.len().saturating_sub(1));
    let metric_seg = signal(usize::from(
        metric.get_untracked() == UsageChartMetric::Tokens,
    ));

    raised_section_card(theme)
        .w_full()
        .p(px(16.0))
        .flex_col()
        .gap(px(14.0))
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    view()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            text(if zh {
                                "每日活动趋势"
                            } else {
                                "Daily Activity"
                            })
                            .text_size(px(FONT_SIZE_TITLE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.get().palette().graphite_base),
                        )
                        .child(
                            text(if zh {
                                "点击任意日期柱条查看当日调用次数、Token 与费用明细"
                            } else {
                                "Select any day bar to inspect calls, tokens, and spend"
                            })
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(theme.get().palette().graphite_soft),
                        ),
                )
                .child(segmented_control_on_change(
                    theme,
                    metric_seg,
                    vec![
                        (0usize, if zh { "估算费用" } else { "Cost" }.to_owned()),
                        (1usize, "Tokens".to_owned()),
                    ],
                    Rc::new(move |idx| {
                        metric.set(if idx == 1 {
                            UsageChartMetric::Tokens
                        } else {
                            UsageChartMetric::Cost
                        });
                    }),
                )),
        )
        .child(dynamic(move || {
            let pal = theme.get().palette();
            let cur_metric = metric.get();
            let sel = selected_idx.get().min(points.len().saturating_sub(1));
            let max_val = points
                .iter()
                .map(|pt| match cur_metric {
                    UsageChartMetric::Cost => pt.cost_usd_cents,
                    UsageChartMetric::Tokens => pt.total_tokens,
                })
                .max()
                .unwrap_or(1)
                .max(1);

            let mut bars_row = view()
                .w_full()
                .h(px(124.0))
                .flex_row()
                .items_end()
                .gap(px(8.0));

            for (idx, pt) in points.iter().enumerate() {
                let raw = match cur_metric {
                    UsageChartMetric::Cost => pt.cost_usd_cents,
                    UsageChartMetric::Tokens => pt.total_tokens,
                };
                let bar_h = ((raw as f32 / max_val as f32) * 86.0).clamp(8.0, 86.0);
                let active = idx == sel;
                let date_lbl = pt.short_label.clone();

                bars_row = bars_row.child(
                    view()
                        .flex_1()
                        .flex_col()
                        .items_center()
                        .justify_end()
                        .gap(px(5.0))
                        .cursor_pointer()
                        .on_press(move || selected_idx.set(idx))
                        .label(format!("{} bar", pt.date))
                        .child(
                            view()
                                .w(px(26.0))
                                .h(px(bar_h))
                                .rounded(px(RADIUS_DETAIL))
                                .bg(if active {
                                    pal.chart_bar_active
                                } else {
                                    pal.chart_bar
                                }),
                        )
                        .child(
                            text(date_lbl)
                                .text_size(px(FONT_SIZE_MICRO))
                                .whitespace_nowrap()
                                .text_color(if active {
                                    pal.graphite_base
                                } else {
                                    pal.graphite_fade
                                }),
                        ),
                );
            }

            let detail_strip = if let Some(pt) = points.get(sel) {
                view()
                    .w_full()
                    .px(px(12.0))
                    .py(px(9.0))
                    .rounded(px(RADIUS_ROW))
                    .bg(pal.paper_sunken)
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        text(format!("{} · {} 次调用", pt.date, pt.calls))
                            .text_size(px(FONT_SIZE_META))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.graphite_base),
                    )
                    .child(
                        text(format!(
                            "{} Tokens · 缓存命中 {} · {}",
                            format_compact_tokens(pt.total_tokens),
                            format_compact_tokens(pt.cache_read_tokens),
                            currency_catalog.format_usd_cents(pt.cost_usd_cents)
                        ))
                        .text_size(px(FONT_SIZE_META))
                        .text_color(pal.graphite_soft),
                    )
            } else {
                view()
            };

            view()
                .w_full()
                .flex_col()
                .gap(px(10.0))
                .child(bars_row)
                .child(detail_strip)
        }))
}

/// Full Settings Center `usage` page (3-col KPI grid + multi-window channel quota cards
/// + daily cost/token chart + attribution + heatmap + ADR 142 currency catalog).
pub fn usage_settings_view(
    theme: Signal<FrostTheme>,
    zh: bool,
    usage: UnifiedUsageState,
    on_set_currency: Rc<dyn Fn(String)>,
) -> View {
    let p = theme.get().palette();
    let metric = signal(UsageChartMetric::Cost);
    let currency_seg = signal(usize::from(
        usage
            .currency_catalog
            .display_currency
            .eq_ignore_ascii_case("CNY"),
    ));
    let currency_cb = Rc::clone(&on_set_currency);

    // Attribution rows
    let mut attr_card = settings_section_card(
        theme,
        if zh {
            "模型与渠道归因"
        } else {
            "Model & Channel Attribution"
        },
        Some(
            if zh {
                "按模型与执行引擎统计 Token 消耗占比及估算费用。"
            } else {
                "Token share and estimated spend broken down by model and engine."
            }
            .to_owned(),
        ),
    );
    for row in &usage.attribution {
        attr_card = attr_card.child(
            view()
                .w_full()
                .flex_col()
                .gap(px(5.0))
                .child(
                    view()
                        .w_full()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    text(row.label.clone())
                                        .text_size(px(FONT_SIZE_BODY))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(p.graphite_base),
                                )
                                .child(
                                    text(row.sub_label.clone())
                                        .text_size(px(FONT_SIZE_MICRO))
                                        .text_color(p.graphite_fade),
                                ),
                        )
                        .child(
                            text(format!(
                                "{} · {} ({}%)",
                                format_compact_tokens(row.tokens),
                                usage.currency_catalog.format_usd_cents(row.cost_usd_cents),
                                row.share_pct
                            ))
                            .text_size(px(FONT_SIZE_META))
                            .text_color(p.graphite_soft),
                        ),
                )
                .child(quota_meter_bar(
                    theme,
                    f32::from(row.share_pct),
                    crate::ui::theme::StatusTone::Active,
                )),
        );
    }

    // Heatmap grid (28 cells)
    let mut heat_cells = view().w_full().flex_row().flex_wrap().gap(px(6.0));
    for cell in &usage.heatmap {
        let cell_bg = match cell.level {
            0 => p.chart_bar_muted,
            1 | 2 => p.graphite_mute,
            3 => p.chart_bar,
            _ => p.chart_bar_active,
        };
        heat_cells = heat_cells.child(
            view()
                .w(px(22.0))
                .h(px(22.0))
                .rounded(px(RADIUS_DETAIL))
                .bg(cell_bg)
                .label(format!("{} ({} calls)", cell.date, cell.calls)),
        );
    }

    view()
        .w_full()
        .flex_col()
        .gap(px(22.0))
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    view()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            text(if zh {
                                "使用统计"
                            } else {
                                "Usage Statistics"
                            })
                            .text_size(px(FONT_SIZE_DISPLAY))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.graphite_base),
                        )
                        .child(
                            text(usage.data_source_note.clone())
                                .text_size(px(FONT_SIZE_META))
                                .text_color(p.graphite_soft),
                        ),
                )
                .child(segmented_control_on_change(
                    theme,
                    currency_seg,
                    vec![
                        (0usize, "USD ($)".to_owned()),
                        (1usize, "CNY (¥)".to_owned()),
                    ],
                    Rc::new(move |idx| {
                        let code = if idx == 1 {
                            "CNY".to_owned()
                        } else {
                            "USD".to_owned()
                        };
                        currency_cb(code);
                    }),
                )),
        )
        // 3-column full-width KPI grid
        .child(
            view()
                .w_full()
                .flex_row()
                .items_stretch()
                .gap(px(12.0))
                .child(stat_summary_cell(
                    theme,
                    if zh {
                        "累计估算费用"
                    } else {
                        "Estimated spend"
                    },
                    usage
                        .currency_catalog
                        .format_usd_cents(usage.total_cost_usd_cents),
                    Some(usage.currency_catalog.source_label.clone()),
                ))
                .child(stat_summary_cell(
                    theme,
                    if zh {
                        "总 Token 用量"
                    } else {
                        "Total tokens"
                    },
                    format_compact_tokens(usage.total_tokens),
                    Some(if zh {
                        format!("{} 次模型调用", usage.total_calls)
                    } else {
                        format!("{} model calls", usage.total_calls)
                    }),
                ))
                .child(stat_summary_cell(
                    theme,
                    if zh {
                        "提示词缓存命中率"
                    } else {
                        "Prompt cache hit rate"
                    },
                    format!("{}%", usage.cache_hit_rate_pct),
                    Some(
                        if zh {
                            "来自本地四层账本实测"
                        } else {
                            "Measured from local 4-layer ledger"
                        }
                        .to_owned(),
                    ),
                )),
        )
        // Shared quota channel cards (tightest-first)
        .child(
            view()
                .w_full()
                .flex_col()
                .gap(px(10.0))
                .child(
                    text(if zh {
                        "渠道实时额度窗口（按最紧可用度排序）"
                    } else {
                        "Channel Quota Windows (Tightest First)"
                    })
                    .text_size(px(FONT_SIZE_TITLE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.graphite_base),
                )
                .child(quota_channel_cards_view(theme, zh, usage.channels, "all")),
        )
        // Shared daily activity chart
        .child(daily_activity_chart_view(
            theme,
            zh,
            usage.daily_points,
            usage.currency_catalog.clone(),
            metric,
        ))
        // Attribution card
        .child(attr_card)
        // Activity heatmap + data source card
        .child(
            settings_section_card(
                theme,
                if zh {
                    "近 28 天活跃热力图与数据源"
                } else {
                    "28-Day Heatmap & Data Source"
                },
                Some(usage.currency_catalog.source_label),
            )
            .child(heat_cells)
            .child(settings_row(
                theme,
                if zh {
                    "离线多币种参考目录 (ADR 142)"
                } else {
                    "Offline FX Catalog (ADR 142)"
                },
                Some(usage.data_source_note),
                neutral_badge(theme, usage.currency_catalog.display_currency),
            )),
        )
}
