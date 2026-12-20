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
    store
        .read::<_, MatterStoreError>(ws, |read| {
            let Some(read) = read else {
                return Ok(q
                    .matter_id
                    .as_ref()
                    .map(|_| Err(ProjectError::code(OUT_OF_SCOPE))));
            };
            let matter = match session {
                Some(id) => read.coordination_matter(id)?,
                None => q.matter_id.clone(),
            };
            let Some(matter) = matter else {
                return Ok(None);
            };
            let bot = profile
                .registration_id
                .as_deref()
                .ok_or(MatterStoreError::NotFound)?;
            let count = read.coordination_count(bot, &matter, session, q.follow_up_epoch)?;
            let doc = read.get(&matter)?;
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
            let cursor = match q
                .before_cursor
                .as_deref()
                .map(|v| parse_cursor(v, &scope, count))
                .transpose()
            {
                Ok(c) => c,
                Err(e) => return Ok(Some(Err(e))),
            };
            let through = cursor.as_ref().map_or(count, |c| c.through);
            let before = cursor.map_or(count.saturating_add(1), |c| c.before);
            let mut rows = read.coordination_page(
                bot,
                &matter,
                session,
                q.follow_up_epoch,
                before,
                u16::from(limit) + 1,
            )?;
            let more = rows.len() > usize::from(limit);
            rows.truncate(usize::from(limit));
            let next_cursor = if more {
                rows.last()
                    .and_then(|r| r["position"].as_u64())
                    .map(|n| encode_cursor(scope, through, n))
            } else {
                None
            };
            Ok(Some(
                rows.iter()
                    .rev()
                    .map(|r| item(r, &matter, visible))
                    .collect::<Result<Vec<_>, _>>()
                    .map(|items| CoordinationLogPage {
                        items,
                        next_cursor,
                        high_watermark: through.to_string(),
                    }),
            ))
        })
        .map_err(|e| match e {
            MatterStoreError::NotFound => ProjectError::code(OUT_OF_SCOPE),
            _ => unavailable(e),
        })?
        .transpose()
}
fn item(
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
