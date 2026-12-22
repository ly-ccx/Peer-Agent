//! ADR 87 / 162. A turn owns only its trigger. The right slot owns inspection.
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
        QuietStepStatus::Running => StatusTone::Running,
        QuietStepStatus::Idle => StatusTone::Idle,
        QuietStepStatus::Done => StatusTone::Success,
        QuietStepStatus::Warning => StatusTone::Warning,
        QuietStepStatus::Failed => StatusTone::Error,
    }
}

fn rail_tone(steps: &[QuietStepItem], turn: StatusTone) -> StatusTone {
    for tone in [StatusTone::Error, StatusTone::Warning, StatusTone::Running] {
        if turn == tone || steps.iter().any(|s| tone_for_step(s.status) == tone) {
            return tone;
        }
    }
    if turn == StatusTone::Success
        || (!steps.is_empty() && steps.iter().all(|s| s.status == QuietStepStatus::Done))
    {
        StatusTone::Success
    } else {
        StatusTone::Idle
    }
}

#[test]
fn three_step_summary_and_children_use_five_states() {
    for (status, tone) in [
        (QuietStepStatus::Idle, StatusTone::Idle),
        (QuietStepStatus::Done, StatusTone::Success),
        (QuietStepStatus::Running, StatusTone::Running),
        (QuietStepStatus::Warning, StatusTone::Warning),
        (QuietStepStatus::Failed, StatusTone::Error),
    ] {
        let steps = vec![
            QuietStepItem {
                status,
                ..Default::default()
            };
            3
        ];
        assert_eq!(tone_for_step(status), tone);
        assert_eq!(rail_tone(&steps, StatusTone::Idle), tone);
        if status == QuietStepStatus::Done {
            assert_eq!(rail_tone(&steps, StatusTone::Running), StatusTone::Running);
        }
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

#[derive(Clone, Copy)]
pub(crate) struct Inspector {
    pub selected: Signal<Option<(String, Option<String>)>>,
    pub open: Signal<bool>,
    pub back: Signal<bool>,
}
impl Inspector {
    pub fn new(open: Signal<bool>) -> Self {
        Self {
            selected: signal(None),
            open,
            back: signal(false),
        }
    }
    fn select(self, id: String, turn: Option<String>) {
        if self.selected.with_untracked(|s| {
            s.as_ref()
                .is_some_and(|(key, t)| *key == id || (turn.is_some() && *t == turn))
        }) && self.open.get_untracked()
        {
            self.selected.set(None);
            self.open.set(false);
            return;
        }
        if self.selected.get_untracked().is_none() {
            self.back.set(self.open.get_untracked())
        }
        self.selected.set(Some((id, turn)));
        self.open.set(true);
    }
}
fn summary(strings: UiStrings, steps: &[QuietStepItem]) -> String {
    strings.quiet_steps_summary(
        steps.len(),
        steps
            .iter()
            .filter(|s| matches!(s.status, QuietStepStatus::Warning | QuietStepStatus::Failed))
            .count(),
    )
}
pub fn quiet_orchestration_rail(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    msg: &crate::rpc::ConversationMessage,
    turn: StatusTone,
    live_placeholder_chars: Option<usize>,
) -> View {
    let p = theme.get().palette();
    let steps = &msg.quiet_steps;
    let id = msg.id.clone();
    let turn_id = msg.turn_id.clone();
    let mut label = summary(strings, steps);
    if let Some(elapsed) = msg.quiet_elapsed_label.clone().or_else(|| {
        msg.details
            .duration
            .or(msg.details.timing.total)
            .map(|ms| format_step_duration(Some(ms)))
    }) {
        let head = strings.quiet_steps_summary(steps.len(), 0);
        label = label.replacen(&head, &format!("{head} · {elapsed}"), 1);
    }
    let completed = !msg.streaming && !msg.content.is_empty() && !msg.id.starts_with("live:");
    let tone = rail_tone(
        steps,
        if completed && turn == StatusTone::Idle {
            StatusTone::Success
        } else {
            turn
        },
    );
    let mut row = view().w_full().flex_col();
    if !steps.is_empty()
        && let Some(inspector) = use_context::<Inspector>()
    {
        let selected_id = id.clone();
        row = row.child(
            view()
                .self_start()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .px(px(7.))
                .py(px(4.))
                .rounded(px(RADIUS_CHIP))
                .cursor_pointer()
                .role(AccessibilityRole::Button)
                .test_id(&format!("inspect-{id}"))
                .label(format!("{} · {}", label, strings.view_process_trace))
                .bg(move || {
                    if inspector
                        .selected
                        .with(|v| v.as_ref().is_some_and(|(key, _)| *key == selected_id))
                    {
                        p.control_fill
                    } else {
                        p.control_fill.opacity(0.)
                    }
                })
                .hover(move |s| s.bg(p.control_hover))
                .on_press(move || inspector.select(id.clone(), turn_id.clone()))
                .child(status_dot(tone, 6., None, p))
                .child(
                    text(label)
                        .text_size(px(FONT_SIZE_META))
                        .text_color(p.graphite_soft),
                )
                .child(
                    text(strings.view_process_trace)
                        .text_size(px(FONT_SIZE_META))
                        .text_color(p.graphite_fade),
                )
                .child(peer_icon(PeerIconName::ChevronRight, 12., p.graphite_mute)),
        );
    }
    row.when_some(live_placeholder_chars, |v, n| {
        v.child(
            text(strings.received_chars_placeholder(n))
                .text_size(px(FONT_SIZE_MICRO))
                .text_color(p.graphite_mute),
        )
    })
}

mod trace;
use trace::*;

pub(crate) fn panel(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    inspector: Inspector,
    ws: String,
    live: Signal<crate::state::RuntimeSnapshot>,
) -> View {
    use crate::ui::{columns, controls::icon_button, theme::CARD_HEADER_HEIGHT};

    let zh = strings.locale.is_zh();
    let cols = columns::current();
    let wide = crate::ui::work_panel::width();
    let anchor = element_ref();
    let close = move || {
        wide.set(false);
        anchor.focus();
    };
    let details = signal(
        None::<(
            String,
            (
                Vec<QuietStepItem>,
                crate::rpc::conversation::trace_timing::TraceTiming,
            ),
        )>,
    );
    let bridge = use_context::<std::sync::Arc<crate::state::RuntimeBridge>>();
    let scope = ws.clone();
    let settled = computed(move || {
        let (id, turn) = inspector.selected.get()?;
        live.with(|s| {
            s.conversations
                .get(&scope)?
                .messages
                .iter()
                .find(|m| {
                    m.role == crate::rpc::ConversationRole::Assistant
                        && !m.streaming
                        && !m.id.starts_with("live:")
                        && (m.id == id || (turn.is_some() && m.turn_id == turn))
                })
                .map(|m| m.id.clone())
        })
    });
    let scope = ws.clone();
    effect(move || {
        if let Some(id) = settled.get()
            && let Some(b) = bridge.clone()
        {
            let workspace = scope.clone();
            let _job = spawn(async move {
                if let Some(rows) = b.process_steps(workspace, id.clone()).await {
                    let _ = details.try_set(Some((id, rows)));
                }
            });
        }
    });
    let data = computed(move || {
        let (id, turn) = inspector.selected.get()?;
        live.with(|s| {
            let c = s.conversations.get(&ws)?;
            let msg = c.messages.iter().find(|m| {
                m.id == id
                    || (turn.is_some()
                        && m.turn_id == turn
                        && m.role == crate::rpc::ConversationRole::Assistant)
            })?;
            let elapsed = msg.quiet_elapsed_label.clone().or_else(|| {
                msg.details
                    .duration
                    .or(msg.details.timing.total)
                    .map(|n| format_step_duration(Some(n)))
            });
            let mut steps = msg.quiet_steps.clone();
            let mut timing = msg.details.timing.clone();
            timing.total = timing.total.or(msg.details.duration);
            details.with(|d| {
                if let Some((key, (rows, clock))) = d
                    && key == &msg.id
                {
                    timing.update(clock);
                    for step in &mut steps {
                        if let Some(row) = rows.iter().find(|r| r.id == step.id) {
                            step.tool_name.clone_from(&row.tool_name);
                            step.trace.clone_from(&row.trace);
                            if !row.args_summary.is_empty() {
                                step.args_summary.clone_from(&row.args_summary)
                            }
                            if !row.result_summary.is_empty() {
                                step.result_summary.clone_from(&row.result_summary)
                            }
                        }
                    }
                }
            });
            let bot = s
                .bots
                .iter()
                .find(|b| b.workspace_id == ws)
                .map(|b| b.display_name().to_owned())
                .unwrap_or_default();
            let context = msg
                .details
                .context_used
                .zip(msg.details.context_size)
                .filter(|(_, n)| *n > 0)
                .map(|(used, total)| format!("{:.0}%", 100. * used as f64 / total as f64));
            for step in &mut steps {
                if let Some(t) = timing.tools.get(&step.id) {
                    step.duration_ms = t.duration.or(step.duration_ms)
                }
            }
            if !msg.streaming {
                for t in timing.tools.values_mut() {
                    t.running = false;
                }
            }
            Some(PanelData {
                timing,
                steps,
                running: msg.streaming,
                elapsed,
                bot,
                context,
            })
        })
    });
    crate::ui::surface_effects::inspector(theme)
        .style_with(move |s| {
            if wide.get() {
                s.flex_1().min_w_0().w_full()
            } else {
                s.w(px(cols.right()))
            }
        })
        .flex_shrink_0()
        .flex_col()
        .test_id("process-panel")
        .child(
            view()
                .test_id("process-header")
                .h(px(CARD_HEADER_HEIGHT))
                .px(px(16.))
                .flex_shrink_0()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    text(if zh { "过程记录" } else { "Process log" })
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(16.))
                        .text_color(move || theme.get().palette().graphite_base),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .when(inspector.back.get(), |v| {
                            v.child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(3.))
                                    .cursor_pointer()
                                    .label(if zh {
                                        "返回工作现场"
                                    } else {
                                        "Back to work panel"
                                    })
                                    .on_press(move || {
                                        wide.set(false);
                                        inspector.selected.set(None)
                                    })
                                    .child(dynamic(move || {
                                        peer_icon(
                                            PeerIconName::ChevronLeft,
                                            13.,
                                            theme.get().palette().graphite_soft,
                                        )
                                    }))
                                    .child(
                                        text(if zh {
                                            "返回工作现场"
                                        } else {
                                            "Back to work panel"
                                        })
                                        .text_color(move || theme.get().palette().graphite_soft)
                                        .text_size(px(FONT_SIZE_META)),
                                    ),
                            )
                        })
                        .child(dynamic(move || {
                            let full = wide.get();
                            let btn = icon_button(
                                theme,
                                if full {
                                    PeerIconName::PanelRight
                                } else {
                                    PeerIconName::Maximize
                                },
                                14.,
                                26.,
                                match (zh, full) {
                                    (true, true) => "关闭宽画布",
                                    (true, false) => "展开过程记录",
                                    (false, true) => "Close wide view",
                                    _ => "Expand process log",
                                },
                                || false,
                                move || if full { close() } else { wide.set(true) },
                            );
                            if !full {
                                return btn;
                            }
                            let focus = element_ref();
                            let _job = spawn(async move {
                                focus.focus();
                            });
                            btn.element_ref(&focus).focusable(true)
                        }))
                        .child(icon_button(
                            theme,
                            PeerIconName::Close,
                            14.,
                            26.,
                            if zh {
                                "关闭过程记录"
                            } else {
                                "Close process log"
                            },
                            || false,
                            move || {
                                inspector.open.set(false);
                                inspector.selected.set(None)
                            },
                        )),
                ),
        )
        .on_key_down(move |e: &KeyEvent| {
            if wide.get_untracked() && e.key.as_str() == "Escape" {
                close();
            }
        })
        .child(when(
            move || wide.get(),
            move || {
                nsh_core::element::on_key("escape", move |_| close());
                text(if zh {
                    "查看完整回复过程"
                } else {
                    "Full reply process"
                })
                .pl(px(16.))
                .text_color(move || theme.get().palette().graphite_soft)
            },
        ))
        .child(body(theme, strings, data, Some((wide, anchor))).p(px(10.)))
}
