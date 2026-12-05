//! Writer-preferred admission within one process, before taking the OS lock.

use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, LazyLock, Mutex, PoisonError, Weak},
    time::Instant,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Read,
    Write,
}

#[derive(Default)]
struct State {
    active_readers: usize,
    waiting_writers: usize,
    writer_active: bool,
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
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if mode == Mode::Write {
            state.waiting_writers += 1;
        }
        let blocked = |state: &State| {
            state.writer_active
                || match mode {
                    Mode::Read => state.waiting_writers != 0,
                    Mode::Write => state.active_readers != 0,
                }
        };
        let (mut state, waited) = self
            .changed
            .wait_timeout_while(
                state,
                deadline.saturating_duration_since(Instant::now()),
                |state| blocked(state),
            )
            .unwrap_or_else(PoisonError::into_inner);
        if mode == Mode::Write {
            state.waiting_writers -= 1;
        }
        if waited.timed_out() || blocked(&state) || Instant::now() >= deadline {
            // If the last waiting writer leaves, readers can join active readers again.
            if mode == Mode::Write && state.waiting_writers == 0 {
                self.changed.notify_all();
            }
            return None;
        }
        match mode {
            Mode::Read => state.active_readers += 1,
            Mode::Write => state.writer_active = true,
        }
        drop(state);
        Some(Permit { queue: self, mode })
    }
}

pub(super) struct Permit {
    queue: Arc<GateQueue>,
    pub(super) mode: Mode,
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut state = self
            .queue
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match self.mode {
            Mode::Read => state.active_readers -= 1,
            Mode::Write => state.writer_active = false,
        }
        if state.active_readers == 0 {
            self.queue.changed.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::policy::{
        CommitStatus, PolicyGate, PolicyPatch, PolicyRevisions, TIMEOUT, apply_memory_policy,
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
            let deadline = Instant::now() + TIMEOUT;
            while queue.state.lock().unwrap().waiting_writers == 0 {
                assert!(Instant::now() < deadline, "policy writer never queued");
                thread::yield_now();
            }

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
        assert!(elapsed < TIMEOUT + TIMEOUT / 2, "retried lock: {elapsed:?}");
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
