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
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .child(peer_icon(Icon::ArrowLeft, 15., p.graphite_soft))
                        .child(super::worker_transcript::avatar(theme, &host, 18.))
                        .max_w(px(180.))
                        .min_w_0()
                        .cursor_pointer()
                        .on_press(move || close_cb())
                        .child(label(bot)),
                )
                .child(peer_icon(Icon::ChevronRight, 12., p.graphite_mute))
                .child(
                    view()
                        .flex_1()
                        .min_w_0()
                        .cursor_pointer()
                        .label("返回任务书")
                        .on_press(move || back_cb())
                        .child(label(detail.display_heading())),
                ),
        )
        .justify_between();
    let mut tools =
        island(true).child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .rounded(px(14.))
                .px(px(10.))
                .py(px(5.))
                .bg(p.control_hover)
                .child(status_dot(
                    if active {
                        StatusTone::Running
                    } else if run.is_failed() {
                        StatusTone::Error
                    } else {
                        StatusTone::Idle
                    },
                    6.,
                    None,
                    p,
                ))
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
                .child(view().flex_shrink_0().child(label(String::from(
                    if run.state == "stopping" {
                        "停止中"
                    } else if active {
                        "执行中"
                    } else if run.is_failed() {
                        "执行异常"
                    } else if matches!(run.state.as_str(), "completed" | "settled" | "accepted") {
                        "已完成"
                    } else {
                        "执行记录"
                    },
                )))),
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
    if let Some(path) = run
        .worktree_path
        .clone()
        .filter(|p| !p.is_empty() && *p != workspace_fallback_path)
    {
        let facts = detail
            .worktree_facts
            .as_ref()
            .filter(|f| f.worktree_path.as_ref() == Some(&path));
        let base = facts
            .and_then(|f| f.base_ref.as_deref())
            .or(run.base_sha.as_deref())
            .unwrap_or("基线未确认");
        let branch = facts
            .and_then(|f| f.branch.as_deref())
            .unwrap_or("隔离工作区");
        let repo = workspace_fallback_path
            .rsplit('/')
            .next()
            .unwrap_or_default();
        let expanded = signal(false);
        stage = stage.child(
            view()
                .px(px(16.))
                .py(px(4.))
                .flex_col()
                .gap(px(4.))
                .cursor_pointer()
                .on_press(move || expanded.update(|x| *x = !*x))
                .child(
                    view()
                        .flex_row()
                        .gap(px(8.))
                        .items_center()
                        .child(peer_icon(Icon::GitBranch, 14., p.graphite_soft))
                        .child(
                            view().flex_1().min_w_0().child(
                                text(format!("{repo}   ·   {base}   /   {branch}"))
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
            let mut v = view()
                .px(px(20.))
                .py(px(6.))
                .gap(px(5.))
                .cursor_pointer()
                .label("工作计划")
                .on_press(move || plan_open.update(|v| *v = !*v))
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
        bar = bar.child(secondary_button(
            theme,
            "重试收尾",
            Some(Icon::Refresh),
            move || {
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
            let Some(params) = key.review(&session.get(), &operation) else {
                return view();
            };
            let bridge = b.clone();
            let workspace_id = ws.clone();
            let matter_id = mid.clone();
            secondary_button(theme, "重新核验", Some(Icon::Refresh), move || {
                bridge.send_worker_command(AppCommand::ReverifyMatterSession {
                    workspace_id: workspace_id.clone(),
                    matter_id: matter_id.clone(),
                    params: params.clone(),
                });
            })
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
    if run.is_failed() || run.state == "unknown" {
        let code = if run.state == "unknown" {
            "execution_outcome_unknown"
        } else {
            run.failure_code.as_deref().unwrap_or_default()
        };
        stage = stage.child(
            view()
                .px(px(24.))
                .child(super::worker_transcript::failure_view(
                    theme,
                    strings,
                    code,
                    run.diagnostic_id.as_deref().unwrap_or_default(),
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
            .flex_1()
            .items_center()
            .child(view().w(px(426.)).h_full().child(area))
    } else {
        area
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
