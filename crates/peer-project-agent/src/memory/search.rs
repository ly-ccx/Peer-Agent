//! Legacy corpus admission for Unified Bot Search. The policy gate is held
//! through the synchronous search, and denied sources are dropped every pass.

use super::{INFERRED_STALE_MS, MemoryItem, MemoryStore, is_effective_memory, migration, policy};
use crate::{
    parse_iso_ms,
    search_cache::SearchSourceCache,
    search_index::{SearchPartition, collect_conversation_search_documents},
};
use peer_protocol::memory::MemoryScopeKey;
use peer_store::{SourceRevision, memory_governance::MemoryGovernance};
use std::{collections::HashSet, fs, path::Path, sync::Arc};

#[derive(PartialEq)]
struct MemoryStamp {
    file: SourceRevision,
    root_status: &'static str,
    policy_epoch: u64,
    revocation_epoch: Option<u64>,
}

struct EffectiveSource {
    partition: Arc<SearchPartition>,
    evaluated_at: i64,
    expires_at: Option<i64>,
}

pub(crate) struct MemorySearch(SearchSourceCache<String, MemoryStamp, EffectiveSource>);

impl Default for MemorySearch {
    fn default() -> Self {
        Self(SearchSourceCache::new(24 * 1024 * 1024))
    }
}

impl MemorySearch {
    pub(crate) fn with_partitions<T>(
        &mut self,
        store: &MemoryStore,
        workspace: Option<&str>,
        active_bots: &HashSet<&str>,
        now_ms: i64,
        search: impl FnOnce(Vec<(String, Arc<SearchPartition>)>) -> T,
    ) -> T {
        let gate = policy::PolicyGate::acquire(&store.data_home).ok();
        let mut parts = Vec::new();
        if let Some(gate) = &gate
            && let Ok(policy) = gate.evaluate(workspace.unwrap_or("global"))
            && policy.allows_legacy_read()
        {
            if let Some(user) = self.source(
                store,
                &store.user_file(),
                &MemoryScopeKey::global(),
                &policy,
                now_ms,
            ) {
                parts.push(user);
            }
            if let Some(ws) = workspace {
                if active_bots.contains(ws) {
                    parts.extend(self.project(store, ws, &policy, now_ms));
                }
            } else if let Ok(entries) = fs::read_dir(store.data_home.join("projects")) {
                for entry in entries.flatten() {
                    if let Some(ws) = entry.file_name().to_str()
                        && active_bots.contains(ws)
                        && entry.file_type().is_ok_and(|ty| ty.is_dir())
                        && let Ok(file) = store.project_file(ws)
                        && file.is_file()
                        && let Ok(policy) = gate.evaluate(ws)
                        && policy.allows_legacy_read()
                    {
                        parts.extend(self.project(store, ws, &policy, now_ms));
                    }
                }
            }
        }
        self.0.finish_pass();
        let result = search(parts);
        drop(gate);
        result
    }

    fn project(
        &mut self,
        store: &MemoryStore,
        workspace: &str,
        policy: &policy::EffectiveMemoryPolicy,
        now_ms: i64,
    ) -> Option<(String, Arc<SearchPartition>)> {
        let scope = MemoryScopeKey::project(workspace).ok()?;
        self.source(
            store,
            &store.project_file(workspace).ok()?,
            &scope,
            policy,
            now_ms,
        )
    }

    fn source(
        &mut self,
        store: &MemoryStore,
        path: &Path,
        scope: &MemoryScopeKey,
        policy: &policy::EffectiveMemoryPolicy,
        now_ms: i64,
    ) -> Option<(String, Arc<SearchPartition>)> {
        let file = SourceRevision::read(path).ok();
        if file.as_ref().is_some_and(SourceRevision::is_missing) {
            return None;
        }
        let revocation_epoch =
            MemoryGovernance::existing_revocation_epoch(&store.data_home, scope).ok()?;
        let stamp = file.map(|file| MemoryStamp {
            file,
            root_status: policy.root_status.status,
            policy_epoch: policy.policy_epoch,
            revocation_epoch,
        });
        let key = format!("memory:{}", scope.as_str());
        if let Some(stamp) = &stamp
            && let Some(source) = self.0.get(key.as_str(), stamp, |source| {
                now_ms >= source.evaluated_at && source.expires_at.is_none_or(|at| now_ms < at)
            })
        {
            return Some((key, Arc::clone(&source.partition)));
        }

        let mut expires_at = None;
        let mut items: Vec<_> = store
            .read_folded(path, true)?
            .into_iter()
            .filter(|item| {
                let in_scope = match scope.workspace_id() {
                    Some(ws) => item.scope == "project" && item.workspace_id.as_deref() == Some(ws),
                    None => item.scope == "user",
                };
                in_scope
                    && is_effective_memory(item, now_ms)
                    && next_expiry(item).is_none_or(|at| now_ms < at)
            })
            .collect();
        if let Some(epoch) = revocation_epoch.filter(|&epoch| epoch != 0) {
            let key = migration::read_purge_key(&store.data_home).ok()?;
            items = MemoryGovernance::filter_legacy_search(
                &store.data_home,
                scope,
                epoch,
                &key,
                items,
                crate::matter::memory::legacy_ref,
            )
            .ok()?;
        }
        for item in &items {
            if let Some(at) = next_expiry(item) {
                expires_at = Some(expires_at.map_or(at, |previous: i64| previous.min(at)));
            }
        }
        let partition =
            SearchPartition::new(collect_conversation_search_documents(&[], &[], &[], &items));
        if let Some(stamp) = stamp {
            if SourceRevision::read(path).as_ref() != Ok(&stamp.file) {
                return None;
            }
            self.0.insert(
                key.clone(),
                stamp,
                Arc::new(EffectiveSource {
                    partition: Arc::clone(&partition),
                    evaluated_at: now_ms,
                    expires_at,
                }),
                partition.bytes(),
            );
        }
        Some((key, partition))
    }
}

pub(super) fn next_expiry(item: &MemoryItem) -> Option<i64> {
    let explicit = item.expires_at.as_deref().and_then(super::expiry_ms);
    let inferred = if !item.pinned && item.kind == "preference" && item.trust == "inferred" {
        parse_iso_ms(item.last_used_at.as_deref().unwrap_or(&item.created_at))
            .and_then(|at| at.checked_add(INFERRED_STALE_MS))
    } else {
        None
    };
    explicit.into_iter().chain(inferred).min()
}

/// Search each admitted owner independently, then compare the fused scores.
pub(crate) fn published(
    home: &Path,
    path: &Path,
    policy: &policy::EffectiveMemoryPolicy,
    query: &str,
    limit: usize,
    project_only: bool,
) -> Result<Vec<serde_json::Value>, crate::ProjectError> {
    use peer_store::memory_markdown::MemoryMarkdown;
    if !policy.use_memory
        || policy.root_status.status != migration::MemoryRootStatus::Published.code()
    {
        return Err(crate::ProjectError::code("memory_disabled"));
    }
    let db = MemoryGovernance::open_for_retrieval(home, migration::read_purge_key(home)?)
        .map_err(|e| crate::ProjectError::code(e.as_str()))?;
    let owner = crate::bot_memory_scope(home, &policy.workspace_id)?;
    let mut scopes = vec![owner.clone()];
    if project_only && owner.workspace_id().is_none() {
        return Ok(Vec::new());
    }
    if !project_only && owner.workspace_id().is_some() {
        scopes.push(MemoryScopeKey::global());
    }
    let now = parse_iso_ms(&crate::now_iso()).unwrap_or_default();
    let mut hits = Vec::new();
    let mut sources = Vec::new();
    for scope in scopes {
        let dir = scope.workspace_id().map(|_| path);
        let source = MemoryMarkdown::open(home, scope, dir, &db)
            .map_err(|e| crate::ProjectError::code(e.as_str()))?;
        for (score, doc) in source
            .ranked_topics(query, path.to_str().unwrap_or_default(), now, limit)
            .map_err(|e| crate::ProjectError::code(e.as_str()))?
        {
            hits.push((score, doc, sources.len()));
        }
        sources.push(source);
    }
    hits.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| a.1.reference.id.cmp(&b.1.reference.id))
    });
    let completed =
        parse_iso_ms(&crate::now_iso()).ok_or_else(|| crate::ProjectError::code("invalid_time"))?;
    hits.into_iter()
        .filter_map(|(_, doc, index)| sources[index].confirm_hit(doc, completed).ok())
        .take(limit)
        .map(|d| super::managed::row(&d, &db))
        .collect()
}
