//! Compact links use the same route identity as the main-stage inspector.
use super::*;
use crate::{
    rpc::MatterDetailSnapshot as Detail,
    ui::{
        airspace::OverlayAirspaceCoordinator,
        icons::{PeerIconName as Icon, peer_icon},
        native_menu::{self, Anchor, Item},
    },
};
use nsh_core::{element::element_ref, geometry::px};

pub(super) fn menu_button(
    air: OverlayAirspaceCoordinator,
    label: &'static str,
    items: Vec<Item>,
) -> View {
    let button = element_ref();
    let theme = use_context::<Signal<FrostTheme>>().unwrap_or_else(|| signal(FrostTheme::Paper));
    crate::ui::controls::peer_pressable(theme, label, move || {
        let entries = items
            .iter()
            .map(|i| {
                Some(Item {
                    label: i.label.clone(),
                    disabled: i.disabled,
                    checked: i.checked,
                    action: i.action.clone(),
                })
            })
            .collect();
        native_menu::show(air, label.into(), Anchor::Button(button), entries, || {});
    })
    .element_ref(&button)
    .rounded(px(crate::ui::theme::RADIUS_CHIP))
    .flex_row()
    .items_center()
    .gap(px(4.))
}
pub(super) fn action(
    theme: Signal<FrostTheme>,
    name: impl Into<String>,
    cb: impl Fn() + 'static,
) -> View {
    crate::ui::controls::PeerButton::secondary(theme, name)
        .height(26.0)
        .padding_x(7.0)
        .radius(7.0)
        .on_press(cb)
        .build()
}
pub(super) fn summary_label(d: &Detail) -> String {
    if d.done_means.is_empty() {
        "任务说明".into()
    } else {
        format!(
            "任务说明与验收 {}/{}",
            d.criterion_status
                .iter()
                .filter(|s| s.as_str() == "met")
                .count(),
            d.done_means.len()
        )
    }
}
fn uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}
pub(super) fn file_label(d: &Detail, path: &str) -> (String, String) {
    let base = path.rsplit(['/', '\\']).next().unwrap_or_default();
    let run = d.runs.iter().find(|r| {
        r.report_path.as_deref() == Some(path) || path.split('/').any(|part| part == r.run_id)
    });
    let round = run.and_then(|r| {
        let start = &d.run_times.get(&r.run_id)?.0;
        let at = crate::local_time::instant(start)?;
        Some(
            1 + d
                .run_times
                .values()
                .filter(|(t, _)| crate::local_time::instant(t).is_some_and(|v| v < at))
                .count(),
        )
    });
    let label = match base {
        "report.md" if run.is_some_and(|r| r.role_label.contains("调研")) => "调研报告 report.md",
        "report.md" => "执行报告 report.md",
        "spec.md" => "任务约定 spec.md",
        "" | "." | ".." => "任务附件",
        other if other.split('.').any(uuid) || other.chars().any(char::is_control) => "任务附件",
        other => other,
    };
    let display = if let Some(n) = round
        && d.runs.len() > 1
    {
        format!("第 {n} 轮 · {label}")
    } else {
        label.to_owned()
    };
    let safe = path
        .split('/')
        .filter(|s| !s.is_empty() && !uuid(s) && *s != "." && *s != "..")
        .collect::<Vec<_>>()
        .join("/");
    let hint = if path.starts_with('/')
        || path.contains("..")
        || path.contains('\\')
        || label == "任务附件"
    {
        display.clone()
    } else {
        format!("{display} · {safe}")
    };
    (display, hint)
}
pub(super) fn tooltip(theme: Signal<FrostTheme>, hint: String) -> View {
    let p = theme.get().palette();
    view()
        .px(px(8.))
        .py(px(5.))
        .rounded(px(crate::ui::theme::RADIUS_CHIP))
        .bg(p.paper_raised)
        .child(text(hint).text_color(p.graphite_base).text_size(px(11.)))
}
fn linked(d: &Detail, c: &MatterDetailCallbacks) -> Vec<(Icon, Item, String)> {
    let mut links = Vec::new();
    if let Some(w) = &d.worktree_facts {
        let branch = w.branch.as_deref().unwrap_or("工作树");
        let changed = d
            .diff_summary
            .as_ref()
            .map(|s| s.files_changed)
            .unwrap_or_else(|| w.total_dirty());
        let name = if changed > 0 {
            format!("{branch}  +{changed}")
        } else {
            branch.to_owned()
        };
        let open = c.focus.on_open_diff.clone();
        links.push((
            Icon::GitBranch,
            Item::new(name.clone(), move || open(None)),
            name,
        ));
    }
    for run in &d.runs {
        if let Some(path) = &run.worktree_path
            && d.worktree_facts
                .as_ref()
                .and_then(|w| w.worktree_path.as_ref())
                != Some(path)
        {
            let (name, hint) = file_label(d, path);
            if !links.iter().any(|(_, i, _)| i.label == name) {
                let open = c.focus.on_open_diff.clone();
                links.push((Icon::GitBranch, Item::new(name, move || open(None)), hint));
            }
        }
    }
    let mut files = std::collections::BTreeSet::new();
    for path in d
        .evidence_refs
        .iter()
        .chain(d.runs.iter().filter_map(|r| r.report_path.as_ref()))
        .chain(
            d.activities
                .iter()
                .flat_map(|e| e.evidence_refs.iter().chain(e.artifact_path.iter())),
        )
        .chain(
            d.delivery
                .iter()
                .flat_map(|v| v.evidence_refs.iter().chain(v.report_path.iter())),
        )
    {
        if !path.is_empty() && files.insert(path) {
            let open = c.on_open_evidence_file.clone();
            let path = path.clone();
            let (display, hint) = file_label(d, &path);
            links.push((
                Icon::FileText,
                Item::new(display, move || open(path.clone())),
                hint,
            ));
        }
    }
    for wait in &d.wait_links {
        let url = wait.safe_external_url().map(str::to_owned);
        let open = c.on_open_external_url.clone();
        let disabled = url.is_none();
        let mut item = Item::new(
            format!(
                "{} · {}",
                wait.label,
                wait.state.display_label(crate::ui::i18n::Locale::ZhCn)
            ),
            move || {
                if let Some(url) = &url {
                    open(url.clone())
                }
            },
        );
        item.disabled = disabled;
        let hint = item.label.clone();
        links.push((Icon::Globe, item, hint));
    }
    links
}
#[cfg(test)]
fn hidden_count(runs: usize, active: bool, links: usize, featured: bool) -> usize {
    runs + links - usize::from(active) - usize::from(featured)
}
fn worker_status_visual(
    status: &str,
    p: crate::ui::theme::FrostPalette,
) -> (View, &'static str, bool) {
    match status {
        "running" | "starting" | "working" | "verifying" => (
            crate::ui::controls::status_dot(crate::ui::theme::StatusTone::Running, 6.0, None, p),
            "执行中",
            true,
        ),
        "stopping" => (
            crate::ui::controls::spinner(11.5, p.graphite_soft),
            "停止中",
            true,
        ),
        "awaiting_approval" => (
            crate::ui::controls::status_dot(crate::ui::theme::StatusTone::Warning, 6.0, None, p),
            "待审批",
            true,
        ),
        "waiting_agent" => (
            crate::ui::controls::status_dot(crate::ui::theme::StatusTone::Running, 6.0, None, p),
            "等待主 Bot",
            true,
        ),
        "queued" | "reserved" => (
            peer_icon(Icon::Clock, 12.0, p.graphite_soft),
            "排队中",
            true,
        ),
        "completed" | "result_ready" | "accepted" | "done" | "succeeded" | "delivered" => (
            peer_icon(Icon::Check, 12.0, p.state_success),
            "已完成",
            false,
        ),
        "failed" | "verification_failed" => (
            peer_icon(Icon::Warning, 12.0, p.state_danger),
            "执行异常",
            false,
        ),
        "interrupted" => (
            peer_icon(Icon::Warning, 11.5, p.state_warn),
            "执行中断",
            false,
        ),
        "unknown" | "awaiting_outcome" => {
            (peer_icon(Icon::Clock, 12.0, p.state_warn), "待核对", false)
        }
        "cancelled" | "canceled" | "superseded" | "stopped" => (
            peer_icon(Icon::Stop, 11.0, p.graphite_mute),
            "已取消",
            false,
        ),
        _ => (
            peer_icon(Icon::Clock, 12.0, p.graphite_mute),
            "已记录",
            false,
        ),
    }
}

fn format_worker_duration(duration_ms: Option<u64>) -> Option<String> {
    let ms = duration_ms?;
    let secs = ms / 1000;
    Some(crate::ui::runtime_fields::format_elapsed_sec(secs))
}

/// Elevated borderless surface fill for capsules & the summary row resting on
/// `inspector` (`chrome_canvas`), preventing Paper `control_fill (#EFEFF2)` from
/// disappearing against `chrome_canvas (#EFEFF1)` (r45 Chains H & J).
pub(super) fn inspector_pill_surface(theme: Signal<FrostTheme>, base: View) -> View {
    let t = theme.get();
    let p = t.palette();
    if !crate::ui::surface_effects::SurfaceEffectPolicy::current(t).glass() {
        return base.bg(p.paper_raised);
    }
    base.bg(white().opacity(if t.is_dark() { 0.12 } else { 0.68 }))
        .shadow(crate::ui::theme::rim(t))
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Disclosure {
    #[default]
    Closed,
    Threads,
    Spec,
}

impl Disclosure {
    pub(super) fn toggle(&mut self, target: Self) {
        *self = if *self == target {
            Self::Closed
        } else {
            target
        };
    }
}

fn summary_row(
    theme: Signal<FrostTheme>,
    d: &Detail,
    air: OverlayAirspaceCoordinator,
    c: &MatterDetailCallbacks,
    host: &super::timeline::Host,
    disclosure: Signal<Disclosure>,
    worker_runs: &[peer_contract::responses::WorkerThreadSummary],
) -> View {
    let p = theme.get().palette();
    let total = worker_runs.len();
    let links: Vec<_> = linked(d, c)
        .into_iter()
        .filter_map(|(_, item, _)| (!item.disabled).then_some(item))
        .collect();
    let mut row = inspector_pill_surface(
        theme,
        view()
            .test_id("matter-associations")
            .flex_row()
            .items_center()
            .h(px(28.))
            .px(px(2.))
            .rounded(px(crate::ui::theme::RADIUS_INSET)),
    );
    let control = |v: View| {
        v.flex_row()
            .flex_1()
            .min_w_0()
            .items_center()
            .justify_center()
            .gap(px(3.))
            .h(px(24.))
            .px(px(5.))
            .rounded(px(crate::ui::theme::RADIUS_CHIP))
    };
    let caption = |label: String| {
        text(label)
            .truncate()
            .text_size(px(11.))
            .text_color(p.graphite_soft)
    };
    if total > 0 {
        let active = worker_runs.iter().filter(|w| w.is_active).count();
        let hint = if active > 0 {
            format!("执行线程 {total}，其中 {active} 条活跃")
        } else {
            format!("执行线程 {total}")
        };
        let mut threads = control(crate::ui::controls::peer_pressable(
            theme,
            hint.clone(),
            move || disclosure.update(|v| v.toggle(Disclosure::Threads)),
        ))
        .test_id("matter-threads-toggle")
        .tooltip(tooltip(theme, hint));
        if let Some(run) = worker_runs.iter().find(|w| w.is_active) {
            threads = threads.child(worker_status_visual(&run.status, p).0);
        }
        row = row.child(
            threads
                .child(caption(format!("执行线程 {total}")))
                .child(dynamic(move || {
                    let icon = if disclosure.get() == Disclosure::Threads {
                        Icon::ChevronUp
                    } else {
                        Icon::ChevronDown
                    };
                    peer_icon(icon, 10., p.graphite_soft)
                })),
        );
    }
    if !links.is_empty() {
        let label = format!("关联链接 {}", links.len());
        row = row.child(
            control(menu_button(air, "关联链接", links))
                .test_id("matter-links-menu")
                .child(caption(label))
                .child(peer_icon(Icon::ChevronDown, 10., p.graphite_soft)),
        );
    }
    let close = c.on_close_panel.clone();
    let hint = format!("负责人 {}，返回所属对话", host.name);
    row.child(
        control(crate::ui::controls::peer_pressable(
            theme,
            hint.clone(),
            move || close(),
        ))
        .test_id("matter-owner")
        .tooltip(tooltip(theme, hint))
        .overflow_hidden()
        .child(super::worker_transcript::avatar(theme, host, 16.))
        .child(caption(format!("负责人 {}", host.name)))
        .child(peer_icon(Icon::ChevronRight, 10., p.graphite_soft)),
    )
}

pub(super) fn strip(
    theme: Signal<FrostTheme>,
    d: &Detail,
    air: OverlayAirspaceCoordinator,
    c: &MatterDetailCallbacks,
    host: &super::timeline::Host,
    disclosure: Signal<Disclosure>,
) -> View {
    let worker_runs = d.effective_worker_runs();
    let row = summary_row(theme, d, air, c, host, disclosure, &worker_runs);
    let total = worker_runs.len();
    if total == 0 {
        return row;
    }
    let t = theme.get();
    let p = t.palette();
    let dark = t.is_dark();
    let expanded = signal(false);
    let ws_id = d.workspace_id.clone();
    let matter_scope: std::sync::Arc<str> = format!("matter-run-{}", d.matter_id).into();
    let capsule_transition =
        nsh_core::LayoutTransition::new(nsh_core::LayoutCurve::bezier(0.22, 1.0, 0.36, 1.0), 240.0);
    let primary_active_id = worker_runs
        .iter()
        .find(|w| w.is_active && w.status != "stopping")
        .or_else(|| worker_runs.iter().find(|w| w.is_active))
        .map(|w| w.run_id.clone());
    let first_hist_id = worker_runs
        .iter()
        .find(|w| !w.is_active)
        .map(|w| w.run_id.clone());
    let selected_run = c.selected_run.clone();
    let on_select_run = c.on_select_run.clone();
    let on_stop_run = c.focus.on_stop_run.clone();

    view()
        .test_id("matter-association-strip")
        .flex_col()
        .child(row)
        .child(dynamic(move || {
            (disclosure.get() == Disclosure::Threads).then(|| {
                let show_all = expanded.get();
                let limit = if show_all { total } else { 4.min(total) };
                let hidden = total.saturating_sub(4);
                let mut cluster = view()
                    .test_id("worker-capsule-grid")
                    .shared_scope(Some(std::sync::Arc::clone(&matter_scope)))
                    .flex_row()
                    .flex_wrap()
                    .gap(px(6.));
                for w in worker_runs.iter().take(limit) {
                    let (icon_view, status_zh, live_tint) = worker_status_visual(&w.status, p);
                    let route = crate::rpc::matter::worker_route_key(
                        &ws_id,
                        &w.session_id,
                        w.follow_up_epoch,
                        &w.run_id,
                    );
                    let is_current = selected_run.as_deref() == Some(w.run_id.as_str());
                    let is_primary_active = primary_active_id.as_deref() == Some(w.run_id.as_str());
                    let is_first_hist = first_hist_id.as_deref() == Some(w.run_id.as_str());
                    let select = on_select_run.clone();
                    let engine_label = peer_state_kernel::format_engine_label(&w.runtime_id);
                    let mut tip_parts = vec![w.title.clone()];
                    if !engine_label.is_empty() {
                        tip_parts.push(engine_label.to_owned());
                    }
                    if let Some(model) = w.model_id.as_deref().filter(|s| !s.trim().is_empty()) {
                        tip_parts.push(model.to_owned());
                    }
                    tip_parts.push(status_zh.to_owned());
                    if let Some(dur) = format_worker_duration(w.duration_ms) {
                        tip_parts.push(dur);
                    }
                    let tip_text = tip_parts.join(" · ");
                    let btn_test_id = if is_primary_active {
                        "active-run-workspace-chip".to_owned()
                    } else if is_first_hist {
                        "history-run-chip".to_owned()
                    } else {
                        format!("worker-capsule-btn-{}", w.run_id)
                    };
                    // Elevated borderless pill surface readable across Paper/Obsidian x glass/opaque.
                    // Shares geometry via `shared_bounds` with the TaskWorkspace header status capsule (`#6541`).
                    let run_shared_key: std::sync::Arc<str> =
                        format!("run-capsule-{}", w.run_id).into();
                    let mut capsule = view()
                        .test_id(&format!("worker-capsule-{}", w.run_id))
                        .shared_bounds(Some(run_shared_key))
                        .shared_transition(Some(capsule_transition))
                        .flex_row()
                        .items_center()
                        .h(px(26.))
                        .min_w(px(140.))
                        .flex_1()
                        .px(px(6.))
                        .gap(px(4.))
                        .rounded(px(crate::ui::theme::RADIUS_CHIP))
                        .border_curve(crate::ui::theme::CURVE);
                    capsule = if is_current {
                        capsule.bg(p.control_active)
                    } else if live_tint && w.is_active {
                        capsule.bg(if w.status == "awaiting_approval" {
                            p.state_warn_soft
                        } else {
                            p.state_info_soft
                        })
                    } else {
                        inspector_pill_surface(theme, capsule)
                    };
                    let select_route = route.clone();
                    let press =
                        crate::ui::controls::peer_pressable(theme, w.title.clone(), move || {
                            select(select_route.clone())
                        })
                        .test_id(&btn_test_id)
                        .tooltip(tooltip(theme, tip_text))
                        .flex_1()
                        .min_w_0()
                        .h(px(24.))
                        .px(px(3.))
                        .rounded(px(crate::ui::theme::RADIUS_SM))
                        .flex_row()
                        .items_center()
                        .gap(px(5.))
                        .child(icon_view)
                        .child(
                            view().flex_1().min_w_0().child(
                                text(w.title.clone())
                                    .truncate()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.graphite_base),
                            ),
                        )
                        .child(crate::ui::icons::executor_brand_icon(
                            &w.runtime_id,
                            None,
                            12.,
                            dark,
                        ));
                    capsule = capsule.child(press);
                    if w.is_active && w.status != "stopping" && !w.session_id.is_empty() {
                        let stop = on_stop_run.clone();
                        capsule = capsule.child(
                            crate::ui::controls::icon_button(
                                theme,
                                Icon::Stop,
                                10.5,
                                18.,
                                "停止本轮执行",
                                || false,
                                move || stop(route.clone()),
                            )
                            .test_id("active-run-stop-btn")
                            .rounded(px(crate::ui::theme::RADIUS_DETAIL)),
                        );
                    }
                    cluster = cluster.child(capsule);
                }
                if hidden > 0 {
                    let toggle_label = if show_all {
                        "收起".to_owned()
                    } else {
                        format!("+{hidden}")
                    };
                    cluster = cluster.child(inspector_pill_surface(
                        theme,
                        crate::ui::controls::peer_pressable(
                            theme,
                            toggle_label.clone(),
                            move || expanded.update(|v| *v = !*v),
                        )
                        .test_id("worker-capsules-expand")
                        .flex_shrink_0()
                        .h(px(26.))
                        .px(px(10.))
                        .rounded(px(crate::ui::theme::RADIUS_CHIP))
                        .items_center()
                        .justify_center()
                        .child(
                            text(toggle_label)
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.graphite_soft),
                        ),
                    ));
                }

                nsh_core::element::scroll()
                    .max_h(px(128.))
                    .child(cluster.mt(px(4.)))
            })
        }))
}
pub(super) fn spec(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    d: &Detail,
    raw: Signal<bool>,
    wide: bool,
    c: &MatterDetailCallbacks,
) -> View {
    let p = theme.get().palette();
    let heading = |name: &'static str| {
        text(name)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(p.graphite_soft)
            .text_size(px(11.5))
    };
    let mut col = view().flex_col().gap(px(8.)).child(heading(if wide {
        "任务目标与验收标准"
    } else {
        "一句话目标"
    }));
    let goal = d.goal.lines().find(|s| !s.is_empty()).unwrap_or(&d.title);
    col = col.child(
        text(goal.to_owned())
            .text_size(px(12.5))
            .line_height(px(18.))
            .text_color(p.graphite_base),
    );
    if !d.done_means.is_empty() {
        col = col.child(heading("完成标准"));
    }
    for (i, line) in d.done_means.iter().enumerate() {
        let status = d.criterion_status.get(i).map(String::as_str);
        let (icon, color) = match status {
            Some("met") => (Icon::Check, p.state_success),
            Some("waived") => (Icon::Minus, p.graphite_mute),
            _ => (Icon::Circle, p.graphite_mute),
        };
        col = col.child(
            view()
                .flex_row()
                .gap(px(6.))
                .child(peer_icon(icon, 14., color))
                .child(
                    view().flex_1().child(
                        text(if status == Some("waived") {
                            format!("{line}（已豁免）")
                        } else {
                            line.clone()
                        })
                        .text_size(px(12.))
                        .text_color(p.graphite_soft),
                    ),
                ),
        );
    }
    if !d.spec_markdown.is_empty() {
        let cleaned_md = peer_state_kernel::sanitize_spec_markdown_for_display(
            &d.spec_markdown,
            &d.title,
            &d.goal,
        );
        let raw_md = d.spec_markdown.clone();
        let has_cleaned = !cleaned_md.trim().is_empty();
        if has_cleaned {
            let md_show = cleaned_md.clone();
            col = col.child(heading("任务补充说明"));
            col = col.child(super::prose(theme, strings, &md_show));
        }
        col = col.child(
            crate::ui::controls::peer_pressable(theme, "查看原始指令", move || {
                raw.update(|v| *v = !*v)
            })
            .test_id("spec-raw-toggle")
            .px(px(4.))
            .py(px(2.))
            .rounded(px(crate::ui::theme::RADIUS_SM))
            .flex_row()
            .items_center()
            .gap(px(4.))
            .child(dynamic(move || {
                peer_icon(
                    if raw.get() {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    },
                    12.,
                    p.graphite_soft,
                )
            }))
            .child(
                text(move || {
                    if raw.get() {
                        "收起原始指令"
                    } else {
                        "查看原始指令"
                    }
                })
                .text_color(p.graphite_soft)
                .text_size(px(11.5)),
            ),
        );
        col = col.child(dynamic(move || {
            raw.get().then(|| super::prose(theme, strings, &raw_md))
        }));
    }
    if wide {
        let links = linked(d, c);
        if !links.is_empty() {
            col = col.child(heading("关联产物与工作树"));
        }
        for (icon, item, hint) in links {
            col = col.child(if item.disabled {
                view()
                    .label(hint.clone())
                    .tooltip(tooltip(theme, hint))
                    .flex_row()
                    .gap(px(6.))
                    .items_center()
                    .child(peer_icon(icon, 14., p.graphite_soft))
                    .child(
                        text(item.label)
                            .truncate()
                            .text_color(p.graphite_base)
                            .text_size(px(12.)),
                    )
            } else {
                crate::ui::controls::PeerSelectableRow::new(
                    theme,
                    crate::ui::controls::RowSurface::Paper,
                    hint.clone(),
                )
                .radius(7.0)
                .on_press(move || (item.action)())
                .build()
                .tooltip(tooltip(theme, hint))
                .px(px(6.))
                .py(px(4.))
                .flex_row()
                .gap(px(6.))
                .items_center()
                .child(peer_icon(icon, 14., p.graphite_soft))
                .child(
                    text(item.label)
                        .truncate()
                        .text_color(p.graphite_base)
                        .text_size(px(12.)),
                )
            });
        }
    }
    col.children(crate::ui::checkout::section(
        theme,
        crate::ui::i18n::Locale::ZhCn,
        &d.workspace_id,
        Some(&d.matter_id),
    ))
    .child(matter_composer::coordination(theme, d, None))
}
#[test]
fn count_only_collapsed_associations() {
    assert_eq!(hidden_count(3, true, 4, true), 5);
    assert_eq!(hidden_count(0, false, 0, false), 0);
    let mut d = Detail::default();
    assert_eq!(summary_label(&d), "任务说明");
    d.done_means = vec!["a".into(), "b".into()];
    d.criterion_status = vec!["met".into(), "open".into()];
    assert_eq!(summary_label(&d), "任务说明与验收 1/2");
}

#[test]
fn report_round_is_factual_and_uuid_does_not_leak() {
    let mut d = Detail::default();
    for i in 1..=2 {
        let id = format!("5b39a5e7-f182-4210-8ddc-0ad0231717a{i}");
        d.runs.push(crate::rpc::MatterRunItem {
            run_id: id.clone(),
            report_path: Some(format!("runs/{id}/report.md")),
            ..Default::default()
        });
        d.run_times
            .insert(id, (format!("2026-12-22T15:0{i}:00Z"), String::new()));
    }
    for (i, r) in d.runs.iter().enumerate() {
        let (name, hint) = file_label(&d, r.report_path.as_ref().unwrap());
        assert!(name.contains(&format!("第 {} 轮", i + 1)));
        assert!(!hint.contains(&r.run_id));
        assert_eq!(
            file_label(&d, &r.run_id).0,
            format!("第 {} 轮 · 任务附件", i + 1)
        );
    }
    assert_eq!(file_label(&d, "spec.md").0, "任务约定 spec.md");
}
