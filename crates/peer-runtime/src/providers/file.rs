use super::*;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io::{Read, Seek, SeekFrom, Write},
    sync::{Arc, Mutex},
};
mod batch;
mod edit;
pub(super) use batch::BatchSearchProvider;
mod locale;
mod review;
mod scan;
#[cfg(test)]
pub(crate) use scan::SCANNED_DIRECTORIES;
mod target;
#[cfg(target_os = "macos")]
pub(super) mod trash;
mod write;
const READ_BYTES: usize = 2_000_000;
const WRITE_BYTES: usize = 128 * 1024;
const SNAPSHOT_ENTRIES: usize = 128;
type Snapshots = Arc<Mutex<HashMap<PathBuf, String>>>;
/// Only the last successful image is held in memory for this execution.
/// Pixels never enter Tool Result, Evidence or saved conversation history.
pub(crate) type ImageSlot = Arc<Mutex<Option<(String, String)>>>;
#[derive(Default)]
pub(super) struct FileProvider {
    images: Option<ImageSlot>,
    snapshots: Snapshots,
    matter_root: Option<PathBuf>,
    attachment_root: Option<PathBuf>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    Read,
    Image,
    List,
    Search,
    Write,
    Edit,
}
impl Operation {
    fn write(self) -> bool {
        matches!(self, Self::Write | Self::Edit)
    }
}
struct FileEffect {
    folder: Option<SelectedFolder>,
    images: Option<ImageSlot>,
    args: Value,
    path: PathBuf,
    workspace: PathBuf,
    operation: Operation,
    snapshots: Snapshots,
    target: Option<target::Target>,
    file_review: Option<Value>,
    write_scope: Option<write_scope::WriteScope>,
    port: Option<EffectAdmission>,
    #[cfg(feature = "test-fixtures")]
    test_root: PathBuf,
}
struct RunGuard {
    cancel: CancellationToken,
    port: EffectAdmission,
    runtime: tokio::runtime::Handle,
}
impl RunGuard {
    fn authorize_path(&self, path: &Path) -> Result<(), HostError> {
        self.runtime.block_on(self.port.read_scope(path.into()))
    }

    fn open_read(&self, path: &Path) -> Result<std::fs::File, HostError> {
        if !self.port.confined_reads {
            return open_file(path);
        }
        #[cfg(unix)]
        {
            let Some(parent) = path.parent() else {
                return target::directory(path);
            };
            let directory = target::directory(parent)?;
            open_child(&directory, path)
        }
        #[cfg(windows)]
        {
            if let Some(parent) = path.parent() {
                target::verify_directory(parent)?;
            }
            open_file(path)
        }
    }

    fn cancel(&self) -> Result<(), HostError> {
        if self.cancel.is_cancelled() {
            Err(HostError("CANCELLED"))
        } else {
            Ok(())
        }
    }
    fn check(&self) -> Result<(), HostError> {
        self.cancel()?;
        self.runtime.block_on(self.port.check())
    }
}
#[cfg(unix)]
fn open_child(directory: &std::fs::File, path: &Path) -> Result<std::fs::File, HostError> {
    use rustix::fs::OFlags as O;
    let leaf = path.file_name().ok_or(HostError("invalid_path"))?;
    rustix::fs::openat(
        directory,
        leaf,
        O::RDONLY | O::NOFOLLOW | O::CLOEXEC | O::NONBLOCK,
        rustix::fs::Mode::empty(),
    )
    .map(std::fs::File::from)
    .map_err(|_| HostError("file_unavailable"))
}
fn open_file(path: &Path) -> Result<std::fs::File, HostError> {
    #[cfg(unix)]
    {
        let flags = rustix::fs::OFlags::RDONLY
            | rustix::fs::OFlags::NOFOLLOW
            | rustix::fs::OFlags::CLOEXEC
            | rustix::fs::OFlags::NONBLOCK;
        rustix::fs::open(path, flags, rustix::fs::Mode::from_raw_mode(0o666))
            .map(std::fs::File::from)
            .map_err(|_| HostError("file_unavailable"))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
        let pre = std::fs::symlink_metadata(path).map_err(|_| HostError("file_unavailable"))?;
        if pre.file_type().is_symlink()
            || (pre.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
        {
            return Err(HostError("file_unavailable"));
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .map_err(|_| HostError("file_unavailable"))?;
        let meta = file.metadata().map_err(|_| HostError("file_unavailable"))?;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return Err(HostError("file_unavailable"));
        }
        Ok(file)
    }
}
pub(crate) fn matches_reviewed_file(path: &Path, expected: &str) -> bool {
    open_file(path)
        .and_then(|mut file| read_handle_bytes(&mut file, expected.len()))
        .is_ok_and(|bytes| bytes == expected.as_bytes())
}

fn read_handle_bytes(file: &mut std::fs::File, limit: usize) -> Result<Vec<u8>, HostError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if file
            .metadata()
            .map_err(|_| HostError("file_unavailable"))?
            .nlink()
            != 1
        {
            return Err(HostError("file_unavailable"));
        }
    }
    if !file
        .metadata()
        .map_err(|_| HostError("file_unavailable"))?
        .is_file()
    {
        return Err(HostError("not_a_file"));
    }
    let mut bytes = Vec::new();
    Read::by_ref(file)
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| HostError("file_read_failed"))?;
    if bytes.len() > limit {
        return Err(HostError("file_too_large"));
    }
    Ok(bytes)
}
fn read_handle(file: &mut std::fs::File) -> Result<(String, String), HostError> {
    let bytes = read_handle_bytes(file, READ_BYTES)?;
    let hash = format!("{:x}", Sha256::digest(&bytes));
    Ok((
        String::from_utf8(bytes).map_err(|_| HostError("file_not_utf8"))?,
        hash,
    ))
}
fn read(path: &Path) -> Result<(String, String), HostError> {
    read_handle(&mut open_file(path)?)
}
pub(super) fn slice_lines(content: &str, args: &Value) -> Result<Value, HostError> {
    let mut lines: Vec<_> = if content.is_empty() {
        vec![]
    } else {
        content.split('\n').collect()
    };
    if content.ends_with('\n') {
        lines.pop();
    }
    let ranged = args.get("start_line").is_some() || args.get("end_line").is_some();
    if !ranged {
        return Ok(
            json!({"content":content,"startLine":if lines.is_empty(){0}else{1},"endLine":lines.len(),"totalLines":lines.len(),"ranged":false}),
        );
    }
    let start = args["start_line"].as_u64().unwrap_or(1);
    let end = args["end_line"]
        .as_u64()
        .unwrap_or(lines.len() as u64)
        .min(lines.len() as u64);
    if start > lines.len() as u64 && (!lines.is_empty() || start > 1) {
        return Err(HostError("start_line_out_of_range"));
    }
    let width = end.to_string().len();
    let content = lines
        .iter()
        .enumerate()
        .filter(|(i, _)| *i + 1 >= start as usize && *i < end as usize)
        .map(|(i, s)| format!("{:>width$}\t{}", i + 1, s))
        .collect::<Vec<_>>()
        .join("\n");
    Ok(
        json!({"content":content,"startLine":start,"endLine":end,"totalLines":lines.len(),"ranged":true}),
    )
}

// Both conversation turns and plan episodes enter here before preparation.
// Mounts apply to a single read, never to a directory scan or a write.
/// Rejects any `..` parent-directory traversal segment, including when a
/// Windows verbatim prefix (`\\?\`) causes `Path::components()` to emit
/// `".."` (or a forward-slash segment containing `".."`) as
/// `Component::Normal` instead of `Component::ParentDir`.
fn has_parent_dir_segment(path: &Path) -> bool {
    path.components().any(|component| match component {
        std::path::Component::ParentDir => true,
        std::path::Component::Normal(part) => part
            .to_string_lossy()
            .split(['/', '\\'])
            .any(|segment| segment == ".."),
        _ => false,
    })
}

pub(super) fn mounted_read(root: &Path, raw: &Path, capability: &str) -> Option<PathBuf> {
    if has_parent_dir_segment(raw) {
        return None;
    }
    let path = if raw.is_absolute() {
        let real = std::fs::canonicalize(raw).ok()?;
        let suffix = real.strip_prefix(root).ok()?;
        if !raw.ends_with(suffix) || symlink_inside(root, raw) {
            return None;
        }
        real
    } else {
        existing_matter_relative(root, raw.strip_prefix(".").unwrap_or(raw)).ok()??
    };
    let relative = path.strip_prefix(root).ok()?;
    let name = relative.to_str()?.replace('\\', "/");
    let parts = name.split('/').collect::<Vec<_>>();
    let published = match capability {
        "local.image.read" => matches!(
            relative
                .extension()?
                .to_str()?
                .to_ascii_lowercase()
                .as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "webp"
        ),
        "local.file.read" => match parts.as_slice() {
            ["spec.md" | "report.md" | "diff.json" | "run-brief.md"] => true,
            ["context" | "spec", file] => file.ends_with(".md"),
            ["runs", _, file] => {
                matches!(*file, "report.md" | "run-brief.md" | "diff.json")
                    || (file.starts_with("report.v") && file.ends_with(".md"))
            }
            _ => false,
        },
        _ => false,
    };
    (published
        && path.is_file()
        && !crate::harness::permissions::protected_runtime_path(relative)
        && !crate::manifest::contains_high_confidence_secret(&name))
    .then_some(path)
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Read-only access to a workspace's staged attachment files under
/// `<data_home>/project-runtime/<workspace_id>/attachment-files/<sha256>/<filename>`.
/// Never allows writes, parent traversal, dotfiles, or symlink escapes.
pub(crate) fn mounted_attachment_read(
    root: &Path,
    raw: &Path,
    allow_directory: bool,
) -> Option<PathBuf> {
    if !raw.is_absolute()
        || raw
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return None;
    }
    let root_meta = std::fs::symlink_metadata(root).ok()?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return None;
    }
    let canon_root = std::fs::canonicalize(root).ok()?;
    if canon_root != root {
        return None;
    }
    let real = std::fs::canonicalize(raw).ok()?;
    let suffix = real.strip_prefix(&canon_root).ok()?;
    if !raw.ends_with(suffix) || symlink_inside(&canon_root, raw) {
        return None;
    }
    let parts: Vec<&str> = suffix
        .components()
        .map(|c| match c {
            std::path::Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    let valid = match parts.as_slice() {
        [] => allow_directory && real.is_dir(),
        [digest] => allow_directory && is_sha256_hex(digest) && real.is_dir(),
        [digest, file] => {
            is_sha256_hex(digest) && !file.is_empty() && !file.starts_with('.') && real.is_file()
        }
        _ => false,
    };
    (valid
        && !crate::harness::permissions::protected_runtime_path(suffix)
        && !crate::manifest::contains_high_confidence_secret(&suffix.to_string_lossy()))
    .then_some(real)
}

impl FileProvider {
    pub(super) fn images(slot: ImageSlot) -> Self {
        Self {
            images: Some(slot),
            ..Self::default()
        }
    }
}
impl CapabilityProvider for FileProvider {
    fn prepare_folder_read(
        &self,
        capability: &str,
        args: Value,
        _workspace: &Path,
        home: &Path,
        folder: &SelectedFolder,
    ) -> Result<Box<dyn PreparedEffect>, HostError> {
        folder.prepare(capability, args, home)
    }

    fn mount_matter_reads(&mut self, root: &Path) {
        self.matter_root = Some(root.to_path_buf());
    }

    fn mount_attachment_reads(&mut self, root: &Path) {
        self.attachment_root = Some(root.to_path_buf());
    }

    fn manifests(&self) -> Vec<(String, Value)> {
        if self.images.is_some() {
            return vec![(
                "read_image".into(),
                json!({"capabilityId":"local.image.read","displayName":"Read image","description":"View a local PNG, JPEG, GIF or WebP image up to 2 MB. Request one image per turn.","riskLevel":"L1_local_read","modeScopes":["chat"],"inputSchema":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}}),
            )];
        }
        file_manifests()
            .as_array()
            .unwrap()
            .iter()
            .map(|m| {
                let alias = match m["capabilityId"].as_str().unwrap() {
                    "local.file.read" => "read_file",
                    "local.file.list" => "list_files",
                    "local.file.search" => "search_files",
                    "local.file.edit" => "edit_file",
                    "local.file.write" => "write_file",
                    _ => unreachable!("compiled file manifest"),
                };
                (alias.into(), m.clone())
            })
            .collect()
    }
    fn prepare(
        &mut self,
        capability: &str,
        args: Value,
        workspace: &Path,
        home: &Path,
    ) -> Result<Box<dyn PreparedEffect>, HostError> {
        self.prepare_in_scope(capability, args, workspace, home, None, &[])
            .map_err(|error| error.error)
    }

    fn prepare_in_scope(
        &mut self,
        capability: &str,
        args: Value,
        workspace: &Path,
        _home: &Path,
        scope: Option<&write_scope::WriteScope>,
        read_roots: &[PathBuf],
    ) -> Result<Box<dyn PreparedEffect>, PrepareError> {
        let operation = match capability {
            "local.file.read" => Operation::Read,
            "local.image.read" if self.images.is_some() => Operation::Image,
            "local.file.list" => Operation::List,
            "local.file.search" => Operation::Search,
            "local.file.edit" => Operation::Edit,
            "local.file.write" => Operation::Write,
            _ => return Err(HostError("tool_not_projected").into()),
        };
        validate_shape(
            &args,
            match operation {
                Operation::Read => &["path", "start_line", "end_line"],
                Operation::Image | Operation::List => &["path"],
                Operation::Search => &["path", "query", "case_sensitive", "max_results"],
                Operation::Edit => &["path", "old_string", "new_string", "replace_all"],
                Operation::Write => &["path", "content", "allow_overwrite"],
            },
        )?;
        let canonical_workspace =
            std::fs::canonicalize(workspace).map_err(|_| HostError("file_unavailable"))?;
        let raw_path = if operation == Operation::Search && args.get("path").is_none() {
            "."
        } else {
            string(&args, "path")?
        };
        let action = super::local_access::target_action(capability);
        let literal;
        let raw_path = if !operation.write() && !matter_alias(raw_path) {
            literal = super::local_access::literal_target(
                &canonical_workspace,
                raw_path.trim(),
                read_roots,
                action,
            )?;
            literal.to_str().ok_or(HostError("invalid_path"))?
        } else {
            raw_path
        };
        let write_scope = scope.filter(|_| operation.write());
        let path = if let Some(scope) = write_scope {
            match scope.file(&canonical_workspace, raw_path) {
                Ok(path) => path,
                // Delivery checkouts never acquire a second write root, even
                // if the owner could approve this path in a direct turn.
                Err(error) if scope.task_repository.is_some() => return Err(error.into()),
                Err(error) => review::candidate(&canonical_workspace, _home, raw_path, false)
                    .map_err(|_| error)?,
            }
        } else if operation == Operation::Write {
            target::resolve_write(&canonical_workspace, raw_path)?
        } else {
            match resolve_matter_read(&canonical_workspace, raw_path, self.matter_root.as_deref()) {
                Ok(path) => path,
                Err(HostError("file_parent_unavailable"))
                    if self.matter_root.is_none() || !matter_alias(raw_path) =>
                {
                    target::resolve_write(&canonical_workspace, raw_path)?
                }
                Err(error) => return Err(error.into()),
            }
        };
        let mounted = matches!(operation, Operation::Read | Operation::Image)
            && self.matter_root.as_deref().is_some_and(|root| {
                path.starts_with(root)
                    && mounted_read(root, Path::new(raw_path.trim()), capability).as_ref()
                        == Some(&path)
            });
        let mounted_attachment = !operation.write()
            && self.attachment_root.as_deref().is_some_and(|root| {
                let allow_dir = matches!(operation, Operation::List | Operation::Search);
                path.starts_with(root)
                    && mounted_attachment_read(root, Path::new(raw_path.trim()), allow_dir).as_ref()
                        == Some(&path)
            });
        let mounted_verified_read_root =
            !operation.write() && peer_policy::verified_read_relative(read_roots, &path).is_some();
        if !mounted
            && !mounted_attachment
            && !mounted_verified_read_root
            && (self
                .matter_root
                .as_ref()
                .is_some_and(|root| path.starts_with(root))
                || self
                    .attachment_root
                    .as_ref()
                    .is_some_and(|root| path.starts_with(root))
                || !action
                    .classify(path.strip_prefix(&canonical_workspace).unwrap_or(&path))
                    .is_allowed())
        {
            return Err(HostError("protected_tool_target_denied").into());
        }
        if operation.write()
            && let Some(root) = &self.matter_root
            && (path.starts_with(root) || other_matter(root, &path))
        {
            return Err(HostError("write_scope_denied").into());
        }
        match operation {
            Operation::Write => {
                if string(&args, "content")?.len() > WRITE_BYTES {
                    return Err(HostError("file_write_too_large").into());
                }
                if args.get("allow_overwrite").is_some_and(|v| !v.is_boolean()) {
                    return Err(HostError("tool_arguments_invalid").into());
                }
            }
            Operation::Edit => {
                string(&args, "old_string")?;
                string(&args, "new_string")?;
                if args.get("replace_all").is_some_and(|v| !v.is_boolean()) {
                    return Err(HostError("tool_arguments_invalid").into());
                }
            }
            Operation::Search => {
                string(&args, "query")?;
                if args.get("case_sensitive").is_some_and(|v| !v.is_boolean())
                    || args.get("max_results").is_some_and(|v| !v.is_number())
                {
                    return Err(HostError("tool_arguments_invalid").into());
                }
            }
            Operation::Read => {
                for key in ["start_line", "end_line"] {
                    if args.get(key).is_some_and(|v| {
                        v.as_u64()
                            .is_none_or(|n| n == 0 || n > 9_007_199_254_740_991)
                    }) {
                        return Err(HostError("invalid_line_range").into());
                    }
                }
                if args["end_line"]
                    .as_u64()
                    .zip(args["start_line"].as_u64())
                    .is_some_and(|(e, s)| e < s)
                {
                    return Err(HostError("invalid_line_range").into());
                }
            }
            Operation::Image | Operation::List => {}
        }
        let external = operation.write()
            && !path.starts_with(&canonical_workspace)
            && !write_scope.is_some_and(|s| s.contains(&path));
        let file_review = if external {
            if review::candidate(&canonical_workspace, _home, raw_path, false)? != path {
                return Err(HostError("write_scope_denied").into());
            }
            Some(review::freeze(&path, &args)?)
        } else {
            None
        };
        let target = operation
            .write()
            .then(|| target::Target::inspect(&path))
            .transpose()?;
        Ok(Box::new(FileEffect {
            folder: None,
            images: self.images.clone(),
            args,
            path,
            // Match the canonicalized target's namespace as well (macOS /var
            // is an alias of /private/var); presentation remains workspace-relative.
            workspace: canonical_workspace,
            operation,
            snapshots: self.snapshots.clone(),
            target,
            file_review,
            write_scope: write_scope.cloned(),
            port: None,
            #[cfg(feature = "test-fixtures")]
            test_root: _home.into(),
        }))
    }
}
impl FileEffect {
    fn remember(&self, hash: String, after_write: bool) -> Result<(), HostError> {
        let mut snapshots = self.snapshots.lock().map_err(|_| {
            HostError(if after_write {
                "execution_outcome_unknown"
            } else {
                "file_snapshot_unavailable"
            })
        })?;
        if snapshots.len() >= SNAPSHOT_ENTRIES && !snapshots.contains_key(&self.path) {
            if after_write {
                snapshots.clear();
            } else {
                return Err(HostError("file_snapshot_limit"));
            }
        }
        snapshots.insert(self.path.clone(), hash);
        Ok(())
    }
    fn perform(
        &self,
        run: &RunGuard,
        materialization: &mut Option<peer_store::ResourceIdentity>,
        call: &str,
    ) -> Result<Value, HostError> {
        run.check()?;
        if let Some(folder) = &self.folder {
            folder.validate()?;
        }
        #[cfg(feature = "test-fixtures")]
        if self.operation == Operation::Edit
            && self.test_root.join(".native-cli-fixture").is_file()
            && std::env::var("PEER_NATIVE_FILE_BARRIER").as_deref() == Ok("edit")
        {
            std::fs::write(self.test_root.join("file-worker-ready"), "owned")
                .map_err(|_| HostError("fixture_barrier_unavailable"))?;
            while !self.test_root.join("file-worker-resume").exists() {
                run.cancel()?;
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            run.check()?;
        }
        match self.operation {
            Operation::Image => {
                use base64::Engine;
                let bytes = read_handle_bytes(&mut run.open_read(&self.path)?, READ_BYTES)?;
                let mime = ["image/png", "image/jpeg", "image/gif", "image/webp"]
                    .into_iter()
                    .find(|mime| crate::harness::matches_image_magic(mime, &bytes))
                    .ok_or(HostError("unsupported_image_format"))?;
                let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
                run.check()?;
                let slot = self.images.as_ref().ok_or(HostError("image_unavailable"))?;
                *slot.lock().map_err(|_| HostError("image_unavailable"))? =
                    Some((call.to_owned(), format!("data:{mime};base64,{data}")));
                return Ok(
                    json!({"path":scan::display(&self.workspace,&self.path),"mimeType":mime,"bytes":bytes.len(),"contentHash":format!("{:x}",Sha256::digest(&bytes))}),
                );
            }
            Operation::List => {
                return scan::list(&self.path, &self.workspace, run).map_err(|error| match error {
                    HostError("file_unavailable") => HostError(self.read_path_unavailable()),
                    other => other,
                });
            }
            Operation::Search => return scan::search(&self.path, &self.workspace, &self.args, run),
            Operation::Read => {
                let (text, hash) = read_handle(&mut run.open_read(&self.path)?)?;
                let slice = slice_lines(&text, &self.args)?;
                run.check()?;
                let mut output = json!({"path":scan::display(&self.workspace,&self.path),"content":slice["content"],"bytes":text.len(),"contentHash":hash});
                if slice["ranged"] == true {
                    output["start_line"] = slice["startLine"].clone();
                    output["end_line"] = slice["endLine"].clone();
                    output["total_lines"] = slice["totalLines"].clone();
                }
                self.remember(hash, false)?;
                return Ok(output);
            }
            Operation::Write | Operation::Edit => {}
        }
        self.write(run, materialization)
    }
}
impl PreparedEffect for FileEffect {
    fn bind_folder(&mut self, folder: SelectedFolder, path: String) -> Result<(), HostError> {
        if self.operation.write() || self.folder.is_some() {
            return Err(HostError("folder_reference_read_only"));
        }
        self.args["path"] = path.into();
        self.folder = Some(folder);
        Ok(())
    }
    fn read_path_unavailable(&self) -> &'static str {
        if self.operation == Operation::List {
            "directory_unavailable"
        } else {
            "file_unavailable"
        }
    }
    fn requires_once_approval(&self) -> bool {
        self.file_review.is_some()
    }
    fn write_scope_facts(&self) -> Option<Value> {
        if let Some(review) = &self.file_review {
            return Some(json!({"path":self.path,"kind":"external_write","fileReview":review}));
        }
        self.write_scope
            .as_ref()
            .map(|scope| scope.facts("provider_path_checks"))
    }

    fn read_scope(&self) -> Result<Option<&Path>, HostError> {
        Ok((!self.operation.write()).then_some(self.path.as_path()))
    }

    fn confined_read_scope(&self) -> Result<Option<&Path>, HostError> {
        Ok((!self.operation.write()).then_some(self.path.as_path()))
    }

    fn output_kind(&self) -> ToolOutputKind {
        if self.operation == Operation::Read {
            ToolOutputKind::FileRead
        } else {
            ToolOutputKind::Structured
        }
    }

    fn admission(&mut self, mut port: EffectAdmission) {
        // Even an unrestricted Bot must walk the selection with descriptor-
        // relative, no-follow reads and the confined directory scanner.
        port.confined_reads |= self.folder.is_some();
        self.port = Some(port);
    }
    fn args(&self) -> &Value {
        &self.args
    }
    fn permission(&self) -> ProviderPermission {
        if self.operation.write() {
            ProviderPermission::FileWrite
        } else {
            ProviderPermission::Read
        }
    }
    fn scopes(&self) -> Result<Vec<ExecutionResourceScope>, HostError> {
        if self.operation.write() {
            self.target
                .as_ref()
                .ok_or(HostError("file_parent_unavailable"))?
                .scopes(&self.path)
        } else {
            Ok(vec![])
        }
    }
    fn start(
        mut self: Box<Self>,
        call: ProviderCall,
        cancel: CancellationToken,
    ) -> Result<EffectFuture, HostError> {
        let port = self
            .port
            .take()
            .ok_or(HostError("execution_admission_closed"))?;
        let run = RunGuard {
            cancel,
            port,
            runtime: tokio::runtime::Handle::current(),
        };
        let write = self.operation.write();
        let is_read = self.operation == Operation::Read;
        Ok(Box::pin(async move {
            let task = tokio::task::spawn_blocking(move || {
                let mut materialization = None;
                let result = self
                    .perform(&run, &mut materialization, call.tool_call_id())
                    .and_then(|mut v| {
                        if let Some(folder) = &self.folder {
                            folder.validate()?;
                        }
                        run.port.scan.annotate(&mut v);
                        if !is_read {
                            scan::bounded(&v)?;
                        }
                        Ok(v)
                    });
                match result {
                    Ok(output) => EffectOutcome {
                        status: "success",
                        output,
                        error: None,
                        artifacts: vec![],
                        ended: true,
                        materialization,
                        input_diagnostic: None,
                        not_dispatched: false,
                    },
                    Err(e) => {
                        let mut out = EffectOutcome::failed(e.0);
                        if e.0 == "CANCELLED" {
                            out.status = "cancelled";
                        }
                        out
                    }
                }
            });
            // Await the actual worker even on cancellation; dropping its JoinHandle does
            // not prove a blocking OS operation ended.
            task.await.unwrap_or_else(|_| {
                EffectOutcome::failed(if write {
                    "execution_outcome_unknown"
                } else {
                    "file_task_failed"
                })
            })
        }))
    }
}

pub(crate) fn matter_read_alias(input: &str) -> bool {
    matter_alias(input)
}

fn matter_alias(input: &str) -> bool {
    let input = input.trim().trim_start_matches("./");
    matches!(
        input,
        "spec.md" | "report.md" | "diff.json" | "run-brief.md" | "thread.jsonl"
    ) || input.starts_with("runs/")
        || input.starts_with("spec/")
        || input.starts_with("context/")
}

fn other_matter(matter: &Path, path: &Path) -> bool {
    matter.parent().is_some_and(|parent| {
        parent.file_name() == Some(std::ffi::OsStr::new("matters"))
            && path.starts_with(parent)
            && !path.starts_with(matter)
    })
}

fn other_matter_lexical(matter: &Path, raw: &Path) -> bool {
    let Some(matter_id) = matter.file_name() else {
        return false;
    };
    let components: Vec<_> = raw.components().collect();
    components.windows(2).any(|window| {
        matches!(
            (window[0], window[1]),
            (
                std::path::Component::Normal(dir),
                std::path::Component::Normal(id)
            ) if dir == "matters" && id != matter_id
        )
    })
}

/// True when `raw` is the Matter root or a path beneath it. Ancestor symlinks
/// such as macOS `/var` → `/private/var` do not count: only an ancestor that
/// canonicalizes to `root` itself, or to a directory inside it, does.
fn path_within(root: &Path, raw: &Path) -> bool {
    if raw.starts_with(root) {
        return true;
    }
    let mut cursor = raw.to_path_buf();
    while cursor.pop() {
        if cursor.as_os_str().is_empty() {
            break;
        }
        if cursor == root {
            return true;
        }
        if let Ok(canon) = std::fs::canonicalize(&cursor)
            && (canon == root || canon.starts_with(root))
        {
            return true;
        }
    }
    false
}

/// Symlinks at or below `root` are escapes. Call this only for a path already
/// known to sit inside `root`; ancestors above `root` are not inspected.
fn symlink_inside(root: &Path, raw: &Path) -> bool {
    let mut cursor = raw.to_path_buf();
    loop {
        if std::fs::symlink_metadata(&cursor).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return true;
        }
        if cursor == root
            || std::fs::canonicalize(&cursor).ok().as_deref() == Some(root)
            || !cursor.pop()
        {
            return false;
        }
    }
}

fn existing_real(root: &Path, path: &Path) -> Result<Option<PathBuf>, HostError> {
    if std::fs::symlink_metadata(path).is_err() {
        return Ok(None);
    }
    if symlink_inside(root, path) {
        return Err(HostError("file_unavailable"));
    }
    let canon = std::fs::canonicalize(path).map_err(|_| HostError("file_unavailable"))?;
    if canon.starts_with(root) {
        Ok(Some(canon))
    } else {
        Err(HostError("file_unavailable"))
    }
}

fn existing_matter_relative(matter: &Path, raw: &Path) -> Result<Option<PathBuf>, HostError> {
    if raw.is_absolute()
        || has_parent_dir_segment(raw)
        || raw.components().any(|component| {
            matches!(
                component,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        })
    {
        return Err(HostError("file_unavailable"));
    }
    let mut cursor = matter.to_path_buf();
    for component in raw.components() {
        let std::path::Component::Normal(name) = component else {
            return Err(HostError("file_unavailable"));
        };
        cursor.push(name);
        if std::fs::symlink_metadata(&cursor).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err(HostError("file_unavailable"));
        }
    }
    if !cursor.exists() {
        return Ok(None);
    }
    if symlink_inside(matter, &cursor) {
        return Err(HostError("file_unavailable"));
    }
    let canon = std::fs::canonicalize(&cursor).map_err(|_| HostError("file_unavailable"))?;
    if canon.starts_with(matter) {
        Ok(Some(canon))
    } else {
        Err(HostError("file_unavailable"))
    }
}

fn resolve_matter_read(
    workspace: &Path,
    input: &str,
    matter: Option<&Path>,
) -> Result<PathBuf, HostError> {
    let input = input.trim();
    if input.is_empty() || input.len() > 16384 || input.contains('\0') {
        return Err(HostError("invalid_path"));
    }
    let raw = Path::new(input);
    if let Some(matter) = matter {
        if raw.is_absolute() {
            let within = path_within(matter, raw);
            // A symlink inside this Matter, including one whose target leaves it,
            // is an escape. Do not walk ancestors of a worktree path: on macOS
            // `/tmp` and `/var` are symlinks and would reject every temp file.
            if within && symlink_inside(matter, raw) {
                return Err(HostError("file_unavailable"));
            }
            if let Ok(canon) = std::fs::canonicalize(raw) {
                if other_matter(matter, &canon) || (within && !canon.starts_with(matter)) {
                    return Err(HostError("file_unavailable"));
                }
                if canon.starts_with(matter) {
                    return Ok(canon);
                }
            } else if within || other_matter_lexical(matter, raw) {
                return Err(HostError("file_unavailable"));
            }
        } else if matter_alias(input) {
            let local = existing_real(workspace, &workspace.join(raw))?;
            if input.trim_start_matches("./") != "spec.md"
                && let Some(path) = local
            {
                return Ok(path);
            }
            if let Some(path) = mounted_read(matter, raw, "local.file.read") {
                return Ok(path);
            }
            return Err(HostError("file_unavailable"));
        }
    }
    let resolved = resolve(workspace, input)?;
    if let Some(matter) = matter
        && other_matter(matter, &resolved)
    {
        return Err(HostError("file_unavailable"));
    }
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn managed_matter_images_are_scoped_to_the_bound_root_and_image_reader() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().canonicalize().unwrap();
        let root = home.join("bound");
        std::fs::create_dir(&root).unwrap();
        let image = root.join("shot.png");
        let other = home.join("other.png");
        let spec = root.join("spec.md");
        for path in [&image, &other, &spec] {
            std::fs::write(path, []).unwrap();
        }
        let read_image = |path: &Path| mounted_read(&root, path, "local.image.read");
        assert_eq!(read_image(&image).as_ref(), Some(&image));
        assert!(mounted_read(&root, &image, "local.file.read").is_none());
        assert!(read_image(&spec).is_none());
        assert!(read_image(&other).is_none());
        // Rust 1.100+ on Windows collapses `..` during `Path::join` on `\\?\` verbatim
        // paths before `mounted_read` sees them. Construct raw paths that preserve `..`
        // segments directly across relative, forward-slash, backslash, and plain forms.
        assert!(read_image(Path::new("../bound/shot.png")).is_none());
        let slash_traversal = PathBuf::from(format!("{}/../bound/shot.png", root.display()));
        let backslash_traversal = PathBuf::from(format!(r"{}\..\bound\shot.png", root.display()));
        assert!(read_image(&slash_traversal).is_none());
        assert!(read_image(&backslash_traversal).is_none());
        if let Some(stripped) = root.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
            let plain_slash = PathBuf::from(format!("{stripped}/../bound/shot.png"));
            let plain_backslash = PathBuf::from(format!(r"{stripped}\..\bound\shot.png"));
            assert!(read_image(&plain_slash).is_none());
            assert!(read_image(&plain_backslash).is_none());
        }
        #[cfg(unix)]
        {
            let link = root.join("link.png");
            std::os::unix::fs::symlink(&image, &link).unwrap();
            assert!(read_image(&link).is_none());
        }
    }

    #[test]
    fn verbatim_parent_dir_segments_are_rejected_cross_platform() {
        assert!(has_parent_dir_segment(Path::new(
            r"\\?\C:\Users\runner\bound/../bound/shot.png"
        )));
        assert!(has_parent_dir_segment(Path::new(
            r"\\?\C:\Users\runner\bound\../bound/shot.png"
        )));
        assert!(has_parent_dir_segment(Path::new(
            r"\\?\C:\Users\runner\bound\..\bound\shot.png"
        )));
        assert!(has_parent_dir_segment(Path::new("../bound/shot.png")));
        assert!(!has_parent_dir_segment(Path::new(
            r"\\?\C:\Users\runner\bound\shot..png"
        )));
        assert!(!has_parent_dir_segment(Path::new(
            r"\\?\C:\Users\runner\bound\shot.png"
        )));
    }

    #[test]
    fn native_file_limits_match_the_registered_contract() {
        let data: Value = serde_json::from_str(include_str!(
            "../../../../packages/protocol/contracts/native-cli/file-operations.json"
        ))
        .unwrap();
        assert_eq!(data["nativeRuntime"]["version"], 2);
        assert_eq!(
            data["nativeRuntime"]["limits"],
            json!({"readBytes":READ_BYTES,"writeBytes":WRITE_BYTES,"snapshotEntries":SNAPSHOT_ENTRIES,"collectionItems":scan::ITEMS,"collectionPathBytes":scan::PATH_BYTES,"searchFileBytes":scan::SEARCH_BYTES,"resultBytes":scan::RESULT_BYTES})
        );
    }
    #[tokio::test]
    async fn revocation_after_create_preserves_the_empty_file_as_unknown() {
        let home = tempfile::tempdir().unwrap();
        let target = std::fs::canonicalize(home.path())
            .unwrap()
            .join("created.txt");
        let effect = FileEffect {
            folder: None,
            file_review: None,
            args: json!({"path":"created.txt","content":"never written"}),
            path: target.clone(),
            workspace: home.path().into(),
            images: None,
            operation: Operation::Write,
            snapshots: Default::default(),
            target: Some(target::Target::inspect(&target).unwrap()),
            write_scope: None,
            port: None,
            #[cfg(feature = "test-fixtures")]
            test_root: home.path().into(),
        };
        let cancel = CancellationToken::new();
        let (port, mut receive) = EffectAdmission::channel(&cancel);
        let watched = target.clone();
        let runtime = tokio::runtime::Handle::current();
        let operation = tokio::task::spawn_blocking(move || {
            let run = RunGuard {
                cancel,
                port,
                runtime,
            };
            effect.perform(&run, &mut None, "test")
        });
        let authority = async move {
            while let Some(request) = receive.recv().await {
                match request {
                    crate::effect_admission::AdmissionRequest::Check(reply) => {
                        let _ = reply.send(if watched.exists() {
                            Err(HostError("permission_policy_changed"))
                        } else {
                            Ok(())
                        });
                    }
                    _ => panic!("unexpected file control request"),
                }
            }
        };
        let (result, ()) = tokio::join!(operation, authority);
        assert_eq!(result.unwrap().unwrap_err().0, "execution_outcome_unknown");
        assert!(target.exists());
        assert_eq!(std::fs::read(target).unwrap(), Vec::<u8>::new());
    }
    #[tokio::test]
    async fn oversized_v2_read_never_creates_a_write_snapshot() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("oversized.txt");
        std::fs::write(&path, vec![b'x'; READ_BYTES + 1]).unwrap();
        let snapshots: Snapshots = Default::default();
        let observed = snapshots.clone();
        let effect = FileEffect {
            folder: None,
            file_review: None,
            args: json!({"path":"oversized.txt"}),
            path,
            workspace: home.path().into(),
            images: None,
            operation: Operation::Read,
            snapshots,
            target: None,
            write_scope: None,
            port: None,
            #[cfg(feature = "test-fixtures")]
            test_root: home.path().into(),
        };
        let cancel = CancellationToken::new();
        let (port, mut receive) = EffectAdmission::channel(&cancel);
        let runtime = tokio::runtime::Handle::current();
        let task = tokio::task::spawn_blocking(move || {
            effect.perform(
                &RunGuard {
                    cancel,
                    port,
                    runtime,
                },
                &mut None,
                "test",
            )
        });
        let authority = async move {
            while let Some(request) = receive.recv().await {
                match request {
                    crate::effect_admission::AdmissionRequest::Check(reply) => {
                        let _ = reply.send(Ok(()));
                    }
                    _ => panic!("unexpected read control"),
                }
            }
        };
        let (result, ()) = tokio::join!(task, authority);
        assert_eq!(result.unwrap().unwrap_err().0, "file_too_large");
        assert!(observed.lock().unwrap().is_empty());
    }
    #[test]
    fn actual_node_locale_order_and_case_mapping_match() {
        let data: Value = serde_json::from_str(include_str!(
            "../../../../packages/protocol/contracts/native-cli/file-operations.json"
        ))
        .unwrap();
        for c in data["locales"].as_array().unwrap() {
            let raw = ["LC_ALL", "LC_MESSAGES", "LANG"]
                .iter()
                .find_map(|key| c["env"][*key].as_str())
                .unwrap_or("");
            let locale = locale::FileLocale::new(raw).unwrap();
            let mut names = vec!["Z", "a", "A", "ä", "Å", "é", "中", "🙂"];
            names.sort_by(|a, b| locale.compare(a, b));
            assert_eq!(json!(names), c["expected"]["sort"], "{raw}");
            assert_eq!(locale.lower("IİΣΟΣ"), c["expected"]["lower"], "{raw}");
        }
    }
    #[test]
    fn actual_file_range_numbering_and_empty_paths_match() {
        let f: Value = serde_json::from_str(include_str!(
            "../../../../packages/protocol/contracts/native-cli/native-context-wire.json"
        ))
        .unwrap();
        for c in f["rangeCases"].as_array().unwrap() {
            let result = slice_lines(c["content"].as_str().unwrap(), &c["input"]);
            if let Some(e) = c["error"].as_str() {
                assert_eq!(result.unwrap_err().0, e)
            } else {
                assert_eq!(result.unwrap(), c["expected"])
            }
        }
    }
}
