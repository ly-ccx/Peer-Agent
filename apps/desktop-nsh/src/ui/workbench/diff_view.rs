//! Native Virtualized Frost v2 `DiffView` built on `nsh_core::element::list`.
//!
//! Guarantees:
//! - Unified & Split view modes via borderless Frost v2 segmented switch;
//! - Line number gutters (old & new) with monospaced alignment;
//! - Calm, low-saturation Paper/Obsidian semantic add/del colors (WCAG AA >= 4.5:1);
//! - Virtualized O(1) bounded `Headless::work_counts()` for 5,000+ line patches;
//! - Click-to-select line or line range triggering floating `引用反馈` selection feedback.

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    element::{View, list},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{DiffLineKind, DiffLineRow, DiffSplitRow, build_split_rows, parse_unified_diff},
    ui::{
        controls::{neutral_badge, segmented_control},
        i18n::UiStrings,
        theme::{FONT_SIZE_MICRO, FONT_STACK_MONO, FrostTheme, RADIUS_CHIP},
        workbench::feedback::ActiveSelectionDraft,
    },
};

/// Display layout mode for [`virtualized_diff_view`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiffDisplayMode {
    #[default]
    Unified,
    Split,
}

impl From<crate::rpc::AppearanceDiffStyle> for DiffDisplayMode {
    fn from(style: crate::rpc::AppearanceDiffStyle) -> Self {
        match style {
            crate::rpc::AppearanceDiffStyle::Split => Self::Split,
            crate::rpc::AppearanceDiffStyle::Unified => Self::Unified,
        }
    }
}

/// Renders a virtualized, O(1)-windowed Frost v2 `DiffView` supporting 5,000+ lines.
#[allow(clippy::too_many_arguments)]
pub fn virtualized_diff_view(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    file_label: String,
    patch: Signal<String>,
    mode: Signal<DiffDisplayMode>,
    selected_range: Signal<Option<(usize, usize)>>,
    on_select_feedback: Rc<dyn Fn(ActiveSelectionDraft)>,
) -> View {
    let parsed = computed(move || parse_unified_diff(&patch.get()));
    let split_rows = computed(move || build_split_rows(&parsed.with(|d| d.rows.clone())));
    let list_ref = element_ref();

    let header_file = file_label.clone();
    let header_bar = view()
        .w_full()
        .px(px(10.0))
        .py(px(6.0))
        .bg(move || theme.get().palette().paper_sunken)
        .rounded(px(RADIUS_CHIP))
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .flex_shrink_0()
        .child(dynamic(move || {
            let p = theme.get().palette();
            let (ins, del, total) = parsed.with(|d| (d.insertions, d.deletions, d.rows.len()));
            view()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .min_w_0()
                .child(
                    text(header_file.clone())
                        .font_family(FONT_STACK_MONO)
                        .text_size(px(FONT_SIZE_MICRO))
                        .font_weight(FontWeight::MEDIUM)
                        .truncate()
                        .text_color(p.graphite_base),
                )
                .child(
                    text(format!("+{ins}"))
                        .font_family(FONT_STACK_MONO)
                        .text_size(px(FONT_SIZE_MICRO))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.diff_add_fg),
                )
                .child(
                    text(format!("-{del}"))
                        .font_family(FONT_STACK_MONO)
                        .text_size(px(FONT_SIZE_MICRO))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.diff_del_fg),
                )
                .child(neutral_badge(theme, format!("{total} lines")))
        }))
        .child(segmented_control(
            theme,
            mode,
            vec![
                (DiffDisplayMode::Unified, strings.wb_diff_unified.to_owned()),
                (DiffDisplayMode::Split, strings.wb_diff_split.to_owned()),
            ],
        ));

    let fallback_file = file_label;
    let body = dynamic(move || match mode.get() {
        DiffDisplayMode::Unified => unified_virtual_list(
            theme,
            parsed,
            selected_range,
            list_ref,
            fallback_file.clone(),
            Rc::clone(&on_select_feedback),
        ),
        DiffDisplayMode::Split => split_virtual_list(
            theme,
            split_rows,
            selected_range,
            list_ref,
            fallback_file.clone(),
            Rc::clone(&on_select_feedback),
        ),
    });

    view()
        .flex_1()
        .min_h_0()
        .w_full()
        .flex_col()
        .gap(px(6.0))
        .child(header_bar)
        .child(body)
}

fn unified_virtual_list(
    theme: Signal<FrostTheme>,
    parsed: Memo<crate::rpc::ParsedDiffDocument>,
    selected_range: Signal<Option<(usize, usize)>>,
    list_ref: ElementRef,
    fallback_file: String,
    on_select_feedback: Rc<dyn Fn(ActiveSelectionDraft)>,
) -> View {
    let virtual_list = list(
        move || parsed.with(|d| d.rows.len()),
        move |at: Position| {
            let fb_file = fallback_file.clone();
            let cb = Rc::clone(&on_select_feedback);
            let row_memo = computed(move || {
                let idx = at.index();
                let row = parsed.with(|d| d.rows.get(idx).cloned());
                let is_sel = selected_range
                    .get()
                    .is_some_and(|(a, b)| idx >= a.min(b) && idx <= a.max(b));
                (idx, row, is_sel)
            });

            view().w_full().child(dynamic(move || {
                let (idx, row_opt, is_sel) = row_memo.get();
                let Some(row) = row_opt else {
                    return view();
                };
                render_unified_row(
                    theme,
                    idx,
                    row,
                    is_sel,
                    selected_range,
                    fb_file.clone(),
                    Rc::clone(&cb),
                )
            }))
        },
    )
    .key_at(move |idx| format!("diff-u-{idx}"))
    .estimated_item_size(px(22.0))
    .element_ref(&list_ref)
    .flex_1()
    .min_h_0()
    .w_full();

    view().flex_1().min_h_0().w_full().child(virtual_list)
}

fn render_unified_row(
    theme: Signal<FrostTheme>,
    idx: usize,
    row: DiffLineRow,
    is_selected: bool,
    selected_range: Signal<Option<(usize, usize)>>,
    fallback_file: String,
    on_select_feedback: Rc<dyn Fn(ActiveSelectionDraft)>,
) -> View {
    let p = theme.get().palette();

    if matches!(
        row.kind,
        DiffLineKind::FileHeader | DiffLineKind::HunkHeader
    ) {
        return view()
            .w_full()
            .h(px(24.0))
            .px(px(10.0))
            .bg(p.diff_hunk_bg)
            .flex_row()
            .items_center()
            .child(
                text(row.text)
                    .font_family(FONT_STACK_MONO)
                    .text_size(px(FONT_SIZE_MICRO))
                    .font_weight(FontWeight::MEDIUM)
                    .truncate()
                    .text_color(p.diff_hunk_fg),
            );
    }

    let (row_bg, gutter_bg, fg, marker) = match row.kind {
        DiffLineKind::Added => (p.diff_add_bg, p.diff_add_gutter, p.diff_add_fg, "+"),
        DiffLineKind::Removed => (p.diff_del_bg, p.diff_del_gutter, p.diff_del_fg, "-"),
        _ => (p.paper_base, p.paper_sunken, p.graphite_base, " "),
    };
    let effective_bg = if is_selected {
        p.diff_select_bg
    } else {
        row_bg
    };
    let old_txt = row
        .old_line
        .map(|n| format!("{n:>4}"))
        .unwrap_or_else(|| "    ".to_owned());
    let new_txt = row
        .new_line
        .map(|n| format!("{n:>4}"))
        .unwrap_or_else(|| "    ".to_owned());
    let line_num = row.new_line.or(row.old_line).unwrap_or((idx + 1) as u32);
    let target_file = if row.file_path.is_empty() {
        fallback_file
    } else {
        row.file_path
    };
    let excerpt_line = row.text.clone();

    view()
        .w_full()
        .min_h(px(21.0))
        .bg(effective_bg)
        .flex_row()
        .items_center()
        .cursor_pointer()
        .on_press(move || {
            let next_range = match selected_range.get_untracked() {
                Some((start, end)) if start == end && start != idx && idx.abs_diff(start) <= 40 => {
                    (start.min(idx), start.max(idx))
                }
                _ => (idx, idx),
            };
            selected_range.set(Some(next_range));
            let line_delta = (next_range.1.saturating_sub(next_range.0)) as u32;
            on_select_feedback(ActiveSelectionDraft {
                file_path: target_file.clone(),
                start_line: line_num.saturating_sub(line_delta).max(1),
                end_line: line_num,
                excerpt: excerpt_line.clone(),
                source_label: "Diff".to_owned(),
            });
        })
        .label(format!("diff-line-{line_num}"))
        .child(
            view()
                .w(px(38.0))
                .px(px(4.0))
                .bg(gutter_bg)
                .justify_end()
                .flex_shrink_0()
                .child(
                    text(old_txt)
                        .font_family(FONT_STACK_MONO)
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.graphite_soft),
                ),
        )
        .child(
            view()
                .w(px(38.0))
                .px(px(4.0))
                .bg(gutter_bg)
                .justify_end()
                .flex_shrink_0()
                .child(
                    text(new_txt)
                        .font_family(FONT_STACK_MONO)
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.graphite_soft),
                ),
        )
        .child(
            view()
                .w(px(16.0))
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(
                    text(marker)
                        .font_family(FONT_STACK_MONO)
                        .text_size(px(FONT_SIZE_MICRO))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(fg),
                ),
        )
        .child(
            text(row.text)
                .flex_1()
                .min_w_0()
                .pr(px(8.0))
                .font_family(FONT_STACK_MONO)
                .text_size(px(FONT_SIZE_MICRO))
                .truncate()
                .text_color(fg),
        )
}

fn split_virtual_list(
    theme: Signal<FrostTheme>,
    split_rows: Memo<Vec<DiffSplitRow>>,
    selected_range: Signal<Option<(usize, usize)>>,
    list_ref: ElementRef,
    fallback_file: String,
    on_select_feedback: Rc<dyn Fn(ActiveSelectionDraft)>,
) -> View {
    let virtual_list = list(
        move || split_rows.with(Vec::len),
        move |at: Position| {
            let fb_file = fallback_file.clone();
            let cb = Rc::clone(&on_select_feedback);
            let row_memo = computed(move || {
                let idx = at.index();
                let row = split_rows.with(|rows| rows.get(idx).cloned());
                let is_sel = selected_range
                    .get()
                    .is_some_and(|(a, b)| idx >= a.min(b) && idx <= a.max(b));
                (idx, row, is_sel)
            });

            view().w_full().child(dynamic(move || {
                let (idx, row_opt, is_sel) = row_memo.get();
                let Some(row) = row_opt else {
                    return view();
                };
                render_split_row(
                    theme,
                    idx,
                    row,
                    is_sel,
                    selected_range,
                    fb_file.clone(),
                    Rc::clone(&cb),
                )
            }))
        },
    )
    .key_at(move |idx| format!("diff-s-{idx}"))
    .estimated_item_size(px(22.0))
    .element_ref(&list_ref)
    .flex_1()
    .min_h_0()
    .w_full();

    view().flex_1().min_h_0().w_full().child(virtual_list)
}

fn render_split_row(
    theme: Signal<FrostTheme>,
    idx: usize,
    row: DiffSplitRow,
    is_selected: bool,
    selected_range: Signal<Option<(usize, usize)>>,
    fallback_file: String,
    on_select_feedback: Rc<dyn Fn(ActiveSelectionDraft)>,
) -> View {
    let p = theme.get().palette();

    if row.is_header {
        return view()
            .w_full()
            .h(px(24.0))
            .px(px(10.0))
            .bg(p.diff_hunk_bg)
            .flex_row()
            .items_center()
            .child(
                text(row.header_text)
                    .font_family(FONT_STACK_MONO)
                    .text_size(px(FONT_SIZE_MICRO))
                    .truncate()
                    .text_color(p.diff_hunk_fg),
            );
    }

    let (l_bg, l_fg) = if row.left_kind == DiffLineKind::Removed {
        (p.diff_del_bg, p.diff_del_fg)
    } else {
        (p.paper_base, p.graphite_base)
    };
    let (r_bg, r_fg) = if row.right_kind == DiffLineKind::Added {
        (p.diff_add_bg, p.diff_add_fg)
    } else {
        (p.paper_base, p.graphite_base)
    };
    let line_num = row.right_line.or(row.left_line).unwrap_or((idx + 1) as u32);
    let target_file = if row.file_path.is_empty() {
        fallback_file
    } else {
        row.file_path
    };
    let excerpt = if !row.right_text.is_empty() {
        row.right_text.clone()
    } else {
        row.left_text.clone()
    };

    view()
        .w_full()
        .min_h(px(21.0))
        .flex_row()
        .cursor_pointer()
        .on_press(move || {
            selected_range.set(Some((idx, idx)));
            on_select_feedback(ActiveSelectionDraft {
                file_path: target_file.clone(),
                start_line: line_num,
                end_line: line_num,
                excerpt: excerpt.clone(),
                source_label: "Diff".to_owned(),
            });
        })
        .child(
            view()
                .flex_1()
                .min_w_0()
                .bg(if is_selected { p.diff_select_bg } else { l_bg })
                .flex_row()
                .items_center()
                .gap(px(5.0))
                .px(px(6.0))
                .child(
                    text(
                        row.left_line
                            .map(|n| format!("{n:>4}"))
                            .unwrap_or_else(|| "    ".to_owned()),
                    )
                    .font_family(FONT_STACK_MONO)
                    .text_size(px(FONT_SIZE_MICRO))
                    .text_color(p.graphite_soft),
                )
                .child(
                    text(row.left_text)
                        .flex_1()
                        .min_w_0()
                        .font_family(FONT_STACK_MONO)
                        .text_size(px(FONT_SIZE_MICRO))
                        .truncate()
                        .text_color(l_fg),
                ),
        )
        .child(
            view()
                .flex_1()
                .min_w_0()
                .bg(if is_selected { p.diff_select_bg } else { r_bg })
                .flex_row()
                .items_center()
                .gap(px(5.0))
                .px(px(6.0))
                .child(
                    text(
                        row.right_line
                            .map(|n| format!("{n:>4}"))
                            .unwrap_or_else(|| "    ".to_owned()),
                    )
                    .font_family(FONT_STACK_MONO)
                    .text_size(px(FONT_SIZE_MICRO))
                    .text_color(p.graphite_soft),
                )
                .child(
                    text(row.right_text)
                        .flex_1()
                        .min_w_0()
                        .font_family(FONT_STACK_MONO)
                        .text_size(px(FONT_SIZE_MICRO))
                        .truncate()
                        .text_color(r_fg),
                ),
        )
}
