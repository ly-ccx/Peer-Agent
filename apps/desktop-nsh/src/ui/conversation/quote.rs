//! Shared single-line source preview. Keep original IDs and excerpts for navigation and submission.
use super::markdown::sanitize_visible_prose;
use crate::ui::{
    icons::{PeerIconName, peer_icon},
    theme::{FONT_SIZE_META, FrostPalette},
};
use nsh_core::{element::View, geometry::px, prelude::*};

fn strip_prefix(mut line: &str) -> &str {
    line = line.trim();
    while let Some((word, rest)) = line.split_once(char::is_whitespace) {
        let marker = matches!(word, ">" | "-" | "+" | "*")
            || (word.len() <= 6 && word.bytes().all(|b| b == b'#'))
            || word
                .strip_suffix(['.', ')'])
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        if !marker {
            break;
        }
        line = rest.trim_start();
    }
    line
}

fn plain_span(mut text: &str, out: &mut String) {
    while let Some((before, after)) = text.split_once("](") {
        let Some((prefix, label)) = before.rsplit_once('[') else {
            break;
        };
        let mut depth = 1;
        let Some(end) = after.find(|c| {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            depth == 0
        }) else {
            break;
        };
        out.push_str(prefix.strip_suffix('!').unwrap_or(prefix));
        out.push_str(label);
        text = &after[end + 1..];
    }
    out.push_str(text);
}

pub(super) fn preview(raw: &str) -> String {
    let raw = sanitize_visible_prose(raw);
    let mut out = String::new();
    for line in raw.lines().map(strip_prefix) {
        if line.starts_with("```") {
            continue;
        }
        out.push(' ');
        let mut label = String::new();
        plain_span(line, &mut label);
        let mut code = false;
        for span in label.replace("``", "`").split('`') {
            if code {
                out.push_str(span);
            } else {
                // Quotes from older clients may already have been folded to one line.
                let folded = if raw.trim_start().starts_with('#') {
                    span.replace(" - ", " ")
                } else {
                    span.to_owned()
                };
                let mut clean = folded.replace("~~", "").replace("__", "").replace("**", "");
                // Strip emphasis in pairs, leaving arithmetic like 2 * 3 * 4 intact.
                let mut at = 0;
                while let Some(start) = clean[at..].find('*').map(|i| at + i) {
                    at = start + 1;
                    let Some(end) = clean[at..].find('*').map(|i| at + i) else {
                        break;
                    };
                    let inner = &clean[at..end];
                    if !inner.is_empty() && inner.trim() == inner {
                        clean.remove(end);
                        clean.remove(start);
                        at = end - 1;
                    }
                }
                for level in 1..=6 {
                    clean = clean.replace(&format!(" {} ", "#".repeat(level)), " ");
                }
                out.push_str(&clean);
            }
            code = !code;
        }
    }
    let text = if out.trim().is_empty() { &raw } else { &out };
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn bar(p: FrostPalette, author: &str, raw: &str, prefix: Option<&'static str>) -> View {
    let author = author.trim().to_owned();
    view()
        .flex_row()
        .items_center()
        .min_w_0()
        .gap(px(6.))
        .child(peer_icon(
            PeerIconName::Reply,
            if prefix.is_some() { 14. } else { 13. },
            p.graphite_soft,
        ))
        .when_some(prefix, |v, label| {
            v.child(
                text(label)
                    .flex_shrink_0()
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_soft),
            )
        })
        .when(!author.is_empty(), |v| {
            v.child(
                text(author)
                    .max_w(px(140.))
                    .truncate()
                    .text_size(px(FONT_SIZE_META))
                    .line_height(px(16.2))
                    .font_weight(FontWeight(560))
                    .text_color(p.graphite_base),
            )
        })
        .child(
            text(preview(raw))
                .flex_grow(if prefix.is_some() { 1. } else { 0. })
                .min_w_0()
                .flex_shrink(1.)
                .truncate()
                .text_size(px(FONT_SIZE_META))
                .line_height(px(16.2))
                .text_color(p.graphite_soft),
        )
}

#[test]
fn excerpt_preserves_code_and_strips_nested_markdown() {
    assert_eq!(
        preview("[**粗体链接** 和 `code`](https://example.com/docs)"),
        "粗体链接 和 code"
    );
    assert_eq!(
        preview("保留 `foo_bar_baz`、`__init__` 和 2 * 3 * 4 运算"),
        "保留 foo_bar_baz、__init__ 和 2 * 3 * 4 运算"
    );
    assert_eq!(
        preview("查看 *斜体* 和 ~~旧方案~~ 与 [文档](https://example.com/a(1))"),
        "查看 斜体 和 旧方案 与 文档"
    );
    assert_eq!(
        preview("  ![](https://example.com/a.png)  "),
        "![](https://example.com/a.png)"
    );
    for sep in [" ", "\n"] {
        assert_eq!(
            preview(&format!(
                "### 1. 桌面端「**待清理工作目录**」{sep}- 按 __ADR__ 核对 `worktree`"
            )),
            "桌面端「待清理工作目录」 按 ADR 核对 worktree"
        );
    }
    assert_eq!(
        preview("> # 标题\n\n2. ![图](a(b)) [说明](c) `a*b` 1.25"),
        "标题 图 说明 a*b 1.25"
    );
}
