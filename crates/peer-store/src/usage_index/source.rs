//! External observation roots are fixed by the CLI formats. RPC filters cannot
//! select arbitrary paths. Return relative names only to the index owner.
use super::Source;
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    time::SystemTime,
};
const MAX_ENTRIES: usize = 8192;

fn allowed(name: &str, source: Source, depth: usize, directory: bool) -> bool {
    match (source, depth, directory) {
        (Source::Codex, 0..=2, true) => {
            name.len() == if depth == 0 { 4 } else { 2 } && name.bytes().all(|b| b.is_ascii_digit())
        }
        (Source::Codex, 3, false) => name.starts_with("rollout-") && name.ends_with(".jsonl"),
        (Source::Claude, 0, true) => !name.starts_with('.') && name.len() <= 256,
        (Source::Claude, 1, false) => name
            .strip_suffix(".jsonl")
            .is_some_and(|s| uuid::Uuid::parse_str(s).is_ok()),
        (Source::Antigravity, 0, true) => uuid::Uuid::parse_str(name).is_ok(),
        (Source::Antigravity, 1, true) => name == ".system_generated",
        (Source::Antigravity, 2, true) => name == "logs",
        (Source::Antigravity, 3, false) => name == "transcript.jsonl",
        _ => false,
    }
}
pub(super) fn discover(
    root: &Path,
    kind: Source,
) -> io::Result<Vec<(PathBuf, Option<SystemTime>)>> {
    if kind == Source::Peer {
        return Ok(vec![(PathBuf::from("requests.jsonl"), None)]);
    }
    let mut result = Vec::new();
    let mut stack = vec![(PathBuf::new(), 0)];
    let mut visits = 0;
    while let Some((rel, depth)) = stack.pop() {
        let dir = root.join(&rel);
        crate::path_dev_ino(&dir)?;
        for entry in fs::read_dir(dir)? {
            visits += 1;
            if visits > MAX_ENTRIES {
                return Err(io::Error::other("usage_inventory_limit"));
            }
            let entry = entry?;
            let ty = entry.file_type()?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if !allowed(name, kind, depth, ty.is_dir()) {
                continue;
            }
            let path = rel.join(name);
            if ty.is_dir() {
                stack.push((path, depth + 1));
            } else if ty.is_file() {
                result.push((path, entry.metadata().and_then(|meta| meta.modified()).ok()));
            }
        }
    }
    // Unknown mtimes are retained. A stat failure must not
    // silently exclude a file from a bounded scan.
    result.sort_unstable_by(|(left, ltime), (right, rtime)| {
        rtime.cmp(ltime).then_with(|| left.cmp(right))
    });
    Ok(result)
}

pub(super) fn open(root: &Path, rel: &Path) -> io::Result<(File, (u64, u64))> {
    let path = root.join(rel);
    let before = crate::path_dev_ino(&path)?;
    #[cfg(unix)]
    let file = {
        use rustix::fs::{Mode, OFlags, openat};
        let directory = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let mut fd = rustix::fs::open(root, directory, Mode::empty())?;
        for part in rel
            .parent()
            .ok_or_else(|| io::Error::other("no parent"))?
            .iter()
        {
            fd = openat(fd, part, directory, Mode::empty())?;
        }
        let name = rel.file_name().ok_or_else(|| io::Error::other("no name"))?;
        File::from(openat(
            fd,
            name,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )?)
    };
    #[cfg(windows)]
    let (_directory_guards, file) = {
        // Deny rename/deletion while checking descendants. OPEN_REPARSE_POINT
        // applies only to the final component of a CreateFile operation.
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        use winsafe::co::{FILE_ATTRIBUTE, FILE_FLAG, FILE_SHARE};
        let mut directories = Vec::new();
        let mut dir = root.to_owned();
        for part in
            std::iter::once(None).chain(rel.parent().into_iter().flat_map(Path::iter).map(Some))
        {
            if let Some(part) = part {
                dir.push(part);
            }
            let handle = fs::OpenOptions::new()
                .read(true)
                .share_mode((FILE_SHARE::READ | FILE_SHARE::WRITE).raw())
                .custom_flags((FILE_FLAG::BACKUP_SEMANTICS | FILE_FLAG::OPEN_REPARSE_POINT).raw())
                .open(&dir)?;
            let meta = handle.metadata()?;
            if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE::REPARSE_POINT.raw() != 0 {
                return Err(io::Error::other("invalid log directory"));
            }
            directories.push(handle);
        }
        (directories, crate::platform::open_readonly_nofollow(&path)?)
    };
    if !file.metadata()?.is_file()
        || crate::path_dev_ino(&path)? != before
        || same_file::Handle::from_file(file.try_clone()?)? != same_file::Handle::from_path(&path)?
    {
        return Err(io::Error::other("usage_file_changed"));
    }
    Ok((file, before))
}
