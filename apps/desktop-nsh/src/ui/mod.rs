//! Pure-Rust NSH v0.10.1 Window Model v2 root & Frost v2 UI module tree.

#![forbid(unsafe_code)]

mod action_feedback;
pub mod airspace;
pub(crate) mod ambient;
pub(crate) mod appearance;
pub mod automations;
pub mod bot_settings;
pub mod canvas;
pub mod capabilities;
pub mod cat_avatar;
mod checkout;
pub(crate) mod columns;
pub mod composer;
pub mod controls;
pub mod conversation;
mod drafts;
pub mod fda_guide;
mod first_read;
pub(crate) mod frost_scrollbar;
pub mod group;
pub mod i18n;
pub mod icons;
#[cfg(test)]
mod interaction_gates;
pub mod matter;
pub mod mermaid;
pub mod modals;
pub mod motion;
pub mod native_menu;
mod navigation;
pub mod onboarding;
pub mod qr;
#[cfg(test)]
pub(crate) mod queue_fixture;
pub mod resource_window;
pub mod roster;
pub mod roster_menu;
pub mod roster_peek;
pub(crate) mod runtime_fields;
pub mod settings;
pub mod shared;
pub mod shell;
pub mod shell_wave4;
pub mod showcase;
pub mod sidebar_tools;
mod startup;
pub mod surface_effects;
pub mod theme;
pub mod tray;
pub mod work_panel;
pub mod workbench;

use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use crate::{
    platform::{
        deeplink::parse_peer_deep_link,
        dock::DockIconController,
        hotkeys::EmergencyStopHotkeyController,
        menu::{AppMenuAction, AppMenuSpec, apply_application_menu},
        notifications::{NotificationCenter, NotificationTarget},
        permissions::{PermissionState, probe_current_os_permissions},
    },
    rpc::{SettingsSection, WorkbenchWorkspaceState},
    state::{AppCommand, RightPanelRoute, RuntimeBridge, RuntimeSnapshot},
    ui::{
        airspace::OverlayAirspaceCoordinator,
        canvas::CANVAS_CAPABILITIES_JSON,
        fda_guide::{FdaGuideAction, fda_guide_popup_window},
        i18n::Locale,
        resource_window::{
            ResourceWindowCallbacks, ResourceWindowTab, native_resource_window_surface,
            resource_window_attributes,
        },
        shell::{ShellProps, build_workbench_callbacks, peer_shell},
        theme::{FrostTheme, TITLE_BAR_HEIGHT, TRAFFIC_LIGHTS_OFFSET_X, TRAFFIC_LIGHTS_OFFSET_Y},
        tray::{
            TRAY_POPOVER_UNLOAD_DELAY_MS, TRAY_POPOVER_WIDTH, TRAY_WORKING_FRAME_MS, TrayAction,
            TrayController, TrayIconMode, TrayPopoverLifecycle, project_tray_snapshot,
            resolve_tray_popover_bounds, tray_popover_window,
        },
        workbench::{DiffDisplayMode, DocumentViewMode, WorkbenchTabId},
    },
};
use nsh_core::{
    desktop::{
        QuitMode, TitleBarControls, TitleBarOptions, TitleBarStyle, WindowAttributes, WindowKind,
        set_quit_mode,
    },
    element::{
        Root, Spawned,
        desktop::{main_window, on_app_quit, on_reopen, quit, window},
        next_notification_press, next_second_instance, next_url_scheme_open,
    },
    geometry::{Bounds, Point, Points, Size, point, px, size},
    prelude::*,
};

/// Reopens, unminimizes, and focuses the main Peer Agent window (`longbridge/nsh#6571`).
#[cfg(feature = "local-selftest")]
pub(crate) const MAIN_TITLE: &str = "Peer R46 自测";
#[cfg(all(feature = "local-daily", not(feature = "local-selftest")))]
pub(crate) const MAIN_TITLE: &str = "Peer R46 真实数据";
#[cfg(not(any(feature = "local-selftest", feature = "local-daily")))]
pub(crate) const MAIN_TITLE: &str = "Peer Agent";

/// Ensures clicking the macOS Dock icon, Tray menu, notification, or deep-link restores
/// an already-open minimized or background window instead of being a reactive no-op.
fn focus_main_window(main_open: Signal<bool>) {
    main_open.set(true);
    let main = main_window();
    if main.state().is_some_and(|s| s.minimized) {
        main.restore();
    }
    main.show();
    main.focus();
}

/// Builds the Window Model v2 `TitleBarOptions` (`height=48`, optically equidistant
/// `controls_offset=(17, 17)` per `longbridge/nsh#6571`).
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
    attrs.backdrop = Some(crate::ui::surface_effects::backdrop(false));
    #[cfg(target_os = "macos")]
    {
        attrs.transparent = Some(attrs.backdrop != Some(nsh_core::desktop::Backdrop::None));
    }
    attrs.min_size = Some(Some(size(px(960.0), px(640.0))));
    attrs
}

fn refresh_permissions(bridge: Arc<RuntimeBridge>) {
    let _task = spawn(async move {
        use nsh_core::notifications::NotificationPermission;
        let status = match notification_permission().await {
            NotificationPermission::Granted => PermissionState::Granted,
            NotificationPermission::Denied => PermissionState::Blocked,
            NotificationPermission::Default => PermissionState::Unknown,
            NotificationPermission::Unavailable => PermissionState::Unsupported,
        };
        bridge.update_snapshot(|s| s.os_permissions.notifications_state = status);
        bridge.send_worker_command(AppCommand::RefreshOsPermissions);
    });
}

/// Constructs the root NSH [`Root`] with strict zero-network WebView capability policy
/// and registered `peer://` URL scheme for deep links & OAuth callbacks.
pub fn root() -> Root {
    let root = Root::of::<PeerApp>().capabilities_json(CANVAS_CAPABILITIES_JSON);
    #[cfg(not(any(feature = "local-acceptance", feature = "local-daily")))]
    let root = root.url_schemes(["peer"]);
    root
}

fn dispatch_tray_action(
    action: TrayAction,
    main_open: Signal<bool>,
    tray_visible: Signal<bool>,
    popover_lifecycle: &TrayPopoverLifecycle,
    bridge: &Arc<RuntimeBridge>,
    on_hide: &Rc<dyn Fn()>,
) {
    match action {
        TrayAction::OpenMain => {
            on_hide();
            focus_main_window(main_open);
        }
        TrayAction::OpenBot {
            workspace_id,
            matter_id,
        } => {
            on_hide();
            focus_main_window(main_open);
            bridge.send_ui_command(AppCommand::SelectWorkspace(workspace_id.clone()));
            if let Some(mid) = matter_id {
                bridge.send_ui_command(AppCommand::SetRightPanelRoute(
                    RightPanelRoute::MatterDetail(mid),
                ));
            }
            bridge.send_worker_command(AppCommand::RequestProjection(workspace_id.clone()));
            bridge.send_worker_command(AppCommand::RequestConversation {
                workspace_id,
                before: None,
            });
        }
        TrayAction::OpenSettings => {
            on_hide();
            focus_main_window(main_open);
            bridge.send_ui_command(AppCommand::OpenSettingsSection(SettingsSection::General));
            bridge.send_worker_command(AppCommand::HydrateWave4Domains);
        }
        TrayAction::OpenUpdates => {
            on_hide();
            focus_main_window(main_open);
            bridge.send_ui_command(AppCommand::OpenSettingsSection(SettingsSection::Updates));
            bridge.send_worker_command(AppCommand::HydrateWave4Domains);
        }
        TrayAction::CheckUpdates => {
            on_hide();
            bridge.send_worker_command(AppCommand::CheckForUpdates);
        }
        TrayAction::OpenUsage => {
            on_hide();
            focus_main_window(main_open);
            bridge.send_ui_command(AppCommand::SetUsageModalOpen(true));
        }
        TrayAction::OpenAutomations => {
            on_hide();
            focus_main_window(main_open);
            bridge.send_ui_command(AppCommand::SetAutomationsOpen(true));
        }
        TrayAction::ToggleAutomations(paused) => {
            bridge.send_worker_command(AppCommand::ToggleAllAutomations(paused));
        }
        TrayAction::NewConversation => {
            on_hide();
            focus_main_window(main_open);
            bridge.send_ui_command(AppCommand::StartCurrentConversation);
        }
        TrayAction::Dismiss => {
            on_hide();
            tray_visible.set(false);
        }
        TrayAction::Quit => {
            popover_lifecycle.destroy();
            tray_visible.set(false);
            quit();
        }
    }
}

/// Renders the main Window Model v2 host plus every open independent `NativeResourceWindow`,
/// native System Tray + lazy 60s-reclaimed `WindowKind::Popup` popover, native App Menu,
/// global Computer Use emergency stop hotkey, dynamic macOS Dock icon + badge, OS notifications,
/// `peer://` deep-link / second-instance router, and on-demand FDA guide popup.
pub fn multi_window_app_view(
    bridge: Arc<RuntimeBridge>,
    snapshot_sig: Signal<RuntimeSnapshot>,
    shared_theme: Signal<FrostTheme>,
    main_open: Signal<bool>,
    subscribe_bridge: bool,
) -> impl IntoElement {
    set_quit_mode(QuitMode::Platform);
    on_reopen(move || {
        focus_main_window(main_open);
    });

    let recording_shortcut = signal(false);
    let tray_mounted = signal(false);
    let tray_visible = signal(false);
    let tray_anchor = signal(Option::<Point<Points>>::None);
    let tray_snapshot_sig = signal(project_tray_snapshot(&snapshot_sig.get_untracked()));
    let tray_mode_sig = signal(TrayIconMode::Idle);
    let fda_popup_open = signal(false);
    let os_perms_sig = signal(snapshot_sig.get_untracked().os_permissions.clone());
    let zh_sig = signal(Locale::from_code(&snapshot_sig.get_untracked().locale).is_zh());

    let tray_ctrl = TrayController::default();
    let popover_lifecycle = TrayPopoverLifecycle::default();
    let hotkey_ctrl = EmergencyStopHotkeyController::new();
    let dock_ctrl = Rc::new(RefCell::new(DockIconController::new()));
    let notif_center = Rc::new(RefCell::new(NotificationCenter::new()));
    let tray_anim_task: Rc<RefCell<Option<Spawned<()>>>> = Rc::new(RefCell::new(None));
    let popover_unload_task: Rc<RefCell<Option<Spawned<()>>>> = Rc::new(RefCell::new(None));

    let embedded_capture = bridge.is_embedded_capture();

    // Passive startup permission probe (read-only fs::read_dir — zero OS modal prompts!).
    if subscribe_bridge && !embedded_capture && !cfg!(feature = "local-acceptance") {
        refresh_permissions(bridge.clone());
        let initial_zh = zh_sig.get_untracked();
        let initial_perms = probe_current_os_permissions(PermissionState::Unknown, initial_zh);
        os_perms_sig.set(initial_perms.clone());
        bridge.update_snapshot(|s| {
            s.os_permissions = initial_perms;
        });
    }

    // Shared hide-and-schedule-60s-unmount closure for the lazy tray popover.
    let hide_popover: Rc<dyn Fn()> = {
        let lifecycle = popover_lifecycle.clone();
        let unload_slot = Rc::clone(&popover_unload_task);
        Rc::new(move || {
            tray_visible.set(false);
            if let Some(prev) = unload_slot.borrow_mut().take() {
                prev.cancel();
            }
            if let Some(expected_gen) = lifecycle.hide() {
                let lc = lifecycle.clone();
                let slot_ref = Rc::clone(&unload_slot);
                let task = set_timeout(
                    Duration::from_millis(TRAY_POPOVER_UNLOAD_DELAY_MS),
                    move || {
                        let _ = slot_ref.borrow_mut().take();
                        if lc.complete_unload_if_current(expected_gen) {
                            let _ = tray_mounted.try_set(false);
                        }
                    },
                );
                *unload_slot.borrow_mut() = Some(task);
            }
        })
    };

    let tray_action_handler: Rc<dyn Fn(TrayAction)> = {
        let b = bridge.clone();
        let lc = popover_lifecycle.clone();
        let hide_cb = Rc::clone(&hide_popover);
        Rc::new(move |act: TrayAction| {
            dispatch_tray_action(act, main_open, tray_visible, &lc, &b, &hide_cb);
        })
    };

    let tray_click_handler: Rc<dyn Fn(Option<Bounds<Points>>)> = {
        let lc = popover_lifecycle.clone();
        let unload_slot = Rc::clone(&popover_unload_task);
        let hide_cb = Rc::clone(&hide_popover);
        Rc::new(move |bounds: Option<Bounds<Points>>| {
            if lc.is_visible() {
                hide_cb();
            } else {
                if let Some(prev) = unload_slot.borrow_mut().take() {
                    prev.cancel();
                }
                let fallback_area =
                    Bounds::new(point(px(0.0), px(28.0)), size(px(1440.0), px(872.0)));
                let placed = resolve_tray_popover_bounds(
                    bounds,
                    fallback_area,
                    TRAY_POPOVER_WIDTH,
                    tray::popover::tray_height(&tray_snapshot_sig.get_untracked()),
                );
                tray_anchor.set(Some(placed.origin));
                lc.open(bounds);
                tray_mounted.set(true);
                tray_visible.set(true);
            }
        })
    };

    // 1. Reactive System Tray synchronization (strictly 0 timers in Idle / NeedsYou / reduce_motion).
    if subscribe_bridge && !embedded_capture && !cfg!(feature = "local-acceptance") {
        let ctrl = tray_ctrl.clone();
        let anim_slot = Rc::clone(&tray_anim_task);
        let click_cb = Rc::clone(&tray_click_handler);
        let action_cb = Rc::clone(&tray_action_handler);
        effect(move || {
            let snap = snapshot_sig.get();
            let rm = reduce_motion();
            let _wakes = wake_count();
            let projected = project_tray_snapshot(&snap);
            tray_snapshot_sig.set(projected.clone());
            zh_sig.set(projected.is_zh());
            os_perms_sig.set(snap.os_permissions.clone());

            let (mode, should_spawn) = ctrl.apply_activity(
                projected.needs_you_count,
                projected.working_count,
                rm,
                false,
            );
            tray_mode_sig.set(mode);

            if mode != TrayIconMode::Working {
                if let Some(prev) = anim_slot.borrow_mut().take() {
                    prev.cancel();
                }
            } else if should_spawn {
                if let Some(prev) = anim_slot.borrow_mut().take() {
                    prev.cancel();
                }
                let expected_gen = ctrl.current_generation();
                let ctrl_tick = ctrl.clone();
                let click_tick = Rc::clone(&click_cb);
                let action_tick = Rc::clone(&action_cb);
                let task = set_interval(Duration::from_millis(TRAY_WORKING_FRAME_MS), move || {
                    if ctrl_tick
                        .advance_frame_for_generation(expected_gen)
                        .is_some()
                    {
                        let cur_snap = tray_snapshot_sig.get_untracked();
                        ctrl_tick.push_to_nsh_tray(
                            &cur_snap,
                            Rc::clone(&click_tick),
                            Rc::clone(&action_tick),
                        );
                    }
                });
                *anim_slot.borrow_mut() = Some(task);
            }

            ctrl.push_to_nsh_tray(&projected, Rc::clone(&click_cb), Rc::clone(&action_cb));
        });

        // 2. Reactive Native Application Menu (automatically suspends custom accelerators
        //    while Wave 4 Settings -> Shortcuts is recording).
        let menu_bridge = bridge.clone();
        effect(move || {
            let snap = snapshot_sig.get();
            let is_recording = recording_shortcut.get();
            let zh = Locale::from_code(&snap.locale).is_zh();
            let spec = AppMenuSpec {
                os: os(),
                zh,
                recording_shortcut: is_recording,
                shortcuts: snap.settings_state.shortcuts.clone(),
            };
            let b = menu_bridge.clone();
            let _summary = apply_application_menu(
                &spec,
                Rc::new(move |act: AppMenuAction| match act {
                    AppMenuAction::OpenSettings => {
                        main_open.set(true);
                        b.send_ui_command(AppCommand::OpenSettingsSection(
                            SettingsSection::General,
                        ));
                    }
                    AppMenuAction::CheckUpdates => {
                        main_open.set(true);
                        b.send_ui_command(AppCommand::OpenSettingsSection(
                            SettingsSection::Updates,
                        ));
                        b.send_worker_command(AppCommand::CheckForUpdates);
                    }
                    AppMenuAction::GlobalSearch => {
                        main_open.set(true);
                        b.send_ui_command(AppCommand::SetSearchModalOpen(true));
                    }
                    AppMenuAction::NewConversation => {
                        main_open.set(true);
                        b.send_ui_command(AppCommand::StartCurrentConversation);
                    }
                    AppMenuAction::NewBot => {
                        main_open.set(true);
                        b.send_ui_command(AppCommand::SetOnboardingModalOpen(true));
                    }
                    AppMenuAction::ToggleSidebar => {
                        main_open.set(true);
                        b.send_ui_command(AppCommand::ToggleSidebar);
                    }
                    AppMenuAction::ToggleWorkPanel => {
                        main_open.set(true);
                        b.send_ui_command(AppCommand::ToggleWorkPanel);
                    }
                    AppMenuAction::OpenFdaGuide => {
                        fda_popup_open.set(true);
                    }
                }),
            );
        });

        // 3. Global Computer Use Emergency Stop Hotkey (Carbon RegisterEventHotKey on macOS:
        //    zero Accessibility prompt; active only while Computer Use or controlled tasks run).
        let hk = hotkey_ctrl.clone();
        let hk_bridge = bridge.clone();
        let desired = Rc::new(RefCell::new(None::<String>));
        effect(move || {
            let snap = snapshot_sig.get();
            let next = snap
                .security_state
                .computer_use_enabled
                .then(|| snap.security_state.emergency_stop_hotkey.clone());
            if *desired.borrow() == next {
                return;
            }
            *desired.borrow_mut() = next.clone();
            let Some(key) = next else {
                hk.unregister(true);
                hk_bridge.update_snapshot(|s| s.security_state.active_hotkey = None);
                return;
            };
            let Ok(accel) = crate::platform::hotkeys::normalize_nsh_accelerator(
                &key,
                os() == nsh_core::platform::Os::MacOs,
            ) else {
                return;
            };
            if hk.registered_accelerator().as_ref() == Some(&accel) {
                return;
            }
            let b = hk_bridge.clone();
            let answer = nsh_core::element::desktop::register_global_shortcut(&accel, move || {
                b.send_worker_command(AppCommand::TriggerComputerUseEmergencyStop)
            });
            let hk = hk.clone();
            let bridge = hk_bridge.clone();
            let wanted = desired.clone();
            let _registration = spawn(async move {
                let accepted = answer.await;
                if wanted.borrow().as_ref() != Some(&key) {
                    if accepted {
                        nsh_core::element::desktop::unregister_global_shortcut(&accel);
                    }
                    return;
                }
                if accepted {
                    hk.unregister(true);
                    hk.confirm_registration(accel);
                }
                bridge.update_snapshot(|s|{
              if s.security_state.emergency_stop_hotkey==key{
              s.security_state.active_hotkey=hk.registered_accelerator();
              if !accepted{s.command_error=Some("急停快捷键不可用，请更换组合 / Shortcut unavailable. Choose another combination.".into());}
              }
            });
            });
        });

        // 4. macOS dynamic light/dark Dock icon + cross-platform unread `needs_you` badge.
        let dock_ref = Rc::clone(&dock_ctrl);
        effect(move || {
            let snap = snapshot_sig.get();
            let is_dark = shared_theme.get().is_dark();
            let needs_you: u32 = snap
                .bots
                .iter()
                .filter(|b| b.profile.status.as_deref() != Some("archived"))
                .map(|b| b.state.needs_you)
                .sum();
            let mut dock = dock_ref.borrow_mut();
            dock.sync_after_settings(is_dark, snap.ready, false);
            dock.sync_badge(needs_you, false);
        });

        // 5. `peer://` URL scheme listener (deep links + OAuth callback).
        let dl_bridge = bridge.clone();
        let _dl_task = spawn(async move {
            loop {
                let raw_url = next_url_scheme_open().await;
                if parse_peer_deep_link(&raw_url).is_ok() {
                    let _ = main_open.try_set(true);
                    dl_bridge.send_ui_command(AppCommand::HandleDeepLink(raw_url));
                }
            }
        });

        // 6. Single-instance secondary launch listener (Windows / Linux).
        let si_bridge = bridge.clone();
        let _si_task = spawn(async move {
            loop {
                let launch = next_second_instance().await;
                let _ = main_open.try_set(true);
                if let Some(raw_url) = launch
                    .args
                    .iter()
                    .find(|arg| arg.trim().to_ascii_lowercase().starts_with("peer://"))
                    && parse_peer_deep_link(raw_url).is_ok()
                {
                    si_bridge.send_ui_command(AppCommand::HandleDeepLink(raw_url.clone()));
                }
            }
        });

        // 7. System notification click-through router (focuses main window & target entity).
        let np_bridge = bridge.clone();
        let np_center = Rc::clone(&notif_center);
        let press_bridge = bridge.clone();
        let _np_task = spawn(async move {
            loop {
                press_bridge.send_ui_command(AppCommand::HandleNotificationClick(
                    next_notification_press().await.id,
                ));
            }
        });
        let native_click = tray_click_handler.clone();
        let native_tray = tray_action_handler.clone();
        let wake = np_bridge.ui_wake();
        let _native = spawn(async move {
            loop {
                let notified = wake.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                for cmd in np_bridge.drain_native_commands() {
                    let notif_id = match cmd {
                        AppCommand::SetTrayPopoverOpen(open) => {
                            if tray_visible.get_untracked() != open {
                                native_click(None);
                            }
                            continue;
                        }
                        AppCommand::QuitApplication => {
                            native_tray(TrayAction::Quit);
                            return;
                        }
                        AppCommand::HandleNotificationClick(id) => id,
                        _ => continue,
                    };
                    let _ = main_open.try_set(true);
                    let target = np_center.borrow().resolve_click(&notif_id);
                    if let Some(dest) = target {
                        match dest {
                            NotificationTarget::Bot {
                                workspace_id,
                                matter_id,
                            } => {
                                np_bridge.send_ui_command(AppCommand::SelectWorkspace(
                                    workspace_id.clone(),
                                ));
                                if let Some(mid) = matter_id {
                                    np_bridge.send_ui_command(AppCommand::SetRightPanelRoute(
                                        RightPanelRoute::MatterDetail(mid),
                                    ));
                                }
                                np_bridge.send_worker_command(AppCommand::RequestProjection(
                                    workspace_id,
                                ));
                            }
                            NotificationTarget::Group { group_id } => {
                                np_bridge.send_ui_command(AppCommand::SelectGroup(group_id));
                            }
                            NotificationTarget::Matter {
                                matter_id,
                                workspace_id,
                            } => {
                                if let Some(ws) = workspace_id {
                                    np_bridge.send_ui_command(AppCommand::SelectWorkspace(ws));
                                }
                                np_bridge.send_ui_command(AppCommand::SetRightPanelRoute(
                                    RightPanelRoute::MatterDetail(matter_id),
                                ));
                            }
                            NotificationTarget::Settings(sec) => {
                                np_bridge.send_ui_command(AppCommand::OpenSettingsSection(sec));
                            }
                            NotificationTarget::MainWindow => {}
                        }
                    }
                }
                notified.await;
            }
        });

        // 8. Clean teardown on app quit: destroy timers, unregister hotkeys, clear tray.
        let quit_tray = tray_ctrl;
        let quit_popover = popover_lifecycle;
        let quit_hotkey = hotkey_ctrl;
        let quit_anim = Rc::clone(&tray_anim_task);
        let quit_unload = Rc::clone(&popover_unload_task);
        on_app_quit(move || {
            if let Some(t) = quit_anim.borrow_mut().take() {
                t.cancel();
            }
            if let Some(t) = quit_unload.borrow_mut().take() {
                t.cancel();
            }
            quit_popover.destroy();
            quit_tray.clear_nsh_tray();
            quit_hotkey.unregister_all(true);
            async move {}
        });
    }

    let default_size: Size<Points> = size(px(1280.0), px(860.0));
    let resource_default_size: Size<Points> = size(px(1120.0), px(760.0));

    let main_initial_snapshot = if subscribe_bridge {
        None
    } else {
        Some(snapshot_sig.get_untracked())
    };
    let guide = fda_guide::Guide::new(fda_popup_open, embedded_capture);
    let shared_guide = guide.clone();
    let main_win = window()
        .id("main")
        .kind(WindowKind::Normal)
        .title(MAIN_TITLE)
        .default_size(default_size)
        .attributes(main_window_attributes)
        .open(main_open)
        .on_open_change(move |ev| {
            main_open.set(ev.open);
        })
        .content(move || {
            provide_context(shared_guide.clone());
            peer_shell(ShellProps {
                initial_theme: shared_theme.get_untracked(),
                shared_theme: Some(shared_theme),
                shared_recording_shortcut: Some(recording_shortcut),
                initial_snapshot: main_initial_snapshot.clone(),
                subscribe_bridge,
                ..ShellProps::default()
            })
        });

    let rw_bridge = bridge.clone();
    let resource_windows_layer = dynamic(move || {
        let snap = snapshot_sig.get();
        let locale = Locale::from_code(&snap.locale);
        let mut container = view();
        for inst in snap.resource_windows.windows.iter().filter(|w| w.open) {
            let win_id = inst.window_id.clone();
            let win_title = inst.title.clone();
            let ws_id = inst.workspace_id.clone();
            let inst_cloned = inst.clone();
            let ws_state = snap
                .workbench_workspaces
                .get(&ws_id)
                .cloned()
                .unwrap_or_else(|| WorkbenchWorkspaceState {
                    workspace_root: ws_id.clone(),
                    ..WorkbenchWorkspaceState::default()
                });
            let b_close = rw_bridge.clone();
            let wid_close = win_id.clone();
            let b_content = rw_bridge.clone();
            let wid_content = win_id.clone();

            container = container.child(
                window()
                    .id(win_id)
                    .kind(WindowKind::Normal)
                    .title(win_title)
                    .default_size(resource_default_size)
                    .attributes(resource_window_attributes)
                    .open(true)
                    .on_open_change(move |ev| {
                        if !ev.open {
                            snapshot_sig.update(|s| {
                                s.resource_windows.close_window(&wid_close);
                            });
                            b_close.send_worker_command(AppCommand::CloseResourceWindow(
                                wid_close.clone(),
                            ));
                        }
                    })
                    .content(move || {
                        let airspace = OverlayAirspaceCoordinator::new();
                        if let Some(mid) = inst_cloned
                            .active_tab()
                            .and_then(|tab| tab.matter_id.clone())
                        {
                            let route = signal(crate::state::RightPanelRoute::MatterDetail(mid));
                            let open = signal(true);
                            let close_bridge = b_content.clone();
                            let close_id = wid_content.clone();
                            effect(move || {
                                if !open.get() {
                                    close_bridge.send_worker_command(
                                        AppCommand::CloseResourceWindow(close_id.clone()),
                                    )
                                }
                            });
                            let work_expansion = work_panel::WorkPanelExpansion::new(false);
                            provide_context(work_panel::PanelWidth(signal(true)));
                            provide_context(airspace);
                            let b = b_content.clone();
                            let ws = ws_id.clone();
                            return view().flex_1().pt(px(TITLE_BAR_HEIGHT)).child(dynamic(
                                move || {
                                    let snap = snapshot_sig.get();
                                    shell::right_panel_host(
                                        shared_theme,
                                        locale,
                                        &snap,
                                        &ws,
                                        "",
                                        snap.projections.get(&ws).cloned(),
                                        snapshot_sig,
                                        route,
                                        signal(None),
                                        signal(WorkbenchTabId::Files),
                                        signal(DocumentViewMode::Preview),
                                        signal(DiffDisplayMode::from(
                                            snap.settings_state.diff_style,
                                        )),
                                        signal(None),
                                        work_expansion,
                                        open,
                                        signal(false),
                                        signal(false),
                                        airspace,
                                        b.clone(),
                                    )
                                },
                            ));
                        }
                        let wid_a = wid_content.clone();
                        let wid_c = wid_content.clone();
                        let wid_n = wid_content.clone();
                        let wid_b = wid_content.clone();
                        let wid_f = wid_content.clone();
                        let b_a = b_content.clone();
                        let b_c = b_content.clone();
                        let b_n = b_content.clone();
                        let b_b = b_content.clone();
                        let b_f = b_content.clone();
                        let b_t = b_content.clone();
                        let wb_cbs = build_workbench_callbacks(
                            b_content.clone(),
                            ws_id.clone(),
                            Some(snapshot_sig),
                        );

                        native_resource_window_surface(
                            shared_theme,
                            locale,
                            &inst_cloned,
                            &ws_state,
                            DocumentViewMode::Diff,
                            snapshot_sig.with_untracked(|s| {
                                DiffDisplayMode::from(s.settings_state.diff_style)
                            }),
                            None,
                            airspace,
                            ResourceWindowCallbacks {
                                on_activate_tab: Rc::new(move |tab_id: String| {
                                    snapshot_sig.update(|s| {
                                        s.resource_windows.activate_tab(&wid_a, &tab_id);
                                    });
                                    b_a.send_worker_command(
                                        AppCommand::ActivateResourceWindowTab {
                                            window_id: wid_a.clone(),
                                            tab_id,
                                        },
                                    );
                                }),
                                on_close_tab: Rc::new(move |tab_id: String| {
                                    snapshot_sig.update(|s| {
                                        s.resource_windows.close_tab(&wid_c, &tab_id);
                                    });
                                    b_c.send_worker_command(AppCommand::CloseResourceWindowTab {
                                        window_id: wid_c.clone(),
                                        tab_id,
                                    });
                                }),
                                on_new_tab: Rc::new(move || {
                                    let tab = ResourceWindowTab {
                                        id: super::ui::shell::next_op_id("tab"),
                                        title: "工作区文件".to_owned(),
                                        kind: WorkbenchTabId::Files,
                                        file_path: None,
                                        matter_id: None,
                                    };
                                    snapshot_sig.update(|s| {
                                        s.resource_windows.add_tab(&wid_n, tab.clone());
                                    });
                                    b_n.send_worker_command(AppCommand::AddResourceWindowTab {
                                        window_id: wid_n.clone(),
                                        tab,
                                    });
                                }),
                                on_back: Rc::new(move || {
                                    snapshot_sig.update(|s| {
                                        s.resource_windows.go_back(&wid_b);
                                    });
                                    b_b.send_worker_command(
                                        AppCommand::NavigateResourceWindowBack(wid_b.clone()),
                                    );
                                }),
                                on_forward: Rc::new(move || {
                                    snapshot_sig.update(|s| {
                                        s.resource_windows.go_forward(&wid_f);
                                    });
                                    b_f.send_worker_command(
                                        AppCommand::NavigateResourceWindowForward(wid_f.clone()),
                                    );
                                }),
                                on_toggle_theme: Rc::new(move || {
                                    b_t.send_ui_command(AppCommand::ToggleTheme);
                                }),
                                workbench: wb_cbs,
                            },
                        )
                    }),
            );
        }
        container
    });

    // Lazy `WindowKind::Popup` tray popover (never mounted until first click; reclaimed after 60s hidden).
    let tray_popover_layer = tray_popover_window(
        shared_theme,
        tray_snapshot_sig,
        tray_mode_sig,
        tray_mounted,
        tray_visible,
        tray_anchor,
        hide_popover,
        tray_action_handler,
    );

    // Optional on-demand macOS FDA drag-guide popup window.
    let fda_bridge = bridge;
    let fda_popup_layer = fda_guide_popup_window(
        guide.clone(),
        fda_popup_open,
        shared_theme,
        os_perms_sig,
        zh_sig,
        Rc::new(move |act: FdaGuideAction| guide.dispatch(&fda_bridge, act)),
    );

    view()
        .child(main_win)
        .child(resource_windows_layer)
        .child(tray_popover_layer)
        .child(fda_popup_layer)
}

#[component]
pub fn PeerApp() -> impl IntoElement {
    let bridge = RuntimeBridge::global();

    if bridge.is_embedded_capture() {
        let shell = peer_shell(ShellProps {
            initial_theme: FrostTheme::Paper,
            initial_snapshot: None,
            ..ShellProps::default()
        });
        // A controlled opaque backing lets reviewers inspect glass against
        // the brightest desktop without relying on a PNG viewer's alpha mode.
        // Default capture (including the transmission probes) remains RGBA.
        if std::env::var("PEER_NSH_CAPTURE_BACKDROP").as_deref() == Ok("white") {
            return view()
                .flex_1()
                .flex_col()
                .bg(nsh_core::color::white())
                .child(shell)
                .into_element();
        }
        return shell.into_element();
    }

    let main_open = signal(true);
    let shared_theme = signal(FrostTheme::Paper);
    let snapshot_sig = signal(bridge.window_snapshot());

    // Event-driven listener keeping open NativeResourceWindows & Tray/Dock/Hotkey state in sync
    // with RuntimeBridge without any polling timers.
    let sub_bridge = bridge.clone();
    let wake = sub_bridge.ui_wake();
    let alive = Arc::new(AtomicBool::new(true));
    let alive_cleanup = Arc::clone(&alive);
    let wake_cleanup = Arc::clone(&wake);
    cleanup(move || {
        alive_cleanup.store(false, Ordering::SeqCst);
        wake_cleanup.notify_waiters();
    });
    let _task = spawn(async move {
        loop {
            let notified = wake.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if !alive.load(Ordering::SeqCst) {
                return;
            }
            let latest = sub_bridge.window_snapshot();
            if snapshot_sig.with_untracked(|s| s != &latest) && !snapshot_sig.try_set(latest) {
                return;
            }
            notified.await;
        }
    });

    multi_window_app_view(bridge, snapshot_sig, shared_theme, main_open, true).into_element()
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
        assert_eq!(tb.controls_offset, Some(point(px(17.0), px(17.0))));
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

        for (row, action) in [
            ("Peer Core 架构师", "机器人设置…"),
            ("视觉走查小组", "编辑群聊与成员…"),
        ] {
            app.right_click(row).expect("secondary click");
            for _ in 0..100 {
                if app.menu().is_some() {
                    break;
                }
                app.wait(std::time::Duration::from_millis(16)).unwrap();
            }
            let entries = app.menu().expect("system roster menu");
            assert!(
                entries
                    .iter()
                    .any(|entry| entry.label == action && !entry.disabled)
            );
            app.close_menu().expect("dismiss");
            app.settle();
        }
        app.press("收起侧边栏").expect("collapse");
        app.wait_for_gone("收起侧边栏", std::time::Duration::from_secs(3))
            .expect("exit completes");
        app.press("展开侧边栏").expect("expand");
        app.wait_for("收起侧边栏").expect("sidebar restored");

        // Click another Bot row in WorkspaceRoster -> updates active Matter projection.
        app.press("Peer Core 架构师").expect("select codex bot");
        app.wait_for("#791 根治非置顶 Bot 点击后幽灵 RosterPeek 遮挡")
            .expect("codex bot active matter rendered");

        // Toggle Work Panel closed via header close icon button, then reopen via header toggle.
        app.press("收起工作现场").expect("close work panel");
        assert!(!app.shows("项目工作台"), "work panel collapsed");

        app.press("工作现场").expect("reopen work panel");
        app.wait_for("工作现场").expect("work panel reopened");

        // Item #735: resting Matter rows live in the right work panel, never leaked into the sidebar.
        assert!(!app.shows("根治 RosterPeek 选行闪现回归测试"));
        app.press("收起工作现场").expect("isolate the sidebar");
        app.wait_for_gone("项目工作台", std::time::Duration::from_secs(3))
            .unwrap();
        assert!(
            !app.shows("#791 根治非置顶 Bot 点击后幽灵 RosterPeek 遮挡"),
            "resting Matter must not appear under the Bot avatar when work panel is closed"
        );
        app.press("工作现场")
            .expect("reopen work panel from toggle");
        app.wait_for("id:work-panel")
            .expect("work panel active on toggle click");
        app.wait_for("#791 根治非置顶 Bot 点击后幽灵 RosterPeek 遮挡")
            .expect("matter row visible in work panel");
    }

    #[test]
    fn headless_showcase_renders_cats_icons_and_controls_across_all_three_desktop_oses() {
        #[component]
        fn ShowcaseRoot() -> impl IntoElement {
            peer_shell(ShellProps {
                initial_theme: FrostTheme::Obsidian,
                initial_snapshot: Some(RuntimeSnapshot {
                    ready: true,
                    ..Default::default()
                }),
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
            if !app.shows("设置") {
                app.wait_for("正在启动…").unwrap();
                RuntimeBridge::global().update_snapshot(|s| {
                    apply_wave1_verification_fixture(s);
                    s.ready = true;
                });
            }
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

    #[test]
    fn header_work_panel_toggle_is_icon_only_when_open_and_keeps_accessible_toggle() {
        #[component]
        fn ShellRoot() -> impl IntoElement {
            let mut snap = RuntimeSnapshot {
                ready: true,
                ..Default::default()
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

        let mut config = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<ShellRoot>());
        config.viewport = Size::new(px(1280.0), px(860.0));
        let mut app = nsh_testing::Headless::start(config).expect("start Headless");
        app.first_render().expect("first render");
        app.set_viewport(Size::new(px(1280.0), px(860.0)))
            .expect("set desktop viewport");
        app.wait_for("项目工作台").expect("work panel open");

        shell::wait_for_shell_controls(&mut app);
        let toggle_width = |app: &nsh_testing::Headless| {
            app.screen()
                .layout_nodes()
                .into_iter()
                .find(|n| n.test_id.as_deref() == Some("work-panel-toggle"))
                .expect("work-panel-toggle node")
                .bounds
                .size
                .width
                .0
        };

        let open_w = toggle_width(&app);
        assert!(
            (open_w - 28.0).abs() <= 1.0,
            "open work-panel-toggle must be a 28x28 icon-only button, got width {open_w}"
        );

        // Collapse work panel -> accessible label "工作现场" still toggles it and shows active count pill.
        app.press("工作现场").expect("collapse via icon toggle");
        assert!(!app.shows("项目工作台"), "work panel collapsed");

        let collapsed_w = toggle_width(&app);
        assert!(
            collapsed_w > 32.0,
            "collapsed work-panel-toggle with active matters should expand for count badge, got width {collapsed_w}"
        );

        app.press("工作现场").expect("reopen via icon toggle");
        app.wait_for("项目工作台").expect("work panel reopened");
    }
}

#[cfg(test)]
pub(crate) mod conversation_tests;
