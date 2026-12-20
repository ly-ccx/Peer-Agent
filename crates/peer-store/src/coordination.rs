//! Canonical journal authority, distinct from the rebuildable coordination SQL
//! cache. No event is skipped because its Runtime reducer is unavailable.
use crate::files::FileIdentity;
use crate::{
    FenceError, LeaseToken, StoreError,
    coordination_fence::{self, storage::Storage},
};
use peer_protocol::CoordinationReducer;
use serde_json::{Value, json};
use std::{
    fmt,
    sync::{Arc, Mutex, atomic::AtomicBool},
};
mod erasure;
mod initialize;
mod read_model;
pub use read_model::retain_independent_coordination;
mod replay;
mod write;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoordinationError {
    Store(StoreError),
    Fence(FenceError),
    Missing,
    HeadPending,
    CommitUncertain,
    Invalid,
    Corrupt,
    Schema,
    Changed,
    Hash,
    Revision,
    PartialTail,
    PayloadMissing,
    Limit,
    Read,
    Reducer(&'static str),
}
impl CoordinationError {
    pub fn code(self) -> &'static str {
        match self {
            Self::Store(e) => e.code(),
            Self::Fence(e) => e.code(),
            Self::Missing => "coordination_recovery_pending",
            Self::HeadPending => "coordination_durable_pending_projection",
            Self::CommitUncertain => "coordination_durable_pending_projection",
            Self::Invalid => "coordination_entry_invalid",
            Self::Corrupt => "coordination_journal_invalid",
            Self::Schema => "coordination_schema_unsupported",
            Self::Changed => "coordination_read_changed",
            Self::Hash => "coordination_hash_mismatch",
            Self::Revision => "coordination_revision_gap",
            Self::PartialTail => "coordination_partial_tail",
            Self::PayloadMissing => "coordination_payload_missing",
            Self::Limit => "coordination_native_resource_limit",
            Self::Read => "coordination_read_failed",
            Self::Reducer(code) => code,
        }
    }
}
impl fmt::Display for CoordinationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}
impl std::error::Error for CoordinationError {}
impl From<StoreError> for CoordinationError {
    fn from(e: StoreError) -> Self {
        Self::Store(e)
    }
}
impl From<FenceError> for CoordinationError {
    fn from(e: FenceError) -> Self {
        Self::Fence(e)
    }
}
#[derive(Debug, Clone)]
pub struct CoordinationSnapshot {
    pub state: Value,
    pub source_revision: String,
    pub generation: String,
    pub hash: String,
    pub durable_head_revision: u64,
    pub minimum_writer_version: u64,
    pub physically_fenced: bool,
}
/// Owns the unique lease handle. The Host serializes this Store and heartbeats;
/// dropping it never releases a lease or manufactures an execution stop.
pub struct CoordinationStore {
    lease: LeaseToken,
    replay_cache: Option<Mutex<ReplayCache>>,
}

#[derive(Default)]
struct ReplayCache {
    checkpoint: Option<ReplayCheckpoint>,
    append: Option<TailAppend>,
    #[cfg(test)]
    replayed_bytes: u64,
}

struct ReplayCheckpoint {
    metadata: Vec<String>,
    sources: Vec<String>,
    versions: Vec<String>,
    blobs: Vec<(String, String)>,
    state: Value,
    snapshot: Arc<CoordinationSnapshot>,
    total: u64,
    records: usize,
    minimum_format: u64,
    tail_terminated: bool,
    #[cfg(windows)]
    physical_keys: Vec<Option<(u64, u64)>>,
}

struct TailAppend {
    path: String,
    before: FileIdentity,
    after: FileIdentity,
}

const METADATA_PATHS: [&str; 6] = [
    CoordinationStore::ERASURE_INTENT,
    "coordination-v2/manifest.json",
    "coordination-v2/head.json",
    "coordination-v2/legacy-seal.json",
    "coordination-fence.json",
    "coordination-recovery.json",
];

fn tokens<'a>(
    storage: &Storage<'_>,
    paths: impl IntoIterator<Item = &'a str>,
) -> Result<Vec<String>, CoordinationError> {
    paths
        .into_iter()
        .map(|path| Ok(storage.token(path)?))
        .collect()
}

fn blobs_unchanged(
    storage: &Storage<'_>,
    blobs: &[(String, String)],
) -> Result<bool, CoordinationError> {
    for (path, token) in blobs {
        if storage.token(path)? != *token {
            return Ok(false);
        }
    }
    Ok(true)
}
#[cfg(windows)]
fn physical_keys(
    storage: &Storage<'_>,
    sources: &[String],
    blobs: &[(String, String)],
) -> Result<Vec<Option<(u64, u64)>>, CoordinationError> {
    METADATA_PATHS
        .into_iter()
        .chain(std::iter::once("coordination-v2/baseline.jsonl"))
        .chain(sources.iter().map(String::as_str))
        .chain(blobs.iter().map(|(path, _)| path.as_str()))
        .map(|path| {
            if !storage.exists(path)? {
                return Ok(None);
            }
            crate::platform::path_dev_ino(&storage.path(path)?)
                .map(Some)
                .map_err(|_| CoordinationError::Changed)
        })
        .collect()
}

fn file_token(v: &crate::files::FileIdentity) -> String {
    format!(
        "{}:{}:{}:{}:{}",
        v.dev, v.ino, v.size, v.modified_ns, v.changed_ns
    )
}
fn hash_valid(s: &str) -> bool {
    s.is_empty()
        || s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn segments(storage: &Storage<'_>) -> Result<Vec<String>, CoordinationError> {
    let path = storage.path("coordination-v2/segments")?;
    let mut files = Vec::new();
    match std::fs::read_dir(path) {
        Ok(entries) => {
            for (i, entry) in entries.enumerate() {
                if i >= 4096 {
                    return Err(CoordinationError::Limit);
                }
                let entry = entry.map_err(|_| CoordinationError::Read)?;
                let name = entry.file_name();
                let name = name.to_str().ok_or(CoordinationError::Corrupt)?;
                if name.len() == 18
                    && name.ends_with(".jsonl")
                    && name[..12].bytes().all(|b| b.is_ascii_digit())
                {
                    files.push(format!("coordination-v2/segments/{name}"));
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(_) => return Err(CoordinationError::Read),
    }
    files.sort();
    if files
        .iter()
        .enumerate()
        .any(|(i, file)| !file.ends_with(&format!("/{:012}.jsonl", i + 1)))
    {
        return Err(CoordinationError::Corrupt);
    }
    Ok(files)
}
impl CoordinationStore {
    pub fn new(lease: LeaseToken) -> Self {
        Self {
            lease,
            replay_cache: None,
        }
    }

    /// For a Host that uses one deterministic reducer for this entire lease.
    /// Canonical writes still validate against the same sources and durable head.
    pub fn with_replay_cache(lease: LeaseToken) -> Self {
        Self {
            lease,
            replay_cache: Some(Mutex::default()),
        }
    }
    pub fn lease(&self) -> &LeaseToken {
        &self.lease
    }
    pub fn heartbeat(&mut self, now_ms: i64) -> Result<(), CoordinationError> {
        Ok(self.lease.heartbeat(now_ms)?)
    }
    pub fn heartbeat_idle(&mut self, now_ms: i64) -> Result<(), CoordinationError> {
        Ok(self.lease.heartbeat_idle(now_ms)?)
    }
    pub fn into_lease(self) -> LeaseToken {
        self.lease
    }
    pub fn read(
        &self,
        reducer: &impl CoordinationReducer,
        cancel: Option<&AtomicBool>,
    ) -> Result<CoordinationSnapshot, CoordinationError> {
        self.read_shared(reducer, cancel).map(Arc::unwrap_or_clone)
    }

    pub fn read_shared(
        &self,
        reducer: &impl CoordinationReducer,
        cancel: Option<&AtomicBool>,
    ) -> Result<Arc<CoordinationSnapshot>, CoordinationError> {
        self.read_inner(reducer, cancel, false, true)
    }

    fn read_inner(
        &self,
        reducer: &impl CoordinationReducer,
        cancel: Option<&AtomicBool>,
        erasure_recovery: bool,
        project: bool,
    ) -> Result<Arc<CoordinationSnapshot>, CoordinationError> {
        let storage = Storage::new(&self.lease, cancel)?;
        Self::read_source(
            storage,
            self.replay_cache.as_ref(),
            reducer,
            erasure_recovery,
            project,
        )
    }
    /// Raw state is confined to offline extraction and erasure. No cache or lease is created.
    pub fn offline_snapshot(
        proof: &crate::matter::v10::cutover::OfflineIsolation,
        workspace: &str,
        reducer: &impl CoordinationReducer,
    ) -> Result<CoordinationSnapshot, CoordinationError> {
        let snapshot = Self::read_source(
            Storage::offline(proof, workspace)?,
            None,
            reducer,
            false,
            false,
        )?;
        if snapshot.state["revision"].as_u64() != Some(snapshot.durable_head_revision) {
            return Err(CoordinationError::HeadPending);
        }
        Ok(Arc::unwrap_or_clone(snapshot))
    }
    fn read_source(
        storage: Storage<'_>,
        replay_cache: Option<&Mutex<ReplayCache>>,
        reducer: &impl CoordinationReducer,
        erasure_recovery: bool,
        project: bool,
    ) -> Result<Arc<CoordinationSnapshot>, CoordinationError> {
        storage.guard()?;
        if !erasure_recovery && storage.exists(Self::ERASURE_INTENT)? {
            return Err(CoordinationError::HeadPending);
        }
        let metadata_before = tokens(&storage, METADATA_PATHS)?;
        let mut cache = (project && !erasure_recovery)
            .then(|| replay_cache?.lock().ok())
            .flatten();
        // The physical writer barrier is part of the authority, even on a cache hit.
        let mut resume = None;
        if let Some(cache) = cache.as_mut()
            && let Some(old) = cache.checkpoint.as_ref()
            && old.snapshot.physically_fenced
            && storage.is_directory("coordination.jsonl")?
        {
            let sources = segments(&storage)?;
            let versions = tokens(
                &storage,
                std::iter::once("coordination-v2/baseline.jsonl")
                    .chain(sources.iter().map(String::as_str)),
            )?;
            if sources == old.sources && blobs_unchanged(&storage, &old.blobs)? {
                #[cfg(windows)]
                let keys = physical_keys(&storage, &sources, &old.blobs)?;
                #[cfg(windows)]
                let same_physical_sources = keys == old.physical_keys;
                #[cfg(not(windows))]
                let same_physical_sources = true;
                #[cfg(windows)]
                let same_physical_prefix =
                    keys[..2] == old.physical_keys[..2] && keys[3..] == old.physical_keys[3..];
                #[cfg(not(windows))]
                let same_physical_prefix = true;
                if same_physical_sources
                    && metadata_before == old.metadata
                    && versions == old.versions
                    && tokens(&storage, METADATA_PATHS)? == metadata_before
                {
                    storage.guard()?;
                    let snapshot = Arc::clone(&old.snapshot);
                    #[cfg(test)]
                    {
                        cache.replayed_bytes = 0;
                    }
                    return Ok(snapshot);
                }
                // Only this lease's verified append can attest that the old prefix was untouched.
                // Any unattributed change (including truncate + regrow) must replay from disk.
                if let Some(append) = cache.append.as_ref()
                    && same_physical_prefix
                    && old.tail_terminated
                    && sources.last() == Some(&append.path)
                    && metadata_before[..2] == old.metadata[..2]
                    && metadata_before[3..] == old.metadata[3..]
                    && versions[..versions.len() - 1] == old.versions[..old.versions.len() - 1]
                    && old.versions.last() == Some(&file_token(&append.before))
                    && versions.last() == Some(&file_token(&append.after))
                {
                    resume = Some((append.before.size, file_token(&append.after)));
                }
            }
        }
        let cached = cache.as_mut().and_then(|cache| {
            cache.append = None;
            cache.checkpoint.take()
        });
        let manifest = storage
            .json("coordination-v2/manifest.json")?
            .ok_or(CoordinationError::Missing)?;
        let floor = coordination_fence::floor(&manifest)?;
        let head = storage
            .json("coordination-v2/head.json")?
            .ok_or(CoordinationError::Missing)?;
        coordination_fence::check_head(&manifest, &head)?;
        let head_revision = head["revision"]
            .as_u64()
            .filter(|n| *n <= 9_007_199_254_740_991)
            .ok_or(CoordinationError::Corrupt)?;
        let head_hash = head["hash"]
            .as_str()
            .filter(|s| hash_valid(s))
            .ok_or(CoordinationError::Corrupt)?;
        if head["minimumWriterVersion"].as_u64().unwrap_or(2) > floor {
            return Err(CoordinationError::Schema);
        }
        for relative in ["coordination-fence.json", "coordination-recovery.json"] {
            if let Some(marker) = storage.json(relative)? {
                if marker["schemaVersion"] != 1 {
                    return Err(CoordinationError::Schema);
                }
                if marker["status"] != "complete" {
                    return Err(CoordinationError::Missing);
                }
            }
        }
        let fenced = floor >= 3;
        if fenced {
            coordination_fence::already_protected(&storage, &manifest)?;
        }
        let legacy_version = manifest["legacyVersion"]
            .as_str()
            .ok_or(CoordinationError::Corrupt)?;
        let seal = storage.json("coordination-v2/legacy-seal.json")?;
        let legacy = if fenced {
            "coordination-v2/baseline.jsonl"
        } else {
            "coordination.jsonl"
        };
        if !fenced {
            let live_legacy = storage.token(legacy)?;
            if legacy_version == "missing" {
                if live_legacy != "missing" {
                    return Err(CoordinationError::Changed);
                }
            } else if seal.is_some() {
                if live_legacy == "missing" {
                    return Err(CoordinationError::Changed);
                }
            } else if live_legacy != legacy_version {
                return Err(CoordinationError::Changed);
            }
        }
        let mut paths = vec![
            "coordination-v2/manifest.json".to_owned(),
            "coordination-v2/head.json".to_owned(),
            "coordination-v2/legacy-seal.json".to_owned(),
            "coordination-fence.json".to_owned(),
            "coordination-recovery.json".to_owned(),
            legacy.to_owned(),
        ];
        let sources = segments(&storage)?;
        paths.extend(sources.iter().cloned());
        let before = tokens(&storage, paths.iter().map(String::as_str))?;
        // Recheck the exact tail used to authorize resume after reading the head.
        let resume = resume.zip(cached).filter(|((_, tail), old)| {
            head_revision >= old.snapshot.durable_head_revision
                && old.snapshot.generation == manifest["generation"]
                && tokens(&storage, METADATA_PATHS).as_ref() == Ok(&metadata_before)
                && before.len() == old.versions.len() + 5
                && before[5..before.len() - 1] == old.versions[..old.versions.len() - 1]
                && before.last() == Some(tail)
                && sources == old.sources
        });
        let mut replay = replay::Replay {
            state: json!({"revision":0,"events":{},"works":{},"deliveries":{}}),
            hash: String::new(),
            head_revision,
            head_hash,
            head_seen: head_revision == 0 && head_hash.is_empty(),
            total: 0,
            reducer,
            blobs: Vec::new(),
            records: 0,
            minimum_format: 2,
        };
        let mut tail_terminated = true;
        #[cfg(test)]
        let old_total = resume.as_ref().map_or(0, |(_, old)| old.total);
        if let Some(((offset, _), old)) = resume {
            replay.state = old.state;
            replay.hash = old.snapshot.hash.clone();
            replay.head_seen = replay.state["revision"].as_u64() == Some(head_revision)
                && replay.hash == head_hash;
            replay.total = old.total;
            replay.blobs = old.blobs;
            replay.records = old.records;
            replay.minimum_format = old.minimum_format;
            let tail = sources.last().ok_or(CoordinationError::Changed)?;
            (_, _, tail_terminated) = replay.source_from(&storage, tail, true, offset)?;
        } else {
            let (bytes, sha256) = replay.source(&storage, legacy, false)?;
            if let Some(seal) = seal {
                coordination_fence::check_seal(&storage, &manifest, None)?;
                if seal["bytes"].as_u64() != Some(bytes) || seal["sha256"] != sha256 {
                    return Err(CoordinationError::Hash);
                }
            } else if storage.token(legacy)? != legacy_version {
                return Err(CoordinationError::Changed);
            }
            for source in &sources {
                (_, _, tail_terminated) = replay.source_from(&storage, source, true, 0)?;
            }
        }
        reducer
            .validate_state(&replay.state)
            .map_err(CoordinationError::Reducer)?;
        if replay.minimum_format > floor {
            return Err(CoordinationError::Schema);
        }
        if !replay.head_seen
            || replay.state["revision"]
                .as_u64()
                .ok_or(CoordinationError::Corrupt)?
                < head_revision
        {
            return Err(CoordinationError::Hash);
        }
        if segments(&storage)? != sources {
            return Err(CoordinationError::Changed);
        }
        if !blobs_unchanged(&storage, &replay.blobs)?
            || tokens(&storage, METADATA_PATHS)? != metadata_before
            || tokens(&storage, paths.iter().map(String::as_str))? != before
        {
            return Err(CoordinationError::Changed);
        }
        if !erasure_recovery && storage.exists(Self::ERASURE_INTENT)? {
            return Err(CoordinationError::HeadPending);
        }
        storage.guard()?;
        let source_revision = peer_protocol::javascript_json_digest(&json!(before))
            .map_err(|_| CoordinationError::Limit)?;
        let snapshot = Arc::new(CoordinationSnapshot {
            state: if project {
                read_model::project(&replay.state)?
            } else {
                std::mem::take(&mut replay.state)
            },
            source_revision,
            generation: manifest["generation"].as_str().unwrap().to_owned(),
            hash: replay.hash,
            durable_head_revision: head_revision,
            minimum_writer_version: floor,
            physically_fenced: fenced,
        });
        if let Some(cache) = cache.as_mut()
            && fenced
        {
            #[cfg(test)]
            {
                cache.replayed_bytes = replay.total - old_total;
            }
            cache.checkpoint = Some(ReplayCheckpoint {
                metadata: metadata_before,
                #[cfg(windows)]
                physical_keys: physical_keys(&storage, &sources, &replay.blobs)?,
                sources,
                versions: before[5..].to_vec(),
                blobs: replay.blobs,
                state: replay.state,
                snapshot: Arc::clone(&snapshot),
                total: replay.total,
                records: replay.records,
                minimum_format: replay.minimum_format,
                tail_terminated,
            });
        }
        Ok(snapshot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AcquireLease, HostIdentity, HostLeaseStore, HostSurface};
    use peer_protocol::javascript_json_digest;
    use std::{
        fs,
        io::{BufWriter, Write},
        time::{Duration, Instant},
    };

    struct RevisionReducer;

    impl CoordinationReducer for RevisionReducer {
        fn reduce(&self, state: &Value, row: &Value) -> Result<Value, &'static str> {
            let mut result = state.clone();
            result["revision"] = row["revision"].clone();
            Ok(result)
        }
    }

    #[test]
    fn mixed_journal_verifies_the_full_chain_but_only_exposes_independent_requests() {
        struct Model;
        impl CoordinationReducer for Model {
            fn reduce(&self, state: &Value, row: &Value) -> Result<Value, &'static str> {
                let mut next = state.clone();
                next["revision"] = row["revision"].clone();
                next["events"][row["key"].as_str().unwrap()] = row["body"].clone();
                Ok(next)
            }
        }
        let home = tempfile::tempdir().unwrap();
        let owner =
            HostIdentity::new("fixture", HostSurface::Tui, std::process::id(), "mixed").unwrap();
        let AcquireLease::Acquired { token, .. } = HostLeaseStore::new(home.path())
            .acquire("ws", &owner, 1000)
            .unwrap()
        else {
            panic!()
        };
        let project = token.workspace_dir().unwrap().to_owned();
        let mut baseline = fs::File::create(project.join("coordination.jsonl")).unwrap();
        for (revision, key, body) in [
            (
                1,
                "task",
                json!({"binding":{"matterId":"m","sessionId":"worker"}}),
            ),
            (2, "independent", json!({"sessionId":"session"})),
        ] {
            writeln!(baseline,"{}",json!({"schemaVersion":1,"revision":revision,"kind":"fixture","key":key,"body":body})).unwrap();
        }
        drop(baseline);
        let mut store = CoordinationStore::new(token);
        store.initialize(&Model, None).unwrap();
        let snap = store.read(&Model, None).unwrap();
        assert_eq!(snap.state["revision"], 2);
        assert_eq!(
            snap.state["events"],
            json!({"independent":{"sessionId":"session"}})
        );
        assert!(matches!(
            store.append(
                &snap,
                &json!({"kind":"fixture","key":"task","body":{"matterId":"m"}}),
                1001,
                &Model,
                None
            ),
            Err(CoordinationError::Invalid)
        ));
        let after = store
            .append(
                &snap,
                &json!({"kind":"fixture","key":"second","body":{"sessionId":"session2"}}),
                1002,
                &Model,
                None,
            )
            .unwrap();
        assert_eq!(after.state["revision"], 3);
        assert!(after.state["events"]["task"].is_null());
        assert_eq!(after.state["events"]["second"]["sessionId"], "session2");
        store.into_lease().release().unwrap();
        let before = fs::read(project.join("coordination-v2/head.json")).unwrap();
        crate::matter::MatterStore::new(home.path())
            .create_legacy_fixture()
            .unwrap();
        let isolated =
            crate::matter::v10::cutover::OfflineIsolation::acquire(home.path(), true, true, true)
                .unwrap();
        let all = CoordinationStore::offline_snapshot(&isolated, "ws", &Model).unwrap();
        assert_eq!(all.state["events"]["task"]["binding"]["matterId"], "m");
        assert_eq!(all.hash, after.hash);
        assert_eq!(
            before,
            fs::read(project.join("coordination-v2/head.json")).unwrap()
        );
        fs::write(
            project.join("coordination-v2/segments/000000000001.jsonl"),
            b"{}\n",
        )
        .unwrap();
        assert!(CoordinationStore::offline_snapshot(&isolated, "ws", &Model).is_err());
    }

    #[test]
    fn large_journal_reuses_idle_watermark_and_replays_only_a_verified_append() {
        let root = tempfile::tempdir().unwrap();
        let owner =
            HostIdentity::new("test", HostSurface::Tui, std::process::id(), "watermark").unwrap();
        let AcquireLease::Acquired { token, .. } = HostLeaseStore::new(root.path())
            .acquire("ws", &owner, 1000)
            .unwrap()
        else {
            panic!("test lease");
        };
        let project = token.workspace_dir().unwrap().to_owned();
        let legacy = project.join("coordination.jsonl");
        let payload = "x".repeat(16 * 1024);
        let mut baseline = BufWriter::new(fs::File::create(&legacy).unwrap());
        for revision in 1..=60 {
            writeln!(
                baseline,
                "{}",
                json!({"schemaVersion":1, "kind":"test", "revision":revision, "payload":payload})
            )
            .unwrap();
        }
        baseline.into_inner().unwrap().sync_all().unwrap();
        let baseline_len = fs::metadata(&legacy).unwrap().len();
        let mut store = CoordinationStore::with_replay_cache(token);
        store.initialize(&RevisionReducer, None).unwrap();
        let v2 = project.join("coordination-v2");
        let tail = v2.join("segments/000000000001.jsonl");
        let mut journal = BufWriter::new(fs::File::create(&tail).unwrap());
        let mut previous_hash = String::new();
        for revision in 61..=572 {
            let mut row = json!({"schemaVersion":1, "storageVersion":2, "kind":"test", "revision":revision, "previousHash":previous_hash, "payload":payload});
            previous_hash = javascript_json_digest(&row).unwrap();
            row["hash"] = json!(previous_hash);
            writeln!(journal, "{row}").unwrap();
        }
        journal.into_inner().unwrap().sync_all().unwrap();
        let tail_len = fs::metadata(&tail).unwrap().len();
        assert!(tail_len >= 8 * 1024 * 1024);
        let head = v2.join("head.json");
        let now = Instant::now();
        let recovered = store.read(&RevisionReducer, None).unwrap();
        let baseline_time = now.elapsed();
        let checkpoint = store
            .checkpoint_head(&recovered, &RevisionReducer, None)
            .unwrap();
        let saved_head = fs::read(&head).unwrap();
        let mut hot_time = Duration::ZERO;
        let warm = store.read_shared(&RevisionReducer, None).unwrap();
        for offset in 1..=5 {
            store.heartbeat(1000 + 5000 * offset).unwrap();
            let start = Instant::now();
            let current = store.read_shared(&RevisionReducer, None).unwrap();
            hot_time += start.elapsed();
            assert!(Arc::ptr_eq(&warm, &current));
            assert_eq!(
                store
                    .replay_cache
                    .as_ref()
                    .unwrap()
                    .lock()
                    .unwrap()
                    .replayed_bytes,
                0
            );
        }
        let appended = store
            .append(
                &checkpoint,
                &json!({"kind":"test"}),
                27_000,
                &RevisionReducer,
                None,
            )
            .unwrap();
        let appended_bytes = fs::metadata(&tail).unwrap().len() - tail_len;
        assert_eq!(appended.state["revision"], 573);
        assert_eq!(
            store
                .replay_cache
                .as_ref()
                .unwrap()
                .lock()
                .unwrap()
                .replayed_bytes,
            appended_bytes
        );
        fs::OpenOptions::new()
            .write(true)
            .open(&tail)
            .unwrap()
            .set_len(tail_len)
            .unwrap();
        assert!(matches!(
            store.read(&RevisionReducer, None),
            Err(CoordinationError::Hash)
        ));
        fs::write(&head, saved_head).unwrap();
        let rebuilt = store.read(&RevisionReducer, None).unwrap();
        assert_eq!(rebuilt.state, checkpoint.state);
        assert_eq!(
            store
                .replay_cache
                .as_ref()
                .unwrap()
                .lock()
                .unwrap()
                .replayed_bytes,
            baseline_len + tail_len
        );
        let appended_again = store
            .append(
                &rebuilt,
                &json!({"kind":"test"}),
                28_000,
                &RevisionReducer,
                None,
            )
            .unwrap();
        assert_eq!(appended_again.state["revision"], 573);
        eprintln!(
            "coordination baseline: {} bytes {baseline_time:?}; hot 5 reads: 0 bytes {hot_time:?}; append: {appended_bytes} bytes",
            baseline_len + tail_len
        );
    }
}
