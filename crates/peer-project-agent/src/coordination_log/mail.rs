//! A bound session must never fall through to the independent journal.
use super::*;
use peer_store::matter::{MatterStore, MatterStoreError};
fn unavailable(_: impl Sized) -> ProjectError {
    ProjectError::code("coordination_read_recovering")
}
pub(super) fn read(
    home: &Path,
    profile: &BotProfile,
    q: &CoordinationLogQuery,
) -> Result<Option<CoordinationLogPage>, ProjectError> {
    let store = MatterStore::new(home);
    let ws = &q.workspace_id;
    let session = q.session_id.as_deref();
    let limit = q.limit.unwrap_or(20);
    // Only a bounded page hint. Authenticate the cursor against the scope
    // and high watermark from the same transaction before exposing any row.
    let hint = q
        .before_cursor
        .as_deref()
        .filter(|v| v.len() <= 400)
        .and_then(|v| v.rsplit_once('.'))
        .and_then(|(raw, _)| URL_SAFE_NO_PAD.decode(raw).ok())
        .and_then(|bytes| serde_json::from_slice::<Cursor>(&bytes).ok())
        .map(|c| c.before);
    let bot = profile.registration_id.clone();
    let page = store
        .query(
            ws,
            peer_store::matter::MatterQuery::mailbox(
                bot.clone(),
                q.matter_id.clone(),
                q.session_id.clone(),
                q.follow_up_epoch,
                hint,
                u16::from(limit) + 1,
            ),
        )
        .map_err(|e| match e {
            MatterStoreError::NotFound => ProjectError::code(OUT_OF_SCOPE),
            _ => unavailable(e),
        })?;
    let (matter, count, doc, mut rows) = match page {
        None if q.matter_id.is_some() => return Err(ProjectError::code(OUT_OF_SCOPE)),
        None | Some(None) => return Ok(None),
        Some(Some(page)) => page,
    };
    let visible = doc["historyWithheld"] != true
        && doc["status"] != "cancelled"
        && doc["cancelSettling"] != true;
    let scope = digest(&json!([
        "worker_mailbox",
        ws,
        bot,
        matter,
        session,
        q.follow_up_epoch,
        visible
    ]));
    let cursor = q
        .before_cursor
        .as_deref()
        .map(|v| parse_cursor(v, &scope, count))
        .transpose()?;
    let through = cursor.as_ref().map_or(count, |c| c.through);
    let more = rows.len() > usize::from(limit);
    rows.truncate(usize::from(limit));
    let next_cursor = if more {
        rows.last()
            .and_then(|r| r["position"].as_u64())
            .map(|n| encode_cursor(scope, through, n))
    } else {
        None
    };
    rows.iter()
        .rev()
        .map(|r| item(r, &matter, visible))
        .collect::<Result<Vec<_>, _>>()
        .map(|items| {
            Some(CoordinationLogPage {
                items,
                next_cursor,
                high_watermark: through.to_string(),
            })
        })
}
pub(super) fn item(
    row: &Value,
    matter: &str,
    visible: bool,
) -> Result<CoordinationExchangeItem, ProjectError> {
    let body = &row["body"];
    let (kind, actor, key) = match row["kind"].as_str() {
        Some("question") => ("question", "worker", "question"),
        Some("answer") => ("parent_answer", "parent", "answer"),
        Some("notice") => ("notice", "worker", "notice"),
        Some("escalation") => ("escalated", "host", "reason"),
        _ => return Err(ProjectError::code("UPGRADE_REQUIRED")),
    };
    let id = |seq: &Value| digest(&json!([row["run"], row["epoch"], seq]));
    let item_id = id(&row["seq"]);
    let request = match kind {
        "question" => Some(item_id.clone()),
        "parent_answer" => Some(id(&row["reply"])),
        _ => None,
    };
    let at =
        chrono::DateTime::from_timestamp_millis(row["at"].as_i64().ok_or_else(|| unavailable(()))?)
            .ok_or_else(|| unavailable(()))?;
    let text = body[key]
        .as_str()
        .or_else(|| body["summary"].as_str())
        .or_else(|| body["text"].as_str())
        .unwrap_or_default();
    let mut entry = if body["exchange"].is_object() {
        body["exchange"].clone()
    } else {
        json!({
            "kind":kind,"actorRole":actor,"occurredAt":at.to_rfc3339(),"itemId":item_id,"requestId":request,
            "noticeId":(kind=="notice").then_some(&item_id),"sessionId":row["session"],"matterId":matter,"followUpEpoch":row["epoch"],
            "relatedItemIds":[],"summary":crate::redact_shell_output(text),"disposition":row["state"]
        })
    };
    if entry["sessionId"] != row["session"]
        || entry["matterId"] != matter
        || entry["followUpEpoch"] != row["epoch"]
    {
        return Err(unavailable(()));
    }
    entry["seq"] = json!(row["position"].to_string());
    let sensitive = !visible
        || coordination_payload_sensitive(&entry)
        || crate::memory_secret_reason(text).is_some();
    let mut parsed: CoordinationExchangeItem =
        serde_json::from_value(entry).map_err(unavailable)?;
    parsed.artifact_refs.clear();
    if sensitive {
        parsed.summary = "[Content unavailable]".into();
        parsed.options.clear();
        parsed.detail = None;
    }
    Ok(parsed)
}
