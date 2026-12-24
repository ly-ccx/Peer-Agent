//! A Matter inspection must never inherit the editor's previous document.
//! Freeze the run before starting the read and let Core resolve its task root.
use super::{DiffDisplayMode, virtualized_diff_view};
use crate::{
    rpc::{MatterDetailSnapshot, MatterRunItem},
    state::{RightPanelRoute, RuntimeBridge},
    ui::{
        controls::secondary_button,
        i18n::UiStrings,
        theme::{CARD_HEADER_HEIGHT, FrostTheme},
    },
};
use nsh_core::{
    element::{View, scroll},
    geometry::px,
    prelude::*,
};
use serde_json::json;
use std::{
    path::{Component, Path},
    rc::Rc,
    sync::Arc,
};

fn scoped_run<'a>(d: &'a MatterDetailSnapshot, run: Option<&str>) -> Option<&'a MatterRunItem> {
    if let Some(id) = run {
        return d.runs.iter().find(|r| r.route_key(&d.workspace_id) == id);
    }
    let root = d.worktree_facts.as_ref()?.worktree_path.as_ref()?;
    d.runs
        .iter()
        .find(|r| r.worktree_path.as_ref() == Some(root))
}
fn relative(root: &str, path: &str) -> Option<String> {
    let portable = path.replace('\\', "/");
    let path = Path::new(&portable);
    let rel = if path.is_absolute() {
        path.strip_prefix(root).ok()?
    } else {
        path
    };
    (!rel.as_os_str().is_empty() && rel.components().all(|c| matches!(c, Component::Normal(_))))
        .then(|| rel.to_string_lossy().replace('\\', "/"))
}
fn sections(diff: &str) -> Vec<(String, String)> {
    diff.split_inclusive('\n')
        .fold(Vec::new(), |mut out: Vec<(String, String)>, line| {
            if let Some(header) = line.strip_prefix("diff --git a/") {
                if let Some((_, name)) = header.trim_end().split_once(" b/") {
                    out.push((name.into(), line.into()))
                } else {
                    out.push((String::new(), String::new()))
                }
            } else if let Some((_, body)) = out.last_mut() {
                body.push_str(line)
            }
            out
        })
}
async fn read(
    bridge: Arc<RuntimeBridge>,
    ws: String,
    run: MatterRunItem,
    file: Option<String>,
    mut paths: Vec<String>,
) -> Option<Result<String, Vec<String>>> {
    let root = run
        .worktree_path
        .as_deref()
        .filter(|s| Path::new(s).is_absolute())?;
    if file.is_none() {
        paths.extend(run.changed_files.iter().cloned());
        paths = paths
            .into_iter()
            .filter_map(|p| relative(root, &p))
            .collect();
        paths.sort();
        paths.dedup();
        if !paths.is_empty() {
            return Some(Err(paths));
        }
    }
    let task = json!({"sessionId":run.session_id,"planId":run.plan_id.as_deref()?});
    let path = match file {
        Some(path) => Some(relative(root, &path)?),
        None => None,
    };
    paths.extend(run.changed_files.clone());
    if let Some(target) = &path {
        let full = Path::new(root).join(target);
        let params =
            json!({"documentReference":{"workspaceId":ws,"task":task,"path":full,"kind":"file"}});
        if let Some(raw) = bridge.task_patch(params).await
            && raw["ok"] == true
            && raw["resolvedPath"] == json!(full)
            && let Some(body) = raw["diffText"].as_str().filter(|s| !s.trim().is_empty())
        {
            return Some(Ok(body.into()));
        }
    }
    let params = json!({"documentReference":{"workspaceId":ws,"task":task,"path":root,"kind":"directory"},"fromRef":run.base_sha.as_deref().unwrap_or("HEAD")});
    if let Some(raw) = bridge.task_patch(params).await
        && raw["ok"] == true
        && raw["resolvedPath"] == root
    {
        for (name, body) in sections(raw["diffText"].as_str()?) {
            if path.as_ref() == Some(&name) {
                return Some(Ok(body));
            }
            paths.push(name);
        }
    }
    let mut files = paths
        .into_iter()
        .filter_map(|p| relative(root, &p))
        .collect::<Vec<_>>();
    files.sort();
    files.dedup();
    (path.is_none() && !files.is_empty()).then_some(Err(files))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn panel(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    detail: Option<&MatterDetailSnapshot>,
    target: (String, Option<String>, Option<String>),
    route: Signal<RightPanelRoute>,
    task_workspace: Signal<Option<crate::ui::shell::TaskWorkspaceTarget>>,
    mode: Signal<DiffDisplayMode>,
    bridge: Arc<RuntimeBridge>,
) -> View {
    let (matter_id, run_id, file) = target;
    let back_task = run_id.clone().map(|id| (matter_id.clone(), id));
    let back_detail = RightPanelRoute::MatterDetail(matter_id.clone());
    let panel = crate::ui::columns::current();
    let wide = crate::ui::work_panel::width();
    let result = signal(None);
    let label = file.clone().unwrap_or_default();
    let scoped = detail.filter(|d| d.matter_id == matter_id).and_then(|d| {
        let run = scoped_run(d, run_id.as_deref())?.clone();
        let conflicts = if run_id.is_none() {
            d.worktree_facts.as_ref()?.conflict_files.clone()
        } else {
            Vec::new()
        };
        Some((d.workspace_id.clone(), run, conflicts))
    });
    let _job = spawn(async move {
        let value = match scoped {
            Some((ws, run, conflicts)) => read(bridge, ws, run, file, conflicts).await,
            None => None,
        };
        let _ = result.try_set(Some(value));
    });
    crate::ui::surface_effects::inspector(theme)
        .test_id("matter-changes-panel")
        .style_with(move |s| {
            if wide.get() {
                s.flex_1().min_w_0().w_full()
            } else {
                s.w(px(panel.right())).flex_shrink_0()
            }
        })
        .flex_col()
        .child(
            view()
                .h(px(CARD_HEADER_HEIGHT))
                .flex_row()
                .items_center()
                .px(px(12.))
                .gap(px(10.))
                .child(secondary_button(theme, "返回", None, move || {
                    if let Some((mid, rid)) = back_task.clone() {
                        wide.set(false);
                        route.set(RightPanelRoute::MatterDetail(mid.clone()));
                        task_workspace.set(Some(
                            crate::ui::shell::TaskWorkspaceTarget::MatterRun {
                                matter_id: mid,
                                route_key: rid,
                            },
                        ));
                    } else {
                        task_workspace.set(None);
                        route.set(back_detail.clone());
                    }
                }))
                .child(
                    view().flex_1().min_w_0().child(
                        text("任务书变更")
                            .truncate()
                            .text_color(theme.get().palette().graphite_base),
                    ),
                )
                .child(crate::ui::work_panel::expand_button(theme, strings.locale)),
        )
        .child(dynamic(move || {
            let p = theme.get().palette();
            let message =
                |s: &'static str| view().p(px(12.)).child(text(s).text_color(p.graphite_soft));
            match result.get() {
                None => message("正在读取变更…"),
                Some(None) => message("无法定位该任务的变更，请检查工作树、文件路径和访问权限。"),
                Some(Some(Ok(body))) => virtualized_diff_view(
                    theme,
                    strings,
                    label.clone(),
                    signal(body),
                    mode,
                    signal(None),
                    Rc::new(|_| {}),
                ),
                Some(Some(Err(paths))) => {
                    let mut list = view().flex_col().p(px(12.)).gap(px(6.));
                    for path in paths {
                        let next = RightPanelRoute::MatterChanges {
                            matter_id: matter_id.clone(),
                            run_id: run_id.clone(),
                            file: Some(path.clone()),
                        };
                        list = list.child(secondary_button(theme, path, None, move || {
                            route.set(next.clone())
                        }));
                    }
                    view().flex_1().child(scroll().flex_1().child(list))
                }
            }
        }))
}
#[test]
fn exact_task_paths_and_patch_boundaries() {
    assert!(relative("/task", "/other/file").is_none());
    assert!(relative("/task", "../other").is_none());
    assert!(relative("/task", r"..\other").is_none());
    assert_eq!(relative("/task", "/task/a.txt").as_deref(), Some("a.txt"));
    let v = sections("diff --git a/abc b/abc\n+one\ndiff --git a/a b/a\n+two\n");
    assert_eq!(v[1].0, "a");
    assert!(!v[1].1.contains("one"));
}
