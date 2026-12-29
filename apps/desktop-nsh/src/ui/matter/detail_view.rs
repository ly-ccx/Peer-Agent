//! One matter, one reading position. Only the reference column moves.
use super::{associations::*, timeline, *};
use crate::{
    rpc::MatterDetailSnapshot as Detail,
    ui::{
        airspace::OverlayAirspaceCoordinator,
        controls::status_dot,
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
    disclosure: Disclosure,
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
    let disclosure = signal(prev.disclosure);
    let drawer = computed(move || disclosure.get() == Disclosure::Spec);
    let raw = signal(prev.raw);
    let gate = signal(super::fixture::suite("matter-gate-and-polish") && gate_required(detail));
    let record = positions.clone();
    let id = key.clone();
    effect(move || {
        let mut map = record.0.borrow_mut();
        let entry = map.entry(id.clone()).or_default();
        entry.disclosure = disclosure.get();
        entry.raw = raw.get();
    });
    let host = timeline::Host::new(detail);
    let panel = crate::ui::surface_effects::inspector(theme)
        .test_id("matter-detail-panel")
        .flex_col()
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
        disclosure.set(Disclosure::Spec);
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
        .test_id("matter-detail-topbar")
        .h(px(crate::ui::theme::CARD_HEADER_HEIGHT))
        .px(px(14.))
        .flex_shrink_0()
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
            disclosure.update(|v| v.toggle(Disclosure::Spec))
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
        .pb(px(8.))
        .flex_col()
        .flex_shrink_0()
        .gap(px(4.))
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
        .child(strip(
            theme, detail, airspace, &callbacks, &host, disclosure,
        ));
    right = right.child(header);
    let data_split = d.clone();
    let cb_split = cb.clone();
    let left_spec_pane = dynamic(move || {
        split.get().then(|| {
            crate::ui::surface_effects::sheet(theme)
                .test_id("matter-detail-spec-sheet")
                .style_with(move |s| {
                    let space = columns.window.get() - columns.left();
                    s.w(px((space * 0.36).clamp(320., 380.)))
                })
                .h_full()
                .flex_shrink_0()
                .child(
                    scroll()
                        .flex_1()
                        .element_ref(&spec_scroll)
                        .child(spec(theme, strings, &data_split, raw, true, &cb_split).p(px(16.))),
                )
        })
    });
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
    if detail
        .presentation
        .as_ref()
        .is_some_and(|p| p.phase == crate::rpc::MatterPresentationPhase::EffectUnknown)
    {
        let zh = locale.is_zh();
        let summary = match (&detail.worktree_facts, zh) {
            (Some(w), true) => format!(
                "隔离目录有 {} 个提交、{} 项未提交改动。核对后交由主 Bot 继续，不会自动合并。",
                w.ahead_commits,
                w.total_dirty()
            ),
            (Some(w), false) => format!(
                "{} commits and {} pending changes. Return to the bot for review without merging.",
                w.ahead_commits,
                w.total_dirty()
            ),
            (None, true) => "未收到完整的执行回执。核对后交由主 Bot 继续，已有改动会保留。".into(),
            (None, false) => {
                "Execution was not confirmed. Existing changes will be preserved for review.".into()
            }
        };
        right = right
            .child(
                text(summary)
                    .text_size(px(crate::ui::theme::FONT_SIZE_META))
                    .text_color(p.graphite_base),
            )
            .child(super::reconcile::button(theme, detail.matter_id.clone()));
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
                        let review_action = crate::ui::controls::PeerAsyncAction::new();
                        let seen = signal(0u64);
                        if let Some(fields) =
                            use_context::<crate::ui::runtime_fields::RuntimeFields>()
                        {
                            let ra = review_action.clone();
                            effect(move || {
                                let notice = fields.live.with(|s| s.checkout_review_notice.clone());
                                if let Some((seq, msg, is_err)) = notice
                                    && let Some(op_id) = ra.state.with_untracked(|st| st.op_id())
                                    && seq > seen.get_untracked()
                                {
                                    seen.set(seq);
                                    if is_err {
                                        ra.settle_error(op_id, msg, true, false);
                                    } else {
                                        ra.settle_success(op_id, Some(msg));
                                    }
                                }
                            });
                        }
                        v.child(
                            crate::ui::controls::async_button(
                                theme,
                                crate::ui::controls::PeerButtonVariant::Secondary,
                                review_action,
                                check,
                                Some(Icon::Refresh),
                                move |_op| cb(sessions.clone()),
                            )
                            .test_id("matter-review-exit-btn"),
                        )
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
    let body = view()
        .flex_1()
        .min_h_0()
        .flex_row()
        .style_with(move |s| {
            if split.get() {
                s.gap(px(12.)).px(px(14.)).pb(px(12.))
            } else {
                s
            }
        })
        .child(left_spec_pane)
        .child(right.child(matter_composer::composer(
            theme,
            detail,
            None,
            Some((host.name, nav)),
        )));
    panel.child(bar).child(body)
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

    #[test]
    fn matter_header_keeps_48pt_topbar_and_one_row_with_long_criteria() {
        let mut detail = Detail {
            workspace_id: "ws-1".into(),
            matter_id: "m-76".into(),
            number: 76,
            title: "查清设置入口比同排控件偏高的原因".into(),
            goal: "定位底栏设置按钮错位根因。".into(),
            status: "awaiting_outcome".into(),
            spec_markdown: "deliveryContract: \"research_report\"\nWrite report.md in clear, concise Markdown. commit_task_changes.\n\n# 查清设置入口比同排控件偏高的原因\n\n定位底栏设置按钮错位根因。\n\n具体检查项：\n- 检查 button.rs".into(),
            ..Default::default()
        };
        detail.worker_runs = vec![peer_contract::responses::WorkerThreadSummary {
            run_id: "r1".into(),
            session_id: "s1".into(),
            title: "排查偏移".into(),
            status: "awaiting_outcome".into(),
            runtime_id: "codex".into(),
            is_active: false,
            ..Default::default()
        }];
        let cleaned = peer_state_kernel::sanitize_spec_markdown_for_display(
            &detail.spec_markdown,
            &detail.title,
            &detail.goal,
        );
        assert!(!cleaned.contains("deliveryContract"));
        assert!(!cleaned.contains("Write report.md"));

        detail.done_means = vec!["检查长完成标准并核对两种主题下的布局。".repeat(12)];
        detail.criterion_status = vec!["met".into()];
        detail.evidence_refs = (1..=5).map(|i| format!("report-{i}.md")).collect();
        let run_case = |expanded: bool, width: u16| {
            #[derive(Clone)]
            struct Ctx {
                width: u16,
                expanded: bool,
                det: Detail,
            }
            static CASE: std::sync::Mutex<Option<Ctx>> = std::sync::Mutex::new(None);
            *CASE.lock().unwrap() = Some(Ctx {
                width,
                expanded,
                det: detail.clone(),
            });
            #[component]
            fn Harness() -> impl IntoElement {
                let ctx = CASE.lock().unwrap().clone().unwrap();
                let theme = signal(FrostTheme::Paper);
                let cols = crate::ui::columns::Columns::new(signal(Some([248, ctx.width])));
                provide_context(cols);
                provide_positions();
                let air = OverlayAirspaceCoordinator::new();
                provide_context(crate::ui::work_panel::PanelWidth(signal(ctx.expanded)));
                let cb = MatterDetailCallbacks {
                    selected_run: None,
                    on_selected_trace: None,
                    on_back_to_overview: Rc::new(|| {}),
                    on_close_panel: Rc::new(|| {}),
                    on_open_in_window: Rc::new(|_| {}),
                    on_export_markdown: Rc::new(|_| {}),
                    on_select_run: Rc::new(|_| {}),
                    on_open_evidence_file: Rc::new(|_| {}),
                    on_load_more_events: Rc::new(|| {}),
                    on_open_external_url: Rc::new(|_| {}),
                    on_expand_canvas: Some(Rc::new(|_| {})),
                    focus: FocusCardCallbacks {
                        on_answer_decision: Rc::new(|_, _, _, _, _| {}),
                        on_draft_rerun: Rc::new(|| {}),
                        on_accept_delivery: Rc::new(|| {}),
                        on_merge_worktree: Rc::new(|| {}),
                        on_resolve_conflicts: Rc::new(|| {}),
                        on_open_diff: Rc::new(|_| {}),
                        on_stop_run: Rc::new(|_| {}),
                        on_retry_finalization: Rc::new(|| {}),
                        on_review_exit: Rc::new(|_| {}),
                        on_request_force_close: Rc::new(|_| {}),
                        on_reopen: Rc::new(|| {}),
                    },
                };
                view().w(px(1280.0)).h(px(860.0)).child(matter_detail_card(
                    theme,
                    Locale::ZhCn,
                    &ctx.det,
                    air,
                    cb,
                ))
            }
            let root = nsh_testing::windowed_root::<Harness>();
            let mut cfg = nsh_engine::EngineConfig::new(root);
            cfg.viewport = nsh_core::geometry::size(px(1280.0), px(860.0));
            let mut app = nsh_testing::Headless::start(cfg).unwrap();
            app.wait(std::time::Duration::from_millis(50)).unwrap();
            let bar = app
                .screen()
                .layout_nodes()
                .into_iter()
                .find(|n| n.test_id.as_deref() == Some("matter-detail-topbar"))
                .expect("matter-detail-topbar must be mounted");
            assert!(
                (bar.bounds.size.height.0 - crate::ui::theme::CARD_HEADER_HEIGHT).abs() <= 1.0,
                "expected 48pt topbar (expanded={expanded}), got {}",
                bar.bounds.size.height.0
            );
            let bounds = |app: &nsh_testing::Headless, id: &str| {
                app.screen()
                    .layout_nodes()
                    .into_iter()
                    .find(|n| n.test_id.as_deref() == Some(id))
                    .unwrap_or_else(|| panic!("missing {id}"))
                    .bounds
            };
            let strip = bounds(&app, "matter-association-strip");
            assert!(
                strip.size.height.0 <= 29. && strip.size.height.0 >= 26.,
                "{strip:?}"
            );
            let mut end = strip.origin.x.0;
            for id in ["matter-threads-toggle", "matter-links-menu", "matter-owner"] {
                let button = bounds(&app, id);
                assert!(
                    button.origin.x.0 >= end - 1.
                        && button.size.width.0 >= 44.
                        && (button.origin.y.0 - strip.origin.y.0).abs() <= 3.,
                    "{id} {button:?} outside {strip:?}"
                );
                end = button.origin.x.0 + button.size.width.0;
            }
            assert!(end <= strip.origin.x.0 + strip.size.width.0 + 1.);
            assert!(app.shows("执行线程 1") && app.shows("关联链接 5"));
            if !expanded {
                assert!(app.shows("任务说明与验收 1/1"));
                assert!(
                    !app.shows("完成标准")
                        && !app.screen().matches("id:worker-capsule-grid").unwrap()
                        && !app.shows(&detail.done_means[0])
                );
                app.press("label:任务说明").unwrap();
                app.wait_for("完成标准").unwrap();
                let count = app
                    .screen()
                    .layout_nodes()
                    .iter()
                    .filter(|n| {
                        n.text
                            .as_ref()
                            .is_some_and(|t| t.text.text == detail.done_means[0])
                    })
                    .count();
                assert_eq!(count, 1);
                app.press("id:matter-threads-toggle").unwrap();
                app.wait_for("id:worker-capsule-grid").unwrap();
                app.wait_for_gone("完成标准", std::time::Duration::from_secs(1))
                    .unwrap();
                app.press("id:matter-threads-toggle").unwrap();
                app.wait_for_gone("id:worker-capsule-grid", std::time::Duration::from_secs(1))
                    .unwrap();
                assert_eq!(bounds(&app, "matter-association-strip").size, strip.size);
            } else {
                assert!(
                    app.screen().matches("id:matter-detail-spec-sheet").unwrap()
                        && app.shows("完成标准")
                );
            }
        };
        run_case(false, 300);
        run_case(false, 420);
        run_case(true, 420);
    }
}
