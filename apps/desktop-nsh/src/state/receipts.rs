//! Render only the attempt for this input in this logical conversation. The
//! timeline owns terminal cards. A projected action is scoped and versioned.
use super::*;
use serde_json::{Value, json};

fn retry<'a>(p: &'a ProjectionSnapshot, attempt: &Value) -> Option<&'a Value> {
    p.actions.iter().find(|a| {
        a["kind"] == "retry_attempt"
            && a["version"].as_u64().is_some()
            && a["actionId"].as_str().is_some_and(|s| !s.is_empty())
            && a["enabled"] == true
            && a["subject"]["attemptId"] == attempt["attemptId"]
            && a["version"] == attempt["version"]
            && attempt["actionIds"]
                .as_array()
                .is_some_and(|ids| ids.contains(&a["actionId"]))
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

// replyTo may have been pruned from a paginated view. Retain the original
// input refs on the stream and prefer the Core turn/attempt identity.
pub(super) fn reconcile_terminal(c: &mut ConversationThreadState, p: Option<&ProjectionSnapshot>) {
    let Some(live) = &mut c.live_turn else { return };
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
            a["supersededByAttemptId"].is_null()
                && matches!(
                    a["state"].as_str(),
                    Some("answered" | "completed" | "cancelled" | "failed" | "effect_unknown")
                )
                && (a["turnId"] == *turn
                    || a["attemptId"] == *turn
                    || a["inputId"]
                        .as_str()
                        .is_some_and(|id| refs.iter().any(|r| r == id)))
        })
    });
    let final_row = c.messages.iter_mut().find(|m| {
        m.role == ConversationRole::Assistant
            && !m.streaming
            && !m.id.starts_with("live:")
            && (m.turn_id.as_ref() == Some(turn)
                || (!refs.is_empty()
                    && m.reply_to.iter().any(|id| refs.contains(id))
                    && p.is_none_or(|p| {
                        !p.attempts
                            .iter()
                            .any(|a| matches!(a["state"].as_str(), Some("preparing" | "running")))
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
            .filter(|a| a["supersededByAttemptId"].is_null())
        {
            let Some(id) = a["inputId"].as_str() else {
                continue;
            };
            let Some(row) = c.messages.iter_mut().find(|m| {
                m.role == ConversationRole::User
                    && (m.input_id.as_deref() == Some(id) || m.id == id)
            }) else {
                if !committed.contains(id)
                    && matches!(a["state"].as_str(), Some("preparing" | "running"))
                {
                    pending = Some((id.to_owned(), id.to_owned(), a));
                } else if committed.contains(id)
                    || matches!(
                        a["state"].as_str(),
                        Some("failed" | "cancelled" | "answered" | "completed" | "effect_unknown")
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
                    a["state"].as_str(),
                    Some("failed" | "cancelled" | "answered" | "completed" | "effect_unknown")
                )
            {
                settled.insert(id.to_owned());
                settled.insert(row.id.clone());
            } else if matches!(a["state"].as_str(), Some("preparing" | "running"))
                && !matches!(
                    row.delivery_state,
                    Replied | Stopped | Uncertain | NeedsRecovery
                )
            {
                pending = Some((id.to_owned(), row.id.clone(), a));
            }
            if replied {
                row.delivery_state = Replied;
                continue;
            }

            if a["state"] == "failed" && (failures.contains(id) || failures.contains(&row.id)) {
                row.delivery_state = NeedsRecovery;
                continue;
            }
            if !matches!(
                row.delivery_state,
                Sending | Received | Queued | WaitingForTurn | Responding | NeedsRecovery | Blocked
            ) {
                continue;
            }
            row.delivery_state = match a["state"].as_str() {
                Some("queued") => Queued,
                Some("preparing" | "running") => Responding,
                Some("effect_unknown" | "unknown_effect") => Uncertain,
                Some("cancelled") => Stopped,
                Some("answered" | "completed") => Replied,
                Some("failed" | "needs_recovery" | "paused" | "parked" | "suspended") => {
                    row.cards
                        .retain(|c| !matches!(c, ConversationCard::Failure(_)));
                    let diag = &a["failure"];
                    let zh = s.locale.starts_with("zh");
                    let code = diag["causeCode"].as_str().unwrap_or("UNKNOWN");
                    let message = diag["userSafeMessage"]
                        .as_str()
                        .filter(|_| code != "UNKNOWN")
                        .unwrap_or(if zh {
                            "未能生成回复，请检查模型和账号。"
                        } else {
                            "Could not reply. Check the model and account."
                        });
                    row.cards
                        .push(ConversationCard::Failure(crate::rpc::FailureCardModel {
                            friendly_message: message.into(),
                            stage_label: if matches!(
                                a["state"].as_str(),
                                Some("paused" | "suspended" | "parked")
                            ) {
                                "paused"
                            } else {
                                diag["failureStage"].as_str().unwrap_or_default()
                            }
                            .into(),
                            cause_code: code.into(),
                            diagnostic_id: diag["diagnosticId"].as_str().unwrap_or_default().into(),
                            retryable: a["state"] == "failed"
                                && a["retryable"] == true
                                && retry(p, a).is_some(),
                            ..Default::default()
                        }));
                    NeedsRecovery
                }
                _ => continue,
            }
        }
        let mut ended = None;
        c.messages.retain_mut(|m| {
            if m.role == ConversationRole::User
                && m.delivery_state == DeliveryReceiptState::Responding
                && (committed.contains(&m.id)
                    || m.input_id.as_ref().is_some_and(|i| committed.contains(i)))
            {
                m.delivery_state = DeliveryReceiptState::Replied;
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
        if let Some((input, row, attempt)) = pending
            && !c.messages.iter().any(|m| m.streaming)
            && !c.live_turn.as_ref().is_some_and(|t| !t.finished)
        {
            let reported = crate::rpc::conversation::reported_runtime(attempt);
            let (runtime_kind, runtime_manifest_id) = brand(
                &s.runtime_catalog,
                reported
                    .as_ref()
                    .or(c.active_runtime.as_ref())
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
        a["inputId"] == id
            && a["state"] == "failed"
            && a["retryable"] == true
            && a["supersededByAttemptId"].is_null()
    }) else {
        return false;
    };
    let Some(action) = retry(p, a) else {
        return false;
    };
    let params = json!({"workspaceId":ws,"botId":bot.effective_bot_id(),"logicalConversationId":p.logical_conversation_id,"actionId":action["actionId"],"operationId":format!("retry-{}-{}",a["attemptId"].as_str().unwrap_or_default(),a["version"]),"expectedVersion":action["version"]});
    rpc.inner()
        .request("project.bot.retryAttempt", params)
        .await
        .is_ok_and(|v| v["status"] == "committed")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn historical_receipt_uses_only_matching_unsuperseded_attempt() {
        let mut s = RuntimeSnapshot::default();
        let ws = "one";
        let p:ProjectionSnapshot=serde_json::from_value(json!({"logicalConversationId":"c","attempts":[
            {"inputId":"a","attemptId":"a1","state":"failed","supersededByAttemptId":"a2"},
            {"inputId":"a","attemptId":"a2","state":"running"},
            {"inputId":"b","attemptId":"b1","state":"effect_unknown"},
            {"inputId":"d","attemptId":"d1","state":"failed","version":2,"actionIds":["r"],"retryable":true,"failure":{"causeCode":"CREDENTIAL_MISSING","userSafeMessage":"缺少凭据"}}],
            "actions":[{"subject":{"attemptId":"d1"},"version":2,"actionId":"r","kind":"retry_attempt","enabled":true}]})).unwrap();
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
            BotActivityNotification::from_params(&json!({"workspaceId":"w","turnId":"t","phase":"thinking","revision":rev,"runtime":runtime})).unwrap()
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
