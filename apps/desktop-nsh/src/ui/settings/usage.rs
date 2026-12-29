//! Settings Center `usage` panel AND shared quota channel cards / daily cost-token
//! activity chart reused 1:1 by [`crate::ui::modals::usage_modal`].
//!
//! Covers:
//! - Multi-window channel quota cards sorted strictly tightest-first (Codex single-window
//!   independent reset, GLM 5h + weekly dual dimensions, Grok weekly cycle), expandable
//!   to inspect every window & independent reset countdown;
//! - Daily Cost / Token toggleable activity bar chart with period & runtime filters and
//!   click/hover day breakdown;
//! - 4-layer attribution table, 28-day activity heatmap, and original-currency totals.

#![forbid(unsafe_code)]

use super::usage_filters;
use crate::ui::controls::{secondary_button, segmented_control};
use std::{collections::HashSet, rc::Rc};

use nsh_core::{element::View, geometry::px, prelude::*};

use crate::{
    rpc::{
        DailyActivityPoint, QuotaChannelCard, UnifiedUsageState, format_compact_tokens,
        sort_quota_channels,
    },
    ui::{
        controls::{
            neutral_badge, quota_meter_bar, raised_section_card, segmented_control_on_change,
            settings_section_card, stat_summary_cell, status_dot,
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

pub(crate) fn channel_brand(ch: &QuotaChannelCard, dark: bool) -> View {
    if ch.runtime_kind == "peer" {
        crate::ui::icons::llm_provider_brand_icon(
            Some(&ch.channel_id),
            Some(&ch.name),
            None,
            None,
            None,
            16.,
            dark,
        )
    } else {
        executor_brand_icon(&ch.runtime_kind, Some(&ch.channel_id), 16., dark)
    }
}

// Header, outer gap, then a padded meter and its inter-row gap per visible window.
fn masonry_left(heights: &mut [usize; 2], windows: usize, wide: bool) -> bool {
    let col = usize::from(wide && heights[1] < heights[0]);
    heights[col] += 68 + windows * 52;
    col == 0
}
#[test]
fn quota_masonry_reflows_short_and_collapsed_cards() {
    let mut h = [0; 2];
    let cols = [4, 3, 0, 1, 2, 1].map(|n| masonry_left(&mut h, n, true));
    assert_eq!(cols, [true, false, false, true, false, true]);
    assert!(h[0].abs_diff(h[1]) <= 68);
    let mut h = [0; 2];
    assert_eq!(
        [0, 3, 0, 1].map(|n| masonry_left(&mut h, n, true)),
        [true, false, true, true]
    );
}

#[test]
fn r45_heatmap_builds_16_complete_monday_aligned_weeks() {
    let sample = vec![
        crate::rpc::UsageHeatmapCell {
            date: "2026-12-21".into(),
            level: 1,
            calls: 5,
            total_tokens: 1000,
            ..Default::default()
        },
        crate::rpc::UsageHeatmapCell {
            date: "2026-12-24".into(),
            level: 3,
            calls: 20,
            total_tokens: 8000,
            ..Default::default()
        },
    ];
    let end = chrono::NaiveDate::from_ymd_opt(2026, 12, 24).unwrap();
    let (weeks, active) = build_heatmap_weeks(&sample, end);
    assert_eq!(weeks.len(), 16);
    assert!(weeks.iter().all(|col| col.len() == 7));
    assert_eq!(active, 2);
    assert_eq!(weeks[15][0].date, "2026-12-21");
    assert_eq!(weeks[15][3].date, "2026-12-24");
    assert_eq!(weeks[15][6].date, "2026-12-27");
}

/// Renders the sorted channel quota cards shared between `UsageQuotaModal` and `Settings -> Usage`.
/// Channels are strictly ordered tightest-first; each card expands cleanly to show every
/// individual quota window and its independent reset countdown.
pub fn quota_channel_cards_view(
    theme: Signal<FrostTheme>,
    zh: bool,
    mut channels: Vec<QuotaChannelCard>,
    runtime_filter: &str,
    refreshing: bool,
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

    quota_board(
        theme,
        zh,
        computed(move || filtered.clone()),
        computed(move || refreshing),
        expanded_ids,
    )
}

// Preserve the initial tightest-first placement until the board closes. Freshness,
// percentage changes and user collapses only update that channel's subtree.
pub(crate) fn quota_board(
    theme: Signal<FrostTheme>,
    zh: bool,
    channels: Memo<Vec<QuotaChannelCard>>,
    refreshing: Memo<bool>,
    expanded_ids: Signal<HashSet<String>>,
) -> View {
    let placements = std::cell::RefCell::new(Vec::<(String, bool, usize)>::new());
    let layout = computed(move || {
        let rows = channels.get();
        let mut slots = placements.borrow_mut();
        let mut heights = [0usize; 2];
        for (_, left, height) in slots.iter() {
            heights[usize::from(!*left)] += height;
        }
        for ch in &rows {
            if !slots.iter().any(|(id, _, _)| *id == ch.id) {
                let n = ch.windows.len();
                slots.push((
                    ch.id.clone(),
                    masonry_left(&mut heights, n, true),
                    68 + n * 52,
                ));
            }
        }
        slots
            .iter()
            .filter(|(id, _, _)| rows.iter().any(|r| r.id == *id))
            .map(|(id, l, _)| (id.clone(), *l))
            .collect::<Vec<_>>()
    });
    view()
        .w_full()
        .flex_col()
        .gap(px(10.))
        .child(dynamic(move || {
            let order = layout.get();
            if order.is_empty() {
                return nsh_core::element::untracked(|| {
                    raised_section_card(theme).w_full().p(px(16.0)).child(
                        text(if zh {
                            "暂无可显示的额度。可在「模型提供商」中接入渠道或设置月度预算。"
                        } else {
                            "No quota channels match the current filter."
                        })
                        .text_size(px(FONT_SIZE_META))
                        .text_color(move || theme.get().palette().graphite_soft),
                    )
                });
            }

            let wide = order.len() > 1 && nsh_core::element::window().width.0 >= 1040.;
            nsh_core::element::untracked(|| {
                let col = || view().flex_1().min_w_0().flex_col().gap(px(12.));
                let (mut left, mut right) = (col(), col());
                for (id, on_left) in order {
                    let key = id.clone();
                    let row = computed(move || {
                        channels.with(|rows| rows.iter().find(|c| c.id == key).cloned())
                    });
                    let collapsed = computed(move || expanded_ids.with(|ids| ids.contains(&id)));
                    let slot = dynamic(move || {
                        let item = row.get()?;
                        let is_expanded = !collapsed.get();
                        let cold = !item.has_reading() && refreshing.get();
                        Some(nsh_core::element::untracked(|| {
                            let ch = &item;
                            let cid = ch.id.clone();
                            let brand_ch = ch.clone();
                            let avail_text = ch
                                .effective_availability_pct
                                .map(|v| format!("{v}%"))
                                .or_else(|| ch.balance_display.clone())
                                .unwrap_or_else(|| "--".to_owned());
                            let tone = if cold {
                                crate::ui::theme::StatusTone::Running
                            } else {
                                ch.health.tone()
                            };
                            let cid_toggle = cid.clone();

                            let mut card = raised_section_card(theme)
                                .test_id(&format!("quota-card-{cid}"))
                                .w_full()
                                .p(px(10.0))
                                .flex_col()
                                .gap(px(10.0))
                                .child({
                                    let header_body = view()
                                        .w_full()
                                        .h(px(40.))
                                        .flex_shrink_0()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(10.0))
                                        .child(
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(9.0))
                                                .min_w_0()
                                                .flex_1()
                                                .child(dynamic(move || {
                                                    channel_brand(&brand_ch, theme.get().is_dark())
                                                }))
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
                                                                        .text_size(px(
                                                                            FONT_SIZE_BODY,
                                                                        ))
                                                                        .font_weight(
                                                                            FontWeight::SEMIBOLD,
                                                                        )
                                                                        .truncate()
                                                                        .text_color(move || {
                                                                            theme
                                                                                .get()
                                                                                .palette()
                                                                                .graphite_base
                                                                        }),
                                                                )
                                                                .when_some(
                                                                    ch.plan_tier.clone(),
                                                                    |r, tier| {
                                                                        r.child(neutral_badge(
                                                                            theme, tier,
                                                                        ))
                                                                    },
                                                                ),
                                                        )
                                                        .child(
                                                            text(if cold {
                                                                if zh {
                                                                    "正在读取额度…"
                                                                } else {
                                                                    "Reading quota…"
                                                                }
                                                                .into()
                                                            } else if ch
                                                                .effective_availability_pct
                                                                .is_some()
                                                                && ch.summary_line.contains('%')
                                                            {
                                                                "剩余额度".into()
                                                            } else {
                                                                ch.summary_line.clone()
                                                            })
                                                            .text_size(px(FONT_SIZE_MICRO))
                                                            .truncate()
                                                            .text_color(move || {
                                                                theme.get().palette().graphite_soft
                                                            }),
                                                        ),
                                                ),
                                        )
                                        .child(
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(8.0))
                                                .flex_shrink_0()
                                                .child(dynamic(move || {
                                                    status_dot(
                                                        tone,
                                                        7.0,
                                                        None,
                                                        theme.get().palette(),
                                                    )
                                                }))
                                                .child(
                                                    text(if cold {
                                                        String::new()
                                                    } else {
                                                        avail_text
                                                    })
                                                    .text_size(px(FONT_SIZE_TITLE))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .whitespace_nowrap()
                                                    .text_color(move || {
                                                        theme.get().palette().graphite_base
                                                    }),
                                                )
                                                .when(!ch.windows.is_empty(), |v| {
                                                    v.child(peer_icon(
                                                        if is_expanded {
                                                            PeerIconName::ChevronUp
                                                        } else {
                                                            PeerIconName::ChevronDown
                                                        },
                                                        13.0,
                                                        move || theme.get().palette().graphite_mute,
                                                    ))
                                                }),
                                        );
                                    if ch.windows.is_empty() {
                                        header_body
                                    } else {
                                        crate::ui::controls::peer_pressable(
                                            theme,
                                            ch.name.clone(),
                                            move || {
                                                expanded_ids.update(|set| {
                                                    if !set.remove(&cid_toggle) {
                                                        set.insert(cid_toggle.clone());
                                                    }
                                                });
                                            },
                                        )
                                        .w_full()
                                        .rounded(px(RADIUS_CHIP))
                                        .test_id(&format!("quota-toggle-{cid}"))
                                        .child(header_body)
                                    }
                                });

                            if is_expanded && !ch.windows.is_empty() {
                                let mut win_col = view().w_full().flex_col().gap(px(8.0));
                                for w in &ch.windows {
                                    let rem = w.remaining_pct.unwrap_or(0);
                                    let w_tone = w.health.tone();
                                    win_col = win_col.child(
                                        view()
                                            .w_full()
                                            .p(px(7.0))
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
                                                                text(
                                                                    crate::rpc::usage::window_label(
                                                                        &w.label, zh,
                                                                    ),
                                                                )
                                                                .text_size(px(FONT_SIZE_META))
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .text_color(move || {
                                                                    theme
                                                                        .get()
                                                                        .palette()
                                                                        .graphite_base
                                                                }),
                                                            )
                                                            .when(w.is_bottleneck, |r| {
                                                                r.child(neutral_badge(
                                                                    theme,
                                                                    if zh {
                                                                        "剩余最少"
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
                                                                    .text_color(move || {
                                                                        theme
                                                                            .get()
                                                                            .palette()
                                                                            .graphite_fade
                                                                    }),
                                                            )
                                                            .child(
                                                                text(
                                                                    w.remaining_pct
                                                                        .map(|pct| {
                                                                            format!("{pct}%")
                                                                        })
                                                                        .unwrap_or_else(|| {
                                                                            "—".into()
                                                                        }),
                                                                )
                                                                .text_size(px(FONT_SIZE_META))
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .whitespace_nowrap()
                                                                .text_color(move || {
                                                                    theme
                                                                        .get()
                                                                        .palette()
                                                                        .graphite_base
                                                                }),
                                                            ),
                                                    ),
                                            )
                                            .when(w.remaining_pct.is_some(), |r| {
                                                r.child(quota_meter_bar(
                                                    theme,
                                                    f32::from(rem),
                                                    w_tone,
                                                ))
                                            }),
                                    );
                                }
                                card = card.child(win_col);
                            }

                            card
                        }))
                    });
                    if !wide || on_left {
                        left = left.child(slot)
                    } else {
                        right = right.child(slot)
                    }
                }
                view()
                    .w_full()
                    .flex_row()
                    .items_start()
                    .gap(px(12.))
                    .child(left)
                    .when(wide, |row| row.child(right))
            })
        }))
}

fn readable_activity_time(date: &str) -> String {
    if date.as_bytes().get(10) == Some(&b'T')
        && let Some(short) = date.get(..16)
    {
        return short.replace('T', " ");
    }
    date.to_owned()
}
/// Renders the shared Cost / Token daily activity bar chart with selectable day breakdown.
pub fn daily_activity_chart_view(
    theme: Signal<FrostTheme>,
    zh: bool,
    note: &str,
    hourly: bool,
    points: Vec<DailyActivityPoint>,
    metric: Signal<UsageChartMetric>,
) -> View {
    let trend = match (hourly, zh) {
        (true, true) => "每小时活动趋势",
        (true, false) => "Hourly activity",
        (false, true) => "每日活动趋势",
        (false, false) => "Daily activity",
    };
    if matches!(note, "loading" | "unavailable") {
        let card = raised_section_card(theme)
            .w_full()
            .p(px(16.))
            .flex_col()
            .gap(px(12.))
            .child(
                text(trend)
                    .text_size(px(FONT_SIZE_TITLE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(move || theme.get().palette().graphite_base),
            );
        if note == "unavailable" {
            return card.child(
                text(if zh {
                    "活动趋势暂不可用，请刷新重试。"
                } else {
                    "Activity unavailable. Refresh to retry."
                })
                .text_color(move || theme.get().palette().graphite_soft),
            );
        }
        let mut bars = view()
            .w_full()
            .flex_row()
            .items_end()
            .gap(px(8.))
            .test_id("usage-skeleton");
        for height in [
            24., 35., 28., 48., 44., 53., 34., 36., 51., 68., 46., 41., 57., 62.,
        ] {
            bars = bars.child(
                view()
                    .flex_1()
                    .h(px(height))
                    .rounded(px(crate::ui::theme::RADIUS_DETAIL))
                    .bg(move || theme.get().palette().chart_bar_muted),
            );
        }
        return card
            .child(
                text(if zh {
                    "正在加载活动趋势…"
                } else {
                    "Loading activity…"
                })
                .text_color(move || theme.get().palette().graphite_soft)
                .text_size(px(FONT_SIZE_META)),
            )
            .child(crate::ui::controls::loading_pulse(bars));
    }
    let selected_idx = signal(
        points
            .iter()
            .rposition(|p| p.calls > 0 || p.total_tokens > 0)
            .unwrap_or_else(|| points.len().saturating_sub(1)),
    );
    let calls_only =
        points.iter().all(|p| p.total_tokens == 0) && points.iter().any(|p| p.calls > 0);
    let mixed = points
        .iter()
        .flat_map(|p| p.cost.0.keys())
        .collect::<std::collections::BTreeSet<_>>()
        .len()
        > 1;
    let metric = if mixed
        || points.iter().all(|p| p.cost.single() == 0)
            && (calls_only || points.iter().any(|p| p.total_tokens > 0))
    {
        signal(UsageChartMetric::Tokens)
    } else {
        metric
    };
    let metric_seg = signal(usize::from(
        metric.get_untracked() == UsageChartMetric::Tokens,
    ));

    raised_section_card(theme)
        .label(trend)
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
                            text(trend)
                                .text_size(px(FONT_SIZE_TITLE))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || theme.get().palette().graphite_base),
                        )
                        .child(
                            text(if zh {
                                "点击柱条查看该时段调用次数、Token 与费用明细"
                            } else {
                                "Select any day bar to inspect calls, tokens, and spend"
                            })
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(move || theme.get().palette().graphite_soft),
                        ),
                )
                .when(!mixed, |v| {
                    v.child(segmented_control_on_change(
                        theme,
                        metric_seg,
                        vec![
                            (0usize, if zh { "估算费用" } else { "Cost" }.to_owned()),
                            (
                                1usize,
                                if calls_only {
                                    if zh { "调用次数" } else { "Calls" }
                                } else {
                                    "Tokens"
                                }
                                .to_owned(),
                            ),
                        ],
                        Rc::new(move |idx| {
                            metric.set(if idx == 1 {
                                UsageChartMetric::Tokens
                            } else {
                                UsageChartMetric::Cost
                            });
                        }),
                    ))
                }),
        )
        .child(dynamic(move || {
            let cur_metric = metric.get();
            let sel = selected_idx.get().min(points.len().saturating_sub(1));
            nsh_core::element::untracked(|| {
                let max_val = points
                    .iter()
                    .map(|pt| match cur_metric {
                        UsageChartMetric::Cost => pt.cost.single(),
                        UsageChartMetric::Tokens if calls_only => u64::from(pt.calls),
                        UsageChartMetric::Tokens => pt.total_tokens,
                    })
                    .max()
                    .unwrap_or(1)
                    .max(1);

                let format_axis_val = |v: f64| -> String {
                    match cur_metric {
                        UsageChartMetric::Cost => {
                            let currency = points
                                .iter()
                                .flat_map(|pt| pt.cost.0.keys())
                                .next()
                                .map(String::as_str)
                                .unwrap_or("USD");
                            let sym = if currency == "CNY" { "¥" } else { "$" };
                            if v <= 0.0 {
                                format!("{sym}0")
                            } else if v >= 10.0 {
                                format!("{sym}{:.0}", v)
                            } else if v >= 0.1 {
                                format!("{sym}{:.2}", v)
                            } else {
                                format!("{sym}{:.3}", v)
                            }
                        }
                        UsageChartMetric::Tokens if calls_only => format!("{:.0}", v),
                        UsageChartMetric::Tokens => format_compact_tokens(v.round() as u64),
                    }
                };
                let sparse = !hourly && points.len() <= 7;
                // On a partial weekly view (e.g. Mon 12-21 .. Thu 12-24), display all 7 Mon-Sun
                // calendar slots: real days draw full bars, unelapsed days draw quiet baseline ticks.
                let display_slots: Vec<(Option<usize>, String, Option<DailyActivityPoint>)> =
                    if sparse
                        && let Some(first_date) = points.first().and_then(|pt| {
                            chrono::NaiveDate::parse_from_str(&pt.date, "%Y-%m-%d").ok()
                        })
                    {
                        use chrono::Datelike;
                        let mon = first_date
                            - chrono::Duration::days(i64::from(
                                first_date.weekday().num_days_from_monday(),
                            ));
                        (0..7)
                            .map(|offset| {
                                let day = mon + chrono::Duration::days(offset);
                                let key = day.to_string();
                                if let Some((orig_idx, pt)) =
                                    points.iter().enumerate().find(|(_, p)| p.date == key)
                                {
                                    (Some(orig_idx), pt.short_label.clone(), Some(pt.clone()))
                                } else {
                                    (None, key.get(5..).unwrap_or(&key).to_owned(), None)
                                }
                            })
                            .collect()
                    } else {
                        points
                            .iter()
                            .enumerate()
                            .map(|(i, pt)| (Some(i), pt.short_label.clone(), Some(pt.clone())))
                            .collect()
                    };
                let slot_count = display_slots.len();
                let bar_max_w = if slot_count <= 7 { 44.0 } else { 26.0 };
                let bar_gap = if slot_count <= 7 { 12.0 } else { 4.0 };
                let label_stride = if slot_count <= 14 {
                    1
                } else {
                    slot_count.div_ceil(6).max(1)
                };

                let mut bars_row = view()
                    .flex_1()
                    .min_w_0()
                    .h(px(124.0))
                    .relative()
                    .flex_row()
                    .items_end()
                    .gap(px(bar_gap));

                // Subtle native horizontal reference rules (0% / 50% / 100%) across the plot area.
                bars_row = bars_row
                    .child(
                        view()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom(px(110.0))
                            .h(px(0.5))
                            .bg(move || theme.get().palette().hairline)
                            .pointer_events(nsh_core::PointerEvents::None),
                    )
                    .child(
                        view()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom(px(66.0))
                            .h(px(0.5))
                            .bg(move || theme.get().palette().hairline)
                            .pointer_events(nsh_core::PointerEvents::None),
                    )
                    .child(
                        view()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom(px(22.0))
                            .h(px(0.5))
                            .bg(move || theme.get().palette().hairline)
                            .pointer_events(nsh_core::PointerEvents::None),
                    );

                for (slot_idx, (orig_idx, short_label, pt_opt)) in
                    display_slots.into_iter().enumerate()
                {
                    let date_lbl = if slot_idx % label_stride == 0 {
                        short_label
                    } else {
                        " ".to_owned()
                    };
                    if let (Some(idx), Some(pt)) = (orig_idx, pt_opt) {
                        let raw = match cur_metric {
                            UsageChartMetric::Cost => pt.cost.single(),
                            UsageChartMetric::Tokens if calls_only => u64::from(pt.calls),
                            UsageChartMetric::Tokens => pt.total_tokens,
                        };
                        let bar_h = ((raw as f32 / max_val as f32) * 86.0).clamp(8.0, 86.0);
                        let active = idx == sel;
                        bars_row = bars_row.child(
                            crate::ui::controls::peer_pressable(
                                theme,
                                format!("{} bar", pt.date),
                                move || selected_idx.set(idx),
                            )
                            .flex_1()
                            .min_w_0()
                            .rounded(px(RADIUS_DETAIL))
                            .flex_col()
                            .items_center()
                            .justify_end()
                            .gap(px(5.0))
                            .child(
                                view()
                                    .w_full()
                                    .max_w(px(bar_max_w))
                                    .h(px(if raw == 0 { 2. } else { bar_h }))
                                    .rounded(px(RADIUS_DETAIL))
                                    .bg(move || {
                                        let pal = theme.get().palette();
                                        if active {
                                            pal.chart_bar_active
                                        } else if raw == 0 {
                                            pal.chart_bar_muted
                                        } else {
                                            pal.chart_bar
                                        }
                                    }),
                            )
                            .child(
                                text(date_lbl)
                                    .text_size(px(FONT_SIZE_MICRO))
                                    .whitespace_nowrap()
                                    .text_color(move || {
                                        let pal = theme.get().palette();
                                        if active {
                                            pal.graphite_base
                                        } else {
                                            pal.graphite_fade
                                        }
                                    }),
                            ),
                        );
                    } else {
                        // Future / unelapsed slot of the current week: quiet baseline tick only.
                        bars_row = bars_row.child(
                            view()
                                .flex_1()
                                .min_w_0()
                                .flex_col()
                                .items_center()
                                .justify_end()
                                .gap(px(5.0))
                                .child(
                                    view()
                                        .w_full()
                                        .max_w(px(bar_max_w))
                                        .h(px(2.0))
                                        .rounded(px(RADIUS_DETAIL))
                                        .bg(move || {
                                            theme.get().palette().chart_bar_muted.opacity(0.6)
                                        }),
                                )
                                .child(
                                    text(date_lbl)
                                        .text_size(px(FONT_SIZE_MICRO))
                                        .whitespace_nowrap()
                                        .text_color(move || theme.get().palette().graphite_mute),
                                ),
                        );
                    }
                }

                let max_axis = match cur_metric {
                    UsageChartMetric::Cost => max_val as f64 / 100.0,
                    UsageChartMetric::Tokens => max_val as f64,
                };
                let y_axis = view()
                    .w(px(48.0))
                    .h(px(124.0))
                    .pb(px(22.0))
                    .flex_shrink_0()
                    .flex_col()
                    .justify_between()
                    .items_end()
                    .pr(px(8.0))
                    .child(
                        text(format_axis_val(max_axis))
                            .text_size(px(FONT_SIZE_MICRO))
                            .whitespace_nowrap()
                            .text_color(move || theme.get().palette().graphite_fade),
                    )
                    .child(
                        text(format_axis_val(max_axis / 2.0))
                            .text_size(px(FONT_SIZE_MICRO))
                            .whitespace_nowrap()
                            .text_color(move || theme.get().palette().graphite_fade),
                    )
                    .child(
                        text(format_axis_val(0.0))
                            .text_size(px(FONT_SIZE_MICRO))
                            .whitespace_nowrap()
                            .text_color(move || theme.get().palette().graphite_fade),
                    );

                let plot_area = view()
                    .w_full()
                    .flex_row()
                    .items_end()
                    .child(y_axis)
                    .child(bars_row);

                let detail_strip = if let Some(pt) = points.get(sel) {
                    view()
                        .test_id("usage-chart-detail-strip")
                        .w_full()
                        .px(px(12.0))
                        .py(px(9.0))
                        .rounded(px(RADIUS_ROW))
                        .bg(move || theme.get().palette().paper_sunken)
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            text(format!(
                                "{} · {} 次调用",
                                readable_activity_time(&pt.date),
                                pt.calls
                            ))
                            .text_size(px(FONT_SIZE_META))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(move || theme.get().palette().graphite_base),
                        )
                        .child(
                            text(format!(
                                "{} Tokens · 缓存命中 {} · {}",
                                format_compact_tokens(pt.total_tokens),
                                format_compact_tokens(pt.cache_read_tokens),
                                if !pt.priced {
                                    "—".into()
                                } else {
                                    pt.cost.label()
                                }
                            ))
                            .text_size(px(FONT_SIZE_META))
                            .text_color(move || theme.get().palette().graphite_soft),
                        )
                } else {
                    view()
                };

                view()
                    .w_full()
                    .flex_col()
                    .gap(px(10.0))
                    .child(plot_area)
                    .child(detail_strip)
            })
        }))
}

/// Full Settings Center `usage` page (3-col KPI grid + multi-window channel quota cards
/// + daily cost/token chart + attribution + heatmap + original-currency totals).
pub fn usage_settings_view(
    theme: Signal<FrostTheme>,
    zh: bool,
    usage: Memo<UnifiedUsageState>,
    bots: Vec<(String, String)>,
    sync_runtime_quotas: bool,
    on_toggle_sync_quotas: Rc<dyn Fn(bool)>,
) -> View {
    let period = signal(2usize);
    let engine = signal(None::<String>);
    let runtime = use_context::<crate::ui::runtime_fields::RuntimeFields>();
    let group = signal(None);
    let bot = signal(None);
    let facet = signal(0usize);
    let refresh = signal(0u64);
    let logs = signal(Vec::<&'static str>::new());

    let peer_scope = computed(move || engine.with(|v| v.as_deref().is_none_or(|k| k == "peer")));
    effect(move || {
        if !peer_scope.get() {
            group.set(None)
        }
    });
    let query = computed(move || crate::rpc::usage::activity::ActivityQuery {
        window: [
            Some("5h"),
            Some("daily"),
            Some("weekly"),
            Some("monthly"),
            None,
        ][period.get()],
        group: if peer_scope.get() { group.get() } else { None },
        engine: engine.get(),
        bot: bot.get(),
        logs: logs.get(),
    });
    let shown = usage_filters::activity(usage, query, facet, refresh);
    let heat_16w = usage_filters::heatmap_16w(usage, query, refresh);
    let history = signal(Vec::<String>::new());
    effect(move || {
        if query.get().engine.is_none() && query.get().group.is_none() {
            let ids = shown.with(|u| u.engines.clone());
            if !ids.is_empty() {
                history.set(ids)
            }
        }
    });
    let names = if zh {
        ["近 5 小时", "今天", "本周", "本月", "全部"]
    } else {
        ["5 hours", "Today", "Week", "Month", "All"]
    };
    let sync_sig = signal(sync_runtime_quotas);
    if let Some(fields) = runtime {
        effect(move || {
            let next = fields.live.with(|s| s.settings_state.sync_runtime_quotas);
            if sync_sig.get_untracked() != next {
                sync_sig.set(next);
            }
        });
    }
    let sync_cb = Rc::clone(&on_toggle_sync_quotas);
    view()
        .w_full()
        .flex_col()
        .gap(px(16.))
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(
                    text(if zh {
                        "使用统计"
                    } else {
                        "Usage Statistics"
                    })
                    .flex_1()
                    .text_size(px(FONT_SIZE_DISPLAY))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(move || theme.get().palette().graphite_base),
                )
                .child(usage_filters::sources(theme, zh, logs))
                .child(secondary_button(
                    theme,
                    if zh { "刷新" } else { "Refresh" },
                    Some(PeerIconName::Refresh),
                    move || {
                        refresh.update(|v| *v += 1);
                        crate::state::RuntimeBridge::global().send_worker_command(
                            crate::state::AppCommand::RefreshUsage { force: true },
                        );
                    },
                )),
        )
        .child(
            view().w_full().flex_row().items_center().child(
                crate::ui::controls::native_checkbox_on_change(
                    theme,
                    sync_sig,
                    if zh {
                        "同步显示已登录引擎的订阅额度与恢复周期（5 小时窗 / 周限额，仅本机读取）"
                    } else {
                        "Sync subscription quotas & reset windows for signed-in engines (local read-only)"
                    },
                    Rc::new(move |next| sync_cb(next)),
                )
                .test_id("usage-sync-runtime-quotas-checkbox"),
            ),
        )
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(segmented_control(
                    theme,
                    period,
                    names
                        .into_iter()
                        .enumerate()
                        .map(|(i, s)| (i, s.to_owned()))
                        .collect(),
                ))
                .child(view().flex_1())
                .child(dynamic(move || {
                    let mut options = std::collections::BTreeMap::new();
                    let mut add = |id: &str| {
                        let id = peer_core_rpc::canonical_runtime(id);
                        if !id.is_empty() {
                            options
                                .insert(id.to_string(), crate::ui::icons::runtime_brand_label(id));
                        }
                    };
                    for id in history.get() {
                        add(&id)
                    }
                    usage.with(|s| {
                        for c in &s.channels {
                            add(if c.runtime_kind == "peer" {
                                "peer"
                            } else {
                                &c.channel_id
                            })
                        }
                        for point in &s.daily_points {
                            add(&point.runtime_kind)
                        }
                    });
                    if let Some(fields) = runtime {
                        fields.catalog.with(|c| {
                            for e in &c.engines {
                                let id = peer_core_rpc::canonical_runtime(
                                    e.acp_product_id.as_deref().unwrap_or(&e.kind),
                                );
                                options.insert(
                                    id.to_owned(),
                                    if id == "peer" {
                                        "Peer Core".into()
                                    } else {
                                        e.display_name.clone()
                                    },
                                );
                            }
                        });
                    }
                    let entries: Vec<(String, String)> = options.into_iter().collect();
                    nsh_core::element::untracked(|| {
                        usage_filters::selection(
                            theme,
                            entries,
                            engine,
                            if zh { "全部引擎" } else { "Engines" },
                        )
                    })
                }))
                .child(usage_filters::selection(
                    theme,
                    bots,
                    bot,
                    if zh { "全部机器人" } else { "Bots" },
                ))
                .child(dynamic(move || {
                    if !peer_scope.get() {
                        return view();
                    }
                    let entries: Vec<(String, String)> = usage.with(|u| {
                        u.channels
                            .iter()
                            .filter(|c| c.runtime_kind == "peer")
                            .map(|c| (c.id.clone(), c.name.clone()))
                            .collect()
                    });
                    nsh_core::element::untracked(|| {
                        usage_filters::selection(
                            theme,
                            entries,
                            group,
                            if zh { "全部渠道" } else { "Channels" },
                        )
                    })
                })),
        )
        .child(dynamic(move || {
            let data = shown.get();
            let heat = heat_16w.get();
            let facet_idx = facet.get();
            nsh_core::element::untracked(|| usage_details(theme, zh, data, heat, facet, facet_idx))
        }))
}

fn build_heatmap_weeks(
    cells: &[crate::rpc::UsageHeatmapCell],
    end_date: chrono::NaiveDate,
) -> (Vec<Vec<crate::rpc::UsageHeatmapCell>>, usize) {
    use chrono::Datelike;
    let mut by_date: std::collections::BTreeMap<&str, &crate::rpc::UsageHeatmapCell> =
        std::collections::BTreeMap::new();
    for c in cells {
        by_date.insert(c.date.as_str(), c);
    }
    let sunday =
        end_date + chrono::Duration::days(6 - i64::from(end_date.weekday().num_days_from_monday()));
    let start_monday = sunday - chrono::Duration::days(16 * 7 - 1);
    let mut active_days = 0usize;
    let mut weeks = Vec::with_capacity(16);
    for w in 0..16 {
        let mut col = Vec::with_capacity(7);
        for d in 0..7 {
            let day = start_monday + chrono::Duration::days(w * 7 + d);
            let key = day.to_string();
            let cell = if let Some(found) = by_date.get(key.as_str()) {
                if found.calls > 0 || found.total_tokens > 0 {
                    active_days += 1;
                }
                (*found).clone()
            } else {
                crate::rpc::UsageHeatmapCell {
                    date: key,
                    level: 0,
                    calls: 0,
                    total_tokens: 0,
                    cost: crate::rpc::usage::NativeCosts::default(),
                    priced: false,
                }
            };
            col.push(cell);
        }
        weeks.push(col);
    }
    (weeks, active_days)
}

fn activity_heatmap_view(
    theme: Signal<FrostTheme>,
    zh: bool,
    cells: Vec<crate::rpc::UsageHeatmapCell>,
) -> View {
    use chrono::Datelike;
    let end_date = cells
        .iter()
        .filter_map(|c| chrono::NaiveDate::parse_from_str(&c.date, "%Y-%m-%d").ok())
        .max()
        .unwrap_or_else(|| chrono::Local::now().date_naive());
    let (weeks, active_days) = build_heatmap_weeks(&cells, end_date);
    let flat_cells: Vec<crate::rpc::UsageHeatmapCell> =
        weeks.iter().flat_map(|col| col.iter().cloned()).collect();
    let default_selected = flat_cells
        .iter()
        .rposition(|c| c.calls > 0 || c.total_tokens > 0)
        .map(|i| flat_cells[i].date.clone())
        .unwrap_or_else(|| end_date.to_string());
    let selected_date = signal(default_selected);

    let level_bg = move |lvl: u8| {
        move || {
            let p = theme.get().palette();
            match lvl {
                0 => p.heat_0,
                1 => p.heat_1,
                2 => p.heat_2,
                3 => p.heat_3,
                _ => p.heat_4,
            }
        }
    };

    let legend = view()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(
            text(if zh {
                format!("近 16 周 · 活跃 {active_days} 天")
            } else {
                format!("16w · {active_days} active days")
            })
            .text_size(px(FONT_SIZE_MICRO))
            .text_color(move || theme.get().palette().graphite_fade),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(3.0))
                .child(
                    text(if zh { "少" } else { "Less" })
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(move || theme.get().palette().graphite_fade),
                )
                .child(
                    view()
                        .w(px(13.0))
                        .h(px(13.0))
                        .rounded(px(RADIUS_DETAIL))
                        .bg(move || theme.get().palette().heat_0),
                )
                .child(
                    view()
                        .w(px(13.0))
                        .h(px(13.0))
                        .rounded(px(RADIUS_DETAIL))
                        .bg(move || theme.get().palette().heat_1),
                )
                .child(
                    view()
                        .w(px(13.0))
                        .h(px(13.0))
                        .rounded(px(RADIUS_DETAIL))
                        .bg(move || theme.get().palette().heat_2),
                )
                .child(
                    view()
                        .w(px(13.0))
                        .h(px(13.0))
                        .rounded(px(RADIUS_DETAIL))
                        .bg(move || theme.get().palette().heat_3),
                )
                .child(
                    view()
                        .w(px(13.0))
                        .h(px(13.0))
                        .rounded(px(RADIUS_DETAIL))
                        .bg(move || theme.get().palette().heat_4),
                )
                .child(
                    text(if zh { "多" } else { "More" })
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(move || theme.get().palette().graphite_fade),
                ),
        );

    let cell_size = 13.0_f32;
    let cell_gap = 3.0_f32;
    let col_pitch = cell_size + cell_gap;
    let grid_w = (weeks.len() as f32) * col_pitch - cell_gap;

    // Unclipped month header strip aligned over the first week column of each month.
    let mut month_row = view()
        .relative()
        .w(px(grid_w))
        .h(px(14.0))
        .ml(px(22.0))
        .flex_shrink_0();
    let mut last_month = 0u32;
    let mut last_label_col: Option<usize> = None;
    for (col_idx, col) in weeks.iter().enumerate() {
        let first_month = col
            .first()
            .and_then(|c| chrono::NaiveDate::parse_from_str(&c.date, "%Y-%m-%d").ok())
            .map(|d| d.month())
            .unwrap_or(0);
        if first_month != 0 && first_month != last_month {
            last_month = first_month;
            if last_label_col.is_none_or(|prev| col_idx >= prev + 2) {
                last_label_col = Some(col_idx);
                let lbl = if zh {
                    format!("{first_month}月")
                } else {
                    [
                        "", "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct",
                        "Nov", "Dec",
                    ][first_month as usize]
                        .to_owned()
                };
                month_row = month_row.child(
                    view()
                        .absolute()
                        .left(px(col_idx as f32 * col_pitch))
                        .top_0()
                        .child(
                            text(lbl)
                                .text_size(px(10.0))
                                .whitespace_nowrap()
                                .text_color(move || theme.get().palette().graphite_fade),
                        ),
                );
            }
        }
    }

    // Derived 16-week activity stats displayed alongside the grid to avoid dead card void.
    let (mut longest_streak, mut cur_streak, mut total_heat_calls) = (0usize, 0usize, 0u64);
    let mut peak_cell: Option<&crate::rpc::UsageHeatmapCell> = None;
    for c in &flat_cells {
        if c.calls > 0 || c.total_tokens > 0 {
            cur_streak += 1;
            longest_streak = longest_streak.max(cur_streak);
            total_heat_calls += u64::from(c.calls);
            if peak_cell.is_none_or(|pk| c.total_tokens > pk.total_tokens) {
                peak_cell = Some(c);
            }
        } else {
            cur_streak = 0;
        }
    }
    let peak_label = peak_cell
        .and_then(|c| c.date.get(5..))
        .unwrap_or("—")
        .to_owned();
    let peak_sub = peak_cell
        .map(|c| format_compact_tokens(c.total_tokens))
        .unwrap_or_else(|| "0".into());

    let weekday_col = view()
        .w(px(18.0))
        .flex_shrink_0()
        .flex_col()
        .gap(px(cell_gap))
        .children((0..7).map(|row| {
            let lbl = match (row, zh) {
                (0, true) => "一",
                (2, true) => "三",
                (4, true) => "五",
                (0, false) => "M",
                (2, false) => "W",
                (4, false) => "F",
                _ => "",
            };
            view()
                .h(px(cell_size))
                .items_center()
                .justify_center()
                .child(
                    text(lbl)
                        .text_size(px(10.0))
                        .text_color(move || theme.get().palette().graphite_fade),
                )
        }));

    let mut grid_cols = view().flex_row().gap(px(cell_gap));
    for col in weeks {
        let mut week_col = view().flex_col().gap(px(cell_gap));
        for cell in col {
            let lvl = cell.level;
            let date_key = cell.date.clone();
            let date_for_cmp = date_key.clone();
            let a11y_label = format!("{} · {} calls", cell.date, cell.calls);
            week_col = week_col.child(
                crate::ui::controls::peer_pressable(theme, a11y_label, move || {
                    selected_date.set(date_key.clone())
                })
                .w(px(cell_size))
                .h(px(cell_size))
                .rounded(px(RADIUS_DETAIL))
                .bg(level_bg(lvl))
                .hover(|s| s.opacity(0.78))
                .style_with(move |s| {
                    if selected_date.get() == date_for_cmp {
                        s.outline(px(1.5))
                            .outline_color(theme.get().palette().focus_ring)
                    } else {
                        s
                    }
                }),
            );
        }
        grid_cols = grid_cols.child(week_col);
    }

    let detail_strip = dynamic(move || {
        let sel = selected_date.get();
        let found = flat_cells.iter().find(|c| c.date == sel);
        let (left_text, right_text) = match found {
            Some(c) if c.calls > 0 || c.total_tokens > 0 => {
                let left = if zh {
                    format!("{} · {} 次调用", c.date, c.calls)
                } else {
                    format!("{} · {} calls", c.date, c.calls)
                };
                let cost = if c.priced {
                    c.cost.label()
                } else {
                    "—".into()
                };
                let right = format!("{} Tokens · {cost}", format_compact_tokens(c.total_tokens));
                (left, right)
            }
            _ => (
                sel,
                if zh {
                    "无调用记录".to_owned()
                } else {
                    "No recorded calls".to_owned()
                },
            ),
        };
        nsh_core::element::untracked(|| {
            view()
                .test_id("usage-heatmap-detail-strip")
                .w_full()
                .px(px(12.0))
                .py(px(8.0))
                .rounded(px(RADIUS_ROW))
                .bg(move || theme.get().palette().paper_sunken)
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    text(left_text)
                        .text_size(px(FONT_SIZE_META))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme.get().palette().graphite_base),
                )
                .child(
                    text(right_text)
                        .text_size(px(FONT_SIZE_META))
                        .text_color(move || theme.get().palette().graphite_soft),
                )
        })
    });

    raised_section_card(theme)
        .test_id("usage-heatmap-card")
        .w_full()
        .p(px(16.0))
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
                        "每日活跃热力图"
                    } else {
                        "Daily activity heatmap"
                    })
                    .text_size(px(FONT_SIZE_TITLE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(move || theme.get().palette().graphite_base),
                )
                .child(legend),
        )
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .gap(px(24.0))
                .child(
                    view()
                        .flex_col()
                        .flex_shrink_0()
                        .gap(px(4.0))
                        .child(month_row)
                        .child(
                            view()
                                .flex_row()
                                .gap(px(4.0))
                                .items_start()
                                .child(weekday_col)
                                .child(grid_cols),
                        ),
                )
                .child(
                    view()
                        .w(px(0.5))
                        .h(px(106.0))
                        .bg(move || theme.get().palette().hairline),
                )
                .child(
                    view()
                        .flex_1()
                        .min_w_0()
                        .flex_col()
                        .gap(px(14.0))
                        .child(
                            view()
                                .flex_row()
                                .gap(px(16.0))
                                .child(
                                    view()
                                        .flex_1()
                                        .min_w_0()
                                        .flex_col()
                                        .gap(px(2.0))
                                        .child(
                                            text(if zh { "活跃天数" } else { "Active days" })
                                                .text_size(px(FONT_SIZE_MICRO))
                                                .text_color(move || {
                                                    theme.get().palette().graphite_fade
                                                }),
                                        )
                                        .child(
                                            text(format!("{active_days}"))
                                                .text_size(px(18.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(move || {
                                                    theme.get().palette().graphite_base
                                                }),
                                        )
                                        .child(
                                            text(if zh { "近 112 天" } else { "Past 112 days" })
                                                .text_size(px(FONT_SIZE_MICRO))
                                                .text_color(move || {
                                                    theme.get().palette().graphite_mute
                                                }),
                                        ),
                                )
                                .child(
                                    view()
                                        .flex_1()
                                        .min_w_0()
                                        .flex_col()
                                        .gap(px(2.0))
                                        .child(
                                            text(if zh {
                                                "最长连续"
                                            } else {
                                                "Longest streak"
                                            })
                                            .text_size(px(FONT_SIZE_MICRO))
                                            .text_color(move || {
                                                theme.get().palette().graphite_fade
                                            }),
                                        )
                                        .child(
                                            text(if zh {
                                                format!("{longest_streak} 天")
                                            } else {
                                                format!("{longest_streak}d")
                                            })
                                            .text_size(px(18.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(move || {
                                                theme.get().palette().graphite_base
                                            }),
                                        )
                                        .child(
                                            text(if zh {
                                                "连续有调用"
                                            } else {
                                                "Consecutive"
                                            })
                                            .text_size(px(FONT_SIZE_MICRO))
                                            .text_color(move || {
                                                theme.get().palette().graphite_mute
                                            }),
                                        ),
                                ),
                        )
                        .child(
                            view()
                                .flex_row()
                                .gap(px(16.0))
                                .child(
                                    view()
                                        .flex_1()
                                        .min_w_0()
                                        .flex_col()
                                        .gap(px(2.0))
                                        .child(
                                            text(if zh { "累计调用" } else { "Total calls" })
                                                .text_size(px(FONT_SIZE_MICRO))
                                                .text_color(move || {
                                                    theme.get().palette().graphite_fade
                                                }),
                                        )
                                        .child(
                                            text(format!("{total_heat_calls}"))
                                                .text_size(px(18.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(move || {
                                                    theme.get().palette().graphite_base
                                                }),
                                        )
                                        .child(
                                            text(if zh {
                                                "含全部引擎"
                                            } else {
                                                "All engines"
                                            })
                                            .text_size(px(FONT_SIZE_MICRO))
                                            .text_color(move || {
                                                theme.get().palette().graphite_mute
                                            }),
                                        ),
                                )
                                .child(
                                    view()
                                        .flex_1()
                                        .min_w_0()
                                        .flex_col()
                                        .gap(px(2.0))
                                        .child(
                                            text(if zh { "峰值日" } else { "Peak day" })
                                                .text_size(px(FONT_SIZE_MICRO))
                                                .text_color(move || {
                                                    theme.get().palette().graphite_fade
                                                }),
                                        )
                                        .child(
                                            text(peak_label)
                                                .text_size(px(18.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(move || {
                                                    theme.get().palette().graphite_base
                                                }),
                                        )
                                        .child(
                                            text(format!("{peak_sub} Tokens"))
                                                .text_size(px(FONT_SIZE_MICRO))
                                                .text_color(move || {
                                                    theme.get().palette().graphite_mute
                                                }),
                                        ),
                                ),
                        ),
                ),
        )
        .child(detail_strip)
}

fn usage_details(
    theme: Signal<FrostTheme>,
    zh: bool,
    usage: UnifiedUsageState,
    heatmap_cells: Vec<crate::rpc::UsageHeatmapCell>,
    facet: Signal<usize>,
    facet_idx: usize,
) -> View {
    let metric = signal(UsageChartMetric::Cost);

    // Attribution rows
    let mut attr_card = settings_section_card(
        theme,
        if zh {
            ["模型归因", "渠道归因", "引擎归因", "角色归因"][facet_idx]
        } else {
            ["By model", "By channel", "By engine", "By role"][facet_idx]
        },
        None,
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
                                        .text_color(move || theme.get().palette().graphite_base),
                                )
                                .child(
                                    text(row.sub_label.clone())
                                        .text_size(px(FONT_SIZE_MICRO))
                                        .text_color(move || theme.get().palette().graphite_fade),
                                ),
                        )
                        .child(
                            text(format!(
                                "{} · {} ({}%)",
                                format_compact_tokens(row.tokens),
                                row.cost.label(),
                                row.share_pct
                            ))
                            .text_size(px(FONT_SIZE_META))
                            .text_color(move || theme.get().palette().graphite_soft),
                        ),
                )
                .child(quota_meter_bar(
                    theme,
                    f32::from(row.share_pct),
                    crate::ui::theme::StatusTone::Running,
                )),
        );
    }

    let heat_source = if !heatmap_cells.is_empty() {
        heatmap_cells
    } else {
        usage.heatmap.clone()
    };

    view()
        .w_full()
        .flex_col()
        .gap(px(22.0))
        .child(
            if matches!(usage.data_source_note.as_str(), "loading" | "unavailable") {
                let label = match (zh, usage.data_source_note.as_str()) {
                    (true, "loading") => "正在读取统计…",
                    (false, "loading") => "Loading usage…",
                    (true, _) => "当前筛选统计暂不可用，请刷新。",
                    _ => "Usage unavailable for these filters. Refresh to retry.",
                };
                view()
                    .py(px(12.))
                    .child(text(label).text_color(move || theme.get().palette().graphite_soft))
            } else {
                usage_summary(theme, zh, &usage)
            },
        )
        // Shared quota channel cards (tightest-first)
        .child(
            view()
                .w_full()
                .flex_col()
                .gap(px(10.0))
                .child(
                    text(if zh {
                        "渠道额度与月度预算"
                    } else {
                        "Channel Quota Windows (Tightest First)"
                    })
                    .text_size(px(FONT_SIZE_TITLE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(move || theme.get().palette().graphite_base),
                )
                .child(quota_channel_cards_view(
                    theme,
                    zh,
                    usage.channels,
                    "all",
                    usage.quota_loading,
                )),
        )
        // Shared daily activity chart
        .child(daily_activity_chart_view(
            theme,
            zh,
            &usage.data_source_note,
            usage.hourly,
            usage.daily_points,
            metric,
        ))
        // Attribution card
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .child(segmented_control(
                    theme,
                    facet,
                    (if zh {
                        ["模型", "渠道", "引擎", "角色"]
                    } else {
                        ["Models", "Channels", "Engines", "Roles"]
                    })
                    .into_iter()
                    .enumerate()
                    .map(|(i, s)| (i, s.to_owned()))
                    .collect(),
                )),
        )
        .child(attr_card)
        // Activity heatmap (full 16-week emerald calendar grid)
        .child(activity_heatmap_view(theme, zh, heat_source))
}

pub fn usage_summary(theme: Signal<FrostTheme>, zh: bool, usage: &UnifiedUsageState) -> View {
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
            usage.total_cost.label(),
            None,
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
                format!("{} 次调用", usage.total_calls)
            } else {
                format!("{} calls", usage.total_calls)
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
                    "已缓存的输入占比"
                } else {
                    "Share of cached input"
                }
                .to_owned(),
            ),
        ))
}

pub(crate) fn quota_heading(theme: Signal<FrostTheme>, zh: bool, peer: bool) -> View {
    let title = match (zh, peer) {
        (true, false) => "执行引擎",
        (true, true) => "模型提供商",
        (false, false) => "Engines",
        (false, true) => "Model providers",
    };
    view().pt(px(6.)).pb(px(3.)).child(
        text(title)
            .text_size(px(11.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(move || theme.get().palette().graphite_soft),
    )
}
pub(crate) fn grouped_board(
    theme: Signal<FrostTheme>,
    zh: bool,
    cards: Memo<Vec<QuotaChannelCard>>,
    loading: Memo<bool>,
) -> View {
    let expanded = signal(HashSet::new());
    let mut board = view().flex_col().w_full().gap(px(10.));
    for peer in [false, true] {
        let subset = computed(move || {
            cards.with(|v| {
                v.iter()
                    .filter(|c| (c.runtime_kind == "peer") == peer)
                    .cloned()
                    .collect::<Vec<_>>()
            })
        });
        let visible = computed(move || subset.with(|v| !v.is_empty()));
        board = board.child(when(
            move || visible.get(),
            move || {
                view()
                    .flex_col()
                    .gap(px(7.))
                    .child(quota_heading(theme, zh, peer))
                    .child(quota_board(theme, zh, subset, loading, expanded))
            },
        ));
    }
    board
}

#[cfg(test)]
mod theme_tests;
