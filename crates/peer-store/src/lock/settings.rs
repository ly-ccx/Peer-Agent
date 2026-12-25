//! Settings writers publish one file by atomic replacement. A reader can
//! observe the previous commit during contention, but never reclaim a bare lock.
use super::*;

impl DirectoryLock {
    pub fn acquire_settings(home: &Path, timeout: Duration) -> Result<Self, StoreError> {
        let file = home.join("settings.json");
        let path = lock_path(&file);
        // Older Core writers use v1. Keep their nonce election and positive
        // death proof, without admitting v1 to unrelated v2 transactions.
        if let Ok(id) = directory_identity(&path)
            && let Some(old) = Owner::read(&path)
            && old.version == 1
            && local_hostname().as_deref() == Some(old.host.as_str())
            && pid_is_dead(old.pid)
        {
            quarantine_lock(&path, id, Some(&old.nonce))?;
        }
        Self::acquire_v2(&file, timeout, None)
    }
}

/// Read one bounded, stable publication. Do not follow links or mistake a
/// partially observed update for a missing document.
pub fn settings_snapshot(home: &Path) -> Result<Option<Vec<u8>>, StoreError> {
    let file = home.join("settings.json");
    for attempt in 0..3 {
        match files::read(&file, 4 * 1024 * 1024) {
            Err(StoreError::VersionChanged) if attempt < 2 => thread::sleep(LOCK_RETRY_DELAY),
            result => return result,
        }
    }
    Err(StoreError::VersionChanged)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_snapshot_never_displaces_a_writer_or_unowned_lock() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let file = home.join("settings.json");
        let lock = lock_path(&file);
        let held = DirectoryLock::acquire_settings(home, Duration::ZERO).unwrap();
        assert_eq!(Owner::read(&lock).unwrap().version, 2);
        held.replace_file(&file, b"{}").unwrap();
        for _ in 0..2 {
            assert!(matches!(
                DirectoryLock::acquire_settings(home, Duration::ZERO),
                Err(StoreError::LockBusy)
            ));
            assert_eq!(settings_snapshot(home).unwrap().unwrap(), b"{}");
            held.check_owned().unwrap();
        }
        held.release().unwrap();
        assert!(!lock.exists());
        fs::create_dir(&lock).unwrap();
        assert!(matches!(
            DirectoryLock::acquire_settings(home, Duration::ZERO),
            Err(StoreError::LockBusy)
        ));
        assert_eq!(fs::read_dir(&lock).unwrap().count(), 0);
    }
}
