//! Watch only directory vnodes. The generic kqueue backend can recursively
//! register new children, including SQLite files whose POSIX locks we must
//! never release by closing an unrelated descriptor.
use super::*;
use kqueue::{EventData, EventFilter, FilterFlag, Vnode, Watcher};
use tokio::io::{Interest, unix::AsyncFd};

pub(super) struct Subscription(tokio::task::JoinHandle<()>);
impl Drop for Subscription {
    fn drop(&mut self) {
        self.0.abort();
    }
}

// A stopped reactor must also revoke receivers on another runtime.
struct Publisher(watch::Sender<bool>);
impl Drop for Publisher {
    fn drop(&mut self) {
        self.0.send_modify(|live| *live = false);
    }
}

const RETRY_BACKOFFS_MS: [u64; 3] = [100, 300, 1000];

fn build_watcher(paths: &[PathBuf]) -> Result<AsyncFd<Watcher>, StoreError> {
    let mut watcher = Watcher::new().map_err(|_| StoreError::ReadFailed)?;
    for path in paths {
        watcher
            .add_filename(
                path,
                EventFilter::EVFILT_VNODE,
                FilterFlag::NOTE_DELETE
                    | FilterFlag::NOTE_WRITE
                    | FilterFlag::NOTE_RENAME
                    | FilterFlag::NOTE_REVOKE,
            )
            .map_err(|_| StoreError::ReadFailed)?;
    }
    watcher.watch().map_err(|_| StoreError::ReadFailed)?;
    AsyncFd::with_interest(watcher, Interest::READABLE).map_err(|_| StoreError::ReadFailed)
}

pub(super) fn watch_directories(
    paths: &[&Path],
    tx: watch::Sender<bool>,
) -> Result<Subscription, StoreError> {
    let owned_paths: Vec<PathBuf> = paths.iter().map(|p| (*p).to_owned()).collect();
    let mut socket = build_watcher(&owned_paths)?;
    let publisher = Publisher(tx);
    Ok(Subscription(tokio::spawn(async move {
        let mut retries = 0usize;
        'outer: loop {
            while let Ok(mut ready) = socket.readable().await {
                let mut changed = false;
                let mut transient_error = false;
                while let Some(event) = socket.get_ref().poll(None) {
                    match event.data {
                        EventData::Vnode(Vnode::Delete | Vnode::Rename | Vnode::Revoke) => {
                            // The authoritative directory itself was removed or replaced.
                            return;
                        }
                        EventData::Error(_) => {
                            transient_error = true;
                        }
                        _ => {
                            changed = true;
                        }
                    }
                }
                ready.clear_ready();
                if transient_error {
                    break;
                }
                retries = 0;
                if changed {
                    publisher.0.send_modify(|_| {});
                }
            }
            // Retry bounded re-subscription on transient kqueue EventData::Error
            // rather than dropping Publisher and killing every live worker at once.
            while retries < RETRY_BACKOFFS_MS.len() {
                let delay = Duration::from_millis(RETRY_BACKOFFS_MS[retries]);
                retries += 1;
                tokio::time::sleep(delay).await;
                if let Ok(rebuilt) = build_watcher(&owned_paths) {
                    socket = rebuilt;
                    publisher.0.send_modify(|_| {});
                    continue 'outer;
                }
            }
            return;
        }
    })))
}
