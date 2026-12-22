//! Workbench `Changes` tab: lists changed files in the managed worktree / repo relative
//! to the locked baseline commit SHA, shows diff stats and pre-merge check entry, and
//! jumps directly to `Documents -> Diff` when clicking any file.

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    element::{View, scroll},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::GitChangesSnapshot,
    ui::{
        controls::{neutral_badge, primary_button, raised_section_card, status_dot},
        i18n::UiStrings,
        icons::{PeerIconName, peer_icon},
        theme::{
            FONT_SIZE_META, FONT_SIZE_MICRO, FONT_STACK_MONO, FrostTheme, RADIUS_ROW, StatusTone,
        },
    },
};

/// Renders the Workbench `Changes` view.
pub fn workbench_changes_view(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    changes: Option<&GitChangesSnapshot>,
    on_open_file_diff: Rc<dyn Fn(String)>,
    on_pre_merge_check: Rc<dyn Fn()>,
) -> View {
    let p = theme.get().palette();

    let Some(snap) = changes else {
        return view()
            .p(px(14.0))
            .rounded(px(RADIUS_ROW))
            .bg(p.paper_sunken)
            .child(
                text(strings.no_history)
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_soft),
            );
    };

    let total_ins: usize = snap.files.iter().map(|f| f.insertions).sum();
    let total_del: usize = snap.files.iter().map(|f| f.deletions).sum();
    let short_base: String = snap.base_sha.chars().take(8).collect();
    let short_head: String = snap.head_sha.chars().take(8).collect();

    let header = if snap.base_sha.is_empty() {
        let count = snap.files.len();
        let n = if strings.locale.is_zh() {
            format!("{count} 个变更")
        } else {
            format!("{count} changes")
        };
        raised_section_card(theme)
            .p(px(11.))
            .flex_row()
            .gap(px(6.))
            .items_center()
            .child(peer_icon(PeerIconName::GitBranch, 14., p.graphite_soft))
            .child(
                text(snap.branch.clone())
                    .truncate()
                    .flex_1()
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_base),
            )
            .child(
                text(short_head.clone())
                    .font_family(FONT_STACK_MONO)
                    .text_size(px(FONT_SIZE_MICRO))
                    .text_color(p.graphite_soft),
            )
            .child(neutral_badge(theme, n))
    } else {
        raised_section_card(theme)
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
                            .child(peer_icon(PeerIconName::GitBranch, 14.0, p.graphite_soft))
                            .child(
                                text(snap.branch.clone())
                                    .font_family(FONT_STACK_MONO)
                                    .text_size(px(FONT_SIZE_META))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.graphite_base),
                            ),
                    )
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                text(format!("+{total_ins}"))
                                    .font_family(FONT_STACK_MONO)
                                    .text_size(px(FONT_SIZE_MICRO))
                                    .text_color(p.diff_add_fg),
                            )
                            .child(
                                text(format!("-{total_del}"))
                                    .font_family(FONT_STACK_MONO)
                                    .text_size(px(FONT_SIZE_MICRO))
                                    .text_color(p.diff_del_fg),
                            ),
                    ),
            )
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        text(format!(
                            "{}: {} ({short_base} .. {short_head})",
                            strings.wb_changes_baseline_label, snap.base_ref
                        ))
                        .font_family(FONT_STACK_MONO)
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.graphite_soft),
                    )
                    .child(status_dot(
                        if snap.pre_merge_ready {
                            StatusTone::Success
                        } else {
                            StatusTone::Warning
                        },
                        7.0,
                        None,
                        p,
                    )),
            )
            .child(primary_button(
                theme,
                strings.wb_changes_pre_merge_check,
                Some(PeerIconName::ShieldCheck),
                move || on_pre_merge_check(),
            ))
    };

    let hover_bg = p.paper_hover;
    let mut file_rows = view().flex_col().gap(px(4.0));
    for file in &snap.files {
        let cb = Rc::clone(&on_open_file_diff);
        let path = file.path.clone();
        file_rows = file_rows.child(
            view()
                .w_full()
                .px(px(9.0))
                .py(px(7.0))
                .rounded(px(RADIUS_ROW))
                .bg(p.paper_sunken)
                .hover(move |s| s.bg(hover_bg))
                .cursor_pointer()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .on_press(move || cb(path.clone()))
                .label(file.path.clone())
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .min_w_0()
                        .child(neutral_badge(theme, file.status.clone()))
                        .child(
                            text(file.path.clone())
                                .font_family(FONT_STACK_MONO)
                                .text_size(px(FONT_SIZE_MICRO))
                                .truncate()
                                .text_color(p.graphite_base),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(5.0))
                        .flex_shrink_0()
                        .when(
                            !snap.base_sha.is_empty() || file.insertions + file.deletions > 0,
                            |v| {
                                v.child(
                                    text(format!("+{}", file.insertions))
                                        .font_family(FONT_STACK_MONO)
                                        .text_size(px(FONT_SIZE_MICRO))
                                        .text_color(p.diff_add_fg),
                                )
                                .child(
                                    text(format!("-{}", file.deletions))
                                        .font_family(FONT_STACK_MONO)
                                        .text_size(px(FONT_SIZE_MICRO))
                                        .text_color(p.diff_del_fg),
                                )
                            },
                        )
                        .child(peer_icon(PeerIconName::ChevronRight, 12.0, p.graphite_mute)),
                ),
        );
    }

    view().flex_1().min_h_0().w_full().child(
        scroll().flex_1().child(
            view()
                .flex_col()
                .gap(px(10.0))
                .child(header)
                .child(file_rows),
        ),
    )
}
