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
        airspace::OverlayAirspaceCoordinator,
        i18n::{Locale, UiStrings},
        icons::{PeerIconName, peer_icon},
        native_menu::{self, Anchor, Item},
        theme::{FONT_SIZE_MICRO, FrostTheme, RADIUS_CHIP, RADIUS_CONTROL},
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
    debug_assert_eq!(strings.locale, locale);
    split_button(
        theme,
        strings,
        target_path,
        is_dir,
        airspace,
        on_action,
        false,
    )
}

pub(super) fn split_button(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    target_path: String,
    is_dir: bool,
    airspace: OverlayAirspaceCoordinator,
    on_action: Option<Rc<dyn Fn(OpenTargetSelection)>>,
    compact: bool,
) -> View {
    let button = nsh_core::element::element_ref();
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

    let p = theme.get().palette();
    let hover_bg = p.control_hover;
    let ring = p.focus_ring;

    let path_primary = target_path.clone();
    let cb_primary = on_action.clone();
    let _ = (hover_bg, ring);
    let primary_half =
        crate::ui::controls::peer_pressable(theme, strings.wb_open_in_editor, move || {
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
        .h(px(28.0))
        .test_id("open-primary")
        .px(px(if compact { 7. } else { 9. }))
        .rounded_l(px(RADIUS_CONTROL))
        .bg(p.control_fill)
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .child(peer_icon(PeerIconName::ExternalLink, 12.5, p.graphite_soft))
        .when(!compact, |v| {
            v.child(dynamic(move || {
                let pal = theme.get().palette();
                text(preferred_name.get())
                    .text_size(px(FONT_SIZE_MICRO))
                    .font_weight(FontWeight::MEDIUM)
                    .max_w(px(148.))
                    .truncate()
                    .text_color(pal.graphite_base)
            }))
        });

    let chevron_half =
        crate::ui::controls::peer_pressable(theme, strings.wb_open_in_editor, move || {
            let mut entries = Vec::new();
            let pref = preferred_id.get_untracked();
            for ed in &editors_list {
                let id = ed.id.clone();
                let name = ed.name.clone();
                let path = target_path.clone();
                let cb = on_action.clone();
                let mut item = Item::new(&ed.name, move || {
                    preferred_id.set(Some(id.clone()));
                    preferred_name.set(name.clone());
                    set_preferred_editor_id(&id);
                    if let Some(f) = &cb {
                        f(OpenTargetSelection::OpenInEditor {
                            editor_id: id.clone(),
                            path: path.clone(),
                        });
                    } else {
                        let _ = launch_in_editor(Some(&id), &path);
                    }
                });
                item.checked = pref.as_ref() == Some(&ed.id);
                entries.push(Some(item));
            }
            if !entries.is_empty() {
                entries.push(None);
            }
            if let Some(id) = pref {
                let path = resolve_parent_dir(&target_path, is_dir, EditorPlatform::current());
                let cb = on_action.clone();
                entries.push(Some(Item::new(
                    strings.wb_open_parent_in_editor,
                    move || {
                        if let Some(f) = &cb {
                            f(OpenTargetSelection::OpenParentInEditor {
                                editor_id: id.clone(),
                                path: path.clone(),
                            });
                        } else {
                            let _ = launch_in_editor(Some(&id), &path);
                        }
                    },
                )));
            }
            let path = target_path.clone();
            let cb = on_action.clone();
            entries.push(Some(Item::new(
                EditorPlatform::current().reveal_label(strings.locale.is_zh()),
                move || {
                    if let Some(f) = &cb {
                        f(OpenTargetSelection::Reveal { path: path.clone() });
                    } else {
                        let _ = reveal_in_file_manager(&path);
                    }
                },
            )));
            let path = target_path.clone();
            let cb = on_action.clone();
            entries.push(Some(Item::new(strings.wb_copy_full_path, move || {
                if let Some(f) = &cb {
                    f(OpenTargetSelection::CopyPath { path: path.clone() });
                } else {
                    drop(set_clipboard_text(path.clone()));
                }
            })));
            native_menu::show(
                airspace,
                "open-target".into(),
                Anchor::Button(button),
                entries,
                || {},
            );
        })
        .w(px(24.0))
        .h(px(28.0))
        .rounded_r(px(RADIUS_CONTROL))
        .bg(p.control_fill)
        .items_center()
        .justify_center()
        .element_ref(&button)
        .label(strings.matter_more_actions)
        .child(peer_icon(PeerIconName::ChevronDown, 12., p.graphite_soft));

    view()
        .relative()
        .flex_shrink_0()
        .flex_row()
        .items_center()
        .gap(px(1.0))
        .rounded(px(RADIUS_CHIP))
        .child(primary_half)
        .child(chevron_half)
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
