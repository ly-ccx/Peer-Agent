//! Deterministic, owner-scoped upkeep. Expiry exits the active layer;
//! stale and duplicate findings are review proposals with versioned lineage.
use super::{MemoryFilter, MemoryStore, migration, policy::EffectiveMemoryPolicy};
use crate::{ProjectError, bot_memory_scope, parse_iso_ms};
use peer_protocol::memory::{MemoryErrorCode, MemoryMutationStatus, MemoryRef, MemoryStatus};
use peer_store::{
    memory_governance::{CandidateChannel, CandidateRecord, CandidateState, MemoryGovernance},
    memory_markdown::{MarkdownWrite, MemoryMarkdown},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

fn err(e: MemoryErrorCode) -> ProjectError {
    ProjectError::code(e.as_str())
}
struct Entry {
    reference: MemoryRef,
    text: String,
    topic: String,
    sources: Value,
    applicability: Value,
    stale: bool,
}
fn normalized(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}
fn similar(a: &str, b: &str) -> bool {
    let a = normalized(a);
    let b = normalized(b);
    if a == b {
        return true;
    }
    let grams = |s: &str| {
        s.chars()
            .collect::<Vec<_>>()
            .windows(3)
            .map(|w| (w[0], w[1], w[2]))
            .collect::<BTreeSet<_>>()
    };
    let (a, b) = (grams(&a), grams(&b));
    !a.is_empty() && a.intersection(&b).count() * 10 >= a.union(&b).count() * 9
}

fn active_rows(store: &MemoryStore, ws: &str, project: bool) -> Vec<super::MemoryItem> {
    store.list(&MemoryFilter {
        scope: Some(if project { "project" } else { "user" }),
        workspace_id: Some(ws),
        kind: None,
        status: Some("active"),
    })
}

fn due(count: usize, previous: Option<(i64, usize)>, now: i64) -> bool {
    count > 0
        && !previous.is_some_and(|(t, n)| now.saturating_sub(t) < 7 * 86400000 && count < n + 20)
}

pub(crate) fn has_due_work(
    home: &Path,
    policy: &EffectiveMemoryPolicy,
    now: i64,
) -> Result<bool, ProjectError> {
    let ws = &policy.workspace_id;
    let scope = bot_memory_scope(home, ws)?;
    let count = if policy.allows_legacy_read() {
        active_rows(&MemoryStore::new(home), ws, scope.workspace_id().is_some()).len()
    } else {
        MemoryMarkdown::existing_topic_count(home, &scope).map_err(err)?
    };
    if count == 0 {
        return Ok(false);
    }
    let previous = migration::open_governance_for_read(home)?
        .map(|db| db.last_consolidation(&scope).map_err(err))
        .transpose()?
        .flatten();
    Ok(due(count, previous, now))
}

pub fn run(
    home: &Path,
    path: &Path,
    policy: &EffectiveMemoryPolicy,
    now: i64,
    manual: bool,
) -> Result<Value, ProjectError> {
    if !policy.allows_curation() {
        return Err(ProjectError::code("curation_disabled"));
    }
    let ws = &policy.workspace_id;
    let scope = bot_memory_scope(home, ws)?;
    let db = migration::open_memory_governance(home)?;
    let legacy = policy.allows_legacy_read();
    let store = MemoryStore::new(home);
    let source = MemoryMarkdown::open(home, scope.clone(), scope.workspace_id().map(|_| path), &db)
        .map_err(err)?;
    let rows = if legacy {
        active_rows(&store, ws, scope.workspace_id().is_some())
    } else {
        vec![]
    };
    let topics = if legacy {
        vec![]
    } else {
        source.topic_filenames().map_err(err)?
    };
    let count = rows.len() + topics.len();
    let previous = db.last_consolidation(&scope).map_err(err)?;
    if !manual && !due(count, previous, now) {
        return Ok(json!({"ok":true,"skipped":"not_due"}));
    }
    let batch = format!("sleep-{}", uuid::Uuid::new_v4());
    let mut expired = 0;
    let mut entries = vec![];
    let rows = rows
        .into_iter()
        .filter_map(|item| {
            let reference =
                crate::matter::memory::legacy_ref(&item).filter(|r| r.scope_key == scope)?;
            Some((reference, item))
        })
        .collect::<Vec<_>>();
    // Resolve eligibility and usage in one snapshot. Opening SQLite and
    // preparing the same reads for each row stalls the policy writer.
    let refs = rows
        .iter()
        .map(|(reference, _)| reference.clone())
        .collect::<Vec<_>>();
    let usage = if refs.is_empty() {
        Default::default()
    } else {
        db.legacy_page_usage(&refs).map_err(err)?
    };
    for (reference, item) in rows {
        let Some(&(uses, last, _)) = usage.get(&reference) else {
            continue;
        };
        if item
            .expires_at
            .as_deref()
            .and_then(super::expiry_ms)
            .is_some_and(|t| t <= now)
        {
            db.record_expiry(&reference, &batch, now, &json!(&item))
                .map_err(err)?;
            store.mark_maintained(ws, &item.id, Some("expired"), None, "expired")?;
            expired += 1;
            continue;
        }
        let old = last
            .or_else(|| parse_iso_ms(item.last_used_at.as_ref().unwrap_or(&item.created_at)))
            .is_some_and(|t| now.saturating_sub(t) >= super::INFERRED_STALE_MS);
        entries.push(Entry {
            reference,
            topic: item.topic_key.unwrap_or_default(),
            text: item.text,
            sources: json!(item.source_refs),
            applicability: item.extra.get("applicability").cloned().unwrap_or_default(),
            stale: old
                && uses == 0
                && item.extra.get("useCount").and_then(Value::as_u64) == Some(0)
                && item
                    .extra
                    .get("importance")
                    .and_then(Value::as_u64)
                    .is_some_and(|n| n <= 2)
                && !item.pinned
                && item.kind != "responsibility",
        });
    }
    for name in topics {
        let Ok(doc) = source.inspect(&name, None, now) else {
            continue;
        };
        if doc.metadata.status != MemoryStatus::Active {
            continue;
        }
        let body = doc.body().to_string();
        let mut m = doc.metadata;
        if m.expires_at
            .as_deref()
            .and_then(super::expiry_ms)
            .is_some_and(|t| t <= now)
        {
            m.status = MemoryStatus::Archived;
            let draft = MemoryMarkdown::encode(&m, &body).map_err(err)?;
            let receipt = source
                .write(
                    &MarkdownWrite {
                        operation_id: &batch,
                        step: expired,
                        batch_id: Some(&batch),
                        actor_ref: "memory-maintenance",
                        filename: &name,
                        id: &m.id,
                        expected_sha256: Some(&doc.reference.revision),
                        approved_draft: &draft,
                        provenance: None,
                        occurred_ms: now,
                    },
                    &|| false,
                )
                .map_err(err)?;
            if receipt.status != MemoryMutationStatus::Committed {
                return Err(ProjectError::code("revision_conflict"));
            }
            expired += 1;
            continue;
        }
        let (uses, last, _) = db.usage(&doc.reference).map_err(err)?;
        let old = last
            .or_else(|| {
                parse_iso_ms(
                    m.details
                        .last_used_at
                        .as_ref()
                        .or(m.details.created_at.as_ref())
                        .unwrap_or(&m.updated_at),
                )
            })
            .is_some_and(|t| now.saturating_sub(t) >= super::INFERRED_STALE_MS);
        entries.push(Entry {
            reference: doc.reference,
            topic: m.title,
            text: body,
            sources: json!(m.details.sources),
            applicability: json!(m.details.applicability),
            stale: old
                && uses == 0
                && m.details.use_count == Some(0)
                && m.details.importance.is_some_and(|n| n <= 2)
                && !m.pinned
                && m.kind.as_str() != "responsibility",
        });
    }
    entries.sort_by(|a, b| a.reference.id.cmp(&b.reference.id));
    let mut groups = BTreeMap::<(String, String), Vec<&Entry>>::new();
    let mut proposed = 0;
    for e in &entries {
        if e.stale {
            proposed += propose(&db, "stale", &[e], &batch, now)?;
        }
        let topic = normalized(&e.topic);
        if !topic.is_empty() {
            groups
                .entry((topic, e.applicability.to_string()))
                .or_default()
                .push(e);
        }
    }
    for group in groups.into_values() {
        let mut remaining = group;
        while let Some((&seed, rest)) = remaining.split_first() {
            let (mut duplicates, others): (Vec<_>, Vec<_>) = rest
                .iter()
                .copied()
                .partition(|e| similar(&seed.text, &e.text));
            remaining = others;
            if !duplicates.is_empty() {
                duplicates.insert(0, seed);
                proposed += propose(&db, "merge", &duplicates, &batch, now)?;
            }
        }
    }
    db.complete_consolidation(&scope, &batch, now, count)
        .map_err(err)?;
    Ok(json!({"ok":true,"batchId":batch,"expired":expired,"proposed":proposed}))
}
fn propose(
    db: &MemoryGovernance,
    kind: &str,
    entries: &[&Entry],
    batch: &str,
    now: i64,
) -> Result<u32, ProjectError> {
    let scope = &entries[0].reference.scope_key;
    let refs: Vec<_> = entries.iter().map(|e| e.reference.clone()).collect();
    let id = format!("review-{}", crate::sha256_json(&json!([kind, refs])));
    if db.candidate(scope, &id).map_err(err)?.is_some() {
        return Ok(0);
    }
    let record = CandidateRecord {
        scope: scope.clone(),
        id,
        revision: 1,
        user_key: "local-user".into(),
        preference_key: None,
        channel: CandidateChannel::Verification,
        state: CandidateState::Pending,
        payload: Some(json!({
            "sourceKind":"consolidation",
            "action":kind,
            "batchId":batch,
            "sources":entries.iter().map(|entry| &entry.sources).collect::<Vec<_>>(),
            "supersedes":refs
        })),
        refs,
        created_ms: now,
        updated_ms: now,
    };
    db.save_candidate(&record, &|| false).map_err(err)?;
    Ok(1)
}
