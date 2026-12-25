//! The only automatic bare-lock exception is the v1 single-file settings
//! transaction. A v2 writer publishes a populated directory in one rename.
use super::lock_daemon_lifetime;
use std::{
    fs::{self, File, Metadata},
    io,
    os::unix::fs::MetadataExt,
    path::Path,
    time::Duration,
};

const GRACE: Duration = Duration::from_secs(30);

/// Private construction keeps recovery bound to the acquired kernel lock and
/// its original data home. Descriptor probes and stdio never obtain this type.
pub(super) struct Lifetime<'a> {
    home: &'a Path,
    held: File,
}

impl<'a> Lifetime<'a> {
    pub(super) fn acquire(home: &'a Path) -> io::Result<Self> {
        Ok(Self {
            home,
            held: lock_daemon_lifetime(home)?,
        })
    }

    pub(super) fn recover_settings(&self) {
        if self.try_recover().unwrap_or(false) {
            // The GUI daemon has no stderr sink. Use the existing bounded local
            // audit stream without recording the home, settings, or owner IDs.
            crate::obligation_log::append_obligation_log(
                self.home,
                &serde_json::json!({"event":"reclaimed_aged_empty_v1_dir_lock","scope":"settings"}),
            );
        }
    }

    fn try_recover(&self) -> io::Result<bool> {
        let path = self.home.join("settings.json.lock");
        let first = fs::symlink_metadata(&path)?;
        let owner = self.held.metadata()?;
        let eligible = |m: &Metadata| -> io::Result<bool> {
            Ok(m.is_dir()
                && m.uid() == owner.uid()
                && m.mode() & 0o022 == 0
                && m.modified()?.elapsed().is_ok_and(|age| age >= GRACE))
        };
        if !eligible(&first)? || fs::read_dir(&path)?.next().is_some() {
            return Ok(false);
        }

        // An unlink/replacement of the daemon lock invalidates our authority.
        let authority = fs::symlink_metadata(self.home.join(".core-daemon.lock"))?;
        if !authority.is_file() || authority.nlink() != 1 || !same(&owner, &authority) {
            return Ok(false);
        }
        let last = fs::symlink_metadata(&path)?;
        if !same(&first, &last) || first.modified()? != last.modified()? || !eligible(&last)? {
            return Ok(false);
        }
        // rmdir refuses a racing owner publication. Never recurse or move a
        // potentially live writer. The normal settings lock still gates writes.
        fs::remove_dir(path)?;
        Ok(true)
    }
}

fn same(a: &Metadata, b: &Metadata) -> bool {
    (a.dev(), a.ino()) == (b.dev(), b.ino())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings_rpc::merge_settings_raw;
    use peer_store::DirectoryLock;
    use std::time::SystemTime;

    fn fixture() -> (tempfile::TempDir, std::path::PathBuf) {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("settings.json.lock");
        fs::create_dir(&path).unwrap();
        (home, path)
    }

    fn age(path: &Path) {
        File::open(path)
            .unwrap()
            .set_modified(SystemTime::now() - GRACE)
            .unwrap();
    }

    #[test]
    fn aged_empty_settings_lock_recovers_and_saves() {
        let (dir, path) = fixture();
        let home = dir.path();
        age(&path);
        assert!(DirectoryLock::acquire_settings(home, Duration::ZERO).is_err());
        let daemon = Lifetime::acquire(home).unwrap();
        assert!(Lifetime::acquire(home).is_err());
        daemon.recover_settings();
        assert!(!path.exists());
        daemon.recover_settings();
        let log = fs::read_to_string(home.join("logs/obligation.log")).unwrap();
        assert_eq!(log.matches("reclaimed_aged_empty_v1_dir_lock").count(), 1);
        let update = serde_json::json!({"locale":"zh-CN"});
        merge_settings_raw(home, update.as_object().unwrap().clone()).unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&fs::read(home.join("settings.json")).unwrap()).unwrap();
        assert_eq!(saved["locale"], "zh-CN");
        assert!(!path.exists());
    }

    #[test]
    fn young_or_future_empty_lock_stays_busy() {
        let (dir, path) = fixture();
        let daemon = Lifetime::acquire(dir.path()).unwrap();
        for offset in [Duration::ZERO, GRACE] {
            File::open(&path)
                .unwrap()
                .set_modified(SystemTime::now() + offset)
                .unwrap();
            daemon.recover_settings();
            assert!(path.is_dir());
            assert!(DirectoryLock::acquire_settings(dir.path(), Duration::ZERO).is_err());
        }
    }

    #[test]
    fn unknown_contents_links_and_replaced_authority_are_preserved() {
        let (dir, path) = fixture();
        let home = dir.path();
        let daemon = Lifetime::acquire(home).unwrap();
        fs::write(path.join("unknown"), b"keep").unwrap();
        age(&path);
        daemon.recover_settings();
        assert_eq!(fs::read(path.join("unknown")).unwrap(), b"keep");
        assert!(DirectoryLock::acquire_settings(home, Duration::ZERO).is_err());
        let target = home.join("other");
        fs::rename(&path, &target).unwrap();
        fs::remove_file(target.join("unknown")).unwrap();
        age(&target);
        std::os::unix::fs::symlink(&target, &path).unwrap();
        daemon.recover_settings();
        assert!(path.is_symlink() && target.is_dir());
        fs::remove_file(&path).unwrap();
        fs::rename(target, &path).unwrap();
        age(&path);
        fs::rename(home.join(".core-daemon.lock"), home.join("old")).unwrap();
        let _new = Lifetime::acquire(home).unwrap();
        daemon.recover_settings();
        assert!(path.is_dir());
    }
}
