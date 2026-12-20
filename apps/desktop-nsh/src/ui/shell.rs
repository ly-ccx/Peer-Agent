//! Production Frost v2 three-floating-card desktop shell (`BotListShell.tsx` 1:1):
//! - Left chrome column: `WorkspaceRoster` (transparent over `chrome_canvas`, `264pt`)
//! - Center floating paper card (`16pt` radius, `--shadow-card`, `48pt` embedded header)
//! - Right floating `工作现场` Work Panel (`352pt` wide, collapsible, ADR 147 active count badge)
//! - Floating `RosterPeekCard` (with PR #791 ghost-peek elimination) & `RosterContextMenu` overlays
//! - Zero Wave 0 debug labels on the production surface; offline Canvas stays accessible via
//!   `AppCommand::ToggleCanvas` and `ShellViewMode::Showcase` renders the visual QA specimen.

#![forbid(unsafe_code)]

use std::{
    collections::HashSet,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use nsh_core::{
    element::{View, overlay, scroll},
    geometry::px,
    platform::Appearance,
    prelude::*,
};

use crate::{
    rpc::{BotListItem, GroupChatView, ProjectionSnapshot},
    state::{AppCommand, RuntimeBridge, RuntimeSnapshot, ShellViewMode},
    ui::{
        canvas,
        cat_avatar::{AvatarCornerMarker, bot_avatar_view},
        controls::{
            empty_state, floating_card, icon_button, neutral_badge, raised_section_card,
            secondary_button, status_dot,
        },
        i18n::{Locale, UiStrings},
        icons::{
            CraftedObjectKind, PeerIconName, crafted_object_icon, executor_brand_icon, peer_icon,
            runtime_brand_label,
        },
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
            CARD_HEADER_HEIGHT, FONT_SIZE_BODY, FONT_SIZE_DISPLAY, FONT_SIZE_META, FONT_SIZE_MICRO,
            FONT_SIZE_TITLE, FrostPalette, FrostTheme, RADIUS_CHIP, RADIUS_PANEL, RADIUS_ROW,
            RADIUS_SHEET, SHELL_GAP, SHELL_PADDING, StatusTone,
        },
        work_panel::work_panel_card,
    },
};

/// Configuration for [`peer_shell`].
#[derive(Clone, PartialEq)]
pub struct ShellProps {
    pub initial_theme: FrostTheme,
    pub initial_snapshot: Option<RuntimeSnapshot>,
    pub initial_view_mode: ShellViewMode,
    pub initial_work_panel_open: bool,
    pub subscribe_bridge: bool,
}

impl Default for ShellProps {
    fn default() -> Self {
        Self {
            initial_theme: FrostTheme::Paper,
            initial_snapshot: None,
            initial_view_mode: ShellViewMode::Main,
            initial_work_panel_open: true,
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
                        AppCommand::SetViewMode(mode) => {
                            let _ = view_mode.try_set(mode);
                        }
                        AppCommand::SelectBot(idx) => {
                            let snap = snapshot.get_untracked();
                            if let Some(bot) = snap.bots.get(idx) {
                                peek_state.update(RosterPeekState::on_selection_change);
                                let _ = selection
                                    .try_set(Some(RosterSelection::Bot(bot.workspace_id.clone())));
                            }
                        }
                        AppCommand::SelectWorkspace(ws_id) => {
                            peek_state.update(RosterPeekState::on_selection_change);
                            let _ = selection.try_set(Some(RosterSelection::Bot(ws_id)));
                        }
                        AppCommand::SelectGroup(gid) => {
                            peek_state.update(RosterPeekState::on_selection_change);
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
    let subtask_bridge = bridge.clone();
    let roster_callbacks = RosterCallbacks {
        on_select_bot: Rc::new(move |ws_id: String| {
            peek_state.update(RosterPeekState::on_row_click);
            context_menu.set(None);
            show_canvas.set(false);
            selection.set(Some(RosterSelection::Bot(ws_id.clone())));
            select_bot_bridge.send_worker_command(AppCommand::RequestProjection(ws_id));
        }),
        on_select_group: Rc::new(move |gid: String| {
            peek_state.update(RosterPeekState::on_row_click);
            context_menu.set(None);
            show_canvas.set(false);
            selection.set(Some(RosterSelection::Group(gid)));
        }),
        on_select_subtask: Rc::new(move |ws_id: String, matter_id: Option<String>| {
            peek_state.update(RosterPeekState::on_row_click);
            context_menu.set(None);
            show_canvas.set(false);
            selection.set(Some(RosterSelection::Bot(ws_id.clone())));
            highlighted_matter_id.set(matter_id);
            work_panel_open.set(true);
            subtask_bridge.send_worker_command(AppCommand::RequestProjection(ws_id));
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

    let reconnect_bridge = bridge.clone();
    let menu_bridge = bridge.clone();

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
                .and_then(|b| snap.projections.get(&b.workspace_id).cloned());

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
                    web_ref,
                    reconnect_bridge.clone(),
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

                    overlay()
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

            view()
                .flex_1()
                .flex_col()
                .child(root_row)
                .child(peek_overlay)
                .child(menu_overlay)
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
    web_ref: ElementRef,
    reconnect_bridge: Arc<RuntimeBridge>,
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
        view()
            .flex_row()
            .items_center()
            .gap(px(9.0))
            .min_w_0()
            .child(
                view()
                    .w(px(28.0))
                    .h(px(28.0))
                    .rounded(px(8.0))
                    .bg(p.paper_sunken)
                    .items_center()
                    .justify_center()
                    .child(peer_icon(PeerIconName::Users, 14.0, p.graphite_soft)),
            )
            .child(
                text(group.display_title().to_owned())
                    .text_size(px(FONT_SIZE_TITLE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate()
                    .text_color(p.graphite_base),
            )
            .child(peer_icon(PeerIconName::ChevronRight, 13.0, p.graphite_mute))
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
            let retry = reconnect_bridge.clone();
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
        bot_paper_workspace(
            theme,
            locale,
            strings,
            bot,
            snap.custom_avatars
                .get(&bot.workspace_id)
                .map(String::as_str),
            proj_opt,
            work_panel_open,
            highlighted_matter_id,
            dark,
            p,
        )
    } else if let Some(group) = group_opt {
        group_paper_workspace(strings, group, p)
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

#[allow(clippy::too_many_arguments)]
fn bot_paper_workspace(
    theme: Signal<FrostTheme>,
    locale: Locale,
    strings: UiStrings,
    bot: &BotListItem,
    custom_avatar: Option<&str>,
    projection: Option<&ProjectionSnapshot>,
    work_panel_open: Signal<bool>,
    highlighted_matter_id: Signal<Option<String>>,
    dark: bool,
    p: FrostPalette,
) -> View {
    let (exec_kind, manifest_id) = bot.effective_runtime();
    let engine_key = manifest_id.or(exec_kind).unwrap_or("peer");
    let engine_label = runtime_brand_label(engine_key);
    let role_line = bot
        .profile
        .role_summary
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            if bot.is_global() {
                strings.global_bot_identity.to_owned()
            } else {
                engine_label.clone()
            }
        });
    let welcome_body = if bot.is_global() {
        strings.global_welcome_body
    } else {
        strings.project_welcome_body
    };
    let folder_text = if bot.is_global() {
        strings.global_bot_scope.to_owned()
    } else if !bot.path.trim().is_empty() {
        bot.path.clone()
    } else {
        bot.workspace_id.clone()
    };

    let active_matters = projection
        .map(ProjectionSnapshot::active_items)
        .unwrap_or_default();

    let meta_tile = |caption: &'static str, icon_view: View, value: String| {
        view()
            .flex_1()
            .min_w_0()
            .p(px(12.0))
            .rounded(px(RADIUS_SHEET))
            .bg(p.paper_sunken)
            .flex_col()
            .gap(px(6.0))
            .child(
                text(caption)
                    .text_size(px(FONT_SIZE_MICRO))
                    .text_color(p.graphite_soft),
            )
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(7.0))
                    .min_w_0()
                    .child(icon_view)
                    .child(
                        text(value)
                            .text_size(px(FONT_SIZE_META))
                            .font_weight(FontWeight::MEDIUM)
                            .truncate()
                            .flex_1()
                            .text_color(p.graphite_base),
                    ),
            )
    };

    let mut content = view()
        .w_full()
        .max_w(px(640.0))
        .px(px(28.0))
        .py(px(32.0))
        .flex_col()
        .gap(px(22.0))
        // Hero Bot identity block
        .child(
            view()
                .flex_col()
                .items_center()
                .gap(px(12.0))
                .child(bot_avatar_view(
                    bot.avatar_spec(),
                    custom_avatar,
                    68.0,
                    RADIUS_PANEL,
                    dark,
                    bot.mood(),
                    exec_kind,
                    manifest_id,
                    if bot.is_global() {
                        AvatarCornerMarker::GlobalStar
                    } else {
                        AvatarCornerMarker::StatusDot(bot.status_tone())
                    },
                    p.paper_sheet,
                    p,
                ))
                .child(
                    view()
                        .flex_col()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            text(bot.display_name().to_owned())
                                .text_size(px(FONT_SIZE_DISPLAY))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.graphite_base),
                        )
                        .child(
                            text(role_line)
                                .text_size(px(FONT_SIZE_META))
                                .text_color(p.graphite_soft),
                        ),
                )
                .child(
                    text(welcome_body)
                        .text_size(px(FONT_SIZE_BODY))
                        .text_color(p.graphite_soft),
                ),
        )
        // Three calm metadata tiles (zero borders, zero full-bleed horizontal rules)
        .child(
            view()
                .flex_row()
                .gap(px(10.0))
                .child(meta_tile(
                    strings.active_engine_label,
                    executor_brand_icon(exec_kind.unwrap_or("peer"), manifest_id, 15.0, dark),
                    engine_label,
                ))
                .child(meta_tile(
                    strings.project_folder_label,
                    peer_icon(
                        if bot.is_global() {
                            PeerIconName::Globe
                        } else {
                            PeerIconName::Folder
                        },
                        14.0,
                        p.graphite_soft,
                    ),
                    folder_text,
                ))
                .child(meta_tile(
                    strings.active_matters_label,
                    peer_icon(PeerIconName::ListPanel, 14.0, p.graphite_soft),
                    strings.active_matters_count(active_matters.len()),
                )),
        );

    // Authoritative active Matters preview list inside center paper sheet
    if !active_matters.is_empty() {
        let hover_bg = p.paper_hover;
        let mut matter_card = raised_section_card(theme)
            .p(px(14.0))
            .flex_col()
            .gap(px(8.0))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        text(strings.matters_heading)
                            .text_size(px(FONT_SIZE_BODY))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.graphite_base),
                    )
                    .child(
                        text(strings.active_matters_count(active_matters.len()))
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(p.graphite_soft),
                    ),
            );

        for item in active_matters.iter().take(3) {
            let mid = item.matter_id.clone();
            let title = item.display_title(locale).to_owned();
            let detail = item
                .presentation
                .as_ref()
                .and_then(|pr| pr.detail_line.as_ref())
                .map(|d| d.pick(locale).to_owned())
                .unwrap_or_default();
            let badge = item.authoritative_badge(locale).to_owned();
            let tone = item.tone();
            let elapsed = item.formatted_duration();

            matter_card = matter_card.child(
                view()
                    .w_full()
                    .px(px(10.0))
                    .py(px(9.0))
                    .rounded(px(RADIUS_ROW))
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_press(move || {
                        highlighted_matter_id.set(Some(mid.clone()));
                        work_panel_open.set(true);
                    })
                    .label(title.clone())
                    .child(crafted_object_icon(CraftedObjectKind::Matter, 26.0, dark))
                    .child(
                        view()
                            .flex_1()
                            .min_w_0()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                text(title)
                                    .text_size(px(FONT_SIZE_BODY))
                                    .font_weight(FontWeight::MEDIUM)
                                    .truncate()
                                    .text_color(p.graphite_base),
                            )
                            .when(!detail.is_empty(), |v| {
                                v.child(
                                    text(detail)
                                        .text_size(px(FONT_SIZE_MICRO))
                                        .truncate()
                                        .text_color(p.graphite_soft),
                                )
                            }),
                    )
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .flex_shrink_0()
                            .child(status_dot(tone, 6.5, None, p))
                            .when(!badge.is_empty(), |v| {
                                v.child(
                                    text(badge)
                                        .text_size(px(FONT_SIZE_MICRO))
                                        .whitespace_nowrap()
                                        .text_color(p.graphite_soft),
                                )
                            })
                            .when(!elapsed.is_empty(), |v| {
                                v.child(
                                    text(elapsed)
                                        .text_size(px(FONT_SIZE_MICRO))
                                        .whitespace_nowrap()
                                        .text_color(p.graphite_mute),
                                )
                            })
                            .child(peer_icon(PeerIconName::ChevronRight, 13.0, p.graphite_mute)),
                    ),
            );
        }

        content = content.child(matter_card);
    }

    view().flex_1().flex_col().child(
        scroll()
            .flex_1()
            .child(view().w_full().items_center().child(content)),
    )
}

fn group_paper_workspace(strings: UiStrings, group: &GroupChatView, p: FrostPalette) -> View {
    view().flex_1().flex_col().child(
        scroll().flex_1().child(
            view().w_full().items_center().child(
                view()
                    .w_full()
                    .max_w(px(600.0))
                    .px(px(28.0))
                    .py(px(36.0))
                    .flex_col()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        view()
                            .w(px(56.0))
                            .h(px(56.0))
                            .rounded(px(RADIUS_PANEL))
                            .bg(p.paper_sunken)
                            .items_center()
                            .justify_center()
                            .child(peer_icon(PeerIconName::Users, 26.0, p.graphite_soft)),
                    )
                    .child(
                        text(group.display_title().to_owned())
                            .text_size(px(FONT_SIZE_DISPLAY))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.graphite_base),
                    )
                    .child(
                        text(strings.member_count(group.meta.member_bot_ids.len()))
                            .text_size(px(FONT_SIZE_META))
                            .text_color(p.graphite_soft),
                    )
                    .child(
                        text(
                            group
                                .meta
                                .description
                                .clone()
                                .unwrap_or_else(|| strings.group_welcome_body.to_owned()),
                        )
                        .text_size(px(FONT_SIZE_BODY))
                        .text_color(p.graphite_soft),
                    ),
            ),
        ),
    )
}
