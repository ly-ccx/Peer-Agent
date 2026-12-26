//! A single request owns its read transaction. Only the pool survives it.
use super::super::{ForegroundHead, LogicalTimelinePage, Result as StoreResult};
use super::*;

pub struct DirectoryReader(Arc<RoPool>);
pub type DirectoryEntry = (String, Option<(LogicalTimelinePage, ForegroundHead)>);
type Entry = StoreResult<Option<DirectoryEntry>>;

impl DirectoryReader {
    pub fn open(data_home: &Path) -> StoreResult<Self> {
        Ok(Self(RoPool::existing(data_home)?))
    }

    /// Entries retain input order, including missing and individually unusable
    /// registrations. An interrupted cursor or lost transaction fails the batch.
    pub fn lookup(&self, keys: &[(&str, &str)], details: bool) -> StoreResult<Vec<Entry>> {
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        let now = Instant::now();
        let deadline = now + Duration::from_secs(5);
        let wait_until = if details {
            deadline
        } else {
            now + Duration::from_millis(1)
        };
        self.0
            .run_with(deadline, wait_until, false, |k| {
                read(k, keys, details).map_err(ActorError::from_kernel)
            })
            .map_err(Into::into)
    }
}

fn read(k: &MatterKernelV10, keys: &[(&str, &str)], details: bool) -> StoreResult<Vec<Entry>> {
    let tx = k.db.unchecked_transaction()?;
    version(&tx)?;
    let mut entries = Vec::with_capacity(keys.len());
    for chunk in keys.chunks(128) {
        if let &[(w, b)] = chunk {
            entries.push(Ok(k.logical_for_bot_in(w, b)?.map(|id| (id, None))));
        } else {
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
        AFTER_CHUNK.with(|slot| {
            if let Some(f) = slot.take() {
                f()
            }
        });
    }
    if details {
        for (&(w, b), entry) in keys.iter().zip(&mut entries) {
            if let Ok(Some((id, page))) = entry {
                match k.directory_snapshot_in(&tx, w, b, id) {
                    Ok(snapshot) => *page = Some(snapshot),
                    Err(e) if tx.is_autocommit() || e.is_busy() => return Err(e),
                    Err(e) => *entry = Err(e),
                }
            }
        }
    }
    tx.commit()?;
    Ok(entries)
}

#[cfg(test)]
thread_local! {
    static AFTER_CHUNK:std::cell::Cell<Option<Box<dyn FnOnce()>>>=const {std::cell::Cell::new(None)};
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
        assert!(reader.lookup(&[("", bot)], false).is_err());
    }
}
