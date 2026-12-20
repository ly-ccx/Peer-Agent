//! Replayable ADR 143 transitions in the canonical CoordinationStore.
use peer_protocol::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Binding {
    pub workspace_id: String,
    pub parent_conversation_id: String,
    pub session_id: String,
    pub follow_up_epoch: u64,
    pub execution_epoch: String,
    pub goal_revision: u64,
    pub plan_id: String,
    pub worker_conversation_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_conversation_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matter_id: Option<String>,
}

impl Binding {
    pub fn target_conversation(&self) -> Option<&str> {
        match (
            self.matter_id.as_deref(),
            self.target_conversation_id.as_deref(),
        ) {
            (None, None) => Some(&self.parent_conversation_id),
            (Some(_), Some(target)) if target != self.parent_conversation_id => Some(target),
            _ => None,
        }
    }

    fn epoch(&self) -> String {
        digest(&json!([self.session_id, self.follow_up_epoch]))
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum DispatchSource {
    Notice(String),
    Request(String),
}

impl DispatchSource {
    pub fn identity(&self) -> (&str, &str, &str) {
        match self {
            Self::Notice(id) => ("agentMessages", "noticeId", id),
            Self::Request(id) => ("agentRequests", "requestId", id),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeGate {
    pub gate_id: String,
    pub gate_kind: NativeGateKind,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeGateKind {
    Approval,
    WaitingUser,
    UnknownOutcome,
    BudgetExhausted,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum Command {
    Notice {
        call_id: String,
        payload: ParentNoticePayload,
    },
    Question {
        call_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        legacy_request_id: Option<String>,
        payload: ParentQuestionPayload,
        checkpoint_ref: String,
        max_rounds: u64,
        answer_observed_without_progress: bool,
    },
    Escalate {
        input: EscalateWorkerQuestion,
    },
    LinkNativeGate {
        input: EscalateWorkerQuestion,
        gate: NativeGate,
    },
    UserDecision {
        input: SubmitCoordinationDecision,
    },
    Answer {
        request_id: String,
        expected_revision: u64,
        receipt_id: Option<String>,
        chosen_option_id: Option<String>,
        text: String,
        attachments: Vec<Value>,
    },
    Cancel {
        request_id: String,
        expected_revision: u64,
        receipt_id: String,
    },
    RecordSteer {
        steer_seq: u64,
        message_id: String,
        text: String,
    },
    RecordDispatch {
        source: DispatchSource,
        helper_session_id: String,
        summary: String,
    },
    RecoverWake {
        request_id: String,
        expected_revision: u64,
    },
    AdmitNotice {
        group_id: String,
        seq: String,
    },
    FailWake {
        id: String,
        seq: String,
        attempts: u64,
        code: String,
    },
    Observe {
        id: String,
        observed_seq: String,
        acknowledge: bool,
    },
    Close {
        request_id: String,
        expected_revision: u64,
        reason: String,
    },
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Transaction {
    pub binding: Binding,
    pub at: String,
    pub now_ms: i64,
    pub command: Command,
}

const CONFLICT: &str = "coordination_operation_conflict";
const STALE: &str = "coordination_request_stale";
const PENDING: &str = "coordination_decision_pending";
const GUARD: &str = "coordination_loop_guard";

pub fn digest(value: &Value) -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(value).expect("value serialization"))
    )
}

fn normalized(text: &str) -> String {
    use icu_normalizer::ComposingNormalizer;
    ComposingNormalizer::new_nfc()
        .normalize(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn question_hash(payload: &ParentQuestionPayload) -> String {
    let mut options: Vec<_> = payload.options.iter().collect();
    options.sort_unstable_by_key(|option| &option.id);
    let options: Vec<_> = options
        .into_iter()
        .map(|o| {
            json!({
                "id":o.id, "label":normalized(&o.label), "summary":normalized(&o.summary),
                "recommended":o.recommended.unwrap_or(false)
            })
        })
        .collect();
    let mut refs: Vec<_> = payload
        .artifact_refs
        .iter()
        .map(|r| match r {
            CoordinationArtifactRef::WorkspacePath { path } => ("workspace_path", normalized(path)),
            CoordinationArtifactRef::Evidence { r#ref } => ("evidence", normalized(r#ref)),
        })
        .collect();
    refs.sort_unstable();
    refs.dedup();
    digest(&json!({
        "kind":payload.kind, "question":normalized(&payload.question),
        "context":payload.context.as_deref().map(normalized),
        "blockingImpact":payload.blocking_impact.as_deref().map(normalized),
        "options":options, "artifactRefs":refs,
    }))
}

fn seq(value: &Value) -> u64 {
    value.as_str().and_then(|s| s.parse().ok()).unwrap_or(0)
}

fn object_members(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_object().into_iter().flat_map(|map| map.values())
}

impl Transaction {
    pub fn event(&self) -> Value {
        json!({"kind":"worker_parent_coordination","version":PARENT_COORDINATION_VERSION,"transaction":self})
    }

    fn row(&self) -> Value {
        let mut value = json!(self.binding);
        value["createdAt"] = json!(self.at);
        value
    }

    fn append_log(
        &self,
        state: &mut Value,
        kind: CoordinationExchangeKind,
        actor_role: CoordinationActorRole,
        item_id: &str,
        mut fields: Value,
    ) -> Result<String, &'static str> {
        let coordination = &mut state["parentCoordination"];
        let seq = seq(&coordination["highWatermark"])
            .checked_add(1)
            .ok_or("coordination_sequence_exhausted")?
            .to_string();
        let item = CoordinationExchangeItem {
            seq: seq.clone(),
            item_id: item_id.to_owned(),
            kind,
            actor_role,
            occurred_at: self.at.clone(),
            session_id: self.binding.session_id.clone(),
            follow_up_epoch: self.binding.follow_up_epoch,
            matter_id: self.binding.matter_id.clone(),
            request_id: None,
            notice_id: None,
            related_item_ids: vec![],
            summary: String::new(),
            detail: None,
            options: vec![],
            artifact_refs: vec![],
            disposition: None,
            erased: None,
            erasure_generation: None,
        };
        let mut item = json!(item);
        item.as_object_mut()
            .unwrap()
            .append(fields.as_object_mut().unwrap());
        coordination["highWatermark"] = json!(seq);
        coordination["items"][&seq] = item;
        Ok(seq)
    }

    fn wake(&self, id: &str, kind: &str, seq: &str, due_ms: i64) -> Value {
        json!({
            "binding":self.binding, "id":id, "kind":kind,
            "seq":seq, "dueMs":due_ms, "at":self.at,
        })
    }

    fn id(&self, call_id: &str) -> String {
        format!(
            "coord-{}",
            digest(&json!([
                self.binding.session_id,
                self.binding.follow_up_epoch,
                call_id
            ]))
        )
    }

    fn exact_request(&self, state: &Value, id: &str, expected: u64) -> Result<Value, &'static str> {
        let row = &state["agentRequests"][id];
        if row["binding"] != json!(self.binding) {
            return Err("out_of_scope");
        }
        if row["revision"].as_u64() != Some(expected) {
            return Err(STALE);
        }
        Ok(row.clone())
    }

    fn active_request<'a>(&self, state: &'a Value) -> Option<&'a Value> {
        object_members(&state["agentRequests"]).find(|request| {
            request["sessionId"] == self.binding.session_id
                && request["followUpEpoch"] == self.binding.follow_up_epoch
                && (request["status"] == "open"
                    || request["status"] == "answered_by_user" && request["consumedAt"].is_null())
        })
    }

    fn existing_call(
        &self,
        state: &Value,
        id: &str,
        payload: &Value,
        notice: bool,
    ) -> Result<Option<Value>, &'static str> {
        let (bucket, other) = if notice {
            ("agentMessages", "agentRequests")
        } else {
            ("agentRequests", "agentMessages")
        };
        if !state[other][id].is_null() {
            return Err(CONFLICT);
        }
        let row = &state[bucket][id];
        if row.is_null() {
            return Ok(None);
        }
        if row["payload"] != *payload || row["binding"] != json!(self.binding) {
            return Err(CONFLICT);
        }
        Ok(Some(row.clone()))
    }

    pub fn apply(&self, state: &mut Value) -> Result<Value, &'static str> {
        if super::coordination_payload_sensitive(&json!(self)) {
            return Err(super::SENSITIVE);
        }
        if state["parentCoordination"]["erasedSessions"][&self.binding.session_id].is_string() {
            if matches!(self.command, Command::RecoverWake { .. }) {
                return Ok(Value::Null);
            }
            if !matches!(self.command, Command::Close { .. } | Command::Cancel { .. }) {
                return Err("coordination_payload_erased");
            }
        }
        match &self.command {
            Command::Notice { call_id, payload } => self.notice(state, call_id, payload),
            Command::Question {
                call_id,
                legacy_request_id,
                payload,
                checkpoint_ref,
                max_rounds,
                answer_observed_without_progress,
            } => self.question(
                state,
                call_id,
                legacy_request_id.as_deref(),
                payload,
                checkpoint_ref,
                *max_rounds,
                *answer_observed_without_progress,
            ),
            Command::Escalate { input } => self.escalate(state, input, None),
            Command::LinkNativeGate { input, gate } => self.escalate(state, input, Some(gate)),
            Command::UserDecision { input } => self.decision(state, input),
            Command::Answer {
                request_id,
                expected_revision,
                receipt_id,
                chosen_option_id,
                text,
                attachments,
            } => {
                let mut row = self.exact_request(state, request_id, *expected_revision)?;
                let valid = if row["status"] == "answered_by_user" {
                    receipt_id
                        .as_deref()
                        .is_some_and(|r| row["userDecisionReceipt"]["receiptId"] == r)
                        && row["consumedAt"].is_null()
                        && row["userDecisionReceipt"]["actionKind"] == "answer"
                } else {
                    if row["loopGuardTriggered"] == true {
                        return Err(GUARD);
                    }
                    row["status"] == "open" && row["responder"] == "parent" && receipt_id.is_none()
                };
                if !valid {
                    return Err(STALE);
                }
                if chosen_option_id.as_deref().is_some_and(|id| {
                    !has_option(&row, id)
                        || row["userDecisionReceipt"]["chosenOption"]["id"]
                            .as_str()
                            .is_some_and(|selected| selected != id)
                }) {
                    return Err("coordination_option_invalid");
                }
                let text = super::coordination_text(text, 8000, false)?;
                if receipt_id.is_some() {
                    row["consumedAt"] = json!(self.at);
                } else {
                    row["status"] = json!("answered_by_parent");
                }
                row["revision"] = json!(expected_revision.checked_add(1).ok_or(STALE)?);
                let answer_id = format!("{request_id}-answer");
                row["parentAnswer"] = json!({"id":answer_id, "text":text, "attachments":attachments,
                    "chosenOptionId":chosen_option_id, "createdAt":self.at});
                row["workerDisposition"] = json!("answer_pending");
                state["agentRequests"][request_id] = row.clone();
                clear_request_wakes(state, request_id);
                self.append_log(state, CoordinationExchangeKind::ParentAnswer, CoordinationActorRole::Parent,
                    &answer_id,json!({"requestId":request_id,"relatedItemIds":[request_id],"summary":text,"disposition":"queued"}))?;
                Ok(row)
            }
            Command::Cancel {
                request_id,
                expected_revision,
                receipt_id,
            } => {
                let mut row = self.exact_request(state, request_id, *expected_revision)?;
                if row["status"] != "answered_by_user"
                    || !row["consumedAt"].is_null()
                    || row["userDecisionReceipt"]["receiptId"] != *receipt_id
                    || row["userDecisionReceipt"]["actionKind"] != "cancel"
                {
                    return Err(STALE);
                }
                row["consumedAt"] = json!(self.at);
                row["revision"] = json!(expected_revision.checked_add(1).ok_or(STALE)?);
                row["workerDisposition"] = json!("cancel_pending");
                state["agentRequests"][request_id] = row.clone();
                clear_request_wakes(state, request_id);
                self.append_log(
                    state,
                    CoordinationExchangeKind::Delivery,
                    CoordinationActorRole::Host,
                    &format!("{request_id}-cancel"),
                    json!({"requestId":request_id,"relatedItemIds":[receipt_id],
                        "summary":"User cancellation accepted", "disposition":"admitted"}),
                )?;
                Ok(row)
            }
            Command::Close {
                request_id,
                expected_revision,
                reason,
            } => {
                let mut row = self.exact_request(state, request_id, *expected_revision)?;
                if row["status"] == "open" {
                    row["status"] = json!("closed");
                }
                row["revision"] = json!(expected_revision.checked_add(1).ok_or(STALE)?);
                row["closeReason"] = json!(reason);
                row["workerDisposition"] = Value::Null;
                row["decisionCard"] = Value::Null;
                state["agentRequests"][request_id] = row.clone();
                clear_request_wakes(state, request_id);
                Ok(row)
            }
            Command::RecordSteer {
                steer_seq,
                message_id,
                text,
            } => {
                let text = super::coordination_text(text, 8000, false)?;
                let item_id = format!(
                    "steer-{}",
                    digest(&json!([
                        self.binding.session_id,
                        self.binding.follow_up_epoch,
                        steer_seq
                    ]))
                );
                if let Some(existing) = object_members(&state["parentCoordination"]["items"])
                    .find(|item| item["itemId"] == item_id)
                {
                    if existing["summary"] != text
                        || existing["relatedItemIds"] != json!([message_id])
                    {
                        return Err(CONFLICT);
                    }
                    return Ok(existing.clone());
                }
                let seq = self.append_log(
                    state,
                    CoordinationExchangeKind::ParentSteer,
                    CoordinationActorRole::Parent,
                    &item_id,
                    json!({"relatedItemIds":[message_id], "summary":text, "disposition":"queued"}),
                )?;
                Ok(state["parentCoordination"]["items"][&seq].clone())
            }
            Command::RecordDispatch {
                source,
                helper_session_id,
                summary,
            } => {
                let (bucket, field, source_id) = source.identity();
                let row = &state[bucket][source_id];
                if row["binding"] != json!(self.binding) || row[field] != source_id {
                    return Err("out_of_scope");
                }
                let helper_session_id = super::coordination_text(helper_session_id, 160, true)?;
                if helper_session_id == self.binding.session_id {
                    return Err("tool_arguments_invalid");
                }
                let summary = super::coordination_text(summary, 300, true)?;
                let item_id = format!("dispatch-{}", digest(&json!([source, helper_session_id])));
                if let Some(existing) = object_members(&state["parentCoordination"]["items"])
                    .find(|item| item["itemId"] == item_id)
                {
                    return if existing["summary"] == summary {
                        Ok(existing.clone())
                    } else {
                        Err(CONFLICT)
                    };
                }
                let mut fields = json!({"relatedItemIds":[source_id,helper_session_id],"summary":summary,"disposition":"admitted"});
                fields[field] = json!(source_id);
                let seq = self.append_log(
                    state,
                    CoordinationExchangeKind::ParentDispatch,
                    CoordinationActorRole::Parent,
                    &item_id,
                    fields,
                )?;
                Ok(state["parentCoordination"]["items"][&seq].clone())
            }
            Command::RecoverWake {
                request_id,
                expected_revision,
            } => {
                let row = self.exact_request(state, request_id, *expected_revision)?;
                let (id, kind, seq) = if row["status"] == "open" && row["responder"] == "parent" {
                    (
                        request_id.as_str(),
                        "worker_question",
                        row["seq"].as_str().ok_or(STALE)?.to_owned(),
                    )
                } else if row["status"] == "answered_by_user"
                    && row["consumedAt"].is_null()
                    && row["closeReason"].is_null()
                {
                    let id = row["userDecisionReceipt"]["receiptId"]
                        .as_str()
                        .ok_or(STALE)?;
                    let seq = object_members(&state["parentCoordination"]["items"])
                        .find(|item| item["itemId"] == id)
                        .and_then(|item| item["seq"].as_str())
                        .ok_or(STALE)?
                        .to_owned();
                    (id, "user_decision_receipt", seq)
                } else {
                    return Ok(Value::Null);
                };
                let existing = &mut state["parentCoordination"]["wakes"][id];
                if existing.is_null() || existing["observedSeq"].is_string() {
                    let mut wake = self.wake(id, kind, &seq, self.now_ms);
                    wake["requestId"] = json!(request_id);
                    wake["priority"] = json!(1);
                    *existing = wake;
                }
                Ok(Value::Null)
            }
            Command::AdmitNotice { group_id, seq } => {
                let wake = &mut state["parentCoordination"]["wakes"][group_id];
                if wake["binding"] != json!(self.binding)
                    || wake["seq"] != *seq
                    || wake["dueMs"].as_i64().is_none_or(|due| due > self.now_ms)
                {
                    return Err(STALE);
                }
                if wake["admittedSeq"] != *seq {
                    wake["admittedSeq"] = json!(seq);
                    wake["admittedAtMs"] = json!(self.now_ms);
                }
                Ok(wake.clone())
            }
            Command::FailWake {
                id,
                seq,
                attempts,
                code,
            } => {
                let wake = &mut state["parentCoordination"]["wakes"][id];
                // A reply may have removed or replaced this wake during the turn.
                if wake["binding"] != json!(self.binding)
                    || wake["seq"] != *seq
                    || wake["observedSeq"] == *seq
                    || wake["attempts"].as_u64().unwrap_or(0) != *attempts
                    || wake["dueMs"].as_i64().is_none_or(|due| due > self.now_ms)
                {
                    return Ok(Value::Null);
                }
                wake["attempts"] = json!(attempts.saturating_add(1));
                wake["lastError"] = json!(code);
                wake["dueMs"] = match attempts {
                    0 => json!(self.now_ms.saturating_add(15_000)),
                    1 => json!(self.now_ms.saturating_add(60_000)),
                    _ => Value::Null,
                };
                let result = wake.clone();
                if let Some(request) = result["requestId"].as_str() {
                    state["agentRequests"][request]["coordinationWakeFailure"] = json!({
                        "code": code, "retryAtMs":result["dueMs"],
                    });
                }
                Ok(result)
            }
            Command::Observe {
                id,
                observed_seq,
                acknowledge,
            } => {
                let wake = &mut state["parentCoordination"]["wakes"][id];
                if wake["binding"] != json!(self.binding)
                    || seq(&wake["seq"]) < seq(&json!(observed_seq))
                {
                    return Err(STALE);
                }
                if seq(&wake["observedSeq"]) >= seq(&json!(observed_seq)) {
                    return Ok(Value::Null);
                }
                let kind = wake["kind"].clone();
                wake["observedSeq"] = json!(observed_seq);
                if kind == "worker_notice" && *acknowledge {
                    let notice_id =
                        state["parentCoordination"]["items"][observed_seq]["noticeId"].clone();
                    self.append_log(
                        state,
                        CoordinationExchangeKind::ParentAcknowledged,
                        CoordinationActorRole::Parent,
                        &format!("{id}-{observed_seq}-ack"),
                        json!({"noticeId":notice_id,"relatedItemIds":[notice_id],
                            "summary":"Parent acknowledged the notice","disposition":"observed"}),
                    )?;
                }
                Ok(json!({"observed":true}))
            }
        }
    }

    fn notice(
        &self,
        state: &mut Value,
        call_id: &str,
        payload: &ParentNoticePayload,
    ) -> Result<Value, &'static str> {
        let id = self.id(call_id);
        if let Some(row) = self.existing_call(state, &id, &json!(payload), true)? {
            return Ok(row["receipt"].clone());
        }
        let epoch = self.binding.epoch();
        let count = state["parentCoordination"]["epochs"][&epoch]["notices"]
            .as_u64()
            .unwrap_or(0);
        if count >= MAX_PARENT_NOTICES_PER_EPOCH as u64 {
            return Err("throttled_budget_exhausted");
        }
        let group = format!("notice-{}", digest(&json!([epoch, payload.kind])));
        let previous = &state["parentCoordination"]["wakes"][&group];
        let now = self.now_ms;
        let progress = payload.kind == ParentNoticeKind::Progress;
        let previous_observed = seq(&previous["observedSeq"]) == seq(&previous["seq"]);
        let coalesced = !previous.is_null()
            && if progress {
                !previous_observed
                    || previous["admittedAtMs"]
                        .as_i64()
                        .is_some_and(|t| now < t.saturating_add(15_000))
            } else {
                previous["windowStartMs"]
                    .as_i64()
                    .is_some_and(|t| now < t.saturating_add(5000))
            };
        let admitted =
            previous["admittedSeq"].is_string() && previous["admittedSeq"] == previous["seq"];
        let pending = coalesced && !previous_observed && !admitted;
        let due = if progress {
            previous["admittedAtMs"]
                .as_i64()
                .map_or(now, |t| now.max(t.saturating_add(15_000)))
        } else if coalesced && !pending {
            previous["windowStartMs"]
                .as_i64()
                .unwrap_or(now)
                .saturating_add(5000)
        } else {
            now
        };
        let due = if pending {
            previous["dueMs"].as_i64().unwrap_or(due)
        } else {
            due
        };
        let start = if coalesced {
            previous["windowStartMs"].as_i64().unwrap_or(now)
        } else {
            now
        };
        let merged = if coalesced {
            previous["coalescedCount"].as_u64().unwrap_or(0) + 1
        } else {
            0
        };
        let admitted_at = previous["admittedAtMs"].clone();
        let observed_seq = previous["observedSeq"].clone();
        let seq = self.append_log(state, CoordinationExchangeKind::Notice, CoordinationActorRole::Worker,
            &id, json!({"noticeId":id,"summary":payload.summary,"detail":payload.detail,"options":payload.options,
                "artifactRefs":payload.artifact_refs,"disposition":"queued"}))?;
        let receipt = json!(ParentNoticeReceipt {
            notice_id: id.clone(),
            seq: seq.clone(),
            coalesced,
            wake_scheduled: !pending
        });
        let mut row = self.row();
        row.as_object_mut().unwrap().append(
            json!({
                "noticeId":id,"messageId":id,"callId":call_id,"binding":self.binding,
                "revision":1,"seq":seq,"payload":payload,"receipt":receipt,
            })
            .as_object_mut()
            .unwrap(),
        );
        state["agentMessages"][&id] = row;
        state["parentCoordination"]["epochs"][&epoch]["notices"] = json!(count + 1);
        let mut wake = self.wake(&group, "worker_notice", &seq, due);
        wake["windowStartMs"] = json!(start);
        wake["coalescedCount"] = json!(merged);
        wake["noticeId"] = json!(id);
        wake["admittedAtMs"] = admitted_at;
        wake["observedSeq"] = observed_seq;
        wake["priority"] = json!(if progress { 4 } else { 1 });
        state["parentCoordination"]["wakes"][&group] = wake;
        Ok(receipt)
    }

    #[allow(clippy::too_many_arguments)]
    fn question(
        &self,
        state: &mut Value,
        call_id: &str,
        legacy_request_id: Option<&str>,
        payload: &ParentQuestionPayload,
        checkpoint: &str,
        max_rounds: u64,
        no_progress: bool,
    ) -> Result<Value, &'static str> {
        let id = legacy_request_id.map_or_else(|| self.id(call_id), str::to_owned);
        if let Some(row) = self.existing_call(state, &id, &json!(payload), false)? {
            return Ok(row);
        }
        if self.active_request(state).is_some() || checkpoint.is_empty() {
            return Err(PENDING);
        }
        let epoch = self.binding.epoch();
        let facts = &state["parentCoordination"]["epochs"][&epoch];
        let round = facts["roundIndex"]
            .as_u64()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or(STALE)?;
        let max = facts["maxRounds"]
            .as_u64()
            .unwrap_or(max_rounds.clamp(1, HARD_MAX_PARENT_QA_ROUNDS));
        let hash = question_hash(payload);
        let same_question = facts["lastQuestionHash"] == hash;
        let soft_reason = if same_question {
            None
        } else if round > max {
            Some("round_limit")
        } else if round > 1 && no_progress {
            Some("no_progress")
        } else {
            None
        };
        let guard = same_question;
        let mut row = self.row();
        let seq = self.append_log(state, CoordinationExchangeKind::Question, CoordinationActorRole::Worker,
            &id, json!({"requestId":id,"summary":payload.question,"detail":payload.context,
                "options":payload.options,"artifactRefs":payload.artifact_refs,"disposition":"open"}))?;
        row.as_object_mut().unwrap().append(json!({
            "binding":self.binding,"requestId":id,"callId":call_id,"seq":seq,"revision":1,"roundIndex":round,
            "checkpointRef":checkpoint, "contentHash":hash, "responder":"parent","status":"open",
            "payload":payload,"workerDisposition":"waiting_agent","loopGuardTriggered":guard,
        }).as_object_mut().unwrap());
        if let Some(reason) = soft_reason {
            row["softReminder"] = json!(true);
            row["softReminderReason"] = json!(reason);
        }
        if guard {
            row["escalationReason"] = json!(GUARD);
            let mut history: Vec<_> = object_members(&state["agentRequests"])
                .filter(|r| {
                    r["sessionId"] == self.binding.session_id
                        && r["followUpEpoch"] == self.binding.follow_up_epoch
                        && r["roundIndex"].is_number()
                })
                .collect();
            history.sort_unstable_by_key(|r| r["roundIndex"].as_u64());
            row["recentQuestions"] = json!(
                history
                    .into_iter()
                    .rev()
                    .take(2)
                    .map(|r| json!({
                        "question":excerpt(&r["payload"]["question"],300),
                        "answer":excerpt(&r["parentAnswer"]["text"],300),
                    }))
                    .collect::<Vec<_>>()
            );
        }
        state["agentRequests"][&id] = row.clone();
        state["parentCoordination"]["epochs"][&epoch]["roundIndex"] = json!(round);
        state["parentCoordination"]["epochs"][&epoch]["maxRounds"] = json!(max);
        state["parentCoordination"]["epochs"][&epoch]["lastQuestionHash"] = json!(hash);
        let mut wake = self.wake(&id, "worker_question", &seq, self.now_ms);
        wake["requestId"] = json!(id);
        wake["priority"] = json!(1);
        state["parentCoordination"]["wakes"][&id] = wake;
        Ok(row)
    }

    fn escalate(
        &self,
        state: &mut Value,
        input: &EscalateWorkerQuestion,
        gate: Option<&NativeGate>,
    ) -> Result<Value, &'static str> {
        let rationale = super::coordination_text(&input.parent_rationale, 1000, false)?;
        let (id, mut row, source) = match (&input.request_id, &input.source_notice_id) {
            (Some(id), None) if input.question.is_none() && input.options.is_none() => (
                id.clone(),
                self.exact_request(state, id, input.expected_revision)?,
                None,
            ),
            (None, Some(source)) if input.expected_revision == 1 => {
                let notice = &state["agentMessages"][source];
                if notice["binding"] != json!(self.binding) || notice["noticeId"] != *source {
                    return Err("out_of_scope");
                }
                let question = input.question.as_ref().ok_or("tool_arguments_invalid")?;
                let options = input.options.clone().unwrap_or(
                    serde_json::from_value(
                        notice["payload"]
                            .get("options")
                            .cloned()
                            .unwrap_or_else(|| json!([])),
                    )
                    .map_err(|_| "tool_arguments_invalid")?,
                );
                let payload = super::validate_parent_question(
                    json!({"question":question,"kind":"decision","options":options}),
                )?;
                let hash = question_hash(&payload);
                if let Some(active) = self.active_request(state) {
                    if active["contentHash"] != hash
                        || active["status"] != "open"
                        || active["responder"] != "parent"
                    {
                        return Err(PENDING);
                    }
                    (
                        active["requestId"].as_str().ok_or(STALE)?.to_owned(),
                        active.clone(),
                        Some(source.clone()),
                    )
                } else {
                    let id = format!("{source}-decision");
                    if !state["agentRequests"][&id].is_null() {
                        return Err(STALE);
                    }
                    let mut row = self.row();
                    row.as_object_mut().unwrap().append(json!({
                        "binding":self.binding,"requestId":id,"sourceNoticeId":source,
                        "payload":payload,"contentHash":hash,"revision":0,"status":"open","responder":"parent",
                    }).as_object_mut().unwrap());
                    (id, row, Some(source.clone()))
                }
            }
            _ => return Err("tool_arguments_invalid"),
        };
        if row["status"] != "open" || row["responder"] != "parent" {
            return Err(STALE);
        }
        let guarded = row["loopGuardTriggered"] == true;
        if (input.reason == CoordinationEscalationReason::CoordinationLoopGuard) != guarded {
            return Err(GUARD);
        }
        if input
            .recommended_option_id
            .as_deref()
            .is_some_and(|id| !has_option(&row, id))
        {
            return Err("coordination_option_invalid");
        }
        let revision = row["revision"]
            .as_u64()
            .and_then(|r| r.checked_add(1))
            .ok_or(STALE)?;
        if let Some(gate) = gate {
            let gate_id = super::coordination_text(&gate.gate_id, 200, true)?;
            if row["linkedNativeGate"] == json!(gate) {
                return Ok(row);
            }
            row["linkedNativeGate"] = json!(gate);
            row["revision"] = json!(revision);
            row["decisionCard"] = Value::Null;
            row["workerDisposition"] = Value::Null;
            if let Some(source) = source {
                row["sourceNoticeId"] = json!(source);
            }
            let seq = self.append_log(state, CoordinationExchangeKind::Escalated, CoordinationActorRole::Parent,
                &format!("{id}-native-gate-{revision}"), json!({"requestId":id,"noticeId":row["sourceNoticeId"],
                  "relatedItemIds":[id,gate_id],"summary":"This decision is covered by an open native gate.","disposition":"covered_by_native_gate"}))?;
            if row["seq"].is_null() {
                row["seq"] = json!(seq);
            }
            state["agentRequests"][&id] = row.clone();
            clear_request_wakes(state, &id);
            return Ok(row);
        }
        if let Some(row) = row.as_object_mut() {
            row.remove("linkedNativeGate");
        }
        row["responder"] = json!("user");
        row["revision"] = json!(revision);
        row["escalatedAt"] = json!(self.at);
        row["escalationReason"] = json!(input.reason);
        row["parentRationale"] = json!(rationale);
        row["recommendedOptionId"] = json!(input.recommended_option_id);
        row["workerDisposition"] = json!("waiting_user");
        if let Some(source) = source {
            row["sourceNoticeId"] = json!(source);
        }
        row["decisionCard"] = decision_card(&row, guarded);
        let seq = self.append_log(state, CoordinationExchangeKind::Escalated, CoordinationActorRole::Parent,
            &format!("{id}-escalated"), json!({"requestId":id,"noticeId":row["sourceNoticeId"],
                "relatedItemIds":[id],"summary":row["payload"]["question"],"detail":rationale,"disposition":"open"}))?;
        if row["seq"].is_null() {
            row["seq"] = json!(seq);
        }
        state["agentRequests"][&id] = row.clone();
        clear_request_wakes(state, &id);
        let mut wake = self.wake(&id, "coordination_decision_card", &seq, self.now_ms);
        wake["requestId"] = json!(id);
        state["parentCoordination"]["wakes"][&id] = wake;
        Ok(row)
    }

    fn decision(
        &self,
        state: &mut Value,
        input: &SubmitCoordinationDecision,
    ) -> Result<Value, &'static str> {
        if input.workspace_id != self.binding.workspace_id {
            return Err("out_of_scope");
        }
        let id = &input.request_id;
        let mut row = self.exact_request(state, id, input.expected_revision)?;
        if row["status"] != "open" || row["responder"] != "user" {
            return Err(STALE);
        }
        let (option, text) = match (
            input.action_kind,
            input.chosen_option_id.as_deref(),
            input.free_text.as_deref(),
        ) {
            (CoordinationDecisionAction::Cancel, None, None) => (None, None),
            (CoordinationDecisionAction::Answer, Some(id), None) => {
                let option = row["payload"]["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|option| option["id"] == id)
                    .ok_or("coordination_option_invalid")?;
                (
                    Some(
                        serde_json::from_value(option.clone())
                            .map_err(|_| "coordination_option_invalid")?,
                    ),
                    None,
                )
            }
            (CoordinationDecisionAction::Answer, None, Some(text)) => {
                (None, Some(super::coordination_text(text, 8000, false)?))
            }
            _ => return Err("tool_arguments_invalid"),
        };
        let actor_ref = super::coordination_text(&input.actor_ref, 200, true)?;
        let input_id = super::coordination_text(&input.input_id, 200, true)?;
        if object_members(&state["agentRequests"])
            .any(|r| r["userDecisionReceipt"]["inputId"] == input_id)
        {
            return Err(STALE);
        }
        let receipt_id = format!("{id}-receipt-{}", input.expected_revision);
        let receipt = UserDecisionReceipt {
            receipt_id: receipt_id.clone(),
            request_id: id.clone(),
            action_kind: input.action_kind,
            chosen_option: option,
            free_text: text,
            answered_at: self.at.clone(),
            actor_ref,
            input_id,
            request_revision: input.expected_revision,
        };
        if let Some(fields) = row.as_object_mut() {
            fields.remove("coordinationWakeFailure");
        }
        row["status"] = json!("answered_by_user");
        row["revision"] = json!(input.expected_revision.checked_add(1).ok_or(STALE)?);
        row["userDecisionReceipt"] = json!(receipt);
        row["decisionCard"] = Value::Null;
        row["workerDisposition"] = json!("parent_decision_pending_delivery");
        state["agentRequests"][id] = row;
        clear_request_wakes(state, id);
        let seq = self.append_log(state, CoordinationExchangeKind::UserDecision, CoordinationActorRole::User,
            &receipt_id,json!({"requestId":id,"relatedItemIds":[id],
                "summary":receipt.free_text.as_deref().or(receipt.chosen_option.as_ref().map(|o|o.label.as_str())).unwrap_or("Cancel this work"),
                "disposition":"answered_by_user"}))?;
        let mut wake = self.wake(&receipt_id, "user_decision_receipt", &seq, self.now_ms);
        wake["requestId"] = json!(id);
        wake["priority"] = json!(1);
        state["parentCoordination"]["wakes"][&receipt_id] = wake;
        Ok(json!(receipt))
    }
}

fn excerpt(value: &Value, limit: usize) -> String {
    value
        .as_str()
        .unwrap_or_default()
        .chars()
        .take(limit)
        .collect()
}

fn clear_request_wakes(state: &mut Value, id: &str) {
    if let Some(wakes) = state["parentCoordination"]["wakes"].as_object_mut() {
        wakes.retain(|_, wake| wake["requestId"] != id);
    }
}

fn has_option(row: &Value, id: &str) -> bool {
    row["payload"]["options"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|o| o["id"] == id)
}

fn decision_card(row: &Value, guarded: bool) -> Value {
    let mut options: Vec<_> = if guarded {
        Vec::new()
    } else {
        row["payload"]["options"]
            .as_array()
            .into_iter()
            .flatten()
            .cloned()
            .collect()
    };
    options.sort_by_key(|o| {
        if let Some(id) = row["recommendedOptionId"].as_str() {
            o["id"] != id
        } else {
            o["recommended"] != true
        }
    });
    options.truncate(peer_protocol::project_matter::MAX_DECISION_OPTIONS);
    for option in &mut options {
        option["actionKind"] = json!("answer");
        if let Some(id) = row["recommendedOptionId"].as_str() {
            option["recommended"] = json!(option["id"] == id);
        }
    }
    if options.len() < 2 {
        options.push(json!({"label":"补充说明","actionKind":"free_text"}));
    }
    if options.len() < 2 {
        options.push(json!({"label":"取消此工作","actionKind":"cancel"}));
    }
    json!({
        "kind":"needs-you","requestId":row["requestId"],"revision":row["revision"],
        "question":row["payload"]["question"],"context":row["payload"]["context"],
        "parentRationale":row["parentRationale"],"options":options,
        "freeText":true,"recentQuestions":row["recentQuestions"],
    })
}

pub(crate) fn reduce(mut state: Value, entry: &Value) -> Result<Value, &'static str> {
    if entry["version"] != PARENT_COORDINATION_VERSION {
        return Err("coordination_schema_unsupported");
    }
    let transaction: Transaction = serde_json::from_value(entry["transaction"].clone())
        .map_err(|_| "coordination_transaction_invalid")?;
    transaction.apply(&mut state)?;
    Ok(state)
}
