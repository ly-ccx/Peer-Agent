//! One matter, one reading position. Only the reference column moves.
use super::{associations::*, timeline, *};
use crate::{
    rpc::MatterDetailSnapshot as Detail,
    ui::{
        airspace::OverlayAirspaceCoordinator,
        controls::{secondary_button, status_dot},
        i18n::Locale,
        icons::{PeerIconName as Icon, peer_icon},
        motion::Presence,
        native_menu::{self, Item},
        theme::StatusTone,
    },
};
use nsh_core::{
    element::{element_ref, scroll},
    geometry::px,
};
use std::{cell::RefCell, collections::HashMap, rc::Rc};
/// Callbacks wired from `MatterDetailView` to the parent shell & Core RPC bridge.
#[derive(Clone)]
pub struct MatterDetailCallbacks {
    pub selected_run: Option<String>,
    pub on_selected_trace: Option<Rc<dyn Fn()>>,
    pub on_back_to_overview: Rc<dyn Fn()>,
    pub on_close_panel: Rc<dyn Fn()>,
    pub on_open_in_window: Rc<dyn Fn(String)>,
    pub on_export_markdown: Rc<dyn Fn(String)>,
    pub on_select_run: Rc<dyn Fn(String)>,
    pub on_open_evidence_file: Rc<dyn Fn(String)>,
    pub on_load_more_events: Rc<dyn Fn()>,
    pub on_open_external_url: Rc<dyn Fn(String)>,
    pub on_expand_canvas: crate::ui::canvas::ExpandCanvas,
    pub focus: FocusCardCallbacks,
}

#[derive(Clone, Default)]
struct Positions(Rc<RefCell<HashMap<String, Reading>>>);
#[derive(Default, Clone)]
struct Reading {
    anchor: Option<(String, f32)>,
    drawer: bool,
    raw: bool,
}
pub(crate) fn provide_positions() {
    provide_context(Positions::default());
}
fn dual(expanded: bool, space: f32) -> bool {
    expanded && space >= 660.
}
fn gate_required(d: &Detail) -> bool {
    !d.is_terminal() && !d.closing_blockers.is_empty()
}
fn metadata(
    theme: Signal<FrostTheme>,
    d: &Detail,
    host: &timeline::Host,
    c: &MatterDetailCallbacks,
) -> View {
    let p = theme.get().palette();
    let row = |name: &'static str, content: View| {
        view()
            .flex_row()
            .gap(px(10.))
            .child(
                view()
                    .w(px(62.))
                    .child(text(name).text_size(px(12.)).text_color(p.graphite_soft)),
            )
            .child(view().flex_1().min_w_0().child(content))
    };
    let owner = || {
        text(host.name.clone())
            .text_size(px(12.))
            .text_color(p.graphite_base)
    };
    let close = c.on_close_panel.clone();
    let mut meta = view()
        .flex_col()
        .gap(px(7.))
        .px(px(10.))
        .py(px(9.))
        .rounded(px(crate::ui::theme::RADIUS_INSET))
        .bg(p.paper_sunken.opacity(0.55))
        .child(row(
            "负责人",
            view()
                .flex_row()
                .items_center()
                .gap(px(5.))
                .child(super::worker_transcript::avatar(theme, host, 17.))
                .child(owner()),
        ))
        .child(row(
            "所属对话",
            crate::ui::controls::peer_pressable(
                theme,
                format!("所属对话 {}", host.name),
                move || close(),
            )
            .self_start()
            .h(px(22.))
            .px(px(4.))
            .rounded(px(crate::ui::theme::RADIUS_CHIP))
            .flex_row()
            .items_center()
            .gap(px(4.))
            .child(owner())
            .child(peer_icon(Icon::ChevronRight, 12., p.graphite_soft)),
        ));
    if !d.done_means.is_empty() {
        meta = meta.child(row(
            "完成标准",
            view().max_h(px(54.)).overflow_hidden().child(
                text(d.done_means.join(" · "))
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .text_color(p.graphite_base),
            ),
        ));
    }
    meta
}
pub fn matter_detail_card(
    theme: Signal<FrostTheme>,
    locale: Locale,
    detail: &Detail,
    airspace: OverlayAirspaceCoordinator,
    callbacks: MatterDetailCallbacks,
) -> View {
    use crate::ui::conversation::markdown::{ChatSizes, provide_frost_text_view_theme};
    provide_context(ChatSizes(signal((12, 12))));
    provide_frost_text_view_theme(theme);
    let p = theme.get().palette();
    let strings = UiStrings::for_locale(locale);
    let columns = crate::ui::columns::current();
    let wide = crate::ui::work_panel::width();
    // Subscribe only to the 660pt split threshold crossing, never 1px drags.
    let split = computed(move || dual(wide.get(), columns.window.get() - columns.left()));
    let positions = use_context::<Positions>().unwrap_or_default();
    let key = matter_composer::key(detail, None);
    let prev = positions.0.borrow().get(&key).cloned().unwrap_or_default();
    let drawer = signal(prev.drawer);
    let raw = signal(prev.raw);
    let gate = signal(super::fixture::suite("matter-gate-and-polish") && gate_required(detail));
    let record = positions.clone();
    let id = key.clone();
    effect(move || {
        let mut map = record.0.borrow_mut();
        let entry = map.entry(id.clone()).or_default();
        entry.drawer = drawer.get();
        entry.raw = raw.get();
    });
    let host = timeline::Host::new(detail);
    let mut panel = crate::ui::surface_effects::inspector(theme)
        .test_id("matter-detail-panel")
        .flex_row()
        .style_with(move |s| {
            if wide.get() {
                s.w_full().min_w_0().flex_1()
            } else {
                s.w(px(columns.right())).flex_shrink_0()
            }
        });
    let mut right = view().flex_1().min_w_0().min_h_0().flex_col();
    let d = Rc::new(detail.clone());
    let cb = Rc::new(callbacks.clone());
    let spec_scroll = element_ref();
    let open_spec = move || {
        drawer.set(true);
        raw.set(true);
        if split.get_untracked() {
            crate::ui::frost_scrollbar::mark_programmatic(spec_scroll);
            spec_scroll.scroll_to_offset(px(0.), false);
        }
    };
    let close = callbacks.focus.on_accept_delivery.clone();
    let reopen = callbacks.focus.on_reopen.clone();
    let terminal = detail.is_terminal();
    let confirm = gate_required(detail);
    let finish = move || {
        if terminal {
            reopen()
        } else if confirm {
            gate.set(true)
        } else {
            close()
        }
    };
    let mut current = Item::new(
        detail
            .presentation
            .as_ref()
            .map_or("当前状态", |p| p.badge_label.pick(locale)),
        || {},
    );
    current.disabled = true;
    current.checked = true;
    let mut status_items = vec![current];
    if !terminal || detail.can_reopen {
        status_items.push(Item::new(
            if terminal {
                strings.matter_reopen
            } else {
                "标记已完成"
            },
            finish.clone(),
        ));
    }
    let mid = d.matter_id.clone();
    let win = callbacks.on_open_in_window.clone();
    let export = callbacks.on_export_markdown.clone();
    let mid2 = mid.clone();
    let reference = d.display_heading();
    let mut menu = vec![
        Item::new("查看完整 spec.md", open_spec),
        Item::new("复制任务书引用", move || {
            crate::ui::action_feedback::copy(
                crate::state::RuntimeBridge::global(),
                reference.clone(),
            )
        }),
        Item::new(strings.matter_open_in_window, move || win(mid.clone())),
        Item::new(strings.matter_export_md, move || export(mid2.clone())),
    ];
    if confirm {
        menu.push(Item::new(strings.matter_force_close, finish));
    }
    let mut revision = Item::new(format!("内部修订 v{}", d.revision), || {});
    revision.disabled = true;
    menu.push(revision);
    let back = callbacks.on_back_to_overview.clone();
    let bar = view()
        .h(px(32.))
        .flex_row()
        .items_center()
        .gap(px(4.))
        .child(
            crate::ui::controls::PeerButton::ghost(theme, strings.work_panel_title)
                .height(26.0)
                .padding_x(6.0)
                .icon_leading(Icon::ChevronLeft, 13.0)
                .on_press(move || back())
                .build()
                .test_id("matter-back"),
        )
        .child(view().flex_1())
        .child(crate::ui::work_panel::expand_button(theme, locale))
        .child(native_menu::overflow(
            theme,
            airspace,
            d.matter_id.clone(),
            strings.matter_more_actions,
            26.,
            menu,
        ));
    let (badge, tone) = if d.decision_syncing {
        ("同步中".to_owned(), StatusTone::Idle)
    } else {
        d.presentation
            .as_ref()
            .map(|pr| {
                (
                    pr.badge_label.pick(locale).to_owned(),
                    StatusTone::from(pr.tone),
                )
            })
            .unwrap_or_else(|| {
                let mut agg = peer_state_kernel::MatterAggregate::new(
                    &d.matter_id,
                    u64::from(d.number),
                    &d.title,
                );
                agg.matter_cancelled_by_user = d.status == "cancelled";
                if d.open_gate.is_some() && !agg.matter_cancelled_by_user {
                    agg.open_gate = Some(peer_state_kernel::DecisionGateState {
                        gate_id: String::new(),
                        version: 1,
                        summary: String::new(),
                    });
                } else if terminal && d.status != "cancelled" {
                    agg.last_outcome = Some(peer_state_kernel::RunOutcome::Completed {
                        has_report: !d.report_markdown.is_empty(),
                        worktree_digest: None,
                    });
                } else if matches!(d.status.as_str(), "in_progress" | "running") {
                    agg.active_run = Some(peer_state_kernel::ActiveRunState {
                        identity: peer_state_kernel::RunIdentity {
                            run_id: peer_state_kernel::RunId(d.matter_id.clone()),
                            turn_id: peer_state_kernel::TurnId(d.matter_id.clone()),
                            assistant_message_id: peer_state_kernel::MessageId(d.matter_id.clone()),
                        },
                        started_at_ms: 0,
                        last_heartbeat_ms: 0,
                        step_count: 0,
                        user_cancel_requested: false,
                        progress_digests: Default::default(),
                    });
                }
                let loc = if locale.is_zh() {
                    peer_state_kernel::Locale::Zh
                } else {
                    peer_state_kernel::Locale::En
                };
                let v2 = peer_state_kernel::project_matter_v2(&agg, loc);
                let tone = match v2.primary_state {
                    peer_state_kernel::MatterPrimaryState::Completed => StatusTone::Success,
                    peer_state_kernel::MatterPrimaryState::Running => StatusTone::Running,
                    peer_state_kernel::MatterPrimaryState::NeedsUser
                    | peer_state_kernel::MatterPrimaryState::EffectUnknown
                    | peer_state_kernel::MatterPrimaryState::Interrupted => StatusTone::Warning,
                    peer_state_kernel::MatterPrimaryState::Failed => StatusTone::Error,
                    peer_state_kernel::MatterPrimaryState::Pending
                    | peer_state_kernel::MatterPrimaryState::Cancelled => StatusTone::Idle,
                };
                (v2.badge, tone)
            })
    };
    let date = crate::local_time::instant(&d.created_at)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%-m月%-d日 %H:%M")
                .to_string()
        })
        .unwrap_or_default();
    let mut meta = view()
        .h(px(24.))
        .flex_row()
        .items_center()
        .gap(px(7.))
        .child(
            menu_button(airspace, "任务状态", status_items)
                .max_w(px(106.))
                .child(status_dot(tone, 7., None, p))
                .child(
                    text(badge)
                        .truncate()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.graphite_base),
                )
                .child(peer_icon(Icon::ChevronDown, 10., p.graphite_soft)),
        )
        .child(
            view().flex_1().min_w_0().child(
                text(date)
                    .text_size(px(11.))
                    .truncate()
                    .text_color(p.graphite_mute),
            ),
        );
    meta = meta.child(
        crate::ui::controls::peer_pressable(theme, "任务说明", move || {
            drawer.update(|v| *v = !*v)
        })
        .style_with(move |s| if split.get() { s.hidden() } else { s })
        .rounded(px(crate::ui::theme::RADIUS_INSET))
        .px(px(7.))
        .h(px(22.))
        .flex_shrink_0()
        .flex_row()
        .items_center()
        .gap(px(4.))
        .bg(move || {
            if drawer.get() {
                p.graphite_base
            } else {
                p.control_hover
            }
        })
        .child(
            text(summary_label(detail))
                .text_size(px(11.))
                .text_color(move || {
                    if drawer.get() {
                        p.paper_sheet
                    } else {
                        p.graphite_soft
                    }
                }),
        )
        .child(dynamic(move || {
            if drawer.get() {
                peer_icon(Icon::ChevronUp, 11., p.paper_sheet)
            } else {
                peer_icon(Icon::ChevronDown, 11., p.graphite_soft)
            }
        })),
    );
    let header = view()
        .px(px(14.))
        .pb(px(6.))
        .flex_col()
        .flex_shrink_0()
        .gap(px(2.))
        .child(bar)
        .child(
            text(d.display_heading())
                .text_size(px(14.5))
                .line_height(px(19.))
                .max_h(px(38.))
                .overflow_hidden()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.graphite_base),
        )
        .child(meta)
        .child(strip(theme, detail, airspace, &callbacks))
        .child(metadata(theme, detail, &host, &callbacks));
    right = right.child(header);
    {
        let data_split = d.clone();
        let cb_split = cb.clone();
        panel =
            panel.child(dynamic(move || {
                split.get().then(|| {
                    view()
                        .style_with(move |s| {
                            let space = columns.window.get() - columns.left();
                            s.w(px((space * 0.36).clamp(320., 360.)))
                        })
                        .flex_shrink_0()
                        .border_r(px(0.5))
                        .border_color(p.hairline)
                        .child(scroll().flex_1().element_ref(&spec_scroll).child(
                            spec(theme, strings, &data_split, raw, true, &cb_split).p(px(16.)),
                        ))
                })
            }));
    }
    {
        let presence = Presence::popover(move || !split.get() && drawer.get());
        let data = d.clone();
        let c = cb.clone();
        right = right.child(dynamic(move || {
            presence.mounted.get().then(|| {
                presence.bind(
                    view().px(px(14.)).py(px(6.)).flex_shrink_0().child(
                        scroll()
                            .max_h(px(282.))
                            .rounded(px(crate::ui::theme::RADIUS_CONTROL))
                            .bg(p.paper_raised)
                            .child(spec(theme, strings, &data, raw, false, &c).p(px(12.))),
                    ),
                )
            })
        }));
    }
    right = right.when(
        !detail.fenced_sessions.is_empty() || detail.cancel_settling,
        |v| {
            let zh = locale.is_zh();
            let check = if zh {
                "复核退出状态"
            } else {
                "Review exit status"
            };
            let sessions = detail.fenced_sessions.clone();
            let cb = callbacks.focus.on_review_exit.clone();
            let message = match (zh, detail.status == "cancelled" || detail.cancel_settling) {
                (true, true) => "已取消，执行退出待核。关联目录暂保持隔离保护。",
                (true, false) => "执行退出待核，关联目录暂保持隔离保护。",
                (false, true) => "Cancelled. Exit pending verification. The folder stays isolated.",
                _ => "Exit pending verification. The folder stays isolated.",
            };
            v.child(
                view()
                    .p(px(12.))
                    .gap(px(6.))
                    .child(
                        text(message)
                            .text_color(p.graphite_base)
                            .text_size(px(crate::ui::theme::FONT_SIZE_META)),
                    )
                    .when(!sessions.is_empty(), |v| {
                        v.child(secondary_button(
                            theme,
                            check,
                            Some(Icon::Refresh),
                            move || cb(sessions.clone()),
                        ))
                    }),
            )
        },
    );
    let (feed, nav) = timeline::feed(
        theme,
        locale,
        detail,
        &callbacks,
        &host,
        prev.anchor,
        move |anchor| {
            positions
                .0
                .borrow_mut()
                .entry(key.clone())
                .or_default()
                .anchor = anchor
        },
    );
    right = right.child(feed);
    if confirm {
        let presence = Presence::popover(move || gate.get());
        let force = callbacks.focus.on_request_force_close.clone();
        let reason = detail.closing_blockers[0].display_label(locale);
        let count = detail.closing_blockers.len();
        let reason = if count > 1 {
            format!("{reason}等 {count} 项")
        } else {
            reason
        };
        right = right.child(dynamic(move || {
            let reason = reason.clone();
            let force = force.clone();
            presence.mounted.get().then(|| {
                presence.bind(
                    view().px(px(14.)).flex_shrink_0().child(
                        view()
                            .rounded(px(crate::ui::theme::RADIUS_CONTROL))
                            .bg(p.state_warn_soft)
                            .p(px(7.))
                            .flex_row()
                            .gap(px(6.))
                            .items_center()
                            .child(
                                view().flex_1().min_w_0().child(
                                    text(reason.clone())
                                        .truncate()
                                        .text_size(px(11.5))
                                        .text_color(p.graphite_base),
                                ),
                            )
                            .child(action(theme, "再看看", move || gate.set(false)))
                            .child(action(theme, "确认强制结案", move || {
                                gate.set(false);
                                force(format!("用户确认强制结案，保留阻塞记录。{reason}"));
                            })),
                    ),
                )
            })
        }));
    }
    panel.child(right.child(matter_composer::composer(
        theme,
        detail,
        None,
        Some((host.name, nav)),
    )))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wide_needs_user_expansion_and_room() {
        assert!(!dual(false, 985.));
        assert!(dual(true, 985.));
        assert!(!dual(true, 550.));
    }
    #[test]
    fn terminal_and_clean_tasks_do_not_force() {
        let mut d = Detail::default();
        assert!(!gate_required(&d));
        d.closing_blockers
            .push(crate::rpc::MatterClosingBlocker::ActiveRuns);
        assert!(gate_required(&d));
        d.status = "done".into();
        assert!(!gate_required(&d));
    }
}
