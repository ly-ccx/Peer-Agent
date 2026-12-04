//! Published records exposed through the same scoped Markdown admission as model reads.
use super::{policy::EffectiveMemoryPolicy, proposal};
use crate::{ProjectError, bot_memory_scope, now_iso, parse_iso_ms};
use peer_protocol::memory::{
    MemoryErrorCode, MemoryMutationStatus, MemoryProvenance, MemoryRef, MemoryScopeKey,
    MemorySourceKind, MemoryTrust,
};
use peer_store::{
    memory_governance::MemoryGovernance,
    memory_markdown::{MarkdownWrite, MemoryDocument, MemoryMarkdown, QuotedSource},
};
use serde_json::{Value, json};
use std::path::Path;

fn error(e: MemoryErrorCode) -> ProjectError {
    ProjectError::code(e.as_str())
}

pub(super) fn row(doc: &MemoryDocument, db: &MemoryGovernance) -> Result<Value, ProjectError> {
    let m = &doc.metadata;
    let (uses, last, corrected) = db.usage(&doc.reference).map_err(error)?;
    let last_used = last
        .and_then(|ms| {
            time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000).ok()
        })
        .and_then(crate::format_iso)
        .or_else(|| m.details.last_used_at.clone());
    let scope = if doc.reference.scope_key.workspace_id().is_some() {
        "project"
    } else {
        "user"
    };
    Ok(json!({
        "id":m.id,"scope":scope,"workspaceId":doc.reference.scope_key.workspace_id(),
        "kind":m.kind,"trust":m.trust,"status":m.status,"text":doc.body(),
        "pinned":m.pinned,"revision":doc.reference.revision,"reference":doc.reference,
        "createdAt":m.details.created_at.as_ref().unwrap_or(&m.updated_at),"updatedAt":m.updated_at,
        "importance":m.details.importance,"useCount":m.details.use_count.unwrap_or_default().saturating_add(uses),
        "lastUsedAt":last_used,"correctionCount":m.details.correction_count.unwrap_or_default().saturating_add(corrected),
        "confirmedCount":1+db.confirmations(&doc.reference).map_err(error)?,
        "sources":m.details.sources,"supersedes":m.details.supersedes,"applicability":m.details.applicability,
        "sourceRefs":m.details.sources.iter().map(|s|s.reference.as_str()).collect::<Vec<_>>()
    }))
}

/// Resolve reply detail references under the same ID/SHA and denial fences
/// that protect a model send. Historical ID-only rows retain their display API.
pub fn legacy_reply_rows(
    home: &Path,
    items: Vec<super::MemoryItem>,
    params: &Value,
) -> Result<Vec<Value>, ProjectError> {
    let wanted: Option<Vec<MemoryRef>> = params
        .get("references")
        .map(|v| serde_json::from_value(v.clone()))
        .transpose()
        .map_err(|_| ProjectError::code("invalid_reference"))?;
    let now = parse_iso_ms(&now_iso()).unwrap_or_default();
    let items: Vec<_> = items
        .into_iter()
        .filter_map(|item| crate::matter::memory::legacy_ref(&item).map(|r| (r, item)))
        .collect();
    let missing = |file: &str| {
        std::fs::symlink_metadata(home.join("project-runtime").join(file))
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    };
    let usage =
        if items.is_empty() || missing("memory-governance.sqlite") && missing("memory-purge.key") {
            None
        } else {
            let refs = items.iter().map(|(r, _)| r.clone()).collect::<Vec<_>>();
            Some(
                proposal::existing_governance(home)?
                    .legacy_page_usage(&refs)
                    .map_err(error)?,
            )
        };
    let mut rows = Vec::new();
    for (r, item) in items {
        if wanted
            .as_ref()
            .is_some_and(|refs| !refs.contains(&r) || !super::is_effective_memory(&item, now))
        {
            continue;
        }
        if (wanted.is_some() || item.status == "active")
            && usage.as_ref().is_some_and(|facts| !facts.contains_key(&r))
        {
            continue;
        }
        let mut row = json!(item);
        row["revision"] = json!(r.revision);
        if let Some(&(uses, last, corrections)) = usage.as_ref().and_then(|facts| facts.get(&r)) {
            row["useCount"] = json!(uses);
            if let Some(last) = last
                .and_then(|t| {
                    time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(t) * 1_000_000).ok()
                })
                .and_then(crate::format_iso)
            {
                row["lastUsedAt"] = json!(last);
            }
            row["correctionCount"] = json!(corrections);
        }
        rows.push(row);
    }
    Ok(rows)
}

pub fn records(
    home: &Path,
    path: &Path,
    policy: &EffectiveMemoryPolicy,
    params: &Value,
) -> Result<Vec<Value>, ProjectError> {
    if !proposal::available(policy) || policy.allows_legacy_read() {
        return Err(ProjectError::code("memory_disabled"));
    }
    let db = proposal::existing_governance(home)?;
    let owner = bot_memory_scope(home, &policy.workspace_id)?;
    let query = params["query"].as_str().map(str::to_lowercase);
    let wanted: Option<Vec<MemoryRef>> = params
        .get("references")
        .map(|v| serde_json::from_value(v.clone()))
        .transpose()
        .map_err(|_| ProjectError::code("invalid_reference"))?;
    let now = parse_iso_ms(&now_iso()).unwrap_or_default();
    let mut hits = Vec::new();
    for scope in [
        Some(owner.clone()),
        owner.workspace_id().map(|_| MemoryScopeKey::global()),
    ]
    .into_iter()
    .flatten()
    {
        let store =
            MemoryMarkdown::open(home, scope.clone(), scope.workspace_id().map(|_| path), &db)
                .map_err(error)?;
        for name in store.topic_filenames().map_err(error)? {
            let doc = match store.admit(&name, None, now) {
                Ok(doc) => doc,
                Err(health) => {
                    if params["includeInactive"] == true
                        && scope == owner
                        && wanted.is_none()
                        && ["ids", "kind", "trust", "status", "query"]
                            .iter()
                            .all(|key| params.get(key).is_none())
                        && let Some(item) =
                            store.inactive_locator(&name, health.code).map_err(error)?
                    {
                        hits.push(json!({"id":item.reference.id,"text":item.reference.id,"revision":item.reference.revision,
                            "scope":if scope.workspace_id().is_some() {"project"} else {"user"},
                            "status":item.status,"kind":item.kind,"trust":item.trust}));
                    }
                    continue;
                }
            };
            if wanted
                .as_ref()
                .is_some_and(|refs| !refs.contains(&doc.reference))
                || params["ids"]
                    .as_array()
                    .is_some_and(|ids| !ids.iter().any(|id| id == &doc.reference.id))
                || params["kind"]
                    .as_str()
                    .is_some_and(|k| k != doc.metadata.kind.as_str())
                || params["trust"]
                    .as_str()
                    .is_some_and(|t| t != doc.metadata.trust.as_str())
                || params["status"]
                    .as_str()
                    .is_some_and(|s| s != doc.metadata.status.as_str())
                || query.as_ref().is_some_and(|q| {
                    !doc.body().to_lowercase().contains(q)
                        && !doc.metadata.title.to_lowercase().contains(q)
                })
            {
                continue;
            }
            hits.push(row(&doc, &db)?);
        }
    }
    hits.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    if query.is_some() {
        hits.truncate(params["limit"].as_u64().unwrap_or(10).clamp(1, 50) as usize);
    }
    Ok(hits)
}

pub fn edit(
    home: &Path,
    path: &Path,
    policy: &EffectiveMemoryPolicy,
    params: &Value,
) -> Result<Value, ProjectError> {
    if !proposal::available(policy) || policy.allows_legacy_read() {
        return Err(ProjectError::code("memory_disabled"));
    }
    let id = params["id"]
        .as_str()
        .ok_or_else(|| ProjectError::code("invalid_input"))?;
    let text = params["text"]
        .as_str()
        .map(str::trim)
        .filter(|t| !t.is_empty() && t.chars().count() <= 2000)
        .ok_or_else(|| ProjectError::code("invalid_input"))?;
    let expected = params["expectedRevision"]
        .as_str()
        .ok_or_else(|| ProjectError::code("revision_required"))?;
    let db = proposal::existing_governance(home)?;
    let scope = bot_memory_scope(home, &policy.workspace_id)?;
    let store = MemoryMarkdown::open(home, scope.clone(), scope.workspace_id().map(|_| path), &db)
        .map_err(error)?;
    let at = now_iso();
    let ms = parse_iso_ms(&at).unwrap_or_default();
    for name in store.topic_filenames().map_err(error)? {
        let Ok(old) = store.admit(&name, None, ms) else {
            continue;
        };
        if old.reference.id != id {
            continue;
        }
        if old.reference.revision.as_str() != expected {
            return Err(ProjectError::code("revision_conflict"));
        }
        let op = crate::sha256_json(&json!(["edit", old.reference, text]));
        let mut m = old.metadata;
        m.trust = MemoryTrust::Stated;
        m.updated_at = at;
        m.details.sources.push(QuotedSource {
            kind: "local_user_edit".into(),
            reference: op.clone(),
            quote: text.into(),
        });
        let (uses, last, corrections) = db.usage(&old.reference).map_err(error)?;
        m.details.use_count = Some(m.details.use_count.unwrap_or_default().saturating_add(uses));
        m.details.correction_count = Some(
            m.details
                .correction_count
                .unwrap_or_default()
                .saturating_add(corrections),
        );
        if let Some(ms) = last {
            m.details.last_used_at =
                time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
                    .ok()
                    .and_then(crate::format_iso);
        }
        let draft = MemoryMarkdown::encode(&m, text).map_err(error)?;
        let provenance = MemoryProvenance::derived(MemorySourceKind::LocalUserEdit, &[]);
        let receipt = store
            .write(
                &MarkdownWrite {
                    operation_id: &op,
                    step: 0,
                    batch_id: None,
                    actor_ref: "local-user",
                    filename: &name,
                    id,
                    expected_sha256: Some(&old.reference.revision),
                    approved_draft: &draft,
                    provenance: Some(&provenance),
                    occurred_ms: ms,
                },
                &|| false,
            )
            .map_err(error)?;
        if receipt.status != MemoryMutationStatus::Committed {
            return Err(ProjectError::code("revision_conflict"));
        }
        let doc = store
            .admit(&name, Some(id), ms)
            .map_err(|e| error(e.code))?;
        db.record_attribution(&doc.reference, &op, "user_corrected", ms)
            .map_err(error)?;
        return Ok(
            json!({"ok":true,"item":row(&doc,&db)?,"previousRevision":old.reference.revision}),
        );
    }
    Err(ProjectError::code("not_found"))
}

pub(crate) fn refs(rows: &[Value]) -> Vec<MemoryRef> {
    rows.iter()
        .filter_map(|r| serde_json::from_value(r["reference"].clone()).ok())
        .collect()
}
