//! Bounded lexical emphasis. TextView keeps the original source, language
//! label, selection and copy actions. No compiled grammar cache is needed.
use crate::ui::theme::FrostTheme;
use nsh_base::text_view::CodeHighlighter;
use nsh_core::{element::StyleRefinement, prelude::*};

pub(super) fn highlighter(theme: Signal<FrostTheme>) -> CodeHighlighter {
    CodeHighlighter::new(move |block| {
        let p = theme.get().palette();
        tokens(block.language.as_deref().unwrap_or_default(), &block.code)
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
        || source.lines().take(301).count() > 300
    {
        return Vec::new();
    }
    let mut spans = Vec::new();
    let mut chars = source.char_indices().peekable();
    while let Some((start, ch)) = chars.next() {
        if spans.len() >= 512 {
            return Vec::new();
        }
        let literal = match ch {
            '"' | '\'' | '`' => {
                while let Some((_, c)) = chars.next() {
                    if c == ch || c == '\n' {
                        break;
                    }
                    if c == '\\' {
                        chars.next();
                    }
                }
                true
            }
            c if c.is_alphanumeric() || c == '_' => {
                while chars
                    .next_if(|(_, c)| c.is_alphanumeric() || *c == '_')
                    .is_some()
                {}
                let word = &source[start..chars.peek().map_or(source.len(), |v| v.0)];
                if !matches!(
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
                ) {
                    continue;
                }
                false
            }
            _ => continue,
        };
        spans.push((start..chars.peek().map_or(source.len(), |v| v.0), literal));
    }
    spans
}

#[test]
fn bounded_without_altering_source() {
    let source = "let 名字 = \"\u{1f600}\";";
    let spans = tokens("rust", source);
    assert_eq!(&source[spans[1].0.clone()], "\"\u{1f600}\"");
    assert!(tokens("typescript", source).is_empty());
    assert!(tokens("js", &"const x=1;\n".repeat(301)).is_empty());
    assert!(tokens("python", &"def ".repeat(7000)).is_empty());
}
