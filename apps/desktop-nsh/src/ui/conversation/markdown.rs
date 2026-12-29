//! Streaming incremental Markdown, native KaTeX/RaTeX math, Frost-themed syntax
//! highlighting, and rich-media fence extraction (`html`, `svg`, `mermaid`,
//! `::peer-canvas{...}`).
//!
//! Streaming safety invariant:
//! Unclosed fenced blocks (` ```html `, ` ```svg `, ` ```mermaid `) and unclosed
//! display math blocks (`$$...`) remain in safe monospace source while streaming
//! and upgrade immediately to rendered form once closed.

#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::rc::Rc;

use nsh_base::text_view::{
    MarkdownOptions, TextViewCodeAction, TextViewLinkPressEvent, TextViewPart, TextViewParts,
    text_view,
};
use nsh_core::{element::View, geometry::px, prelude::*};

use crate::ui::{
    airspace::OverlayAirspaceCoordinator,
    canvas::{PeerCanvasDirective, inline_canvas_card_rc, parse_peer_canvas_directive},
    i18n::UiStrings,
    mermaid::inline_mermaid_card,
    theme::{FONT_SIZE_MICRO, FONT_STACK_MONO, FrostTheme, RADIUS_ROW},
};

/// Single parsed segment of an assistant message body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageSegment {
    Markdown(String),
    UnclosedMathSource(String),
    CanvasBlock {
        title: String,
        content: String,
        is_svg: bool,
        closed: bool,
    },
    CanvasFileDirective(PeerCanvasDirective),
    MermaidBlock {
        source: String,
        closed: bool,
    },
}

/// Zero-allocation fast-path sanitizer: returns `Cow::Borrowed(raw)` when no
/// internal protocol token is present (99.9% of prose).
pub fn sanitize_visible_prose_cow(raw: &str) -> Cow<'_, str> {
    if !raw.contains("WAITING_FOR_USER")
        && !raw.contains("AWAITING_OWNER")
        && !raw.contains("NEEDS_USER")
        && !raw.contains("Peer 内置引擎")
    {
        return Cow::Borrowed(raw);
    }
    Cow::Owned(
        raw.replace("WAITING_FOR_USER", "等待你确认")
            .replace("AWAITING_OWNER", "等你确认")
            .replace("NEEDS_USER", "等你确认")
            .replace("Peer 内置引擎", "Peer Core"),
    )
}

/// Sanitizes internal protocol tokens and untranslated English status enums out of
/// user-visible prose so zero raw enums (`WAITING_FOR_USER`, `AWAITING_OWNER`,
/// `Peer 内置引擎`) ever leak into rendered surfaces.
pub fn sanitize_visible_prose(raw: &str) -> String {
    sanitize_visible_prose_cow(raw).into_owned()
}

/// Returns `true` when `content` contains block-level wide elements (fences,
/// tables, headings, display math, or canvas directives) that should expand up
/// to 100% bubble width rather than hugging compact short text.
pub fn contains_wide_markdown_blocks(content: &str) -> bool {
    content.contains("```")
        || content.contains("$$")
        || content.contains("::peer-canvas{")
        || content.lines().any(|l| {
            let t = l.trim_start();
            t.starts_with('#') || t.starts_with('|')
        })
}

fn promotes_html_or_svg_to_canvas(lang: &str, info_rest: &str, content: &str) -> bool {
    if info_rest.split_whitespace().any(|tok| tok == "canvas") {
        return true;
    }
    let trimmed = content.trim_start();
    let lower = trimmed.to_ascii_lowercase();
    if lang == "svg" {
        return lower.starts_with("<svg");
    }
    lower.starts_with("<!doctype html") || lower.starts_with("<html") || lower.starts_with("<svg")
}

/// Splits raw Markdown text into incremental renderable segments:
/// - Closed ` ```mermaid ` -> `MermaidBlock { closed: true }`
/// - Closed ` ```html ` / ` ```svg ` (canvas-eligible) -> `CanvasBlock { closed: true }`
/// - Unclosed streaming `html`/`svg`/`mermaid` fences -> `{ closed: false }` (stays safe source!)
/// - `::peer-canvas{...}` lines -> `CanvasFileDirective`
/// - Unclosed trailing `$$...` display math while streaming -> `UnclosedMathSource`
/// - All remaining Markdown (headings, lists, tables, inline/closed display KaTeX,
///   and highlighted code blocks) -> `Markdown`.
pub fn split_markdown_segments(raw: &str, streaming: bool) -> Vec<MessageSegment> {
    let cleaned = sanitize_visible_prose_cow(raw);
    let mut segments: Vec<MessageSegment> = Vec::new();
    let mut md_buf = String::new();

    let mut lines = cleaned.lines().peekable();
    while let Some(line) = lines.next() {
        let trimmed = line.trim();

        // Check `::peer-canvas{...}` standalone directive.
        if let Some(directive) = parse_peer_canvas_directive(trimmed) {
            flush_markdown_with_math_guard(&mut md_buf, streaming, &mut segments);
            segments.push(MessageSegment::CanvasFileDirective(directive));
            continue;
        }

        // Check fenced code blocks (` ```lang ...`).
        if let Some(after_ticks) = trimmed.strip_prefix("```") {
            let mut info_parts = after_ticks.split_whitespace();
            let lang = info_parts.next().unwrap_or("").to_ascii_lowercase();
            let info_rest = after_ticks
                .strip_prefix(&lang)
                .unwrap_or(after_ticks)
                .trim();

            if matches!(lang.as_str(), "mermaid" | "html" | "svg") {
                let mut body = String::new();
                let mut closed = false;
                for inner in lines.by_ref() {
                    if inner.trim() == "```" {
                        closed = true;
                        break;
                    }
                    if !body.is_empty() {
                        body.push('\n');
                    }
                    body.push_str(inner);
                }

                if lang == "mermaid" {
                    flush_markdown_with_math_guard(&mut md_buf, streaming, &mut segments);
                    segments.push(MessageSegment::MermaidBlock {
                        source: body,
                        closed,
                    });
                    continue;
                }

                if !closed && streaming {
                    flush_markdown_with_math_guard(&mut md_buf, streaming, &mut segments);
                    segments.push(MessageSegment::CanvasBlock {
                        title: if lang == "svg" {
                            "SVG".to_owned()
                        } else {
                            "HTML".to_owned()
                        },
                        content: body,
                        is_svg: lang == "svg",
                        closed: false,
                    });
                    continue;
                }

                if closed && promotes_html_or_svg_to_canvas(&lang, info_rest, &body) {
                    flush_markdown_with_math_guard(&mut md_buf, streaming, &mut segments);
                    segments.push(MessageSegment::CanvasBlock {
                        title: if lang == "svg" {
                            "SVG".to_owned()
                        } else {
                            "HTML".to_owned()
                        },
                        content: body,
                        is_svg: lang == "svg",
                        closed: true,
                    });
                    continue;
                }

                // Non-canvas HTML snippet falls back cleanly as syntax-highlighted code block.
                if !md_buf.is_empty() {
                    md_buf.push('\n');
                }
                md_buf.push_str(line);
                if !body.is_empty() {
                    md_buf.push('\n');
                    md_buf.push_str(&body);
                }
                if closed {
                    md_buf.push_str("\n```");
                }
                continue;
            }
        }

        if !md_buf.is_empty() {
            md_buf.push('\n');
        }
        md_buf.push_str(line);
    }

    flush_markdown_with_math_guard(&mut md_buf, streaming, &mut segments);
    segments
}

fn flush_markdown_with_math_guard(
    buf: &mut String,
    streaming: bool,
    out: &mut Vec<MessageSegment>,
) {
    if buf.trim().is_empty() {
        buf.clear();
        return;
    }
    let text = std::mem::take(buf);

    if streaming {
        // Count display math `$$` occurrences outside code fences; if odd, keep the
        // unclosed tail as monospace source until the closing `$$` arrives.
        let mut fence_open = false;
        let mut math_positions: Vec<usize> = Vec::new();
        let bytes = text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i..].starts_with(b"```") {
                fence_open = !fence_open;
                i += 3;
                continue;
            }
            if !fence_open && bytes[i..].starts_with(b"$$") {
                math_positions.push(i);
                i += 2;
                continue;
            }
            i += 1;
        }
        if math_positions.len() % 2 == 1
            && let Some(&last_open) = math_positions.last()
        {
            let head = text[..last_open].trim_end();
            let tail = text[last_open..].trim();
            if !head.is_empty() {
                out.push(MessageSegment::Markdown(head.to_owned()));
            }
            if !tail.is_empty() {
                out.push(MessageSegment::UnclosedMathSource(tail.to_owned()));
            }
            return;
        }
    }

    out.push(MessageSegment::Markdown(text));
}

/// Provides Frost v2 `TextViewParts` styling context so every `nsh_base::TextView`
/// inherits exact Paper/Obsidian typography, code-block backgrounds, inline code
/// chips, table borders, and neutral links.
pub fn provide_frost_text_view_theme(theme: Signal<FrostTheme>) {
    // Leave CodeHighlighter unset. NSH shares the editor's native grammar
    // registry and schedules costly streamed blocks off the UI thread.
    let sizes = use_context::<ChatSizes>().unwrap_or_else(|| ChatSizes(signal((14, 13))));
    provide_context(
        TextViewParts::new()
            .part(TextViewPart::Root, move |s| {
                let p = theme.get().palette();
                s.text_size(px(sizes.body())).text_color(p.graphite_base)
            })
            .part(TextViewPart::Paragraph, move |s| {
                let p = theme.get().palette();
                s.text_size(px(sizes.body())).text_color(p.graphite_base)
            })
            .part(TextViewPart::Heading, move |s| {
                let p = theme.get().palette();
                s.font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.graphite_base)
            })
            .part(TextViewPart::Code, move |s| {
                let p = theme.get().palette();
                s.font_family(FONT_STACK_MONO)
                    .text_size(px(sizes.code()))
                    .bg(p.paper_sunken)
                    .text_color(p.graphite_base)
                    .rounded(px(crate::ui::theme::RADIUS_DETAIL))
            })
            .part(TextViewPart::CodeBlock, move |s| {
                let p = theme.get().palette();
                s.bg(p.paper_sunken).rounded(px(RADIUS_ROW))
            })
            .part(TextViewPart::CodeBlockCode, move |s| {
                let p = theme.get().palette();
                s.font_family(FONT_STACK_MONO)
                    .text_size(px(sizes.code()))
                    .text_color(p.graphite_base)
            })
            .part(TextViewPart::Blockquote, move |s| {
                let p = theme.get().palette();
                s.text_color(p.graphite_soft)
            })
            .part(TextViewPart::Link, move |s| {
                let p = theme.get().palette();
                s.text_color(p.graphite_base)
            }),
    );
}

#[allow(clippy::too_many_arguments)]
fn render_segment(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    seg: MessageSegment,
    streaming: bool,
    airspace: OverlayAirspaceCoordinator,
    on_open_link: Rc<dyn Fn(String)>,
    on_expand_canvas: crate::ui::canvas::ExpandCanvas,
) -> View {
    let p = theme.get().palette();
    match seg {
        MessageSegment::Markdown(md) => view().flex_col().min_w_0().child(markdown_content(
            strings,
            move || md.clone(),
            streaming,
            on_open_link,
        )),
        MessageSegment::UnclosedMathSource(raw_tex) => view()
            .w_full()
            .px(px(10.0))
            .py(px(8.0))
            .rounded(px(RADIUS_ROW))
            .bg(p.paper_sunken)
            .child(
                text(raw_tex)
                    .font_family(FONT_STACK_MONO)
                    .text_size(px(FONT_SIZE_MICRO))
                    .text_color(p.graphite_soft),
            ),
        MessageSegment::CanvasBlock {
            title,
            content: html_body,
            is_svg,
            closed,
        } => inline_canvas_card_rc(
            theme,
            strings,
            title,
            None,
            html_body,
            is_svg,
            closed,
            airspace,
            on_expand_canvas,
        ),
        MessageSegment::CanvasFileDirective(directive) => {
            let title = directive
                .title
                .clone()
                .unwrap_or_else(|| "Canvas".to_owned());
            let file_note = format!(
                "<div style='font-size:13px'>{}</div>",
                directive.file.replace('<', "&lt;")
            );
            inline_canvas_card_rc(
                theme,
                strings,
                title,
                Some(directive.file),
                file_note,
                false,
                true,
                airspace,
                None,
            )
        }
        MessageSegment::MermaidBlock { source, closed } => {
            inline_mermaid_card(theme, strings, source, closed, airspace)
        }
    }
}

/// Renders an incremental Markdown + KaTeX + syntax-highlighted + offline Canvas/Mermaid
/// assistant reply body.
#[allow(clippy::too_many_arguments)]
pub fn rich_markdown_view(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    content: &str,
    streaming: bool,
    airspace: OverlayAirspaceCoordinator,
    on_open_link: Rc<dyn Fn(String)>,
    on_expand_canvas: crate::ui::canvas::ExpandCanvas,
) -> View {
    let segments = split_markdown_segments(content, streaming);
    let mut col = view().flex_col().gap(px(8.0)).min_w_0();
    for seg in segments {
        col = col.child(render_segment(
            theme,
            strings,
            seg,
            streaming,
            airspace,
            Rc::clone(&on_open_link),
            on_expand_canvas.clone(),
        ));
    }
    col
}

pub(crate) static PREFIX_BLOCK_MOUNT_COUNT: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// Keyed segment produced for flicker-free incremental streaming via `each`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyedSegment {
    pub key: String,
    pub segment: MessageSegment,
}

/// Splits a streaming Markdown message into stable, individually keyed blocks so
/// already-closed paragraphs, tables, and fenced code blocks never unmount/remount
/// while subsequent segments continue streaming.
pub fn split_streaming_segments(raw: &str, streaming: bool) -> Vec<KeyedSegment> {
    let base = split_markdown_segments(raw, streaming);
    let mut out = Vec::new();
    let mut idx = 0usize;
    for seg in base {
        match seg {
            MessageSegment::Markdown(md) => {
                for block in split_markdown_blocks(&md) {
                    out.push(KeyedSegment {
                        key: format!("{idx}:md"),
                        segment: MessageSegment::Markdown(block),
                    });
                    idx += 1;
                }
            }
            MessageSegment::UnclosedMathSource(src) => {
                out.push(KeyedSegment {
                    key: format!("{idx}:math"),
                    segment: MessageSegment::UnclosedMathSource(src),
                });
                idx += 1;
            }
            MessageSegment::CanvasBlock {
                title,
                content,
                is_svg,
                closed,
            } => {
                out.push(KeyedSegment {
                    key: format!("{idx}:canvas:{closed}"),
                    segment: MessageSegment::CanvasBlock {
                        title,
                        content,
                        is_svg,
                        closed,
                    },
                });
                idx += 1;
            }
            MessageSegment::CanvasFileDirective(d) => {
                out.push(KeyedSegment {
                    key: format!("{idx}:directive"),
                    segment: MessageSegment::CanvasFileDirective(d),
                });
                idx += 1;
            }
            MessageSegment::MermaidBlock { source, closed } => {
                out.push(KeyedSegment {
                    key: format!("{idx}:mermaid:{closed}"),
                    segment: MessageSegment::MermaidBlock { source, closed },
                });
                idx += 1;
            }
        }
    }
    out
}

/// Splits plain Markdown text into top-level blocks on blank lines outside code
/// fences (` ``` `) and display math (`$$...$$`).
fn split_markdown_blocks(md: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut cur = String::new();
    let mut in_fence = false;
    let mut in_math = false;
    for line in md.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            let was_fence = in_fence;
            in_fence = !in_fence;
            if !cur.is_empty() {
                cur.push('\n');
            }
            cur.push_str(line);
            if was_fence {
                blocks.push(std::mem::take(&mut cur));
            }
            continue;
        }
        if !in_fence && trimmed.contains("$$") {
            let count = trimmed.matches("$$").count();
            if count % 2 == 1 {
                in_math = !in_math;
            }
        }
        if !in_fence && !in_math && trimmed.is_empty() {
            if !cur.trim().is_empty() {
                blocks.push(std::mem::take(&mut cur));
            } else {
                cur.clear();
            }
            continue;
        }
        if !cur.is_empty() {
            cur.push('\n');
        }
        cur.push_str(line);
    }
    if !cur.trim().is_empty() {
        blocks.push(cur);
    }
    blocks
}

/// Renders a streaming assistant body whose closed prefix segments remain mounted
/// untouched via keyed [`each`] reconciliation while only the trailing Markdown
/// segment receives token deltas.
#[allow(clippy::too_many_arguments)]
pub(crate) fn streaming_segments_view(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    prefix: Memo<Vec<KeyedSegment>>,
    tail_source: Memo<Option<String>>,
    airspace: OverlayAirspaceCoordinator,
    link: Rc<dyn Fn(String)>,
    expand: crate::ui::canvas::ExpandCanvas,
) -> View {
    let prefix_link = Rc::clone(&link);
    view()
        .flex_col()
        .gap(px(8.0))
        .min_w_0()
        // Put keyed blocks beside the live tail. An empty prefix must
        // contribute no flex item and no gap above the first paragraph.
        .child(each(
            move || prefix.get(),
            |item| item.key.clone(),
            move |item, _idx| {
                let seg = item.get_untracked().segment;
                PREFIX_BLOCK_MOUNT_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                #[cfg(test)]
                if let Some(probe) = use_context::<crate::ui::runtime_fields::MountProbe>() {
                    probe
                        .prefix_block_mounts
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                render_segment(
                    theme,
                    strings,
                    seg,
                    true,
                    airspace,
                    Rc::clone(&prefix_link),
                    expand.clone(),
                )
            },
        ))
        .child(markdown_content(
            strings,
            move || tail_source.get().unwrap_or_default(),
            true,
            link,
        ))
}

fn markdown_content(
    strings: UiStrings,
    source: impl Fn() -> String + 'static,
    streaming: bool,
    link_cb: Rc<dyn Fn(String)>,
) -> impl IntoElement {
    let opts = MarkdownOptions {
        math: true,
        html: false,
        alerts: true,
        links: true,
        images: true,
        streaming,
        preserve_line_breaks: true,
        ..MarkdownOptions::default()
    };

    text_view()
        .markdown(move || Some(nsh_core::element::SharedString::from(source())))
        .options(opts)
        .selectable(true)
        .code_block_language_label(true)
        .code_block_actions(vec![
            TextViewCodeAction::new("copy").with_label(strings.code_copy_label),
        ])
        .on_link_press(move |ev: &TextViewLinkPressEvent| {
            link_cb(ev.url.to_string());
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_unclosed_math_and_mermaid_stay_source_and_upgrade_once_closed() {
        let streaming_input = "先看公式：\n\n$$\\sum_{i=1}^n x_i";
        let segs_open = split_markdown_segments(streaming_input, true);
        assert!(
            segs_open
                .iter()
                .any(|s| matches!(s, MessageSegment::UnclosedMathSource(_))),
            "unclosed streaming math must stay source"
        );

        let closed_input = "先看公式：\n\n$$\\sum_{i=1}^n x_i$$";
        let segs_closed = split_markdown_segments(closed_input, false);
        assert!(
            segs_closed
                .iter()
                .all(|s| !matches!(s, MessageSegment::UnclosedMathSource(_))),
            "closed math must upgrade to native KaTeX Markdown segment"
        );

        let streaming_mermaid = "图表：\n```mermaid\nflowchart LR\nA-->B";
        let m_open = split_markdown_segments(streaming_mermaid, true);
        assert!(matches!(
            m_open.last(),
            Some(MessageSegment::MermaidBlock { closed: false, .. })
        ));

        let closed_mermaid = "图表：\n```mermaid\nflowchart LR\nA-->B\n```";
        let m_closed = split_markdown_segments(closed_mermaid, false);
        assert!(matches!(
            m_closed.last(),
            Some(MessageSegment::MermaidBlock { closed: true, .. })
        ));
    }

    #[test]
    fn sanitize_visible_prose_removes_raw_english_enums_and_legacy_engine_name() {
        let out = sanitize_visible_prose("状态 WAITING_FOR_USER / AWAITING_OWNER · Peer 内置引擎");
        assert!(!out.contains("WAITING_FOR_USER"));
        assert!(!out.contains("AWAITING_OWNER"));
        assert!(!out.contains("Peer 内置引擎"));
        assert!(out.contains("Peer Core"));
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ChatSizes(pub Signal<(i32, i32)>);
impl ChatSizes {
    pub fn body(self) -> f32 {
        self.0.get().0 as f32
    }
    pub fn code(self) -> f32 {
        self.0.get().1 as f32
    }
}

#[cfg(test)]
mod highlighted_code {
    use super::*;
    use crate::ui::i18n::Locale;
    use nsh_core::geometry::size;

    fn program() -> String {
        let mut source = "let 名字 = \"\u{1f600}\";\n".to_string();
        source.push_str(&"// 继续输出\n".repeat(301));
        source.push_str("let end = 123;");
        source
    }

    #[component]
    fn NativeFencedCode() -> impl IntoElement {
        provide_frost_text_view_theme(signal(FrostTheme::Paper));
        let source = signal(format!("\x60\x60\x60rust\n{}\n\x60\x60\x60", program()));
        view().w_full().flex_col().child(markdown_content(
            UiStrings::for_locale(Locale::ZhCn),
            move || source.get(),
            false,
            Rc::new(|_| {}),
        ))
    }
    #[test]
    fn native_highlight_leaves_unicode_and_long_code_intact_on_copy() {
        let mut cfg =
            nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<NativeFencedCode>());
        cfg.viewport = size(px(800.), px(640.));
        let mut app = nsh_testing::Headless::start(cfg).unwrap();
        app.first_render().unwrap();
        app.wait(std::time::Duration::from_millis(350)).unwrap();
        app.press("复制代码").unwrap();
        app.wait(std::time::Duration::from_millis(100)).unwrap();
        let copied = app.screen().clipboard().unwrap();
        assert_eq!(copied.strip_suffix('\n').unwrap_or(copied), program());
    }
}
