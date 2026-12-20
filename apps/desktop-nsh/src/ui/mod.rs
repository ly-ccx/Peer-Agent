//! Pure-Rust NSH v0.10.1 Window Model v2 root & Frost v2 UI module tree.

#![forbid(unsafe_code)]

pub mod airspace;
pub mod canvas;
pub mod cat_avatar;
pub mod composer;
pub mod controls;
pub mod conversation;
pub mod group;
pub mod i18n;
pub mod icons;
pub mod mermaid;
pub mod roster;
pub mod roster_menu;
pub mod roster_peek;
pub mod shell;
pub mod showcase;
pub mod sidebar_tools;
pub mod theme;
pub mod work_panel;

use crate::{
    state::RuntimeBridge,
    ui::{
        canvas::CANVAS_CAPABILITIES_JSON,
        shell::{ShellProps, peer_shell},
        theme::{FrostTheme, TITLE_BAR_HEIGHT, TRAFFIC_LIGHTS_OFFSET_X, TRAFFIC_LIGHTS_OFFSET_Y},
    },
};
use nsh_core::{
    desktop::{
        Backdrop, QuitMode, TitleBarControls, TitleBarOptions, TitleBarStyle, WindowAttributes,
        WindowKind, set_quit_mode,
    },
    element::{Root, desktop::window},
    geometry::{Size, point, px, size},
    prelude::*,
};

/// Builds the Window Model v2 `TitleBarOptions` matching Electron
/// `apps/desktop/electron/main/native-window-chrome.mjs:11` (`height=48`, `controls_offset=(16, 18)`).
pub fn main_window_title_bar() -> TitleBarOptions {
    let mut opts = TitleBarOptions::default();
    opts.style = TitleBarStyle::Hidden;
    opts.height = Some(px(TITLE_BAR_HEIGHT));
    opts.controls_offset = Some(point(
        px(TRAFFIC_LIGHTS_OFFSET_X),
        px(TRAFFIC_LIGHTS_OFFSET_Y),
    ));
    opts.controls = TitleBarControls::System;
    opts
}

/// Builds the Window Model v2 `WindowAttributes` for the frameless Peer Agent main window.
pub fn main_window_attributes() -> WindowAttributes {
    let mut attrs = WindowAttributes::default();
    attrs.title_bar = Some(main_window_title_bar());
    attrs.backdrop = Some(Backdrop::Sidebar);
    attrs.min_size = Some(Some(size(px(960.0), px(640.0))));
    attrs
}

/// Constructs the root NSH [`Root`] with strict zero-network WebView capability policy.
pub fn root() -> Root {
    Root::of::<PeerApp>().capabilities_json(CANVAS_CAPABILITIES_JSON)
}

#[component]
pub fn PeerApp() -> impl IntoElement {
    set_quit_mode(QuitMode::Platform);
    let bridge = RuntimeBridge::global();

    if bridge.is_embedded_capture() {
        return peer_shell(ShellProps {
            initial_theme: FrostTheme::Paper,
            initial_snapshot: None,
            ..ShellProps::default()
        })
        .into_element();
    }

    let main_open = signal(true);
    let default_size: Size<Points> = size(px(1280.0), px(860.0));
    let attrs = main_window_attributes();

    window()
        .id("main")
        .kind(WindowKind::Normal)
        .title("Peer Agent")
        .default_size(default_size)
        .attributes(attrs)
        .open(main_open)
        .on_open_change(move |ev| {
            main_open.set(ev.open);
        })
        .content(move || {
            peer_shell(ShellProps {
                initial_theme: FrostTheme::Paper,
                initial_snapshot: None,
                ..ShellProps::default()
            })
        })
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{RuntimeSnapshot, ShellViewMode, apply_wave1_verification_fixture};
    use nsh_core::platform::Os;

    #[test]
    fn window_model_v2_title_bar_matches_electron_48pt_and_16x18_offset() {
        let tb = main_window_title_bar();
        assert_eq!(tb.style, TitleBarStyle::Hidden);
        assert_eq!(tb.height, Some(px(48.0)));
        assert_eq!(tb.controls_offset, Some(point(px(16.0), px(18.0))));
        assert_eq!(tb.controls, TitleBarControls::System);
    }

    #[test]
    fn headless_shell_renders_production_roster_selects_bots_toggles_work_panel_and_has_zero_wave0_copy()
     {
        #[component]
        fn TestShellRoot() -> impl IntoElement {
            let mut snap = RuntimeSnapshot {
                connected: true,
                generation: 2,
                server_version: "0.1.0-rc.55".to_owned(),
                daemon_pid: 9876,
                locale: "zh-CN".to_owned(),
                ready: true,
                ..RuntimeSnapshot::default()
            };
            apply_wave1_verification_fixture(&mut snap);
            peer_shell(ShellProps {
                initial_theme: FrostTheme::Paper,
                initial_snapshot: Some(snap),
                initial_view_mode: ShellViewMode::Main,
                initial_work_panel_open: true,
                subscribe_bridge: false,
                ..ShellProps::default()
            })
        }

        let root = nsh_testing::windowed_root::<TestShellRoot>();
        let mut config = nsh_engine::EngineConfig::new(root);
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(px(1280.0), px(860.0));

        let mut app = nsh_testing::Headless::start(config).expect("start Headless");
        app.first_render().expect("first render");
        app.set_viewport(Size::new(px(1280.0), px(860.0)))
            .expect("set desktop viewport");
        app.wait_for("工作现场").expect("work panel rendered");

        // Production Chinese labels and real Bots + Work Panel present.
        assert!(app.shows("任务书"), "matters heading rendered");
        assert!(app.shows("项目工作台"), "workbench heading rendered");
        assert!(app.shows("历史与归档"), "archive heading rendered");
        assert!(app.shows("群聊"), "group chats heading rendered");
        assert!(app.shows("设置"), "settings footer rendered");
        assert!(app.shows("Peer Core 架构师"), "project bot rendered");
        assert!(
            app.shows(&format!("v{}", env!("CARGO_PKG_VERSION"))),
            "sidebar version rendered"
        );

        // Zero Wave 0 debug shell strings may appear on production UI.
        for forbidden in [
            "NSH v0.10.1 Pure Rust",
            "Peer Core Wave 0 Shell",
            "ADR 166 Wave 0 Verification Surface",
            "Runtime Inspector",
        ] {
            assert!(
                !app.shows(forbidden),
                "Wave 0 debug label '{forbidden}' leaked into Wave 1 production UI"
            );
        }

        // Click another Bot row in WorkspaceRoster -> updates active Matter projection.
        app.press("Peer Core 架构师").expect("select codex bot");
        app.wait_for("根治非置顶 Bot 点击后幽灵 RosterPeek 遮挡")
            .expect("codex bot active matter rendered");

        // Toggle Work Panel closed via header close icon button, then reopen via header toggle.
        app.press("收起工作现场").expect("close work panel");
        assert!(!app.shows("项目工作台"), "work panel collapsed");

        app.press("工作现场").expect("reopen work panel");
        app.wait_for("项目工作台").expect("work panel reopened");

        // Click a subtask item beneath a Bot -> focuses Work Panel.
        app.press("根治 RosterPeek 选行闪现回归测试")
            .expect("press subtask row");
        assert!(app.shows("工作现场"), "work panel active on subtask click");
    }

    #[test]
    fn headless_showcase_renders_cats_icons_and_controls_across_all_three_desktop_oses() {
        #[component]
        fn ShowcaseRoot() -> impl IntoElement {
            peer_shell(ShellProps {
                initial_theme: FrostTheme::Obsidian,
                initial_snapshot: Some(RuntimeSnapshot::default()),
                initial_view_mode: ShellViewMode::Showcase,
                initial_work_panel_open: false,
                subscribe_bridge: false,
                ..ShellProps::default()
            })
        }

        for os in [Os::MacOs, Os::Windows, Os::Linux] {
            let root = nsh_testing::windowed_root::<ShowcaseRoot>();
            let mut config = nsh_engine::EngineConfig::new(root);
            config.environment.os = os;
            config.viewport = Size::new(px(1280.0), px(860.0));
            let mut app = nsh_testing::Headless::start(config).expect("start Headless");
            app.first_render().expect("first render");
            app.wait_for("Peer Core · 留白")
                .unwrap_or_else(|e| panic!("showcase must render on {os:?}: {e}"));
            assert!(app.shows("Codex"), "Codex badge tile rendered on {os:?}");
            assert!(
                app.shows("Claude Code"),
                "Claude Code badge tile rendered on {os:?}"
            );
            assert!(app.shows("确认执行"), "primary button rendered on {os:?}");
        }
    }

    #[test]
    fn headless_window_model_v2_root_mounts_on_macos_windows_and_linux() {
        for os in [Os::MacOs, Os::Windows, Os::Linux] {
            let mut config = nsh_engine::EngineConfig::new(root());
            config.environment.os = os;
            config.viewport = Size::new(px(1280.0), px(860.0));
            let mut app = nsh_testing::Headless::start(config).expect("start Headless");
            app.first_render().expect("first render");
            app.wait_for("设置")
                .unwrap_or_else(|e| panic!("Window Model v2 root must render on {os:?}: {e}"));
            let win_state = app
                .window_state("main")
                .expect("window_state query")
                .expect("main window must be open");
            assert_eq!(
                win_state.content_bounds.size,
                Size::new(px(1280.0), px(860.0)),
                "Window Model v2 main window default_size must match 1280x860 on {os:?}"
            );
        }
    }
}
