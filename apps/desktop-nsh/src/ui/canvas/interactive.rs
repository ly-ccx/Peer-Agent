//! Single-file workbench preview. The outer document has no script, host
//! actions, or message listener. Its CSP is inherited by about:srcdoc.
//! User bytes occur only inside the escaped attribute of an opaque frame.
use super::{CanvasSandboxError, validate_offline_html_budget};

const SHELL: &str = include_str!("interactive.html");
const FRAME_START: &str = include_str!("frame_start.html");

pub(in crate::ui) fn build(content: &str, open_id: u64) -> Result<String, CanvasSandboxError> {
    validate_offline_html_budget(content)?;
    // Escape ampersands first so entities are decoded exactly once by the
    // outer parser. Put frame-local defaults before any document script.
    let source = format!("{FRAME_START}{content}")
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;");
    let html =
        SHELL
            .replace("OPEN_ID", &open_id.to_string())
            .replacen("LOCAL_DOCUMENT", &source, 1);
    validate_offline_html_budget(&html)?;
    Ok(html)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_page_is_data_in_an_opaque_frame_without_a_peer_listener() {
        let source = r#"<button onclick="go()">&lt;&amp;</button><script>go()</script>"#;
        let a = build(source, 7).unwrap();
        assert_eq!(a, build(source, 7).unwrap());
        assert_ne!(a, build(source, 8).unwrap());
        assert_eq!(a.matches("<iframe").count(), 1);
        assert!(a.contains(r#"sandbox="allow-scripts""#));
        for part in [
            "default-src 'none'",
            "connect-src 'none'",
            "frame-src 'none'",
            "form-action 'none'",
            "object-src 'none'",
            "base-uri 'none'",
            "worker-src 'none'",
            "&lt;script>go()",
            "onclick=&quot;go()&quot;",
            "&amp;lt;&amp;amp;",
        ] {
            assert!(a.contains(part), "{part}");
        }
        for part in [
            "allow-same-origin",
            "allow-popups",
            "allow-forms",
            "allow-top-navigation",
            "unsafe-eval",
            "window.nsh",
            "<script",
            "<button",
        ] {
            assert!(!a.contains(part), "{part}");
        }
    }

    #[test]
    fn no_truncation_or_template_expansion() {
        let a = build(r#"" ></iframe><script>LOCAL_DOCUMENT OPEN_ID</script>"#, 9).unwrap();
        assert_eq!(a.matches("</iframe>").count(), 1);
        assert!(a.contains("&lt;script>LOCAL_DOCUMENT OPEN_ID"));
        assert!(build(&"x".repeat(super::super::MAX_CANVAS_HTML_BYTES + 1), 1).is_err());
        assert!(build(&"&".repeat(130_000), 1).is_err());
    }
}
