use super::*;
use crate::rpc::matter::DecisionSubmission as Phase;
pub(crate) mod index;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(crate) const LEGACY_ANSWER_METHOD: &str = "project.matter.answer_decision";

fn operation(data: &Value) -> String {
    format!("answer-{:x}", Sha256::digest(data.to_string()))
}

pub(crate) fn request(
    s: &mut RuntimeSnapshot,
    req: &AnswerDecisionRequest,
) -> Option<(&'static str, Value)> {
    let ws = &req.workspace_id;
    let detail = s.matter_details.get_mut(&req.matter_id)?;
    {
        let bot = s.bots.iter().find(|b| b.workspace_id == *ws)?;
        if req.binding != index::identity(ws, bot, detail, &detail.decision_source) {
            return None;
        }
    }
    if detail.workspace_id != *ws {
        return None;
    }
    let current = detail.open_gate.as_ref()?;
    if current.gate_id != req.gate_id
        || current.binding != req.binding
        || current.status != DecisionGateStatus::Open
        || matches!(
            detail.submission,
            Phase::Submitting(_) | Phase::UnknownPending(_) | Phase::Settled
        )
        || detail.cancel_settling
        || detail.is_terminal()
        || detail
            .decision_source
            .linked_coordination_request_id
            .is_some()
    {
        return None;
    }
    let mut source = detail.decision_source.clone();
    let gate = if current.question_id == req.question_id {
        current.clone()
    } else {
        if source.gate_id.as_deref() != Some(req.gate_id.as_str()) {
            return None;
        }
        let question = source
            .questions
            .as_deref()?
            .iter()
            .find(|q| q.question_id.as_deref() == Some(req.question_id.as_str()))?
            .clone();
        source.questions = Some(vec![question]);
        crate::rpc::matter::decode_gate(&source, &req.matter_id)?
    };
    let answer = match (&req.option_id, &req.text) {
        (Some(id), None) if gate.options.iter().any(|o| o.id == *id) => {
            peer_contract::responses::GateAnswer {
                question_id: None,
                option_id: Some(id.clone()),
                text: None,
            }
        }
        (None, Some(text)) if gate.allow_free_text && !text.trim().is_empty() => {
            peer_contract::responses::GateAnswer {
                question_id: None,
                option_id: None,
                text: Some(text.trim().to_owned()),
            }
        }
        _ => return None,
    };
    let source = &detail.decision_source;
    if source.request_id.as_deref() == Some(req.gate_id.as_str()) && source.gate_id.is_none() {
        detail
            .decision_answers
            .insert(req.question_id.clone(), answer.clone());
        let mut answer_json = serde_json::to_value(&answer).unwrap_or_default();
        answer_json["requestId"] = json!(req.gate_id);
        answer_json["decisionRevision"] = json!(source.revision.unwrap_or(1));
        let mut data = json!({"workspaceId":ws,"matterId":req.matter_id,"answer":answer_json});
        // Core explicitly rejects operationId when using the inputId contract.
        data["inputId"] = json!(operation(&data));
        return Some((LEGACY_ANSWER_METHOD, data));
    }
    if source.gate_id.as_deref() != Some(req.gate_id.as_str()) {
        return None;
    }
    let bot = s.bots.iter().find(|b| b.workspace_id == *ws)?;
    let projection = s
        .projections
        .get(ws)
        .filter(|p| p.logical_conversation_id == bot.effective_conversation_id())?;
    let action = projection.actions.iter().find(|a| {
        a.kind == "decision_gate"
            && matches!(&a.subject, peer_contract::projection::ActionSubject::Gate { gate_id } if gate_id == &req.gate_id)
    })?;
    if !action.offered()
        || source.version != Some(action.version)
        || !projection.items.iter().any(|item| {
            item.matter_id == req.matter_id && item.action_ids.contains(&action.action_id)
        })
    {
        return None;
    }
    let questions = source.questions.as_deref()?;
    let mut staged = answer;
    staged.question_id = Some(req.question_id.clone());
    detail
        .decision_answers
        .insert(req.question_id.clone(), staged);
    if let Some(next) = questions.iter().find(|q| {
        q.question_id
            .as_deref()
            .is_some_and(|id| !detail.decision_answers.contains_key(id))
    }) {
        detail.submission = Phase::Staged;
        let mut next_gate = source.clone();
        next_gate.questions = Some(vec![next.clone()]);
        detail.open_gate = crate::rpc::matter::decode_gate(&next_gate, &req.matter_id);
        if let Some(g) = &mut detail.open_gate {
            g.binding.clone_from(&req.binding);
        }
        return None;
    }
    let answers = questions
        .iter()
        .map(|q| {
            detail
                .decision_answers
                .get(q.question_id.as_deref()?)
                .cloned()
        })
        .collect::<Option<Vec<_>>>()?;
    let mut data = json!({"workspaceId":ws,"botId":bot.effective_bot_id(),"logicalConversationId":projection.logical_conversation_id,"actionId":action.action_id,"expectedVersion":action.version,"answers":answers});
    data["operationId"] = json!(operation(&data));
    Some(("project.bot.answerDecisionGate", data))
}

pub(crate) fn committed(s: &mut RuntimeSnapshot, req: &AnswerDecisionRequest) {
    let ws = &req.workspace_id;
    if let Some(d) = s.matter_details.get_mut(&req.matter_id)
        && d.open_gate
            .as_ref()
            .is_some_and(|g| g.gate_id == req.gate_id)
    {
        let mut receipt = d.open_gate.clone().unwrap();
        if receipt.binding != req.binding {
            return;
        }
        receipt.status = DecisionGateStatus::Answered;
        let answers = index::cards(d)
            .iter()
            .filter_map(|g| {
                let v = d
                    .decision_answers
                    .get(&g.question_id)
                    .cloned()
                    .unwrap_or_else(|| peer_contract::responses::GateAnswer {
                        question_id: None,
                        option_id: req.option_id.clone(),
                        text: req.text.clone(),
                    });
                index::label(g, &v)
            })
            .collect::<Vec<_>>();
        receipt.answered_summary = Some(answers.join(" · "));
        if receipt.created_at.trim().is_empty()
            && receipt
                .answered_time
                .as_deref()
                .is_none_or(|t| t.trim().is_empty())
        {
            receipt.created_at = chrono::Utc::now().to_rfc3339();
        }
        receipt.number = d.number;
        d.submission = Phase::Settled;
        d.decision_syncing = true;
        d.last_answered_gate = Some(receipt.clone());
        s.conversations
            .entry(ws.clone())
            .or_default()
            .settled
            .insert(req.binding.clone(), receipt);
        d.open_gate = None;
        d.decision_answers.clear();
        index::publish(s, ws);
    }
}

pub(super) async fn submit(rpc: &PeerRpcClient, b: &RuntimeBridge, req: AnswerDecisionRequest) {
    let mut prepared = None;
    b.update_snapshot(|s| {
        if !s.conversations.get(&req.workspace_id).is_some_and(|t| {
            t.decisions.iter().any(|g| {
                g.binding == req.binding
                    && g.question_id == req.question_id
                    && matches!(
                        g.status,
                        DecisionGateStatus::Open | DecisionGateStatus::Staged
                    )
            })
        }) {
            return;
        }
        prepared = request(s, &req);
        if let Some((_, payload)) = &prepared
            && let Some(d) = s.matter_details.get_mut(&req.matter_id)
        {
            d.submission = Phase::Submitting(
                payload["operationId"]
                    .as_str()
                    .or_else(|| payload["inputId"].as_str())
                    .unwrap_or_default()
                    .into(),
            );
        }
        index::publish(s, &req.workspace_id);
    });
    let Some((method, data)) = prepared else {
        b.update_snapshot(|s| {
            let advanced = s
                .matter_details
                .get(&req.matter_id)
                .and_then(|m| m.open_gate.as_ref())
                .is_some_and(|g| g.gate_id == req.gate_id && g.question_id != req.question_id);
            if !advanced {
                s.command_error = Some("待确认的问题已变化，请查看最新任务书。".into());
            }
        });
        return;
    };
    let ws = &req.workspace_id;
    b.decision_rpc_hops
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let before = b.snapshot().projections.get(ws).cloned();
    let reply = if method == "project.bot.answerDecisionGate" {
        match serde_json::from_value::<peer_contract::responses::ProjectionActionParams>(data) {
            Ok(req_p) => rpc
                .call::<peer_contract::registry::ProjectBotAnswerDecisionGate>(&req_p)
                .await
                .map(|v| serde_json::to_value(v).unwrap_or_default()),
            Err(e) => Err(peer_core_rpc::LocalCoreError::Protocol {
                message: format!("invalid answerDecisionGate: {e}"),
            }),
        }
    } else {
        match serde_json::from_value::<peer_contract::params::ProjectMatterAnswerDecisionParams>(
            data,
        ) {
            Ok(req_p) => rpc
                .call::<peer_contract::registry::ProjectMatterAnswerDecision>(&req_p)
                .await
                .map(|v| serde_json::to_value(v).unwrap_or_default()),
            Err(e) => Err(peer_core_rpc::LocalCoreError::Protocol {
                message: format!("invalid answer_decision: {e}"),
            }),
        }
    };
    if matches!(reply, Err(peer_core_rpc::LocalCoreError::Protocol { .. }))
        && method == "project.bot.answerDecisionGate"
        && let Some(page) = &before
    {
        b.invalidate_actions(ws, page);
    }
    let unknown = match &reply {
        Ok(_) => false,
        Err(peer_core_rpc::LocalCoreError::Rpc(err)) => {
            !matches!(err.code, -32602 | -32009 | -32003)
        }
        Err(_) => true,
    };
    let accepted = reply.as_ref().is_ok_and(|v| {
        if method == "project.bot.answerDecisionGate" {
            v["status"] == "committed"
        } else {
            v["ok"] == true
        }
    });
    let mut single_hop_applied = false;
    if accepted {
        let receipt_payload = reply.as_ref().ok();
        b.update_snapshot(|s| {
            committed(s, &req);
            if method == "project.bot.answerDecisionGate"
                && let Some(v) = receipt_payload
                && let Some(seq) = v["projectionSeq"].as_u64()
                && let Some(prior) = &before
                && s.projections.get(ws).is_some_and(|current| {
                    current.logical_conversation_id == prior.logical_conversation_id
                        && current.generation == prior.generation
                        && seq > current.snapshot_seq
                })
                && v["actions"].is_array()
            {
                single_hop_applied = true;
                if let Some(proj) = s.projections.get_mut(ws) {
                    proj.wire.snapshot_seq = proj.wire.snapshot_seq.max(seq);
                    if let Ok(updated_actions) = serde_json::from_value::<
                        Vec<peer_contract::projection::NeedsYouActionProjection>,
                    >(v["actions"].clone())
                    {
                        proj.wire.actions = updated_actions;
                    }
                    if let Ok(updated_item) =
                        serde_json::from_value::<MatterProjectionItem>(v["matterSummary"].clone())
                        && !updated_item.matter_id.is_empty()
                    {
                        if let Some(existing) = proj
                            .items
                            .iter_mut()
                            .find(|it| it.matter_id == updated_item.matter_id)
                        {
                            *existing = updated_item;
                        } else {
                            proj.items.insert(0, updated_item);
                        }
                    }
                }
                if let Some(d) = s.matter_details.get_mut(&req.matter_id) {
                    d.decision_syncing = false;
                    if let Some(ver) = v["gate"]["version"].as_u64() {
                        d.decision_source.version = Some(ver);
                        d.decision_source.status = Some("answered".into());
                    }
                }
                index::publish(s, ws);
            }
        });
    } else {
        b.update_snapshot(|s| {
            if let Some(d) = s.matter_details.get_mut(&req.matter_id)
                && d.open_gate
                    .as_ref()
                    .is_some_and(|g| g.binding == req.binding)
            {
                if let Phase::Submitting(id) = &d.submission {
                    d.submission = if unknown {
                        Phase::UnknownPending(id.clone())
                    } else {
                        Phase::Rejected
                    };
                }
                index::publish(s, ws);
            }
            s.command_error = Some(
                if unknown {
                    if s.locale.starts_with("zh") {
                        "正在核对刚才的选择是否已生效，暂时不用重复点击。"
                    } else {
                        "Checking whether your last choice took effect. No need to submit again."
                    }
                } else if s.locale.starts_with("zh") {
                    "这次决定没提交成功，你的选择已保留，核对后可重试。"
                } else {
                    "Your choice wasn't submitted. It's still kept here—review and retry."
                }
                .into(),
            )
        });
    }
    // Single-hop fast path (ADR 171 §2): when the commit receipt already carries
    // `projectionSeq` + updated entity delta, skip the serial follow-up RPC waterfall!
    if single_hop_applied {
        return;
    }
    // Legacy fallback when the server response omits `projectionSeq` or submission failed.
    b.decision_rpc_hops
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    hydrate_single_projection_inner(rpc, b, ws, false).await;
    if b.snapshot()
        .matter_details
        .get(&req.matter_id)
        .is_some_and(|d| d.decision_only)
    {
        b.decision_rpc_hops
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        index::reconcile(rpc, b, ws, Some(&req.matter_id)).await;
    } else {
        b.decision_rpc_hops
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        hydrate_matter_detail(rpc, b, ws, &req.matter_id, HydrationOrigin::BackgroundSync).await;
    }
    b.decision_rpc_hops
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    hydrate_conversation_window(rpc, b, ws, None).await;
}

#[test]
fn decision_channels_keep_question_order_and_stable_retry_identity() {
    let mut s = RuntimeSnapshot::default();
    apply_wave3_verification_fixture(&mut s);
    let mid = "matter-w3-593";
    let ws = s.matter_details[mid].workspace_id.clone();
    let bot = s.bots.iter().find(|b| b.workspace_id == ws).unwrap();
    let proj = s.projections.get_mut(&ws).unwrap();
    proj.wire.logical_conversation_id = bot.effective_conversation_id().to_owned();
    proj.wire.actions = vec![serde_json::from_value(json!({"kind":"decision_gate","subject":{"gateId":"g"},"actionId":"act","version":9,"display":{"zh":"","en":""},"target":"","enabled":true,"priority":0})).unwrap()];
    proj.items.push(MatterProjectionItem {
        matter_id: mid.into(),
        action_ids: vec!["act".into()],
        ..Default::default()
    });
    let d = s.matter_details.get_mut(mid).unwrap();
    d.decision_source = serde_json::from_value(json!({"gateId":"g","version":9,"status":"open","questions":[{"questionId":"a","prompt":"first","options":[{"id":"o"}]},{"questionId":"b","prompt":"next","options":[{"id":"o"}]}]})).unwrap();
    d.open_gate = crate::rpc::matter::decode_gate(&d.decision_source, mid);
    let binding = index::identity(&ws, bot, d, &d.decision_source);
    d.open_gate.as_mut().unwrap().binding.clone_from(&binding);
    let mut req = AnswerDecisionRequest {
        binding,
        workspace_id: ws,
        matter_id: mid.into(),
        gate_id: "g".into(),
        question_id: "a".into(),
        option_id: Some("o".into()),
        text: None,
    };
    assert!(request(&mut s, &req).is_none());
    req.question_id = "b".into();
    let (method, data) = request(&mut s, &req).unwrap();
    assert_eq!(method, "project.bot.answerDecisionGate");
    assert_eq!(data["expectedVersion"], 9);
    assert_eq!(
        data["answers"],
        json!([{"questionId":"a","optionId":"o"},{"questionId":"b","optionId":"o"}])
    );
    assert_eq!(request(&mut s, &req).unwrap().1, data);
    let d = s.matter_details.get_mut(mid).unwrap();
    d.decision_source = serde_json::from_value(
        json!({"requestId":"r","revision":3,"question":"which","options":[{"id":"o"}]}),
    )
    .unwrap();
    d.open_gate = crate::rpc::matter::decode_gate(&d.decision_source, mid);
    let binding = index::identity(
        &req.workspace_id,
        s.bots
            .iter()
            .find(|b| b.workspace_id == req.workspace_id)
            .unwrap(),
        d,
        &d.decision_source,
    );
    d.open_gate.as_mut().unwrap().binding.clone_from(&binding);
    assert!(request(&mut s, &req).is_none());
    req.binding = binding;
    req.gate_id = "r".into();
    req.question_id = "q-1".into();
    let (method, data) = request(&mut s, &req).unwrap();
    assert_eq!(method, "project.matter.answer_decision");
    assert_eq!(
        data["answer"],
        json!({"requestId":"r","decisionRevision":3,"optionId":"o"})
    );
    assert!(data["inputId"].is_string() && data.get("operationId").is_none());
}

pub(super) fn finalization(
    s: &RuntimeSnapshot,
    ws: &str,
    mid: &str,
    operation: &str,
) -> Option<Value> {
    let bot = s.bots.iter().find(|b| b.workspace_id == ws)?;
    let p = s
        .projections
        .get(ws)
        .filter(|p| p.logical_conversation_id == bot.effective_conversation_id())?;
    let result = p
        .items
        .iter()
        .find(|m| m.matter_id == mid)?
        .result_id
        .as_deref()?;
    let a = p.actions.iter().find(|a| {
        a.kind == "retry_finalization"
            && a.offered()
            && matches!(&a.subject, peer_contract::projection::ActionSubject::Result { result_id } if result_id == result)
    })?;
    Some(
        json!({"workspaceId":ws,"botId":bot.effective_bot_id(),"logicalConversationId":p.logical_conversation_id,"operationId":operation,"actionId":a.action_id,"expectedVersion":a.version}),
    )
}

#[test]
fn reopen_finalization_binds_projection_result_action_and_version() {
    let mut s = RuntimeSnapshot::default();
    s.bots.push(crate::rpc::BotListItem {
        workspace_id: "w".into(),
        bot_id: "b".into(),
        logical_conversation_id: "c".into(),
        ..Default::default()
    });
    s.projections.insert("w".into(),serde_json::from_value(json!({"schemaVersion":1,"generation":1,"snapshotSeq":1,"logicalConversationId":"c","segmentNo":1,"sourceWatermarks":{},"items":[{"matterId":"m","number":1,"briefRevision":1,"resultId":"r","version":1,"executionOutcome":null,"verification":{"status":"pending","deliveryValidity":"missing","l1":"pending","l2":null,"reasonCodes":[]},"finalization":{"status":"pending"},"timeline":{"status":"none"},"resourceAvailability":"available","actionIds":["a"],"semanticCode":"ok","display":{"zh":"","en":""},"presentation":{"phase":"failed","tone":"danger","badgeLabel":{"zh":"","en":""},"attentionFlags":[],"actions":[]}}],"attempts":[],"rail":[],"actions":[{"enabled":true,"kind":"retry_finalization","subject":{"resultId":"r"},"version":8,"actionId":"a","display":{"zh":"","en":""},"target":"","priority":0}],"tombstones":[],"resetRequired":false})).unwrap());
    assert_eq!(
        finalization(&s, "w", "m", "op").unwrap(),
        json!({"workspaceId":"w","botId":"b","logicalConversationId":"c","operationId":"op","actionId":"a","expectedVersion":8})
    );
    s.projections.get_mut("w").unwrap().wire.actions[0].subject =
        peer_contract::projection::ActionSubject::Result {
            result_id: "another".into(),
        };
    assert!(finalization(&s, "w", "m", "op").is_none());
}

#[cfg(test)]
mod tests;
