//! Workbench `Documents` tab (`DocumentView.tsx` 1:1):
//! - Borderless 3-way segmented switch: **`预览 / 源码 / 对比`** (`Preview` / `Source` / `Diff`);
//! - Preview renders Markdown as rich text and other files in the read-only NSH editor.
//! - `Source`: Line-numbered `nsh_base::editor` (`two-face` syntax highlighting) supporting
//!   read-only inspection AND live ResourceEdit draft editing mode with baseline conflict guard;
//! - `Diff`: Native virtualized 5,000+ line `DiffView` (`Unified` / `Split`) with line selection feedback;
//! - Header bar with `OpenTargetSplitButton` + `编辑草稿` + `在独立窗口打开`.

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_base::editor::{EditorChange, EditorSelection, editor};
use nsh_core::{
    element::{View, scroll},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{ResourceEditDraftState, WorkbenchDocumentState},
    ui::{
        airspace::OverlayAirspaceCoordinator,
        controls::{icon_button, neutral_badge, secondary_button, segmented_glass_on_change},
        conversation::markdown::rich_markdown_view,
        i18n::{Locale, UiStrings},
        icons::{PeerIconName, peer_icon},
        theme::{FONT_SIZE_META, FrostTheme, RADIUS_ROW},
        workbench::{
            diff_view::{DiffDisplayMode, virtualized_diff_view},
            editing::{ResourceEditCallbacks, resource_edit_toolbar},
            feedback::ActiveSelectionDraft,
            open_target::{OpenTargetSelection, open_target_split_button},
        },
    },
};

/// Borderless 3-mode selector inside `Documents`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DocumentViewMode {
    Preview,
    Source,
    #[default]
    Diff,
}

/// Callbacks wired from `document_view`.
#[derive(Clone)]
pub struct DocumentViewCallbacks {
    pub on_start_edit_draft: Rc<dyn Fn()>,
    pub on_edit_change: Rc<dyn Fn(String)>,
    pub edit_callbacks: ResourceEditCallbacks,
    pub on_select_feedback: Rc<dyn Fn(ActiveSelectionDraft)>,
    pub on_open_in_window: Rc<dyn Fn()>,
    pub on_open_link: Rc<dyn Fn(String)>,
    pub on_expand_canvas: crate::ui::canvas::ExpandCanvas,
    pub on_open_target: Option<Rc<dyn Fn(OpenTargetSelection)>>,
}

/// Renders the full Workbench `Documents` view with `预览 / 源码 / 对比`.
#[allow(clippy::too_many_arguments)]
pub fn workbench_document_view(
    theme: Signal<FrostTheme>,
    locale: Locale,
    strings: UiStrings,
    doc: &WorkbenchDocumentState,
    draft: Option<&ResourceEditDraftState>,
    doc_mode: Signal<DocumentViewMode>,
    diff_mode: Signal<DiffDisplayMode>,
    diff_selected_range: Signal<Option<(usize, usize)>>,
    airspace: OverlayAirspaceCoordinator,
    callbacks: DocumentViewCallbacks,
) -> View {
    let p = theme.get().palette();
    let draft = draft.filter(|d| d.path == doc.path && !doc.is_external_readonly);
    let is_editing = draft.is_some_and(|d| d.active);
    let patch_sig = signal(doc.diff_patch.clone());

    let start_edit_cb = Rc::clone(&callbacks.on_start_edit_draft);
    let open_win_cb = Rc::clone(&callbacks.on_open_in_window);

    let mode_switch = segmented_glass_on_change(
        theme,
        doc_mode,
        vec![
            (DocumentViewMode::Preview, strings.wb_doc_preview.to_owned()),
            (DocumentViewMode::Source, strings.wb_doc_source.to_owned()),
            (DocumentViewMode::Diff, strings.wb_doc_diff.to_owned()),
        ],
        Rc::new(|_| {}),
    );

    let header = view()
        .w_full()
        .px(px(10.0))
        .py(px(8.0))
        .bg(p.paper_sunken)
        .rounded(px(RADIUS_ROW))
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .flex_shrink_0()
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(7.0))
                .min_w_0()
                .child(peer_icon(PeerIconName::FileText, 14.0, p.graphite_soft))
                .child(
                    text(doc.display_name.clone())
                        .text_size(px(FONT_SIZE_META))
                        .font_weight(FontWeight::SEMIBOLD)
                        .truncate()
                        .text_color(p.graphite_base),
                )
                .when(doc.is_external_readonly, |row| {
                    row.child(neutral_badge(theme, strings.access_readonly))
                }),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .flex_shrink_0()
                .child(mode_switch)
                .when(!doc.is_external_readonly && !is_editing, |row| {
                    row.child(secondary_button(
                        theme,
                        strings.wb_edit_draft_btn,
                        Some(PeerIconName::Pencil),
                        move || {
                            doc_mode.set(DocumentViewMode::Source);
                            start_edit_cb();
                        },
                    ))
                })
                .child(open_target_split_button(
                    theme,
                    locale,
                    strings,
                    doc.path.clone(),
                    false,
                    airspace,
                    callbacks.on_open_target.clone(),
                ))
                .child(icon_button(
                    theme,
                    PeerIconName::ExternalLink,
                    13.5,
                    28.0,
                    strings.matter_open_in_window,
                    || false,
                    move || open_win_cb(),
                )),
        );

    let doc_cloned = doc.clone();
    let draft_cloned = draft.cloned();
    let cbs = callbacks.clone();

    let mut root = view()
        .flex_1()
        .min_h_0()
        .w_full()
        .flex_col()
        .gap(px(8.0))
        .child(header);

    if let Some(d) = draft
        && d.active
    {
        root = root.child(resource_edit_toolbar(
            theme,
            strings,
            d,
            &callbacks.edit_callbacks,
        ));
    }

    root.child(dynamic(move || match doc_mode.get() {
        DocumentViewMode::Preview if doc_cloned.is_markdown => {
            let select_cb = Rc::clone(&cbs.on_select_feedback);
            let fp = doc_cloned.path.clone();
            let preview_excerpt: String = doc_cloned
                .content
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("")
                .to_owned();
            let body_content = rich_markdown_view(
                theme,
                strings,
                &doc_cloned.content,
                false,
                airspace,
                Rc::clone(&cbs.on_open_link),
                cbs.on_expand_canvas.clone(),
            );
            view().flex_1().min_h_0().w_full().child(
                scroll().flex_1().child(
                    view()
                        .p(px(12.0))
                        .flex_col()
                        .gap(px(8.0))
                        .child(body_content)
                        .child(secondary_button(
                            theme,
                            strings.wb_feedback_pill_title,
                            Some(PeerIconName::Quote),
                            move || {
                                select_cb(ActiveSelectionDraft {
                                    file_path: fp.clone(),
                                    start_line: 1,
                                    end_line: 3,
                                    excerpt: preview_excerpt.clone(),
                                    source_label: strings.wb_doc_preview.to_owned(),
                                });
                            },
                        )),
                ),
            )
        }
        mode @ (DocumentViewMode::Source | DocumentViewMode::Preview) => {
            let preview = mode == DocumentViewMode::Preview;
            let active_draft = draft_cloned.as_ref().filter(|d| !preview && d.active);
            let read_only = active_draft.is_none();
            let active_text = active_draft
                .map_or(&doc_cloned.content, |d| &d.draft_text)
                .clone();
            // NSH also understands filenames such as Dockerfile, main.go and
            // index.d.ts. Its own registry falls back to plain text.
            let lang = match doc_cloned.language.as_str() {
                "" | "text" => doc_cloned.path.clone(),
                _ => doc_cloned.language.clone(),
            };
            let fp = doc_cloned.path.clone();
            let text_for_sel = active_text.clone();
            let edit_change_cb = Rc::clone(&cbs.on_edit_change);
            let sel_cb = Rc::clone(&cbs.on_select_feedback);
            let src_label = if preview {
                strings.wb_doc_preview
            } else {
                strings.wb_doc_source
            }
            .to_owned();

            let mut ed = editor()
                .value(Some(active_text.into()))
                .language(Some(lang.into()))
                .read_only(read_only)
                .soft_wrap(preview)
                .line_numbers(true)
                .on_change(move |change: &EditorChange| {
                    if !read_only {
                        edit_change_cb(change.value.to_string());
                    }
                })
                .on_selection_change(move |sels: &Vec<EditorSelection>| {
                    if let Some(primary) = sels.last() {
                        let start_line = primary.anchor.line.min(primary.head.line) + 1;
                        let end_line = primary.anchor.line.max(primary.head.line) + 1;
                        if primary.anchor != primary.head {
                            let excerpt = text_for_sel
                                .lines()
                                .nth((start_line.saturating_sub(1)) as usize)
                                .unwrap_or("")
                                .to_owned();
                            sel_cb(ActiveSelectionDraft {
                                file_path: fp.clone(),
                                start_line,
                                end_line,
                                excerpt,
                                source_label: src_label.clone(),
                            });
                        }
                    }
                });
            ed = ed.flex_1();
            view()
                .test_id(if preview {
                    "wb-readonly-preview"
                } else {
                    "wb-source-editor"
                })
                .flex_1()
                .min_h_0()
                .min_w_0()
                .w_full()
                .flex_col()
                .child(ed)
        }
        DocumentViewMode::Diff => virtualized_diff_view(
            theme,
            strings,
            doc_cloned.path.clone(),
            patch_sig,
            diff_mode,
            diff_selected_range,
            Rc::clone(&cbs.on_select_feedback),
        ),
    }))
}
