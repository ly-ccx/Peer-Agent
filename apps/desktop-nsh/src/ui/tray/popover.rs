//! Lazy non-activating `WindowKind::Popup` tray status popover with 60-second
//! hidden auto-unmount memory reclamation and 1:1 Frost v2 presentation
//! (`apps/desktop/renderer/src/tray/TrayPopoverApp.tsx`).

#![forbid(unsafe_code)]

use std::{
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use nsh_core::{
    desktop::{WindowAttributes, WindowKind, WindowPosition, Workspaces},
    element::{ImageSrc, View, desktop::window, scroll, svg},
    geometry::{Bounds, Point, Points, Size, point, px, size},
    prelude::*,
};

use crate::ui::{
    cat_avatar::{AvatarCornerMarker, BotAvatarSpec, CatMood, bot_avatar_view},
    controls::{neutral_badge, primary_button, secondary_button},
    icons::{PeerIconName, peer_icon},
    theme::{
        FONT_SIZE_BODY, FONT_SIZE_MICRO, FONT_SIZE_TITLE, FrostTheme, RADIUS_CHIP, RADIUS_ROW,
        StatusTone,
    },
    tray::{
        TRAY_IDLE_SVG, TRAY_NEEDS_YOU_SVG, TRAY_WORKING_SVGS, TrayAction, TrayBotEntry,
        TrayIconMode, TraySnapshot,
    },
};

/// Popover logical width matching `tray-popover-model.mjs:TRAY_POPOVER_WIDTH`.
pub const TRAY_POPOVER_WIDTH: f32 = 328.0;
/// Popover vertical gap from the status-bar icon bounds (`6pt`).
pub const TRAY_POPOVER_GAP: f32 = 6.0;
/// Popover minimum content height (`180pt`).
pub const TRAY_POPOVER_MIN_HEIGHT: f32 = 180.0;
/// Popover maximum content height (`460pt`).
pub const TRAY_POPOVER_MAX_HEIGHT: f32 = 460.0;
/// Idle hidden teardown delay before unmounting the popover view tree (`60s`).
pub const TRAY_POPOVER_UNLOAD_DELAY_MS: u64 = 60_000;

/// Computes clamped screen-space bounds for the tray popover relative to `tray_bounds`
/// and `work_area` (1:1 port of `tray-popover-model.mjs:resolveTrayPopoverBounds`).
pub fn resolve_tray_popover_bounds(
    tray_bounds: Option<Bounds<Points>>,
    work_area: Bounds<Points>,
    width: f32,
    height: f32,
) -> Bounds<Points> {
    let panel_w = width.max(1.0).round();
    let panel_h = height
        .clamp(TRAY_POPOVER_MIN_HEIGHT, TRAY_POPOVER_MAX_HEIGHT)
        .round();
    let tray = tray_bounds.unwrap_or_else(|| {
        Bounds::new(
            point(
                px(work_area.origin.x.0 + work_area.size.width.0 - panel_w - 16.0),
                work_area.origin.y,
            ),
            size(px(22.0), px(22.0)),
        )
    });

    let min_x = work_area.origin.x.0;
    let max_x = (work_area.origin.x.0 + work_area.size.width.0 - panel_w).max(min_x);
    let centered_x = (tray.origin.x.0 + tray.size.width.0 / 2.0 - panel_w / 2.0).round();
    let x = centered_x.clamp(min_x, max_x);

    let below = (tray.origin.y.0 + tray.size.height.0 + TRAY_POPOVER_GAP).round();
    let above = (tray.origin.y.0 - panel_h - TRAY_POPOVER_GAP).round();
    let fits_below = below + panel_h <= work_area.origin.y.0 + work_area.size.height.0;
    let raw_y = if fits_below { below } else { above };
    let min_y = work_area.origin.y.0;
    let max_y = (work_area.origin.y.0 + work_area.size.height.0 - panel_h).max(min_y);
    let y = raw_y.clamp(min_y, max_y);

    Bounds::new(point(px(x), px(y)), size(px(panel_w), px(panel_h)))
}

struct PopoverLifecycleInner {
    unload_delay: Duration,
    mounted: AtomicBool,
    visible: AtomicBool,
    unload_timer_armed: AtomicBool,
    active_tasks: AtomicUsize,
    generation: AtomicU64,
    unmount_count: AtomicUsize,
    cancel_notify: Arc<tokio::sync::Notify>,
    anchor: Mutex<Option<Bounds<Points>>>,
}

struct UnloadTaskGuard(Arc<PopoverLifecycleInner>);

impl Drop for UnloadTaskGuard {
    fn drop(&mut self) {
        self.0.active_tasks.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Lazy lifecycle state machine for the `WindowKind::Popup` tray popover:
/// - Initial state: `popover_view_mounted() == false` (zero view tree before first click).
/// - First click: mounts view tree and marks visible (`mounted == true, visible == true`).
/// - Hide (Esc / blur / toggle / action): marks `visible = false`, arms one-shot unload timer.
/// - Reopen within `unload_delay`: cancels pending unload timer cleanly without remounting.
/// - After `unload_delay` still hidden: unmounts view tree (`mounted = false`) and clears timer.
#[derive(Clone)]
pub struct TrayPopoverLifecycle {
    inner: Arc<PopoverLifecycleInner>,
}

impl Default for TrayPopoverLifecycle {
    fn default() -> Self {
        Self::new(Duration::from_millis(TRAY_POPOVER_UNLOAD_DELAY_MS))
    }
}

impl TrayPopoverLifecycle {
    pub fn new(unload_delay: Duration) -> Self {
        Self {
            inner: Arc::new(PopoverLifecycleInner {
                unload_delay,
                mounted: AtomicBool::new(false),
                visible: AtomicBool::new(false),
                unload_timer_armed: AtomicBool::new(false),
                active_tasks: AtomicUsize::new(0),
                generation: AtomicU64::new(0),
                unmount_count: AtomicUsize::new(0),
                cancel_notify: Arc::new(tokio::sync::Notify::new()),
                anchor: Mutex::new(None),
            }),
        }
    }

    /// Whether the popover view tree is currently mounted in memory.
    pub fn popover_view_mounted(&self) -> bool {
        self.inner.mounted.load(Ordering::SeqCst)
    }

    /// Whether the popover popup window is currently open & visible.
    pub fn is_visible(&self) -> bool {
        self.inner.visible.load(Ordering::SeqCst)
    }

    /// Number of currently armed one-shot unload timers (`0` or `1`).
    pub fn active_unload_timers(&self) -> usize {
        usize::from(self.inner.unload_timer_armed.load(Ordering::SeqCst))
    }

    /// Number of background unload tasks currently awaiting expiry.
    pub fn active_unload_tasks(&self) -> usize {
        self.inner.active_tasks.load(Ordering::SeqCst)
    }

    /// Total times the popover view tree was automatically unmounted after hidden expiry.
    pub fn unmount_count(&self) -> usize {
        self.inner.unmount_count.load(Ordering::SeqCst)
    }

    /// Last tray icon screen bounds reported by `DesktopCommand::SetTray`.
    pub fn anchor_bounds(&self) -> Option<Bounds<Points>> {
        self.inner.anchor.lock().ok().and_then(|g| *g)
    }

    /// Configured hidden-to-unmount delay (`60s` in production).
    pub fn unload_delay(&self) -> Duration {
        self.inner.unload_delay
    }

    /// Handles a primary tray click. Returns `(now_visible, armed_unload_generation)`:
    /// - If currently hidden/unmounted: mounts + opens, cancelling any pending unload timer.
    /// - If currently visible: hides and returns `Some(gen)` to spawn the one-shot unload timer.
    pub fn on_tray_click(&self, bounds: Option<Bounds<Points>>) -> (bool, Option<u64>) {
        if let Some(b) = bounds
            && let Ok(mut anchor) = self.inner.anchor.lock()
        {
            *anchor = Some(b);
        }
        if self.inner.visible.load(Ordering::SeqCst) {
            let generation = self.hide();
            (false, generation)
        } else {
            self.open(bounds);
            (true, None)
        }
    }

    /// Lazily mounts (if unmounted) and shows the popover, cancelling any pending unload timer.
    pub fn open(&self, bounds: Option<Bounds<Points>>) {
        if let Some(b) = bounds
            && let Ok(mut anchor) = self.inner.anchor.lock()
        {
            *anchor = Some(b);
        }
        if self.inner.unload_timer_armed.swap(false, Ordering::SeqCst) {
            self.inner.generation.fetch_add(1, Ordering::SeqCst);
            self.inner.cancel_notify.notify_waiters();
        }
        self.inner.mounted.store(true, Ordering::SeqCst);
        self.inner.visible.store(true, Ordering::SeqCst);
    }

    /// Hides the popover (keeping the view tree warm until `unload_delay` expires) and returns
    /// the generation token for the newly armed one-shot unload timer.
    pub fn hide(&self) -> Option<u64> {
        if !self.inner.mounted.load(Ordering::SeqCst) {
            self.inner.visible.store(false, Ordering::SeqCst);
            return None;
        }
        self.inner.visible.store(false, Ordering::SeqCst);
        let next_gen = self.inner.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.inner.cancel_notify.notify_waiters();
        self.inner.unload_timer_armed.store(true, Ordering::SeqCst);
        Some(next_gen)
    }

    /// Completes an unload timer if `expected_gen` is still active and the popover stayed hidden.
    /// Returns `true` if the view tree was unmounted.
    pub fn complete_unload_if_current(&self, expected_gen: u64) -> bool {
        if self.inner.visible.load(Ordering::SeqCst)
            || self.inner.generation.load(Ordering::SeqCst) != expected_gen
        {
            return false;
        }
        self.inner.unload_timer_armed.store(false, Ordering::SeqCst);
        let was_mounted = self.inner.mounted.swap(false, Ordering::SeqCst);
        if was_mounted {
            self.inner.unmount_count.fetch_add(1, Ordering::SeqCst);
        }
        was_mounted
    }

    /// Spawns a Tokio one-shot timer for `expected_gen` that unmounts the popover after
    /// `unload_delay` unless cancelled by a reopen or shutdown.
    pub fn spawn_unload_timer<F>(&self, expected_gen: u64, on_unmount: F)
    where
        F: Fn() + Send + Sync + 'static,
    {
        let lifecycle = self.clone();
        let inner = Arc::clone(&self.inner);
        inner.active_tasks.fetch_add(1, Ordering::SeqCst);
        tokio::spawn(async move {
            let _guard = UnloadTaskGuard(Arc::clone(&inner));
            let notified = inner.cancel_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            if inner.visible.load(Ordering::SeqCst)
                || inner.generation.load(Ordering::SeqCst) != expected_gen
            {
                return;
            }

            tokio::select! {
                biased;
                () = notified => {}
                () = tokio::time::sleep(inner.unload_delay) => {
                    if lifecycle.complete_unload_if_current(expected_gen) {
                        on_unmount();
                    }
                }
            }
        });
    }

    /// Convenience helper: hides the popover and immediately spawns its Tokio unload timer.
    pub fn hide_and_schedule_unload<F>(&self, on_unmount: F)
    where
        F: Fn() + Send + Sync + 'static,
    {
        if let Some(generation) = self.hide() {
            self.spawn_unload_timer(generation, on_unmount);
        }
    }

    /// Immediately cancels all timers and unmounts the popover (used on app quit).
    pub fn destroy(&self) {
        self.inner.visible.store(false, Ordering::SeqCst);
        self.inner.mounted.store(false, Ordering::SeqCst);
        self.inner.unload_timer_armed.store(false, Ordering::SeqCst);
        self.inner.generation.fetch_add(1, Ordering::SeqCst);
        self.inner.cancel_notify.notify_waiters();
    }
}

/// Reserve header, automation strip, footer and padding before allowing rows to scroll.
pub fn tray_height(snapshot: &TraySnapshot) -> f32 {
    let sections = [
        snapshot.needs_you.len(),
        snapshot.working.len(),
        snapshot.idle.len(),
    ];
    let count = sections.iter().sum::<usize>();
    let labels = sections.into_iter().filter(|n| *n > 0).count();
    let update = if snapshot.updater_status_label.is_some() {
        52.
    } else {
        0.
    };
    (174. + labels as f32 * 26. + count as f32 * 58. + update)
        .clamp(TRAY_POPOVER_MIN_HEIGHT, TRAY_POPOVER_MAX_HEIGHT)
}

#[test]
fn transparent_popup_owns_only_shadow() {
    let attrs = tray_popover_window_attributes();
    assert_eq!(attrs.transparent, Some(true));
    assert_eq!(attrs.shadow, Some(true));
    assert_eq!(attrs.backdrop, Some(nsh_core::desktop::Backdrop::None));
    assert_eq!(attrs.activate, Some(false));
}

/// Builds the Window Model v2 `WindowAttributes` for the non-activating `WindowKind::Popup`
/// tray status popover (floats across macOS full-screen Spaces, closes on Esc or blur,
/// never steals active app focus or appears in taskbar).
pub fn tray_popover_window_attributes() -> WindowAttributes {
    let mut attrs = WindowAttributes::for_kind(WindowKind::Popup);
    attrs.activate = Some(false);
    attrs.close_on_escape = Some(true);
    attrs.close_on_blur = Some(true);
    attrs.taskbar = Some(false);
    attrs.workspaces = Some(Workspaces::All);
    // The continuous card owns the glass/material. A window-wide effect
    // would fill the four transparent cutouts behind it.
    attrs.transparent = Some(true);
    attrs.shadow = Some(true);
    attrs.backdrop = Some(nsh_core::desktop::Backdrop::None);
    attrs.resizable = Some(false);
    attrs
}

/// Mounts the native `WindowKind::Popup` tray popover window lazily (only while `mounted`
/// and `visible` hold; hides on Esc/blur and triggers the 60s auto-unmount timer).
#[allow(clippy::too_many_arguments)]
pub fn tray_popover_window(
    theme: Signal<FrostTheme>,
    tray_snapshot: Signal<TraySnapshot>,
    tray_mode: Signal<TrayIconMode>,
    mounted: Signal<bool>,
    visible: Signal<bool>,
    anchor_point: Signal<Option<Point<Points>>>,
    on_dismiss: Rc<dyn Fn()>,
    on_action: Rc<dyn Fn(TrayAction)>,
) -> impl IntoElement {
    let dismiss_on_change = Rc::clone(&on_dismiss);
    let action_in_content = Rc::clone(&on_action);

    when(
        move || mounted.get() && visible.get(),
        move || {
            let pos = anchor_point
                .get_untracked()
                .map(WindowPosition::At)
                .unwrap_or(WindowPosition::Center);
            let on_change = Rc::clone(&dismiss_on_change);
            let on_act = Rc::clone(&action_in_content);

            let height = tray_height(&tray_snapshot.get_untracked());
            window()
                .id("tray-popover")
                .kind(WindowKind::Popup)
                .title("Peer Agent")
                .default_size(Size::new(px(TRAY_POPOVER_WIDTH), px(height)))
                .default_position(pos)
                .attributes(tray_popover_window_attributes)
                .open(move || visible.get())
                .on_open_change(move |ev| {
                    if !ev.open {
                        on_change();
                    }
                })
                .content(move || {
                    let on_act_inner = Rc::clone(&on_act);
                    dynamic(move || {
                        let snap = tray_snapshot.get();
                        let mode = tray_mode.get();
                        tray_popover_card(theme, &snap, mode, Rc::clone(&on_act_inner))
                            .h(px(height))
                    })
                })
        },
    )
}

fn tray_state_preview_item(
    theme: Signal<FrostTheme>,
    raw_svg: &str,
    label: &'static str,
    active: bool,
) -> View {
    let cur_theme = theme.get();
    let p = crate::ui::surface_effects::panel_palette(
        cur_theme,
        crate::ui::surface_effects::Panel::Tray,
    );
    let tinted = cur_theme.tint_tray_template_svg(raw_svg);

    view()
        .flex_1()
        .min_w_0()
        .px(px(8.0))
        .py(px(6.0))
        .rounded(px(RADIUS_CHIP))
        .bg(if active {
            p.paper_raised
        } else {
            p.paper_sunken
        })
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .child(
            svg(ImageSrc::svg_markup(&tinted))
                .w(px(16.0))
                .h(px(15.0))
                .flex_shrink_0(),
        )
        .child(
            text(label)
                .text_size(px(FONT_SIZE_MICRO))
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if active {
                    p.graphite_base
                } else {
                    p.graphite_soft
                }),
        )
}

fn tray_bot_row(
    theme: Signal<FrostTheme>,
    bot: &TrayBotEntry,
    is_needs_you: bool,
    on_action: Rc<dyn Fn(TrayAction)>,
) -> View {
    let cur_theme = theme.get();
    let p = crate::ui::surface_effects::panel_palette(
        cur_theme,
        crate::ui::surface_effects::Panel::Tray,
    );
    let ws_id = bot.workspace_id.clone();
    let matter_id = bot.active_matter_id.clone();
    let tone = if is_needs_you {
        StatusTone::Warning
    } else {
        if bot.working {
            StatusTone::Running
        } else {
            StatusTone::Idle
        }
    };
    let hover_bg = p.paper_hover;
    let ring = p.focus_ring;

    view()
        .w_full()
        .px(px(10.0))
        .py(px(8.0))
        .rounded(px(RADIUS_ROW))
        .bg(p.paper_sunken)
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .focus_visible(move |s| {
            s.outline(px(2.0))
                .outline_offset(px(1.0))
                .outline_color(ring)
        })
        .on_press(move || {
            on_action(TrayAction::OpenBot {
                workspace_id: ws_id.clone(),
                matter_id: matter_id.clone(),
            });
        })
        .label(bot.name.clone())
        .child(bot_avatar_view(
            bot.avatar_spec,
            bot.custom_avatar_data_url.as_deref(),
            32.0,
            10.0,
            cur_theme.is_dark(),
            bot.mood,
            Some(bot.runtime_kind.as_str()),
            bot.runtime_manifest_id.as_deref(),
            AvatarCornerMarker::StatusDot(tone),
            p.paper_sunken,
            p,
        ))
        .child(
            view()
                .flex_1()
                .min_w_0()
                .flex_col()
                .gap(px(2.0))
                .child(
                    text(bot.name.clone())
                        .text_size(px(FONT_SIZE_BODY))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.graphite_base)
                        .number_of_lines(1),
                )
                .when(!bot.summary.is_empty(), |col| {
                    col.child(
                        text(bot.summary.clone())
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(p.graphite_soft)
                            .number_of_lines(1),
                    )
                }),
        )
        .when(bot.needs_you_count > 0, |r| {
            r.child(neutral_badge(theme, bot.needs_you_count.to_string()))
        })
}

/// Renders the complete Frost v2 Tray Status Popover surface (used inside both the real
/// `WindowKind::Popup` window and Wave 5 2x Retina silent capture).
///
/// Strictly enforces Frost v2 invariants: Paper/Obsidian tokens, zero horizontal divider
/// lines, zero box-in-box, zero blue CTA/focus ring, zero Emoji/Unicode UI icons, and
/// original SVG cat avatars with `Peer Core` blank top-right corner.
pub fn tray_popover_card(
    theme: Signal<FrostTheme>,
    snap: &TraySnapshot,
    _tray_mode: TrayIconMode,
    on_action: Rc<dyn Fn(TrayAction)>,
) -> View {
    let cur_theme = theme.get();
    let p = crate::ui::surface_effects::panel_palette(
        cur_theme,
        crate::ui::surface_effects::Panel::Tray,
    );
    let zh = snap.is_zh();

    let open_main_cb = Rc::clone(&on_action);
    let open_settings_cb = Rc::clone(&on_action);
    let check_updates_cb = Rc::clone(&on_action);
    let quit_cb = Rc::clone(&on_action);
    let open_auto_cb = Rc::clone(&on_action);
    let toggle_auto_cb = Rc::clone(&on_action);
    let auto_paused = snap.automation_paused;

    let mut body = view().w_full().flex_col().gap(px(10.0));

    // Needs-you section
    if !snap.needs_you.is_empty() {
        let mut sec = view().w_full().flex_col().gap(px(6.0)).child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    text(if zh {
                        "需要你拍板"
                    } else {
                        "Needs your attention"
                    })
                    .text_size(px(FONT_SIZE_MICRO))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.graphite_soft),
                )
                .child(neutral_badge(theme, format!("{}", snap.needs_you_count))),
        );
        for bot in &snap.needs_you {
            sec = sec.child(tray_bot_row(theme, bot, true, Rc::clone(&on_action)));
        }
        body = body.child(sec);
    }

    // Working section
    if !snap.working.is_empty() {
        let mut sec = view().w_full().flex_col().gap(px(6.0)).child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    text(if zh { "正在运行" } else { "Working now" })
                        .text_size(px(FONT_SIZE_MICRO))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.graphite_soft),
                )
                .child(neutral_badge(theme, format!("{}", snap.working_count))),
        );
        for bot in &snap.working {
            sec = sec.child(tray_bot_row(theme, bot, false, Rc::clone(&on_action)));
        }
        body = body.child(sec);
    }

    if !snap.idle.is_empty() {
        body = body.child(
            text(if zh { "待命" } else { "Idle" })
                .text_size(px(FONT_SIZE_MICRO))
                .text_color(p.graphite_soft),
        );
        for bot in &snap.idle {
            body = body.child(tray_bot_row(theme, bot, false, Rc::clone(&on_action)))
        }
    }
    // Optional updater status strip
    if let Some(ref upd_label) = snap.updater_status_label {
        let upd_cb = Rc::clone(&on_action);
        let label_text = upd_label.clone();
        body = body.child(
            view()
                .w_full()
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(RADIUS_ROW))
                .bg(p.paper_sunken)
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .cursor_pointer()
                .on_press(move || upd_cb(TrayAction::OpenUpdates))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(peer_icon(PeerIconName::Download, 13.0, p.graphite_base))
                        .child(
                            text(label_text)
                                .text_size(px(FONT_SIZE_MICRO))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.graphite_base),
                        ),
                )
                .child(peer_icon(PeerIconName::ChevronRight, 13.0, p.graphite_soft)),
        );
    }

    // Automations status row
    body = body.child(
        view()
            .w_full()
            .px(px(10.0))
            .py(px(7.0))
            .rounded(px(RADIUS_ROW))
            .bg(p.paper_sunken)
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .cursor_pointer()
                    .on_press(move || open_auto_cb(TrayAction::OpenAutomations))
                    .child(peer_icon(PeerIconName::Clock, 13.0, p.graphite_soft))
                    .child(
                        text(if zh {
                            format!("自动化 · {} 项运行中", snap.automation_active_count)
                        } else {
                            format!("Automations · {} active", snap.automation_active_count)
                        })
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.graphite_soft),
                    ),
            )
            .when(snap.automation_active_count > 0 || auto_paused, |row| {
                row.child(secondary_button(
                    theme,
                    if auto_paused {
                        if zh { "恢复" } else { "Resume" }
                    } else if zh {
                        "暂停"
                    } else {
                        "Pause"
                    },
                    None,
                    move || toggle_auto_cb(TrayAction::ToggleAutomations(!auto_paused)),
                ))
            }),
    );

    crate::ui::surface_effects::popover(theme, crate::ui::surface_effects::Panel::Tray)
        .w(px(TRAY_POPOVER_WIDTH))
        .h(px(tray_height(snap)))
        .p(px(14.0))
        .flex_col()
        .gap(px(12.0))
        .child(
            // Header
            view()
                .flex_shrink_0()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(10.0))
                        .flex_1()
                        .min_w_0()
                        .child(bot_avatar_view(
                            BotAvatarSpec::global_peer(),
                            None,
                            34.0,
                            10.0,
                            cur_theme.is_dark(),
                            CatMood::Idle,
                            None,
                            None,
                            AvatarCornerMarker::None,
                            p.paper_raised,
                            p,
                        ))
                        .child(
                            view()
                                .flex_col()
                                .gap(px(2.0))
                                .min_w_0()
                                .child(
                                    text("Peer Agent")
                                        .text_size(px(FONT_SIZE_TITLE))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(p.graphite_base),
                                )
                                .child(
                                    text(snap.headline())
                                        .text_size(px(FONT_SIZE_MICRO))
                                        .text_color(p.graphite_soft)
                                        .number_of_lines(1),
                                ),
                        ),
                )
                .child(primary_button(
                    theme,
                    if zh { "打开主窗口" } else { "Open" },
                    None,
                    move || open_main_cb(TrayAction::OpenMain),
                )),
        )
        .child(scroll().flex_1().min_h_0().w_full().child(body.pb(px(8.))))
        .child(
            // Footer quick actions (borderless Frost v2 controls)
            view()
                .flex_shrink_0()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(secondary_button(
                    theme,
                    if zh { "设置" } else { "Settings" },
                    Some(PeerIconName::Settings),
                    move || open_settings_cb(TrayAction::OpenSettings),
                ))
                .child(secondary_button(
                    theme,
                    if zh { "检查更新" } else { "Updates" },
                    Some(PeerIconName::Refresh),
                    move || check_updates_cb(TrayAction::CheckUpdates),
                ))
                .child(secondary_button(
                    theme,
                    if zh { "退出" } else { "Quit" },
                    None,
                    move || quit_cb(TrayAction::Quit),
                )),
        )
}

pub(crate) fn sample_states(theme: Signal<FrostTheme>) -> View {
    let zh = true;
    let tray_mode = TrayIconMode::Idle;
    // Three-state solid-cat tray icon preview strip
    view().child(
        view()
            .w_full()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .child(tray_state_preview_item(
                theme,
                TRAY_IDLE_SVG,
                if zh { "空闲" } else { "Idle" },
                tray_mode == TrayIconMode::Idle,
            ))
            .child(tray_state_preview_item(
                theme,
                TRAY_WORKING_SVGS[0],
                if zh { "运行中" } else { "Working" },
                matches!(
                    tray_mode,
                    TrayIconMode::Working | TrayIconMode::WorkingPaused
                ),
            ))
            .child(tray_state_preview_item(
                theme,
                TRAY_NEEDS_YOU_SVG,
                if zh { "需要你" } else { "Needs you" },
                tray_mode == TrayIconMode::NeedsYou,
            )),
    )
}
