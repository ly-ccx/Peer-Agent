//! Workbench `Files` / `Directories` tab (`FilesView.tsx` + `filesTreeFilter.ts` 1:1):
//! - Collapsible directory tree;
//! - Real-time path/name search filter;
//! - Git status micro-badges (`M`, `A`, `D`, `?`);
//! - Directory-level feedback action (`引用反馈`);
//! - Clicking a file opens it directly in `Documents` (or triggers `ExternalPreviewGate`).

#![forbid(unsafe_code)]

use std::{collections::HashSet, rc::Rc};

use nsh_core::{
    element::{View, input, scroll},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::FsDirEntry,
    ui::{
        controls::{icon_button, neutral_badge},
        i18n::UiStrings,
        icons::{PeerIconName, peer_icon},
        theme::{
            FONT_SIZE_META, FONT_SIZE_MICRO, FONT_STACK_MONO, FrostTheme, RADIUS_CHIP, RADIUS_ROW,
        },
        workbench::feedback::ActiveSelectionDraft,
    },
};

/// Filters directory tree entries case-insensitively by filename or relative path.
pub fn filter_dir_entries<'a>(
    entries: &'a [FsDirEntry],
    query: &str,
    collapsed_dirs: &HashSet<String>,
) -> Vec<&'a FsDirEntry> {
    let q = query.trim().to_ascii_lowercase();
    if !q.is_empty() {
        return entries
            .iter()
            .filter(|e| {
                e.name.to_ascii_lowercase().contains(&q)
                    || e.rel_path.to_ascii_lowercase().contains(&q)
            })
            .collect();
    }

    entries
        .iter()
        .filter(|e| {
            !collapsed_dirs.iter().any(|dir| {
                let prefix = format!("{}/", dir.trim_end_matches('/'));
                e.rel_path.starts_with(&prefix)
            })
        })
        .collect()
}

/// Renders the Workbench `Files` collapsible tree with live filter & Git micro-badges.
#[allow(clippy::too_many_arguments)]
pub fn workbench_files_view(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    workspace_root: String,
    entries: Vec<FsDirEntry>,
    filter_query: Signal<String>,
    collapsed_dirs: Signal<HashSet<String>>,
    selected_path: Signal<Option<String>>,
    on_load_dir: Rc<dyn Fn(String)>,
    on_open_file: Rc<dyn Fn(String)>,
    on_directory_feedback: Rc<dyn Fn(ActiveSelectionDraft)>,
) -> View {
    let p = theme.get().palette();
    let root_for_fb = workspace_root.clone();
    let dir_fb_cb = Rc::clone(&on_directory_feedback);

    let search_row = view()
        .w_full()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .flex_shrink_0()
        .child(
            view()
                .flex_1()
                .min_w_0()
                .h(px(30.0))
                .px(px(8.0))
                .rounded(px(RADIUS_CHIP))
                .bg(p.paper_sunken)
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(peer_icon(PeerIconName::Search, 13.0, p.graphite_mute))
                .child(
                    input()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(FONT_SIZE_META))
                        .text_color(p.graphite_base)
                        .placeholder(strings.wb_files_filter_placeholder)
                        .value(move || filter_query.get())
                        .on_change(move |v: &str| filter_query.set(v.to_owned())),
                ),
        )
        .child(icon_button(
            theme,
            PeerIconName::Quote,
            14.,
            28.,
            strings.wb_files_dir_feedback,
            || false,
            move || {
                dir_fb_cb(ActiveSelectionDraft {
                    file_path: root_for_fb.clone(),
                    start_line: 0,
                    end_line: 0,
                    excerpt: format!("Directory scope: {}", root_for_fb),
                    source_label: strings.wb_tab_files.to_owned(),
                });
            },
        ));

    let entries_cloned = entries;
    let tree = scroll().flex_1().child(dynamic(move || {
        let pal = theme.get().palette();
        let hover_bg = pal.paper_hover;
        let active_bg = theme.get().selected_on_card();
        let q = filter_query.get();
        let collapsed = collapsed_dirs.get();
        let cur_sel = selected_path.get();
        let visible = filter_dir_entries(&entries_cloned, &q, &collapsed);

        let mut list_col = view().flex_col().gap(px(2.0)).py(px(4.0));
        if visible.is_empty() {
            let label = match (strings.locale.is_zh(), q.is_empty()) {
                (true, true) => "文件夹为空",
                (true, false) => "没有匹配的文件",
                (false, true) => "Empty folder",
                _ => "No matching files",
            };
            list_col = list_col.child(
                text(label)
                    .p(px(12.))
                    .text_size(px(FONT_SIZE_META))
                    .text_color(pal.graphite_soft),
            );
        }
        let loaded_dirs = entries_cloned
            .iter()
            .filter_map(|e| e.rel_path.rsplit_once('/').map(|(d, _)| d))
            .collect::<HashSet<_>>();
        for entry in visible {
            let load = on_load_dir.clone();
            let loaded = entry.is_dir && loaded_dirs.contains(entry.rel_path.as_str());
            let is_collapsed = entry.is_dir && (!loaded || collapsed.contains(&entry.rel_path));
            let is_selected = cur_sel.as_deref() == Some(entry.rel_path.as_str())
                || cur_sel.as_deref() == Some(entry.abs_path.as_str());
            let indent = (entry.depth as f32) * 14.0 + 6.0;
            let open_cb = Rc::clone(&on_open_file);
            let rel_for_click = entry.rel_path.clone();
            let abs_for_click = entry.abs_path.clone();
            let is_dir = entry.is_dir;

            let row = view()
                .w_full()
                .h(px(28.0))
                .pl(px(indent))
                .pr(px(8.0))
                .rounded(px(RADIUS_ROW))
                .bg(if is_selected {
                    active_bg
                } else {
                    pal.paper_base.opacity(0.0)
                })
                .hover(move |s| s.bg(hover_bg))
                .cursor_pointer()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .on_press(move || {
                    if is_dir && !loaded {
                        load(rel_for_click.clone());
                    } else if is_dir {
                        collapsed_dirs.update(|set| {
                            if set.contains(&rel_for_click) {
                                set.remove(&rel_for_click);
                            } else {
                                set.insert(rel_for_click.clone());
                            }
                        });
                    } else {
                        selected_path.set(Some(rel_for_click.clone()));
                        let target = if !abs_for_click.is_empty() {
                            abs_for_click.clone()
                        } else {
                            rel_for_click.clone()
                        };
                        open_cb(target);
                    }
                })
                .label(entry.name.clone())
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .min_w_0()
                        .when(entry.is_dir, |r| {
                            r.child(peer_icon(
                                if is_collapsed {
                                    PeerIconName::ChevronRight
                                } else {
                                    PeerIconName::ChevronDown
                                },
                                12.0,
                                pal.graphite_mute,
                            ))
                            .child(peer_icon(
                                if is_collapsed {
                                    PeerIconName::Folder
                                } else {
                                    PeerIconName::FolderOpen
                                },
                                13.5,
                                pal.graphite_soft,
                            ))
                        })
                        .when(!entry.is_dir, |r| {
                            r.child(peer_icon(PeerIconName::FileText, 13.0, pal.graphite_soft))
                        })
                        .child(
                            text(entry.name.clone())
                                .font_family(FONT_STACK_MONO)
                                .text_size(px(FONT_SIZE_MICRO))
                                .truncate()
                                .text_color(pal.graphite_base),
                        ),
                )
                .when_some(entry.git_status.clone(), |r, st| {
                    r.child(neutral_badge(theme, st))
                });

            list_col = list_col.child(row);
        }

        list_col
    }));

    view()
        .flex_1()
        .min_h_0()
        .w_full()
        .flex_col()
        .gap(px(6.0))
        .child(search_row)
        .child(
            crate::ui::controls::raised_section_card(theme)
                .flex_1()
                .min_h_0()
                .p(px(6.))
                .child(tree),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_tree_filter_supports_collapse_and_case_insensitive_search() {
        let entries = vec![
            FsDirEntry {
                name: "src".to_owned(),
                is_dir: true,
                abs_path: "/repo/src".to_owned(),
                rel_path: "src".to_owned(),
                depth: 0,
                git_status: None,
            },
            FsDirEntry {
                name: "diff_view.rs".to_owned(),
                is_dir: false,
                abs_path: "/repo/src/diff_view.rs".to_owned(),
                rel_path: "src/diff_view.rs".to_owned(),
                depth: 1,
                git_status: Some("M".to_owned()),
            },
            FsDirEntry {
                name: "README.md".to_owned(),
                is_dir: false,
                abs_path: "/repo/README.md".to_owned(),
                rel_path: "README.md".to_owned(),
                depth: 0,
                git_status: None,
            },
        ];

        let mut collapsed = HashSet::new();
        collapsed.insert("src".to_owned());
        let hidden = filter_dir_entries(&entries, "", &collapsed);
        assert_eq!(hidden.len(), 2);
        assert!(hidden.iter().all(|e| e.name != "diff_view.rs"));

        // Search overrides collapse and finds nested files directly.
        let searched = filter_dir_entries(&entries, "DIFF", &collapsed);
        assert_eq!(searched.len(), 1);
        assert_eq!(searched[0].name, "diff_view.rs");
    }
}
