//! Zone 2 Single-Focus Hero Cards for `MatterDetailView`.
//!
//! Renders strictly ONE actionable card selected by [`select_matter_focus_slot`]:
//! - `DecisionGate` (`需要你拍板`, options + free text)
//! - `FailureReceipt` (redacted diagnostics disclosure + one-click retry)
//! - `DeliveryReview` (accept / merge worktree / resolve conflicts / inspect diff)
//! - `ActiveRun` (in-progress runs summary + high-priority Stop)
//! - `Finalization` (closing checks / blockers / two-step confirmed Force Close preserving blockers)
//! - `Settled` (calm terminal strip showing preserved force-close blockers when applicable)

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
            FONT_SIZE_BODY, FONT_SIZE_META, FONT_SIZE_MICRO, FONT_STACK_MONO, FrostTheme,
            RADIUS_CHIP, RADIUS_CONTROL, RADIUS_ROW, StatusTone,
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
        MatterFocusSlot::ActiveRun {
            active_count,
            done_count,
            title,
            detail,
            primary_session_id,
            elapsed_label,
            ..
        } => active_run_focus_card(
            theme,
            strings,
            *active_count,
            *done_count,
            title,
            detail,
            primary_session_id,
            elapsed_label.as_deref(),
            callbacks,
        ),
        MatterFocusSlot::Finalization {
            title,
            detail,
            blockers,
            can_retry_finalization,
            can_clean_close,
        } => finalization_focus_card(
            theme,
            locale,
            strings,
            title,
            detail,
            blockers,
            *can_retry_finalization,
            *can_clean_close,
            callbacks,
        ),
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

fn decision_gate_focus_card(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    gate: &DecisionGateCardModel,
    callbacks: &FocusCardCallbacks,
) -> View {
    let p = theme.get().palette();
    let free_text = signal(String::new());

    let mut card = raised_section_card(theme)
        .p(px(12.0))
        .flex_col()
        .gap(px(9.0))
        .label(strings.decision_needs_you)
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(status_dot(StatusTone::Warn, 7.0, None, p))
                        .child(
                            text(strings.decision_needs_you)
                                .text_size(px(FONT_SIZE_META))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.graphite_base),
                        ),
                )
                .child(neutral_badge(theme, "P1")),
        )
        .child(
            text(gate.prompt.clone())
                .text_size(px(FONT_SIZE_BODY))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.graphite_base),
        );

    if let Some(ref ctx_md) = gate.context_md
        && !ctx_md.trim().is_empty()
    {
        card = card.child(
            text(ctx_md.clone())
                .text_size(px(FONT_SIZE_MICRO))
                .text_color(p.graphite_soft),
        );
    }

    let mut opts_col = view().flex_col().gap(px(6.0));
    for opt in &gate.options {
        let cb = Rc::clone(&callbacks.on_answer_decision);
        let gid = gate.gate_id.clone();
        let qid = gate.question_id.clone();
        let oid = opt.id.clone();
        let label = opt.label.clone();
        let btn = if opt.recommended {
            primary_button(theme, label.clone(), Some(PeerIconName::Check), move || {
                cb(
                    gid.clone(),
                    qid.clone(),
                    Some(oid.clone()),
                    None,
                    label.clone(),
                );
            })
        } else {
            secondary_button(theme, label.clone(), None, move || {
                cb(
                    gid.clone(),
                    qid.clone(),
                    Some(oid.clone()),
                    None,
                    label.clone(),
                );
            })
        };
        opts_col = opts_col.child(btn.w_full().justify_start());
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
                            free_text.set(String::new());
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
                    .child(status_dot(StatusTone::Danger, 7.0, None, p))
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
        DeliveryReviewKind::Conflicts { .. } => StatusTone::Danger,
        DeliveryReviewKind::DirtyWorktree { .. } => StatusTone::Warn,
        DeliveryReviewKind::MergeReady { .. } | DeliveryReviewKind::CandidateAcceptance { .. } => {
            StatusTone::Good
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
        .child(
            text(detail.to_owned())
                .text_size(px(FONT_SIZE_MICRO))
                .text_color(p.graphite_soft),
        );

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
                card = card.child(neutral_badge(
                    theme,
                    format!("{verified_count}/{total_checks} verified"),
                ));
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
fn active_run_focus_card(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    active_count: usize,
    done_count: usize,
    title: &str,
    detail: &str,
    session_id: &str,
    elapsed_label: Option<&str>,
    callbacks: &FocusCardCallbacks,
) -> View {
    let p = theme.get().palette();
    let stop_cb = Rc::clone(&callbacks.on_stop_run);
    let sid = session_id.to_owned();

    raised_section_card(theme)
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
                        .child(status_dot(StatusTone::Active, 7.0, None, p))
                        .child(
                            text(title.to_owned())
                                .text_size(px(FONT_SIZE_META))
                                .font_weight(FontWeight::SEMIBOLD)
                                .truncate()
                                .text_color(p.graphite_base),
                        ),
                )
                .when_some(elapsed_label.map(str::to_owned), |row, el| {
                    row.child(neutral_badge(theme, el))
                }),
        )
        .child(
            text(detail.to_owned())
                .text_size(px(FONT_SIZE_MICRO))
                .text_color(p.graphite_soft),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .child(neutral_badge(
                    theme,
                    format!("{done_count} / {}", done_count + active_count),
                ))
                .child(secondary_button(
                    theme,
                    strings.matter_stop_runs,
                    Some(PeerIconName::Stop),
                    move || stop_cb(sid.clone()),
                )),
        )
}

#[allow(clippy::too_many_arguments)]
fn finalization_focus_card(
    theme: Signal<FrostTheme>,
    locale: Locale,
    strings: UiStrings,
    title: &str,
    detail: &str,
    blockers: &[MatterClosingBlocker],
    can_retry_finalization: bool,
    can_clean_close: bool,
    callbacks: &FocusCardCallbacks,
) -> View {
    let p = theme.get().palette();
    let confirm_open = signal(false);
    let force_reason = signal(String::new());

    let mut card = raised_section_card(theme)
        .p(px(12.0))
        .flex_col()
        .gap(px(8.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(status_dot(
                    if blockers.is_empty() {
                        StatusTone::Good
                    } else {
                        StatusTone::Warn
                    },
                    7.0,
                    None,
                    p,
                ))
                .child(
                    text(title.to_owned())
                        .text_size(px(FONT_SIZE_META))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.graphite_base),
                ),
        )
        .child(
            text(detail.to_owned())
                .text_size(px(FONT_SIZE_MICRO))
                .text_color(p.graphite_soft),
        );

    if !blockers.is_empty() {
        let mut bl = view()
            .p(px(8.0))
            .rounded(px(RADIUS_ROW))
            .bg(p.paper_sunken)
            .flex_col()
            .gap(px(4.0));
        for b in blockers {
            bl = bl.child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(peer_icon(PeerIconName::Warning, 12.0, p.state_warn))
                    .child(
                        text(b.display_label(locale))
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(p.graphite_base),
                    ),
            );
        }
        card = card.child(bl);
    }

    let retry_cb = Rc::clone(&callbacks.on_retry_finalization);
    let accept_cb = Rc::clone(&callbacks.on_accept_delivery);
    let force_cb = Rc::clone(&callbacks.on_request_force_close);

    let mut actions = view().flex_row().items_center().gap(px(6.0));
    if can_retry_finalization {
        actions = actions.child(primary_button(
            theme,
            strings.matter_retry_finalization,
            Some(PeerIconName::Refresh),
            move || retry_cb(),
        ));
    } else if can_clean_close {
        actions = actions.child(primary_button(
            theme,
            strings.matter_accept_delivery,
            Some(PeerIconName::Check),
            move || accept_cb(),
        ));
    }
    if !blockers.is_empty() {
        actions = actions.child(secondary_button(
            theme,
            strings.matter_force_close,
            Some(PeerIconName::ShieldAlert),
            move || confirm_open.update(|v| *v = !*v),
        ));
    }
    card = card.child(actions);

    // Two-step confirmation drawer preserving closing blockers in audit log.
    card = card.child(when(
        move || confirm_open.get(),
        move || {
            let pal = theme.get().palette();
            let cb = Rc::clone(&force_cb);
            view()
                .p(px(10.0))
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
                )
                .child(
                    input()
                        .w_full()
                        .h(px(28.0))
                        .px(px(8.0))
                        .rounded(px(RADIUS_CHIP))
                        .bg(pal.paper_raised)
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(pal.graphite_base)
                        .placeholder(strings.free_text_placeholder)
                        .value(move || force_reason.get())
                        .on_change(move |v: &str| force_reason.set(v.to_owned())),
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
                                let typed = force_reason.get_untracked().trim().to_owned();
                                let reason = if typed.is_empty() {
                                    "Owner confirmed force close with blockers recorded".to_owned()
                                } else {
                                    typed
                                };
                                confirm_open.set(false);
                                cb(reason);
                            },
                        ))
                        .child(secondary_button(
                            theme,
                            strings.wb_ext_gate_cancel,
                            None,
                            move || confirm_open.set(false),
                        )),
                )
                .into_element()
        },
    ));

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
                        .child(status_dot(StatusTone::Good, 6.0, None, p))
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
        .child(
            text(detail.to_owned())
                .text_size(px(FONT_SIZE_MICRO))
                .text_color(p.graphite_soft),
        );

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
