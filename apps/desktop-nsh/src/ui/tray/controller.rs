//! Three-state tilted solid-cat tray controller (`Idle` / `Working` / `NeedsYou`)
//! with strict zero-idle-timer invariant (`active_tray_timers() == 0` whenever idle,
//! needs-you, reduced-motion, or screen-asleep) and real `DesktopCommand::SetTray`
//! integration (`nsh_core::element::desktop::set_tray`).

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
    element::{
        ImageSrc,
        desktop::{MenuItem, TrayClickEvent, set_tray, tray},
    },
    geometry::{Bounds, Points},
};

use crate::ui::tray::{
    TRAY_IDLE_SVG, TRAY_NEEDS_YOU_SVG, TRAY_WORKING_SVGS, TrayAction, TrayBotEntry, TraySnapshot,
};

/// Working-cat animation frame interval (matches `tray-controller.mjs`: `450ms`).
pub const TRAY_WORKING_FRAME_MS: u64 = 450;

/// Primary tray menu Bot list limit before overflowing into the "More" submenu.
pub const TRAY_RECENT_LIMIT: usize = 5;

/// Total tray menu Bot list cap including the "More" submenu.
pub const TRAY_RECENT_EXPANDED_LIMIT: usize = 20;

/// Maximum characters for a single tray menu Bot title.
pub const TRAY_TITLE_MAX_CHARS: usize = 36;

/// Resolved tray icon state (`NeedsYou` > `Working` > `Idle`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TrayIconMode {
    #[default]
    Idle,
    Working,
    /// At least one Bot is working, but animation is paused due to `reduce_motion`
    /// or system sleep — MUST hold 0 active timers.
    WorkingPaused,
    NeedsYou,
}

impl TrayIconMode {
    pub const fn animates(self) -> bool {
        matches!(self, Self::Working)
    }

    pub const fn label(self, zh: bool) -> &'static str {
        match (self, zh) {
            (Self::Idle, true) => "空闲",
            (Self::Idle, false) => "Idle",
            (Self::Working, true) => "运行中",
            (Self::Working, false) => "Working",
            (Self::WorkingPaused, true) => "运行中（静默）",
            (Self::WorkingPaused, false) => "Working (reduced motion)",
            (Self::NeedsYou, true) => "需要你",
            (Self::NeedsYou, false) => "Needs you",
        }
    }
}

/// Pure three-state arbitration matching `tray-controller.mjs:resolveTrayIconMode`:
/// Priority is strictly `NeedsYou` > `Working` > `Idle`.
pub fn resolve_tray_icon_mode(
    needs_you_count: usize,
    working_count: usize,
    reduce_motion: bool,
    screen_asleep: bool,
) -> TrayIconMode {
    if needs_you_count > 0 {
        return TrayIconMode::NeedsYou;
    }
    if working_count > 0 && !reduce_motion && !screen_asleep {
        return TrayIconMode::Working;
    }
    if working_count > 0 {
        return TrayIconMode::WorkingPaused;
    }
    TrayIconMode::Idle
}

/// Formats tray badge count string (empty when `0`, capped at `"99+"`).
pub fn tray_badge_title(count: usize) -> String {
    if count == 0 {
        String::new()
    } else if count > 99 {
        "99+".to_owned()
    } else {
        count.to_string()
    }
}

/// Truncates a tray menu title cleanly to `max_chars` (matches `truncateTrayTitle`).
pub fn truncate_tray_title(title: &str, max_chars: usize) -> String {
    let normalized = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return "新任务".to_owned();
    }
    if normalized.chars().count() <= max_chars {
        return normalized;
    }
    let mut out: String = normalized
        .chars()
        .take(max_chars.saturating_sub(1).max(1))
        .collect();
    out.push('…');
    out
}

/// Builds the tray tooltip summary string from live Bot counts.
pub fn tray_status_tooltip(zh: bool, working_count: usize, needs_you_count: usize) -> String {
    match (needs_you_count, working_count) {
        (n, w) if n > 0 && w > 0 => {
            if zh {
                format!("Peer Agent - {n} 项等你拍板 · {w} 个运行中")
            } else {
                format!("Peer Agent - {n} needs you · {w} running")
            }
        }
        (n, _) if n > 0 => {
            if zh {
                format!("Peer Agent - {n} 项等你拍板")
            } else {
                format!("Peer Agent - {n} needs your attention")
            }
        }
        (_, w) if w > 0 => {
            if zh {
                format!("Peer Agent - {w} 个机器人正在运行")
            } else {
                format!("Peer Agent - {w} bots running")
            }
        }
        _ => {
            if zh {
                "Peer Agent - 空闲待命".to_owned()
            } else {
                "Peer Agent - Idle".to_owned()
            }
        }
    }
}

#[derive(Debug, Clone)]
struct TrayControllerState {
    mode: TrayIconMode,
    frame_index: usize,
    needs_you_count: usize,
    working_count: usize,
    reduce_motion: bool,
    screen_asleep: bool,
    last_tooltip: String,
    nsh_sync_count: u64,
}

impl Default for TrayControllerState {
    fn default() -> Self {
        Self {
            mode: TrayIconMode::Idle,
            frame_index: 0,
            needs_you_count: 0,
            working_count: 0,
            reduce_motion: false,
            screen_asleep: false,
            last_tooltip: "Peer Agent - 空闲待命".to_owned(),
            nsh_sync_count: 0,
        }
    }
}

struct TrayControllerInner {
    frame_interval: Duration,
    timer_armed: AtomicBool,
    spawned_tasks: AtomicUsize,
    generation: AtomicU64,
    frame_ticks: AtomicUsize,
    spurious_ticks: AtomicUsize,
    cancel_notify: Arc<tokio::sync::Notify>,
    state: Mutex<TrayControllerState>,
}

struct TaskCounterGuard(Arc<TrayControllerInner>);

impl Drop for TaskCounterGuard {
    fn drop(&mut self) {
        self.0.spawned_tasks.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Stateful, thread-safe system tray controller upholding the zero-idle-timer invariant.
#[derive(Clone)]
pub struct TrayController {
    inner: Arc<TrayControllerInner>,
}

impl Default for TrayController {
    fn default() -> Self {
        Self::new(Duration::from_millis(TRAY_WORKING_FRAME_MS))
    }
}

impl TrayController {
    pub fn new(frame_interval: Duration) -> Self {
        Self {
            inner: Arc::new(TrayControllerInner {
                frame_interval: frame_interval.max(Duration::from_millis(10)),
                timer_armed: AtomicBool::new(false),
                spawned_tasks: AtomicUsize::new(0),
                generation: AtomicU64::new(0),
                frame_ticks: AtomicUsize::new(0),
                spurious_ticks: AtomicUsize::new(0),
                cancel_notify: Arc::new(tokio::sync::Notify::new()),
                state: Mutex::new(TrayControllerState::default()),
            }),
        }
    }

    /// Number of active animation timers currently armed (`0` whenever `Idle`, `NeedsYou`,
    /// `WorkingPaused`, `reduce_motion`, or `screen_asleep`).
    pub fn active_tray_timers(&self) -> usize {
        usize::from(self.inner.timer_armed.load(Ordering::SeqCst))
    }

    /// Number of background timer tasks currently alive (reaches `0` immediately on cancel).
    pub fn spawned_timer_tasks(&self) -> usize {
        self.inner.spawned_tasks.load(Ordering::SeqCst)
    }

    /// Count of any timer ticks that arrived outside `TrayIconMode::Working` (must always be `0`).
    pub fn spurious_ticks(&self) -> usize {
        self.inner.spurious_ticks.load(Ordering::SeqCst)
    }

    /// Total legitimate 4-frame working ticks emitted.
    pub fn frame_ticks(&self) -> usize {
        self.inner.frame_ticks.load(Ordering::SeqCst)
    }

    /// Current resolved tray mode.
    pub fn current_mode(&self) -> TrayIconMode {
        self.inner
            .state
            .lock()
            .map(|s| s.mode)
            .unwrap_or(TrayIconMode::Idle)
    }

    /// Current animation frame index (`0..4`).
    pub fn current_frame(&self) -> usize {
        self.inner.state.lock().map(|s| s.frame_index).unwrap_or(0)
    }

    /// Monotonic generation token incremented on every animation start/stop transition.
    pub fn current_generation(&self) -> u64 {
        self.inner.generation.load(Ordering::SeqCst)
    }

    /// Returns the exact compile-time embedded template SVG for the current state and frame.
    pub fn current_svg(&self) -> &'static str {
        let (mode, frame) = self
            .inner
            .state
            .lock()
            .map(|s| (s.mode, s.frame_index))
            .unwrap_or((TrayIconMode::Idle, 0));
        svg_for_mode_and_frame(mode, frame)
    }

    /// Number of times `apply_to_nsh_tray` pushed an update to `DesktopCommand::SetTray`.
    pub fn nsh_sync_count(&self) -> u64 {
        self.inner
            .state
            .lock()
            .map(|s| s.nsh_sync_count)
            .unwrap_or(0)
    }

    /// Applies the latest Bot activity and OS preferences (`reduce_motion`, `screen_asleep`),
    /// returning `(mode, should_spawn_working_loop)`.
    ///
    /// Leaving `Working` synchronously disarms the timer (`active_tray_timers() == 0`)
    /// and notifies any live loop to exit immediately.
    pub fn apply_activity(
        &self,
        needs_you_count: usize,
        working_count: usize,
        reduce_motion: bool,
        screen_asleep: bool,
    ) -> (TrayIconMode, bool) {
        let next_mode =
            resolve_tray_icon_mode(needs_you_count, working_count, reduce_motion, screen_asleep);

        let mut should_spawn = false;
        if let Ok(mut st) = self.inner.state.lock() {
            st.needs_you_count = needs_you_count;
            st.working_count = working_count;
            st.reduce_motion = reduce_motion;
            st.screen_asleep = screen_asleep;
            st.mode = next_mode;

            if next_mode != TrayIconMode::Working {
                st.frame_index = 0;
                if self.inner.timer_armed.swap(false, Ordering::SeqCst) {
                    self.inner.generation.fetch_add(1, Ordering::SeqCst);
                    self.inner.cancel_notify.notify_waiters();
                }
            } else if !self.inner.timer_armed.swap(true, Ordering::SeqCst) {
                st.frame_index = 0;
                self.inner.generation.fetch_add(1, Ordering::SeqCst);
                should_spawn = true;
            }
        }

        (next_mode, should_spawn)
    }

    /// Immediately stops any active tray animation timer and resets to `Idle` if requested.
    pub fn stop(&self) {
        self.inner.timer_armed.store(false, Ordering::SeqCst);
        self.inner.generation.fetch_add(1, Ordering::SeqCst);
        self.inner.cancel_notify.notify_waiters();
        if let Ok(mut st) = self.inner.state.lock() {
            st.frame_index = 0;
        }
    }

    /// Advances the 4-frame working cycle by one step if and only if `mode == Working`
    /// and `expected_gen` still matches the active generation.
    pub fn advance_frame_for_generation(&self, expected_gen: u64) -> Option<(usize, &'static str)> {
        if !self.inner.timer_armed.load(Ordering::SeqCst)
            || self.inner.generation.load(Ordering::SeqCst) != expected_gen
        {
            return None;
        }
        let mut st = self.inner.state.lock().ok()?;
        if st.mode != TrayIconMode::Working {
            self.inner.spurious_ticks.fetch_add(1, Ordering::SeqCst);
            return None;
        }
        st.frame_index = (st.frame_index + 1) % TRAY_WORKING_SVGS.len();
        self.inner.frame_ticks.fetch_add(1, Ordering::SeqCst);
        Some((st.frame_index, TRAY_WORKING_SVGS[st.frame_index]))
    }

    /// Spawns a Tokio-driven 450ms working-frame loop bound to the current active generation.
    /// Exits immediately as soon as `apply_activity` leaves `Working` or `stop()` is called.
    pub fn spawn_working_loop<F>(&self, on_frame: F)
    where
        F: Fn(usize, &'static str) + Send + Sync + 'static,
    {
        if !self.inner.timer_armed.load(Ordering::SeqCst) {
            return;
        }
        let expected_gen = self.inner.generation.load(Ordering::SeqCst);
        let controller = self.clone();
        let inner = Arc::clone(&self.inner);
        inner.spawned_tasks.fetch_add(1, Ordering::SeqCst);

        tokio::spawn(async move {
            let _guard = TaskCounterGuard(Arc::clone(&inner));
            loop {
                let notified = inner.cancel_notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();

                if !inner.timer_armed.load(Ordering::SeqCst)
                    || inner.generation.load(Ordering::SeqCst) != expected_gen
                {
                    break;
                }

                tokio::select! {
                    biased;
                    () = notified => {
                        break;
                    }
                    () = tokio::time::sleep(inner.frame_interval) => {
                        if let Some((idx, svg)) = controller.advance_frame_for_generation(expected_gen) {
                            on_frame(idx, svg);
                        } else {
                            break;
                        }
                    }
                }
            }
        });
    }

    /// Applies activity and, if entering `Working`, launches the Tokio animation driver.
    pub fn apply_activity_with_tokio_driver<F>(
        &self,
        needs_you_count: usize,
        working_count: usize,
        reduce_motion: bool,
        screen_asleep: bool,
        on_frame: F,
    ) -> TrayIconMode
    where
        F: Fn(usize, &'static str) + Send + Sync + 'static,
    {
        let (mode, should_spawn) =
            self.apply_activity(needs_you_count, working_count, reduce_motion, screen_asleep);
        if should_spawn {
            self.spawn_working_loop(on_frame);
        }
        mode
    }

    /// Pushes the current template SVG, tooltip, native right-click menu, and left-click
    /// bounds callback straight into NSH `DesktopCommand::SetTray`.
    pub fn push_to_nsh_tray(
        &self,
        snap: &TraySnapshot,
        on_click: Rc<dyn Fn(Option<Bounds<Points>>)>,
        on_action: Rc<dyn Fn(TrayAction)>,
    ) {
        let zh = snap.is_zh();
        let svg = self.current_svg();
        let tooltip = tray_status_tooltip(zh, snap.working_count, snap.needs_you_count);
        let menu_items = build_native_tray_menu(zh, snap, on_action);

        if let Ok(mut st) = self.inner.state.lock() {
            st.last_tooltip = tooltip.clone();
            st.nsh_sync_count = st.nsh_sync_count.saturating_add(1);
        }

        let click_cb = Rc::clone(&on_click);
        set_tray(
            tray()
                .icon(ImageSrc::svg_markup(svg))
                .tooltip(tooltip)
                .menu(menu_items)
                .on_click(move |ev: &TrayClickEvent| {
                    click_cb(ev.bounds);
                }),
        );
    }

    /// Removes the native tray icon and halts any timer cleanly (called on app quit).
    pub fn clear_nsh_tray(&self) {
        self.stop();
        set_tray(None);
    }
}

/// Selects the exact embedded template SVG for `(mode, frame_index)`.
pub const fn svg_for_mode_and_frame(mode: TrayIconMode, frame_index: usize) -> &'static str {
    match mode {
        TrayIconMode::Idle => TRAY_IDLE_SVG,
        TrayIconMode::NeedsYou => TRAY_NEEDS_YOU_SVG,
        TrayIconMode::WorkingPaused => TRAY_WORKING_SVGS[0],
        TrayIconMode::Working => TRAY_WORKING_SVGS[frame_index % 4],
    }
}

/// Builds the cross-platform native right-click tray menu (`MenuItem` tree for `SetTray`),
/// matching `tray-controller.mjs`: status overview, recent needs-you/working Bots (up to 5
/// primary + overflow in "More" submenu), Open Peer Agent, Settings, Check for Updates, Quit.
pub fn build_native_tray_menu(
    zh: bool,
    snap: &TraySnapshot,
    on_action: Rc<dyn Fn(TrayAction)>,
) -> Vec<MenuItem> {
    let mut items = Vec::new();

    // 1. Status summary header (disabled informative item)
    items.push(MenuItem::new(snap.headline()).disabled(true));

    // 2. Highlighted Bots (NeedsYou prioritized, then Working, capped at TRAY_RECENT_EXPANDED_LIMIT)
    let mut prioritized: Vec<&TrayBotEntry> = Vec::new();
    for bot in &snap.needs_you {
        prioritized.push(bot);
    }
    for bot in &snap.working {
        if !prioritized
            .iter()
            .any(|existing| existing.workspace_id == bot.workspace_id)
        {
            prioritized.push(bot);
        }
    }
    prioritized.truncate(TRAY_RECENT_EXPANDED_LIMIT);

    let to_bot_menu_item = |bot: &TrayBotEntry| {
        let title = truncate_tray_title(&bot.name, TRAY_TITLE_MAX_CHARS);
        let label = if bot.needs_you_count > 0 {
            if zh {
                format!("{title}（{} 项待拍板）", bot.needs_you_count)
            } else {
                format!("{title} ({} needs you)", bot.needs_you_count)
            }
        } else if bot.working {
            if zh {
                format!("{title}（运行中）")
            } else {
                format!("{title} (working)")
            }
        } else {
            title
        };
        let cb = Rc::clone(&on_action);
        let ws_id = bot.workspace_id.clone();
        let matter_id = bot.active_matter_id.clone();
        MenuItem::new(label).on_select(move || {
            cb(TrayAction::OpenBot {
                workspace_id: ws_id.clone(),
                matter_id: matter_id.clone(),
            });
        })
    };

    if prioritized.is_empty() {
        items.push(
            MenuItem::new(if zh {
                "暂无待处理机器人"
            } else {
                "No bots need attention"
            })
            .disabled(true),
        );
    } else {
        let primary_count = prioritized.len().min(TRAY_RECENT_LIMIT);
        for bot in &prioritized[..primary_count] {
            items.push(to_bot_menu_item(bot));
        }
        if prioritized.len() > TRAY_RECENT_LIMIT {
            let overflow: Vec<MenuItem> = prioritized[TRAY_RECENT_LIMIT..]
                .iter()
                .map(|bot| to_bot_menu_item(bot))
                .collect();
            items.push(MenuItem::submenu(
                if zh { "更多" } else { "More" },
                overflow,
            ));
        }
    }

    items.push(MenuItem::separator());

    // 3. Core navigation & lifecycle actions
    {
        let cb = Rc::clone(&on_action);
        items.push(
            MenuItem::new(if zh {
                "打开 Peer Agent"
            } else {
                "Open Peer Agent"
            })
            .on_select(move || cb(TrayAction::OpenMain)),
        );
    }
    {
        let cb = Rc::clone(&on_action);
        items.push(
            MenuItem::new(if zh { "设置" } else { "Settings" })
                .on_select(move || cb(TrayAction::OpenSettings)),
        );
    }
    {
        let cb = Rc::clone(&on_action);
        let check_label = if snap.updater_ready {
            if zh {
                "新版本已就绪 · 查看更新"
            } else {
                "Update Ready - View Updates"
            }
        } else if zh {
            "检查更新"
        } else {
            "Check for Updates"
        };
        items.push(MenuItem::new(check_label).on_select(move || cb(TrayAction::CheckUpdates)));
    }

    items.push(MenuItem::separator());

    {
        let cb = Rc::clone(&on_action);
        items.push(
            MenuItem::new(if zh {
                "退出 Peer Agent"
            } else {
                "Quit Peer Agent"
            })
            .on_select(move || cb(TrayAction::Quit)),
        );
    }

    items
}
