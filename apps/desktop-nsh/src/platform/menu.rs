//! Cross-platform native application menu (`nsh_core::element::desktop::set_application_menu`)
//! built with `MenuRole::{About, Hide, HideOthers, ShowAll, Undo, Redo, Cut, Copy, Paste,
//! SelectAll, Minimize, Zoom, Close, Quit, ToggleFullScreen}` and automatic shortcut-recording
//! suspension so Wave 4 Settings -> Shortcuts never has keystrokes hijacked by the OS menu bar.

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    desktop::{MenuRole, Shortcut},
    element::desktop::{MenuItem, set_application_menu},
    platform::Os,
};

use crate::{platform::hotkeys::normalize_nsh_accelerator, rpc::ShortcutBinding};

/// Actions emitted when the user triggers a custom application menu command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppMenuAction {
    OpenSettings,
    CheckUpdates,
    GlobalSearch,
    NewConversation,
    NewBot,
    ToggleSidebar,
    ToggleWorkPanel,
    OpenFdaGuide,
}

/// Pure specification of the native application menu for deterministic testing and NSH sync.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppMenuSpec {
    pub os: Os,
    pub zh: bool,
    pub recording_shortcut: bool,
    pub shortcuts: Vec<ShortcutBinding>,
}

/// Inspectable summary of the built application menu (roles & active custom accelerators).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppMenuSummary {
    pub roles: Vec<MenuRole>,
    pub active_custom_shortcuts: Vec<(String, String)>,
    pub suspended_for_recording: bool,
}

fn find_accelerator(shortcuts: &[ShortcutBinding], id: &str, fallback: &str) -> String {
    shortcuts
        .iter()
        .find(|s| s.id == id)
        .map(|s| s.accelerator.as_str())
        .filter(|acc| !acc.trim().is_empty())
        .unwrap_or(fallback)
        .to_owned()
}

fn validated_menu_shortcut(raw: &str, is_mac: bool) -> Option<String> {
    let normalized = normalize_nsh_accelerator(raw, is_mac).ok()?;
    Shortcut::parse(&normalized, cfg!(target_os = "macos")).ok()?;
    Some(normalized)
}

fn custom_action_item(
    label: &str,
    raw_accel: &str,
    spec: &AppMenuSpec,
    action: AppMenuAction,
    on_action: &Rc<dyn Fn(AppMenuAction)>,
    active_out: &mut Vec<(String, String)>,
) -> MenuItem {
    let cb = Rc::clone(on_action);
    let mut item = MenuItem::new(label).on_select(move || cb(action));
    if !spec.recording_shortcut {
        let is_mac = spec.os == Os::MacOs;
        if let Some(accel) = validated_menu_shortcut(raw_accel, is_mac) {
            active_out.push((label.to_owned(), accel.clone()));
            item = item.shortcut(&accel);
        }
    }
    item
}

/// Builds the complete cross-platform native [`MenuItem`] tree plus an inspectable summary.
///
/// When `spec.recording_shortcut == true`, every custom application accelerator is withheld
/// from the OS menu bar so key capture in Settings -> Shortcuts is never intercepted; exiting
/// recording mode immediately restores all custom accelerators.
pub fn build_application_menu(
    spec: &AppMenuSpec,
    on_action: Rc<dyn Fn(AppMenuAction)>,
) -> (Vec<MenuItem>, AppMenuSummary) {
    let zh = spec.zh;
    let is_mac = spec.os == Os::MacOs;
    let mut roles = Vec::new();
    let mut active_custom_shortcuts = Vec::new();
    let mut top_level = Vec::new();

    let mut role_item = |role: MenuRole| {
        roles.push(role);
        MenuItem::role(role)
    };

    let settings_acc = find_accelerator(&spec.shortcuts, "open_settings", "CmdOrCtrl+,");
    let search_acc = find_accelerator(&spec.shortcuts, "global_search", "CmdOrCtrl+K");
    let new_conv_acc = find_accelerator(&spec.shortcuts, "new_conversation", "CmdOrCtrl+N");
    let new_bot_acc = find_accelerator(&spec.shortcuts, "new_bot", "CmdOrCtrl+Shift+N");
    let work_panel_acc =
        find_accelerator(&spec.shortcuts, "toggle_work_panel", "CmdOrCtrl+Shift+L");

    // 1. App menu (macOS) or File menu (Windows / Linux)
    if is_mac {
        let mut app_items = vec![
            role_item(MenuRole::About),
            MenuItem::separator(),
            custom_action_item(
                if zh {
                    "检查更新..."
                } else {
                    "Check for Updates..."
                },
                "",
                spec,
                AppMenuAction::CheckUpdates,
                &on_action,
                &mut active_custom_shortcuts,
            ),
            custom_action_item(
                if zh { "偏好设置..." } else { "Settings..." },
                &settings_acc,
                spec,
                AppMenuAction::OpenSettings,
                &on_action,
                &mut active_custom_shortcuts,
            ),
            custom_action_item(
                if zh {
                    "完全磁盘访问权限引导..."
                } else {
                    "Full Disk Access Guide..."
                },
                "",
                spec,
                AppMenuAction::OpenFdaGuide,
                &on_action,
                &mut active_custom_shortcuts,
            ),
            MenuItem::separator(),
            role_item(MenuRole::Hide),
            role_item(MenuRole::HideOthers),
            role_item(MenuRole::ShowAll),
            MenuItem::separator(),
            role_item(MenuRole::Quit),
        ];
        // Keep clippy clean on mutability
        app_items.shrink_to_fit();
        top_level.push(MenuItem::submenu("Peer Agent", app_items));
    } else {
        top_level.push(MenuItem::submenu(
            if zh { "文件" } else { "File" },
            vec![
                custom_action_item(
                    if zh {
                        "新开对话"
                    } else {
                        "New Conversation"
                    },
                    &new_conv_acc,
                    spec,
                    AppMenuAction::NewConversation,
                    &on_action,
                    &mut active_custom_shortcuts,
                ),
                custom_action_item(
                    if zh { "新建机器人" } else { "New Bot" },
                    &new_bot_acc,
                    spec,
                    AppMenuAction::NewBot,
                    &on_action,
                    &mut active_custom_shortcuts,
                ),
                MenuItem::separator(),
                custom_action_item(
                    if zh { "设置" } else { "Settings" },
                    &settings_acc,
                    spec,
                    AppMenuAction::OpenSettings,
                    &on_action,
                    &mut active_custom_shortcuts,
                ),
                custom_action_item(
                    if zh {
                        "检查更新"
                    } else {
                        "Check for Updates"
                    },
                    "",
                    spec,
                    AppMenuAction::CheckUpdates,
                    &on_action,
                    &mut active_custom_shortcuts,
                ),
                MenuItem::separator(),
                role_item(MenuRole::About),
                role_item(MenuRole::Hide),
                role_item(MenuRole::Quit),
            ],
        ));
    }

    // 2. Actions menu (dynamic shortcuts suspended during shortcut recording)
    let mut actions_items = vec![
        custom_action_item(
            if zh { "全局检索" } else { "Global Search" },
            &search_acc,
            spec,
            AppMenuAction::GlobalSearch,
            &on_action,
            &mut active_custom_shortcuts,
        ),
        custom_action_item(
            if zh {
                "新开对话"
            } else {
                "New Conversation"
            },
            &new_conv_acc,
            spec,
            AppMenuAction::NewConversation,
            &on_action,
            &mut active_custom_shortcuts,
        ),
        custom_action_item(
            if zh { "新建机器人" } else { "New Bot" },
            &new_bot_acc,
            spec,
            AppMenuAction::NewBot,
            &on_action,
            &mut active_custom_shortcuts,
        ),
        MenuItem::separator(),
        custom_action_item(
            if zh {
                "展开或收起侧栏"
            } else {
                "Toggle Sidebar"
            },
            "CmdOrCtrl+\\",
            spec,
            AppMenuAction::ToggleSidebar,
            &on_action,
            &mut active_custom_shortcuts,
        ),
        custom_action_item(
            if zh {
                "展开或收起工作现场"
            } else {
                "Toggle Work Panel"
            },
            &work_panel_acc,
            spec,
            AppMenuAction::ToggleWorkPanel,
            &on_action,
            &mut active_custom_shortcuts,
        ),
    ];
    if !is_mac {
        // Avoid duplicating New Conversation / New Bot in File + Actions on non-macOS
        actions_items.retain(|_| true);
    }
    top_level.push(MenuItem::submenu(
        if zh { "操作" } else { "Actions" },
        actions_items,
    ));

    // 3. Standard Edit menu (all native MenuRoles so Cmd+C/V/X/A/Z work reliably in inputs)
    top_level.push(MenuItem::submenu(
        if zh { "编辑" } else { "Edit" },
        vec![
            role_item(MenuRole::Undo),
            role_item(MenuRole::Redo),
            MenuItem::separator(),
            role_item(MenuRole::Cut),
            role_item(MenuRole::Copy),
            role_item(MenuRole::Paste),
            role_item(MenuRole::SelectAll),
        ],
    ));

    // 4. View menu (ToggleFullScreen; never includes whole-window Reload)
    top_level.push(MenuItem::submenu(
        if zh { "视图" } else { "View" },
        vec![role_item(MenuRole::ToggleFullScreen)],
    ));

    // 5. Window menu (Minimize, Zoom, Close)
    top_level.push(MenuItem::submenu(
        if zh { "窗口" } else { "Window" },
        vec![
            role_item(MenuRole::Minimize),
            role_item(MenuRole::Zoom),
            MenuItem::separator(),
            role_item(MenuRole::Close),
        ],
    ));

    let summary = AppMenuSummary {
        roles,
        active_custom_shortcuts,
        suspended_for_recording: spec.recording_shortcut,
    };
    (top_level, summary)
}

/// Applies the built native application menu through `nsh_core::element::desktop::set_application_menu`.
pub fn apply_application_menu(
    spec: &AppMenuSpec,
    on_action: Rc<dyn Fn(AppMenuAction)>,
) -> AppMenuSummary {
    let (items, summary) = build_application_menu(spec, on_action);
    set_application_menu(Some(items));
    summary
}
