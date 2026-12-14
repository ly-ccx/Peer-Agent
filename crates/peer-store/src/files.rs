use crate::StoreError;
use std::{
    fs::{self, File, Metadata},
    io::Read,
    path::Path,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileIdentity {
    pub dev: u64,
    pub ino: u64,
    pub size: u64,
    pub modified_ns: i128,
    pub changed_ns: i128,
}

pub(crate) fn from_metadata(meta: &Metadata) -> FileIdentity {
    let (dev, ino) = crate::platform::metadata_dev_ino(meta);
    let (modified_ns, changed_ns) = crate::platform::metadata_times_ns(meta);
    FileIdentity {
        dev,
        ino,
        size: meta.len(),
        modified_ns,
        changed_ns,
    }
}

pub(crate) fn identity(path: &Path) -> Result<Option<FileIdentity>, StoreError> {
    if let Some(head) = crate::store_index::entities::head(path)? {
        return Ok(Some(head));
    }
    if let Some(layout) = crate::segments::layout(path)? {
        return Ok(Some(layout.version));
    }
    raw_identity(path)
}
pub(crate) fn raw_identity(path: &Path) -> Result<Option<FileIdentity>, StoreError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() || meta.is_dir() => Ok(Some(from_metadata(&meta))),
        Ok(_) => Err(StoreError::ReadFailed),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(StoreError::ReadFailed),
    }
}

pub(crate) fn open_logical(
    path: &Path,
    max: u64,
) -> Result<Option<(crate::segments::Reader, FileIdentity)>, StoreError> {
    use crate::segments::{Reader, layout};
    if let Some(layout) = layout(path)? {
        if layout.version.size > max {
            return Err(StoreError::HistoryLimit);
        }
        let version = layout.version.clone();
        return Ok(Some((
            Reader::Segmented {
                layout,
                position: 0,
                current: None,
            },
            version,
        )));
    }
    Ok(open(path, max)?.map(|(file, v)| (Reader::Single(file), v)))
}
pub(crate) fn open(path: &Path, max: u64) -> Result<Option<(File, FileIdentity)>, StoreError> {
    let Some(before) = raw_identity(path)? else {
        return Ok(None);
    };
    if before.size > max {
        return Err(StoreError::HistoryLimit);
    }
    let file = crate::platform::open_readonly_nofollow(path).map_err(|_| StoreError::ReadFailed)?;
    let meta = file.metadata().map_err(|_| StoreError::ReadFailed)?;
    if !meta.is_file() || from_metadata(&meta) != before {
        return Err(StoreError::VersionChanged);
    }
    Ok(Some((file, before)))
}

/// FlushFileBuffers needs write access even when sealing unchanged bytes.
pub(crate) fn sync_regular(path: &Path) -> Result<(), StoreError> {
    #[cfg(unix)]
    let file = open(path, u64::MAX)?.ok_or(StoreError::ReadFailed)?.0;
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::OpenOptionsExt;
        let (original, before) = open(path, u64::MAX)?.ok_or(StoreError::ReadFailed)?;
        let identity =
            same_file::Handle::from_file(original).map_err(|_| StoreError::ReadFailed)?;
        let file = File::options()
            .read(true)
            .write(true)
            .custom_flags(crate::platform::FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .map_err(|_| StoreError::ReadFailed)?;
        let meta = file.metadata().map_err(|_| StoreError::ReadFailed)?;
        if !meta.is_file()
            || crate::platform::is_reparse_point(&meta)
            || from_metadata(&meta) != before
            || file
                .try_clone()
                .and_then(same_file::Handle::from_file)
                .map_err(|_| StoreError::ReadFailed)?
                != identity
            || raw_identity(path)? != Some(before)
        {
            return Err(StoreError::VersionChanged);
        }
        file
    };
    file.sync_all().map_err(|_| StoreError::ReadFailed)
}

#[test]
fn sync_regular_preserves_bytes_and_rejects_non_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("segment");
    assert!(sync_regular(&path).is_err());
    assert!(sync_regular(dir.path()).is_err());
    fs::write(&path, b"sealed").unwrap();
    sync_regular(&path).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"sealed");
    #[cfg(unix)]
    {
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(path, &link).unwrap();
        assert!(sync_regular(&link).is_err());
    }
}

/// Strict bounded read: lstat/open/fstat/read/lstat must describe one file.
pub(crate) fn read(path: &Path, max: usize) -> Result<Option<Vec<u8>>, StoreError> {
    if crate::store_index::entities::head(path)?.is_some() {
        let mut bytes = Vec::new();
        crate::durable_jsonl::scan_records(path, None, |line, _| {
            if bytes.len() + line.len() > max {
                return Err(StoreError::HistoryLimit);
            }
            bytes.extend_from_slice(line);
            Ok(())
        })?;
        return Ok(Some(bytes));
    }
    let Some((file, before)) = open_logical(path, max as u64)? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.take(max as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| StoreError::ReadFailed)?;
    if bytes.len() > max {
        return Err(StoreError::HistoryLimit);
    }
    if bytes.len() as u64 != before.size || identity(path)?.as_ref() != Some(&before) {
        return Err(StoreError::VersionChanged);
    }
    Ok(Some(bytes))
}

pub fn file_stat_token(meta: &Metadata) -> String {
    let v = from_metadata(meta);
    format!(
        "{}:{}:{}:{}:{}",
        v.dev, v.ino, v.size, v.modified_ns, v.changed_ns
    )
}

pub(crate) fn fingerprint(versions: &[Option<FileIdentity>]) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    for version in versions {
        match version {
            Some(v) => hash.update(format!(
                "{}:{}:{}:{}:{}\n",
                v.dev, v.ino, v.size, v.modified_ns, v.changed_ns
            )),
            None => hash.update(b"missing\n"),
        }
    }
    format!("{:x}", hash.finalize())
}

/// Observation for disposable caches. Symlinks use the caller's uncached reader.
/// Missing sources are versioned too, so creation invalidates cached projections.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceRevision(Option<(FileIdentity, Option<[u8; 32]>)>);

impl SourceRevision {
    pub fn read(path: &Path) -> Result<Self, StoreError> {
        if let Some(head) = crate::store_index::entities::head(path)? {
            return Ok(Self(Some((head, None))));
        }
        if let Some(layout) = crate::segments::layout(path)? {
            return Ok(Self(Some((layout.version, None))));
        }
        let before = match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() => from_metadata(&meta),
            Ok(_) => return Err(StoreError::ReadFailed),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Self(None)),
            Err(_) => return Err(StoreError::ReadFailed),
        };
        // Hash small sources defensively. On Windows the portable metadata
        // identity uses creation time, which can be inherited on replacement.
        // Coarse Unix times also cannot prove freshness.
        let mut digest = None;
        if before.size <= 4096
            || !cfg!(unix)
            || (before.modified_ns % 1_000_000_000 == 0 && before.changed_ns % 1_000_000_000 == 0)
        {
            use sha2::{Digest, Sha256};
            const MAX_VERIFICATION_BYTES: u64 = 32 * 1024 * 1024;
            if before.size > MAX_VERIFICATION_BYTES {
                return Err(StoreError::HistoryLimit);
            }
            let file = File::open(path).map_err(|_| StoreError::ReadFailed)?;
            if from_metadata(&file.metadata().map_err(|_| StoreError::ReadFailed)?) != before {
                return Err(StoreError::VersionChanged);
            }
            let mut hash = Sha256::new();
            let size = std::io::copy(&mut file.take(MAX_VERIFICATION_BYTES + 1), &mut hash)
                .map_err(|_| StoreError::ReadFailed)?;
            if size != before.size
                || from_metadata(&fs::symlink_metadata(path).map_err(|_| StoreError::ReadFailed)?)
                    != before
            {
                return Err(StoreError::VersionChanged);
            }
            digest = Some(hash.finalize().into());
        }
        Ok(Self(Some((before, digest))))
    }

    pub fn size(&self) -> u64 {
        self.0.as_ref().map_or(0, |(file, _)| file.size)
    }

    pub fn is_missing(&self) -> bool {
        self.0.is_none()
    }
}
