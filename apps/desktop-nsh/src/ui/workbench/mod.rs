//! Full Frost v2 Workbench Surface (`WorkbenchPanel.tsx` 1:1, shared by both
//! the right floating panel and independent multi-open `NativeResourceWindow`).
//!
//! Covers all 7 core Workbench tabs:
//! `plan`, `files`, `documents` (`预览 / 源码 / 对比` + virtualized 5,000+ line `DiffView`),
//! `changes`, `pages` (+ Canvas full-width host), lazy `terminal`, and controlled `preview` + OpenUI.

#![forbid(unsafe_code)]

pub mod changes_view;
pub mod diff_view;
pub mod document_view;
pub mod editing;
pub mod external_gate;
pub mod feedback;
pub mod files_view;
pub mod open_target;
pub mod openui_view;
pub mod pages_view;
mod plan;
pub mod preview_view;
pub mod tab_strip;
pub mod terminal_view;

pub use diff_view::{DiffDisplayMode, virtualized_diff_view};
pub use document_view::{DocumentViewCallbacks, DocumentViewMode, workbench_document_view};
pub use editing::ResourceEditCallbacks;
pub use external_gate::{
    ExternalGateDecision, evaluate_external_gate, external_preview_gate_card,
    is_within_workspace_root, read_file_with_external_gate,
};
pub use feedback::{ActiveSelectionDraft, selection_feedback_capsule};
pub use open_target::{OpenTargetSelection, open_target_split_button};
pub use preview_view::{ControlledPreviewRenderState, resolve_controlled_preview_state};
pub use tab_strip::{WorkbenchTabId, workbench_tab_strip};
pub use terminal_view::active_terminal_instance_count;

use std::{collections::HashSet, rc::Rc};

use nsh_core::{
    element::{View, scroll},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{SelectionFeedbackItem, WorkbenchWorkspaceState},
    ui::{
        airspace::{OVERLAY_EXTERNAL_GATE, OverlayAirspaceCoordinator},
        controls::{neutral_badge, raised_section_card, status_dot},
        i18n::{Locale, UiStrings},
        icons::{PeerIconName, peer_icon},
        theme::{FONT_SIZE_META, FONT_SIZE_MICRO, FrostTheme, RADIUS_ROW, StatusTone},
        workbench::{
            changes_view::workbench_changes_view, files_view::workbench_files_view,
            pages_view::workbench_pages_view, preview_view::workbench_preview_view,
            terminal_view::workbench_terminal_view,
        },
    },
};

/// Callbacks wired from [`workbench_surface_view`] to shell / ResourceWindow / Core RPC.
#[derive(Clone)]
pub struct WorkbenchCallbacks {
    /// Read only while Plan is mounted. None means no projection has arrived yet.
    pub open_matters: Rc<dyn Fn() -> Option<Vec<crate::rpc::MatterProjectionItem>>>,
    pub on_open_file: Rc<dyn Fn(String)>,
    pub on_approve_external_preview: Rc<dyn Fn(String)>,
    pub on_cancel_external_preview: Rc<dyn Fn()>,
    pub on_open_file_diff: Rc<dyn Fn(String)>,
    pub on_pre_merge_check: Rc<dyn Fn()>,
    pub on_load_dir: Rc<dyn Fn(String)>,
    pub on_select_page: Rc<dyn Fn(String)>,
    pub on_start_edit_draft: Rc<dyn Fn()>,
    pub on_edit_change: Rc<dyn Fn(String)>,
    pub on_save_draft: Rc<dyn Fn(String)>,
    pub on_submit_draft: Rc<dyn Fn()>,
    pub on_discard_draft: Rc<dyn Fn()>,
    pub on_inject_feedback: Rc<dyn Fn(SelectionFeedbackItem)>,
    pub on_cleanup_openui: Rc<dyn Fn(String)>,
    pub on_open_in_window: Rc<dyn Fn()>,
    pub on_open_link: Rc<dyn Fn(String)>,
    pub on_open_target: Option<Rc<dyn Fn(OpenTargetSelection)>>,
}

/// Reusable Workbench surface (hosts all 7 tabs + ExternalPreviewGate + Selection Feedback).
/// When `show_split_files_rail` is `true` (wide `NativeResourceWindow`), displays the file tree
/// alongside the active document / DiffView for high-density review!
#[allow(clippy::too_many_arguments)]
pub fn workbench_surface_view(
    theme: Signal<FrostTheme>,
    locale: Locale,
    workspace: &WorkbenchWorkspaceState,
    active_tab: Signal<WorkbenchTabId>,
    doc_mode: Signal<DocumentViewMode>,
    diff_mode: Signal<DiffDisplayMode>,
    initial_feedback_selection: Option<ActiveSelectionDraft>,
    show_split_files_rail: bool,
    airspace: OverlayAirspaceCoordinator,
    webview_available_override: Option<bool>,
    callbacks: WorkbenchCallbacks,
) -> View {
    let strings = UiStrings::for_locale(locale);
    let filter_query = signal(String::new());
    let collapsed_dirs = signal(HashSet::<String>::new());
    let selected_file = signal(workspace.active_document.as_ref().map(|d| d.path.clone()));
    let diff_selected_range = signal(Option::<(usize, usize)>::None);
    let active_selection = signal(initial_feedback_selection);
    let terminal_mounted = signal(false);
    let canvas = signal(workspace.expanded_canvas.clone());

    // Ensure closing the Terminal tab immediately unmounts & releases the terminal instance.
    effect(move || {
        if active_tab.get() != WorkbenchTabId::Terminal && terminal_mounted.get_untracked() {
            terminal_mounted.set(false);
        }
    });

    let has_gate = workspace.pending_external_gate.is_some();
    effect(move || {
        airspace.set_open(OVERLAY_EXTERNAL_GATE, has_gate);
    });

    let wide = super::work_panel::width();
    let preview_path = workspace
        .preview_path
        .clone()
        .filter(|path| !has_gate && !path.trim().is_empty());
    let open = callbacks.on_open_target.clone();
    let tab_bar = dynamic(move || {
        let full = show_split_files_rail || wide.get();
        let path = preview_path
            .as_ref()
            .filter(|_| active_tab.get() == WorkbenchTabId::Preview);
        let tabs = if full {
            workbench_tab_strip(theme, strings, active_tab, |_| {})
        } else {
            tab_strip::compact(theme, strings, active_tab, path.is_some())
        };
        view()
            .test_id("workbench-toolbar")
            .w_full()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .gap(px(8.))
            .child(
                view()
                    .test_id("workbench-tabs")
                    .min_w_0()
                    .flex_1()
                    .child(tabs),
            )
            .when_some(path, |row, path| {
                row.child(
                    open_target::split_button(
                        theme,
                        strings,
                        path.clone(),
                        false,
                        airspace,
                        open.clone(),
                        !full,
                    )
                    .test_id("preview-open"),
                )
            })
    });

    let ws_cloned = workspace.clone();
    let cbs = callbacks.clone();
    let local = use_context::<crate::ui::action_feedback::LocalLink>();
    let open_file: Rc<dyn Fn(String)> = {
        let open = callbacks.on_open_file.clone();
        Rc::new(move |path| {
            if crate::state::workspace_link::local_html(&path)
                && let Some(link) = &local
            {
                // A tree row is a literal path, not a Markdown URL.
                let url = reqwest::Url::from_file_path(&path)
                    .map(|u| u.to_string())
                    .unwrap_or_else(|_| {
                        path.replace('%', "%25")
                            .replace('#', "%23")
                            .replace('?', "%3F")
                    });
                return (link.0)(url);
            }
            let from_files = active_tab.get_untracked() == WorkbenchTabId::Files;
            open(path);
            if from_files {
                doc_mode.set(DocumentViewMode::Source);
                active_tab.set(WorkbenchTabId::Documents);
            }
        })
    };

    let main_pane = dynamic(move || {
        // Pending ExternalPreviewGate strictly blocks rendering unapproved outside-workspace files!
        if let Some(ref gate_req) = ws_cloned.pending_external_gate {
            return external_preview_gate_card(
                theme,
                strings,
                gate_req,
                Rc::clone(&cbs.on_approve_external_preview),
                Rc::clone(&cbs.on_cancel_external_preview),
            );
        }

        let set_sel: Rc<dyn Fn(ActiveSelectionDraft)> =
            Rc::new(move |draft| active_selection.set(Some(draft)));

        match active_tab.get() {
            WorkbenchTabId::Plan
                if ws_cloned.plan_items.is_empty() && ws_cloned.plan_goal.trim().is_empty() =>
            {
                plan::open_matters(theme, strings, (cbs.open_matters)())
            }
            WorkbenchTabId::Plan => workbench_plan_view(theme, strings, &ws_cloned),
            WorkbenchTabId::Files => workbench_files_view(
                theme,
                strings,
                ws_cloned.workspace_root.clone(),
                ws_cloned.linked_directory.clone(),
                ws_cloned.dir_entries.clone(),
                filter_query,
                collapsed_dirs,
                selected_file,
                cbs.on_load_dir.clone(),
                open_file.clone(),
                set_sel,
            ),
            WorkbenchTabId::Documents => {
                if let Some(ref doc) = ws_cloned.active_document {
                    let doc_view = workbench_document_view(
                        theme,
                        locale,
                        strings,
                        doc,
                        ws_cloned.edit_draft.as_ref(),
                        doc_mode,
                        diff_mode,
                        diff_selected_range,
                        airspace,
                        DocumentViewCallbacks {
                            on_start_edit_draft: Rc::clone(&cbs.on_start_edit_draft),
                            on_edit_change: Rc::clone(&cbs.on_edit_change),
                            edit_callbacks: ResourceEditCallbacks {
                                on_save_draft: Rc::clone(&cbs.on_save_draft),
                                on_submit_draft: Rc::clone(&cbs.on_submit_draft),
                                on_discard_draft: Rc::clone(&cbs.on_discard_draft),
                            },
                            on_select_feedback: Rc::clone(&set_sel),
                            on_open_in_window: Rc::clone(&cbs.on_open_in_window),
                            on_open_link: Rc::clone(&cbs.on_open_link),
                            on_expand_canvas: Some(Rc::new(move |artifact| {
                                canvas.set(Some(artifact));
                                active_tab.set(WorkbenchTabId::Pages);
                            })),
                            on_open_target: cbs.on_open_target.clone(),
                        },
                    );

                    if show_split_files_rail || wide.get() {
                        let p = theme.get().palette();
                        return view()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .flex_row()
                            .gap(px(10.0))
                            .child(
                                view()
                                    .w(px(248.0))
                                    .flex_shrink_0()
                                    .min_h_0()
                                    .p(px(8.0))
                                    .rounded(px(RADIUS_ROW))
                                    .bg(p.paper_sunken)
                                    .flex_col()
                                    .child(workbench_files_view(
                                        theme,
                                        strings,
                                        ws_cloned.workspace_root.clone(),
                                        ws_cloned.linked_directory.clone(),
                                        ws_cloned.dir_entries.clone(),
                                        filter_query,
                                        collapsed_dirs,
                                        selected_file,
                                        cbs.on_load_dir.clone(),
                                        open_file.clone(),
                                        Rc::clone(&set_sel),
                                    )),
                            )
                            .child(doc_view);
                    }
                    doc_view
                } else {
                    workbench_files_view(
                        theme,
                        strings,
                        ws_cloned.workspace_root.clone(),
                        ws_cloned.linked_directory.clone(),
                        ws_cloned.dir_entries.clone(),
                        filter_query,
                        collapsed_dirs,
                        selected_file,
                        cbs.on_load_dir.clone(),
                        open_file.clone(),
                        set_sel,
                    )
                }
            }
            WorkbenchTabId::Changes => workbench_changes_view(
                theme,
                strings,
                ws_cloned.git_changes.as_ref(),
                {
                    let open_diff = Rc::clone(&cbs.on_open_file_diff);
                    Rc::new(move |path| {
                        open_diff(path);
                        doc_mode.set(DocumentViewMode::Diff);
                        active_tab.set(WorkbenchTabId::Documents);
                    })
                },
                Rc::clone(&cbs.on_pre_merge_check),
            ),
            WorkbenchTabId::Pages => workbench_pages_view(
                theme,
                strings,
                &ws_cloned.pages,
                ws_cloned.active_page.as_ref(),
                canvas.get().as_ref(),
                airspace,
                Rc::clone(&cbs.on_select_page),
                set_sel,
                Rc::clone(&cbs.on_open_link),
            ),
            WorkbenchTabId::Terminal => workbench_terminal_view(
                theme,
                strings,
                ws_cloned.workspace_root.clone(),
                terminal_mounted,
            ),
            WorkbenchTabId::Preview => workbench_preview_view(
                theme,
                strings,
                ws_cloned.controlled_preview.as_ref(),
                &ws_cloned.openui_results,
                airspace,
                webview_available_override,
                Rc::clone(&cbs.on_cleanup_openui),
            ),
        }
    });

    view()
        .flex_1()
        .min_h_0()
        .w_full()
        .flex_col()
        .gap(px(8.0))
        .p(px(10.0))
        .child(tab_bar)
        .child(main_pane)
        .child(selection_feedback_capsule(
            theme,
            strings,
            active_selection,
            Rc::clone(&callbacks.on_inject_feedback),
        ))
}

fn workbench_plan_view(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    ws: &WorkbenchWorkspaceState,
) -> View {
    let p = theme.get().palette();
    let done_count = ws.plan_items.iter().filter(|i| i.done).count();

    let mut card = raised_section_card(theme)
        .p(px(12.0))
        .flex_col()
        .gap(px(8.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    text(if ws.plan_title.is_empty() {
                        strings.wb_tab_plan.to_owned()
                    } else {
                        ws.plan_title.clone()
                    })
                    .text_size(px(FONT_SIZE_META))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.graphite_base),
                )
                .child(neutral_badge(
                    theme,
                    format!("{done_count}/{}", ws.plan_items.len()),
                )),
        )
        .when(!ws.plan_goal.trim().is_empty(), |col| {
            col.child(
                text(ws.plan_goal.clone())
                    .text_size(px(FONT_SIZE_MICRO))
                    .text_color(p.graphite_soft),
            )
        });

    for item in &ws.plan_items {
        card = card.child(
            view()
                .p(px(8.0))
                .rounded(px(RADIUS_ROW))
                .bg(p.paper_sunken)
                .flex_row()
                .items_center()
                .gap(px(7.0))
                .child(if item.done {
                    peer_icon(PeerIconName::Check, 13.0, p.state_success)
                } else {
                    status_dot(StatusTone::Running, 6.5, None, p)
                })
                .child(
                    view()
                        .flex_1()
                        .min_w_0()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            text(item.title.clone())
                                .text_size(px(FONT_SIZE_META))
                                .text_color(p.graphite_base),
                        )
                        .when_some(item.verification_note.clone(), |c, note| {
                            c.child(
                                text(note)
                                    .text_size(px(FONT_SIZE_MICRO))
                                    .text_color(p.graphite_soft),
                            )
                        }),
                ),
        );
    }

    view()
        .flex_1()
        .min_h_0()
        .w_full()
        .child(scroll().flex_1().child(card))
}

pub(super) mod matter_changes;

#[cfg(test)]
mod tests;
