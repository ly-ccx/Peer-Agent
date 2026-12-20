//! Window Model v2 independent multi-open `NativeResourceWindow` manager & surface
//! (`resource-window-controller.mjs` + `ResourceTabStrip.tsx` pure-Rust port).
//!
//! Architecture invariants (ADR 166 Wave 3):
//! - Uses NSH v0.10.1 `WindowKind::Normal` with the same frameless `48pt` custom title bar
//!   and synchronized Paper/Obsidian Frost v2 theme;
//! - Multiple independent resource windows can remain open simultaneously alongside the main
//!   window, all sharing ONE in-process `RuntimeBridge` & `LocalCoreClient` (zero duplicate
//!   Core connections and zero cross-window JSON serialization);
//! - Each window owns its own multi-tab `ResourceTabStrip`, per-window back/forward history
//!   stack (`ResourceWindowHistory`), and isolated focus;
//! - Closing any resource window releases ONLY that window's view tree and NEVER terminates
//!   `peer-native` or active background turns.

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    desktop::WindowAttributes,
    element::View,
    geometry::{px, size},
    prelude::*,
};

use crate::{
    rpc::WorkbenchWorkspaceState,
    ui::{
        airspace::OverlayAirspaceCoordinator,
        controls::{floating_card, icon_button},
        i18n::{Locale, UiStrings},
        icons::{PeerIconName, peer_icon},
        main_window_title_bar,
        theme::{
            FONT_SIZE_MICRO, FrostTheme, RADIUS_CHIP, SHELL_PADDING, TITLE_BAR_HEIGHT,
            TRAFFIC_LIGHTS_CLEARANCE, segment_active_shadow,
        },
        workbench::{
            ActiveSelectionDraft, DiffDisplayMode, DocumentViewMode, WorkbenchCallbacks,
            WorkbenchTabId, workbench_surface_view,
        },
    },
};

/// Single tab inside an independent `NativeResourceWindow`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceWindowTab {
    pub id: String,
    pub title: String,
    pub kind: WorkbenchTabId,
    pub file_path: Option<String>,
    pub matter_id: Option<String>,
}

/// History entry recorded per `NativeResourceWindow`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceWindowNavEntry {
    pub tab_id: String,
    pub kind: WorkbenchTabId,
    pub file_path: Option<String>,
}

/// Per-window browser-style Back / Forward navigation stack.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ResourceWindowHistory {
    pub entries: Vec<ResourceWindowNavEntry>,
    pub cursor: usize,
}

impl ResourceWindowHistory {
    pub fn with_initial(entry: ResourceWindowNavEntry) -> Self {
        Self {
            entries: vec![entry],
            cursor: 0,
        }
    }

    pub fn push(&mut self, entry: ResourceWindowNavEntry) {
        if self.entries.get(self.cursor) == Some(&entry) {
            return;
        }
        if !self.entries.is_empty() && self.cursor + 1 < self.entries.len() {
            self.entries.truncate(self.cursor + 1);
        }
        self.entries.push(entry);
        self.cursor = self.entries.len().saturating_sub(1);
    }

    pub fn can_back(&self) -> bool {
        self.cursor > 0 && !self.entries.is_empty()
    }

    pub fn can_forward(&self) -> bool {
        !self.entries.is_empty() && self.cursor + 1 < self.entries.len()
    }

    pub fn back(&mut self) -> Option<&ResourceWindowNavEntry> {
        if !self.can_back() {
            return None;
        }
        self.cursor -= 1;
        self.entries.get(self.cursor)
    }

    pub fn forward(&mut self) -> Option<&ResourceWindowNavEntry> {
        if !self.can_forward() {
            return None;
        }
        self.cursor += 1;
        self.entries.get(self.cursor)
    }

    pub fn current(&self) -> Option<&ResourceWindowNavEntry> {
        self.entries.get(self.cursor)
    }
}

/// Complete state of one independent `NativeResourceWindow`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceWindowInstance {
    pub window_id: String,
    pub workspace_id: String,
    pub title: String,
    pub tabs: Vec<ResourceWindowTab>,
    pub active_tab_id: String,
    pub history: ResourceWindowHistory,
    pub open: bool,
    pub focused: bool,
}

impl ResourceWindowInstance {
    pub fn active_tab(&self) -> Option<&ResourceWindowTab> {
        self.tabs
            .iter()
            .find(|t| t.id == self.active_tab_id)
            .or_else(|| self.tabs.first())
    }
}

/// In-process multi-window manager tracking all open `NativeResourceWindow` instances.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ResourceWindowManager {
    next_seq: u64,
    pub windows: Vec<ResourceWindowInstance>,
}

impl ResourceWindowManager {
    pub fn open_window(
        &mut self,
        workspace_id: impl Into<String>,
        title: impl Into<String>,
        initial_tab: ResourceWindowTab,
    ) -> String {
        self.next_seq = self.next_seq.saturating_add(1);
        let window_id = format!("resource-window-{}", self.next_seq);
        for w in &mut self.windows {
            w.focused = false;
        }
        let nav = ResourceWindowNavEntry {
            tab_id: initial_tab.id.clone(),
            kind: initial_tab.kind,
            file_path: initial_tab.file_path.clone(),
        };
        self.windows.push(ResourceWindowInstance {
            window_id: window_id.clone(),
            workspace_id: workspace_id.into(),
            title: title.into(),
            active_tab_id: initial_tab.id.clone(),
            tabs: vec![initial_tab],
            history: ResourceWindowHistory::with_initial(nav),
            open: true,
            focused: true,
        });
        window_id
    }

    pub fn close_window(&mut self, window_id: &str) -> bool {
        let before = self.windows.len();
        self.windows.retain(|w| w.window_id != window_id);
        before != self.windows.len()
    }

    pub fn open_count(&self) -> usize {
        self.windows.iter().filter(|w| w.open).count()
    }

    pub fn focus_window(&mut self, window_id: &str) {
        for w in &mut self.windows {
            w.focused = w.window_id == window_id;
        }
    }

    pub fn add_tab(&mut self, window_id: &str, tab: ResourceWindowTab) -> bool {
        let Some(win) = self.windows.iter_mut().find(|w| w.window_id == window_id) else {
            return false;
        };
        if !win.tabs.iter().any(|t| t.id == tab.id) {
            win.tabs.push(tab.clone());
        }
        win.active_tab_id = tab.id.clone();
        win.history.push(ResourceWindowNavEntry {
            tab_id: tab.id,
            kind: tab.kind,
            file_path: tab.file_path,
        });
        true
    }

    pub fn activate_tab(&mut self, window_id: &str, tab_id: &str) -> bool {
        let Some(win) = self.windows.iter_mut().find(|w| w.window_id == window_id) else {
            return false;
        };
        let Some(tab) = win.tabs.iter().find(|t| t.id == tab_id).cloned() else {
            return false;
        };
        win.active_tab_id = tab.id.clone();
        win.history.push(ResourceWindowNavEntry {
            tab_id: tab.id,
            kind: tab.kind,
            file_path: tab.file_path,
        });
        true
    }

    pub fn close_tab(&mut self, window_id: &str, tab_id: &str) -> bool {
        let Some(win) = self.windows.iter_mut().find(|w| w.window_id == window_id) else {
            return false;
        };
        let Some(pos) = win.tabs.iter().position(|t| t.id == tab_id) else {
            return false;
        };
        win.tabs.remove(pos);
        if win.tabs.is_empty() {
            self.windows.retain(|w| w.window_id != window_id);
            return true;
        }
        if win.active_tab_id == tab_id {
            let next_idx = pos.min(win.tabs.len().saturating_sub(1));
            if let Some(next_tab) = win.tabs.get(next_idx) {
                win.active_tab_id = next_tab.id.clone();
            }
        }
        true
    }

    pub fn go_back(&mut self, window_id: &str) -> Option<ResourceWindowNavEntry> {
        let win = self.windows.iter_mut().find(|w| w.window_id == window_id)?;
        let entry = win.history.back()?.clone();
        if win.tabs.iter().any(|t| t.id == entry.tab_id) {
            win.active_tab_id = entry.tab_id.clone();
        }
        Some(entry)
    }

    pub fn go_forward(&mut self, window_id: &str) -> Option<ResourceWindowNavEntry> {
        let win = self.windows.iter_mut().find(|w| w.window_id == window_id)?;
        let entry = win.history.forward()?.clone();
        if win.tabs.iter().any(|t| t.id == entry.tab_id) {
            win.active_tab_id = entry.tab_id.clone();
        }
        Some(entry)
    }
}

/// Builds Window Model v2 `WindowAttributes` matching the frameless 48pt Peer Agent main window.
pub fn resource_window_attributes() -> WindowAttributes {
    let mut attrs = WindowAttributes::default();
    attrs.title_bar = Some(main_window_title_bar());
    attrs.backdrop = Some(crate::ui::surface_effects::backdrop(false));
    attrs.min_size = Some(Some(size(px(840.0), px(560.0))));
    attrs
}

/// Callbacks wired from a rendered `NativeResourceWindow` surface.
#[derive(Clone)]
pub struct ResourceWindowCallbacks {
    pub on_activate_tab: Rc<dyn Fn(String)>,
    pub on_close_tab: Rc<dyn Fn(String)>,
    pub on_new_tab: Rc<dyn Fn()>,
    pub on_back: Rc<dyn Fn()>,
    pub on_forward: Rc<dyn Fn()>,
    pub on_toggle_theme: Rc<dyn Fn()>,
    pub workbench: WorkbenchCallbacks,
}

/// Renders the complete frameless 48pt `NativeResourceWindow` UI surface:
/// - Top 48pt chrome bar with traffic-light clearance, Back/Forward history controls,
///   borderless multi-tab `ResourceTabStrip`, and theme sync control;
/// - Floating Paper/Obsidian Workbench card with split File Tree + Virtualized DiffView +
///   Selection Feedback capsule.
#[allow(clippy::too_many_arguments)]
pub fn native_resource_window_surface(
    theme: Signal<FrostTheme>,
    locale: Locale,
    instance: &ResourceWindowInstance,
    workspace: &WorkbenchWorkspaceState,
    initial_doc_mode: DocumentViewMode,
    initial_diff_mode: DiffDisplayMode,
    initial_feedback: Option<ActiveSelectionDraft>,
    airspace: OverlayAirspaceCoordinator,
    callbacks: ResourceWindowCallbacks,
) -> View {
    let strings = UiStrings::for_locale(locale);
    let p = theme.get().palette();
    let initial_wb_tab = instance
        .active_tab()
        .map(|t| t.kind)
        .unwrap_or(WorkbenchTabId::Documents);
    let active_wb_tab = signal(initial_wb_tab);
    let doc_mode = signal(initial_doc_mode);
    let diff_mode = signal(initial_diff_mode);

    let back_cb = Rc::clone(&callbacks.on_back);
    let fwd_cb = Rc::clone(&callbacks.on_forward);
    let new_tab_cb = Rc::clone(&callbacks.on_new_tab);
    let toggle_theme_cb = Rc::clone(&callbacks.on_toggle_theme);

    // ── Built-in borderless multi-tab ResourceTabStrip ──
    let mut tab_strip = view()
        .flex_1()
        .min_w_0()
        .flex_row()
        .items_center()
        .gap(px(4.0));

    for tab in &instance.tabs {
        let is_active = tab.id == instance.active_tab_id;
        let act_cb = Rc::clone(&callbacks.on_activate_tab);
        let cls_cb = Rc::clone(&callbacks.on_close_tab);
        let tid_a = tab.id.clone();
        let tid_c = tab.id.clone();
        let kind_a = tab.kind;
        let t = theme.get();
        let hover_bg = p.chrome_hover;

        tab_strip = tab_strip.child(
            view()
                .h(px(30.0))
                .pl(px(10.0))
                .pr(px(6.0))
                .rounded(px(RADIUS_CHIP))
                .bg(if is_active {
                    p.segment_active_bg
                } else {
                    p.chrome_canvas.opacity(0.0)
                })
                .when(is_active, |v| {
                    v.style_with(move |s| s.shadow(segment_active_shadow(t)))
                })
                .hover(move |s| {
                    s.bg(if is_active {
                        p.segment_active_bg
                    } else {
                        hover_bg
                    })
                })
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .cursor_pointer()
                .on_press(move || {
                    active_wb_tab.set(kind_a);
                    act_cb(tid_a.clone());
                })
                .label(tab.title.clone())
                .child(peer_icon(
                    tab.kind.icon(),
                    12.5,
                    if is_active {
                        p.graphite_base
                    } else {
                        p.graphite_soft
                    },
                ))
                .child(
                    text(tab.title.clone())
                        .text_size(px(FONT_SIZE_MICRO))
                        .font_weight(if is_active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .whitespace_nowrap()
                        .text_color(if is_active {
                            p.graphite_base
                        } else {
                            p.graphite_soft
                        }),
                )
                .child(
                    view()
                        .w(px(18.0))
                        .h(px(18.0))
                        .rounded(px(RADIUS_CHIP))
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_press(move || cls_cb(tid_c.clone()))
                        .label(format!("关闭 {}", tab.title))
                        .child(peer_icon(PeerIconName::Close, 11.0, p.graphite_mute)),
                ),
        );
    }

    tab_strip = tab_strip.child(icon_button(
        theme,
        PeerIconName::Plus,
        13.5,
        26.0,
        strings.resource_window_new_tab,
        || false,
        move || new_tab_cb(),
    ));

    // ── Frameless 48pt Window Chrome Bar ──
    let top_bar = view()
        .h(px(TITLE_BAR_HEIGHT))
        .pl(px(TRAFFIC_LIGHTS_CLEARANCE))
        .pr(px(12.0))
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .flex_shrink_0()
        .window_drag(true)
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(2.0))
                .flex_shrink_0()
                .child(icon_button(
                    theme,
                    PeerIconName::ChevronLeft,
                    14.0,
                    26.0,
                    strings.resource_window_back,
                    || false,
                    move || back_cb(),
                ))
                .child(icon_button(
                    theme,
                    PeerIconName::ChevronRight,
                    14.0,
                    26.0,
                    strings.resource_window_forward,
                    || false,
                    move || fwd_cb(),
                )),
        )
        .child(tab_strip)
        .child(icon_button(
            theme,
            if theme.get().is_dark() {
                PeerIconName::Sun
            } else {
                PeerIconName::Moon
            },
            14.0,
            26.0,
            "Theme",
            || false,
            move || toggle_theme_cb(),
        ));

    // ── Floating Workbench Paper/Obsidian Surface ──
    let body_card = floating_card(theme)
        .flex_1()
        .min_h_0()
        .w_full()
        .p(px(12.0))
        .flex_col()
        .child(workbench_surface_view(
            theme,
            locale,
            workspace,
            active_wb_tab,
            doc_mode,
            diff_mode,
            initial_feedback,
            true,
            airspace,
            None,
            callbacks.workbench,
        ));

    view()
        .flex_1()
        .min_h_0()
        .w_full()
        .flex_col()
        .bg(move || crate::ui::surface_effects::shell_color(theme.get(), 72))
        .label(instance.title.clone())
        .child(top_bar)
        .child(
            view()
                .flex_1()
                .min_h_0()
                .w_full()
                .px(px(SHELL_PADDING))
                .pb(px(SHELL_PADDING))
                .flex_col()
                .child(body_card),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resource_window_manager_handles_multi_open_tabs_history_and_isolated_close() {
        let mut mgr = ResourceWindowManager::default();
        let w1 = mgr.open_window(
            "ws-1",
            "Diff Window",
            ResourceWindowTab {
                id: "tab-diff".to_owned(),
                title: "diff_view.rs".to_owned(),
                kind: WorkbenchTabId::Documents,
                file_path: Some("src/diff_view.rs".to_owned()),
                matter_id: None,
            },
        );
        let w2 = mgr.open_window(
            "ws-1",
            "Pages Window",
            ResourceWindowTab {
                id: "tab-pages".to_owned(),
                title: "Pages".to_owned(),
                kind: WorkbenchTabId::Pages,
                file_path: None,
                matter_id: None,
            },
        );
        assert_eq!(mgr.open_count(), 2);
        assert!(mgr.windows[1].focused);
        assert!(!mgr.windows[0].focused);

        // Add & switch tabs in w1, then navigate Back and Forward independently of w2.
        assert!(mgr.add_tab(
            &w1,
            ResourceWindowTab {
                id: "tab-changes".to_owned(),
                title: "Changes".to_owned(),
                kind: WorkbenchTabId::Changes,
                file_path: None,
                matter_id: None,
            }
        ));
        assert_eq!(mgr.windows[0].active_tab_id, "tab-changes");
        assert!(mgr.windows[0].history.can_back());
        let back = mgr.go_back(&w1).expect("back works");
        assert_eq!(back.tab_id, "tab-diff");
        assert_eq!(mgr.windows[0].active_tab_id, "tab-diff");
        let fwd = mgr.go_forward(&w1).expect("forward works");
        assert_eq!(fwd.tab_id, "tab-changes");

        // Closing w1 leaves w2 untouched.
        assert!(mgr.close_window(&w1));
        assert_eq!(mgr.open_count(), 1);
        assert_eq!(mgr.windows[0].window_id, w2);
    }
}
