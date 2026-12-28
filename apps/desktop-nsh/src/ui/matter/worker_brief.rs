//! Worker-only presentation. Keep Markdown for disclosure and let NSH do line breaking.
use super::worker_stream::DispatchSpecContext;

fn heading(line: &str) -> Option<&str> {
    let rest = line.trim_start_matches('#');
    ((1..=6).contains(&(line.len() - rest.len())) && rest.starts_with(char::is_whitespace))
        .then(|| rest.trim())
}

fn same_title(line: &str, ctx: &DispatchSpecContext) -> bool {
    let title = ctx.title.trim();
    if title.is_empty() {
        return false;
    }
    fn unnumber(s: &str) -> Option<(Option<u32>, &str)> {
        s.strip_prefix('#')
            .and_then(|s| s.split_once(char::is_whitespace))
            .filter(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            .map(|(n, name)| (n.parse::<u32>().ok(), name.trim()))
    }
    let matches_number = |n| ctx.number != 0 && n == Some(ctx.number);
    let expected = match unnumber(title) {
        Some((n, name)) if matches_number(n) => name,
        Some(_) => return false,
        None => title,
    };
    match unnumber(line) {
        Some((n, name)) => matches_number(n) && name == expected,
        None => line == expected,
    }
}

/// The kernel's optional title/goal elision assumes the caller displays both
/// elsewhere. Here the goal belongs in the card, and only this view knows its number.
pub(super) fn visible(raw: &str, ctx: Option<&DispatchSpecContext>) -> String {
    let clean = peer_state_kernel::sanitize_spec_markdown_for_display(raw, "", "");
    let lines = clean
        .lines()
        .filter(|line| {
            let t = line.trim();
            !t.contains(".peer-agent")
                && !t.contains("absolutePath")
                && !t.to_ascii_lowercase().starts_with("deliverycontract=")
                && !t.starts_with("Authoritative specification:")
                && !t.starts_with("Turn budget:")
                && !t.starts_with("Continue from the stored Matter files.")
                && !t.contains("Continue in this same run and worktree.")
                && (t.is_empty() || !super::worker_transcript::is_placeholder_brief(t))
        })
        .collect::<Vec<_>>()
        .join("\n");
    let clean = lines.trim();
    ctx.map_or(clean, |c| without_title(clean, c, false))
        .to_owned()
}

/// Only a parsed assignment can have an unmarked Delegated Task title.
/// Consume at most one title, even when the first body line repeats it.
pub(super) fn without_title<'a>(
    clean: &'a str,
    ctx: &DispatchSpecContext,
    plain_title: bool,
) -> &'a str {
    let (first, rest) = clean.split_once('\n').unwrap_or((clean, ""));
    let first = first.trim();
    let candidate = heading(first).or_else(|| plain_title.then_some(first));
    if candidate.is_some_and(|name| same_title(name, ctx)) {
        rest.trim()
    } else {
        clean
    }
}

fn list_text(line: &str) -> &str {
    // Outside a list, a decimal prefix can be a date or an identifier. Only
    // elide the conventional first-item marker in the two-line synopsis.
    let item = ["- ", "* ", "+ ", "1. ", "1) "]
        .into_iter()
        .find_map(|marker| line.strip_prefix(marker));
    let Some(item) = item else { return line };
    let item = item.trim_start();
    ["[ ] ", "[x] ", "[X] "]
        .into_iter()
        .find_map(|marker| item.strip_prefix(marker))
        .unwrap_or(item)
        .trim()
}

pub(super) fn preview(content: &str, goal: &str) -> (String, bool) {
    let mut fence = None;
    let mut label = None;
    let mut lines = Vec::new();
    let mut omitted = false;
    let mut includes_goal = false;
    let mut count = 0;
    for line in content.lines().map(str::trim).filter(|s| !s.is_empty()) {
        count += 1;
        if let Some((mark, len)) = fence {
            if line.len() >= len && line.chars().all(|c| c == mark) {
                fence = None;
            }
            continue;
        }
        if line.starts_with("```") || line.starts_with("~~~") {
            let mark = line.chars().next().unwrap();
            fence = Some((mark, line.chars().take_while(|c| *c == mark).count()));
            omitted = true;
            continue;
        }
        if matches!(line, "---" | "***" | "___") || line.starts_with("::peer-canvas{") {
            omitted = true;
            continue;
        }
        if let Some(title) = heading(line) {
            // A different numbered object or an unrelated first title is meaningful.
            if count == 1
                && (line.starts_with("# ") || title.starts_with('#'))
                && !matches!(
                    title,
                    "目标" | "验收标准" | "任务目标" | "Objective" | "Goal"
                )
            {
                lines.push(title.to_owned());
            } else {
                label = Some(title);
            }
            continue;
        }
        let point = list_text(line);
        if point.is_empty() {
            continue;
        }
        if lines.len() >= 2 {
            omitted = true;
            break;
        }
        includes_goal |= point == goal;
        lines.push(match label.take() {
            Some(section) if !section.is_empty() => format!("{section}：{point}"),
            _ => point.to_owned(),
        });
    }
    let mut text = lines.join("\n");
    if label.is_some() && !goal.is_empty() && lines.len() < 2 && !includes_goal && text != goal {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(goal);
        omitted = true;
    }
    if text.is_empty() && !content.is_empty() {
        text = if goal.is_empty() {
            "查看任务规格".into()
        } else {
            goal.to_owned()
        };
        omitted = true;
    }
    if omitted && !text.ends_with('…') {
        text.push('…');
    }
    (
        crate::ui::conversation::markdown::sanitize_visible_prose(&text),
        omitted || count > 2,
    )
}
