//! Bounded fact logs. Callers hold their existing file lock and Host ownership.
//! A partial final row blocks writers; it is never silently discarded.
use crate::{StoreError, files};
use peer_protocol::{
    JsonDecodeError, JsonLimits, decode_json_bounded, javascript_json_string_with_limit,
};
use serde_json::Value;
use std::{
    fs::{self, OpenOptions},
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

pub(crate) const MAX_BYTES: usize = 8 * 1024 * 1024;
pub(crate) fn check_cancel(cancel: Option<&AtomicBool>) -> Result<(), StoreError> {
    if cancel.is_some_and(|v| v.load(Ordering::Acquire)) {
        Err(StoreError::Cancelled)
    } else {
        Ok(())
    }
}
pub(crate) fn directory(path: &Path) -> Result<PathBuf, StoreError> {
    if !path.exists() {
        let parent = path.parent().ok_or(StoreError::InvalidInput)?;
        let parent = if parent.exists() {
            fs::canonicalize(parent).map_err(|_| StoreError::ReadFailed)?
        } else {
            directory(parent)?
        };
        let target = parent.join(path.file_name().ok_or(StoreError::InvalidInput)?);
        match fs::create_dir(&target) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(&target, fs::Permissions::from_mode(0o700))
                        .map_err(|_| StoreError::ReadFailed)?;
                }
                sync_dir(&parent)?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(_) => return Err(StoreError::ReadFailed),
        }
    }
    let meta = fs::symlink_metadata(path).map_err(|_| StoreError::ReadFailed)?;
    if !meta.is_dir() {
        return Err(StoreError::ReadFailed);
    }
    fs::canonicalize(path).map_err(|_| StoreError::ReadFailed)
}
pub(crate) const RECORD_LIMITS: JsonLimits = JsonLimits {
    bytes: MAX_BYTES,
    nodes: 65_536,
    depth: 64,
    string_bytes: MAX_BYTES,
};

/// Scan one complete, stable JSONL file, retaining only one bounded record.
/// The callback receives the original bytes (including LF), even for blank lines.
pub(crate) fn scan_records(
    path: &Path,
    cancel: Option<&AtomicBool>,
    visit: impl FnMut(&[u8], Option<Value>) -> Result<(), StoreError>,
) -> Result<Option<files::FileIdentity>, StoreError> {
    if crate::store_index::entities::head(path)?.is_some() {
        return crate::store_index::entities::scan(path, cancel, visit);
    }
    scan_records_from(path, 0, cancel, visit)
}

pub(crate) fn scan_records_from(
    path: &Path,
    offset: u64,
    cancel: Option<&AtomicBool>,
    visit: impl FnMut(&[u8], Option<Value>) -> Result<(), StoreError>,
) -> Result<Option<files::FileIdentity>, StoreError> {
    scan_framed_records(path, offset, MAX_BYTES, false, cancel, visit)
}

pub(crate) fn scan_framed_records(
    path: &Path,
    offset: u64,
    max_record_bytes: usize,
    allow_partial_tail: bool,
    cancel: Option<&AtomicBool>,
    mut visit: impl FnMut(&[u8], Option<Value>) -> Result<(), StoreError>,
) -> Result<Option<files::FileIdentity>, StoreError> {
    check_cancel(cancel)?;
    let Some((mut file, before)) = files::open_logical(path, u64::MAX)? else {
        return if offset == 0 {
            Ok(None)
        } else {
            Err(StoreError::VersionChanged)
        };
    };
    if offset > before.size {
        return Err(StoreError::VersionChanged);
    }
    if offset > 0 {
        let mut ending = [0];
        file.seek(SeekFrom::Start(offset - 1))
            .and_then(|_| file.read_exact(&mut ending))
            .map_err(|_| StoreError::ReadFailed)?;
        if ending != *b"\n" {
            return Err(StoreError::HistoryCorrupt);
        }
    }
    let mut reader = BufReader::new(file.take(before.size - offset));
    let mut line = Vec::new();
    let mut read = 0;
    let scan = (|| {
        loop {
            check_cancel(cancel)?;
            line.clear();
            let count = reader
                .by_ref()
                .take(max_record_bytes as u64 + 2)
                .read_until(b'\n', &mut line)
                .map_err(|_| StoreError::ReadFailed)?;
            if count == 0 {
                break;
            }
            read += count as u64;
            let payload = line.strip_suffix(b"\n").unwrap_or(&line);
            if payload.len() > max_record_bytes {
                return Err(StoreError::HistoryLimit);
            }
            if line.last() != Some(&b'\n') {
                if allow_partial_tail && read == before.size - offset {
                    break;
                }
                return Err(StoreError::HistoryCorrupt);
            }
            let value = if payload.iter().all(u8::is_ascii_whitespace) {
                None
            } else {
                let row = decode_json_bounded(payload, RECORD_LIMITS).map_err(|err| match err {
                    JsonDecodeError::LimitExceeded => StoreError::HistoryLimit,
                    JsonDecodeError::InvalidJson => StoreError::HistoryCorrupt,
                })?;
                if !row.value.is_object() {
                    return Err(StoreError::HistoryCorrupt);
                }
                Some(row.value)
            };
            visit(&line, value)?;
        }
        Ok(())
    })();
    let observed = if path.file_name().is_some_and(|name| name == "index.jsonl") {
        files::raw_identity(path)?
    } else {
        files::identity(path)?
    };
    if observed.as_ref() != Some(&before) {
        return Err(StoreError::VersionChanged);
    }
    scan?;
    if read != before.size - offset {
        return Err(StoreError::VersionChanged);
    }
    Ok(Some(before))
}

pub(crate) fn encode_record(row: &Value) -> Result<Vec<u8>, StoreError> {
    if !row.is_object() {
        return Err(StoreError::HistoryCorrupt);
    }
    let mut bytes = javascript_json_string_with_limit(row, RECORD_LIMITS.bytes)
        .map_err(|_| StoreError::HistoryLimit)?
        .into_bytes();
    decode_json_bounded(&bytes, RECORD_LIMITS).map_err(|_| StoreError::HistoryLimit)?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// Directory queries and bulk metadata edits materialize their returned rows.
pub(crate) fn read_records(
    path: &Path,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<Value>, StoreError> {
    let mut rows = Vec::new();
    scan_records(path, cancel, |_, row| {
        rows.extend(row);
        Ok(())
    })?;
    Ok(rows)
}

pub(crate) fn replace_records(
    path: &Path,
    rows: &[Value],
    cancel: Option<&AtomicBool>,
) -> Result<(), StoreError> {
    stage_records(path, rows, cancel)?.publish(cancel)
}

/// Filter or edit a stable source without retaining unrelated rows. The caller
/// may stage several files before crossing its first transaction boundary.
pub(crate) fn stage_edit(
    path: &Path,
    cancel: Option<&AtomicBool>,
    mut edit: impl FnMut(&mut Value) -> Result<bool, StoreError>,
) -> Result<Snapshot, StoreError> {
    let mut temp = replacement(path)?;
    let before = scan_records(path, cancel, |_, row| {
        if let Some(mut row) = row
            && edit(&mut row)?
        {
            temp.write_all(&encode_record(&row)?)
                .map_err(|_| StoreError::ReadFailed)?;
        }
        Ok(())
    })?;
    Ok(Snapshot {
        path: path.into(),
        before,
        temp,
    })
}
pub(crate) struct Snapshot {
    path: PathBuf,
    before: Option<files::FileIdentity>,
    temp: tempfile::NamedTempFile,
}
impl Snapshot {
    pub(crate) fn push(&mut self, row: &Value) -> Result<(), StoreError> {
        self.temp
            .write_all(&encode_record(row)?)
            .map_err(|_| StoreError::ReadFailed)
    }

    pub(crate) fn publish(self, cancel: Option<&AtomicBool>) -> Result<(), StoreError> {
        publish_replacement(&self.path, self.temp, &self.before, cancel, || Ok(()))
    }
}
pub(crate) fn stage_records(
    path: &Path,
    rows: &[Value],
    cancel: Option<&AtomicBool>,
) -> Result<Snapshot, StoreError> {
    let before = files::identity(path)?;
    let mut temp = replacement(path)?;
    for row in rows {
        check_cancel(cancel)?;
        temp.write_all(&encode_record(row)?)
            .map_err(|_| StoreError::ReadFailed)?;
    }
    Ok(Snapshot {
        path: path.into(),
        temp,
        before,
    })
}

pub(crate) fn sync_dir(path: &Path) -> Result<(), StoreError> {
    crate::platform::sync_dir(path).map_err(|_| StoreError::ReadFailed)
}
pub(crate) fn replace(
    path: &Path,
    bytes: &[u8],
    cancel: Option<&AtomicBool>,
) -> Result<(), StoreError> {
    replace_checked(path, bytes, cancel, || Ok(()))
}

pub(crate) fn replace_checked(
    path: &Path,
    bytes: &[u8],
    cancel: Option<&AtomicBool>,
    check_before_publish: impl FnMut() -> Result<(), StoreError>,
) -> Result<(), StoreError> {
    check_cancel(cancel)?;
    let before = files::identity(path)?;
    let mut temp = replacement(path)?;
    temp.write_all(bytes).map_err(|_| StoreError::ReadFailed)?;
    publish_replacement(path, temp, &before, cancel, check_before_publish)
}

pub(crate) fn replacement(path: &Path) -> Result<tempfile::NamedTempFile, StoreError> {
    let parent = path.parent().ok_or(StoreError::InvalidInput)?;
    tempfile::NamedTempFile::new_in(parent).map_err(|_| StoreError::ReadFailed)
}

pub(crate) fn publish_replacement(
    path: &Path,
    mut temp: tempfile::NamedTempFile,
    before: &Option<files::FileIdentity>,
    cancel: Option<&AtomicBool>,
    mut check_before_publish: impl FnMut() -> Result<(), StoreError>,
) -> Result<(), StoreError> {
    if crate::store_index::entities::writable(path)? {
        return crate::store_index::entities::replace(
            path,
            temp.path(),
            before,
            cancel,
            check_before_publish,
        );
    }
    temp.as_file()
        .sync_all()
        .map_err(|_| StoreError::ReadFailed)?;
    let mut sharing_retries = 0;
    loop {
        check_cancel(cancel)?;
        if &files::identity(path)? != before {
            return Err(StoreError::VersionChanged);
        }
        check_before_publish()?;
        if before.is_none() {
            temp.persist_noclobber(path)
                .map_err(|_| StoreError::VersionChanged)?;
            break;
        }
        // Cooperative read-check-rename, matching the existing Store contract.
        match temp.persist(path) {
            Ok(_) => break,
            Err(error)
                if crate::lock::windows_lock_conflict(&error.error) && sharing_retries < 20 =>
            {
                // Windows may deny replacement while a reader holds the old file.
                // Retry only the unpublished temp, after rechecking the sources.
                temp = error.file;
                sharing_retries += 1;
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(_) => return Err(StoreError::ReadFailed),
        }
    }
    sync_dir(path.parent().ok_or(StoreError::InvalidInput)?)
        .map_err(|_| StoreError::CommitUncertain)
}
pub(crate) fn append(
    path: &Path,
    bytes: &[u8],
    cancel: Option<&AtomicBool>,
) -> Result<(), StoreError> {
    append_to_limit(path, bytes, u64::MAX, cancel)
}
pub(crate) fn append_to_limit(
    path: &Path,
    bytes: &[u8],
    max_file_bytes: u64,
    cancel: Option<&AtomicBool>,
) -> Result<(), StoreError> {
    let before = files::identity(path)?;
    append_checked(path, bytes, max_file_bytes, before, cancel)
}

pub(crate) fn append_checked(
    path: &Path,
    bytes: &[u8],
    max_file_bytes: u64,
    before: Option<files::FileIdentity>,
    cancel: Option<&AtomicBool>,
) -> Result<(), StoreError> {
    append_durable(path, bytes, max_file_bytes, before, cancel, false)
}
/// The index writer requests POSIX fsync for the appended record; the directory
/// needs a separate sync only on creation of the directory entry.
pub(crate) fn append_fact(
    path: &Path,
    bytes: &[u8],
    before: Option<files::FileIdentity>,
) -> Result<(), StoreError> {
    append_durable(path, bytes, u64::MAX, before, None, true)
}
fn append_durable(
    path: &Path,
    bytes: &[u8],
    max_file_bytes: u64,
    before: Option<files::FileIdentity>,
    cancel: Option<&AtomicBool>,
    fact: bool,
) -> Result<(), StoreError> {
    check_cancel(cancel)?;
    if files::identity(path)? != before {
        return Err(StoreError::VersionChanged);
    }
    let mut options = OpenOptions::new();
    options.write(true).append(true);
    if before.is_none() {
        options.create_new(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(crate::platform::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let mut file = options.open(path).map_err(|_| StoreError::ReadFailed)?;
    // files::identity also rejects non-regular paths; opened descriptor identity
    // must still match the path before any write.
    let opened = file.metadata().map_err(|_| StoreError::ReadFailed)?;
    #[cfg(windows)]
    if crate::platform::is_reparse_point(&opened) {
        return Err(StoreError::VersionChanged);
    }
    {
        let current = files::identity(path)?.ok_or(StoreError::VersionChanged)?;
        let (opened_dev, opened_ino) = crate::platform::metadata_dev_ino(&opened);
        if !opened.is_file()
            || current.dev != opened_dev
            || current.ino != opened_ino
            || before.as_ref().is_some_and(|old| old != &current)
        {
            return Err(StoreError::VersionChanged);
        }
    }
    if opened.len().saturating_add(bytes.len() as u64) > max_file_bytes {
        return Err(StoreError::HistoryLimit);
    }
    check_cancel(cancel)?;
    // Once append starts, sync its actual effect even if cancellation arrives.
    file.write_all(bytes)
        .map_err(|_| StoreError::CommitUncertain)?;
    #[cfg(unix)]
    if fact {
        rustix::fs::fsync(&file).map_err(|_| StoreError::CommitUncertain)?;
        if before.is_none() {
            let parent = fs::File::open(path.parent().ok_or(StoreError::InvalidInput)?)
                .map_err(|_| StoreError::CommitUncertain)?;
            rustix::fs::fsync(parent).map_err(|_| StoreError::CommitUncertain)?;
        }
        return Ok(());
    }
    #[cfg(not(unix))]
    let _ = fact;
    file.sync_all().map_err(|_| StoreError::CommitUncertain)?;
    sync_dir(path.parent().ok_or(StoreError::InvalidInput)?)
        .map_err(|_| StoreError::CommitUncertain)
}

#[cfg(test)]
mod property_framing;

#[cfg(test)]
mod wave_one {
    use super::*;
    use serde_json::json;
    #[test]
    fn record_roundtrip_uses_the_same_payload_budget_on_write_and_read() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("messages.jsonl");
        let escaped = json!({"content": "\x01".repeat(200_000)});
        let wire = encode_record(&escaped).unwrap();
        assert!(wire.len() > 1024 * 1024);
        fs::write(&file, wire).unwrap();
        assert_eq!(read_records(&file, None).unwrap(), [escaped]);
        let room = RECORD_LIMITS.bytes - r#"{"content":""}"#.len();
        let at_limit = json!({"content": "a".repeat(room)});
        let wire = encode_record(&at_limit).unwrap();
        assert_eq!(wire.len(), RECORD_LIMITS.bytes + 1);
        fs::write(&file, wire).unwrap();
        assert_eq!(read_records(&file, None).unwrap(), [at_limit]);
        assert_eq!(
            encode_record(&json!({"content":"a".repeat(room + 1)})).unwrap_err(),
            StoreError::HistoryLimit
        );
    }

    #[test]
    fn cumulative_size_never_becomes_a_record_limit() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let store = crate::ConversationStore::new(root);
        let file = root.join("conversations/index.jsonl");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        for n in [65535, 65536, 65537] {
            let row = json!({"a":vec![0;n-2]});
            assert_eq!(encode_record(&row).is_ok(), n <= 65536);
            fs::write(&file, format!("{row}\n")).unwrap();
            assert_eq!(
                store.list_sessions(None).err() == Some(StoreError::HistoryLimit),
                n > 65536
            );
            let rows = [json!({"a":vec![0;n-4]}), json!({"a":0})];
            replace_records(&file, &rows, None).unwrap();
            assert_eq!(read_records(&file, None).unwrap(), rows);
        }
        let mut wire = String::new();
        for i in 0..4097 {
            wire.push_str(&json!({"id":format!("c{i}"),"planId":format!("p{i}"),"conversationId":"other","padding":"x".repeat(4100),"nodes":vec![0;20]}).to_string());
            wire.push('\n');
        }
        assert!(wire.len() > 16 * 1024 * 1024);
        fs::write(&file, &wire).unwrap();
        let goals = directory(&root.join("goal-plans"))
            .unwrap()
            .join("index.jsonl");
        fs::write(&goals, &wire).unwrap();
        assert_eq!(store.list_sessions(None).unwrap().len(), 4097);
        store.bind_context_model("c0", "channel", "model").unwrap();
        crate::delete_session(root, "c0").unwrap();
        assert_eq!(store.list_sessions(None).unwrap().len(), 4096);
        assert_eq!(fs::read_to_string(&goals).unwrap(), wire);
        for malformed in [
            format!("{}\n", json!({"data":"a".repeat(MAX_BYTES)})),
            "{}\n{".to_owned(),
            "[]\n".to_owned(),
        ] {
            fs::write(&file, &malformed).unwrap();
            assert!(store.list_sessions(None).is_err());
            assert!(store.bind_context_model("c0", "channel", "model").is_err());
            assert_eq!(fs::read_to_string(&file).unwrap(), malformed);
        }
    }
}
