//! One explicit, registered desktop retry. The action points to the original
//! store record, never to text supplied by the client.
use super::{db, projection::Main};
use crate::{
    NativeProjectHost,
    attachments::{read_verified_attachment_bytes, restored_upload},
    input_queue::ProjectInput,
};
use peer_protocol::projection::{ActionSubject, AttemptState, ReadProjectionV1Response};
use serde_json::Value;
use std::{collections::HashSet, path::Path};

fn complete(home: &Path, ws: &str, message: &Value) -> bool {
    let Ok(row) = serde_json::from_value::<ProjectInput>(message.clone()) else {
        return false;
    };
    if !row.thread_target.is_main()
        || row.workspace_id != ws
        || row.surface != "desktop"
        || row.input_id.trim().is_empty()
        || row.answer_to.is_some()
        || row.history_ref.is_some()
        || row.history_snapshot_id.is_some()
        || row.history_confirmed.is_some()
        || !row.quote_refs.is_empty()
        || !row.anchor_refs.is_empty()
        || !row.attachment_refs.is_empty()
        || !row.task_refs.is_empty()
        || row.resource_feedback.is_some()
    {
        return false;
    }
    let parts = row.attachments.as_deref().unwrap_or_default();
    if parts.is_empty() {
        return !row.text.trim().is_empty();
    }
    let mut ids = HashSet::new();
    parts.iter().all(|p| {
        if p["sourceKind"] != "user_upload"
            || p["id"]
                .as_str()
                .is_none_or(|id| id.trim().is_empty() || !ids.insert(id))
            || p["name"].as_str().is_none_or(|name| name.trim().is_empty())
        {
            return false;
        }
        // The outbox verifies the ordered metadata. Locations and thumbnails
        // are never evidence of bytes. Only the immutable workspace blob is read.
        match p["kind"].as_str() {
            Some("image") if p.get("blobDigest").is_some() => {
                p.get("dataUrl").is_none()
                    && p.get("url").is_none()
                    && read_verified_attachment_bytes(home, ws, p).is_ok_and(|(_, bytes)| {
                        !bytes.is_empty() && p["size"] == bytes.len() as u64
                    })
            }
            Some("image") => restored_upload(p).is_ok_and(|normalized| normalized == *p),
            Some("text") => {
                p["text"]
                    .as_str()
                    .is_some_and(|v| p["size"] == v.len() as u64)
                    && restored_upload(p).is_ok_and(|normalized| normalized == *p)
            }
            _ => false,
        }
    })
}

pub(super) fn allowed(
    host: &NativeProjectHost,
    main: Main<'_>,
    a: &db::InputAdmission,
    msg: &Value,
) -> bool {
    a.bot == main.bot
        && complete(host.data_home(), main.workspace, msg)
        && host.revalidate_input(main.workspace, a).is_ok()
}

/// A legacy retry flag does not prove non-dispatch. Omit the affordance when
/// the immutable admission, its contents or the current owner cannot be proved.
pub fn limit_offers(
    host: &NativeProjectHost,
    k: &db::MatterKernelV10,
    main: Main<'_>,
    view: &mut ReadProjectionV1Response,
    connected: bool,
) {
    let mut allowed_ids = HashSet::new();
    for a in &mut view.attempts {
        let id = format!("retry_attempt-{}", a.attempt_id);
        let offered=connected && a.retryable && a.state==AttemptState::Failed
            && a.message_id.is_none() && a.failure.as_ref().is_some_and(|f| f.fields().retryable)
            && a.superseded_by_attempt_id.is_none() && a.action_ids.contains(&id)
            && view.actions.iter().any(|act|act.action_id==id && act.enabled && act.kind=="retry_attempt" && act.version==a.version
                && matches!(&act.subject,ActionSubject::Attempt{attempt_id} if attempt_id==&a.attempt_id))
            && i64::try_from(a.version).is_ok_and(|version|
                k.desktop_retry_available(main.workspace,main.bot,main.logical,&a.attempt_id,version,|binding,msg|
                    msg["inputId"]==a.input_id && allowed(host,main,binding,msg)).unwrap_or(false));
        a.retryable = offered;
        if offered {
            allowed_ids.insert(id);
        } else {
            a.action_ids.retain(|key| key != &id);
        }
    }
    view.actions
        .retain(|act| act.kind != "retry_attempt" || allowed_ids.contains(&act.action_id));
}
