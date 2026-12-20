//! On-demand lightweight `Terminal` tab (`nsh-base` `term` feature).
//!
//! Lifecycle invariant (ADR 166 Wave 3):
//! - NEVER mounted eagerly; zero background processes and zero idle timers while closed;
//! - Mounts `nsh_base::terminal()` ONLY when the user explicitly activates the Terminal view;
//! - Closing the terminal tab/session drops the view and emulator immediately (`cleanup`).

#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicUsize, Ordering};

use nsh_base::terminal;
use nsh_core::{element::View, geometry::px, prelude::*};

use crate::ui::{
    controls::{empty_state, primary_button, secondary_button},
    i18n::UiStrings,
    icons::{PeerIconName, peer_icon},
    theme::{FONT_SIZE_META, FONT_SIZE_MICRO, FONT_STACK_MONO, FrostTheme, RADIUS_ROW},
};

static ACTIVE_TERMINAL_INSTANCES: AtomicUsize = AtomicUsize::new(0);

/// Returns the number of currently mounted on-demand Terminal instances (0 when closed).
pub fn active_terminal_instance_count() -> usize {
    ACTIVE_TERMINAL_INSTANCES.load(Ordering::SeqCst)
}

/// Renders the strictly lazy-mounted `Terminal` tab.
/// When `mounted` is `false`, zero terminal emulators or timers exist.
pub fn workbench_terminal_view(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    workspace_root: String,
    mounted: Signal<bool>,
) -> View {
    view()
        .flex_1()
        .min_h_0()
        .w_full()
        .flex_col()
        .child(dynamic(move || {
            if !mounted.get() {
                return view()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .flex_col()
                    .gap(px(10.0))
                    .child(empty_state(
                        theme,
                        PeerIconName::Terminal,
                        strings.wb_term_lazy_title,
                        strings.wb_term_lazy_desc,
                    ))
                    .child(primary_button(
                        theme,
                        strings.wb_term_mount_now,
                        Some(PeerIconName::Play),
                        move || mounted.set(true),
                    ));
            }

            mounted_terminal_pane(theme, strings, workspace_root.clone(), mounted)
        }))
}

fn mounted_terminal_pane(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    workspace_root: String,
    mounted: Signal<bool>,
) -> View {
    let p = theme.get().palette();
    ACTIVE_TERMINAL_INSTANCES.fetch_add(1, Ordering::SeqCst);
    cleanup(|| {
        ACTIVE_TERMINAL_INSTANCES.fetch_sub(1, Ordering::SeqCst);
    });

    let term_el = terminal()
        .scrollback(1000)
        .font_family(Some(FONT_STACK_MONO.into()))
        .font_size(px(12.5))
        .line_height(px(18.0))
        .cursor_blink(false)
        .accessibility_label(Some(strings.wb_tab_terminal.into()))
        .on_data(|_bytes: &SharedString| {});

    view()
        .flex_1()
        .min_h_0()
        .w_full()
        .flex_col()
        .gap(px(6.0))
        .child(
            view()
                .px(px(10.0))
                .py(px(6.0))
                .rounded(px(RADIUS_ROW))
                .bg(p.paper_sunken)
                .flex_row()
                .items_center()
                .justify_between()
                .flex_shrink_0()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .min_w_0()
                        .child(peer_icon(PeerIconName::Terminal, 13.5, p.graphite_base))
                        .child(
                            text(workspace_root)
                                .font_family(FONT_STACK_MONO)
                                .text_size(px(FONT_SIZE_MICRO))
                                .truncate()
                                .text_color(p.graphite_soft),
                        ),
                )
                .child(secondary_button(
                    theme,
                    strings.wb_term_close_session,
                    Some(PeerIconName::Close),
                    move || mounted.set(false),
                )),
        )
        .child(
            view()
                .flex_1()
                .min_h_0()
                .w_full()
                .p(px(8.0))
                .rounded(px(RADIUS_ROW))
                .bg(p.paper_sunken)
                .text_size(px(FONT_SIZE_META))
                .text_color(p.graphite_base)
                .child(term_el),
        )
}
