//! Render only the attempt for this input in this logical conversation. The
//! timeline owns terminal cards. A projected action is scoped and versioned.
use super::*;

use peer_contract::projection::{
    ActionSubject, AttemptState, NeedsYouActionProjection, RecordedRetryKind, TurnAttemptProjection,
};

// A retry is linked when queued. The old failure is only marked
// superseded when its successor starts running. In between, including a
// second preflight failure, display the leaf for this input in any order.
fn current_attempts(p: &ProjectionSnapshot) -> impl Iterator<Item = &TurnAttemptProjection> {
    let parents: std::collections::HashSet<_> = p
        .attempts
        .iter()
        .filter_map(|a| Some((a.input_id.as_str(), a.parent_attempt_id.as_deref()?)))
        .collect();
    p.attempts.iter().filter(move |a| {
        a.superseded_by_attempt_id.is_none()
            && !(a.state == AttemptState::Failed
                && parents.contains(&(a.input_id.as_str(), a.attempt_id.as_str())))
    })
}

fn confirmed_acp_stop(a: &TurnAttemptProjection) -> bool {
    use peer_contract::projection::{FailureStage, FailureSubjectV1};
    let Some(failure) = &a.failure else {
        return false;
    };
    let f = failure.fields();
    a.state == AttemptState::Failed
        && a.message_id.is_none()
        && a.superseded_by_attempt_id.is_none()
        && f.failure_stage == FailureStage::AcpTurn
        && f.stop_confirmed == Some(true)
        && matches!(&f.subject,FailureSubjectV1::Attempt{attempt_id} if attempt_id == &a.attempt_id)
}

fn permission_denial(a: &TurnAttemptProjection) -> bool {
    confirmed_acp_stop(a)
        && a.failure.as_ref().is_some_and(|failure| {
            let f = failure.fields();
            f.cause_code == peer_contract::projection::CauseCode::AdmissionDenied && !f.retryable
        })
}

fn retry<'a>(
    p: &'a ProjectionSnapshot,
    attempt: &TurnAttemptProjection,
) -> Option<&'a NeedsYouActionProjection> {
    retry_action(p, attempt).filter(|a| a.offered())
}

fn retry_action<'a>(
    p: &'a ProjectionSnapshot,
    attempt: &TurnAttemptProjection,
) -> Option<&'a NeedsYouActionProjection> {
    let mut actions = p.actions.iter().filter(|a| {
        RecordedRetryKind::from_action(&a.kind).is_some()
            && !a.action_id.is_empty()
            && matches!(&a.subject, ActionSubject::Attempt { attempt_id } if attempt_id == &attempt.attempt_id)
            && a.version == attempt.version
            && attempt.action_ids.contains(&a.action_id)
    });
    let action = actions.next()?;
    actions.next().is_none().then_some(action)
}

pub(super) fn end_steps(steps: &mut [crate::rpc::QuietStepItem]) {
    for step in steps {
        if step.status == crate::rpc::QuietStepStatus::Running {
            // The turn is over. A missing result remains unknown.
            step.status = crate::rpc::QuietStepStatus::Idle;
        }
    }
}

// replyTo may have been pruned from a paginated view. Retain the original
// input refs on the stream and prefer the Core turn/attempt identity.
pub(super) fn reconcile_terminal(c: &mut ConversationThreadState, p: Option<&ProjectionSnapshot>) {
    let Some(live) = &mut c.live_turn else {
        c.messages.retain(|m| !m.id.starts_with("processing:"));
        return;
    };
    let turn = &live.turn_id;
    let mut refs = live.reply_to.clone();
    for m in &c.messages {
        if m.role == ConversationRole::User
            && let Some(input) = &m.input_id
            && (refs.contains(&m.id) || refs.contains(input))
        {
            refs.extend([m.id.clone(), input.clone()]);
        }
    }
    let terminal = p.is_some_and(|p| {
        current_attempts(p).any(|a| {
            matches!(
                a.state,
                AttemptState::Answered
                    | AttemptState::Cancelled
                    | AttemptState::Failed
                    | AttemptState::EffectUnknown
            ) && (a.attempt_id == *turn || refs.iter().any(|r| r == &a.input_id))
        })
    });
    let final_row = c.messages.iter_mut().find(|m| {
        m.role == ConversationRole::Assistant
            && !m.streaming
            && !m.id.starts_with("live:")
            && !m.id.starts_with("processing:")
            && (m.turn_id.as_ref() == Some(turn)
                || (!refs.is_empty()
                    && m.reply_to.iter().any(|id| refs.contains(id))
                    && p.is_none_or(|p| {
                        !p.attempts.iter().any(|a| {
                            matches!(a.state, AttemptState::Preparing | AttemptState::Running)
                        })
                    })))
    });
    let committed = final_row.is_some();
    if !committed && !terminal {
        return;
    }
    live.finished = true;
    end_steps(&mut live.active_steps);
    if let Some(row) = final_row {
        if row.quiet_steps.is_empty() {
            row.quiet_steps.clone_from(&live.active_steps);
        }
        end_steps(&mut row.quiet_steps);
    }
    c.messages.retain_mut(|m| {
        if m.role == ConversationRole::User
            && committed
            && refs.contains(&m.id)
            && m.delivery_state == DeliveryReceiptState::Responding
        {
            m.delivery_state = DeliveryReceiptState::Replied;
        }
        if m.id.starts_with("processing:")
            && (refs.is_empty()
                || m.reply_to.is_empty()
                || m.reply_to.iter().any(|id| refs.contains(id))
                || refs
                    .iter()
                    .any(|r| m.id.strip_prefix("processing:") == Some(r.as_str())))
        {
            return false;
        }
        if m.id.starts_with("live:") && m.turn_id.as_ref() == Some(turn) {
            if committed || m.content.is_empty() {
                return false;
            }
            m.streaming = false;
            end_steps(&mut m.quiet_steps);
        }
        true
    });
}

pub(super) fn bot_binding<'a>(
    bots: &'a [crate::rpc::BotListItem],
    ws: &str,
) -> Option<&'a crate::rpc::RuntimeBinding> {
    let bot = bots.iter().find(|b| b.workspace_id == ws)?;
    bot.active_runtime_binding
        .as_ref()
        .or(bot.profile.runtime_binding.as_ref())
}
pub(super) fn brand(
    catalog: &crate::rpc::RuntimeCatalogState,
    binding: Option<&crate::rpc::RuntimeBinding>,
) -> (Option<String>, Option<String>) {
    let kind = binding
        .map(|b| b.kind.clone())
        .unwrap_or_else(|| "peer".into());
    let manifest = binding.and_then(|b| {
        b.acp_product_id.clone().or_else(|| {
            let instance = b.instance_id.as_deref()?;
            catalog
                .engines
                .iter()
                .find(|e| e.instance_id.as_deref() == Some(instance) || e.id == instance)
                .and_then(|e| e.acp_product_id.clone())
        })
    });
    (Some(kind), manifest)
}
// V1 intentionally retires non-retryable failures when a later input arrives.
// The history page can still prove a closed attempt for this exact input.
// Keep that explanation local to its row, never recreate an action or a turn.
fn historical_stop(
    row: &mut ConversationMessage,
    projection: &ProjectionSnapshot,
    committed: &std::collections::HashSet<String>,
    failures: &std::collections::HashSet<String>,
) {
    let (Some(diag), Some(id)) = (&row.protected_command_diagnostic, &row.input_id) else {
        return;
    };
    if row.role != ConversationRole::User
        || row.delivery_state != DeliveryReceiptState::Received
        || !row.cards.is_empty()
        || [committed, failures]
            .iter()
            .any(|refs| refs.contains(id) || refs.contains(&row.id))
        || projection
            .attempts
            .iter()
            .any(|a| a.input_id == *id || a.input_id == row.id)
    {
        return;
    }
    row.delivery_state = DeliveryReceiptState::NeedsRecovery;
    row.cards
        .push(ConversationCard::Failure(crate::rpc::FailureCardModel {
            stage_label: "acp_turn".into(),
            cause_code: "protected_command_denied".into(),
            diagnostic_id: diag.id.clone(),
            retryable: false,
            ..Default::default()
        }));
}

pub(super) fn present(s: &mut RuntimeSnapshot) {
    for (ws, p) in &s.projections {
        let Some(c) = s.conversations.get_mut(ws) else {
            continue;
        };
        if c.logical_conversation_id != p.logical_conversation_id
            || p.logical_conversation_id.is_empty()
        {
            continue;
        }
        reconcile_terminal(c, Some(p));
        reply_order::quote_live_retry(c, p);
        // Only presentation gets a placeholder. No invented turn ID, stream
        // revision or stop authority is persisted in the runtime snapshot.
        let mut pending = None;
        let mut settled = std::collections::HashSet::new();
        let committed: std::collections::HashSet<_> = c
            .messages
            .iter()
            .filter(|m| {
                m.role == ConversationRole::Assistant
                    && m.cards.is_empty()
                    && !m.streaming
                    && !m.id.starts_with("live:")
                    && !m.id.starts_with("processing:")
            })
            .flat_map(|m| m.reply_to.iter().cloned())
            .collect();
        let failures: std::collections::HashSet<_> = c
            .messages
            .iter()
            .filter(|m| {
                m.role == ConversationRole::Assistant
                    && m.cards
                        .iter()
                        .any(|card| matches!(card, ConversationCard::Failure(_)))
            })
            .flat_map(|m| m.reply_to.iter().cloned())
            .collect();
        for a in current_attempts(p) {
            let id = a.input_id.as_str();
            let Some(row) = c.messages.iter_mut().find(|m| {
                m.role == ConversationRole::User
                    && (m.input_id.as_deref() == Some(id) || m.id == id)
            }) else {
                if !committed.contains(id)
                    && matches!(a.state, AttemptState::Preparing | AttemptState::Running)
                {
                    pending = Some((id.to_owned(), id.to_owned()));
                } else if committed.contains(id)
                    || matches!(
                        a.state,
                        AttemptState::Failed
                            | AttemptState::Cancelled
                            | AttemptState::Answered
                            | AttemptState::EffectUnknown
                    )
                {
                    settled.insert(id.to_owned());
                }
                continue;
            };
            use DeliveryReceiptState::*;
            let replied = committed.contains(id) || committed.contains(&row.id);
            if replied
                || matches!(
                    a.state,
                    AttemptState::Failed
                        | AttemptState::Cancelled
                        | AttemptState::Answered
                        | AttemptState::EffectUnknown
                )
            {
                settled.insert(id.to_owned());
                settled.insert(row.id.clone());
            } else if matches!(a.state, AttemptState::Preparing | AttemptState::Running)
                && (!matches!(
                    row.delivery_state,
                    Replied | Stopped | Uncertain | NeedsRecovery
                ) || crate::state::is_local_submit_failure(row))
            {
                pending = Some((id.to_owned(), row.id.clone()));
            }
            if replied {
                row.cards
                    .retain(|c| !matches!(c, ConversationCard::Failure(_)));
                row.delivery_state = Replied;
                continue;
            }

            if a.state == AttemptState::Failed
                && (failures.contains(id) || failures.contains(&row.id))
            {
                row.delivery_state = NeedsRecovery;
                continue;
            }
            if !matches!(
                row.delivery_state,
                Sending
                    | Received
                    | Queued
                    | WaitingForTurn
                    | Responding
                    | NeedsRecovery
                    | Blocked
                    | Uncertain
            ) {
                continue;
            }
            row.delivery_state = match a.state {
                AttemptState::Queued => {
                    row.cards
                        .retain(|c| !matches!(c, ConversationCard::Failure(_)));
                    Queued
                }
                AttemptState::Preparing | AttemptState::Running => {
                    row.cards
                        .retain(|c| !matches!(c, ConversationCard::Failure(_)));
                    Responding
                }
                AttemptState::EffectUnknown => Uncertain,
                AttemptState::Cancelled => Stopped,
                AttemptState::Answered => {
                    row.cards
                        .retain(|c| !matches!(c, ConversationCard::Failure(_)));
                    Replied
                }
                AttemptState::Failed => {
                    row.cards
                        .retain(|c| !matches!(c, ConversationCard::Failure(_)));
                    let diag = a.failure.as_ref().map(|f| f.fields());
                    let zh = s.locale.starts_with("zh");
                    let code = match diag {
                        Some(d)
                            if permission_denial(a)
                                && row
                                    .protected_command_diagnostic
                                    .as_ref()
                                    .is_some_and(|record| record.id == d.diagnostic_id) =>
                        {
                            "protected_command_denied"
                        }
                        Some(_) if permission_denial(a) && retry_action(p, a).is_some() => {
                            "acp_command_denied"
                        }
                        Some(_) if permission_denial(a) => "acp_tool_denied",
                        Some(d)
                            if d.cause_code
                                == peer_contract::projection::CauseCode::ExecutionInterrupted
                                && confirmed_acp_stop(a) =>
                        {
                            "acp_execution_stopped"
                        }
                        Some(d)
                            if d.cause_code
                                == peer_contract::projection::CauseCode::ModelMismatch
                                && d.failure_stage
                                    == peer_contract::projection::FailureStage::ModelLoad
                                && !d.retryable
                                && !a.retryable
                                && matches!(&d.subject, peer_contract::projection::FailureSubjectV1::Attempt {attempt_id} if attempt_id == &a.attempt_id) =>
                        {
                            "model_effort_rejected"
                        }
                        Some(d) => d.cause_code.as_str(),
                        None => "UNKNOWN",
                    };
                    let message = diag
                        .map(|d| d.user_safe_message.as_str())
                        .filter(|_| code != "UNKNOWN")
                        .unwrap_or(if zh {
                            "未能生成回复，请检查模型和账号。"
                        } else {
                            "Could not reply. Check the model and account."
                        });
                    row.cards
                        .push(ConversationCard::Failure(crate::rpc::FailureCardModel {
                            friendly_message: message.into(),
                            stage_label: diag
                                .map(|d| d.failure_stage.as_str())
                                .unwrap_or_default()
                                .into(),
                            cause_code: code.into(),
                            diagnostic_id: diag
                                .map(|d| d.diagnostic_id.as_str())
                                .unwrap_or_default()
                                .into(),
                            retryable: a.retryable && retry(p, a).is_some(),
                            ..Default::default()
                        }));
                    NeedsRecovery
                }
            }
        }
        let mut ended = None;
        c.messages.retain_mut(|m| {
            historical_stop(m, p, &committed, &failures);
            if m.role == ConversationRole::User
                && m.delivery_state == DeliveryReceiptState::Responding
                && (committed.contains(&m.id)
                    || m.input_id.as_ref().is_some_and(|i| committed.contains(i)))
            {
                m.delivery_state = DeliveryReceiptState::Replied;
            }
            // ADR 176 Domain 1: retire synthetic `processing:{input}` rows permanently.
            // The single bottom processing slot is rendered directly from `ProjectedTurnState`
            // / `has_preparing_attempt` instead of injecting fake assistant messages.
            if m.id.starts_with("processing:") {
                return false;
            }
            if m.streaming
                && m.reply_to
                    .iter()
                    .any(|id| settled.contains(id) || committed.contains(id))
            {
                ended = m.turn_id.clone();
                return false;
            }
            true
        });
        if c.live_turn
            .as_ref()
            .is_some_and(|t| Some(&t.turn_id) == ended.as_ref())
        {
            c.live_turn = None;
        }
        c.has_preparing_attempt = pending.is_some();
    }
    // Also cover local submission failures, before a projection exists.
    for c in s.conversations.values_mut() {
        let covered: std::collections::HashSet<_> = c
            .messages
            .iter()
            .filter(|m| {
                m.role == ConversationRole::Assistant
                    && m.cards
                        .iter()
                        .any(|card| matches!(card, ConversationCard::Failure(_)))
            })
            .flat_map(|m| m.reply_to.iter().cloned())
            .collect();
        for row in c
            .messages
            .iter_mut()
            .filter(|m| m.role == ConversationRole::User)
        {
            let needs = row.delivery_state == DeliveryReceiptState::NeedsRecovery
                && !covered.contains(&row.id)
                && row.input_id.as_ref().is_none_or(|id| !covered.contains(id));
            let mut kept = false;
            row.cards.retain(|c| {
                !matches!(c, ConversationCard::Failure(_))
                    || (needs && !std::mem::replace(&mut kept, true))
            });
            if needs && !kept {
                row.cards
                    .push(ConversationCard::Failure(crate::rpc::FailureCardModel {
                        cause_code: "UNKNOWN".into(),
                        retryable: false,
                        ..Default::default()
                    }));
            }
        }
    }
}

mod recorded;
pub use recorded::RecordedRetry;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn effort_rejection_is_specific_to_model_load_and_never_offers_direct_retry() {
        for (stage, expected) in [
            ("model_load", "model_effort_rejected"),
            ("frozen", "MODEL_MISMATCH"),
        ] {
            let mut s = RuntimeSnapshot::default();
            let c = s.conversations.entry("ws".into()).or_default();
            c.logical_conversation_id = "logical".into();
            c.messages = vec![ConversationMessage {
                id: "input".into(),
                role: ConversationRole::User,
                delivery_state: DeliveryReceiptState::Responding,
                ..Default::default()
            }]
            .into();
            s.projections.insert("ws".into(), serde_json::from_value(json!({
                "schemaVersion":1,"generation":1,"snapshotSeq":1,"logicalConversationId":"logical",
                "segmentNo":1,"sourceWatermarks":{},"items":[],"attempts":[{
                    "inputId":"input","attemptId":"a","state":"failed","version":2,
                    "retryable":false,"actionIds":[],
                    "failure":{"subject":{"kind":"attempt","attemptId":"a"},
                    "causeCode":"MODEL_MISMATCH","failureStage":stage,
                    "helperLookupSource":"none","helperExists":null,"helperExitKind":null,
                    "retryable":false,"diagnosticId":"diag-7","userSafeMessage":"模型与绑定不匹配"}
                }],"rail":[],"actions":[],"tombstones":[],"resetRequired":false
            })).unwrap());
            present(&mut s);
            let row = &s.conversations["ws"].messages[0];
            let [ConversationCard::Failure(f)] = row.cards.as_slice() else {
                panic!("failure card missing")
            };
            assert_eq!(f.cause_code, expected);
            assert!(!f.retryable);
            if stage == "model_load" {
                for zh in [true, false] {
                    let card =
                        crate::state::failure::present(&f.cause_code, &f.diagnostic_id, false, zh);
                    assert!(!card.unknown);
                    assert!(card.title.contains(if zh {
                        "思考档位"
                    } else {
                        "reasoning level"
                    }));
                    assert_eq!(
                        card.copy,
                        "causeCode=model_effort_rejected\ndiagnosticId=diag-7"
                    );
                }
            }
        }
    }

    #[test]
    fn r46_stop_needs_this_inputs_current_attempt_and_honors_committed_replies() {
        use DeliveryReceiptState::*;
        let attempt = |input: &str, id: &str, state: &str| {
            json!({
                "inputId":input,"attemptId":id,"state":state,"version":1,"retryable":false,"actionIds":[]
            })
        };
        let cancelled = attempt("r46-p-u1", "a1", "cancelled");
        let mut stale = cancelled.clone();
        stale["supersededByAttemptId"] = json!("a2");
        let successor = attempt("r46-p-u1", "a2", "running");
        for (attempts, reply, expected) in [
            (vec![], None, Received),
            (vec![attempt("r46-p-u2", "a1", "cancelled")], None, Received),
            (vec![cancelled.clone()], None, Stopped),
            (vec![cancelled.clone()], Some("r46-p-u2"), Stopped),
            (vec![cancelled.clone()], Some("r46-p-u1"), Replied),
            (
                vec![attempt("r46-p-u1", "a1", "effect_unknown")],
                None,
                Uncertain,
            ),
            (vec![stale.clone(), successor.clone()], None, Responding),
            (vec![successor, stale], None, Responding),
        ] {
            let mut s = RuntimeSnapshot::default();
            let thread = s.conversations.entry("ws".into()).or_default();
            thread.logical_conversation_id = "logical".into();
            thread.messages = vec![
                ConversationMessage {
                    id: "user-row".into(),
                    input_id: Some("r46-p-u1".into()),
                    role: ConversationRole::User,
                    delivery_state: Received,
                    ..Default::default()
                },
                ConversationMessage {
                    id: "r46-p-a1".into(),
                    role: ConversationRole::Assistant,
                    content: "已停止当前回合".into(),
                    reply_to: reply.into_iter().map(str::to_owned).collect(),
                    ..Default::default()
                },
            ]
            .into();
            s.projections.insert("ws".into(), serde_json::from_value(json!({
                "schemaVersion":1,"generation":1,"snapshotSeq":1,"logicalConversationId":"logical",
                "segmentNo":1,"sourceWatermarks":{},"items":[],"attempts":attempts,
                "rail":[],"actions":[],"tombstones":[],"resetRequired":false
            })).unwrap());
            present(&mut s);
            assert_eq!(
                s.conversations["ws"].messages[0].delivery_state, expected,
                "{attempts:?}"
            );
        }
    }

    #[test]
    fn historical_receipt_uses_only_matching_unsuperseded_attempt() {
        let mut s = RuntimeSnapshot::default();
        let ws = "one";
        let p: ProjectionSnapshot = serde_json::from_value(json!({"schemaVersion":1,"generation":1,"snapshotSeq":1,"logicalConversationId":"c","segmentNo":1,"sourceWatermarks":{},"items":[],"attempts":[
            {"inputId":"a","attemptId":"a1","state":"failed","supersededByAttemptId":"a2","version":1,"retryable":false,"actionIds":[]},
            {"inputId":"a","attemptId":"a2","state":"running","version":1,"retryable":false,"actionIds":[]},
            {"inputId":"b","attemptId":"b1","state":"effect_unknown","version":1,"retryable":false,"actionIds":[]},
            {"inputId":"d","attemptId":"d1","state":"failed","version":2,"actionIds":["r"],"retryable":true,"failure":{"subject":{"kind":"attempt","attemptId":"d1"},"failureStage":"oauth","causeCode":"CREDENTIAL_MISSING","helperLookupSource":"none","helperExists":null,"helperExitKind":null,"retryable":true,"diagnosticId":"diag-1","userSafeMessage":"缺少凭据"}}],
            "rail":[],"actions":[{"subject":{"attemptId":"d1"},"version":2,"actionId":"r","kind":"retry_attempt","enabled":true,"display":{"zh":"","en":""},"target":"","priority":0}],"tombstones":[],"resetRequired":false})).unwrap();
        s.projections.insert(ws.into(), p);
        let c = s.conversations.entry(ws.into()).or_default();
        c.logical_conversation_id = "c".into();
        c.messages = ["a", "b", "d"]
            .map(|i| ConversationMessage {
                role: ConversationRole::User,
                input_id: Some(i.into()),
                delivery_state: DeliveryReceiptState::Received,
                ..Default::default()
            })
            .into();
        present(&mut s);
        let rows = &s.conversations[ws].messages;
        assert_eq!(rows[0].delivery_state, DeliveryReceiptState::Responding);
        assert_eq!(rows[1].delivery_state, DeliveryReceiptState::Uncertain);
        assert!(
            matches!(rows[2].cards.as_slice(),[ConversationCard::Failure(f)] if f.retryable && f.friendly_message=="缺少凭据")
        );
    }
}

#[test]
fn processing_uses_the_reported_engine_across_partial_frames() {
    use crate::ui::icons::{PEER_EXECUTOR_SVG, resolve_runtime_brand_id, runtime_brand_svg};
    use serde_json::{Value, json};
    for (kind, manifest, expected) in [
        ("peer", None, "peer"),
        ("acp", Some("antigravity_acp"), "antigravity-acp"),
        ("codex", None, "codex-acp"),
        ("claude_code", None, "claude-acp"),
    ] {
        let mut s = RuntimeSnapshot::default();
        let c = s.conversations.entry("w".to_owned()).or_default();
        c.active_runtime = Some(crate::rpc::RuntimeBinding {
            kind: "pi".into(),
            ..Default::default()
        });
        let activity = |rev, runtime| {
            BotActivityNotification::from_params(&json!({"workspaceId":"w","status":"active","activity":{"turnId":"t","conversationId":"","phase":"thinking","revision":rev,"replyText":"","replyTo":[],"runtime":runtime}})).unwrap()
        };
        merge_bot_activity(
            &mut s,
            activity(1, json!({"kind":kind,"acpProductId":manifest})),
        );
        merge_bot_activity(&mut s, activity(2, Value::Null));
        let row = &s.conversations["w"].messages[0];
        let engine = row.runtime_kind.as_deref().unwrap();
        let brand = resolve_runtime_brand_id(row.runtime_manifest_id.as_deref().or(Some(engine)))
            .unwrap_or(engine);
        assert_eq!(brand, expected);
        let svg = runtime_brand_svg(brand).unwrap();
        assert_eq!(svg == PEER_EXECUTOR_SVG, expected == "peer");
    }
}
