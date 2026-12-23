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

pub(super) fn watch_directories(
    paths: &[&Path],
    tx: watch::Sender<bool>,
) -> Result<Subscription, StoreError> {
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
    let socket =
        AsyncFd::with_interest(watcher, Interest::READABLE).map_err(|_| StoreError::ReadFailed)?;
    let publisher = Publisher(tx);
    Ok(Subscription(tokio::spawn(async move {
        while let Ok(mut ready) = socket.readable().await {
            let mut changed = false;
            while let Some(event) = socket.get_ref().poll(None) {
                if matches!(
                    event.data,
                    EventData::Error(_)
                        | EventData::Vnode(Vnode::Delete | Vnode::Rename | Vnode::Revoke)
                ) {
                    // This watch no longer covers the authoritative path.
                    return;
                }
                changed = true;
            }
            ready.clear_ready();
            if changed {
                publisher.0.send_modify(|_| {});
            }
        }
    })))
}
