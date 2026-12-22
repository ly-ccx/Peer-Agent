//! Borderless Frost v2 Workbench Tab Strip covering all 7 core views:
//! `plan`, `files`, `documents`, `changes`, `pages`, `terminal`, `preview`.

#![forbid(unsafe_code)]

use nsh_core::{element::View, geometry::px, prelude::*};

use crate::ui::{
    i18n::UiStrings,
    icons::{PeerIconName, peer_icon},
    theme::{FONT_SIZE_MICRO, FrostTheme, RADIUS_CHIP, RADIUS_CONTROL, segment_active_shadow},
};

/// All 7 core Workbench tabs (ADR 166 Wave 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum WorkbenchTabId {
    Plan,
    Files,
    #[default]
    Documents,
    Changes,
    Pages,
    Terminal,
    Preview,
}

impl WorkbenchTabId {
    pub const ALL: &'static [WorkbenchTabId] = &[
        Self::Plan,
        Self::Files,
        Self::Documents,
        Self::Changes,
        Self::Pages,
        Self::Terminal,
        Self::Preview,
    ];

    pub const fn label(self, strings: UiStrings) -> &'static str {
        match self {
            Self::Plan => strings.wb_tab_plan,
            Self::Files => strings.wb_tab_files,
            Self::Documents => strings.wb_tab_documents,
            Self::Changes => strings.wb_tab_changes,
            Self::Pages => strings.wb_tab_pages,
            Self::Terminal => strings.wb_tab_terminal,
            Self::Preview => strings.wb_tab_preview,
        }
    }

    pub const fn icon(self) -> PeerIconName {
        match self {
            Self::Plan => PeerIconName::Target,
            Self::Files => PeerIconName::Folder,
            Self::Documents => PeerIconName::FileText,
            Self::Changes => PeerIconName::GitBranch,
            Self::Pages => PeerIconName::Blocks,
            Self::Terminal => PeerIconName::Terminal,
            Self::Preview => PeerIconName::Monitor,
        }
    }
}

/// Renders the borderless Frost v2 tab strip for switching between all 7 Workbench views.
pub fn workbench_tab_strip(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    active_tab: Signal<WorkbenchTabId>,
    on_select: impl Fn(WorkbenchTabId) + Copy + 'static,
) -> View {
    let mut track = view()
        .self_start()
        .max_w(percentage(1.0))
        .p(px(3.0))
        .rounded(px(RADIUS_CONTROL))
        .bg(move || theme.get().palette().segment_track)
        .flex_row()
        .items_center()
        .flex_wrap()
        .gap(px(2.0));

    for &tab in WorkbenchTabId::ALL {
        let label_text = tab.label(strings);
        let icon = tab.icon();
        let tab_btn = view()
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(RADIUS_CHIP))
            .cursor_pointer()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .bg(move || {
                let p = theme.get().palette();
                if active_tab.get() == tab {
                    p.segment_active_bg
                } else {
                    p.segment_track.opacity(0.0)
                }
            })
            .style_with(move |s| {
                if active_tab.get() == tab {
                    s.shadow(segment_active_shadow(theme.get()))
                } else {
                    s
                }
            })
            .on_press(move || {
                active_tab.set(tab);
                on_select(tab);
            })
            .label(label_text)
            .child(dynamic(move || {
                let p = theme.get().palette();
                let color = if active_tab.get() == tab {
                    p.segment_active_fg
                } else {
                    p.graphite_soft
                };
                peer_icon(icon, 12.0, color)
            }))
            .child(
                text(label_text)
                    .text_size(px(FONT_SIZE_MICRO))
                    .font_weight(FontWeight::MEDIUM)
                    .whitespace_nowrap()
                    .text_color(move || {
                        let p = theme.get().palette();
                        if active_tab.get() == tab {
                            p.segment_active_fg
                        } else {
                            p.graphite_soft
                        }
                    }),
            );
        track = track.child(tab_btn);
    }

    track
}

pub(super) fn compact(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    tab: Signal<WorkbenchTabId>,
) -> View {
    use crate::ui::native_menu::{Item, menu_button};
    let zh = strings.locale.is_zh();
    let main = [
        WorkbenchTabId::Files,
        WorkbenchTabId::Documents,
        WorkbenchTabId::Changes,
    ];
    let mut row = view()
        .flex_row()
        .w_full()
        .items_center()
        .gap(px(4.))
        .flex_shrink_0();
    for t in main {
        row = row.child(
            view()
                .px(px(10.))
                .h(px(30.))
                .rounded(px(RADIUS_CHIP))
                .justify_center()
                .bg(move || {
                    if t == tab.get() {
                        theme.get().selected_on_card()
                    } else {
                        theme.get().palette().paper_sheet.opacity(0.)
                    }
                })
                .hover(move |s| s.bg(theme.get().palette().control_hover))
                .cursor_pointer()
                .label(t.label(strings))
                .on_press(move || tab.set(t))
                .child(
                    text(t.label(strings))
                        .text_size(px(13.))
                        .text_color(move || theme.get().palette().graphite_base),
                ),
        );
    }
    row.child(view().flex_1()).child(dynamic(move || {
        let current = tab.get();
        let label = if !main.contains(&current) {
            current.label(strings)
        } else if zh {
            "更多"
        } else {
            "More"
        };
        menu_button(theme, label.into(), move || {
            WorkbenchTabId::ALL
                .iter()
                .filter(|t| !main.contains(t))
                .map(|&t| {
                    let mut item = Item::new(t.label(strings), move || tab.set(t));
                    item.checked = t == current;
                    Some(item)
                })
                .collect()
        })
    }))
}
