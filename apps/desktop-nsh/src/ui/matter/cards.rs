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
            neutral_badge, primary_button, raised_section_card, secondary_button, status_dot,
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
    pub on_retry_run: Rc<dyn Fn(String)>,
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
    let p = theme.get().palette();
    let free_text = signal(String::new());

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
        let label = opt.label.clone();
        let btn = view()
            .w_full()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .p(px(8.))
            .rounded(px(8.))
            .bg(p.control_hover)
            .hover(move |s| s.bg(p.paper_sunken))
            .cursor_pointer()
            .label(label.clone())
            .child(
                view().flex_1().child(
                    text(label.clone())
                        .text_size(px(12.))
                        .text_color(p.graphite_base),
                ),
            )
            .when(opt.recommended, |v| v.child(neutral_badge(theme, "推荐")))
            .on_press(move || {
                cb(
                    gid.clone(),
                    qid.clone(),
                    Some(oid.clone()),
                    None,
                    label.clone(),
                )
            });
        opts_col = opts_col.child(btn);
    }
    card = card.child(opts_col);

    if gate.allow_free_text {
        let cb = Rc::clone(&callbacks.on_answer_decision);
        let gid = gate.gate_id.clone();
        let qid = gate.question_id.clone();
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
                        .value(move || free_text.get())
                        .on_change(move |v: &str| free_text.set(v.to_owned())),
                )
                .child(secondary_button(
                    theme,
                    strings.submit_decision,
                    None,
                    move || {
                        let txt = free_text.get_untracked().trim().to_owned();
                        if !txt.is_empty() {
                            cb(gid.clone(), qid.clone(), None, Some(txt.clone()), txt);
                        }
                    },
                )),
        );
    }

    card
}

fn failure_receipt_focus_card(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    failure: &FailureCardModel,
    callbacks: &FocusCardCallbacks,
) -> View {
    let p = theme.get().palette();
    let expanded = signal(false);
    let cb = Rc::clone(&callbacks.on_retry_run);
    let run_id = failure.turn_id.clone();
    let stage = failure.stage_label.clone();
    let cause = failure.cause_code.clone();
    let diag = failure.diagnostic_id.clone();

    raised_section_card(theme)
        .p(px(12.0))
        .flex_col()
        .gap(px(8.0))
        .child(
            view().flex_row().items_center().justify_between().child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(status_dot(StatusTone::Error, 7.0, None, p))
                    .child(
                        text(failure.friendly_message.clone())
                            .text_size(px(FONT_SIZE_META))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.graphite_base),
                    ),
            ),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .when(failure.retryable, |row| {
                    row.child(primary_button(
                        theme,
                        strings.action_retry,
                        Some(PeerIconName::Refresh),
                        move || cb(run_id.clone()),
                    ))
                })
                .child(secondary_button(
                    theme,
                    strings.failure_view_reason,
                    Some(PeerIconName::Info),
                    move || expanded.update(|v| *v = !*v),
                )),
        )
        .child(when(
            move || expanded.get(),
            move || {
                let pal = theme.get().palette();
                view()
                    .p(px(9.0))
                    .rounded(px(RADIUS_ROW))
                    .bg(pal.paper_sunken)
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        text(format!("{}: {}", strings.failure_stage_label, stage))
                            .font_family(FONT_STACK_MONO)
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(pal.graphite_soft),
                    )
                    .child(
                        text(format!("{}: {}", strings.failure_cause_label, cause))
                            .font_family(FONT_STACK_MONO)
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(pal.graphite_soft),
                    )
                    .child(
                        text(format!("{}: {}", strings.failure_diag_label, diag))
                            .font_family(FONT_STACK_MONO)
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(pal.graphite_soft),
                    )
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

    let mut card = raised_section_card(theme)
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
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .cursor_pointer()
                        .on_press(move || open_diff(Some(fp.clone())))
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
                        .child(neutral_badge(theme, format!("{files_changed} files")))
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
                    neutral_badge(theme, format!("{verified_count}/{total_checks} verified"))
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
