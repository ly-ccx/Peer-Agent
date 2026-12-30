//! Main work area for the selected Matter run.
#![forbid(unsafe_code)]

pub(super) mod live_status;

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
        composer::aligned_with_dock,
        controls::{icon_button, secondary_button, status_dot},
        i18n::{Locale, UiStrings},
        icons::{executor_brand_icon, peer_icon},
        surface_effects::header_action,
        theme::{FONT_STACK_MONO, FrostTheme, StatusTone},
        workbench::open_target::{OpenTargetSelection, open_target_split_button},
    },
};

// Navigation spans the available pane. Only the transcript and editor
// share the narrower reading column.
fn worker_header() -> View {
    view()
        .test_id("worker-header")
        .w_full()
        .min_w_0()
        .h(px(crate::ui::theme::CARD_HEADER_HEIGHT))
        .px(px(16.))
        .flex_shrink_0()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.))
}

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
    #[cfg(test)]
    if let Some(probe) = use_context::<super::WorkerMountProbe>() {
        probe
            .task_workspace_root_mounts
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    let live_detail_sig = use_context::<super::MatterDetailSignal>().and_then(|s| s.0);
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
    // The mounted workspace already excludes any open shell columns and splitters.
    let width = signal(0_f32);
    let narrow = super::fixture::suite("narrow-task-workspace");
    let session = signal(serde_json::Value::Null);
    let key = run.review_key(&detail.workspace_id);
    let frozen = run.clone();
    let (title, transcript) =
        super::worker_stream::identity_labels(run, &key, &serde_json::Value::Null, strings);
    let header_identity = signal(title);
    let identity = signal(transcript);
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
        let (title, transcript) =
            session.with(|s| super::worker_stream::identity_labels(&frozen, &key, s, strings));
        header_identity.set(title);
        identity.set(transcript);
    });
    let info = signal(
        super::fixture::suite("r36-subagent-done-orca-matter")
            || super::fixture::suite("task-workspace-main-stage")
            || super::fixture::suite("task-workspace-with-matter-drawer"),
    );
    let label = move |s: String| {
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
    let mut header = worker_header().child(
        island(false)
            .test_id("worker-header-left")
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
                    .map(header_action)
                    .max_w(px(180.))
                    .min_w_0()
                    .child(peer_icon(Icon::ArrowLeft, 15., p.graphite_soft))
                    .child(super::worker_transcript::avatar(theme, &host, 18.))
                    .child(label(bot)),
            )
            .child(peer_icon(Icon::ChevronRight, 12., p.graphite_mute))
            .child(
                crate::ui::controls::peer_pressable(theme, "返回任务书", move || back_cb())
                    .test_id("task-workspace-back-matter")
                    .flex_1()
                    .min_w_0()
                    .px(px(4.))
                    .py(px(2.))
                    .map(header_action)
                    .child(label(detail.display_heading())),
            ),
    );
    let live = live_status::observe(detail, run, session, live_detail_sig);
    let live_capsule = computed(move || live.get().capsule);
    let matter_scope: std::sync::Arc<str> = format!("matter-run-{}", detail.matter_id).into();
    let run_shared_key: std::sync::Arc<str> = format!("run-capsule-{}", run.run_id).into();
    let capsule_transition =
        nsh_core::LayoutTransition::new(nsh_core::LayoutCurve::bezier(0.22, 1.0, 0.36, 1.0), 240.0);
    let mut tools = island(true)
        .test_id("worker-header-right")
        .max_w(percentage(0.65))
        .shared_scope(Some(matter_scope))
        .child(
            view()
                .min_w_0()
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
                .child(dynamic(move || {
                    let (tone, _) = live_capsule.get();
                    status_dot(tone, 6., None, theme.get().palette())
                }))
                .child(executor_brand_icon(
                    &run.executor_kind,
                    run.manifest_id.as_deref(),
                    15.,
                    dark,
                ))
                .child(view().min_w_0().flex_shrink(1.).child(
                    super::worker_transcript::identity_view(theme, header_identity),
                ))
                .child(
                    view().flex_shrink_0().child(
                        text(move || live_capsule.get().1)
                            .truncate()
                            .text_size(px(12.5))
                            .text_color(p.graphite_base),
                    ),
                ),
        );
    tools = tools
        .child(header_action(icon_button(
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
        )))
        .child(header_action(icon_button(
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
        )));
    header = header.child(tools);
    let mut stage = view().flex_1().min_w_0().min_h_0().flex_col();
    // Sibling execution-thread switcher strip when a Matter has > 1 run (Item #735).
    let sibling_runs = detail.effective_worker_runs();
    if sibling_runs.len() > 1 {
        let mut bar = view()
            .flex_row()
            .items_center()
            .gap(px(6.))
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
            let is_cur = w.run_id == run.run_id
                && w.session_id == run.session_id
                && w.follow_up_epoch == run.follow_up_epoch;
            let select = detail_callbacks.on_select_run.clone();
            let route = crate::rpc::matter::worker_route_key(
                &detail.workspace_id,
                &w.session_id,
                w.follow_up_epoch,
                &w.run_id,
            );
            let initial_status = w.status.clone();
            let icon_view = dynamic(move || {
                let phase = if is_cur {
                    live.get().stop_outcome.unwrap_or(initial_status.as_str())
                } else {
                    initial_status.as_str()
                };
                match phase {
                    "running" | "starting" | "working" | "verifying" | "stopping" => {
                        status_dot(StatusTone::Running, 6., None, p)
                    }
                    "awaiting_approval" => peer_icon(Icon::ShieldCheck, 11.5, p.state_warn),
                    "waiting_agent" => status_dot(StatusTone::Running, 6., None, p),
                    "completed" | "result_ready" | "accepted" | "done" | "succeeded" => {
                        peer_icon(Icon::Check, 11.5, p.state_success)
                    }
                    "failed" | "verification_failed" => {
                        peer_icon(Icon::Warning, 11.5, p.state_danger)
                    }
                    "cancelled" | "canceled" | "superseded" | "stopped" => {
                        peer_icon(Icon::Stop, 10.5, p.graphite_mute)
                    }
                    "interrupted" => peer_icon(Icon::Warning, 11.5, p.state_warn),
                    _ => peer_icon(Icon::Clock, 11.5, p.graphite_mute),
                }
            });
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
        stage = stage.child(aligned_with_dock(
            scroll()
                .horizontal()
                .w_full()
                .flex_shrink_0()
                .child(bar)
                .test_id("ws-sibling-switcher"),
        ));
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
        stage = stage.child(aligned_with_dock(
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
        ));
    }
    let ws = detail.workspace_id.clone();
    let mid = detail.matter_id.clone();
    let sid = run.session_id.clone();
    let epoch = run.follow_up_epoch;
    let plan_open = signal(false);
    stage = stage
        .child(aligned_with_dock(
            crate::ui::conversation::approvals::pending(
                theme,
                strings,
                ws.clone(),
                Some(sid.clone()),
            ),
        ))
        .child(super::worker_stream::live(
            theme, strings, detail, run, session, trace, messages,
        ))
        .child(dynamic(move || {
            let s = session.get();
            let plan = &s["workingPlan"];
            if plan["epoch"] != epoch || !live.get().is_active() {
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
            aligned_with_dock(v)
        }));
    let mut bar = view()
        .w_full()
        .min_w_0()
        .flex_row()
        .items_center()
        .gap(px(8.));
    if active {
        bar = bar.child(dynamic(move || {
            live.get()
                .stopping
                .then(|| label("正在停止子 Agent".into()))
        }));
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
    if !stage_has_failure {
        let zh = locale.is_zh();
        stage = stage.child(dynamic(move || {
            live.get().interrupted.then(|| {
                aligned_with_dock(
                    text(if zh {
                        "本轮执行已中断，请核对已有输出和过程记录。"
                    } else {
                        "This run was interrupted. Check its output and activity log."
                    })
                    .test_id("worker-interrupted-note")
                    .text_size(px(12.))
                    .text_color(p.graphite_soft),
                )
                .pb(px(8.))
            })
        }));
    }
    if stage_has_failure {
        let code =
            if run.state == "unknown" || run.host_status.as_deref() == Some("awaiting_outcome") {
                "execution_outcome_unknown"
            } else {
                run.failure_code.as_deref().unwrap_or_default()
            };
        stage = stage.child(
            aligned_with_dock(super::worker_transcript::failure_view(
                theme,
                strings,
                code,
                run.diagnostic_id.as_deref().unwrap_or_default(),
            ))
            .pb(px(8.)),
        );
    }
    let mut actions = Some(bar);
    if active {
        stage = stage.child(aligned_with_dock(actions.take().unwrap()));
    }
    stage = stage.child(super::matter_composer::composer(
        theme,
        detail,
        Some((run, session, live)),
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
    let side_detail_fallback = detail.clone();
    let side = view()
        .flex_shrink_0()
        .min_h_0()
        .flex_col()
        .bg(p.paper_base)
        .style_with(move |s| {
            if !info.get() || trace.open.get() {
                s.hidden()
            } else if width.get() < 960. || narrow {
                s.absolute().right(px(0.)).top(px(0.)).bottom(px(0.))
            } else {
                s
            }
        })
        .child(view().flex_1().min_h_0().child(dynamic(move || {
            if !info.get() || trace.open.get() {
                return view();
            }
            let current_detail = live_detail_sig
                .and_then(|s| s.get())
                .unwrap_or_else(|| side_detail_fallback.clone());
            super::matter_detail_card(
                theme,
                locale,
                &current_detail,
                airspace,
                detail_callbacks.clone(),
            )
        })))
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
        .on_layout(move |b: &nsh_core::Bounds<nsh_core::Points>| {
            if width.get_untracked() != b.size.width.0 {
                width.set(b.size.width.0);
            }
        })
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
    let frozen = synthetic_run.clone();
    let identity = signal(
        super::worker_stream::identity_labels(&frozen, &key, &serde_json::Value::Null, strings).1,
    );
    effect(move || {
        identity.set(
            session.with(|s| super::worker_stream::identity_labels(&frozen, &key, s, strings).1),
        )
    });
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
    let header = worker_header()
        .child(
            island(false)
                .test_id("worker-header-left")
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
                        .map(header_action)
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
                    view()
                        .flex_1()
                        .min_w_0()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .px(px(4.))
                        .child(
                            text(clean_title)
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.graphite_base)
                                .truncate(),
                        )
                        .child(
                            view()
                                .px(px(7.))
                                .py(px(2.))
                                .rounded(px(crate::ui::theme::RADIUS_PILL))
                                .bg(p.control_fill)
                                .flex_shrink_0()
                                .child(
                                    text(if locale.is_zh() {
                                        "独立子线程"
                                    } else {
                                        "Standalone worker"
                                    })
                                    .text_size(px(10.5))
                                    .text_color(p.graphite_mute)
                                    .whitespace_nowrap(),
                                ),
                        ),
                ),
        )
        .child(
            island(true)
                .test_id("worker-header-right")
                .max_w(percentage(0.5))
                .min_w_0()
                .child(
                    view()
                        .min_w_0()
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
                            .min_w_0()
                            .truncate(),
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
    let composer = super::matter_composer::standalone_worker_composer(
        theme,
        locale,
        workspace_id.to_owned(),
        session_id.to_owned(),
        follow_up_epoch,
        runtime_id,
        session,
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
                .child(stream)
                .child(composer),
        )
}

pub(crate) fn run_status_capsule(run: &MatterRunItem, active: bool) -> (StatusTone, &'static str) {
    if active && run.is_stopping() {
        return (StatusTone::Running, "停止中");
    }
    if active {
        return (StatusTone::Running, "执行中");
    }
    if run.state == "unknown" || run.host_status.as_deref() == Some("awaiting_outcome") {
        return (StatusTone::Warning, "待核对");
    }
    let outcome_hint = run
        .stop_outcome()
        .or(run.host_status.as_deref())
        .or(Some(run.state.as_str()));
    let normalized_outcome = match outcome_hint {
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
    for mixed in [
        make_run("cancelled", Some("running"), None),
        make_run("running", Some("cancelled"), None),
        make_run("stopping", Some("cancelled"), None),
    ] {
        assert!(!mixed.is_active());
        assert_eq!(
            run_status_capsule(&mixed, mixed.is_active()),
            (StatusTone::Idle, "已取消")
        );
    }
    let interrupted = make_run(
        "settled",
        Some("interrupted"),
        Some("worker_exit_unconfirmed"),
    );
    assert_eq!(
        run_status_capsule(&interrupted, interrupted.is_active()),
        (StatusTone::Warning, "执行中断")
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

#[cfg(test)]
fn check_worker_columns(app: &mut nsh_testing::Headless, dock: &str, height: f32) {
    for width in [
        1100., 1021., 960., 959., 768., 713., 712., 711., 600., 426., 961., 1100.,
    ] {
        app.set_viewport(nsh_core::geometry::size(px(width), px(height)))
            .unwrap();
        app.wait(std::time::Duration::from_millis(80)).unwrap();
        let nodes = app.screen().layout_nodes();
        let bounds = |id: &str| {
            nodes
                .iter()
                .find(|n| n.test_id.as_deref() == Some(id))
                .unwrap_or_else(|| panic!("missing {id} at {width}"))
                .bounds
        };
        let card = bounds(dock);
        let expected = (width - 32_f32).min(680.);
        assert!(
            (card.size.width.0 - expected).abs() <= 0.5,
            "{dock} at {width}"
        );
        assert!((card.origin.x.0 - (width - expected) / 2.).abs() <= 0.5);
        let brief = bounds("worker-brief-spec-card");
        assert!((brief.origin.x.0 - card.origin.x.0).abs() <= 0.5);
        assert!((brief.size.width.0 - card.size.width.0).abs() <= 0.5);
        let pane = bounds("task-workspace");
        let bar = bounds("worker-header");
        assert!((bar.origin.y.0 - pane.origin.y.0).abs() <= 0.5);
        assert!((bar.size.height.0 - crate::ui::theme::CARD_HEADER_HEIGHT).abs() <= 0.5);
        assert!(
            bar.origin.x.0.abs() <= 0.5 && (bar.size.width.0 - width).abs() <= 0.5,
            "header should span the conversation pane at {width}, got {bar:?}"
        );
        let left = bounds("worker-header-left");
        let right = bounds("worker-header-right");
        assert!((left.origin.x.0 - 16.).abs() <= 0.5, "left at {width}");
        assert!(
            (right.origin.x.0 + right.size.width.0 - width + 16.).abs() <= 0.5,
            "right at {width}"
        );
        assert!(
            left.origin.x.0 + left.size.width.0 < right.origin.x.0,
            "overlap at {width}"
        );
        for island in [left, right] {
            assert!(island.size.width.0 > 0.);
            assert!(
                (island.origin.y.0 + island.size.height.0 / 2. - pane.origin.y.0 - 24.).abs()
                    <= 0.5
            );
        }
        if dock == "worker-composer-card" {
            let summary = bounds("worker-brief-spec-collapsed");
            assert!(summary.size.height.0 > 0. && summary.size.height.0 <= 36.5);
        }
    }
}

#[test]
fn r46_worker_single_paragraph_uses_layout_and_retains_editor_across_resize() {
    #[component]
    fn SingleParagraph() -> impl IntoElement {
        provide_context(crate::state::RuntimeBridge::new_isolated());
        super::matter_composer::provide();
        let mut t = crate::state::worker_transcript::Transcript::default();
        t.apply(
            serde_json::json!({"window":[{"id":"brief-resize","role":"user",
            "senderKind":"task_brief","content":"核验目标👩🏽‍💻e\u{301}".repeat(64)}]}),
            serde_json::Value::Null,
            false,
        );
        provide_context(super::TestTranscriptOverride(signal(t)));
        standalone_worker_workspace_card(
            signal(FrostTheme::Obsidian),
            Locale::ZhCn,
            "ws",
            "session",
            0,
            Some("wc"),
            "独立核验",
            "peer",
            None,
            "running",
            "大皮".into(),
            Rc::new(|| {}),
        )
    }
    let mut config = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<SingleParagraph>());
    config.viewport = nsh_core::geometry::size(px(426.), px(860.));
    let mut app = nsh_testing::Headless::start(config).unwrap();
    app.wait_for("id:worker-brief-spec-collapsed").unwrap();
    app.press("id:worker-brief-spec-toggle").unwrap();
    app.wait_for("id:worker-brief-spec-expanded").unwrap();
    app.press("id:worker-brief-spec-toggle").unwrap();
    app.wait_for("id:worker-brief-spec-collapsed").unwrap();
    app.type_text("id:standalone-worker-draft", "保留此稿")
        .unwrap();
    check_worker_columns(&mut app, "standalone-worker-composer", 860.);
    assert_eq!(
        app.screen()
            .input_text("id:standalone-worker-draft")
            .unwrap(),
        Some("保留此稿")
    );
}

#[test]
fn r45f_subworker_step_progression_zero_remount_and_zero_flicker() {
    use serde_json::json;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static TEST_PROBE: Mutex<Option<super::WorkerMountProbe>> = Mutex::new(None);

    let probe = super::WorkerMountProbe::default();
    *TEST_PROBE.lock().unwrap() = Some(probe.clone());

    #[component]
    fn FlickerHarness() -> impl IntoElement {
        let probe = TEST_PROBE
            .lock()
            .unwrap()
            .clone()
            .expect("probe initialized");
        let long_spec = "# #88 承接 #86 修复失败消息排序和移除\n\n\
## 目标\n恢复聊天时间线按时间顺序展示，失败消息不再占据底部且允许用户安全移除。\n\n\
## 必查范围\n- 核查聊天时间线排序逻辑与失败输入插入位点\n- 核查本地持久化与重试/移除闭环\n- 核查回归测试与双主题截图验证\n\n\
## 验收标准\n1. 发送失败的消息保留在原始发送时间位置，不得固定置顶到最底部。\n\
2. 用户可安全移除失败消息草稿，刷新后不再复现。\n\
3. 附完整单元测试与无头点击验证证据。";
        let detail_seed = MatterDetailSnapshot {
            workspace_id: "ws-dapi".into(),
            matter_id: "31a7a66a-b1e3-4a7d-b992-220bb3812f62".into(),
            number: 88,
            title: "承接 #86 修复失败消息排序和移除".into(),
            goal: "承接 #86 未启动的聊天时间线修复".into(),
            spec_markdown: long_spec.into(),
            status: "in_progress".into(),
            revision: 2,
            runs: vec![MatterRunItem {
                run_id: "3e19ed47-e000-4ac4-bf71-4a6e73324087".into(),
                session_id: "3e19ed47-e000-4ac4-bf71-4a6e73324087".into(),
                follow_up_epoch: 0,
                worker_conversation_id: Some("worker-conv-88".into()),
                is_read_only: true,
                executor_kind: "codex".into(),
                model: Some("gpt-6.3-astra".into()),
                effort: Some("medium".into()),
                state: "running".into(),
                host_status: Some("running".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        let theme = signal(FrostTheme::Paper);
        let detail_sig = signal(Some(detail_seed.clone()));
        let mut init_t = crate::state::worker_transcript::Transcript::default();
        init_t.apply(
            json!({
                "window": [
                    {
                        "id": "brief-0",
                        "role": "user",
                        "senderKind": "task_brief",
                        "content": "Delegated Task: 承接 #86\ndeliveryContract=\"code_patch\"\nAuthoritative specification: /tmp/spec.md"
                    },
                    {
                        "id": "a1",
                        "turnId": "turn-88-1",
                        "role": "assistant",
                        "createdAt": "2026-12-25T07:38:00Z",
                        "content": "我先用 Peer Control 读取完整规格并核对摘要，再按规格检查当前工作树。",
                        "segments": [
                            {
                                "type": "text",
                                "content": "我先用 Peer Control 读取完整规格并核对摘要，再按规格检查当前工作树。"
                            },
                            {
                                "type": "tool-call",
                                "toolCallId": "call-step-1",
                                "tool": "read_file",
                                "args": {"path": "apps/desktop-nsh/src/file_1.rs"},
                                "result": {"ok": true}
                            }
                        ]
                    }
                ]
            }),
            serde_json::Value::Null,
            false,
        );
        let transcript_sig = signal(init_t);

        let bridge = crate::state::RuntimeBridge::new_isolated();
        provide_context(bridge);
        provide_context(probe);
        provide_context(super::MatterDetailSignal(Some(detail_sig)));
        provide_context(super::TestTranscriptOverride(transcript_sig));
        super::matter_composer::provide();

        let step_tick = std::sync::Arc::new(AtomicUsize::new(1));
        let detail_for_btn = detail_seed.clone();
        let advance_btn = view()
            .test_id("r45f-advance-step")
            .h(px(24.0))
            .on_press(move || {
                let next_step = step_tick.fetch_add(1, Ordering::SeqCst) + 1;
                let mut updated = detail_for_btn.clone();
                updated.revision = 2 + next_step as u64;
                updated.runs[0].elapsed_label = Some(format!("{next_step}s"));
                if next_step == 21 {
                    updated.runs[0].state = "settled".into();
                    updated.runs[0].host_status = Some("interrupted".into());
                }
                detail_sig.set(Some(updated));

                let mut segs = vec![json!({
                    "type": "text",
                    "content": "我先用 Peer Control 读取完整规格并核对摘要，再按规格检查当前工作树。"
                })];
                for i in 1..=next_step {
                    segs.push(json!({
                        "type": "tool-call",
                        "toolCallId": format!("call-step-{i}"),
                        "tool": "read_file",
                        "args": {"path": format!("apps/desktop-nsh/src/file_{i}.rs")},
                        "result": {"ok": true}
                    }));
                }
                transcript_sig.update(|t| {
                    t.apply(
                        json!({
                            "window": [{
                                "id": "a1",
                                "turnId": "turn-88-1",
                                "role": "assistant",
                                "createdAt": "2026-12-25T07:38:00Z",
                                "content": "我先用 Peer Control 读取完整规格并核对摘要，再按规格检查当前工作树。",
                                "segments": segs
                            }]
                        }),
                        serde_json::Value::Null,
                        false,
                    );
                    if next_step == 10 {
                        let stale_segs = segs[..8].to_vec();
                        t.apply(
                            json!({
                                "window": [{
                                    "id": "a1",
                                    "turnId": "turn-88-1",
                                    "role": "assistant",
                                    "createdAt": "2026-12-25T07:38:00Z",
                                    "content": "我先用 Peer Control 读取完整规格并核对摘要，再按规格检查当前工作树。",
                                    "segments": stale_segs
                                }]
                            }),
                            serde_json::Value::Null,
                            false,
                        );
                    }
                });
            })
            .child(text("advance-step"));

        let run = detail_seed.runs[0].clone();
        let detail_cbs = super::MatterDetailCallbacks {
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
            on_expand_canvas: None,
            focus: super::FocusCardCallbacks {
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
        let ws_cbs = TaskWorkspaceCallbacks {
            bot_name: "大皮".into(),
            on_back_to_matter: Rc::new(|| {}),
            on_close_panel: Rc::new(|| {}),
            on_open_diff_in_workbench: Rc::new(|_| {}),
            on_open_target: None,
        };
        view()
            .w_full()
            .h_full()
            .flex_col()
            .child(advance_btn)
            .child(task_workspace_card(
                theme,
                Locale::ZhCn,
                &detail_seed,
                &run,
                "/tmp/repo",
                OverlayAirspaceCoordinator::default(),
                detail_cbs,
                ws_cbs,
            ))
    }

    let root = nsh_testing::windowed_root::<FlickerHarness>();
    let mut cfg = nsh_engine::EngineConfig::new(root);
    cfg.viewport = nsh_core::geometry::size(px(1100.0), px(860.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.set_viewport(nsh_core::geometry::size(px(1100.0), px(860.0)))
        .unwrap();
    app.wait_for("我先用 Peer Control 读取完整规格并核对摘要，再按规格检查当前工作树。")
        .unwrap();
    app.wait_for("1 步").unwrap();
    assert!(
        !app.shows("请查看任务书详情"),
        "spec card must NEVER show internal placeholder '请查看任务书详情'"
    );
    assert!(
        app.shows("展开规格"),
        "long 1423B-class spec must show real collapse/expand toggle"
    );
    // Verify expanding reveals full spec text and collapsing restores preview cleanly.
    app.press("展开规格").unwrap();
    app.wait_for("收起规格").unwrap();
    assert!(app.shows("附完整单元测试与无头点击验证证据。"));
    app.press("收起规格").unwrap();
    app.wait_for("展开规格").unwrap();
    assert!(!app.shows("附完整单元测试与无头点击验证证据。"));

    let initial_y = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.test_id.as_deref() == Some("worker-bubble-prose-a1"))
        .expect("assistant prose bubble must be mounted")
        .bounds
        .origin
        .y
        .0;

    for expected in 2..=20 {
        app.press("id:r45f-advance-step").unwrap();
        app.wait_for(&format!("{expected} 步")).unwrap();
        assert!(!app.screen().matches("id:worker-live-warning").unwrap());
        let cur_y = app
            .screen()
            .layout_nodes()
            .into_iter()
            .find(|n| n.test_id.as_deref() == Some("worker-bubble-prose-a1"))
            .expect("assistant prose bubble must remain mounted")
            .bounds
            .origin
            .y
            .0;
        assert!(
            (cur_y - initial_y).abs() < 0.01,
            "vertical jump detected at step {expected}: initial_y={initial_y}, cur_y={cur_y}"
        );
    }

    let stamp = crate::local_time::display("2026-12-25T07:38:00Z");
    assert!(!stamp.is_empty());
    assert_eq!(
        app.screen()
            .layout_nodes()
            .iter()
            .filter(|n| n.text.as_ref().is_some_and(|t| t.text.text == stamp))
            .count(),
        1
    );
    check_worker_columns(&mut app, "worker-composer-card", 860.);
    app.wait_for("id:worker-composer-stop").unwrap();
    app.type_text("id:worker-draft", "保留原草稿").unwrap();
    app.press("id:r45f-advance-step").unwrap();
    app.wait_for("执行中断").unwrap();
    assert!(!app.screen().matches("id:worker-composer-stop").unwrap());
    app.wait_for("id:worker-interrupted-note").unwrap();
    assert_eq!(
        app.screen().input_text("id:worker-draft").unwrap(),
        Some("保留原草稿")
    );
    assert!(app.shows("我先用 Peer Control 读取完整规格并核对摘要，再按规格检查当前工作树。"));
    app.wait_for("21 步").unwrap();
    assert_eq!(
        probe.task_workspace_root_mounts.load(Ordering::Relaxed),
        1,
        "task_workspace_root_mounts must stay strictly 1 across 20 steps"
    );
    assert_eq!(
        probe.scroll_view_mounts.load(Ordering::Relaxed),
        1,
        "scroll_view_mounts must stay strictly 1 across 20 steps"
    );
    assert_eq!(
        probe.spec_card_mounts.load(Ordering::Relaxed),
        1,
        "spec_card_mounts must stay strictly 1 across 20 steps"
    );
    assert_eq!(
        probe.bubble_content_mounts.load(Ordering::Relaxed),
        1,
        "bubble_content_mounts must stay strictly 1 (bubble_content_remounts == 0)"
    );
}

#[test]
fn r45g_subworker_default_worker_mode_queue_tray_and_standalone_composer() {
    use nsh_core::geometry::Size;

    let bridge = crate::state::RuntimeBridge::new_isolated();
    let ws = "ws-wk";
    let mut core = crate::ui::queue_fixture::QueueCore::new(ws, "main-wk");
    core.forward(None);
    core.register_policy(ws);
    let (level, revision) = core.rt.block_on(core.rpc.access_revision(ws)).unwrap();
    assert_eq!(level, crate::rpc::WorkspaceAccessLevel::AskBeforeLocal);
    let detail = MatterDetailSnapshot {
        workspace_id: "ws-wk".into(),
        matter_id: "m-wk".into(),
        number: 92,
        title: "子线程原地续聊与排队验证".into(),
        status: "in_progress".into(),
        revision: 1,
        runs: vec![MatterRunItem {
            run_id: "run-92".into(),
            session_id: "sess-92".into(),
            follow_up_epoch: 0,
            worker_conversation_id: Some("wc-92".into()),
            executor_kind: "codex".into(),
            model: Some("gpt-6.3-astra".into()),
            state: "running".into(),
            host_status: Some("running".into()),
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut bot = crate::rpc::BotListItem {
        workspace_id: ws.into(),
        bot_id: core.registration.clone(),
        logical_conversation_id: core.logical.clone(),
        name: Some("大皮".into()),
        active_workers: vec![peer_contract::common::ActiveWorkerRow {
            session_id: "sw-sess-1".into(),
            worker_conversation_id: Some("sw-conv-1".into()),
            status: "running".into(),
            is_standalone: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    bot.profile.registration_id = Some(core.registration.clone());
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 1;
        s.bots.push(bot);
        s.access_policies.insert(ws.into(), level);
        s.access_revisions.insert(ws.into(), revision);
        s.matter_details.insert(detail.matter_id.clone(), detail);
    });
    core.attach(&bridge);
    static TEST_SW_BRIDGE: std::sync::Mutex<Option<std::sync::Arc<crate::state::RuntimeBridge>>> =
        std::sync::Mutex::new(None);
    *TEST_SW_BRIDGE.lock().unwrap() = Some(bridge.clone());

    #[component]
    fn SubWorkerFollowupHarness() -> impl IntoElement {
        let bridge = TEST_SW_BRIDGE.lock().unwrap().clone().expect("bridge");
        let mut t = crate::state::worker_transcript::Transcript::default();
        t.apply(
            serde_json::json!({"window":[{"id":"brief-sw","role":"user",
            "senderKind":"task_brief","content":"检查短稿。"}]}),
            serde_json::Value::Null,
            false,
        );
        provide_context(super::TestTranscriptOverride(signal(t)));
        let tick = signal(bridge.worker_queues.version());
        provide_context(crate::state::worker_queue::WorkerQueueTick(tick));
        {
            let b_watch = bridge.clone();
            let wake = b_watch.ui_wake();
            let _sub = spawn(async move {
                loop {
                    let fut = wake.notified();
                    let rev = b_watch.worker_queues.version();
                    if tick.try_get().is_some_and(|v| v != rev) {
                        let _ = tick.try_set(rev);
                    }
                    fut.await;
                }
            });
        }
        provide_context(bridge.clone());
        super::matter_composer::provide();

        let theme = signal(FrostTheme::Paper);
        let published = bridge.snapshot();
        let detail = &published.matter_details["m-wk"];
        let run = &detail.runs[0];
        let detail_sig = signal(Some(detail.clone()));
        let session = signal(serde_json::json!({
            "conversationId": run.worker_conversation_id,
            "workspaceId": detail.workspace_id,
            "sessionId": run.session_id,
            "followUpEpoch": run.follow_up_epoch
        }));
        // Model a stale epoch and the same mounted reader answering a manual
        // request. The reader never issues a stop, even after recovery.
        let current = session.get_untracked();
        let (reload, mut inbox) = super::worker_stream::SessionReload::mount();
        let _reader = spawn(async move {
            assert_eq!(inbox.recv().await, Some(false));
            reload.reading.set(true);
            session.set(current);
            reload.reading.set(false);
        });
        let worker = &published.bots[0].active_workers[0];
        for (sid, epoch, task) in [
            (
                &run.session_id,
                run.follow_up_epoch,
                Some((detail.matter_id.clone(), run.run_id.clone())),
            ),
            (&worker.session_id, worker.follow_up_epoch, None),
        ] {
            let target = crate::state::matter_input::Target {
                workspace: detail.workspace_id.clone(),
                session: sid.clone(),
                epoch,
                task,
            };
            assert!(target.ready(&published, &bridge));
            assert!(target.session_matches(&session.get_untracked()));
        }

        view()
            .w_full()
            .h_full()
            .flex_col()
            .gap(px(12.0))
            .child(super::matter_composer::composer(
                theme,
                detail,
                Some((
                    run,
                    session,
                    live_status::observe(detail, run, session, Some(detail_sig)),
                )),
                None,
            ))
            .child(
                view()
                    .test_id("worker-session-stale")
                    .h(px(4.))
                    .on_press(move || {
                        session.update(|s| s["followUpEpoch"] = serde_json::json!(1))
                    }),
            )
            .child(
                view()
                    .test_id("worker-stop-update")
                    .h(px(18.))
                    .on_press(move || {
                        detail_sig.update(|value| {
                            let d = value.as_mut().unwrap();
                            d.revision += 1;
                            let run = &mut d.runs[0];
                            if run.is_stopping() {
                                run.state = "settled".into();
                                run.host_status = Some("cancelled".into());
                            } else {
                                run.host_status = Some("stopping".into());
                            }
                        });
                    }),
            )
            .child(standalone_worker_workspace_card(
                theme,
                crate::ui::i18n::Locale::ZhCn,
                &detail.workspace_id,
                &worker.session_id,
                worker.follow_up_epoch,
                worker.worker_conversation_id.as_deref(),
                "独立排查子线程",
                "peer",
                Some("claude-sonnet-4-6"),
                "running",
                "大皮".into(),
                std::rc::Rc::new(|| {}),
            ))
    }

    let mut cfg =
        nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<SubWorkerFollowupHarness>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.viewport = Size::new(px(900.0), px(900.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.first_render().unwrap();

    let has_id = |app: &nsh_testing::Headless, id: &str| {
        app.screen().layout(id).unwrap().is_some_and(|l| !l.hidden)
    };

    app.wait_for("id:worker-brief-spec-inline").unwrap();
    check_worker_columns(&mut app, "standalone-worker-composer", 900.);
    assert!(!app.shows("id:worker-brief-spec-toggle"));
    app.set_viewport(Size::new(px(900.), px(900.))).unwrap();
    // Matter sub-Worker dock defaults to `发给此子线程` with L3 switcher!
    assert!(has_id(&app, "id:worker-mode-worker"));
    assert!(has_id(&app, "id:worker-mode-bot"));
    assert!(has_id(&app, "id:worker-mode-note"));
    assert!(has_id(&app, "id:worker-composer-stop"));
    assert!(!has_id(&app, "id:worker-composer-send"));

    // Typing into active sub-Worker shows `[⏹]` and `[↑]` side-by-side!
    app.type_text("id:worker-draft", "补充检查边界条件")
        .unwrap();
    app.wait(std::time::Duration::from_millis(60)).unwrap();
    assert!(has_id(&app, "id:worker-composer-stop"));
    assert!(has_id(&app, "id:worker-composer-send"));

    // The click alone cannot clear the original or prove queue admission.
    app.press("id:worker-composer-send").unwrap();
    assert_eq!(
        app.screen().input_text("id:worker-draft").unwrap(),
        Some("补充检查边界条件")
    );
    // This Core is unbound. A refused submit preserves each editor without
    // synthesizing a queued item. Local tray editing is exercised in draftguard.
    let refused = crate::state::send_check::unsupported(true);
    app.wait_for(refused).unwrap();
    assert!(!has_id(&app, "id:queued-messages-tray"));
    assert_eq!(
        app.screen().input_text("id:worker-draft").unwrap(),
        Some("补充检查边界条件")
    );
    app.type_text("id:worker-draft", "。").unwrap();
    app.wait_for_gone(refused, std::time::Duration::from_secs(5))
        .unwrap();
    assert!(app.shows("独立子线程"));
    assert!(has_id(&app, "id:standalone-worker-composer"));
    app.type_text("id:standalone-worker-draft", "独立线程追问一")
        .unwrap();
    app.press("id:standalone-worker-send").unwrap();
    app.wait_for(refused).unwrap();
    assert!(!has_id(&app, "id:queued-messages-tray"));
    assert_eq!(
        app.screen()
            .input_text("id:standalone-worker-draft")
            .unwrap(),
        Some("独立线程追问一")
    );
    assert_eq!(
        app.screen().input_text("id:worker-draft").unwrap(),
        Some("补充检查边界条件。")
    );
    // The mounted dock must track this worker, including a host-only stop
    // update. Keep both editors and the original queue admission checks.
    use crate::state::AppCommand::StopMatterSession;
    let mut commands = bridge.test_worker();
    app.press("id:worker-session-stale").unwrap();
    app.wait_for("id:worker-stop-refresh").unwrap();
    assert!(app.press("id:worker-composer-stop").is_err());
    assert!(commands.try_recv().is_err());
    app.press("id:worker-stop-refresh").unwrap();
    app.wait_for_gone("id:worker-stop-notice", std::time::Duration::from_secs(2))
        .unwrap();
    assert!(commands.try_recv().is_err());
    assert_eq!(
        app.screen().input_text("id:worker-draft").unwrap(),
        Some("补充检查边界条件。")
    );
    app.press("id:worker-composer-stop").unwrap();
    let StopMatterSession(workspace, matter, route) = commands.try_recv().unwrap() else {
        panic!("expected stop for the displayed worker");
    };
    assert_eq!((workspace.as_str(), matter.as_str()), (ws, "m-wk"));
    assert_eq!(
        route,
        crate::rpc::matter::worker_route_key(ws, "sess-92", 0, "run-92")
    );
    app.press("id:worker-stop-update").unwrap();
    app.wait_for("id:worker-composer-stop").unwrap();
    app.press("id:worker-stop-update").unwrap();
    app.wait_for_gone("id:worker-composer-stop", std::time::Duration::from_secs(5))
        .unwrap();
    app.wait_for("id:worker-composer-send").unwrap();
    assert_eq!(
        app.screen().input_text("id:worker-draft").unwrap(),
        Some("补充检查边界条件。")
    );
    assert_eq!(
        app.screen()
            .input_text("id:standalone-worker-draft")
            .unwrap(),
        Some("独立线程追问一")
    );
    assert!(commands.try_recv().is_err());
    use crate::state::worker_queue::QueueTargetKey;
    for key in [
        QueueTargetKey::matter_run(ws, "run-92"),
        QueueTargetKey::standalone_worker(ws, "sw-sess-1"),
    ] {
        assert!(bridge.worker_queues.get(&key).items.is_empty());
    }
}

#[cfg(test)]
#[path = "draftguard.rs"]
mod draftguard;
