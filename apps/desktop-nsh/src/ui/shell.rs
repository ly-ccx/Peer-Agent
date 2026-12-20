//! Production Frost v2 three-floating-card desktop shell (`BotListShell.tsx` 1:1):
//! - Left chrome column: `WorkspaceRoster` (transparent over `chrome_canvas`, `264pt`)
//! - Center floating paper card (`16pt` radius, `--shadow-card`, `48pt` embedded header):
//!   hosts live single-Bot conversation stream + full-featured Composer OR multi-Bot
//!   Group Chat thread + `@mention` Composer.
//! - Right floating `工作现场` Work Panel (`352pt` wide, collapsible, ADR 147 active count badge)
//! - Floating `RosterPeekCard`, `RosterContextMenu`, and `GroupEditorModal` overlays,
//!   all coordinated with [`OverlayAirspaceCoordinator`] so OS WebViews never occlude
//!   native popovers or modals (ADR 166 R7).

#![forbid(unsafe_code)]

use std::{
    collections::HashSet,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use nsh_core::{
    element::{View, overlay},
    geometry::px,
    platform::Appearance,
    prelude::*,
};

use crate::{
    rpc::{
        BotListItem, ComposerAttachmentPayload, GroupChatView, GroupMentionSpan,
        InputPredictionRequest, ProjectionSnapshot, QuoteReference, RuntimeBinding,
        WorkspaceAccessLevel,
    },
    state::{
        AppCommand, CapturePopoverMode, ConversationThreadState, GroupThreadState, RuntimeBridge,
        RuntimeSnapshot, ShellViewMode,
    },
    ui::{
        airspace::{
            OVERLAY_CONTEXT_MENU, OVERLAY_GROUP_EDITOR, OVERLAY_ROSTER_PEEK,
            OVERLAY_RUNTIME_CAPSULE, OverlayAirspaceCoordinator,
        },
        canvas,
        cat_avatar::{AvatarCornerMarker, bot_avatar_view},
        controls::{
            empty_state, floating_card, icon_button, neutral_badge, secondary_button, status_dot,
        },
        conversation::{BotConversationCallbacks, bot_conversation_view},
        group::{
            group_editor::{
                GroupEditorCallbacks, GroupEditorMode, GroupEditorSubmit, group_editor_modal,
            },
            group_thread::{GroupThreadCallbacks, group_thread_view, stacked_member_avatars},
        },
        i18n::{Locale, UiStrings},
        icons::{PeerIconName, peer_icon},
        roster::{
            ContextMenuRequest, RosterCallbacks, RosterSelection, move_pin, visible_pins,
            workspace_roster,
        },
        roster_menu::{
            RosterDirectoryPlatform, RosterEntryKind, RosterMenuActionId, RosterMenuModelInput,
            build_roster_menu, roster_context_menu,
        },
        roster_peek::{PEEK_OPEN_DELAY_MS, RosterPeekState, roster_peek_card},
        showcase::showcase_view,
        theme::{
            CARD_HEADER_HEIGHT, FONT_SIZE_META, FONT_SIZE_TITLE, FrostTheme, RADIUS_CHIP,
            RADIUS_ROW, SHELL_GAP, SHELL_PADDING, StatusTone,
        },
        work_panel::work_panel_card,
    },
};

static OP_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_op_id(prefix: &str) -> String {
    let seq = OP_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{}-{seq}", now_epoch_ms())
}

/// Configuration for [`peer_shell`].
#[derive(Clone, PartialEq)]
pub struct ShellProps {
    pub initial_theme: FrostTheme,
    pub initial_snapshot: Option<RuntimeSnapshot>,
    pub initial_view_mode: ShellViewMode,
    pub initial_work_panel_open: bool,
    pub initial_capture_popover: CapturePopoverMode,
    pub subscribe_bridge: bool,
}

impl Default for ShellProps {
    fn default() -> Self {
        Self {
            initial_theme: FrostTheme::Paper,
            initial_snapshot: None,
            initial_view_mode: ShellViewMode::Main,
            initial_work_panel_open: true,
            initial_capture_popover: CapturePopoverMode::None,
            subscribe_bridge: true,
        }
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn resolve_default_selection(snap: &RuntimeSnapshot) -> Option<RosterSelection> {
    if let Some(global) = snap.bots.iter().find(|b| b.is_global()) {
        return Some(RosterSelection::Bot(global.workspace_id.clone()));
    }
    if let Some(first) = snap.bots.first() {
        return Some(RosterSelection::Bot(first.workspace_id.clone()));
    }
    snap.groups
        .first()
        .map(|g| RosterSelection::Group(g.meta.id.clone()))
}

fn active_bot<'a>(
    snap: &'a RuntimeSnapshot,
    sel: &Option<RosterSelection>,
) -> Option<&'a BotListItem> {
    match sel {
        Some(RosterSelection::Bot(ws_id)) => snap
            .bots
            .iter()
            .find(|b| b.workspace_id == *ws_id)
            .or_else(|| snap.bots.first()),
        Some(RosterSelection::Group(_)) => None,
        None => snap
            .bots
            .iter()
            .find(|b| b.is_global())
            .or_else(|| snap.bots.first()),
    }
}

fn active_group<'a>(
    snap: &'a RuntimeSnapshot,
    sel: &Option<RosterSelection>,
) -> Option<&'a GroupChatView> {
    match sel {
        Some(RosterSelection::Group(id)) => snap.groups.iter().find(|g| g.meta.id == *id),
        _ => None,
    }
}

/// Top-level pure-Rust Frost v2 desktop shell.
pub fn peer_shell(props: ShellProps) -> View {
    let bridge = RuntimeBridge::global();
    let initial = props.initial_snapshot.unwrap_or_else(|| bridge.snapshot());
    let initial_sel = resolve_default_selection(&initial);
    let initial_pins = initial.pin_order.clone();

    let theme = signal(props.initial_theme);
    let snapshot = signal(initial);
    let view_mode = signal(props.initial_view_mode);
    let selection = signal(initial_sel);
    let sidebar_open = signal(true);
    let work_panel_open = signal(props.initial_work_panel_open);
    let archive_expanded = signal(false);
    let groups_expanded = signal(true);
    let search_open = signal(false);
    let show_canvas = signal(false);
    let pin_order = signal(initial_pins);
    let expanded_subtasks = signal(HashSet::<String>::new());
    let highlighted_matter_id = signal(Option::<String>::None);
    let peek_state = signal(RosterPeekState::new());
    let context_menu = signal(Option::<ContextMenuRequest>::None);
    let group_editor_mode = signal(Option::<GroupEditorMode>::None);
    let runtime_popover_open = signal(matches!(
        props.initial_capture_popover,
        CapturePopoverMode::RuntimeCapsule
    ));
    let capture_popover_mode = signal(props.initial_capture_popover);
    let airspace = OverlayAirspaceCoordinator::new();
    let last_wake = signal(0u32);
    let web_ref = element_ref();

    // Sync NSH platform appearance whenever Frost theme changes.
    effect(move || {
        let mode = theme.get();
        set_color_scheme(if mode.is_dark() {
            Appearance::Dark
        } else {
            Appearance::Light
        });
    });

    // Keep Airspace occlusion coordinator in lockstep with shell-level overlays.
    effect(move || {
        airspace.set_open(OVERLAY_CONTEXT_MENU, context_menu.get().is_some());
    });
    effect(move || {
        airspace.set_open(
            OVERLAY_ROSTER_PEEK,
            context_menu.get().is_none() && peek_state.get().active_key().is_some(),
        );
    });
    effect(move || {
        airspace.set_open(OVERLAY_GROUP_EDITOR, group_editor_mode.get().is_some());
    });
    effect(move || {
        airspace.set_open(OVERLAY_RUNTIME_CAPSULE, runtime_popover_open.get());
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

    // Ensure selection tracks available bots when initial bootstrap arrives.
    effect(move || {
        let snap = snapshot.get();
        let current = selection.get_untracked();
        let valid = match &current {
            Some(RosterSelection::Bot(ws)) => snap.bots.iter().any(|b| b.workspace_id == *ws),
            Some(RosterSelection::Group(gid)) => snap.groups.iter().any(|g| g.meta.id == *gid),
            None => false,
        };
        if !valid && let Some(next) = resolve_default_selection(&snap) {
            selection.set(Some(next));
        }
        if pin_order.get_untracked().is_empty() && !snap.pin_order.is_empty() {
            pin_order.set(snap.pin_order.clone());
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
                        AppCommand::SetViewMode(mode) => {
                            let _ = view_mode.try_set(mode);
                        }
                        AppCommand::SetCapturePopover(mode) => {
                            let _ = capture_popover_mode.try_set(mode);
                            let _ = runtime_popover_open
                                .try_set(matches!(mode, CapturePopoverMode::RuntimeCapsule));
                        }
                        AppCommand::SelectBot(idx) => {
                            let snap = snapshot.get_untracked();
                            if let Some(bot) = snap.bots.get(idx) {
                                peek_state.update(RosterPeekState::on_selection_change);
                                runtime_popover_open.set(false);
                                let _ = selection
                                    .try_set(Some(RosterSelection::Bot(bot.workspace_id.clone())));
                            }
                        }
                        AppCommand::SelectWorkspace(ws_id) => {
                            peek_state.update(RosterPeekState::on_selection_change);
                            runtime_popover_open.set(false);
                            let _ = selection.try_set(Some(RosterSelection::Bot(ws_id)));
                        }
                        AppCommand::SelectGroup(gid) => {
                            peek_state.update(RosterPeekState::on_selection_change);
                            runtime_popover_open.set(false);
                            let _ = selection.try_set(Some(RosterSelection::Group(gid)));
                        }
                        AppCommand::ToggleSidebar => {
                            sidebar_open.update(|v| *v = !*v);
                        }
                        AppCommand::ToggleWorkPanel => {
                            work_panel_open.update(|v| *v = !*v);
                        }
                        AppCommand::SetWorkPanelOpen(open) => {
                            let _ = work_panel_open.try_set(open);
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

    let select_bot_bridge = bridge.clone();
    let select_group_bridge = bridge.clone();
    let subtask_bridge = bridge.clone();
    let roster_callbacks = RosterCallbacks {
        on_select_bot: Rc::new(move |ws_id: String| {
            peek_state.update(RosterPeekState::on_row_click);
            context_menu.set(None);
            runtime_popover_open.set(false);
            show_canvas.set(false);
            selection.set(Some(RosterSelection::Bot(ws_id.clone())));
            select_bot_bridge.send_worker_command(AppCommand::RequestProjection(ws_id.clone()));
            select_bot_bridge.send_worker_command(AppCommand::RequestConversation {
                workspace_id: ws_id,
                before: None,
            });
        }),
        on_select_group: Rc::new(move |gid: String| {
            peek_state.update(RosterPeekState::on_row_click);
            context_menu.set(None);
            runtime_popover_open.set(false);
            show_canvas.set(false);
            selection.set(Some(RosterSelection::Group(gid.clone())));
            select_group_bridge.send_worker_command(AppCommand::RequestGroupWindow {
                group_chat_id: gid,
                before_cursor: None,
            });
        }),
        on_select_subtask: Rc::new(move |ws_id: String, matter_id: Option<String>| {
            peek_state.update(RosterPeekState::on_row_click);
            context_menu.set(None);
            runtime_popover_open.set(false);
            show_canvas.set(false);
            selection.set(Some(RosterSelection::Bot(ws_id.clone())));
            highlighted_matter_id.set(matter_id);
            work_panel_open.set(true);
            subtask_bridge.send_worker_command(AppCommand::RequestProjection(ws_id.clone()));
            subtask_bridge.send_worker_command(AppCommand::RequestConversation {
                workspace_id: ws_id,
                before: None,
            });
        }),
        on_pointer_down_item: Rc::new(move || {
            peek_state.update(RosterPeekState::on_pointer_down);
        }),
        on_hover_enter_item: Rc::new(move |roster_key: String| {
            let mut scheduled_gen = 0u64;
            peek_state.update(|st| {
                scheduled_gen = st.on_hover_enter(roster_key, now_epoch_ms());
            });
            let _timer = spawn(async move {
                tokio::time::sleep(Duration::from_millis(PEEK_OPEN_DELAY_MS)).await;
                peek_state.update(|st| {
                    let _ = st.commit_if_current(scheduled_gen);
                });
            });
        }),
        on_hover_leave_item: Rc::new(move || {
            peek_state.update(|st| st.on_hover_leave(now_epoch_ms()));
        }),
        on_open_context_menu: Rc::new(move |req: ContextMenuRequest| {
            peek_state.update(RosterPeekState::on_menu_open);
            context_menu.set(Some(req));
        }),
        on_toggle_sidebar: Rc::new(move || {
            peek_state.update(RosterPeekState::on_window_resize_or_blur);
            sidebar_open.update(|v| *v = !*v);
        }),
        on_new_bot: Rc::new(move || {
            peek_state.update(RosterPeekState::clear_peek);
        }),
        on_new_group: Rc::new(move || {
            peek_state.update(RosterPeekState::clear_peek);
            context_menu.set(None);
            group_editor_mode.set(Some(GroupEditorMode::Create));
        }),
        on_nav_back: Rc::new(move || {
            let snap = snapshot.get_untracked();
            if snap.bots.len() > 1
                && let Some(RosterSelection::Bot(cur)) = selection.get_untracked()
                && let Some(pos) = snap.bots.iter().position(|b| b.workspace_id == cur)
            {
                let prev = if pos == 0 {
                    snap.bots.len() - 1
                } else {
                    pos - 1
                };
                peek_state.update(RosterPeekState::on_selection_change);
                selection.set(Some(RosterSelection::Bot(
                    snap.bots[prev].workspace_id.clone(),
                )));
            }
        }),
        on_nav_forward: Rc::new(move || {
            let snap = snapshot.get_untracked();
            if snap.bots.len() > 1
                && let Some(RosterSelection::Bot(cur)) = selection.get_untracked()
                && let Some(pos) = snap.bots.iter().position(|b| b.workspace_id == cur)
            {
                let next = (pos + 1) % snap.bots.len();
                peek_state.update(RosterPeekState::on_selection_change);
                selection.set(Some(RosterSelection::Bot(
                    snap.bots[next].workspace_id.clone(),
                )));
            }
        }),
        on_open_settings: Rc::new(move || {
            peek_state.update(RosterPeekState::clear_peek);
        }),
        on_open_usage: Rc::new(move || {
            peek_state.update(RosterPeekState::clear_peek);
        }),
        on_open_remote: Rc::new(move || {
            peek_state.update(RosterPeekState::clear_peek);
        }),
    };

    let center_bridge = bridge.clone();
    let menu_bridge = bridge.clone();
    let editor_bridge = bridge.clone();

    view()
        .flex_1()
        .flex_col()
        .bg(move || theme.get().palette().chrome_canvas)
        .label("Peer Agent")
        .child(dynamic(move || {
            if view_mode.get() == ShellViewMode::Showcase {
                return showcase_view(theme);
            }

            let left_open = sidebar_open.get();
            let right_open = work_panel_open.get();
            let snap = snapshot.get();
            let sel = selection.get();
            let locale = Locale::from_code(&snap.locale);
            let active_projection = active_bot(&snap, &sel)
                .and_then(|b| snap.projections.get(&b.workspace_id).cloned())
                .or_else(|| {
                    // When viewing a group chat, surface the global coordinator's projection
                    // in the right Work Panel so active matters remain visible.
                    active_group(&snap, &sel).and_then(|g| {
                        g.meta
                            .coordinator_bot_id
                            .as_ref()
                            .and_then(|cid| snap.projections.get(cid).cloned())
                            .or_else(|| snap.projections.values().next().cloned())
                    })
                });

            let stage = view()
                .flex_1()
                .min_w_0()
                .flex_row()
                .pt(px(SHELL_PADDING))
                .pr(px(SHELL_PADDING))
                .pb(px(SHELL_PADDING))
                .when(!left_open, |v| v.pl(px(SHELL_PADDING)))
                .gap(px(SHELL_GAP))
                .child(center_paper_card(
                    theme,
                    snapshot,
                    selection,
                    sidebar_open,
                    work_panel_open,
                    highlighted_matter_id,
                    show_canvas,
                    runtime_popover_open,
                    capture_popover_mode,
                    group_editor_mode,
                    airspace,
                    web_ref,
                    center_bridge.clone(),
                ))
                .when(right_open, |v| {
                    v.child(work_panel_card(
                        theme,
                        locale,
                        active_projection,
                        highlighted_matter_id,
                        archive_expanded,
                        move || work_panel_open.set(false),
                        move || archive_expanded.update(|e| *e = !*e),
                    ))
                });

            let mut root_row = view().flex_1().flex_row().min_h_0();
            if left_open {
                root_row = root_row.child(workspace_roster(
                    theme,
                    snapshot,
                    selection,
                    pin_order,
                    expanded_subtasks,
                    groups_expanded,
                    search_open,
                    roster_callbacks.clone(),
                ));
            }
            root_row = root_row.child(stage);

            // Floating `RosterPeekCard` overlay (only mounted when state machine permits & menu closed).
            let peek_overlay = when(
                move || context_menu.get().is_none() && peek_state.get().active_key().is_some(),
                move || {
                    let st = peek_state.get();
                    let snap_cur = snapshot.get();
                    let Some(key) = st.active_key() else {
                        return view().into_element();
                    };
                    let Some(bot) = snap_cur.bots.iter().find(|b| b.roster_key() == key) else {
                        return view().into_element();
                    };
                    let strings = UiStrings::for_locale(Locale::from_code(&snap_cur.locale));
                    overlay()
                        .w_full()
                        .h_full()
                        .child(
                            view().absolute().top(px(76.0)).left(px(272.0)).child(
                                roster_peek_card(
                                    theme,
                                    strings,
                                    bot,
                                    snap_cur
                                        .custom_avatars
                                        .get(&bot.workspace_id)
                                        .map(String::as_str),
                                    move || peek_state.update(RosterPeekState::on_card_enter),
                                    move || peek_state.update(|s| s.on_card_leave(now_epoch_ms())),
                                ),
                            ),
                        )
                        .into_element()
                },
            );

            // Floating `RosterContextMenu` overlay.
            let menu_bridge_inner = menu_bridge.clone();
            let menu_overlay = when(
                move || context_menu.get().is_some(),
                move || {
                    let Some(req) = context_menu.get() else {
                        return view().into_element();
                    };
                    let snap_cur = snapshot.get();
                    let locale_cur = Locale::from_code(&snap_cur.locale);
                    let mut avail: HashSet<String> =
                        snap_cur.bots.iter().map(BotListItem::roster_key).collect();
                    for g in &snap_cur.groups {
                        avail.insert(g.roster_key());
                    }
                    let global_key = snap_cur
                        .bots
                        .iter()
                        .find(|b| b.is_global())
                        .map(BotListItem::roster_key);
                    let cur_pins = {
                        let local_pins = pin_order.get();
                        if local_pins.is_empty() {
                            snap_cur.pin_order.clone()
                        } else {
                            local_pins
                        }
                    };
                    let visible = visible_pins(
                        &cur_pins,
                        &avail,
                        global_key.as_deref(),
                        snap_cur.global_pinned,
                    );
                    let pin_index_opt = visible.iter().position(|k| k == &req.roster_key);
                    let (is_global, unread, has_path) = match req.kind {
                        RosterEntryKind::Bot => snap_cur
                            .bots
                            .iter()
                            .find(|b| b.workspace_id == req.id)
                            .map(|b| (b.is_global(), b.state.unread, !b.path.trim().is_empty()))
                            .unwrap_or((false, 0, false)),
                        RosterEntryKind::Group => (false, 0, false),
                    };

                    let entries = build_roster_menu(&RosterMenuModelInput {
                        kind: req.kind,
                        global: is_global,
                        pinned: pin_index_opt.is_some(),
                        pin_index: pin_index_opt.unwrap_or(0),
                        pin_count: visible.len(),
                        unread,
                        has_path,
                        platform: RosterDirectoryPlatform::current(),
                        locale: locale_cur,
                    });

                    let req_key = req.roster_key.clone();
                    let req_id = req.id.clone();
                    let visible_clone = visible.clone();
                    let bridge_act = menu_bridge_inner.clone();
                    let groups_clone = snap_cur.groups.clone();

                    overlay()
                        .w_full()
                        .h_full()
                        .child(
                            view()
                                .absolute()
                                .inset_0()
                                .on_press(move || {
                                    context_menu.set(None);
                                    peek_state.update(RosterPeekState::on_menu_close);
                                })
                                .child(
                                    view()
                                        .absolute()
                                        .left(req.position.x)
                                        .top(req.position.y)
                                        .child(roster_context_menu(theme, &entries, move |act| {
                                            match act {
                                                RosterMenuActionId::NewChat => {
                                                    if req.kind == RosterEntryKind::Bot {
                                                        bridge_act.send_worker_command(
                                                            AppCommand::NewBotConversation(
                                                                req_id.clone(),
                                                            ),
                                                        );
                                                    }
                                                }
                                                RosterMenuActionId::TogglePin => {
                                                    if is_global {
                                                        bridge_act.send_worker_command(
                                                            AppCommand::TogglePin(req_key.clone()),
                                                        );
                                                    } else {
                                                        pin_order.update(|pins| {
                                                            if let Some(pos) = pins
                                                                .iter()
                                                                .position(|k| k == &req_key)
                                                            {
                                                                pins.remove(pos);
                                                            } else {
                                                                pins.push(req_key.clone());
                                                            }
                                                        });
                                                    }
                                                }
                                                RosterMenuActionId::MoveEarlier => {
                                                    if let Some(idx) = pin_index_opt
                                                        && idx > 0
                                                    {
                                                        let before = visible_clone
                                                            .get(idx - 1)
                                                            .map(String::as_str);
                                                        pin_order.set(move_pin(
                                                            &visible_clone,
                                                            &req_key,
                                                            before,
                                                        ));
                                                    }
                                                }
                                                RosterMenuActionId::MoveLater => {
                                                    if let Some(idx) = pin_index_opt
                                                        && idx + 1 < visible_clone.len()
                                                    {
                                                        let before = visible_clone
                                                            .get(idx + 2)
                                                            .map(String::as_str);
                                                        pin_order.set(move_pin(
                                                            &visible_clone,
                                                            &req_key,
                                                            before,
                                                        ));
                                                    }
                                                }
                                                RosterMenuActionId::EditGroup => {
                                                    if let Some(g) = groups_clone
                                                        .iter()
                                                        .find(|g| g.meta.id == req_id)
                                                        .cloned()
                                                    {
                                                        group_editor_mode
                                                            .set(Some(GroupEditorMode::Edit(g)));
                                                    }
                                                }
                                                RosterMenuActionId::Archive => {
                                                    if let Some(g) = groups_clone
                                                        .iter()
                                                        .find(|g| g.meta.id == req_id)
                                                    {
                                                        bridge_act.send_worker_command(
                                                            AppCommand::ArchiveGroupChat {
                                                                group_chat_id: g.meta.id.clone(),
                                                                operation_id: next_op_id("grp-arc"),
                                                                expected_revision: g.meta.revision,
                                                            },
                                                        );
                                                    }
                                                }
                                                RosterMenuActionId::Delete if !is_global => {
                                                    bridge_act.send_worker_command(
                                                        AppCommand::DeleteBot(req_id.clone()),
                                                    );
                                                }
                                                _ => {}
                                            }
                                            context_menu.set(None);
                                            peek_state.update(RosterPeekState::on_menu_close);
                                        })),
                                ),
                        )
                        .into_element()
                },
            );

            // Floating `GroupEditorModal` overlay (2–6 Bot group creation & editing).
            let editor_bridge_inner = editor_bridge.clone();
            let group_editor_overlay = when(
                move || group_editor_mode.get().is_some(),
                move || {
                    let Some(mode) = group_editor_mode.get() else {
                        return view().into_element();
                    };
                    let snap_cur = snapshot.get();
                    let strings = UiStrings::for_locale(Locale::from_code(&snap_cur.locale));
                    let b_create = editor_bridge_inner.clone();
                    let b_update = editor_bridge_inner.clone();
                    let b_archive = editor_bridge_inner.clone();
                    group_editor_modal(
                        theme,
                        strings,
                        mode,
                        snap_cur.bots.clone(),
                        snap_cur.custom_avatars.clone(),
                        GroupEditorCallbacks {
                            on_create: Rc::new(move |sub: GroupEditorSubmit| {
                                b_create.send_worker_command(AppCommand::CreateGroupChat {
                                    operation_id: next_op_id("grp-create"),
                                    title: sub.title,
                                    description: sub.description,
                                    member_bot_ids: sub.member_bot_ids,
                                    coordinator_bot_id: sub.coordinator_bot_id,
                                });
                            }),
                            on_update: Rc::new(
                                move |gid: String, rev: u64, sub: GroupEditorSubmit| {
                                    b_update.send_worker_command(AppCommand::UpdateGroupChat {
                                        group_chat_id: gid,
                                        operation_id: next_op_id("grp-upd"),
                                        expected_revision: rev,
                                        title: sub.title,
                                        description: sub.description,
                                        member_bot_ids: sub.member_bot_ids,
                                        coordinator_bot_id: sub.coordinator_bot_id,
                                    });
                                },
                            ),
                            on_archive: Rc::new(move |gid: String, rev: u64| {
                                b_archive.send_worker_command(AppCommand::ArchiveGroupChat {
                                    group_chat_id: gid,
                                    operation_id: next_op_id("grp-arc"),
                                    expected_revision: rev,
                                });
                            }),
                            on_close: Rc::new(move || group_editor_mode.set(None)),
                        },
                    )
                },
            );

            view()
                .flex_1()
                .flex_col()
                .child(root_row)
                .child(peek_overlay)
                .child(menu_overlay)
                .child(group_editor_overlay)
        }))
}

#[allow(clippy::too_many_arguments)]
fn center_paper_card(
    theme: Signal<FrostTheme>,
    snapshot: Signal<RuntimeSnapshot>,
    selection: Signal<Option<RosterSelection>>,
    sidebar_open: Signal<bool>,
    work_panel_open: Signal<bool>,
    highlighted_matter_id: Signal<Option<String>>,
    show_canvas: Signal<bool>,
    runtime_popover_open: Signal<bool>,
    capture_popover_mode: Signal<CapturePopoverMode>,
    group_editor_mode: Signal<Option<GroupEditorMode>>,
    airspace: OverlayAirspaceCoordinator,
    web_ref: ElementRef,
    bridge: Arc<RuntimeBridge>,
) -> View {
    let snap = snapshot.get();
    let sel = selection.get();
    let locale = Locale::from_code(&snap.locale);
    let strings = UiStrings::for_locale(locale);
    let p = theme.get().palette();
    let dark = theme.get().is_dark();

    let bot_opt = active_bot(&snap, &sel);
    let group_opt = active_group(&snap, &sel);
    let proj_opt: Option<&ProjectionSnapshot> =
        bot_opt.and_then(|b| snap.projections.get(&b.workspace_id));
    let active_matter_count = proj_opt
        .map(|pr| pr.active_items().len())
        .unwrap_or_else(|| bot_opt.map(BotListItem::active_subtask_count).unwrap_or(0));

    let left_identity = if let Some(bot) = bot_opt {
        let (exec_kind, manifest_id) = bot.effective_runtime();
        view()
            .flex_row()
            .items_center()
            .gap(px(9.0))
            .min_w_0()
            .child(bot_avatar_view(
                bot.avatar_spec(),
                snap.custom_avatars
                    .get(&bot.workspace_id)
                    .map(String::as_str),
                28.0,
                8.0,
                dark,
                bot.mood(),
                exec_kind,
                manifest_id,
                AvatarCornerMarker::None,
                p.paper_sheet,
                p,
            ))
            .child(
                text(bot.display_name().to_owned())
                    .text_size(px(FONT_SIZE_TITLE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate()
                    .text_color(p.graphite_base),
            )
            .child(peer_icon(PeerIconName::ChevronRight, 13.0, p.graphite_mute))
    } else if let Some(group) = group_opt {
        let members: Vec<&BotListItem> = group
            .meta
            .member_bot_ids
            .iter()
            .filter_map(|id| snap.bots.iter().find(|b| b.workspace_id == *id))
            .collect();
        view()
            .flex_row()
            .items_center()
            .gap(px(9.0))
            .min_w_0()
            .child(stacked_member_avatars(
                theme,
                &members,
                &snap.custom_avatars,
            ))
            .child(
                text(group.display_title().to_owned())
                    .text_size(px(FONT_SIZE_TITLE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate()
                    .text_color(p.graphite_base),
            )
            .child(neutral_badge(
                theme,
                strings.member_count(group.meta.member_bot_ids.len()),
            ))
    } else {
        view().child(
            text("Peer")
                .text_size(px(FONT_SIZE_TITLE))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.graphite_base),
        )
    };

    let wp_open = work_panel_open.get();
    let wp_hover = p.control_hover;
    let wp_ring = p.focus_ring;

    // Work Panel toggle button with ADR 147 Item #228 neutral active count badge when collapsed.
    let work_panel_toggle = view()
        .h(px(28.0))
        .px(px(9.0))
        .rounded(px(RADIUS_CHIP))
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .cursor_pointer()
        .bg(if wp_open {
            p.control_fill
        } else {
            p.paper_sheet.opacity(0.0)
        })
        .hover(move |s| s.bg(wp_hover))
        .focus_visible(move |s| {
            s.outline(px(2.0))
                .outline_offset(px(1.0))
                .outline_color(wp_ring)
        })
        .on_press(move || work_panel_open.update(|v| *v = !*v))
        .label(strings.work_panel_title)
        .child(peer_icon(
            PeerIconName::ListPanel,
            14.0,
            if wp_open {
                p.graphite_base
            } else {
                p.graphite_soft
            },
        ))
        .child(
            text(strings.work_panel_title)
                .text_size(px(FONT_SIZE_META))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if wp_open {
                    p.graphite_base
                } else {
                    p.graphite_soft
                }),
        )
        .when(!wp_open && active_matter_count > 0, |v| {
            v.child(neutral_badge(theme, active_matter_count.to_string()))
        });

    let group_edit_target = group_opt.cloned();

    let header = view()
        .h(px(CARD_HEADER_HEIGHT))
        .px(px(16.0))
        .border_b_1()
        .border_color(p.hairline)
        .flex_row()
        .items_center()
        .justify_between()
        .flex_shrink_0()
        .window_drag(true)
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .min_w_0()
                .when(!sidebar_open.get(), |v| {
                    v.child(icon_button(
                        theme,
                        PeerIconName::PanelLeft,
                        15.0,
                        28.0,
                        strings.expand_sidebar,
                        || false,
                        move || sidebar_open.set(true),
                    ))
                })
                .child(left_identity),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .flex_shrink_0()
                .when_some(group_edit_target, |row, g| {
                    row.child(icon_button(
                        theme,
                        PeerIconName::Pencil,
                        14.5,
                        28.0,
                        strings.group_editor_edit_title,
                        || false,
                        move || group_editor_mode.set(Some(GroupEditorMode::Edit(g.clone()))),
                    ))
                })
                .child(icon_button(
                    theme,
                    PeerIconName::Blocks,
                    15.0,
                    28.0,
                    strings.bot_capabilities,
                    || false,
                    || {},
                ))
                .child(work_panel_toggle)
                .child(icon_button(
                    theme,
                    PeerIconName::PanelRight,
                    15.0,
                    28.0,
                    strings.workspace_split,
                    || false,
                    || {},
                ))
                .child(icon_button(
                    theme,
                    PeerIconName::Settings,
                    15.0,
                    28.0,
                    strings.bot_profile_settings,
                    || false,
                    || {},
                )),
        );

    // Subtle degraded-connection notice (strictly absent when healthy!).
    let retry_bridge = bridge.clone();
    let degraded_notice = when(
        move || {
            let s = snapshot.get();
            s.reconnecting || s.last_error.is_some()
        },
        move || {
            let s = snapshot.get();
            let pal = theme.get().palette();
            let st = UiStrings::for_locale(Locale::from_code(&s.locale));
            let msg = if s.reconnecting {
                st.core_reconnecting
            } else {
                st.core_disconnected
            };
            let retry = retry_bridge.clone();
            view()
                .mx(px(16.0))
                .mt(px(10.0))
                .px(px(12.0))
                .py(px(8.0))
                .rounded(px(RADIUS_ROW))
                .bg(pal.state_warn_soft)
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(status_dot(StatusTone::Warn, 7.0, None, pal))
                        .child(
                            text(msg)
                                .text_size(px(FONT_SIZE_META))
                                .text_color(pal.graphite_base),
                        ),
                )
                .child(secondary_button(
                    theme,
                    st.retry_connect,
                    Some(PeerIconName::Refresh),
                    move || retry.send_worker_command(AppCommand::Refresh),
                ))
                .into_element()
        },
    );

    let narrow_three_pane = sidebar_open.get() && work_panel_open.get();

    let body = if show_canvas.get() {
        view().flex_1().p(px(14.0)).child(
            canvas::offline_canvas_view(dark, &web_ref, |_kind| {}, |_err| {}).unwrap_or_else(
                |err| {
                    view().p(px(14.0)).child(
                        text(format!("Canvas sandbox error: {err}"))
                            .text_size(px(FONT_SIZE_META))
                            .text_color(p.state_danger),
                    )
                },
            ),
        )
    } else if let Some(bot) = bot_opt {
        let ws_id = bot.workspace_id.clone();
        let conv_id = bot.effective_conversation_id();
        let default_thread = ConversationThreadState::default();
        let thread = snap.conversations.get(&ws_id).unwrap_or(&default_thread);
        let access_level = snap
            .access_policies
            .get(&ws_id)
            .copied()
            .unwrap_or_default();
        let git_overview = snap.git_overviews.get(&ws_id).cloned();
        let prediction = snap.input_predictions.get(&ws_id).cloned();

        let b_send = bridge.clone();
        let ws_send = ws_id.clone();
        let b_stop = bridge.clone();
        let ws_stop = ws_id.clone();
        let b_older = bridge.clone();
        let ws_older = ws_id.clone();
        let b_dec = bridge.clone();
        let ws_dec = ws_id.clone();
        let b_app = bridge.clone();
        let ws_app = ws_id.clone();
        let b_ho = bridge.clone();
        let ws_ho = ws_id.clone();
        let b_retry = bridge.clone();
        let ws_retry = ws_id.clone();
        let b_rt = bridge.clone();
        let ws_rt = ws_id.clone();
        let conv_rt = conv_id;
        let b_acc = bridge.clone();
        let ws_acc = ws_id.clone();
        let b_git = bridge.clone();
        let ws_git = ws_id.clone();
        let b_pred = bridge.clone();
        let b_cpred = bridge.clone();

        bot_conversation_view(
            theme,
            strings,
            bot,
            thread,
            snap.runtime_catalog.clone(),
            access_level,
            git_overview,
            prediction,
            narrow_three_pane,
            runtime_popover_open,
            airspace,
            BotConversationCallbacks {
                on_send_message: Rc::new(
                    move |text_val: String,
                          quote: Option<QuoteReference>,
                          attachments: Vec<ComposerAttachmentPayload>| {
                        b_send.send_worker_command(AppCommand::SendBotMessage {
                            workspace_id: ws_send.clone(),
                            input_id: next_op_id("inp"),
                            text: text_val,
                            quote,
                            attachments,
                            runtime_override: None,
                        });
                    },
                ),
                on_stop_response: Rc::new(move |turn_id: Option<String>| {
                    b_stop.send_worker_command(AppCommand::StopBotResponse {
                        workspace_id: ws_stop.clone(),
                        turn_id,
                    });
                }),
                on_load_older: Rc::new(move |before: Option<String>| {
                    b_older.send_worker_command(AppCommand::RequestConversation {
                        workspace_id: ws_older.clone(),
                        before,
                    });
                }),
                on_open_matter: Rc::new(move |matter_id: String| {
                    highlighted_matter_id.set(Some(matter_id));
                    work_panel_open.set(true);
                }),
                on_answer_decision: Rc::new(
                    move |matter_id: String,
                          gate_id: String,
                          question_id: String,
                          option_id: Option<String>,
                          free_text: Option<String>,
                          summary: String| {
                        b_dec.send_worker_command(AppCommand::AnswerDecisionGate {
                            workspace_id: ws_dec.clone(),
                            matter_id,
                            gate_id,
                            question_id,
                            option_id,
                            text: free_text,
                            summary,
                        });
                    },
                ),
                on_decide_approval: Rc::new(
                    move |approval_id: String, is_obligation: bool, decision: String| {
                        b_app.send_worker_command(AppCommand::DecideToolApproval {
                            workspace_id: ws_app.clone(),
                            approval_id,
                            is_obligation,
                            decision,
                        });
                    },
                ),
                on_act_handoff: Rc::new(move |handoff_id: String, action: String| {
                    b_ho.send_worker_command(AppCommand::ActHandoff {
                        workspace_id: ws_ho.clone(),
                        handoff_id,
                        action,
                    });
                }),
                on_retry_turn: Rc::new(move |turn_id: String| {
                    b_retry.send_worker_command(AppCommand::RetryBotTurn {
                        workspace_id: ws_retry.clone(),
                        turn_id,
                    });
                }),
                on_switch_runtime: Rc::new(move |binding: RuntimeBinding| {
                    b_rt.send_worker_command(AppCommand::SwitchConversationRuntime {
                        workspace_id: ws_rt.clone(),
                        conversation_id: (!conv_rt.is_empty()).then(|| conv_rt.clone()),
                        binding,
                    });
                }),
                on_set_access: Rc::new(move |level: WorkspaceAccessLevel| {
                    b_acc.send_worker_command(AppCommand::SetAccessLevel {
                        workspace_id: ws_acc.clone(),
                        level,
                    });
                }),
                on_set_git_base: Rc::new(move |repo_key: String, base_ref: String| {
                    b_git.send_worker_command(AppCommand::SetGitDefaultBase {
                        workspace_id: ws_git.clone(),
                        repo_key,
                        base_ref,
                    });
                }),
                on_request_prediction: Rc::new(move |req: InputPredictionRequest| {
                    b_pred.send_worker_command(AppCommand::RequestInputPrediction(req));
                }),
                on_cancel_prediction: Rc::new(move |cid: String| {
                    b_cpred.send_worker_command(AppCommand::CancelInputPrediction(cid));
                }),
                on_open_link: Rc::new(|_url: String| {}),
                on_expand_canvas: Rc::new(move || work_panel_open.set(true)),
            },
        )
    } else if let Some(group) = group_opt {
        let gid = group.meta.id.clone();
        let default_gt = GroupThreadState::default();
        let g_thread = snap.group_threads.get(&gid).unwrap_or(&default_gt);
        let initial_mention_open = matches!(
            capture_popover_mode.get(),
            CapturePopoverMode::MentionPicker
        );

        let b_send = bridge.clone();
        let gid_send = gid.clone();
        let b_stop = bridge.clone();
        let gid_stop = gid.clone();
        let b_older = bridge.clone();
        let gid_older = gid;

        group_thread_view(
            theme,
            strings,
            group,
            g_thread,
            &snap.bots,
            &snap.custom_avatars,
            initial_mention_open,
            airspace,
            GroupThreadCallbacks {
                on_send_message: Rc::new(
                    move |text_val: String, mentions: Vec<GroupMentionSpan>| {
                        b_send.send_worker_command(AppCommand::SendGroupMessage {
                            group_chat_id: gid_send.clone(),
                            operation_id: next_op_id("grp-send"),
                            input_id: next_op_id("ginp"),
                            text: text_val,
                            mentions,
                        });
                    },
                ),
                on_stop_turn: Rc::new(move |turn_id: String| {
                    b_stop.send_worker_command(AppCommand::StopGroupTurn {
                        group_chat_id: gid_stop.clone(),
                        turn_id,
                    });
                }),
                on_load_older: Rc::new(move |before_cursor: Option<String>| {
                    b_older.send_worker_command(AppCommand::RequestGroupWindow {
                        group_chat_id: gid_older.clone(),
                        before_cursor,
                    });
                }),
                on_open_link: Rc::new(|_url: String| {}),
                on_expand_canvas: Rc::new(move || work_panel_open.set(true)),
            },
        )
    } else {
        view()
            .flex_1()
            .items_center()
            .justify_center()
            .child(empty_state(
                theme,
                PeerIconName::AgentOrbit,
                strings.select_bot_title,
                strings.select_bot_body,
            ))
    };

    floating_card(theme)
        .flex_1()
        .min_w_0()
        .flex_col()
        .child(header)
        .child(degraded_notice)
        .child(body)
}
