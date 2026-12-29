//! A single request owns its read transaction. Only the pool survives it.
use super::super::{ForegroundHead, LogicalTimelinePage, Result as StoreResult};
use super::*;

pub struct DirectoryReader(HeldPool);
/// A verified binding and its optional preview are separate facts from one
/// read transaction. A checksum error never becomes a successful empty page.
#[derive(Debug)]
pub enum DirectoryDetails {
    Verified(Box<(LogicalTimelinePage, ForegroundHead)>),
    HistoryUnavailable,
}
pub type DirectoryEntry = (String, Option<DirectoryDetails>);
type Entry = StoreResult<Option<DirectoryEntry>>;

impl DirectoryReader {
    pub fn open(data_home: &Path) -> StoreResult<Self> {
        let deadline = crate::ReadDeadline::after(Duration::from_secs(5));
        if crate::sqlite_file::read_pool::remaining(deadline, Instant::now()).is_none() {
            return Err(readers::unavailable(crate::sqlite_file::read_pool::Failure::Busy).into());
        }
        let routed = RoPool::route_until(data_home, deadline)?;
        let pool = routed
            .bounded_hold(deadline, move |loan| loan.verify_source())??
            .1;
        Ok(Self(pool))
    }

    /// Entries retain input order, including missing and individually unusable
    /// registrations. An interrupted cursor or lost transaction fails the batch.
    pub fn lookup(&self, keys: &[(&str, &str)], details: bool) -> StoreResult<Vec<Entry>> {
        if keys.is_empty() {
            return if crate::ReadDeadline::expired() {
                Err(readers::unavailable(crate::sqlite_file::read_pool::Failure::Busy).into())
            } else {
                Ok(Vec::new())
            };
        }
        let budget = if details {
            Duration::from_secs(5)
        } else {
            Duration::from_millis(50)
        };
        self.lookup_until(keys, details, Instant::now() + budget)
    }

    /// The caller may supply a shorter absolute deadline. A cold open never
    /// gets a fresh lock budget after queueing.
    pub fn lookup_until(
        &self,
        keys: &[(&str, &str)],
        details: bool,
        deadline: Instant,
    ) -> StoreResult<Vec<Entry>> {
        let deadline = crate::ReadDeadline::restrict(deadline);
        let now = Instant::now();
        if crate::sqlite_file::read_pool::remaining(deadline, now).is_none() {
            return Err(readers::unavailable(crate::sqlite_file::read_pool::Failure::Busy).into());
        }
        let wait = if details {
            Duration::from_millis(50)
        } else {
            Duration::from_millis(1)
        };
        let wait_until = deadline.min(now + wait);
        let keys: Vec<_> = keys
            .iter()
            .map(|(w, b)| (w.to_string(), b.to_string()))
            .collect();
        #[cfg(test)]
        let hook = AFTER_CHUNK.with(|slot| slot.take());
        self.0
            .run_with(deadline, wait_until, false, move |k| {
                let borrowed = keys
                    .iter()
                    .map(|(w, b)| (w.as_str(), b.as_str()))
                    .collect::<Vec<_>>();
                read(
                    k,
                    &borrowed,
                    details,
                    deadline,
                    #[cfg(test)]
                    hook,
                )
                .map_err(ActorError::from_kernel)
            })
            .map_err(Into::into)
    }
}

fn read(
    k: &MatterKernelV10,
    keys: &[(&str, &str)],
    details: bool,
    deadline: Instant,
    #[cfg(test)] mut hook: Option<Box<dyn FnOnce() + Send>>,
) -> StoreResult<Vec<Entry>> {
    let tx = k.db.unchecked_transaction()?;
    version(&tx)?;
    let mut entries = Vec::with_capacity(keys.len());
    for chunk in keys.chunks(128) {
        super::super::remaining(deadline)?;
        {
            // Ordinals make missing rows and duplicate keys unambiguous. The
            // unique (workspace_id,bot_id) index bounds each probe.
            let mut statement = tx.prepare_cached(
                "SELECT j.key,l.logical_conversation_id FROM json_each(?1) AS j
                 LEFT JOIN main.logical_conversations AS l
                   ON l.workspace_id=j.value->>'$[0]' AND l.bot_id=j.value->>'$[1]'
                 ORDER BY j.key",
            )?;
            let mut rows = statement.query([serde_json::to_string(chunk)?])?;
            for (i, (w, b)) in chunk.iter().enumerate() {
                let row = rows.next()?.ok_or(Error::Corrupt)?;
                if row.get::<_, usize>(0)? != i {
                    return Err(Error::Corrupt);
                }
                let entry = (|| {
                    if [w, b]
                        .iter()
                        .any(|s| s.trim().is_empty() || s.contains('\0'))
                    {
                        return Err(Error::Invalid);
                    }
                    let id = row.get::<_, Option<String>>(1)?;
                    if id
                        .as_ref()
                        .is_some_and(|s| s.trim().is_empty() || s.contains('\0'))
                    {
                        return Err(Error::Corrupt);
                    }
                    Ok(id.map(|id| (id, None)))
                })();
                entries.push(entry);
            }
            if rows.next()?.is_some() {
                return Err(Error::Corrupt);
            }
        }
        #[cfg(test)]
        if let Some(f) = hook.take() {
            f()
        }
    }
    if details {
        for (&(w, b), entry) in keys.iter().zip(&mut entries) {
            super::super::remaining(deadline)?;
            if let Ok(Some((id, page))) = entry {
                match k.directory_snapshot_in(&tx, w, b, id) {
                    Ok(snapshot) => *page = Some(DirectoryDetails::Verified(Box::new(snapshot))),
                    Err(Error::DigestConflict) if !tx.is_autocommit() => {
                        *page = Some(DirectoryDetails::HistoryUnavailable);
                    }
                    Err(e)
                        if tx.is_autocommit()
                            || e.is_busy()
                            || matches!(
                                &e,
                                Error::Sql(rusqlite::Error::SqliteFailure(..))
                                    | Error::Io(_)
                                    | Error::Version(_)
                                    | Error::Fenced
                            ) =>
                    {
                        return Err(e);
                    }
                    Err(e) => *entry = Err(e),
                }
            }
        }
    }
    super::super::remaining(deadline)?;
    tx.commit()?;
    Ok(entries)
}

#[cfg(test)]
thread_local! {
    static AFTER_CHUNK:std::cell::Cell<Option<Box<dyn FnOnce() + Send>>>=const {std::cell::Cell::new(None)};
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn first_snapshot_spans_chunks_but_never_the_next_request() {
        let root = tempfile::tempdir().unwrap();
        let mut writer = MatterKernelV10::open_live(root.path()).unwrap();
        let reader = DirectoryReader::open(root.path()).unwrap();
        let bot = "11111111-1111-4111-8111-111111111111";
        let key = ("ws", bot);
        let concurrent = DirectoryReader(reader.0.clone());
        AFTER_CHUNK.with(|slot| {
            slot.set(Some(Box::new(move || {
                let l = writer.register_bot("ws", bot).unwrap();
                std::thread::spawn(move || {
                    let found = concurrent.lookup(&[key], false).unwrap();
                    assert_eq!(found[0].as_ref().unwrap().as_ref().unwrap().0, l);
                })
                .join()
                .unwrap();
            })))
        });
        let keys = [key; 129];
        let old = reader.lookup(&keys, false).unwrap();
        assert_eq!(old.len(), 129);
        assert!(old.iter().all(|v| matches!(v, Ok(None))));
        let updated = reader.lookup(&keys, false).unwrap();
        assert!(updated.iter().all(|v| matches!(v, Ok(Some(_)))));
        assert!(matches!(
            reader.lookup(&[("", bot)], false).unwrap().as_slice(),
            [Err(Error::Invalid)]
        ));
    }

    #[test]
    fn isolated_invalid_text_keeps_neighbors_regardless_of_chunk_boundary() {
        let root = tempfile::tempdir().unwrap();
        let mut k = MatterKernelV10::open_live(root.path()).unwrap();
        let bot = "11111111-1111-4111-8111-111111111111";
        let l = k.register_bot("healthy", bot).unwrap();
        k.db.execute_batch(
            "INSERT INTO workspace_writer VALUES('bad',1,'host',60000,'active',0);
            INSERT INTO logical_conversations(logical_conversation_id,workspace_id,bot_id)
            VALUES(CAST(X'80' AS TEXT),'bad','11111111-1111-4111-8111-111111111111')",
        )
        .unwrap();
        let reader = DirectoryReader::open(root.path()).unwrap();
        for details in [false, true] {
            for n in [1, 127, 128, 129, 255, 256, 257] {
                let mut keys = vec![("healthy", bot); n];
                for i in [0, n / 2, n / 2 + 1, n - 1] {
                    if i < n {
                        keys[i] = ("bad", bot);
                    }
                }
                let result = reader.lookup(&keys, details).unwrap();
                assert_eq!(result.len(), keys.len());
                for ((w, _), entry) in keys.iter().zip(result) {
                    if *w == "bad" {
                        assert!(entry.is_err());
                    } else {
                        let (found, page) = entry.unwrap().unwrap();
                        assert_eq!(found, l);
                        assert_eq!(page.is_some(), details);
                    }
                }
            }
        }
        k.db.execute_batch("ALTER TABLE logical_conversations RENAME TO missing_for_test")
            .unwrap();
        for details in [true, false] {
            assert!(reader.lookup(&[("healthy", bot)], details).is_err());
        }
    }

    #[test]
    fn expired_loan_cannot_interrupt_a_subsequent_query() {
        let root = tempfile::tempdir().unwrap();
        let mut k = MatterKernelV10::open_live(root.path()).unwrap();
        let key = ("ws", "11111111-1111-4111-8111-111111111111");
        let l = k.register_bot(key.0, key.1).unwrap();
        let reader = DirectoryReader::open(root.path()).unwrap();
        assert!(reader.lookup_until(&[key], false, Instant::now()).is_err());
        reader.lookup(&[key], false).unwrap();
        AFTER_CHUNK.with(|slot| {
            slot.set(Some(Box::new(|| {
                std::thread::sleep(Duration::from_millis(15))
            })))
        });
        assert!(
            reader
                .lookup_until(&[key], true, Instant::now() + Duration::from_millis(10))
                .is_err()
        );
        AFTER_CHUNK.with(|slot| slot.set(None));
        assert_eq!(
            reader
                .lookup(&[key], true)
                .unwrap()
                .remove(0)
                .unwrap()
                .unwrap()
                .0,
            l
        );
    }

    #[test]
    fn deadline_returns_while_real_directory_transaction_still_owns_slot() {
        let root = tempfile::tempdir().unwrap();
        let mut k = MatterKernelV10::open_live(root.path()).unwrap();
        let key = ("ws", "11111111-1111-4111-8111-111111111111");
        let id = k.register_bot(key.0, key.1).unwrap();
        let reader = DirectoryReader::open(root.path()).unwrap();
        reader.lookup(&[key], true).unwrap();
        let actor = actor_for(root.path()).unwrap();
        let seq = actor.current_seq();
        let (entered, started) = mpsc::sync_channel(1);
        let (release, hold) = mpsc::sync_channel(1);
        let (reply, returned) = mpsc::sync_channel(1);
        let clock = Instant::now();
        std::thread::scope(|scope| {
            let view = &reader;
            scope.spawn(move || {
                AFTER_CHUNK.with(|hook| {
                    hook.set(Some(Box::new(move || {
                        entered.send(clock.elapsed()).unwrap();
                        hold.recv_timeout(Duration::from_secs(2)).unwrap();
                    })))
                });
                let answer = view.lookup_until(&[key], true, clock + Duration::from_millis(30));
                reply.send((clock.elapsed(), answer)).unwrap();
            });
            let executing = started.recv_timeout(Duration::from_secs(1)).unwrap();
            let (end, value) = returned.recv_timeout(Duration::from_secs(1)).unwrap();
            assert!(value.is_err());
            assert!(end >= Duration::from_millis(30));
            assert_eq!(reader.0.occupied(), 1);
            assert_eq!(actor.current_seq(), seq);
            release.send(()).unwrap();
            reader.0.await_return();
            eprintln!(
                "admitted=0 entered={executing:?} returned={end:?} reclaimed={:?}",
                clock.elapsed()
            );
            assert!(returned.try_recv().is_err());
        });
        assert_eq!(
            reader
                .lookup(&[key], true)
                .unwrap()
                .remove(0)
                .unwrap()
                .unwrap()
                .0,
            id
        );
        assert_eq!(actor.current_seq(), seq);
        evict_actor(root.path());
    }
    #[test]
    fn every_late_worker_counts_until_its_own_transaction_ends() {
        use crate::sqlite_file::read_pool::TRACE;
        let root = tempfile::tempdir().unwrap();
        let key = ("ws", "11111111-1111-4111-8111-111111111111");
        let id = MatterKernelV10::open_live(root.path())
            .unwrap()
            .register_bot(key.0, key.1)
            .unwrap();
        let actor = actor_for(root.path()).unwrap();
        let seq = actor.current_seq();
        let view = &DirectoryReader::open(root.path()).unwrap();
        for ms in [120, 20, 30, 20, 20, 20, 20, 5000] {
            let origin = Instant::now();
            let (entered, started) = mpsc::channel();
            let (reply, answers) = mpsc::channel();
            let mut gates = Vec::new();
            std::thread::scope(|scope| {
                for n in 0..RO_POOL_SIZE {
                    let (release, held) = mpsc::sync_channel(1);
                    gates.push(release);
                    let (entered, reply) = (entered.clone(), reply.clone());
                    scope.spawn(move || {
                        AFTER_CHUNK.with(|hook| {
                            hook.set(Some(Box::new(move || {
                                entered.send((n, origin.elapsed())).unwrap();
                                held.recv_timeout(Duration::from_secs(10)).unwrap();
                            })))
                        });
                        let start = Instant::now();
                        let deadline = start + Duration::from_millis(ms);
                        let result = view.lookup_until(&[key], true, deadline);
                        let returned = Instant::now();
                        let times = TRACE.take();
                        assert_eq!(times[0], ("deadline", deadline));
                        let stamps = ["wait", "wake", "decision"]
                            .map(|label| times.iter().rev().find(|(s, _)| *s == label).unwrap().1);
                        assert!(returned >= deadline);
                        assert!(result.unwrap_err().is_busy());
                        reply.send((n, start, deadline, stamps, returned)).unwrap();
                    });
                }
                let mut entries = [Duration::ZERO; RO_POOL_SIZE];
                for _ in 0..RO_POOL_SIZE {
                    let (n, t) = started.recv_timeout(Duration::from_secs(2)).unwrap();
                    entries[n] = t;
                }
                let stamps = (0..RO_POOL_SIZE)
                    .map(|_| answers.recv_timeout(Duration::from_secs(7)).unwrap())
                    .collect::<Vec<_>>();
                assert_eq!(view.0.occupied(), RO_POOL_SIZE);
                assert!(
                    view.lookup_until(&[key], true, Instant::now() + Duration::from_millis(3))
                        .unwrap_err()
                        .is_busy()
                );
                assert_eq!(view.0.occupied(), RO_POOL_SIZE);
                let release = origin.elapsed();
                for gate in gates {
                    gate.send(()).unwrap();
                }
                view.0.await_return();
                let drained = origin.elapsed();
                for (n, start, deadline, [wait, wake, decision], returned) in stamps {
                    let ts = [start, deadline, wait, wake, decision, returned]
                        .map(|t| (t - origin).as_nanos());
                    eprintln!(
                        "timeline_ns ms={ms} slot={n} start={} deadline={} entered={} wait={} wake={} decision={} returned={} release={} drained={}",
                        ts[0],
                        ts[1],
                        entries[n].as_nanos(),
                        ts[2],
                        ts[3],
                        ts[4],
                        ts[5],
                        release.as_nanos(),
                        drained.as_nanos()
                    );
                }
                assert!(answers.try_recv().is_err());
            });
            assert_eq!(actor.current_seq(), seq);
            assert_eq!(
                view.lookup(&[key], true)
                    .unwrap()
                    .remove(0)
                    .unwrap()
                    .unwrap()
                    .0,
                id
            );
        }
        evict_actor(root.path());
    }
}
