//! One-shot waits. Observe sources outside SQLite, then commit a conditional
//! transition, the associated revision and the delivery intent together.
pub mod clock;
pub mod github;
pub mod process;
pub mod recovery;
pub mod webhook;

use clock::{Clock, HostClock, iso};
use peer_protocol::orchestration::{
    MAX_SAFE, failure, page_cursor, page_offset, selector, valid_operation,
};
use peer_store::matter::{
    Activity, MatterRead, MatterStore, MatterStoreError as Error, MatterStoreResult as StoreResult,
    MatterVersions, MatterWrite, event_waits::EventWait,
};
use serde_json::{Value, json};
use std::path::Path;
type Reply = Result<Value, Value>;
fn invalid() -> Value {
    failure("INVALID_INPUT")
}
fn unavailable() -> Value {
    failure("SOURCE_UNAVAILABLE")
}
fn error(e: Error) -> Value {
    match e {
        Error::Schema { .. } => failure("UNSUPPORTED_VERSION"),
        Error::NotFound => failure("NOT_FOUND"),
        Error::Invalid => invalid(),
        Error::OperationConflict => failure("IDEMPOTENCY_CONFLICT"),
        Error::RevisionConflict { revision, .. } => {
            let mut v = failure("VERSION_CONFLICT");
            v["details"]["currentVersion"] = revision.into();
            v
        }
        _ => unavailable(),
    }
}
fn store(home: &Path) -> MatterStore {
    MatterStore::new(home).with_revision_hook(crate::orchestration::revision)
}
fn id<'a>(kind: &str, v: &'a Value) -> StoreResult<&'a str> {
    v.as_str()
        .and_then(|s| selector(kind, s))
        .ok_or(Error::Invalid)
}
fn matter(tx: &MatterRead<'_>, p: &Value) -> StoreResult<Option<String>> {
    let Some(raw) = p.get("matterId") else {
        return Ok(None);
    };
    let key = id("matter", raw)?;
    let doc = if let Some(n) = key.strip_prefix('#') {
        tx.get_by_number(n.parse().map_err(|_| Error::Invalid)?)?
    } else {
        tx.get(key)?
    };
    Ok(Some(doc["matterId"].as_str().ok_or(Error::Invalid)?.into()))
}
fn read(db: &MatterStore, ws: &str, principal: &str, method: &str, p: &Value) -> Reply {
    db.read(ws, |tx| -> StoreResult<Value> {
        if method == "project.wait.get" {
            let key = id("wait", &p["waitId"])?;
            return Ok(json!({"ok":true,"version":1,"wait":tx.ok_or(Error::NotFound)?.wait(key)?}));
        }
        let limit = p
            .get("limit")
            .map_or(Some(50), Value::as_u64)
            .filter(|n| (1..=100).contains(n))
            .ok_or(Error::Invalid)?;
        let status = p
            .get("status")
            .map(|v| {
                v.as_str()
                    .filter(|s| {
                        matches!(*s, "armed" | "fired" | "cancelled" | "expired" | "failed")
                    })
                    .ok_or(Error::Invalid)
            })
            .transpose()?;
        let binding = json!([method, ws, principal, p["matterId"], status]);
        let offset = page_offset(
            &binding,
            p.get("cursor")
                .map(|v| v.as_str().ok_or(Error::Invalid))
                .transpose()?,
        )
        .filter(|x| *x <= MAX_SAFE)
        .ok_or(Error::Invalid)?;
        let mut out = json!({"ok":true,"version":1,"items":[]});
        if let Some(tx) = tx {
            let m = matter(tx, p)?;
            let mut size = 0;
            for (index, w) in tx
                .waits(m.as_deref(), status, None, offset, limit as i64 + 1)?
                .into_iter()
                .enumerate()
            {
                let item = json!(w);
                size += item.to_string().len();
                if index as u64 == limit || size > 44000 {
                    out["nextCursor"] = page_cursor(&binding, offset + index as u64).into();
                    break;
                }
                out["items"].as_array_mut().unwrap().push(item);
            }
        } else if p.get("matterId").is_some() {
            return Err(Error::NotFound);
        }
        Ok(out)
    })
    .map_err(error)
}

struct Source {
    key: String,
    filter: Value,
    cursor: Value,
}
fn prepare(home: &Path, ws: &str, p: &Value) -> Result<Source, Value> {
    let f = p.get("filterJson").cloned().unwrap_or(json!({}));
    if !f.is_object() || f.to_string().len() > 8192 || p.get("once").is_some_and(|v| v != true) {
        return Err(invalid());
    }
    if ["repo", "pr", "events", "runId", "attempt"]
        .iter()
        .any(|k| p.get(k).is_some())
        && (!matches!(p["kind"].as_str(), Some("pr" | "workflow_run"))
            || p.get("filterJson").is_some())
    {
        return Err(invalid());
    }
    match p["kind"].as_str() {
        Some("timer_once") if f == json!({}) => Ok(Source {
            key: format!("timer:{}", uuid::Uuid::new_v4()),
            filter: f,
            cursor: json!({}),
        }),
        Some("process_exit") => process::prepare(home, ws, f),
        Some("webhook") => webhook::prepare(home, ws, f),
        Some("pr" | "workflow_run") => github::prepare(home, ws, p, f),
        _ => Err(invalid()),
    }
}
pub fn control(home: &Path, ws: &str, principal: &str, method: &str, p: &Value) -> Reply {
    command(home, ws, principal, method, p, &HostClock)
}

enum WriteError {
    Store(Error),
    Terminal { status: String, revision: u64 },
}

impl From<Error> for WriteError {
    fn from(e: Error) -> Self {
        Self::Store(e)
    }
}

fn command(
    home: &Path,
    ws: &str,
    principal: &str,
    method: &str,
    p: &Value,
    clock: &dyn Clock,
) -> Reply {
    let db = store(home);
    match method {
        "project.wait.list" | "project.wait.get" => return read(&db, ws, principal, method, p),
        "project.wait.create" | "project.wait.cancel" => (),
        _ => return Err(failure("UNSUPPORTED_METHOD")),
    }
    let op = p["operationId"]
        .as_str()
        .filter(|s| valid_operation(s))
        .ok_or_else(invalid)?;
    let mut normalized = p.clone();
    if let Some(fields) = normalized.as_object_mut() {
        fields.remove("workspaceId");
        fields.remove("version");
        if method == "project.wait.create" {
            fields.entry("once").or_insert(json!(true));
            if fields.get("kind").is_some_and(|k| k == "timer_once") {
                fields.entry("filterJson").or_insert(json!({}));
            }
            if let Some(by) = fields.remove("by")
                && fields.insert("deadlineAt".into(), by).is_some()
            {
                return Err(invalid());
            }
        }
    }
    normalized.sort_all_objects();
    let hash = crate::sha256_json(&json!([method, normalized]));
    let replay = |tx: &MatterRead<'_>| tx.wait_receipt(principal, op, &hash);
    if let Some(v) = db.write(ws, |tx| replay(tx)).map_err(error)? {
        return Ok(v);
    }
    let create = method == "project.wait.create";
    let deadline = match (p.get("by"), p.get("deadlineAt")) {
        (Some(v), None) | (None, Some(v)) => {
            Some(v.as_str().and_then(clock::deadline).ok_or_else(invalid)?)
        }
        (None, None) if p["kind"] != "timer_once" => None,
        _ => return Err(invalid()),
    };
    let main = crate::BotProfileStore::new(home)
        .read(ws)
        .filter(|p| p.is_active())
        .and_then(|p| p.agent_conversation_id)
        .ok_or_else(|| failure("PERMISSION_DENIED"))?;
    if p.get("conversationId").is_some_and(|c| c != &main) {
        return Err(failure("PERMISSION_DENIED"));
    }
    if create
        && (deadline.is_some_and(|d| d <= clock.now_ms())
            || p.get("matterId").is_some() != p.get("revision").is_some())
    {
        return Err(invalid());
    }
    let sequence = recovery::sequence(home, ws);
    let _guard = if create && p["kind"] != "timer_once" {
        Some(sequence.lock().map_err(|_| unavailable())?)
    } else {
        None
    };
    let source = if create {
        Some(prepare(home, ws, p)?)
    } else {
        None
    };
    let receipt = db
        .write(ws, |tx| -> Result<Value, WriteError> {
            if let Some(v) = replay(tx)? {
                return Ok(v);
            }
            let now = clock.now_ms();
            let (w, rev) = if let Some(source) = source {
                let parent = matter(tx, p)?;
                if deadline.is_some_and(|d| d <= now) {
                    return Err(Error::Invalid.into());
                }
                let w = EventWait {
                    wait_id: uuid::Uuid::new_v4().to_string(),
                    bot_id: ws.into(),
                    conversation_id: (parent.is_none() || p.get("conversationId").is_some())
                        .then_some(main),
                    matter_id: parent,
                    kind: p["kind"].as_str().ok_or(Error::Invalid)?.into(),
                    once: true,
                    filter_json: source.filter,
                    source_id: source.key,
                    cursor: source.cursor,
                    deadline_ms: deadline,
                    deadline_at: deadline.map(iso),
                    status: "armed".into(),
                    outcome_json: None,
                    created_at: iso(now),
                    updated_at: iso(now),
                    version: 1,
                };
                tx.arm_wait(&w)?;
                let rev = record(tx, &w, p.get("revision").map(version).transpose()?)?;
                (w, rev)
            } else {
                let w = tx.wait(id("wait", &p["waitId"])?)?;
                if w.version != version(&p["expectedVersion"])? {
                    return Err(Error::RevisionConflict {
                        revision: w.version,
                        brief_revision: 0,
                    }
                    .into());
                }
                if w.status != "armed" {
                    return Err(WriteError::Terminal {
                        status: w.status,
                        revision: w.version,
                    });
                }
                finish(tx, w, End::Cancel, now)?
            };
            let mut result =
                json!({"ok":true,"version":1,"operationId":op,"wait":w,"replayed":false});
            if let Some(rev) = rev {
                result["matterRevision"] = rev.into();
            }
            tx.record_wait_receipt(principal, method, &hash, &result, now)?;
            Ok(result)
        })
        .map_err(|e| {
            let mut v = match e {
                WriteError::Store(e) => error(e),
                WriteError::Terminal { status, revision } => {
                    let mut v = failure("ALREADY_TERMINAL");
                    v["details"]["status"] = status.into();
                    v["details"]["currentVersion"] = revision.into();
                    v
                }
            };
            if matches!(
                v["code"].as_str(),
                Some("VERSION_CONFLICT" | "ALREADY_TERMINAL")
            ) {
                v["details"]["handle"] = if create {
                    p["matterId"].clone()
                } else {
                    p["waitId"].clone()
                };
            }
            v
        })?;
    if receipt["replayed"] == false {
        recovery::changed(home, ws, &receipt);
    }
    Ok(receipt)
}
fn version(v: &Value) -> StoreResult<u64> {
    v.as_u64()
        .filter(|n| (1..=MAX_SAFE).contains(n))
        .ok_or(Error::Invalid)
}

enum End {
    Cancel,
    Fire(Value),
    Fail,
    Deadline,
}
fn finish(
    tx: &MatterWrite<'_>,
    mut w: EventWait,
    end: End,
    now: i64,
) -> StoreResult<(EventWait, Option<u64>)> {
    let (status, outcome) = if w.deadline_ms.is_some_and(|d| d <= now) {
        (
            "expired",
            json!({"reason":if w.kind=="timer_once"{"timer_elapsed"}else{"deadline_elapsed"}}),
        )
    } else {
        match end {
            End::Cancel => ("cancelled", json!({"reason":"cancelled"})),
            End::Fire(value) => ("fired", value),
            End::Fail => ("failed", json!({"reason":"source_unavailable"})),
            End::Deadline => return Err(Error::Invalid),
        }
    };
    w.status = status.into();
    w.outcome_json = Some(outcome);
    w.updated_at = iso(now);
    w.version += 1;
    tx.finish_wait(&w)?;
    // Background transitions still use the store's revision fence if the
    // parent has closed. Only a direct command reports a terminal target.
    let revision = record(tx, &w, None).map_err(|e| match e {
        WriteError::Store(e) => e,
        WriteError::Terminal { revision, .. } => Error::RevisionConflict {
            revision,
            brief_revision: 0,
        },
    })?;
    Ok((w, revision))
}
fn record(
    tx: &MatterWrite<'_>,
    w: &EventWait,
    expected: Option<u64>,
) -> Result<Option<u64>, WriteError> {
    let wake = matches!(w.status.as_str(), "fired" | "expired");
    let reason = format!("wait_{}", w.status);
    let outcome = w
        .outcome_json
        .as_ref()
        .and_then(|v| v["reason"].as_str())
        .unwrap_or(&reason);
    let payload = json!({
        "wakeKind":reason,"waitId":w.wait_id,"kind":w.kind,"status":w.status,
        "title":format!("{} wait:{} ({outcome})",w.kind,w.wait_id),
        "outcome":w.outcome_json
    });
    let Some(id) = &w.matter_id else {
        if wake {
            tx.enqueue_bot_wait(w, &payload)?
        }
        return Ok(None);
    };
    let mut doc = tx.get(id)?;
    let revision = version(&doc["revision"])?;
    let versions = MatterVersions {
        revision: expected.unwrap_or(revision),
        brief_revision: None,
    };
    MatterWrite::verify(&doc, versions)?;
    if let Some(status @ ("cancelled" | "delivered")) = doc["status"].as_str() {
        return Err(WriteError::Terminal {
            status: status.into(),
            revision,
        });
    }
    if revision >= MAX_SAFE {
        return Err(Error::RevisionConflict {
            revision,
            brief_revision: 0,
        }
        .into());
    }
    let activity_id = crate::sha256_json(&json!([w.bot_id, id, reason, w.wait_id]));
    tx.activity(
        id,
        &mut Activity {
            activity_id: activity_id.clone(),
            seq: 0,
            kind: "status_changed".into(),
            actor_kind: "host".into(),
            body: reason.clone(),
            payload: payload.clone(),
            operation_id: format!("{}-{}", reason, w.wait_id),
            created_at: w.updated_at.clone(),
        },
    )?;
    if wake {
        tx.enqueue(id, &activity_id, "wake_matter_thread", &payload)?;
    }
    doc["revision"] = (revision + 1).into();
    doc["updatedAt"] = json!(w.updated_at);
    doc["lastEffectiveChangeAt"] = json!(w.updated_at);
    tx.replace(id, versions, &doc)?;
    Ok(Some(revision + 1))
}

#[cfg(test)]
mod tests;
