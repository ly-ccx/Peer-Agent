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
        controls::{icon_button, neutral_badge, status_dot},
        i18n::{Locale, UiStrings},
        icons::{CraftedObjectKind, PeerIconName, crafted_object_icon, peer_icon},
        theme::{
            CARD_HEADER_HEIGHT, FONT_SIZE_BODY, FONT_SIZE_META, FONT_SIZE_MICRO, FONT_SIZE_TITLE,
            FrostPalette, FrostTheme, RADIUS_CHIP, RADIUS_ROW,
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
    on_open_matter: Rc<dyn Fn(String)>,
    on_open_workbench: Rc<dyn Fn(WorkbenchTabId)>,
    on_open_automations: Rc<dyn Fn()>,
    on_open_capabilities: Rc<dyn Fn()>,
) -> View {
    let strings = UiStrings::for_locale(locale);
    let p = theme.get().palette();
    let dark = theme.get().is_dark();

    let fields = use_context::<super::runtime_fields::RuntimeFields>();
    let workspace = use_context::<Workspace>();
    let checkout_ws = workspace.as_ref().map(|w| w.0.clone()).unwrap_or_default();
    let ws = checkout_ws.clone();
    let failed = computed(move || {
        fields.is_some_and(|f| {
            f.live
                .with(|s| s.projection_reads.get(&ws) == Some(&crate::state::reads::Read::Failed))
        })
    });
    let projection = computed(move || match fields.zip(workspace.as_ref()) {
        Some((f, ws)) if !ws.0.is_empty() => f.projection(&ws.0).get(),
        _ => projection.clone(),
    });
    let known = computed(move || projection.with(Option::is_some));

    if let Some(send) = use_context::<super::shell_wave4::SettingsDispatch>()
        && !checkout_ws.is_empty()
    {
        let ws = checkout_ws.clone();
        // Key strictly on the active matter ID list — never `p.generation` or
        // `updated_at` — so routine status/elapsed refreshes do not spam RequestCheckouts.
        let active_matter_ids = computed(move || {
            projection.with(|p| {
                p.as_ref()
                    .map(|p| {
                        p.active_items()
                            .into_iter()
                            .map(|m| m.matter_id.clone())
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
            })
        });
        effect(move || {
            let _ = active_matter_ids.get();
            (send.0)(crate::state::AppCommand::RequestCheckouts(ws.clone()));
        });
    }
    let list = element_ref();
    let active_items = computed(move || {
        projection.with(|p| {
            p.as_ref()
                .map(|snap| snap.active_items().into_iter().cloned().collect::<Vec<_>>())
                .unwrap_or_default()
        })
    });
    let archived_items = computed(move || {
        projection.with(|p| {
            p.as_ref()
                .map(|snap| {
                    snap.archived_items()
                        .into_iter()
                        .cloned()
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        })
    });
    let archived_count = computed(move || {
        projection.with(|p| {
            p.as_ref()
                .map(ProjectionSnapshot::archived_count)
                .unwrap_or(0)
        })
    });

    let wide = width();
    let panel = crate::ui::columns::current();
    super::surface_effects::inspector(theme)
        .test_id("work-panel")
        .style_with(move |s| {
            if wide.get() {
                s.flex_1().min_w_0().w_full()
            } else {
                s.w(px(panel.right())).flex_shrink_0()
            }
        })
        .flex_col()
        // ── Embedded 48pt card header ──
        .child(
            view()
                .h(px(CARD_HEADER_HEIGHT))
                .test_id("work-header")
                .px(px(14.0))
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
                        .child(expand_button(theme, locale))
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
        // ── Scrollable three-card body (zero horizontal rules; keyed `each` rows) ──
        .child(
            scroll().element_ref(&list).flex_1().child(
                view()
                    .px(px(12.0))
                    .pb(px(12.))
                    .flex_col()
                    .gap(px(10.0))
                    // Section 1: 任务书 (authoritative MatterPresentationV1 rows)
                    .child(matters_section(
                        theme,
                        locale,
                        strings,
                        active_items,
                        known,
                        failed,
                        checkout_ws.clone(),
                        highlighted_matter_id,
                        on_open_matter.clone(),
                        dark,
                        p,
                    ))
                    .children(super::checkout::section(theme, locale, &checkout_ws, None))
                    // Section 2: 项目工作台 (`产出与文档 >`, `自动化与守望 >`, `能力与扩展 >`)
                    .child(workbench_section(
                        theme,
                        strings,
                        on_open_workbench.clone(),
                        on_open_automations.clone(),
                        on_open_capabilities.clone(),
                        dark,
                        p,
                    ))
                    // Section 3: 历史与归档 collapsible strip
                    .child(archive_section(
                        theme,
                        strings,
                        archived_count,
                        known,
                        archive_expanded,
                        archived_items,
                        locale,
                        highlighted_matter_id,
                        on_open_matter.clone(),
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
    active_items: Memo<Vec<MatterProjectionItem>>,
    known: Memo<bool>,
    failed: Memo<bool>,
    ws: String,
    highlighted_matter_id: Signal<Option<String>>,
    on_open_matter: Rc<dyn Fn(String)>,
    dark: bool,
    p: FrostPalette,
) -> View {
    let open_cb = Rc::clone(&on_open_matter);
    super::surface_effects::sheet(theme)
        .test_id("work-first-card")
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
                    text(move || {
                        if known.get() {
                            strings.active_matters_count(active_items.with(Vec::len))
                        } else {
                            String::new()
                        }
                    })
                    .text_size(px(FONT_SIZE_MICRO))
                    .text_color(p.graphite_soft),
                ),
        )
        .child(when(
            move || failed.get(),
            move || {
                let ws = ws.clone();
                let bridge = use_context::<std::sync::Arc<crate::state::RuntimeBridge>>();
                crate::ui::controls::secondary_button(
                    theme,
                    if locale.is_zh() {
                        "重新加载任务书"
                    } else {
                        "Reload tasks"
                    },
                    None,
                    move || {
                        if let Some(b) = &bridge {
                            b.send_worker_command(crate::state::AppCommand::RequestProjection(
                                ws.clone(),
                            ));
                        }
                    },
                )
            },
        ))
        .child(when(
            move || known.get() && active_items.with(Vec::is_empty),
            move || {
                view()
                    .py(px(10.0))
                    .px(px(8.0))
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
                    )
                    .into_element()
            },
        ))
        .child(view().flex_col().gap(px(4.0)).child(each(
            move || active_items.get(),
            |item| item.matter_id.clone(),
            move |item_sig, _idx| {
                let open = Rc::clone(&open_cb);
                view().w_full().child(dynamic(move || {
                    let item = item_sig.get();
                    let is_selected = highlighted_matter_id
                        .with(|h| h.as_deref() == Some(item.matter_id.as_str()));
                    matter_row(
                        theme,
                        &item,
                        locale,
                        is_selected,
                        highlighted_matter_id,
                        Rc::clone(&open),
                        dark,
                        p,
                    )
                }))
            },
        )))
}

#[allow(clippy::too_many_arguments)]
fn matter_row(
    theme: Signal<FrostTheme>,
    item: &MatterProjectionItem,
    locale: Locale,
    is_selected: bool,
    highlighted_matter_id: Signal<Option<String>>,
    on_open_matter: Rc<dyn Fn(String)>,
    dark: bool,
    p: FrostPalette,
) -> View {
    let matter_id = item.matter_id.clone();
    // Single-source rendering: pure title on line 1 (no duplicated `· 状态` suffix),
    // authoritative badge (+ brief interruption detail when failed/interrupted) on line 2.
    let title = item.pure_title(locale);
    let badge_text = item.authoritative_badge(locale).to_owned();
    let detail_text = item
        .presentation
        .as_ref()
        .filter(|pr| {
            matches!(
                pr.phase,
                crate::rpc::MatterPresentationPhase::Failed
                    | crate::rpc::MatterPresentationPhase::EffectUnknown
                    | crate::rpc::MatterPresentationPhase::NeedsUser
            )
        })
        .and_then(|_| item.detail_line(locale))
        .map(str::to_owned);
    let tone = item.tone();
    let elapsed_fallback = item.formatted_duration();
    let elapsed_sig =
        use_context::<super::runtime_fields::RuntimeFields>().map(|f| f.matter_elapsed(&matter_id));
    let _hover_bg = p.paper_hover;
    let _active_bg = p.paper_active;
    let _ring = p.focus_ring;

    crate::ui::controls::PeerSelectableRow::new(
        theme,
        crate::ui::controls::RowSurface::Paper,
        title.clone(),
    )
    .selected(is_selected)
    .radius(RADIUS_ROW)
    .on_press(move || {
        highlighted_matter_id.set(Some(matter_id.clone()));
        on_open_matter(matter_id.clone());
    })
    .build()
    .w_full()
    .min_w_0()
    .overflow_hidden()
    .px(px(8.0))
    .py(px(8.0))
    .flex_row()
    .items_center()
    .gap(px(9.0))
    .child(crafted_object_icon(CraftedObjectKind::Matter, 24.0, dark))
    .child(
        view()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .flex_col()
            .gap(px(3.0))
            .child(
                text(title)
                    .w_full()
                    .min_w_0()
                    .text_size(px(FONT_SIZE_META))
                    .font_weight(FontWeight::MEDIUM)
                    .truncate()
                    .text_color(p.graphite_base),
            )
            .child(
                view()
                    .w_full()
                    .flex_row()
                    .items_center()
                    .gap(px(5.0))
                    .min_w_0()
                    .overflow_hidden()
                    .child(status_dot(tone, 6.0, None, p))
                    .when(!badge_text.is_empty(), |v| {
                        v.child(
                            text(match detail_text {
                                Some(ref detail) if detail != &badge_text => {
                                    format!("{badge_text} · {detail}")
                                }
                                _ => badge_text,
                            })
                            .flex_1()
                            .min_w_0()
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
            .child(
                text(move || {
                    elapsed_sig
                        .map(|s| s.get())
                        .unwrap_or_else(|| elapsed_fallback.clone())
                })
                .text_size(px(FONT_SIZE_MICRO))
                .whitespace_nowrap()
                .text_color(p.graphite_fade),
            )
            .child(super::matter::reconcile::button(
                theme,
                item.matter_id.clone(),
            ))
            .child(peer_icon(PeerIconName::ChevronRight, 13.0, p.graphite_fade)),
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
    let _hover_bg = p.paper_hover;
    let _active_bg = p.paper_active;
    let _ring = p.focus_ring;
    let open_docs = Rc::clone(&on_open_workbench);
    let entry_row = |leading: View, label_str: &'static str, on_click: Rc<dyn Fn()>| {
        crate::ui::controls::PeerSelectableRow::new(
            theme,
            crate::ui::controls::RowSurface::Paper,
            label_str,
        )
        .radius(RADIUS_ROW)
        .on_press(move || on_click())
        .build()
        .h(px(36.0))
        .px(px(8.0))
        .flex_row()
        .items_center()
        .justify_between()
        .child(
            view()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .flex_row()
                .items_center()
                .gap(px(9.0))
                .child(leading)
                .child(
                    text(label_str)
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(FONT_SIZE_META))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.graphite_base),
                ),
        )
        .child(peer_icon(PeerIconName::ChevronRight, 13.0, p.graphite_fade))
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

    super::surface_effects::sheet(theme)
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

#[allow(clippy::too_many_arguments)]
fn archive_section(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    archived_count: Memo<usize>,
    known: Memo<bool>,
    archive_expanded: Signal<bool>,
    archived_items: Memo<Vec<MatterProjectionItem>>,
    locale: Locale,
    highlighted: Signal<Option<String>>,
    open: Rc<dyn Fn(String)>,
    p: FrostPalette,
) -> View {
    let _hover_bg = p.paper_hover;
    let _active_bg = p.paper_active;
    let _ring = p.focus_ring;
    let dark = theme.get().is_dark();
    let header = crate::ui::controls::peer_pressable(theme, strings.archive_heading, move || {
        archive_expanded.update(|v| *v = !*v)
    })
    .w_full()
    .h(px(28.0))
    .px(px(6.0))
    .rounded(px(RADIUS_CHIP))
    .flex_row()
    .items_center()
    .justify_between()
    .child(
        view()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .child(dynamic(move || {
                peer_icon(
                    if archive_expanded.get() {
                        PeerIconName::ChevronDown
                    } else {
                        PeerIconName::ChevronRight
                    },
                    13.0,
                    p.graphite_soft,
                )
            }))
            .child(
                text(strings.archive_heading)
                    .text_size(px(FONT_SIZE_META))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.graphite_base),
            )
            .child(
                text(move || {
                    if archive_expanded.get() {
                        strings.archive_expanded
                    } else {
                        strings.archive_collapsed
                    }
                })
                .text_size(px(FONT_SIZE_MICRO))
                .text_color(p.graphite_fade),
            ),
    )
    .child(dynamic(move || {
        if known.get() {
            neutral_badge(theme, archived_count.get().to_string())
        } else {
            view()
        }
    }));

    let open_cb = open.clone();
    super::surface_effects::sheet(theme)
        .p(px(10.0))
        .flex_col()
        .gap(px(6.0))
        .child(crate::ui::controls::peer_collapse_with_header(
            move || archive_expanded.get(),
            header,
            move || {
                view()
                    .w_full()
                    .pt(px(4.0))
                    .flex_col()
                    .gap(px(4.0))
                    .child(when(
                        move || known.get() && archived_items.with(Vec::is_empty),
                        move || {
                            let msg = if archived_count.get() == 0 {
                                strings.no_history
                            } else if locale.is_zh() {
                                "暂时无法读取归档内容"
                            } else {
                                "Archived items unavailable"
                            };
                            view()
                                .px(px(8.0))
                                .py(px(8.0))
                                .rounded(px(RADIUS_CHIP))
                                .bg(p.paper_sunken)
                                .child(
                                    text(msg)
                                        .text_size(px(FONT_SIZE_MICRO))
                                        .text_color(p.graphite_soft),
                                )
                                .into_element()
                        },
                    ))
                    .child(each(
                        move || archived_items.get(),
                        |item| item.matter_id.clone(),
                        move |item_sig, _idx| {
                            let open_row = Rc::clone(&open_cb);
                            view().w_full().child(dynamic(move || {
                                let item = item_sig.get();
                                let is_sel = highlighted
                                    .with(|h| h.as_deref() == Some(item.matter_id.as_str()));
                                matter_row(
                                    theme,
                                    &item,
                                    locale,
                                    is_sel,
                                    highlighted,
                                    open_row.clone(),
                                    dark,
                                    p,
                                )
                            }))
                        },
                    ))
            },
        ))
}

#[derive(Clone, Copy)]
pub(super) struct PanelWidth(pub Signal<bool>);
pub(super) fn width() -> Signal<bool> {
    use_context::<PanelWidth>()
        .map(|w| w.0)
        .unwrap_or_else(|| signal(false))
}
pub(super) fn expand_button(theme: Signal<FrostTheme>, locale: Locale) -> View {
    let wide = width();
    view().child(dynamic(move || {
        let full = wide.get();
        let label = match (locale.is_zh(), full) {
            (true, true) => "还原分栏",
            (true, false) => "展开为全宽",
            (false, true) => "Restore split view",
            _ => "Expand to full width",
        };
        icon_button(
            theme,
            if full {
                PeerIconName::PanelRight
            } else {
                PeerIconName::Maximize
            },
            13.5,
            26.,
            label,
            || false,
            move || wide.update(|v| *v = !*v),
        )
    }))
}

#[derive(Clone)]
pub(super) struct Workspace(pub String);
