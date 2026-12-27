//! Use the same bounded, duplicate-free JSON-RPC envelope on both ends.
use peer_contract::delivery_receipt::{AdmissionReceipt, ReceiptQuery};
use serde_json::Value;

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
