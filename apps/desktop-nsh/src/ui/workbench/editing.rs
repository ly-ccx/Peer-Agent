//! ResourceEdit draft persistence & optimistic baseline verification toolbar
//! (`resource_edit.*` continuity, ADR 165 Wave 3A).

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{element::View, geometry::px, prelude::*};

use crate::{
    rpc::{ResourceEditDraftState, short_version_tag},
    ui::{
        controls::{neutral_badge, primary_button, secondary_button},
        i18n::UiStrings,
        icons::{PeerIconName, peer_icon},
        theme::{FONT_SIZE_META, FONT_SIZE_MICRO, FONT_STACK_MONO, FrostTheme, RADIUS_ROW},
    },
};

/// Callbacks for ResourceEdit draft continuity actions.
#[derive(Clone)]
pub struct ResourceEditCallbacks {
    pub on_save_draft: Rc<dyn Fn(String)>,
    pub on_submit_draft: Rc<dyn Fn()>,
    pub on_discard_draft: Rc<dyn Fn()>,
}

/// Renders the ResourceEdit status & conflict strip when editing a document/source file.
pub fn resource_edit_toolbar(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    draft: &ResourceEditDraftState,
    callbacks: &ResourceEditCallbacks,
) -> View {
    let p = theme.get().palette();
    let save_cb = Rc::clone(&callbacks.on_save_draft);
    let submit_cb = Rc::clone(&callbacks.on_submit_draft);
    let discard_cb = Rc::clone(&callbacks.on_discard_draft);
    let draft_text_for_save = draft.draft_text.clone();
    let delta_lines = draft.uncommitted_line_delta();
    let base_tag = short_version_tag(&draft.base_version);

    let mut bar = view().w_full().flex_col().gap(px(6.0)).child(
        view()
            .w_full()
            .px(px(10.0))
            .py(px(7.0))
            .rounded(px(RADIUS_ROW))
            .bg(p.paper_sunken)
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .min_w_0()
                    .child(peer_icon(PeerIconName::Pencil, 13.0, p.graphite_base))
                    .child(neutral_badge(theme, format!("rev {}", draft.revision)))
                    .child(neutral_badge(theme, format!("base {base_tag}")))
                    .when(draft.dirty, |row| {
                        row.child(neutral_badge(theme, format!("{delta_lines} changed")))
                    }),
            )
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(5.0))
                    .flex_shrink_0()
                    .child(secondary_button(
                        theme,
                        strings.wb_edit_save_draft,
                        None,
                        move || save_cb(draft_text_for_save.clone()),
                    ))
                    .child(primary_button(
                        theme,
                        strings.wb_edit_submit_btn,
                        Some(PeerIconName::Check),
                        move || submit_cb(),
                    ))
                    .child(secondary_button(
                        theme,
                        strings.wb_edit_discard_btn,
                        None,
                        move || discard_cb(),
                    )),
            ),
    );

    if draft.conflict_detected {
        let remote_tag = draft
            .conflict_remote_version
            .as_deref()
            .map(short_version_tag)
            .unwrap_or_else(|| "modified".to_owned());
        bar = bar.child(
            view()
                .p(px(10.0))
                .rounded(px(RADIUS_ROW))
                .bg(p.diff_del_bg)
                .flex_col()
                .gap(px(4.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(peer_icon(PeerIconName::Warning, 13.5, p.diff_del_fg))
                        .child(
                            text(strings.wb_edit_conflict_title)
                                .text_size(px(FONT_SIZE_META))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.diff_del_fg),
                        ),
                )
                .child(
                    text(strings.wb_edit_conflict_desc)
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.graphite_base),
                )
                .child(
                    text(format!("expected {base_tag} / disk {remote_tag}"))
                        .font_family(FONT_STACK_MONO)
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.diff_del_fg),
                ),
        );
    } else if let Some(ref receipt) = draft.last_receipt {
        bar = bar.child(
            view()
                .px(px(10.0))
                .py(px(5.0))
                .rounded(px(RADIUS_ROW))
                .bg(p.diff_add_bg)
                .child(
                    text(receipt.clone())
                        .font_family(FONT_STACK_MONO)
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.diff_add_fg),
                ),
        );
    }

    bar
}
