//! Reactive WebView Airspace occlusion coordinator (ADR 166 R7).
//!
//! Tracks every open native overlay (unified runtime/model/effort popover,
//! worktree baseline popover, access scope popover, group `@mention` picker,
//! group editor modal, roster context menu, roster hover peek). Whenever at
//! least one native overlay is open, inline Canvas and Mermaid WebViews suspend
//! their native OS WebView surface and render a calm static placeholder so
//! Windows WebView2 DirectComposition never paints over native popovers.

#![forbid(unsafe_code)]

use nsh_core::prelude::*;
use std::collections::BTreeSet;

/// Well-known native overlay slots coordinated across the desktop shell.
pub const OVERLAY_RUNTIME_CAPSULE: &str = "runtime_capsule";
pub const OVERLAY_WORKTREE_POPOVER: &str = "worktree_popover";
pub const OVERLAY_ACCESS_POPOVER: &str = "access_popover";
pub const OVERLAY_MENTION_PICKER: &str = "mention_picker";
pub const OVERLAY_GROUP_EDITOR: &str = "group_editor";
pub const OVERLAY_CONTEXT_MENU: &str = "context_menu";
pub const OVERLAY_ROSTER_PEEK: &str = "roster_peek";
pub const OVERLAY_DETAILS_POPOVER: &str = "details_popover";
pub const OVERLAY_MATTER_MENU: &str = "matter_menu";
pub const OVERLAY_OPEN_TARGET_MENU: &str = "open_target_menu";
pub const OVERLAY_FORCE_CLOSE_MODAL: &str = "force_close_modal";
pub const OVERLAY_EXTERNAL_GATE: &str = "external_gate";
// Wave 4 overlays, modals, drawers, overflow menus & isolated billing calibration
pub const OVERLAY_SETTINGS_CENTER: &str = "settings_center";
pub const OVERLAY_GUARDED_NAV_MODAL: &str = "guarded_nav_modal";
pub const OVERLAY_BOT_DRAWER: &str = "bot_drawer";
pub const OVERLAY_USAGE_MODAL: &str = "usage_modal";
pub const OVERLAY_SEARCH_MODAL: &str = "search_modal";
pub const OVERLAY_ONBOARDING_MODAL: &str = "onboarding_modal";
pub const OVERLAY_AUTOMATIONS_CENTER: &str = "automations_center";
pub const OVERLAY_CAPABILITIES_WORKBENCH: &str = "capabilities_workbench";
pub const OVERLAY_BILLING_CALIBRATION: &str = "billing_calibration";
pub const OVERLAY_OVERFLOW_MENU: &str = "overflow_menu";
// Wave 5 OS tray popover & FDA drag guide overlays
pub const OVERLAY_TRAY_POPOVER: &str = "tray_popover";
pub const OVERLAY_FDA_GUIDE: &str = "fda_guide";
// First-run & quick-setup centered onboarding canvas (Item #758)
pub const OVERLAY_FIRST_RUN_ONBOARDING: &str = "first_run_onboarding";

/// Copy-handle reactive coordinator for native popover/modal airspace occlusion.
#[derive(Clone, Copy)]
pub struct OverlayAirspaceCoordinator {
    pub(super) native: Signal<super::native_menu::Session>,
    active_slots: Signal<BTreeSet<&'static str>>,
}

impl OverlayAirspaceCoordinator {
    pub fn new() -> Self {
        Self {
            native: signal(Default::default()),
            active_slots: signal(BTreeSet::new()),
        }
    }

    /// Marks `slot` as open or closed idempotently (never leaks refcounts or panics on teardown).
    pub fn set_open(&self, slot: &'static str, open: bool) {
        if let Some(mut set) = self.active_slots.try_get() {
            let changed = if open {
                set.insert(slot)
            } else {
                set.remove(slot)
            };
            if changed {
                self.active_slots.set(set);
            }
        }
    }

    /// Closes all tracked overlay slots at once (e.g. on Bot switch or Escape).
    pub fn clear_all(&self) {
        if let Some(mut set) = self.active_slots.try_get()
            && !set.is_empty()
        {
            set.clear();
            self.active_slots.set(set);
        }
    }

    /// Returns true while any native popover/modal/menu is open and OS WebViews
    /// must yield airspace to prevent z-order occlusion.
    pub fn is_active(&self) -> bool {
        self.active_slots.with(|set| !set.is_empty())
    }

    /// Number of currently open native overlay layers.
    pub fn depth(&self) -> usize {
        self.active_slots.with(BTreeSet::len)
    }

    /// Returns whether a specific named overlay slot is currently open.
    pub fn is_slot_open(&self, slot: &'static str) -> bool {
        self.active_slots.with(|set| set.contains(slot))
    }

    /// Returns whether any overlay slot NOT listed in `ignored` is currently open
    /// (used by embedded surfaces inside `OVERLAY_SETTINGS_CENTER` so the host
    /// page itself does not occlude its own inline WebView).
    pub fn has_overlay_other_than(&self, ignored: &[&str]) -> bool {
        self.active_slots
            .with(|set| set.iter().any(|slot| !ignored.contains(slot)))
    }
}

impl Default for OverlayAirspaceCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn airspace_coordinator_tracks_nested_overlays_idempotently() {
        #[component]
        fn Harness() -> impl IntoElement {
            let coord = OverlayAirspaceCoordinator::new();
            assert!(!coord.is_active());
            coord.set_open(OVERLAY_RUNTIME_CAPSULE, true);
            coord.set_open(OVERLAY_RUNTIME_CAPSULE, true); // idempotent
            assert_eq!(coord.depth(), 1);
            assert!(coord.is_active());
            coord.set_open(OVERLAY_MENTION_PICKER, true);
            assert_eq!(coord.depth(), 2);
            coord.set_open(OVERLAY_RUNTIME_CAPSULE, false);
            assert_eq!(coord.depth(), 1);
            assert!(coord.is_active());
            coord.clear_all();
            assert_eq!(coord.depth(), 0);
            assert!(!coord.is_active());
            view().child(text("airspace-ok"))
        }

        let root = nsh_testing::windowed_root::<Harness>();
        let mut app =
            nsh_testing::Headless::start(nsh_engine::EngineConfig::new(root)).expect("start");
        app.wait_for("airspace-ok").expect("harness ran");

        // Also validate pure BTreeSet transitions directly.
        let mut set = BTreeSet::new();
        set.insert(OVERLAY_RUNTIME_CAPSULE);
        let active_after_open = !set.is_empty();
        set.insert(OVERLAY_GROUP_EDITOR);
        let depth_two = set.len();
        set.remove(OVERLAY_RUNTIME_CAPSULE);
        let active_after_one_close = !set.is_empty();
        set.clear();
        let active_after_all_close = !set.is_empty();

        assert!(active_after_open);
        assert_eq!(depth_two, 2);
        assert!(active_after_one_close);
        assert!(!active_after_all_close);
    }
}
