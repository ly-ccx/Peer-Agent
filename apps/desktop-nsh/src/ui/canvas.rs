//! Isolated offline HTML/SVG Canvas WebView factory.
//!
//! Security invariants preserved from `exp-nsh-native-app` and `page-canvas-host.mjs`:
//! - Zero host RPC bridge exposed to page scripts;
//! - Ephemeral incognito store (`incognito(true)`) + empty navigation allowlist
//!   (`allow_navigation(Vec::<String>::new())`);
//! - Fresh 128-bit OS CSPRNG CSP nonce per render (`default-src 'none'`);
//! - `#[serde(deny_unknown_fields)]` strict message schema with 128-byte cap;
//! - 512 KiB maximum offline HTML document budget.

use nsh_core::{
    element::{ElementRef, View, WebNavigation, web_view_html},
    prelude::*,
};
use serde::Deserialize;
use std::fmt;

/// Maximum JSON byte length accepted from `window.nsh.postMessage`.
pub const MAX_CANVAS_MESSAGE_BYTES: usize = 128;
/// Maximum offline HTML/SVG document size matching `page-canvas-host.mjs:130`.
pub const MAX_CANVAS_HTML_BYTES: usize = 512 * 1024;
/// Least-privilege NSH v0.10.1 capability policy:
/// - grants desktop application lifecycle (`QuitMode::Platform`) and normal windows only;
/// - grants offline WebView with an empty remote host allowlist (`hosts: []`);
/// - denies network, filesystem, subprocess, WebView input/media/runtimeOrigin, overlays, and host JS bridge.
pub const CANVAS_CAPABILITIES_JSON: &str =
    r#"{"application":true,"windows":{"kinds":["normal"]},"webview":{"hosts":[]}}"#;
/// Preserved attack-surface validation script executed against the sandboxed Canvas.
pub const ATTACK_MATRIX_SCRIPT: &str = include_str!("attacks.js");

const DASHBOARD_TEMPLATE: &str = include_str!("dashboard.html");

/// Strict set of UI-only notification events the isolated Canvas page may emit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CanvasMessageKind {
    Ready,
    Toggle,
    Intact,
    PopupDenied,
    DownloadDenied,
    FetchDenied,
    ImageDenied,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CanvasMessageEnvelope {
    kind: CanvasMessageKind,
}

/// Errors produced while preparing an isolated offline Canvas document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CanvasSandboxError {
    RandomnessUnavailable(String),
    DocumentTooLarge { actual: usize, max: usize },
}

impl fmt::Display for CanvasSandboxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RandomnessUnavailable(err) => write!(f, "OS CSPRNG unavailable: {err}"),
            Self::DocumentTooLarge { actual, max } => {
                write!(
                    f,
                    "offline canvas HTML exceeds budget ({actual} > {max} bytes)"
                )
            }
        }
    }
}

impl std::error::Error for CanvasSandboxError {}

/// Parses an inbound `window.nsh.postMessage` payload strictly under
/// `#[serde(deny_unknown_fields)]` and `MAX_CANVAS_MESSAGE_BYTES`.
pub fn parse_canvas_message(raw: &str) -> Option<CanvasMessageKind> {
    if raw.len() > MAX_CANVAS_MESSAGE_BYTES {
        return None;
    }
    serde_json::from_str::<CanvasMessageEnvelope>(raw)
        .ok()
        .map(|envelope| envelope.kind)
}

/// Generates a fresh 128-bit lowercase hexadecimal CSP nonce from the OS CSPRNG.
pub fn generate_csp_nonce() -> Result<String, CanvasSandboxError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|err| CanvasSandboxError::RandomnessUnavailable(err.to_string()))?;
    Ok(format!("{:032x}", u128::from_le_bytes(bytes)))
}

/// Builds the isolated offline dashboard HTML/SVG document with a fresh 128-bit
/// CSP nonce and theme binding (`light` or `dark`), enforcing the 512 KiB budget.
pub fn build_dashboard_html(dark: bool) -> Result<String, CanvasSandboxError> {
    let nonce = generate_csp_nonce()?;
    let html = DASHBOARD_TEMPLATE
        .replace("THEME", if dark { "dark" } else { "light" })
        .replace("CSP_NONCE", &nonce);
    validate_offline_html_budget(&html)?;
    Ok(html)
}

/// Enforces the 512 KiB size limit for any offline HTML/SVG Canvas document.
pub fn validate_offline_html_budget(html: &str) -> Result<(), CanvasSandboxError> {
    if html.len() > MAX_CANVAS_HTML_BYTES {
        return Err(CanvasSandboxError::DocumentTooLarge {
            actual: html.len(),
            max: MAX_CANVAS_HTML_BYTES,
        });
    }
    Ok(())
}

/// Constructs the sole sanctioned offline HTML/SVG Canvas `WebView` element:
/// ephemeral incognito storage, empty navigation allowlist, zero host bridge,
/// and strict `#[serde(deny_unknown_fields)]` message filtering.
pub fn offline_canvas_view<F, E>(
    dark: bool,
    web_ref: &ElementRef,
    on_message: F,
    on_error: E,
) -> Result<View, CanvasSandboxError>
where
    F: Fn(Option<CanvasMessageKind>) + 'static,
    E: Fn(&str) + 'static,
{
    let html = build_dashboard_html(dark)?;
    Ok(view().flex_1().child(
        web_view_html(html, None)
            .incognito(true)
            .allow_navigation(Vec::<String>::new())
            .element_ref(web_ref)
            .on_load(|_: &WebNavigation| {})
            .on_message(move |raw: &str| on_message(parse_canvas_message(raw)))
            .on_error(on_error)
            .flex_1(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_message_schema_rejects_unknown_fields_oversize_and_forged_commands() {
        for rejected in [
            r#"{"kind":"ready","payload":"x"}"#,
            r#"{"kind":"eval"}"#,
            r#"{"kind":"exec"}"#,
            r#"{"kind":"ready","kind":"toggle"}"#,
            r#"{"kind":"ready","extra":true}"#,
            "",
            &"a".repeat(MAX_CANVAS_MESSAGE_BYTES + 1),
        ] {
            assert!(
                parse_canvas_message(rejected).is_none(),
                "must reject untrusted canvas message: {rejected}"
            );
        }

        assert_eq!(
            parse_canvas_message(r#"{"kind":"ready"}"#),
            Some(CanvasMessageKind::Ready)
        );
        assert_eq!(
            parse_canvas_message(r#"{"kind":"popupDenied"}"#),
            Some(CanvasMessageKind::PopupDenied)
        );
        assert_eq!(
            parse_canvas_message(r#"{"kind":"downloadDenied"}"#),
            Some(CanvasMessageKind::DownloadDenied)
        );
        assert_eq!(
            parse_canvas_message(r#"{"kind":"fetchDenied"}"#),
            Some(CanvasMessageKind::FetchDenied)
        );
        assert_eq!(
            parse_canvas_message(r#"{"kind":"imageDenied"}"#),
            Some(CanvasMessageKind::ImageDenied)
        );
    }

    #[test]
    fn dashboard_html_embeds_unique_128bit_csprng_csp_nonce_and_strict_directives() {
        let first = build_dashboard_html(false).expect("first html");
        let second = build_dashboard_html(true).expect("second html");
        assert_ne!(first, second);
        assert!(first.contains("color-scheme: light"));
        assert!(second.contains("color-scheme: dark"));

        let nonce = first
            .split("nonce-")
            .nth(1)
            .and_then(|s| s.split('\'').next())
            .expect("CSP nonce present");
        assert_eq!(nonce.len(), 32);
        assert!(nonce.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(first.matches(nonce).count(), 4);

        for directive in [
            "default-src 'none'",
            "connect-src 'none'",
            "frame-src 'none'",
            "object-src 'none'",
            "base-uri 'none'",
            "form-action 'none'",
        ] {
            assert!(
                first.contains(directive),
                "missing strict CSP directive: {directive}"
            );
        }
    }

    #[test]
    fn offline_html_budget_enforces_512kib_cap() {
        assert!(validate_offline_html_budget(&"x".repeat(MAX_CANVAS_HTML_BYTES)).is_ok());
        let err = validate_offline_html_budget(&"x".repeat(MAX_CANVAS_HTML_BYTES + 1))
            .expect_err("oversize HTML must be rejected");
        assert_eq!(
            err,
            CanvasSandboxError::DocumentTooLarge {
                actual: MAX_CANVAS_HTML_BYTES + 1,
                max: MAX_CANVAS_HTML_BYTES,
            }
        );
    }

    #[test]
    fn attack_matrix_script_covers_all_exfiltration_and_injection_vectors() {
        for marker in [
            "securitypolicyviolation",
            "fetchDenied",
            "imageDenied",
            "popupDenied",
            "a.download",
            "\"kind\":\"exec\"",
        ] {
            // Confirm `download` vector is present via `.download`.
            let needle = if marker == "a.download" {
                ".download"
            } else {
                marker
            };
            assert!(
                ATTACK_MATRIX_SCRIPT.contains(needle),
                "attack matrix missing check: {needle}"
            );
        }
    }

    #[test]
    fn capabilities_json_grants_only_normal_window_and_empty_webview_hosts() {
        let value: serde_json::Value =
            serde_json::from_str(CANVAS_CAPABILITIES_JSON).expect("valid capabilities JSON");
        let caps = nsh_core::access::Capabilities::from_json(&value)
            .expect("strict capabilities parse must succeed");
        assert!(caps.application, "QuitMode::Platform requires application");
        let windows = caps
            .windows
            .as_ref()
            .expect("Window Model v2 normal window grant required");
        assert_eq!(windows.kinds, vec![nsh_core::desktop::WindowKind::Normal]);
        assert!(!windows.overlay, "overlays must stay denied");
        assert_eq!(
            caps.webview,
            Some(Vec::new()),
            "WebView must allow zero remote hosts"
        );
        assert!(!caps.webview_input);
        assert!(!caps.webview_runtime_origin);
        assert!(caps.webview_media.is_empty());
        assert!(caps.network.hosts.is_empty());
        assert!(caps.network.http.is_empty());
        assert!(caps.network.sockets.is_empty());
        assert!(caps.host.is_empty());
        assert!(caps.open_url.is_none());
    }
}
