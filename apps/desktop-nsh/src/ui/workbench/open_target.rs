//! Frost v2 `OpenTargetSplitButton` (`openTargetMenu.ts` 1:1):
//! Primary half launches the preferred detected external editor directly;
//! chevron half opens a borderless dropdown menu (coordinated with
//! [`OverlayAirspaceCoordinator`]) listing all detected editors,
//! open containing folder, reveal in Finder/Explorer/File Manager, and copy path.

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{element::View, geometry::px, prelude::*};

use crate::{
    platform::editors::{
        EditorPlatform, InstalledEditor, detect_installed_editors, fallback_demo_editors,
        launch_in_editor, resolve_parent_dir, resolve_preferred_editor, reveal_in_file_manager,
        set_preferred_editor_id,
    },
    ui::{
        airspace::{OVERLAY_OPEN_TARGET_MENU, OverlayAirspaceCoordinator},
        controls::popover_card,
        i18n::{Locale, UiStrings},
        icons::{PeerIconName, peer_icon},
        theme::{
            FONT_SIZE_META, FONT_SIZE_MICRO, FrostTheme, RADIUS_CHIP, RADIUS_CONTROL, RADIUS_ROW,
        },
    },
};

/// Action emitted by [`open_target_split_button`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenTargetSelection {
    OpenInEditor { editor_id: String, path: String },
    OpenParentInEditor { editor_id: String, path: String },
    Reveal { path: String },
    CopyPath { path: String },
}

/// Renders the Frost v2 split button for opening a file or worktree in external editors.
pub fn open_target_split_button(
    theme: Signal<FrostTheme>,
    locale: Locale,
    strings: UiStrings,
    target_path: String,
    is_dir: bool,
    airspace: OverlayAirspaceCoordinator,
    on_action: Option<Rc<dyn Fn(OpenTargetSelection)>>,
) -> View {
    let menu_open = signal(false);
    let editors_list = {
        let detected = detect_installed_editors();
        if detected.is_empty() {
            fallback_demo_editors(EditorPlatform::current())
        } else {
            detected
        }
    };
    let preferred = resolve_preferred_editor(&editors_list);
    let preferred_id = signal(preferred.as_ref().map(|e| e.id.clone()));
    let preferred_name = signal(
        preferred
            .as_ref()
            .map(|e| e.name.clone())
            .unwrap_or_else(|| strings.wb_open_in_editor.to_owned()),
    );

    effect(move || {
        airspace.set_open(OVERLAY_OPEN_TARGET_MENU, menu_open.get());
    });

    let p = theme.get().palette();
    let hover_bg = p.control_hover;
    let ring = p.focus_ring;

    let path_primary = target_path.clone();
    let cb_primary = on_action.clone();
    let primary_half = view()
        .h(px(28.0))
        .px(px(9.0))
        .rounded_l(px(RADIUS_CONTROL))
        .bg(p.control_fill)
        .hover(move |s| s.bg(hover_bg))
        .focus_visible(move |s| {
            s.outline(px(2.0))
                .outline_offset(px(1.0))
                .outline_color(ring)
        })
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .cursor_pointer()
        .on_press(move || {
            let eid = preferred_id.get_untracked().unwrap_or_default();
            if let Some(ref cb) = cb_primary {
                cb(OpenTargetSelection::OpenInEditor {
                    editor_id: eid.clone(),
                    path: path_primary.clone(),
                });
            } else {
                let _ = launch_in_editor((!eid.is_empty()).then_some(eid.as_str()), &path_primary);
            }
        })
        .label(strings.wb_open_in_editor)
        .child(peer_icon(PeerIconName::ExternalLink, 12.5, p.graphite_soft))
        .child(dynamic(move || {
            let pal = theme.get().palette();
            text(preferred_name.get())
                .text_size(px(FONT_SIZE_MICRO))
                .font_weight(FontWeight::MEDIUM)
                .whitespace_nowrap()
                .text_color(pal.graphite_base)
        }));

    let chevron_half = view()
        .w(px(24.0))
        .h(px(28.0))
        .rounded_r(px(RADIUS_CONTROL))
        .bg(p.control_fill)
        .hover(move |s| s.bg(hover_bg))
        .items_center()
        .justify_center()
        .cursor_pointer()
        .on_press(move || menu_open.update(|v| *v = !*v))
        .label(strings.matter_more_actions)
        .child(peer_icon(PeerIconName::ChevronDown, 12.0, p.graphite_soft));

    let editors_for_menu = editors_list;
    let path_for_menu = target_path;
    let cb_for_menu = on_action;

    let dropdown = when(
        move || menu_open.get(),
        move || {
            let pal = theme.get().palette();
            let item_hover = pal.menu_item_hover;
            let cur_pref = preferred_id.get();
            let mut card = popover_card(theme)
                .w(px(220.0))
                .p(px(5.0))
                .flex_col()
                .gap(px(2.0));

            for ed in &editors_for_menu {
                let is_sel = cur_pref.as_deref() == Some(ed.id.as_str());
                let ed_id = ed.id.clone();
                let ed_name = ed.name.clone();
                let p_open = path_for_menu.clone();
                let cb = cb_for_menu.clone();
                card = card.child(
                    view()
                        .w_full()
                        .px(px(8.0))
                        .py(px(6.0))
                        .rounded(px(RADIUS_ROW))
                        .hover(move |s| s.bg(item_hover))
                        .cursor_pointer()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .on_press(move || {
                            preferred_id.set(Some(ed_id.clone()));
                            preferred_name.set(ed_name.clone());
                            set_preferred_editor_id(&ed_id);
                            menu_open.set(false);
                            if let Some(ref f) = cb {
                                f(OpenTargetSelection::OpenInEditor {
                                    editor_id: ed_id.clone(),
                                    path: p_open.clone(),
                                });
                            } else {
                                let _ = launch_in_editor(Some(&ed_id), &p_open);
                            }
                        })
                        .label(ed.name.clone())
                        .child(
                            text(ed.name.clone())
                                .text_size(px(FONT_SIZE_META))
                                .text_color(pal.graphite_base),
                        )
                        .when(is_sel, |r| {
                            r.child(peer_icon(PeerIconName::Check, 12.0, pal.graphite_base))
                        }),
                );
            }

            // Open containing folder in preferred editor
            if let Some(ref pref_id) = cur_pref {
                let pid = pref_id.clone();
                let parent_path =
                    resolve_parent_dir(&path_for_menu, is_dir, EditorPlatform::current());
                let cb = cb_for_menu.clone();
                card = card.child(
                    view()
                        .w_full()
                        .px(px(8.0))
                        .py(px(6.0))
                        .rounded(px(RADIUS_ROW))
                        .hover(move |s| s.bg(item_hover))
                        .cursor_pointer()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .on_press(move || {
                            menu_open.set(false);
                            if let Some(ref f) = cb {
                                f(OpenTargetSelection::OpenParentInEditor {
                                    editor_id: pid.clone(),
                                    path: parent_path.clone(),
                                });
                            } else {
                                let _ = launch_in_editor(Some(&pid), &parent_path);
                            }
                        })
                        .label(strings.wb_open_parent_in_editor)
                        .child(peer_icon(PeerIconName::FolderOpen, 13.0, pal.graphite_soft))
                        .child(
                            text(strings.wb_open_parent_in_editor)
                                .text_size(px(FONT_SIZE_META))
                                .truncate()
                                .text_color(pal.graphite_base),
                        ),
                );
            }

            // Reveal in Finder / Explorer / File Manager
            let reveal_label = EditorPlatform::current().reveal_label(locale.is_zh());
            let p_rev = path_for_menu.clone();
            let cb_rev = cb_for_menu.clone();
            card = card.child(
                view()
                    .w_full()
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded(px(RADIUS_ROW))
                    .hover(move |s| s.bg(item_hover))
                    .cursor_pointer()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .on_press(move || {
                        menu_open.set(false);
                        if let Some(ref f) = cb_rev {
                            f(OpenTargetSelection::Reveal {
                                path: p_rev.clone(),
                            });
                        } else {
                            let _ = reveal_in_file_manager(&p_rev);
                        }
                    })
                    .label(reveal_label)
                    .child(peer_icon(PeerIconName::Folder, 13.0, pal.graphite_soft))
                    .child(
                        text(reveal_label)
                            .text_size(px(FONT_SIZE_META))
                            .text_color(pal.graphite_base),
                    ),
            );

            // Copy full path
            let p_copy = path_for_menu.clone();
            let cb_copy = cb_for_menu.clone();
            card = card.child(
                view()
                    .w_full()
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded(px(RADIUS_ROW))
                    .hover(move |s| s.bg(item_hover))
                    .cursor_pointer()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .on_press(move || {
                        menu_open.set(false);
                        drop(set_clipboard_text(p_copy.clone()));
                        if let Some(ref f) = cb_copy {
                            f(OpenTargetSelection::CopyPath {
                                path: p_copy.clone(),
                            });
                        }
                    })
                    .label(strings.wb_copy_full_path)
                    .child(peer_icon(PeerIconName::Copy, 13.0, pal.graphite_soft))
                    .child(
                        text(strings.wb_copy_full_path)
                            .text_size(px(FONT_SIZE_META))
                            .text_color(pal.graphite_base),
                    ),
            );

            view()
                .absolute()
                .top(px(32.0))
                .right(px(0.0))
                .child(card)
                .into_element()
        },
    );

    view()
        .relative()
        .flex_row()
        .items_center()
        .gap(px(1.0))
        .rounded(px(RADIUS_CHIP))
        .child(primary_half)
        .child(chevron_half)
        .child(dropdown)
}

/// Helper to return editor options for unit tests without touching the filesystem.
pub fn available_editors_for_ui() -> Vec<InstalledEditor> {
    let detected = detect_installed_editors();
    if detected.is_empty() {
        fallback_demo_editors(EditorPlatform::current())
    } else {
        detected
    }
}
