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
                return raised_section_card(theme).w_full().p(px(16.0)).child(
                    text(if zh {
                        "暂无可显示的额度。可在「模型提供商」中接入渠道或设置月度预算。"
                    } else {
                        "No quota channels match the current filter."
                    })
                    .text_size(px(FONT_SIZE_META))
                    .text_color(theme.get().palette().graphite_soft),
                );
            }

            let wide = order.len() > 1 && nsh_core::element::window().width.0 >= 1040.;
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
                    let ch = &item;
                    let pal = theme.get().palette();
                    let dark = theme.get().is_dark();
                    let cid = ch.id.clone();
                    let is_expanded = !collapsed.get();
                    let cold = !ch.has_reading() && refreshing.get();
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
                    let hover_bg = pal.paper_hover;

                    let mut card = raised_section_card(theme)
                        .test_id(&format!("quota-card-{cid}"))
                        .w_full()
                        .p(px(10.0))
                        .flex_col()
                        .gap(px(10.0))
                        .child(
                            view()
                                .w_full()
                                .h(px(40.))
                                .flex_shrink_0()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(10.0))
                                .when(!ch.windows.is_empty(), |v| {
                                    v.cursor_pointer()
                                        .rounded(px(RADIUS_CHIP))
                                        .hover(move |s| s.bg(hover_bg))
                                        .on_press(move || {
                                            expanded_ids.update(|set| {
                                                if !set.remove(&cid_toggle) {
                                                    set.insert(cid_toggle.clone());
                                                }
                                            });
                                        })
                                        .test_id(&format!("quota-toggle-{cid}"))
                                        .label(ch.name.clone())
                                })
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(9.0))
                                        .min_w_0()
                                        .flex_1()
                                        .child(channel_brand(ch, dark))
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
                                                        .when_some(
                                                            ch.plan_tier.clone(),
                                                            |r, tier| {
                                                                r.child(neutral_badge(theme, tier))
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
                                                    } else {
                                                        if ch.effective_availability_pct.is_some()
                                                            && ch.summary_line.contains('%')
                                                        {
                                                            "剩余额度".into()
                                                        } else {
                                                            ch.summary_line.clone()
                                                        }
                                                    })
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
                                            text(if cold { String::new() } else { avail_text })
                                                .text_size(px(FONT_SIZE_TITLE))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .whitespace_nowrap()
                                                .text_color(pal.graphite_base),
                                        )
                                        .when(!ch.windows.is_empty(), |v| {
                                            v.child(peer_icon(
                                                if is_expanded {
                                                    PeerIconName::ChevronUp
                                                } else {
                                                    PeerIconName::ChevronDown
                                                },
                                                13.0,
                                                pal.graphite_mute,
                                            ))
                                        }),
                                ),
                        );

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
                                                        text(crate::rpc::usage::window_label(
                                                            &w.label, zh,
                                                        ))
                                                        .text_size(px(FONT_SIZE_META))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(pal.graphite_base),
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
                                                            .text_color(pal.graphite_fade),
                                                    )
                                                    .child(
                                                        text(
                                                            w.remaining_pct
                                                                .map(|pct| format!("{pct}%"))
                                                                .unwrap_or_else(|| "—".into()),
                                                        )
                                                        .text_size(px(FONT_SIZE_META))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .whitespace_nowrap()
                                                        .text_color(pal.graphite_base),
                                                    ),
                                            ),
                                    )
                                    .when(w.remaining_pct.is_some(), |r| {
                                        r.child(quota_meter_bar(theme, f32::from(rem), w_tone))
                                    }),
                            );
                        }
                        card = card.child(win_col);
                    }

                    Some(card)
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
        }))
}

#[cfg(test)]
pub(crate) static USAGE_ANIMATIONS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

// NSH animation handles belong to the mounted loading branch. No global ticker.
pub(crate) fn loading_motion(node: View, rotate: bool) -> View {
    use nsh_core::element::{Animation, Easing, Timing, animated_value};
    if nsh_core::element::reduce_motion() {
        return node;
    }
    let value = animated_value(if rotate { 0. } else { 1. });
    let leg =
        |to, easing| Animation::timing(&value, to, Timing::new(1000., easing).frame_rate(30.));
    let anim = if rotate {
        leg(360., Easing::Linear)
    } else {
        Animation::sequence([leg(0.48, Easing::EaseInOut), leg(1., Easing::EaseInOut)])
    }
    .looped(None);
    drop(anim.start());
    #[cfg(test)]
    USAGE_ANIMATIONS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    cleanup(move || {
        anim.stop();
        #[cfg(test)]
        USAGE_ANIMATIONS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    });
    if rotate {
        node.bind_rotate(&value)
    } else {
        node.bind_opacity(&value)
    }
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
        let p = theme.get().palette();
        let card = raised_section_card(theme)
            .w_full()
            .p(px(16.))
            .flex_col()
            .gap(px(12.))
            .child(
                text(trend)
                    .text_size(px(FONT_SIZE_TITLE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.graphite_base),
            );
        if note == "unavailable" {
            return card.child(
                text(if zh {
                    "活动趋势暂不可用，请刷新重试。"
                } else {
                    "Activity unavailable. Refresh to retry."
                })
                .text_color(p.graphite_soft),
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
                    .rounded(px(5.))
                    .bg(p.chart_bar_muted),
            );
        }
        return card
            .child(
                text(if zh {
                    "正在加载活动趋势…"
                } else {
                    "Loading activity…"
                })
                .text_color(p.graphite_soft)
                .text_size(px(FONT_SIZE_META)),
            )
            .child(loading_motion(bars, false));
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
                                .text_color(theme.get().palette().graphite_base),
                        )
                        .child(
                            text(if zh {
                                "点击柱条查看该时段调用次数、Token 与费用明细"
                            } else {
                                "Select any day bar to inspect calls, tokens, and spend"
                            })
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(theme.get().palette().graphite_soft),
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
            let pal = theme.get().palette();
            let cur_metric = metric.get();
            let sel = selected_idx.get().min(points.len().saturating_sub(1));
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

            let mut bars_row = view()
                .w_full()
                .h(px(124.0))
                .flex_row()
                .items_end()
                .gap(px(4.0));

            for (idx, pt) in points.iter().enumerate() {
                let raw = match cur_metric {
                    UsageChartMetric::Cost => pt.cost.single(),
                    UsageChartMetric::Tokens if calls_only => u64::from(pt.calls),
                    UsageChartMetric::Tokens => pt.total_tokens,
                };
                let bar_h = ((raw as f32 / max_val as f32) * 86.0).clamp(8.0, 86.0);
                let active = idx == sel;
                let date_lbl = if idx % points.len().div_ceil(6).max(1) == 0 {
                    pt.short_label.clone()
                } else {
                    " ".to_owned()
                };

                bars_row = bars_row.child(
                    view()
                        .flex_1()
                        .min_w_0()
                        .flex_col()
                        .items_center()
                        .justify_end()
                        .gap(px(5.0))
                        .cursor_pointer()
                        .on_press(move || selected_idx.set(idx))
                        .label(format!("{} bar", pt.date))
                        .child(
                            view()
                                .w_full()
                                .max_w(px(26.0))
                                .h(px(if raw == 0 { 1. } else { bar_h }))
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
                            if !pt.priced {
                                "—".into()
                            } else {
                                pt.cost.label()
                            }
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
/// + daily cost/token chart + attribution + heatmap + original-currency totals).
pub fn usage_settings_view(
    theme: Signal<FrostTheme>,
    zh: bool,
    usage: Memo<UnifiedUsageState>,
    bots: Vec<(String, String)>,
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
    let p = theme.get().palette();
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
                    .text_color(p.graphite_base),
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
                    usage_filters::selection(
                        theme,
                        options.into_iter().collect(),
                        engine,
                        if zh { "全部引擎" } else { "Engines" },
                    )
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
                    usage_filters::selection(
                        theme,
                        usage.with(|u| {
                            u.channels
                                .iter()
                                .filter(|c| c.runtime_kind == "peer")
                                .map(|c| (c.id.clone(), c.name.clone()))
                                .collect()
                        }),
                        group,
                        if zh { "全部渠道" } else { "Channels" },
                    )
                })),
        )
        .child(dynamic(move || {
            usage_details(theme, zh, shown.get(), facet)
        }))
}
fn usage_details(
    theme: Signal<FrostTheme>,
    zh: bool,
    usage: UnifiedUsageState,
    facet: Signal<usize>,
) -> View {
    let p = theme.get().palette();
    let metric = signal(UsageChartMetric::Cost);

    // Attribution rows
    let mut attr_card = settings_section_card(
        theme,
        if zh {
            ["模型归因", "渠道归因", "引擎归因", "角色归因"][facet.get()]
        } else {
            ["By model", "By channel", "By engine", "By role"][facet.get()]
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
                                row.cost.label(),
                                row.share_pct
                            ))
                            .text_size(px(FONT_SIZE_META))
                            .text_color(p.graphite_soft),
                        ),
                )
                .child(quota_meter_bar(
                    theme,
                    f32::from(row.share_pct),
                    crate::ui::theme::StatusTone::Running,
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
            if matches!(usage.data_source_note.as_str(), "loading" | "unavailable") {
                let label = match (zh, usage.data_source_note.as_str()) {
                    (true, "loading") => "正在读取统计…",
                    (false, "loading") => "Loading usage…",
                    (true, _) => "当前筛选统计暂不可用，请刷新。",
                    _ => "Usage unavailable for these filters. Refresh to retry.",
                };
                view()
                    .py(px(12.))
                    .child(text(label).text_color(p.graphite_soft))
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
                    .text_color(p.graphite_base),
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
        // Activity heatmap + data source card
        .child(
            settings_section_card(
                theme,
                match (usage.hourly, zh) {
                    (true, true) => "每小时活跃热力图",
                    (true, false) => "Hourly activity heatmap",
                    (false, true) => "每日活跃热力图",
                    (false, false) => "Daily activity heatmap",
                },
                None,
            )
            .child(heat_cells),
        )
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
