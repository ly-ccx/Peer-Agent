//! Private catalog envelope for newly provisioned isolated roots. Never upgrade
//! a v1 file in place or infer a new directory from a missing catalog.
use super::*;
use peer_store::matter::worktree_fences::WorkerKey;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    sync::{LazyLock, Mutex},
};

const LOST: InstanceStoreError = InstanceStoreError::new("RUNTIME_INSTANCE_CONTINUITY_UNKNOWN");
const CONFLICT: InstanceStoreError = InstanceStoreError::new("RUNTIME_INSTANCE_START_CONFLICT");

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Catalog {
    pub snapshot: RuntimeInstanceStoreSnapshot,
    pub origins: Origins,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Origins {
    root: String,
    registrations: BTreeMap<String, String>,
    // Includes retired registrations and abandoned launches. Never trim to fit.
    used: HashSet<String>,
    starts: Vec<Start>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerOrigin {
    root: String,
    registration: String,
    instance: String,
    bot: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    origin: WorkerOrigin,
    execution: String,
    key: WorkerKey,
    workspace: String,
    parent_conversation: String,
}

/// Only a reference, never authority to dispatch. A connection cannot be
/// inferred here. It must be established by the actual protocol endpoint.
pub struct WorkerStart {
    key: WorkerKey,
    peer: std::sync::OnceLock<(
        crate::live_execution::PeerReceiver,
        peer_protocol::runtime_harness::RuntimeFrozenIdentity,
    )>,
    origin: WorkerOrigin,
    execution: String,
}

impl WorkerStart {
    /// Read-only correlation with the one live Peer Host. A positive
    /// observation cannot be used as a dispatch or commit permit.
    pub fn observe_peer_receiver(
        &self,
        store: &peer_store::ConversationStore,
    ) -> Option<(
        &peer_protocol::ConversationExecutionIdentity,
        &peer_protocol::runtime_harness::RuntimeFrozenIdentity,
    )> {
        let (receiver, frozen) = self.peer.get()?;
        Some((receiver.observe(store)?, frozen))
    }

    pub fn peer_endpoint(&self) -> Option<&peer_store::PeerEndpoint> {
        Some(&self.peer.get()?.0.endpoint)
    }

    pub fn try_hold_peer(&self) -> Option<impl Sized + '_> {
        self.peer.get()?.0.try_hold()
    }

    pub(crate) fn bind_peer_receiver(
        &self,
        catalog: &RuntimeInstanceStore,
        workspace: &str,
        contract: &peer_protocol::runtime_harness::DelegatedTaskContract,
        runtime: &peer_protocol::runtime_harness::RuntimeFrozenIdentity,
        receiver: crate::live_execution::PeerReceiver,
    ) -> Result<(), InstanceStoreError> {
        if runtime.run_runtime_kind != RuntimeKind::Peer
            || self.origin.instance != runtime.runtime_instance_id
            || self.key.session_id != contract.session_id
            || self.key.follow_up_epoch != contract.follow_up_epoch
            || self.key.attempt_id != runtime.attempt_id
            || contract.plan_id.as_deref() != Some(runtime.run_id.as_str())
        {
            return Err(LOST);
        }
        let _catalog =
            catalog.try_hold_worker_start(self, &self.key, workspace, &self.origin.bot)?;
        self.peer.set((receiver, runtime.clone())).map_err(|_| LOST)
    }

    /// Correlation only. Neither an authority token nor a delivery receipt.
    pub fn execution_ref(&self) -> &str {
        &self.execution
    }
}

// A live process can reject an old copy. It cannot attest a cold boot. This
// witness is deliberately neither persisted nor reconstructed from the file.
#[derive(PartialEq)]
struct Witness {
    #[cfg(feature = "local-acceptance")]
    pid: u32,
    directory: (u64, u64),
    file: (u64, u64),
    digest: [u8; 32],
}
static LIVE: LazyLock<Mutex<BTreeMap<PathBuf, Witness>>> = LazyLock::new(Default::default);

fn witness(path: &Path, bytes: &[u8]) -> Result<Witness, InstanceStoreError> {
    #[cfg(feature = "local-acceptance")]
    {
        use std::os::unix::fs::MetadataExt;
        let root = fs::symlink_metadata(path.parent().ok_or(LOST)?).map_err(|_| LOST)?;
        if !root.is_dir() || root.mode() & 0o077 != 0 {
            return Err(LOST);
        }
    }
    Ok(Witness {
        #[cfg(feature = "local-acceptance")]
        pid: std::process::id(),
        directory: peer_store::path_dev_ino(path.parent().ok_or(LOST)?).map_err(|_| LOST)?,
        file: peer_store::path_dev_ino(path).map_err(|_| LOST)?,
        digest: Sha256::digest(bytes).into(),
    })
}

pub(super) fn legacy(path: &Path) -> Result<(), InstanceStoreError> {
    if LIVE.lock().map_err(|_| LOST)?.contains_key(path) {
        return Err(LOST);
    }
    Ok(())
}

pub(super) fn decode(
    path: &Path,
    bytes: &[u8],
    immediate: bool,
) -> Result<(RuntimeInstanceStoreSnapshot, Option<Origins>), InstanceStoreError> {
    if let Ok(snapshot) = serde_json::from_slice::<RuntimeInstanceStoreSnapshot>(bytes) {
        if immediate {
            return Err(LOST);
        }
        legacy(path)?;
        return Ok((snapshot, None));
    }
    let Catalog { snapshot, origins } = serde_json::from_slice(bytes)
        .map_err(|_| InstanceStoreError::new("RUNTIME_INSTANCE_STORE_INVALID"))?;
    let observed = witness(path, bytes)?;
    let live = if immediate {
        LIVE.try_lock().map_err(|_| LOST)?
    } else {
        LIVE.lock().map_err(|_| LOST)?
    };
    if live.get(path) != Some(&observed) {
        return Err(LOST);
    }
    Ok((snapshot, Some(origins)))
}

impl Origins {
    fn fresh(&mut self) -> Result<String, InstanceStoreError> {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|_| LOST)?;
        let value = uuid::Uuid::from_bytes(bytes).to_string();
        if !self.used.insert(value.clone()) {
            return Err(CONFLICT);
        }
        Ok(value)
    }

    pub(super) fn sync(
        &mut self,
        snapshot: &RuntimeInstanceStoreSnapshot,
        rotate: Option<&str>,
    ) -> Result<(), InstanceStoreError> {
        self.registrations.retain(|id, _| {
            snapshot
                .instances
                .iter()
                .any(|r| r.settings.instance_id == *id)
        });
        for row in &snapshot.instances {
            let id = &row.settings.instance_id;
            if rotate == Some(id.as_str()) || !self.registrations.contains_key(id) {
                let value = self.fresh()?;
                self.registrations.insert(id.clone(), value);
            }
        }
        Ok(())
    }

    fn selection(&self, id: &str, bot: &str) -> Result<WorkerOrigin, InstanceStoreError> {
        if bot.trim().is_empty() {
            return Err(LOST);
        }
        Ok(WorkerOrigin {
            root: self.root.clone(),
            registration: self.registrations.get(id).ok_or(LOST)?.clone(),
            instance: id.into(),
            bot: bot.into(),
        })
    }
}

impl RuntimeInstanceStore {
    // No RPC, discovery or startup may turn an existing directory into this format.
    #[cfg(any(test, feature = "test-fixtures", feature = "local-acceptance"))]
    pub fn create_isolated_worker_root(home: &Path) -> Result<Self, InstanceStoreError> {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(home).map_err(|_| CONFLICT)?;
        let store = Self::new(home);
        let lock =
            DirectoryLock::acquire_recoverable(&store.path, Duration::from_millis(750), None)
                .map_err(|_| LOST)?;
        let mut snapshot = store.list()?;
        if snapshot.revision != 0 || store.path.try_exists().map_err(|_| LOST)? {
            return Err(CONFLICT);
        }
        let mut origins = Origins {
            root: String::new(),
            registrations: BTreeMap::new(),
            used: HashSet::new(),
            starts: vec![],
        };
        origins.root = origins.fresh()?;
        origins.sync(&snapshot, None)?;
        snapshot.revision = 1;
        store.publish_catalog(&lock, &snapshot, Some(origins))?;
        Ok(store)
    }

    pub(super) fn publish_catalog(
        &self,
        lock: &DirectoryLock,
        snapshot: &RuntimeInstanceStoreSnapshot,
        origins: Option<Origins>,
    ) -> Result<(), InstanceStoreError> {
        let isolated = origins.is_some();
        let mut encoded = match origins {
            Some(origins) => serde_json::to_vec(&Catalog {
                snapshot: snapshot.clone(),
                origins,
            }),
            None => serde_json::to_vec_pretty(snapshot),
        }
        .map_err(|_| InstanceStoreError::new("RUNTIME_INSTANCE_STORE_INVALID"))?;
        encoded.push(b'\n');
        if encoded.len() as u64 > MAX_STORE_BYTES {
            return Err(InstanceStoreError::new("RUNTIME_INSTANCE_LIMIT"));
        }
        let dir = if isolated {
            Some(peer_store::path_dev_ino(self.path.parent().ok_or(LOST)?).map_err(|_| LOST)?)
        } else {
            None
        };
        lock.replace_file(&self.path, &encoded).map_err(|error| {
            InstanceStoreError::new(if matches!(error, StoreError::CommitUncertain) {
                "RUNTIME_INSTANCE_COMMIT_UNCERTAIN"
            } else {
                "RUNTIME_INSTANCE_STORE_UNWRITABLE"
            })
        })?;
        if let Some(dir) = dir {
            let observed = witness(&self.path, &encoded)?;
            if observed.directory != dir || lock.check_owned().is_err() {
                return Err(LOST);
            }
            LIVE.lock()
                .map_err(|_| LOST)?
                .insert(self.path.clone(), observed);
        }
        Ok(())
    }

    /// Decide before touching a payload or a queue, including for an unknown
    /// target with no readable Plan. This does not grant the old route authority.
    pub fn requires_worker_origin(&self) -> Result<bool, InstanceStoreError> {
        self.read_catalog().map(|(_, origins)| origins.is_some())
    }

    pub fn bind_worker_origin(
        &self,
        frozen: &FrozenRuntimeInstance,
        bot: Option<&str>,
    ) -> Result<Option<WorkerOrigin>, InstanceStoreError> {
        let (snapshot, Some(origins)) = self.read_catalog()? else {
            return Ok(None);
        };
        check_revision(&snapshot, Some(frozen.revision))?;
        let id = &frozen.instance.settings.instance_id;
        if find_enabled(&snapshot, id)? != &frozen.instance {
            return Err(CONFLICT);
        }
        origins.selection(id, bot.ok_or(LOST)?).map(Some)
    }

    /// Pin a frozen selection for the Actor. This grants neither launch nor delivery.
    pub fn try_hold_worker_origin(
        &self,
        origin: &WorkerOrigin,
        bot: &str,
    ) -> Result<impl Drop + use<>, InstanceStoreError> {
        let lock = DirectoryLock::acquire_recoverable(&self.path, Duration::ZERO, None)
            .map_err(|_| LOST)?;
        let (snapshot, origins) = self.load_catalog(true)?;
        find_enabled(&snapshot, &origin.instance)?;
        if origins.ok_or(LOST)?.selection(&origin.instance, bot)? != *origin {
            return Err(LOST);
        }
        lock.check_owned().map_err(|_| LOST)?;
        Ok(lock)
    }

    pub fn register_worker_start(
        &self,
        chosen: Option<&WorkerOrigin>,
        key: &WorkerKey,
        workspace: &str,
        parent_conversation: &str,
        bot: &str,
        instance: &str,
    ) -> Result<Option<WorkerStart>, InstanceStoreError> {
        let (snapshot, origins) = self.read_catalog()?;
        let Some(chosen) = chosen else {
            return if origins.is_none() {
                Ok(None)
            } else {
                Err(LOST)
            };
        };
        if chosen.instance != instance
            || [
                workspace,
                parent_conversation,
                &key.run_id,
                &key.session_id,
                &key.attempt_id,
                &key.generation,
            ]
            .iter()
            .any(|s| s.trim().is_empty())
        {
            return Err(LOST);
        }
        let (start, _) = self.change_catalog(Some(snapshot.revision), None, |rows, origins| {
            let origins = origins.ok_or(LOST)?;
            find_enabled(rows, &chosen.instance)?;
            if origins.selection(&chosen.instance, bot)? != *chosen
                || origins.starts.iter().any(|old| {
                    old.key.generation == key.generation
                        && old.key.attempt_id == key.attempt_id
                        && old.key.follow_up_epoch == key.follow_up_epoch
                })
            {
                return Err(CONFLICT);
            }
            let execution = origins.fresh()?;
            origins.starts.push(Start {
                origin: chosen.clone(),
                execution: execution.clone(),
                key: key.clone(),
                workspace: workspace.into(),
                parent_conversation: parent_conversation.into(),
            });
            Ok(WorkerStart {
                key: key.clone(),
                peer: std::sync::OnceLock::new(),
                origin: chosen.clone(),
                execution,
            })
        })?;
        Ok(Some(start))
    }

    /// Exclude catalog rotation for this original launch only. This is not a
    /// receiver, an authority grant, or a reason to open a delivery channel.
    pub fn try_hold_worker_start(
        &self,
        start: &WorkerStart,
        key: &WorkerKey,
        workspace: &str,
        bot: &str,
    ) -> Result<impl Drop + use<>, InstanceStoreError> {
        let lock = DirectoryLock::acquire_recoverable(&self.path, Duration::ZERO, None)
            .map_err(|_| LOST)?;
        let (snapshot, origins) = self.load_catalog(true)?;
        let origins = origins.ok_or(LOST)?;
        let original = origins
            .starts
            .iter()
            .rev()
            .find(|s| s.key.session_id == start.key.session_id)
            .ok_or(LOST)?;
        find_enabled(&snapshot, &start.origin.instance)?;
        if original.execution != start.execution
            || original.key != *key
            || original.workspace != workspace
            || original.origin != start.origin
            || origins.selection(&start.origin.instance, bot)? != start.origin
        {
            return Err(LOST);
        }
        lock.check_owned().map_err(|_| LOST)?;
        Ok(lock)
    }

    pub fn check_worker_start(
        &self,
        start: &WorkerStart,
        instance: &str,
        bot: &str,
    ) -> Result<(), InstanceStoreError> {
        let (snapshot, origins) = self.read_catalog()?;
        let origins = origins.ok_or(LOST)?;
        find_enabled(&snapshot, instance)?;
        if origins.selection(instance, bot)? != start.origin
            || origins
                .starts
                .iter()
                .rev()
                .find(|s| s.key.session_id == start.key.session_id)
                .is_none_or(|s| s.execution != start.execution || s.origin != start.origin)
        {
            return Err(LOST);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> WorkerKey {
        WorkerKey {
            session_id: "session".into(),
            run_id: "run".into(),
            attempt_id: "attempt".into(),
            generation: "generation".into(),
            follow_up_epoch: 0,
            worktree_id: None,
        }
    }

    fn select(store: &RuntimeInstanceStore) -> WorkerOrigin {
        let frozen = store.freeze(None).unwrap();
        store
            .bind_worker_origin(&frozen, Some("bot"))
            .unwrap()
            .unwrap()
    }

    #[test]
    fn worker_start_is_single_use_and_old_catalog_is_not_enrolled() {
        let tmp = tempfile::tempdir().unwrap();
        let store =
            RuntimeInstanceStore::create_isolated_worker_root(&tmp.path().join("fresh")).unwrap();
        let legacy = RuntimeInstanceStore::new(tmp.path());
        assert!(RuntimeInstanceStore::create_isolated_worker_root(tmp.path()).is_err());
        assert!(
            legacy
                .bind_worker_origin(&legacy.freeze(None).unwrap(), Some("bot"))
                .unwrap()
                .is_none()
        );
        assert!(!legacy.path.exists());
        let chosen = select(&store);
        let register = |key: &WorkerKey| {
            store.register_worker_start(
                Some(&chosen),
                key,
                "ws",
                "L",
                "bot",
                BUILTIN_RUNTIME_INSTANCE_ID,
            )
        };
        assert!(
            store
                .register_worker_start(None, &key(), "ws", "L", "bot", BUILTIN_RUNTIME_INSTANCE_ID)
                .is_err()
        );
        assert!(
            legacy
                .register_worker_start(
                    Some(&chosen),
                    &key(),
                    "ws",
                    "L",
                    "bot",
                    BUILTIN_RUNTIME_INSTANCE_ID
                )
                .is_err()
        );
        let before = fs::read(&store.path).unwrap();
        assert!(serde_json::from_slice::<RuntimeInstanceStoreSnapshot>(&before).is_err());
        let start = register(&key()).unwrap().unwrap();
        assert!(register(&key()).is_err());
        assert!(
            store
                .check_worker_start(&start, BUILTIN_RUNTIME_INSTANCE_ID, "bot")
                .is_ok()
        );
        assert!(
            store
                .check_worker_start(&start, BUILTIN_RUNTIME_INSTANCE_ID, "recreated")
                .is_err()
        );
        let next = register(&WorkerKey {
            attempt_id: "next".into(),
            ..key()
        })
        .unwrap()
        .unwrap();
        assert_ne!(next.execution, start.execution);
        assert!(
            store
                .check_worker_start(&start, BUILTIN_RUNTIME_INSTANCE_ID, "bot")
                .is_err()
        );
        fs::copy(&store.path, &legacy.path).unwrap();
        assert!(legacy.list().is_err());
        fs::write(&store.path, before).unwrap();
        assert!(
            store
                .check_worker_start(&next, BUILTIN_RUNTIME_INSTANCE_ID, "bot")
                .is_err()
        );
        assert!(store.list().is_err());
    }

    #[test]
    fn concurrent_launch_has_one_winner_and_login_fences_aba() {
        let tmp = tempfile::tempdir().unwrap();
        let store =
            RuntimeInstanceStore::create_isolated_worker_root(&tmp.path().join("new")).unwrap();
        let selected = select(&store);
        let issue = || {
            store.register_worker_start(
                Some(&selected),
                &key(),
                "ws",
                "L",
                "bot",
                BUILTIN_RUNTIME_INSTANCE_ID,
            )
        };
        let (a, b) = std::thread::scope(|scope| {
            let other = scope.spawn(&issue);
            (issue(), other.join().unwrap())
        });
        assert_ne!(a.is_ok(), b.is_ok());
        let winner = a.or(b).unwrap().unwrap();
        let revision = store.list().unwrap().revision;
        assert_eq!(revision, 2);
        assert!(
            store
                .begin_login(BUILTIN_RUNTIME_INSTANCE_ID, revision - 1)
                .is_err()
        );
        store
            .check_worker_start(&winner, BUILTIN_RUNTIME_INSTANCE_ID, "bot")
            .unwrap();
        store
            .begin_login(BUILTIN_RUNTIME_INSTANCE_ID, revision)
            .unwrap();
        assert!(select(&store) != selected);
        assert!(
            store
                .check_worker_start(&winner, BUILTIN_RUNTIME_INSTANCE_ID, "bot")
                .is_err()
        );
    }

    #[test]
    fn disabled_recreated_and_unrelated_rows_have_distinct_continuity() {
        let temp = tempfile::tempdir().unwrap();
        let store = RuntimeInstanceStore::create_isolated_worker_root(&temp.path().join("catalog"))
            .unwrap();
        let mut config = preset(ManifestCatalog::get("codex").unwrap()).settings;
        config.instance_id = "local-worker".into();
        let id = config.instance_id.clone();
        let save = |instance, expected_revision| {
            store.upsert(RuntimeInstanceUpsertInput {
                expected_revision,
                instance,
            })
        };
        assert!(save(config.clone(), None).is_err());
        let first = save(config.clone(), Some(1)).unwrap();
        let spec = WorkerRuntimeSpec {
            instance_id: id.clone(),
            model: None,
            effort: None,
        };
        let bind = || {
            let (_, frozen) = store.freeze_worker(Some(&spec), None).unwrap();
            store
                .bind_worker_origin(&frozen, Some("bot"))
                .unwrap()
                .unwrap()
        };
        let a = bind();
        let start = store
            .register_worker_start(Some(&a), &key(), "ws", "L", "bot", &id)
            .unwrap()
            .unwrap();
        assert!(save(config.clone(), Some(first.revision)).is_err());
        let change = store
            .begin_login(BUILTIN_RUNTIME_INSTANCE_ID, store.list().unwrap().revision)
            .unwrap();
        assert!(bind() == a);
        store.check_worker_start(&start, &id, "bot").unwrap();
        config.enabled = false;
        let off = save(config.clone(), Some(change)).unwrap();
        assert!(store.check_worker_start(&start, &id, "bot").is_err());
        config.enabled = true;
        let on = save(config.clone(), Some(off.revision)).unwrap();
        let after = bind();
        assert!(after != a);
        assert!(store.check_worker_start(&start, &id, "bot").is_err());
        let removed = store
            .delete(RuntimeInstanceMutationInput {
                instance_id: id.clone(),
                expected_revision: Some(on.revision),
            })
            .unwrap();
        save(config, Some(removed.revision)).unwrap();
        assert!(bind() != after);
        assert!(
            store
                .register_worker_start(Some(&after), &key(), "ws", "L", "bot", &id)
                .is_err()
        );
        assert!(store.check_worker_start(&start, &id, "bot").is_err());
    }

    #[test]
    fn capacity_refusal_preserves_source_and_a_cold_copy_cannot_reenroll() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("new");
        let store = RuntimeInstanceStore::create_isolated_worker_root(&root).unwrap();
        let chosen = select(&store);
        let before = fs::read(&store.path).unwrap();
        let oversized = "x".repeat(MAX_STORE_BYTES as usize);
        let failed = store.register_worker_start(
            Some(&chosen),
            &key(),
            "ws",
            &oversized,
            "bot",
            BUILTIN_RUNTIME_INSTANCE_ID,
        );
        assert_eq!(failed.err().unwrap().code, "RUNTIME_INSTANCE_LIMIT");
        assert_eq!(fs::read(&store.path).unwrap(), before);
        let started = store
            .register_worker_start(
                Some(&chosen),
                &key(),
                "ws",
                "L",
                "bot",
                BUILTIN_RUNTIME_INSTANCE_ID,
            )
            .unwrap()
            .unwrap();
        store
            .check_worker_start(&started, BUILTIN_RUNTIME_INSTANCE_ID, "bot")
            .unwrap();
        // Drop only this fixture's in-process witness. Even byte-identical history
        // is insufficient to infer continuity after process loss.
        LIVE.lock().unwrap().remove(&store.path);
        assert!(store.list().is_err());
        assert!(
            store
                .check_worker_start(&started, BUILTIN_RUNTIME_INSTANCE_ID, "bot")
                .is_err()
        );
        assert!(RuntimeInstanceStore::create_isolated_worker_root(&root).is_err());
    }
}
