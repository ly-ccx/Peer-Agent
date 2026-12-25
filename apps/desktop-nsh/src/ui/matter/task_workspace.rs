//! Main work area for the selected Matter run.
#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    element::{View, scroll},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{MatterDetailSnapshot, MatterRunItem},
    ui::{
        airspace::OverlayAirspaceCoordinator,
        controls::{icon_button, secondary_button, status_dot},
        i18n::{Locale, UiStrings},
        icons::{executor_brand_icon, peer_icon},
        theme::{FONT_STACK_MONO, FrostTheme, StatusTone},
        workbench::open_target::{OpenTargetSelection, open_target_split_button},
    },
};

/// Callbacks wired from `TaskWorkspaceView`.
#[derive(Clone)]
pub struct TaskWorkspaceCallbacks {
    pub bot_name: String,
    pub on_back_to_matter: Rc<dyn Fn()>,
    pub on_close_panel: Rc<dyn Fn()>,
    pub on_open_diff_in_workbench: Rc<dyn Fn(Option<String>)>,
    pub on_open_target: Option<Rc<dyn Fn(OpenTargetSelection)>>,
}

/// Renders `TaskWorkspaceView` for `run` in the main work area.
#[allow(clippy::too_many_arguments)]
pub fn task_workspace_card(
    theme: Signal<FrostTheme>,
    locale: Locale,
    detail: &MatterDetailSnapshot,
    run: &MatterRunItem,
    workspace_fallback_path: &str,
    airspace: OverlayAirspaceCoordinator,
    mut detail_callbacks: super::MatterDetailCallbacks,
    callbacks: TaskWorkspaceCallbacks,
) -> View {
    let strings = UiStrings::for_locale(locale);
    let p = theme.get().palette();

    let back_cb = Rc::clone(&callbacks.on_back_to_matter);
    let close_cb = Rc::clone(&callbacks.on_close_panel);
    let diff_cb = Rc::clone(&callbacks.on_open_diff_in_workbench);

    let target_dir = run
        .worktree_path
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| workspace_fallback_path.to_owned());
    let dark = theme.get().is_dark();

    use crate::state::{AppCommand, RuntimeBridge};
    use crate::ui::icons::PeerIconName as Icon;
    use std::sync::Arc;
    let b = use_context::<Arc<RuntimeBridge>>().unwrap_or_else(RuntimeBridge::global);
    let bot = callbacks.bot_name;
    let panel = crate::ui::columns::current();
    let width = panel.window.get() - panel.left();
    let narrow = super::fixture::suite("narrow-task-workspace");
    let session = signal(serde_json::Value::Null);
    let key = run.review_key(&detail.workspace_id);
    let frozen = run.clone();
    let identity = signal(super::worker_stream::identity(
        run,
        &key,
        &serde_json::Value::Null,
        strings,
    ));
    provide_context(super::worker_stream::WorkerLabel(identity));
    let stage_has_failure = run.is_failed()
        || run.state == "unknown"
        || run.host_status.as_deref() == Some("awaiting_outcome");
    let run_status_hint =
        if run.state == "unknown" || run.host_status.as_deref() == Some("awaiting_outcome") {
            "unknown"
        } else if run.host_status.as_deref() == Some("cancelled") {
            "cancelled"
        } else {
            run.state.as_str()
        };
    provide_context(super::worker_stream::RunStatus(run_status_hint.to_owned()));
    provide_context(super::worker_stream::StageHasFailure(stage_has_failure));
    effect(move || {
        identity.set(session.with(|s| super::worker_stream::identity(&frozen, &key, s, strings)))
    });
    let info = signal(
        super::fixture::suite("r36-subagent-done-orca-matter")
            || super::fixture::suite("task-workspace-main-stage")
            || super::fixture::suite("task-workspace-with-matter-drawer"),
    );
    let label = |s: String| {
        text(s)
            .truncate()
            .text_size(px(12.5))
            .text_color(p.graphite_base)
    };
    let active = run.is_active() && !detail.is_terminal();
    let host = super::timeline::Host::new(detail);
    let trace = crate::ui::conversation::quiet_rail::Inspector::new(signal(false));
    let messages = signal(Vec::<crate::rpc::ConversationMessage>::new());
    if super::fixture::suite("r36-subagent-running-trace-waterfall")
        || super::fixture::suite("r37-subagent-equal-height-three-cards")
        || super::fixture::suite("r38-subagent-model-effort-local-time")
    {
        trace.select("t2".into(), None, true);
    }
    let island = |right| crate::ui::surface_effects::header_island(theme.get(), right);
    let mut header = view()
        .h(px(56.))
        .flex_shrink_0()
        .px(px(16.))
        .flex_row()
        .items_center()
        .gap(px(5.))
        .child(
            island(false)
                .flex_1()
                .min_w_0()
                .max_w(px(510.))
                .child(
                    crate::ui::controls::peer_pressable(theme, bot.clone(), move || close_cb())
                        .test_id("task-workspace-back")
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .px(px(4.))
                        .py(px(2.))
                        .rounded(px(crate::ui::theme::RADIUS_SM))
                        .max_w(px(180.))
                        .min_w_0()
                        .child(peer_icon(Icon::ArrowLeft, 15., p.graphite_soft))
                        .child(super::worker_transcript::avatar(theme, &host, 18.))
                        .child(label(bot)),
                )
                .child(peer_icon(Icon::ChevronRight, 12., p.graphite_mute))
                .child(
                    crate::ui::controls::peer_pressable(theme, "返回任务书", move || {
                        back_cb()
                    })
                    .test_id("task-workspace-back-matter")
                    .flex_1()
                    .min_w_0()
                    .px(px(4.))
                    .py(px(2.))
                    .rounded(px(crate::ui::theme::RADIUS_SM))
                    .child(label(detail.display_heading())),
                ),
        )
        .justify_between();
    let (capsule_tone, capsule_label) = run_status_capsule(run, active);
    let matter_scope: std::sync::Arc<str> = format!("matter-run-{}", detail.matter_id).into();
    let run_shared_key: std::sync::Arc<str> = format!("run-capsule-{}", run.run_id).into();
    let capsule_transition =
        nsh_core::LayoutTransition::new(nsh_core::LayoutCurve::bezier(0.22, 1.0, 0.36, 1.0), 240.0);
    let mut tools = island(true).shared_scope(Some(matter_scope)).child(
        view()
            .test_id("task-workspace-run-capsule")
            .shared_bounds(Some(run_shared_key))
            .shared_transition(Some(capsule_transition))
            .flex_row()
            .items_center()
            .gap(px(6.))
            .rounded(px(crate::ui::theme::RADIUS_SHEET))
            .border_curve(crate::ui::theme::CURVE)
            .px(px(10.))
            .py(px(5.))
            .bg(p.control_hover)
            .child(status_dot(capsule_tone, 6., None, p))
            .child(executor_brand_icon(
                &run.executor_kind,
                run.manifest_id.as_deref(),
                15.,
                dark,
            ))
            .child(
                view()
                    .min_w_0()
                    .max_w(px((width * 0.3).clamp(90., 300.)))
                    .child(super::worker_transcript::identity_view(theme, identity)),
            )
            .child(
                view()
                    .flex_shrink_0()
                    .child(label(capsule_label.to_owned())),
            ),
    );
    tools = tools
        .child(icon_button(
            theme,
            Icon::ListPanel,
            16.,
            28.,
            "过程记录",
            move || trace.open.get(),
            move || {
                if trace.open.get_untracked() {
                    trace.open.set(false);
                    trace.selected.set(None);
                } else if let Some(m) = messages
                    .with_untracked(|r| r.iter().rev().find(|m| !m.quiet_steps.is_empty()).cloned())
                {
                    trace.select(m.id, m.turn_id, m.streaming);
                }
            },
        ))
        .child(icon_button(
            theme,
            Icon::PanelRight,
            16.,
            28.,
            "任务书详情",
            move || info.get() && !trace.open.get(),
            move || {
                if trace.open.get_untracked() {
                    trace.open.set(false);
                    trace.selected.set(None);
                    info.set(true);
                } else {
                    info.update(|v| *v = !*v)
                }
            },
        ));
    header = header.child(tools);
    let mut stage = view().flex_1().min_w_0().min_h_0().flex_col();
    // Sibling execution-thread switcher strip when a Matter has > 1 run (Item #735).
    let sibling_runs = detail.effective_worker_runs();
    if sibling_runs.len() > 1 {
        let mut bar = view()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .px(px(18.))
            .py(px(7.))
            .border_b(px(0.5))
            .border_color(p.hairline)
            .child(
                text(format!(
                    "#{} 执行线程 ({})",
                    detail.number,
                    sibling_runs.len()
                ))
                .text_size(px(11.))
                .whitespace_nowrap()
                .text_color(p.graphite_mute),
            );
        for w in &sibling_runs {
            let is_cur = w.run_id == run.run_id;
            let select = detail_callbacks.on_select_run.clone();
            let route = crate::rpc::matter::worker_route_key(
                &detail.workspace_id,
                &w.session_id,
                w.follow_up_epoch,
                &w.run_id,
            );
            let icon_view = match w.status.as_str() {
                "running" | "starting" | "working" | "verifying" | "stopping" => {
                    status_dot(StatusTone::Running, 6., None, p)
                }
                "awaiting_approval" => peer_icon(Icon::ShieldCheck, 11.5, p.state_warn),
                "waiting_agent" => status_dot(StatusTone::Running, 6., None, p),
                "completed" | "result_ready" | "accepted" | "done" | "succeeded" => {
                    peer_icon(Icon::Check, 11.5, p.state_success)
                }
                "failed" | "verification_failed" => peer_icon(Icon::Warning, 11.5, p.state_danger),
                "cancelled" | "canceled" | "superseded" | "stopped" => {
                    peer_icon(Icon::Stop, 10.5, p.graphite_mute)
                }
                _ => peer_icon(Icon::Clock, 11.5, p.graphite_mute),
            };
            let chip = crate::ui::controls::peer_pressable(theme, w.title.clone(), move || {
                select(route.clone())
            })
            .test_id(&format!("ws-sibling-switch-{}", w.run_id))
            .flex_shrink_0()
            .h(px(26.))
            .px(px(9.))
            .rounded(px(crate::ui::theme::RADIUS_CHIP))
            .bg(if is_cur {
                p.control_active
            } else if matches!(
                w.status.as_str(),
                "running" | "starting" | "working" | "verifying"
            ) {
                p.state_info_soft
            } else if w.status == "awaiting_approval" {
                p.state_warn_soft
            } else {
                p.control_fill
            })
            .flex_row()
            .items_center()
            .gap(px(5.))
            .child(icon_view)
            .child(
                text(w.title.clone())
                    .text_size(px(11.5))
                    .font_weight(if is_cur {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .whitespace_nowrap()
                    .text_color(if is_cur {
                        p.graphite_base
                    } else {
                        p.graphite_soft
                    }),
            )
            .child(executor_brand_icon(&w.runtime_id, None, 11.5, dark));
            bar = bar.child(chip);
        }
        stage = stage.child(
            scroll()
                .horizontal()
                .flex_shrink_0()
                .child(bar)
                .test_id("ws-sibling-switcher"),
        );
    }
    if let Some(path) = run
        .worktree_path
        .clone()
        .filter(|p| !p.is_empty() && *p != workspace_fallback_path)
    {
        let facts = detail
            .worktree_facts
            .as_ref()
            .filter(|f| f.worktree_path.as_ref() == Some(&path));
        let base_raw = facts
            .and_then(|f| f.base_ref.as_deref())
            .or(run.base_sha.as_deref())
            .unwrap_or("基线未确认");
        let branch = facts
            .and_then(|f| f.branch.as_deref())
            .unwrap_or("隔离工作区");
        let subbar_label = format_worktree_subbar(workspace_fallback_path, base_raw, branch);
        let expanded = signal(false);
        stage = stage.child(
            crate::ui::controls::peer_pressable(theme, "工作树详情", move || {
                expanded.update(|x| *x = !*x)
            })
            .px(px(16.))
            .py(px(4.))
            .rounded(px(crate::ui::theme::RADIUS_SM))
            .flex_col()
            .gap(px(4.))
            .child(
                view()
                    .flex_row()
                    .gap(px(8.))
                    .items_center()
                    .child(peer_icon(Icon::GitBranch, 14., p.graphite_soft))
                    .child(
                        view().flex_1().min_w_0().child(
                            text(subbar_label)
                                .font_family(FONT_STACK_MONO)
                                .text_size(px(11.))
                                .truncate()
                                .text_color(p.graphite_soft),
                        ),
                    )
                    .child(peer_icon(Icon::ChevronDown, 12., p.graphite_soft)),
            )
            .child(dynamic(move || {
                if expanded.get() {
                    view().child(
                        text(path.clone())
                            .text_size(px(11.))
                            .text_color(p.graphite_soft),
                    )
                } else {
                    view()
                }
            })),
        );
    }
    let ws = detail.workspace_id.clone();
    let mid = detail.matter_id.clone();
    let sid = run.session_id.clone();
    let epoch = run.follow_up_epoch;
    let plan_open = signal(false);
    stage = stage
        .child(crate::ui::conversation::approvals::pending(
            theme,
            strings,
            ws.clone(),
            Some(sid.clone()),
        ))
        .child(super::worker_stream::live(
            theme, strings, detail, run, session, trace, messages,
        ))
        .child(dynamic(move || {
            let s = session.get();
            let plan = &s["workingPlan"];
            if plan["epoch"] != epoch || !active {
                return view();
            }
            let mut v = crate::ui::controls::peer_pressable(theme, "工作计划", move || {
                plan_open.update(|v| *v = !*v)
            })
            .px(px(20.))
            .py(px(6.))
            .rounded(px(crate::ui::theme::RADIUS_SM))
            .gap(px(5.))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .child(peer_icon(Icon::ListPanel, 14., p.graphite_soft))
                    .child(
                        text(format!(
                            "工作计划  {} / {}  {}",
                            plan["completed"],
                            plan["total"],
                            plan["summary"].as_str().unwrap_or_default()
                        ))
                        .text_size(px(12.))
                        .text_color(p.graphite_soft),
                    ),
            );
            if plan_open.get() {
                let mut list = view().flex_col();
                for item in plan["steps"].as_array().into_iter().flatten() {
                    list = list.child(
                        text(item["title"].as_str().unwrap_or_default().to_owned())
                            .text_size(px(12.))
                            .text_color(p.graphite_base),
                    );
                }
                v = v.child(scroll().max_h(px(128.)).child(list));
            }
            v
        }));
    let mut bar = view()
        .w_full()
        .max_w(px(720.))
        .min_w_0()
        .flex_row()
        .items_center()
        .gap(px(8.));
    if active {
        if run.state == "stopping" {
            bar = bar.child(label("正在停止子 Agent".into()));
        }
    } else if detail.finalization_retryable {
        let retry_act = crate::ui::controls::PeerAsyncAction::new();
        bar = bar.child(crate::ui::controls::async_button(
            theme,
            crate::ui::controls::PeerButtonVariant::Secondary,
            retry_act,
            "重试收尾",
            Some(Icon::Refresh),
            move |_op_id| {
                b.send_worker_command(AppCommand::RetryMatterFinalization {
                    workspace_id: ws.clone(),
                    matter_id: mid.clone(),
                    operation_id: crate::ui::shell::next_op_id("reopen"),
                })
            },
        ));
    } else {
        let key = run.review_key(&ws);
        let operation = crate::ui::shell::next_op_id("verify");
        bar = bar.child(dynamic(move || {
            let Ok(session_view) = serde_json::from_value::<
                peer_contract::responses::WorkerSessionView,
            >(session.get()) else {
                return view();
            };
            let Some(params) = key
                .review_params(&session_view, &operation)
                .and_then(|p| serde_json::to_value(p).ok())
            else {
                return view();
            };
            let bridge = b.clone();
            let workspace_id = ws.clone();
            let matter_id = mid.clone();
            let verify_act = crate::ui::controls::PeerAsyncAction::new();
            crate::ui::controls::async_button(
                theme,
                crate::ui::controls::PeerButtonVariant::Secondary,
                verify_act,
                "重新核验",
                Some(Icon::Refresh),
                move |_op_id| {
                    bridge.send_worker_command(AppCommand::ReverifyMatterSession {
                        workspace_id: workspace_id.clone(),
                        matter_id: matter_id.clone(),
                        params: params.clone(),
                    });
                },
            )
        }));
        if !matches!(
            run.host_status.as_deref(),
            Some("awaiting_outcome" | "awaiting_approval")
        ) && run.state != "unknown"
            && !crate::state::failure::present(
                run.failure_code.as_deref().unwrap_or_default(),
                "",
                true,
                locale.is_zh(),
            )
            .unknown
            && detail.open_gate.is_none()
        {
            bar = bar.child(secondary_button(
                theme,
                strings.draft_rerun,
                Some(Icon::Repeat),
                super::matter_composer::draft_rerun(detail, Some(run), strings),
            ));
        }
    }
    if stage_has_failure {
        let code =
            if run.state == "unknown" || run.host_status.as_deref() == Some("awaiting_outcome") {
                "execution_outcome_unknown"
            } else {
                run.failure_code.as_deref().unwrap_or_default()
            };
        stage = stage.child(
            view()
                .w_full()
                .min_w_0()
                .items_center()
                .px(px(16.))
                .pb(px(8.))
                .child(crate::ui::composer::dock_column().child(
                    super::worker_transcript::failure_view(
                        theme,
                        strings,
                        code,
                        run.diagnostic_id.as_deref().unwrap_or_default(),
                    ),
                )),
        );
    }
    let mut footer = view().w_full().min_w_0().items_center().px(px(24.));
    let mut actions = Some(bar);
    if active {
        footer = footer.child(actions.take().unwrap());
    }
    stage = stage.child(footer).child(super::matter_composer::composer(
        theme,
        detail,
        Some((run, session)),
        None,
    ));
    let mut extras = view().flex_col().gap(px(6.)).px(px(12.));
    if let Some(actions) = actions {
        extras = extras.child(actions);
    }
    extras = extras
        .child(super::matter_composer::coordination(
            theme,
            detail,
            Some(run),
        ))
        .child(secondary_button(
            theme,
            strings.task_workspace_open_diff,
            Some(Icon::FileText),
            move || diff_cb(None),
        ))
        .child(open_target_split_button(
            theme,
            locale,
            strings,
            target_dir,
            true,
            airspace,
            callbacks.on_open_target.clone(),
        ));
    let more = signal(false);
    detail_callbacks.selected_run = Some(run.run_id.clone());
    detail_callbacks.on_selected_trace = Some(Rc::new(move || {
        if let Some(m) = messages.with_untracked(|rows| {
            rows.iter()
                .rev()
                .find(|m| !m.quiet_steps.is_empty())
                .cloned()
        }) {
            trace.select(m.id, m.turn_id, m.streaming);
        }
    }));
    detail_callbacks.on_back_to_overview = Rc::new(move || info.set(false));
    detail_callbacks.on_close_panel = callbacks.on_close_panel.clone();
    let side = view()
        .flex_shrink_0()
        .min_h_0()
        .flex_col()
        .bg(p.paper_base)
        .style_with(move |s| {
            if !info.get() || trace.open.get() {
                s.hidden()
            } else if width < 960. || narrow {
                s.absolute().right(px(0.)).top(px(0.)).bottom(px(0.))
            } else {
                s
            }
        })
        .child(view().flex_1().min_h_0().child(super::matter_detail_card(
            theme,
            locale,
            detail,
            airspace,
            detail_callbacks,
        )))
        .child(secondary_button(
            theme,
            "执行操作",
            Some(Icon::ChevronDown),
            move || more.update(|v| *v = !*v),
        ))
        .child(
            scroll()
                .max_h(px(190.))
                .child(extras)
                .style_with(move |s| if more.get() { s } else { s.hidden() }),
        );
    let center = view()
        .min_w_0()
        .min_h_0()
        .flex_1()
        .flex_col()
        .overflow_hidden()
        .bg(move || {
            if trace.open.get() {
                p.paper_raised
            } else {
                p.paper_base
            }
        })
        .child(header)
        .child(stage);
    let area = view()
        .test_id("task-workspace")
        .relative()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex_row()
        .child(center)
        .child(side)
        .child(dynamic(move || {
            if trace.open.get() {
                crate::ui::conversation::quiet_rail::worker_panel(theme, strings, trace, messages)
            } else {
                view()
            }
        }));
    if narrow {
        view()
            .test_id("task-workspace")
            .flex_1()
            .items_center()
            .child(view().w(px(426.)).h_full().child(area))
    } else {
        area
    }
}

/// Full-stage view for a standalone direct worker spawned without a Matter (Item #735).
/// Reuses `worker_stream::live` while omitting the Matter drawer and sibling switcher strip.
#[allow(clippy::too_many_arguments)]
pub fn standalone_worker_workspace_card(
    theme: Signal<FrostTheme>,
    locale: Locale,
    workspace_id: &str,
    session_id: &str,
    follow_up_epoch: u64,
    worker_conversation_id: Option<&str>,
    title: &str,
    runtime_id: &str,
    model_id: Option<&str>,
    status: &str,
    bot_name: String,
    on_back: Rc<dyn Fn()>,
) -> View {
    let strings = UiStrings::for_locale(locale);
    let p = theme.get().palette();
    let dark = theme.get().is_dark();
    let clean_title = peer_state_kernel::strip_title_status_suffix(title);
    let synthetic_detail = MatterDetailSnapshot {
        workspace_id: workspace_id.to_owned(),
        title: clean_title.clone(),
        ..Default::default()
    };
    let synthetic_run = MatterRunItem {
        run_id: session_id.to_owned(),
        session_id: session_id.to_owned(),
        follow_up_epoch,
        worker_conversation_id: worker_conversation_id.map(str::to_owned),
        role_label: clean_title.clone(),
        state: status.to_owned(),
        executor_kind: runtime_id.to_owned(),
        model: model_id.map(str::to_owned),
        ..Default::default()
    };
    let session = signal(serde_json::Value::Null);
    let key = synthetic_run.review_key(workspace_id);
    let identity = signal(super::worker_stream::identity(
        &synthetic_run,
        &key,
        &serde_json::Value::Null,
        strings,
    ));
    provide_context(super::worker_stream::WorkerLabel(identity));
    let stage_has_failure = synthetic_run.is_failed()
        || synthetic_run.state == "unknown"
        || synthetic_run.host_status.as_deref() == Some("awaiting_outcome");
    provide_context(super::worker_stream::RunStatus(synthetic_run.state.clone()));
    provide_context(super::worker_stream::StageHasFailure(stage_has_failure));
    let trace = crate::ui::conversation::quiet_rail::Inspector::new(signal(false));
    let messages = signal(Vec::<crate::rpc::ConversationMessage>::new());
    let (capsule_tone, capsule_label) =
        run_status_capsule(&synthetic_run, synthetic_run.is_active());
    let island = |right| crate::ui::surface_effects::header_island(theme.get(), right);
    let engine_label = peer_state_kernel::format_engine_label(runtime_id);
    let header = view()
        .h(px(56.))
        .flex_shrink_0()
        .px(px(16.))
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .child(
            island(false)
                .flex_1()
                .min_w_0()
                .max_w(px(520.))
                .child(
                    crate::ui::controls::peer_pressable(theme, bot_name.clone(), move || on_back())
                        .test_id("task-workspace-back")
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .px(px(4.))
                        .py(px(2.))
                        .rounded(px(crate::ui::theme::RADIUS_SM))
                        .child(peer_icon(
                            crate::ui::icons::PeerIconName::ArrowLeft,
                            15.,
                            p.graphite_soft,
                        ))
                        .child(
                            text(bot_name)
                                .text_size(px(12.5))
                                .text_color(p.graphite_base)
                                .truncate(),
                        ),
                )
                .child(peer_icon(
                    crate::ui::icons::PeerIconName::ChevronRight,
                    12.,
                    p.graphite_mute,
                ))
                .child(
                    view().flex_1().min_w_0().px(px(4.)).child(
                        text(clean_title)
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.graphite_base)
                            .truncate(),
                    ),
                ),
        )
        .child(
            island(true).child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(crate::ui::theme::RADIUS_SHEET))
                    .px(px(10.))
                    .py(px(5.))
                    .bg(p.control_hover)
                    .child(status_dot(capsule_tone, 6., None, p))
                    .child(executor_brand_icon(runtime_id, None, 14., dark))
                    .child(
                        text(
                            if let Some(model) = model_id.filter(|s| !s.trim().is_empty()) {
                                format!("{engine_label} · {model}")
                            } else {
                                engine_label.to_owned()
                            },
                        )
                        .text_size(px(11.5))
                        .text_color(p.graphite_base)
                        .whitespace_nowrap(),
                    )
                    .child(
                        text(format!("· {capsule_label}"))
                            .text_size(px(11.5))
                            .text_color(p.graphite_soft)
                            .whitespace_nowrap(),
                    ),
            ),
        );
    let stream = super::worker_stream::live(
        theme,
        strings,
        &synthetic_detail,
        &synthetic_run,
        session,
        trace,
        messages,
    );
    view()
        .test_id("task-workspace")
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex_col()
        .overflow_hidden()
        .bg(p.paper_base)
        .child(header)
        .child(
            view()
                .test_id("standalone-worker-body")
                .flex_1()
                .min_h_0()
                .flex_col()
                .child(stream),
        )
}

pub(crate) fn run_status_capsule(run: &MatterRunItem, active: bool) -> (StatusTone, &'static str) {
    if run.state == "stopping" {
        return (StatusTone::Running, "停止中");
    }
    if active || matches!(run.state.as_str(), "active" | "running") {
        return (StatusTone::Running, "执行中");
    }
    if run.state == "unknown" || run.host_status.as_deref() == Some("awaiting_outcome") {
        return (StatusTone::Warning, "待核对");
    }
    let normalized_outcome = match run.host_status.as_deref().or(Some(run.state.as_str())) {
        Some("completed" | "accepted" | "result_ready") => Some("completed"),
        other => other,
    };
    let outcome = peer_state_kernel::from_legacy_row(
        "paused",
        normalized_outcome,
        run.failure_code.as_deref(),
        0,
    );
    let mut agg = peer_state_kernel::MatterAggregate::new(&run.run_id, 0, "");
    agg.last_outcome = Some(outcome);
    let view = peer_state_kernel::project_matter_v2(&agg, peer_state_kernel::Locale::Zh);
    match view.primary_state {
        peer_state_kernel::MatterPrimaryState::Cancelled => (StatusTone::Idle, "已取消"),
        peer_state_kernel::MatterPrimaryState::Interrupted => (StatusTone::Warning, "执行中断"),
        peer_state_kernel::MatterPrimaryState::Failed => (StatusTone::Error, "执行异常"),
        peer_state_kernel::MatterPrimaryState::EffectUnknown => (StatusTone::Warning, "待核对"),
        peer_state_kernel::MatterPrimaryState::Completed
            if matches!(
                run.host_status.as_deref(),
                Some("completed" | "accepted" | "result_ready")
            ) || matches!(run.state.as_str(), "completed" | "settled" | "accepted") =>
        {
            (StatusTone::Success, "已完成")
        }
        _ if run.is_failed() => (StatusTone::Error, "执行异常"),
        _ if matches!(
            run.host_status.as_deref(),
            Some("completed" | "accepted" | "result_ready")
        ) || matches!(run.state.as_str(), "completed" | "settled" | "accepted") =>
        {
            (StatusTone::Success, "已完成")
        }
        _ => (StatusTone::Idle, "执行记录"),
    }
}

pub(crate) fn format_worktree_subbar(
    workspace_fallback_path: &str,
    base_raw: &str,
    branch: &str,
) -> String {
    let repo = workspace_fallback_path
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty());
    let base_display = if base_raw.len() == 40 && base_raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        &base_raw[..8]
    } else {
        base_raw
    };
    let head = match repo {
        Some(r) if !base_display.is_empty() => format!("{r} · {base_display}"),
        Some(r) => r.to_owned(),
        None => base_display.to_owned(),
    };
    if head.is_empty() {
        branch.to_owned()
    } else {
        format!("{head} / {branch}")
    }
}

#[test]
fn breadcrumb_ends_before_executor() {
    let source = include_str!("task_workspace.rs");
    let header = source
        .split_once("let mut header =")
        .unwrap()
        .1
        .split_once("header = header.child")
        .unwrap()
        .0;
    assert_eq!(header.matches("Icon::ChevronRight").count(), 1);
    assert!(
        !header
            .split_once("detail.display_heading()")
            .unwrap()
            .1
            .contains("ChevronRight")
    );
}

#[test]
fn r41_status_capsule_and_subbar_matrix() {
    let make_run =
        |state: &str, host_status: Option<&str>, failure_code: Option<&str>| MatterRunItem {
            state: state.to_owned(),
            host_status: host_status.map(str::to_owned),
            failure_code: failure_code.map(str::to_owned),
            ..Default::default()
        };
    assert_eq!(
        run_status_capsule(&make_run("stopping", None, None), true),
        (StatusTone::Running, "停止中")
    );
    assert_eq!(
        run_status_capsule(&make_run("active", None, None), true),
        (StatusTone::Running, "执行中")
    );
    assert_eq!(
        run_status_capsule(&make_run("unknown", None, None), false),
        (StatusTone::Warning, "待核对")
    );
    assert_eq!(
        run_status_capsule(&make_run("settled", Some("awaiting_outcome"), None), false),
        (StatusTone::Warning, "待核对")
    );
    assert_eq!(
        run_status_capsule(&make_run("settled", Some("cancelled"), None), false),
        (StatusTone::Idle, "已取消")
    );
    assert_eq!(
        run_status_capsule(
            &make_run("settled", Some("cancelled"), Some("user_cancelled")),
            false
        ),
        (StatusTone::Idle, "已取消")
    );
    for non_user in ["runtime_authority_changed", "lease_lost", "host_shutdown"] {
        assert_eq!(
            run_status_capsule(
                &make_run("settled", Some("cancelled"), Some(non_user)),
                false
            ),
            (StatusTone::Warning, "执行中断"),
            "non-user code {non_user} must project as interrupted, never cancelled"
        );
    }
    assert_eq!(
        run_status_capsule(&make_run("settled", Some("failed"), Some("boom")), false),
        (StatusTone::Error, "执行异常")
    );
    assert_eq!(
        run_status_capsule(&make_run("settled", Some("completed"), None), false),
        (StatusTone::Success, "已完成")
    );
    assert_eq!(
        run_status_capsule(&make_run("settled", Some("result_ready"), None), false),
        (StatusTone::Success, "已完成")
    );

    let full_sha = "9010cd823241f1abbd63ebf32cd3a42e2912070c";
    assert_eq!(
        format_worktree_subbar("", full_sha, "隔离工作区"),
        "9010cd82 / 隔离工作区"
    );
    assert_eq!(
        format_worktree_subbar("/foo/bar/", full_sha, "feat/r41"),
        "bar · 9010cd82 / feat/r41"
    );
    assert_eq!(
        format_worktree_subbar("/foo/bar", "main", "feat/r41"),
        "bar · main / feat/r41"
    );
    assert_eq!(
        format_worktree_subbar("", "main", "隔离工作区"),
        "main / 隔离工作区"
    );
}
