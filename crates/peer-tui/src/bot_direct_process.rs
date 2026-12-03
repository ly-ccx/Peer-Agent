use crate::{
    BotMessageView, TuiLocale, TuiPalette, commands::clip_bot_line, markdown::wrap_plain_into,
    terminal_text,
};
use peer_protocol::{BotDirectAction as Action, BotDirectStatus as Status};
use ratatui::{
    style::Style,
    text::{Line, Span},
};
use std::collections::HashSet;

#[derive(Default)]
pub struct BotProcessDisclosure {
    expanded: HashSet<String>,
    focused: Option<String>,
}

impl BotProcessDisclosure {
    pub fn toggle(&mut self, messages: &[BotMessageView], previous: bool) -> bool {
        let mut eligible = messages
            .iter()
            .rev()
            .filter(|row| !row.direct_steps.is_empty());
        let Some(latest) = eligible.next() else {
            return false;
        };
        let focus = self.focused.as_deref();
        let selected = if previous {
            if focus.is_none() || focus == Some(latest.id.as_str()) {
                eligible.next()
            } else {
                eligible
                    .skip_while(|row| Some(row.id.as_str()) != focus)
                    .nth(1)
            }
            .unwrap_or(latest)
        } else if focus == Some(latest.id.as_str()) {
            latest
        } else {
            eligible
                .find(|row| Some(row.id.as_str()) == focus)
                .unwrap_or(latest)
        };
        self.focused = Some(selected.id.clone());
        if previous || !self.expanded.remove(&selected.id) {
            self.expanded.insert(selected.id.clone());
        }
        true
    }

    pub fn clear_focus(&mut self) {
        self.focused = None;
    }

    pub(crate) fn focused(&self, id: &str) -> bool {
        self.focused.as_deref() == Some(id)
    }
}

fn action_title(action: Action, zh: bool) -> &'static str {
    match (action, zh) {
        (Action::ReadFile, false) => "Read file",
        (Action::ReadFile, true) => "读取文件",
        (Action::WriteFile, false) => "Write file",
        (Action::WriteFile, true) => "写入文件",
        (Action::EditFile, false) => "Edit file",
        (Action::EditFile, true) => "编辑文件",
        (Action::ListFiles, false) => "List files",
        (Action::ListFiles, true) => "列出文件",
        (Action::SearchFiles, false) => "Search files",
        (Action::SearchFiles, true) => "搜索文件",
        (Action::ReadResult, false) => "Read tool result",
        (Action::ReadResult, true) => "读取工具结果",
        (Action::QueryGit, false) => "Query Git",
        (Action::QueryGit, true) => "查询 Git",
        (Action::RunCommand, false) => "Run command",
        (Action::RunCommand, true) => "执行命令",
        (Action::StopCommand, false) => "Stop command",
        (Action::StopCommand, true) => "停止命令",
        (Action::WebFetch, false) => "Web fetch",
        (Action::WebFetch, true) => "网络读取",
        (Action::WebSearch, false) => "Web search",
        (Action::WebSearch, true) => "网络搜索",
        (Action::ReadSkill, false) => "Read skill",
        (Action::ReadSkill, true) => "读取技能",
        (Action::RunTool, false) => "Run tool",
        (Action::RunTool, true) => "调用工具",
    }
}

pub(crate) fn direct_process_lines(
    message: &BotMessageView,
    disclosure: &BotProcessDisclosure,
    indent: usize,
    width: usize,
    palette: &TuiPalette,
    locale: TuiLocale,
) -> Vec<Line<'static>> {
    let zh = locale.is_zh();
    let open = disclosure.expanded.contains(&message.id);
    let arrow = if open { '▾' } else { '▸' };
    let steps = &message.direct_steps;
    let tools = steps
        .iter()
        .map(|step| terminal_text(&step.tool))
        .collect::<Vec<_>>()
        .join(", ");
    let count = if zh {
        format!("{} 步", steps.len())
    } else if steps.len() == 1 {
        "1 step".to_owned()
    } else {
        format!("{} steps", steps.len())
    };
    let padding = " ".repeat(indent);
    let mut lines = vec![Line::styled(
        clip_bot_line(
            &format!("{padding}[{arrow} {count}: {tools}]  F5 · ⇧F5"),
            width,
        ),
        Style::new().fg(palette.text_soft).bg(palette.panel_raised),
    )];
    if open {
        for step in steps {
            let (mark, color, label) = match step.status {
                Status::Succeeded => ('✓', palette.success, if zh { "已完成" } else { "Done" }),
                Status::Failed => ('✕', palette.danger, if zh { "失败" } else { "Failed" }),
                Status::Skipped => ('⊘', palette.warning, if zh { "未执行" } else { "Skipped" }),
            };
            let mut detail = format!("{padding}  {mark} {}", action_title(step.action, zh));
            if let Some(target) = &step.target {
                detail.push_str(&format!(" · {}", terminal_text(target)));
            }
            detail.push_str(&format!(" · {label}"));
            if let Some(ms) = step.duration_ms {
                detail.push_str(&format!(" · {ms}ms"));
            }
            if let Some(summary) = &step.result_summary {
                detail.push_str(&format!(" · {}", terminal_text(summary)));
            }
            lines.push(Line::styled(
                clip_bot_line(&detail, width),
                Style::new().fg(color),
            ));
            if let Some((_, evidence)) = message
                .direct_evidence
                .iter()
                .find(|(id, _)| id == &step.tool_call_id)
            {
                let reference = format!("{padding}    Evidence {}", terminal_text(evidence));
                let mut wrapped = Vec::new();
                wrap_plain_into(
                    &reference,
                    width,
                    Style::new().fg(palette.text_soft),
                    &mut wrapped,
                    usize::MAX,
                );
                lines.extend(wrapped.into_iter().map(|line| {
                    Line::from(
                        line.spans
                            .into_iter()
                            .map(|(text, style)| Span::styled(text, style))
                            .collect::<Vec<_>>(),
                    )
                }));
            }
        }
    }
    lines
}
