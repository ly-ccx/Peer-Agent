//! Each managed profile carries a private owner lock and a durable launch record.
//! Recovery never signals a discovered PID. The owner's pipe (Unix) or Job
//! handle (Windows) ends its process tree when Core exits, including SIGKILL.
use crate::BrowserError;
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::Path,
};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
use tempfile::{NamedTempFile, TempDir};

type Result<T> = std::result::Result<T, BrowserError>;
const LOCK: &str = ".peer-browser-owner";
const RECORD: &str = ".peer-browser-lease-v1";

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Identity {
    pid: u32,
    started: u64,
}
impl Identity {
    pub(crate) fn read(pid: u32) -> Option<Self> {
        let id = Pid::from_u32(pid);
        let mut sys = System::new();
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[id]),
            true,
            ProcessRefreshKind::nothing(),
        );
        sys.process(id)
            .map(|p| Self {
                pid,
                started: p.start_time(),
            })
            .filter(|p| p.started != 0)
    }
    pub(crate) fn live(&self) -> bool {
        Self::read(self.pid).as_ref() == Some(self)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u8,
    profile: String,
    owner: Identity,
    process: Option<Identity>,
}
pub(crate) struct ProfileLease {
    lock: File,
    directory: TempDir,
    manifest: Manifest,
}
impl ProfileLease {
    pub(crate) fn create(root: &Path) -> Result<Self> {
        let owner = Identity::read(std::process::id()).ok_or(BrowserError::ProfileUnavailable)?;
        let directory = tempfile::Builder::new()
            .prefix("managed-")
            .rand_bytes(16)
            .tempdir_in(root)
            .map_err(|_| BrowserError::ProfileUnavailable)?;
        let lock = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(directory.path().join(LOCK))
            .map_err(|_| BrowserError::ProfileUnavailable)?;
        lock.try_lock_exclusive()
            .map_err(|_| BrowserError::ProfileUnavailable)?;
        let manifest = Manifest {
            version: 1,
            profile: directory
                .path()
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or(BrowserError::ProfileUnavailable)?
                .into(),
            owner,
            process: None,
        };
        let profile = Self {
            directory,
            lock,
            manifest,
        };
        profile.persist()?;
        Ok(profile)
    }
    fn persist(&self) -> Result<()> {
        let mut file =
            NamedTempFile::new_in(self.path()).map_err(|_| BrowserError::ProfileUnavailable)?;
        serde_json::to_writer(&mut file, &self.manifest)
            .map_err(|_| BrowserError::ProfileUnavailable)?;
        file.flush()
            .and_then(|_| file.as_file().sync_all())
            .map_err(|_| BrowserError::ProfileUnavailable)?;
        file.persist(self.path().join(RECORD))
            .map_err(|_| BrowserError::ProfileUnavailable)?;
        Ok(())
    }
    pub(crate) fn started(&mut self, pid: u32) -> Result<()> {
        self.manifest.process = Some(Identity::read(pid).ok_or(BrowserError::BrowserUnavailable)?);
        self.persist()
    }
    pub(crate) fn path(&self) -> &Path {
        self.directory.path()
    }
    pub(crate) fn close(self) -> std::io::Result<()> {
        drop(self.lock);
        self.directory.close()
    }
    pub(crate) fn keep(self) {
        let _ = self.directory.keep();
    }
}

pub(crate) async fn recover(root: &Path) -> Result<()> {
    let root = root.to_owned();
    tokio::task::spawn_blocking(move || recover_owned(&root))
        .await
        .map_err(|_| BrowserError::CleanupIncomplete)?
}

pub(crate) fn recover_owned(root: &Path) -> Result<()> {
    match fs::symlink_metadata(root) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Ok(m) if m.is_dir() && !m.is_symlink() => (),
        _ => return Err(BrowserError::CleanupIncomplete),
    }
    for _ in 0..40 {
        let pending = scan(root)?;
        if !pending {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    Err(BrowserError::CleanupIncomplete)
}

fn scan(root: &Path) -> Result<bool> {
    let mut pending = false;
    for entry in fs::read_dir(root).map_err(|_| BrowserError::CleanupIncomplete)? {
        let entry = entry.map_err(|_| BrowserError::CleanupIncomplete)?;
        let name = entry.file_name();
        let Some(suffix) = name.to_str().and_then(|n| n.strip_prefix("managed-")) else {
            continue;
        };
        if suffix.len() != 16
            || !suffix.bytes().all(|b| b.is_ascii_alphanumeric())
            || !entry.file_type().is_ok_and(|t| t.is_dir())
        {
            continue;
        }
        let path = entry.path();
        let lock = path.join(LOCK);
        let record = path.join(RECORD);
        if !fs::symlink_metadata(&lock).is_ok_and(|m| m.is_file() && m.len() == 0)
            || !fs::symlink_metadata(&record).is_ok_and(|m| m.is_file() && m.len() <= 1024)
        {
            continue;
        }
        let Ok(lock) = OpenOptions::new().read(true).write(true).open(lock) else {
            continue;
        };
        if lock.try_lock_exclusive().is_err() {
            continue;
        }
        let mut bytes = Vec::new();
        if File::open(&record)
            .and_then(|f| f.take(1025).read_to_end(&mut bytes))
            .is_err()
            || bytes.len() > 1024
        {
            continue;
        }
        let Ok(saved) = serde_json::from_slice::<Manifest>(&bytes) else {
            continue;
        };
        if saved.version != 1 || name.to_str() != Some(&saved.profile) || saved.owner.live() {
            continue;
        }
        if saved.process.as_ref().is_some_and(Identity::live) {
            pending = true;
            continue;
        }
        drop(lock);
        fs::remove_dir_all(path)
            .or_else(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    Ok(())
                } else {
                    Err(e)
                }
            })
            .map_err(|_| BrowserError::CleanupIncomplete)?;
    }
    Ok(pending)
}
