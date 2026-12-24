//! Pillar 1 (ADR 165 Wave 3A): Local FileAccess, FS (`notify`), Document Preview,
//! ResourceWindow Read, Git, and Project-Git RPC domain (21 channels).

pub(crate) mod git;
pub(crate) mod preview;
pub(crate) mod watch;

use crate::{protocol::RpcError, server::ServerContext};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs,
    io::Write,
    path::{Component, Path, PathBuf},
    process::Command,
    sync::Arc,
};

pub(crate) const DEFAULT_MAX_TEXT_FILE_BYTES: usize = 2 * 1024 * 1024;
pub(crate) const DEFAULT_MAX_IMAGE_FILE_BYTES: usize = 32 * 1024 * 1024;
const BOUNDED_DIR_LIMIT: usize = 1000;

pub(crate) const PACKAGED_DOCUMENT_EXTENSIONS: &[&str] = &[
    ".pdf", ".docx", ".pptx", ".xlsx", ".doc", ".ppt", ".xls", ".odt", ".ods",
];

const SKIP_FILE_TREE_DIR_NAMES: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    ".peer-agent",
    ".next",
    ".turbo",
    ".cache",
    "node_modules",
    "dist",
    "build",
    "out",
    "coverage",
    "target",
    "vendor",
    "__pycache__",
];

#[derive(Default)]
pub(crate) struct FsRpcState {
    pub(crate) watchers: watch::DirWatchManager,
    pub(crate) previews: preview::DocumentPreviewStore,
    pub(crate) git_locks: git::GitMutationLocks,
}

impl FsRpcState {
    pub(crate) fn new() -> Self {
        Self {
            watchers: watch::DirWatchManager::new(),
            previews: preview::DocumentPreviewStore::new(),
            git_locks: git::GitMutationLocks::default(),
        }
    }

    pub(crate) fn remove_client(&self, client_id: u64) {
        self.watchers.remove_client(client_id);
        self.previews.remove_client(client_id);
    }

    pub(crate) fn shutdown(&self) {
        self.watchers.shutdown();
        self.previews.shutdown();
    }
}

pub(crate) fn sha256_prefixed(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("sha256:{:x}", hasher.finalize())
}

pub(crate) fn path_to_slash_string(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

pub(crate) fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !matches!(
                    out.components().next_back(),
                    None | Some(Component::RootDir | Component::Prefix(_) | Component::ParentDir)
                ) {
                    out.pop();
                } else if !out.is_absolute() {
                    out.push("..");
                }
            }
            Component::Normal(s) => out.push(s),
        }
    }
    out
}

pub(crate) fn inside_path(root: &Path, target: &Path) -> bool {
    let norm_root = normalize_lexical(root);
    let norm_target = normalize_lexical(target);
    norm_target.strip_prefix(&norm_root).is_ok()
}

pub(crate) fn is_skipped_dir_name(name: &str) -> bool {
    !name.is_empty() && SKIP_FILE_TREE_DIR_NAMES.contains(&name)
}

fn is_skipped_tree_path(path: &Path) -> bool {
    path.to_string_lossy()
        .split(['/', '\\'])
        .any(is_skipped_dir_name)
}

pub(crate) fn is_binary_buffer(bytes: &[u8]) -> bool {
    let len = bytes.len().min(8192);
    bytes[..len].contains(&0)
}

pub(crate) fn image_mime_from_path(path: &Path) -> Option<&'static str> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)?;
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "bmp" => Some("image/bmp"),
        "svg" => Some("image/svg+xml"),
        _ => None,
    }
}

pub(crate) fn clean_git_command(cwd: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(git::git_cwd_path(cwd));
    for (k, _) in std::env::vars() {
        if k.to_ascii_uppercase().starts_with("GIT_") {
            cmd.env_remove(&k);
        }
    }
    cmd.env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C")
        .env("LANG", "C");
    cmd
}

pub(crate) fn sender_key_from_params(params: &Value) -> String {
    match params.get("senderId") {
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => "default".to_owned(),
    }
}

fn sanitize_relative_path(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    if s.is_empty() || s.contains('\0') {
        return None;
    }
    let cleaned = s.trim_start_matches(['/', '\\']);
    let mut parts = Vec::new();
    let mut leading_dots = true;
    for part in cleaned.split(['/', '\\']) {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            if leading_dots {
                continue;
            }
            return None;
        }
        leading_dots = false;
        parts.push(part);
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

/// Build the list of authorized canonical root directories for direct path operations.
/// Returns `(canonical_roots, lexical_roots)` where:
/// - If `explicit_workspace_root` is provided: the target MUST lie inside that canonical root
///   (macOS `/var` -> `/private/var` handled via `canonicalize`).
/// - Otherwise: uses all registered workspace roots + managed worktrees from `data_home`.
fn authorized_roots_for_direct(
    ctx: &ServerContext,
    explicit_workspace_root: Option<&Path>,
    include_workspace_root: bool,
) -> Result<Vec<(PathBuf, PathBuf)>, (&'static str, &'static str)> {
    let mut roots: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut seen_canon: HashSet<PathBuf> = HashSet::new();

    if include_workspace_root && let Some(ws_root) = explicit_workspace_root {
        if !ws_root.is_absolute() || ws_root.to_string_lossy().contains('\0') {
            return Err(("invalid_path", "invalid_workspace_root"));
        }
        if preview::is_protected_path(ws_root, &ctx.config.data_home, None) {
            return Err(("sensitive_path", "sensitive_path"));
        }
        let canon = fs::canonicalize(ws_root).map_err(|_| ("not_found", "workspace_not_found"))?;
        if !canon.is_dir() {
            return Err(("not_dir", "workspace_not_dir"));
        }
        if preview::is_protected_path(&canon, &ctx.config.data_home, None) {
            return Err(("sensitive_path", "sensitive_path"));
        }
        seen_canon.insert(canon.clone());
        roots.push((normalize_lexical(ws_root), canon));
        return Ok(roots);
    }

    for reg in preview::collect_registered_workspace_roots(ctx) {
        if let Ok(canon) = fs::canonicalize(&reg)
            && canon.is_dir()
            && !preview::is_protected_path(&canon, &ctx.config.data_home, None)
            && seen_canon.insert(canon.clone())
        {
            roots.push((normalize_lexical(&reg), canon));
        }
    }

    if let Some(ws_root) = explicit_workspace_root
        && ws_root.is_absolute()
        && let Ok(canon) = fs::canonicalize(ws_root)
        && canon.is_dir()
        && !preview::is_protected_path(&canon, &ctx.config.data_home, None)
        && seen_canon.insert(canon.clone())
    {
        roots.push((normalize_lexical(ws_root), canon));
    }

    // Also allow managed bot project dirs under `<data_home>/projects/managed`
    let managed = ctx.config.data_home.join("projects").join("managed");
    if let Ok(canon) = fs::canonicalize(&managed)
        && canon.is_dir()
        && seen_canon.insert(canon.clone())
    {
        roots.push((normalize_lexical(&managed), canon));
    }

    Ok(roots)
}

fn canonicalize_if_under_roots(
    candidate: &Path,
    roots: &[(PathBuf, PathBuf)],
    data_home: &Path,
) -> Result<PathBuf, (&'static str, &'static str)> {
    let norm = normalize_lexical(candidate);
    if preview::is_protected_path(candidate, data_home, None)
        || preview::is_protected_path(&norm, data_home, None)
    {
        return Err(("sensitive_path", "sensitive_path"));
    }

    // Check if candidate exists via symlink_metadata first so dangling symlinks are caught.
    let sym = fs::symlink_metadata(&norm);
    if sym.is_err() {
        // Not found — still verify lexical containment so `../escape` returns `scope_denied`.
        let lexically_inside = roots
            .iter()
            .any(|(lex, canon)| inside_path(lex, &norm) || inside_path(canon, &norm));
        if !lexically_inside {
            return Err(("scope_denied", "path_traversal"));
        }
        return Err(("not_found", "file_not_found"));
    }

    let canon = fs::canonicalize(&norm).map_err(|e| match e.kind() {
        std::io::ErrorKind::PermissionDenied => ("permission_denied", "permission_denied"),
        std::io::ErrorKind::NotFound => ("scope_denied", "symlink_escape"),
        _ => ("invalid_path", "invalid_path"),
    })?;
    if preview::is_protected_path(&canon, data_home, None) {
        return Err(("sensitive_path", "sensitive_path"));
    }
    let inside_any = roots
        .iter()
        .any(|(_, canon_root)| inside_path(canon_root, &canon));
    if !inside_any {
        let was_symlink = sym.is_ok_and(|m| m.file_type().is_symlink())
            || roots
                .iter()
                .any(|(lex, canon_r)| inside_path(lex, &norm) || inside_path(canon_r, &norm));
        return Err((
            "scope_denied",
            if was_symlink {
                "symlink_escape"
            } else {
                "scope_denied"
            },
        ));
    }
    Ok(canon)
}

pub(crate) struct RecoveredPath {
    pub(crate) target: PathBuf,
    pub(crate) resolved_from: Option<PathBuf>,
}

pub(crate) fn recover_existing_path(
    ctx: &ServerContext,
    abs_path: &Path,
    rel_path: Option<&str>,
    workspace_root: Option<&Path>,
    include_workspace_root: bool,
) -> Result<RecoveredPath, (&'static str, &'static str)> {
    if abs_path.to_string_lossy().contains('\0') {
        return Err(("invalid_path", "invalid_path"));
    }
    let roots = authorized_roots_for_direct(ctx, workspace_root, include_workspace_root)?;
    if roots.is_empty() {
        return Err(("scope_denied", "no_authorized_root"));
    }

    match canonicalize_if_under_roots(abs_path, &roots, &ctx.config.data_home) {
        Ok(target) => Ok(RecoveredPath {
            target,
            resolved_from: None,
        }),
        Err(("not_found", _)) => {
            // Try relPath fallback within authorized roots.
            if let Some(clean_rel) = sanitize_relative_path(rel_path) {
                for (lex_root, canon_root) in &roots {
                    let candidate = normalize_lexical(&canon_root.join(&clean_rel));
                    if !inside_path(canon_root, &candidate) {
                        continue;
                    }
                    if let Ok(target) = canonicalize_if_under_roots(
                        &candidate,
                        &[(lex_root.clone(), canon_root.clone())],
                        &ctx.config.data_home,
                    ) {
                        return Ok(RecoveredPath {
                            target,
                            resolved_from: Some(lex_root.clone()),
                        });
                    }
                }
            }
            Err(("not_found", "file_not_found"))
        }
        Err(other) => Err(other),
    }
}

fn resolve_create_target(
    ctx: &ServerContext,
    abs_path_str: &str,
    rel_path: Option<&str>,
    workspace_root: Option<&Path>,
) -> Result<RecoveredPath, (&'static str, &'static str)> {
    if abs_path_str.is_empty() || abs_path_str.contains('\0') {
        return Err(("invalid_path", "invalid_path"));
    }
    let raw = Path::new(abs_path_str);
    if !raw.is_absolute() {
        return Err(("invalid_path", "not_absolute"));
    }
    let roots = authorized_roots_for_direct(ctx, workspace_root, true)?;
    if roots.is_empty() {
        return Err(("scope_denied", "no_authorized_root"));
    }

    let validate_new_target = |candidate: &Path,
                               resolved_from: Option<PathBuf>|
     -> Result<RecoveredPath, (&'static str, &'static str)> {
        let norm = normalize_lexical(candidate);
        let lexically_inside = roots
            .iter()
            .any(|(lex, canon)| inside_path(lex, &norm) || inside_path(canon, &norm));
        if !lexically_inside {
            return Err(("scope_denied", "path_traversal"));
        }
        if preview::is_protected_path(candidate, &ctx.config.data_home, None)
            || preview::is_protected_path(&norm, &ctx.config.data_home, None)
        {
            return Err(("sensitive_path", "sensitive_path"));
        }
        let Some(file_name) = norm.file_name() else {
            return Err(("invalid_path", "invalid_path"));
        };
        let Some(parent) = norm.parent() else {
            return Err(("invalid_path", "invalid_path"));
        };
        if !parent.exists() {
            return Err(("not_found", "parent_not_found"));
        }
        let canon_parent =
            fs::canonicalize(parent).map_err(|_| ("not_found", "parent_stat_failed"))?;
        if !canon_parent.is_dir() {
            return Err(("not_dir", "parent_not_dir"));
        }
        if !roots.iter().any(|(_, cr)| inside_path(cr, &canon_parent)) {
            return Err(("scope_denied", "symlink_escape"));
        }
        let final_target = canon_parent.join(file_name);
        if preview::is_protected_path(&final_target, &ctx.config.data_home, None) {
            return Err(("sensitive_path", "sensitive_path"));
        }
        // Check existence with symlink_metadata (catches regular files, dirs, AND dangling symlinks).
        if fs::symlink_metadata(&final_target).is_ok() {
            return Err(("already_exists", "path_already_exists"));
        }
        Ok(RecoveredPath {
            target: final_target,
            resolved_from,
        })
    };

    match validate_new_target(raw, None) {
        Ok(res) => Ok(res),
        Err(("not_found", "parent_not_found")) => {
            if let Some(clean_rel) = sanitize_relative_path(rel_path) {
                for (lex_root, canon_root) in &roots {
                    let candidate = normalize_lexical(&canon_root.join(&clean_rel));
                    if !inside_path(canon_root, &candidate) {
                        continue;
                    }
                    if let Ok(res) = validate_new_target(&candidate, Some(lex_root.clone())) {
                        return Ok(res);
                    }
                }
            }
            Err(("not_found", "parent_not_found"))
        }
        Err(err) => Err(err),
    }
}

// ---------------------------------------------------------------------------
// Public RPC Dispatch Entry
// ---------------------------------------------------------------------------

pub(crate) fn handles(method: &str) -> bool {
    matches!(
        method,
        peer_contract::registry::FILE_REQUEST_PREVIEW
            | "file.revoke_preview"
            | "file.resolve_document"
            | peer_contract::registry::FILE_READ
            | "file.read_image_data_url"
            | "file.write"
            | "resource_window.read"
            | "fs.exists"
            | "fs.mkdir"
            | peer_contract::registry::FS_READ_DIR
            | "fs.watch_dirs"
            | peer_contract::registry::GIT_DIFF
            | peer_contract::registry::GIT_DIFF_RANGE
            | "git.list_branches"
            | "git.create_branch"
            | peer_contract::registry::PROJECT_GIT_STATUS
            | peer_contract::registry::PROJECT_GIT_OVERVIEW
            | peer_contract::registry::PROJECT_GIT_BRANCHES
            | "project.git.switch_branch"
            | "project.git.create_branch"
            | peer_contract::registry::PROJECT_GIT_SET_DEFAULT_BASE
    )
}

pub(crate) async fn handle(
    ctx: &Arc<ServerContext>,
    method: &str,
    params: Value,
) -> Result<Value, RpcError> {
    if method == "fs.watch_dirs" {
        return Ok(handle_fs_watch_dirs(ctx, &params));
    }
    if method == "file.revoke_preview" {
        let sender_key = sender_key_from_params(&params);
        ctx.fs_service()
            .previews
            .revoke_sender(ctx.client_id(), &sender_key);
        return Ok(json!({ "ok": true }));
    }

    let ctx_clone = Arc::clone(ctx);
    let method_owned = method.to_owned();
    tokio::task::spawn_blocking(move || match method_owned.as_str() {
        peer_contract::registry::FILE_REQUEST_PREVIEW => {
            let sender_key = sender_key_from_params(&params);
            ctx_clone
                .fs_service()
                .previews
                .request(&ctx_clone, &sender_key, &params)
        }
        "file.resolve_document" => handle_file_resolve_document(&ctx_clone, &params),
        peer_contract::registry::FILE_READ => handle_file_read(&ctx_clone, &params),
        "file.read_image_data_url" => handle_file_read_image_data_url(&ctx_clone, &params),
        "file.write" => handle_file_write(&ctx_clone, &params),
        "resource_window.read" => handle_resource_window_read(&ctx_clone, &params),
        "fs.exists" => handle_fs_exists(&ctx_clone, &params),
        "fs.mkdir" => handle_fs_mkdir(&ctx_clone, &params),
        peer_contract::registry::FS_READ_DIR => handle_fs_read_dir(&ctx_clone, &params),
        peer_contract::registry::GIT_DIFF => git::handle_git_diff(&ctx_clone, &params),
        peer_contract::registry::GIT_DIFF_RANGE => git::handle_git_diff_range(&ctx_clone, &params),
        "git.list_branches" => git::handle_git_list_branches(&params),
        "git.create_branch" => git::handle_git_create_branch(&params),
        peer_contract::registry::PROJECT_GIT_STATUS => {
            git::handle_project_git_status(&ctx_clone, &params)
        }
        peer_contract::registry::PROJECT_GIT_OVERVIEW => {
            git::handle_project_git_overview(&ctx_clone, &params)
        }
        peer_contract::registry::PROJECT_GIT_BRANCHES => {
            git::handle_project_git_branches(&ctx_clone, &params)
        }
        "project.git.switch_branch" => git::handle_project_git_mutate(&ctx_clone, &params, false),
        "project.git.create_branch" => git::handle_project_git_mutate(&ctx_clone, &params, true),
        peer_contract::registry::PROJECT_GIT_SET_DEFAULT_BASE => {
            git::handle_project_git_set_default_base(&ctx_clone, &params)
        }
        _ => json!({ "ok": false, "status": "error", "error": "method_not_found" }),
    })
    .await
    .map_err(|_| RpcError::internal_error("fs_rpc worker failed"))
}

// ---------------------------------------------------------------------------
// Individual Handlers
// ---------------------------------------------------------------------------

fn handle_file_resolve_document(ctx: &ServerContext, params: &Value) -> Value {
    let reference = params.get("reference").unwrap_or(params);
    match preview::workspace_link::resolve(ctx, reference) {
        Ok(doc) => json!({
            "ok": true,
            "target": doc.target.to_string_lossy().to_string(),
            "root": doc.root.to_string_lossy().to_string(),
        }),
        Err(err) => err.to_json(),
    }
}

fn handle_fs_exists(ctx: &ServerContext, params: &Value) -> Value {
    let Some(abs_str) = params
        .get("absPath")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return json!({ "exists": false });
    };
    let abs_path = Path::new(abs_str);
    if !abs_path.is_absolute() {
        return json!({ "exists": false });
    }
    let rel_path = params.get("relPath").and_then(Value::as_str);
    let workspace_root = params
        .get("workspaceRoot")
        .and_then(Value::as_str)
        .map(Path::new);
    let Ok(recovered) = recover_existing_path(ctx, abs_path, rel_path, workspace_root, true) else {
        return json!({ "exists": false });
    };
    let Ok(meta) = fs::metadata(&recovered.target) else {
        return json!({ "exists": false });
    };
    let mut out = json!({
        "exists": true,
        "isDir": meta.is_dir(),
    });
    if let Some(rf) = recovered.resolved_from {
        out["resolvedFrom"] = json!(rf.to_string_lossy().to_string());
    }
    out
}

fn read_dir_entries(target: &Path, bounded: bool) -> Result<(Vec<Value>, bool), std::io::Error> {
    let rd = fs::read_dir(target)?;
    let mut items: Vec<(String, bool, String)> = Vec::new();
    let mut truncated = false;
    for entry_res in rd {
        let Ok(entry) = entry_res else { continue };
        let name = entry.file_name().to_string_lossy().to_string();
        if is_skipped_dir_name(&name) {
            continue;
        }
        if bounded && items.len() >= BOUNDED_DIR_LIMIT {
            truncated = true;
            break;
        }
        let is_dir = entry
            .file_type()
            .map(|ft| {
                if ft.is_symlink() {
                    fs::metadata(entry.path()).is_ok_and(|m| m.is_dir())
                } else {
                    ft.is_dir()
                }
            })
            .unwrap_or(false);
        let abs = target.join(&name).to_string_lossy().to_string();
        items.push((name, is_dir, abs));
    }
    items.sort_by(|a, b| match (a.1, b.1) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => {
            a.0.to_ascii_lowercase()
                .cmp(&b.0.to_ascii_lowercase())
                .then_with(|| a.0.cmp(&b.0))
        }
    });
    let entries = items
        .into_iter()
        .map(|(name, is_dir, abs_path)| {
            json!({
                "name": name,
                "isDir": is_dir,
                "absPath": abs_path,
            })
        })
        .collect();
    Ok((entries, truncated))
}

fn handle_fs_read_dir(ctx: &ServerContext, params: &Value) -> Value {
    if let Some(doc_ref) = params.get("documentReference").filter(|v| !v.is_null()) {
        let mut ref_dir = doc_ref.clone();
        if let Some(obj) = ref_dir.as_object_mut() {
            obj.insert("kind".into(), json!("directory"));
        }
        let resolved = match preview::resolve_bot_document_reference(ctx, &ref_dir) {
            Ok(r) => r,
            Err(err) => {
                let mut out = err.to_json();
                out["entries"] = json!([]);
                return out;
            }
        };
        return match read_dir_entries(&resolved.target, true) {
            Ok((entries, truncated)) => json!({
                "ok": true,
                "status": "ok",
                "entries": entries,
                "truncated": truncated,
                "resolvedFrom": resolved.root.to_string_lossy().to_string(),
                "resolvedPath": resolved.target.to_string_lossy().to_string(),
            }),
            Err(e) => {
                let status = match e.kind() {
                    std::io::ErrorKind::PermissionDenied => "permission_denied",
                    std::io::ErrorKind::NotFound => "not_found",
                    std::io::ErrorKind::NotADirectory => "not_dir",
                    _ => "error",
                };
                json!({
                    "ok": false,
                    "status": status,
                    "entries": [],
                    "error": "read_dir_failed",
                })
            }
        };
    }

    let Some(abs_str) = params
        .get("absPath")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return json!({
            "ok": false,
            "status": "invalid_path",
            "entries": [],
            "error": "invalid_path",
        });
    };
    let abs_path = Path::new(abs_str);
    if !abs_path.is_absolute() {
        return json!({
            "ok": false,
            "status": "invalid_path",
            "entries": [],
            "error": "not_absolute",
        });
    }
    let rel_path = params.get("relPath").and_then(Value::as_str);
    let workspace_root = params
        .get("workspaceRoot")
        .and_then(Value::as_str)
        .map(Path::new);
    let recovered = match recover_existing_path(ctx, abs_path, rel_path, workspace_root, true) {
        Ok(r) => r,
        Err((status, err)) => {
            return json!({
                "ok": false,
                "status": status,
                "entries": [],
                "error": err,
            });
        }
    };
    let Ok(meta) = fs::metadata(&recovered.target) else {
        return json!({
            "ok": false,
            "status": "not_found",
            "entries": [],
            "error": "stat_failed",
        });
    };
    if !meta.is_dir() {
        let mut out = json!({
            "ok": false,
            "status": "not_dir",
            "entries": [],
            "error": "not_a_directory",
        });
        if let Some(rf) = recovered.resolved_from {
            out["resolvedFrom"] = json!(rf.to_string_lossy().to_string());
        }
        return out;
    }
    match read_dir_entries(&recovered.target, false) {
        Ok((entries, _)) => {
            let mut out = json!({
                "ok": true,
                "status": "ok",
                "entries": entries,
            });
            if let Some(rf) = recovered.resolved_from {
                out["resolvedFrom"] = json!(rf.to_string_lossy().to_string());
            }
            out
        }
        Err(_) => json!({
            "ok": false,
            "status": "error",
            "entries": [],
            "error": "read_dir_failed",
        }),
    }
}

fn handle_fs_watch_dirs(ctx: &ServerContext, params: &Value) -> Value {
    let workspace_root = params
        .get("workspaceRoot")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(Path::new);
    let sender_id = params.get("senderId").filter(|v| !v.is_null()).cloned();

    let requested_paths: Vec<String> = params
        .get("paths")
        .or_else(|| params.get("dirs"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let roots = authorized_roots_for_direct(ctx, workspace_root, true).unwrap_or_default();
    let mut desired: Vec<(String, PathBuf)> = Vec::new();
    for raw in requested_paths {
        let candidate = {
            let p = Path::new(&raw);
            if p.is_absolute() {
                p.to_path_buf()
            } else if let Some(ws) = workspace_root {
                ws.join(p)
            } else {
                continue;
            }
        };
        if is_skipped_tree_path(&candidate) {
            continue;
        }
        if let Ok(canon) = canonicalize_if_under_roots(&candidate, &roots, &ctx.config.data_home)
            && canon.is_dir()
            && !is_skipped_tree_path(&canon)
        {
            desired.push((raw, canon));
        }
    }

    let watching = ctx.fs_service().watchers.set_watches(
        ctx.client_id(),
        sender_id,
        desired,
        ctx.peer.clone(),
    );
    json!({
        "ok": true,
        "watching": watching,
    })
}

pub(crate) fn handle_file_read(ctx: &ServerContext, params: &Value) -> Value {
    if let Some(doc_ref) = params.get("documentReference").filter(|v| !v.is_null()) {
        let preview_token = params.get("previewToken").and_then(Value::as_str);
        if doc_ref.get("revision").is_some_and(|v| !v.is_null()) && preview_token.is_none() {
            return preview::read_git_document(ctx, doc_ref, false);
        }
        if !preview::valid_expected_observation(doc_ref.get("expectedObservation")) {
            return json!({ "ok": false, "status": "invalid_path", "content": "" });
        }
        let resolved = if let Some(token) = preview_token {
            let sender_key = sender_key_from_params(params);
            ctx.fs_service()
                .previews
                .resolve(ctx, &sender_key, doc_ref, token)
        } else {
            preview::workspace_link::resolve(ctx, doc_ref)
        };
        let resolved = match resolved {
            Ok(r) => r,
            Err(err) => return err.to_json(),
        };
        let resolved_path_str = resolved.target.to_string_lossy().to_string();
        let resolved_from_opt = resolved
            .preview_source
            .is_none()
            .then(|| resolved.root.to_string_lossy().to_string());

        if doc_ref.get("metadataOnly").and_then(Value::as_bool) == Some(true) {
            let mut out = json!({
                "ok": true,
                "status": "ok",
                "content": "",
                "metadataOnly": true,
                "resolvedPath": resolved_path_str,
            });
            if doc_ref.get("kind").and_then(Value::as_str) != Some("directory") {
                out["identity"] =
                    preview::document_identity(doc_ref, &resolved.root, &resolved.target);
            }
            if let Some(rf) = resolved_from_opt {
                out["resolvedFrom"] = json!(rf);
            }
            return out;
        }
        if doc_ref.get("kind").and_then(Value::as_str) == Some("directory") {
            return json!({ "ok": false, "status": "not_file", "content": "" });
        }
        let identity = preview::document_identity(doc_ref, &resolved.root, &resolved.target);
        if let Some(exp_res) = doc_ref
            .get("expectedObservation")
            .and_then(|e| e.get("resourceId"))
            .and_then(Value::as_str)
            && exp_res != identity["resourceId"].as_str().unwrap_or("")
        {
            return json!({
                "ok": false,
                "status": "source_changed",
                "content": "",
                "identity": identity,
            });
        }

        let mut res = read_text_file_inner(
            ctx,
            &resolved.target,
            resolved_from_opt.as_deref(),
            Some((doc_ref, &resolved)),
        );
        res["resolvedPath"] = json!(resolved_path_str);
        if let Some(rf) = resolved_from_opt {
            res["resolvedFrom"] = json!(rf);
        } else if let Some(obj) = res.as_object_mut() {
            obj.remove("resolvedFrom");
        }
        return res;
    }

    let Some(abs_str) = params
        .get("absPath")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return json!({
            "ok": false,
            "status": "invalid_path",
            "content": "",
            "error": "invalid_path",
        });
    };
    let abs_path = Path::new(abs_str);
    if !abs_path.is_absolute() {
        return json!({
            "ok": false,
            "status": "invalid_path",
            "content": "",
            "error": "not_absolute",
        });
    }
    let rel_path = params.get("relPath").and_then(Value::as_str);
    let workspace_root = params
        .get("workspaceRoot")
        .and_then(Value::as_str)
        .map(Path::new);
    let recovered = match recover_existing_path(ctx, abs_path, rel_path, workspace_root, true) {
        Ok(r) => r,
        Err((status, err)) => {
            return json!({
                "ok": false,
                "status": status,
                "content": "",
                "error": err,
            });
        }
    };
    let rf_str = recovered
        .resolved_from
        .as_ref()
        .map(|p| p.to_string_lossy().to_string());
    read_text_file_inner(ctx, &recovered.target, rf_str.as_deref(), None)
}

fn read_text_file_inner(
    ctx: &ServerContext,
    target: &Path,
    resolved_from: Option<&str>,
    obs_ctx: Option<(&Value, &preview::ResolvedDocument)>,
) -> Value {
    if obs_ctx.is_none() && preview::is_protected_path(target, &ctx.config.data_home, None) {
        return json!({ "ok": false, "status": "sensitive_path", "content": "" });
    }
    let meta = match fs::metadata(target) {
        Ok(m) => m,
        Err(e) => {
            let status = if e.kind() == std::io::ErrorKind::PermissionDenied {
                "permission_denied"
            } else {
                "not_found"
            };
            return json!({
                "ok": false,
                "status": status,
                "content": "",
                "error": "stat_failed",
            });
        }
    };
    if !meta.is_file() {
        let mut out = json!({
            "ok": false,
            "status": "not_file",
            "content": "",
            "error": "not_a_file",
        });
        if let Some(rf) = resolved_from {
            out["resolvedFrom"] = json!(rf);
        }
        return out;
    }
    let ext = target
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{}", e.to_ascii_lowercase()))
        .unwrap_or_default();
    if PACKAGED_DOCUMENT_EXTENSIONS.contains(&ext.as_str()) {
        let mut out = json!({
            "ok": false,
            "status": "binary",
            "content": "",
            "size": meta.len(),
            "error": "packaged_document",
        });
        if let Some(rf) = resolved_from {
            out["resolvedFrom"] = json!(rf);
        }
        return out;
    }
    if meta.len() as usize > DEFAULT_MAX_TEXT_FILE_BYTES {
        let mut out = json!({
            "ok": false,
            "status": "too_large",
            "content": "",
            "size": meta.len(),
            "error": "file_too_large",
        });
        if let Some(rf) = resolved_from {
            out["resolvedFrom"] = json!(rf);
        }
        return out;
    }

    let bytes = if let Some((_, resolved)) = obs_ctx
        && let Some(file_id) = resolved.expected_file_id
    {
        match preview::read_preview_bytes(target, file_id, DEFAULT_MAX_TEXT_FILE_BYTES) {
            Ok(b) => b,
            Err(status) => {
                return json!({
                    "ok": false,
                    "status": status,
                    "content": "",
                    "error": status,
                });
            }
        }
    } else {
        match fs::read(target) {
            Ok(b) => b,
            Err(e) => {
                let status = if e.kind() == std::io::ErrorKind::PermissionDenied {
                    "permission_denied"
                } else {
                    "error"
                };
                return json!({
                    "ok": false,
                    "status": status,
                    "content": "",
                    "error": e.to_string(),
                });
            }
        }
    };

    if bytes.len() > DEFAULT_MAX_TEXT_FILE_BYTES {
        let mut out = json!({
            "ok": false,
            "status": "too_large",
            "content": "",
            "size": bytes.len(),
        });
        if let Some(rf) = resolved_from {
            out["resolvedFrom"] = json!(rf);
        }
        return out;
    }

    let observed = obs_ctx.map(|(doc_ref, resolved)| {
        preview::observe_document_read(doc_ref, &resolved.root, &resolved.target, &bytes)
    });
    if let Some(ref obs) = observed
        && !obs.ok
    {
        let mut out = json!({
            "ok": false,
            "status": obs.status,
            "content": "",
            "size": bytes.len(),
            "identity": obs.identity,
            "observation": obs.observation,
        });
        if let Some(rf) = resolved_from {
            out["resolvedFrom"] = json!(rf);
        }
        return out;
    }

    if is_binary_buffer(&bytes) {
        let mut out = json!({
            "ok": false,
            "status": "binary",
            "content": "",
            "size": meta.len(),
            "error": "binary_file",
        });
        if let Some(rf) = resolved_from {
            out["resolvedFrom"] = json!(rf);
        }
        return out;
    }

    let mut out = json!({
        "ok": true,
        "status": "ok",
        "content": String::from_utf8_lossy(&bytes).to_string(),
        "size": bytes.len(),
    });
    if let Some(obs) = observed {
        out["identity"] = obs.identity;
        out["observation"] = obs.observation;
    }
    if let Some(rf) = resolved_from {
        out["resolvedFrom"] = json!(rf);
    }
    out
}

fn handle_file_read_image_data_url(ctx: &ServerContext, params: &Value) -> Value {
    if let Some(doc_ref) = params.get("documentReference").filter(|v| !v.is_null()) {
        let preview_token = params.get("previewToken").and_then(Value::as_str);
        if doc_ref.get("revision").is_some_and(|v| !v.is_null()) && preview_token.is_none() {
            return preview::read_git_document(ctx, doc_ref, true);
        }
        if !preview::valid_expected_observation(doc_ref.get("expectedObservation")) {
            return json!({ "ok": false, "status": "invalid_path", "dataUrl": "" });
        }
        let mut ref_file = doc_ref.clone();
        if let Some(obj) = ref_file.as_object_mut() {
            obj.insert("kind".into(), json!("file"));
        }
        let resolved = if let Some(token) = preview_token {
            let sender_key = sender_key_from_params(params);
            ctx.fs_service()
                .previews
                .resolve(ctx, &sender_key, &ref_file, token)
        } else {
            preview::workspace_link::resolve(ctx, &ref_file)
        };
        let resolved = match resolved {
            Ok(r) => r,
            Err(err) => {
                let mut out = err.to_json();
                out["dataUrl"] = json!("");
                return out;
            }
        };
        let identity = preview::document_identity(doc_ref, &resolved.root, &resolved.target);
        if let Some(exp_res) = doc_ref
            .get("expectedObservation")
            .and_then(|e| e.get("resourceId"))
            .and_then(Value::as_str)
            && exp_res != identity["resourceId"].as_str().unwrap_or("")
        {
            return json!({
                "ok": false,
                "status": "source_changed",
                "dataUrl": "",
                "identity": identity,
            });
        }
        let resolved_from_opt = resolved
            .preview_source
            .is_none()
            .then(|| resolved.root.to_string_lossy().to_string());
        let mut res = read_image_file_inner(
            ctx,
            &resolved.target,
            resolved_from_opt.as_deref(),
            Some((doc_ref, &resolved)),
        );
        res["resolvedPath"] = json!(resolved.target.to_string_lossy().to_string());
        if let Some(rf) = resolved_from_opt {
            res["resolvedFrom"] = json!(rf);
        } else if let Some(obj) = res.as_object_mut() {
            obj.remove("resolvedFrom");
        }
        return res;
    }

    let Some(abs_str) = params
        .get("absPath")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return json!({
            "ok": false,
            "status": "invalid_path",
            "dataUrl": "",
            "error": "invalid_path",
        });
    };
    let abs_path = Path::new(abs_str);
    if !abs_path.is_absolute() {
        return json!({
            "ok": false,
            "status": "invalid_path",
            "dataUrl": "",
            "error": "not_absolute",
        });
    }
    let rel_path = params.get("relPath").and_then(Value::as_str);
    let workspace_root = params
        .get("workspaceRoot")
        .and_then(Value::as_str)
        .map(Path::new);
    let recovered = match recover_existing_path(ctx, abs_path, rel_path, workspace_root, true) {
        Ok(r) => r,
        Err((status, err)) => {
            return json!({
                "ok": false,
                "status": status,
                "dataUrl": "",
                "error": err,
            });
        }
    };
    let rf_str = recovered
        .resolved_from
        .as_ref()
        .map(|p| p.to_string_lossy().to_string());
    read_image_file_inner(ctx, &recovered.target, rf_str.as_deref(), None)
}

fn read_image_file_inner(
    ctx: &ServerContext,
    target: &Path,
    resolved_from: Option<&str>,
    obs_ctx: Option<(&Value, &preview::ResolvedDocument)>,
) -> Value {
    if obs_ctx.is_none() && preview::is_protected_path(target, &ctx.config.data_home, None) {
        return json!({ "ok": false, "status": "sensitive_path", "dataUrl": "" });
    }
    let meta = match fs::metadata(target) {
        Ok(m) => m,
        Err(_) => {
            return json!({
                "ok": false,
                "status": "not_found",
                "dataUrl": "",
                "error": "stat_failed",
            });
        }
    };
    if !meta.is_file() {
        let mut out = json!({
            "ok": false,
            "status": "not_file",
            "dataUrl": "",
            "error": "not_a_file",
        });
        if let Some(rf) = resolved_from {
            out["resolvedFrom"] = json!(rf);
        }
        return out;
    }
    let Some(mime_type) = image_mime_from_path(target) else {
        let mut out = json!({
            "ok": false,
            "status": "unsupported_type",
            "dataUrl": "",
            "error": "not_an_image",
        });
        if let Some(rf) = resolved_from {
            out["resolvedFrom"] = json!(rf);
        }
        return out;
    };
    if meta.len() as usize > DEFAULT_MAX_IMAGE_FILE_BYTES {
        let mut out = json!({
            "ok": false,
            "status": "too_large",
            "dataUrl": "",
            "error": "file_too_large",
            "size": meta.len(),
        });
        if let Some(rf) = resolved_from {
            out["resolvedFrom"] = json!(rf);
        }
        return out;
    }
    let bytes = if let Some((_, resolved)) = obs_ctx
        && let Some(file_id) = resolved.expected_file_id
    {
        match preview::read_preview_bytes(target, file_id, DEFAULT_MAX_IMAGE_FILE_BYTES) {
            Ok(b) => b,
            Err(status) => {
                return json!({
                    "ok": false,
                    "status": status,
                    "dataUrl": "",
                    "error": status,
                });
            }
        }
    } else {
        match fs::read(target) {
            Ok(b) => b,
            Err(e) => {
                return json!({
                    "ok": false,
                    "status": "error",
                    "dataUrl": "",
                    "error": e.to_string(),
                });
            }
        }
    };
    if bytes.len() > DEFAULT_MAX_IMAGE_FILE_BYTES {
        return json!({
            "ok": false,
            "status": "too_large",
            "dataUrl": "",
            "size": bytes.len(),
        });
    }
    let observed = obs_ctx.map(|(doc_ref, resolved)| {
        preview::observe_document_read(doc_ref, &resolved.root, &resolved.target, &bytes)
    });
    if let Some(ref obs) = observed
        && !obs.ok
    {
        let mut out = json!({
            "ok": false,
            "status": obs.status,
            "dataUrl": "",
            "size": bytes.len(),
            "identity": obs.identity,
            "observation": obs.observation,
        });
        if let Some(rf) = resolved_from {
            out["resolvedFrom"] = json!(rf);
        }
        return out;
    }

    let data_url = format!("data:{mime_type};base64,{}", BASE64_STANDARD.encode(&bytes));
    let mut out = json!({
        "ok": true,
        "status": "ok",
        "dataUrl": data_url,
        "mimeType": mime_type,
        "size": bytes.len(),
        "path": target.to_string_lossy().to_string(),
    });
    if let Some(obs) = observed {
        out["identity"] = obs.identity;
        out["observation"] = obs.observation;
    }
    if let Some(rf) = resolved_from {
        out["resolvedFrom"] = json!(rf);
    }
    out
}

fn handle_file_write(ctx: &ServerContext, params: &Value) -> Value {
    let abs_str = params.get("absPath").and_then(Value::as_str).unwrap_or("");
    let rel_path = params.get("relPath").and_then(Value::as_str);
    let workspace_root = params
        .get("workspaceRoot")
        .and_then(Value::as_str)
        .map(Path::new);
    let resolved = match resolve_create_target(ctx, abs_str, rel_path, workspace_root) {
        Ok(r) => r,
        Err((status, err)) => {
            return json!({
                "ok": false,
                "status": status,
                "error": err,
            });
        }
    };
    let text = params.get("content").and_then(Value::as_str).unwrap_or("");
    if text.len() > DEFAULT_MAX_TEXT_FILE_BYTES {
        return json!({
            "ok": false,
            "status": "too_large",
            "error": "file_too_large",
        });
    }
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&resolved.target)
        .and_then(|mut f| f.write_all(text.as_bytes()))
    {
        Ok(()) => {
            let mut out = json!({
                "ok": true,
                "status": "ok",
                "path": resolved.target.to_string_lossy().to_string(),
            });
            if let Some(rf) = resolved.resolved_from {
                out["resolvedFrom"] = json!(rf.to_string_lossy().to_string());
            }
            out
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => json!({
            "ok": false,
            "status": "already_exists",
            "error": "path_already_exists",
            "path": resolved.target.to_string_lossy().to_string(),
        }),
        Err(e) => json!({
            "ok": false,
            "status": "error",
            "error": e.to_string(),
        }),
    }
}

fn handle_fs_mkdir(ctx: &ServerContext, params: &Value) -> Value {
    let abs_str = params.get("absPath").and_then(Value::as_str).unwrap_or("");
    let rel_path = params.get("relPath").and_then(Value::as_str);
    let workspace_root = params
        .get("workspaceRoot")
        .and_then(Value::as_str)
        .map(Path::new);
    let resolved = match resolve_create_target(ctx, abs_str, rel_path, workspace_root) {
        Ok(r) => r,
        Err((status, err)) => {
            return json!({
                "ok": false,
                "status": status,
                "error": err,
            });
        }
    };
    match fs::create_dir(&resolved.target) {
        Ok(()) => {
            let mut out = json!({
                "ok": true,
                "status": "ok",
                "path": resolved.target.to_string_lossy().to_string(),
            });
            if let Some(rf) = resolved.resolved_from {
                out["resolvedFrom"] = json!(rf.to_string_lossy().to_string());
            }
            out
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => json!({
            "ok": false,
            "status": "already_exists",
            "error": "path_already_exists",
            "path": resolved.target.to_string_lossy().to_string(),
        }),
        Err(e) => json!({
            "ok": false,
            "status": "error",
            "error": e.to_string(),
        }),
    }
}

/// Scoped read for native ResourceWindow (`resource_window.read`).
/// Expects `{ captured: { root, target, owner, resource }, request: { identity?, operation, path?, expectedObservation?, loadCurrent? } }`
/// OR direct `{ operation, resource, root?, target?, owner?, path?, expectedObservation?, loadCurrent? }`.
fn handle_resource_window_read(ctx: &ServerContext, params: &Value) -> Value {
    let fail = |status: &str| json!({ "ok": false, "status": status });
    let captured = params.get("captured").unwrap_or(params);
    let req = params.get("request").unwrap_or(params);

    let Some(operation) = req.get("operation").and_then(Value::as_str) else {
        return fail("invalid_request");
    };
    if !matches!(operation, "content" | "directory" | "diff") {
        return fail("invalid_request");
    }
    if let Some(lc) = req.get("loadCurrent").filter(|v| !v.is_null())
        && !lc.is_boolean()
    {
        return fail("invalid_request");
    }
    if !preview::valid_expected_observation(req.get("expectedObservation")) {
        return fail("invalid_request");
    }
    let Some(resource) = captured.get("resource") else {
        return fail("source_unavailable");
    };
    let resource_kind = resource.get("kind").and_then(Value::as_str).unwrap_or("");
    if resource_kind == "interactive" {
        return fail("scope_denied");
    }
    let is_directory = resource_kind == "directory";
    let res_mode = resource.get("mode").and_then(Value::as_str).unwrap_or("");
    let Some(base_reference) = resource.get("reference") else {
        return fail("source_unavailable");
    };
    let base_ref_path = base_reference
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or("");

    if let Some(req_path) = req.get("path").and_then(Value::as_str)
        && (req_path.len() > 8192
            || req_path.chars().any(|c| (c as u32) <= 0x1f)
            || !Path::new(req_path).is_absolute()
            || (!is_directory && req_path != base_ref_path))
    {
        return fail("scope_denied");
    }
    if (operation == "directory" && !is_directory)
        || (operation == "content"
            && (resource_kind == "comparison"
                || (resource_kind == "document" && res_mode == "diff")))
        || (operation == "diff"
            && resource_kind != "comparison"
            && !(resource_kind == "document" && res_mode == "diff"))
    {
        return fail("scope_denied");
    }

    let target_path = req
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or(base_ref_path);
    let mut reference = base_reference.clone();
    if let Some(obj) = reference.as_object_mut() {
        obj.insert("path".into(), json!(target_path));
        obj.insert(
            "kind".into(),
            json!(
                if operation == "directory" || resource_kind == "comparison" {
                    "directory"
                } else {
                    "file"
                }
            ),
        );
    }

    let found = match preview::resolve_bot_document_reference(ctx, &reference) {
        Ok(f) => f,
        Err(err) => return fail(&err.status),
    };
    let captured_root = captured
        .get("root")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_else(|| found.root.clone());
    let captured_target = captured
        .get("target")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_else(|| found.target.clone());

    if found.root != captured_root {
        return fail("source_changed");
    }
    if is_directory {
        if !inside_path(&captured_target, &found.target) {
            return fail("scope_denied");
        }
    } else if found.target != captured_target {
        return fail("scope_denied");
    }

    if operation == "directory" {
        let res = handle_fs_read_dir(ctx, &json!({ "documentReference": reference }));
        if res.get("ok").and_then(Value::as_bool) != Some(true) {
            return fail(
                res.get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("source_unavailable"),
            );
        }
        if res.get("resolvedFrom").and_then(Value::as_str) != Some(&captured_root.to_string_lossy())
            || res.get("resolvedPath").and_then(Value::as_str)
                != Some(&found.target.to_string_lossy())
        {
            return fail("source_changed");
        }
        return json!({
            "ok": true,
            "status": "ok",
            "directory": {
                "entries": res["entries"],
                "truncated": res["truncated"],
            }
        });
    }

    if operation == "diff" {
        let res = if resource_kind == "comparison" {
            let mut diff_params = json!({
                "workspaceRoot": found.target.to_string_lossy().to_string(),
                "documentReference": reference,
                "fromRef": resource.get("fromRef").cloned().unwrap_or(Value::Null),
            });
            if let Some(to_ref) = resource.get("toRef").filter(|v| !v.is_null()) {
                diff_params["toRef"] = to_ref.clone();
            }
            if let Some(comp) = resource.get("comparison").filter(|v| !v.is_null()) {
                diff_params["comparison"] = comp.clone();
            }
            git::handle_git_diff_range(ctx, &diff_params)
        } else {
            let mut diff_params = json!({ "documentReference": reference });
            if let Some(comp) = resource.get("comparison").filter(|v| !v.is_null()) {
                diff_params["comparison"] = comp.clone();
            }
            git::handle_git_diff(ctx, &diff_params)
        };
        if res.get("ok").and_then(Value::as_bool) != Some(true) {
            return fail(
                res.get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("source_unavailable"),
            );
        }
        if res.get("resolvedPath").and_then(Value::as_str) != Some(&found.target.to_string_lossy())
        {
            return fail("source_changed");
        }
        let mut diff_obj = json!({ "diffText": res["diffText"] });
        if let Some(fr) = res.get("fromRef").filter(|v| !v.is_null()) {
            diff_obj["fromRef"] = fr.clone();
        }
        if let Some(tr) = res.get("toRef").filter(|v| !v.is_null()) {
            diff_obj["toRef"] = tr.clone();
        }
        if let Some(ut) = res.get("untracked").filter(|v| !v.is_null()) {
            diff_obj["untracked"] = ut.clone();
            diff_obj["untrackedTruncated"] =
                json!(res.get("untrackedTruncated").and_then(Value::as_bool) == Some(true));
        }
        return json!({
            "ok": true,
            "status": "ok",
            "diff": diff_obj,
        });
    }

    // operation == "content"
    let initial = reference
        .get("expectedObservation")
        .filter(|v| !v.is_null());
    let expected = req
        .get("expectedObservation")
        .filter(|v| !v.is_null())
        .or(initial);
    if let (Some(init), Some(exp)) = (initial, expected)
        && exp.get("resourceId") != init.get("resourceId")
    {
        return fail("source_changed");
    }
    let load_current = req.get("loadCurrent").and_then(Value::as_bool) == Some(true);
    let mut meta_ref = reference.clone();
    if let Some(obj) = meta_ref.as_object_mut() {
        obj.insert("metadataOnly".into(), json!(true));
    }
    let metadata = handle_file_read(ctx, &json!({ "documentReference": meta_ref }));
    if metadata.get("ok").and_then(Value::as_bool) != Some(true) {
        return fail(
            metadata
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("source_unavailable"),
        );
    }
    if metadata.get("resolvedPath").and_then(Value::as_str) != Some(&found.target.to_string_lossy())
        || metadata.get("resolvedFrom").and_then(Value::as_str)
            != Some(&found.root.to_string_lossy())
    {
        return fail("source_changed");
    }

    let mut exact_ref = reference.clone();
    if let Some(obj) = exact_ref.as_object_mut() {
        if let Some(exp) = expected {
            if load_current {
                obj.insert(
                    "expectedObservation".into(),
                    json!({ "resourceId": exp["resourceId"] }),
                );
            } else {
                obj.insert("expectedObservation".into(), exp.clone());
            }
        } else if let Some(res_id) = metadata
            .get("identity")
            .and_then(|i| i.get("resourceId"))
            .and_then(Value::as_str)
        {
            obj.insert(
                "expectedObservation".into(),
                json!({ "resourceId": res_id }),
            );
        }
    }

    let is_image = found
        .target
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| {
            matches!(
                e.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "avif"
            )
        });
    let res = if is_image {
        handle_file_read_image_data_url(ctx, &json!({ "documentReference": exact_ref }))
    } else {
        handle_file_read(ctx, &json!({ "documentReference": exact_ref }))
    };
    if res.get("ok").and_then(Value::as_bool) != Some(true) {
        return fail(
            res.get("status")
                .and_then(Value::as_str)
                .unwrap_or("source_unavailable"),
        );
    }
    if res.get("resolvedPath").and_then(Value::as_str) != Some(&found.target.to_string_lossy())
        || res.get("resolvedFrom").and_then(Value::as_str) != Some(&captured_root.to_string_lossy())
    {
        return fail("source_changed");
    }
    if reference.get("revision").is_some_and(|v| !v.is_null())
        && res.get("revision") != metadata.get("revision")
    {
        return fail("source_changed");
    }
    let mut doc = res;
    if doc.get("content").is_none() {
        doc["content"] = json!("");
    }
    doc["media"] = json!(if is_image { "image" } else { "text" });
    json!({
        "ok": true,
        "status": "ok",
        "document": doc,
    })
}
