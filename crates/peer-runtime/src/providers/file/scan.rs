//! Bounded filesystem observations. Search has the original full-path UTF-16
//! ordering; directory presentation uses the process locale.
use super::*;
use locale::FileLocale;
use std::time::{Duration, Instant};
pub(super) const ITEMS: usize = 16384;
pub(super) const PATH_BYTES: usize = 4 * 1024 * 1024;
pub(super) const RESULT_BYTES: usize = 256 * 1024;
pub(super) const SEARCH_BYTES: usize = 1_000_000;
const ADMISSION_BATCH_ITEMS: usize = 64;
const ADMISSION_BATCH_TIME: Duration = Duration::from_millis(20);

struct AdmissionChecks<'a> {
    run: &'a RunGuard,
    remaining: usize,
    deadline: Instant,
    batched: bool,
}

impl<'a> AdmissionChecks<'a> {
    fn new(run: &'a RunGuard, batched: bool) -> Self {
        Self {
            run,
            remaining: 0,
            deadline: Instant::now(),
            batched,
        }
    }

    fn before_item(&mut self) -> Result<bool, HostError> {
        // Stop is checked on every item. Each batch boundary rechecks the
        // current Host grant, including any change to policy or source.
        self.run.cancel()?;
        let recheck = !self.batched || self.remaining == 0 || Instant::now() >= self.deadline;
        if recheck {
            self.run.check()?;
            self.remaining = ADMISSION_BATCH_ITEMS;
            self.deadline = Instant::now() + ADMISSION_BATCH_TIME;
        }
        self.remaining -= 1;
        Ok(recheck)
    }
}

#[cfg(test)]
pub(crate) static SCANNED_DIRECTORIES: std::sync::Mutex<Option<(PathBuf, Vec<PathBuf>)>> =
    std::sync::Mutex::new(None);

#[derive(Default)]
struct Budget {
    items: usize,
    bytes: usize,
}
impl Budget {
    fn path(&mut self, path: &Path) -> Result<(), HostError> {
        self.items += 1;
        self.bytes = self.bytes.saturating_add(path.as_os_str().len());
        if self.items > ITEMS || self.bytes > PATH_BYTES {
            return Err(HostError("file_collection_limit"));
        }
        Ok(())
    }
}
pub(super) fn display(workspace: &Path, path: &Path) -> String {
    let a: Vec<_> = workspace.components().collect();
    let b: Vec<_> = path.components().collect();
    let common = a.iter().zip(&b).take_while(|(a, b)| a == b).count();
    let mut relative = PathBuf::new();
    for _ in common..a.len() {
        relative.push("..");
    }
    for part in &b[common..] {
        relative.push(part.as_os_str());
    }
    if relative.as_os_str().is_empty() {
        ".".into()
    } else {
        relative.to_string_lossy().into()
    }
}
pub(super) fn bounded(result: &Value) -> Result<(), HostError> {
    bounded_to(result, RESULT_BYTES)
}
pub(super) fn bounded_to(result: &Value, limit: usize) -> Result<(), HostError> {
    struct Counter(usize, usize);
    impl std::io::Write for Counter {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(b.len());
            if self.0 > self.1 {
                return Err(std::io::Error::other("file_result_limit"));
            }
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    serde_json::to_writer(Counter(0, limit), result).map_err(|_| HostError("file_result_limit"))
}
enum EntryType {
    Dir,
    File,
    Other,
}

fn visit_entries(
    path: &Path,
    run: &RunGuard,
    mut visit: impl FnMut(std::ffi::OsString, EntryType) -> Result<(), HostError>,
) -> Result<(), HostError> {
    #[cfg(unix)]
    if run.port.confined_reads {
        let unavailable = |_| HostError("file_unavailable");
        use rustix::fs::{AtFlags, Dir, FileType, statat};
        use std::os::unix::ffi::OsStrExt;
        let directory = target::directory(path)?;
        let device = rustix::fs::fstat(&directory).map_err(unavailable)?.st_dev;
        let entries = Dir::read_from(&directory).map_err(unavailable)?;
        for entry in entries {
            run.cancel()?;
            if !run.port.scan.take(None) {
                break;
            }
            let entry = entry.map_err(unavailable)?;
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            let child = path.join(std::ffi::OsStr::from_bytes(name.to_bytes()));
            if crate::harness::permissions::protected_runtime_path(Path::new(
                std::ffi::OsStr::from_bytes(name.to_bytes()),
            )) || run.port.data_root.as_ref().is_some_and(|root| {
                !path.starts_with(root) && crate::providers::local_access::private(&child, root)
            }) {
                run.port
                    .scan
                    .private
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                continue;
            }
            let Ok(info) = statat(&directory, name, AtFlags::SYMLINK_NOFOLLOW) else {
                continue;
            };
            let kind = FileType::from_raw_mode(info.st_mode);
            if (kind == FileType::RegularFile && info.st_nlink != 1) || info.st_dev != device {
                continue;
            }
            visit(
                std::ffi::OsStr::from_bytes(name.to_bytes()).into(),
                match kind {
                    FileType::Directory => EntryType::Dir,
                    FileType::RegularFile => EntryType::File,
                    _ => EntryType::Other,
                },
            )?;
        }
        return Ok(());
    }
    #[cfg(windows)]
    if run.port.confined_reads {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
        target::verify_directory(path)?;
        for entry in std::fs::read_dir(path).map_err(|_| HostError("file_unavailable"))? {
            run.cancel()?;
            let entry = entry.map_err(|_| HostError("file_unavailable"))?;
            let meta = std::fs::symlink_metadata(entry.path())
                .map_err(|_| HostError("file_unavailable"))?;
            let entry_type = if meta.file_type().is_symlink()
                || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
            {
                EntryType::Other
            } else if meta.is_dir() {
                EntryType::Dir
            } else if meta.is_file() {
                EntryType::File
            } else {
                EntryType::Other
            };
            visit(entry.file_name(), entry_type)?;
        }
        return Ok(());
    }
    for entry in std::fs::read_dir(path).map_err(|_| HostError("file_unavailable"))? {
        run.cancel()?;
        let entry = entry.map_err(|_| HostError("file_unavailable"))?;
        let kind = match entry.file_type() {
            Ok(kind) => kind,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                run.port
                    .scan
                    .partial
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                continue;
            }
            Err(_) => return Err(HostError("file_unavailable")),
        };
        visit(
            entry.file_name(),
            if kind.is_dir() {
                EntryType::Dir
            } else if kind.is_file() {
                EntryType::File
            } else {
                EntryType::Other
            },
        )?;
    }
    Ok(())
}

pub(super) fn list(path: &Path, workspace: &Path, run: &RunGuard) -> Result<Value, HostError> {
    run.check()?;
    if !std::fs::metadata(path)
        .map_err(|_| HostError("file_unavailable"))?
        .is_dir()
    {
        return Err(HostError("not_a_directory"));
    }
    let mut budget = Budget::default();
    let mut entries = Vec::new();
    // Keep the full parent identity for entries under a profile, including
    // absolute destinations outside the workspace. Classifying a basename
    // alone cannot distinguish a private setting from a normal source file.
    let shallow_only = !peer_policy::classify_path(path).is_allowed()
        && peer_policy::PathAction::Metadata
            .classify(path)
            .is_allowed();
    visit_entries(path, run, |name, kind| {
        let target = path.join(&name);
        if shallow_only && !peer_policy::classify_path(&target).is_allowed() {
            return Ok(());
        }
        if crate::harness::permissions::protected_runtime_path(
            target
                .strip_prefix(workspace)
                .or_else(|_| target.strip_prefix(path))
                .unwrap_or(&target),
        ) {
            return Ok(());
        }
        budget.path(&target)?;
        let name = name
            .into_string()
            .map_err(|_| HostError("file_path_encoding"))?;
        entries.push(json!({"name":name,"path":display(workspace,&target),"type":match kind { EntryType::Dir=>"directory",EntryType::File=>"file",EntryType::Other=>"other"}}));
        Ok(())
    })?;
    let locale = FileLocale::current()?;
    entries
        .sort_by(|a, b| locale.compare(a["name"].as_str().unwrap(), b["name"].as_str().unwrap()));
    run.check()?;
    let result = json!({"path":display(workspace,path),"entries":entries});
    bounded(&result)?;
    Ok(result)
}
pub(super) fn skip_directory(name: &std::ffi::OsStr) -> bool {
    [
        ".git",
        "node_modules",
        "target",
        "dist",
        "dist-electron",
        "out",
        "build",
        ".next",
        ".cache",
        "__pycache__",
    ]
    .iter()
    .any(|excluded| name == *excluded)
}

pub(super) fn files(path: &Path, run: &RunGuard, batched: bool) -> Result<Vec<PathBuf>, HostError> {
    walk_files(path, run, batched, |_| {})
}
fn walk_files(
    path: &Path,
    run: &RunGuard,
    batched: bool,
    mut before_open: impl FnMut(&Path),
) -> Result<Vec<PathBuf>, HostError> {
    run.check()?;
    let meta = std::fs::metadata(path).map_err(|_| HostError("file_unavailable"))?;
    if meta.is_file() {
        return Ok(vec![path.into()]);
    }
    if !meta.is_dir() {
        return Err(HostError("not_a_file_or_directory"));
    }
    let mut budget = Budget::default();
    let mut pending = vec![path.to_owned()];
    let mut files = Vec::new();
    let mut checks = AdmissionChecks::new(run, batched);
    while let Some(dir) = pending.pop() {
        checks.before_item()?;
        #[cfg(test)]
        if let Some((root, dirs)) = SCANNED_DIRECTORIES.lock().unwrap().as_mut()
            && dir.starts_with(root)
        {
            dirs.push(dir.clone());
        }
        if dir
            .strip_prefix(path)
            .is_ok_and(|p| p.components().count() >= 48)
        {
            run.port
                .scan
                .partial
                .store(true, std::sync::atomic::Ordering::Relaxed);
            continue;
        }
        before_open(&dir);
        let visited = visit_entries(&dir, run, |name, kind| {
            if name == ".git"
                || name == "node_modules"
                || (matches!(kind, EntryType::Dir) && skip_directory(&name))
            {
                return Ok(());
            }
            let entry = dir.join(&name);
            if crate::harness::permissions::protected_runtime_path(
                entry.strip_prefix(path).unwrap_or(&entry),
            ) || (name.eq_ignore_ascii_case("hosts.yml")
                && crate::harness::permissions::protected_runtime_path(&entry))
            {
                return Ok(());
            }
            let path = entry;
            budget.path(&path)?;
            if path.to_str().is_none() {
                return Err(HostError("file_path_encoding"));
            }
            if matches!(kind, EntryType::Dir) {
                pending.push(path);
            } else if matches!(kind, EntryType::File) {
                files.push(path);
            }
            Ok(())
        });
        if let Err(error) = visited {
            // NOFOLLOW also reports changed ancestors. Only tolerate a vanished
            // descendant after checking that the admitted root is still intact.
            if dir == path
                || !matches!(error.0, "file_parent_changed" | "file_unavailable")
                || !std::fs::symlink_metadata(&dir)
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                return Err(error);
            }
            run.check()?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let now = target::directory(path)?
                    .metadata()
                    .map_err(|_| HostError("file_parent_changed"))?;
                if (now.dev(), now.ino()) != (meta.dev(), meta.ino()) {
                    return Err(HostError("file_parent_changed"));
                }
            }
            #[cfg(windows)]
            target::verify_directory(path)?;
            run.port
                .scan
                .partial
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
    files.sort_by(|a, b| {
        a.to_str()
            .unwrap()
            .encode_utf16()
            .cmp(b.to_str().unwrap().encode_utf16())
    });
    Ok(files)
}
mod project;

pub(super) fn search(
    path: &Path,
    workspace: &Path,
    args: &Value,
    run: &RunGuard,
) -> Result<Value, HostError> {
    if run.port.project_search {
        let (files, truncated) = project::collect(path, run)?;
        let mut result = search_with_files(path, workspace, args, run, true, || Ok(&files))?;
        result["filesScanned"] = json!(files.len());
        result["fileCollectionLimit"] = json!(ITEMS);
        result["filesTruncated"] = json!(truncated);
        return Ok(result);
    }
    search_with_files(path, workspace, args, run, false, || {
        files(path, run, false)
    })
}

pub(super) fn search_with_files<F: AsRef<[PathBuf]>>(
    path: &Path,
    workspace: &Path,
    args: &Value,
    run: &RunGuard,
    batched: bool,
    files: impl FnOnce() -> Result<F, HostError>,
) -> Result<Value, HostError> {
    let query = string(args, "query")?;
    if peer_protocol::javascript_trim(query).is_empty() {
        return Err(HostError("invalid_query"));
    }
    let maximum = args["max_results"]
        .as_f64()
        .unwrap_or(50.0)
        .floor()
        .clamp(1.0, 200.0) as usize;
    let sensitive = args["case_sensitive"] == true;
    let locale = FileLocale::current()?;
    let needle = if sensitive {
        query.to_owned()
    } else {
        locale.lower(query)
    };
    let mut matches = Vec::new();
    let mut bytes = 0usize;
    let mut checks = AdmissionChecks::new(run, batched);
    #[cfg(unix)]
    let mut parent_handle = None;
    let files = files()?;
    'scan: for file in files.as_ref() {
        let _rechecked = checks.before_item()?;
        if matches.len() >= maximum {
            break;
        }
        // Per-file read errors are skipped by the original search algorithm.
        // Cancellation and the overall result budget stay outside this branch.
        #[cfg(unix)]
        let handle = if batched && run.port.confined_reads {
            // The directory descriptor pins the already opened parent. An
            // ancestor replaced by a link cannot redirect subsequent opens.
            // Walk the current path again after every grant checkpoint.
            if _rechecked {
                parent_handle = None;
            }
            open_batched(file, &mut parent_handle)
        } else {
            run.open_read(file)
        };
        #[cfg(windows)]
        let handle = run.open_read(file);
        let Ok(mut file_handle) = handle else {
            continue;
        };
        let Ok(meta) = file_handle.metadata() else {
            continue;
        };
        if !run
            .port
            .scan
            .take(Some((meta.len().min(SEARCH_BYTES as u64 + 1)) as usize))
        {
            break;
        }
        let Ok(raw) = read_handle_bytes(&mut file_handle, SEARCH_BYTES) else {
            continue;
        };
        let content = String::from_utf8_lossy(&raw);
        if content.contains('\0') {
            continue;
        }
        let mut lines = content.split('\n').enumerate().peekable();
        while let Some((index, line)) = lines.next() {
            run.cancel()?;
            let line = if lines.peek().is_some() {
                line.strip_suffix('\r').unwrap_or(line)
            } else {
                line
            };
            let haystack = if sensitive {
                std::borrow::Cow::Borrowed(line)
            } else {
                std::borrow::Cow::Owned(locale.lower(line))
            };
            if haystack.contains(&needle) && !crate::manifest::contains_high_confidence_secret(line)
            {
                if run.port.project_search {
                    let mut end = 8192.min(line.len());
                    while !line.is_char_boundary(end) {
                        end -= 1;
                    }
                    let text = &line[..end];
                    let row = json!({"path":display(workspace,file),"line":index+1,"text":text});
                    bytes += row.to_string().len() + 1;
                    if bytes > RESULT_BYTES - 16 * 1024 {
                        break 'scan;
                    }
                    matches.push(row);
                    if matches.len() >= maximum {
                        break;
                    }
                    continue;
                }
                bytes = bytes
                    .saturating_add(line.len())
                    .saturating_add(file.as_os_str().len());
                if bytes > RESULT_BYTES {
                    return Err(HostError("file_result_limit"));
                }
                matches.push(json!({"path":display(workspace,file),"line":index+1,"text":line}));
            }
            if matches.len() >= maximum {
                break;
            }
        }
    }
    run.check()?;
    let result = json!({"query":query,"path":display(workspace,path),"matchCount":matches.len(),"truncated":matches.len()>=maximum,"matches":matches});
    bounded(&result)?;
    Ok(result)
}

#[cfg(unix)]
fn open_batched<'a>(
    file: &'a Path,
    opened_parent: &mut Option<(&'a Path, std::fs::File)>,
) -> Result<std::fs::File, HostError> {
    let parent = file.parent().ok_or(HostError("invalid_path"))?;
    if let Some((path, directory)) = opened_parent
        && *path == parent
    {
        return open_child(directory, file);
    }
    let directory = target::directory(parent)?;
    let handle = open_child(&directory, file);
    *opened_parent = Some((parent, directory));
    handle
}

#[tokio::test]
async fn vanished_queued_child_marks_partial_and_keeps_its_siblings() {
    use crate::effect_admission::AdmissionRequest;
    use std::sync::atomic::Ordering;
    for confined in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let lost = root.join("lost");
        let kept = root.join("kept");
        std::fs::create_dir(&lost).unwrap();
        std::fs::create_dir(&kept).unwrap();
        let file = kept.join("ok.txt");
        std::fs::write(&file, "keep").unwrap();
        let cancel = CancellationToken::new();
        let (mut port, mut receive) = EffectAdmission::channel(&cancel);
        port.confined_reads = confined;
        let run = RunGuard {
            cancel,
            port,
            runtime: tokio::runtime::Handle::current(),
        };
        let walk = tokio::task::spawn_blocking(move || {
            let paths = walk_files(&root, &run, false, |p| {
                if p == lost {
                    std::fs::remove_dir(p).unwrap()
                }
            })
            .unwrap();
            assert_eq!(paths, [file]);
            assert!(run.port.scan.partial.load(Ordering::Relaxed));
            assert!(files(&lost, &run, false).is_err());
        });
        while let Some(request) = receive.recv().await {
            if let AdmissionRequest::Check(reply) = request {
                let _ = reply.send(Ok(()));
            } else {
                panic!("unexpected admission")
            }
        }
        walk.await.unwrap();
    }
}
