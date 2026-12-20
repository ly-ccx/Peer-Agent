//! `RosterContextMenu` model & Frost v2 borderless popup menu view,
//! ported 1:1 from `apps/desktop/renderer/src/project-agent/workspace/rosterMenuModel.ts`
//! and `RosterContextMenu.tsx`.
//!
//! Frost v2 invariants:
//! - Every popup menu row is strictly borderless (`border: none`), plain text +
//!   crisp SVG icon, hover soft fill only (`menu_item_hover`).
//! - Global `Peer` Bot strictly omits `Delete`, `OpenFolder`, and `CopyPath`.

#![forbid(unsafe_code)]

use std::collections::HashSet;

use nsh_core::{element::View, geometry::px, prelude::*};

use crate::ui::{
    controls::popover_card,
    i18n::{Locale, UiStrings},
    icons::{PeerIconName, peer_icon},
    theme::{FONT_SIZE_META, FrostTheme, RADIUS_CHIP},
};

/// Host OS directory reveal wording (`rosterMenuModel.ts#RosterDirectoryPlatform`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RosterDirectoryPlatform {
    Darwin,
    Win32,
    Other,
}

impl RosterDirectoryPlatform {
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Darwin
        } else if cfg!(target_os = "windows") {
            Self::Win32
        } else {
            Self::Other
        }
    }
}

/// Action identifiers matching `rosterMenuModel.ts#RosterMenuActionId`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RosterMenuActionId {
    NewChat,
    TogglePin,
    MoveEarlier,
    MoveLater,
    MarkRead,
    Settings,
    Brain,
    OpenFolder,
    CopyPath,
    Delete,
    EditGroup,
    Archive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RosterEntryKind {
    Bot,
    Group,
}

/// Inputs required to build a context menu for a Bot or Group row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RosterMenuModelInput {
    pub kind: RosterEntryKind,
    pub global: bool,
    pub pinned: bool,
    pub pin_index: usize,
    pub pin_count: usize,
    pub unread: u32,
    pub has_path: bool,
    pub platform: RosterDirectoryPlatform,
    pub locale: Locale,
}

/// Single interactive row inside `RosterContextMenu`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RosterMenuAction {
    pub id: RosterMenuActionId,
    pub icon: PeerIconName,
    pub label: &'static str,
    pub danger: bool,
    pub disabled: bool,
}

/// Menu entry (action or subtle separator space).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RosterMenuEntry {
    Action(RosterMenuAction),
    Separator,
}

pub fn directory_open_label(platform: RosterDirectoryPlatform, strings: UiStrings) -> &'static str {
    match platform {
        RosterDirectoryPlatform::Darwin => strings.menu_show_in_finder,
        RosterDirectoryPlatform::Win32 => strings.menu_show_in_explorer,
        RosterDirectoryPlatform::Other => strings.menu_open_folder,
    }
}

fn action(
    id: RosterMenuActionId,
    icon: PeerIconName,
    label: &'static str,
    danger: bool,
    disabled: bool,
) -> RosterMenuEntry {
    RosterMenuEntry::Action(RosterMenuAction {
        id,
        icon,
        label,
        danger,
        disabled,
    })
}

fn compact_entries(entries: Vec<RosterMenuEntry>) -> Vec<RosterMenuEntry> {
    let mut out: Vec<RosterMenuEntry> = Vec::with_capacity(entries.len());
    for entry in entries {
        if matches!(entry, RosterMenuEntry::Separator)
            && (out.is_empty() || matches!(out.last(), Some(RosterMenuEntry::Separator)))
        {
            continue;
        }
        out.push(entry);
    }
    if matches!(out.last(), Some(RosterMenuEntry::Separator)) {
        out.pop();
    }
    out
}

/// Builds the full menu model for a Bot or Group entry (`rosterMenuModel.ts#buildRosterMenu`).
pub fn build_roster_menu(input: &RosterMenuModelInput) -> Vec<RosterMenuEntry> {
    let s = UiStrings::for_locale(input.locale);
    let mut entries = vec![
        action(
            RosterMenuActionId::NewChat,
            PeerIconName::MessageSquarePlus,
            if input.kind == RosterEntryKind::Group {
                s.menu_new_group_topic
            } else {
                s.menu_new_chat
            },
            false,
            false,
        ),
        action(
            RosterMenuActionId::TogglePin,
            if input.pinned {
                PeerIconName::PinOff
            } else {
                PeerIconName::Pin
            },
            if input.pinned {
                s.menu_unpin
            } else {
                s.menu_pin
            },
            false,
            false,
        ),
    ];

    if input.pinned && input.pin_count > 1 {
        entries.push(action(
            RosterMenuActionId::MoveEarlier,
            PeerIconName::ChevronLeft,
            s.menu_move_earlier,
            false,
            input.pin_index < 1,
        ));
        entries.push(action(
            RosterMenuActionId::MoveLater,
            PeerIconName::ChevronRight,
            s.menu_move_later,
            false,
            input.pin_index + 1 >= input.pin_count,
        ));
    }

    if input.kind == RosterEntryKind::Bot && input.unread > 0 {
        entries.push(action(
            RosterMenuActionId::MarkRead,
            PeerIconName::CheckCheck,
            s.menu_mark_read,
            false,
            false,
        ));
    }

    if input.kind == RosterEntryKind::Group {
        entries.push(RosterMenuEntry::Separator);
        entries.push(action(
            RosterMenuActionId::EditGroup,
            PeerIconName::Users,
            s.menu_edit_group,
            false,
            false,
        ));
        entries.push(RosterMenuEntry::Separator);
        entries.push(action(
            RosterMenuActionId::Archive,
            PeerIconName::Archive,
            s.menu_archive_group,
            true,
            false,
        ));
        return compact_entries(entries);
    }

    entries.push(RosterMenuEntry::Separator);
    entries.push(action(
        RosterMenuActionId::Settings,
        PeerIconName::Settings,
        s.menu_bot_settings,
        false,
        false,
    ));
    entries.push(action(
        RosterMenuActionId::Brain,
        PeerIconName::Brain,
        s.menu_bot_brain,
        false,
        false,
    ));

    // Global `Peer` Bot strictly never exposes folder/delete actions.
    if !input.global {
        entries.push(RosterMenuEntry::Separator);
        if input.has_path {
            entries.push(action(
                RosterMenuActionId::OpenFolder,
                PeerIconName::FolderOpen,
                directory_open_label(input.platform, s),
                false,
                false,
            ));
            entries.push(action(
                RosterMenuActionId::CopyPath,
                PeerIconName::Copy,
                s.menu_copy_path,
                false,
                false,
            ));
        }
        entries.push(RosterMenuEntry::Separator);
        entries.push(action(
            RosterMenuActionId::Delete,
            PeerIconName::Trash,
            s.menu_delete_bot,
            true,
            false,
        ));
    }

    compact_entries(entries)
}

/// Filters actions to those the host can execute, collapsing stray separators.
pub fn available_roster_menu(
    entries: Vec<RosterMenuEntry>,
    available: &HashSet<RosterMenuActionId>,
) -> Vec<RosterMenuEntry> {
    let filtered = entries
        .into_iter()
        .filter(|entry| match entry {
            RosterMenuEntry::Separator => true,
            RosterMenuEntry::Action(act) => {
                matches!(
                    act.id,
                    RosterMenuActionId::TogglePin
                        | RosterMenuActionId::MoveEarlier
                        | RosterMenuActionId::MoveLater
                ) || available.contains(&act.id)
            }
        })
        .collect();
    compact_entries(filtered)
}

/// Renders the Frost v2 borderless context menu popover (`--shadow-popover`,
/// every menu row `border: none`, hover `menu_item_hover` only).
pub fn roster_context_menu(
    theme: Signal<FrostTheme>,
    entries: &[RosterMenuEntry],
    on_select: impl Fn(RosterMenuActionId) + Clone + 'static,
) -> View {
    let p = theme.get().palette();
    let mut panel = popover_card(theme)
        .w(px(216.0))
        .p(px(6.0))
        .flex_col()
        .gap(px(2.0));

    for entry in entries {
        match entry {
            RosterMenuEntry::Separator => {
                panel = panel.child(view().h(px(6.0)));
            }
            RosterMenuEntry::Action(act) => {
                let id = act.id;
                let disabled = act.disabled;
                let cb = on_select.clone();
                let fg = if act.disabled {
                    p.graphite_mute
                } else if act.danger {
                    p.state_danger
                } else {
                    p.graphite_base
                };
                let icon_color = if act.disabled {
                    p.graphite_mute
                } else if act.danger {
                    p.state_danger
                } else {
                    p.graphite_soft
                };
                let hover_bg = p.menu_item_hover;

                let mut row = view()
                    .h(px(30.0))
                    .px(px(10.0))
                    .rounded(px(RADIUS_CHIP))
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .label(act.label)
                    .child(peer_icon(act.icon, 14.0, icon_color))
                    .child(text(act.label).text_size(px(FONT_SIZE_META)).text_color(fg));

                if !disabled {
                    row = row
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_press(move || cb(id));
                }

                panel = panel.child(row);
            }
        }
    }

    panel
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action_ids(entries: &[RosterMenuEntry]) -> Vec<RosterMenuActionId> {
        entries
            .iter()
            .filter_map(|e| match e {
                RosterMenuEntry::Action(a) => Some(a.id),
                RosterMenuEntry::Separator => None,
            })
            .collect()
    }

    #[test]
    fn global_peer_bot_menu_strictly_omits_delete_and_folder_actions() {
        let entries = build_roster_menu(&RosterMenuModelInput {
            kind: RosterEntryKind::Bot,
            global: true,
            pinned: true,
            pin_index: 0,
            pin_count: 1,
            unread: 0,
            has_path: true,
            platform: RosterDirectoryPlatform::Darwin,
            locale: Locale::ZhCn,
        });
        let ids = action_ids(&entries);
        assert!(!ids.contains(&RosterMenuActionId::Delete));
        assert!(!ids.contains(&RosterMenuActionId::OpenFolder));
        assert!(!ids.contains(&RosterMenuActionId::CopyPath));
        assert!(ids.contains(&RosterMenuActionId::TogglePin));
        assert!(ids.contains(&RosterMenuActionId::Settings));
        assert!(ids.contains(&RosterMenuActionId::Brain));
    }

    #[test]
    fn regular_project_bot_menu_exposes_finder_copy_and_delete() {
        let entries = build_roster_menu(&RosterMenuModelInput {
            kind: RosterEntryKind::Bot,
            global: false,
            pinned: false,
            pin_index: 0,
            pin_count: 1,
            unread: 2,
            has_path: true,
            platform: RosterDirectoryPlatform::Darwin,
            locale: Locale::ZhCn,
        });
        let ids = action_ids(&entries);
        assert!(ids.contains(&RosterMenuActionId::MarkRead));
        assert!(ids.contains(&RosterMenuActionId::OpenFolder));
        assert!(ids.contains(&RosterMenuActionId::CopyPath));
        assert!(ids.contains(&RosterMenuActionId::Delete));
    }

    #[test]
    fn pinned_multi_bot_menu_disables_out_of_bounds_reorder_actions() {
        let entries = build_roster_menu(&RosterMenuModelInput {
            kind: RosterEntryKind::Bot,
            global: false,
            pinned: true,
            pin_index: 0,
            pin_count: 3,
            unread: 0,
            has_path: false,
            platform: RosterDirectoryPlatform::Other,
            locale: Locale::En,
        });
        let earlier = entries.iter().find_map(|e| match e {
            RosterMenuEntry::Action(a) if a.id == RosterMenuActionId::MoveEarlier => Some(a),
            _ => None,
        });
        let later = entries.iter().find_map(|e| match e {
            RosterMenuEntry::Action(a) if a.id == RosterMenuActionId::MoveLater => Some(a),
            _ => None,
        });
        assert!(earlier.expect("move earlier").disabled);
        assert!(!later.expect("move later").disabled);
    }

    #[test]
    fn available_roster_menu_collapses_dangling_separators() {
        let full = build_roster_menu(&RosterMenuModelInput {
            kind: RosterEntryKind::Group,
            global: false,
            pinned: false,
            pin_index: 0,
            pin_count: 0,
            unread: 0,
            has_path: false,
            platform: RosterDirectoryPlatform::Other,
            locale: Locale::ZhCn,
        });
        let avail = HashSet::from([RosterMenuActionId::NewChat]);
        let pruned = available_roster_menu(full, &avail);
        assert!(!matches!(pruned.first(), Some(RosterMenuEntry::Separator)));
        assert!(!matches!(pruned.last(), Some(RosterMenuEntry::Separator)));
        assert_eq!(
            action_ids(&pruned),
            vec![RosterMenuActionId::NewChat, RosterMenuActionId::TogglePin]
        );
    }
}
