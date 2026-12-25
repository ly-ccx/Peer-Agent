//! Render only the attempt for this input in this logical conversation. The
//! timeline owns terminal cards. A projected action is scoped and versioned.
use super::*;

use peer_contract::projection::{
    ActionSubject, AttemptState, NeedsYouActionProjection, TurnAttemptProjection,
};

fn retry<'a>(
    p: &'a ProjectionSnapshot,
    attempt: &TurnAttemptProjection,
) -> Option<&'a NeedsYouActionProjection> {
    p.actions.iter().find(|a| {
        a.kind == "retry_attempt"
            && !a.action_id.is_empty()
            && a.enabled
            && matches!(&a.subject, ActionSubject::Attempt { attempt_id } if attempt_id == &attempt.attempt_id)
            && a.version == attempt.version
            && attempt.action_ids.contains(&a.action_id)
    })
}

pub(super) fn end_steps(steps: &mut [crate::rpc::QuietStepItem]) {
    for step in steps {
        if step.status == crate::rpc::QuietStepStatus::Running {
            // The turn is over. A missing result remains unknown.
            step.status = crate::rpc::QuietStepStatus::Idle;
        }
    }
}

pub(in crate::state) fn dedup_processing_rows(rows: &mut History<ConversationMessage>) {
    let is_preparing = |m: &ConversationMessage| {
        m.role == ConversationRole::Assistant
            && m.streaming
            && m.content.trim().is_empty()
            && m.cards.is_empty()
    };
    let has_live_text = rows.iter().any(|m| {
        m.role == ConversationRole::Assistant && m.streaming && !m.content.trim().is_empty()
    });
    let mut preparing_indices = Vec::new();
    for (idx, row) in rows.iter().enumerate() {
        if is_preparing(row) {
            preparing_indices.push(idx);
        }
    }
    if preparing_indices.is_empty() || (preparing_indices.len() == 1 && !has_live_text) {
        return;
    }
    let keeper = if has_live_text {
        None
    } else {
        preparing_indices.iter().copied().max_by_key(|&idx| {
            let m = &rows[idx];
            let not_placeholder = usize::from(!m.id.starts_with("processing:"));
            (not_placeholder, m.quiet_steps.len(), idx)
        })
    };
    let mut idx = 0usize;
    rows.retain_mut(|m| {
        let cur = idx;
        idx += 1;
        if !is_preparing(m) || keeper == Some(cur) {
            return true;
        }
        if m.id.starts_with("processing:") || m.quiet_steps.is_empty() {
            return false;
        }
        m.streaming = false;
        end_steps(&mut m.quiet_steps);
        true
    });
}

// replyTo may have been pruned from a paginated view. Retain the original
// input refs on the stream and prefer the Core turn/attempt identity.
pub(super) fn reconcile_terminal(c: &mut ConversationThreadState, p: Option<&ProjectionSnapshot>) {
    let Some(live) = &mut c.live_turn else {
        dedup_processing_rows(&mut c.messages);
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
        p.attempts.iter().any(|a| {
            a.superseded_by_attempt_id.is_none()
                && matches!(
                    a.state,
                    AttemptState::Answered
                        | AttemptState::Cancelled
                        | AttemptState::Failed
                        | AttemptState::EffectUnknown
                )
                && (a.attempt_id == *turn || refs.iter().any(|r| r == &a.input_id))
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
        dedup_processing_rows(&mut c.messages);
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
    dedup_processing_rows(&mut c.messages);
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
        for a in p
            .attempts
            .iter()
            .filter(|a| a.superseded_by_attempt_id.is_none())
        {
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
                    let code = diag.map(|d| d.cause_code.as_str()).unwrap_or("UNKNOWN");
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
        let has_real_live = c.messages.iter().any(|m| {
            m.role == ConversationRole::Assistant
                && m.streaming
                && !m.id.starts_with("processing:")
                && !m
                    .reply_to
                    .iter()
                    .any(|id| settled.contains(id) || committed.contains(id))
        }) || c.live_turn.as_ref().is_some_and(|t| {
            !t.finished
                && !t
                    .reply_to
                    .iter()
                    .any(|id| settled.contains(id) || committed.contains(id))
        });
        c.messages.retain_mut(|m| {
            if m.role == ConversationRole::User
                && m.delivery_state == DeliveryReceiptState::Responding
                && (committed.contains(&m.id)
                    || m.input_id.as_ref().is_some_and(|i| committed.contains(i)))
            {
                m.delivery_state = DeliveryReceiptState::Replied;
            }
            if m.id.starts_with("processing:") {
                if has_real_live {
                    return false;
                }
                let matches_pending = pending
                    .as_ref()
                    .is_some_and(|(inp, _)| m.id.strip_prefix("processing:") == Some(inp.as_str()));
                if !matches_pending {
                    return false;
                }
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
        if let Some((input, row)) = pending
            && !c.messages.iter().any(|m| m.streaming)
            && !c.live_turn.as_ref().is_some_and(|t| !t.finished)
        {
            let (runtime_kind, runtime_manifest_id) = brand(
                &s.runtime_catalog,
                c.active_runtime
                    .as_ref()
                    .or_else(|| bot_binding(&s.bots, ws)),
            );
            c.messages.push(crate::rpc::ConversationMessage {
                runtime_kind,
                runtime_manifest_id,
                id: format!("processing:{input}"),
                role: ConversationRole::Assistant,
                streaming: true,
                reply_to: vec![row],
                ..Default::default()
            });
        }
        dedup_processing_rows(&mut c.messages);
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

pub(super) async fn retry_input(
    rpc: &PeerRpcClient,
    s: &RuntimeSnapshot,
    ws: &str,
    id: &str,
) -> bool {
    let Some(bot) = s.bots.iter().find(|b| b.workspace_id == ws) else {
        return false;
    };
    let Some(p) = s
        .projections
        .get(ws)
        .filter(|p| p.logical_conversation_id == bot.logical_conversation_id)
    else {
        return false;
    };
    let Some(a) = p.attempts.iter().find(|a| {
        a.input_id == id
            && a.state == AttemptState::Failed
            && a.retryable
            && a.superseded_by_attempt_id.is_none()
    }) else {
        return false;
    };
    let Some(action) = retry(p, a) else {
        return false;
    };
    let req = peer_contract::responses::ProjectionActionParams {
        workspace_id: ws.to_owned(),
        bot_id: bot.effective_bot_id().to_owned(),
        logical_conversation_id: p.logical_conversation_id.clone(),
        action_id: action.action_id.clone(),
        operation_id: format!("retry-{}-{}", a.attempt_id, a.version),
        expected_version: action.version,
        attempt_id: None,
        confirmed: None,
        retry_input: None,
        answers: None,
    };
    rpc.call::<peer_contract::registry::ProjectBotRetryAttempt>(&req)
        .await
        .is_ok_and(|v| v.status.as_deref() == Some("committed"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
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
