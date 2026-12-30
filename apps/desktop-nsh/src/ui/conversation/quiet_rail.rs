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
    match turn {
        StatusTone::Success
            if steps.iter().any(|s| {
                matches!(s.status, QuietStepStatus::Failed | QuietStepStatus::Warning)
            }) =>
        {
            StatusTone::Warning
        }
        _ => turn,
    }
}
fn message_tone(msg: &crate::rpc::ConversationMessage) -> StatusTone {
    use crate::rpc::DeliveryReceiptState as State;
    let turn = if msg.streaming || msg.delivery_state == State::Responding {
        StatusTone::Running
    } else if msg
        .cards
        .iter()
        .any(|c| matches!(c, crate::rpc::ConversationCard::Failure(_)))
        || matches!(
            msg.delivery_state,
            State::NeedsRecovery | State::Stopped | State::ModelUnavailable | State::Blocked
        )
    {
        StatusTone::Error
    } else if msg.delivery_state == State::Uncertain {
        StatusTone::Warning
    } else if msg.delivery_state == State::Replied
        && !msg.id.starts_with("live:")
        && (!msg.content.is_empty() || !msg.quiet_steps.is_empty())
    {
        StatusTone::Success
    } else {
        StatusTone::Idle
    };
    rail_tone(&msg.quiet_steps, turn)
}
#[test]
fn turn_status_owns_both_dots() {
    use StatusTone::*;
    let failed = vec![
        QuietStepItem {
            status: QuietStepStatus::Failed,
            ..Default::default()
        };
        3
    ];
    for (turn, expected) in [
        (Running, Running),
        (Success, Warning),
        (Error, Error),
        (Idle, Idle),
    ] {
        assert_eq!(rail_tone(&failed, turn), expected);
    }
    assert_eq!(rail_tone(&[], Success), Success);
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
        assert_eq!(rail_tone(&steps, StatusTone::Idle), StatusTone::Idle);
        if status == QuietStepStatus::Done {
            assert_eq!(rail_tone(&steps, StatusTone::Running), StatusTone::Running);
        }
    }
}

#[test]
fn r46_recheck_measured_duration() {
    assert_eq!(format_step_duration(None), "");
    assert_eq!(format_step_duration(Some(157_721)), "2m37.7s");
    assert_eq!(format_step_duration(Some(59_999)), "1m00.0s");
    assert_eq!(format_step_duration(Some(3_599_999)), "1h00m00.0s");
}

fn format_step_duration(ms: Option<u64>) -> String {
    ms.map(crate::ui::runtime_fields::format_elapsed_ms)
        .unwrap_or_default()
}

#[derive(Clone, Copy)]
pub(crate) struct Inspector {
    pub selected: Signal<Option<(String, Option<String>)>>,
    pub open: Signal<bool>,
    pub back: Signal<bool>,
    follow: Signal<bool>,
}
impl Inspector {
    pub fn new(open: Signal<bool>) -> Self {
        Self {
            selected: signal(None),
            open,
            back: signal(false),
            follow: signal(false),
        }
    }
    pub(crate) fn select(self, id: String, turn: Option<String>, follow: bool) {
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
        self.follow.set(follow);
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
    live_placeholder_chars: Option<usize>,
) -> View {
    let p = theme.get().palette();
    let steps = &msg.quiet_steps;
    let id = msg.id.clone();
    let turn_id = msg.turn_id.clone();
    let follow = msg.streaming;
    let base = summary(strings, steps);
    let head = strings.quiet_steps_summary(steps.len(), 0);
    let label = msg
        .details
        .timing
        .total
        .or(msg.details.duration)
        .map(|ms| format_step_duration(Some(ms)))
        .or_else(|| msg.quiet_elapsed_label.clone())
        .map_or_else(
            || base.clone(),
            |elapsed| base.replacen(&head, &format!("{head} · {elapsed}"), 1),
        );
    let tone = message_tone(msg);
    let mut row = view().w_full().flex_col();
    if !steps.is_empty()
        && let Some(inspector) = use_context::<Inspector>()
    {
        let clock = msg
            .details
            .timing
            .live_origin(follow)
            .map(crate::ui::runtime_fields::run_elapsed);
        let selected_id = id.clone();
        let id_press = id.clone();
        row = row.child(
            crate::ui::controls::peer_pressable(
                theme,
                format!("{} · {}", label, strings.view_process_trace),
                move || inspector.select(id_press.clone(), turn_id.clone(), follow),
            )
            .self_start()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .px(px(7.))
            .py(px(4.))
            .rounded(px(RADIUS_CHIP))
            .test_id(&format!("inspect-{id}"))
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
            .child(status_dot(tone, 6., None, p))
            .child(
                text(move || match clock {
                    Some(clock) => base.replacen(&head, &format!("{head} · {}", clock.get()), 1),
                    None => label.clone(),
                })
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
    let identity = computed(move || {
        live.with(|s| {
            s.conversations
                .get(&scope)
                .map(|c| c.logical_conversation_id.clone())
        })
    });
    let initial = identity.get_untracked();
    effect(move || {
        if identity.get() != initial {
            inspector.selected.set(None);
        }
    });
    let scope = ws.clone();
    let target = computed(move || {
        let key = inspector.selected.get()?;
        let follow = inspector.follow.get();
        live.with(|s| {
            let c = s.conversations.get(&scope)?;
            let m = resolve_turn(c, &key, follow)?;
            Some((m.id.clone(), m.turn_id.clone()))
        })
    });
    // Record the last resolved identity so completion of a followed turn
    // cannot fall back to the turn that originally opened the inspector.
    effect(move || {
        if inspector.follow.get()
            && let Some(next) = target.get()
            && inspector.selected.get_untracked().as_ref() != Some(&next)
        {
            inspector.selected.set(Some(next));
        }
    });
    let scope = ws.clone();
    let settled = computed(move || {
        let (id, turn) = target.get()?;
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
        let (id, turn) = target.get()?;
        live.with(|s| {
            let c = s.conversations.get(&ws)?;
            let msg = c.messages.iter().find(|m| {
                m.id == id && m.turn_id == turn && m.role == crate::rpc::ConversationRole::Assistant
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
                    if steps.is_empty() {
                        steps.clone_from(rows)
                    }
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
                tone: message_tone(msg),
                timing,
                steps,
                running: msg.streaming,
                elapsed,
                bot,
                context,
            })
        })
    });
    render_panel(theme, strings, inspector, data)
}

pub(crate) fn worker_panel(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    inspector: Inspector,
    messages: Signal<Vec<crate::rpc::ConversationMessage>>,
) -> View {
    let data = computed(move || {
        let (id, turn) = inspector.selected.get()?;
        messages.with(|rows| {
            let msg = rows
                .iter()
                .find(|m| m.id == id || (turn.is_some() && m.turn_id == turn))?;
            Some(PanelData {
                tone: message_tone(msg),
                timing: msg.details.timing.clone(),
                steps: msg.quiet_steps.clone(),
                running: msg.streaming,
                elapsed: msg.quiet_elapsed_label.clone(),
                bot: "子 Agent".into(),
                context: None,
            })
        })
    });
    render_panel(theme, strings, inspector, data)
}

fn render_panel(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    inspector: Inspector,
    data: Memo<Option<PanelData>>,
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
                                crate::ui::controls::PeerButton::ghost(
                                    theme,
                                    if zh {
                                        "返回工作现场"
                                    } else {
                                        "Back to work panel"
                                    },
                                )
                                .height(26.0)
                                .padding_x(6.0)
                                .icon_leading(PeerIconName::ChevronLeft, 13.0)
                                .on_press(move || {
                                    wide.set(false);
                                    inspector.selected.set(None)
                                })
                                .build(),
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
        .child(
            body(theme, strings, data, Some((wide, anchor)))
                .px(px(12.))
                .pb(px(10.)),
        )
}

fn resolve_turn<'a>(
    c: &'a crate::state::ConversationThreadState,
    key: &(String, Option<String>),
    follow: bool,
) -> Option<&'a crate::rpc::ConversationMessage> {
    let turn = if follow {
        c.live_turn.as_ref().map(|t| &t.turn_id).or(key.1.as_ref())
    } else {
        key.1.as_ref()
    };
    let mut rows = c
        .messages
        .iter()
        .rev()
        .filter(|m| m.role == crate::rpc::ConversationRole::Assistant);
    if let Some(id) = turn
        && let Some(row) = rows.clone().find(|m| m.turn_id.as_ref() == Some(id))
    {
        return Some(row);
    }
    // Some older activity rows have only a message id. Never treat another
    // turn's history as the missing live row or borrow a different clock.
    rows.find(|m| {
        m.id == key.0 && (turn.is_none() || (key.1.is_none() && m.turn_id.is_none() && m.streaming))
    })
}
#[cfg(test)]
pub(crate) fn trace_panel_data(steps: Vec<QuietStepItem>) -> trace::PanelData {
    trace::PanelData {
        tone: StatusTone::Success,
        timing: Default::default(),
        steps,
        running: false,
        elapsed: Some("12.4s".into()),
        bot: "助手".into(),
        context: None,
    }
}

#[cfg(test)]
pub(crate) fn trace_body_for_test(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    data: Memo<Option<trace::PanelData>>,
) -> View {
    trace::body(theme, strings, data, None)
}

#[cfg(test)]
mod transition_tests {
    use super::*;
    fn snapshot(n: usize, follow: bool) -> crate::rpc::ConversationMessage {
        let mut c = crate::state::ConversationThreadState::default();
        for (id, count, ms) in [("A", 4, 699300), ("B", n, 1200)] {
            let mut m = crate::rpc::ConversationMessage {
                role: crate::rpc::ConversationRole::Assistant,
                id: id.into(),
                turn_id: Some(id.into()),
                streaming: id == "B",
                ..Default::default()
            };
            m.details.timing.total = Some(ms);
            m.quiet_steps = (0..count)
                .map(|i| QuietStepItem {
                    id: format!("{id}-{i}"),
                    duration_ms: Some(ms / 10),
                    ..Default::default()
                })
                .collect();
            c.messages.push(m);
        }
        c.live_turn = Some(Default::default());
        c.live_turn.as_mut().unwrap().turn_id = "B".into();
        resolve_turn(&c, &("A".into(), Some("A".into())), follow)
            .unwrap()
            .clone()
    }
    #[test]
    fn follow_five() {
        let m = snapshot(5, true);
        assert!(m.streaming);
        assert_eq!(m.quiet_steps.len(), 5);
        assert_eq!(m.details.timing.total, Some(1200));
        assert_eq!(m.quiet_steps[4].id, "B-4");
    }
    #[test]
    fn pinned_four() {
        let m = snapshot(5, false);
        assert!(!m.streaming);
        assert_eq!(m.quiet_steps.len(), 4);
        assert_eq!(m.details.timing.total, Some(699300));
        assert_eq!(m.quiet_steps[0].duration_ms, Some(69930));
    }
    #[test]
    fn zero_steps_no_sheet() {
        let m = snapshot(0, true);
        assert!(!trace::show_steps(&m.quiet_steps));
        assert_eq!(m.details.timing.total, Some(1200));
    }
}
