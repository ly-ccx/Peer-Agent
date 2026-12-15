//! Public Bot projection of canonical message records. Private turn data
//! remains in the process reader, including for legacy inline traces.
use crate::directory::{is_visible_bot_message, message_kind};
use crate::profile::BotProfile;
use peer_store::InteractionRecord;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, io::BufReader, path::Path};

pub(crate) fn empty_source_version(root: &Path, profile: &BotProfile, query: &str) -> String {
    let root = fs::canonicalize(root).unwrap_or_else(|_| root.to_owned());
    let identity = json!([
        root,
        profile.workspace_id,
        profile.agent_conversation_id,
        query
    ]);
    format!("{:x}", Sha256::digest(identity.to_string()))
}

pub(crate) fn project(home: &Path, workspace: &str, row: Value) -> InteractionRecord {
    let kind = message_kind(&row);
    let window_group = host_failure_window_key(&row);
    let window_break = breaks_host_failure_run(&row);
    let turn = (kind == "agent_turn").then(|| {
        let mut turn = json!({
            "id": row["id"], "kind": "agent_turn", "turnId": row["turnId"],
            "turnKind": row["turnKind"], "createdAt": row["createdAt"],
            "replyTo": row["replyTo"], "displayContract": row["displayContract"],
            "traceRef": row["traceRef"], "publicUpdates": row["publicUpdates"],
            "meta": {
                "workId": row["meta"]["workId"],
                "diagnosticTiming": { "startedAt": row["meta"]["diagnosticTiming"]["startedAt"] }
            }
        });
        for key in ["quietSummary", "causalMailId"] {
            if let Some(value) = row.get(key) {
                turn[key] = value.clone();
            }
        }
        for key in ["replyCommittedId", "wakeEventIds", "busDeliveryIds", "matterWakeEventIds"] {
            if let Some(value) = row["meta"].get(key) {
                turn["meta"][key] = value.clone();
            }
        }
        for key in ["durationMs", "outcome"] {
            turn["meta"]["diagnosticTiming"][key] = row["meta"]["diagnosticTiming"][key].clone();
        }
        if let Ok(summary) = serde_json::from_value::<peer_protocol::reply_trace::ReplyTraceSummary>(
            row["meta"]["traceSummary"].clone(),
        ) {
            turn["meta"]["traceSummary"] = json!(summary);
        }
        if let Ok(trace) = serde_json::from_value::<peer_protocol::reply_trace::WorkReplyTrace>(
            row["meta"]["workTrace"].clone(),
        ) {
            turn["meta"]["workTrace"] = json!(trace);
        }
        hydrate_public_turn(home, workspace, &mut turn, &row["rounds"]);
        turn
    });
    let summary = crate::directory::is_directory_summary(&row);
    let directory_preview = summary && crate::directory::has_directory_preview(&row);
    let card_fact = card_fact(&row);
    let visible = is_visible_bot_message(&row).then(|| {
        let mut row = row;
        if let Some(object) = row.as_object_mut() {
            object.remove("rounds");
        }
        if let Some(attachments) = row.get_mut("attachments").and_then(Value::as_array_mut) {
            for attachment in attachments {
                if let Some(fields) = attachment.as_object_mut() {
                    let field = ["dataUrl", "url", "text"].into_iter().find(|key| {
                        fields
                            .get(*key)
                            .and_then(Value::as_str)
                            .is_some_and(|body| {
                                *key == "dataUrl"
                                    || *key == "url" && body.starts_with("data:")
                                    || *key == "text" && body.len() > 2048
                            })
                    });
                    if let Some(field) = field {
                        let bytes = fields
                            .remove(field)
                            .and_then(|body| body.as_str().map(str::len))
                            .unwrap_or(0);
                        fields.insert(
                            "contentFragment".to_owned(),
                            json!({
                                "attachmentId": fields.get("id"), "field": field,
                                "nextByte": 0, "byteLength": bytes,
                            }),
                        );
                    }
                }
            }
        }
        fragment_body(&mut row);
        row
    });
    InteractionRecord {
        visible,
        turn,
        card_fact,
        summary,
        directory_preview,
        window_group,
        window_break,
    }
}

pub(crate) fn host_failure_window_key(row: &Value) -> Option<String> {
    if row["kind"] != "system_card"
        || row["card"] != "agent_unavailable"
        || !row["turnKind"].is_null()
    {
        return None;
    }
    let [card] = row["cards"].as_array()?.as_slice() else {
        return None;
    };
    if card["kind"] != "agent_unavailable" {
        return None;
    }
    let [anchor] = row["replyTo"].as_array()?.as_slice() else {
        return None;
    };
    let anchor = anchor.as_str().filter(|anchor| !anchor.trim().is_empty())?;
    let code = row["meta"]["errorCode"]
        .as_str()
        .filter(|code| !code.trim().is_empty())?;
    Some(json!([anchor, "agent_unavailable", code]).to_string())
}

pub(crate) fn breaks_host_failure_run(row: &Value) -> bool {
    // The legacy host wrote a synthetic 0 ms error turn after each
    // fallback card. An actual user attempt can end a run even if it
    // finishes without a public reply.
    row["kind"] == "agent_turn"
        && row["turnKind"] == "user"
        && (row["runtimeIdentity"].is_object()
            || row["traceRef"].is_string()
            || row["rounds"]
                .as_array()
                .is_some_and(|rounds| !rounds.is_empty())
            || row["publicUpdates"]
                .as_array()
                .is_some_and(|updates| !updates.is_empty())
            || row["meta"]["diagnosticTiming"]["outcome"]
                .as_str()
                .is_some_and(|outcome| outcome != "error")
            || row["meta"]["diagnosticTiming"]["durationMs"]
                .as_u64()
                .is_some_and(|duration| duration > 0))
}

fn card_fact(row: &Value) -> Option<Value> {
    let kind = message_kind(row);
    let card = matches!(
        row["card"].as_str(),
        Some("agent_stopped" | "agent_unavailable")
    );
    let conversation_boundary = matches!(kind, "agent_reply" | "user_input")
        || kind.is_empty() && matches!(row["role"].as_str(), Some("user" | "assistant"));
    if !card && !conversation_boundary && kind != "agent_turn" && row["answerTo"].is_null() {
        return None;
    }
    let fields = row.as_object()?;
    let mut projection = serde_json::Map::new();
    for key in [
        "id",
        "kind",
        "type",
        "messageKind",
        "role",
        "turnId",
        "answerTo",
        "inputId",
        "question",
        "card",
        "createdAt",
        "at",
        "replyTo",
        "userInputs",
        "displayContract",
        "_compaction",
        "compaction",
    ] {
        if let Some(value) = fields.get(key) {
            projection.insert(key.to_owned(), value.clone());
        }
    }
    if let Some(meta) = fields.get("meta").and_then(Value::as_object) {
        projection.insert(
            "meta".into(),
            Value::Object(
                [
                    "workId",
                    "intentBindings",
                    "intentScopes",
                    "diagnosticTiming",
                    "errorCode",
                    "inputAdmissionHeld",
                ]
                .into_iter()
                .filter_map(|key| Some((key.to_owned(), meta.get(key)?.clone())))
                .collect(),
            ),
        );
    }
    if card || row["question"].is_object() {
        for key in ["content", "text"] {
            if let Some(value) = fields.get(key) {
                projection.insert(key.to_owned(), value.clone());
            }
        }
    }
    Some(Value::Object(projection))
}

fn fragment_body(row: &mut Value) {
    const FRAGMENT_BYTES: usize = 32 * 1024;
    for key in ["content", "text"] {
        if let Some(text) = row[key].as_str().filter(|text| text.len() > FRAGMENT_BYTES) {
            let mut next = FRAGMENT_BYTES;
            while !text.is_char_boundary(next) {
                next -= 1;
            }
            let bytes = text.len();
            row[key] = Value::String(text[..next].to_owned());
            row["contentFragment"] = json!({
                "messageId": row["id"], "field": key, "nextByte": next, "byteLength": bytes,
            });
        }
    }
}

pub(crate) fn hydrate_public_turn(
    home: &Path,
    workspace_id: &str,
    turn: &mut Value,
    inline_rounds: &Value,
) {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct PublicTrace {
        turn_id: String,
        public_updates: Option<Vec<Value>>,
        rounds: Option<Vec<Value>>,
    }
    let trace_id = turn["traceRef"]
        .as_str()
        .or_else(|| turn["turnId"].as_str())
        .or_else(|| turn["id"].as_str());
    let mut trace = trace_id
        .and_then(|id| crate::runner::turn_trace_path(home, workspace_id, id))
        .and_then(|path| fs::File::open(path).ok())
        .and_then(|file| serde_json::from_reader::<_, PublicTrace>(BufReader::new(file)).ok())
        .filter(|trace| Some(trace.turn_id.as_str()) == trace_id);
    if turn["publicUpdates"].is_null()
        && let Some(updates) = trace.as_mut().and_then(|trace| trace.public_updates.take())
    {
        turn["publicUpdates"] = Value::Array(updates);
    }
    let rounds = inline_rounds
        .as_array()
        .or_else(|| trace.as_ref()?.rounds.as_ref());
    if let Some(rounds) = rounds {
        let steps = crate::direct_steps::project(rounds);
        if !steps.is_empty() {
            turn["directSteps"] = json!(steps);
        }
    }
}

/// Attach a turn's presentation facts to its explicitly linked reply.
pub(crate) fn attach_direct_steps(reply: &mut Value, turn: &Value) {
    if message_kind(reply) == "agent_reply"
        && reply["turnId"].as_str().is_some_and(|id| turn["id"] == id)
        && turn["directSteps"].is_array()
    {
        reply["directSteps"] = turn["directSteps"].clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_single_unambiguous_host_failure_cards_share_a_window_key() {
        let original = json!({
            "kind": "system_card", "card": "agent_unavailable", "replyTo": ["input-1"],
            "meta": {"errorCode": "BACKGROUND_VERSION_CHANGED"},
            "cards": [{"kind": "agent_unavailable"}]
        });
        let key = host_failure_window_key(&original).unwrap();
        for (field, value) in [
            ("turnKind", json!("user")),
            ("turnKind", json!("wake")),
            ("kind", json!("agent_reply")),
            ("card", json!("agent_stopped")),
            (
                "cards",
                json!([{"kind": "approval"}, {"kind":"agent_unavailable"}]),
            ),
            ("cards", json!([{"kind": "question"}])),
            ("replyTo", json!(["input-1", "input-2"])),
            ("replyTo", json!([""])),
            ("meta", json!({"errorCode": " "})),
        ] {
            let mut changed = original.clone();
            changed[field] = value;
            assert!(host_failure_window_key(&changed).is_none(), "{changed}");
        }
        for (field, value) in [
            ("replyTo", json!(["input-2"])),
            ("meta", json!({"errorCode": "MODEL_UNAVAILABLE"})),
        ] {
            let mut changed = original.clone();
            changed[field] = value;
            assert_ne!(host_failure_window_key(&changed).unwrap(), key);
        }
        let mut turn = json!({"kind":"agent_turn","turnKind":"user",
            "meta":{"diagnosticTiming":{"durationMs":0,"outcome":"error"}}});
        assert!(!breaks_host_failure_run(&turn));
        turn["runtimeIdentity"] = json!({});
        assert!(breaks_host_failure_run(&turn));
    }
}
