use super::*;
use crate::{
    BotRowView, BotShellView, TuiPalette, clip_bot_line, compact_workspace_path,
    coordination::CoordinationView, display_width, render_markdown_themed, terminal_text,
};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap},
};

fn fit(text: &str, cols: u16) -> String {
    clip_bot_line(&terminal_text(text), usize::from(cols))
}

fn fg(color: Color) -> Style {
    Style::new().fg(color)
}

pub(crate) fn animation_status(status: &str, tick: usize, p: &TuiPalette) -> (&'static str, Color) {
    const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    match status.to_ascii_lowercase().as_str() {
        "passed" | "completed" | "delivered" | "success" | "succeeded" | "accepted" | "done" => {
            ("✓", p.success)
        }
        "failed" | "error" | "denied" | "interrupted" => ("✕", p.danger),
        "doing" | "running" | "in_progress" | "starting" | "verifying" | "working" => {
            (SPINNER[tick % SPINNER.len()], p.info)
        }
        "waiting_user" | "waiting_approval" | "waiting_input" | "in_review" => ("◌", p.warning),
        "waiting" | "pending" | "blocked" | "queued" | "waiting_agent" => ("◌", p.subtle),
        "cancelled" | "canceled" => ("○", p.subtle),
        _ => ("·", p.muted),
    }
}

fn label(status: &str, zh: bool) -> &str {
    match (status, zh) {
        ("verifying", true) => "核验中",
        ("verifying", false) => "Verifying",
        ("accepted", true) => "已签收",
        ("accepted", false) => "Accepted",
        ("completed", false) => "Completed",
        ("succeeded", false) => "Succeeded",
        ("queued", false) => "Queued",
        ("working", false) => "Working",
        ("waiting_input", false) => "Waiting",
        ("in_review", false) => "In review",
        ("done", false) => "Done",
        (_, false) => status,
        ("queued", true) => "排队中",
        ("working", true) => "执行中",
        ("waiting_input", true) => "等待输入",
        ("in_review", true) => "待验收",
        ("done", true) => "已完成",
        ("doing" | "running" | "in_progress" | "starting", true) => "进行中",
        ("waiting" | "waiting_agent", true) => "等待中",
        ("blocked", true) => "隔离受阻",
        ("waiting_user" | "waiting_approval", true) => "等你处理",
        ("pending", true) => "待处理",
        ("cancelled" | "canceled", true) => "已取消",
        ("failed" | "error", true) => "失败",
        ("denied", true) => "已拒绝",
        ("interrupted", true) => "已中断",
        ("delivered", true) => "已交付",
        ("passed" | "completed" | "success" | "succeeded", true) => "已完成",
        _ => status,
    }
}

fn split_line(spans: Vec<Span<'static>>, right: Span<'static>, area: Rect) -> Line<'static> {
    let left = spans.iter().map(Span::width).sum::<usize>();
    let gap = usize::from(area.width).saturating_sub(left + right.width());
    let mut spans = spans;
    spans.push(Span::raw(" ".repeat(gap)));
    spans.push(right);
    Line::from(spans)
}

fn middle_path(raw: &str, width: usize) -> String {
    let path = compact_workspace_path(raw);
    if display_width(&path) <= width {
        return path;
    }
    let root = if path.starts_with("~/") {
        "~/…/"
    } else {
        "…/"
    };
    let tail = path.rsplit(['/', '\\']).next().unwrap_or(&path);
    if width <= display_width(root) {
        return clip_bot_line(&path, width);
    }
    format!("{root}{}", clip_bot_line(tail, width - display_width(root)))
}

pub(crate) fn topbar(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &BotShellView<'_>,
    frost: &FrostView<'_>,
) {
    let p = view.palette;
    let zh = view.locale.is_zh();
    let (host, color) = match (view.is_host, view.lease_banner == Some("desktop"), zh) {
        (true, _, true) => ("● 本机执行", p.success),
        (true, _, false) => ("● Local execution", p.success),
        (false, true, true) => ("● Desktop 托管", p.warning),
        (false, false, true) => ("● 他端托管", p.warning),
        (false, true, false) => ("● Desktop hosted", p.warning),
        (false, false, false) => ("● Remote host", p.warning),
    };
    let right = Span::styled(host, fg(color).bg(p.panel_raised));
    let budget = usize::from(area.width).saturating_sub(right.width() + 2);
    let mut bus = Vec::new();
    let mut bus_budget = budget.saturating_sub(18);
    if let Some(lease) = &frost.host_lease {
        let icon = if view.ascii { "*" } else { "⚡" };
        let remaining = if lease.draining {
            if zh && !view.ascii {
                "清场中"
            } else {
                "Draining"
            }
            .to_owned()
        } else {
            format!(
                "{:02}:{:02}",
                lease.remaining_seconds / 60,
                lease.remaining_seconds % 60
            )
        };
        let full = format!(
            "{icon} {}·{} {remaining}  ",
            lease.resource,
            terminal_text(lease.holder)
        );
        let short = format!("{icon} {} {remaining}  ", lease.short_resource);
        let status = if area.width >= 90 && !view.ascii && display_width(&full) <= bus_budget {
            full
        } else if view.ascii && area.width >= 90 {
            let ascii = format!(
                "{icon} {} {} {remaining}  ",
                lease.short_resource,
                terminal_text(lease.holder)
            );
            if display_width(&ascii) <= bus_budget {
                ascii
            } else {
                short
            }
        } else {
            short
        };
        if display_width(&status) <= bus_budget {
            bus_budget -= display_width(&status);
            bus.push(Span::styled(
                status,
                fg(if lease.draining { p.warning } else { p.info }),
            ));
        }
    }
    if frost.bus_muted {
        let label = if view.ascii || area.width < 90 {
            "[muted]  "
        } else if zh {
            "⊘ 总线已静音  "
        } else {
            "⊘ Bus muted  "
        };
        if display_width(label) <= bus_budget {
            bus.push(Span::styled(label, fg(p.subtle)));
        }
    }
    let bus_width = bus.iter().map(Span::width).sum::<usize>();
    let budget = budget.saturating_sub(bus_width);
    let name = terminal_text(view.active_bot_name.unwrap_or("Peer"));
    let name = clip_bot_line(&name, budget.saturating_sub(10).min(28));
    let brand = format!(" Peer · {name}");
    let mut spans = vec![
        Span::styled("◆", fg(p.info)),
        Span::styled(brand, fg(p.text).add_modifier(Modifier::BOLD)),
    ];
    let rest = budget.saturating_sub(spans.iter().map(Span::width).sum::<usize>());
    let separator = if frost.page.is_chat() { "  " } else { " " };
    let rest = rest.saturating_sub(display_width(separator));
    let breadcrumb = if view.ascii { ">" } else { "›" };
    let trail = match frost.page {
        FrostPage::Chat => view
            .workspace_path
            .map(|path| middle_path(path, rest))
            .unwrap_or_default(),
        FrostPage::Matter(detail) => format!(" {breadcrumb} #{} {}", detail.number, detail.title),
        FrostPage::Run(detail, run) => {
            let role = format!(
                " {breadcrumb} {}{}",
                if view.ascii { "" } else { "🐱 " },
                clip_bot_line(&terminal_text(&run.role), rest.saturating_sub(10).min(24))
            );
            let title = clip_bot_line(
                &format!(
                    " {breadcrumb} #{} {}",
                    detail.number,
                    terminal_text(&detail.title)
                ),
                rest.saturating_sub(display_width(&role)),
            );
            format!("{title}{role}")
        }
    };
    spans.push(Span::raw(separator));
    spans.push(Span::styled(
        clip_bot_line(&terminal_text(&trail), rest),
        fg(p.text_soft),
    ));
    let left = spans.iter().map(Span::width).sum::<usize>();
    if bus.is_empty() {
        frame.render_widget(Paragraph::new(split_line(spans, right, area)), area);
    } else {
        let gap = usize::from(area.width).saturating_sub(left + bus_width + right.width());
        spans.push(Span::raw(" ".repeat(gap)));
        spans.extend(bus);
        spans.push(right);
        frame.render_widget(Paragraph::new(Line::from(spans)), area);
    }
}

pub(crate) fn lease_notice(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &BotShellView<'_>,
    notice: Option<&str>,
) {
    let p = view.palette;
    let msg = notice.unwrap_or(
        match (view.lease_banner == Some("desktop"), view.locale.is_zh()) {
            (true, true) => "桌面端当前持有执行权 · 仍可直接发消息，按 Ctrl+T 或 /takeover 接管",
            (false, true) => "他端当前持有执行权 · 仍可直接发消息，按 Ctrl+T 或 /takeover 接管",
            (true, false) => {
                "Desktop holds execution · You can still send messages · Ctrl+T or /takeover"
            }
            (false, false) => {
                "Another host holds execution · You can still send messages · Ctrl+T or /takeover"
            }
        },
    );
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("⏐ ", fg(p.warning)),
            Span::styled(fit(msg, area.width.saturating_sub(2)), fg(p.text_soft)),
        ])),
        area,
    );
}

pub(crate) fn composer_title(view: &BotShellView<'_>, frost: &FrostView<'_>, width: u16) -> String {
    let zh = view.locale.is_zh();
    let title = match frost.page {
        FrostPage::Chat => format!(
            " {} {} ",
            if zh { "发给" } else { "To" },
            view.active_bot_name.unwrap_or("Peer")
        ),
        FrostPage::Matter(detail) | FrostPage::Run(detail, _) => {
            if let Some((cn, en)) = frost.compose_label {
                format!(" {} · #{} ", if zh { cn } else { en }, detail.number)
            } else {
                format!(
                    " {} {} · {} #{} ",
                    if zh { "发给" } else { "To" },
                    view.active_bot_name.unwrap_or("Peer"),
                    if zh { "任务书" } else { "Matter" },
                    detail.number
                )
            }
        }
    };
    format!(" {} ", fit(&title, width.saturating_sub(4)))
}

pub(crate) fn touch_bar(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &BotShellView<'_>,
    frost: &FrostView<'_>,
) {
    let p = view.palette;
    let zh = view.locale.is_zh();
    let spans = vec![Span::styled(work_counts(frost.work, zh), fg(p.text_soft))];
    let hint = match (frost.page, zh) {
        (FrostPage::Run(..), true) if frost.can_stop_run => "c 协同记录 · Ctrl+X 停止 · Esc 返回",
        (FrostPage::Run(..), false) if frost.can_stop_run => {
            "c Coordination · Ctrl+X Stop · Esc Back"
        }
        (FrostPage::Run(..), true) => "c 协同记录 · Esc 返回",
        (FrostPage::Run(..), false) => "c Coordination · Esc Back",
        (FrostPage::Matter(_), true) => "Tab 输入 · Ctrl+N 静默备注 · Ctrl+R 自由回答",
        (FrostPage::Matter(_), false) => "Tab Input · Ctrl+N Note · Ctrl+R Free answer",
        (_, true) => "Tab 切工作现场 · F4 面板 · Ctrl+B 切Bot",
        (_, false) => "Tab Focus · F4 Work · Ctrl+B Bots",
    };
    let left = spans.iter().map(Span::width).sum::<usize>();
    let right = Span::styled(
        clip_bot_line(hint, usize::from(area.width).saturating_sub(left + 2)),
        fg(p.muted),
    );
    frame.render_widget(Paragraph::new(split_line(spans, right, area)), area);
}

pub(crate) fn status_bar(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &BotShellView<'_>,
    frost: &FrostView<'_>,
) {
    let p = view.palette;
    let right = [
        view.model_badge,
        view.effort_badge,
        if view.locale.is_zh() {
            "? 快捷键"
        } else {
            "? Shortcuts"
        },
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" · ");
    let right = fit(&right, area.width.saturating_sub(12));
    let left = [view.active_bot_name.unwrap_or("Peer"), frost.branch]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    let left = clip_bot_line(
        &terminal_text(&left),
        usize::from(area.width).saturating_sub(display_width(&right) + 2),
    );
    frame.render_widget(
        Paragraph::new(split_line(
            vec![Span::styled(left, fg(p.text_soft))],
            Span::styled(right, fg(p.muted)),
            area,
        )),
        area,
    );
}

fn work_counts(work: &WorkView, zh: bool) -> String {
    [
        (
            MatterGroup::NeedsYou,
            if zh {
                "待确认"
            } else {
                "Pending Confirmation"
            },
        ),
        (
            MatterGroup::Active,
            if zh { "进行中" } else { "In Progress" },
        ),
    ]
    .into_iter()
    .filter_map(|(kind, title)| {
        let count = work.count(kind);
        (count > 0).then(|| format!("{count} {title}"))
    })
    .collect::<Vec<_>>()
    .join(" · ")
}

pub(crate) fn render_work(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &BotShellView<'_>,
    work: &WorkView,
    floating: bool,
) {
    if area.width < 4 || area.height < 4 {
        return;
    }
    let p = view.palette;
    let zh = view.locale.is_zh();
    if floating {
        frame.render_widget(Clear, area);
    }
    let shell = Block::default()
        .borders(if floating {
            Borders::ALL
        } else {
            Borders::LEFT
        })
        .border_type(BorderType::Rounded)
        .border_style(fg(if work.focused {
            p.border_focus
        } else {
            p.border
        }))
        .style(fg(p.text).bg(p.panel));
    let inner = shell.inner(area);
    frame.render_widget(shell, area);
    if inner.height < 4 {
        return;
    }
    let inner = Rect::new(
        inner.x + 1,
        inner.y,
        inner.width.saturating_sub(2),
        inner.height,
    );
    let outputs: Vec<_> = work
        .outputs
        .iter()
        .filter(|s| human_output(s))
        .take(2)
        .collect();
    let dock_rows = 3 + outputs.len().max(1) as u16;
    let dock_rows = dock_rows.min(inner.height.saturating_sub(2));
    let [head, list, dock] = *Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(dock_rows),
    ])
    .split(inner) else {
        return;
    };
    let title = if zh { "工作现场" } else { "Work panel" };
    let counts = work_counts(work, zh);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(title, fg(p.text).add_modifier(Modifier::BOLD)),
            Span::styled(
                if counts.is_empty() {
                    counts
                } else {
                    format!("  {counts}")
                },
                fg(p.text_soft),
            ),
        ])),
        head,
    );
    let mut lines = Vec::new();
    let mut selected_line = None;
    if let Some(error) = &work.error {
        lines.push(Line::styled(fit(error, list.width), fg(p.warning)));
    } else if work.groups.iter().all(|group| group.rows.is_empty()) {
        lines.push(Line::styled(
            if zh {
                "暂无事项"
            } else {
                "No work items yet"
            },
            fg(p.text_soft),
        ));
    }
    for group in work.groups.iter().filter(|group| !group.rows.is_empty()) {
        let caption = match (group.kind, zh) {
            (MatterGroup::NeedsYou, true) => "需要你",
            (MatterGroup::NeedsYou, false) => "Needs You",
            (MatterGroup::Active, true) => "进行中",
            (MatterGroup::Active, false) => "In Progress",
            (MatterGroup::Closed, true) => "已关闭",
            (MatterGroup::Closed, false) => "Closed",
        };
        let selected = work.selected == Some(WorkTarget::Group(group.kind));
        let needs = group.kind == MatterGroup::NeedsYou;
        if selected {
            selected_line = Some(lines.len());
        }
        let arrow = if work.collapsed.contains(&group.kind) {
            "▸"
        } else {
            "▾"
        };
        lines.push(Line::styled(
            fit(&format!("{arrow} {caption} · {}", group.count), list.width),
            fg(if needs { p.warning } else { p.text_soft }).bg(if selected {
                p.selection
            } else {
                p.panel
            }),
        ));
        for row in work.visible_rows(group) {
            let selected = work.selected.as_ref() == Some(&row.target);
            if selected {
                selected_line = Some(lines.len());
            }
            let (glyph, color) = if needs {
                ("!", p.warning)
            } else {
                match row.status.as_str() {
                    "delivered" | "accepted" | "succeeded" => ("✓", p.success),
                    "failed" | "verification_failed" => ("×", p.danger),
                    "cancelled" | "superseded" => ("−", p.text_soft),
                    "in_progress" | "active" | "running" | "starting" | "verifying" => {
                        ("◐", p.warning)
                    }
                    _ => ("◷", p.text_soft),
                }
            };
            let title = row
                .number
                .map_or_else(|| row.title.clone(), |n| format!("#{n} {}", row.title));
            let pending = if !needs {
                ""
            } else if zh {
                "待确认 "
            } else {
                "Pending Confirmation "
            };
            let tail = format!(" {pending}{}", row.when);
            let width = list.width.saturating_sub((4 + display_width(&tail)) as u16);
            lines.push(
                Line::from(vec![
                    Span::styled(
                        if selected && work.focused {
                            "› "
                        } else {
                            "  "
                        },
                        fg(p.info),
                    ),
                    Span::styled(format!("{glyph} "), fg(color)),
                    Span::styled(
                        fit(&title, width),
                        fg(if group.kind == MatterGroup::Closed {
                            p.text_soft
                        } else {
                            p.text
                        }),
                    ),
                    Span::styled(
                        fit(&tail, list.width.saturating_sub(4)),
                        fg(if needs { p.warning } else { p.text_soft }),
                    ),
                ])
                .style(Style::new().bg(if selected {
                    p.selection
                } else {
                    p.panel
                })),
            );
        }
        if work.has_more(group) {
            let selected = work.selected == Some(WorkTarget::More(group.kind));
            if selected {
                selected_line = Some(lines.len());
            }
            let remaining = group.rows.len() - group.kind.preview();
            let caption = if work.expanded.contains(&group.kind) {
                if zh { "收起多余项" } else { "Show Fewer" }.to_owned()
            } else if zh {
                format!("再显示 {remaining} 项")
            } else {
                format!("Show {remaining} More")
            };
            lines.push(Line::styled(
                fit(&format!("    {caption}"), list.width),
                fg(p.text_soft).bg(if selected { p.selection } else { p.panel }),
            ));
        }
    }
    let start = selected_line.filter(|_| work.focused).map_or(0, |row| {
        row.saturating_sub(usize::from(list.height.saturating_sub(2)))
    });
    frame.render_widget(
        Paragraph::new(lines.into_iter().skip(start).collect::<Vec<_>>()),
        list,
    );
    let line = "─".repeat(usize::from(dock.width));
    let mut bottom = vec![
        Line::styled(line, fg(p.border)),
        Line::styled(
            if zh {
                "产出与变更"
            } else {
                "Outputs and changes"
            },
            fg(p.text_soft).add_modifier(Modifier::BOLD),
        ),
    ];
    if outputs.is_empty() {
        bottom.push(Line::styled(
            if zh {
                "暂无可读产出"
            } else {
                "No readable outputs yet"
            },
            fg(p.muted),
        ));
    } else {
        bottom.extend(
            outputs
                .into_iter()
                .map(|item| Line::styled(fit(&format!("↳ {item}"), dock.width), fg(p.text_soft))),
        );
    }
    let hint = if zh {
        if dock.width < 36 {
            "Tab焦点·↑↓选·Enter详情·Esc返回"
        } else {
            "Tab焦点 · ↑↓选 · Enter详情 · Esc返回"
        }
    } else {
        "Tab Focus · ↑↓ Select · Enter · Esc"
    };
    let content = dock.height.saturating_sub(1);
    frame.render_widget(
        Paragraph::new(bottom),
        Rect::new(dock.x, dock.y, dock.width, content),
    );
    frame.render_widget(
        Paragraph::new(Line::styled(fit(hint, dock.width), fg(p.muted))),
        Rect::new(dock.x, dock.y + content, dock.width, 1),
    );
}

fn section(text: &'static str, p: &TuiPalette) -> Line<'static> {
    Line::styled(text, fg(p.info).add_modifier(Modifier::BOLD))
}

fn plain(text: impl Into<String>, p: &TuiPalette) -> Line<'static> {
    Line::styled(terminal_text(&text.into()), fg(p.text_soft))
}

fn body_lines(
    lines: &mut Vec<Line<'static>>,
    body: &str,
    width: u16,
    limit: usize,
    p: &TuiPalette,
) {
    if !body.trim().is_empty() {
        let rendered =
            render_markdown_themed(body, usize::from(width).max(1), fg(p.text), limit, p);
        lines.extend(rendered.lines.iter().map(|line| line.to_ratatui_line()));
    }
}

pub(crate) fn render_detail(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &BotShellView<'_>,
    frost: &FrostView<'_>,
    detail: &MatterDetail,
) {
    let p = view.palette;
    let zh = view.locale.is_zh();
    let (glyph, color) = animation_status(&detail.status, view.animation_frame, p);
    let (warm, border) = theme::amber_surface(p);
    let mut lines = vec![
        section(
            if zh {
                "① 约定与产物"
            } else {
                "① Brief and outputs"
            },
            p,
        ),
        Line::from(vec![
            Span::styled(
                format!("#{} {}", detail.number, terminal_text(&detail.title)),
                fg(p.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("  {glyph} [{}]", label(&detail.status, zh)),
                fg(color),
            ),
        ]),
    ];
    body_lines(&mut lines, &detail.goal, area.width, 8, p);
    for (status, item) in &detail.done_means {
        let color = match status.as_str() {
            "met" => p.success,
            "waived" => p.warning,
            _ => p.subtle,
        };
        let mark = match (status.as_str(), view.ascii) {
            ("met", true) => "[OK]",
            ("waived", true) => "[~]",
            (_, true) => "[ ]",
            ("met", false) => "✓",
            ("waived", false) if zh => "已豁免",
            ("waived", false) => "Waived",
            _ => "○",
        };
        lines.push(Line::from(vec![
            Span::styled(format!("  {mark} "), fg(color)),
            Span::styled(terminal_text(item), fg(p.text)),
        ]));
    }
    if let Some(source) = &detail.source {
        lines.push(plain(
            format!(
                "Ctrl+O · {} · {source}",
                if zh { "来源对话" } else { "Source chat" }
            ),
            p,
        ));
    }
    for item in &detail.deliverables {
        body_lines(&mut lines, item, area.width, 8, p);
    }
    for item in detail
        .outputs
        .iter()
        .filter(|item| human_output(item))
        .take(4)
    {
        let link = if view.ascii { "->" } else { "↳" };
        lines.push(plain(format!("  {link} {item}"), p));
    }
    lines.push(plain(
        fit(
            &format!(
                "{}  {}",
                if zh { "Git 血统" } else { "Git lineage" },
                if detail.git.is_empty() {
                    "—"
                } else {
                    &detail.git
                }
            ),
            area.width,
        ),
        p,
    ));
    lines.push(Line::raw(""));
    lines.push(section(
        if zh {
            "② 执行与依据"
        } else {
            "② Execution and evidence"
        },
        p,
    ));
    let mut selected = None;
    for (index, run) in detail.runs.iter().enumerate() {
        let is_current = frost.detail_target == DetailTarget::Run(index) && !frost.input_focused;
        if is_current {
            selected = Some(lines.len());
        }
        let (mark, color) = animation_status(&run.status, view.animation_frame, p);
        let id: String = run.session_id.chars().take(8).collect();
        lines.push(
            Line::from(vec![
                Span::styled(
                    format!(
                        "{}{}{}  ",
                        if is_current && view.ascii {
                            "> "
                        } else if is_current {
                            "› "
                        } else {
                            "  "
                        },
                        if view.ascii { "" } else { "🐱 " },
                        terminal_text(&run.role)
                    ),
                    fg(p.text),
                ),
                Span::styled(format!("{mark} [{}]  ", label(&run.status, zh)), fg(color)),
                Span::styled(
                    terminal_text(&format!(
                        "{} · {}  {id} · epoch {}",
                        run.model, run.effort, run.epoch
                    )),
                    fg(p.muted),
                ),
            ])
            .style(if is_current {
                Style::new().bg(p.selection)
            } else {
                Style::new()
            }),
        );
    }
    if detail.runs.is_empty() {
        lines.push(plain(
            if zh {
                "  暂无执行记录"
            } else {
                "  No Runs yet"
            },
            p,
        ));
    }
    lines.push(Line::raw(""));
    lines.push(section(
        if zh {
            "③ 协作与决定"
        } else {
            "③ Collaboration and decisions"
        },
        p,
    ));
    if let Some(decision) = &detail.decision {
        let card_width = area.width.min(76);
        let flag = if view.ascii { "[!]" } else { "⚑" };
        let mut card = vec![Line::styled(
            format!(
                "{flag} Needs You · {}",
                if zh { "快捷决策" } else { "Quick decision" }
            ),
            fg(p.warning).add_modifier(Modifier::BOLD),
        )];
        body_lines(
            &mut card,
            &decision.context,
            card_width.saturating_sub(4),
            usize::MAX,
            p,
        );
        body_lines(
            &mut card,
            &decision.question,
            card_width.saturating_sub(4),
            usize::MAX,
            p,
        );
        for (index, (option, recommended)) in decision.options.iter().enumerate() {
            let is_current =
                frost.detail_target == DetailTarget::Option(index) && !frost.input_focused;
            if is_current {
                selected = Some(lines.len() + card.len());
            }
            let rec = if *recommended {
                if zh { "（推荐）" } else { " (recommended)" }
            } else {
                ""
            };
            let style = if is_current {
                fg(p.warning)
                    .bg(p.panel_raised)
                    .add_modifier(Modifier::BOLD)
            } else {
                fg(if *recommended { p.warning } else { p.text })
            };
            let label = format!("[{}] {}{rec}", index + 1, terminal_text(option));
            let mut wrapped = Vec::new();
            for line in label.lines() {
                super::project_review::wrap_cells(
                    line,
                    usize::from(card_width.saturating_sub(4)).max(1),
                    &mut wrapped,
                );
            }
            card.extend(wrapped.into_iter().map(|line| Line::styled(line, style)));
        }
        lines.extend(box_lines(card, card_width, warm, border));
    }
    let mut anchor_row = 0;
    for activity in &detail.activities {
        if detail.history_anchor.as_deref() == Some(&activity.id) {
            anchor_row = lines.len();
        }
        let actor = if activity.actor == "user" {
            if zh { "你" } else { "You" }
        } else {
            &activity.actor
        };
        let action = match (activity.kind.as_str(), zh) {
            ("decision_answered", true) => "已决定",
            ("decision_answered", false) => "Decided",
            ("matter_comment", true) => "静默备注",
            ("matter_comment", false) => "Silent note",
            (kind, _) => kind,
        };
        let rail = if view.ascii { "|" } else { "│" };
        let node = if activity.kind == "decision_asked" {
            "?"
        } else {
            "o"
        };
        lines.push(plain(
            format!("{rail} {node} #{} {actor} · {action}", activity.seq),
            p,
        ));
        for record in &activity.decision_record {
            body_lines(&mut lines, record, area.width, 16, p);
        }
        body_lines(&mut lines, &activity.body, area.width, 32, p);
        if let Some(message) = detail
            .thread
            .iter()
            .find(|m| Some(&m.id) == activity.message_id.as_ref())
            && let Some(process) = view.process.filter(|_| !message.direct_steps.is_empty())
        {
            if process.focused(&message.id) {
                selected = Some(lines.len());
            }
            lines.extend(crate::bot_direct_process::direct_process_lines(
                message,
                process,
                2,
                usize::from(area.width),
                p,
                view.locale,
            ));
        }
    }
    let max = lines.len().saturating_sub(usize::from(area.height));
    let mut start = (anchor_row + usize::from(frost.scroll)).min(max);
    if let Some(row) = selected {
        start = start
            .max(row.saturating_sub(usize::from(area.height.saturating_sub(2))))
            .min(row);
    }
    frame.render_widget(
        Paragraph::new(lines.into_iter().skip(start).collect::<Vec<_>>()),
        area,
    );
}

pub(crate) fn render_run(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &BotShellView<'_>,
    frost: &FrostView<'_>,
    run: &MatterRun,
    coordination: Option<&CoordinationView>,
) {
    let p = view.palette;
    let zh = view.locale.is_zh();
    let (glyph, color) = animation_status(&run.status, view.animation_frame, p);
    let [heading, body, plan] = *Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(1),
        Constraint::Length(u16::from(run.plan.is_some())),
    ])
    .split(area) else {
        return;
    };
    frame.render_widget(
        Paragraph::new(vec![
            plain(
                format!(
                    "{}  {}",
                    if zh { "Git 血统" } else { "Git lineage" },
                    run.git
                ),
                p,
            ),
            Line::from(vec![
                Span::styled(format!("{glyph} [{}]  ", label(&run.status, zh)), fg(color)),
                Span::styled(
                    format!("{} · {} · epoch {}", run.model, run.effort, run.epoch),
                    fg(p.muted),
                ),
            ]),
        ]),
        heading,
    );
    let isolation = if zh {
        &run.isolation_zh
    } else {
        &run.isolation_en
    };
    let output = if let Some(coordination) = coordination {
        let max_height = if coordination.is_expanded() {
            (body.height / 2).max(1)
        } else {
            1
        };
        let used = crate::coordination::render_coordination_with_hint(
            frame,
            Rect {
                height: max_height,
                ..body
            },
            coordination,
            view.locale,
            p,
            "c",
        );
        Rect {
            y: body.y + used,
            height: body.height.saturating_sub(used),
            ..body
        }
    } else {
        body
    };
    let mut lines = Vec::new();
    if !isolation.is_empty() {
        body_lines(&mut lines, &isolation.join("\n"), output.width, 100, p);
        lines.push(Line::default());
    }
    body_lines(
        &mut lines,
        frost.live_run.unwrap_or(&run.output),
        output.width,
        200,
        p,
    );
    if lines.is_empty() {
        lines.push(plain(
            if zh {
                "暂无 Worker 输出"
            } else {
                "No worker output yet"
            },
            p,
        ));
    }
    let scroll = frost
        .scroll
        .min((lines.len() as u16).saturating_sub(output.height));
    frame.render_widget(Paragraph::new(lines).scroll((scroll, 0)), output);
    if let Some(summary) = &run.plan {
        frame.render_widget(
            Paragraph::new(Line::styled(
                fit(&format!("WorkingPlan · {summary}"), plan.width),
                fg(p.text_soft).bg(p.panel_raised),
            )),
            plan,
        );
    }
}

fn box_lines(
    lines: Vec<Line<'static>>,
    width: u16,
    bg: Color,
    border: Color,
) -> Vec<Line<'static>> {
    if width < 4 {
        return lines;
    }
    let face = Style::new().bg(bg);
    let rule = |a, b| {
        Line::styled(
            format!("{a}{}{b}", "─".repeat(usize::from(width - 2))),
            fg(border).bg(bg),
        )
    };
    let mut lines = lines.into_iter();
    let mut card = Vec::new();
    if let Some(heading) = lines.next() {
        let label_width = usize::from(width.saturating_sub(6));
        let mut remaining = label_width;
        let mut spans = vec![Span::styled("╭─ ", fg(border))];
        for span in heading.spans {
            let content = clip_bot_line(&span.content, remaining);
            remaining = remaining.saturating_sub(display_width(&content));
            spans.push(Span::styled(content, span.style));
        }
        spans.push(Span::styled(
            format!(" {}╮", "─".repeat(remaining + 1)),
            fg(border),
        ));
        card.push(Line::from(spans).style(face));
    } else {
        card.push(rule('╭', '╮'));
    }
    for line in lines {
        let mut clipped = vec![Span::styled("│ ", fg(border))];
        let mut remaining = usize::from(width - 4);
        for span in line.spans {
            let content = clip_bot_line(&span.content, remaining);
            remaining = remaining.saturating_sub(display_width(&content));
            clipped.push(Span::styled(content, span.style));
        }
        clipped.push(Span::styled(
            format!("{} │", " ".repeat(remaining)),
            fg(border),
        ));
        card.push(Line::from(clipped).style(face));
    }
    card.push(rule('╰', '╯'));
    card
}

pub(crate) fn delivery_lines(
    delivery: &MatterDelivery,
    width: u16,
    p: &TuiPalette,
    zh: bool,
) -> Vec<Line<'static>> {
    let mut lines = vec![
        Line::styled(
            terminal_text(&format!(
                "✓ {}  #{} {}",
                if zh { "已交付" } else { "Delivered" },
                delivery.number,
                delivery.title
            )),
            fg(p.success).add_modifier(Modifier::BOLD),
        ),
        plain(&delivery.summary, p),
    ];
    lines.extend(
        delivery
            .outputs
            .iter()
            .filter(|item| human_output(item))
            .take(2)
            .map(|item| plain(format!("↳ {item}"), p)),
    );
    lines.push(Line::styled(
        format!(
            "o  {} #{}",
            if zh { "查看" } else { "Open" },
            delivery.number
        ),
        fg(p.muted),
    ));
    box_lines(lines, width.min(76), p.panel_raised, p.border)
}

pub(crate) fn breed(index: usize, p: &TuiPalette) -> Color {
    [p.info, p.success, p.warning, p.danger][index % 4]
}

fn bot_rows(
    view: &BotShellView<'_>,
    indices: impl Iterator<Item = usize>,
    selected: Option<usize>,
    width: u16,
) -> Vec<Line<'static>> {
    let p = view.palette;
    let mut rows = Vec::new();
    for index in indices {
        let Some(bot) = view.bots.get(index) else {
            continue;
        };
        let focused = selected == Some(index);
        if bot.is_global {
            rows.push(crate::bot_view::global_bot_row(
                bot,
                focused,
                usize::from(width),
                p,
            ));
            if bot.pinned {
                rows.push(crate::bot_view::global_bot_rule(
                    usize::from(width),
                    view.ascii,
                    p,
                ));
            }
        } else {
            rows.push(bot_row(view, index, bot, focused, width, p));
        }
    }
    rows
}

fn bot_row(
    view: &BotShellView<'_>,
    index: usize,
    bot: &BotRowView,
    selected: bool,
    width: u16,
    p: &TuiPalette,
) -> Line<'static> {
    let unread = if bot.unread > 0 { " · •" } else { "" };
    let needs = if bot.needs_you > 0 {
        format!(" ⚑{}", bot.needs_you)
    } else {
        String::new()
    };
    let active = if view.locale.is_zh() {
        format!(" {}活跃", bot.running)
    } else {
        format!(" {} active", bot.running)
    };
    let name = clip_bot_line(
        &terminal_text(&bot.display_name),
        usize::from(width).saturating_sub(
            4 + display_width(&needs) + display_width(&active) + display_width(unread),
        ),
    );
    Line::from(vec![
        Span::styled(if selected { "› " } else { "  " }, fg(p.info)),
        Span::styled("● ", fg(breed(index, p))),
        Span::styled(name, fg(p.text)),
        Span::styled(active, fg(p.muted)),
        Span::styled(needs, fg(p.warning)),
        Span::styled(unread, fg(p.info)),
    ])
    .style(if selected {
        Style::new().bg(p.selection)
    } else {
        Style::new()
    })
}

pub(crate) fn sidebar(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &BotShellView<'_>,
    selected: Option<usize>,
) {
    let p = view.palette;
    let block = Block::default()
        .borders(Borders::RIGHT)
        .border_style(fg(p.border))
        .style(Style::new().bg(p.panel));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let mut rows = vec![
        section(
            if view.locale.is_zh() {
                "  机器人"
            } else {
                "  Bots"
            },
            p,
        ),
        Line::raw(""),
    ];
    let start = selected
        .unwrap_or(0)
        .saturating_sub(usize::from(inner.height.saturating_sub(3)));
    rows.extend(bot_rows(
        view,
        start..view.bots.len(),
        selected,
        inner.width,
    ));
    frame.render_widget(Paragraph::new(rows), inner);
}

pub(crate) fn render_overlay(
    frame: &mut Frame<'_>,
    bounds: Rect,
    view: &BotShellView<'_>,
    overlay: FrostOverlay<'_>,
) {
    let p = view.palette;
    let zh = view.locale.is_zh();
    let width = bounds.width.saturating_sub(4).min(74);
    let height = match overlay {
        FrostOverlay::Bus { .. } => 24,
        FrostOverlay::Bots { indices, .. } => (indices.len().min(8) as u16 + 5).max(6),
        FrostOverlay::Commands {
            project_open_actions,
            commands,
            ..
        } => (commands.len() + project_open_actions.len()) as u16 + 3,
        FrostOverlay::GlobalSettings { .. } => 9,
    }
    .min(bounds.height.saturating_sub(2));
    if width < 4 || height < 4 {
        return;
    }
    let area = Rect::new(
        bounds.x + (bounds.width - width) / 2,
        bounds.y + (bounds.height - height) / 2,
        width,
        height,
    );
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(fg(p.border_focus))
        .style(Style::new().bg(p.panel_raised));
    let inner = block.inner(area);
    frame.render_widget(Clear, area);
    frame.render_widget(block, area);
    let lines =
        match overlay {
            FrostOverlay::Bus { lines, scroll } => {
                let mut rows = vec![section(
                    if zh {
                        " 宿主机租约与协调 · ↑↓ / Esc"
                    } else {
                        " Host leases and coordination · ↑↓ / Esc"
                    },
                    p,
                )];
                rows.extend(
                    lines
                        .iter()
                        .skip(usize::from(scroll))
                        .flat_map(|line| {
                            crate::classic_view::wrap_plain_lines(
                                &terminal_text(line),
                                usize::from(inner.width).max(1),
                                usize::MAX,
                            )
                        })
                        .take(usize::from(inner.height.saturating_sub(1)))
                        .map(|line| plain(line, p)),
                );
                rows
            }
            FrostOverlay::Bots {
                query,
                indices,
                selected,
            } => {
                let mut rows = vec![
                    section(if zh { " 切换 Bot" } else { " Switch Bot" }, p),
                    plain(
                        format!(
                            " › {}",
                            if query.is_empty() {
                                if zh {
                                    "筛选名称…"
                                } else {
                                    "Filter by name…"
                                }
                            } else {
                                query
                            }
                        ),
                        p,
                    ),
                ];
                let slots = usize::from(inner.height.saturating_sub(2));
                let start = selected.saturating_sub(slots.saturating_sub(2));
                rows.extend(bot_rows(
                    view,
                    indices.iter().skip(start).copied(),
                    indices.get(selected).copied(),
                    inner.width,
                ));
                if indices.is_empty() {
                    rows.push(plain(
                        if zh {
                            " 无匹配机器人"
                        } else {
                            " No matching bots"
                        },
                        p,
                    ));
                }
                rows
            }
            FrostOverlay::Commands {
                selected,
                project_open_actions,
                commands,
            } => {
                let mut rows = vec![section(
                    if zh {
                        " 命令与快捷键"
                    } else {
                        " Commands and shortcuts"
                    },
                    p,
                )];
                let labels =
                    project_open_actions
                        .iter()
                        .map(|(_, name)| format!("{} {name}", if zh { "打开" } else { "Open" }))
                        .chain(commands.iter().map(|(cmd, cn, en)| {
                            format!("{cmd:<16} {}", if zh { cn } else { en })
                        }));
                let slots = usize::from(inner.height.saturating_sub(1));
                let start = selected.saturating_sub(slots.saturating_sub(1));
                rows.extend(labels.enumerate().skip(start).map(|(index, label)| {
                    selector_line(&label, index == selected, inner.width, p)
                }));
                rows
            }
            FrostOverlay::GlobalSettings {
                selected,
                preferences,
                notice,
            } => {
                let mut rows = vec![section(
                    if zh {
                        " 全局 Bot 设置"
                    } else {
                        " Global bot settings"
                    },
                    p,
                )];
                let state = |flag| match (flag, zh) {
                    (Some(true), true) => "开启",
                    (Some(false), true) => "关闭",
                    (Some(true), false) => "On",
                    (Some(false), false) => "Off",
                    (None, _) => "?",
                };
                let (visible, pinned) = preferences.unzip();
                let show = if zh {
                    "在列表显示全局 Bot"
                } else {
                    "Show global bot in list"
                };
                let pin = if zh {
                    "置顶全局 Bot"
                } else {
                    "Pin global bot"
                };
                rows.push(selector_line(
                    &format!("{show} [{}]", state(visible)),
                    selected == 0,
                    inner.width,
                    p,
                ));
                rows.push(selector_line(
                    &format!("{pin} [{}]", state(pinned)),
                    selected == 1,
                    inner.width,
                    p,
                ));
                rows.push(plain(
                    if zh {
                        " Space / Enter 切换 · Esc 返回"
                    } else {
                        " Space / Enter to toggle · Esc to return"
                    },
                    p,
                ));
                if let Some(note) = notice {
                    rows.push(Line::styled(terminal_text(note), fg(p.warning)));
                }
                rows
            }
        };
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn selector_line(label: &str, selected: bool, width: u16, p: &TuiPalette) -> Line<'static> {
    let marker = if selected { "> " } else { "  " };
    let label = fit(label, width.saturating_sub(2));
    let style = if selected {
        fg(p.text).bg(p.selection).add_modifier(Modifier::BOLD)
    } else {
        fg(p.text_soft)
    };
    Line::styled(format!("{marker}{label}"), style)
}

#[cfg(test)]
mod status_label_tests {
    use super::label;

    #[test]
    fn verifies_and_accepts_work_under_distinct_bilingual_labels() {
        for (status, zh, en) in [
            ("verifying", "核验中", "Verifying"),
            ("accepted", "已签收", "Accepted"),
            ("completed", "已完成", "Completed"),
            ("succeeded", "已完成", "Succeeded"),
            ("queued", "排队中", "Queued"),
            ("working", "执行中", "Working"),
            ("waiting_input", "等待输入", "Waiting"),
            ("in_review", "待验收", "In review"),
            ("done", "已完成", "Done"),
        ] {
            assert_eq!(label(status, true), zh);
            assert_eq!(label(status, false), en);
        }
    }
}
