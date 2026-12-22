//! Right-column `MatterDetailView` (`MatterDetailView.tsx` + `MatterBreadcrumb.tsx` 1:1):
//! Three-zone single-focus Frost v2 layout:
//! - Zone 1 · `MatterBreadcrumb` + authoritative `MatterPresentationV1` status + `在独立窗口打开` + borderless `···` menu
//! - Zone 2 · Single-focus Hero Slot (`focus_slot.rs` + `cards.rs`, strictly 1 active hero card)
//! - Zone 3 · Dossier & Parallel Runs (`dossier.rs` + `run_dock.rs`, borderless segmented switcher)

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    element::{View, input, scroll},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::MatterDetailSnapshot,
    ui::{
        airspace::{OVERLAY_FORCE_CLOSE_MODAL, OverlayAirspaceCoordinator},
        controls::{
            floating_card, icon_button, neutral_badge, primary_button, secondary_button, status_dot,
        },
        i18n::{Locale, UiStrings},
        icons::{PeerIconName, peer_icon},
        matter::{
            cards::{FocusCardCallbacks, matter_focus_slot_view},
            dossier::{DossierCallbacks, MatterDossierTab, matter_dossier_view},
            focus_slot::select_matter_focus_slot,
        },
        theme::{
            CARD_HEADER_HEIGHT, FONT_SIZE_META, FONT_SIZE_MICRO, FONT_SIZE_TITLE, FrostTheme,
            RADIUS_CHIP, RADIUS_ROW, StatusTone,
        },
    },
};

/// Callbacks wired from `MatterDetailView` to the parent shell & Core RPC bridge.
#[derive(Clone)]
pub struct MatterDetailCallbacks {
    pub on_back_to_overview: Rc<dyn Fn()>,
    pub on_close_panel: Rc<dyn Fn()>,
    pub on_open_in_window: Rc<dyn Fn(String)>,
    pub on_export_markdown: Rc<dyn Fn(String)>,
    pub on_handoff_runtime: Rc<dyn Fn(String)>,
    pub on_select_run: Rc<dyn Fn(String)>,
    pub on_open_evidence_file: Rc<dyn Fn(String)>,
    pub on_load_more_events: Rc<dyn Fn()>,
    pub on_open_external_url: Rc<dyn Fn(String)>,
    pub on_expand_canvas: crate::ui::canvas::ExpandCanvas,
    pub focus: FocusCardCallbacks,
}

/// Renders the complete three-zone single-focus `MatterDetailView` inside the right floating card.
#[allow(clippy::too_many_arguments)]
pub fn matter_detail_card(
    theme: Signal<FrostTheme>,
    locale: Locale,
    detail: &MatterDetailSnapshot,
    active_dossier_tab: Signal<MatterDossierTab>,
    airspace: OverlayAirspaceCoordinator,
    callbacks: MatterDetailCallbacks,
) -> View {
    let strings = UiStrings::for_locale(locale);
    let p = theme.get().palette();

    let force_dialog_open = signal(false);
    let force_reason_input = signal(String::new());

    effect(move || {
        airspace.set_open(OVERLAY_FORCE_CLOSE_MODAL, force_dialog_open.get());
    });

    let focus_slot = select_matter_focus_slot(detail, locale);

    let (badge_label, tone) = detail
        .presentation
        .as_ref()
        .map(|pr| {
            (
                pr.badge_label.pick(locale).to_owned(),
                StatusTone::from(pr.tone),
            )
        })
        .unwrap_or_else(|| {
            let lbl = if detail.is_terminal() {
                strings.matter_settled_label
            } else {
                strings.state_working
            };
            (lbl.to_owned(), StatusTone::from_status(&detail.status))
        });

    let back_cb = Rc::clone(&callbacks.on_back_to_overview);
    let close_cb = Rc::clone(&callbacks.on_close_panel);
    let open_win_cb = Rc::clone(&callbacks.on_open_in_window);
    let mid_win = detail.matter_id.clone();

    let hover_bg = p.control_hover;

    // ── Zone 1 · Top Breadcrumb & Authoritative Status Header ──
    let mid_export = detail.matter_id.clone();
    let mid_handoff = detail.matter_id.clone();
    let export_cb = Rc::clone(&callbacks.on_export_markdown);
    let handoff_cb = Rc::clone(&callbacks.on_handoff_runtime);
    let reopen_cb = Rc::clone(&callbacks.focus.on_reopen);
    let is_terminal = detail.is_terminal();

    use crate::ui::native_menu::Item;
    let items = vec![
        Item::new(strings.matter_open_in_window, move || {
            open_win_cb(mid_win.clone())
        }),
        Item::new(strings.matter_export_md, move || {
            export_cb(mid_export.clone())
        }),
        Item::new(strings.matter_handoff_runtime, move || {
            handoff_cb(mid_handoff.clone())
        }),
        if is_terminal {
            Item::new(strings.matter_reopen, move || reopen_cb())
        } else {
            Item::new(strings.matter_force_close, move || {
                force_dialog_open.set(true)
            })
        },
    ];
    let zone1_header = view()
        .relative()
        .h(px(CARD_HEADER_HEIGHT))
        .px(px(12.0))
        .border_b_1()
        .border_color(p.hairline)
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(6.0))
        .flex_shrink_0()
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(5.0))
                .min_w_0()
                .flex_1()
                .overflow_hidden()
                .child(
                    view()
                        .px(px(6.0))
                        .py(px(4.0))
                        .rounded(px(RADIUS_CHIP))
                        .hover(move |s| s.bg(hover_bg))
                        .cursor_pointer()
                        .flex_row()
                        .items_center()
                        .gap(px(4.0))
                        .flex_shrink_0()
                        .on_press(move || back_cb())
                        .label(strings.work_panel_title)
                        .child(peer_icon(PeerIconName::ChevronLeft, 13.0, p.graphite_soft))
                        .child(
                            text(strings.work_panel_title)
                                .text_size(px(FONT_SIZE_MICRO))
                                .text_color(p.graphite_soft),
                        ),
                )
                .child(
                    text("/")
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.graphite_mute),
                )
                .child(
                    text(detail.display_heading())
                        .flex_1()
                        .min_w_0()
                        .text_size(px(FONT_SIZE_META))
                        .font_weight(FontWeight::SEMIBOLD)
                        .truncate()
                        .text_color(p.graphite_base),
                ),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(5.0))
                .flex_shrink_0()
                .child(crate::ui::work_panel::expand_button(theme, locale))
                .child(crate::ui::native_menu::overflow(
                    theme,
                    airspace,
                    detail.matter_id.clone(),
                    strings.matter_more_actions,
                    26.,
                    items,
                ))
                .child(icon_button(
                    theme,
                    PeerIconName::Close,
                    13.5,
                    26.0,
                    strings.work_panel_close,
                    || false,
                    move || close_cb(),
                )),
        );

    let blockers_for_modal = detail.closing_blockers.clone();
    let force_cb_modal = Rc::clone(&callbacks.focus.on_request_force_close);
    let force_modal = when(
        move || force_dialog_open.get(),
        move || {
            let pal = theme.get().palette();
            let cb = Rc::clone(&force_cb_modal);
            let mut body = view()
                .p(px(12.0))
                .rounded(px(RADIUS_ROW))
                .bg(pal.state_warn_soft)
                .flex_col()
                .gap(px(7.0))
                .child(
                    text(strings.matter_force_close_title)
                        .text_size(px(FONT_SIZE_META))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.graphite_base),
                )
                .child(
                    text(strings.matter_force_close_desc)
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(pal.graphite_soft),
                );

            for b in &blockers_for_modal {
                body = body.child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(5.0))
                        .child(peer_icon(PeerIconName::Warning, 12.0, pal.state_warn))
                        .child(
                            text(b.display_label(locale))
                                .text_size(px(FONT_SIZE_MICRO))
                                .text_color(pal.graphite_base),
                        ),
                );
            }

            body.child(
                input()
                    .w_full()
                    .h(px(28.0))
                    .px(px(8.0))
                    .rounded(px(RADIUS_CHIP))
                    .bg(pal.paper_raised)
                    .text_size(px(FONT_SIZE_MICRO))
                    .text_color(pal.graphite_base)
                    .placeholder(strings.free_text_placeholder)
                    .value(move || force_reason_input.get())
                    .on_change(move |v: &str| force_reason_input.set(v.to_owned())),
            )
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(primary_button(
                        theme,
                        strings.matter_force_close_confirm,
                        Some(PeerIconName::ShieldAlert),
                        move || {
                            let typed = force_reason_input.get_untracked().trim().to_owned();
                            let reason = if typed.is_empty() {
                                "Owner confirmed force close with blockers preserved".to_owned()
                            } else {
                                typed
                            };
                            force_dialog_open.set(false);
                            cb(reason);
                        },
                    ))
                    .child(secondary_button(
                        theme,
                        strings.wb_ext_gate_cancel,
                        None,
                        move || force_dialog_open.set(false),
                    )),
            )
            .into_element()
        },
    );

    let dossier_cbs = DossierCallbacks {
        on_select_run: Rc::clone(&callbacks.on_select_run),
        on_open_evidence_file: Rc::clone(&callbacks.on_open_evidence_file),
        on_load_more_events: Rc::clone(&callbacks.on_load_more_events),
        on_open_external_url: Rc::clone(&callbacks.on_open_external_url),
        on_expand_canvas: callbacks.on_expand_canvas.clone(),
    };

    // ── Three-Zone Body (zero horizontal rules between zones) ──
    let status_subhead = view()
        .flex_col()
        .gap(px(5.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(status_dot(tone, 7.0, None, p))
                        .child(
                            text(badge_label)
                                .text_size(px(FONT_SIZE_META))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.graphite_base),
                        ),
                )
                .child(neutral_badge(
                    theme,
                    if locale.is_zh() {
                        format!("版本 {}", detail.revision)
                    } else {
                        format!("Revision {}", detail.revision)
                    },
                )),
        )
        .child(
            text(detail.title.clone())
                .text_size(px(FONT_SIZE_TITLE))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.graphite_base),
        )
        .when(!detail.goal.trim().is_empty(), |col| {
            col.child(super::prose(theme, strings, &detail.goal))
        });

    let wide = crate::ui::work_panel::width();
    let panel = crate::ui::columns::current();
    floating_card(theme)
        .relative()
        .style_with(move |s| {
            if wide.get() {
                s.flex_1().min_w_0().w_full()
            } else {
                s.w(px(panel.right()))
            }
        })
        .flex_shrink_0()
        .flex_col()
        .child(zone1_header)
        .when(
            !detail.fenced_sessions.is_empty() || detail.cancel_settling,
            |v| {
                let zh = locale.is_zh();
                let check = if zh {
                    "复核退出状态"
                } else {
                    "Review exit status"
                };
                let sessions = detail.fenced_sessions.clone();
                let cb = callbacks.focus.on_review_exit.clone();
                let message = match (zh, detail.status == "cancelled" || detail.cancel_settling) {
                    (true, true) => "已取消，执行退出待核。关联目录暂保持隔离保护。",
                    (true, false) => "执行退出待核，关联目录暂保持隔离保护。",
                    (false, true) => {
                        "Cancelled. Exit pending verification. The folder stays isolated."
                    }
                    _ => "Exit pending verification. The folder stays isolated.",
                };
                v.child(
                    view()
                        .p(px(12.))
                        .gap(px(6.))
                        .child(
                            text(message)
                                .text_color(p.graphite_base)
                                .text_size(px(FONT_SIZE_META)),
                        )
                        .when(!sessions.is_empty(), |v| {
                            v.child(crate::ui::controls::secondary_button(
                                theme,
                                check,
                                Some(PeerIconName::Refresh),
                                move || cb(sessions.clone()),
                            ))
                        }),
                )
            },
        )
        .child(
            scroll().flex_1().child(
                view()
                    .p(px(12.0))
                    .flex_col()
                    .gap(px(12.0))
                    .child(status_subhead)
                    .children(crate::ui::checkout::section(
                        theme,
                        locale,
                        &detail.workspace_id,
                        Some(&detail.matter_id),
                    ))
                    .child(force_modal)
                    // Zone 2 · Exclusive Single-Focus Card
                    .child(matter_focus_slot_view(
                        theme,
                        locale,
                        strings,
                        &focus_slot,
                        &callbacks.focus,
                    ))
                    // Zone 3 · Dossier & Parallel Runs
                    .child(matter_dossier_view(
                        theme,
                        locale,
                        strings,
                        detail,
                        active_dossier_tab,
                        airspace,
                        &dossier_cbs,
                    )),
            ),
        )
}
