//! Window snapshots and per-turn usage have different scopes. Never add
//! snapshots together, or estimate tokens from the character count.
use crate::{
    rpc::{ConversationRole, conversation::ReplyDetails},
    state::ConversationThreadState,
    ui::{
        airspace::OverlayAirspaceCoordinator,
        controls::quota_meter_bar,
        icons::{PeerIconName, peer_icon},
        runtime_fields::RuntimeFields,
        surface_effects::{self, Panel},
        theme::{FONT_SIZE_META, FONT_SIZE_MICRO, FrostTheme, StatusTone},
    },
};
use nsh_core::{
    element::{ImageSrc, View, element_ref, overlay, svg},
    geometry::px,
    prelude::*,
};
const SLOT: &str = "composer_usage";
#[derive(Clone, Default, PartialEq, Eq)]
struct Summary {
    last: ReplyDetails,
    total_input: Option<u64>,
    total_output: Option<u64>,
    total_read: Option<u64>,
    cache_input: u64,
    costs: std::collections::BTreeMap<String, String>,
    partial: bool,
    live: bool,
}
fn summary(c: &ConversationThreadState, older: Option<&[ReplyDetails]>) -> Option<Summary> {
    let mut s = Summary {
        partial: c.has_older && older.is_none(),
        ..Default::default()
    };
    let mut costs = std::collections::BTreeMap::<String, f64>::new();
    let mut any = false;
    let live = c
        .live_turn
        .as_ref()
        .filter(|t| {
            !t.finished
                && !c.messages.iter().any(|m| {
                    !m.streaming
                        && m.role == ConversationRole::Assistant
                        && m.turn_id.as_ref() == Some(&t.turn_id)
                })
        })
        .and_then(|t| t.telemetry.as_ref());
    for d in older
        .unwrap_or_default()
        .iter()
        .chain(
            c.messages
                .iter()
                .filter(|m| m.role == ConversationRole::Assistant && !m.streaming)
                .map(|m| &m.details),
        )
        .chain(live)
    {
        if d.context_used.is_none()
            && d.input.is_none()
            && d.output.is_none()
            && d.read.is_none()
            && d.write.is_none()
            && d.cost.is_none()
            && d.context_input.is_none()
            && d.context_output.is_none()
            && d.context_read.is_none()
        {
            continue;
        }
        any = true;
        s.last = d.clone();
        if let Some(read) = d.read {
            s.cache_input = s
                .cache_input
                .saturating_add(total_input(d).unwrap_or_default());
            s.total_read = Some(s.total_read.unwrap_or_default().saturating_add(read));
        }
        if let Some(input) = total_input(d) {
            s.total_input = Some(s.total_input.unwrap_or_default().saturating_add(input));
        }
        if let Some(output) = d.output {
            s.total_output = Some(s.total_output.unwrap_or_default().saturating_add(output));
        }
        if let Some((unit, amount)) = d.cost.as_deref().and_then(|v| v.split_once(' '))
            && let Ok(v) = amount.parse::<f64>()
            && v.is_finite()
        {
            *costs.entry(unit.to_owned()).or_default() += v;
        }
    }
    s.live = live.is_some();
    s.costs = costs
        .into_iter()
        .filter(|(_, v)| v.is_finite())
        .map(|(k, v)| (k, format!("{v:.5}")))
        .collect();
    any.then_some(s)
}
fn total_input(d: &ReplyDetails) -> Option<u64> {
    d.input?
        .checked_add(d.read.unwrap_or_default())?
        .checked_add(d.write.unwrap_or_default())
}
fn cache_rate(read: Option<u64>, total: Option<u64>, missing: &str) -> String {
    match (read, total) {
        (Some(0), _) => "0% · 0".into(),
        (Some(n), Some(t)) if t > 0 => hit(n, t),
        (Some(n), _) => format!("— · {}", short(n)),
        _ => missing.to_owned(),
    }
}
fn hit(read: u64, total: u64) -> String {
    format!(
        "{:.0}% · {}",
        read as f64 * 100. / total as f64,
        short(read)
    )
}
fn short(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1e6)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1000.)
    } else {
        n.to_string()
    }
}
fn window_ratio(d: &ReplyDetails) -> Option<f64> {
    let size = d.context_size.filter(|v| *v > 0)?;
    Some(d.context_used? as f64 * 100. / size as f64)
}
fn tone(n: f64) -> StatusTone {
    if n >= 90. {
        StatusTone::Error
    } else if n >= 75. {
        StatusTone::Warning
    } else {
        StatusTone::Success
    }
}
fn panel(theme: Signal<FrostTheme>, zh: bool, s: Summary) -> View {
    let p = surface_effects::panel_palette(theme.get(), Panel::Composer);
    let tr = move |c: &'static str, e: &'static str| if zh { c } else { e };
    let pair = move |label: &str, value: nsh_core::element::Text| {
        view()
            .w_full()
            .flex_row()
            .justify_between()
            .items_center()
            .gap(px(8.))
            .child(
                text(label.to_owned())
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_soft),
            )
            .child(
                value
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.graphite_base)
                    .text_size(px(FONT_SIZE_META)),
            )
    };
    let row = |label: &str, value: String| pair(label, text(value));
    let title = |v: &str| {
        text(v.to_owned())
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(px(14.))
            .text_color(p.graphite_base)
    };
    let d = &s.last;
    let mut card = surface_effects::popover(theme, Panel::Composer)
        .w_full()
        .p(px(16.))
        .gap(px(10.))
        .flex_col()
        .child(title(if s.live {
            tr("当前回合", "Current turn")
        } else {
            tr("最近回合", "Latest turn")
        }));
    if let Some(ratio) = window_ratio(d) {
        card = card
            .child(row(
                tr("上下文占用", "Context"),
                format!(
                    "{} / {} · {ratio:.0}%",
                    short(d.context_used.unwrap()),
                    short(d.context_size.unwrap())
                ),
            ))
            .child(quota_meter_bar(theme, ratio as f32, tone(ratio)));
    } else if let Some(used) = d.context_used {
        card = card.child(row(tr("上下文已用", "Context used"), short(used)));
    }
    // Older external records only have engine counters. Their scope may
    // span several turns, so never use them for sums or throughput.
    if d.input.is_none() && d.output.is_none() {
        if let Some(n) = d.context_input {
            card = card.child(row(tr("引擎输入", "Engine input"), short(n)));
        }
        if let Some(n) = d.context_output {
            card = card.child(row(tr("引擎输出", "Engine output"), short(n)));
        }
        if let Some(n) = d.context_read {
            card = card.child(row(tr("引擎缓存读取", "Engine cache read"), short(n)));
        }
    }
    if let Some(input) = total_input(d) {
        card = card.child(row(tr("输入", "Input"), short(input)));
    }
    if let Some(output) = d.output {
        card = card.child(row(tr("输出", "Output"), short(output)));
    }
    let unavailable = tr("暂未上报（当前引擎未提供）", "Not reported by this engine");
    let rate = cache_rate(d.read, total_input(d), unavailable);
    card = card.child(row(tr("缓存命中率", "Cache hit rate"), rate));
    if let Some(write) = d.write {
        card = card.child(row(tr("缓存写入", "Cache write"), short(write)));
    }
    let live_start = d.live_start_ms.filter(|_| s.live);
    if live_start.is_some() || d.duration.is_some_and(|ms| ms > 0) {
        let baseline = d.duration.unwrap_or_default();
        let elapsed = move || {
            live_start.map_or(baseline, |start| {
                baseline.max(
                    chrono::Utc::now()
                        .timestamp_millis()
                        .saturating_sub(start)
                        .max(0) as u64,
                )
            })
        };
        let ms = signal(elapsed());
        if live_start.is_some() {
            // A fast first usage frame can arrive at 0 ms. Only the open
            // live popover owns this clock. No polling or history invalidation.
            let tick = set_interval(std::time::Duration::from_millis(250), move || {
                ms.set(elapsed())
            });
            cleanup(move || tick.cancel());
        }
        if let Some(output) = d.output.filter(|n| *n > 0) {
            card = card.child(pair(
                tr("平均输出速率", "Average output"),
                text(move || {
                    let n = ms.get();
                    if n == 0 {
                        tr("计时中", "Measuring").to_owned()
                    } else {
                        format!("{:.1} tok/s", output as f64 * 1000. / n as f64)
                    }
                }),
            ));
        }
    }
    if let Some(cost) = &d.cost {
        card = card.child(row(tr("估算费用", "Estimated cost"), cost.clone()));
    }
    if s.total_input.is_some()
        || s.total_output.is_some()
        || s.total_read.is_some()
        || !s.costs.is_empty()
    {
        card = card.child(
            title(if s.partial {
                tr("会话合计（已加载回合）", "Loaded turns")
            } else {
                tr("会话合计", "Session totals")
            })
            .pt(px(5.)),
        );
        if let Some(input) = s.total_input {
            card = card.child(row(tr("输入", "Input"), short(input)));
        }
        if let Some(output) = s.total_output {
            card = card.child(row(tr("输出", "Output"), short(output)));
        }
        card = card.child(row(
            tr("缓存命中率", "Cache hit rate"),
            cache_rate(s.total_read, Some(s.cache_input), unavailable),
        ));
        if s.costs.is_empty() {
            card = card.child(row(
                tr("估算费用", "Estimated cost"),
                tr("暂未上报", "Not reported").into(),
            ))
        }
        for (unit, value) in s.costs {
            card = card.child(row(
                tr("估算费用", "Estimated cost"),
                format!("{unit} {value}"),
            ));
        }
    }
    card
}
pub(super) fn indicator(
    theme: Signal<FrostTheme>,
    zh: bool,
    ws: String,
    air: OverlayAirspaceCoordinator,
) -> impl IntoElement {
    let fields = use_context::<RuntimeFields>();
    let open = signal(false);
    let bridge = use_context::<std::sync::Arc<crate::state::RuntimeBridge>>();
    let workspace = ws.clone();
    let cursor = computed(move || {
        fields.and_then(|f| {
            f.live.with(|s| {
                let c = s.conversations.get(&workspace)?;
                if !c.has_older || c.logical_conversation_id.is_empty() {
                    return None;
                }
                Some((c.logical_conversation_id.clone(), c.next_before.clone()?))
            })
        })
    });
    let history = signal(None::<((String, String), Vec<ReplyDetails>)>);
    let workspace = ws.clone();
    effect(move || {
        if open.get()
            && let Some(key) = cursor.get()
            && !history.with_untracked(|h| h.as_ref().is_some_and(|(k, _)| k == &key))
            && let Some(b) = bridge.clone()
        {
            let ws = workspace.clone();
            let _job = spawn(async move {
                if let Some(rows) = b.older_reply_usage(ws, key.0.clone(), key.1.clone()).await {
                    let _ = history.try_set(Some((key, rows)));
                }
            });
        }
    });
    let data = computed(move || {
        let current = cursor.get();
        fields.and_then(|f| {
            f.live.with(|s| {
                let c = s.conversations.get(&ws)?;
                history.with(|h| {
                    summary(
                        c,
                        h.as_ref()
                            .filter(|(k, _)| Some(k) == current.as_ref())
                            .map(|(_, rows)| rows.as_slice()),
                    )
                })
            })
        })
    });
    let anchor = element_ref();
    let bounds = signal(None);
    let height = signal(340.);
    let presence = crate::ui::motion::Presence::popover(move || open.get());
    cleanup(move || air.set_open(SLOT, false));
    let close = move || {
        open.set(false);
        air.set_open(SLOT, false);
    };
    effect(move || {
        if open.get() {
            let _viewport = nsh_core::element::window();
            let _job = spawn(async move {
                let _ = bounds.try_set(anchor.measure().await);
            });
        }
    });
    dynamic(move || {
        let s = data.get()?;
        let p = theme.get().palette();
        let mut control = view()
            .element_ref(&anchor)
            .label(if zh {
                "上下文用量"
            } else {
                "Context usage"
            })
            .test_id("context-usage")
            .h(px(28.))
            .flex_row()
            .items_center()
            .gap(px(4.))
            .cursor_pointer()
            .on_press(move || {
                open.set(true);
                air.set_open(SLOT, true);
            });
        if let Some(n) = window_ratio(&s.last) {
            let length = std::f64::consts::TAU * 8.;
            let arc = length * n.clamp(0., 100.) / 100.;
            let src = ImageSrc::svg_markup(&format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="2.3"><circle cx="10" cy="10" r="8" opacity=".2"/><circle cx="10" cy="10" r="8" transform="rotate(-90 10 10)" stroke-dasharray="{arc} {length}"/></svg>"#
            ));
            control = control
                .child(
                    svg(src)
                        .w(px(16.))
                        .h(px(16.))
                        .text_color(p.dot_color(tone(n))),
                )
                .child(
                    text(format!("{n:.0}%"))
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.graphite_soft)
                        .whitespace_nowrap(),
                );
        } else {
            control = control.child(peer_icon(PeerIconName::UsageChart, 16., p.graphite_soft));
        }
        Some(control.child(when(
            move || presence.mounted.get(),
            move || {
                let s = s.clone();
                overlay()
                    .pointer_events(move || presence.pointer())
                    .accessibility_elements_hidden(move || !presence.interactive.get())
                    .w_full()
                    .h_full()
                    .on_cancel(close)
                    .child(view().absolute().inset_0().on_press(close))
                    .child(
                        presence
                            .bind(view())
                            .absolute()
                            .w(px(296.))
                            .on_layout(move |b: &nsh_core::Bounds<nsh_core::Points>| {
                                height.set(b.size.height.0)
                            })
                            .left(move || {
                                px(bounds.get().map_or(10., |m| {
                                    (m.page.x.0 - 148.).clamp(
                                        10.,
                                        (nsh_core::element::window().width.0 - 306.).max(10.),
                                    )
                                }))
                            })
                            .top(move || {
                                px(bounds
                                    .get()
                                    .map_or(10., |m| (m.page.y.0 - height.get() - 8.).max(10.)))
                            })
                            .child(panel(theme, zh, s)),
                    )
            },
        )))
    })
}
