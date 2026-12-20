//! ADR 162 quiet orchestration rail (`QuietEventRow` / `QuietInspectorView` 1:1):
//! - Collapses same-turn background steps by default into a single calm borderless row
//!   (`3 步 · 查看过程记录 >` or `3 步 · 1 处异常 · 查看过程记录 >`);
//! - Expands on click into a left-bordered step trace showing tool name, arguments
//!   summary, redacted result, duration, and semantic status dot (zero English enums);
//! - Automatically hides the bottom 「已接收 X 字」 placeholder counter the moment
//!   real streamed reply characters begin arriving.

#![forbid(unsafe_code)]

use nsh_core::{element::View, geometry::px, prelude::*};

use crate::{
    rpc::{QuietStepItem, QuietStepStatus},
    ui::{
        controls::status_dot,
        conversation::markdown::sanitize_visible_prose,
        i18n::UiStrings,
        icons::{PeerIconName, peer_icon},
        theme::{FONT_SIZE_META, FONT_SIZE_MICRO, FrostTheme, RADIUS_CHIP, StatusTone},
    },
};

fn tone_for_step(status: QuietStepStatus) -> StatusTone {
    match status {
        QuietStepStatus::Running => StatusTone::Active,
        QuietStepStatus::Done => StatusTone::Good,
        QuietStepStatus::Warning => StatusTone::Warn,
        QuietStepStatus::Failed => StatusTone::Danger,
    }
}

fn format_step_duration(ms: Option<u64>) -> String {
    let Some(ms) = ms else {
        return String::new();
    };
    if ms < 1000 {
        format!("{ms}ms")
    } else {
        format!("{:.1}s", ms as f64 / 1000.0)
    }
}

/// Renders the collapsible quiet orchestration rail for a Bot reply turn.
/// When `live_placeholder_chars` is `Some(n)` (and no real live text has arrived yet),
/// shows the subtle `已接收 n 字` indicator; once real streamed reply text starts
/// arriving, callers pass `None` and the counter automatically vanishes.
pub fn quiet_orchestration_rail(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    steps: Vec<QuietStepItem>,
    elapsed_label: Option<String>,
    live_placeholder_chars: Option<usize>,
) -> View {
    if steps.is_empty() && live_placeholder_chars.is_none() {
        return view();
    }

    let expanded = signal(false);
    let total = steps.len();
    let anomalies = steps
        .iter()
        .filter(|s| matches!(s.status, QuietStepStatus::Warning | QuietStepStatus::Failed))
        .count();
    let any_running = steps.iter().any(|s| s.status == QuietStepStatus::Running);
    let header_tone = if anomalies > 0 {
        StatusTone::Warn
    } else if any_running {
        StatusTone::Active
    } else {
        StatusTone::Neutral
    };
    let summary_text = strings.quiet_steps_summary(total, anomalies);

    view()
        .w_full()
        .flex_col()
        .gap(px(4.0))
        .when(total > 0, move |v| {
            let summary_for_row = summary_text.clone();
            let elapsed_for_row = elapsed_label.clone();
            let steps_for_trace = steps.clone();

            v.child(dynamic(move || {
                let p = theme.get().palette();
                let is_open = expanded.get();
                let hover_bg = p.control_fill;
                let ring = p.focus_ring;
                let toggle_label = if is_open {
                    strings.hide_process_trace
                } else {
                    strings.view_process_trace
                };

                let trigger = view()
                    .self_start()
                    .max_w(percentage(1.0))
                    .px(px(7.0))
                    .py(px(4.0))
                    .rounded(px(RADIUS_CHIP))
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .focus_visible(move |s| {
                        s.outline(px(2.0))
                            .outline_offset(px(1.0))
                            .outline_color(ring)
                    })
                    .on_press(move || expanded.update(|e| *e = !*e))
                    .label(format!("{} · {}", summary_for_row, toggle_label))
                    .child(status_dot(header_tone, 6.0, None, p))
                    .child(
                        text(summary_for_row.clone())
                            .text_size(px(FONT_SIZE_META))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.graphite_soft),
                    )
                    .child(
                        text(toggle_label)
                            .text_size(px(FONT_SIZE_META))
                            .text_color(p.graphite_fade),
                    )
                    .when_some(elapsed_for_row.clone(), |row, dur| {
                        row.child(
                            text(dur)
                                .text_size(px(FONT_SIZE_MICRO))
                                .text_color(p.graphite_mute),
                        )
                    })
                    .child(peer_icon(
                        if is_open {
                            PeerIconName::ChevronDown
                        } else {
                            PeerIconName::ChevronRight
                        },
                        12.0,
                        p.graphite_mute,
                    ));

                let mut box_col = view().w_full().flex_col().gap(px(4.0)).child(trigger);

                if is_open {
                    let mut track = view()
                        .ml(px(10.0))
                        .pl(px(12.0))
                        .py(px(4.0))
                        .border_l_1()
                        .border_color(p.hairline)
                        .flex_col()
                        .gap(px(6.0));

                    for step in &steps_for_trace {
                        let dur = format_step_duration(step.duration_ms);
                        let title = sanitize_visible_prose(&step.tool_name);
                        let args = sanitize_visible_prose(&step.args_summary);
                        let res = sanitize_visible_prose(&step.result_summary);

                        track = track.child(
                            view()
                                .w_full()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(8.0))
                                        .child(
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(6.0))
                                                .min_w_0()
                                                .child(status_dot(
                                                    tone_for_step(step.status),
                                                    5.5,
                                                    None,
                                                    p,
                                                ))
                                                .child(
                                                    text(title)
                                                        .text_size(px(FONT_SIZE_META))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .truncate()
                                                        .text_color(p.graphite_base),
                                                )
                                                .when(!args.is_empty(), |r| {
                                                    r.child(
                                                        text(args)
                                                            .text_size(px(FONT_SIZE_MICRO))
                                                            .truncate()
                                                            .text_color(p.graphite_soft),
                                                    )
                                                }),
                                        )
                                        .when(!dur.is_empty(), |r| {
                                            r.child(
                                                text(dur)
                                                    .text_size(px(FONT_SIZE_MICRO))
                                                    .whitespace_nowrap()
                                                    .text_color(p.graphite_mute),
                                            )
                                        }),
                                )
                                .when(!res.is_empty(), |c| {
                                    c.child(
                                        text(res)
                                            .pl(px(12.0))
                                            .text_size(px(FONT_SIZE_MICRO))
                                            .text_color(p.graphite_fade),
                                    )
                                }),
                        );
                    }
                    box_col = box_col.child(track);
                }
                box_col
            }))
        })
        .when_some(live_placeholder_chars, move |v, chars| {
            let p = theme.get().palette();
            v.child(
                view()
                    .px(px(6.0))
                    .py(px(2.0))
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(status_dot(StatusTone::Active, 5.5, None, p))
                    .child(
                        text(strings.received_chars_placeholder(chars))
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(p.graphite_mute),
                    ),
            )
        })
}
