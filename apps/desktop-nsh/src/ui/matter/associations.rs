//! Compact links use the same route identity as the main-stage inspector.
use super::*;
use crate::{
    rpc::MatterDetailSnapshot as Detail,
    ui::{
        airspace::OverlayAirspaceCoordinator,
        icons::{PeerIconName as Icon, peer_icon},
        native_menu::{self, Anchor, Item},
        theme::card_shadow,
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
    .rounded(px(7.))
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
        .rounded(px(7.))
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
fn hidden_count(runs: usize, active: bool, links: usize, featured: bool) -> usize {
    runs + links - usize::from(active) - usize::from(featured)
}
pub(super) fn strip(
    theme: Signal<FrostTheme>,
    d: &Detail,
    air: OverlayAirspaceCoordinator,
    c: &MatterDetailCallbacks,
) -> View {
    let t = theme.get();
    let p = t.palette();
    let mut links = linked(d, c);
    let live = d
        .active_runs()
        .into_iter()
        .find(|r| r.state != "stopping")
        .or_else(|| d.active_runs().first().copied());
    let primary = links.iter().position(|(_, item, _)| !item.disabled);
    let hidden = hidden_count(d.runs.len(), live.is_some(), links.len(), primary.is_some())
        .saturating_sub(d.runs.len().min(2) - usize::from(live.is_some()));
    if d.runs.is_empty() && primary.is_none() && hidden == 0 {
        return view();
    }
    let chip = |run: Option<&str>| {
        let selected = run.is_some() && run == c.selected_run.as_deref();
        let node = view()
            .flex_row()
            .items_center()
            .h(px(25.))
            .min_w_0()
            .px(px(7.))
            .gap(px(4.))
            .rounded(px(8.))
            .bg(p.paper_raised)
            .shadow(card_shadow(t));
        if selected {
            node.border_1().border_color(p.graphite_mute)
        } else {
            node
        }
    };
    let name = |v: String| {
        view().flex_1().min_w_0().child(
            text(v)
                .truncate()
                .text_color(p.graphite_base)
                .text_size(px(11.5)),
        )
    };
    let mut strip = view().flex_row().items_center().gap(px(6.)).h(px(26.));
    if let Some(r) = live {
        let select = c.on_select_run.clone();
        let route = r.route_key(&d.workspace_id);
        let stop = c.focus.on_stop_run.clone();
        let sid = r.session_id.clone();
        let mut node = chip(Some(&r.run_id)).flex_1().child(
            crate::ui::controls::peer_pressable(theme, "查看执行现场", move || {
                select(route.clone())
            })
            .test_id("active-run-workspace-chip")
            .flex_1()
            .min_w_0()
            .h(px(20.))
            .px(px(4.))
            .rounded(px(5.))
            .flex_row()
            .items_center()
            .gap(px(5.))
            .child(crate::ui::controls::spinner(13., p.state_info))
            .child(name(r.role_label.clone())),
        );
        if !sid.is_empty() && r.state != "stopping" {
            node = node.child(
                crate::ui::controls::icon_button(
                    theme,
                    Icon::Stop,
                    11.,
                    18.,
                    "停止本轮执行",
                    || false,
                    move || stop(sid.clone()),
                )
                .test_id("active-run-stop-btn")
                .rounded(px(5.)),
            );
        }
        strip = strip.child(node);
    }
    for r in d
        .runs
        .iter()
        .filter(|r| live.is_none_or(|active| active.run_id != r.run_id))
        .take(2 - usize::from(live.is_some()))
    {
        let select = c.on_select_run.clone();
        let key = r.route_key(&d.workspace_id);
        let (icon, color) = if r.is_failed() {
            (Icon::Warning, p.state_danger)
        } else if matches!(
            r.state.as_str(),
            "completed" | "done" | "succeeded" | "delivered"
        ) {
            (Icon::Check, p.state_success)
        } else {
            (Icon::Clock, p.graphite_mute)
        };
        strip = strip.child(
            crate::ui::controls::peer_pressable(theme, r.role_label.clone(), move || {
                select(key.clone())
            })
            .test_id("history-run-chip")
            .flex_1()
            .min_w_0()
            .h(px(24.))
            .px(px(7.))
            .rounded(px(8.))
            .bg(p.control_fill)
            .flex_row()
            .items_center()
            .gap(px(5.))
            .child(peer_icon(icon, 13., color))
            .child(name(r.role_label.clone())),
        );
    }
    if let Some(i) = primary {
        let (icon, item, hint) = &links[i];
        let open = item.action.clone();
        strip = strip.child(
            crate::ui::controls::peer_pressable(theme, hint.clone(), move || open())
                .flex_1()
                .min_w_0()
                .h(px(24.))
                .px(px(7.))
                .rounded(px(8.))
                .bg(p.control_fill)
                .flex_row()
                .items_center()
                .gap(px(5.))
                .tooltip(tooltip(theme, hint.clone()))
                .child(peer_icon(*icon, 13., p.graphite_soft))
                .child(name(item.label.clone())),
        );
    }
    if hidden > 0 {
        let mut items = Vec::new();
        for r in &d.runs {
            let route = r.route_key(&d.workspace_id);
            let select = c.on_select_run.clone();
            items.push(Item::new(
                format!(
                    "{} · {}",
                    if r.is_active() {
                        "运行中"
                    } else {
                        "历史运行"
                    },
                    r.role_label
                ),
                move || select(route.clone()),
            ));
        }
        items.extend(links.drain(..).map(|(_, i, _)| i));
        strip = strip.child(
            menu_button(air, "全部关联", items)
                .px(px(8.))
                .h(px(24.))
                .rounded(px(8.))
                .bg(p.control_hover)
                .child(
                    text(format!("+{hidden}"))
                        .text_size(px(11.5))
                        .text_color(p.graphite_soft),
                ),
        );
    }
    strip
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
        let md = d.spec_markdown.clone();
        if wide {
            col = col.child(heading("任务书原文（spec.md）"));
        } else {
            col = col.child(
                crate::ui::controls::peer_pressable(theme, "任务书原文", move || {
                    raw.update(|v| *v = !*v)
                })
                .self_start()
                .px(px(4.))
                .py(px(2.))
                .rounded(px(6.))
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
                            "收起任务书原文（spec.md）"
                        } else {
                            "展开任务书原文（spec.md）"
                        }
                    })
                    .text_color(p.graphite_soft)
                    .text_size(px(11.5)),
                ),
            );
        }
        col = col.child(dynamic(move || {
            (wide || raw.get()).then(|| super::prose(theme, strings, &md))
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
