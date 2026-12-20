//! Physical cutover for the shared Rust/legacy Node Evidence writer.
use crate::{BoundDirectory, DirectoryLock, StoreError, durable_jsonl as log, files, platform};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path, time::Duration};

const ORIGINAL: &str = "evidence-index.jsonl";
const ARCHIVE: &str = "evidence-index.adr152-retired.jsonl";
const FENCE: &str = "adr152-retired";
const RECEIPT: &str = "evidence-index-retirement.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceRetirement {
    Archived,
    RecoveredArchive,
    Missing,
}

/// Run with the daemon's data-home lifetime lock held and after draining old
/// hosts. The legacy mkdir lock still has to be won against in-flight writers.
pub fn retire_legacy_evidence(home: &Path) -> Result<EvidenceRetirement, StoreError> {
    retire(home, || Ok(()))
}

fn retire(
    home: &Path,
    after_archive: impl FnOnce() -> Result<(), StoreError>,
) -> Result<EvidenceRetirement, StoreError> {
    let directory = log::directory(&home.join("goal-plans"))?;
    let owner = BoundDirectory::open(&directory).map_err(|_| StoreError::ReadFailed)?;
    // Separate from the permanent legacy fence. Only one new host attempts
    // recovery and receipt publication, even after the legacy lock is sealed.
    let receipt = directory.join(RECEIPT);
    let _migration = DirectoryLock::acquire_recoverable(&receipt, Duration::ZERO, None)?;
    let original = directory.join(ORIGINAL);
    let archive = directory.join(ARCHIVE);
    let lock_name = format!("{ORIGINAL}.lock");
    let fenced = match fs::symlink_metadata(directory.join(&lock_name)) {
        Ok(meta) if meta.is_dir() => {
            let lock_dir = owner
                .child(&lock_name, false)
                .map_err(|_| StoreError::ReadFailed)?;
            file_exists(&lock_dir.path().join(FENCE))?
        }
        Ok(_) => return Err(StoreError::ReadFailed),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => return Err(StoreError::ReadFailed),
    };
    if !fenced {
        let lock = DirectoryLock::acquire_recoverable(&original, Duration::ZERO, None)?;
        lock.seal(FENCE)?;
    }
    let check = || {
        owner
            .check_current()
            .map_err(|_| StoreError::VersionChanged)
    };
    check()?;
    if let Some(bytes) = files::read(&receipt, 512)? {
        let outcome = serde_json::from_slice(&bytes).map_err(|_| StoreError::ReadFailed)?;
        if file_exists(&original)?
            || file_exists(&archive)?
                != matches!(
                    outcome,
                    EvidenceRetirement::Archived | EvidenceRetirement::RecoveredArchive
                )
        {
            return Err(StoreError::VersionChanged);
        }
        return Ok(outcome);
    }
    let outcome = match (file_exists(&original)?, file_exists(&archive)?) {
        (true, true) => return Err(StoreError::VersionChanged),
        (true, false) => {
            let held = file_identity(&original)?;
            check()?;
            owner
                .publish_child(ORIGINAL, ARCHIVE)
                .map_err(|_| StoreError::ReadFailed)?;
            if file_identity(&archive)? != held || file_exists(&original)? {
                return Err(StoreError::VersionChanged);
            }
            after_archive()?;
            EvidenceRetirement::Archived
        }
        (false, true) => EvidenceRetirement::RecoveredArchive,
        (false, false) => EvidenceRetirement::Missing,
    };
    let bytes = serde_json::to_vec(&outcome).map_err(|_| StoreError::ReadFailed)?;
    log::replace_checked(&receipt, &bytes, None, check)?;
    Ok(outcome)
}

fn file_exists(path: &Path) -> Result<bool, StoreError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => {
            #[cfg(windows)]
            if platform::is_reparse_point(&meta) {
                return Err(StoreError::ReadFailed);
            }
            Ok(true)
        }
        Ok(_) => Err(StoreError::ReadFailed),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(StoreError::ReadFailed),
    }
}

fn file_identity(path: &Path) -> Result<(u64, u64), StoreError> {
    if !file_exists(path)? {
        return Err(StoreError::VersionChanged);
    }
    platform::path_dev_ino(path).map_err(|_| StoreError::ReadFailed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufWriter, Write};

    #[test]
    fn adr152_g01_metadata_only_cutover_resumes_after_interrupted_archive() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("goal-plans");
        fs::create_dir(&dir).unwrap();
        let original = dir.join(ORIGINAL);
        let archive = dir.join(ARCHIVE);
        let mut writer = BufWriter::new(fs::File::create(&original).unwrap());
        // Keep the same line count and volume as the reported production ledger.
        // The final records deliberately are not JSON to detect validation by parsing.
        let line = [b'X'; 907];
        for index in 0..93_146 {
            writer
                .write_all(&line[..if index < 38_228 { 907 } else { 906 }])
                .unwrap();
            writer.write_all(b"\n").unwrap();
        }
        writer.flush().unwrap();
        drop(writer);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&original, fs::Permissions::from_mode(0o000)).unwrap();
        }
        let size = fs::metadata(&original).unwrap().len();
        let old_writer = DirectoryLock::acquire(&original, Duration::ZERO, None).unwrap();
        assert_eq!(
            retire_legacy_evidence(home.path()),
            Err(StoreError::LockBusy)
        );
        assert!(!archive.exists());
        old_writer.release().unwrap();

        assert_eq!(
            retire(home.path(), || Err(StoreError::CommitUncertain)),
            Err(StoreError::CommitUncertain)
        );
        assert!(!dir.join(RECEIPT).exists());
        assert!(!original.exists());
        assert_eq!(fs::metadata(&archive).unwrap().len(), size);
        assert!(matches!(
            DirectoryLock::acquire(&original, Duration::ZERO, None),
            Err(StoreError::LockBusy)
        ));
        assert_eq!(
            retire_legacy_evidence(home.path()),
            Ok(EvidenceRetirement::RecoveredArchive)
        );
        assert_eq!(
            retire_legacy_evidence(home.path()),
            Ok(EvidenceRetirement::RecoveredArchive)
        );
        assert_eq!(fs::metadata(&archive).unwrap().len(), size);
    }

    #[test]
    fn adr152_g01_missing_and_conflicting_archive_are_safe() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(
            retire_legacy_evidence(home.path()),
            Ok(EvidenceRetirement::Missing)
        );
        assert_eq!(
            retire_legacy_evidence(home.path()),
            Ok(EvidenceRetirement::Missing)
        );
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("goal-plans");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join(ORIGINAL), "original").unwrap();
        fs::write(dir.join(ARCHIVE), "archive").unwrap();
        assert_eq!(
            retire_legacy_evidence(home.path()),
            Err(StoreError::VersionChanged)
        );
        assert_eq!(fs::read(dir.join(ORIGINAL)).unwrap(), b"original");
        assert_eq!(fs::read(dir.join(ARCHIVE)).unwrap(), b"archive");
    }

    #[test]
    #[cfg(unix)]
    fn adr152_g01_symlink_rejected_after_fencing_legacy_writer() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("goal-plans");
        fs::create_dir(&dir).unwrap();
        let unrelated = home.path().join("unrelated");
        fs::write(&unrelated, "untouched").unwrap();
        std::os::unix::fs::symlink(&unrelated, dir.join(ORIGINAL)).unwrap();
        assert_eq!(
            retire_legacy_evidence(home.path()),
            Err(StoreError::ReadFailed)
        );
        assert!(!dir.join(ARCHIVE).exists());
        assert!(
            fs::symlink_metadata(dir.join(ORIGINAL))
                .unwrap()
                .is_symlink()
        );
        assert_eq!(fs::read(unrelated).unwrap(), b"untouched");
    }
}
