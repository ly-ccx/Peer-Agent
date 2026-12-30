//! Lightweight single-panel controlled Preview `WebView` + Native OpenUI view
//! (ADR 166 D3 focused subtraction boundary).
//!
//! Strict boundaries:
//! - ZERO multi-tab embedded browser or `NativeBrowserWindow` state machine
//!   (Agent web automation runs 100% through `crates/peer-browser` Rust CDP);
//! - Ephemeral `incognito(true)`, empty navigation allowlist, zero full host bridge;
//! - Mounted on demand ONLY when the `Preview` tab is active;
//! - Coordinated with [`OverlayAirspaceCoordinator`] so any native popover/menu/modal
//!   immediately suspends the OS WebView surface (preventing Windows WebView2 occlusion);
//! - Honest graceful fallback when WebKitGTK is unavailable on Linux (`!webview_available`).

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    element::{View, scroll, web_view_html},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{ControlledPreviewState, OpenUiResultState},
    state::RuntimeBridge,
    ui::{
        airspace::OverlayAirspaceCoordinator,
        canvas::{build_inline_canvas_html, interactive},
        controls::{neutral_badge, raised_section_card},
        i18n::UiStrings,
        icons::{PeerIconName, peer_icon},
        theme::{FONT_SIZE_META, FONT_SIZE_MICRO, FrostTheme, RADIUS_ROW},
        workbench::openui_view::openui_results_view,
    },
};

/// Per-window presentation intent. Never serialized or reconstructed from a
/// workbench snapshot. Only the matching local read may use this live click.
#[derive(Clone, Copy)]
pub(in crate::ui) struct LocalHtmlSession(pub Signal<Option<u64>>);

impl LocalHtmlSession {
    pub(in crate::ui) fn expire_when_hidden(self, visible: impl Fn() -> bool + 'static) {
        effect(move || {
            if self.0.get().is_some() && !visible() {
                self.0.set(None);
            }
        });
    }
}

fn interactive_read(preview: Option<&ControlledPreviewState>, live: Option<u64>) -> Option<u64> {
    live.filter(|id| preview.is_some_and(|p| p.mounted && p.html_open == Some(*id)))
}

/// Resolves which preview surface should render given Airspace occlusion & OS WebView support.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlledPreviewRenderState {
    AirspaceSuspended,
    WebViewUnavailableFallback,
    LiveIncognitoWebView,
}

/// Pure testable state resolver for the controlled Preview surface.
pub fn resolve_controlled_preview_state(
    airspace_active: bool,
    webview_available: bool,
    embedded_capture: bool,
) -> ControlledPreviewRenderState {
    if airspace_active {
        ControlledPreviewRenderState::AirspaceSuspended
    } else if embedded_capture || !webview_available {
        ControlledPreviewRenderState::WebViewUnavailableFallback
    } else {
        ControlledPreviewRenderState::LiveIncognitoWebView
    }
}

/// Renders the lightweight single-panel controlled Preview + native OpenUI interactive results.
#[allow(clippy::too_many_arguments)]
pub fn workbench_preview_view(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    preview: Option<&ControlledPreviewState>,
    openui_results: &[OpenUiResultState],
    airspace: OverlayAirspaceCoordinator,
    webview_available_override: Option<bool>,
    on_cleanup_openui: Rc<dyn Fn(String)>,
) -> View {
    let p = theme.get().palette();
    let has_content = preview.is_some_and(|p| {
        !p.html_content.trim().is_empty() || !p.summary_fallback.trim().is_empty()
    });
    if !has_content && openui_results.is_empty() {
        return view().p(px(12.)).child(
            text(if strings.locale.is_zh() {
                "暂无可预览的内容"
            } else {
                "Nothing to preview"
            })
            .text_color(p.graphite_soft),
        );
    }
    let session = use_context::<LocalHtmlSession>();
    let live = interactive_read(preview, session.and_then(|s| s.0.get()));
    let embedded_capture = RuntimeBridge::global().is_embedded_capture();
    let wv_avail = signal(webview_available_override.unwrap_or(false));

    if webview_available_override.is_none() && !embedded_capture {
        let _probe = spawn(async move {
            let avail = web_view_available().await;
            let _ = wv_avail.try_set(avail);
        });
    }

    let preview_cloned = preview.cloned();
    let interactive_page =
        live.map(|id| interactive::build(preview.map_or("", |p| p.html_content.as_str()), id));
    let too_large = interactive_page.as_ref().is_some_and(Result::is_err);
    let single = has_content && openui_results.is_empty();
    let load_failed = signal(false);
    let preview_card =
        raised_section_card(theme)
            .test_id("preview-card")
            .w_full()
            .when(single, |v| v.flex_1().min_h_0())
            .p(px(11.0))
            .flex_col()
            .gap(px(8.0))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .w_full()
                    .flex_shrink_0()
                    .child(
                        view()
                            .flex_1()
                            .min_w_0()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .child(peer_icon(PeerIconName::Monitor, 14.0, p.graphite_soft))
                            .child(
                                text(preview.map(|pr| pr.title.clone()).unwrap_or_else(|| {
                                    strings.wb_preview_controlled_title.to_owned()
                                }))
                                .min_w_0()
                                .truncate()
                                .text_size(px(FONT_SIZE_META))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.graphite_base),
                            ),
                    )
                    .child(dynamic(move || {
                        let running = live.is_some()
                            && wv_avail.get()
                            && !load_failed.get()
                            && !airspace.is_active()
                            && !embedded_capture;
                        if running && too_large {
                            return neutral_badge(
                                theme,
                                if strings.locale.is_zh() {
                                    "超出预览限制"
                                } else {
                                    "Preview too large"
                                },
                            );
                        }
                        neutral_badge(
                            theme,
                            match (strings.locale.is_zh(), running) {
                                (true, true) => "离线交互",
                                (false, true) => "Offline interactive",
                                (true, false) => "静态预览",
                                (false, false) => "Static preview",
                            },
                        )
                    })),
            )
            .child(dynamic(move || {
                let pal = theme.get().palette();
                let dark = theme.get().is_dark();
                let state = resolve_controlled_preview_state(
                    airspace.is_active(),
                    wv_avail.get() && !load_failed.get(),
                    embedded_capture,
                );
                match state {
                    ControlledPreviewRenderState::AirspaceSuspended => view()
                        .h(px(136.0))
                        .p(px(12.0))
                        .rounded(px(RADIUS_ROW))
                        .bg(pal.paper_sunken)
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap(px(8.0))
                        .child(peer_icon(PeerIconName::Monitor, 15.0, pal.graphite_soft))
                        .child(
                            text(strings.wb_preview_airspace_paused)
                                .text_size(px(FONT_SIZE_META))
                                .text_color(pal.graphite_soft),
                        ),
                    ControlledPreviewRenderState::WebViewUnavailableFallback => {
                        let summary = preview_cloned
                            .as_ref()
                            .map(|pr| pr.summary_fallback.clone())
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_default();
                        view()
                            .p(px(12.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(pal.paper_sunken)
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(peer_icon(PeerIconName::Info, 14.0, pal.graphite_soft))
                                    .child(
                                        text(strings.wb_preview_linux_fallback)
                                            .text_size(px(FONT_SIZE_MICRO))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.graphite_base),
                                    ),
                            )
                            .child(
                                text(summary)
                                    .text_size(px(FONT_SIZE_MICRO))
                                    .text_color(pal.graphite_soft),
                            )
                    }
                    ControlledPreviewRenderState::LiveIncognitoWebView => {
                        let raw_html = preview_cloned
                            .as_ref()
                            .map(|pr| pr.html_content.as_str())
                            .unwrap_or_default();
                        let page = interactive_page
                            .clone()
                            .unwrap_or_else(|| build_inline_canvas_html(raw_html, dark));
                        match page {
                            Ok(html) => view()
                                .w_full()
                                .min_h_0()
                                .when(single, |v| v.flex_1())
                                .when(!single, |v| v.h(px(488.)))
                                .child(
                                    web_view_html(html, None)
                                        .test_id("workbench-preview-webview")
                                        .incognito(true)
                                        .allow_navigation(Vec::<String>::new())
                                        .on_error(move |_: &str| {
                                            let _ = load_failed.try_set(true);
                                        })
                                        .flex_1(),
                                ),
                            Err(_) => view().p(px(10.0)).child(
                                text(strings.canvas_oversize_notice)
                                    .text_size(px(FONT_SIZE_MICRO))
                                    .text_color(pal.state_warn),
                            ),
                        }
                    }
                }
            }));

    if single {
        return preview_card;
    }

    let openui_section = view()
        .flex_col()
        .gap(px(6.0))
        .child(
            text(strings.wb_openui_heading)
                .text_size(px(FONT_SIZE_META))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.graphite_base),
        )
        .child(openui_results_view(
            theme,
            strings,
            openui_results,
            on_cleanup_openui,
        ));

    view().flex_1().min_h_0().w_full().child(
        scroll().flex_1().child(
            view()
                .flex_col()
                .gap(px(10.0))
                .when(has_content, |v| v.child(preview_card))
                .when(!openui_results.is_empty(), |v| v.child(openui_section)),
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restoring_a_snapshot_without_the_original_live_click_is_static() {
        let mut p = ControlledPreviewState {
            html_open: Some(42),
            mounted: true,
            ..Default::default()
        };
        assert_eq!(interactive_read(Some(&p), Some(42)), Some(42));
        assert_eq!(interactive_read(Some(&p), None), None);
        assert_eq!(interactive_read(Some(&p), Some(43)), None);
        p.mounted = false;
        assert_eq!(interactive_read(Some(&p), Some(42)), None);
        assert_eq!(interactive_read(None, Some(42)), None);
    }

    #[test]
    fn controlled_preview_suspends_on_airspace_and_falls_back_without_webkitgtk() {
        assert_eq!(
            resolve_controlled_preview_state(true, true, false),
            ControlledPreviewRenderState::AirspaceSuspended
        );
        assert_eq!(
            resolve_controlled_preview_state(false, false, false),
            ControlledPreviewRenderState::WebViewUnavailableFallback
        );
        assert_eq!(
            resolve_controlled_preview_state(false, true, false),
            ControlledPreviewRenderState::LiveIncognitoWebView
        );
    }
}
