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
    view()
        .element_ref(&button)
        .flex_row()
        .items_center()
        .gap(px(4.))
        .cursor_pointer()
        .label(label)
        .on_press(move || {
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
}
pub(super) fn action(
    theme: Signal<FrostTheme>,
    name: impl Into<String>,
    cb: impl Fn() + 'static,
) -> View {
    let name = name.into();
    let p = theme.get().palette();
    view()
        .px(px(7.))
        .py(px(4.))
        .rounded(px(7.))
        .bg(p.paper_raised)
        .hover(move |s| s.bg(p.control_hover))
        .cursor_pointer()
        .label(name.clone())
        .on_press(cb)
        .child(text(name).text_size(px(11.5)).text_color(p.graphite_base))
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
fn linked(d: &Detail, c: &MatterDetailCallbacks) -> Vec<(Icon, Item)> {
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
        links.push((Icon::GitBranch, Item::new(name, move || open(None))));
    }
    for run in &d.runs {
        if let Some(path) = &run.worktree_path
            && d.worktree_facts
                .as_ref()
                .and_then(|w| w.worktree_path.as_ref())
                != Some(path)
        {
            let name = path.rsplit('/').next().unwrap_or(path).to_owned();
            if !links.iter().any(|(_, i)| i.label == name) {
                let open = c.focus.on_open_diff.clone();
                links.push((Icon::GitBranch, Item::new(name, move || open(None))));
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
            links.push((
                Icon::FileText,
                Item::new(path.clone(), move || open(path.clone())),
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
        links.push((Icon::Globe, item));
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
    let primary = links.iter().position(|(_, item)| !item.disabled);
    let hidden = hidden_count(d.runs.len(), live.is_some(), links.len(), primary.is_some());
    if live.is_none() && primary.is_none() && hidden == 0 {
        return view();
    }
    let chip = || {
        view()
            .flex_row()
            .items_center()
            .h(px(25.))
            .min_w_0()
            .px(px(7.))
            .gap(px(4.))
            .rounded(px(8.))
            .bg(p.paper_raised)
            .shadow(card_shadow(t))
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
        let mut node = chip().flex_1().child(
            view()
                .flex_1()
                .min_w_0()
                .flex_row()
                .items_center()
                .gap(px(5.))
                .cursor_pointer()
                .label("查看执行现场")
                .on_press(move || select(route.clone()))
                .child(crate::ui::settings::usage::loading_motion(
                    peer_icon(Icon::Loader, 13., p.state_info),
                    true,
                ))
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
                .bg(p.control_hover),
            );
        }
        strip = strip.child(node);
    }
    if let Some(i) = primary {
        let (icon, item) = &links[i];
        let open = item.action.clone();
        strip = strip.child(
            chip()
                .flex_1()
                .cursor_pointer()
                .label(item.label.clone())
                .on_press(move || open())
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
        items.extend(links.drain(..).map(|(_, i)| i));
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
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .label("任务书原文")
                    .cursor_pointer()
                    .on_press(move || raw.update(|v| *v = !*v))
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
        for (icon, item) in links {
            let row = view()
                .flex_row()
                .gap(px(6.))
                .items_center()
                .child(peer_icon(icon, 14., p.graphite_soft))
                .child(
                    text(item.label)
                        .truncate()
                        .text_color(p.graphite_base)
                        .text_size(px(12.)),
                );
            col = col.child(if item.disabled {
                row
            } else {
                row.cursor_pointer().on_press(move || (item.action)())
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
