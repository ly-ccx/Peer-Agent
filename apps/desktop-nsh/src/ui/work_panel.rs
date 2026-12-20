//! Right floating card: `工作现场` (`BotWorkPanel.tsx` + `MatterWorkList.tsx` 1:1).
//!
//! Renders authoritative `MatterPresentationV1` rows from `project.bot.readProjectionV1`
//! without locally re-translating status enums, followed by `项目工作台`
//! (`产出与文档 >`, `自动化与守望 >`) and the collapsible `历史与归档` bar.
//! Strictly zero full-bleed horizontal divider rules between sections.

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    element::{View, scroll},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{MatterProjectionItem, ProjectionSnapshot},
    ui::{
        controls::{floating_card, icon_button, neutral_badge, raised_section_card, status_dot},
        i18n::{Locale, UiStrings},
        icons::{CraftedObjectKind, PeerIconName, crafted_object_icon, peer_icon},
        theme::{
            CARD_HEADER_HEIGHT, FONT_SIZE_BODY, FONT_SIZE_META, FONT_SIZE_MICRO, FONT_SIZE_TITLE,
            FrostPalette, FrostTheme, RADIUS_CHIP, RADIUS_ROW, WORK_PANEL_WIDTH,
        },
        workbench::WorkbenchTabId,
    },
};

/// Right floating `工作现场` card (`352pt` wide, same elevation & radius as center paper card).
#[allow(clippy::too_many_arguments)]
pub fn work_panel_card(
    theme: Signal<FrostTheme>,
    locale: Locale,
    projection: Option<ProjectionSnapshot>,
    highlighted_matter_id: Signal<Option<String>>,
    archive_expanded: Signal<bool>,
    on_close: impl Fn() + 'static,
    on_open_history: impl Fn() + 'static,
    on_open_matter: Rc<dyn Fn(String)>,
    on_open_workbench: Rc<dyn Fn(WorkbenchTabId)>,
    on_open_automations: Rc<dyn Fn()>,
    on_open_capabilities: Rc<dyn Fn()>,
) -> View {
    let strings = UiStrings::for_locale(locale);
    let p = theme.get().palette();
    let dark = theme.get().is_dark();

    let active_items: Vec<MatterProjectionItem> = projection
        .as_ref()
        .map(|snap| snap.active_items().into_iter().cloned().collect())
        .unwrap_or_default();
    let archived_count = projection
        .as_ref()
        .map(ProjectionSnapshot::archived_count)
        .unwrap_or(0);

    let hover_bg = p.control_hover;
    let ring = p.focus_ring;

    floating_card(theme)
        .w(px(WORK_PANEL_WIDTH))
        .flex_shrink_0()
        .flex_col()
        // ── Embedded 48pt card header ──
        .child(
            view()
                .h(px(CARD_HEADER_HEIGHT))
                .px(px(14.0))
                .border_b_1()
                .border_color(p.hairline)
                .flex_row()
                .items_center()
                .justify_between()
                .flex_shrink_0()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(7.0))
                        .child(peer_icon(PeerIconName::ListPanel, 15.0, p.graphite_soft))
                        .child(
                            text(strings.work_panel_title)
                                .text_size(px(FONT_SIZE_TITLE))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.graphite_base),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            view()
                                .h(px(28.0))
                                .px(px(8.0))
                                .rounded(px(RADIUS_CHIP))
                                .flex_row()
                                .items_center()
                                .gap(px(5.0))
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .focus_visible(move |s| {
                                    s.outline(px(2.0))
                                        .outline_offset(px(1.0))
                                        .outline_color(ring)
                                })
                                .on_press(on_open_history)
                                .label(strings.history_button)
                                .child(peer_icon(PeerIconName::History, 13.5, p.graphite_soft))
                                .child(
                                    text(strings.history_button)
                                        .text_size(px(FONT_SIZE_META))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(p.graphite_soft),
                                ),
                        )
                        .child(icon_button(
                            theme,
                            PeerIconName::Close,
                            14.0,
                            28.0,
                            strings.work_panel_close,
                            || false,
                            on_close,
                        )),
                ),
        )
        // ── Scrollable three-card body (zero horizontal rules) ──
        .child(
            scroll().flex_1().child(
                view()
                    .p(px(12.0))
                    .flex_col()
                    .gap(px(10.0))
                    // Section 1: 任务书 (authoritative MatterPresentationV1 rows)
                    .child(matters_section(
                        theme,
                        locale,
                        strings,
                        &active_items,
                        highlighted_matter_id,
                        on_open_matter,
                        dark,
                        p,
                    ))
                    // Section 2: 项目工作台 (`产出与文档 >`, `自动化与守望 >`, `能力与扩展 >`)
                    .child(workbench_section(
                        theme,
                        strings,
                        on_open_workbench,
                        on_open_automations,
                        on_open_capabilities,
                        dark,
                        p,
                    ))
                    // Section 3: 历史与归档 collapsible strip
                    .child(archive_section(
                        theme,
                        strings,
                        archived_count,
                        archive_expanded,
                        p,
                    )),
            ),
        )
}

#[allow(clippy::too_many_arguments)]
fn matters_section(
    theme: Signal<FrostTheme>,
    locale: Locale,
    strings: UiStrings,
    active_items: &[MatterProjectionItem],
    highlighted_matter_id: Signal<Option<String>>,
    on_open_matter: Rc<dyn Fn(String)>,
    dark: bool,
    p: FrostPalette,
) -> View {
    let mut card = raised_section_card(theme)
        .p(px(12.0))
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
                    text(strings.active_matters_count(active_items.len()))
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.graphite_soft),
                ),
        );

    if active_items.is_empty() {
        return card.child(
            view()
                .py(px(10.0))
                .px(px(8.0))
                .rounded(px(RADIUS_ROW))
                .bg(p.paper_sunken)
                .flex_col()
                .gap(px(3.0))
                .child(
                    text(strings.no_active_matters)
                        .text_size(px(FONT_SIZE_META))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.graphite_base),
                )
                .child(
                    text(strings.matter_hint)
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.graphite_soft),
                ),
        );
    }

    let highlighted = highlighted_matter_id.get();
    let mut rows = view().flex_col().gap(px(4.0));
    for item in active_items {
        let is_selected = highlighted.as_deref() == Some(item.matter_id.as_str());
        rows = rows.child(matter_row(
            item,
            locale,
            is_selected,
            highlighted_matter_id,
            Rc::clone(&on_open_matter),
            dark,
            p,
        ));
    }

    card = card.child(rows);
    card
}

fn matter_row(
    item: &MatterProjectionItem,
    locale: Locale,
    is_selected: bool,
    highlighted_matter_id: Signal<Option<String>>,
    on_open_matter: Rc<dyn Fn(String)>,
    dark: bool,
    p: FrostPalette,
) -> View {
    let matter_id = item.matter_id.clone();
    let title = item.display_title(locale).to_owned();
    let badge_text = item.authoritative_badge(locale).to_owned();
    let tone = item.tone();
    let elapsed = item.formatted_duration();
    let hover_bg = p.paper_hover;

    view()
        .w_full()
        .px(px(8.0))
        .py(px(8.0))
        .rounded(px(RADIUS_ROW))
        .flex_row()
        .items_center()
        .gap(px(9.0))
        .cursor_pointer()
        .bg(if is_selected {
            p.paper_hover
        } else {
            p.paper_raised.opacity(0.0)
        })
        .hover(move |s| s.bg(hover_bg))
        .on_press(move || {
            highlighted_matter_id.set(Some(matter_id.clone()));
            on_open_matter(matter_id.clone());
        })
        .label(title.clone())
        .child(crafted_object_icon(CraftedObjectKind::Matter, 24.0, dark))
        .child(
            view()
                .flex_1()
                .min_w_0()
                .flex_col()
                .gap(px(3.0))
                .child(
                    text(title)
                        .text_size(px(FONT_SIZE_META))
                        .font_weight(FontWeight::MEDIUM)
                        .truncate()
                        .text_color(p.graphite_base),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(5.0))
                        .child(status_dot(tone, 6.0, None, p))
                        .when(!badge_text.is_empty(), |v| {
                            v.child(
                                text(badge_text)
                                    .text_size(px(FONT_SIZE_MICRO))
                                    .truncate()
                                    .text_color(p.graphite_soft),
                            )
                        }),
                ),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .flex_shrink_0()
                .when(!elapsed.is_empty(), |v| {
                    v.child(
                        text(elapsed)
                            .text_size(px(FONT_SIZE_MICRO))
                            .whitespace_nowrap()
                            .text_color(p.graphite_mute),
                    )
                })
                .child(peer_icon(PeerIconName::ChevronRight, 13.0, p.graphite_mute)),
        )
}

fn workbench_section(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    on_open_workbench: Rc<dyn Fn(WorkbenchTabId)>,
    on_open_automations: Rc<dyn Fn()>,
    on_open_capabilities: Rc<dyn Fn()>,
    dark: bool,
    p: FrostPalette,
) -> View {
    let hover_bg = p.paper_hover;
    let open_docs = Rc::clone(&on_open_workbench);
    let entry_row = |leading: View, label_str: &'static str, on_click: Rc<dyn Fn()>| {
        view()
            .w_full()
            .h(px(36.0))
            .px(px(8.0))
            .rounded(px(RADIUS_ROW))
            .flex_row()
            .items_center()
            .justify_between()
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_press(move || on_click())
            .label(label_str)
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(9.0))
                    .child(leading)
                    .child(
                        text(label_str)
                            .text_size(px(FONT_SIZE_META))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.graphite_base),
                    ),
            )
            .child(peer_icon(PeerIconName::ChevronRight, 13.0, p.graphite_mute))
    };

    let auto_icon = view()
        .w(px(24.0))
        .h(px(24.0))
        .rounded(px(RADIUS_CHIP))
        .bg(p.paper_sunken)
        .items_center()
        .justify_center()
        .child(peer_icon(PeerIconName::Repeat, 13.0, p.graphite_soft));

    let cap_icon = view()
        .w(px(24.0))
        .h(px(24.0))
        .rounded(px(RADIUS_CHIP))
        .bg(p.paper_sunken)
        .items_center()
        .justify_center()
        .child(peer_icon(PeerIconName::Blocks, 13.0, p.graphite_soft));

    raised_section_card(theme)
        .p(px(12.0))
        .flex_col()
        .gap(px(6.0))
        .child(
            text(strings.workbench_heading)
                .text_size(px(FONT_SIZE_BODY))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.graphite_base),
        )
        .child(entry_row(
            crafted_object_icon(CraftedObjectKind::Markdown, 24.0, dark),
            strings.documents_entry,
            Rc::new(move || open_docs(WorkbenchTabId::Files)),
        ))
        .child(entry_row(
            auto_icon,
            strings.automations_entry,
            on_open_automations,
        ))
        .child(entry_row(
            cap_icon,
            strings.bot_capabilities,
            on_open_capabilities,
        ))
}

fn archive_section(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    archived_count: usize,
    archive_expanded: Signal<bool>,
    p: FrostPalette,
) -> View {
    let expanded = archive_expanded.get();
    let hover_bg = p.paper_hover;

    let mut card = raised_section_card(theme)
        .p(px(10.0))
        .flex_col()
        .gap(px(6.0))
        .child(
            view()
                .w_full()
                .h(px(28.0))
                .px(px(6.0))
                .rounded(px(RADIUS_CHIP))
                .flex_row()
                .items_center()
                .justify_between()
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_press(move || archive_expanded.update(|v| *v = !*v))
                .label(strings.archive_heading)
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(peer_icon(
                            if expanded {
                                PeerIconName::ChevronDown
                            } else {
                                PeerIconName::ChevronRight
                            },
                            13.0,
                            p.graphite_soft,
                        ))
                        .child(
                            text(strings.archive_heading)
                                .text_size(px(FONT_SIZE_META))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.graphite_base),
                        )
                        .child(
                            text(if expanded {
                                strings.archive_expanded
                            } else {
                                strings.archive_collapsed
                            })
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(p.graphite_mute),
                        ),
                )
                .child(neutral_badge(theme, archived_count.to_string())),
        );

    if expanded {
        card = card.child(
            view()
                .px(px(8.0))
                .py(px(8.0))
                .rounded(px(RADIUS_CHIP))
                .bg(p.paper_sunken)
                .child(
                    text(strings.no_history)
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.graphite_soft),
                ),
        );
    }

    card
}
