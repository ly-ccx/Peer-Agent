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
        controls::{PeerButton, neutral_badge, segmented_glass_on_change},
        i18n::UiStrings,
        icons::PeerIconName,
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

    let copied = signal(false);
    let zh = strings.locale.is_zh();
    let copy_full_patch = move || {
        let content = patch.get_untracked();
        if content.is_empty() {
            return;
        }
        let bridge = use_context::<std::sync::Arc<crate::state::RuntimeBridge>>()
            .unwrap_or_else(crate::state::RuntimeBridge::global);
        crate::ui::action_feedback::copy_with_feedback(bridge, content, Some(copied));
    };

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
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .flex_shrink_0()
                .child(dynamic(move || {
                    let is_copied = copied.get();
                    PeerButton::ghost(
                        theme,
                        if is_copied {
                            if zh { "已复制" } else { "Copied" }
                        } else if zh {
                            "复制补丁"
                        } else {
                            "Copy patch"
                        },
                    )
                    .height(26.0)
                    .padding_x(8.0)
                    .icon_leading(
                        if is_copied {
                            PeerIconName::Check
                        } else {
                            PeerIconName::Copy
                        },
                        12.5,
                    )
                    .on_press(copy_full_patch)
                    .build()
                    .test_id("diff-copy-full-patch")
                }))
                .child(segmented_glass_on_change(
                    theme,
                    mode,
                    vec![
                        (DiffDisplayMode::Unified, strings.wb_diff_unified.to_owned()),
                        (DiffDisplayMode::Split, strings.wb_diff_split.to_owned()),
                    ],
                    Rc::new(|_| {}),
                )),
        );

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
        .on_key_down(move |ev: &KeyEvent| {
            // Full unmounted-lines copy parity (`#7388`): Cmd/Ctrl+C copies complete patch
            // (or selected range across virtualized rows) even for offscreen lines.
            if (ev.modifiers.cmd || ev.modifiers.ctrl)
                && !ev.modifiers.shift
                && !ev.modifiers.alt
                && ev.key.eq_ignore_ascii_case("c")
            {
                let content = match selected_range.get_untracked() {
                    Some((a, b)) => {
                        let (lo, hi) = (a.min(b), a.max(b));
                        parsed.with_untracked(|d| {
                            d.rows
                                .get(lo..=hi.min(d.rows.len().saturating_sub(1)))
                                .map(|slice| {
                                    slice
                                        .iter()
                                        .map(|r| r.text.as_str())
                                        .collect::<Vec<_>>()
                                        .join("\n")
                                })
                                .unwrap_or_default()
                        })
                    }
                    None => patch.get_untracked(),
                };
                if !content.is_empty() {
                    let bridge = use_context::<std::sync::Arc<crate::state::RuntimeBridge>>()
                        .unwrap_or_else(crate::state::RuntimeBridge::global);
                    crate::ui::action_feedback::copy_with_feedback(bridge, content, Some(copied));
                }
            }
        })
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

    crate::ui::controls::peer_pressable(theme, format!("diff-line-{line_num}"), move || {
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
    .w_full()
    .min_h(px(21.0))
    .bg(effective_bg)
    .flex_row()
    .items_center()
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

    crate::ui::controls::peer_pressable(theme, format!("diff-split-{line_num}"), move || {
        selected_range.set(Some((idx, idx)));
        on_select_feedback(ActiveSelectionDraft {
            file_path: target_file.clone(),
            start_line: line_num,
            end_line: line_num,
            excerpt: excerpt.clone(),
            source_label: "Diff".to_owned(),
        });
    })
    .w_full()
    .min_h(px(21.0))
    .flex_row()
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

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::Size;
    use nsh_testing::Headless;

    #[component]
    fn DiffHarness() -> impl IntoElement {
        let theme = signal(FrostTheme::Paper);
        let strings = crate::ui::i18n::UiStrings::for_locale(crate::ui::i18n::Locale::ZhCn);
        let mut lines = vec![
            "--- a/src/demo.rs".to_owned(),
            "+++ b/src/demo.rs".to_owned(),
            "@@ -1,2 +1,120 @@".to_owned(),
        ];
        for i in 1..=120 {
            lines.push(format!("+let line_{i} = {i};"));
        }
        let patch = signal(lines.join("\n"));
        let mode = signal(DiffDisplayMode::Unified);
        let selected_range = signal(None);
        virtualized_diff_view(
            theme,
            strings,
            "src/demo.rs".into(),
            patch,
            mode,
            selected_range,
            Rc::new(|_| {}),
        )
    }

    #[test]
    fn virtualized_diff_view_mounts_full_patch_copy_control_and_glass_mode_switch() {
        let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<DiffHarness>());
        cfg.viewport = Size::new(px(720.0), px(480.0));
        cfg.environment.os = nsh_core::platform::Os::MacOs;
        cfg.environment.os_version = (26, 0);
        let mut app = Headless::start(cfg).unwrap();
        app.wait_for("id:diff-copy-full-patch").unwrap();
        app.wait_for("text:复制补丁").unwrap();
        app.wait_for("text:src/demo.rs").unwrap();
    }
}
