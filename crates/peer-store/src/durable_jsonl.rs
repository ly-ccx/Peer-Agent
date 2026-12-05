//! Bounded fact logs. Callers hold their existing file lock and Host ownership.
//! A partial final row blocks writers; it is never silently discarded.
use crate::{StoreError, files};
use peer_protocol::{JsonDecodeError, JsonLimits, decode_json_bounded, javascript_json_string};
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
    let Some((mut file, before)) = files::open(path, u64::MAX)? else {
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
    if files::identity(path)?.as_ref() != Some(&before) {
        return Err(StoreError::VersionChanged);
    }
    scan?;
    if read != before.size - offset {
        return Err(StoreError::VersionChanged);
    }
    Ok(Some(before))
}

pub(crate) fn encode_record(row: &Value) -> Result<Vec<u8>, StoreError> {
    let mut bytes = javascript_json_string(row)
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
    let before = files::identity(path)?;
    let mut temp = replacement(path)?;
    for row in rows {
        check_cancel(cancel)?;
        temp.write_all(&encode_record(row)?)
            .map_err(|_| StoreError::ReadFailed)?;
    }
    publish_replacement(path, temp, &before, cancel, || Ok(()))
}

pub(crate) fn read(path: &Path, cancel: Option<&AtomicBool>) -> Result<Vec<Value>, StoreError> {
    check_cancel(cancel)?;
    let Some(bytes) = files::read(path, MAX_BYTES)? else {
        return Ok(Vec::new());
    };
    if !bytes.is_empty() && bytes.last() != Some(&b'\n') {
        return Err(StoreError::HistoryCorrupt);
    }
    let mut limits = JsonLimits {
        bytes: MAX_BYTES,
        nodes: 65_536,
        depth: 64,
        string_bytes: MAX_BYTES,
    };
    let mut rows = Vec::new();
    for line in bytes.split(|b| *b == b'\n') {
        check_cancel(cancel)?;
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        if rows.len() >= 4096 {
            return Err(StoreError::HistoryLimit);
        }
        let row = decode_json_bounded(line, limits).map_err(|e| match e {
            JsonDecodeError::LimitExceeded => StoreError::HistoryLimit,
            _ => StoreError::HistoryCorrupt,
        })?;
        if !row.value.is_object() {
            return Err(StoreError::HistoryCorrupt);
        }
        limits.nodes -= row.nodes;
        limits.string_bytes -= row.string_bytes;
        rows.push(row.value);
    }
    Ok(rows)
}
pub(crate) fn encode(rows: &[Value]) -> Result<Vec<u8>, StoreError> {
    if rows.len() > 4096 {
        return Err(StoreError::HistoryLimit);
    }
    let mut limits = JsonLimits {
        bytes: MAX_BYTES,
        nodes: 65_536,
        depth: 64,
        string_bytes: MAX_BYTES,
    };
    let mut bytes = Vec::new();
    for row in rows {
        let text = javascript_json_string(row).map_err(|_| StoreError::HistoryLimit)?;
        let decoded =
            decode_json_bounded(text.as_bytes(), limits).map_err(|_| StoreError::HistoryLimit)?;
        limits.nodes -= decoded.nodes;
        limits.string_bytes -= decoded.string_bytes;
        bytes.extend_from_slice(text.as_bytes());
        bytes.push(b'\n');
        if bytes.len() > MAX_BYTES {
            return Err(StoreError::HistoryLimit);
        }
    }
    Ok(bytes)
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
    append_to_limit(path, bytes, MAX_BYTES as u64, cancel)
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
        .and_then(|_| file.sync_all())
        .map_err(|_| StoreError::CommitUncertain)?;
    sync_dir(path.parent().ok_or(StoreError::InvalidInput)?)
        .map_err(|_| StoreError::CommitUncertain)
}

#[cfg(test)]
mod property_framing;
