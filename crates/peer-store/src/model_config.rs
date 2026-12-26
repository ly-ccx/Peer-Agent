//! Shared model configuration facts. Callers own schema-specific mutations and
//! credential transactions; the Store owns bounded snapshots, fencing and CAS.
use crate::{DirectoryLock, StoreError, durable_jsonl, files};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::Duration,
};
const MAX_BYTES: usize = 1024 * 1024;
pub struct ModelConfigStore {
    file: PathBuf,
}
pub struct ModelConfigSnapshot {
    pub value: Value,
    pub source_revision: String,
}
pub struct ModelConfigTransaction {
    store: ModelConfigStore,
    lock: DirectoryLock,
    snapshot: ModelConfigSnapshot,
}
fn unique(bytes: &[u8]) -> Result<Value, StoreError> {
    peer_protocol::decode_unique_json(
        bytes,
        peer_protocol::JsonLimits {
            bytes: MAX_BYTES,
            nodes: 16384,
            depth: 32,
            string_bytes: MAX_BYTES,
        },
    )
    .map(|v| v.value)
    .map_err(|_| StoreError::InvalidInput)
}
fn decode(bytes: &[u8], binding: bool) -> Result<Value, StoreError> {
    let value = if binding {
        peer_protocol::decode_operation_bounded(
            bytes,
            peer_protocol::JsonLimits {
                bytes: MAX_BYTES,
                nodes: 16384,
                depth: 32,
                string_bytes: MAX_BYTES,
            },
        )
        .map(|v| v.value)
        .map_err(|_| StoreError::InvalidInput)?
    } else {
        unique(bytes)?
    };
    if value["version"] != 2
        || !["channels", "models"].iter().all(|key| {
            value[*key]
                .as_array()
                .is_some_and(|rows| rows.iter().all(Value::is_object))
        })
    {
        return Err(StoreError::InvalidInput);
    }
    Ok(value)
}
impl ModelConfigStore {
    pub fn new(home: impl AsRef<Path>) -> Self {
        Self {
            file: home.as_ref().join("llm-providers.json"),
        }
    }
    /// Legacy files can be inspected but never supply v2 write conditions.
    pub fn read_legacy(&self) -> Result<Value, StoreError> {
        let before = files::identity(&self.file)?;
        let raw = files::read(&self.file, MAX_BYTES)?.ok_or(StoreError::ReadFailed)?;
        if files::identity(&self.file)? != before {
            return Err(StoreError::VersionChanged);
        }
        let v = unique(&raw)?;
        if v.is_array()
            || (v.get("providers").is_some_and(Value::is_array)
                && v.get("version").is_none_or(|version| version == 1)
                && v.get("channels").is_none()
                && v.get("models").is_none())
        {
            Ok(v)
        } else {
            Err(StoreError::InvalidInput)
        }
    }
    pub fn read(&self) -> Result<ModelConfigSnapshot, StoreError> {
        self.read_inner(false, false)
    }
    /// Reconciliation never mistakes a missing source for an empty directory.
    pub fn read_existing(&self) -> Result<ModelConfigSnapshot, StoreError> {
        self.read_inner(true, false)
    }
    fn read_inner(
        &self,
        require_existing: bool,
        binding: bool,
    ) -> Result<ModelConfigSnapshot, StoreError> {
        let before = files::identity(&self.file)?;
        let raw = files::read(&self.file, MAX_BYTES)?;
        if files::identity(&self.file)? != before {
            return Err(StoreError::VersionChanged);
        }
        let value = match &raw {
            None if require_existing => return Err(StoreError::ReadFailed),
            None => json!({"version":2,"channels":[],"models":[]}),
            Some(bytes) => decode(bytes, binding)?,
        };
        let revision = format!(
            "{}:{:x}",
            files::fingerprint(&[before]),
            Sha256::digest(raw.as_deref().unwrap_or_default())
        );
        Ok(ModelConfigSnapshot {
            value,
            source_revision: revision,
        })
    }
    pub fn begin(
        &self,
        timeout: Duration,
        cancel: Option<&AtomicBool>,
    ) -> Result<ModelConfigTransaction, StoreError> {
        self.begin_snapshot(timeout, cancel, false)
    }
    /// Credential operations reject ambiguous raw configuration before projecting it.
    pub fn begin_binding(
        &self,
        timeout: Duration,
        cancel: Option<&AtomicBool>,
    ) -> Result<ModelConfigTransaction, StoreError> {
        self.begin_snapshot(timeout, cancel, true)
    }
    fn begin_snapshot(
        &self,
        timeout: Duration,
        cancel: Option<&AtomicBool>,
        binding: bool,
    ) -> Result<ModelConfigTransaction, StoreError> {
        let home = durable_jsonl::directory(self.file.parent().ok_or(StoreError::InvalidInput)?)?;
        let store = Self::new(home);
        let lock = DirectoryLock::acquire_recoverable(&store.file, timeout, cancel)?;
        let snapshot = store.read_inner(false, binding)?;
        Ok(ModelConfigTransaction {
            store,
            lock,
            snapshot,
        })
    }
}
impl ModelConfigTransaction {
    pub fn snapshot(&self) -> &ModelConfigSnapshot {
        &self.snapshot
    }
    /// Finish a guarded external credential operation without rewriting config.
    /// A changed source or replaced lock cannot produce a successful receipt.
    pub fn finish(self) -> Result<(), StoreError> {
        self.lock.check_owned()?;
        if self.store.read()?.source_revision != self.snapshot.source_revision {
            return Err(StoreError::VersionChanged);
        }
        self.lock.release()
    }
    /// Consume the transaction so an uncertain commit can never be replayed by
    /// this handle. Re-read the actual file to reconcile any unknown outcome.
    pub fn commit(
        self,
        expected: &str,
        value: &Value,
        cancel: Option<&AtomicBool>,
    ) -> Result<ModelConfigSnapshot, StoreError> {
        self.commit_checked(expected, value, cancel, || Ok(()))
    }
    /// Repeat the owner's cancellation and authority check immediately before
    /// publication, under the same source and directory lock as the byte CAS.
    pub fn commit_checked(
        self,
        expected: &str,
        value: &Value,
        cancel: Option<&AtomicBool>,
        mut admit: impl FnMut() -> Result<(), StoreError>,
    ) -> Result<ModelConfigSnapshot, StoreError> {
        self.lock.check_owned()?;
        if self.snapshot.source_revision != expected {
            return Err(StoreError::VersionChanged);
        }
        let bytes = serde_json::to_vec_pretty(value).map_err(|_| StoreError::InvalidInput)?;
        let decoded = decode(&bytes, false)?;
        if serde_json::to_vec_pretty(&decoded).map_err(|_| StoreError::InvalidInput)? != bytes {
            return Err(StoreError::InvalidInput);
        }
        admit()?;
        durable_jsonl::check_cancel(cancel)?;
        self.lock.check_owned()?;
        durable_jsonl::replace_checked(&self.store.file, &bytes, cancel, || {
            if self.store.read()?.source_revision != expected {
                return Err(StoreError::VersionChanged);
            }
            self.lock.check_owned()?;
            admit()?;
            self.lock.check_owned()
        })?;
        let next = self.store.read().map_err(|_| StoreError::CommitUncertain)?;
        if serde_json::to_vec_pretty(&next.value).map_err(|_| StoreError::CommitUncertain)? != bytes
            || !next
                .source_revision
                .ends_with(&format!(":{:x}", Sha256::digest(&bytes)))
        {
            return Err(StoreError::CommitUncertain);
        }
        self.lock
            .release()
            .map_err(|_| StoreError::CommitUncertain)?;
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn directory_late_revocation_and_lock_loss_before_replacement() {
        for lose_lock in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let source = root.path().join("llm-providers.json");
            let bytes = br#"{"version":2,"channels":[],"models":[]}"#;
            std::fs::write(&source, bytes).unwrap();
            let store = ModelConfigStore::new(root.path());
            let guard = store.begin(Duration::ZERO, None).unwrap();
            let rev = guard.snapshot().source_revision.clone();
            let mut doc = guard.snapshot().value.clone();
            doc["new"] = json!(true);
            let mut count = 0;
            let result = guard.commit_checked(&rev, &doc, None, || {
                count += 1;
                if count == 2 {
                    if !lose_lock {
                        return Err(StoreError::Cancelled);
                    }
                    let lock = root.path().join("llm-providers.json.lock");
                    std::fs::rename(&lock, root.path().join("previous")).unwrap();
                    std::fs::create_dir(&lock).unwrap();
                }
                Ok(())
            });
            assert_eq!(count, 2);
            if lose_lock {
                assert!(matches!(result, Err(StoreError::LockOwnershipChanged)));
            } else {
                assert!(matches!(result, Err(StoreError::Cancelled)));
            }
            assert_eq!(std::fs::read(&source).unwrap(), bytes);
        }
    }
    #[test]
    fn directory_read_only_does_not_migrate_or_guess_at_duplicate_keys() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("llm-providers.json");
        let store = ModelConfigStore::new(root.path());
        assert!(store.read_existing().is_err());
        assert!(!source.exists());
        for (raw, legacy) in [
            (r#"[]"#, true),
            (r#"{"providers":[]}"#, true),
            (r#"{"version":12,"providers":[]}"#, false),
            (r#"{"providers":[],"providers":[]}"#, false),
            (
                r#"{"version":2,"channels":[],"models":[],"models":[]}"#,
                false,
            ),
        ] {
            std::fs::write(&source, raw).unwrap();
            assert!(store.read_existing().is_err());
            assert_eq!(store.read_legacy().is_ok(), legacy);
            assert_eq!(std::fs::read_to_string(&source).unwrap(), raw);
        }
    }

    #[test]
    fn guarded_external_operations_detect_changed_source_and_preserve_replacement_lock_owners() {
        let root = tempfile::tempdir().unwrap();
        let store = ModelConfigStore::new(root.path());
        let tx = store.begin(Duration::ZERO, None).unwrap();
        let raw = r#"{"version":2,"channels":[],"models":[],"external":"preserved"}"#;
        std::fs::write(root.path().join("llm-providers.json"), raw).unwrap();
        assert!(matches!(tx.finish(), Err(StoreError::VersionChanged)));
        assert_eq!(
            std::fs::read_to_string(root.path().join("llm-providers.json")).unwrap(),
            raw
        );
        let tx = store.begin(Duration::ZERO, None).unwrap();
        let lock = root.path().join("llm-providers.json.lock");
        let displaced = root.path().join("owned-old-lock");
        std::fs::rename(&lock, &displaced).unwrap();
        std::fs::create_dir(&lock).unwrap();
        assert!(matches!(tx.finish(), Err(StoreError::LockOwnershipChanged)));
        assert!(lock.is_dir());
        assert!(displaced.is_dir());
        // The displaced directory retains its original owner record.
        std::fs::remove_dir(lock).unwrap();
        std::fs::remove_file(displaced.join("owner.json")).unwrap();
        std::fs::remove_dir(displaced).unwrap();
        store.begin(Duration::ZERO, None).unwrap().finish().unwrap();
    }
    #[test]
    fn stale_snapshot_cancellation_and_corrupt_state_preserve_existing_configuration() {
        let root = tempfile::tempdir().unwrap();
        let store = ModelConfigStore::new(root.path());
        let first = store.read().unwrap();
        let tx = store.begin(Duration::ZERO, None).unwrap();
        let next = json!({"version":2,"channels":[],"models":[],"future":{"keep":[1,2]}});
        tx.commit(&first.source_revision, &next, None).unwrap();
        assert!(matches!(
            store
                .begin(Duration::ZERO, None)
                .unwrap()
                .commit(&first.source_revision, &next, None),
            Err(StoreError::VersionChanged)
        ));
        let tx = store.begin(Duration::ZERO, None).unwrap();
        let rev = tx.snapshot().source_revision.clone();
        let cancel = AtomicBool::new(true);
        assert!(matches!(
            tx.commit(
                &rev,
                &json!({"version":2,"channels":[],"models":[]}),
                Some(&cancel)
            ),
            Err(StoreError::Cancelled)
        ));
        assert_eq!(store.read().unwrap().value, next);
        for raw in ["{broken", "{\"version\":99,\"channels\":[],\"models\":[]}"] {
            std::fs::write(root.path().join("llm-providers.json"), raw).unwrap();
            assert!(store.begin(Duration::ZERO, None).is_err());
            assert_eq!(
                std::fs::read_to_string(root.path().join("llm-providers.json")).unwrap(),
                raw
            );
            assert!(!root.path().join("llm-providers.json.lock").exists());
        }
    }
}
