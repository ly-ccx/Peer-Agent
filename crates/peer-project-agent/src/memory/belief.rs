//! Compare a proposed change with the version that the curator actually read.
use super::{
    CuratorCandidate, MemoryFilter, MemoryItem, MemoryStore, WriteCuratedMemoryRequest, migration,
    proposal,
};
use crate::{ProjectError, now_iso, parse_iso_ms};
use peer_protocol::memory::{
    MemoryKind, MemoryMutationStatus, MemoryProvenance, MemoryRef, MemorySourceKind, MemoryStatus,
    MemoryTrust,
};
use peer_store::memory_markdown::{
    MarkdownWrite, MemoryDetails, MemoryFrontmatter, MemoryMarkdown, QuotedSource,
};
use serde_json::json;
use std::path::Path;

pub(super) fn catalog(
    home: &Path,
    ws: &str,
    path: &Path,
    query: &str,
) -> Result<Vec<(MemoryRef, String)>, ProjectError> {
    let scope = crate::bot_memory_scope(home, ws)?;
    let store = MemoryStore::new(home);
    let mut items = Vec::new();
    if migration::memory_root_status(home) == migration::MemoryRootStatus::Legacy {
        let mut available = store.search(Some(ws), query, 8)?;
        available.extend(store.list(&MemoryFilter {
            scope: Some(if scope.workspace_id().is_some() {
                "project"
            } else {
                "user"
            }),
            workspace_id: Some(ws),
            kind: None,
            status: Some("active"),
        }));
        for m in available {
            if let Some(r) = crate::matter::memory::legacy_ref(&m)
                && r.scope_key == scope
                && !items.iter().any(|(old, _)| old == &r)
                && proposal::refs_current(home, ws, path, std::slice::from_ref(&r))
                && crate::matter::MatterService::new(home)
                    .admits_memory(std::slice::from_ref(&r))
                    .is_ok()
            {
                items.push((r, m.text));
                if items.len() == 10 {
                    break;
                }
            }
        }
    } else {
        let db = proposal::existing_governance(home)?;
        let source =
            MemoryMarkdown::open(home, scope.clone(), scope.workspace_id().map(|_| path), &db)
                .map_err(err)?;
        for name in source.topic_filenames().map_err(err)? {
            if let Ok(doc) = source.admit(&name, None, parse_iso_ms(&now_iso()).unwrap_or_default())
            {
                let text = doc.body().chars().take(1000).collect();
                items.push((doc.reference, text));
            }
        }
        let terms: Vec<_> = query.split_whitespace().map(str::to_lowercase).collect();
        items.sort_by_cached_key(|(reference, text)| {
            let text = text.to_lowercase();
            (
                std::cmp::Reverse(
                    terms
                        .iter()
                        .filter(|term| text.contains(term.as_str()))
                        .count(),
                ),
                reference.id.clone(),
            )
        });
        items.truncate(10);
    }
    Ok(items)
}

fn err(e: peer_protocol::memory::MemoryErrorCode) -> ProjectError {
    ProjectError::code(e.as_str())
}
pub(super) fn apply(
    store: &MemoryStore,
    ws: &str,
    path: &Path,
    candidate: &CuratorCandidate,
    request: &WriteCuratedMemoryRequest<'_>,
) -> Result<String, ProjectError> {
    let scope = crate::bot_memory_scope(&store.data_home, ws)?;
    if scope.workspace_id().is_none() && candidate.trust != "stated" {
        return Err(ProjectError::code("not_eligible"));
    }
    if migration::memory_root_status(&store.data_home) == migration::MemoryRootStatus::Published {
        return apply_markdown(store, path, scope, candidate, request);
    }
    let file = if scope.workspace_id().is_some() {
        store.project_file(ws)?
    } else {
        store.user_file()
    };
    let _writer = migration::legacy_write_guard(&store.data_home)?;
    let mut prior = match candidate.target_id.as_deref() {
        Some(id) => Some(
            store
                .fold_file(&file)
                .into_iter()
                .find(|m| m.id == id && m.status == "active")
                .ok_or_else(|| ProjectError::code("revision_conflict"))?,
        ),
        None => None,
    };
    let condition = candidate.applicability.as_ref().map(|a| json!(a));
    if let Some(old) = &prior {
        let reference = crate::matter::memory::legacy_ref(old)
            .ok_or_else(|| ProjectError::code("invalid_id"))?;
        if candidate.expected_revision.as_deref() != Some(reference.revision.as_str())
            || old.extra.get("applicability") != condition.as_ref()
            || old.kind != candidate.kind
        {
            return Err(ProjectError::code("revision_conflict"));
        }
        crate::matter::MatterService::new(&store.data_home)
            .admits_memory(&[reference])
            .map_err(|_| ProjectError::code("revoked"))?;
    } else {
        prior = store.fold_file(&file).into_iter().find(|m| {
            m.status == "active"
                && m.kind == candidate.kind
                && m.text.eq_ignore_ascii_case(&candidate.text)
                && m.extra.get("applicability") == condition.as_ref()
        });
    }
    let op = candidate.operation.as_deref().unwrap_or("ADD");
    if let Some(mut old) = prior {
        if op == "NOOP" || op == "ADD" {
            if !request
                .source_refs
                .iter()
                .all(|r| old.source_refs.contains(r))
            {
                old.confirmed_count = old.confirmed_count.saturating_add(1);
                extend_refs(&mut old, request);
                store.append_item(&file, &old)?;
            }
            return Ok(old.id);
        }
        if old.text == candidate.text && op == "UPDATE" {
            return Ok(old.id);
        }
        store.retire_version(&old, op)?;
        if op == "UPDATE" {
            old.text = candidate.text.clone();
            old.trust = candidate.trust.clone();
            old.updated_at = now_iso();
            extend_refs(&mut old, request);
            old.extra.insert(
                "revision".into(),
                json!(peer_protocol::memory::MemoryRevision::from_bytes(
                    old.text.as_bytes()
                )),
            );
            store.append_item(&file, &old)?;
            store.sync_index_item(Some(ws), &old);
            return Ok(old.id);
        }
        let id = peer_protocol::memory::new_memory_id();
        let mut next = old.clone();
        next.id = id.clone();
        next.text = candidate.text.clone();
        next.trust = candidate.trust.clone();
        next.extra.insert(
            "revision".into(),
            json!(peer_protocol::memory::MemoryRevision::from_bytes(
                next.text.as_bytes()
            )),
        );
        next.created_at = now_iso();
        next.updated_at = next.created_at.clone();
        next.source_refs = request.source_refs.clone();
        next.confirmed_count = 1;
        next.last_used_at = None;
        if op == "CONFLICT" {
            old.status = "conflicted".into();
            next.status = "conflicted".into();
            old.conflicts_with = Some(vec![id.clone()]);
            next.conflicts_with = Some(vec![old.id.clone()]);
            old.conflict_id = Some(id.clone());
            next.conflict_id = Some(id.clone());
        } else {
            old.status = "forgotten".into();
            old.superseded_by = Some(id.clone());
            next.extra.insert("supersedes".into(), json!([old.id]));
        }
        store.append_item(&file, &old)?;
        store.append_item(&file, &next)?;
        store.sync_index_item(Some(ws), &old);
        store.sync_index_item(Some(ws), &next);
        return Ok(id);
    }
    let item = store.write_curated_with_details(request, condition)?;
    Ok(item.id)
}
fn extend_refs(old: &mut MemoryItem, request: &WriteCuratedMemoryRequest<'_>) {
    for r in &request.source_refs {
        if old.source_refs.len() < 16 && !old.source_refs.contains(r) {
            old.source_refs.push(r.clone());
        }
    }
}

fn apply_markdown(
    store: &MemoryStore,
    path: &Path,
    scope: peer_protocol::memory::MemoryScopeKey,
    c: &CuratorCandidate,
    req: &WriteCuratedMemoryRequest<'_>,
) -> Result<String, ProjectError> {
    let db = proposal::existing_governance(&store.data_home)?;
    let source = MemoryMarkdown::open(
        &store.data_home,
        scope.clone(),
        scope.workspace_id().map(|_| path),
        &db,
    )
    .map_err(err)?;
    let at = now_iso();
    let ms = parse_iso_ms(&at).unwrap_or_default();
    let op = c.operation.as_deref().unwrap_or("ADD");
    let mut prior = None;
    for name in source.topic_filenames().map_err(err)? {
        let Ok(d) = source.admit(&name, None, ms) else {
            continue;
        };
        if c.target_id.as_deref() == Some(&d.reference.id) {
            if c.expected_revision.as_deref() != Some(d.reference.revision.as_str())
                || c.applicability != d.metadata.details.applicability
                || c.kind != d.metadata.kind.as_str()
            {
                return Err(ProjectError::code("revision_conflict"));
            }
            prior = Some((name, d));
            break;
        }
        if c.target_id.is_none()
            && c.kind == d.metadata.kind.as_str()
            && c.applicability == d.metadata.details.applicability
            && d.body().eq_ignore_ascii_case(&c.text)
        {
            if let Some(anchor) = req.anchor_message_id
                && !d
                    .metadata
                    .details
                    .sources
                    .iter()
                    .any(|s| s.reference == anchor)
            {
                db.record_attribution(&d.reference, anchor, "confirmed", ms)
                    .map_err(err)?;
            }
            return Ok(d.reference.id);
        }
    }
    if c.target_id.is_some() && prior.is_none() {
        return Err(ProjectError::code("revision_conflict"));
    }
    let kind: MemoryKind =
        serde_json::from_value(json!(c.kind)).map_err(|_| ProjectError::code("invalid_kind"))?;
    let verified = c.trust == "verified";
    let (source_kind, trust) = if verified {
        (
            MemorySourceKind::IndependentVerification,
            MemoryTrust::Verified,
        )
    } else {
        (MemorySourceKind::UserMessageSpan, MemoryTrust::Stated)
    };
    let mut provenance = MemoryProvenance::derived(source_kind, &[]);
    provenance.sources.extend(req.source_refs.iter().cloned());
    let operation = crate::sha256_json(&json!([scope, req.anchor_message_id, c]));
    let write = |name: &str,
                 m: &MemoryFrontmatter,
                 body: &str,
                 expected: Option<&peer_protocol::memory::MemoryRevision>,
                 step: u32|
     -> Result<MemoryRef, ProjectError> {
        let draft = MemoryMarkdown::encode(m, body).map_err(err)?;
        let result = source
            .write(
                &MarkdownWrite {
                    operation_id: &operation,
                    step,
                    actor_ref: req.anchor_message_id.unwrap_or("memory-curator"),
                    batch_id: None,
                    filename: name,
                    id: &m.id,
                    expected_sha256: expected,
                    approved_draft: &draft,
                    provenance: Some(&provenance),
                    occurred_ms: ms,
                },
                &|| false,
            )
            .map_err(err)?;
        if result.status != MemoryMutationStatus::Committed {
            return Err(ProjectError::code("revision_conflict"));
        }
        Ok(MemoryRef {
            scope_key: scope.clone(),
            id: m.id.clone(),
            revision: result
                .revision
                .ok_or_else(|| ProjectError::code("revision_conflict"))?,
        })
    };
    let mut metadata = MemoryFrontmatter {
        id: peer_protocol::memory::new_memory_id(),
        title: c.text.chars().take(80).collect(),
        kind,
        trust,
        status: MemoryStatus::Active,
        pinned: req.pinned,
        updated_at: at.clone(),
        expires_at: c.expires_at.clone(),
        anchors: req
            .file_anchors
            .iter()
            .flatten()
            .map(|a| a.path.clone())
            .collect(),
        details: MemoryDetails {
            topic_key: req.topic_key.map(str::to_owned),
            topic_value: req.topic_value.map(str::to_owned),
            created_at: Some(at),
            scope: Some(scope.as_str().into()),
            importance: Some(3),
            applicability: c.applicability.clone(),
            use_count: Some(0),
            correction_count: Some(0),
            sources: req
                .source_refs
                .iter()
                .map(|r| QuotedSource {
                    kind: source_kind.as_str().into(),
                    reference: r.clone(),
                    quote: c.quote.clone().unwrap_or_else(|| c.text.clone()),
                })
                .collect(),
            ..Default::default()
        },
    };
    let mut name = format!("{}.md", metadata.id);
    let mut expected = None;
    if let Some((old_name, d)) = prior {
        if op == "NOOP" {
            if let Some(anchor) = req.anchor_message_id
                && !d
                    .metadata
                    .details
                    .sources
                    .iter()
                    .any(|s| s.reference == anchor)
            {
                db.record_attribution(&d.reference, anchor, "confirmed", ms)
                    .map_err(err)?;
            }
            return Ok(d.reference.id);
        }
        if op == "UPDATE" {
            metadata.id = d.reference.id;
            metadata.details.created_at = d.metadata.details.created_at;
            metadata.pinned = d.metadata.pinned;
            expected = Some(d.reference.revision);
            name = old_name;
        } else {
            let mut old = d.metadata.clone();
            if op == "CONFLICT" {
                old.status = MemoryStatus::Conflicted;
                metadata.status = MemoryStatus::Conflicted;
            } else {
                old.status = MemoryStatus::Archived;
                metadata.details.supersedes.push(old.id.clone());
            }
            write(&old_name, &old, d.body(), Some(&d.reference.revision), 0)?;
        }
    }
    let reference = write(&name, &metadata, &c.text, expected.as_ref(), 1)?;
    if verified && metadata.status == MemoryStatus::Active {
        source
            .bind_independent_verification(&name, &reference, &req.source_refs, ms)
            .map_err(err)?;
    }
    Ok(reference.id)
}
