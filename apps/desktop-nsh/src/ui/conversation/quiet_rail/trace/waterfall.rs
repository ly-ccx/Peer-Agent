//! Per-turn time coordinates. Gaps carry no attribution.
use super::*;
use crate::rpc::conversation::trace_timing::Span;
use nsh_core::geometry::relative;

#[derive(Clone, Copy, Debug)]
struct Bar {
    start: u64,
    end: u64,
    index: usize,
    failed: bool,
    running: bool,
}
impl Bar {
    fn finish(self, total: u64) -> u64 {
        if self.running {
            total.max(self.end)
        } else {
            self.end
        }
    }

    fn range(self, total: u64) -> (f32, f32) {
        let scale = total.max(1) as f32;
        (
            self.start as f32 / scale,
            self.finish(total).saturating_sub(self.start) as f32 / scale,
        )
    }
}
struct Chart {
    total: u64,
    model: Vec<Bar>,
    tools: Vec<Bar>,
    engine_events: bool,
    partial: bool,
}

// A span without a coordinate can still show its own duration on its row.
// It cannot place another span or define an overall elapsed time.
fn elapsed_ms(clock: &TraceTiming, live: bool, now: u64) -> Option<u64> {
    if let Some(start) = clock.live_origin(live) {
        return Some(
            now.saturating_sub(start)
                .max(clock.total.unwrap_or_default()),
        );
    }
    clock.total
}

fn chart(clock: &TraceTiming, steps: &[QuietStepItem], live: bool, now: u64) -> Option<Chart> {
    let total = elapsed_ms(clock, live, now)?;
    let mut partial = false;
    let mut track = |items: Vec<(usize, Span)>| {
        let mut bars = Vec::new();
        for (index, s) in items {
            let start = s
                .start
                .zip(clock.origin)
                .and_then(|(a, b)| a.checked_sub(b))
                .or(s.offset);
            let Some(start) = start.filter(|&t| t <= total) else {
                partial = true;
                continue;
            };
            let running = live && !clock.settled && s.running && s.end.is_none();
            let finish = if running {
                Some(total)
            } else if let Some((end, origin)) = s.end.zip(clock.origin) {
                end.checked_sub(origin)
            } else {
                s.duration.and_then(|d| start.checked_add(d))
            };
            let Some(end) = finish.filter(|&t| t >= start) else {
                partial = true;
                continue;
            };
            if end > total {
                partial = true;
            }
            bars.push(Bar {
                start,
                end: end.min(total),
                index,
                failed: s.failed,
                running,
            });
        }
        bars.sort_by_key(|b| b.start);
        bars
    };
    let tools = track(
        steps
            .iter()
            .enumerate()
            .filter_map(|(i, s)| {
                if s.trace.model_reasoning == Some(true) || s.tool_name == "thinking" {
                    return None;
                }
                let mut span = clock.tools.get(&s.id).copied().unwrap_or_default();
                span.duration = span.duration.or(s.duration_ms);
                span.running = s.status == QuietStepStatus::Running;
                Some((i, span))
            })
            .collect(),
    );
    let model = track(clock.model.iter().copied().enumerate().collect());
    Some(Chart {
        total,
        model,
        tools,
        engine_events: clock.model.iter().any(|s| s.engine_events),
        partial: partial || clock.model.len() >= 100,
    })
}

fn occupied(bars: &[Bar], total: u64) -> Option<u64> {
    if bars.is_empty() {
        return None;
    }
    let (mut until, mut sum) = (0, 0u64);
    for &b in bars {
        let end = b.finish(total);
        sum = sum.saturating_add(end.saturating_sub(b.start.max(until)));
        until = until.max(end);
    }
    Some(sum)
}

fn axis_label(ms: u64) -> String {
    if ms == 0 {
        "0s".into()
    } else {
        format_step_duration(Some(ms))
    }
}
fn lane(
    theme: Signal<FrostTheme>,
    d: &PanelData,
    chart: &Chart,
    total: Memo<u64>,
    model: bool,
    zh: bool,
    select: impl Fn(usize) + Copy + 'static,
) -> View {
    let p = theme.get().palette();
    let bars = if model { &chart.model } else { &chart.tools };
    let label = match (model, zh) {
        (true, true) => "模型",
        (false, true) => "工具",
        (true, false) => "Model",
        (false, false) => "Tools",
    };
    let slate = if theme.get().is_dark() {
        nsh_core::color::Rgba {
            r: 148. / 255.,
            g: 163. / 255.,
            b: 184. / 255.,
            a: 0.62,
        }
    } else {
        nsh_core::color::Rgba {
            r: 100. / 255.,
            g: 116. / 255.,
            b: 139. / 255.,
            a: 0.48,
        }
    }
    .to_hsla();
    let mut track = view()
        .relative()
        .flex_1()
        .min_w_0()
        .h(px(8.))
        .rounded(px(crate::ui::theme::RADIUS_DETAIL))
        .overflow_hidden()
        .bg(p.control_fill)
        .test_id(if model {
            "trace-model-track"
        } else {
            "trace-tool-track"
        });
    // Concurrent calls occupy one interval on the wall clock.
    let is_error = |b: &&Bar| {
        if model {
            b.failed
        } else {
            d.steps[b.index].status == QuietStepStatus::Failed
        }
    };
    for &bar in bars
        .iter()
        .filter(|b| !is_error(b))
        .chain(bars.iter().filter(is_error))
    {
        if bar.start == bar.end && !bar.running {
            continue;
        }
        let i = bar.index;
        let color = if !model {
            p.dot_color(tone_for_step(d.steps[i].status))
        } else if bar.failed {
            p.dot_color(StatusTone::Error)
        } else if bar.running {
            p.dot_color(StatusTone::Running)
        } else {
            slate
        };
        let button = if model {
            view()
        } else {
            let step = &d.steps[i];
            crate::ui::controls::peer_pressable(
                theme,
                format!(
                    "{} · {} · {}",
                    verb(step),
                    preview(step),
                    if bar.running {
                        if zh { "进行中" } else { "Running" }.to_owned()
                    } else {
                        axis_label(bar.end - bar.start)
                    }
                ),
                move || select(i),
            )
            .focusable(true)
            .test_id(&format!("trace-bar-{i}"))
            .hover(move |s| s.bg(color.opacity(0.72)))
        };
        // Moving the time axis only changes geometry, never the press targets.
        let segment = button
            .absolute()
            .top(px(0.))
            .h(px(8.))
            .min_w(px(1.))
            .rounded(px(crate::ui::theme::RADIUS_PILL))
            .bg(color)
            .style_with(move |s| {
                let (left, width) = bar.range(total.get());
                let s = s.w(relative(width));
                if left > 0.96 {
                    s.right(relative((1. - left - width).max(0.)))
                } else {
                    s.left(relative(left))
                }
            });
        track = track.child(segment);
    }
    let measured = bars.clone();
    let duration = move || {
        let Some(sum) = occupied(&measured, total.get()) else {
            return if zh { "未记录" } else { "No data" }.to_string();
        };
        axis_label(sum)
    };
    view()
        .flex_row()
        .items_center()
        .h(px(16.))
        .gap(px(10.))
        .child(
            view()
                .w(px(110.))
                .flex_shrink_0()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .child(
                    view()
                        .w(px(5.))
                        .h(px(5.))
                        .rounded(px(crate::ui::theme::RADIUS_PILL))
                        .bg(if model {
                            slate
                        } else {
                            p.dot_color(StatusTone::Success)
                        }),
                )
                .child(
                    text(label.to_owned())
                        .text_size(px(11.))
                        .text_color(p.graphite_soft)
                        .flex_1(),
                )
                .child(
                    text(duration)
                        .font_family(crate::ui::theme::FONT_STACK_MONO)
                        .text_size(px(11.))
                        .text_color(p.graphite_soft),
                ),
        )
        .child(track)
}
pub(super) fn elapsed(d: &PanelData, now: u64) -> Option<String> {
    elapsed_ms(&d.timing, d.running, now).map(|ms| {
        if d.timing.live_origin(d.running).is_some() {
            crate::ui::runtime_fields::format_elapsed_sec(ms / 1000)
        } else {
            axis_label(ms)
        }
    })
}
pub(super) fn waterfall(
    theme: Signal<FrostTheme>,
    zh: bool,
    data: Memo<Option<PanelData>>,
    time: Signal<u64>,
    select: impl Fn(usize) + Copy + 'static,
) -> View {
    view().w_full().child(dynamic(move || {
        let Some(d) = data.get() else { return view() };
        let Some(c) = chart(&d.timing, &d.steps, d.running, time.get_untracked()) else {
            return view();
        };
        let initial = c.total;
        let live = d.timing.live_origin(d.running).is_some();
        let total = computed(move || {
            data.with(|d| {
                d.as_ref()
                    .and_then(|v| elapsed_ms(&v.timing, v.running, time.get()))
                    .unwrap_or(initial)
            })
        });
        let p = theme.get().palette();
        let tr = move |cn: &'static str, en: &'static str| if zh { cn } else { en };
        let mut axis = view()
            .flex_row()
            .justify_between()
            .pl(px(120.))
            .h(px(14.))
            .test_id("trace-axis");
        for tick in 0..3 {
            if tick == 1 && c.total >= 3600000 {
                continue;
            }
            axis = axis.child(
                text(move || {
                    if tick == 2 && live {
                        return crate::ui::runtime_fields::format_elapsed_sec(total.get() / 1000);
                    }
                    axis_label(match tick {
                        0 => 0,
                        1 => total.get() / 2,
                        _ => total.get(),
                    })
                })
                .font_family(crate::ui::theme::FONT_STACK_MONO)
                .text_size(px(10.))
                .text_color(p.graphite_soft),
            );
        }
        let mut notes = Vec::new();
        if c.engine_events {
            notes.push(tr("模型含引擎等待时间", "Model includes engine wait time"));
        }
        if c.partial && (!c.tools.is_empty() || !c.model.is_empty()) {
            notes.push(tr(
                "仅统计有起止记录的区间",
                "Only timed intervals are shown",
            ));
        }
        let description = notes.join(" · ");
        view()
            .test_id("trace-waterfall")
            .label(if description.is_empty() {
                tr("执行耗时", "Execution times").to_owned()
            } else {
                description.clone()
            })
            .w_full()
            .flex_shrink_0()
            .flex_col()
            .gap(px(5.))
            .child(lane(theme, &d, &c, total, true, zh, select))
            .child(lane(theme, &d, &c, total, false, zh, select))
            .child(axis)
            .when(!description.is_empty(), |v| {
                v.child(
                    text(description)
                        .text_size(px(10.))
                        .text_color(p.graphite_soft),
                )
            })
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn r46_worker_timing_no_synthetic_coverage() {
        let steps = [QuietStepItem {
            id: "a".into(),
            duration_ms: Some(668100),
            ..Default::default()
        }];
        assert!(
            chart(&TraceTiming::default(), &steps, true, 1_074_000).is_none(),
            "an unplaced tool cannot define the entire worker runtime"
        );
        let clock = TraceTiming {
            origin: Some(1000),
            ..Default::default()
        };
        let c = chart(&clock, &steps, true, 1_075_000).unwrap();
        assert_eq!(c.total, 1_074_000);
        assert!(
            c.model.is_empty() && c.tools.is_empty(),
            "missing timestamps cannot become model or tool bars"
        );
    }

    #[test]
    fn r46_unanchored_live_duration_matches_rail_and_axis() {
        // A running reattach can carry duration but no trusted start (r36).
        let mut d = PanelData {
            tone: StatusTone::Running,
            timing: TraceTiming {
                total: Some(4998),
                ..Default::default()
            },
            steps: vec![],
            running: true,
            elapsed: None,
            bot: String::new(),
            context: None,
        };
        for now in [50_000, 70_000] {
            assert_eq!(elapsed(&d, now), Some(axis_label(4998)));
        }
        d.timing.origin = Some(0);
        assert_eq!(elapsed(&d, 61000), Some(axis_label(4998)));
        d.timing.origin = Some(1000);
        assert_eq!(elapsed(&d, 6000).as_deref(), Some("5s"));
        assert_eq!(elapsed(&d, 61000).as_deref(), Some("1m00s"));
        d.timing.settled = true;
        assert_eq!(elapsed(&d, 61000).as_deref(), Some("5.0s"));
    }

    #[test]
    fn measured_overlap_gaps_history_and_live() {
        let input: crate::rpc::conversation::trace_timing::TimingInput =
            serde_json::from_value(json!({"meta":{"diagnosticTiming":{"startedAt":"1970-01-01T00:00:01Z"},"traceSummary":{"totalDurationMs":1000}},"rounds":[{"toolCalls":[{"toolCallId":"a","startedAtMs":1200,"endedAtMs":1400},{"toolCallId":"b","offsetMs":300,"durationMs":250}]}]})).unwrap();
        let clock = TraceTiming::read_input(&input);
        let steps = ["a", "b"].map(|s| QuietStepItem {
            id: s.into(),
            ..Default::default()
        });
        let c = chart(&clock, &steps, false, 0).unwrap();
        assert_eq!(c.tools[0].range(c.total), (0.2, 0.2));
        assert_eq!(c.tools[1].range(c.total), (0.3, 0.25));
        assert!(c.model.is_empty());
        assert_eq!(occupied(&c.tools, c.total), Some(350));
        assert_eq!(occupied(&c.model, c.total), None);
        let act=crate::rpc::BotActivityNotification::from_params(&json!({"workspaceId":"ws","status":"active","activity":{"turnId":"t","conversationId":"","phase":"running","revision":2,"replyText":"","replyTo":[],"startedAtMs":1000,"modelSpans":[{"startedAtMs":1000,"endedAtMs":1150,"durationMs":150}],"segments":[{"id":"a","name":"File foo","startedAtMs":1200,"status":"running"}]}})).unwrap();
        let c = chart(&act.timing, &act.steps, true, 2000).unwrap();
        assert_eq!(c.tools[0].range(c.total), (0.2, 0.8));
        assert_eq!(c.model[0].end, 150);
        assert_eq!(occupied(&c.model, c.total), Some(150));
        let mut clock = act.timing.clone();
        clock.total = Some(57600);
        let live = chart(&clock, &act.steps, true, 590300).unwrap();
        assert_eq!(live.total, 589300);
        assert_eq!(live.tools[0].end, live.total);
        clock.tools.get_mut("a").unwrap().duration = Some(575400);
        let done = chart(&clock, &act.steps, false, 999999).unwrap();
        // An out-of-bounds step cannot overwrite the host's elapsed time.
        assert_eq!(done.total, 57600);
        assert!(done.partial);
        assert_eq!(done.tools[0].end, done.total);
        let mut only = steps;
        for step in &mut only {
            step.duration_ms = Some(25)
        }
        assert!(chart(&TraceTiming::default(), &only, false, 0).is_none());
        assert_eq!(
            (axis_label(0), axis_label(54100)),
            ("0s".into(), "54.1s".into())
        );
        assert!(chart(&TraceTiming::default(), &[], false, 0).is_none());
    }
}
