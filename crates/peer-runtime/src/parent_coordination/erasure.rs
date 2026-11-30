//! The managed bodies of the Worker coordination mailbox and its projections.
use serde_json::{Value, json};

pub const ERASED_BODY: &str = "[Content erased]";

fn matches_session(row: &Value, sessions: &[String]) -> bool {
    row["sessionId"]
        .as_str()
        .or_else(|| row["binding"]["sessionId"].as_str())
        .is_some_and(|id| sessions.iter().any(|session| session == id))
}

fn redact_receipt(row: &mut Value) {
    if let Some(receipt) = row
        .get_mut("userDecisionReceipt")
        .and_then(Value::as_object_mut)
    {
        receipt.shift_remove("freeText");
        if let Some(option) = receipt
            .get_mut("chosenOption")
            .and_then(Value::as_object_mut)
        {
            option.insert("label".into(), json!(ERASED_BODY));
            option.insert("summary".into(), json!(ERASED_BODY));
        }
    }
}

fn redact_row(row: &mut Value, generation: &str) {
    redact_receipt(row);
    let Some(fields) = row.as_object_mut() else {
        return;
    };
    if let Some(payload) = fields.get_mut("payload") {
        let kind = payload["kind"].clone();
        *payload = if payload.get("question").is_some() {
            json!({"kind":kind,"question":ERASED_BODY,"erased":true})
        } else {
            json!({"kind":kind,"summary":ERASED_BODY,"erased":true})
        };
    }
    for key in [
        "question",
        "text",
        "summary",
        "agentWaitQuestion",
        "parentRationale",
    ] {
        if fields.get(key).is_some_and(Value::is_string) {
            fields.insert(key.into(), json!(ERASED_BODY));
        }
    }
    for key in [
        "detail",
        "context",
        "blockingImpact",
        "options",
        "artifactRefs",
        "recentQuestions",
        "contentHash",
        "recommendedOptionId",
    ] {
        fields.shift_remove(key);
    }
    if let Some(answer) = fields
        .get_mut("parentAnswer")
        .and_then(Value::as_object_mut)
    {
        answer.insert("text".into(), json!(ERASED_BODY));
        answer.shift_remove("attachments");
    }
    if let Some(card) = fields.get_mut("decisionCard") {
        *card = Value::Null;
    }
    fields.insert("erased".into(), json!(true));
    fields.insert("erasureGeneration".into(), json!(generation));
}

/// Delete managed bodies while preserving reducer facts, sequence, identity and disposition.
pub fn redact_coordination_state(state: &mut Value, sessions: &[String], generation: &str) {
    for session in sessions {
        state["parentCoordination"]["erasedSessions"][session] = json!(generation);
    }
    let mut epochs = Vec::new();
    for bucket in ["agentMessages", "agentRequests"] {
        if let Some(rows) = state[bucket].as_object_mut() {
            for row in rows
                .values_mut()
                .filter(|row| matches_session(row, sessions))
            {
                epochs.push(super::journal::digest(&json!([
                    row["sessionId"],
                    row["followUpEpoch"]
                ])));
                redact_row(row, generation);
            }
        }
    }
    for epoch in epochs {
        if let Some(facts) = state["parentCoordination"]["epochs"]
            .get_mut(epoch)
            .and_then(Value::as_object_mut)
        {
            facts.shift_remove("lastQuestionHash");
        }
    }
    if let Some(rows) = state["parentCoordination"]["items"].as_object_mut() {
        for row in rows
            .values_mut()
            .filter(|row| matches_session(row, sessions))
        {
            redact_row(row, generation);
        }
    }
    if let Some(wakes) = state["parentCoordination"]["wakes"].as_object_mut() {
        wakes.retain(|_, wake| !matches_session(wake, sessions));
    }
}

/// Recovery artifacts retain their safe metadata but older source generations are no longer
/// valid restore candidates. Apply the same scope test to nested snapshots and event records.
pub fn redact_archive(value: &mut Value, sessions: &[String], generation: &str) -> bool {
    let mut changed = false;
    if value["parentCoordination"].is_object() && value["works"].is_object() {
        let previous = value.clone();
        redact_coordination_state(value, sessions, generation);
        changed = *value != previous;
    }
    if matches_session(value, sessions) {
        let previous = value.clone();
        if value.get("op").is_some() {
            // A retired command will never execute again. Keep its binding and operation name.
            *value = json!({"binding":value["binding"],"op":value["op"],"erased":true,"erasureGeneration":generation});
        } else if value.get("command").is_some() && value["binding"].is_object() {
            value["command"] = json!({"erased":true});
        } else if [
            "noticeId",
            "requestId",
            "followUpEpoch",
            "agentWaitQuestion",
            "text",
            "question",
        ]
        .iter()
        .any(|field| value.get(field).is_some())
        {
            redact_row(value, generation);
        }
        changed |= *value != previous;
    }
    match value {
        Value::Object(fields) => {
            for inner in fields.values_mut() {
                changed |= redact_archive(inner, sessions, generation);
            }
        }
        Value::Array(items) => {
            for inner in items {
                changed |= redact_archive(inner, sessions, generation);
            }
        }
        _ => (),
    }
    changed
}
