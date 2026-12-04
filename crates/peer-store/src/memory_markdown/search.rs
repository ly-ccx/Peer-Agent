use super::*;
use crate::memory_retrieval::{IndexedTopic, TopicIndex};
use peer_protocol::memory::MemoryKind;
use rusqlite::{Connection, OpenFlags};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{LazyLock, Mutex},
};

const INDEX: &str = "topic-search.sqlite";

#[derive(Default, PartialEq)]
struct Manifest {
    topics: BTreeMap<String, (String, MemoryRevision)>,
    files: BTreeMap<String, crate::files::FileIdentity>,
}

struct TopicObservation {
    topic: Option<(String, MemoryRevision)>,
    stamp: crate::files::FileIdentity,
}

// Only identity and version hints live here. Indexed text and bodies remain
// owner-scoped. Every selected hit reopens the actual file and computes its SHA.
static MANIFESTS: LazyLock<Mutex<BTreeMap<PathBuf, Manifest>>> = LazyLock::new(Mutex::default);

fn precise(identity: &crate::files::FileIdentity) -> bool {
    cfg!(unix) && identity.changed_ns % 1_000_000_000 != 0
}

impl MemoryMarkdown<'_> {
    fn observe_topic(
        &self,
        name: &str,
        previous: Option<&Manifest>,
    ) -> WriteResult<Option<TopicObservation>> {
        let dir = if name == "MEMORY.md" {
            &self.directory
        } else {
            &self.topics
        };
        if let Some(old) = previous
            .and_then(|m| m.files.get(name))
            .filter(|stamp| precise(stamp))
            && crate::files::identity(&dir.path().join(name))
                .map_err(|_| Code::PathEscape)?
                .as_ref()
                == Some(old)
        {
            return Ok(Some(TopicObservation {
                topic: previous.and_then(|m| m.topics.get(name)).cloned(),
                stamp: old.clone(),
            }));
        }
        let Some((bytes, stamp)) = dir.scan_bytes(name, MAX_FILE_BYTES)? else {
            return Ok(None);
        };
        // Host-produced frontmatter starts with a JSON-quoted id. A second
        // id would fail full parsing, so counting it here is conservative.
        let id = bytes
            .strip_prefix(b"---\nid: ")
            .and_then(|v| v.split(|c| *c == b'\n').next())
            .and_then(|v| serde_json::from_slice::<String>(v).ok())
            .or_else(|| parse(&bytes).ok().map(|p| p.metadata.id));
        Ok(Some(TopicObservation {
            topic: id.map(|id| (id, MemoryRevision::from_bytes(&bytes))),
            stamp,
        }))
    }

    // Identity comes from current bytes, including a possible duplicate in
    // MEMORY.md. The cache database never decides the uniqueness fence.
    fn topic_manifest(&self, previous: Option<&Manifest>) -> WriteResult<Manifest> {
        let mut names = self.topic_filenames()?;
        names.push("MEMORY.md".into());
        let observations = collect_topics(&names, |name| self.observe_topic(name, previous))?;
        self.directory.check_current()?;
        self.topics.check_current()?;
        Ok(observations)
    }
}

fn collect_topics(
    names: &[String],
    observe: impl Fn(&str) -> WriteResult<Option<TopicObservation>> + Sync,
) -> WriteResult<Manifest> {
    let scan = |names: &[String]| {
        let mut observations = Manifest::default();
        for name in names {
            if let Some(observed) = observe(name)? {
                if let Some(topic) = observed.topic {
                    observations.topics.insert(name.clone(), topic);
                }
                observations.files.insert(name.clone(), observed.stamp);
            }
        }
        Ok(observations)
    };
    #[cfg(windows)]
    if names.len() >= 64 {
        // Windows' stable metadata exposes creation time, so it cannot prove
        // that an equal-length edit preserved mtime. Overlap the bounded reads
        // without replacing either SHA fence with weaker metadata.
        const IO_WORKERS: usize = 12;
        return std::thread::scope(|scope| {
            let scans: Vec<_> = names
                .chunks(names.len().div_ceil(IO_WORKERS))
                .map(|chunk| scope.spawn(|| scan(chunk)))
                .collect();
            let mut manifest = Manifest::default();
            for scan in scans {
                let mut result = scan.join().map_err(|_| Code::StorageUnavailable)??;
                manifest.topics.append(&mut result.topics);
                manifest.files.append(&mut result.files);
            }
            Ok(manifest)
        });
    }
    scan(names)
}

impl MemoryMarkdown<'_> {
    // Each source has a known SHA. On Unix a precise inode
    // change-time also detects timestamp-preserving replacement or modification
    // between that scan and publication. Coarse clocks require a second hash.
    fn manifest_current(&self, observed: &Manifest) -> WriteResult<bool> {
        if !cfg!(unix)
            || observed
                .files
                .values()
                .any(|s| s.changed_ns % 1_000_000_000 == 0)
        {
            return Ok(&self.topic_manifest(None)? == observed);
        }
        let mut count = 0;
        for name in self
            .topic_filenames()?
            .into_iter()
            .chain(std::iter::once("MEMORY.md".into()))
        {
            let dir = if name == "MEMORY.md" {
                &self.directory
            } else {
                &self.topics
            };
            let current =
                crate::files::identity(&dir.path().join(&name)).map_err(|_| Code::PathEscape)?;
            if current.as_ref() != observed.files.get(&name) {
                return Ok(false);
            }
            count += usize::from(current.is_some());
        }
        self.directory.check_current()?;
        self.topics.check_current()?;
        Ok(count == observed.files.len())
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
        if self.directory.file_key(INDEX)?.is_none() && self.topic_filenames()?.is_empty() {
            return Ok(Vec::new());
        }
        let _connection = self.governance.hold_retrieval_connection()?;
        let epoch = self.governance.revocation_epoch(&self.scope)?;
        let run = || {
            for name in [
                INDEX,
                "topic-search.sqlite-journal",
                "topic-search.sqlite-wal",
                "topic-search.sqlite-shm",
            ] {
                self.directory.file_key(name)?;
            }
            self.directory.create_empty_if_absent(INDEX)?;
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
            let observed = self.topic_manifest(previous.as_ref())?;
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
                let doc = self.inspect_unique(name, None, now, |id, revision| {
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
            for name in dirty {
                let (id, revision) = &manifest[name];
                if counts.get(id.as_str()) != Some(&1) {
                    removed.push(name.clone());
                    continue;
                }
                let projection = review
                    .as_ref()
                    .filter(|ids| !ids.contains(id))
                    .and_then(|_| self.plain_index_entry(name, id, revision))
                    .or_else(|| {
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
            if !hits.is_empty() && !self.manifest_current(&observed)? {
                return Err(Code::RevisionConflict);
            }
            let mut cache = MANIFESTS.lock().unwrap_or_else(|e| e.into_inner());
            if cache.len() >= 16 {
                cache.pop_first();
            }
            cache.insert(owner.to_owned(), observed);
            Ok(hits)
        };
        let hits = match run() {
            Err(Code::StorageUnavailable) => {
                self.clear_topic_index()?;
                run()?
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
