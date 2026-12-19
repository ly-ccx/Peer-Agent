//! Keep a bounded set of WAL readers between operations. Without a live
//! connection SQLite has to recover its shared-memory index at each open.
//! Idle handles still hold a generation lease and are evicted before maintenance.
use super::*;
use std::{
    collections::VecDeque,
    ops::{Deref, DerefMut},
    path::PathBuf,
    sync::Mutex,
    time::{Duration, Instant},
};

static IDLE: Mutex<VecDeque<Handle>> = Mutex::new(VecDeque::new());
struct Handle {
    db: Connection,
    _lease: File,
    path: PathBuf,
    key: (u64, u64),
    idle: Instant,
}
pub(crate) struct Checkout(Option<Handle>);
impl Deref for Checkout {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        &self.0.as_ref().expect("active checkout").db
    }
}
impl DerefMut for Checkout {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.0.as_mut().expect("active checkout").db
    }
}
impl Drop for Checkout {
    fn drop(&mut self) {
        let Some(mut handle) = self.0.take() else {
            return;
        };
        if !handle.db.is_autocommit() {
            return;
        }
        handle.idle = Instant::now();
        if let Ok(mut idle) = IDLE.lock() {
            idle.push_front(handle);
            idle.truncate(6);
        }
    }
}
pub(super) fn evict(root: &Path) {
    if let Ok(mut idle) = IDLE.lock() {
        let path = root
            .canonicalize()
            .unwrap_or_else(|_| root.to_owned())
            .join(DB);
        idle.retain(|h| h.path != path && h.idle.elapsed() < Duration::from_secs(5));
    }
}
pub(super) fn expire() {
    if let Ok(mut idle) = IDLE.lock() {
        idle.retain(|h| h.idle.elapsed() < Duration::from_secs(5))
    }
}
pub(super) fn checkout(root: &Path) -> Result<Checkout> {
    let path = root.canonicalize().map_err(io)?.join(DB);
    let version = files::raw_identity(&path)?
        .filter(|m| m.size > 0)
        .ok_or(StoreError::ReadFailed)?;
    let key = (version.dev, version.ino);
    let cached = {
        let mut idle = IDLE.lock().map_err(|_| StoreError::ReadFailed)?;
        idle.iter()
            .position(|h| h.path == path && h.key == key && key.1 != 0)
            .and_then(|slot| idle.remove(slot))
    };
    let handle = if let Some(handle) = cached {
        handle
    } else {
        let guard = lease(root, false)?;
        let db = connect(&path, false)?;
        Handle {
            db,
            _lease: guard,
            path,
            key,
            idle: Instant::now(),
        }
    };
    if !ready(&handle.db)? {
        return Err(StoreError::VersionChanged);
    }
    Ok(Checkout(Some(handle)))
}
