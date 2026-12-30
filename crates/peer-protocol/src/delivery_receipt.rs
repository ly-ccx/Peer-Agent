//! Use the same bounded, duplicate-free JSON-RPC envelope on both ends.
pub use peer_contract::delivery_receipt::{
    FollowupDecision, FollowupImage, FollowupKey, FollowupOrigin, FollowupReceipt, MATTER_FOLLOWUP,
    MATTER_FOLLOWUP_READ, MatterFollowup, FollowupSender, MAX_DELIVERY_BODY_BYTES,
};
use peer_contract::delivery_receipt::{AdmissionReceipt, ReceiptQuery};
use serde_json::Value;
mod desktop;
pub use desktop::*;

/// Until the new store is admitted these payloads cannot distinguish
/// an original receipt from the current view, even between two new peers.
pub fn legacy_write(method: &str) -> bool {
    matches!(method, peer_contract::registry::WORKER_DELIVERY_SEND
        | peer_contract::registry::WORKER_QUEUE_ACTION)
}

pub fn request(params: &Value) -> Option<ReceiptQuery> {
    let q: ReceiptQuery = serde_json::from_value(params.clone()).ok()?;
    q.valid().then_some(q)
}

pub fn matches_reply(params: &Value, value: &Value) -> bool {
    request(params).is_some_and(|q| {
        serde_json::from_value::<AdmissionReceipt>(value.clone())
            .is_ok_and(|r| r.matches(&q) && serde_json::to_value(r).is_ok_and(|v| v == *value))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn continuation_frame_matches_its_method_and_does_not_shrink_the_body_budget() {
        let frame = |method: &str, text: &str| {
            serde_json::to_vec(&json!({
                "jsonrpc": "2.0", "id": 1, "method": method, "params": {"text": text}
            }))
            .unwrap()
        };
        let long = "验".repeat(8_000);
        let send = CONTINUE_MATTER_WORKER;
        let read = READ_MATTER_CONTINUATION;
        let wire = frame(send, &long);
        assert!(request_frame(send, &wire));
        assert!(!crate::directory::frame(&wire, false));
        assert!(!request_frame(read, &frame(read, &long)));
        assert!(!request_frame(send, &frame(read, &long)));
        assert!(!request_frame(send, &frame(read, "short")));
        let escaped = "\x01".repeat(MAX_DELIVERY_BODY_BYTES);
        assert!(FollowupImage::valid_message(&escaped, &[]));
        assert!(request_frame(send, &frame(send, &escaped)));
        assert!(!FollowupImage::valid_message(&(escaped + "x"), &[]));
        assert!(!request_frame(
            send,
            &frame(send, &"\x01".repeat(MAX_DELIVERY_BODY_BYTES + 3_000))
        ));
        let duplicate = String::from_utf8(wire)
            .unwrap()
            .replace(r#""text":"#, r#""\u0074ext":"x","text":"#);
        assert!(!request_frame(send, duplicate.as_bytes()));
    }

    #[test]
    fn receipt_binds_scope_and_never_defaults_counts_or_versions() {
        let q = json!({"workspaceId":"w","registrationId":"b","method":"project.bot.submitInput",
            "targetKind":"main_chat","targetId":"L","operationId":"op"});
        let mut r = json!({"original":q,"evidence":{"stage":"recorded","attemptId":"a",
            "current":{"coverage":"complete","stateRevision":"9007199254740993","queued":0}}});
        assert!(matches_reply(&q,&r));
        for rev in [json!(1),json!("0"),json!("01"),json!("9223372036854775808"),Value::Null] {
            r["evidence"]["current"]["stateRevision"] = rev;
            assert!(!matches_reply(&q,&r));
        }
        r["evidence"]["current"] = json!({"coverage":"unknown"});
        assert!(matches_reply(&q,&r));
        r["original"]["operationId"] = json!("other");
        assert!(!matches_reply(&q,&r));
        r["original"] = q.clone();
        r["evidence"] = json!({"stage":"unconfirmed","queued":0});
        assert!(!matches_reply(&q,&r));
        let mut bad = q.clone();
        bad["text"] = json!("do not resend");
        assert!(request(&bad).is_none());
        assert!(!crate::directory::frame(br#"{"jsonrpc":"2.0","id":2,"result":{"op":0,"\u006fp":1}}"#,true));
    }
}

/// Being able to parse the request is independent of authenticating the host.
pub fn select(offer: Option<&str>, bound_desktop: bool) -> bool {
    bound_desktop && offer == Some(peer_contract::delivery_receipt::ADMISSION_QUERY)
}

#[test]
fn admission_read_intersection_never_upgrades_an_incomplete_write() {
    use peer_contract::{delivery_receipt::ADMISSION_QUERY, registry::*};
    for client in [false, true] {
        for server in [false, true] {
            let offer = client.then_some(ADMISSION_QUERY);
            assert_eq!(server && select(offer, true), server && client);
            assert!(!select(offer, false));
            assert!(legacy_write(WORKER_DELIVERY_SEND));
            assert!(legacy_write(WORKER_QUEUE_ACTION));
            assert!(!legacy_write(PROJECT_BOT_SUBMIT_INPUT));
            assert!(!legacy_write(WORKER_QUEUE_LIST));
        }
    }
    assert!(!select(Some("worker"), true));
}

pub fn desktop_input(method: &str, value: &Value) -> bool {
    method == peer_contract::registry::PROJECT_BOT_SUBMIT_INPUT
        && (value["surface"].as_str().unwrap_or("desktop") == "desktop"
            || value.get("registrationId").is_some())
        && value["answerTo"].as_str().is_none_or(|id| id.trim().is_empty())
        && value.get("browserSelection").is_none()
}

pub fn valid_input(value: &Value) -> bool {
    use peer_contract::{conversation::BoundSubmitRequest, delivery_receipt::ScopedInputRequest};
    let valid = |s: &str| !s.is_empty() && s.trim() == s && !s.chars().any(char::is_control);
    if value.get("matterId").is_some() {
        return serde_json::from_value::<BoundSubmitRequest>(value.clone()).is_ok_and(|r| {
            valid(&r.workspace_id) && valid(&r.input_id) && valid(&r.matter_id)
                && r.expected_version > 0 && r.surface == "desktop" && !r.text.trim().is_empty()
        });
    }
    serde_json::from_value::<ScopedInputRequest>(value.clone()).is_ok_and(|r| {
        let i = &r.input;
        valid(&r.registration_id) && valid(&r.conversation_id) && !r.conversation_id.starts_with("bot:")
            && valid(&i.workspace_id) && valid(&i.input_id) && i.surface == "desktop"
            && i.answer_to.is_none() && (!i.text.trim().is_empty() || !i.attachments.is_empty())
            && serde_json::to_value(&r).is_ok_and(|canonical| canonical == *value)
    })
}

#[test]
fn authenticated_input_needs_the_original_target_and_preserves_the_ordinary_route() {
    let mut p = serde_json::json!({"workspaceId":"w","registrationId":"bot","conversationId":"L",
        "inputId":"op","surface":"desktop","text":"  first  ","quoteRefs":["q","excerpt"]});
    assert!(desktop_input(peer_contract::registry::PROJECT_BOT_SUBMIT_INPUT, &p));
    assert!(valid_input(&p));
    let mut implicit = p.clone();
    implicit.as_object_mut().unwrap().remove("surface");
    implicit["answerTo"] = serde_json::json!(" ");
    assert!(desktop_input(peer_contract::registry::PROJECT_BOT_SUBMIT_INPUT, &implicit));
    assert!(!valid_input(&implicit));
    implicit["surface"] = serde_json::json!("tui");
    implicit.as_object_mut().unwrap().remove("registrationId");
    assert!(!desktop_input(peer_contract::registry::PROJECT_BOT_SUBMIT_INPUT, &implicit));
    for k in ["registrationId", "conversationId", "inputId"] {
        let mut missing = p.clone();
        missing.as_object_mut().unwrap().remove(k);
        assert!(!valid_input(&missing));
    }
    p["unknown"] = serde_json::json!(true);
    assert!(!valid_input(&p));
}


/// Freeze exact text, metadata, payload bytes and occurrence order before
/// transport. This binds a draft, never grants access to it.
pub fn followup_digest(text: &str, images: &[FollowupImage]) -> String {
    use sha2::{Digest, Sha256};
    let mut state = Sha256::new();
    // Only strings, fixed-width integers and arrays are serialized here.
    serde_json::to_writer(&mut state, &(text, images)).expect("hash follow-up content");
    format!("{:x}", state.finalize())
}

pub fn request_frame(method: &str, bytes: &[u8]) -> bool {
    crate::rpc_frame::valid(bytes, false, Some(method))
}

pub fn followup_method(method: &str) -> bool {
    QUEUE_CHANGES.contains(&method)
        || matches!(
            method,
            CONTINUE_MATTER_WORKER
                | READ_MATTER_CONTINUATION
                | QUEUE_CHANGE_READ
                | MATTER_FOLLOWUP
                | MATTER_FOLLOWUP_READ
                | FOLLOWUP_PLAN
                | STANDALONE_FOLLOWUP
                | STANDALONE_FOLLOWUP_READ
        )
}

pub fn followup_request(params: &Value) -> Option<MatterFollowup> {
    let req: MatterFollowup = serde_json::from_value(params.clone()).ok()?;
    (req.valid() && matches!(&req.origin.sender,FollowupSender::Desktop{..})
        && req.origin.content_sha256 == followup_digest(&req.text, &req.attachments)
        && serde_json::to_value(&req).ok()? == *params).then_some(req)
}

pub fn followup_query(params: &Value) -> Option<FollowupKey> {
    let key: FollowupKey = serde_json::from_value(params.clone()).ok()?;
    key.valid().then_some(key)
}

pub fn followup_matches(method: &str, params: &Value, value: &Value) -> bool {
    if !matches!(method, MATTER_FOLLOWUP | MATTER_FOLLOWUP_READ) {
        return desktop::matches_reply(method, params, value);
    }
    let Ok(answer) = serde_json::from_value::<FollowupReceipt>(value.clone()) else {
        return false;
    };
    if !serde_json::to_value(&answer).is_ok_and(|v| v == *value) {
        return false;
    }
    match method {
        MATTER_FOLLOWUP => followup_request(params).is_some_and(|req|
            req.origin == answer.origin && answer.matches(&req.origin.key)),
        MATTER_FOLLOWUP_READ => followup_query(params).is_some_and(|key| answer.matches(&key)),
        _ => false,
    }
}
