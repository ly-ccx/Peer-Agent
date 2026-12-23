use super::*;
use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, fstat, open, openat, statat};
use std::os::fd::OwnedFd;
const FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

pub(super) fn directory(path: &Path) -> rustix::io::Result<OwnedFd> {
    let mut fd = open("/", FLAGS, Mode::empty())?;
    for c in path.components() {
        match c {
            std::path::Component::RootDir => (),
            std::path::Component::Normal(n) => fd = openat(&fd, n, FLAGS, Mode::empty())?,
            _ => return Err(rustix::io::Errno::INVAL),
        }
    }
    Ok(fd)
}
#[cfg(target_os = "macos")]
pub(super) fn volumes(mut selectors: Vec<String>, human: bool) -> Result<String, &'static str> {
    if selectors.is_empty() {
        selectors = vec!["/".into(), "/System/Volumes/Data".into()]
    }
    let mut seen = HashSet::new();
    let mut output = String::new();
    for s in selectors {
        let fd = directory(&local(Path::new(&s))).map_err(|_| "volume_unavailable")?;
        let dev = fstat(&fd).map_err(|_| "volume_unavailable")?.st_dev;
        if !seen.insert(dev) {
            continue;
        }
        let fs = rustix::fs::fstatvfs(fd).map_err(|_| "volume_unavailable")?;
        output.push_str(&format!(
            "local-{} total {} available {} {}\n",
            seen.len(),
            size(fs.f_blocks.saturating_mul(fs.f_frsize), human),
            size(fs.f_bavail.saturating_mul(fs.f_frsize), human),
            time::OffsetDateTime::now_utc()
        ));
    }
    Ok(output)
}

pub(super) fn target(path: &Path, op: &Op) -> rustix::io::Result<OwnedFd> {
    if matches!(
        op,
        Op::File(_) | Op::AppendFile(_) | Op::Directory(_, None, _) | Op::Occupancy(_, 0)
    ) && let (Some(parent), Some(name)) = (path.parent(), path.file_name())
    {
        let root = directory(parent)?;
        let stat = statat(&root, name, AtFlags::SYMLINK_NOFOLLOW)?;
        if FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile && stat.st_nlink == 1 {
            let fd = openat(
                &root,
                name,
                OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )?;
            let info = fstat(&fd)?;
            if (info.st_dev, info.st_ino, info.st_nlink) == (stat.st_dev, stat.st_ino, 1) {
                return Ok(fd);
            }
        }
    }
    if matches!(op, Op::File(_)) {
        return Err(rustix::io::Errno::INVAL);
    }
    directory(path)
}
struct Scan<'a> {
    home: &'a Path,
    deadline: Instant,
    cancel: &'a CancellationToken,
    remaining: Arc<std::sync::atomic::AtomicUsize>,
    names: bool,
    children: bool,
    seen: HashSet<(u64, u64)>,
    rows: Rows,
    depth: usize,
}
impl Scan<'_> {
    fn visit(&mut self, fd: OwnedFd, path: &Path, level: usize) -> rustix::io::Result<u64> {
        let root = fstat(&fd)?;
        let mut sum = (root.st_blocks as u64).saturating_mul(512);
        for entry in Dir::read_from(&fd)? {
            if self
                .remaining
                .fetch_update(
                    std::sync::atomic::Ordering::Relaxed,
                    std::sync::atomic::Ordering::Relaxed,
                    |n| n.checked_sub(1),
                )
                .is_err()
                || level >= 48
                || Instant::now() >= self.deadline
                || self.cancel.is_cancelled()
            {
                self.rows.partial = true;
                break;
            }

            let entry = entry?;
            let name = entry.file_name();
            let Ok(n) = name.to_str() else {
                self.rows.partial = true;
                continue;
            };
            if matches!(n, "." | "..") {
                continue;
            }
            let child = path.join(n);
            if protected(&child, self.home) {
                self.rows.private = true;
                continue;
            }
            if self.children && level == 0 && n.starts_with('.') {
                continue;
            }
            if n.chars().any(char::is_control) {
                self.rows.partial = true;
                continue;
            }
            let Ok(info) = statat(&fd, name, AtFlags::SYMLINK_NOFOLLOW) else {
                self.rows.partial = true;
                continue;
            };
            if info.st_dev != root.st_dev {
                self.rows.partial = true;
                continue;
            }
            let kind = FileType::from_raw_mode(info.st_mode);
            if self.names {
                if self.rows.items.len() >= 2048 {
                    self.rows.partial = true;
                    break;
                }
                if kind == FileType::Directory
                    || kind == FileType::RegularFile && info.st_nlink == 1
                {
                    self.rows
                        .identities
                        .insert((info.st_dev as _, info.st_ino as _), child.clone());
                    if kind == FileType::Directory {
                        self.rows.directories.insert(child.display().to_string());
                    }
                    self.rows
                        .items
                        .push((info.st_blocks as u64 * 512, child.display().to_string()));
                }
                if kind != FileType::Directory || level + 1 >= self.depth {
                    continue;
                }
            }
            match kind {
                FileType::Directory => {
                    let sub = openat(&fd, name, FLAGS, Mode::empty()).and_then(|d| {
                        let check = fstat(&d)?;
                        if check.st_dev != info.st_dev || check.st_ino != info.st_ino {
                            return Err(rustix::io::Errno::INVAL);
                        }
                        self.visit(d, &child, level + 1)
                    });
                    if let Ok(n) = sub {
                        sum = sum.saturating_add(n)
                    } else {
                        self.rows.partial = true
                    }
                }
                FileType::RegularFile if info.st_nlink == 1 => {
                    if self.children && level == 0 && self.rows.items.len() < 2048 {
                        self.rows
                            .items
                            .push((info.st_blocks as u64 * 512, child.display().to_string()));
                    }
                    if self.seen.insert((info.st_dev as _, info.st_ino as _)) {
                        sum = sum.saturating_add((info.st_blocks as u64).saturating_mul(512))
                    }
                }
                _ => self.rows.partial = true,
            }
        }
        if !self.names && level <= self.depth && (!self.children || level != 0) {
            if self.rows.items.len() < 2048 || level == 0 {
                self.rows.items.push((sum, path.display().to_string()))
            } else {
                self.rows.partial = true
            }
        }
        Ok(sum)
    }
}
pub(super) fn scan(
    fd: OwnedFd,
    path: &Path,
    home: &Path,
    (depth, human, names, children): (Option<usize>, bool, bool, bool),
    deadline: Instant,
    cancel: &CancellationToken,
    remaining: Arc<std::sync::atomic::AtomicUsize>,
) -> rustix::io::Result<Rows> {
    let mut scan = Scan {
        home,
        deadline,
        cancel,
        remaining,
        names,
        children,
        seen: HashSet::new(),
        rows: Rows {
            human,
            ..Rows::default()
        },
        depth: depth.unwrap_or_default(),
    };
    let root = fstat(&fd)?;
    scan.rows
        .identities
        .insert((root.st_dev as _, root.st_ino as _), path.to_owned());
    if names && depth == Some(0) {
        return Ok(scan.rows);
    }
    if depth.is_some() {
        scan.visit(fd, path, 0)?;
    } else {
        scan.rows.items.push((
            (fstat(fd)?.st_blocks as u64).saturating_mul(512),
            path.display().to_string(),
        ))
    }
    Ok(scan.rows)
}
