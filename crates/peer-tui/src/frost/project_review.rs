use crate::{TuiLocale, TuiPalette, terminal_text};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::Line,
    widgets::{Paragraph, Wrap},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub struct ProjectCreationReview {
    pub managed: bool,
    pub path: String,
    pub name: String,
    pub avatar: ProjectCreationAvatar,
}

pub enum ProjectCreationAvatar {
    Default,
    CustomImage,
    Generated {
        shape: String,
        color: String,
        head: String,
        neck: String,
    },
}

pub fn project_review_fits((cols, rows): (u16, u16)) -> bool {
    cols >= 30 && rows >= 10
}

fn escaped(value: &str) -> String {
    value
        .chars()
        .flat_map(|ch| {
            if ch.is_control() || matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
                ch.escape_unicode().to_string().chars().collect::<Vec<_>>()
            } else {
                vec![ch]
            }
        })
        .collect()
}

pub(super) fn wrap_cells(line: &str, width: usize, out: &mut Vec<String>) {
    let mut current = String::new();
    let mut used = 0;
    for grapheme in line.graphemes(true) {
        let cols = grapheme.width();
        if used + cols > width && !current.is_empty() {
            out.push(std::mem::take(&mut current));
            used = 0;
        }
        current.push_str(grapheme);
        used += cols;
    }
    out.push(current);
}

fn review_lines(review: &ProjectCreationReview, columns: usize, zh: bool) -> Vec<String> {
    let action = match (review.managed, zh) {
        (true, true) => "新建托管项目 Bot",
        (false, true) => "绑定项目目录",
        (true, false) => "Create a managed project bot",
        (false, false) => "Bind a project folder",
    };
    let avatar = match &review.avatar {
        ProjectCreationAvatar::Default => if zh {
            "银猫 · 靛蓝 · 月亮"
        } else {
            "Silver cat · Indigo · Moon"
        }
        .to_owned(),
        ProjectCreationAvatar::CustomImage => if zh {
            "自定义头像"
        } else {
            "Custom avatar"
        }
        .to_owned(),
        ProjectCreationAvatar::Generated {
            shape,
            color,
            head,
            neck,
        } => terminal_text(&format!("{shape} · {color} · {head} · {neck}")),
    };
    let mut lines = Vec::new();
    for line in [
        action.to_owned(),
        format!(
            "{}: {}",
            if zh { "拟用名称" } else { "Name" },
            escaped(&review.name)
        ),
        format!("{}: {avatar}", if zh { "头像" } else { "Avatar" }),
        format!(
            "{}: AskBeforeLocal",
            if zh { "初始权限" } else { "Initial access" }
        ),
        if zh {
            "实际路径".to_owned()
        } else {
            "Canonical path".to_owned()
        },
        escaped(&review.path),
    ] {
        wrap_cells(&line, columns, &mut lines);
    }
    lines
}

/// Returns the displayed scroll offset at the current width.
pub fn render_project_review(
    frame: &mut Frame<'_>,
    review: &ProjectCreationReview,
    scroll: usize,
    locale: TuiLocale,
    palette: &TuiPalette,
) -> usize {
    let area = frame.area();
    if area.is_empty() {
        return 0;
    }
    let zh = locale.is_zh();
    let title = if zh {
        "[待批准]"
    } else {
        "Pending approval"
    };
    let base = Style::new().fg(palette.text).bg(palette.background);
    frame.render_widget(
        Paragraph::new(Line::styled(
            title,
            base.fg(palette.warning).add_modifier(Modifier::BOLD),
        ))
        .style(base),
        area,
    );
    if !project_review_fits((area.width, area.height)) {
        let text = if zh {
            "窗口太小，请扩大至 30×10\n3/n 拒绝 · 2 取消\nEsc/F4 收起"
        } else {
            "Terminal too small\nResize to 30 × 10\n3/n Deny  2 Cancel\nEsc/F4 Hide"
        };
        frame.render_widget(
            Paragraph::new(text).style(base).wrap(Wrap { trim: false }),
            Rect {
                y: area.y + 1,
                height: area.height - 1,
                ..area
            },
        );
        return 0;
    }
    let detail_height = area.height - 4;
    let lines = review_lines(review, usize::from(area.width), zh);
    let offset = scroll.min(lines.len().saturating_sub(usize::from(detail_height)));
    let end = (offset + usize::from(detail_height)).min(lines.len());
    let details = lines[offset..end]
        .iter()
        .map(|line| Line::raw(line.as_str()))
        .collect::<Vec<_>>();
    frame.render_widget(
        Paragraph::new(details).style(base),
        Rect {
            y: area.y + 1,
            height: detail_height,
            ..area
        },
    );
    let scroll_hint = format!("↑/↓ PgUp/PgDn · {}–{}/{}", offset + 1, end, lines.len());
    let controls = if zh {
        "1/y 仅此一次 · 3/n 拒绝\n2 取消 · Esc/F4 收起"
    } else {
        "1/y Approve once · 3/n Deny\n2 Cancel · Esc/F4 Hide"
    };
    frame.render_widget(
        Paragraph::new(format!("{scroll_hint}\n{controls}")).style(base.fg(palette.text_soft)),
        Rect {
            y: area.bottom() - 3,
            height: 3,
            ..area
        },
    );
    offset
}

/// Shows every cell of the host's review on a scrollable page.
pub fn render_tool_review(
    frame: &mut Frame<'_>,
    text: &str,
    blocked_reason: Option<&str>,
    allow_task: bool,
    scroll: usize,
    locale: TuiLocale,
    palette: &TuiPalette,
) -> usize {
    let area = frame.area();
    let zh = locale.is_zh();
    let base = Style::new().fg(palette.text).bg(palette.background);
    frame.render_widget(Paragraph::new("").style(base), area);
    if !project_review_fits((area.width, area.height)) {
        let message = if zh {
            "扩大终端后审阅范围\n3 拒绝 · Esc 收起\nCtrl+C 取消"
        } else {
            "Enlarge terminal to review scope\n3 Deny · Esc Hide\nCtrl+C Cancel"
        };
        frame.render_widget(
            Paragraph::new(message)
                .wrap(Wrap { trim: false })
                .style(base),
            area,
        );
        return 0;
    }
    let title = if zh {
        "待审批 · PgUp/PgDn"
    } else {
        "Pending approval · PgUp/PgDn"
    };
    frame.render_widget(
        Paragraph::new(title).style(base.add_modifier(Modifier::BOLD)),
        Rect { height: 1, ..area },
    );
    let mut lines = Vec::new();
    for line in text.lines() {
        wrap_cells(&terminal_text(line), usize::from(area.width), &mut lines);
    }
    if let Some(reason) = blocked_reason {
        wrap_cells(&terminal_text(reason), usize::from(area.width), &mut lines);
    }
    let controls = match (zh, allow_task, blocked_reason.is_some()) {
        (true, true, _) => "1 允许本次\n2 本任务允许此操作\n3 拒绝 · Esc 收起",
        (true, false, false) => "1 允许本次\n2 同类总是允许\n3 拒绝 · Esc 收起",
        (true, false, true) => "1 允许本次\n3 拒绝 · Esc 收起",
        (false, true, _) => "1 Allow once\n2 Allow this operation for this task\n3 Deny · Esc Hide",
        (false, false, false) => "1 Allow once\n2 Always allow matching\n3 Deny · Esc Hide",
        (false, false, true) => "1 Allow once\n3 Deny · Esc Hide",
    };
    let height = area.height - 4;
    let offset = scroll.min(lines.len().saturating_sub(usize::from(height)));
    frame.render_widget(
        Paragraph::new(
            lines
                .iter()
                .skip(offset)
                .take(usize::from(height))
                .map(|line| Line::raw(line.as_str()))
                .collect::<Vec<_>>(),
        )
        .style(base),
        Rect {
            y: area.y + 1,
            height,
            ..area
        },
    );
    frame.render_widget(
        Paragraph::new(controls).style(base.fg(palette.text_soft)),
        Rect {
            y: area.bottom() - 3,
            height: 3,
            ..area
        },
    );
    offset
}
