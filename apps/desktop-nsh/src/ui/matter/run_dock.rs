//! Zone 3 Parallel Runs Dock (`MatterRunDock.tsx` 1:1): lists parallel read-only
//! exploration runs and isolated write runs; clicking any run enters `TaskWorkspaceView`.

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{element::View, geometry::px, prelude::*};

use crate::{
    rpc::MatterRunItem,
    ui::{
        controls::{neutral_badge, status_dot},
        i18n::UiStrings,
        icons::{PeerIconName, executor_brand_icon, peer_icon},
        theme::{
            FONT_SIZE_META, FONT_SIZE_MICRO, FONT_STACK_MONO, FrostTheme, RADIUS_ROW, StatusTone,
        },
    },
};

fn run_tone(run: &MatterRunItem) -> StatusTone {
    if run.is_failed() {
        StatusTone::Error
    } else {
        let tone = StatusTone::from_status(&run.state);
        if tone == StatusTone::Idle && !matches!(run.state.as_str(), "queued" | "cancelled") {
            StatusTone::from_status(run.host_status.as_deref().unwrap_or_default())
        } else {
            tone
        }
    }
}

/// Renders the Matter parallel runs list (read-only research + isolated write runs).
pub fn matter_run_dock_view(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    runs: &[MatterRunItem],
    on_select_run: Rc<dyn Fn(String)>,
) -> View {
    let p = theme.get().palette();

    if runs.is_empty() {
        return view()
            .p(px(10.0))
            .rounded(px(RADIUS_ROW))
            .bg(p.paper_sunken)
            .child(
                text(strings.matter_no_runs)
                    .text_size(px(FONT_SIZE_MICRO))
                    .text_color(p.graphite_soft),
            );
    }

    let mut list = view().flex_col().gap(px(6.0));
    for run in runs {
        let cb = Rc::clone(&on_select_run);
        let run_id = run.run_id.clone();
        let hover_bg = p.paper_hover;
        let kind_tag = if run.is_read_only {
            strings.matter_readonly_run_tag
        } else {
            strings.matter_write_run_tag
        };
        let dark = theme.get().is_dark();

        let mut row_body = view()
            .flex_1()
            .min_w_0()
            .flex_col()
            .gap(px(3.0))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(status_dot(run_tone(run), 6.0, None, p))
                    .child(
                        text(run.role_label.clone())
                            .text_size(px(FONT_SIZE_META))
                            .font_weight(FontWeight::MEDIUM)
                            .truncate()
                            .text_color(p.graphite_base),
                    ),
            )
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(5.0))
                    .child(neutral_badge(theme, kind_tag))
                    .when_some(run.model.clone(), |r, model| {
                        r.child(
                            text(model)
                                .text_size(px(FONT_SIZE_MICRO))
                                .truncate()
                                .text_color(p.graphite_soft),
                        )
                    }),
            );

        if !run.summary.trim().is_empty() {
            row_body = row_body.child(super::prose(theme, strings, &run.summary));
        }

        if let Some(ref base) = run.base_sha {
            let short: String = base.chars().take(8).collect();
            row_body = row_body.child(
                text(format!("base {short}"))
                    .font_family(FONT_STACK_MONO)
                    .text_size(px(FONT_SIZE_MICRO))
                    .text_color(p.graphite_mute),
            );
        }

        list = list.child(
            view()
                .w_full()
                .p(px(9.0))
                .rounded(px(RADIUS_ROW))
                .bg(p.paper_sunken)
                .hover(move |s| s.bg(hover_bg))
                .cursor_pointer()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .on_press(move || cb(run_id.clone()))
                .label(run.role_label.clone())
                .child(executor_brand_icon(
                    &run.executor_kind,
                    run.manifest_id.as_deref(),
                    18.0,
                    dark,
                ))
                .child(row_body)
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(4.0))
                        .flex_shrink_0()
                        .when_some(run.elapsed_label.clone(), |r, el| {
                            r.child(
                                text(el)
                                    .text_size(px(FONT_SIZE_MICRO))
                                    .text_color(p.graphite_mute),
                            )
                        })
                        .child(peer_icon(PeerIconName::ChevronRight, 13.0, p.graphite_mute)),
                ),
        );
    }

    list
}
