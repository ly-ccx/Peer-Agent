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

pub(super) struct Locator {
    pub jump: std::rc::Rc<dyn Fn(String)>,
    pub cancel: std::rc::Rc<dyn Fn()>,
}

/// A quoted input can predate the visible page. Only an explicit click
/// requests history. Stop on a failed read or a changed conversation.
#[allow(clippy::too_many_arguments)]
pub(super) fn locator(
    rows: Signal<crate::state::History<crate::rpc::ConversationMessage>>,
    list: ElementRef,
    highlight: Signal<Option<String>>,
    conversation: Signal<String>,
    read: Signal<crate::state::reads::Window>,
    has_older: Signal<bool>,
    before: Signal<Option<String>>,
    load: std::rc::Rc<dyn Fn(Option<String>)>,
    zh: bool,
) -> Locator {
    use crate::state::reads::Read;
    use std::rc::Rc;
    let bus = use_context::<crate::ui::controls::NoticeBus>();
    let pending = signal(None::<(u64, String, String)>);
    let sequence = std::cell::Cell::new(0u64);
    let active = std::cell::Cell::new(0u64);
    let missing = move || {
        if let Some(bus) = bus {
            bus.info(if zh {
                "当前记录中未找到原消息，可加载更早消息后重试。"
            } else {
                "Original message not found. Load earlier messages and retry."
            });
        }
    };
    let last_cursor = std::cell::RefCell::new(None);
    let pages = std::cell::Cell::new(0);
    effect(move || {
        let Some((ticket, scope, id)) = pending.get() else {
            return;
        };
        if active.replace(ticket) != ticket {
            last_cursor.take();
            pages.set(0);
        }
        if scope != conversation.get() {
            pending.set(None);
            return;
        }
        let target = rows.with(|rows| {
            rows.iter()
                .enumerate()
                .find(|(_, m)| m.id == id || m.input_id.as_ref() == Some(&id))
                .map(|(i, m)| (i, m.id.clone()))
        });
        if let Some((index, key)) = target
            && let Ok(index) = u32::try_from(index)
        {
            pending.set(None);
            list.scroll_to_index(
                index,
                percentage(0.35),
                px(0.),
                !crate::ui::motion::reduced(),
            );
            highlight.set(Some(key));
            return;
        }
        let older = read.with(|r| r.older.clone());
        if matches!(older, Read::Pending(_)) {
            return;
        }
        let cursor = before.get();
        if has_older.get()
            && cursor.is_some()
            && cursor != *last_cursor.borrow()
            && pages.get() < 8
            && !(pages.get() > 0 && older == Read::Failed)
        {
            last_cursor.replace(cursor.clone());
            pages.set(pages.get() + 1);
            load(cursor);
            return;
        }
        if pages.get() > 0
            && cursor == *last_cursor.borrow()
            && older != Read::Failed
            && has_older.get()
        {
            // Allow the request to enter the bridge before another signal fires.
            return;
        }
        pending.set(None);
        missing();
    });
    let cancel = Rc::new(move || {
        if pending.with_untracked(|item| item.is_some()) {
            pending.set(None)
        }
    });
    let jump = Rc::new(move |id| {
        let ticket = sequence.get().wrapping_add(1);
        sequence.set(ticket);
        pending.set(Some((ticket, conversation.get_untracked(), id)));
        // No admission / no cursor change / disconnected bridge: a late page
        // must never take the reader back to an abandoned search.
        if pending.with_untracked(|item| item.is_some()) {
            spawn(async move {
                nsh_core::element::timer(std::time::Duration::from_secs(8)).await;
                if matches!(pending.try_get(),Some(Some((n,_,_))) if n==ticket) {
                    pending.set(None);
                    missing();
                }
            });
        }
    });
    Locator { jump, cancel }
}

#[cfg(test)]
mod tests;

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
