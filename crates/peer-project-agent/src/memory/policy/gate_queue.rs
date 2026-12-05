//! FIFO admission within one process, with consecutive readers sharing a turn.

use std::{
    collections::{BTreeMap, HashMap},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, LazyLock, Mutex, PoisonError, Weak},
    thread::{self, ThreadId},
    time::Instant,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Read,
    Write,
}

#[derive(Default)]
struct State {
    readers: HashMap<ThreadId, usize>,
    writer: Option<ThreadId>,
    pending: BTreeMap<u64, Mode>,
    next_ticket: u64,
}

#[derive(Default)]
pub(super) struct GateQueue {
    state: Mutex<State>,
    changed: Condvar,
}

static QUEUES: LazyLock<Mutex<BTreeMap<PathBuf, Weak<GateQueue>>>> = LazyLock::new(Mutex::default);

impl GateQueue {
    pub(super) fn for_directory(directory: &Path) -> io::Result<Arc<Self>> {
        // Canonicalize only the queue key. The OS guard still validates the original path.
        let directory = directory.canonicalize()?;
        let mut queues = QUEUES.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(queue) = queues.get(&directory).and_then(Weak::upgrade) {
            return Ok(queue);
        }
        queues.retain(|_, queue| queue.strong_count() != 0);
        let queue = Arc::new(Self::default());
        queues.insert(directory, Arc::downgrade(&queue));
        Ok(queue)
    }

    pub(super) fn acquire(self: Arc<Self>, mode: Mode, deadline: Instant) -> Option<Permit> {
        let owner = thread::current().id();
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let ticket = state.next_ticket;
        state.next_ticket += 1;
        let blocked = |state: &State| {
            state.writer.is_some()
                || match mode {
                    Mode::Read => state
                        .pending
                        .range(..ticket)
                        .any(|(_, mode)| *mode == Mode::Write),
                    Mode::Write => {
                        !state.readers.is_empty() || state.pending.range(..ticket).next().is_some()
                    }
                }
        };
        if blocked(&state) {
            // A synchronous nested acquisition cannot wait for its own guard.
            // Callers with an active gate can reuse it to evaluate policy.
            if state.writer == Some(owner) || state.readers.contains_key(&owner) {
                return None;
            }
            state.pending.insert(ticket, mode);
            let (next, _) = self
                .changed
                .wait_timeout_while(
                    state,
                    deadline.saturating_duration_since(Instant::now()),
                    |state| blocked(state),
                )
                .unwrap_or_else(PoisonError::into_inner);
            state = next;
            state.pending.remove(&ticket);
            if blocked(&state) || Instant::now() >= deadline {
                self.changed.notify_all();
                return None;
            }
        } else if Instant::now() >= deadline {
            return None;
        }
        match mode {
            Mode::Read => *state.readers.entry(owner).or_default() += 1,
            Mode::Write => state.writer = Some(owner),
        }
        drop(state);
        Some(Permit {
            queue: self,
            mode,
            owner,
        })
    }
}

pub(super) struct Permit {
    queue: Arc<GateQueue>,
    pub(super) mode: Mode,
    owner: ThreadId,
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut state = self
            .queue
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match self.mode {
            Mode::Read => {
                let readers = state.readers.get_mut(&self.owner).expect("active reader");
                *readers -= 1;
                if *readers == 0 {
                    state.readers.remove(&self.owner);
                }
            }
            Mode::Write => state.writer = None,
        }
        if state.readers.is_empty() {
            self.queue.changed.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::policy::{
        CommitStatus, OS_LOCK_TIMEOUT, PolicyGate, PolicyPatch, PolicyRevisions, TIMEOUT,
        apply_memory_policy,
    };
    use peer_store::memory_migration_io::MemoryMigrationLock;
    use std::{fs, sync::mpsc, thread, time::Duration};

    fn fixture() -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        let profile = home.path().join("projects/ws/profile.json");
        fs::create_dir_all(profile.parent().unwrap()).unwrap();
        fs::write(profile, b"{}").unwrap();
        home
    }

    fn wait_for_pending(queue: &GateQueue, mode: Mode, count: usize) {
        let deadline = Instant::now() + TIMEOUT;
        while queue
            .state
            .lock()
            .unwrap()
            .pending
            .values()
            .filter(|&&m| m == mode)
            .count()
            < count
        {
            assert!(
                Instant::now() < deadline,
                "policy acquisitions never queued"
            );
            thread::yield_now();
        }
    }

    #[test]
    fn waiting_policy_writer_precedes_new_shared_reads() {
        let home = fixture();
        let root = home.path();
        let (initial_reader, before) = PolicyGate::open_read(root, "ws").unwrap();
        let queue = GateQueue::for_directory(&root.join("project-runtime/memory-policy")).unwrap();
        let alias = root.join("projects/..");
        let (ready_tx, ready_rx) = mpsc::channel();
        let (observed_tx, observed_rx) = mpsc::channel();

        thread::scope(|scope| {
            let writer = scope.spawn(|| {
                let began = Instant::now();
                let receipt = apply_memory_policy(
                    &alias,
                    "ws",
                    &PolicyPatch {
                        global_enabled: Some(false),
                        ..Default::default()
                    },
                    &PolicyRevisions {
                        settings_revision: Some(before.settings_revision.clone()),
                        ..Default::default()
                    },
                );
                eprintln!("Queued policy commit completed in {:?}", began.elapsed());
                receipt
            });
            wait_for_pending(&queue, Mode::Write, 1);
            // A nested read uses the held gate. Reacquisition behind this
            // writer must fail immediately instead of stalling both callers.
            let began = Instant::now();
            assert!(PolicyGate::open_read(root, "ws").is_err());
            assert!(began.elapsed() < OS_LOCK_TIMEOUT / 2);
            assert_eq!(
                initial_reader.evaluate("ws").unwrap().policy_epoch,
                before.policy_epoch
            );

            for _ in 0..4 {
                let ready = ready_tx.clone();
                let observed = observed_tx.clone();
                scope.spawn(move || {
                    ready.send(()).unwrap();
                    for _ in 0..32 {
                        let (_gate, policy) = PolicyGate::open_read(root, "ws").unwrap();
                        observed
                            .send((policy.use_memory, policy.policy_epoch))
                            .unwrap();
                        thread::sleep(Duration::from_millis(2));
                    }
                });
            }
            for _ in 0..4 {
                ready_rx.recv_timeout(TIMEOUT).unwrap();
            }
            let premature_read = observed_rx.recv_timeout(Duration::from_millis(25));
            drop(initial_reader);

            let receipt = writer.join().unwrap();
            assert!(premature_read.is_err(), "reader bypassed waiting writer");
            assert!(receipt.ok, "{receipt:?}");
            assert_eq!(receipt.settings_commit, CommitStatus::Applied);
            assert!(receipt.policy_epoch > before.policy_epoch);
            assert_eq!(receipt.effective.global_enabled, Some(false));
            for _ in 0..128 {
                assert_eq!(
                    observed_rx.recv_timeout(TIMEOUT),
                    Ok((false, receipt.policy_epoch))
                );
            }
        });
    }

    #[test]
    fn queued_shared_reads_precede_later_policy_writers() {
        let home = fixture();
        let root = home.path();
        let (initial_writer, before) = PolicyGate::open(root, "ws").unwrap();
        let queue = GateQueue::for_directory(&root.join("project-runtime/memory-policy")).unwrap();
        let (read_tx, read_rx) = mpsc::channel();
        let (written_tx, written_rx) = mpsc::channel();

        thread::scope(|scope| {
            let mut release_readers = Vec::new();
            for _ in 0..2 {
                let (release_tx, release_rx) = mpsc::channel();
                release_readers.push(release_tx);
                let read = read_tx.clone();
                scope.spawn(move || {
                    let (_gate, policy) = PolicyGate::open_read(root, "ws").unwrap();
                    read.send(policy.policy_epoch).unwrap();
                    release_rx.recv_timeout(TIMEOUT).unwrap();
                });
            }
            wait_for_pending(&queue, Mode::Read, 2);
            for _ in 0..4 {
                let written = written_tx.clone();
                scope.spawn(move || {
                    for _ in 0..32 {
                        let (_gate, policy) = PolicyGate::open(root, "ws").unwrap();
                        written.send(policy.policy_epoch).unwrap();
                    }
                });
            }
            wait_for_pending(&queue, Mode::Write, 4);
            drop(initial_writer);

            for _ in 0..2 {
                assert_eq!(read_rx.recv_timeout(TIMEOUT), Ok(before.policy_epoch));
            }
            assert!(
                written_rx.try_recv().is_err(),
                "writer bypassed queued readers"
            );
            for release in release_readers {
                release.send(()).unwrap();
            }
            for _ in 0..128 {
                assert_eq!(written_rx.recv_timeout(TIMEOUT), Ok(before.policy_epoch));
            }
        });
    }

    #[test]
    fn external_policy_lock_fails_closed_and_allows_retry() {
        let home = fixture();
        let root = home.path();
        let (reader, before) = PolicyGate::open_read(root, "ws").unwrap();
        drop(reader);
        let external =
            MemoryMigrationLock::acquire(&root.join("project-runtime/memory-policy")).unwrap();
        let patch = PolicyPatch {
            global_enabled: Some(false),
            ..Default::default()
        };
        let revisions = PolicyRevisions {
            settings_revision: Some(before.settings_revision),
            ..Default::default()
        };

        let began = Instant::now();
        let receipt = apply_memory_policy(root, "ws", &patch, &revisions);
        let elapsed = began.elapsed();
        eprintln!("Policy commit fenced by external lock returned in {elapsed:?}");
        assert!(
            elapsed < OS_LOCK_TIMEOUT + OS_LOCK_TIMEOUT / 2,
            "retried lock: {elapsed:?}"
        );
        assert!(!receipt.ok);
        assert_eq!(receipt.policy_epoch, 0);
        assert_eq!(receipt.settings_commit, CommitStatus::Failed);
        assert_eq!(
            receipt.effective.reason_codes,
            ["memory_policy_unavailable"]
        );
        assert_eq!(receipt.effective.global_enabled, None);
        assert!(!root.join("settings.json").exists());

        drop(external);
        let receipt = apply_memory_policy(root, "ws", &patch, &revisions);
        assert!(receipt.ok, "{receipt:?}");
        assert!(receipt.policy_epoch > before.policy_epoch);
        assert_eq!(receipt.effective.global_enabled, Some(false));
    }
}
