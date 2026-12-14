//! A logical committed conversation file over an immutable legacy alias, sealed
//! segments and one active file. Only the conversation writer rotates. Readers
//! can seek directly to a logical byte position without opening earlier files.
use crate::{
    StoreError, durable_jsonl as log,
    files::{self, FileIdentity},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, StoreError>;
const BAD: StoreError = StoreError::HistoryCorrupt;
const INTENT: &str = "rotation.json";
const MANIFEST: &str = "manifest.jsonl";
const ACTIVE: &str = "active.jsonl";
fn err(_: io::Error) -> StoreError {
    StoreError::ReadFailed
}
fn folder(path: &Path) -> Option<PathBuf> {
    if path.extension()? != "jsonl"
        || path.parent()?.file_name()? != "conversations"
        || path.file_name()? == "index.jsonl"
    {
        return None;
    }
    let id = path.file_stem()?.to_str()?;
    (id != "." && id != ".." && crate::valid_id(id, false)).then(|| path.with_extension(""))
}
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
pub(crate) struct Seal {
    pub number: u64,
    pub start: u64,
    pub end: u64,
    pub messages: u64,
    sha256: String,
    alias: bool,
    legacy_id: String,
}
impl Seal {
    fn name(&self) -> String {
        format!("seg-{:06}.jsonl", self.number)
    }
}
pub(crate) struct Layout {
    dir: PathBuf,
    pub seals: std::sync::Arc<[Seal]>,
    pub version: FileIdentity,
}
impl Layout {
    pub fn prefix(&self) -> u64 {
        self.seals.last().map_or(0, |s| s.end)
    }
    pub fn base_count(&self) -> u64 {
        self.seals.last().map_or(0, |s| s.messages)
    }
    pub fn active(&self) -> PathBuf {
        self.dir.join(ACTIVE)
    }
}
fn manifest(dir: &Path) -> Result<std::sync::Arc<[Seal]>> {
    type Cached = (PathBuf, FileIdentity, std::sync::Arc<[Seal]>);
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Option<Cached>>> =
        std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let path = dir.join(MANIFEST);
    let Some(version) = files::raw_identity(&path)? else {
        return Ok(std::sync::Arc::from([]));
    };
    if let Some((p, stamp, events)) = cache.lock().map_err(|_| BAD)?.as_ref()
        && p == &path
        && stamp == &version
    {
        return Ok(events.clone());
    }
    let mut seals = Vec::new();
    let mut start = 0;
    let mut count = 0;
    log::scan_records(&dir.join(MANIFEST), None, |_, row| {
        let seal: Seal = serde_json::from_value(row.ok_or(BAD)?).map_err(|_| BAD)?;
        if seal.start != start
            || seal.end <= start
            || seal.number != seals.len() as u64 + 1
            || seal.messages <= count
            || seal.alias != seals.is_empty()
        {
            return Err(BAD);
        }
        start = seal.end;
        count = seal.messages;
        seals.push(seal);
        Ok(())
    })?;
    if files::raw_identity(&path)?.as_ref() != Some(&version) {
        return Err(StoreError::VersionChanged);
    }
    let seals: std::sync::Arc<[Seal]> = seals.into();
    *cache.lock().map_err(|_| BAD)? = Some((path, version, seals.clone()));
    Ok(seals)
}
fn legacy_id(meta: &FileIdentity) -> String {
    format!(
        "{}:{}:{}:{}",
        meta.dev, meta.ino, meta.size, meta.modified_ns
    )
}
pub(crate) fn layout(path: &Path) -> Result<Option<Layout>> {
    let Some(dir) = folder(path) else {
        return Ok(None);
    };
    if files::raw_identity(&dir)?.is_none() {
        return Ok(None);
    }
    if files::raw_identity(&dir.join(INTENT))?.is_some() {
        return Err(StoreError::CommitUncertain);
    }
    let seals = manifest(&dir)?;
    let Some(last) = seals.last() else {
        return Ok(None);
    };
    let Some(legacy) = files::raw_identity(path)? else {
        return Ok(None);
    };
    // A whole-history atomic replacement creates a new epoch. The prior
    // manifest remains available for diagnosis and is never replayed onto it.
    if last.legacy_id != legacy_id(&legacy) {
        if seals[0]
            .legacy_id
            .starts_with(&format!("{}:{}:", legacy.dev, legacy.ino))
        {
            return Err(BAD);
        }
        return Ok(None);
    }
    let mut version = files::raw_identity(&dir.join(ACTIVE))?.ok_or(BAD)?;
    version.size = version.size.checked_add(last.end).ok_or(BAD)?;
    Ok(Some(Layout {
        dir,
        seals,
        version,
    }))
}
fn digest(path: &Path, size: u64) -> Result<String> {
    let (mut file, meta) = files::open(path, size)?.ok_or(BAD)?;
    let mut hash = Sha256::new();
    if io::copy(&mut file, &mut hash).map_err(err)? != size
        || files::raw_identity(path)? != Some(meta)
    {
        return Err(BAD);
    }
    Ok(format!("{:x}", hash.finalize()))
}
fn finish(path: &Path, dir: &Path, seal: &Seal) -> Result<()> {
    let cold = dir.join(seal.name());
    let active = dir.join(ACTIVE);
    let size = seal.end.checked_sub(seal.start).ok_or(BAD)?;
    if legacy_id(&files::raw_identity(path)?.ok_or(BAD)?) != seal.legacy_id {
        return Err(BAD);
    }
    let previous = manifest(dir)?;
    let committed = previous.last() == Some(seal);
    if !committed
        && (seal.number != previous.len() as u64 + 1
            || seal.start != previous.last().map_or(0, |s| s.end)
            || seal.alias != previous.is_empty())
    {
        return Err(BAD);
    }
    if files::raw_identity(&cold)?.is_none() {
        if committed {
            return Err(BAD);
        }
        if seal.alias {
            if fs::hard_link(path, &cold).is_err() {
                let mut temp = log::replacement(&cold)?;
                let (mut file, _) = files::open(path, size)?.ok_or(BAD)?;
                io::copy(&mut file, &mut temp).map_err(err)?;
                temp.as_file().sync_all().map_err(err)?;
                temp.persist_noclobber(&cold)
                    .map_err(|_| StoreError::VersionChanged)?;
            }
        } else {
            if digest(&active, size)? != seal.sha256 {
                return Err(BAD);
            }
            fs::rename(&active, &cold).map_err(err)?;
        }
    }
    if digest(&cold, size)? != seal.sha256 {
        return Err(BAD);
    }
    if let Some(meta) = files::raw_identity(&active)? {
        if meta.size != 0 {
            return Err(BAD);
        }
    } else {
        log::append(&active, &[], None)?;
    }
    log::sync_dir(dir)?;
    if !committed {
        let target = dir.join(MANIFEST);
        let mut bytes = files::read(&target, log::MAX_BYTES)?.unwrap_or_default();
        bytes.extend(log::encode_record(
            &serde_json::to_value(seal).map_err(|_| BAD)?,
        )?);
        log::replace(&target, &bytes, None)?;
    }
    fs::remove_file(dir.join(INTENT)).map_err(err)?;
    log::sync_dir(dir)
}
pub(crate) fn recover(path: &Path) -> Result<()> {
    let Some(dir) = folder(path) else {
        return Ok(());
    };
    if files::raw_identity(&dir)?.is_some()
        && let Some(bytes) = files::read(&dir.join(INTENT), 4096)?
    {
        let seal = serde_json::from_slice(&bytes).map_err(|_| BAD)?;
        finish(path, &dir, &seal)?;
    }
    Ok(())
}
/// Called after the caller has validated the committed count and the expected
/// version, while it still holds the conversation lock.
pub(crate) fn append(
    path: &Path,
    count: u64,
    prior: &Option<FileIdentity>,
    line: &[u8],
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<()> {
    let layout = layout(path)?;
    let start = layout.as_ref().map_or(0, Layout::prefix);
    let rows = layout.as_ref().map_or(0, Layout::base_count);
    let end = prior.as_ref().map_or(0, |v| v.size);
    let source = layout
        .as_ref()
        .map_or_else(|| path.to_owned(), Layout::active);
    if files::identity(path)? != *prior {
        return Err(StoreError::VersionChanged);
    }
    if count.saturating_sub(rows) < 2000 && end.saturating_sub(start) < 8 * 1024 * 1024 {
        return log::append_checked(
            &source,
            line,
            u64::MAX,
            files::raw_identity(&source)?,
            cancel,
        );
    }
    let dir = folder(path).ok_or(BAD)?;
    log::directory(&dir)?;
    if layout.is_none() && files::raw_identity(&dir.join(MANIFEST))?.is_some() {
        // A whole-file replacement created a new epoch. Keep the previous
        // immutable segments out of the new namespace.
        let previous = dir.with_file_name(format!(".history-{}", uuid::Uuid::new_v4()));
        fs::rename(&dir, previous).map_err(err)?;
        log::directory(&dir)?;
    }
    let seal = Seal {
        number: layout.as_ref().map_or(1, |l| l.seals.len() as u64 + 1),
        start,
        end,
        messages: count,
        sha256: digest(&source, end - start)?,
        alias: layout.is_none(),
        legacy_id: legacy_id(&files::raw_identity(path)?.ok_or(BAD)?),
    };
    files::open(&source, u64::MAX)?
        .ok_or(BAD)?
        .0
        .sync_all()
        .map_err(err)?;
    log::replace(
        &dir.join(INTENT),
        &serde_json::to_vec(&seal).map_err(|_| BAD)?,
        cancel,
    )?;
    finish(path, &dir, &seal)?;
    log::append(&dir.join(ACTIVE), line, None)
}
pub(crate) enum Reader {
    Single(File),
    Segmented {
        layout: Layout,
        position: u64,
        current: Option<(usize, File)>,
    },
}
impl Seek for Reader {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        match self {
            Self::Single(file) => file.seek(from),
            Self::Segmented {
                layout, position, ..
            } => {
                *position = match from {
                    SeekFrom::Start(v) => Some(v),
                    SeekFrom::Current(v) => position.checked_add_signed(v),
                    SeekFrom::End(v) => layout.version.size.checked_add_signed(v),
                }
                .ok_or_else(|| io::Error::other("invalid history offset"))?;
                Ok(*position)
            }
        }
    }
}
impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Single(file) => file.read(buf),
            Self::Segmented {
                layout,
                position,
                current,
            } => {
                if *position >= layout.version.size || buf.is_empty() {
                    return Ok(0);
                }
                let index = layout.seals.partition_point(|s| s.end <= *position);
                let (start, end) = layout
                    .seals
                    .get(index)
                    .map_or((layout.prefix(), layout.version.size), |s| (s.start, s.end));
                if current.as_ref().is_none_or(|(i, _)| *i != index) {
                    let path = layout
                        .seals
                        .get(index)
                        .map_or_else(|| layout.active(), |s| layout.dir.join(s.name()));
                    let (file, meta) = files::open(&path, u64::MAX)
                        .map_err(io::Error::other)?
                        .ok_or_else(|| io::Error::other("missing segment"))?;
                    if meta.size != end - start {
                        return Err(io::Error::other("segment changed"));
                    }
                    *current = Some((index, file));
                }
                let file = &mut current.as_mut().unwrap().1;
                file.seek(SeekFrom::Start(*position - start))?;
                let len = (end - *position).min(buf.len() as u64) as usize;
                let n = file.read(&mut buf[..len])?;
                *position += n as u64;
                Ok(n)
            }
        }
    }
}

/// Restart recovery runs on the background owner and takes the same writer
/// locks as the interrupted operation before interpreting a rotation intent.
pub(crate) fn recover_home(root: &Path) -> Result<()> {
    let directory = root.join("conversations");
    if files::raw_identity(&directory)?.is_none() {
        return Ok(());
    }
    for entry in fs::read_dir(&directory).map_err(err)? {
        let entry = entry.map_err(err)?;
        if !entry.file_type().map_err(err)?.is_dir() {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if crate::valid_id(&name, false)
            && files::raw_identity(&entry.path().join(INTENT))?.is_some()
        {
            let _held = crate::conversation_write::locks(&directory, Some(&name), None)?;
            recover(&directory.join(format!("{name}.jsonl")))?;
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resume_after_rename_without_creating_a_second_alias() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dir = log::directory(&root.join("conversations/c")).unwrap();
        let path = root.join("conversations/c.jsonl");
        let line = b"{\"id\":\"one\"}\n";
        fs::write(&path, line).unwrap();
        let seal = Seal {
            number: 1,
            start: 0,
            end: line.len() as u64,
            messages: 1,
            sha256: digest(&path, line.len() as u64).unwrap(),
            alias: true,
            legacy_id: legacy_id(&files::raw_identity(&path).unwrap().unwrap()),
        };
        fs::write(dir.join(INTENT), serde_json::to_vec(&seal).unwrap()).unwrap();
        fs::hard_link(&path, dir.join(seal.name())).unwrap();
        recover_home(root).unwrap();
        let active = dir.join(ACTIVE);
        fs::write(&active, line).unwrap();
        let second = Seal {
            number: 2,
            start: seal.end,
            end: seal.end * 2,
            messages: 2,
            alias: false,
            ..seal
        };
        fs::write(dir.join(INTENT), serde_json::to_vec(&second).unwrap()).unwrap();
        fs::rename(active, dir.join(second.name())).unwrap();
        recover_home(root).unwrap();
        recover_home(root).unwrap();
        assert_eq!(manifest(&dir).unwrap().len(), 2);
        assert_eq!(files::read(&path, 1024).unwrap().unwrap(), line.repeat(2));
    }
}
