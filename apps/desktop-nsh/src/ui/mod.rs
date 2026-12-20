//! Wave 0 pure-Rust NSH v0.10.1 Window Model v2 root and Frost v2
//! three-floating-card verification shell.

#![forbid(unsafe_code)]

pub mod canvas;
pub mod theme;

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use crate::{
    rpc::BotListItem,
    state::{AppCommand, RuntimeBridge, RuntimeSnapshot},
    ui::{
        canvas::CANVAS_CAPABILITIES_JSON,
        theme::{
            FrostPalette, FrostTheme, RADIUS_CHIP, RADIUS_CONTROL, RADIUS_PANEL, RADIUS_PILL,
            RADIUS_ROW, TITLE_BAR_HEIGHT, TRAFFIC_LIGHTS_CLEARANCE, TRAFFIC_LIGHTS_OFFSET_X,
            TRAFFIC_LIGHTS_OFFSET_Y,
        },
    },
};
use nsh_core::{
    desktop::{
        Backdrop, QuitMode, TitleBarControls, TitleBarOptions, TitleBarStyle, WindowAttributes,
        WindowKind, set_quit_mode,
    },
    element::{Root, View, desktop::window},
    geometry::{Size, point, px, size},
    platform::Appearance,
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

/// Configuration for [`peer_shell`].
#[derive(Clone, PartialEq, Default)]
pub struct ShellProps {
    pub initial_theme: FrostTheme,
    pub initial_snapshot: Option<RuntimeSnapshot>,
    pub subscribe_bridge: bool,
}

#[component]
pub fn PeerApp() -> impl IntoElement {
    set_quit_mode(QuitMode::Platform);
    let bridge = RuntimeBridge::global();

    if bridge.is_embedded_capture() {
        return peer_shell(ShellProps {
            initial_theme: FrostTheme::Paper,
            initial_snapshot: None,
            subscribe_bridge: true,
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
                subscribe_bridge: true,
            })
        })
        .into_element()
}

pub fn peer_shell(props: ShellProps) -> View {
    let bridge = RuntimeBridge::global();
    let initial = props.initial_snapshot.unwrap_or_else(|| bridge.snapshot());

    let theme = signal(props.initial_theme);
    let snapshot = signal(initial);
    let selected_index = signal(0usize);
    let show_canvas = signal(false);
    let last_wake = signal(0u32);
    let web_ref = element_ref();

    // Sync NSH color scheme whenever Frost theme toggles.
    effect(move || {
        let mode = theme.get();
        set_color_scheme(if mode.is_dark() {
            Appearance::Dark
        } else {
            Appearance::Light
        });
    });

    // Trigger immediate LocalCoreClient wake probe when the OS wakes from sleep.
    let wake_bridge = bridge.clone();
    effect(move || {
        let current = wake_count();
        let prev = last_wake.get_untracked();
        if current > prev {
            last_wake.set(current);
            wake_bridge.send_worker_command(AppCommand::WakeProbe);
        }
    });

    // Pure event-driven bridge listener (zero polling timers, zero idle CPU wakeups).
    if props.subscribe_bridge {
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
                // Register into `Notify`'s waiter queue BEFORE draining commands or reading
                // `snapshot()` so concurrent `notify_waiters()` calls can never be lost.
                let notified = wake.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if !alive.load(Ordering::SeqCst) {
                    return;
                }
                for cmd in sub_bridge.drain_ui_commands() {
                    if !alive.load(Ordering::SeqCst) {
                        return;
                    }
                    match cmd {
                        AppCommand::SetTheme(next) => {
                            let _ = theme.try_set(next);
                        }
                        AppCommand::ToggleTheme => {
                            theme.update(|t| *t = t.toggle());
                        }
                        AppCommand::ToggleCanvas => {
                            show_canvas.update(|v| *v = !*v);
                        }
                        AppCommand::SelectBot(idx) => {
                            let _ = selected_index.try_set(idx);
                        }
                        _ => {}
                    }
                }
                if !alive.load(Ordering::SeqCst) {
                    return;
                }
                let latest = sub_bridge.snapshot();
                if snapshot.get_untracked() != latest && !snapshot.try_set(latest) {
                    return;
                }
                notified.await;
            }
        });
    }

    let refresh_bridge = bridge.clone();
    let probe_bridge = bridge.clone();

    view()
        .flex_1()
        .flex_col()
        .bg(move || theme.get().palette().chrome_canvas)
        .label("Peer Desktop")
        .child(title_bar_strip(theme, snapshot))
        .child(
            view()
                .flex_1()
                .flex_row()
                .px(px(12.0))
                .pb(px(12.0))
                .gap(px(12.0))
                .child(sidebar_card(theme, snapshot, selected_index))
                .child(center_card(
                    theme,
                    snapshot,
                    selected_index,
                    show_canvas,
                    web_ref,
                ))
                .child(inspector_card(
                    theme,
                    snapshot,
                    selected_index,
                    refresh_bridge,
                    probe_bridge,
                )),
        )
}

fn title_bar_strip(theme: Signal<FrostTheme>, snapshot: Signal<RuntimeSnapshot>) -> View {
    view()
        .h(px(TITLE_BAR_HEIGHT))
        .px(px(16.0))
        .pl(px(TRAFFIC_LIGHTS_CLEARANCE))
        .flex_row()
        .items_center()
        .justify_between()
        .window_drag(true)
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .child(
                    text("Peer Agent")
                        .text_size(px(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme.get().palette().graphite_base),
                )
                .child(
                    view()
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded(px(RADIUS_PILL))
                        .bg(move || theme.get().palette().badge_neutral_bg)
                        .child(
                            text("NSH v0.10.1 Pure Rust")
                                .text_size(px(11.0))
                                .text_color(move || theme.get().palette().badge_neutral_fg),
                        ),
                ),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(connection_pill(theme, snapshot))
                .child(theme_segmented_control(theme)),
        )
}

fn connection_pill(theme: Signal<FrostTheme>, snapshot: Signal<RuntimeSnapshot>) -> View {
    view()
        .px(px(10.0))
        .py(px(4.0))
        .rounded(px(RADIUS_PILL))
        .bg(move || theme.get().palette().badge_neutral_bg)
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .child(
            view()
                .w(px(7.0))
                .h(px(7.0))
                .rounded(px(RADIUS_PILL))
                .bg(move || {
                    let p = theme.get().palette();
                    if snapshot.get().connected {
                        p.state_success
                    } else {
                        p.state_warn
                    }
                }),
        )
        .child(
            text(move || snapshot.get().connection_label)
                .text_size(px(12.0))
                .text_color(move || theme.get().palette().graphite_soft),
        )
}

/// Frost v2 segmented control: solid fill chips on a soft track, strictly zero stroke.
fn theme_segmented_control(theme: Signal<FrostTheme>) -> View {
    let segment_chip = move |target: FrostTheme, label: &'static str| {
        view()
            .px(px(10.0))
            .py(px(4.0))
            .rounded(px(RADIUS_CHIP))
            .bg(move || {
                let p = theme.get().palette();
                if theme.get() == target {
                    p.segment_active_bg
                } else {
                    p.segment_track.opacity(0.0)
                }
            })
            .on_press(move || theme.set(target))
            .label(label)
            .child(
                text(label)
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || {
                        let p = theme.get().palette();
                        if theme.get() == target {
                            p.segment_active_fg
                        } else {
                            p.graphite_soft
                        }
                    }),
            )
    };

    view()
        .p(px(3.0))
        .rounded(px(RADIUS_CONTROL))
        .bg(move || theme.get().palette().segment_track)
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .child(segment_chip(FrostTheme::Paper, "Paper"))
        .child(segment_chip(FrostTheme::Obsidian, "Obsidian"))
}

fn floating_card(theme: Signal<FrostTheme>) -> View {
    view()
        .rounded(px(RADIUS_PANEL))
        .bg(move || theme.get().palette().paper_base)
        .border_1()
        .border_color(move || theme.get().palette().hairline)
        .shadow([BoxShadow {
            color: theme.get_untracked().palette().hairline.into(),
            offset_x: px(0.0),
            offset_y: px(4.0),
            blur: px(16.0),
            spread: px(0.0),
            inset: false,
        }])
}

fn sidebar_card(
    theme: Signal<FrostTheme>,
    snapshot: Signal<RuntimeSnapshot>,
    selected_index: Signal<usize>,
) -> View {
    floating_card(theme)
        .w(px(264.0))
        .p(px(14.0))
        .flex_col()
        .gap(px(10.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    text("Workspace Roster")
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme.get().palette().graphite_base),
                )
                .child(
                    view()
                        .px(px(8.0))
                        .py(px(2.0))
                        .rounded(px(RADIUS_PILL))
                        .bg(move || theme.get().palette().badge_neutral_bg)
                        .child(
                            text(move || format!("{} bots", snapshot.get().bots.len()))
                                .text_size(px(11.0))
                                .text_color(move || theme.get().palette().badge_neutral_fg),
                        ),
                ),
        )
        .child(
            view()
                .flex_1()
                .flex_col()
                .gap(px(6.0))
                .child(dynamic(move || {
                    let snap = snapshot.get();
                    let active = selected_index.get();
                    let p = theme.get().palette();
                    if snap.bots.is_empty() {
                        return view()
                            .p(px(12.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(p.paper_sunken)
                            .child(
                                text("No Bots configured in this isolated data home")
                                    .text_size(px(12.0))
                                    .text_color(p.graphite_soft),
                            );
                    }
                    let mut list_box = view().flex_col().gap(px(6.0));
                    for (idx, bot) in snap.bots.iter().enumerate() {
                        list_box = list_box.child(bot_roster_row(
                            bot,
                            idx,
                            idx == active,
                            p,
                            selected_index,
                        ));
                    }
                    list_box
                })),
        )
        .child(
            view()
                .p(px(10.0))
                .rounded(px(RADIUS_ROW))
                .bg(move || theme.get().palette().paper_sunken)
                .flex_col()
                .gap(px(4.0))
                .child(
                    text(move || format!("Theme: {}", theme.get().label()))
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme.get().palette().graphite_base),
                )
                .child(
                    text(move || format!("Locale: {}", snapshot.get().locale))
                        .text_size(px(11.0))
                        .text_color(move || theme.get().palette().graphite_soft),
                ),
        )
}

fn bot_roster_row(
    bot: &BotListItem,
    index: usize,
    is_active: bool,
    palette: FrostPalette,
    selected_index: Signal<usize>,
) -> View {
    let title = bot.display_name().to_owned();
    let phase = bot.state.phase.clone().unwrap_or_else(|| "idle".to_owned());
    let engine = bot
        .profile
        .engine
        .clone()
        .unwrap_or_else(|| "peer".to_owned());

    view()
        .p(px(10.0))
        .rounded(px(RADIUS_ROW))
        .bg(if is_active {
            palette.row_active_bg
        } else {
            palette.paper_sunken
        })
        .on_press(move || selected_index.set(index))
        .label(title.clone())
        .flex_col()
        .gap(px(3.0))
        .child(
            text(title)
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.graphite_base),
        )
        .child(
            text(format!("{engine} · {phase}"))
                .text_size(px(11.0))
                .text_color(palette.graphite_soft),
        )
}

fn center_card(
    theme: Signal<FrostTheme>,
    snapshot: Signal<RuntimeSnapshot>,
    selected_index: Signal<usize>,
    show_canvas: Signal<bool>,
    web_ref: ElementRef,
) -> View {
    floating_card(theme)
        .flex_1()
        .p(px(18.0))
        .flex_col()
        .gap(px(14.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    view()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            text(move || {
                                let snap = snapshot.get();
                                let idx = selected_index.get();
                                snap.bots
                                    .get(idx)
                                    .map(|b| b.display_name().to_owned())
                                    .unwrap_or_else(|| "Peer Core Wave 0 Shell".to_owned())
                            })
                            .text_size(px(16.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(move || theme.get().palette().graphite_base),
                        )
                        .child(
                            text(move || {
                                let snap = snapshot.get();
                                if snap.server_version.is_empty() {
                                    "Direct LocalCoreClient transport".to_owned()
                                } else {
                                    format!(
                                        "Core {} · PID {} · {} workspaces",
                                        snap.server_version, snap.daemon_pid, snap.workspace_count
                                    )
                                }
                            })
                            .text_size(px(12.0))
                            .text_color(move || theme.get().palette().graphite_soft),
                        ),
                )
                .child(
                    view()
                        .px(px(12.0))
                        .py(px(6.0))
                        .rounded(px(RADIUS_CONTROL))
                        .bg(move || theme.get().palette().keycap_bg)
                        .on_press(move || show_canvas.update(|v| *v = !*v))
                        .label("Toggle Canvas Sandbox")
                        .child(
                            text(move || {
                                if show_canvas.get() {
                                    "Show Overview"
                                } else {
                                    "Open Offline Canvas"
                                }
                            })
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(move || theme.get().palette().keycap_fg),
                        ),
                ),
        )
        .child(view().flex_1().flex_col().child(dynamic(move || {
            let p = theme.get().palette();
            if show_canvas.get() {
                return canvas::offline_canvas_view(
                    theme.get().is_dark(),
                    &web_ref,
                    |_kind| {},
                    |_err| {},
                )
                .unwrap_or_else(|err| {
                    view().p(px(14.0)).child(
                        text(format!("Canvas sandbox error: {err}"))
                            .text_size(px(12.0))
                            .text_color(p.state_danger),
                    )
                });
            }
            overview_content(theme, snapshot)
        })))
}

fn overview_content(theme: Signal<FrostTheme>, snapshot: Signal<RuntimeSnapshot>) -> View {
    let metric_tile = move |heading: &'static str, body: String| {
        let p = theme.get().palette();
        view()
            .flex_1()
            .p(px(14.0))
            .rounded(px(RADIUS_ROW))
            .bg(p.paper_sunken)
            .flex_col()
            .gap(px(4.0))
            .child(
                text(heading)
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.graphite_soft),
            )
            .child(
                text(body)
                    .text_size(px(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.graphite_base),
            )
    };

    let snap = snapshot.get();
    let p = theme.get().palette();

    view()
        .flex_1()
        .flex_col()
        .gap(px(12.0))
        .child(
            view()
                .flex_row()
                .gap(px(10.0))
                .child(metric_tile(
                    "UI Runtime",
                    "longbridge/nsh 0.10.1 (0 QuickJS)".to_owned(),
                ))
                .child(metric_tile(
                    "Core Transport",
                    format!("LocalCoreClient · gen {}", snap.generation),
                ))
                .child(metric_tile(
                    "Active Bots",
                    format!("{} registered", snap.bots.len()),
                )),
        )
        .child(
            view()
                .p(px(16.0))
                .rounded(px(RADIUS_ROW))
                .bg(p.paper_raised)
                .flex_col()
                .gap(px(8.0))
                .child(
                    text("ADR 166 Wave 0 Verification Surface")
                        .text_size(px(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.graphite_base),
                )
                .child(
                    text("Window Model v2 frameless chrome (height 48pt, controls offset 16x18pt, QuitMode::Platform) wired directly to peer_core_rpc::LocalCoreClient with priority control lane, OS-wake probe, Lagged resync semantics, and zero Electron or QuickJS runtime dependencies.")
                        .text_size(px(13.0))
                        .text_color(p.graphite_soft),
                ),
        )
        .child(when(
            move || snapshot.get().last_error.is_some(),
            move || {
                let err_msg = snapshot.get().last_error.unwrap_or_default();
                let pal = theme.get().palette();
                view()
                    .p(px(12.0))
                    .rounded(px(RADIUS_ROW))
                    .bg(pal.paper_sunken)
                    .child(
                        text(format!("Core notice: {err_msg}"))
                            .text_size(px(12.0))
                            .text_color(pal.state_danger),
                    )
            },
        ))
}

fn inspector_card(
    theme: Signal<FrostTheme>,
    snapshot: Signal<RuntimeSnapshot>,
    selected_index: Signal<usize>,
    refresh_bridge: std::sync::Arc<RuntimeBridge>,
    probe_bridge: std::sync::Arc<RuntimeBridge>,
) -> View {
    floating_card(theme)
        .w(px(300.0))
        .p(px(16.0))
        .flex_col()
        .gap(px(12.0))
        .child(
            text("Runtime Inspector")
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || theme.get().palette().graphite_base),
        )
        .child(
            view()
                .p(px(12.0))
                .rounded(px(RADIUS_ROW))
                .bg(move || theme.get().palette().paper_sunken)
                .flex_col()
                .gap(px(6.0))
                .child(
                    text(move || {
                        let snap = snapshot.get();
                        format!("Generation: {}", snap.generation)
                    })
                    .text_size(px(12.0))
                    .text_color(move || theme.get().palette().graphite_base),
                )
                .child(
                    text(move || {
                        let snap = snapshot.get();
                        format!("Resync events: {}", snap.resync_count)
                    })
                    .text_size(px(12.0))
                    .text_color(move || theme.get().palette().graphite_soft),
                )
                .child(
                    text("Reverse host: peer-desktop-nsh")
                        .text_size(px(12.0))
                        .text_color(move || theme.get().palette().graphite_soft),
                )
                .child(
                    text("External capabilities: 0 (honest)")
                        .text_size(px(12.0))
                        .text_color(move || theme.get().palette().graphite_soft),
                )
                .child(
                    text(move || {
                        let snap = snapshot.get();
                        let idx = selected_index.get();
                        snap.bots
                            .get(idx)
                            .map(|b| format!("Workspace: {}", b.workspace_id))
                            .unwrap_or_else(|| "Workspace: none".to_owned())
                    })
                    .text_size(px(11.0))
                    .text_color(move || theme.get().palette().graphite_mute),
                ),
        )
        .child(
            view()
                .flex_row()
                .gap(px(8.0))
                .child(
                    view()
                        .flex_1()
                        .py(px(8.0))
                        .px(px(10.0))
                        .rounded(px(RADIUS_CONTROL))
                        .bg(move || theme.get().palette().control_fill)
                        .items_center()
                        .on_press(move || refresh_bridge.send_worker_command(AppCommand::Refresh))
                        .label("Refresh Snapshot")
                        .child(
                            text("Refresh")
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(move || theme.get().palette().graphite_base),
                        ),
                )
                .child(
                    view()
                        .flex_1()
                        .py(px(8.0))
                        .px(px(10.0))
                        .rounded(px(RADIUS_CONTROL))
                        .bg(move || theme.get().palette().control_fill)
                        .items_center()
                        .on_press(move || probe_bridge.send_worker_command(AppCommand::WakeProbe))
                        .label("Probe Core")
                        .child(
                            text("Probe")
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(move || theme.get().palette().graphite_base),
                        ),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::{BotProfileSummary, BotStateSummary};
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
    fn headless_shell_renders_bots_switches_frost_themes_and_selects_roster_item() {
        #[component]
        fn TestShellRoot() -> impl IntoElement {
            let snap = RuntimeSnapshot {
                connection_label: "Connected · gen 2".to_owned(),
                connected: true,
                generation: 2,
                server_version: "0.1.0-rc.55".to_owned(),
                daemon_pid: 9876,
                locale: "zh-CN".to_owned(),
                bots: vec![
                    BotListItem {
                        workspace_id: "ws-one".to_owned(),
                        bot_id: "bot-one".to_owned(),
                        logical_conversation_id: "conv-one".to_owned(),
                        path: "/tmp/one".to_owned(),
                        name: Some("Mochi Cat".to_owned()),
                        profile: BotProfileSummary {
                            name: "Mochi Cat".to_owned(),
                            engine: Some("peer".to_owned()),
                        },
                        state: BotStateSummary {
                            phase: Some("idle".to_owned()),
                            needs_you: false,
                        },
                    },
                    BotListItem {
                        workspace_id: "ws-two".to_owned(),
                        bot_id: "bot-two".to_owned(),
                        logical_conversation_id: "conv-two".to_owned(),
                        path: "/tmp/two".to_owned(),
                        name: Some("Biscuit Cat".to_owned()),
                        profile: BotProfileSummary {
                            name: "Biscuit Cat".to_owned(),
                            engine: Some("codex".to_owned()),
                        },
                        state: BotStateSummary {
                            phase: Some("working".to_owned()),
                            needs_you: false,
                        },
                    },
                ],
                workspace_count: 2,
                resync_count: 0,
                last_notification: None,
                last_error: None,
                ready: true,
            };
            peer_shell(ShellProps {
                initial_theme: FrostTheme::Paper,
                initial_snapshot: Some(snap),
                subscribe_bridge: false,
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
        app.wait_for("Peer Agent").expect("brand title rendered");

        assert!(app.shows("2 bots"), "bot count rendered");
        assert!(
            app.shows("Connected · gen 2"),
            "live connection badge rendered"
        );
        assert!(app.shows("Theme: Paper"), "initial Paper theme active");
        assert!(
            app.shows("Workspace: ws-one"),
            "first bot selected initially"
        );
        assert!(
            app.shows("longbridge/nsh 0.10.1 (0 QuickJS)"),
            "overview metric rendered"
        );

        // Switch theme to Obsidian via segmented chip interaction.
        app.press("Obsidian").expect("press Obsidian");
        app.wait_for("Theme: Obsidian")
            .expect("switched to Obsidian");

        // Select second Bot in roster.
        app.press("Biscuit Cat").expect("press Biscuit Cat");
        app.wait_for("Workspace: ws-two")
            .expect("inspector tracks selected bot");
    }

    #[test]
    fn headless_window_model_v2_root_mounts_on_macos_windows_and_linux() {
        for os in [Os::MacOs, Os::Windows, Os::Linux] {
            let mut config = nsh_engine::EngineConfig::new(root());
            config.environment.os = os;
            config.viewport = Size::new(px(1280.0), px(860.0));
            let mut app = nsh_testing::Headless::start(config).expect("start Headless");
            app.first_render().expect("first render");
            app.wait_for("Peer Agent")
                .unwrap_or_else(|e| panic!("Window Model v2 root must render on {os:?}: {e}"));
            assert!(
                app.shows("NSH v0.10.1 Pure Rust"),
                "badge must render on {os:?}"
            );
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
