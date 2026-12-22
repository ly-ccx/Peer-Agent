//! Shared roster command model. Resolve again before dispatch so removal,
//! changed capabilities and pin reordering cannot redirect an open menu.

#![forbid(unsafe_code)]

use super::{
    native_menu::Item,
    roster::{ContextMenuRequest, visible_pins},
};
use crate::{rpc::BotListItem, state::RuntimeSnapshot};
use std::{collections::HashSet, rc::Rc};

use crate::ui::{
    i18n::{Locale, UiStrings},
    icons::PeerIconName,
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

#[derive(Clone, PartialEq, Eq)]
pub(super) struct RosterTarget {
    pub pins: Vec<String>,
    pub input: RosterMenuModelInput,
}

impl RosterTarget {
    pub fn resolve(
        req: &ContextMenuRequest,
        snap: &RuntimeSnapshot,
        order: &[String],
    ) -> Option<Self> {
        let (global, unread, has_path) = match req.kind {
            RosterEntryKind::Bot => {
                let b = snap
                    .bots
                    .iter()
                    .find(|b| b.workspace_id == req.id && b.roster_key() == req.roster_key)?;
                (b.is_global(), b.state.unread, !b.path.trim().is_empty())
            }
            RosterEntryKind::Group => {
                snap.groups
                    .iter()
                    .find(|g| g.meta.id == req.id && g.roster_key() == req.roster_key)?;
                (false, 0, false)
            }
        };
        let available = snap
            .bots
            .iter()
            .map(BotListItem::roster_key)
            .chain(snap.groups.iter().map(|g| g.roster_key()))
            .collect();
        let global_key = snap
            .bots
            .iter()
            .find(|b| b.is_global())
            .map(BotListItem::roster_key);
        let pins = visible_pins(
            if order.is_empty() {
                &snap.pin_order
            } else {
                order
            },
            &available,
            global_key.as_deref(),
            snap.global_pinned,
        );
        let index = pins.iter().position(|k| k == &req.roster_key);
        let input = RosterMenuModelInput {
            kind: req.kind,
            global,
            pinned: index.is_some(),
            pin_index: index.unwrap_or(0),
            pin_count: pins.len(),
            unread,
            has_path,
            platform: RosterDirectoryPlatform::current(),
            locale: Locale::from_code(&snap.locale),
        };
        Some(Self { pins, input })
    }
    pub fn items(&self, invoke: Rc<dyn Fn(RosterMenuActionId)>) -> Vec<Option<Item>> {
        build_roster_menu(&self.input)
            .into_iter()
            .map(|entry| match entry {
                RosterMenuEntry::Separator => None,
                RosterMenuEntry::Action(a) => {
                    let invoke = invoke.clone();
                    Some(Item {
                        label: a.label.to_owned(),
                        disabled: a.disabled,
                        checked: false,
                        action: Rc::new(move || invoke(a.id)),
                    })
                }
            })
            .collect()
    }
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
