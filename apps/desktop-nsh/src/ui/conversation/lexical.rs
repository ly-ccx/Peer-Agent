//! Bounded lexical emphasis. TextView keeps the original source, language
//! label, selection and copy actions. No compiled grammar cache is needed.
//!
//! Note: `nsh-base-0.10.1`'s built-in `StreamedCode` incremental highlighter
//! is compile-time gated behind `#[cfg(feature = "highlight")]`, which
//! `apps/desktop-nsh/Cargo.toml` omits to avoid bundling `syntect`/`two-face`.
//! This highlighter uses a fast ASCII byte scanner + last-block cache so
//! unchanged blocks cost O(1) and streaming growth avoids redundant UTF-8 decoding.

use std::cell::RefCell;
use std::hash::{Hash, Hasher};

use crate::ui::theme::FrostTheme;
use nsh_base::text_view::CodeHighlighter;
use nsh_core::{element::StyleRefinement, prelude::*};

type TokenSpan = (std::ops::Range<usize>, bool);
type LexicalCacheEntry = (String, u64, usize, Vec<TokenSpan>);

pub(super) fn highlighter(theme: Signal<FrostTheme>) -> CodeHighlighter {
    thread_local! {
        static CACHE: RefCell<Option<LexicalCacheEntry>> = const { RefCell::new(None) };
    }
    CodeHighlighter::new(move |block| {
        let p = theme.get().palette();
        let lang = block.language.as_deref().unwrap_or_default();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        block.code.hash(&mut hasher);
        let digest = hasher.finish();
        let len = block.code.len();
        let cached_spans = CACHE.with(|slot| {
            let mut guard = slot.borrow_mut();
            if let Some((cl, ch, clen, spans)) = guard.as_ref()
                && cl == lang
                && *ch == digest
                && *clen == len
            {
                return spans.clone();
            }
            let computed = tokens(lang, &block.code);
            *guard = Some((lang.to_owned(), digest, len, computed.clone()));
            computed
        });
        cached_spans
            .into_iter()
            .map(|(range, literal)| {
                let style = StyleRefinement::default();
                (
                    range,
                    if literal {
                        style.text_color(p.diff_add_fg)
                    } else {
                        style
                            .text_color(p.diff_hunk_fg)
                            .font_weight(FontWeight::SEMIBOLD)
                    },
                )
            })
            .collect()
    })
}

fn is_keyword(word: &str) -> bool {
    matches!(
        word,
        "fn" | "let"
            | "mut"
            | "pub"
            | "struct"
            | "impl"
            | "enum"
            | "match"
            | "use"
            | "def"
            | "class"
            | "import"
            | "from"
            | "if"
            | "else"
            | "elif"
            | "for"
            | "in"
            | "while"
            | "const"
            | "var"
            | "function"
            | "async"
            | "await"
            | "return"
            | "echo"
            | "then"
            | "fi"
            | "do"
            | "done"
            | "export"
            | "true"
            | "false"
            | "null"
            | "None"
            | "True"
            | "False"
    )
}

fn tokens(language: &str, source: &str) -> Vec<(std::ops::Range<usize>, bool)> {
    if source.len() > 24 * 1024
        || language.len() > 16
        || !matches!(
            language.to_ascii_lowercase().as_str(),
            "rust"
                | "rs"
                | "python"
                | "py"
                | "javascript"
                | "js"
                | "json"
                | "bash"
                | "shell"
                | "sh"
                | "zsh"
        )
    {
        return Vec::new();
    }
    let bytes = source.as_bytes();
    if bytes.iter().filter(|&&b| b == b'\n').count() >= 300 {
        return Vec::new();
    }
    let mut spans = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if spans.len() >= 512 {
            return Vec::new();
        }
        let b = bytes[i];
        match b {
            b'"' | b'\'' | b'`' => {
                let start = i;
                let quote = b;
                i += 1;
                while i < bytes.len() {
                    let c = bytes[i];
                    i += 1;
                    if c == quote || c == b'\n' {
                        break;
                    }
                    if c == b'\\' && i < bytes.len() {
                        let ch_len = source[i..].chars().next().map_or(1, char::len_utf8);
                        i += ch_len;
                    }
                }
                spans.push((start..i, true));
            }
            c if c.is_ascii_alphanumeric() || c == b'_' => {
                let start = i;
                i += 1;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                if is_keyword(&source[start..i]) {
                    spans.push((start..i, false));
                }
            }
            c if c < 0x80 => {
                i += 1;
            }
            _ => {
                let ch_len = source[i..].chars().next().map_or(1, char::len_utf8);
                i += ch_len;
            }
        }
    }
    spans
}

#[test]
fn bounded_without_altering_source() {
    let source = "let 名字 = \"\u{1f600}\";";
    let spans = tokens("rust", source);
    assert_eq!(&source[spans[0].0.clone()], "let");
    assert_eq!(&source[spans[1].0.clone()], "\"\u{1f600}\"");
    assert!(tokens("typescript", source).is_empty());
    assert!(tokens("js", &"const x=1;\n".repeat(301)).is_empty());
    assert!(tokens("python", &"def ".repeat(7000)).is_empty());
}
