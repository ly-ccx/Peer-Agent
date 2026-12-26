use super::*;
use peer_protocol::memory::{MemoryRef, MemoryScopeKey};
use peer_store::{matter::MatterErasureReceipt, memory_governance::MemoryGovernance};

impl MatterService {
    pub(crate) fn begin_page_read(&mut self) -> Result<()> {
        Ok(self.store.begin_read_request()?)
    }

    pub(super) fn observe<T: Send + 'static>(
        &self,
        scope: &str,
        query: peer_store::matter::MatterQuery<T>,
    ) -> Result<Option<T>> {
        self.store
            .query_with_memory(scope, query, Self::check_memory)
    }
    pub(super) fn projection_input<T: Send + 'static>(
        &self,
        scope: &str,
        query: peer_store::matter::MatterQuery<T>,
    ) -> Result<(T, peer_store::matter::ReadReceipt)> {
        let (rows, receipt) = self
            .store
            .project_with_memory(scope, query, Self::check_memory)?;
        Ok((rows.ok_or(MatterStoreError::NotFound)?, receipt))
    }
    pub(super) fn require_query<T: Send + 'static>(
        &self,
        scope: &str,
        query: peer_store::matter::MatterQuery<T>,
    ) -> Result<T> {
        self.observe(scope, query)?
            .ok_or(MatterStoreError::NotFound.into())
    }

    pub(super) fn read<T>(
        &self,
        scope: &str,
        query: impl FnOnce(Option<&MatterRead<'_>>) -> Result<T>,
    ) -> Result<T> {
        self.store.read(scope, |read| {
            if let Some(read) = read {
                let refs = read.memory_refs()?;
                self.admits_memory(&refs)?;
                let result = query(Some(read))?;
                self.admits_memory(&refs)?;
                Ok(result)
            } else {
                query(None)
            }
        })
    }

    pub(crate) fn bind_worker_memory(
        &self,
        scope: &str,
        matter: &str,
        refs: &[MemoryRef],
    ) -> Result<()> {
        self.store.write(scope, |tx| {
            let doc = tx.get(matter)?;
            require_active(&doc)?;
            self.admits_memory(refs)?;
            Ok(tx.link_memory(matter, refs)?)
        })
    }

    pub(crate) fn admits_memory(&self, refs: &[MemoryRef]) -> Result<()> {
        Self::check_memory(&self.home, refs)
    }

    fn check_memory(home: &Path, refs: &[MemoryRef]) -> Result<()> {
        if refs.is_empty() {
            return Ok(());
        }
        let denied = || MatterError::Rejected("MEMORY_REFERENCE_UNAVAILABLE");
        let path = home.join("project-runtime/memory-governance.sqlite");
        match std::fs::symlink_metadata(path) {
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    && std::fs::symlink_metadata(home.join("project-runtime/memory-purge.key"))
                        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
            {
                return Ok(());
            }
            Ok(meta) if meta.file_type().is_file() => {}
            _ => return Err(denied()),
        }
        let key = crate::memory::migration::read_purge_key(home).map_err(|_| denied())?;
        let legacy = crate::memory::migration::read_memory_format(home)
            .map_err(|_| denied())?
            .is_none();
        if MemoryGovernance::existing_references_admitted(home, &key, refs, legacy)
            .map_err(|_| denied())?
            != Some(true)
        {
            return Err(denied());
        }
        Ok(())
    }

    /// Local G09 domain. The cross-domain purge coordinator can call this
    /// after installing its governance tombstone and resume after interruption.
    pub fn erase_memory(&self, scope: &MemoryScopeKey, id: &str) -> Result<MatterErasureReceipt> {
        Ok(self.store.erase_memory(scope, id)?)
    }

    pub fn resume_memory_erasure(&self) -> Result<()> {
        Ok(self.store.resume_memory_erasure()?)
    }
}

/// Collect the canonical, governed index at the common Bot context seam.
/// A topic stays in the visible index only while its exact source is admitted.
pub(crate) fn managed_prompt_indexes(
    home: &Path,
    workspace: &str,
    workspace_path: &Path,
    now_ms: i64,
) -> Vec<ManagedPromptIndex> {
    budgeted_prompt_indexes(home, workspace, workspace_path, now_ms, None)
}

pub(crate) fn budgeted_prompt_indexes(
    home: &Path,
    workspace: &str,
    workspace_path: &Path,
    now_ms: i64,
    window: Option<u64>,
) -> Vec<ManagedPromptIndex> {
    use crate::memory::migration::{
        MemoryRootStatus, memory_root_status, open_governance_for_read,
    };
    use peer_store::memory_markdown::MemoryMarkdown;
    if memory_root_status(home) != MemoryRootStatus::Published {
        return Vec::new();
    }
    // The database is already published. Do not compete with migration or
    // attribution writers for the initializer lock on project-runtime.
    let Ok(Some(governance)) = open_governance_for_read(home) else {
        return Vec::new();
    };
    let Ok(scope) = crate::bot_memory_scope(home, workspace) else {
        return Vec::new();
    };
    let mut scopes = Vec::new();
    if scope != MemoryScopeKey::global() {
        scopes.push((scope, Some(workspace_path)));
    }
    scopes.push((MemoryScopeKey::global(), None));
    scopes
        .into_iter()
        .filter_map(|(scope, path)| {
            let source = MemoryMarkdown::open(home, scope, path, &governance).ok()?;
            let guide = match source.admit("MEMORY.md", None, now_ms) {
                Ok(doc) => Some(doc.reference),
                Err(e) if e.code == peer_protocol::memory::MemoryErrorCode::NotFound => None,
                Err(_) => return None,
            };
            let mut refs = Vec::new();
            let mut topics: Vec<_> = source
                .topic_filenames()
                .ok()?
                .into_iter()
                .filter_map(|name| {
                    let doc = source.admit(&name, None, now_ms).ok()?;
                    let m = doc.metadata;
                    let global = doc.reference.scope_key.workspace_id().is_none();
                    if global
                        && m.kind.as_str() != "user_profile"
                        && !(m.pinned
                            && matches!(m.kind.as_str(), "preference" | "user_preference"))
                    {
                        return None;
                    }
                    Some((m, doc.reference))
                })
                .collect();
            topics.sort_by_cached_key(|(m, r)| {
                (
                    m.kind.as_str() != "responsibility",
                    !m.pinned,
                    std::cmp::Reverse(m.details.importance.unwrap_or(3)),
                    std::cmp::Reverse(crate::parse_iso_ms(&m.updated_at)),
                    r.id.clone(),
                )
            });
            // A workspace created after migration can already own topics before its first guide.
            let index = guide.or_else(|| topics.first().map(|(_, r)| r.clone()))?;
            let total = topics.len();
            let mut text = String::new();
            let mut remaining =
                crate::memory::hot::pool_bytes(window, index.scope_key.workspace_id().is_none())
                    .saturating_sub(128 + serde_json::to_string(&index).ok()?.len());
            for (m, r) in topics {
                let line = format!("{} {}\n", r.id, m.title);
                let bytes = json!(&line)
                    .to_string()
                    .replace('<', "\\u003c")
                    .replace('>', "\\u003e")
                    .len();
                if bytes > remaining {
                    continue;
                }
                remaining -= bytes;
                text.push_str(&line);
                refs.push(r);
            }
            if total > refs.len() {
                text.push_str(&format!(
                    "{} omitted. Use memory_search or memory_read_topic.",
                    total - refs.len()
                ));
            }
            if refs.is_empty() && total == 0 {
                return None;
            }
            if json!([&index, &text])
                .to_string()
                .replace('<', "\\u003c")
                .replace('>', "\\u003e")
                .len()
                + 60
                > crate::memory::hot::pool_bytes(window, index.scope_key.workspace_id().is_none())
            {
                return None;
            }
            if !refs.contains(&index) {
                refs.push(index.clone());
            }
            Some(ManagedPromptIndex {
                index: (index, text),
                refs,
            })
        })
        .collect()
}

pub(crate) struct ManagedPromptIndex {
    pub(crate) index: (MemoryRef, String),
    pub(crate) refs: Vec<MemoryRef>,
}

impl crate::NativeProjectHost {
    pub fn vault_memory_indexes(&self) -> Result<Vec<Value>> {
        let now = crate::parse_iso_ms(&crate::now_iso()).unwrap_or_default();
        let projects = self
            .registry()
            .list()
            .map_err(|_| MatterError::Rejected("NOT_FOUND"))?;
        let mut indexes = Vec::new();
        for project in projects {
            let workspace = project.workspace_id;
            if self
                .profiles()
                .read(&workspace)
                .is_none_or(|profile| profile.status != "active")
                || !self.memory_policy(&workspace).use_memory
            {
                continue;
            }
            let global = self.is_protected_global_bot(&workspace);
            for index in managed_prompt_indexes(
                self.data_home(),
                &workspace,
                Path::new(&project.real_path),
                now,
            ) {
                if index.index.0.scope_key.workspace_id().is_some() || global {
                    indexes.push(json!({"botId": workspace, "index": index.index.0, "topics": index.refs.into_iter()
                        .filter(|reference| *reference != index.index.0).collect::<Vec<_>>() }));
                }
            }
        }
        Ok(indexes)
    }
}

pub(crate) fn legacy_ref(item: &crate::MemoryItem) -> Option<MemoryRef> {
    use peer_protocol::memory::MemoryRevision;
    if !peer_protocol::memory::valid_memory_id(&item.id) {
        return None;
    }
    let scope_key = match item.workspace_id.as_deref() {
        Some(workspace) => MemoryScopeKey::project(workspace).ok()?,
        None if item.scope == "user" => MemoryScopeKey::global(),
        None => return None,
    };
    Some(MemoryRef {
        scope_key,
        id: item.id.clone(),
        revision: MemoryRevision::from_bytes(item.text.as_bytes()),
    })
}

impl MatterService {
    pub fn collect_memory_deliveries(
        &self,
        k: &mut peer_store::matter::v10::MatterKernelV10,
        fence: peer_store::matter::v10::Fence,
        bot: &str,
    ) -> Result<usize> {
        let unavailable = |_| MatterError::Rejected("CHANNEL_B_UNAVAILABLE");
        let pending = k
            .pending_memory_deliveries(fence, bot)
            .map_err(unavailable)?;
        let mut count = 0;
        for item in pending {
            self.admits_memory(&item.refs)?;
            if self.persist_candidate(
                fence.workspace,
                &item.matter,
                &item.activity,
                &item.payload,
                item.refs.clone(),
            )? {
                k.acknowledge_memory_delivery(fence, bot, &item)
                    .map_err(unavailable)?;
                count += 1;
            }
        }
        Ok(count)
    }

    fn persist_candidate(
        &self,
        scope: &str,
        matter: &str,
        activity: &str,
        payload: &Value,
        refs: Vec<MemoryRef>,
    ) -> Result<bool> {
        use peer_store::memory_governance::{CandidateChannel, CandidateRecord, CandidateState};
        if !matches!(payload["trust"].as_str(), Some("verified" | "stated")) {
            return Ok(true);
        }
        let policy = crate::memory::policy::effective_memory_policy(&self.home, scope);
        if !policy.allows_collection() {
            return Ok(true);
        }
        let key = crate::bot_memory_scope(&self.home, scope).map_err(|_| invalid())?;
        let id = format!("matter-{}", activity);
        let error = || MatterError::Rejected("CHANNEL_B_UNAVAILABLE");
        let db =
            crate::memory::migration::open_memory_governance(&self.home).map_err(|_| error())?;
        if db.candidate(&key, &id).map_err(|_| error())?.is_some() {
            return Ok(true);
        }
        let occurred = payload["deliveredAt"]
            .as_str()
            .and_then(crate::parse_iso_ms)
            .ok_or_else(invalid)?;
        db.save_candidate(&CandidateRecord {
            scope:key, id, revision:1, user_key:"local-user".into(), preference_key:None,
            channel:CandidateChannel::Verification, state:CandidateState::Queued,
            payload:Some(json!({
                "sourceKind":"matter_delivery","policyEpoch":policy.policy_epoch,"matterId":matter,"activityId":activity,
                "trust":payload["trust"],"summary":payload["summary"], "evidenceRefs":payload["evidenceRefs"],
                "sessionId":payload["sessionId"], "followUpEpoch":payload["followUpEpoch"],
                "briefRevision":payload["briefRevision"], "targetVersion":payload["targetVersion"],
            })),
            refs, created_ms:occurred, updated_ms:occurred,
        }, &|| false).map_err(|_| error())?;
        Ok(true)
    }
}

#[cfg(test)]
mod request_read_tests {
    use super::*;

    #[test]
    fn reusable_connection_rechecks_original_refs_after_projection() {
        let home = tempfile::tempdir().unwrap();
        MatterService::fixture(home.path(), "empty");
        let mut service = MatterService::fixture(home.path(), "protected");
        let _governance = crate::memory::migration::open_memory_governance(home.path()).unwrap();
        let scope = "protected";
        let reference = MemoryRef {
            scope_key: MemoryScopeKey::project(scope).unwrap(),
            id: "source".into(),
            revision: peer_protocol::memory::MemoryRevision::from_bytes(b"original"),
        };
        let op = Operation {
            scope,
            id: "create",
            actor: Actor::MainBot("input"),
            memory_refs: std::slice::from_ref(&reference),
        };
        service
            .create_with_operation(
                &op,
                parse(json!({"title":"Private","goal":"Protected","doneMeans":"Complete"}))
                    .unwrap(),
            )
            .unwrap();
        service.begin_page_read().unwrap();
        assert!(service.page_dossiers("empty", None).unwrap().is_empty());
        assert_eq!(service.page_dossiers(scope, None).unwrap().len(), 1);
        fn revoke_before_second_check(home: &Path, refs: &[MemoryRef]) -> Result<()> {
            use std::sync::atomic::{AtomicUsize, Ordering};
            static CHECKS: AtomicUsize = AtomicUsize::new(0);
            if CHECKS.fetch_add(1, Ordering::SeqCst) == 1 {
                let governance = crate::memory::migration::open_memory_governance(home).unwrap();
                governance
                    .revoke(
                        &refs[0],
                        peer_protocol::memory::MemoryErrorCode::Revoked,
                        "mid-read",
                        &|| false,
                    )
                    .unwrap();
            }
            MatterService::check_memory(home, refs)
        }
        let read = service.store.query_with_memory(
            scope,
            peer_store::matter::MatterQuery::first_page(
                peer_store::matter::MatterGroup::Active,
                10,
            ),
            revoke_before_second_check,
        );
        assert!(matches!(
            read,
            Err(MatterError::Rejected("MEMORY_REFERENCE_UNAVAILABLE"))
        ));
        assert!(service.page_dossiers(scope, None).is_err());
        assert!(service.page_dossiers("empty", None).unwrap().is_empty());
    }
}
