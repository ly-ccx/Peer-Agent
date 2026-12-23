//! macOS dynamic light/dark Dock icon & cross-platform unread attention badge
//! (ADR 166 §4.1 #15, §5.3).
//!
//! Both Dock icon variants are copied byte-for-byte into `apps/desktop-nsh/assets/dock/`
//! and embedded at compile time so Wave 7 deletion of `apps/desktop/` leaves zero
//! missing asset paths. The actual `NSApplication::setApplicationIconImage` call is
//! isolated behind `crate::platform::set_macos_dock_icon_bytes` in `src/platform/macos.rs`
//! and dispatched onto the macOS main thread via `nsh_core::element::run_on_main_thread`.

#![forbid(unsafe_code)]

use nsh_core::platform::Appearance;

/// Light appearance macOS Dock icon (byte-identical to `apps/desktop/build/icon-macos-dock.png`).
pub const DOCK_ICON_LIGHT_PNG: &[u8] = include_bytes!("../../assets/dock/icon-macos-dock.png");

/// Dark appearance macOS Dock icon (byte-identical to `apps/desktop/build/icon-macos-dock-dark.png`).
pub const DOCK_ICON_DARK_PNG: &[u8] = include_bytes!("../../assets/dock/icon-macos-dock-dark.png");

/// Resolved macOS Dock icon variant matching OS appearance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DockIconVariant {
    Light,
    Dark,
}

impl DockIconVariant {
    pub const fn from_dark(is_dark: bool) -> Self {
        if is_dark { Self::Dark } else { Self::Light }
    }

    pub const fn from_appearance(appearance: Appearance) -> Self {
        match appearance {
            Appearance::Dark => Self::Dark,
            Appearance::Light | Appearance::System => Self::Light,
        }
    }

    pub const fn png_bytes(self) -> &'static [u8] {
        match self {
            Self::Light => DOCK_ICON_LIGHT_PNG,
            Self::Dark => DOCK_ICON_DARK_PNG,
        }
    }

    pub const fn asset_name(self) -> &'static str {
        match self {
            Self::Light => "icon-macos-dock.png",
            Self::Dark => "icon-macos-dock-dark.png",
        }
    }
}

/// Resolves the Dock icon variant for an OS appearance setting.
pub const fn resolve_dock_icon(appearance: Appearance) -> DockIconVariant {
    DockIconVariant::from_appearance(appearance)
}

/// Formats the macOS Dock tile badge text from the `needs_you` attention count.
/// Empty string clears the badge when idle.
pub fn format_dock_badge(needs_you_count: u32) -> String {
    if needs_you_count == 0 {
        String::new()
    } else if needs_you_count > 99 {
        "99+".to_owned()
    } else {
        needs_you_count.to_string()
    }
}

/// Stateful controller synchronizing macOS dynamic Dock icon and cross-platform
/// unread `needs_you` badge without redundant AppKit main-thread dispatches.
#[derive(Debug, Default)]
pub struct DockIconController {
    last_variant: Option<DockIconVariant>,
    ready_seen: bool,
    last_badge: Option<u32>,
    icon_apply_count: u64,
    badge_apply_count: u64,
}

impl DockIconController {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn current_variant(&self) -> Option<DockIconVariant> {
        self.last_variant
    }

    pub fn current_badge(&self) -> Option<u32> {
        self.last_badge
    }

    pub fn icon_apply_count(&self) -> u64 {
        self.icon_apply_count
    }

    pub fn badge_apply_count(&self) -> u64 {
        self.badge_apply_count
    }

    /// AppKit can replace the early icon while finishing application startup.
    /// Reassert the resolved appearance once when settings become authoritative.
    pub fn sync_after_settings(&mut self, is_dark: bool, ready: bool, capture: bool) -> bool {
        if ready && !self.ready_seen {
            self.ready_seen = true;
            self.last_variant = None;
        }
        self.sync_dark_mode(is_dark, capture)
    }
    /// Synchronizes the Dock icon to match `is_dark`.
    /// Returns `true` when the variant changed and an update was emitted.
    /// During `embedded_capture` (`Prohibited` offscreen mode), skips AppKit mutation
    /// while still updating internal state for deterministic assertions.
    pub fn sync_dark_mode(&mut self, is_dark: bool, embedded_capture: bool) -> bool {
        let variant = DockIconVariant::from_dark(is_dark);
        if self.last_variant == Some(variant) {
            return false;
        }
        self.last_variant = Some(variant);
        self.icon_apply_count = self.icon_apply_count.saturating_add(1);

        if !embedded_capture && nsh_core::element::try_os().is_some() {
            let bytes = variant.png_bytes();
            std::mem::drop(nsh_core::element::run_on_main_thread(move || {
                crate::platform::set_macos_dock_icon_bytes(bytes)
            }));
        }
        true
    }

    /// Synchronizes the Dock icon from an explicit [`Appearance`].
    pub fn sync_appearance(&mut self, appearance: Appearance, embedded_capture: bool) -> bool {
        self.sync_dark_mode(matches!(appearance, Appearance::Dark), embedded_capture)
    }

    /// Synchronizes the unread `needs_you` badge count (`0` clears the badge).
    /// Returns `true` when the badge changed.
    pub fn sync_badge(&mut self, needs_you_count: u32, embedded_capture: bool) -> bool {
        if self.last_badge == Some(needs_you_count) {
            return false;
        }
        self.last_badge = Some(needs_you_count);
        self.badge_apply_count = self.badge_apply_count.saturating_add(1);

        if !embedded_capture && nsh_core::element::try_os().is_some() {
            nsh_core::element::set_badge(needs_you_count);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reapplies_once_on_settings_publication() {
        let mut dock = DockIconController::new();
        assert!(dock.sync_after_settings(false, false, true));
        assert!(dock.sync_after_settings(false, true, true));
        assert!(!dock.sync_after_settings(false, true, true));
        assert!(dock.sync_after_settings(true, true, true));
    }
    #[test]
    fn embedded_dock_icons_are_valid_png_and_distinct() {
        const PNG_MAGIC: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
        assert!(DOCK_ICON_LIGHT_PNG.starts_with(&PNG_MAGIC));
        assert!(DOCK_ICON_DARK_PNG.starts_with(&PNG_MAGIC));
        assert_ne!(DOCK_ICON_LIGHT_PNG, DOCK_ICON_DARK_PNG);
        assert!(DOCK_ICON_LIGHT_PNG.len() > 10_000);
        assert!(DOCK_ICON_DARK_PNG.len() > 10_000);
    }

    #[test]
    fn dock_controller_deduplicates_appearance_and_badge_sync() {
        let mut ctrl = DockIconController::new();
        assert!(ctrl.sync_appearance(Appearance::Light, true));
        assert_eq!(ctrl.current_variant(), Some(DockIconVariant::Light));
        assert_eq!(ctrl.icon_apply_count(), 1);
        assert!(!ctrl.sync_appearance(Appearance::Light, true));
        assert_eq!(ctrl.icon_apply_count(), 1);

        assert!(ctrl.sync_appearance(Appearance::Dark, true));
        assert_eq!(ctrl.current_variant(), Some(DockIconVariant::Dark));
        assert_eq!(ctrl.icon_apply_count(), 2);

        assert!(ctrl.sync_badge(3, true));
        assert_eq!(ctrl.current_badge(), Some(3));
        assert_eq!(format_dock_badge(3), "3");
        assert!(!ctrl.sync_badge(3, true));
        assert_eq!(ctrl.badge_apply_count(), 1);

        assert!(ctrl.sync_badge(0, true));
        assert_eq!(format_dock_badge(0), "");
        assert_eq!(format_dock_badge(120), "99+");
        assert_eq!(ctrl.badge_apply_count(), 2);
    }
}
