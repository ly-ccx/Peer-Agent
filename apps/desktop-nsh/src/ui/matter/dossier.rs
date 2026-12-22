//! Zone 3 Dossier & Parallel Runs Tab Container (`MatterDossier.tsx` + `MatterWaitLinks.tsx` 1:1).
//!
//! Borderless Frost v2 segmented switcher across 4 dossier views:
//! 1. `任务书与交付` (`spec.md` / `report.md` via Wave 2 `rich_markdown_view` + clickable evidence/file refs)
//! 2. `协作与决定` (paginated collaboration timeline & decision / force-close audit log)
//! 3. `运行记录` (`matter_run_dock_view` parallel read-only & isolated write runs)
//! 4. `等待与外链` (`MatterWaitLinks` with strict GitHub PR/Workflow URL allowlist)

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{element::View, geometry::px, prelude::*};

use crate::{
    rpc::{MatterDetailSnapshot, MatterWaitKind, MatterWaitState},
    ui::{
        airspace::OverlayAirspaceCoordinator,
        controls::{neutral_badge, secondary_button, status_dot},
        conversation::markdown::rich_markdown_view,
        i18n::{Locale, UiStrings},
        icons::{PeerIconName, peer_icon},
        matter::run_dock::matter_run_dock_view,
        theme::{
            FONT_SIZE_META, FONT_SIZE_MICRO, FONT_STACK_MONO, FrostTheme, RADIUS_CHIP, RADIUS_ROW,
            StatusTone, segment_active_shadow,
        },
    },
};

/// Active Zone 3 dossier tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MatterDossierTab {
    #[default]
    SpecAndDelivery,
    Collaboration,
    Runs,
    WaitsAndLinks,
}

/// Callbacks emitted from Zone 3 dossier tabs.
#[derive(Clone)]
pub struct DossierCallbacks {
    pub on_select_run: Rc<dyn Fn(String)>,
    pub on_open_evidence_file: Rc<dyn Fn(String)>,
    pub on_load_more_events: Rc<dyn Fn()>,
    pub on_open_external_url: Rc<dyn Fn(String)>,
    pub on_expand_canvas: crate::ui::canvas::ExpandCanvas,
}

/// Renders Zone 3 dossier segmented switch + active section body.
#[allow(clippy::too_many_arguments)]
pub fn matter_dossier_view(
    theme: Signal<FrostTheme>,
    locale: Locale,
    strings: UiStrings,
    detail: &MatterDetailSnapshot,
    active_tab: Signal<MatterDossierTab>,
    airspace: OverlayAirspaceCoordinator,
    callbacks: &DossierCallbacks,
) -> View {
    let tabs = [
        (
            MatterDossierTab::SpecAndDelivery,
            strings.matter_tab_spec_delivery.to_owned(),
        ),
        (
            MatterDossierTab::Collaboration,
            strings.matter_tab_collaboration.to_owned(),
        ),
        (
            MatterDossierTab::Runs,
            format!("{} ({})", strings.matter_tab_runs, detail.runs.len()),
        ),
        (
            MatterDossierTab::WaitsAndLinks,
            strings.matter_tab_waits.to_owned(),
        ),
    ];

    let tab_bar = view()
        .w_full()
        .p(px(3.0))
        .rounded(px(RADIUS_ROW))
        .bg(move || theme.get().palette().segment_track)
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .child(dynamic(move || {
            let t = theme.get();
            let pal = t.palette();
            let cur = active_tab.get();
            let mut row = view().w_full().flex_row().items_center().gap(px(2.0));
            for (val, label) in &tabs {
                let v = *val;
                let selected = cur == v;
                let hover_bg = pal.control_hover;
                row = row.child(
                    view()
                        .flex_1()
                        .min_w_0()
                        .h(px(26.0))
                        .px(px(4.0))
                        .rounded(px(RADIUS_CHIP))
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .bg(if selected {
                            pal.segment_active_bg
                        } else {
                            pal.paper_sheet.opacity(0.0)
                        })
                        .when(selected, |el| {
                            el.style_with(move |s| s.shadow(segment_active_shadow(t)))
                        })
                        .hover(move |s| {
                            s.bg(if selected {
                                pal.segment_active_bg
                            } else {
                                hover_bg
                            })
                        })
                        .on_press(move || active_tab.set(v))
                        .label(label.clone())
                        .child(
                            text(label.clone())
                                .text_size(px(FONT_SIZE_MICRO))
                                .font_weight(if selected {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .truncate()
                                .text_color(if selected {
                                    pal.segment_active_fg
                                } else {
                                    pal.graphite_soft
                                }),
                        ),
                );
            }
            row
        }));

    let detail_cloned = detail.clone();
    let cbs = callbacks.clone();

    view()
        .flex_col()
        .gap(px(10.0))
        .child(tab_bar)
        .bind_opacity(&crate::ui::motion::tab(move || active_tab.get()))
        .child(dynamic(move || match active_tab.get() {
            MatterDossierTab::SpecAndDelivery => {
                spec_and_delivery_body(theme, strings, &detail_cloned, airspace, &cbs)
            }
            MatterDossierTab::Collaboration => {
                collaboration_body(theme, locale, strings, &detail_cloned, &cbs)
            }
            MatterDossierTab::Runs => matter_run_dock_view(
                theme,
                strings,
                &detail_cloned.runs,
                Rc::clone(&cbs.on_select_run),
            ),
            MatterDossierTab::WaitsAndLinks => {
                waits_and_links_body(theme, locale, strings, &detail_cloned, &cbs)
            }
        }))
}

fn spec_and_delivery_body(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    detail: &MatterDetailSnapshot,
    airspace: OverlayAirspaceCoordinator,
    callbacks: &DossierCallbacks,
) -> View {
    let p = theme.get().palette();
    let mut col = view().flex_col().gap(px(10.0));

    if !detail.report_markdown.trim().is_empty() {
        col = col.child(
            view()
                .p(px(10.0))
                .rounded(px(RADIUS_ROW))
                .bg(p.paper_sunken)
                .flex_col()
                .gap(px(6.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(peer_icon(PeerIconName::FileText, 13.0, p.graphite_soft))
                        .child(
                            text(strings.matter_report_heading)
                                .text_size(px(FONT_SIZE_META))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.graphite_base),
                        ),
                )
                .child(rich_markdown_view(
                    theme,
                    strings,
                    &detail.report_markdown,
                    false,
                    airspace,
                    Rc::clone(&callbacks.on_open_external_url),
                    callbacks.on_expand_canvas.clone(),
                )),
        );
    }

    if !detail.spec_markdown.trim().is_empty() || !detail.goal.trim().is_empty() {
        let md = if !detail.spec_markdown.trim().is_empty() {
            detail.spec_markdown.clone()
        } else {
            detail.goal.clone()
        };
        col = col.child(
            view()
                .p(px(10.0))
                .rounded(px(RADIUS_ROW))
                .bg(p.paper_sunken)
                .flex_col()
                .gap(px(6.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(peer_icon(PeerIconName::Target, 13.0, p.graphite_soft))
                        .child(
                            text(strings.matter_spec_heading)
                                .text_size(px(FONT_SIZE_META))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.graphite_base),
                        ),
                )
                .child(rich_markdown_view(
                    theme,
                    strings,
                    &md,
                    false,
                    airspace,
                    Rc::clone(&callbacks.on_open_external_url),
                    callbacks.on_expand_canvas.clone(),
                )),
        );
    }

    // Clickable evidence & file references -> jump directly into Workbench Document / Diff!
    if !detail.evidence_refs.is_empty() {
        let mut refs_col = view()
            .p(px(10.0))
            .rounded(px(RADIUS_ROW))
            .bg(p.paper_sunken)
            .flex_col()
            .gap(px(6.0))
            .child(
                text(strings.matter_evidence_heading)
                    .text_size(px(FONT_SIZE_META))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.graphite_base),
            );
        for ev_ref in &detail.evidence_refs {
            let open_cb = Rc::clone(&callbacks.on_open_evidence_file);
            let target = ev_ref.clone();
            let hover_bg = p.paper_hover;
            refs_col = refs_col.child(
                view()
                    .w_full()
                    .px(px(8.0))
                    .py(px(5.0))
                    .rounded(px(RADIUS_CHIP))
                    .hover(move |s| s.bg(hover_bg))
                    .cursor_pointer()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .on_press(move || open_cb(target.clone()))
                    .label(ev_ref.clone())
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .min_w_0()
                            .child(peer_icon(PeerIconName::FileText, 12.5, p.graphite_soft))
                            .child(
                                text(ev_ref.clone())
                                    .font_family(FONT_STACK_MONO)
                                    .text_size(px(FONT_SIZE_MICRO))
                                    .truncate()
                                    .text_color(p.graphite_base),
                            ),
                    )
                    .child(peer_icon(PeerIconName::ArrowUpRight, 12.0, p.graphite_mute)),
            );
        }
        col = col.child(refs_col);
    }

    col
}

fn collaboration_body(
    theme: Signal<FrostTheme>,
    locale: Locale,
    strings: UiStrings,
    detail: &MatterDetailSnapshot,
    callbacks: &DossierCallbacks,
) -> View {
    let p = theme.get().palette();
    let mut col = view().flex_col().gap(px(6.0));

    if detail.activities.is_empty() {
        return col.child(
            text(if locale.is_zh() {
                "暂无协作记录"
            } else {
                "No collaboration yet"
            })
            .text_size(px(FONT_SIZE_META))
            .text_color(p.graphite_soft),
        );
    }
    for ev in &detail.activities {
        let is_force_close = ev.kind == "matter_force_closed";
        let mut item = view()
            .p(px(9.0))
            .rounded(px(RADIUS_ROW))
            .bg(if is_force_close {
                p.state_warn_soft
            } else {
                p.paper_sunken
            })
            .flex_col()
            .gap(px(4.0))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        text(ev.caption(locale.is_zh()))
                            .text_size(px(FONT_SIZE_MICRO))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.graphite_base),
                    )
                    .child(
                        text(crate::local_time::date_time(&ev.created_at))
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(p.graphite_mute),
                    ),
            )
            .child(super::prose(theme, strings, ev.text(locale.is_zh())));

        if !ev.closing_blockers.is_empty() {
            for blocker in &ev.closing_blockers {
                item = item.child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(5.0))
                        .child(peer_icon(PeerIconName::Warning, 11.5, p.state_warn))
                        .child(
                            text(blocker.display_label(locale))
                                .text_size(px(FONT_SIZE_MICRO))
                                .text_color(p.graphite_soft),
                        ),
                );
            }
        }

        if !ev.evidence_refs.is_empty() {
            let mut row = view().flex_row().flex_wrap().gap(px(4.0)).pt(px(2.0));
            for eref in &ev.evidence_refs {
                let open_cb = Rc::clone(&callbacks.on_open_evidence_file);
                let target = eref.clone();
                row = row.child(
                    view()
                        .cursor_pointer()
                        .on_press(move || open_cb(target.clone()))
                        .child(neutral_badge(theme, eref.clone())),
                );
            }
            item = item.child(row);
        }

        col = col.child(item);
    }

    if detail.has_more_activities {
        let more_cb = Rc::clone(&callbacks.on_load_more_events);
        col = col.child(secondary_button(
            theme,
            strings.load_older_messages,
            Some(PeerIconName::History),
            move || more_cb(),
        ));
    }

    col
}

fn waits_and_links_body(
    theme: Signal<FrostTheme>,
    locale: Locale,
    strings: UiStrings,
    detail: &MatterDetailSnapshot,
    callbacks: &DossierCallbacks,
) -> View {
    let p = theme.get().palette();

    if detail.wait_links.is_empty() {
        return view()
            .p(px(10.0))
            .rounded(px(RADIUS_ROW))
            .bg(p.paper_sunken)
            .child(
                text(strings.matter_no_waits)
                    .text_size(px(FONT_SIZE_MICRO))
                    .text_color(p.graphite_soft),
            );
    }

    let mut col = view().flex_col().gap(px(5.0));
    for link in &detail.wait_links {
        let icon = match link.kind {
            MatterWaitKind::Pr => PeerIconName::GitBranch,
            MatterWaitKind::WorkflowRun => PeerIconName::Blocks,
            MatterWaitKind::Webhook => PeerIconName::Globe,
            MatterWaitKind::ProcessExit => PeerIconName::Terminal,
            MatterWaitKind::TimerOnce => PeerIconName::Clock,
        };
        let tone = match link.state {
            MatterWaitState::Armed => StatusTone::Warning,
            MatterWaitState::Fired => StatusTone::Success,
            MatterWaitState::Failed => StatusTone::Error,
            MatterWaitState::Expired | MatterWaitState::Cancelled => StatusTone::Idle,
        };
        let safe_url = link.safe_external_url().map(str::to_owned);
        let subtitle = link
            .deadline_at
            .as_deref()
            .map(|s| {
                format!(
                    "{} · {}",
                    link.state.display_label(locale),
                    crate::local_time::date_time(s)
                )
            })
            .unwrap_or_else(|| link.state.display_label(locale).into());
        let hover_bg = p.paper_hover;
        let open_url = Rc::clone(&callbacks.on_open_external_url);

        let mut row = view()
            .w_full()
            .px(px(8.0))
            .py(px(7.0))
            .rounded(px(RADIUS_ROW))
            .bg(p.paper_sunken)
            .flex_row()
            .items_center()
            .gap(px(7.0))
            .child(status_dot(tone, 6.0, None, p))
            .child(peer_icon(icon, 13.5, p.graphite_soft))
            .child(super::prose(theme, strings, &link.label).flex_1())
            .child(
                text(subtitle)
                    .text_size(px(FONT_SIZE_MICRO))
                    .whitespace_nowrap()
                    .text_color(p.graphite_soft),
            );

        if let Some(url) = safe_url {
            row = row
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_press(move || open_url(url.clone()))
                .child(peer_icon(PeerIconName::ExternalLink, 12.0, p.graphite_mute));
        }

        col = col.child(row);
    }
    col
}
