use super::*;
use crate::memory_retrieval::{IndexedTopic, TopicIndex};
use peer_protocol::memory::MemoryKind;
use rusqlite::{Connection, OpenFlags};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{LazyLock, Mutex},
};

#[cfg(windows)]
mod windows;

const INDEX: &str = "topic-search.sqlite";

#[derive(Default, PartialEq)]
struct Manifest {
    topics: BTreeMap<String, (String, MemoryRevision)>,
    #[cfg(unix)]
    files: BTreeMap<String, crate::files::FileIdentity>,
    #[cfg(windows)]
    windows: windows::SourceManifest,
}

// Only identity and version hints live here. Indexed text and bodies remain
// owner-scoped. Every selected hit reopens the actual file and computes its SHA.
static MANIFESTS: LazyLock<Mutex<BTreeMap<PathBuf, Manifest>>> = LazyLock::new(Mutex::default);

fn topic_id(bytes: &[u8]) -> Option<String> {
    // Host-produced frontmatter starts with a JSON-quoted id. A second
    // id would fail full parsing, so counting it here is conservative.
    bytes
        .strip_prefix(b"---\nid: ")
        .and_then(|v| v.split(|c| *c == b'\n').next())
        .and_then(|v| serde_json::from_slice::<String>(v).ok())
        .or_else(|| parse(bytes).ok().map(|p| p.metadata.id))
}

impl MemoryMarkdown<'_> {
    #[cfg(unix)]
    fn topic_directory(&self, name: &str) -> &crate::platform::MemoryDirectory {
        if name == "MEMORY.md" {
            &self.directory
        } else {
            &self.topics
        }
    }

    #[cfg(unix)]
    fn topic_manifest(&self, previous: Option<&Manifest>) -> WriteResult<Manifest> {
        let mut observations = Manifest::default();
        for name in self
            .topic_filenames()?
            .into_iter()
            .chain(["MEMORY.md".into()])
        {
            let dir = self.topic_directory(&name);
            if let Some(old) = previous
                .and_then(|m| m.files.get(&name))
                .filter(|stamp| stamp.changed_ns % 1_000_000_000 != 0)
                && crate::files::identity(&dir.path().join(&name))
                    .map_err(|_| Code::PathEscape)?
                    .as_ref()
                    == Some(old)
            {
                if let Some(topic) = previous.and_then(|m| m.topics.get(&name)) {
                    observations.topics.insert(name.clone(), topic.clone());
                }
                observations.files.insert(name, old.clone());
                continue;
            }
            let Some((bytes, stamp)) = dir.scan_bytes(&name, MAX_FILE_BYTES)? else {
                continue;
            };
            if let Some(id) = topic_id(&bytes) {
                observations
                    .topics
                    .insert(name.clone(), (id, MemoryRevision::from_bytes(&bytes)));
            }
            observations.files.insert(name, stamp);
        }
        self.directory.check_current()?;
        self.topics.check_current()?;
        Ok(observations)
    }

    // Precise Unix ctime detects edits and replacement even when mtime is
    // preserved. Coarse clocks require a second hash.
    #[cfg(unix)]
    fn confirm_manifest(&self, observed: &Manifest) -> WriteResult<()> {
        if observed
            .files
            .values()
            .any(|s| s.changed_ns % 1_000_000_000 == 0)
        {
            return if self.topic_manifest(None)? == *observed {
                Ok(())
            } else {
                Err(Code::RevisionConflict)
            };
        }
        let mut count = 0;
        for name in self
            .topic_filenames()?
            .into_iter()
            .chain(["MEMORY.md".into()])
        {
            let dir = self.topic_directory(&name);
            let current =
                crate::files::identity(&dir.path().join(&name)).map_err(|_| Code::PathEscape)?;
            if current.as_ref() != observed.files.get(&name) {
                return Err(Code::RevisionConflict);
            }
            count += usize::from(current.is_some());
        }
        self.directory.check_current()?;
        self.topics.check_current()?;
        if count != observed.files.len() {
            return Err(Code::RevisionConflict);
        }
        Ok(())
    }

    // A plain project topic needs no historical trust promotion. Validate its
    // bytes for the disposable index. Every selected hit still passes inspection,
    // including recording the external edit and checking live governance.
    fn plain_index_entry(
        &self,
        name: &str,
        id: &str,
        revision: &MemoryRevision,
    ) -> Option<(MemoryFrontmatter, String)> {
        let dir = self.locate(name).ok()?;
        let (bytes, _) = dir.scan_bytes(name, MAX_FILE_BYTES).ok()??;
        if MemoryRevision::from_bytes(&bytes) != *revision {
            return None;
        }
        let parsed = parse(&bytes).ok()?;
        let m = &parsed.metadata;
        if m.id != id
            || !self.matches_scope(m)
            || m.trust == MemoryTrust::Verified
            || m.status != MemoryStatus::Active
            || m.expires_at.is_some()
            || !m.anchors.is_empty()
        {
            return None;
        }
        Some((parsed.metadata, parsed.body.to_owned()))
    }

    /// The index never supplies model-visible text. Every hit must resolve
    /// through admission and match the indexed SHA, even after a warm lookup.
    pub fn ranked_topics(
        &self,
        query: &str,
        cwd: &str,
        now: i64,
        limit: usize,
    ) -> WriteResult<Vec<(f64, MemoryDocument)>> {
        let _guard = crate::platform::DirectoryGuard::lock_nonblocking(self.directory.path())
            .map_err(|_| Code::StorageUnavailable)?;
        let index_exists = self.directory.file_key(INDEX)?.is_some();
        if !index_exists && self.topic_filenames()?.is_empty() {
            return Ok(Vec::new());
        }
        let _connection = self.governance.hold_retrieval_connection()?;
        let epoch = self.governance.revocation_epoch(&self.scope)?;
        let run = |index_exists: bool| {
            for name in [
                "topic-search.sqlite-journal",
                "topic-search.sqlite-wal",
                "topic-search.sqlite-shm",
            ] {
                self.directory.file_key(name)?;
            }
            if !index_exists {
                self.directory.create_empty_if_absent(INDEX)?;
            }
            let conn = Connection::open_with_flags(
                self.directory.path().join(INDEX),
                OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
            )
            .map_err(|_| Code::StorageUnavailable)?;
            let mut index = TopicIndex::open(conn).map_err(|_| Code::StorageUnavailable)?;
            let versions = index.versions().map_err(|_| Code::StorageUnavailable)?;
            let owner = self.directory.path();
            let previous = MANIFESTS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(owner);
            #[cfg(unix)]
            let observed = self.topic_manifest(previous.as_ref())?;
            #[cfg(windows)]
            let previous = match previous {
                Some(manifest) => Some(manifest.windows),
                None => windows::load(self, &index)?,
            };
            #[cfg(windows)]
            let observed = windows::scan(self, previous.as_ref())?;
            let manifest = &observed.topics;
            let current: BTreeSet<_> = manifest
                .keys()
                .filter(|name| name.as_str() != "MEMORY.md")
                .collect();
            let mut counts = BTreeMap::new();
            for (id, _) in manifest.values() {
                *counts.entry(id.as_str()).or_insert(0usize) += 1;
            }
            let admit = |name: &str| {
                let doc = self.inspect_unique(name, None, now, true, |id, revision| {
                    if counts.get(id) != Some(&1) {
                        return Err(Code::DuplicateId);
                    }
                    if manifest
                        .get(name)
                        .is_none_or(|(known, sha)| known != id || sha != revision)
                    {
                        return Err(Code::RevisionConflict);
                    }
                    Ok(())
                })?;
                self.eligible(doc, now)
            };
            let mut removed: Vec<_> = versions
                .keys()
                .filter(|k| !current.contains(k))
                .cloned()
                .collect();
            let dirty: Vec<_> = current
                .iter()
                .copied()
                .filter(|name| {
                    versions
                        .get(*name)
                        .is_none_or(|v| v != manifest[*name].1.as_str())
                })
                .collect();
            let review = if !dirty.is_empty() && epoch == 0 && self.scope.workspace_id().is_some() {
                Some(self.governance.index_review_ids(&self.scope)?)
            } else {
                None
            };
            let mut changed = Vec::new();
            let mut observations = Vec::new();
            for name in dirty {
                let (id, revision) = &manifest[name];
                if counts.get(id.as_str()) != Some(&1) {
                    removed.push(name.clone());
                    continue;
                }
                let plain = review
                    .as_ref()
                    .filter(|ids| !ids.contains(id))
                    .and_then(|_| self.plain_index_entry(name, id, revision));
                if plain.is_some() {
                    observations.push((name.as_str(), id.as_str(), revision));
                }
                let projection = plain.or_else(|| {
                    admit(name).ok().map(|doc| {
                        let body = doc.body().to_owned();
                        (doc.metadata, body)
                    })
                });
                if let Some((m, body)) = projection {
                    let mut paths = m.anchors.clone();
                    paths.extend(m.details.tags.clone());
                    if let Some(a) = &m.details.applicability {
                        paths.extend(a.paths.clone());
                    }
                    changed.push((name, revision, m, body, paths));
                } else {
                    removed.push(name.clone());
                }
            }
            self.governance
                .record_indexed_observations(&self.scope, &observations, now)?;
            let entries = changed
                .iter()
                .map(|(name, revision, m, body, paths)| {
                    let time = time::OffsetDateTime::parse(
                        m.details.last_used_at.as_ref().unwrap_or(&m.updated_at),
                        &time::format_description::well_known::Rfc3339,
                    )
                    .ok()
                    .map(|t| t.unix_timestamp() * 1000)
                    .unwrap_or_default();
                    IndexedTopic {
                        key: name,
                        revision: revision.as_str(),
                        title: &m.title,
                        body,
                        paths,
                        importance: u64::from(m.details.importance.unwrap_or(3)),
                        trusted: m.trust != MemoryTrust::Inferred,
                        permanent: m.pinned || m.kind == MemoryKind::Responsibility,
                        last_used_ms: time,
                        uses: m.details.use_count.unwrap_or_default(),
                        project: self.scope.workspace_id().is_some(),
                    }
                })
                .collect::<Vec<_>>();
            if !removed.is_empty() || !entries.is_empty() {
                index
                    .sync(&removed, &entries)
                    .map_err(|_| Code::StorageUnavailable)?;
            }
            let mut hits = Vec::new();
            let usage = self.governance.retrieval_usage(&self.scope)?;
            for hit in index
                .search_with_usage(query, cwd, now, |name, revision| {
                    let Some((id, _)) = manifest.get(name) else {
                        return (0, None);
                    };
                    usage
                        .get(&(id.clone(), revision.to_owned()))
                        .copied()
                        .unwrap_or_default()
                })
                .map_err(|_| Code::StorageUnavailable)?
            {
                if !current.contains(&hit.key) {
                    continue;
                }
                if let Ok(doc) = admit(&hit.key)
                    && doc.reference.revision.as_str() == hit.revision
                {
                    hits.push((hit.score, doc));
                    if hits.len() >= limit {
                        break;
                    }
                }
            }
            #[cfg(unix)]
            if !hits.is_empty() {
                self.confirm_manifest(&observed)?;
            }
            #[cfg(windows)]
            let observed = windows::confirm(self, &index, previous.as_ref(), observed)?;
            let mut cache = MANIFESTS.lock().unwrap_or_else(|e| e.into_inner());
            if cache.len() >= 16 {
                cache.pop_first();
            }
            cache.insert(owner.to_owned(), observed);
            Ok(hits)
        };
        let hits = match run(index_exists) {
            Err(Code::StorageUnavailable) => {
                self.clear_topic_index()?;
                run(false)?
            }
            other => other?,
        };
        if self.governance.revocation_epoch(&self.scope)? != epoch {
            return Ok(Vec::new());
        }
        Ok(hits)
    }

    /// Revalidate a selected hit after all scopes have completed ranking.
    pub fn confirm_hit(&self, doc: MemoryDocument, now: i64) -> ReadResult<MemoryDocument> {
        if doc.reference.scope_key != self.scope {
            return Err(self.health(Code::InvalidScope));
        }
        let dir = self.locate(&doc.filename).map_err(|e| self.health(e))?;
        let current = dir
            .read(&doc.filename, MAX_FILE_BYTES)
            .map_err(|e| self.health(e))?
            .ok_or_else(|| self.health(Code::NotFound))?;
        if current.bytes != doc.bytes {
            return Err(self.health(Code::RevisionConflict));
        }
        self.governance
            .check_admission(&doc.reference)
            .map_err(|e| self.health(e))?;
        self.eligible(doc, now)
    }

    pub fn clear_topic_index(&self) -> WriteResult<()> {
        MANIFESTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(self.directory.path());
        for name in [
            INDEX,
            "topic-search.sqlite-journal",
            "topic-search.sqlite-wal",
            "topic-search.sqlite-shm",
        ] {
            if let Some(key) = self.directory.file_key(name)? {
                self.directory.unlink_stage(name, &key)?;
            }
        }
        Ok(())
    }
}
