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
        controls::{icon_button, neutral_badge, secondary_button, status_dot},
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
    let info = signal(super::fixture::suite("task-workspace-main-stage"));
    let label = |s: String| {
        text(s)
            .truncate()
            .text_size(px(12.5))
            .text_color(p.graphite_base)
    };
    let mut header = view()
        .h(px(48.))
        .flex_shrink_0()
        .px(px(14.))
        .flex_row()
        .items_center()
        .gap(px(5.))
        .child(
            view()
                .max_w(px(110.))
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
        )
        .child(executor_brand_icon(
            &run.executor_kind,
            run.manifest_id.as_deref(),
            14.,
            dark,
        ))
        .child(
            view()
                .max_w(px(110.))
                .min_w_0()
                .child(label(run.role_label.clone())),
        );
    if width > 650.
        && !narrow
        && let Some(m) = run.model.clone()
    {
        header = header.child(view().max_w(px(180.)).child(neutral_badge(theme, m)));
    }
    header = header.child(icon_button(
        theme,
        Icon::Info,
        16.,
        28.,
        "执行详情",
        move || info.get(),
        move || info.update(|v| *v = !*v),
    ));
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
    let active = run.is_active() && !detail.is_terminal();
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
            theme,
            strings,
            ws.clone(),
            run,
            session,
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
        .h(px(40.))
        .flex_shrink_0()
        .px(px(16.))
        .flex_row()
        .items_center()
        .gap(px(8.))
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
        .child(
            view().min_w_0().flex_1().child(label(
                if active {
                    "执行中"
                } else if run.is_failed() {
                    "执行异常"
                } else {
                    "执行记录"
                }
                .into(),
            )),
        );
    if active {
        let stopping = run.state == "stopping";
        let stop = b.clone();
        let w = ws.clone();
        let m = mid.clone();
        bar = bar.child(
            secondary_button(
                theme,
                if stopping { "停止中" } else { "停止" },
                Some(Icon::Stop),
                move || {
                    if !stopping && !session.get_untracked().is_null() {
                        stop.send_worker_command(AppCommand::StopMatterSession(
                            w.clone(),
                            m.clone(),
                            sid.clone(),
                        ));
                    }
                },
            )
            .flex_shrink_0()
            .test_id("task-stop"),
        );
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
        let key = crate::rpc::worker_conversation::RunKey {
            ws: ws.clone(),
            session: sid,
            epoch,
            expected: run.worker_conversation_id.clone(),
        };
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
        let k = super::matter_composer::key(detail, Some(run));
        bar = bar.child(secondary_button(
            theme,
            "起草重跑",
            Some(Icon::Repeat),
            super::matter_composer::quote(k, "请重新执行本任务书并核对验收条件。".into()),
        ));
    }
    stage = stage.child(bar).child(super::matter_composer::composer(
        theme,
        detail,
        Some((run, session)),
        None,
    ));
    let mut inspector = view()
        .flex_col()
        .gap(px(12.))
        .p(px(16.))
        .child(label("执行详情".into()))
        .child(super::prose(theme, strings, &detail.goal))
        .child(label("原始委派".into()))
        .child(super::prose(
            theme,
            strings,
            if detail.spec_markdown.is_empty() {
                &detail.title
            } else {
                &detail.spec_markdown
            },
        ))
        .child(label("证据与核验".into()))
        .child(super::prose(theme, strings, &run.summary));
    for path in detail.evidence_refs.iter().chain(&run.changed_files) {
        inspector = inspector.child(label(path.clone()));
    }
    inspector = inspector
        .child(super::matter_composer::coordination(
            theme,
            detail,
            Some(run),
        ))
        .child(label("模型与分支".into()))
        .child(label(run.model.clone().unwrap_or_default()))
        .child(label(target_dir.clone()))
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
    let side = view()
        .w(px(if width >= 960. {
            356.
        } else {
            (width * 0.88).clamp(260., 356.)
        }))
        .flex_shrink_0()
        .bg(p.paper_base)
        .border_l(px(1.))
        .border_color(p.hairline)
        .style_with(move |s| {
            if !info.get() {
                s.hidden()
            } else if width < 960. || narrow {
                s.absolute().right(px(0.)).top(px(0.)).bottom(px(0.))
            } else {
                s
            }
        })
        .child(scroll().flex_1().child(inspector));
    let area = view()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex_col()
        .bg(p.paper_base)
        .child(header)
        .child(
            view()
                .relative()
                .min_h_0()
                .flex_1()
                .flex_row()
                .child(stage)
                .child(side),
        );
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
