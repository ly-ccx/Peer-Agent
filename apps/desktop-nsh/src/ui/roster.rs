//! Complete 1:1 `WorkspaceRoster` sidebar column:
//! - Top chrome utility bar (`sidebar_top_utilbar`)
//! - Pinned cat tiles (`pinOrder.ts`, global `Peer` pinned first with golden star & blank Peer Core sky)
//! - Regular Bot rows (`BotRow.tsx`, 36pt cat avatar + external engine badge + attention capsule + stripped preview)
//! - Expandable active subtask trees (`PinnedSidebarSubtasks.tsx` / `SidebarSubtaskDisclosure.tsx`)
//! - Collapsible `群聊` section (`group.chat.list`)
//! - Bottom `BotSidebarTools` footer (`设置`, `用量`, `远程`, `v0.1.0-rc.55`)

#![forbid(unsafe_code)]

use std::{collections::HashSet, rc::Rc};

use nsh_core::{
    element::{ElementRef, View, scroll, spawn},
    geometry::{Point, Points, px},
    prelude::*,
};

use crate::{
    rpc::{BotListItem, BotListSession, GroupChatView},
    state::RuntimeSnapshot,
    ui::{
        cat_avatar::{AvatarCornerMarker, bot_avatar_view},
        controls::{empty_state, status_dot},
        i18n::UiStrings,
        icons::{PeerIconName, peer_icon},
        roster_menu::RosterEntryKind,
        sidebar_tools::{
            SidebarFooterActions, SidebarTopActions, sidebar_footer_tools, sidebar_top_utilbar,
        },
        theme::{
            FONT_SIZE_BODY, FONT_SIZE_META, FONT_SIZE_MICRO, FrostPalette, FrostTheme, RADIUS_CHIP,
            RADIUS_INSET, RADIUS_PANEL, RADIUS_PILL, RADIUS_ROW, SIDEBAR_GUTTER, StatusTone,
        },
    },
};

/// Active selection target in `WorkspaceRoster`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RosterSelection {
    Bot(String),
    Group(String),
}

/// Request emitted when right-clicking a Bot or Group row to open `RosterContextMenu`.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextMenuRequest {
    pub kind: RosterEntryKind,
    pub id: String,
    pub roster_key: String,
    pub position: Point<Points>,
}

/// Callback bundle wired by `shell.rs` into `WorkspaceRoster`.
#[derive(Clone)]
pub struct RosterCallbacks {
    pub on_select_bot: Rc<dyn Fn(String)>,
    pub on_select_group: Rc<dyn Fn(String)>,
    pub on_select_subtask: Rc<dyn Fn(String, Option<String>)>,
    pub on_pointer_down_item: Rc<dyn Fn()>,
    pub on_hover_enter_item: Rc<dyn Fn(String, f32)>,
    pub on_hover_leave_item: Rc<dyn Fn()>,
    pub on_open_context_menu: Rc<dyn Fn(ContextMenuRequest)>,
    pub on_toggle_sidebar: Rc<dyn Fn()>,
    pub on_new_bot: Rc<dyn Fn()>,
    pub on_new_group: Rc<dyn Fn()>,
    pub on_nav_back: Rc<dyn Fn()>,
    pub on_nav_forward: Rc<dyn Fn()>,
    pub on_open_settings: Rc<dyn Fn()>,
    pub on_open_usage: Rc<dyn Fn()>,
    pub on_open_remote: Rc<dyn Fn()>,
    pub on_open_updates: Rc<dyn Fn()>,
}

#[derive(Clone, Copy)]
struct Drag {
    list: ElementRef,
    area: ElementRef,
    active: Signal<Option<(String, f32, f32)>>,
}
impl Drag {
    fn new() -> Self {
        Self {
            list: element_ref(),
            area: element_ref(),
            active: signal(None),
        }
    }
    fn dock(self, v: View, p: FrostPalette) -> View {
        v.element_ref(&self.area)
            .rounded(px(RADIUS_PANEL))
            .bg(move || {
                if self.active.get().is_some() {
                    p.control_hover
                } else {
                    p.chrome_canvas.opacity(0.)
                }
            })
    }
    fn feedback(self, theme: Signal<FrostTheme>) -> View {
        view()
            .absolute()
            .left(px(0.))
            .top(px(0.))
            .w_full()
            .h_full()
            .pointer_events(nsh_core::PointerEvents::None)
            .child(dynamic(move || {
                let Some((label, x, y)) = self.active.get() else {
                    return view();
                };
                let p = theme.get().palette();
                view()
                    .absolute()
                    .left(px(x + 10.))
                    .top(px(y + 6.))
                    .rounded(px(RADIUS_ROW))
                    .px(px(10.))
                    .py(px(6.))
                    .bg(p.paper_raised)
                    .child(text(label).text_color(p.graphite_base).whitespace_nowrap())
            }))
    }
    fn bind(self, v: View, bot: &BotListItem, pins: &[String]) -> View {
        if bot.is_global() {
            return v;
        }
        let key = bot.roster_key();
        let pins = pins.to_vec();
        let name = bot.display_name().to_owned();
        let dispatch = use_context::<super::shell_wave4::SettingsDispatch>();
        let track = move |e: &ResponderEvent| {
            self.active
                .set(Some((name.clone(), e.page.x.0, e.page.y.0)))
        };
        v.claim_touches(TouchClaim::on_move().ask(|r: &ClaimRequest| {
            let d = r.event.gesture.delta;
            if d.x.0.hypot(d.y.0) >= 6. {
                r.claim();
            }
        }))
        .keep_touches(true)
        .on_responder_grant(track.clone())
        .on_responder_move(track)
        .on_responder_terminate(move |_: &ResponderEvent| self.active.set(None))
        .on_responder_release(move |e: &ResponderEvent| {
            self.active.set(None);
            let Some(dispatch) = dispatch.clone() else {
                return;
            };
            let key = key.clone();
            let pins = pins.clone();
            let page = e.page;
            spawn(async move {
                let Some(list) = self.list.measure().await else {
                    return;
                };
                let Some(area) = self.area.measure().await else {
                    return;
                };
                let x = page.x.0 - list.page.x.0;
                let y = page.y.0 - list.page.y.0;
                if x < 0. || y < 0. || x > list.frame.size.width.0 || y > list.frame.size.height.0 {
                    return;
                }
                let dx = (page.x.0 - area.page.x.0).max(0.);
                let dy = (page.y.0 - area.page.y.0).max(0.);
                let mut next = pins.clone();
                if dy <= area.frame.size.height.0 + 4. {
                    let cols = pins.len().clamp(1, 3);
                    let width = (area.frame.size.width.0 - 20.).max(1.) / cols as f32;
                    let rows = pins.len().div_ceil(cols).max(1);
                    let row = (dy * rows as f32 / area.frame.size.height.0.max(1.)) as usize;
                    let slot = row * cols + (((dx - 10.) / width + 0.5) as usize).min(cols);
                    next = move_pin(&pins, &key, pins.get(slot.max(1)).map(String::as_str));
                } else {
                    next.retain(|id| *id != key);
                }
                if next != pins {
                    (dispatch.0)(crate::state::AppCommand::SavePins(next));
                }
            });
        })
    }
}

/// Resolves visible pinned keys (`pinOrder.ts#visiblePins` 1:1):
/// keeps existing pins that are available and guarantees global `Peer` sits first
/// when `global_pinned` is true.
pub fn visible_pins(
    order: &[String],
    available: &HashSet<String>,
    global_id: Option<&str>,
    global_pinned: bool,
) -> Vec<String> {
    let mut pins: Vec<String> = order
        .iter()
        .filter(|id| {
            available.contains(id.as_str()) && (global_id != Some(id.as_str()) || global_pinned)
        })
        .cloned()
        .collect();

    if let Some(gid) = global_id
        && global_pinned
        && available.contains(gid)
    {
        pins.retain(|k| k != gid);
        pins.insert(0, gid.to_owned());
    }
    pins
}

/// Moves a pinned item before `before` (or to the end when `before` is `None`),
/// matching `pinOrder.ts#movePin`.
pub fn move_pin(order: &[String], id: &str, before: Option<&str>) -> Vec<String> {
    if before == Some(id) {
        return order.to_vec();
    }
    let mut remaining: Vec<String> = order.iter().filter(|k| k.as_str() != id).cloned().collect();
    let idx = before
        .and_then(|target| remaining.iter().position(|k| k == target))
        .unwrap_or(remaining.len());
    remaining.insert(idx, id.to_owned());
    remaining
}

// Match formatBotListTime in the previous desktop shell, using local calendar days.
fn roster_time(raw: &str, today: chrono::NaiveDate) -> String {
    let Ok(date) = chrono::DateTime::parse_from_rfc3339(raw.trim()) else {
        return String::new();
    };
    let local = date.with_timezone(&chrono::Local);
    local
        .format(if local.date_naive() == today {
            "%H:%M"
        } else {
            "%-m/%-d"
        })
        .to_string()
}

pub fn bot_preview(bot: &BotListItem, strings: UiStrings) -> String {
    if bot
        .last_preview_card
        .as_ref()
        .is_some_and(|card| card.kind == "agent_unavailable")
        || (bot.last_preview_card.is_none() && bot.preview.trim() == "Agent unavailable")
    {
        if bot.state.running > 0 {
            return if strings.locale.is_zh() {
                "正在处理…"
            } else {
                "Working…"
            }
            .into();
        }
        return strings.agent_unavailable.to_owned();
    }
    strip_preview_markdown(&bot.preview)
}

/// Drops lightweight markdown markers from sidebar/peek preview text without
/// turning the preview into a full markdown renderer (`rosterPreviewFormat.ts`).
pub fn strip_preview_markdown(raw: &str) -> String {
    let mut cleaned = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    let mut in_fence = false;

    while let Some(ch) = chars.next() {
        if ch == '`' && chars.peek() == Some(&'`') {
            let mut lookahead = chars.clone();
            lookahead.next();
            if lookahead.peek() == Some(&'`') {
                chars.next();
                chars.next();
                in_fence = !in_fence;
                cleaned.push(' ');
                continue;
            }
        }
        if in_fence {
            continue;
        }
        if ch == '`' {
            continue;
        }
        if ch == '!' && chars.peek() == Some(&'[') {
            continue;
        }
        if ch == '[' {
            let mut label = String::new();
            let mut found_close = false;
            for inner in chars.by_ref() {
                if inner == ']' {
                    found_close = true;
                    break;
                }
                label.push(inner);
            }
            if found_close && chars.peek() == Some(&'(') {
                chars.next();
                for inner in chars.by_ref() {
                    if inner == ')' {
                        break;
                    }
                }
                cleaned.push_str(&label);
            } else {
                cleaned.push('[');
                cleaned.push_str(&label);
                if found_close {
                    cleaned.push(']');
                }
            }
            continue;
        }
        if ch == '*' || ch == '_' {
            continue;
        }
        cleaned.push(ch);
    }

    // Strip leading ATX headings / blockquotes per line and collapse whitespace.
    let mut out = String::with_capacity(cleaned.len());
    for line in cleaned.lines() {
        let trimmed = line
            .trim_start()
            .trim_start_matches('#')
            .trim_start_matches('>')
            .trim();
        if trimmed.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        for word in trimmed.split_whitespace() {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
            out.push_str(word);
        }
    }
    out.trim().to_owned()
}

/// Renders the full left-rail `WorkspaceRoster` column (`264pt` wide, transparent over
/// `chrome_canvas`, zero shadows on list rows, zero full-bleed horizontal rules).
#[allow(clippy::too_many_arguments)]
pub fn workspace_roster(
    theme: Signal<FrostTheme>,
    snapshot: Signal<RuntimeSnapshot>,
    selection: Signal<Option<RosterSelection>>,
    pin_order: Signal<Vec<String>>,
    expanded_subtasks: Signal<HashSet<String>>,
    groups_expanded: Signal<bool>,
    search_open: Signal<bool>,
    callbacks: RosterCallbacks,
) -> View {
    let drag = Drag::new();
    let top_cb = callbacks.clone();
    let footer_cb = callbacks.clone();

    let panel = super::columns::current();
    view()
        .test_id("workspace-roster")
        .bg(move || super::surface_effects::panel_fill(theme.get(), false))
        .style_with(move |s| s.w(px(panel.left())))
        .flex_shrink_0()
        .flex_col()
        .child(dynamic(move || {
            let snap = snapshot.get();
            let strings = UiStrings::for_locale(crate::ui::i18n::Locale::from_code(&snap.locale));
            let c1 = top_cb.on_toggle_sidebar.clone();
            let c2 = top_cb.on_nav_back.clone();
            let c3 = top_cb.on_nav_forward.clone();
            let c4 = top_cb.on_new_bot.clone();
            sidebar_top_utilbar(
                theme,
                strings,
                search_open,
                snap.bots.len() + snap.groups.len() > 1,
                SidebarTopActions {
                    on_toggle_sidebar: Box::new(move || c1()),
                    on_toggle_search: Box::new(move || search_open.update(|v| *v = !*v)),
                    on_nav_back: Box::new(move || c2()),
                    on_nav_forward: Box::new(move || c3()),
                    on_new_bot: Box::new(move || c4()),
                },
            )
        }))
        .child(
            scroll().flex_1().element_ref(&drag.list).child(
                view()
                    .px(px(SIDEBAR_GUTTER))
                    .pb(px(8.0))
                    .flex_col()
                    .gap(px(8.0))
                    .child(dynamic(move || {
                        let snap = snapshot.get();
                        let p = crate::ui::surface_effects::sidebar(theme.get());
                        let dark = theme.get().is_dark();
                        let strings =
                            UiStrings::for_locale(crate::ui::i18n::Locale::from_code(&snap.locale));
                        let current_sel = selection.get();
                        let expanded_set = expanded_subtasks.get();
                        let current_pins = pin_order.get();

                        if snap.bots.is_empty() && snap.groups.is_empty() {
                            return empty_state(
                                theme,
                                PeerIconName::AgentOrbit,
                                strings.empty_roster_title,
                                strings.empty_roster_body,
                            );
                        }

                        let mut available: HashSet<String> =
                            snap.bots.iter().map(BotListItem::roster_key).collect();
                        for g in &snap.groups {
                            available.insert(g.roster_key());
                        }
                        let global_key = snap
                            .bots
                            .iter()
                            .find(|b| b.is_global())
                            .map(BotListItem::roster_key);

                        let effective_pin_order = if current_pins.is_empty() {
                            snap.pin_order.clone()
                        } else {
                            current_pins
                        };

                        let pins = visible_pins(
                            &effective_pin_order,
                            &available,
                            global_key.as_deref(),
                            snap.global_pinned,
                        );
                        let pin_set: HashSet<&str> = pins.iter().map(String::as_str).collect();

                        let mut container = view().flex_col().gap(px(10.0));

                        // ── 1. Pinned Cat Tiles Section ──
                        let pinned_bots: Vec<&BotListItem> = pins
                            .iter()
                            .filter_map(|key| snap.bots.iter().find(|b| b.roster_key() == *key))
                            .collect();

                        if !pinned_bots.is_empty() {
                            let is_single_hero = pinned_bots.len() == 1;
                            let mut pin_block = view().w_full().flex_col().gap(px(4.0));

                            if is_single_hero {
                                let bot = pinned_bots[0];
                                let is_selected = current_sel
                                    == Some(RosterSelection::Bot(bot.workspace_id.clone()));
                                pin_block = pin_block.child(
                                    drag.bind(
                                        pinned_hero_tile(
                                            bot,
                                            snap.custom_avatars
                                                .get(&bot.workspace_id)
                                                .map(String::as_str),
                                            is_selected,
                                            dark,
                                            p,
                                            &callbacks,
                                        ),
                                        bot,
                                        &pins,
                                    ),
                                );
                                // Show active subtasks for the pinned Global Peer bot cleanly below.
                                if !bot.active_sessions.is_empty()
                                    && (is_selected || expanded_set.contains(&bot.workspace_id))
                                {
                                    pin_block = pin_block.child(subtask_tree(
                                        bot,
                                        &bot.active_sessions,
                                        expanded_set.contains(&bot.workspace_id),
                                        expanded_subtasks,
                                        strings,
                                        p,
                                        &callbacks,
                                    ));
                                }
                            } else {
                                let cols = pinned_bots.len().min(3);
                                for line in pinned_bots.chunks(cols) {
                                    let mut grid = view().w_full().flex_row().gap(px(4.0));
                                    for bot in line {
                                        let is_selected = current_sel
                                            == Some(RosterSelection::Bot(bot.workspace_id.clone()));
                                        let tile = pinned_grid_tile(
                                            bot,
                                            snap.custom_avatars
                                                .get(&bot.workspace_id)
                                                .map(String::as_str),
                                            is_selected,
                                            dark,
                                            p,
                                            &callbacks,
                                        );
                                        grid = grid.child(drag.bind(tile, bot, &pins));
                                    }
                                    for _ in line.len()..cols {
                                        grid = grid.child(view().flex_1());
                                    }
                                    pin_block = pin_block.child(grid);
                                }
                            }

                            let plate =
                                super::surface_effects::pinned_plate(pin_block, theme.get());
                            container = container.child(drag.dock(view().w_full(), p).child(plate));
                        } else {
                            container = container.child(drag.dock(view().h(px(32.)), p));
                        }

                        // ── 2. Regular Unpinned Bot Rows + Active Subtask Trees ──
                        let regular_bots: Vec<&BotListItem> = snap
                            .bots
                            .iter()
                            .filter(|b| !pin_set.contains(b.roster_key().as_str()))
                            .collect();

                        if !regular_bots.is_empty() {
                            let mut list = view().flex_col().gap(px(3.0));
                            for bot in regular_bots {
                                let is_selected = current_sel
                                    == Some(RosterSelection::Bot(bot.workspace_id.clone()));
                                let show_tasks = !bot.active_sessions.is_empty()
                                    && (is_selected
                                        || expanded_set.contains(&bot.workspace_id)
                                        || bot.state.needs_you > 0);
                                let row_view = regular_bot_row(
                                    bot,
                                    snap.custom_avatars
                                        .get(&bot.workspace_id)
                                        .map(String::as_str),
                                    is_selected,
                                    dark,
                                    strings,
                                    p,
                                    &callbacks,
                                );
                                list = list.child(drag.bind(row_view, bot, &pins));
                                if show_tasks {
                                    list = list.child(subtask_tree(
                                        bot,
                                        &bot.active_sessions,
                                        expanded_set.contains(&bot.workspace_id),
                                        expanded_subtasks,
                                        strings,
                                        p,
                                        &callbacks,
                                    ));
                                }
                            }
                            container = container.child(list);
                        }

                        // ── 3. Collapsible `群聊` Section ──
                        container = container.child(group_chat_section(
                            &snap.groups,
                            &current_sel,
                            groups_expanded,
                            strings,
                            p,
                            &callbacks,
                        ));

                        container
                    })),
            ),
        )
        .child(drag.feedback(theme))
        .child(dynamic(move || {
            let snap = snapshot.get();
            let loc = crate::ui::i18n::Locale::from_code(&snap.locale);
            let strings = UiStrings::for_locale(loc);
            let s1 = footer_cb.on_open_settings.clone();
            let s2 = footer_cb.on_open_usage.clone();
            let s3 = footer_cb.on_open_remote.clone();
            let s4 = footer_cb.on_open_updates.clone();
            sidebar_footer_tools(
                theme,
                strings,
                &snap.updater_state,
                loc.is_zh(),
                SidebarFooterActions {
                    on_settings: Box::new(move || s1()),
                    on_usage: Box::new(move || s2()),
                    on_remote: Box::new(move || s3()),
                    on_open_updates: Box::new(move || s4()),
                },
            )
        }))
}

/// Single-pin centered hero tile (`ws-pins` single-pin layout, `60pt` cat avatar + centered name).
fn pinned_hero_tile(
    bot: &BotListItem,
    custom_avatar: Option<&str>,
    is_selected: bool,
    dark: bool,
    p: FrostPalette,
    cb: &RosterCallbacks,
) -> View {
    let ws_id = bot.workspace_id.clone();
    let ws_id_menu = ws_id.clone();
    let roster_key = bot.roster_key();
    let hover_key = roster_key.clone();
    let title = bot.display_name().to_owned();
    let badge = crate::ui::runtime_fields::RuntimeFields::badge(bot);
    let avatar_bot = bot.clone();
    let custom_avatar = custom_avatar.map(str::to_owned);
    let ring_color = if is_selected {
        if dark { p.control_fill } else { p.paper_raised }
    } else {
        p.chrome_canvas
    };

    let on_select = cb.on_select_bot.clone();
    let on_down = cb.on_pointer_down_item.clone();
    let on_enter = cb.on_hover_enter_item.clone();
    let on_leave = cb.on_hover_leave_item.clone();
    let on_menu = cb.on_open_context_menu.clone();
    let hover_bg = p.chrome_glass_hover;
    let active_bg = p.chrome_active;
    let ring = p.focus_ring;

    view()
        .role(AccessibilityRole::Button)
        .w_full()
        .py(px(10.0))
        .px(px(10.0))
        .rounded(px(RADIUS_PANEL))
        .flex_col()
        .items_center()
        .gap(px(7.0))
        .cursor_pointer()
        .origin_center()
        .transition_colors()
        .duration(move || {
            if crate::ui::motion::reduced() {
                0.0_f32
            } else {
                100.0_f32
            }
        })
        .ease_out()
        .test_id("pinned-cat")
        .when(!is_selected, |v| v.hover(move |s| s.bg(hover_bg)))
        .active(move |s| {
            let s = s.bg(active_bg);
            if crate::ui::motion::reduced() {
                s
            } else {
                s.scale(0.985)
            }
        })
        .focus_visible(move |s| {
            s.outline(px(2.0))
                .outline_offset(px(1.0))
                .outline_color(ring)
        })
        .on_press_down(move || on_down())
        .on_press(move || on_select(ws_id.clone()))
        .on_mouse_enter(move |ev: &nsh_core::MouseEvent| {
            on_enter(hover_key.clone(), ev.page_position.y.0 - ev.position.y.0)
        })
        .on_mouse_leave(move |_: &nsh_core::MouseEvent| on_leave())
        .on_context_menu(move |ev: &nsh_core::ContextMenuEvent| {
            on_menu(ContextMenuRequest {
                kind: RosterEntryKind::Bot,
                id: ws_id_menu.clone(),
                roster_key: roster_key.clone(),
                position: ev.page_position,
            });
        })
        .label(title.clone())
        .child(dynamic(move || {
            let (exec_kind, manifest_id) = badge.get();
            let bot = &avatar_bot;
            bot_avatar_view(
                bot.avatar_spec(),
                custom_avatar.as_deref(),
                60.0,
                16.0,
                dark,
                bot.mood(),
                exec_kind.as_deref(),
                manifest_id.as_deref(),
                if bot.is_global() {
                    AvatarCornerMarker::GlobalStar
                } else {
                    AvatarCornerMarker::StatusDot(bot.status_tone())
                },
                ring_color,
                p,
            )
        }))
        .child(
            text(title)
                .text_size(px(FONT_SIZE_BODY))
                .font_weight(FontWeight::SEMIBOLD)
                .truncate()
                .text_color(p.graphite_base),
        )
}

/// Compact pinned tile used when 2 or more Bots are pinned (`52pt` cat avatar).
fn pinned_grid_tile(
    bot: &BotListItem,
    custom_avatar: Option<&str>,
    is_selected: bool,
    dark: bool,
    p: FrostPalette,
    cb: &RosterCallbacks,
) -> View {
    let ws_id = bot.workspace_id.clone();
    let ws_id_menu = ws_id.clone();
    let roster_key = bot.roster_key();
    let hover_key = roster_key.clone();
    let title = bot.display_name().to_owned();
    let badge = crate::ui::runtime_fields::RuntimeFields::badge(bot);
    let avatar_bot = bot.clone();
    let custom_avatar = custom_avatar.map(str::to_owned);
    let ring_color = if is_selected {
        if dark { p.control_fill } else { p.paper_raised }
    } else {
        p.chrome_canvas
    };

    let on_select = cb.on_select_bot.clone();
    let on_down = cb.on_pointer_down_item.clone();
    let on_enter = cb.on_hover_enter_item.clone();
    let on_leave = cb.on_hover_leave_item.clone();
    let on_menu = cb.on_open_context_menu.clone();
    let hover_bg = p.chrome_glass_hover;
    let active_bg = p.chrome_active;
    let ring = p.focus_ring;

    view()
        .role(AccessibilityRole::Button)
        .flex_1()
        .min_w_0()
        .py(px(8.0))
        .px(px(4.0))
        .rounded(px(RADIUS_INSET))
        .flex_col()
        .items_center()
        .gap(px(5.0))
        .cursor_pointer()
        .origin_center()
        .transition_colors()
        .duration(move || {
            if crate::ui::motion::reduced() {
                0.0_f32
            } else {
                100.0_f32
            }
        })
        .ease_out()
        .test_id("pinned-cat")
        .bg(super::surface_effects::pin_highlight(dark, is_selected))
        .when(!is_selected, |v| v.hover(move |s| s.bg(hover_bg)))
        .active(move |s| {
            let s = s.bg(active_bg);
            if crate::ui::motion::reduced() {
                s
            } else {
                s.scale(0.985)
            }
        })
        .focus_visible(move |s| {
            s.outline(px(2.0))
                .outline_offset(px(1.0))
                .outline_color(ring)
        })
        .on_press_down(move || on_down())
        .on_press(move || on_select(ws_id.clone()))
        .on_mouse_enter(move |ev: &nsh_core::MouseEvent| {
            on_enter(hover_key.clone(), ev.page_position.y.0 - ev.position.y.0)
        })
        .on_mouse_leave(move |_: &nsh_core::MouseEvent| on_leave())
        .on_context_menu(move |ev: &nsh_core::ContextMenuEvent| {
            on_menu(ContextMenuRequest {
                kind: RosterEntryKind::Bot,
                id: ws_id_menu.clone(),
                roster_key: roster_key.clone(),
                position: ev.page_position,
            });
        })
        .label(title.clone())
        .child(dynamic(move || {
            let (exec_kind, manifest_id) = badge.get();
            let bot = &avatar_bot;
            bot_avatar_view(
                bot.avatar_spec(),
                custom_avatar.as_deref(),
                52.0,
                14.0,
                dark,
                bot.mood(),
                exec_kind.as_deref(),
                manifest_id.as_deref(),
                if bot.is_global() {
                    AvatarCornerMarker::GlobalStar
                } else {
                    AvatarCornerMarker::StatusDot(bot.status_tone())
                },
                ring_color,
                p,
            )
        }))
        .child(
            text(title)
                .text_size(px(FONT_SIZE_MICRO))
                .font_weight(FontWeight::MEDIUM)
                .truncate()
                .text_color(p.graphite_base),
        )
}

/// Regular Bot row (`BotRow.tsx` 1:1): `36pt` cat avatar, name, right timestamp or
/// borderless `BotAttentionBadge` capsule, 1-line stripped preview, zero shadow.
fn regular_bot_row(
    bot: &BotListItem,
    custom_avatar: Option<&str>,
    is_selected: bool,
    dark: bool,
    strings: UiStrings,
    p: FrostPalette,
    cb: &RosterCallbacks,
) -> View {
    let ws_id = bot.workspace_id.clone();
    let ws_id_menu = ws_id.clone();
    let roster_key = bot.roster_key();
    let hover_key = roster_key.clone();
    let title = bot.display_name().to_owned();
    let badge = crate::ui::runtime_fields::RuntimeFields::badge(bot);
    let avatar_bot = bot.clone();
    let custom_avatar = custom_avatar.map(str::to_owned);

    let preview_clean = bot_preview(bot, strings);
    let preview_text = if !preview_clean.is_empty() {
        preview_clean
    } else if let Some(first_task) = bot.active_sessions.first() {
        format!("{}{}", strings.working_prefix, first_task.title)
    } else {
        strings.no_preview.to_owned()
    };

    let ring_color = if is_selected {
        if dark { p.control_fill } else { p.paper_raised }
    } else {
        p.chrome_canvas
    };

    let right_meta: View = if bot.state.needs_you > 0 {
        attention_capsule(bot.state.needs_you, p)
    } else if let Some(ref ts) = bot.last_active_at
        && !ts.trim().is_empty()
    {
        view().child(
            text(roster_time(ts, chrono::Local::now().date_naive()))
                .text_size(px(FONT_SIZE_MICRO))
                .whitespace_nowrap()
                .text_color(p.graphite_mute),
        )
    } else {
        view()
    };

    let on_select = cb.on_select_bot.clone();
    let on_down = cb.on_pointer_down_item.clone();
    let on_enter = cb.on_hover_enter_item.clone();
    let on_leave = cb.on_hover_leave_item.clone();
    let on_menu = cb.on_open_context_menu.clone();
    let hover_bg = p.chrome_glass_hover;
    let active_bg = p.chrome_active;
    let ring = p.focus_ring;

    view()
        .role(AccessibilityRole::Button)
        .test_id(&format!("roster-row-{hover_key}"))
        .w_full()
        .px(px(8.0))
        .py(px(7.0))
        .rounded(px(11.))
        .when(is_selected, |v| {
            v.shadow(super::theme::rim(if dark {
                FrostTheme::Obsidian
            } else {
                FrostTheme::Paper
            }))
        })
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .cursor_pointer()
        .origin_center()
        .transition_colors()
        .duration(move || {
            if crate::ui::motion::reduced() {
                0.0_f32
            } else {
                100.0_f32
            }
        })
        .ease_out()
        .bg(if is_selected {
            p.row_active_bg
        } else {
            p.chrome_canvas.opacity(0.0)
        })
        .when(!is_selected, |v| v.hover(move |s| s.bg(hover_bg)))
        .active(move |s| {
            let s = s.bg(active_bg);
            if crate::ui::motion::reduced() {
                s
            } else {
                s.scale(0.988)
            }
        })
        .focus_visible(move |s| {
            s.outline(px(2.0))
                .outline_offset(px(1.0))
                .outline_color(ring)
        })
        .on_press_down(move || on_down())
        .on_press(move || on_select(ws_id.clone()))
        .on_mouse_enter(move |ev: &nsh_core::MouseEvent| {
            on_enter(hover_key.clone(), ev.page_position.y.0 - ev.position.y.0)
        })
        .on_mouse_leave(move |_: &nsh_core::MouseEvent| on_leave())
        .on_context_menu(move |ev: &nsh_core::ContextMenuEvent| {
            on_menu(ContextMenuRequest {
                kind: RosterEntryKind::Bot,
                id: ws_id_menu.clone(),
                roster_key: roster_key.clone(),
                position: ev.page_position,
            });
        })
        .label(title.clone())
        .child(dynamic(move || {
            let (exec_kind, manifest_id) = badge.get();
            let bot = &avatar_bot;
            bot_avatar_view(
                bot.avatar_spec(),
                custom_avatar.as_deref(),
                36.0,
                RADIUS_ROW,
                dark,
                bot.mood(),
                exec_kind.as_deref(),
                manifest_id.as_deref(),
                AvatarCornerMarker::StatusDot(bot.status_tone()),
                ring_color,
                p,
            )
        }))
        .child(
            view()
                .flex_1()
                .min_w_0()
                .flex_col()
                .gap(px(2.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .child(
                            text(title)
                                .min_w(px(72.))
                                .text_size(px(FONT_SIZE_BODY))
                                .font_weight(FontWeight::SEMIBOLD)
                                .truncate()
                                .flex_1()
                                .text_color(p.graphite_base),
                        )
                        .child(right_meta),
                )
                .child(
                    text(preview_text)
                        .text_size(px(FONT_SIZE_MICRO))
                        .truncate()
                        .text_color(p.graphite_soft),
                ),
        )
}

/// Borderless warm-amber attention capsule (`BotAttentionBadge.tsx` 1:1, SVG icon + count).
fn attention_capsule(count: u32, p: FrostPalette) -> View {
    view()
        .px(px(6.0))
        .py(px(2.0))
        .rounded(px(RADIUS_PILL))
        .bg(p.attention_bg)
        .flex_row()
        .items_center()
        .gap(px(3.0))
        .flex_shrink_0()
        .child(peer_icon(PeerIconName::Warning, 10.5, p.attention_fg))
        .child(
            text(count.to_string())
                .text_size(px(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.attention_fg),
        )
}

/// Expandable active subtask tree (`PinnedSidebarSubtasks.tsx` + `SidebarSubtaskDisclosure.tsx`):
/// vertical hairline guide on left + up to 3 active subtask items with dot, title, and elapsed.
fn subtask_tree(
    bot: &BotListItem,
    sessions: &[BotListSession],
    expanded_all: bool,
    expanded_subtasks: Signal<HashSet<String>>,
    strings: UiStrings,
    p: FrostPalette,
    cb: &RosterCallbacks,
) -> View {
    let limit = if expanded_all { sessions.len() } else { 3 };
    let visible = &sessions[..sessions.len().min(limit)];
    let hidden_count = sessions.len().saturating_sub(visible.len());
    let hover_bg = p.chrome_glass_hover;
    let active_bg = p.chrome_active;
    let ring = p.focus_ring;

    let mut rows = view().flex_1().min_w_0().flex_col().gap(px(2.0));
    for sess in visible {
        let ws_id = bot.workspace_id.clone();
        let matter_id = sess.matter_id.clone();
        let on_subtask = cb.on_select_subtask.clone();
        let on_down = cb.on_pointer_down_item.clone();
        let tone = sess.status_tone();
        let elapsed_fallback = sess.elapsed_label.clone().unwrap_or_default();
        let elapsed_sig = matter_id.as_deref().and_then(|mid| {
            use_context::<super::runtime_fields::RuntimeFields>().map(|f| f.matter_elapsed(mid))
        });

        rows = rows.child(
            view()
                .role(AccessibilityRole::Button)
                .h(px(24.0))
                .px(px(6.0))
                .rounded(px(RADIUS_CHIP))
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .cursor_pointer()
                .origin_center()
                .transition_colors()
                .duration(move || {
                    if crate::ui::motion::reduced() {
                        0.0_f32
                    } else {
                        100.0_f32
                    }
                })
                .ease_out()
                .hover(move |s| s.bg(hover_bg))
                .active(move |s| {
                    let s = s.bg(active_bg);
                    if crate::ui::motion::reduced() {
                        s
                    } else {
                        s.scale(0.988)
                    }
                })
                .focus_visible(move |s| {
                    s.outline(px(2.0))
                        .outline_offset(px(1.0))
                        .outline_color(ring)
                })
                .on_press_down(move || on_down())
                .on_press(move || on_subtask(ws_id.clone(), matter_id.clone()))
                .label(sess.title.clone())
                .child(status_dot(tone, 6.0, None, p))
                .child(
                    text(sess.title.clone())
                        .text_size(px(FONT_SIZE_MICRO))
                        .truncate()
                        .flex_1()
                        .text_color(if tone == StatusTone::Warning {
                            p.graphite_base
                        } else {
                            p.graphite_soft
                        }),
                )
                .child(
                    text(move || {
                        elapsed_sig
                            .map(|s| s.get())
                            .unwrap_or_else(|| elapsed_fallback.clone())
                    })
                    .text_size(px(10.5))
                    .whitespace_nowrap()
                    .text_color(p.graphite_mute),
                ),
        );
    }

    if hidden_count > 0 {
        let ws_toggle = bot.workspace_id.clone();
        let more_label = strings.more_subtasks(hidden_count);
        rows = rows.child(
            view()
                .role(AccessibilityRole::Button)
                .h(px(22.0))
                .px(px(6.0))
                .rounded(px(RADIUS_CHIP))
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .cursor_pointer()
                .origin_center()
                .transition_colors()
                .duration(move || {
                    if crate::ui::motion::reduced() {
                        0.0_f32
                    } else {
                        100.0_f32
                    }
                })
                .ease_out()
                .hover(move |s| s.bg(hover_bg))
                .active(move |s| {
                    let s = s.bg(active_bg);
                    if crate::ui::motion::reduced() {
                        s
                    } else {
                        s.scale(0.985)
                    }
                })
                .focus_visible(move |s| {
                    s.outline(px(2.0))
                        .outline_offset(px(1.0))
                        .outline_color(ring)
                })
                .label(more_label.clone())
                .on_press(move || {
                    expanded_subtasks.update(|set| {
                        set.insert(ws_toggle.clone());
                    });
                })
                .child(peer_icon(PeerIconName::ChevronDown, 11.0, p.graphite_mute))
                .child(
                    text(more_label)
                        .text_size(px(10.5))
                        .text_color(p.graphite_mute),
                ),
        );
    }

    view()
        .pl(px(22.0))
        .pr(px(4.0))
        .py(px(2.0))
        .flex_row()
        .gap(px(8.0))
        .child(
            view()
                .w(px(1.5))
                .rounded(px(RADIUS_PILL))
                .bg(p.hairline_strong),
        )
        .child(rows)
}

/// Collapsible `群聊` section (`WorkspaceRoster.tsx`): chevron + title + `+` button,
/// followed by group chat rows from Core `group.chat.list`.
fn group_chat_section(
    groups: &[GroupChatView],
    selection: &Option<RosterSelection>,
    groups_expanded: Signal<bool>,
    strings: UiStrings,
    p: FrostPalette,
    cb: &RosterCallbacks,
) -> View {
    let expanded = groups_expanded.get();
    let on_new_group = cb.on_new_group.clone();
    let hover_bg = p.chrome_glass_hover;
    let active_bg = p.chrome_active;
    let ring = p.focus_ring;

    let header = view()
        .h(px(28.0))
        .px(px(6.0))
        .flex_row()
        .items_center()
        .justify_between()
        .child(
            view()
                .role(AccessibilityRole::Button)
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .px(px(4.0))
                .py(px(3.0))
                .rounded(px(RADIUS_CHIP))
                .cursor_pointer()
                .origin_center()
                .transition_colors()
                .duration(move || {
                    if crate::ui::motion::reduced() {
                        0.0_f32
                    } else {
                        100.0_f32
                    }
                })
                .ease_out()
                .hover(move |s| s.bg(hover_bg))
                .active(move |s| {
                    let s = s.bg(active_bg);
                    if crate::ui::motion::reduced() {
                        s
                    } else {
                        s.scale(0.985)
                    }
                })
                .focus_visible(move |s| {
                    s.outline(px(2.0))
                        .outline_offset(px(1.0))
                        .outline_color(ring)
                })
                .on_press(move || groups_expanded.update(|v| *v = !*v))
                .label(strings.group_chats)
                .child(peer_icon(
                    if expanded {
                        PeerIconName::ChevronDown
                    } else {
                        PeerIconName::ChevronRight
                    },
                    12.0,
                    p.graphite_mute,
                ))
                .child(
                    text(strings.group_chats)
                        .text_size(px(FONT_SIZE_META))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.graphite_soft),
                ),
        )
        .child(
            view()
                .role(AccessibilityRole::Button)
                .w(px(24.0))
                .h(px(24.0))
                .hit_slop(crate::ui::controls::min_hit_slop(24.0))
                .rounded(px(RADIUS_CHIP))
                .items_center()
                .justify_center()
                .cursor_pointer()
                .origin_center()
                .transition_colors()
                .duration(move || {
                    if crate::ui::motion::reduced() {
                        0.0_f32
                    } else {
                        100.0_f32
                    }
                })
                .ease_out()
                .hover(move |s| s.bg(hover_bg))
                .active(move |s| {
                    let s = s.bg(active_bg);
                    if crate::ui::motion::reduced() {
                        s
                    } else {
                        s.scale(0.96)
                    }
                })
                .focus_visible(move |s| {
                    s.outline(px(2.0))
                        .outline_offset(px(1.0))
                        .outline_color(ring)
                })
                .on_press(move || on_new_group())
                .label(strings.create_group_chat)
                .child(peer_icon(PeerIconName::Plus, 13.0, p.graphite_soft)),
        );

    let mut section = view().pt(px(4.0)).flex_col().gap(px(3.0)).child(header);

    if expanded {
        for grp in groups.iter().filter(|g| !g.meta.archived) {
            let gid = grp.meta.id.clone();
            let gid_menu = gid.clone();
            let rkey = grp.roster_key();
            let is_selected = *selection == Some(RosterSelection::Group(gid.clone()));
            let title = grp.display_title().to_owned();
            let subtitle = if !grp.preview.trim().is_empty() {
                strip_preview_markdown(&grp.preview)
            } else {
                let n = grp.meta.member_bot_ids.len();
                if let Some((_, name)) = grp
                    .meta
                    .created_by_bot_id
                    .as_ref()
                    .zip(grp.meta.created_by_name.as_ref())
                {
                    if strings.locale.is_zh() {
                        format!("{n} 位成员 · {name}创建")
                    } else {
                        format!("{n} members · Created by {name}")
                    }
                } else {
                    strings.member_count(n)
                }
            };
            let ts = roster_time(
                grp.meta.updated_at.as_deref().unwrap_or_default(),
                chrono::Local::now().date_naive(),
            );

            let on_select = cb.on_select_group.clone();
            let on_down = cb.on_pointer_down_item.clone();
            let on_menu = cb.on_open_context_menu.clone();

            section = section.child(
                view()
                    .role(AccessibilityRole::Button)
                    .w_full()
                    .px(px(8.0))
                    .py(px(7.0))
                    .rounded(px(RADIUS_ROW))
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .cursor_pointer()
                    .origin_center()
                    .transition_colors()
                    .duration(move || {
                        if crate::ui::motion::reduced() {
                            0.0_f32
                        } else {
                            100.0_f32
                        }
                    })
                    .ease_out()
                    .bg(if is_selected {
                        p.row_active_bg
                    } else {
                        p.chrome_canvas.opacity(0.0)
                    })
                    .when(!is_selected, |v| v.hover(move |s| s.bg(hover_bg)))
                    .active(move |s| {
                        let s = s.bg(active_bg);
                        if crate::ui::motion::reduced() {
                            s
                        } else {
                            s.scale(0.988)
                        }
                    })
                    .focus_visible(move |s| {
                        s.outline(px(2.0))
                            .outline_offset(px(1.0))
                            .outline_color(ring)
                    })
                    .on_press_down(move || on_down())
                    .on_press(move || on_select(gid.clone()))
                    .on_context_menu(move |ev: &nsh_core::ContextMenuEvent| {
                        on_menu(ContextMenuRequest {
                            kind: RosterEntryKind::Group,
                            id: gid_menu.clone(),
                            roster_key: rkey.clone(),
                            position: ev.page_position,
                        });
                    })
                    .label(title.clone())
                    .child(
                        view()
                            .w(px(32.0))
                            .h(px(32.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(p.chrome_sunken)
                            .flex_shrink_0()
                            .items_center()
                            .justify_center()
                            .child(peer_icon(PeerIconName::Users, 15.0, p.graphite_soft)),
                    )
                    .child(
                        view()
                            .flex_1()
                            .min_w_0()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .child(
                                        text(title)
                                            .text_size(px(FONT_SIZE_META))
                                            .font_weight(FontWeight::MEDIUM)
                                            .truncate()
                                            .flex_1()
                                            .text_color(p.graphite_base),
                                    )
                                    .when(!ts.is_empty(), |v| {
                                        v.child(
                                            text(ts)
                                                .text_size(px(FONT_SIZE_MICRO))
                                                .whitespace_nowrap()
                                                .text_color(p.graphite_mute),
                                        )
                                    }),
                            )
                            .child(
                                text(subtitle)
                                    .text_size(px(FONT_SIZE_MICRO))
                                    .truncate()
                                    .text_color(p.graphite_soft),
                            ),
                    ),
            );
        }
    }

    section
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_order_places_global_peer_first_and_reorders_cleanly() {
        let avail: HashSet<String> = ["bot:__global__", "bot:a", "bot:b", "bot:c"]
            .into_iter()
            .map(str::to_owned)
            .collect();

        let order = vec!["bot:b".to_owned(), "bot:missing".to_owned()];
        let pins = visible_pins(&order, &avail, Some("bot:__global__"), true);
        assert_eq!(pins, vec!["bot:__global__", "bot:b"]);

        let unpinned_global = visible_pins(&pins, &avail, Some("bot:__global__"), false);
        assert_eq!(unpinned_global, vec!["bot:b"]);

        let moved = move_pin(
            &["bot:a".to_owned(), "bot:b".to_owned(), "bot:c".to_owned()],
            "bot:c",
            Some("bot:a"),
        );
        assert_eq!(moved, vec!["bot:c", "bot:a", "bot:b"]);
    }

    #[test]
    fn compact_local_dates_and_unavailable_card() {
        let iso = "2026-12-20T13:49:13.826Z";
        let local = chrono::DateTime::parse_from_rfc3339(iso)
            .unwrap()
            .with_timezone(&chrono::Local);
        assert_eq!(
            roster_time(iso, local.date_naive()),
            local.format("%H:%M").to_string()
        );
        assert!(roster_time(iso, chrono::NaiveDate::MIN).len() <= 5);
        assert!(roster_time("invalid", local.date_naive()).is_empty());
        let zh = UiStrings::for_locale(crate::ui::i18n::Locale::from_code("zh-CN"));
        let bot:BotListItem=serde_json::from_value(serde_json::json!({"preview":"Agent unavailable","lastPreviewCard":{"kind":"agent_unavailable","errorCode":"runtime_protocol_timeout"}})).unwrap();
        assert_eq!(bot_preview(&bot, zh), "助手暂不可用");
        let mut bot = bot;
        bot.state.running = 1;
        assert_eq!(bot_preview(&bot, zh), "正在处理…");
    }

    #[test]
    fn strip_preview_markdown_drops_formatting_markers_cleanly() {
        assert_eq!(
            strip_preview_markdown("## **Ready** with [docs](https://example.com) and `cargo`"),
            "Ready with docs and cargo"
        );
        assert_eq!(
            strip_preview_markdown("> ```rs\nlet x = 1;\n```\n已通过核验"),
            "已通过核验"
        );
    }
}

#[cfg(test)]
mod drag_tests {
    use super::*;
    use nsh_core::geometry::point;
    #[component]
    fn Harness() -> impl IntoElement {
        let drag = Drag::new();
        let order = signal(vec!["bot:peer".to_owned()]);
        let clicks = signal(0);
        provide_context(super::super::shell_wave4::SettingsDispatch(Rc::new(
            move |cmd| {
                if let crate::state::AppCommand::SavePins(next) = cmd {
                    order.set(next);
                }
            },
        )));
        view()
            .w(px(240.))
            .h(px(480.))
            .element_ref(&drag.list)
            .child(dynamic(move || {
                let pins = order.get();
                let tile = drag.bind(
                    view()
                        .label("project bot")
                        .w(px(74.))
                        .h(px(70.))
                        .on_press(move || clicks.update(|n| *n += 1)),
                    &BotListItem {
                        workspace_id: "a".into(),
                        ..Default::default()
                    },
                    &pins,
                );
                let mut dock = view()
                    .element_ref(&drag.area)
                    .h(px(80.))
                    .w_full()
                    .flex_row()
                    .child(view().w(px(82.)));
                if pins.len() > 1 {
                    if pins.get(1).is_some_and(|v| v == "bot:b") {
                        dock = dock.child(view().w(px(82.)));
                    }
                    dock = dock.child(tile);
                    view().child(dock)
                } else {
                    view().child(dock).child(tile)
                }
            }))
            .child(text(move || {
                format!("{} · {}", order.get().join(","), clicks.get())
            }))
            .child(
                view()
                    .label("add peer")
                    .h(px(30.))
                    .on_press(move || order.update(|v| v.insert(1, "bot:b".into()))),
            )
    }
    #[test]
    fn pointer_pins_unpins_and_preserves_click() {
        let mut app = nsh_testing::Headless::start(nsh_engine::EngineConfig::new(
            nsh_testing::windowed_root::<Harness>(),
        ))
        .unwrap();
        app.wait_for("text:bot:peer · 0").unwrap();
        app.press("label:project bot").unwrap();
        app.wait_for("text:bot:peer · 1").unwrap();
        app.drag(
            "label:project bot",
            point(px(90.), px(-75.)),
            Default::default(),
        )
        .unwrap();
        app.wait_for("text:bot:peer,bot:a · 1").unwrap();
        app.press("label:add peer").unwrap();
        app.wait_for("text:bot:peer,bot:b,bot:a · 1").unwrap();
        app.drag(
            "label:project bot",
            point(px(-105.), px(0.)),
            Default::default(),
        )
        .unwrap();
        app.wait_for("text:bot:peer,bot:a,bot:b · 1").unwrap();
        app.drag(
            "label:project bot",
            point(px(0.), px(100.)),
            Default::default(),
        )
        .unwrap();
        app.wait_for("text:bot:peer,bot:b · 1").unwrap();
    }
}
