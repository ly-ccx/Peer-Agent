//! `TaskWorkspaceView`: dedicated right-pane view for a single child Run inside a Matter.
//!
//! Displays:
//! - Breadcrumb `< 任务书 / Run 角色`
//! - Isolated worktree path & locked baseline commit SHA
//! - Live / historical execution step trajectory
//! - Output report & changed file summary
//! - Direct CTAs: 「在工作台查看 Diff」 + `OpenTargetSplitButton` (open in external editor).

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    element::{View, scroll},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{MatterDetailSnapshot, MatterRunItem, QuietStepStatus},
    ui::{
        airspace::OverlayAirspaceCoordinator,
        controls::{
            floating_card, icon_button, neutral_badge, primary_button, raised_section_card,
            status_dot,
        },
        i18n::{Locale, UiStrings},
        icons::{PeerIconName, executor_brand_icon, peer_icon},
        theme::{
            CARD_HEADER_HEIGHT, FONT_SIZE_META, FONT_SIZE_MICRO, FONT_SIZE_TITLE, FONT_STACK_MONO,
            FrostTheme, RADIUS_CHIP, RADIUS_ROW, StatusTone, WORK_PANEL_WIDTH,
        },
        workbench::open_target::{OpenTargetSelection, open_target_split_button},
    },
};

/// Callbacks wired from `TaskWorkspaceView`.
#[derive(Clone)]
pub struct TaskWorkspaceCallbacks {
    pub on_back_to_matter: Rc<dyn Fn()>,
    pub on_close_panel: Rc<dyn Fn()>,
    pub on_open_diff_in_workbench: Rc<dyn Fn(Option<String>)>,
    pub on_open_target: Option<Rc<dyn Fn(OpenTargetSelection)>>,
}

/// Renders `TaskWorkspaceView` for `run` inside the right floating panel.
#[allow(clippy::too_many_arguments)]
pub fn task_workspace_card(
    theme: Signal<FrostTheme>,
    locale: Locale,
    detail: &MatterDetailSnapshot,
    run: &MatterRunItem,
    workspace_fallback_path: &str,
    airspace: OverlayAirspaceCoordinator,
    callbacks: TaskWorkspaceCallbacks,
) -> View {
    let strings = UiStrings::for_locale(locale);
    let p = theme.get().palette();
    let hover_bg = p.control_hover;

    let back_cb = Rc::clone(&callbacks.on_back_to_matter);
    let close_cb = Rc::clone(&callbacks.on_close_panel);
    let diff_cb = Rc::clone(&callbacks.on_open_diff_in_workbench);

    let target_dir = run
        .worktree_path
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| workspace_fallback_path.to_owned());
    let dark = theme.get().is_dark();

    let header = view()
        .h(px(CARD_HEADER_HEIGHT))
        .px(px(12.0))
        .border_b_1()
        .border_color(p.hairline)
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(6.0))
        .flex_shrink_0()
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(5.0))
                .min_w_0()
                .flex_1()
                .child(
                    view()
                        .px(px(6.0))
                        .py(px(4.0))
                        .rounded(px(RADIUS_CHIP))
                        .hover(move |s| s.bg(hover_bg))
                        .cursor_pointer()
                        .flex_row()
                        .items_center()
                        .gap(px(4.0))
                        .flex_shrink_0()
                        .on_press(move || back_cb())
                        .label(detail.display_heading())
                        .child(peer_icon(PeerIconName::ChevronLeft, 13.0, p.graphite_soft))
                        .child(
                            text(format!("#{}", detail.number))
                                .text_size(px(FONT_SIZE_MICRO))
                                .text_color(p.graphite_soft),
                        ),
                )
                .child(
                    text("/")
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.graphite_mute),
                )
                .child(executor_brand_icon(
                    &run.executor_kind,
                    run.manifest_id.as_deref(),
                    15.0,
                    dark,
                ))
                .child(
                    text(run.role_label.clone())
                        .text_size(px(FONT_SIZE_META))
                        .font_weight(FontWeight::SEMIBOLD)
                        .truncate()
                        .text_color(p.graphite_base),
                ),
        )
        .child(icon_button(
            theme,
            PeerIconName::Close,
            13.5,
            26.0,
            strings.work_panel_close,
            || false,
            move || close_cb(),
        ));

    // Worktree & locked baseline metadata card
    let mut meta_card = raised_section_card(theme)
        .p(px(11.0))
        .flex_col()
        .gap(px(7.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    text(run.role_label.clone())
                        .text_size(px(FONT_SIZE_TITLE))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.graphite_base),
                )
                .child(neutral_badge(
                    theme,
                    if run.is_read_only {
                        strings.matter_readonly_run_tag
                    } else {
                        strings.matter_write_run_tag
                    },
                )),
        )
        .child(
            view()
                .flex_col()
                .gap(px(2.0))
                .child(
                    text(strings.task_workspace_worktree)
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.graphite_soft),
                )
                .child(
                    text(target_dir.clone())
                        .font_family(FONT_STACK_MONO)
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.graphite_base),
                ),
        );

    if let Some(ref sha) = run.base_sha {
        meta_card = meta_card.child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    text(strings.task_workspace_baseline)
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.graphite_soft),
                )
                .child(
                    text(sha.chars().take(12).collect::<String>())
                        .font_family(FONT_STACK_MONO)
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.graphite_base),
                ),
        );
    }

    // Action bar: Open Diff in Workbench + OpenTargetSplitButton
    let actions = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(6.0))
        .child(primary_button(
            theme,
            strings.task_workspace_open_diff,
            Some(PeerIconName::FileText),
            move || diff_cb(None),
        ))
        .child(open_target_split_button(
            theme,
            locale,
            strings,
            target_dir,
            true,
            airspace,
            callbacks.on_open_target.clone(),
        ));

    // Step trajectory
    let mut steps_card = raised_section_card(theme)
        .p(px(11.0))
        .flex_col()
        .gap(px(6.0))
        .child(
            text(strings.task_workspace_steps)
                .text_size(px(FONT_SIZE_META))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.graphite_base),
        );
    for step in &run.steps {
        let tone = match step.status {
            QuietStepStatus::Done => StatusTone::Good,
            QuietStepStatus::Running => StatusTone::Active,
            QuietStepStatus::Warning => StatusTone::Warn,
            QuietStepStatus::Failed => StatusTone::Danger,
        };
        steps_card = steps_card.child(
            view()
                .p(px(8.0))
                .rounded(px(RADIUS_ROW))
                .bg(p.paper_sunken)
                .flex_col()
                .gap(px(2.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(status_dot(tone, 6.0, None, p))
                        .child(
                            text(step.tool_name.clone())
                                .text_size(px(FONT_SIZE_META))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.graphite_base),
                        ),
                )
                .when(!step.result_summary.trim().is_empty(), |col| {
                    col.child(
                        text(step.result_summary.clone())
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(p.graphite_soft),
                    )
                }),
        );
    }

    // Changed files summary
    let mut changed_card = raised_section_card(theme)
        .p(px(11.0))
        .flex_col()
        .gap(px(5.0))
        .child(
            text(strings.matter_report_heading)
                .text_size(px(FONT_SIZE_META))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.graphite_base),
        )
        .child(
            text(run.summary.clone())
                .text_size(px(FONT_SIZE_MICRO))
                .text_color(p.graphite_soft),
        );
    for cf in &run.changed_files {
        let open_file_diff = Rc::clone(&callbacks.on_open_diff_in_workbench);
        let path_clone = cf.clone();
        changed_card = changed_card.child(
            view()
                .px(px(8.0))
                .py(px(5.0))
                .rounded(px(RADIUS_CHIP))
                .bg(p.paper_sunken)
                .hover(move |s| s.bg(hover_bg))
                .cursor_pointer()
                .flex_row()
                .items_center()
                .justify_between()
                .on_press(move || open_file_diff(Some(path_clone.clone())))
                .child(
                    text(cf.clone())
                        .font_family(FONT_STACK_MONO)
                        .text_size(px(FONT_SIZE_MICRO))
                        .truncate()
                        .text_color(p.graphite_base),
                )
                .child(peer_icon(PeerIconName::ChevronRight, 12.0, p.graphite_mute)),
        );
    }

    floating_card(theme)
        .w(px(WORK_PANEL_WIDTH))
        .flex_shrink_0()
        .flex_col()
        .child(header)
        .child(
            scroll().flex_1().child(
                view()
                    .p(px(12.0))
                    .flex_col()
                    .gap(px(10.0))
                    .child(meta_card)
                    .child(actions)
                    .child(steps_card)
                    .child(changed_card),
            ),
        )
}
