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
            PeerButton, PeerSelectableRow, RowSurface, delayed_spinner, ghost_button,
            neutral_badge, peer_collapse, peer_state_morph, primary_button, secondary_button,
            status_dot,
        },
        conversation::markdown::sanitize_visible_prose,
        i18n::UiStrings,
        icons::{CraftedObjectKind, PeerIconName, crafted_object_icon, peer_icon},
        theme::{
            FONT_SIZE_BODY, FONT_SIZE_META, FONT_SIZE_MICRO, FrostTheme, RADIUS_CONTROL, StatusTone,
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
            ConversationCard::Failure(fail) => failure_parts(
                theme,
                strings,
                fail.clone(),
                Rc::clone(&callbacks.on_retry_turn),
                anchor.clone(),
                None,
                None,
            )
            .standalone(theme),
        };
        stack = stack.child(el);
    }
    stack
}

#[derive(Clone, Copy)]
struct DecisionDrafts(Signal<std::collections::BTreeMap<String, String>>);
#[derive(Clone, Copy)]
struct DecisionOptimistic(Signal<std::collections::BTreeMap<String, Option<String>>>);
pub(crate) fn provide_drafts() {
    provide_context(DecisionDrafts(signal(Default::default())));
    provide_context(DecisionOptimistic(signal(Default::default())));
}
pub(crate) type OptimisticChoice = Signal<Option<Option<String>>>;
pub(crate) type SetOptimisticChoice = Rc<dyn Fn(Option<String>)>;
pub(crate) type ClearOptimisticChoice = Rc<dyn Fn()>;

pub(crate) fn optimistic_state(
    g: &DecisionGateCardModel,
) -> (OptimisticChoice, SetOptimisticChoice, ClearOptimisticChoice) {
    let key = format!("{}:{}", g.binding, g.question_id);
    let shared = use_context::<DecisionOptimistic>();
    let initial = match g.status {
        DecisionGateStatus::Pending | DecisionGateStatus::UnknownPending => {
            Some(g.selected_option_id.clone())
        }
        DecisionGateStatus::Answered => None,
        _ => shared.and_then(|m| m.0.with_untracked(|map| map.get(&key).cloned())),
    };
    let local = signal(initial);
    if let Some(map_ctx) = shared {
        let k_sync = key.clone();
        if g.status == DecisionGateStatus::Answered || g.rejected {
            let prefix = format!("{}:", g.binding);
            map_ctx
                .0
                .update(|m| m.retain(|k, _| !k.starts_with(&prefix)));
        } else {
            effect(move || {
                let next = map_ctx.0.with(|m| m.get(&k_sync).cloned());
                if next.is_some() && local.get_untracked() != next {
                    local.set(next);
                }
            });
        }
    }
    let k_set = key.clone();
    let set_choice = move |option_id: Option<String>| {
        local.set(Some(option_id.clone()));
        if let Some(map_ctx) = shared {
            map_ctx.0.update(|m| {
                m.insert(k_set.clone(), option_id);
            });
        }
    };
    let clear_choice = move || {
        local.set(None);
        if let Some(map_ctx) = shared {
            map_ctx.0.update(|m| {
                m.remove(&key);
            });
        }
    };
    (local, Rc::new(set_choice), Rc::new(clear_choice))
}
pub(crate) fn decision_choice_footer(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    gate: &DecisionGateCardModel,
    opt_choice: Signal<Option<Option<String>>>,
    on_retry: Rc<dyn Fn()>,
    on_resync: Rc<dyn Fn()>,
) -> View {
    let zh = strings.locale.is_zh();
    let is_rejected = gate.rejected;
    let is_unknown = gate.status == DecisionGateStatus::UnknownPending;
    let is_pending = gate.status == DecisionGateStatus::Pending;
    let show = computed(move || {
        is_rejected || is_unknown || is_pending || opt_choice.with(Option::is_some)
    });
    let on_retry_btn = Rc::clone(&on_retry);
    let on_resync_btn = Rc::clone(&on_resync);
    let retained_summary = gate.answered_summary.clone();

    peer_collapse(
        move || show.get(),
        move || {
            let p = theme.get().palette();
            if is_unknown {
                let resync = Rc::clone(&on_resync_btn);
                return view()
                    .w_full()
                    .pt(px(8.0))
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
                            .child(status_dot(StatusTone::Warning, 6.5, None, p))
                            .child(
                                text(if zh {
                                    "正在核对刚才的选择是否已生效，暂时不用重复点击"
                                } else {
                                    "Checking whether your last choice took effect. No need to submit again."
                                })
                                .text_size(px(FONT_SIZE_META))
                                .text_color(p.graphite_soft),
                            ),
                    )
                    .child(
                        secondary_button(
                            theme,
                            if zh { "重新核对" } else { "Check status" },
                            Some(PeerIconName::Refresh),
                            move || resync(),
                        )
                        .test_id("decision-resync"),
                    );
            }
            if is_rejected {
                let retry = Rc::clone(&on_retry_btn);
                let msg = if zh {
                    "这次决定没提交成功，你的选择已保留，核对后可重试"
                } else {
                    "Your choice wasn't submitted. It's kept here—review and retry."
                };
                return view()
                    .w_full()
                    .pt(px(8.0))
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
                            .child(status_dot(StatusTone::Error, 6.5, None, p))
                            .child(
                                text(match &retained_summary {
                                    Some(s) if !s.trim().is_empty() => format!("{msg} · {s}"),
                                    _ => msg.to_owned(),
                                })
                                .text_size(px(FONT_SIZE_META))
                                .text_color(p.graphite_soft),
                            ),
                    )
                    .child(
                        secondary_button(
                            theme,
                            if zh { "重试" } else { "Retry" },
                            Some(PeerIconName::Refresh),
                            move || retry(),
                        )
                        .test_id("decision-retry"),
                    );
            }
            // Optimistic or server Pending: spinner waits 180ms before appearing.
            view()
                .w_full()
                .pt(px(6.0))
                .flex_row()
                .items_center()
                .gap(px(7.0))
                .child(delayed_spinner(
                    move || is_pending || opt_choice.with(Option::is_some),
                    13.0,
                    p.graphite_soft,
                ))
                .child(
                    text(if zh {
                        "正在同步你的决定…"
                    } else {
                        "Syncing your choice…"
                    })
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_soft),
                )
        },
    )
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

/// 1:1 Frost v2 「需要你拍板」 Decision Gate Card with 5-step identity-anchored loop:
/// - `0ms`: Frame-0 active press + immediate optimistic selected highlight & re-entrancy lock,
///   dimming other options to `0.55` while preserving the entire card shell, prompt, and draft.
/// - `180ms`: fades in monochrome `Loader` SVG + `"正在同步你的决定…"`.
/// - `Answered`: collapses cleanly to single compact line (green dot + `已拍板 · HH:MM · <摘要> · 查看任务书 >`).
/// - `Rejected` / `UnknownPending`: keeps card shell, selection, and draft in place with calm
///   three-part recovery footer and inline `"重试"` / `"重新核对"`.
pub fn decision_gate_card(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    gate: DecisionGateCardModel,
    callbacks: CardCallbacks,
) -> View {
    let (free_text, edit) = draft(&gate);
    let (opt_choice, set_opt_choice, _clear_opt_choice) = optimistic_state(&gate);
    let composing = signal(false);
    let p = theme.get().palette();

    if gate.status == DecisionGateStatus::Answered {
        let mut parts = vec![strings.decision_answered.to_owned()];
        if let Some(ref tm) = gate.answered_time
            && !tm.trim().is_empty()
        {
            let formatted = if crate::local_time::instant(tm).is_some() {
                crate::local_time::display(tm)
            } else {
                tm.trim().to_owned()
            };
            if !formatted.is_empty() {
                parts.push(formatted);
            }
        }
        if let Some(ref summary) = gate.answered_summary
            && !summary.trim().is_empty()
        {
            parts.push(sanitize_visible_prose(summary));
        }
        let compact_line = parts.join(" · ");
        let open_matter = Rc::clone(&callbacks.on_open_matter);
        let mid = gate.matter_id.clone();

        return peer_state_morph(
            || DecisionGateStatus::Answered,
            crate::ui::surface_effects::sheet(theme)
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
                    PeerButton::ghost(theme, strings.view_matter_link)
                        .height(26.0)
                        .padding_x(7.0)
                        .on_press(move || open_matter(mid.clone()))
                        .build()
                        .child(peer_icon(PeerIconName::ChevronRight, 12.0, p.graphite_mute)),
                ),
        );
    }

    let is_locked_status = matches!(
        gate.status,
        DecisionGateStatus::Pending | DecisionGateStatus::UnknownPending
    );
    let selected_from_state = gate.selected_option_id.clone();
    let is_busy = move || is_locked_status || opt_choice.with(Option::is_some);
    let open_matter = Rc::clone(&callbacks.on_open_matter);
    let mid_header = gate.matter_id.clone();
    let zh = strings.locale.is_zh();

    let status_tone = if gate.rejected {
        StatusTone::Error
    } else {
        StatusTone::Warning
    };
    let mut card = crate::ui::surface_effects::sheet(theme)
        .w_full()
        .p(px(14.0))
        .flex_col()
        .gap(px(10.0))
        .test_id("decision-gate-card")
        // Header row: status dot + 需要你拍板 + right-aligned 查看任务书 >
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
                        .child(status_dot(status_tone, 7.0, None, p))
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
                    ghost_button(theme, strings.view_matter_link, None, move || {
                        open_matter(mid_header.clone())
                    })
                    .child(peer_icon(
                        PeerIconName::ChevronRight,
                        12.0,
                        p.graphite_mute,
                    )),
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

    // Vertical borderless soft option strips via PeerSelectableRow (zero inverted hover).
    let mut opts_col = view().w_full().flex_col().gap(px(6.0));
    for opt in &gate.options {
        let on_ans = Rc::clone(&callbacks.on_answer_decision);
        let mid = gate.matter_id.clone();
        let gid = gate.gate_id.clone();
        let qid = gate.question_id.clone();
        let oid = opt.id.clone();
        let oid_sel = oid.clone();
        let oid_dis = oid.clone();
        let oid_check = oid.clone();
        let oid_spin = oid.clone();
        let oid_press = oid.clone();
        let lbl = sanitize_visible_prose(&opt.label);
        let binding = gate.binding.clone();
        let recommended = opt.recommended;
        let set_choice = set_opt_choice.clone();
        let sel_fallback = selected_from_state.clone();
        let sel_fallback_dis = selected_from_state.clone();
        let sel_fallback_chk = selected_from_state.clone();
        let sel_fallback_spin = selected_from_state.clone();

        let is_selected = move || match opt_choice.get() {
            Some(Some(ref chosen)) => chosen == &oid_sel,
            Some(None) => false,
            None => sel_fallback.as_deref() == Some(oid_sel.as_str()),
        };
        let is_dimmed_disabled = move || {
            let locked = is_locked_status || opt_choice.with(Option::is_some);
            if !locked {
                return false;
            }
            let chosen = match opt_choice.get() {
                Some(Some(ref id)) => Some(id.clone()),
                _ => sel_fallback_dis.clone(),
            };
            chosen.as_deref() != Some(oid_dis.as_str())
        };
        let show_selected_check = move || match opt_choice.get() {
            Some(Some(ref chosen)) => chosen == &oid_check,
            _ => sel_fallback_chk.as_deref() == Some(oid_check.as_str()),
        };
        let show_opt_spinner = move || {
            let active = is_locked_status || opt_choice.with(Option::is_some);
            active
                && match opt_choice.get() {
                    Some(Some(ref chosen)) => chosen == &oid_spin,
                    _ => sel_fallback_spin.as_deref() == Some(oid_spin.as_str()),
                }
        };

        let row = PeerSelectableRow::new(theme, RowSurface::OptionStrip, lbl.clone())
            .selected_when(is_selected)
            .disabled_when(move || is_locked_status || opt_choice.with(Option::is_some))
            .disabled_opacity(0.55)
            .on_press(move || {
                if is_locked_status || opt_choice.with_untracked(Option::is_some) {
                    return;
                }
                set_choice(Some(oid_press.clone()));
                nsh_core::element::haptic(nsh_core::Haptic::Selection);
                on_ans(
                    mid.clone(),
                    gid.clone(),
                    qid.clone(),
                    Some(oid_press.clone()),
                    None,
                    binding.clone(),
                );
            })
            .build()
            .min_h(px(36.0))
            .px(px(12.0))
            .py(px(8.0))
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .style_with(move |s| {
                if is_dimmed_disabled() {
                    s.opacity(0.55)
                } else {
                    s.opacity(1.0)
                }
            })
            .child(
                text(lbl)
                    .flex_1()
                    .min_w_0()
                    .text_size(px(FONT_SIZE_META))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.graphite_base),
            )
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .flex_shrink_0()
                    .when(recommended, |r| {
                        r.child(neutral_badge(theme, strings.recommended_badge))
                    })
                    .child(delayed_spinner(show_opt_spinner, 12.5, p.graphite_soft))
                    .child(when(show_selected_check, move || {
                        peer_icon(PeerIconName::Check, 13.0, p.graphite_base).into_element()
                    })),
            );
        opts_col = opts_col.child(row);
    }
    card = card.child(opts_col);

    // Bottom free-text native input + G-tier submit button (draft 100% preserved across states).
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
        let set_free_btn = set_opt_choice.clone();
        let set_free_enter = set_opt_choice.clone();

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
                        .disabled(is_busy)
                        .disabled_style(|s| s.opacity(0.6))
                        .focus_visible(move |s| s.bg(theme.get().palette().control_hover))
                        .value(move || free_text.get())
                        .on_change(edit)
                        .on_composition_change(move |c: &Composition| composing.set(c.composing))
                        .on_submit(move |val: &str| {
                            if composing.get_untracked()
                                || is_locked_status
                                || opt_choice.with_untracked(Option::is_some)
                            {
                                return;
                            }
                            let trimmed = val.trim();
                            if !trimmed.is_empty() {
                                set_free_enter(None);
                                nsh_core::element::haptic(nsh_core::Haptic::Selection);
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
                .child(
                    PeerButton::primary(theme, strings.submit_decision)
                        .disabled_when(is_busy)
                        .on_press(move || {
                            if is_locked_status || opt_choice.with_untracked(Option::is_some) {
                                return;
                            }
                            let cur = free_text.get_untracked();
                            let trimmed = cur.trim();
                            if !composing.get_untracked() && !trimmed.is_empty() {
                                set_free_btn(None);
                                nsh_core::element::haptic(nsh_core::Haptic::Selection);
                                on_ans_btn(
                                    mid_b.clone(),
                                    gid_b.clone(),
                                    qid_b.clone(),
                                    None,
                                    Some(trimmed.to_owned()),
                                    binding_b.clone(),
                                );
                            }
                        })
                        .build(),
                ),
        );
    }

    let retry_cb = {
        let on_ans = Rc::clone(&callbacks.on_answer_decision);
        let mid = gate.matter_id.clone();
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
                on_ans(
                    mid.clone(),
                    gid.clone(),
                    qid.clone(),
                    Some(oid),
                    None,
                    binding.clone(),
                );
            } else if !trimmed.is_empty() {
                set_retry(None);
                on_ans(
                    mid.clone(),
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
        let open = Rc::clone(&callbacks.on_open_matter);
        let mid = gate.matter_id.clone();
        Rc::new(move || open(mid.clone()))
    };
    card = card.child(decision_choice_footer(
        theme, strings, &gate, opt_choice, retry_cb, resync_cb,
    ));

    let _ = zh;
    peer_state_morph(
        move || (gate.status, gate.rejected, opt_choice.with(Option::is_some)),
        card,
    )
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
        return crate::ui::surface_effects::sheet(theme)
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
    let target_summary = {
        let raw = sanitize_visible_prose(&appr.target_summary);
        let trimmed = raw.trim();
        if (trimmed.starts_with('{') && trimmed.ends_with('}'))
            || (trimmed.starts_with('[') && trimmed.ends_with(']'))
        {
            if strings.locale.is_zh() {
                "上次操作在执行中途中断，确认工作区现场无误后即可继续后续对话。".to_owned()
            } else {
                "A previous action was interrupted mid-run. Confirm the workspace looks right to continue.".to_owned()
            }
        } else {
            raw
        }
    };

    let submitted = signal(false);
    crate::ui::surface_effects::sheet(theme)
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
                    text(target_summary)
                        .text_size(px(FONT_SIZE_META))
                        .text_color(p.graphite_soft),
                ),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    PeerButton::primary(
                        theme,
                        if is_ob {
                            strings.confirm_obligation
                        } else {
                            strings.approve_once
                        },
                    )
                    .icon_leading(PeerIconName::Check, 14.0)
                    .disabled_when(move || submitted.get())
                    .busy_when(move || submitted.get())
                    .on_press(move || {
                        if submitted.get_untracked() {
                            return;
                        }
                        submitted.set(true);
                        cb_once(
                            id1.clone(),
                            is_ob,
                            if is_ob {
                                "confirm".to_owned()
                            } else {
                                "allow_once".to_owned()
                            },
                        );
                    })
                    .build(),
                )
                .when(!is_ob, |row| {
                    row.child(
                        PeerButton::secondary(theme, strings.approve_always)
                            .disabled_when(move || submitted.get())
                            .on_press(move || {
                                if submitted.get_untracked() {
                                    return;
                                }
                                submitted.set(true);
                                cb_session(id2.clone(), false, "allow_always".to_owned());
                            })
                            .build(),
                    )
                })
                .child(
                    PeerButton::secondary(
                        theme,
                        if is_ob {
                            strings.dismiss_obligation
                        } else {
                            strings.deny_action
                        },
                    )
                    .disabled_when(move || submitted.get())
                    .on_press(move || {
                        if submitted.get_untracked() {
                            return;
                        }
                        submitted.set(true);
                        cb_deny(
                            id3.clone(),
                            is_ob,
                            if is_ob {
                                "revoke".to_owned()
                            } else {
                                "deny".to_owned()
                            },
                        );
                    })
                    .build(),
                ),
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
    let active_bg = p.paper_active;
    let ring = p.focus_ring;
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

    let _ = (hover_bg, active_bg, ring);
    PeerSelectableRow::new(theme, RowSurface::Paper, title.clone())
        .radius(crate::ui::theme::RADIUS_SHEET)
        .on_press(move || on_open_matter(mid.clone()))
        .build()
        .w_full()
        .px(px(12.0))
        .py(px(10.0))
        .bg(move || theme.get().palette().paper_raised)
        .overflow_hidden()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(10.0))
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
                .child(crate::ui::matter::reconcile::button(
                    theme,
                    anchor.matter_id,
                ))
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

    crate::ui::surface_effects::sheet(theme)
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

/// A user input shares its metadata row with recovery controls. A standalone
/// turn failure still needs its own title and row.
pub(super) struct FailureParts {
    pub title: &'static str,
    pub controls: View,
    pub details: View,
}

impl FailureParts {
    fn standalone(self, theme: Signal<FrostTheme>) -> View {
        view()
            .w_full()
            .flex_col()
            .items_end()
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .gap(px(6.))
                    .child(
                        text(self.title)
                            .text_size(px(FONT_SIZE_META))
                            .text_color(theme.get().palette().state_danger),
                    )
                    .child(self.controls),
            )
            .child(self.details)
    }
}

pub(super) fn failure_parts(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    fail: FailureCardModel,
    on_retry: Rc<dyn Fn(String)>,
    anchor: Option<String>,
    input: Option<String>,
    row: Option<&crate::rpc::conversation::ConversationMessage>,
) -> FailureParts {
    let diagnostic = row
        .and_then(|m| m.protected_command_diagnostic.as_ref())
        .filter(|d| fail.cause_code == "protected_command_denied" && d.id == fail.diagnostic_id);
    let handoff = row
        .and_then(|m| m.handoff_issue.as_ref())
        .filter(|(id, _)| !id.is_empty() && id == &fail.diagnostic_id)
        .map(|(_, issue)| *issue);
    let tool_steps = diagnostic.and_then(|d| d.steps);
    let command_block = diagnostic.and_then(|d| d.block);
    let zh = strings.locale.is_zh();
    let explanation =
        crate::state::failure::present(&fail.cause_code, &fail.diagnostic_id, false, zh);
    let local = fail.cause_code == "SUBMIT_BACKPRESSURE"
        && fail.retryable
        && fail.stage_label == "submit"
        && fail.turn_id.is_empty();
    let unsent = use_context::<super::recovery::FailedInputActions>().map(|a| a.unsent);
    let frozen = fail.cause_code == "MODEL_MISMATCH" && fail.stage_label == "frozen";
    let recorded = input.is_some() && !local && !frozen;
    let offer = if recorded && fail.retryable && !explanation.unknown {
        super::recovery::Retry::capture(input.as_deref(), anchor.as_deref(), &fail.diagnostic_id)
    } else {
        None
    };
    let blocked = if recorded && !fail.retryable && !explanation.unknown {
        use_context::<super::recovery::InlineCheck>().and_then(|check| {
            use_context::<std::sync::Arc<crate::state::RuntimeBridge>>()?.retry_unavailable(
                &check.ws,
                input.as_deref()?,
                anchor.as_deref()?,
                &fail.diagnostic_id,
                zh,
            )
        })
    } else {
        None
    };
    let recover = anchor
        .filter(|id| !id.is_empty() && (local || frozen))
        .zip(use_context::<super::recovery::Restore>());
    let settings = matches!(
        fail.cause_code.as_str(),
        "MODEL_MISMATCH" | "model_auth_rejected" | "OAUTH_FAILED"
    )
    .then(use_context::<super::recovery::EngineSettings>)
    .flatten();
    let diag_open = signal(crate::ui::matter::fixture::suite(
        "r38-failure-card-human-clean",
    ));
    let can_retry = offer.is_some();
    let feedback = recover.as_ref().map(|(_, restore)| restore.1);
    let fill = recover.clone();
    let controls = view()
        .flex_row()
        .items_center()
        .flex_wrap()
        .gap(px(4.))
        .when_some(offer.clone(), |row, action| {
            row.child(action.control(theme, zh))
        })
        .child(dynamic(move || {
            let open = diag_open.get();
            let label = match (open, zh) {
                (true, true) => "收起详情",
                (true, false) => "Hide details",
                (false, true) => "查看详情",
                (false, false) => "Details",
            };
            let local_unsent = local
                && fill.as_ref().is_some_and(|(id, _)| {
                    unsent.is_some_and(|ids| ids.with(|rows| rows.contains(id)))
                });
            let mut row = view().flex_row().items_center().flex_wrap().gap(px(4.));
            if local_unsent {
                let retry = on_retry.clone();
                let tid = fail.turn_id.clone();
                row = row.child(
                    PeerButton::secondary(theme, if zh { "重试" } else { "Retry" })
                        .height(24.)
                        .padding_x(8.)
                        .icon_leading(PeerIconName::Refresh, 12.)
                        .on_press(move || retry(tid.clone()))
                        .build()
                        .test_id("retry-failed-input"),
                );
            }
            if (local_unsent || (frozen && open))
                && let Some((id, restore)) = fill.clone()
            {
                row = row.child(
                    PeerButton::ghost(
                        theme,
                        if zh {
                            "填回输入框"
                        } else {
                            "Restore to input"
                        },
                    )
                    .height(24.)
                    .padding_x(6.)
                    .on_press(move || (restore.0)(id.clone()))
                    .build()
                    .test_id("restore-failed-input"),
                );
            }
            if let Some(settings) = settings.clone() {
                row = row.child(
                    PeerButton::secondary(
                        theme,
                        if zh {
                            "检查引擎设置"
                        } else {
                            "Check engine settings"
                        },
                    )
                    .height(24.)
                    .padding_x(8.)
                    .on_press(move || (settings.0)())
                    .build()
                    .test_id("check-engine-settings"),
                );
            }
            row.child(
                PeerButton::ghost(theme, label)
                    .height(24.)
                    .padding_x(6.)
                    .expanded_when(move || Some(diag_open.get()))
                    .on_press(move || diag_open.update(|open| *open = !*open))
                    .build()
                    .test_id("failure-details"),
            )
        }));
    let mut expl = explanation;
    if can_retry && fail.cause_code == "protected_command_denied" {
        expl.detail = if zh {
            "本机保护规则拦截了命令，无法通过弹窗放行。引擎结束时没有给出答复。重试会带上原文、附件和直接引用的消息，可能产生费用。"
        } else {
            "A local rule blocked a command. The engine stopped without an answer. Retry sends the original message, attachments and directly quoted message. Charges may apply."
        };
    } else if can_retry {
        expl.detail = if fail.cause_code == "acp_execution_stopped" {
            if zh {
                "引擎已停止，请先核对已执行的操作。重试会带上原文、附件和直接引用的消息，可能产生费用。"
            } else {
                "The engine stopped. Check completed actions first. Retry includes the original message, attachments and quoted messages. Charges may apply."
            }
        } else if zh {
            "重试会带上原文、附件和直接引用的消息，可能产生费用。"
        } else {
            "Retry sends the original message, attachments and directly quoted message. Charges may apply."
        };
    } else if let Some(detail) = blocked {
        expl.detail = detail;
    } else if recorded
        && !expl.unknown
        && !matches!(
            fail.cause_code.as_str(),
            "acp_command_denied"
                | "acp_tool_denied"
                | "protected_command_denied"
                | "acp_execution_stopped"
                | "model_effort_rejected"
        )
    {
        expl.detail = if zh {
            "无法确认可以安全重试。请先核对原消息和执行记录，避免重复操作。"
        } else {
            "A safe retry could not be verified. Review the message and activity to avoid repeating an action."
        };
    }
    if let Some(detail) = command_block {
        expl.copy.push_str(&format!(
            "\ncommandBlock={:?}\npermissionResponse={:?}",
            detail.reason, detail.response
        ));
    }
    // Keep the authoritative failure for the retry decision and clipboard.
    // Only the description is refined using the current diagnostic receipt.
    let mut handoff_note = None;
    let title = if let Some(issue) = handoff {
        let (title, note) = crate::state::failure::handoff_message(issue, zh);
        expl.copy
            .push_str(&format!("\nhandoffIssue={}", issue.code()));
        if can_retry || blocked.is_some() {
            handoff_note = Some(note);
        } else {
            expl.detail = note;
        }
        title
    } else if tool_steps.is_some_and(|steps| steps.succeeded > 0) {
        if zh {
            "部分步骤已完成，未收到答复"
        } else {
            "Some steps completed. No answer received."
        }
    } else {
        expl.title
    };
    let details = view()
        .w_full()
        .min_w_0()
        .flex_col()
        .items_end()
        .when_some(offer, |row, action| {
            row.child(action.confirmation(theme, zh))
        })
        .child(dynamic(move || {
            feedback
                .and_then(|f| f.get())
                .map(|s| text(s).text_color(theme.get().palette().graphite_soft))
        }))
        .child(peer_collapse(
            move || diag_open.get(),
            move || {
                let details = failure_details(theme, strings, &expl);
                let mut observations = Vec::new();
                if let Some(steps) = tool_steps {
                    observations.push(if zh {
                    format!(
                        "工具调用中，{} 次成功，{} 次被拦截，{} 次失败。",
                        steps.succeeded, steps.denied, steps.failed
                    )
                } else {
                    format!(
                        "Of the tool calls, {} succeeded, {} were blocked and {} failed.",
                        steps.succeeded, steps.denied, steps.failed
                    )
                });
                }
                if let Some(block) = command_block {
                    observations.push(crate::state::failure::command_block_message(block, zh));
                }
                if let Some(note) = handoff_note {
                    observations.push(note.to_owned());
                }
                if observations.is_empty() {
                    return details;
                }
                let counts = observations.join("\n");
                view()
                    .w_full()
                    .min_w_0()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        text(counts)
                            .text_size(px(FONT_SIZE_META))
                            .text_color(theme.get().palette().graphite_soft),
                    )
                    .child(details)
            },
        ));
    FailureParts {
        title,
        controls,
        details,
    }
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
            .self_end()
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

    let bar = view()
        .relative()
        .w_full()
        .px(px(12.0))
        .py(px(7.0))
        .rounded(px(crate::ui::theme::RADIUS_INSET))
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(10.0));
    crate::ui::surface_effects::floating_tinted(bar, theme.get(), p.state_warn_soft)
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
            ghost_button(theme, strings.needs_you_bar_open, None, move || {
                locate(mid.clone())
            })
            .child(peer_icon(PeerIconName::ChevronRight, 12.0, p.graphite_soft)),
        )
}
