//! Window snapshots and per-turn usage have different scopes. Never add
//! snapshots together, or estimate tokens from the character count.
use crate::{
    rpc::{ConversationRole, conversation::ReplyDetails},
    state::ConversationThreadState,
    ui::{
        airspace::OverlayAirspaceCoordinator,
        controls::quota_meter_bar,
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
    window: Option<(u64, u64)>,
    total_input: Option<u64>,
    total_output: Option<u64>,
    total_read: Option<u64>,
    cache_input: u64,
    costs: std::collections::BTreeMap<String, String>,
    priced: usize,
    turns: usize,
    partial: bool,
    live: bool,
}
#[derive(Clone, Default)]
struct HistoryAccum {
    key: (String, Option<String>, usize, usize, String),
    last: ReplyDetails,
    window: Option<(u64, u64)>,
    total_input: Option<u64>,
    total_output: Option<u64>,
    total_read: Option<u64>,
    cache_input: u64,
    costs: std::collections::BTreeMap<String, rust_decimal::Decimal>,
    priced: usize,
    turns: usize,
    any: bool,
}

fn fold_reply(acc: &mut HistoryAccum, d: &ReplyDetails) {
    acc.turns += 1;
    acc.last = d.clone();
    if let Some(pair) = d.context_used.zip(d.context_size.filter(|n| *n > 0)) {
        acc.window = Some(pair);
    }
    if d.cost_unavailable_reason.is_none()
        && d.context_used.is_none()
        && d.input.is_none()
        && d.output.is_none()
        && d.read.is_none()
        && d.write.is_none()
        && d.cost.is_none()
        && d.context_input.is_none()
        && d.context_output.is_none()
        && d.context_read.is_none()
    {
        return;
    }
    acc.any = true;
    if let Some(read) = d.read
        && let Some(denom) = total_input(d).filter(|n| *n > 0)
    {
        acc.cache_input = acc.cache_input.saturating_add(denom);
        acc.total_read = Some(acc.total_read.unwrap_or_default().saturating_add(read));
    }
    if let Some(input) = total_input(d) {
        acc.total_input = Some(acc.total_input.unwrap_or_default().saturating_add(input));
    }
    if let Some(output) = d.output {
        acc.total_output = Some(acc.total_output.unwrap_or_default().saturating_add(output));
    }
    if let Some((unit, amount)) = d.cost.as_deref().and_then(|v| v.split_once(' '))
        && let Ok(v) = rust_decimal::Decimal::from_str_exact(amount)
        && !v.is_sign_negative()
    {
        let key = format!("{} {}", unit, d.cost_source.as_deref().unwrap_or(""));
        let sum = acc.costs.entry(key).or_default();
        if let Some(total) = sum.checked_add(v) {
            *sum = total;
            acc.priced += 1;
        }
    }
}

fn summary_cached(
    c: &ConversationThreadState,
    older: Option<&[ReplyDetails]>,
    cache: &mut Option<HistoryAccum>,
) -> Option<Summary> {
    let mut completed_count = 0usize;
    let mut last_completed_id = String::new();
    for m in c.messages.iter() {
        if m.role == ConversationRole::Assistant && !m.streaming {
            completed_count += 1;
            last_completed_id.clone_from(&m.id);
        }
    }
    let key = (
        c.logical_conversation_id.clone(),
        c.next_before.clone(),
        older.map_or(0, <[ReplyDetails]>::len),
        completed_count,
        last_completed_id,
    );
    let mut acc = if let Some(hit) = cache.as_ref().filter(|a| a.key == key) {
        hit.clone()
    } else {
        let mut fresh = HistoryAccum {
            key,
            ..Default::default()
        };
        for d in older.unwrap_or_default().iter().chain(
            c.messages
                .iter()
                .filter(|m| m.role == ConversationRole::Assistant && !m.streaming)
                .map(|m| &m.details),
        ) {
            fold_reply(&mut fresh, d);
        }
        *cache = Some(fresh.clone());
        fresh
    };
    let blank = ReplyDetails::default();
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
        .map(|t| t.telemetry.as_ref().unwrap_or(&blank));
    if let Some(d) = live {
        fold_reply(&mut acc, d);
    }
    let is_live = live.is_some();
    (acc.any || is_live).then(|| Summary {
        last: acc.last,
        window: acc.window,
        total_input: acc.total_input,
        total_output: acc.total_output,
        total_read: acc.total_read,
        cache_input: acc.cache_input,
        costs: acc
            .costs
            .into_iter()
            .map(|(k, v)| {
                (
                    k,
                    if v.scale() > 5 {
                        v.to_string()
                    } else {
                        format!("{v:.5}")
                    },
                )
            })
            .collect(),
        priced: acc.priced,
        turns: acc.turns,
        partial: c.has_older && older.is_none(),
        live: is_live,
    })
}

#[cfg(test)]
fn summary(c: &ConversationThreadState, older: Option<&[ReplyDetails]>) -> Option<Summary> {
    let mut cache = None;
    summary_cached(c, older, &mut cache)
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
fn panel_body(theme: Signal<FrostTheme>, zh: bool, s: Summary) -> View {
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
    let mut card = view()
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
    } else if let Some((used, size)) = s.window {
        card = card.child(row(
            tr("最近上报的上下文", "Last reported context"),
            format!("{} / {}", short(used), short(size)),
        ));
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
    let unavailable = missing_cache(s.live, zh);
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
    if s.total_input.is_some() || s.total_output.is_some() || s.total_read.is_some() || s.turns > 0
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
            cache_rate(
                s.total_read,
                Some(s.cache_input),
                tr("暂无缓存数据", "No cache data"),
            ),
        ));
        if s.costs.is_empty() {
            card = card.child(row(
                tr("估算费用", "Estimated cost"),
                match d.cost_unavailable_reason.as_deref() {
                    _ if s.live && s.turns == 1 => tr("待本轮结算", "Pending settlement"),
                    Some("unmatched_model") => tr("暂无公开参考价", "No reference price"),
                    Some("missing_model_id") => tr("缺少模型标识", "Model ID missing"),
                    Some("gateway_managed") => tr("以网关账本为准", "See gateway ledger"),
                    _ => tr("用量明细不足", "Insufficient usage detail"),
                }
                .into(),
            ))
        }
        if s.priced > 0 && s.priced < s.turns {
            card = card.child(row(
                tr("估算覆盖", "Coverage"),
                if zh {
                    format!("已估算 {}/{} 回合", s.priced, s.turns)
                } else {
                    format!("{}/{} turns", s.priced, s.turns)
                },
            ));
        }
        for (key, value) in s.costs {
            let (unit, source) = key.split_once(' ').unwrap();
            card = card.child(row(
                match source {
                    "subscription_equivalent" => {
                        tr("估算费用（订阅等值）", "Subscription equivalent")
                    }
                    "subscription_reference" => tr("订阅参考费用", "Subscription reference"),
                    "engine_reported" => tr("引擎上报费用", "Engine reported"),
                    _ => tr("估算费用", "Estimated cost"),
                },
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
    let conv_sig = fields.map(|f| f.conversation(&ws));
    let cursor = computed(move || {
        conv_sig.and_then(|sig| {
            sig.with(|opt| {
                let c = opt.as_ref()?;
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
    let accum_cache = stored(None::<HistoryAccum>);
    let data = computed(move || {
        let current = cursor.get();
        conv_sig.and_then(|sig| {
            sig.with(|opt| {
                let c = opt.as_ref()?;
                history.with(|h| {
                    accum_cache.with(|cache| {
                        summary_cached(
                            c,
                            h.as_ref()
                                .filter(|(k, _)| Some(k) == current.as_ref())
                                .map(|(_, rows)| rows.as_slice()),
                            cache,
                        )
                    })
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
    // Gate button mounting strictly on `has_data: bool` so streaming token/telemetry
    // updates NEVER destroy & remount the 3% ring button (preserving hover state) and
    // NEVER tear down an open context usage popover (r45f Fix 15).
    let has_data = computed(move || data.with(Option::is_some));
    let ring_pct = computed(move || {
        data.with(|opt| {
            opt.as_ref()
                .and_then(|s| s.window)
                .map(|(used, size)| (used as f64 * 100. / size.max(1) as f64).round() as u32)
        })
    });
    when(
        move || has_data.get(),
        move || {
            #[cfg(test)]
            if let Some(probe) = use_context::<crate::ui::runtime_fields::MountProbe>() {
                probe
                    .context_ring_mounts
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            let control = crate::ui::controls::peer_pressable(
                theme,
                if zh {
                    "上下文用量"
                } else {
                    "Context usage"
                },
                move || {
                    let next = !open.get_untracked();
                    open.set(next);
                    air.set_open(SLOT, next);
                },
            )
            .element_ref(&anchor)
            .test_id("context-usage")
            .h(px(28.))
            .px(px(4.))
            .rounded(px(crate::ui::theme::RADIUS_CHIP))
            .flex_row()
            .items_center()
            .gap(px(4.))
            .child(dynamic(move || {
                let p = theme.get().palette();
                if let Some(pct) = ring_pct.get() {
                    let n = pct as f64;
                    let length = std::f64::consts::TAU * 8.;
                    let arc = length * n.clamp(0., 100.) / 100.;
                    let src = ImageSrc::svg_markup(&format!(
                        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="2.3"><circle cx="10" cy="10" r="8" opacity=".2"/><circle cx="10" cy="10" r="8" transform="rotate(-90 10 10)" stroke-dasharray="{arc} {length}"/></svg>"#
                    ));
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(4.))
                        .child(
                            svg(src)
                                .w(px(16.))
                                .h(px(16.))
                                .text_color(p.dot_color(tone(n))),
                        )
                        .child(
                            text(format!("{pct}%"))
                                .test_id("context-usage-pct")
                                .text_size(px(FONT_SIZE_MICRO))
                                .text_color(p.graphite_soft)
                                .whitespace_nowrap(),
                        )
                } else {
                    let hint = if zh {
                        "暂未上报上下文占用"
                    } else {
                        "Context usage not reported yet"
                    };
                    let ring = ImageSrc::svg_markup(
                        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="2.3"><circle cx="10" cy="10" r="8" opacity=".35"/></svg>"#,
                    );
                    view()
                        .tooltip(
                            view()
                                .px(px(8.))
                                .py(px(5.))
                                .rounded(px(crate::ui::theme::RADIUS_CHIP))
                                .bg(p.paper_raised)
                                .child(
                                    text(hint)
                                        .text_color(p.graphite_base)
                                        .text_size(px(FONT_SIZE_MICRO)),
                                ),
                        )
                        .child(svg(ring).w(px(16.)).h(px(16.)).text_color(p.graphite_soft))
                }
            }));

            let pop = when(
                move || presence.mounted.get(),
                move || {
                    #[cfg(test)]
                    if let Some(probe) = use_context::<crate::ui::runtime_fields::MountProbe>() {
                        probe
                            .context_popover_mounts
                            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                    overlay()
                        .pointer_events(move || presence.pointer())
                        .accessibility_elements_hidden(move || !presence.interactive.get())
                        .w_full()
                        .h_full()
                        .on_cancel(close)
                        .child(
                            crate::ui::controls::PeerOverlayBackdrop::transparent(close)
                                .interactive_when(move || presence.interactive.get())
                                .build(),
                        )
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
                                .child(
                                    surface_effects::popover(theme, Panel::Composer)
                                        .test_id("context-usage-popover")
                                        .w_full()
                                        .child(dynamic(move || {
                                            data.get().map(|s| panel_body(theme, zh, s))
                                        })),
                                ),
                        )
                        .into_element()
                },
            );

            view()
                .flex_row()
                .items_center()
                .child(control)
                .child(pop)
                .into_element()
        },
    )
}

fn missing_cache(live: bool, zh: bool) -> &'static str {
    match (live, zh) {
        (true, true) => "本轮尚无缓存数据",
        (false, true) => "本轮未上报",
        (true, false) => "No cache data yet",
        _ => "Not reported this turn",
    }
}
#[test]
fn currency_source_partial_cache_and_pending() {
    let mut thread = ConversationThreadState::default();
    for (unit, source, amount, input, read) in [
        (
            "USD",
            "subscription_equivalent",
            "4.0095",
            Some(600000),
            7500000,
        ),
        ("CNY", "engine_reported", "0.1", None, 888),
        ("CNY", "engine_reported", "0.2", None, 0),
    ] {
        thread.messages.push(crate::rpc::ConversationMessage {
            role: ConversationRole::Assistant,
            details: ReplyDetails {
                input,
                read: Some(read),
                cost: Some(format!("{unit} {amount}")),
                cost_source: Some(source.into()),
                ..Default::default()
            },
            ..Default::default()
        });
    }
    thread.live_turn = Some(Default::default());
    let s = summary(&thread, None).unwrap();
    assert_eq!((s.turns, s.priced), (4, 3));
    assert_eq!(s.costs["CNY engine_reported"], "0.30000");
    assert_eq!(s.costs["USD subscription_equivalent"], "4.00950");
    assert_eq!((s.total_read, s.cache_input), (Some(7500000), 8100000));
    assert_eq!(
        cache_rate(s.last.read, None, missing_cache(s.live, true)),
        "本轮尚无缓存数据"
    );
    assert_eq!(missing_cache(false, true), "本轮未上报");
}

#[test]
fn live_turn_keeps_last_complete_window_without_borrowing_usage() {
    let mut c = ConversationThreadState::default();
    assert!(summary(&c, None).is_none());
    c.live_turn = Some(Default::default());
    assert_eq!(summary(&c, None).unwrap().window, None);
    c.messages.push(crate::rpc::ConversationMessage {
        role: ConversationRole::Assistant,
        details: ReplyDetails {
            context_used: Some(9),
            context_size: Some(100),
            input: Some(17),
            ..Default::default()
        },
        ..Default::default()
    });
    let s = summary(&c, None).unwrap();
    assert_eq!(s.window, Some((9, 100)));
    assert!(s.last.input.is_none());
    c.live_turn.as_mut().unwrap().telemetry = Some(ReplyDetails {
        context_used: Some(11),
        context_size: Some(100),
        ..Default::default()
    });
    assert_eq!(summary(&c, None).unwrap().window, Some((11, 100)));
}
