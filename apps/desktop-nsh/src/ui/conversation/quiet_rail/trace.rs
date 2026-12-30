//! Only public tool previews enter this view. Keep arguments out of summary rows.
use super::*;
use crate::rpc::conversation::trace_timing::TraceTiming;
use crate::ui::controls::recessed_input;
use serde_json::Value;
use std::collections::BTreeSet;
mod titles;

use titles::{preview, verb};

#[derive(Clone, PartialEq)]
pub(crate) struct PanelData {
    pub tone: StatusTone,
    pub timing: TraceTiming,
    pub steps: Vec<QuietStepItem>,
    pub running: bool,
    pub elapsed: Option<String>,
    pub bot: String,
    pub context: Option<String>,
}
fn canonical(s: &QuietStepItem) -> String {
    let name = s.tool_name.trim();
    if let Some(mcp) = name.strip_prefix("mcp__") {
        return mcp.replacen("__", "/", 1);
    }
    if name.contains('/') && !name.contains(' ') {
        return name.into();
    }
    let recorded =
        Some(s.trace.verb.as_str()).filter(|v| !matches!(*v, "" | "mcp" | "tool" | "acp.tool"));
    let key = recorded.unwrap_or(name);
    let raw = key
        .strip_prefix("acp.")
        .or_else(|| key.strip_prefix("claude."))
        .unwrap_or(key);
    match raw.to_ascii_lowercase().as_str() {
        "read" | "read_file" | "read_files" => "read".into(),
        "run_command"
        | "runcommand"
        | "codex.commandexecution"
        | "shell"
        | "execute"
        | "exec_command"
        | "bash" => "bash".into(),
        "search" | "search_files" | "search_text" | "grep" => "grep".into(),
        "edit" | "edit_file" | "apply_patch" | "multiedit" => "edit".into(),
        "write_file" | "write" => "write".into(),
        "thinking" | "reasoning" | "think" => "think".into(),
        _ => key.strip_prefix("browser_").unwrap_or(key).into(),
    }
}
fn target(raw: &str) -> String {
    let raw = raw.trim();
    let parsed = serde_json::from_str::<Value>(raw).ok();
    let text = match &parsed {
        Some(v) if v.is_object() => [
            "command",
            "cmd",
            "script",
            "query",
            "pattern",
            "path",
            "file",
            "file_path",
            "filePath",
            "directory",
            "title",
            "url",
            "id",
        ]
        .iter()
        .find_map(|k| v[*k].as_str().filter(|t| !t.is_empty()))
        .or_else(|| v["paths"][0].as_str())
        .unwrap_or_default(),
        Some(Value::String(v)) => v,
        _ if raw.starts_with(['{', '[']) || raw == "null" => "",
        _ => raw,
    };
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default();
    if line.starts_with(['{', '[']) {
        return String::new();
    }
    let line = if line.starts_with("cd ") {
        line.split_once("&&").map_or(line, |(_, cmd)| cmd.trim())
    } else {
        line
    };
    if line.starts_with('/') || line.get(1..3) == Some(":\\") {
        return format!(
            "…/{}",
            line.trim_end_matches('/')
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or_default()
        );
    }
    if let Some(url) = line
        .strip_prefix("https://")
        .or_else(|| line.strip_prefix("http://"))
    {
        return url
            .split(['?', '#'])
            .next()
            .unwrap_or_default()
            .rsplit('@')
            .next()
            .unwrap_or_default()
            .into();
    }
    sanitize_visible_prose(line)
}
fn summary_target(s: &QuietStepItem) -> String {
    [
        s.trace.command_preview.as_deref(),
        s.trace.target_summary.as_deref(),
        Some(&s.args_summary),
        s.trace.error_summary.as_deref(),
        Some(&s.result_summary),
    ]
    .into_iter()
    .flatten()
    .map(target)
    .find(|v| !v.is_empty())
    .unwrap_or_default()
}
fn icon(s: &QuietStepItem, v: &str) -> PeerIconName {
    use PeerIconName::*;
    if v.contains('/') {
        Wrench
    } else if matches!(s.status, QuietStepStatus::Failed | QuietStepStatus::Warning) {
        Warning
    } else if s.tool_name.starts_with("browser_") {
        Globe
    } else {
        match v {
            "read" | "write" | "edit" | "grep" | "glob" => FileText,
            "think" => Brain,
            _ => Terminal,
        }
    }
}
type Expanded = Signal<BTreeSet<String>>;
fn toggle(set: Expanded, key: &str) {
    set.update(|v| {
        if !v.remove(key) {
            v.insert(key.into());
        }
    })
}
fn row_key(s: &QuietStepItem, index: usize) -> String {
    if s.id.is_empty() {
        index.to_string()
    } else {
        s.id.clone()
    }
}
fn verb_label(v: &str, zh: bool) -> String {
    match (v, zh) {
        ("think", true) => "思考".into(),
        ("read", true) => "读取".into(),
        ("bash", true) => "命令".into(),
        ("grep", true) => "搜索".into(),
        ("edit", true) => "编辑".into(),
        ("write", true) => "写入".into(),
        ("think", false) => "Think".into(),
        ("read", false) => "Read".into(),
        ("bash", false) => "Command".into(),
        ("grep", false) => "Search".into(),
        ("edit", false) => "Edit".into(),
        ("write", false) => "Write".into(),
        _ => v.to_owned(),
    }
}

fn entry(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    s: &QuietStepItem,
    index: usize,
    open: Expanded,
    selected: Signal<Option<usize>>,
    jump: Signal<Option<usize>>,
) -> View {
    let p = theme.get().palette();
    let zh = strings.locale.is_zh();
    let v = verb(s);
    let v_display = verb_label(&v, zh);
    let label = preview(s);
    let duration = format_step_duration(s.duration_ms);
    let key = row_key(s, index);
    let highlight = selected.get() == Some(index);
    let id = key.clone();
    let expanded = computed(move || open.with(|v| v.contains(&id)));
    let mut row = crate::ui::controls::PeerSelectableRow::new(
        theme,
        crate::ui::controls::RowSurface::Paper,
        format!("{v_display} {}", index + 1),
    )
    .selected(highlight)
    .radius(8.0)
    .on_press(move || {
        selected.set(None);
        toggle(open, &key)
    })
    .build()
    .flex_row()
    .min_w_0()
    .items_center()
    .min_h(px(32.))
    .py(px(4.))
    .px(px(8.))
    .gap(px(6.))
    .when(highlight, |r| r.bg(p.control_fill))
    .when(s.status == QuietStepStatus::Failed, |r| {
        r.bg(p.state_danger_soft)
    })
    .test_id(&format!("process-step-{index}"))
    .when(highlight && jump.get_untracked() == Some(index), |row| {
        let target = element_ref();
        jump.set(None);
        let job = set_timeout(std::time::Duration::from_millis(32), move || {
            target.focus();
            target.reveal(
                nsh_core::RevealOptions::default()
                    .vertical(nsh_core::ScrollAlignment::Center)
                    .animated(false),
            );
        });
        cleanup(move || job.cancel());
        row.element_ref(&target).focusable(true)
    })
    .child(status_dot(tone_for_step(s.status), 6., None, p))
    .child(peer_icon(icon(s, &v), 13., p.graphite_soft))
    .child(
        text(v_display)
            .max_w(px(155.))
            .truncate()
            .text_size(px(11.))
            .text_color(p.graphite_base),
    )
    .child(
        text(label.clone())
            .flex_1()
            .min_w_0()
            .truncate()
            .text_size(px(11.))
            .text_color(p.graphite_soft),
    );
    if !duration.is_empty() {
        row = row.child(
            view().flex_shrink_0().child(
                text(duration)
                    .whitespace_nowrap()
                    .text_size(px(11.))
                    .text_color(p.graphite_soft),
            ),
        )
    }
    let tool = s.tool_name.clone();
    let args = sanitize_visible_prose(&s.args_summary);
    let result = sanitize_visible_prose(&s.result_summary);
    let error = s
        .trace
        .error_summary
        .as_deref()
        .map(sanitize_visible_prose)
        .unwrap_or_default();
    view()
        .w_full()
        .min_w_0()
        .flex_col()
        .child(row.child(dynamic(move || {
            peer_icon(
                if expanded.get() {
                    PeerIconName::ChevronDown
                } else {
                    PeerIconName::ChevronRight
                },
                12.,
                p.graphite_mute,
            )
        })))
        .child(when(
            move || expanded.get(),
            move || {
                let mut detail = view()
                    .ml(px(8.))
                    .min_w_0()
                    .flex_col()
                    .gap(px(5.))
                    .bg(p.paper_base)
                    .rounded(px(crate::ui::theme::RADIUS_CHIP))
                    .py(px(7.))
                    .px(px(9.));
                for (cn, en, copy, copy_en, value) in [
                    ("完整工具名", "Tool name", "复制工具名", "Copy tool", &tool),
                    (
                        if v == "bash" { "命令" } else { "目标" },
                        "Target",
                        "复制目标",
                        "Copy target",
                        &label,
                    ),
                    ("报错", "Error", "复制报错", "Copy error", &error),
                    ("调用参数", "Arguments", "复制参数", "Copy arguments", &args),
                    ("返回内容", "Result", "复制结果", "Copy result", &result),
                ] {
                    if value.trim().is_empty() || value.trim() == "{}" {
                        continue;
                    }
                    detail = detail
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(
                                    text(if zh { cn } else { en })
                                        .text_size(px(FONT_SIZE_MICRO))
                                        .text_color(p.graphite_soft),
                                )
                                .child(super::super::actions::copy_button(
                                    theme,
                                    strings,
                                    value.clone(),
                                    if zh { copy } else { copy_en },
                                )),
                        )
                        .child(
                            text(value.clone())
                                .w_full()
                                .min_w_0()
                                .text_size(px(FONT_SIZE_META))
                                .text_color(p.graphite_base),
                        );
                }
                detail
            },
        ))
}
fn chip(
    theme: Signal<FrostTheme>,
    title: String,
    selected: impl Fn() -> bool + 'static,
    press: impl Fn() + 'static,
) -> View {
    crate::ui::controls::peer_pressable(theme, title.clone(), press)
        .flex_row()
        .items_center()
        .rounded(px(crate::ui::theme::RADIUS_INSET))
        .px(px(8.))
        .py(px(4.))
        .focusable(true)
        .bg(move || {
            if selected() {
                theme.get().palette().control_fill
            } else {
                theme.get().palette().control_fill.opacity(0.)
            }
        })
        .child(
            text(title)
                .text_size(px(11.))
                .text_color(move || theme.get().palette().graphite_soft),
        )
}
fn matches_filter(s: &QuietStepItem, n: usize) -> bool {
    match n {
        1 => s.status == QuietStepStatus::Failed,
        2 => verb(s) == "bash",
        3 => verb(s) == "think",
        _ => true,
    }
}
fn readonly(s: &QuietStepItem) -> bool {
    s.status == QuietStepStatus::Done && matches!(verb(s).as_str(), "read" | "grep" | "glob")
}
fn sheet(theme: Signal<FrostTheme>) -> View {
    crate::ui::surface_effects::sheet(theme)
        .flex_col()
        .w_full()
        .min_w_0()
        .gap(px(8.))
        .rounded(px(crate::ui::theme::RADIUS_PANEL))
}
pub(crate) static TRACE_ROW_MOUNT_COUNT: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

#[derive(Clone, PartialEq, Eq)]
enum TraceDisplayRow {
    Group {
        key: String,
        start: usize,
        count: usize,
    },
    Step {
        key: String,
        index: usize,
    },
}

impl TraceDisplayRow {
    fn key(&self) -> &str {
        match self {
            Self::Group { key, .. } | Self::Step { key, .. } => key,
        }
    }
}

pub(super) fn show_steps(steps: &[QuietStepItem]) -> bool {
    !steps.is_empty()
}
pub(super) fn body(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    data: Memo<Option<PanelData>>,
    wide: Option<(Signal<bool>, ElementRef)>,
) -> View {
    let zh = strings.locale.is_zh();
    let tr = move |cn: &'static str, en: &'static str| if zh { cn } else { en };
    let filter = signal(0usize);
    let query = signal(String::new());
    let all = signal(wide.is_none());
    if let Some((show, _)) = wide {
        effect(move || {
            if show.get() {
                all.set(true)
            }
        });
    }
    let open = signal(BTreeSet::new());
    let groups = signal(BTreeSet::new());
    let selected = signal(None::<usize>);
    let jump = signal(None::<usize>);
    let trace_list_ref = element_ref();
    let select = move |i: usize| {
        if let Some(key) = data.with_untracked(|d| d.as_ref()?.steps.get(i).map(|s| row_key(s, i)))
        {
            filter.set(0);
            query.set(String::new());
            all.set(true);
            jump.set(Some(i));
            open.update(|v| {
                v.insert(key);
            });
            selected.set(Some(i));
            if let Ok(idx_u32) = u32::try_from(i) {
                trace_list_ref.scroll_to_index(idx_u32, percentage(0.35), px(0.), false);
            }
        }
    };
    let now = || nsh_core::time::unix_ms() as u64;
    let time = signal(now());
    let live_start = computed(move || {
        data.with(|d| {
            let d = d.as_ref()?;
            d.timing.live_origin(d.running)
        })
    });
    effect(move || {
        if let Some(start) = live_start.get() {
            let wall = now();
            let at = nsh_core::time::now();
            time.set(wall);
            let task = spawn(async move {
                loop {
                    let t = wall.saturating_add(
                        nsh_core::time::now()
                            .saturating_duration_since(at)
                            .as_millis() as u64,
                    );
                    time.set(t);
                    timer(std::time::Duration::from_millis(
                        1000 - t.saturating_sub(start) % 1000,
                    ))
                    .await;
                }
            });
            cleanup(move || task.cancel());
        }
    });
    let header = sheet(theme)
        .style_with(move |s| {
            if data.with(Option::is_some) {
                s
            } else {
                s.hidden()
            }
        })
        .test_id("trace-overview")
        .px(px(14.))
        .py(px(12.))
        .gap(px(7.))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(5.))
                .child(dynamic(move || {
                    let Some(d) = data.get() else { return view() };
                    let p = theme.get().palette();
                    let tone = d.tone;
                    let state = match tone {
                        StatusTone::Error | StatusTone::Warning => tr("有异常", "Issues"),
                        StatusTone::Running => tr("运行中", "Running"),
                        StatusTone::Success => tr("已完成", "Completed"),
                        _ => tr("已停止", "Stopped"),
                    };
                    view()
                        .flex_1()
                        .min_w_0()
                        .flex_row()
                        .items_center()
                        .gap(px(7.))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(4.))
                                .rounded(px(crate::ui::theme::RADIUS_INSET))
                                .px(px(7.))
                                .py(px(4.))
                                .bg(p.status_soft_bg(tone))
                                .child(status_dot(tone, 6., None, p))
                                .child(
                                    text(state)
                                        .text_size(px(11.))
                                        .text_color(p.status_color(tone)),
                                ),
                        )
                        .child(
                            text(d.bot)
                                .truncate()
                                .text_color(p.graphite_base)
                                .text_size(px(13.)),
                        )
                }))
                .when_some(wide, |r, (show, anchor)| {
                    r.child(
                        chip(
                            theme,
                            tr("宽画布", "Wide view").into(),
                            move || show.get(),
                            move || show.update(|v| *v = !*v),
                        )
                        .element_ref(&anchor),
                    )
                }),
        )
        .child(dynamic(move || {
            let Some(d) = data.get() else { return view() };
            let summary = summary(strings, &d.steps);
            let desc = move || {
                let mut line = summary.clone();
                data.with(|data| {
                    if let Some(d) = data {
                        if let Some(t) =
                            waterfall::elapsed(d, time.get()).or_else(|| d.elapsed.clone())
                        {
                            line.push_str(&format!(" · {t}"));
                        } else {
                            line.push_str(tr(" · 总耗时未记录", " · Time not recorded"));
                        }
                        if let Some(t) = d.context.as_ref() {
                            line.push_str(&format!(" · {} {t}", tr("上下文", "Context")));
                        }
                    }
                });
                line
            };
            let mut chips = view().flex_row().flex_wrap().gap(px(3.));
            for n in 0..4 {
                let count = d.steps.iter().filter(|s| matches_filter(s, n)).count();
                if count == 0 {
                    continue;
                }
                let title = match n {
                    0 => format!("{} {count}", tr("全部", "All")),
                    1 => format!("{count} {}", tr("处失败", "failed")),
                    2 => format!("{count} {}", tr("条命令", "commands")),
                    _ => format!("{count} {}", tr("段思考", "thoughts")),
                };
                chips = chips.child(chip(
                    theme,
                    title,
                    move || filter.get() == n,
                    move || {
                        selected.set(None);
                        filter.set(n)
                    },
                ))
            }
            view()
                .flex_col()
                .gap(px(7.))
                .child(
                    text(desc)
                        .text_size(px(12.))
                        .text_color(move || theme.get().palette().graphite_soft),
                )
                .child(waterfall::waterfall(theme, zh, data, time, select))
                .child(chips)
        }));
    let display_rows = computed(move || {
        let mut out: Vec<TraceDisplayRow> = Vec::new();
        let Some(d) = data.get() else { return out };
        let term = query.get().trim().to_lowercase();
        let f = filter.get();
        let fold = !all.get() && term.is_empty() && f == 0;
        let mut i = 0;
        while i < d.steps.len() {
            let s = &d.steps[i];
            if fold && readonly(s) {
                let n = d.steps[i..].iter().take_while(|s| readonly(s)).count();
                if n >= 2 {
                    let k = format!("group-{i}");
                    let shown = groups.with(|v: &BTreeSet<String>| v.contains(&k));
                    out.push(TraceDisplayRow::Group {
                        key: k,
                        start: i,
                        count: n,
                    });
                    if shown {
                        for j in i..i + n {
                            out.push(TraceDisplayRow::Step {
                                key: format!("step-{}", row_key(&d.steps[j], j)),
                                index: j,
                            });
                        }
                    }
                    i += n;
                    continue;
                }
            }
            if matches_filter(s, f)
                && (term.is_empty()
                    || format!(
                        "{} {} {} {} {:?}",
                        verb(s),
                        s.tool_name,
                        s.args_summary,
                        s.result_summary,
                        s.trace
                    )
                    .to_lowercase()
                    .contains(&term))
            {
                out.push(TraceDisplayRow::Step {
                    key: format!("step-{}", row_key(s, i)),
                    index: i,
                });
            }
            i += 1;
        }
        out
    });
    let virtual_rows = nsh_core::element::list(
        move || display_rows.with(Vec::len),
        move |at: Position| {
            TRACE_ROW_MOUNT_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            #[cfg(test)]
            if let Some(probe) = use_context::<crate::ui::runtime_fields::MountProbe>() {
                probe
                    .trace_row_mounts
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            let row_item =
                computed(move || display_rows.with(|rows| rows.get(at.index()).cloned()));
            view().w_full().min_w_0().pb(px(2.)).child(dynamic(move || {
                let Some(row) = row_item.get() else {
                    return view();
                };
                match row {
                    TraceDisplayRow::Group { key, count, .. } => {
                        let k_toggle = key.clone();
                        let label = if zh {
                            format!("已查看 {count} 处文件或代码定义，未作修改")
                        } else {
                            format!("Viewed {count} files or definitions without changes")
                        };
                        chip(
                            theme,
                            label,
                            move || groups.with(|v: &BTreeSet<String>| v.contains(&key)),
                            move || toggle(groups, &k_toggle),
                        )
                    }
                    TraceDisplayRow::Step { index, .. } => {
                        let step_opt = data.with(|d| d.as_ref()?.steps.get(index).cloned());
                        let Some(step) = step_opt else {
                            return view();
                        };
                        entry(theme, strings, &step, index, open, selected, jump)
                    }
                }
            }))
        },
    )
    .test_id("trace-virtual-list")
    .element_ref(&trace_list_ref)
    .key_at(move |idx| {
        display_rows.with(|rows| {
            rows.get(idx)
                .map(|r| (false, r.key().to_owned()))
                .unwrap_or_else(|| (false, format!("trace-{idx}")))
        })
    })
    .estimated_item_size(px(36.))
    .flex_1()
    .min_h_0()
    .w_full();

    let tools = computed(move || data.with(|d| d.as_ref().is_some_and(|d| d.steps.len() >= 4)));
    let rows = sheet(theme)
        .style_with(move |s| {
            if data.with(|d| d.as_ref().is_some_and(|d| show_steps(&d.steps))) {
                s
            } else {
                s.hidden()
            }
        })
        .flex_1()
        .min_h_0()
        .p(px(10.))
        .child(when(
            move || tools.get(),
            move || {
                let title = tr("搜索命令、文件、报错码…", "Search commands, files, errors…");
                view()
                    .flex_col()
                    .flex_shrink_0()
                    .gap(px(6.))
                    .child(recessed_input(
                        theme,
                        move || query.get(),
                        title,
                        title,
                        move |v| {
                            selected.set(None);
                            query.set(v.into())
                        },
                    ))
                    .child(
                        view()
                            .flex_row()
                            .gap(px(3.))
                            .child(chip(
                                theme,
                                tr("概要折叠", "Summary").into(),
                                move || !all.get(),
                                move || {
                                    selected.set(None);
                                    all.set(false)
                                },
                            ))
                            .child(chip(
                                theme,
                                tr("全部事件", "All events").into(),
                                move || all.get(),
                                move || all.set(true),
                            )),
                    )
            },
        ))
        .child(virtual_rows);
    view()
        .flex_1()
        .min_h_0()
        .w_full()
        .flex_col()
        .gap(px(10.))
        .pb(px(4.))
        .child(header.flex_shrink_0())
        .child(rows)
}

#[test]
fn human_targets() {
    assert_eq!(
        target(r#"{"command":"cd /tmp && cargo test\nmore"}"#),
        "cargo test"
    );
    assert_eq!(target(r#"{"path":"/Users/test/src/foo.rs"}"#), "…/foo.rs");
    assert_eq!(target(r#"{"query":"hello"}"#), "hello");
    assert_eq!(target("{}"), "");
    assert_eq!(target(r#"{"path":"truncated"#), "");
    assert_eq!(verb_label("think", true), "思考");
    assert_eq!(verb_label("read", true), "读取");
    assert_eq!(verb_label("bash", true), "命令");
}

#[test]
fn antigravity_titles_and_readonly_folding() {
    use PeerIconName::*;
    for (prefix, want) in [
        ("File", "read"),
        ("Read", "read"),
        ("View", "read"),
        ("Open", "read"),
        ("Edit", "edit"),
        ("Patch", "edit"),
        ("Write", "write"),
        ("Create", "write"),
    ] {
        let s = QuietStepItem {
            tool_name: format!("{prefix} ../../../.gemini/antigravity-cli/mcp/matter_spec.json"),
            args_summary: r#"{"path":"../../../.gemini/antigravity-cli/mcp/matter_spec.json"}"#
                .into(),
            status: QuietStepStatus::Done,
            ..Default::default()
        };
        assert_eq!(verb(&s), want);
        assert_eq!(preview(&s), "…/matter_spec.json");
        assert_eq!(icon(&s, want), FileText);
        assert_eq!(readonly(&s), want == "read");
    }
    for title in [
        "MCP Tool worker_start",
        "MCP Tool matter_read",
        "MCP: worker_start",
    ] {
        let mut s = QuietStepItem {
            tool_name: title.into(),
            args_summary: "{}".into(),
            ..Default::default()
        };
        assert_eq!(
            verb(&s),
            format!("mcp/{}", title.split_whitespace().last().unwrap())
        );
        assert_eq!(preview(&s), "");
        assert_eq!(icon(&s, &verb(&s)), Wrench);
        s.args_summary = r#"{"matterId":"m65"}"#.into();
        assert_eq!(preview(&s), "m65");
    }
    for cmd in ["rg", "grep", "ripgrep"] {
        let s = QuietStepItem {
            tool_name: format!(r#"{cmd} -n "spec_ref|specRef" /Users/test/Peer-Agent"#),
            status: QuietStepStatus::Done,
            ..Default::default()
        };
        assert_eq!(verb(&s), "grep");
        assert_eq!(preview(&s), r#""spec_ref|specRef""#);
        assert!(readonly(&s));
        assert_eq!(icon(&s, &verb(&s)), FileText);
    }
    for cmd in [
        "ls -la", "ls", "git", "cargo", "cat", "find", "sed", "python3", "sh",
    ] {
        let s = QuietStepItem {
            tool_name: format!("{cmd} /Users/test/Peer-Agent"),
            ..Default::default()
        };
        assert_eq!(verb(&s), "bash");
        assert_eq!(preview(&s), format!("{cmd} …/Peer-Agent"));
        assert_eq!(icon(&s, &verb(&s)), Terminal);
    }
}

mod waterfall;
