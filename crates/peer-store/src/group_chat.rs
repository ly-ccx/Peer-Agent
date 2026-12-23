//! Canonical group events and their disposable metadata and offset snapshots.
use crate::{BoundDirectory, DirectoryLock, StoreError, durable_jsonl as log, files};
use peer_protocol::{
    group_chat::{GroupAuthorKind, GroupChatMeta, GroupEvent, GroupEventKind, GroupWindow},
    memory::MemoryErrorCode,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    io,
    io::{BufRead, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

const MAX_EVENT_BYTES: usize = 256 * 1024;
const MAX_META_BYTES: usize = 512 * 1024;
const EVENTS: &str = "events.jsonl";
const OFFSETS: &str = "offsets.bin";
const META: &str = "meta.json";
const WIDTH: u64 = size_of::<u64>() as u64;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupSnapshot {
    #[serde(flatten)]
    pub meta: GroupChatMeta,
    pub latest_seq: u64,
    pub boundary_seq: u64,
    sources: String,
}

pub struct GroupEventDraft {
    pub turn_id: Option<String>,
    pub author_kind: GroupAuthorKind,
    pub author_bot_id: Option<String>,
    pub message_id: Option<String>,
    pub at: String,
    pub kind: GroupEventKind,
    pub payload: Value,
}

impl GroupEventDraft {
    pub fn system(at: String, kind: GroupEventKind, payload: Value) -> Self {
        Self {
            turn_id: None,
            author_kind: GroupAuthorKind::System,
            author_bot_id: None,
            message_id: None,
            at,
            kind,
            payload,
        }
    }
}

pub struct GroupChatStore {
    data_home: PathBuf,
}

fn directory_error(error: MemoryErrorCode) -> StoreError {
    match error {
        MemoryErrorCode::NotFound => StoreError::NotFound,
        MemoryErrorCode::PathEscape => StoreError::OutOfScope,
        _ => StoreError::ReadFailed,
    }
}

fn valid_id(id: &str) -> bool {
    Uuid::parse_str(id).is_ok_and(|uuid| uuid.get_version_num() == 4 && uuid.to_string() == id)
}

impl GroupChatStore {
    pub fn new(data_home: impl AsRef<Path>) -> Self {
        Self {
            data_home: data_home.as_ref().to_owned(),
        }
    }

    fn root(&self, create: bool) -> Result<BoundDirectory, StoreError> {
        BoundDirectory::open(&self.data_home)
            .and_then(|dir| dir.child("group-chats", create))
            .map_err(directory_error)
    }

    pub fn ids(&self) -> Result<Vec<String>, StoreError> {
        match self.root(false) {
            Ok(root) => Ok(root
                .names()
                .map_err(directory_error)?
                .into_iter()
                .filter(|id| valid_id(id))
                .collect()),
            Err(StoreError::NotFound) => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    pub fn with_creation_lock<T, E: From<StoreError>>(
        &self,
        action: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        let root = self.root(true)?;
        let lock = DirectoryLock::acquire_recoverable(
            &root.path().join("create"),
            Duration::from_secs(2),
            None,
        )?;
        root.check_current().map_err(directory_error)?;
        lock.check_owned()?;
        action()
    }

    pub fn transact<T, E: From<StoreError>>(
        &self,
        id: &str,
        create: bool,
        action: impl FnOnce(&mut GroupJournal) -> Result<T, E>,
    ) -> Result<T, E> {
        if !valid_id(id) {
            return Err(StoreError::NotFound.into());
        }
        let root = self.root(create)?;
        let dir = root.child(id, create).map_err(directory_error)?;
        let lock = DirectoryLock::acquire_recoverable(
            &dir.path().join(EVENTS),
            Duration::from_secs(2),
            None,
        )?;
        let mut journal = GroupJournal {
            dir,
            lock,
            id: id.to_owned(),
            snapshot: None,
        };
        journal.open()?;
        if !create && journal.snapshot.is_none() {
            return Err(StoreError::NotFound.into());
        }
        action(&mut journal)
    }
}

/// Verified bytes consumed by a process-local observer. Never persisted.
pub struct GroupCheckpoint {
    file: files::FileIdentity,
    physical: (u64, u64),
    path: PathBuf,
    head: [u8; 32],
    prefix: Sha256,
}

pub struct GroupJournal {
    dir: BoundDirectory,
    lock: DirectoryLock,
    id: String,
    snapshot: Option<GroupSnapshot>,
}

impl GroupJournal {
    pub fn snapshot(&self) -> Option<&GroupSnapshot> {
        self.snapshot.as_ref()
    }

    pub fn event(&self, seq: u64) -> Result<Option<GroupEvent>, StoreError> {
        let latest = self
            .snapshot
            .as_ref()
            .map_or(0, |snapshot| snapshot.latest_seq);
        if seq == 0 || seq > latest {
            return Ok(None);
        }
        Ok(self.read_range(seq, seq + 1)?.pop())
    }

    fn sources(&self) -> Result<String, StoreError> {
        Ok(files::fingerprint(&[
            files::identity(&self.dir.path().join(EVENTS))?,
            files::identity(&self.dir.path().join(OFFSETS))?,
        ]))
    }

    fn check_owned(&self) -> Result<(), StoreError> {
        self.dir.check_current().map_err(directory_error)?;
        self.lock.check_owned()
    }

    fn open(&mut self) -> Result<(), StoreError> {
        let bytes = self
            .dir
            .read_file(META, MAX_META_BYTES)
            .map_err(directory_error)?;
        let source = self.sources()?;
        if let Some(snapshot) = bytes
            .and_then(|bytes| serde_json::from_slice::<GroupSnapshot>(&bytes).ok())
            .filter(|value| value.meta.id == self.id && value.sources == source)
        {
            self.snapshot = Some(snapshot);
            return Ok(());
        }
        if files::identity(&self.dir.path().join(EVENTS))?.is_none() {
            if files::identity(&self.dir.path().join(META))?.is_some()
                || files::identity(&self.dir.path().join(OFFSETS))?.is_some()
            {
                return Err(StoreError::HistoryCorrupt);
            }
            return Ok(());
        }
        self.rebuild()
    }

    fn rebuild(&mut self) -> Result<(), StoreError> {
        let events = self.dir.path().join(EVENTS);
        let offsets = self.dir.path().join(OFFSETS);
        let old_index = files::identity(&offsets)?;
        let mut staged_index = log::replacement(&offsets)?;
        let mut offset = 0u64;
        let mut snapshot = None;
        let before =
            log::scan_framed_records(&events, 0, MAX_EVENT_BYTES, true, None, |bytes, row| {
                let row = decode_event(row)?;
                project(&mut snapshot, &row, &self.id)?;
                staged_index
                    .write_all(&offset.to_le_bytes())
                    .map_err(|_| StoreError::ReadFailed)?;
                offset += bytes.len() as u64;
                Ok(())
            })?
            .ok_or(StoreError::HistoryCorrupt)?;
        if offset != before.size {
            // Only the bytes after the last complete verified frame may be discarded.
            let (file, current) =
                files::open(&events, u64::MAX)?.ok_or(StoreError::VersionChanged)?;
            if current != before {
                return Err(StoreError::VersionChanged);
            }
            let mut repaired = log::replacement(&events)?;
            if io::copy(&mut file.take(offset), &mut repaired)
                .map_err(|_| StoreError::ReadFailed)?
                != offset
            {
                return Err(StoreError::VersionChanged);
            }
            log::publish_replacement(&events, repaired, &Some(before), None, || {
                self.check_owned()
            })?;
        }
        if snapshot.is_none() {
            return Ok(());
        }
        log::publish_replacement(&offsets, staged_index, &old_index, None, || {
            self.check_owned()
        })?;
        self.write_snapshot(snapshot)
    }

    fn write_snapshot(&mut self, mut next: Option<GroupSnapshot>) -> Result<(), StoreError> {
        let snapshot = next.as_mut().ok_or(StoreError::HistoryCorrupt)?;
        snapshot.sources = self.sources()?;
        let bytes = serde_json::to_vec(snapshot).map_err(|_| StoreError::HistoryLimit)?;
        if bytes.len() > MAX_META_BYTES {
            return Err(StoreError::HistoryLimit);
        }
        self.dir
            .write_file(META, &bytes, || {
                self.lock
                    .check_owned()
                    .map_err(|_| MemoryErrorCode::StorageUnavailable)
            })
            .map_err(directory_error)?;
        self.snapshot = next;
        Ok(())
    }

    pub fn append(&mut self, draft: GroupEventDraft) -> Result<GroupEvent, StoreError> {
        let row = GroupEvent {
            group_id: self.id.clone(),
            seq: self
                .snapshot
                .as_ref()
                .map_or(1, |snapshot| snapshot.latest_seq + 1),
            event_id: Uuid::new_v4().to_string(),
            turn_id: draft.turn_id,
            author_kind: draft.author_kind,
            author_bot_id: draft.author_bot_id,
            message_id: draft.message_id,
            at: draft.at,
            kind: draft.kind,
            payload: draft.payload,
        };
        let mut snapshot = self.snapshot.clone();
        project(&mut snapshot, &row, &self.id)?;
        let mut encoded = serde_json::to_vec(&row).map_err(|_| StoreError::InvalidInput)?;
        if encoded.len() > MAX_EVENT_BYTES {
            return Err(StoreError::HistoryLimit);
        }
        encoded.push(b'\n');
        self.check_owned()?;
        if let Some(snapshot) = &self.snapshot
            && snapshot.sources != self.sources()?
        {
            return Err(StoreError::VersionChanged);
        }
        let events = self.dir.path().join(EVENTS);
        let index = self.dir.path().join(OFFSETS);
        let prior = files::identity(&events)?;
        let offset = prior.as_ref().map_or(0, |source| source.size);
        log::append_checked(&events, &encoded, u64::MAX, prior, None)?;
        // The event has committed. An interrupted index or snapshot write is recovered
        // from the log before another action is admitted.
        log::append_to_limit(&index, &offset.to_le_bytes(), u64::MAX, None)
            .and_then(|()| self.write_snapshot(snapshot))
            .map_err(|_| StoreError::CommitUncertain)?;
        Ok(row)
    }

    pub fn committed_bytes(&self) -> Result<u64, StoreError> {
        Ok(files::identity(&self.dir.path().join(EVENTS))?.map_or(0, |v| v.size))
    }

    /// Reuse an observation only for the same bound journal. On growth, check
    /// the entire old prefix: sampled head bytes alone cannot prove continuity.
    pub fn fold_observation<T: Default>(
        &self,
        prior: Option<(GroupCheckpoint, T)>,
        mut apply: impl FnMut(&mut T, GroupEvent),
    ) -> Result<(Option<GroupCheckpoint>, T), StoreError> {
        let path = self.dir.path().join(EVENTS);
        let Some((mut file, current)) = files::open(&path, u64::MAX)? else {
            return Ok((None, T::default()));
        };
        #[cfg(windows)]
        let physical = crate::platform::physical_file_key(&path)?;
        #[cfg(unix)]
        let physical = (current.dev, current.ino);
        let mut head_bytes = [0; 256];
        let head_len = current.size.min(256) as usize;
        file.read_exact(&mut head_bytes[..head_len])
            .map_err(|_| StoreError::ReadFailed)?;
        let head = Sha256::digest(&head_bytes[..head_len]).into();
        let mut state = T::default();
        let mut offset = 0;
        let mut prefix = Sha256::new();
        if let Some((cached, old)) = prior
            && cached.path == path
            && cached.physical == physical
            && current.size >= cached.file.size
        {
            // Coarse clocks and the portable Windows metadata token require a byte proof.
            let exact = cfg!(unix)
                && cached.file == current
                && cached.head == head
                && current.changed_ns % 1_000_000_000 != 0;
            let matches = if exact {
                true
            } else if current.size > cached.file.size || cached.file == current {
                file.rewind().map_err(|_| StoreError::ReadFailed)?;
                let mut check = Sha256::new();
                io::copy(&mut file.take(cached.file.size), &mut check)
                    .map_err(|_| StoreError::ReadFailed)?
                    == cached.file.size
                    && check.finalize() == cached.prefix.clone().finalize()
            } else {
                false
            };
            if matches {
                state = old;
                offset = cached.file.size;
                prefix = cached.prefix;
            }
        }
        if offset < current.size {
            let observed = log::scan_framed_records(
                &path,
                offset,
                MAX_EVENT_BYTES,
                false,
                None,
                |bytes, row| {
                    prefix.update(bytes);
                    apply(&mut state, decode_event(row)?);
                    Ok(())
                },
            )?;
            if observed.as_ref() != Some(&current) {
                return Err(StoreError::VersionChanged);
            }
        }
        self.check_owned()?;
        if files::identity(&path)?.as_ref() != Some(&current) {
            return Err(StoreError::VersionChanged);
        }
        Ok((
            Some(GroupCheckpoint {
                file: current,
                physical,
                path,
                head,
                prefix,
            }),
            state,
        ))
    }

    pub fn visit(
        &self,
        mut visit: impl FnMut(GroupEvent) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        log::scan_framed_records(
            &self.dir.path().join(EVENTS),
            0,
            MAX_EVENT_BYTES,
            false,
            None,
            |_, row| visit(decode_event(row)?),
        )?;
        Ok(())
    }

    pub fn window(
        &self,
        before_cursor: Option<&str>,
        after_seq: Option<u64>,
        limit: usize,
    ) -> Result<GroupWindow, StoreError> {
        let latest_seq = self
            .snapshot
            .as_ref()
            .ok_or(StoreError::NotFound)?
            .latest_seq;
        let limit = limit.clamp(1, 100) as u64;
        let (snapshot_seq, first, end) = match (before_cursor, after_seq) {
            (Some(_), Some(_)) => return Err(StoreError::InvalidInput),
            (Some(cursor), None) => {
                let (id, rest) = cursor.split_once('.').ok_or(StoreError::InvalidInput)?;
                let (snapshot, before) = rest.split_once('.').ok_or(StoreError::InvalidInput)?;
                let snapshot: u64 = snapshot.parse().map_err(|_| StoreError::InvalidInput)?;
                let before: u64 = before.parse().map_err(|_| StoreError::InvalidInput)?;
                if id != self.id || snapshot > latest_seq || before < 2 || before > snapshot {
                    return Err(StoreError::InvalidInput);
                }
                (snapshot, before.saturating_sub(limit).max(1), before)
            }
            (None, Some(after)) => {
                let after = after.min(latest_seq);
                (
                    latest_seq,
                    after + 1,
                    after.saturating_add(limit).min(latest_seq) + 1,
                )
            }
            (None, None) => (
                latest_seq,
                (latest_seq + 1).saturating_sub(limit).max(1),
                latest_seq + 1,
            ),
        };
        let events = self.read_range(first, end)?;
        let next_before_cursor = (first > 1 && after_seq.is_none())
            .then(|| format!("{}.{snapshot_seq}.{first}", self.id));
        Ok(GroupWindow {
            events,
            snapshot_seq,
            next_before_cursor,
            latest_seq,
        })
    }

    fn read_range(&self, first: u64, end: u64) -> Result<Vec<GroupEvent>, StoreError> {
        if first >= end {
            return Ok(Vec::new());
        }
        let (mut index, _) = files::open(&self.dir.path().join(OFFSETS), u64::MAX)?
            .ok_or(StoreError::HistoryCorrupt)?;
        let events = self.dir.path().join(EVENTS);
        let (mut file, version) =
            files::open(&events, u64::MAX)?.ok_or(StoreError::HistoryCorrupt)?;
        index
            .seek(SeekFrom::Start((first - 1) * WIDTH))
            .map_err(|_| StoreError::ReadFailed)?;
        let mut offset = [0u8; WIDTH as usize];
        index
            .read_exact(&mut offset)
            .map_err(|_| StoreError::HistoryCorrupt)?;
        let start = u64::from_le_bytes(offset);
        let mut limit = version.size;
        if end
            <= self
                .snapshot
                .as_ref()
                .ok_or(StoreError::HistoryCorrupt)?
                .latest_seq
        {
            index
                .seek(SeekFrom::Start((end - 1) * WIDTH))
                .map_err(|_| StoreError::ReadFailed)?;
            index
                .read_exact(&mut offset)
                .map_err(|_| StoreError::HistoryCorrupt)?;
            limit = u64::from_le_bytes(offset);
        }
        if start >= limit || limit > version.size {
            return Err(StoreError::HistoryCorrupt);
        }
        file.seek(SeekFrom::Start(start))
            .map_err(|_| StoreError::ReadFailed)?;
        let mut reader = io::BufReader::new(file.take(limit - start));
        let mut rows = Vec::with_capacity((end - first) as usize);
        let mut bytes = Vec::new();
        for seq in first..end {
            bytes.clear();
            reader
                .by_ref()
                .take(MAX_EVENT_BYTES as u64 + 2)
                .read_until(b'\n', &mut bytes)
                .map_err(|_| StoreError::ReadFailed)?;
            if bytes.len() > MAX_EVENT_BYTES + 1 || bytes.last() != Some(&b'\n') {
                return Err(StoreError::HistoryCorrupt);
            }
            let row: GroupEvent =
                serde_json::from_slice(&bytes).map_err(|_| StoreError::HistoryCorrupt)?;
            if row.seq != seq || row.group_id != self.id {
                return Err(StoreError::HistoryCorrupt);
            }
            rows.push(row);
        }
        if !reader
            .fill_buf()
            .map_err(|_| StoreError::ReadFailed)?
            .is_empty()
        {
            return Err(StoreError::HistoryCorrupt);
        }
        if files::identity(&events)?.as_ref() != Some(&version) {
            return Err(StoreError::VersionChanged);
        }
        Ok(rows)
    }
}

fn decode_event(row: Option<Value>) -> Result<GroupEvent, StoreError> {
    serde_json::from_value(row.ok_or(StoreError::HistoryCorrupt)?)
        .map_err(|_| StoreError::HistoryCorrupt)
}

fn project(
    snapshot: &mut Option<GroupSnapshot>,
    row: &GroupEvent,
    id: &str,
) -> Result<(), StoreError> {
    if row.group_id != id || row.seq != snapshot.as_ref().map_or(1, |s| s.latest_seq + 1) {
        return Err(StoreError::HistoryCorrupt);
    }
    if let Some(value) = row.payload.get("meta") {
        if !matches!(
            row.kind,
            GroupEventKind::MemberChanged
                | GroupEventKind::PageRef
                | GroupEventKind::ContextBoundary
        ) {
            return Err(StoreError::HistoryCorrupt);
        }
        let meta: GroupChatMeta =
            serde_json::from_value(value.clone()).map_err(|_| StoreError::HistoryCorrupt)?;
        if meta.id != id || meta.revision != snapshot.as_ref().map_or(1, |s| s.meta.revision + 1) {
            return Err(StoreError::HistoryCorrupt);
        }
        if let Some(snapshot) = snapshot.as_mut() {
            snapshot.meta = meta;
        } else {
            *snapshot = Some(GroupSnapshot {
                meta,
                latest_seq: 0,
                boundary_seq: 0,
                sources: String::new(),
            });
        }
    }
    let snapshot = snapshot.as_mut().ok_or(StoreError::HistoryCorrupt)?;
    snapshot.latest_seq = row.seq;
    if row.kind == GroupEventKind::ContextBoundary {
        snapshot.boundary_seq = row.seq;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn recovery_rebuilds_stable_windows_and_rejects_interior_damage() {
        let home = tempfile::tempdir().unwrap();
        let store = GroupChatStore::new(home.path());
        let id = Uuid::new_v4().to_string();
        let at = "2026-12-03T00:00:00Z";
        let mut meta = GroupChatMeta {
            created_by_bot_id: None,
            created_by_name: None,
            id: id.clone(),
            title: "Project chat".into(),
            description: String::new(),
            member_bot_ids: vec!["a".into(), "b".into()],
            coordinator_bot_id: "a".into(),
            pinned_page_ids: vec![],
            created_at: at.into(),
            updated_at: at.into(),
            archived: false,
            revision: 1,
        };
        let cursor = store
            .transact(&id, true, |journal| {
                journal.append(GroupEventDraft::system(
                    at.into(),
                    GroupEventKind::MemberChanged,
                    json!({"meta": meta}),
                ))?;
                for _ in 0..3 {
                    journal.append(GroupEventDraft::system(
                        at.into(),
                        GroupEventKind::TurnState,
                        json!({"state":"completed"}),
                    ))?;
                }
                Ok::<_, StoreError>(journal.window(None, None, 2)?.next_before_cursor.unwrap())
            })
            .unwrap();
        let root = home.path().join("group-chats").join(&id);
        let event_path = root.join(EVENTS);
        let original = fs::read(&event_path).unwrap();
        fs::remove_file(root.join(META)).unwrap();
        fs::remove_file(root.join(OFFSETS)).unwrap();
        let mut partial = original.clone();
        partial.extend_from_slice(b"{\"groupId\":");
        fs::write(&event_path, partial).unwrap();

        store
            .transact(&id, false, |journal| {
                assert_eq!(journal.snapshot().unwrap().meta, meta);
                meta.revision += 1;
                let boundary = journal.append(GroupEventDraft::system(
                    at.into(),
                    GroupEventKind::ContextBoundary,
                    json!({"meta": meta}),
                ))?;
                assert_eq!(boundary.seq, 5);
                assert_eq!(journal.snapshot().unwrap().boundary_seq, 5);
                let page = journal.window(Some(&cursor), None, 2)?;
                assert_eq!(page.snapshot_seq, 4);
                assert_eq!(page.latest_seq, 5);
                assert_eq!(
                    page.events
                        .iter()
                        .map(|event| event.seq)
                        .collect::<Vec<_>>(),
                    [1, 2]
                );
                assert_eq!(journal.window(None, Some(4), 2)?.events[0].seq, 5);
                Ok::<_, StoreError>(())
            })
            .unwrap();

        let mut corrupt = fs::read(&event_path).unwrap();
        assert!(corrupt.starts_with(&original));
        corrupt[0] = b'*';
        fs::write(&event_path, &corrupt).unwrap();
        let error = store
            .transact(&id, false, |_| Ok::<_, StoreError>(()))
            .unwrap_err();
        assert_eq!(error.code(), StoreError::HistoryCorrupt.code());
        assert_eq!(fs::read(event_path).unwrap(), corrupt);
    }
}
