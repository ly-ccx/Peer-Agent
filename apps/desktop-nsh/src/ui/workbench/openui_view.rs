//! Native `OpenUI` interactive result card & cleanup receipt viewer (`interactive_results.*`).

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{element::View, geometry::px, prelude::*};

use crate::{
    rpc::{OpenUiResultState, short_version_tag},
    ui::{
        controls::{neutral_badge, raised_section_card, secondary_button, status_dot},
        i18n::UiStrings,
        icons::{PeerIconName, peer_icon},
        theme::{
            FONT_SIZE_META, FONT_SIZE_MICRO, FONT_STACK_MONO, FrostTheme, RADIUS_ROW, StatusTone,
        },
    },
};

/// Renders native OpenUI interactive result cards and cleanup receipts.
pub fn openui_results_view(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    results: &[OpenUiResultState],
    on_cleanup_result: Rc<dyn Fn(String)>,
) -> View {
    let p = theme.get().palette();

    if results.is_empty() {
        return view()
            .p(px(10.0))
            .rounded(px(RADIUS_ROW))
            .bg(p.paper_sunken)
            .child(
                text(strings.no_history)
                    .text_size(px(FONT_SIZE_MICRO))
                    .text_color(p.graphite_soft),
            );
    }

    let mut col = view().flex_col().gap(px(8.0));
    for item in results {
        let cleanup_cb = Rc::clone(&on_cleanup_result);
        let rid = item.result_id.clone();
        let ver_tag = short_version_tag(&item.content_version);
        let tone = if item.cleaned {
            StatusTone::Success
        } else {
            StatusTone::Running
        };

        let mut card = raised_section_card(theme)
            .p(px(11.0))
            .flex_col()
            .gap(px(7.0))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .min_w_0()
                            .child(status_dot(tone, 6.5, None, p))
                            .child(
                                text(item.title.clone())
                                    .text_size(px(FONT_SIZE_META))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .text_color(p.graphite_base),
                            ),
                    )
                    .child(neutral_badge(theme, format!("v {ver_tag}"))),
            )
            .child(
                text(item.summary.clone())
                    .text_size(px(FONT_SIZE_MICRO))
                    .text_color(p.graphite_soft),
            );

        if !item.fields.is_empty() {
            let mut fields_box = view()
                .p(px(8.0))
                .rounded(px(RADIUS_ROW))
                .bg(p.paper_sunken)
                .flex_col()
                .gap(px(5.0));
            for f in &item.fields {
                fields_box = fields_box.child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            text(f.label.clone())
                                .text_size(px(FONT_SIZE_MICRO))
                                .text_color(p.graphite_soft),
                        )
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(5.0))
                                .child(
                                    text(f.value.clone())
                                        .font_family(FONT_STACK_MONO)
                                        .text_size(px(FONT_SIZE_MICRO))
                                        .text_color(p.graphite_base),
                                )
                                .when_some(f.status_tag.clone(), |r, tag| {
                                    r.child(neutral_badge(theme, tag))
                                }),
                        ),
                );
            }
            card = card.child(fields_box);
        }

        if let Some(ref receipt) = item.cleanup_receipt {
            card = card.child(
                view()
                    .px(px(8.0))
                    .py(px(5.0))
                    .rounded(px(RADIUS_ROW))
                    .bg(p.diff_add_bg)
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(peer_icon(PeerIconName::Check, 12.0, p.diff_add_fg))
                    .child(
                        text(format!(
                            "{}: {}",
                            strings.wb_openui_cleanup_receipt, receipt
                        ))
                        .font_family(FONT_STACK_MONO)
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.diff_add_fg),
                    ),
            );
        } else {
            card = card.child(secondary_button(
                theme,
                strings.wb_openui_cleanup_receipt,
                Some(PeerIconName::Check),
                move || cleanup_cb(rid.clone()),
            ));
        }

        col = col.child(card);
    }

    col
}
