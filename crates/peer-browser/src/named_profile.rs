//! User-created profiles. The metadata and lock sit outside Chromium's data directory.
use crate::BrowserError;
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

type Result<T> = std::result::Result<T, BrowserError>;
const INVALID: BrowserError = BrowserError::ProfileUnavailable;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NamedProfile {
    pub profile_id: String,
    pub name: String,
    workspace_id: String,
    owner_bot_id: String,
}

pub struct ProfileCatalog {
    root: PathBuf,
}
pub(crate) struct NamedLease {
    directory: PathBuf,
    _lock: File,
}

fn directory(path: &Path) -> Result<()> {
    if fs::symlink_metadata(path).map_err(|_| INVALID)?.is_dir() {
        Ok(())
    } else {
        Err(INVALID)
    }
}

fn valid_id(id: &str) -> bool {
    id.strip_prefix("named-")
        .and_then(|s| Uuid::parse_str(s).ok())
        .is_some_and(|v| format!("named-{v}") == id)
}

impl ProfileCatalog {
    pub fn new(home: &Path) -> Self {
        Self {
            root: home.join("project-runtime").join("browser-named-profiles"),
        }
    }
    fn ensure_root(&self) -> Result<()> {
        for path in [self.root.parent().ok_or(INVALID)?, self.root.as_path()] {
            match fs::create_dir(path) {
                Ok(()) => (),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
                Err(_) => return Err(INVALID),
            }
            directory(path)?;
        }
        Ok(())
    }
    // Only the successful, explicit delete path publishes this tombstone after revoking
    // grants under the run lock. A crash can interrupt the subsequent physical unlink.
    fn finish_deletions(&self) -> Result<()> {
        for entry in fs::read_dir(&self.root).map_err(|_| INVALID)? {
            let entry = entry.map_err(|_| INVALID)?;
            let name = entry.file_name();
            if !name
                .to_str()
                .and_then(|s| s.strip_prefix(".deleting-"))
                .is_some_and(valid_id)
            {
                continue;
            }
            if !entry.file_type().map_err(|_| INVALID)?.is_dir() {
                return Err(INVALID);
            }
            match fs::remove_dir_all(entry.path()) {
                Ok(()) => (),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(_) => return Err(BrowserError::CleanupIncomplete),
            }
        }
        Ok(())
    }

    fn entry(&self, id: &str) -> Result<PathBuf> {
        if !valid_id(id) {
            return Err(INVALID);
        }
        directory(self.root.parent().ok_or(INVALID)?)?;
        directory(&self.root)?;
        let path = self.root.join(id);
        directory(&path)?;
        Ok(path)
    }
    fn read(&self, id: &str) -> Result<NamedProfile> {
        let file = self.entry(id)?.join("owner.json");
        if !fs::symlink_metadata(&file).map_err(|_| INVALID)?.is_file() {
            return Err(INVALID);
        }
        let mut bytes = Vec::new();
        File::open(file)
            .map_err(|_| INVALID)?
            .take(4097)
            .read_to_end(&mut bytes)
            .map_err(|_| INVALID)?;
        if bytes.len() > 4096 {
            return Err(INVALID);
        }
        let profile: NamedProfile = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
        if profile.profile_id != id {
            return Err(INVALID);
        }
        Ok(profile)
    }
    pub fn create(&self, workspace: &str, bot: &str, name: &str) -> Result<NamedProfile> {
        let name = name.trim();
        if [workspace, bot, name]
            .iter()
            .any(|v| v.is_empty() || v.len() > 200 || v.chars().any(char::is_control))
        {
            return Err(INVALID);
        }
        self.ensure_root()?;
        self.finish_deletions()?;
        let profile = NamedProfile {
            profile_id: format!("named-{}", Uuid::new_v4()),
            name: name.into(),
            workspace_id: workspace.into(),
            owner_bot_id: bot.into(),
        };
        let staging = tempfile::Builder::new()
            .prefix(".creating-")
            .tempdir_in(&self.root)
            .map_err(|_| INVALID)?;
        fs::create_dir(staging.path().join("data")).map_err(|_| INVALID)?;
        File::create_new(staging.path().join("run.lock")).map_err(|_| INVALID)?;
        let mut meta = File::create_new(staging.path().join("owner.json")).map_err(|_| INVALID)?;
        meta.write_all(&serde_json::to_vec(&profile).map_err(|_| INVALID)?)
            .and_then(|()| meta.sync_all())
            .map_err(|_| INVALID)?;
        drop(meta);
        fs::rename(staging.path(), self.root.join(&profile.profile_id)).map_err(|_| INVALID)?;
        Ok(profile)
    }
    pub fn list(&self, workspace: &str, bot: &str) -> Result<Vec<NamedProfile>> {
        if !self.root.try_exists().map_err(|_| INVALID)? {
            return Ok(vec![]);
        }
        directory(self.root.parent().ok_or(INVALID)?)?;
        directory(&self.root)?;
        self.finish_deletions()?;
        let mut profiles = Vec::new();
        for entry in fs::read_dir(&self.root).map_err(|_| INVALID)? {
            let entry = entry.map_err(|_| INVALID)?;
            let name = entry.file_name();
            if let Some(id) = name.to_str().filter(|v| valid_id(v)) {
                let profile = self.read(id)?;
                if profile.workspace_id == workspace && profile.owner_bot_id == bot {
                    profiles.push(profile);
                }
            }
        }
        profiles.sort_by(|a, b| (&a.name, &a.profile_id).cmp(&(&b.name, &b.profile_id)));
        Ok(profiles)
    }
    pub(crate) fn acquire(&self, workspace: &str, bot: &str, id: &str) -> Result<NamedLease> {
        let profile = self.read(id)?;
        if workspace != profile.workspace_id || bot != profile.owner_bot_id {
            return Err(INVALID);
        }
        let entry = self.entry(id)?;
        let path = entry.join("run.lock");
        if !fs::symlink_metadata(&path).map_err(|_| INVALID)?.is_file() {
            return Err(INVALID);
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|_| INVALID)?;
        lock.try_lock_exclusive().map_err(|_| BrowserError::Busy)?;
        if same_file::Handle::from_file(lock.try_clone().map_err(|_| INVALID)?)
            .map_err(|_| INVALID)?
            != same_file::Handle::from_path(&path).map_err(|_| INVALID)?
        {
            return Err(INVALID);
        }
        let process = entry.join("process.json");
        match fs::symlink_metadata(&process) {
            Ok(meta) if meta.is_file() && meta.len() < 1024 => {
                let identity: crate::lease::Identity =
                    serde_json::from_slice(&fs::read(&process).map_err(|_| INVALID)?)
                        .map_err(|_| INVALID)?;
                if identity.live() {
                    return Err(BrowserError::Busy);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            _ => return Err(INVALID),
        }
        let directory_path = entry.join("data");
        directory(&directory_path)?;
        Ok(NamedLease {
            directory: directory_path,
            _lock: lock,
        })
    }
    pub fn delete(
        &self,
        workspace: &str,
        bot: &str,
        id: &str,
        revoke: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let lease = self.acquire(workspace, bot, id)?;
        revoke()?;
        // Keep ownership serialized until deletion. On Windows the detached entry
        // must be named first so a new opener cannot race removal after unlock.
        let removed = self.root.join(format!(".deleting-{id}"));
        fs::rename(self.entry(id)?, &removed).map_err(|_| BrowserError::CleanupIncomplete)?;
        drop(lease);
        fs::remove_dir_all(removed).map_err(|_| BrowserError::CleanupIncomplete)
    }
}
impl NamedLease {
    pub(crate) fn started(&self, pid: u32) -> Result<()> {
        let identity = crate::lease::Identity::read(pid).ok_or(INVALID)?;
        let parent = self.directory.parent().ok_or(INVALID)?;
        let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|_| INVALID)?;
        serde_json::to_writer(temp.as_file_mut(), &identity).map_err(|_| INVALID)?;
        temp.as_file_mut().sync_all().map_err(|_| INVALID)?;
        temp.persist(parent.join("process.json"))
            .map_err(|_| INVALID)?;
        Ok(())
    }
    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reopened_catalog_finishes_interrupted_deletion_without_removing_live_profiles() {
        let home = tempfile::tempdir().unwrap();
        let catalog = ProfileCatalog::new(home.path());
        let keep = catalog.create("ws", "a", "Keep").unwrap();
        let deleted = catalog.create("ws", "a", "Remove").unwrap();
        let tombstone = catalog
            .root
            .join(format!(".deleting-{}", deleted.profile_id));
        fs::rename(catalog.entry(&deleted.profile_id).unwrap(), &tombstone).unwrap();
        let reopened = ProfileCatalog::new(home.path());
        assert_eq!(reopened.list("ws", "a").unwrap(), vec![keep]);
        assert!(!tombstone.exists());
    }
    #[test]
    fn released_profile_remains_bound_to_original_bot_and_workspace() {
        let home = tempfile::tempdir().unwrap();
        let catalog = ProfileCatalog::new(home.path());
        let id = catalog.create("ws", "a", "Research").unwrap().profile_id;
        let lease = catalog.acquire("ws", "a", &id).unwrap();
        assert!(matches!(
            catalog.acquire("ws", "a", &id),
            Err(BrowserError::Busy)
        ));
        assert!(matches!(
            catalog.acquire("ws", "b", &id),
            Err(BrowserError::ProfileUnavailable)
        ));
        fs::write(lease.directory().join("sentinel"), "owner a").unwrap();
        assert!(matches!(
            catalog.delete("ws", "a", &id, || panic!()),
            Err(BrowserError::Busy)
        ));
        drop(lease);
        let reopened = ProfileCatalog::new(home.path());
        for (ws, bot) in [
            ("ws", "b"),
            ("other", "a"),
            ("ws", "worker"),
            ("ws", "global"),
        ] {
            assert!(reopened.list(ws, bot).unwrap().is_empty());
            assert!(matches!(
                reopened.acquire(ws, bot, &id),
                Err(BrowserError::ProfileUnavailable)
            ));
        }
        let lease = reopened.acquire("ws", "a", &id).unwrap();
        assert_eq!(
            fs::read(lease.directory().join("sentinel")).unwrap(),
            b"owner a"
        );
        drop(lease);
        assert!(
            reopened
                .delete("ws", "a", &id, || Err(BrowserError::OriginDenied))
                .is_err()
        );
        reopened.delete("ws", "a", &id, || Ok(())).unwrap();
        assert!(reopened.list("ws", "a").unwrap().is_empty());
    }
}
