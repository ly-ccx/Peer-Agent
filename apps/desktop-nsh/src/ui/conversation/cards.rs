//! Native Frost v2 structured interactive cards embedded in conversation threads:
//! - 「需要你拍板」 Decision Gate Card (open option strips + free-text input -> answered compact bar)
//! - Direct Tool Approval & Obligation Grant Card (G-tier neutral confirm + borderless deny)
//! - Main-Chat Matter Anchor Card (CraftedObjectIcon::Matter + honest status + duration + open)
//! - Task Handoff Card
//! - In-Place Failure Card with collapsible redacted diagnostics & Retry button (ADR 163)
//! - Bottom single-line 「需要你 · <摘要> · 打开 >」 blocked-matter bar above the Composer

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    element::{View, input},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{
        ApprovalDecisionState, ConversationCard, DecisionGateCardModel, DecisionGateStatus,
        FailureCardModel, HandoffCardModel, MatterAnchorModel, NeedsYouBanner,
        ToolApprovalCardModel,
    },
    ui::{
        controls::{
            neutral_badge, primary_button, raised_section_card, secondary_button, status_dot,
        },
        conversation::markdown::sanitize_visible_prose,
        i18n::UiStrings,
        icons::{CraftedObjectKind, PeerIconName, crafted_object_icon, peer_icon},
        theme::{
            FONT_SIZE_BODY, FONT_SIZE_META, FONT_SIZE_MICRO, FrostTheme, RADIUS_CONTROL,
            RADIUS_ROW, StatusTone,
        },
    },
};

/// Typed callback emitted when answering a Decision Gate card.
pub type AnswerDecisionCallback =
    Rc<dyn Fn(String, String, String, Option<String>, Option<String>, String)>;

/// Callback bundle wired into conversation structured cards.
#[derive(Clone)]
pub struct CardCallbacks {
    pub on_open_matter: Rc<dyn Fn(String)>,
    pub on_answer_decision: AnswerDecisionCallback,
    pub on_decide_approval: Rc<dyn Fn(String, bool, String)>,
    pub on_act_handoff: Rc<dyn Fn(String, String)>,
    pub on_retry_turn: Rc<dyn Fn(String)>,
}

/// Renders all structured cards attached to a Bot message at full 100% column width.
pub fn conversation_cards_view(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    cards: &[ConversationCard],
    callbacks: &CardCallbacks,
) -> View {
    anchored_cards(theme, strings, cards, callbacks, None)
}
pub(super) fn anchored_cards(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    cards: &[ConversationCard],
    callbacks: &CardCallbacks,
    anchor: Option<String>,
) -> View {
    if cards.is_empty() {
        return view();
    }
    let mut stack = view().w_full().flex_col().gap(px(10.0));
    for card in cards {
        let el = match card {
            ConversationCard::DecisionGate(gate) => {
                decision_gate_card(theme, strings, gate.clone(), callbacks.clone())
            }
            ConversationCard::ToolApproval(appr) => {
                tool_approval_card(theme, strings, appr.clone(), callbacks.clone())
            }
            ConversationCard::MatterAnchor(anchor) => {
                matter_anchor_card(theme, anchor.clone(), Rc::clone(&callbacks.on_open_matter))
            }
            ConversationCard::Handoff(handoff) => handoff_card(
                theme,
                strings,
                handoff.clone(),
                Rc::clone(&callbacks.on_act_handoff),
            ),
            ConversationCard::Failure(fail) => failure_card(
                theme,
                strings,
                fail.clone(),
                Rc::clone(&callbacks.on_retry_turn),
                anchor.clone(),
            ),
        };
        stack = stack.child(el);
    }
    stack
}

#[derive(Clone, Copy)]
struct DecisionDrafts(Signal<std::collections::BTreeMap<String, String>>);
pub(crate) fn provide_drafts() {
    provide_context(DecisionDrafts(signal(Default::default())))
}
pub(crate) fn draft(g: &DecisionGateCardModel) -> (Signal<String>, impl Fn(&str) + 'static) {
    let input = signal(String::new());
    let key = format!("{}:{}", g.binding, g.question_id);
    let shared = use_context::<DecisionDrafts>();
    if let Some(d) = shared {
        let id = key.clone();
        if g.status == DecisionGateStatus::Answered {
            let prefix = format!("{}:", g.binding);
            d.0.update(|m| m.retain(|k, _| !k.starts_with(&prefix)));
        } else {
            effect(move || {
                let next = d.0.with(|m| m.get(&id).cloned().unwrap_or_default());
                if input.get_untracked() != next {
                    input.set(next)
                }
            });
        }
    }
    (input, move |s: &str| {
        input.set(s.to_owned());
        if let Some(d) = shared {
            d.0.update(|m| {
                m.insert(key.clone(), s.to_owned());
            });
        }
    })
}

/// 1:1 Frost v2 「需要你拍板」 Decision Gate Card.
/// - Open: amber status dot + `需要你拍板` + `查看任务书 >`, bold question, borderless
///   soft option strips (`control_fill`) with neutral `推荐` pill, native free-text reply
///   input + G-tier submit button.
/// - Answered: collapses to single compact line (green dot + `已拍板 · HH:MM · <摘要> · 查看任务书 >`).
pub fn decision_gate_card(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    gate: DecisionGateCardModel,
    callbacks: CardCallbacks,
) -> View {
    let (free_text, edit) = draft(&gate);
    let composing = signal(false);
    let p = theme.get().palette();

    if gate.status == DecisionGateStatus::UnknownPending {
        let open = callbacks.on_open_matter.clone();
        let mid = gate.matter_id.clone();
        return crate::ui::controls::secondary_button(
            theme,
            "重新同步",
            Some(PeerIconName::Refresh),
            move || open(mid.clone()),
        );
    }
    if gate.status == DecisionGateStatus::Answered {
        let mut parts = vec![strings.decision_answered.to_owned()];
        if let Some(ref tm) = gate.answered_time
            && !tm.trim().is_empty()
        {
            parts.push(tm.clone());
        }
        if let Some(ref summary) = gate.answered_summary
            && !summary.trim().is_empty()
        {
            parts.push(sanitize_visible_prose(summary));
        }
        let compact_line = parts.join(" · ");
        let open_matter = Rc::clone(&callbacks.on_open_matter);
        let mid = gate.matter_id.clone();
        let hover_bg = p.control_hover;

        return raised_section_card(theme)
            .w_full()
            .px(px(14.0))
            .py(px(10.0))
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .min_w_0()
                    .flex_1()
                    .child(status_dot(StatusTone::Success, 7.0, None, p))
                    .child(
                        text(compact_line)
                            .text_size(px(FONT_SIZE_META))
                            .font_weight(FontWeight::MEDIUM)
                            .truncate()
                            .text_color(p.graphite_base),
                    ),
            )
            .child(
                view()
                    .px(px(7.0))
                    .py(px(4.0))
                    .rounded(px(RADIUS_ROW))
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .flex_shrink_0()
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_press(move || open_matter(mid.clone()))
                    .label(strings.view_matter_link)
                    .child(
                        text(strings.view_matter_link)
                            .text_size(px(FONT_SIZE_META))
                            .text_color(p.graphite_soft),
                    )
                    .child(peer_icon(PeerIconName::ChevronRight, 12.0, p.graphite_mute)),
            );
    }

    if !matches!(
        gate.status,
        DecisionGateStatus::Open | DecisionGateStatus::Staged
    ) {
        return view().child(
            text(
                gate.answered_summary
                    .clone()
                    .unwrap_or_else(|| "正在同步决定…".into()),
            )
            .text_color(p.graphite_soft)
            .text_size(px(12.)),
        );
    }
    let open_matter = Rc::clone(&callbacks.on_open_matter);
    let mid_header = gate.matter_id.clone();
    let link_hover = p.control_hover;

    let mut card = raised_section_card(theme)
        .w_full()
        .p(px(14.0))
        .flex_col()
        .gap(px(10.0))
        // Header row: amber dot + 需要你拍板 + right-aligned 查看任务书 >
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(7.0))
                        .child(status_dot(StatusTone::Warning, 7.0, None, p))
                        .child(
                            text(if gate.number > 0 {
                                format!("{} · #{}", strings.decision_needs_you, gate.number)
                            } else {
                                strings.decision_needs_you.to_owned()
                            })
                            .text_size(px(FONT_SIZE_META))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.graphite_base),
                        ),
                )
                .child(
                    view()
                        .px(px(7.0))
                        .py(px(3.0))
                        .rounded(px(RADIUS_ROW))
                        .flex_row()
                        .items_center()
                        .gap(px(3.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(link_hover))
                        .on_press(move || open_matter(mid_header.clone()))
                        .label(strings.view_matter_link)
                        .child(
                            text(strings.view_matter_link)
                                .text_size(px(FONT_SIZE_META))
                                .text_color(p.graphite_soft),
                        )
                        .child(peer_icon(PeerIconName::ChevronRight, 12.0, p.graphite_mute)),
                ),
        )
        // Bold prompt question
        .child(
            text(sanitize_visible_prose(&gate.prompt))
                .text_size(px(FONT_SIZE_BODY))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.graphite_base),
        );

    if let Some(ref ctx_md) = gate.context_md
        && !ctx_md.trim().is_empty()
    {
        card = card.child(
            text(sanitize_visible_prose(ctx_md))
                .text_size(px(FONT_SIZE_META))
                .text_color(p.graphite_soft),
        );
    }

    // Vertical borderless soft option strips (`control_fill`, zero hard border)
    let mut opts_col = view().w_full().flex_col().gap(px(6.0));
    for opt in &gate.options {
        let on_ans = Rc::clone(&callbacks.on_answer_decision);
        let mid = gate.matter_id.clone();
        let gid = gate.gate_id.clone();
        let qid = gate.question_id.clone();
        let oid = opt.id.clone();
        let lbl = sanitize_visible_prose(&opt.label);
        let binding = gate.binding.clone();
        let hover_bg = p.control_hover;
        let ring = p.focus_ring;
        let recommended = opt.recommended;

        opts_col = opts_col.child(
            view()
                .w_full()
                .min_h(px(36.0))
                .px(px(12.0))
                .py(px(8.0))
                .rounded(px(RADIUS_CONTROL))
                .bg(p.control_fill)
                .hover(move |s| s.bg(hover_bg))
                .focus_visible(move |s| {
                    s.outline(px(2.0))
                        .outline_offset(px(1.0))
                        .outline_color(ring)
                })
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .cursor_pointer()
                .on_press(move || {
                    on_ans(
                        mid.clone(),
                        gid.clone(),
                        qid.clone(),
                        Some(oid.clone()),
                        None,
                        binding.clone(),
                    );
                })
                .label(lbl.clone())
                .child(
                    text(lbl)
                        .flex_1()
                        .min_w_0()
                        .text_size(px(FONT_SIZE_META))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.graphite_base),
                )
                .when(recommended, |row| {
                    row.child(neutral_badge(theme, strings.recommended_badge))
                }),
        );
    }
    card = card.child(opts_col);

    // Bottom free-text native input + G-tier submit button
    if gate.allow_free_text {
        let on_ans_btn = Rc::clone(&callbacks.on_answer_decision);
        let on_ans_enter = Rc::clone(&callbacks.on_answer_decision);
        let binding_b = gate.binding.clone();
        let binding_e = gate.binding.clone();
        let mid_b = gate.matter_id.clone();
        let gid_b = gate.gate_id.clone();
        let qid_b = gate.question_id.clone();
        let mid_e = gate.matter_id.clone();
        let gid_e = gate.gate_id.clone();
        let qid_e = gate.question_id.clone();

        card = card.child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    input()
                        .flex_1()
                        .h(px(32.0))
                        .px(px(10.0))
                        .rounded(px(RADIUS_CONTROL))
                        .bg(p.paper_sunken)
                        .text_size(px(FONT_SIZE_META))
                        .text_color(p.graphite_base)
                        .placeholder(strings.free_text_placeholder)
                        .placeholder_color(p.graphite_mute)
                        .caret_color(p.graphite_base)
                        .focus_visible(move |s| s.bg(theme.get().palette().control_hover))
                        .value(move || free_text.get())
                        .on_change(edit)
                        .on_composition_change(move |c: &Composition| composing.set(c.composing))
                        .on_submit(move |val: &str| {
                            if composing.get_untracked() {
                                return;
                            }
                            let trimmed = val.trim();
                            if !trimmed.is_empty() {
                                on_ans_enter(
                                    mid_e.clone(),
                                    gid_e.clone(),
                                    qid_e.clone(),
                                    None,
                                    Some(trimmed.to_owned()),
                                    binding_e.clone(),
                                );
                            }
                        })
                        .label(strings.free_text_placeholder),
                )
                .child(primary_button(
                    theme,
                    strings.submit_decision,
                    None,
                    move || {
                        let cur = free_text.get_untracked();
                        let trimmed = cur.trim();
                        if !composing.get_untracked() && !trimmed.is_empty() {
                            on_ans_btn(
                                mid_b.clone(),
                                gid_b.clone(),
                                qid_b.clone(),
                                None,
                                Some(trimmed.to_owned()),
                                binding_b.clone(),
                            );
                        }
                    },
                )),
        );
    }

    card
}

/// Tool authorization or obligation grant card (G-tier neutral confirm + borderless deny).
pub fn tool_approval_card(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    appr: ToolApprovalCardModel,
    callbacks: CardCallbacks,
) -> View {
    let p = theme.get().palette();
    let heading = if appr.is_obligation {
        strings.obligation_heading
    } else {
        strings.approval_heading
    };

    if appr.state != ApprovalDecisionState::Pending {
        let (tone, badge) = match appr.state {
            ApprovalDecisionState::ApprovedOnce | ApprovalDecisionState::ApprovedSession => {
                (StatusTone::Success, strings.approved_label)
            }
            ApprovalDecisionState::Denied => (StatusTone::Error, strings.denied_label),
            ApprovalDecisionState::Pending => (StatusTone::Warning, ""),
        };
        return raised_section_card(theme)
            .w_full()
            .px(px(14.0))
            .py(px(10.0))
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .min_w_0()
                    .child(status_dot(tone, 7.0, None, p))
                    .child(
                        text(format!(
                            "{} · {}",
                            sanitize_visible_prose(&appr.action_title),
                            badge
                        ))
                        .text_size(px(FONT_SIZE_META))
                        .font_weight(FontWeight::MEDIUM)
                        .truncate()
                        .text_color(p.graphite_base),
                    ),
            );
    }

    let cb_once = Rc::clone(&callbacks.on_decide_approval);
    let cb_session = Rc::clone(&callbacks.on_decide_approval);
    let cb_deny = Rc::clone(&callbacks.on_decide_approval);
    let id1 = appr.approval_id.clone();
    let id2 = appr.approval_id.clone();
    let id3 = appr.approval_id.clone();
    let is_ob = appr.is_obligation;

    raised_section_card(theme)
        .w_full()
        .p(px(14.0))
        .flex_col()
        .gap(px(10.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(7.0))
                .child(peer_icon(PeerIconName::ShieldAlert, 15.0, p.state_warn))
                .child(
                    text(heading)
                        .text_size(px(FONT_SIZE_META))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.graphite_base),
                ),
        )
        .child(
            view()
                .flex_col()
                .gap(px(3.0))
                .child(
                    text(sanitize_visible_prose(&appr.action_title))
                        .text_size(px(FONT_SIZE_BODY))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.graphite_base),
                )
                .child(
                    text(sanitize_visible_prose(&appr.target_summary))
                        .text_size(px(FONT_SIZE_META))
                        .text_color(p.graphite_soft),
                ),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(primary_button(
                    theme,
                    if is_ob {
                        strings.confirm_obligation
                    } else {
                        strings.approve_once
                    },
                    Some(PeerIconName::Check),
                    move || {
                        cb_once(
                            id1.clone(),
                            is_ob,
                            if is_ob {
                                "confirm".to_owned()
                            } else {
                                "allow_once".to_owned()
                            },
                        );
                    },
                ))
                .when(!is_ob, |row| {
                    row.child(secondary_button(
                        theme,
                        strings.approve_always,
                        None,
                        move || {
                            cb_session(id2.clone(), false, "allow_always".to_owned());
                        },
                    ))
                })
                .child(secondary_button(
                    theme,
                    strings.deny_action,
                    None,
                    move || {
                        cb_deny(
                            id3.clone(),
                            is_ob,
                            if is_ob {
                                "revoke".to_owned()
                            } else {
                                "deny".to_owned()
                            },
                        );
                    },
                )),
        )
}

/// Embedded Matter anchor card inside main chat (opens right Work Panel).
pub fn matter_anchor_card(
    theme: Signal<FrostTheme>,
    anchor: MatterAnchorModel,
    on_open_matter: Rc<dyn Fn(String)>,
) -> View {
    let p = theme.get().palette();
    let dark = theme.get().is_dark();
    let hover_bg = p.paper_hover;
    let mid = anchor.matter_id.clone();
    let title = if let Some(num) = anchor.number {
        format!("#{num} · {}", sanitize_visible_prose(&anchor.title))
    } else {
        sanitize_visible_prose(&anchor.title)
    };
    let tone = match anchor.tone.as_str() {
        "active" => StatusTone::Running,
        "good" => StatusTone::Success,
        "warn" => StatusTone::Warning,
        "danger" => StatusTone::Error,
        _ => StatusTone::Idle,
    };

    raised_section_card(theme)
        .w_full()
        .px(px(12.0))
        .py(px(10.0))
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_press(move || on_open_matter(mid.clone()))
        .label(title.clone())
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(9.0))
                .min_w_0()
                .flex_1()
                .child(crafted_object_icon(CraftedObjectKind::Matter, 24.0, dark))
                .child(
                    text(title)
                        .text_size(px(FONT_SIZE_BODY))
                        .font_weight(FontWeight::MEDIUM)
                        .truncate()
                        .text_color(p.graphite_base),
                ),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .flex_shrink_0()
                .child(status_dot(tone, 6.5, None, p))
                .child(
                    text(sanitize_visible_prose(&anchor.status_label))
                        .text_size(px(FONT_SIZE_MICRO))
                        .whitespace_nowrap()
                        .text_color(p.graphite_soft),
                )
                .when(!anchor.duration_label.is_empty(), |r| {
                    r.child(
                        text(anchor.duration_label.clone())
                            .text_size(px(FONT_SIZE_MICRO))
                            .whitespace_nowrap()
                            .text_color(p.graphite_mute),
                    )
                })
                .child(peer_icon(PeerIconName::ChevronRight, 13.0, p.graphite_mute)),
        )
}

/// Task handoff card inside main chat.
pub fn handoff_card(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    handoff: HandoffCardModel,
    on_act_handoff: Rc<dyn Fn(String, String)>,
) -> View {
    let p = theme.get().palette();
    let hid = handoff.handoff_id.clone();

    raised_section_card(theme)
        .w_full()
        .p(px(14.0))
        .flex_col()
        .gap(px(8.0))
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
                        .child(peer_icon(PeerIconName::ArrowUpRight, 14.0, p.graphite_soft))
                        .child(
                            text(strings.handoff_heading)
                                .text_size(px(FONT_SIZE_META))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.graphite_base),
                        ),
                )
                .when_some(handoff.branch_name.clone(), |r, branch| {
                    r.child(neutral_badge(theme, branch))
                }),
        )
        .child(
            text(sanitize_visible_prose(&handoff.title))
                .text_size(px(FONT_SIZE_BODY))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.graphite_base),
        )
        .child(
            text(sanitize_visible_prose(&handoff.summary))
                .text_size(px(FONT_SIZE_META))
                .text_color(p.graphite_soft),
        )
        .child(if handoff.resolved {
            view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(status_dot(StatusTone::Success, 6.5, None, p))
                .child(
                    text(
                        handoff
                            .resolved_label
                            .unwrap_or_else(|| strings.approved_label.to_owned()),
                    )
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_soft),
                )
        } else {
            view().child(primary_button(
                theme,
                strings.handoff_accept,
                Some(PeerIconName::Check),
                move || on_act_handoff(hid.clone(), "accept".to_owned()),
            ))
        })
}

/// ADR 163 in-place turn failure card with collapsible redacted diagnostics & Retry CTA.
pub fn failure_card(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    mut fail: FailureCardModel,
    on_retry: Rc<dyn Fn(String)>,
    anchor: Option<String>,
) -> View {
    let zh = strings.locale.is_zh();
    let explanation =
        crate::state::failure::present(&fail.cause_code, &fail.diagnostic_id, false, zh);
    let unsupported = fail
        .cause_code
        .to_ascii_uppercase()
        .contains("ATTACHMENT_UNSUPPORTED");
    fail.retryable &= !unsupported
        && !explanation.unknown
        && (!fail.turn_id.trim().is_empty() || anchor.is_some());
    fail.friendly_message = explanation.title.into();
    let diag_open = signal(crate::ui::matter::fixture::suite(
        "r38-failure-card-human-clean",
    ));
    let tid = fail.turn_id.clone();
    let recover = anchor
        .filter(|_| !fail.retryable && !explanation.unknown)
        .zip(use_context::<super::recovery::Restore>());
    let settings = use_context::<super::recovery::EngineSettings>();

    raised_section_card(theme)
        .w_full()
        .p(px(14.0))
        .flex_col()
        .gap(px(10.0))
        .child(dynamic(move || {
            let p = theme.get().palette();
            let open = diag_open.get();
            let retry_cb = Rc::clone(&on_retry);
            let turn_id = tid.clone();

            let mut col = view()
                .w_full()
                .flex_col()
                .gap(px(10.0))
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
                                .gap(px(7.0))
                                .flex_1()
                                .min_w_0()
                                .child(status_dot(StatusTone::Error, 7., None, p))
                                .child(
                                    text(sanitize_visible_prose(&fail.friendly_message))
                                        .text_size(px(FONT_SIZE_BODY))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(p.graphite_base),
                                ),
                        )
                        .when_some(fail.duration_label.clone(), |r, dur| {
                            r.child(
                                text(dur)
                                    .text_size(px(FONT_SIZE_MICRO))
                                    .text_color(p.graphite_mute),
                            )
                        }),
                )
                .when_some(recover.clone(), |col, (id, restore)| {
                    let mut row = view().flex_row().flex_wrap().gap(px(8.)).child(
                        primary_button(
                            theme,
                            if zh && unsupported {
                                "移除不支持附件并填回草稿"
                            } else if zh {
                                "填回输入框重发"
                            } else {
                                "Restore draft"
                            },
                            None,
                            move || (restore.0)(id.clone()),
                        )
                        .test_id("restore-failed-input"),
                    );
                    if let Some(open) = settings.clone() {
                        row = row.child(
                            secondary_button(
                                theme,
                                if zh {
                                    "检查引擎设置"
                                } else {
                                    "Check engine settings"
                                },
                                None,
                                move || (open.0)(),
                            )
                            .test_id("check-engine-settings"),
                        );
                    }
                    col.child(row).child(dynamic(move || {
                        restore
                            .1
                            .get()
                            .map(|msg| text(msg).text_color(p.graphite_soft))
                    }))
                })
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .when(fail.retryable, |r| {
                            r.child(primary_button(
                                theme,
                                strings.action_retry,
                                Some(PeerIconName::Refresh),
                                move || retry_cb(turn_id.clone()),
                            ))
                        })
                        .child(secondary_button(
                            theme,
                            if open {
                                strings.failure_hide_reason
                            } else {
                                strings.failure_view_reason
                            },
                            Some(if open {
                                PeerIconName::ChevronDown
                            } else {
                                PeerIconName::ChevronRight
                            }),
                            move || diag_open.update(|v| *v = !*v),
                        )),
                );

            if open {
                col = col.child(failure_details(theme, strings, &explanation));
            }
            col
        }))
}

pub(crate) fn failure_details(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    explanation: &crate::state::failure::Failure,
) -> View {
    let value = explanation.copy.clone();
    let copied = signal(false);
    let bridge = use_context::<std::sync::Arc<crate::state::RuntimeBridge>>()
        .unwrap_or_else(crate::state::RuntimeBridge::global);
    view()
        .w_full()
        .min_w_0()
        .flex_col()
        .gap(px(7.))
        .child(
            text(explanation.detail)
                .text_size(px(FONT_SIZE_META))
                .text_color(theme.get().palette().graphite_soft),
        )
        .child(dynamic(move || {
            let value = value.clone();
            let bridge = bridge.clone();
            let done = copied.get();
            let title = match (strings.locale.is_zh(), done) {
                (true, true) => "已复制",
                (false, true) => "Copied",
                (true, false) => "复制诊断信息",
                (false, false) => "Copy diagnostics",
            };
            secondary_button(
                theme,
                title,
                Some(if done {
                    PeerIconName::Check
                } else {
                    PeerIconName::Copy
                }),
                move || {
                    if !done {
                        crate::ui::action_feedback::copy_with_feedback(
                            bridge.clone(),
                            value.clone(),
                            Some(copied),
                        )
                    }
                },
            )
            .test_id(title)
        }))
}

/// ADR 163 single-line bottom blocked-matter notice rendered directly above the Composer.
pub fn needs_you_bottom_bar(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    banner: &NeedsYouBanner,
    locate: Rc<dyn Fn(String)>,
) -> View {
    let p = theme.get().palette();
    let mid = banner.action_id.clone();
    let hover_bg = p.control_hover;
    let ring = p.focus_ring;

    view()
        .w_full()
        .px(px(12.0))
        .py(px(7.0))
        .rounded(px(RADIUS_CONTROL))
        .bg(p.paper_raised.blend(p.state_warn_soft))
        .map(|card| crate::ui::surface_effects::floating(card, theme.get()))
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(7.0))
                .flex_1()
                .min_w_0()
                .child(status_dot(StatusTone::Warning, 7.0, None, p))
                .child(
                    text(strings.needs_you_bar_prefix)
                        .text_size(px(FONT_SIZE_META))
                        .font_weight(FontWeight::SEMIBOLD)
                        .whitespace_nowrap()
                        .text_color(p.graphite_base),
                )
                .child(
                    text(sanitize_visible_prose(&banner.summary))
                        .text_size(px(FONT_SIZE_META))
                        .truncate()
                        .flex_1()
                        .text_color(p.graphite_soft),
                ),
        )
        .child(
            view()
                .px(px(8.0))
                .py(px(3.0))
                .rounded(px(RADIUS_ROW))
                .flex_row()
                .items_center()
                .gap(px(3.0))
                .flex_shrink_0()
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .focus_visible(move |s| {
                    s.outline(px(2.0))
                        .outline_offset(px(1.0))
                        .outline_color(ring)
                })
                .on_press(move || locate(mid.clone()))
                .label(strings.needs_you_bar_open)
                .child(
                    text(strings.needs_you_bar_open)
                        .text_size(px(FONT_SIZE_META))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.graphite_base),
                )
                .child(peer_icon(PeerIconName::ChevronRight, 12.0, p.graphite_soft)),
        )
}
