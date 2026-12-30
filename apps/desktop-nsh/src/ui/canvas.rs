//! Isolated offline HTML/SVG Canvas WebView factory & inline conversation card.
//!
//! Security invariants preserved from Wave 0 and `page-canvas-host.mjs`:
//! - Zero host RPC bridge exposed to page scripts;
//! - Ephemeral incognito store (`incognito(true)`) + empty navigation allowlist
//!   (`allow_navigation(Vec::<String>::new())`);
//! - Fresh 128-bit OS CSPRNG CSP nonce for the static viewer (`default-src 'none'`);
//! - `#[serde(deny_unknown_fields)]` strict message schema with 128-byte cap;
//! - 512 KiB maximum offline HTML document budget;
//! - Automatic Airspace suspension when any native popover/modal is open.

#![forbid(unsafe_code)]

pub(super) mod interactive;

use crate::{
    state::RuntimeBridge,
    ui::{
        airspace::OverlayAirspaceCoordinator,
        controls::{icon_button, raised_section_card, segmented_control},
        i18n::UiStrings,
        icons::{CraftedObjectKind, PeerIconName, crafted_object_icon, peer_icon},
        theme::{FONT_SIZE_META, FONT_SIZE_MICRO, FONT_STACK_MONO, FrostTheme, RADIUS_ROW},
    },
};
use nsh_core::{
    element::{ElementRef, ImageSrc, View, WebNavigation, svg, web_view_html},
    geometry::px,
    prelude::*,
};
use serde::Deserialize;
use std::fmt;

/// Maximum JSON byte length accepted from `window.nsh.postMessage`.
pub const MAX_CANVAS_MESSAGE_BYTES: usize = 128;
/// Maximum offline HTML/SVG document size matching `page-canvas-host.mjs:130`.
pub const MAX_CANVAS_HTML_BYTES: usize = 512 * 1024;
/// Least-privilege NSH capability policy:
/// - grants desktop application lifecycle (`QuitMode::Platform`) and native clipboard, main and helper windows only;
/// - grants offline WebView with an empty remote host allowlist (`hosts: []`);
/// - denies network, filesystem, subprocess, WebView input/media/runtimeOrigin, overlays, and host JS bridge.
pub const CANVAS_CAPABILITIES_JSON: &str = r#"{"application":true,"clipboard":true,"windows":{"kinds":["normal","popup"],"levels":["normal","floating"]},"webview":{"hosts":[]}}"#;
/// Preserved attack-surface validation script executed against the sandboxed Canvas.
pub const ATTACK_MATRIX_SCRIPT: &str = include_str!("attacks.js");

const DASHBOARD_TEMPLATE: &str = include_str!("dashboard.html");
const INLINE_CANVAS_TEMPLATE: &str = include_str!("canvas_inline.html");

/// Strict set of UI-only notification events the isolated Canvas / Mermaid page may emit.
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
    NavigationDenied,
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

/// Parsed `::peer-canvas{file="...", title="...", height="..."}` inline directive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerCanvasDirective {
    pub file: String,
    pub title: Option<String>,
    pub height_px: Option<u32>,
}

/// Parses a single-line `::peer-canvas{file="..."}` directive matching `richMediaPolicy.ts`.
pub fn parse_peer_canvas_directive(line: &str) -> Option<PeerCanvasDirective> {
    let trimmed = line.trim();
    let inner = trimmed
        .strip_prefix("::peer-canvas{")
        .and_then(|s| s.strip_suffix('}'))?;

    let mut file: Option<String> = None;
    let mut title: Option<String> = None;
    let mut height_px: Option<u32> = None;

    let mut rest = inner.trim();
    while !rest.is_empty() {
        let eq = rest.find('=')?;
        let key = rest[..eq].trim();
        if key.is_empty()
            || !key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ':' | '.'))
        {
            return None;
        }
        let after_eq = rest[eq + 1..].trim_start();
        let quote = after_eq.chars().next()?;
        if quote != '"' && quote != '\'' {
            return None;
        }
        let val_rest = &after_eq[quote.len_utf8()..];
        let end_quote = val_rest.find(quote)?;
        let value = val_rest[..end_quote].trim().to_owned();
        match key {
            "file" => file = Some(value),
            "title" if !value.is_empty() => title = Some(value),
            "height" if value != "auto" => {
                let digits = value.strip_suffix("px").unwrap_or(&value);
                if let Ok(h) = digits.parse::<u32>() {
                    height_px = Some(h.clamp(80, 1200));
                }
            }
            _ => {}
        }
        rest = val_rest[end_quote + quote.len_utf8()..].trim_start();
    }

    let file = file.filter(|f| !f.is_empty())?;
    Some(PeerCanvasDirective {
        file,
        title,
        height_px,
    })
}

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

/// Wraps an offline HTML or SVG snippet into the strict CSP-nonced sandbox template
/// with live Paper/Obsidian `color-scheme` sync and 512 KiB document budget.
pub fn build_inline_canvas_html(content: &str, dark: bool) -> Result<String, CanvasSandboxError> {
    validate_offline_html_budget(content)?;
    let nonce = generate_csp_nonce()?;
    // Pass the source to the static viewer as data. Escape '<' so that
    // HTML end tags in source text cannot terminate its containing script.
    let source = serde_json::to_string(content)
        .expect("serializing a string into a JSON string is infallible")
        .replace('<', "\\u003c");
    let html = INLINE_CANVAS_TEMPLATE
        .replace("THEME", if dark { "dark" } else { "light" })
        .replace("CSP_NONCE", &nonce)
        .replace("CANVAS_BODY", &source);
    validate_offline_html_budget(&html)?;
    Ok(html)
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

/// Mode toggle inside an inline Canvas/SVG preview card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CanvasCardMode {
    Preview,
    Source,
}

/// Formats byte counts cleanly for inline Canvas/Mermaid card footers.
pub fn format_kb(bytes: usize) -> String {
    let kb = bytes as f64 / 1024.0;
    if kb < 10.0 {
        format!("{kb:.1} KB")
    } else {
        format!("{} KB", kb.ceil() as usize)
    }
}

/// Inline HTML / SVG / `::peer-canvas` sandbox card rendered inside conversation replies.
/// Features borderless segmented `预览 / 源码` switch, expand-in-work-panel action,
/// strict 512 KiB budget guard, streaming-open fallback, and automatic Airspace suspension.
#[allow(clippy::too_many_arguments)]
pub fn inline_canvas_card(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    title: String,
    file_label: Option<String>,
    content: String,
    is_svg: bool,
    closed: bool,
    airspace: OverlayAirspaceCoordinator,
    on_expand: impl Fn() + 'static,
) -> View {
    inline_canvas_card_rc(
        theme,
        strings,
        title,
        file_label,
        content,
        is_svg,
        closed,
        airspace,
        Some(std::rc::Rc::new(move |_| on_expand())),
    )
}

/// A host without a workspace or already at full width has no expansion target.
pub type ExpandCanvas = Option<std::rc::Rc<dyn Fn(crate::rpc::ExpandedCanvasArtifact)>>;

#[allow(clippy::too_many_arguments)]
pub fn inline_canvas_card_rc(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    title: String,
    file_label: Option<String>,
    content: String,
    is_svg: bool,
    closed: bool,
    airspace: OverlayAirspaceCoordinator,
    on_expand: ExpandCanvas,
) -> View {
    let mode = signal(CanvasCardMode::Preview);
    let web_ref = element_ref();
    let bytes = content.len();
    let is_oversize = bytes > MAX_CANVAS_HTML_BYTES;
    let embedded_capture = RuntimeBridge::global().is_embedded_capture();
    let wv_avail = signal(false);
    if !embedded_capture {
        let _probe = spawn(async move {
            let avail = web_view_available().await;
            let _ = wv_avail.try_set(avail);
        });
    }

    let copy_src = content.clone();
    let size_badge = format_kb(bytes);
    let content_for_body = content.clone();

    raised_section_card(theme)
        .w_full()
        .flex_col()
        .child(dynamic(move || {
            let p = theme.get().palette();
            let dark = theme.get().is_dark();
            let copy_text = copy_src.clone();
            let title_str = title.clone();
            let file_opt = file_label.clone();
            let size_str = size_badge.clone();
            let expand_cb = on_expand.clone().filter(|_| closed && !is_oversize);

            view()
                .px(px(12.0))
                .py(px(8.0))
                .bg(p.paper_sunken)
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(7.0))
                        .min_w_0()
                        .child(crafted_object_icon(CraftedObjectKind::Canvas, 18.0, dark))
                        .child(
                            text(title_str)
                                .text_size(px(FONT_SIZE_META))
                                .font_weight(FontWeight::SEMIBOLD)
                                .truncate()
                                .text_color(p.graphite_base),
                        )
                        .when_some(file_opt, |v, f| {
                            v.child(
                                text(f)
                                    .text_size(px(FONT_SIZE_MICRO))
                                    .truncate()
                                    .text_color(p.graphite_soft),
                            )
                        })
                        .child(
                            text(size_str)
                                .text_size(px(FONT_SIZE_MICRO))
                                .whitespace_nowrap()
                                .text_color(p.graphite_mute),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(4.0))
                        .flex_shrink_0()
                        .when(closed && !is_oversize, |v| {
                            v.child(segmented_control(
                                theme,
                                mode,
                                vec![
                                    (
                                        CanvasCardMode::Preview,
                                        strings.canvas_preview_tab.to_owned(),
                                    ),
                                    (CanvasCardMode::Source, strings.canvas_source_tab.to_owned()),
                                ],
                            ))
                        })
                        .child(super::conversation::actions::copy_button(
                            theme,
                            strings,
                            copy_text,
                            strings.code_copy_label,
                        ))
                        .when_some(expand_cb, |v, expand| {
                            let artifact = crate::rpc::ExpandedCanvasArtifact {
                                title: title.clone(),
                                file_label: file_label.clone(),
                                content: copy_src.clone(),
                                is_svg,
                            };
                            v.child(icon_button(
                                theme,
                                PeerIconName::Maximize,
                                13.0,
                                26.0,
                                strings.canvas_expand_in_panel,
                                || false,
                                move || expand(artifact.clone()),
                            ))
                        }),
                )
        }))
        .child(dynamic(move || {
            let p = theme.get().palette();
            let dark = theme.get().is_dark();

            if !closed {
                return view()
                    .p(px(12.0))
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        text(content_for_body.clone())
                            .font_family(FONT_STACK_MONO)
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(p.graphite_base),
                    )
                    .child(
                        text(strings.canvas_streaming_notice)
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(p.graphite_soft),
                    );
            }

            if is_oversize {
                return view()
                    .p(px(12.0))
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        text(strings.canvas_oversize_notice)
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(p.state_warn),
                    )
                    .child(
                        text(content_for_body.chars().take(1200).collect::<String>())
                            .font_family(FONT_STACK_MONO)
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(p.graphite_base),
                    );
            }

            if mode.get() == CanvasCardMode::Source {
                return view().p(px(12.0)).bg(p.paper_base).child(
                    text(content_for_body.clone())
                        .font_family(FONT_STACK_MONO)
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.graphite_base),
                );
            }

            if airspace.is_active() {
                return view()
                    .h(px(140.0))
                    .px(px(14.0))
                    .bg(p.paper_sunken)
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(px(8.0))
                    .child(peer_icon(PeerIconName::Monitor, 15.0, p.graphite_soft))
                    .child(
                        text(strings.canvas_airspace_paused)
                            .text_size(px(FONT_SIZE_META))
                            .text_color(p.graphite_soft),
                    );
            }

            let use_native_fallback = embedded_capture || !wv_avail.get();
            if is_svg && use_native_fallback {
                return view()
                    .p(px(12.0))
                    .bg(p.paper_base)
                    .items_center()
                    .justify_center()
                    .child(
                        svg(ImageSrc::svg_markup(&content_for_body))
                            .w_full()
                            .h(px(180.0)),
                    );
            }

            if use_native_fallback {
                return view()
                    .p(px(12.0))
                    .bg(p.paper_base)
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        view()
                            .px(px(10.0))
                            .py(px(8.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(p.paper_sunken)
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(crafted_object_icon(CraftedObjectKind::Canvas, 20.0, dark))
                            .child(
                                text(strings.canvas_preview_tab)
                                    .text_size(px(FONT_SIZE_META))
                                    .text_color(p.graphite_base),
                            ),
                    );
            }

            match build_inline_canvas_html(&content_for_body, dark) {
                Ok(html) => view().w_full().h(px(220.0)).child(
                    web_view_html(html, None)
                        .incognito(true)
                        .allow_navigation(Vec::<String>::new())
                        .element_ref(&web_ref)
                        .on_load(|_: &WebNavigation| {})
                        .on_message(|raw: &str| {
                            let _ = parse_canvas_message(raw);
                        })
                        .on_error(|_: &str| {})
                        .flex_1(),
                ),
                Err(_) => view().p(px(12.0)).child(
                    text(strings.canvas_oversize_notice)
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.state_warn),
                ),
            }
        }))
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
        assert_eq!(
            parse_canvas_message(r#"{"kind":"navigationDenied"}"#),
            Some(CanvasMessageKind::NavigationDenied)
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
    fn inline_canvas_html_embeds_unique_nonces_and_parses_peer_canvas_directive() {
        let a = build_inline_canvas_html("<svg><circle r='10'/></svg>", false).expect("a");
        let b = build_inline_canvas_html("<svg><circle r='10'/></svg>", true).expect("b");
        assert_ne!(a, b);
        assert!(a.contains("color-scheme: light"));
        assert!(b.contains("color-scheme: dark"));
        assert!(a.contains("default-src 'none'"));

        let parsed = parse_peer_canvas_directive(
            r#"::peer-canvas{file="reports/chart.html" title="架构图" height="320px"}"#,
        )
        .expect("directive parsed");
        assert_eq!(parsed.file, "reports/chart.html");
        assert_eq!(parsed.title.as_deref(), Some("架构图"));
        assert_eq!(parsed.height_px, Some(320));
        assert!(parse_peer_canvas_directive("plain paragraph").is_none());
    }

    #[test]
    fn offline_preview_treats_the_full_source_as_data_and_keeps_style_and_script_separate() {
        let source = r#"<html data-width="352"><style>.icon{width:12px}</style>
<body><div style="display:flex">中文 CSP_NONCE THEME</div><script>demo()</script></body></html>"#;
        let html = build_inline_canvas_html(source, false).unwrap();
        assert_eq!(html.matches("</script>").count(), 1);
        assert!(!html.contains("'unsafe-inline'"));
        assert!(html.contains("connect-src 'none'"));
        let json = html
            .split_once("const source = ")
            .unwrap()
            .1
            .lines()
            .next()
            .unwrap()
            .trim_end_matches(';');
        assert_eq!(serde_json::from_str::<String>(json).unwrap(), source);
        assert!(matches!(
            build_inline_canvas_html(&" ".repeat(MAX_CANVAS_HTML_BYTES), false),
            Err(CanvasSandboxError::DocumentTooLarge { .. })
        ));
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
        for needle in [
            "securitypolicyviolation",
            "fetchDenied",
            "imageDenied",
            "popupDenied",
            ".download",
            "navigationDenied",
            "\"kind\":\"exec\"",
            "\"extra\":true",
            "repeat(129)",
        ] {
            assert!(
                ATTACK_MATRIX_SCRIPT.contains(needle),
                "attack matrix missing check: {needle}"
            );
        }
    }

    #[test]
    fn capabilities_json_restricts_helper_windows_and_keeps_webview_offline() {
        let value: serde_json::Value =
            serde_json::from_str(CANVAS_CAPABILITIES_JSON).expect("valid capabilities JSON");
        let caps = nsh_core::access::Capabilities::from_json(&value)
            .expect("strict capabilities parse must succeed");
        assert!(caps.application, "QuitMode::Platform requires application");
        let windows = caps
            .windows
            .as_ref()
            .expect("Window Model v2 normal window grant required");
        assert!(caps.clipboard);
        assert_eq!(
            windows.kinds,
            vec![
                nsh_core::desktop::WindowKind::Normal,
                nsh_core::desktop::WindowKind::Popup
            ]
        );
        assert_eq!(
            windows.levels,
            vec![
                nsh_core::desktop::WindowLevel::Normal,
                nsh_core::desktop::WindowLevel::Floating
            ]
        );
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
