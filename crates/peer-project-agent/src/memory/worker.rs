//! A delegation freezes only parent-project references. Text is resolved
//! afresh and stays in the model request, outside the conversation history.
use super::{MemoryStore, migration, policy::PolicyGate, proposal, search};
use crate::{ProjectError, now_iso, parse_iso_ms};
use peer_protocol::memory::{MemoryRef, MemoryScopeKey};
use peer_store::memory_governance::{SnapshotPayload, SnapshotRecord};
use serde_json::{Value, json};
use std::path::Path;

pub(crate) fn freeze(
    home: &Path,
    ws: &str,
    path: &Path,
    query: &str,
    plan: &str,
    session: &str,
) -> Result<Option<(String, u64)>, ProjectError> {
    let admission = PolicyGate::open(home, ws)?;
    let policy = &admission.1;
    if !proposal::available(policy) || super::is_global_bot(home, ws) {
        return Ok(None);
    }
    let scope = MemoryScopeKey::project(ws).map_err(|e| ProjectError::code(e.as_str()))?;
    let db = migration::open_memory_governance(home)?;
    let now = parse_iso_ms(&now_iso()).unwrap_or_default();
    let pairs: Vec<(MemoryRef, String)> = if policy.allows_legacy_read() {
        MemoryStore::new(home)
            .search_admitted_in(
                &admission,
                query,
                path.to_str().unwrap_or_default(),
                usize::MAX,
            )?
            .into_iter()
            .filter(|m| m.workspace_id.as_deref() == Some(ws) && m.kind != "user_profile")
            .filter_map(|m| Some((crate::matter::memory::legacy_ref(&m)?, m.text)))
            .collect()
    } else {
        search::published(home, path, policy, query, 8, true)?
            .into_iter()
            .filter(|v| v["kind"] != "user_profile")
            .filter_map(|v| {
                Some((
                    serde_json::from_value(v["reference"].clone()).ok()?,
                    v["text"].as_str()?.to_string(),
                ))
            })
            .collect()
    };
    let mut entries = Vec::new();
    let mut refs = Vec::new();
    for (reference, text) in pairs {
        if reference.scope_key != scope {
            continue;
        }
        entries.push(json!({"ref":reference,"text":text}));
        if render(&entries).len() > 800 {
            entries.pop();
            continue;
        }
        refs.push(reference);
        if refs.len() == 8 {
            break;
        }
    }
    let id = format!("snap-{}", uuid::Uuid::new_v4());
    db.freeze_snapshot(
        &SnapshotRecord {
            id: id.clone(),
            workspace: scope.clone(),
            plan_id: plan.into(),
            session_id: session.into(),
            revocation_epoch: db
                .revocation_epoch(&scope)
                .map_err(|e| ProjectError::code(e.as_str()))?,
            payload: SnapshotPayload {
                refs: refs.clone(),
                data: json!({"epoch":policy.policy_epoch}),
            },
            created_ms: now,
        },
        &|| false,
    )
    .map_err(|e| ProjectError::code(e.as_str()))?;
    if policy.allows_legacy_read() {
        let _writer = migration::legacy_write_guard(home)?;
        super::snapshot::append_snapshot(
            home,
            ws,
            &super::MemorySnapshot {
                snapshot_id: id.clone(),
                item_ids: refs.into_iter().map(|r| r.id).collect(),
                items: vec![],
                created_at: now_iso(),
                policy_epoch: Some(policy.policy_epoch),
            },
        )?;
    }
    Ok(Some((id, policy.policy_epoch)))
}

fn render(entries: &[Value]) -> String {
    json!({"delegated.memory":entries}).to_string()
}

pub(crate) fn resolve(
    home: &Path,
    ws: &str,
    path: &Path,
    plan: &str,
    session: &str,
    id: &str,
) -> Result<(PolicyGate, String), ProjectError> {
    let (gate, policy) = PolicyGate::open(home, ws)?;
    let denied = || ProjectError::code("worker_memory_unavailable");
    let scope = crate::bot_memory_scope(home, ws)?;
    let db = proposal::existing_governance(home)?;
    let frozen = db
        .snapshot(&scope, id)
        .map_err(|_| denied())?
        .ok_or_else(denied)?;
    if frozen.plan_id != plan || frozen.session_id != session {
        return Err(denied());
    }
    if frozen.payload.refs.is_empty() {
        return Ok((gate, String::new()));
    }
    if !proposal::available(&policy)
        || frozen.payload.data["epoch"] != policy.policy_epoch
        || !proposal::refs_current(home, ws, path, &frozen.payload.refs)
    {
        return Err(denied());
    }
    crate::matter::MatterService::new(home)
        .admits_memory(&frozen.payload.refs)
        .map_err(|_| denied())?;
    let mut entries = Vec::new();
    for r in frozen.payload.refs {
        if r.scope_key != scope || scope.workspace_id().is_none() {
            return Err(denied());
        }
        let text = if policy.allows_legacy_read() {
            MemoryStore::new(home)
                .get(Some(ws), &r.id)
                .filter(|m| {
                    m.kind != "user_profile"
                        && crate::matter::memory::legacy_ref(m).as_ref() == Some(&r)
                })
                .ok_or_else(denied)?
                .text
        } else {
            let source = peer_store::memory_markdown::MemoryMarkdown::open(
                home,
                scope.clone(),
                Some(path),
                &db,
            )
            .map_err(|_| denied())?;
            let doc = source
                .read_topic(
                    &r.id,
                    Some(&r.revision),
                    parse_iso_ms(&now_iso()).ok_or_else(denied)?,
                )
                .map_err(|_| denied())?;
            if doc.metadata.kind.as_str() == "user_profile" {
                return Err(denied());
            }
            doc.body().to_string()
        };
        entries.push(json!({"ref":r,"text":text}));
    }
    let data = render(&entries);
    if data.len() > 800 {
        return Err(denied());
    }
    Ok((gate, data))
}
