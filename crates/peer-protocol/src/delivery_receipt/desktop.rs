//! A plan read cannot authorize its sender, and a receipt read never carries the draft.
use super::{
    FollowupImage, FollowupSender, MATTER_FOLLOWUP, MATTER_FOLLOWUP_READ, followup_digest,
    followup_query, followup_request,
};
pub use peer_contract::delivery_receipt::{
    CONTINUE_MATTER_WORKER, ContinuationOrigin, ContinuationReceipt, FOLLOWUP_PLAN, FollowupPlan,
    FollowupSubject, FollowupTarget, FollowupVersion, MatterContinuation, QUEUE_CHANGE_READ,
    QUEUE_CHANGES, READ_MATTER_CONTINUATION, STANDALONE_FOLLOWUP, STANDALONE_FOLLOWUP_READ,
    StandaloneFollowup, StandaloneKey, StandaloneOrigin, StandaloneReceipt, TrayAction, TrayChange,
    TrayEditor, TrayKey, TrayReceipt,
};
pub use peer_contract::worker_delivery::{
    MainChatOriginal, QueueDrainPolicyWire, QueuedAttachmentMeta, WorkerDeliveryTargetKind,
};
use serde_json::Value;

fn exact<T: serde::de::DeserializeOwned + serde::Serialize>(value: &Value) -> Option<T> {
    let parsed = serde_json::from_value(value.clone()).ok()?;
    (serde_json::to_value(&parsed).ok()? == *value).then_some(parsed)
}

pub fn continuation_query(params: &Value) -> Option<super::FollowupKey> {
    exact::<super::FollowupKey>(params).filter(|k| k.predecessor_epoch().is_some())
}
pub fn continuation_request(params: &Value) -> Option<MatterContinuation> {
    exact::<MatterContinuation>(params).filter(|req| {
        req.origin.valid()
            && FollowupImage::valid_message(&req.text, &[])
            && req.origin.content_sha256 == followup_digest(&req.text, &[])
    })
}

pub fn followup_subject(params: &Value) -> Option<FollowupSubject> {
    exact::<FollowupSubject>(params).filter(FollowupSubject::valid)
}

/// Both the client and the actor hash exactly the ordered, projected material.
/// The actor also verifies the stored original and its own attribution.
pub fn tray_digest(
    text: &str,
    parts: &[peer_contract::worker_delivery::QueuedAttachmentMeta],
) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    serde_json::to_writer(&mut hash, &(text, parts)).expect("serialize queue material");
    format!("{:x}", hash.finalize())
}

/// Keep the legacy content hash for plain text and inline images. A quoted
/// or staged row binds every original, including its ordered selection IDs.
pub fn original_tray_digest(text: &str, original: &MainChatOriginal) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    serde_json::to_writer(&mut hash, &("mainChatInputV1", text, original))
        .expect("serialize main chat original");
    format!("{:x}", hash.finalize())
}

pub fn queued_item_digest(
    row: &peer_contract::worker_delivery::QueuedMessageItem,
) -> Option<String> {
    match &row.main_original {
        Some(o) => o
            .matches(row)
            .then(|| original_tray_digest(&row.full_text, o)),
        None => Some(tray_digest(&row.full_text, &row.attachments)),
    }
}

pub fn tray_query(params: &Value) -> Option<TrayKey> {
    exact::<TrayKey>(params).filter(TrayKey::valid)
}

pub fn tray_request(method: &str, params: &Value) -> Option<TrayChange> {
    exact::<TrayChange>(params).filter(|r| r.valid() && r.key.action.method() == method)
}

pub fn standalone_query(params: &Value) -> Option<StandaloneKey> {
    exact::<StandaloneKey>(params).filter(StandaloneKey::valid)
}

pub fn standalone_request(params: &Value) -> Option<StandaloneFollowup> {
    let req = exact::<StandaloneFollowup>(params)?;
    (req.origin.valid()
        && FollowupImage::valid_message(&req.text, &req.attachments)
        && req.origin.content_sha256 == followup_digest(&req.text, &req.attachments))
    .then_some(req)
}

/// Bind the exact frame to the same client and connection that negotiated it.
/// Reading a prior response needs only the authenticated scope and operation key.
pub fn required_followup_read(
    method: &str,
    params: &Value,
    client: u64,
    connection: u64,
) -> Option<&'static str> {
    let same = |sender: FollowupSender| {
        matches!(sender, FollowupSender::Desktop {
        client: c, connection: n, ..
    } if c == client.to_string() && n == connection.to_string())
    };
    match method {
        READ_MATTER_CONTINUATION => continuation_query(params).map(|_| READ_MATTER_CONTINUATION),
        CONTINUE_MATTER_WORKER => {
            same(continuation_request(params)?.origin.sender).then_some(READ_MATTER_CONTINUATION)
        }
        MATTER_FOLLOWUP_READ => followup_query(params).map(|_| MATTER_FOLLOWUP_READ),
        MATTER_FOLLOWUP => {
            same(followup_request(params)?.origin.sender).then_some(MATTER_FOLLOWUP_READ)
        }
        STANDALONE_FOLLOWUP_READ => standalone_query(params).map(|_| STANDALONE_FOLLOWUP_READ),
        STANDALONE_FOLLOWUP => {
            same(standalone_request(params)?.origin.sender).then_some(STANDALONE_FOLLOWUP_READ)
        }
        FOLLOWUP_PLAN => Some(followup_subject(params)?.read_method()),
        QUEUE_CHANGE_READ => tray_query(params).map(|_| QUEUE_CHANGE_READ),
        method if QUEUE_CHANGES.contains(&method) => {
            same(tray_request(method, params)?.sender).then_some(QUEUE_CHANGE_READ)
        }
        _ => None,
    }
}

pub(super) fn matches_reply(method: &str, params: &Value, value: &Value) -> bool {
    if matches!(method, READ_MATTER_CONTINUATION | CONTINUE_MATTER_WORKER) {
        let Some(reply) = exact::<ContinuationReceipt>(value) else {
            return false;
        };
        return if method == READ_MATTER_CONTINUATION {
            continuation_query(params).is_some_and(|k| reply.matches(&k))
        } else {
            continuation_request(params)
                .is_some_and(|r| reply.original == r.origin && reply.matches(&r.origin.key))
        };
    }
    if method == QUEUE_CHANGE_READ || QUEUE_CHANGES.contains(&method) {
        let Some(reply) = exact::<TrayReceipt>(value) else {
            return false;
        };
        return if method == QUEUE_CHANGE_READ {
            tray_query(params).is_some_and(|key| reply.matches(&key))
        } else {
            tray_request(method, params)
                .is_some_and(|req| reply.original == req && reply.matches(&req.key))
        };
    }
    if method == FOLLOWUP_PLAN {
        return followup_subject(params).is_some_and(|subject| {
            exact::<FollowupPlan>(value).is_some_and(|p| p.matches(&subject))
        });
    }
    let Some(answer) = exact::<StandaloneReceipt>(value) else {
        return false;
    };
    match method {
        STANDALONE_FOLLOWUP => standalone_request(params)
            .is_some_and(|req| req.origin == answer.origin && answer.matches(&req.origin.key())),
        STANDALONE_FOLLOWUP_READ => standalone_query(params).is_some_and(|k| answer.matches(&k)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::delivery_receipt::followup_matches;
    use serde_json::json;

    #[test]
    fn continuation_receipts_require_the_exact_original_and_a_single_next_run() {
        let key = json!({"workspaceId":"w","registrationId":"reg","logicalConversationId":"L",
            "matterId":"m","sessionId":"s","runId":"prior","epoch":"4","operationId":"o"});
        let origin = json!({"key":key,"inputInstance":"1","draftRevision":"3",
            "contentSha256":followup_digest(" exact ",&[]),
            "sender":{"source":"desktop","client":"9","connection":"7","generation":"1",
                "attachment":"2","accessRevision":"0","incarnation":"0"}});
        let req = json!({"origin":origin,"text":" exact "});
        let receipt =
            json!({"original":origin,"reservedRunId":"next","reservedEpoch":"5","queueSeq":"1"});
        let write = CONTINUE_MATTER_WORKER;
        let read = READ_MATTER_CONTINUATION;
        assert_eq!(required_followup_read(write, &req, 9, 7), Some(read));
        assert_eq!(required_followup_read(write, &req, 9, 8), None);
        assert_eq!(required_followup_read(read, &key, 9, 8), Some(read));
        assert!(followup_matches(write, &req, &receipt) && followup_matches(read, &key, &receipt));
        assert!(
            !followup_matches(read, &req, &receipt) && !followup_matches(write, &key, &receipt)
        );
        assert!(!followup_matches(MATTER_FOLLOWUP, &req, &receipt));
        assert!(!followup_matches(MATTER_FOLLOWUP_READ, &key, &receipt));
        for n in ["-1", "04", "4.0", "9223372036854775807"] {
            let mut k = key.clone();
            k["epoch"] = json!(n);
            assert!(continuation_query(&k).is_none());
        }
        for (field, v) in [
            ("attachments", json!(["image"])),
            ("text", json!("exact")),
            ("extra", Value::Null),
        ] {
            let mut wrong = req.clone();
            wrong[field] = v;
            assert!(continuation_request(&wrong).is_none());
        }
        for (field, v) in [
            ("reservedRunId", "s"),
            ("reservedRunId", "prior"),
            ("queueSeq", "0"),
            ("reservedEpoch", "4"),
            ("reservedEpoch", "6"),
            ("extra", ""),
        ] {
            let mut wrong = receipt.clone();
            wrong[field] = json!(v);
            assert!(!followup_matches(write, &req, &wrong));
            assert!(!followup_matches(read, &key, &wrong));
        }
        let mut foreign = receipt.clone();
        foreign["original"]["key"]["registrationId"] = json!("another");
        assert!(!followup_matches(read, &key, &foreign));
        assert!(!followup_matches(write, &req, &foreign));
    }

    #[test]
    fn standalone_cannot_borrow_a_task_identity_or_change_the_draft() {
        let subject = json!({"workspaceId":"w","registrationId":"b","logicalConversationId":"L",
            "sessionId":"s","epoch":"0","target":{"kind":"standaloneWorker"}});
        let plan = json!({"subject":subject,"planId":"p","attemptId":"a","executionGeneration":"g",
            "conversationId":"v","version":{"kind":"standaloneWorker","planSha256":"b".repeat(64)}});
        assert!(followup_matches(FOLLOWUP_PLAN, &subject, &plan));
        let mut task = subject.clone();
        task["target"] = json!({"kind":"matterRun","matterId":"m","runId":"s"});
        assert!(!followup_matches(FOLLOWUP_PLAN, &task, &plan));
        let mut mixed = plan.clone();
        mixed["subject"] = task.clone();
        assert!(!followup_matches(FOLLOWUP_PLAN, &task, &mixed));
        let key = json!({"subject":subject,"operationId":"o"});
        let origin = json!({"plan":plan,"operationId":"o","inputInstance":"i","draftRevision":"3",
            "contentSha256":followup_digest(" x ",&[]),
            "sender":{"source":"desktop","client":"9","connection":"7","generation":"1",
                "attachment":"2","accessRevision":"0","incarnation":"0"}});
        let mut req = json!({"origin":origin,"text":" x ","attachments":[]});
        let mut receipt = json!({"origin":origin,"decision":{"stage":"queuedForNextTurn",
            "deliveryId":"o","version":"1","seq":"2","headVersion":"3","stateRevision":"5","queued":2}});
        assert_eq!(
            required_followup_read(STANDALONE_FOLLOWUP, &req, 9, 7),
            Some(STANDALONE_FOLLOWUP_READ)
        );
        assert_eq!(
            required_followup_read(STANDALONE_FOLLOWUP, &req, 9, 8),
            None
        );
        assert!(followup_matches(STANDALONE_FOLLOWUP, &req, &receipt));
        assert!(followup_matches(STANDALONE_FOLLOWUP_READ, &key, &receipt));
        assert!(!followup_matches(MATTER_FOLLOWUP_READ, &key, &receipt));
        assert!(standalone_query(&req).is_none());
        assert!(standalone_query(&json!({"subject":task,"operationId":"o"})).is_none());
        req["text"] = json!("x");
        assert!(standalone_request(&req).is_none());
        req["text"] = json!(" x ");
        req["origin"]["sender"] = json!({"source":"localOwner","writer":"w"});
        assert!(standalone_request(&req).is_none());
        receipt["decision"]["deliveryId"] = json!("other");
        assert!(!followup_matches(STANDALONE_FOLLOWUP_READ, &key, &receipt));
    }
}
