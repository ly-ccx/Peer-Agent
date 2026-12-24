//! Structured decisions and delivery receipts within the matter timeline.
#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    element::{View, input},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{DecisionGateCardModel, FailureCardModel, MatterClosingBlocker},
    ui::{
        controls::{
            PeerButton, PeerSelectableRow, RowSurface, delayed_spinner, neutral_badge,
            peer_state_morph, primary_button, secondary_button, status_dot,
        },
        i18n::{Locale, UiStrings},
        icons::{PeerIconName, peer_icon},
        matter::focus_slot::{DeliveryReviewKind, MatterFocusSlot},
        theme::{
            FONT_SIZE_META, FONT_SIZE_MICRO, FONT_STACK_MONO, FrostTheme, RADIUS_CONTROL,
            RADIUS_ROW, StatusTone,
        },
    },
};

/// Callback invoked when the user answers a decision gate (`gate_id`, `question_id`, `option_id`, `free_text`, `summary`).
pub type AnswerDecisionCallback =
    Rc<dyn Fn(String, String, Option<String>, Option<String>, String)>;

/// Callbacks wired from `MatterDetailView` Zone 2 cards into Core RPC / Workbench.
#[derive(Clone)]
pub struct FocusCardCallbacks {
    pub on_answer_decision: AnswerDecisionCallback,
    pub on_draft_rerun: Rc<dyn Fn()>,
    pub on_accept_delivery: Rc<dyn Fn()>,
    pub on_merge_worktree: Rc<dyn Fn()>,
    pub on_resolve_conflicts: Rc<dyn Fn()>,
    pub on_open_diff: Rc<dyn Fn(Option<String>)>,
    pub on_stop_run: Rc<dyn Fn(String)>,
    pub on_retry_finalization: Rc<dyn Fn()>,
    pub on_review_exit: Rc<dyn Fn(Vec<String>)>,
    pub on_request_force_close: Rc<dyn Fn(String)>,
    pub on_reopen: Rc<dyn Fn()>,
}

/// Renders the exclusive Zone 2 single-focus card (at most ONE hero card).
pub fn matter_focus_slot_view(
    theme: Signal<FrostTheme>,
    locale: Locale,
    strings: UiStrings,
    slot: &MatterFocusSlot,
    callbacks: &FocusCardCallbacks,
) -> View {
    match slot {
        MatterFocusSlot::DecisionGate { gate } => {
            decision_gate_focus_card(theme, strings, gate, callbacks)
        }
        MatterFocusSlot::FailureReceipt { failure } => {
            failure_receipt_focus_card(theme, strings, failure, callbacks)
        }
        MatterFocusSlot::DeliveryReview {
            kind,
            title,
            detail,
            has_diff,
        } => delivery_review_focus_card(theme, strings, kind, title, detail, *has_diff, callbacks),
        MatterFocusSlot::ActiveRun { .. } | MatterFocusSlot::Finalization { .. } => view(),
        MatterFocusSlot::Settled {
            title,
            detail,
            preserved_blockers,
            can_reopen,
        } => settled_strip_card(
            theme,
            locale,
            strings,
            title,
            detail,
            preserved_blockers,
            *can_reopen,
            callbacks,
        ),
    }
}

pub(super) fn decision_gate_focus_card(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    gate: &DecisionGateCardModel,
    callbacks: &FocusCardCallbacks,
) -> View {
    use crate::rpc::DecisionGateStatus as Status;
    let p = theme.get().palette();
    let (free_text, edit) = crate::ui::conversation::cards::draft(gate);
    let (opt_choice, set_opt_choice, _clear_opt_choice) =
        crate::ui::conversation::cards::optimistic_state(gate);
    let is_locked_status = matches!(gate.status, Status::Pending | Status::UnknownPending);
    let selected_from_state = gate.selected_option_id.clone();
    let is_busy = move || is_locked_status || opt_choice.with(Option::is_some);

    let mut card = view().flex_col().gap(px(8.)).child(
        text(gate.prompt.clone())
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(px(12.5))
            .text_color(p.graphite_base),
    );
    if let Some(ref ctx_md) = gate.context_md
        && !ctx_md.trim().is_empty()
    {
        card = card.child(super::prose(theme, strings, ctx_md));
    }

    let mut opts_col = view().flex_col().gap(px(6.0));
    for opt in &gate.options {
        let cb = Rc::clone(&callbacks.on_answer_decision);
        let gid = gate.gate_id.clone();
        let qid = gate.question_id.clone();
        let oid = opt.id.clone();
        let oid_sel = oid.clone();
        let oid_dis = oid.clone();
        let oid_chk = oid.clone();
        let oid_spin = oid.clone();
        let oid_press = oid.clone();
        let label = opt.label.clone();
        let binding = gate.binding.clone();
        let set_choice = set_opt_choice.clone();
        let sel_fb = selected_from_state.clone();
        let sel_fb_dis = selected_from_state.clone();
        let sel_fb_chk = selected_from_state.clone();
        let sel_fb_spin = selected_from_state.clone();

        let is_selected = move || match opt_choice.get() {
            Some(Some(ref chosen)) => chosen == &oid_sel,
            Some(None) => false,
            None => sel_fb.as_deref() == Some(oid_sel.as_str()),
        };
        let is_dimmed = move || {
            let locked = is_locked_status || opt_choice.with(Option::is_some);
            if !locked {
                return false;
            }
            let chosen = match opt_choice.get() {
                Some(Some(ref id)) => Some(id.clone()),
                _ => sel_fb_dis.clone(),
            };
            chosen.as_deref() != Some(oid_dis.as_str())
        };
        let show_chk = move || match opt_choice.get() {
            Some(Some(ref chosen)) => chosen == &oid_chk,
            _ => sel_fb_chk.as_deref() == Some(oid_chk.as_str()),
        };
        let show_spin = move || {
            let active = is_locked_status || opt_choice.with(Option::is_some);
            active
                && match opt_choice.get() {
                    Some(Some(ref chosen)) => chosen == &oid_spin,
                    _ => sel_fb_spin.as_deref() == Some(oid_spin.as_str()),
                }
        };

        // Fixed inverted hover: rests at control_fill, hovers control_hover, presses control_active + scale(0.988).
        let btn = PeerSelectableRow::new(theme, RowSurface::OptionStrip, label.clone())
            .radius(8.0)
            .selected_when(is_selected)
            .disabled_when(move || is_locked_status || opt_choice.with(Option::is_some))
            .disabled_opacity(0.55)
            .on_press(move || {
                if is_locked_status || opt_choice.with_untracked(Option::is_some) {
                    return;
                }
                set_choice(Some(oid_press.clone()));
                nsh_core::element::haptic(nsh_core::Haptic::Selection);
                cb(
                    gid.clone(),
                    qid.clone(),
                    Some(oid_press.clone()),
                    None,
                    binding.clone(),
                )
            })
            .build()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .p(px(8.))
            .style_with(move |s| {
                if is_dimmed() {
                    s.opacity(0.55)
                } else {
                    s.opacity(1.0)
                }
            })
            .child(
                view().flex_1().min_w_0().child(
                    text(label.clone())
                        .text_size(px(12.))
                        .text_color(p.graphite_base),
                ),
            )
            .when(opt.recommended, |v| {
                v.child(neutral_badge(theme, strings.recommended_badge))
            })
            .child(delayed_spinner(show_spin, 12.0, p.graphite_soft))
            .child(when(show_chk, move || {
                peer_icon(PeerIconName::Check, 12.5, p.graphite_base).into_element()
            }));
        opts_col = opts_col.child(btn);
    }
    card = card.child(opts_col);

    if gate.allow_free_text {
        let binding = gate.binding.clone();
        let cb = Rc::clone(&callbacks.on_answer_decision);
        let gid = gate.gate_id.clone();
        let qid = gate.question_id.clone();
        let composing = signal(false);
        let set_submit = set_opt_choice.clone();
        let submit = move |val: &str| {
            let txt = val.trim();
            if !composing.get_untracked()
                && !is_locked_status
                && !opt_choice.with_untracked(Option::is_some)
                && !txt.is_empty()
            {
                set_submit(None);
                nsh_core::element::haptic(nsh_core::Haptic::Selection);
                cb(
                    gid.clone(),
                    qid.clone(),
                    None,
                    Some(txt.to_owned()),
                    binding.clone(),
                );
            }
        };
        let enter = submit.clone();
        card = card.child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(
                    input()
                        .flex_1()
                        .h(px(30.0))
                        .px(px(9.0))
                        .rounded(px(RADIUS_CONTROL))
                        .bg(p.paper_sunken)
                        .text_size(px(FONT_SIZE_META))
                        .text_color(p.graphite_base)
                        .placeholder(strings.free_text_placeholder)
                        .placeholder_color(p.graphite_mute)
                        .caret_color(p.graphite_base)
                        .disabled(is_busy)
                        .disabled_style(|s| s.opacity(0.6))
                        .focus_visible(move |s| s.bg(theme.get().palette().control_hover))
                        .label(strings.free_text_placeholder)
                        .value(move || free_text.get())
                        .on_change(edit)
                        .on_composition_change(move |event: &Composition| {
                            composing.set(event.composing)
                        })
                        .on_submit(enter),
                )
                .child(
                    PeerButton::secondary(theme, strings.submit_decision)
                        .disabled_when(is_busy)
                        .on_press(move || submit(&free_text.get_untracked()))
                        .build()
                        .test_id("matter-decision-submit"),
                ),
        );
    }

    let retry_cb = {
        let cb = Rc::clone(&callbacks.on_answer_decision);
        let gid = gate.gate_id.clone();
        let qid = gate.question_id.clone();
        let binding = gate.binding.clone();
        let selected_opt = gate.selected_option_id.clone();
        let set_retry = set_opt_choice.clone();
        Rc::new(move || {
            let txt = free_text.get_untracked();
            let trimmed = txt.trim();
            if let Some(oid) = selected_opt.clone() {
                set_retry(Some(oid.clone()));
                cb(gid.clone(), qid.clone(), Some(oid), None, binding.clone());
            } else if !trimmed.is_empty() {
                set_retry(None);
                cb(
                    gid.clone(),
                    qid.clone(),
                    None,
                    Some(trimmed.to_owned()),
                    binding.clone(),
                );
            }
        })
    };
    let resync_cb = {
        let cb = Rc::clone(&callbacks.on_reopen);
        Rc::new(move || cb())
    };
    card = card.child(crate::ui::conversation::cards::decision_choice_footer(
        theme, strings, gate, opt_choice, retry_cb, resync_cb,
    ));

    let gate_status = gate.status;
    let gate_rejected = gate.rejected;
    peer_state_morph(
        move || (gate_status, gate_rejected, opt_choice.with(Option::is_some)),
        card,
    )
}

fn failure_receipt_focus_card(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    failure: &FailureCardModel,
    callbacks: &FocusCardCallbacks,
) -> View {
    let p = theme.get().palette();
    let expanded = signal(super::fixture::suite("r38-failure-card-human-clean"));
    let draft = callbacks.on_draft_rerun.clone();
    let zh = strings.locale.is_zh();
    let explanation =
        crate::state::failure::present(&failure.cause_code, &failure.diagnostic_id, true, zh);
    crate::ui::surface_effects::sheet(theme)
        .w_full()
        .min_w_0()
        .p(px(12.))
        .flex_col()
        .gap(px(8.))
        .child(
            view()
                .flex_row()
                .gap(px(7.))
                .items_center()
                .child(status_dot(StatusTone::Error, 7., None, p))
                .child(
                    view().flex_1().min_w_0().child(
                        text(explanation.title)
                            .text_size(px(FONT_SIZE_META))
                            .text_color(p.graphite_base),
                    ),
                ),
        )
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .gap(px(6.))
                .when(!explanation.unknown, |row| {
                    row.child(secondary_button(
                        theme,
                        if zh { "起草重跑" } else { "Draft rerun" },
                        Some(PeerIconName::Repeat),
                        move || draft(),
                    ))
                })
                .child(dynamic(move || {
                    secondary_button(
                        theme,
                        if expanded.get() {
                            strings.failure_hide_reason
                        } else {
                            strings.failure_view_reason
                        },
                        Some(PeerIconName::Info),
                        move || expanded.update(|v| *v = !*v),
                    )
                })),
        )
        .child(when(
            move || expanded.get(),
            move || {
                crate::ui::conversation::cards::failure_details(theme, strings, &explanation)
                    .into_element()
            },
        ))
}

#[allow(clippy::too_many_arguments)]
fn delivery_review_focus_card(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    kind: &DeliveryReviewKind,
    title: &str,
    detail: &str,
    has_diff: bool,
    callbacks: &FocusCardCallbacks,
) -> View {
    let p = theme.get().palette();
    let tone = match kind {
        DeliveryReviewKind::Conflicts { .. } => StatusTone::Error,
        DeliveryReviewKind::DirtyWorktree { .. } => StatusTone::Warning,
        DeliveryReviewKind::MergeReady { .. } | DeliveryReviewKind::CandidateAcceptance { .. } => {
            StatusTone::Success
        }
    };

    let mut card = crate::ui::surface_effects::sheet(theme)
        .p(px(12.0))
        .flex_col()
        .gap(px(8.0))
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
                        .min_w_0()
                        .child(status_dot(tone, 7.0, None, p))
                        .child(
                            text(title.to_owned())
                                .text_size(px(FONT_SIZE_META))
                                .font_weight(FontWeight::SEMIBOLD)
                                .truncate()
                                .text_color(p.graphite_base),
                        ),
                ),
        )
        .child(super::prose(theme, strings, detail));

    match kind {
        DeliveryReviewKind::Conflicts { conflict_files } => {
            let mut list = view()
                .p(px(8.0))
                .rounded(px(RADIUS_ROW))
                .bg(p.diff_del_bg)
                .flex_col()
                .gap(px(4.0));
            for file in conflict_files.iter().take(4) {
                let open_diff = Rc::clone(&callbacks.on_open_diff);
                let fp = file.clone();
                list = list.child(
                    PeerSelectableRow::new(theme, RowSurface::Paper, file.clone())
                        .radius(6.0)
                        .on_press(move || open_diff(Some(fp.clone())))
                        .build()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .px(px(4.0))
                        .py(px(2.0))
                        .child(peer_icon(PeerIconName::Warning, 12.0, p.diff_del_fg))
                        .child(
                            text(file.clone())
                                .font_family(FONT_STACK_MONO)
                                .text_size(px(FONT_SIZE_MICRO))
                                .truncate()
                                .text_color(p.diff_del_fg),
                        ),
                );
            }
            card = card.child(list);

            let resolve_cb = Rc::clone(&callbacks.on_resolve_conflicts);
            let diff_cb = Rc::clone(&callbacks.on_open_diff);
            card = card.child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(primary_button(
                        theme,
                        strings.matter_resolve_conflicts,
                        Some(PeerIconName::GitBranch),
                        move || resolve_cb(),
                    ))
                    .child(secondary_button(
                        theme,
                        strings.matter_view_diff,
                        Some(PeerIconName::FileText),
                        move || diff_cb(None),
                    )),
            );
        }
        DeliveryReviewKind::DirtyWorktree { .. } => {
            let diff_cb = Rc::clone(&callbacks.on_open_diff);
            card = card.child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(primary_button(
                        theme,
                        strings.matter_view_diff,
                        Some(PeerIconName::FileText),
                        move || diff_cb(None),
                    )),
            );
        }
        DeliveryReviewKind::MergeReady {
            files_changed,
            insertions,
            deletions,
            ..
        } => {
            if *files_changed > 0 || *insertions > 0 || *deletions > 0 {
                card = card.child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(neutral_badge(
                            theme,
                            if strings.locale.is_zh() {
                                format!("{files_changed} 个文件")
                            } else {
                                format!("{files_changed} files")
                            },
                        ))
                        .child(
                            text(format!("+{insertions}"))
                                .font_family(FONT_STACK_MONO)
                                .text_size(px(FONT_SIZE_MICRO))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.diff_add_fg),
                        )
                        .child(
                            text(format!("-{deletions}"))
                                .font_family(FONT_STACK_MONO)
                                .text_size(px(FONT_SIZE_MICRO))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.diff_del_fg),
                        ),
                );
            }
            let merge_cb = Rc::clone(&callbacks.on_merge_worktree);
            let diff_cb = Rc::clone(&callbacks.on_open_diff);
            card = card.child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(primary_button(
                        theme,
                        strings.matter_merge_worktree,
                        Some(PeerIconName::GitBranch),
                        move || merge_cb(),
                    ))
                    .when(has_diff, |row| {
                        row.child(secondary_button(
                            theme,
                            strings.matter_view_diff,
                            Some(PeerIconName::FileText),
                            move || diff_cb(None),
                        ))
                    }),
            );
        }
        DeliveryReviewKind::CandidateAcceptance {
            verified_count,
            total_checks,
            ..
        } => {
            if *total_checks > 0 {
                card = card.child(
                    neutral_badge(
                        theme,
                        if strings.locale.is_zh() {
                            format!("{verified_count}/{total_checks} 项已核验")
                        } else {
                            format!("{verified_count}/{total_checks} verified")
                        },
                    )
                    .self_start(),
                );
            }
            let accept_cb = Rc::clone(&callbacks.on_accept_delivery);
            let diff_cb = Rc::clone(&callbacks.on_open_diff);
            card = card.child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(primary_button(
                        theme,
                        strings.matter_accept_delivery,
                        Some(PeerIconName::Check),
                        move || accept_cb(),
                    ))
                    .when(has_diff, |row| {
                        row.child(secondary_button(
                            theme,
                            strings.matter_view_diff,
                            Some(PeerIconName::FileText),
                            move || diff_cb(None),
                        ))
                    }),
            );
        }
    }

    card
}

#[allow(clippy::too_many_arguments)]
fn settled_strip_card(
    theme: Signal<FrostTheme>,
    locale: Locale,
    strings: UiStrings,
    title: &str,
    detail: &str,
    preserved_blockers: &[MatterClosingBlocker],
    can_reopen: bool,
    callbacks: &FocusCardCallbacks,
) -> View {
    let p = theme.get().palette();
    let reopen_cb = Rc::clone(&callbacks.on_reopen);

    let mut card = view()
        .p(px(10.0))
        .rounded(px(RADIUS_ROW))
        .bg(p.paper_sunken)
        .flex_col()
        .gap(px(6.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(status_dot(StatusTone::Success, 6.0, None, p))
                        .child(
                            text(title.to_owned())
                                .text_size(px(FONT_SIZE_META))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.graphite_base),
                        ),
                )
                .when(can_reopen, |row| {
                    row.child(secondary_button(
                        theme,
                        strings.matter_reopen,
                        Some(PeerIconName::RestoreHistory),
                        move || reopen_cb(),
                    ))
                }),
        )
        .child(super::prose(theme, strings, detail));

    if !preserved_blockers.is_empty() {
        let mut bl = view().flex_col().gap(px(3.0)).pt(px(4.0)).child(
            text(strings.matter_force_close_blockers_kept)
                .text_size(px(FONT_SIZE_MICRO))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.state_warn),
        );
        for b in preserved_blockers {
            bl = bl.child(
                text(b.display_label(locale))
                    .text_size(px(FONT_SIZE_MICRO))
                    .text_color(p.graphite_soft),
            );
        }
        card = card.child(bl);
    }

    card
}
