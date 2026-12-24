//! Domain 2 RPC handlers: Workspace CRUD, Linked Folders, Project Index, and
//! Bounded Safe File Search (ADR 165 Wave 2A).

use crate::{
    protocol::RpcError,
    server::ServerContext,
    settings_rpc::{broadcast_settings_changed, merge_settings_raw, read_settings},
};
use chrono::Utc;
use peer_project_agent::ProjectRegistry;
use serde_json::{Map, Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Component, Path, PathBuf},
    process::Command,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

const GIT_CACHE_TTL: Duration = Duration::from_millis(2500);
const DEFAULT_SEARCH_LIMIT: usize = 20;
const MAX_SEARCH_LIMIT: usize = 40;
const DEFAULT_MAX_VISITED: usize = 4000;
const DEFAULT_EMPTY_DEPTH: usize = 2;
const MAX_SEARCH_DEPTH: usize = 32;
const MAX_QUERY_LEN: usize = 256;

const SKIP_DIR_NAMES: &[&str] = &[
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

const FINDER_PLACEHOLDERS: &[&str] = &[
    "新建文件",
    "新建文件夹",
    "未命名文件夹",
    "未命名的文件夹",
    "未命名",
    "untitled",
    "untitled folder",
    "untitled file",
];

// ---------------------------------------------------------------------------
// Workspace normalization & projection
// ---------------------------------------------------------------------------

fn normalize_non_empty(value: Option<&Value>) -> Option<String> {
    let s = value.and_then(Value::as_str)?.trim();
    if s.is_empty() {
        None
    } else {
        Some(s.to_owned())
    }
}

fn path_basename(raw: &str) -> String {
    let trimmed = raw.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return raw.to_owned();
    }
    Path::new(trimmed)
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_owned)
        .unwrap_or_else(|| trimmed.to_owned())
}

fn normalize_linked_folders(raw: Option<&Value>, primary_path: &str) -> Vec<Value> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let Some(items) = raw.and_then(Value::as_array) else {
        return out;
    };
    for folder in items {
        let Some(fp) = normalize_non_empty(folder.get("path")) else {
            continue;
        };
        if fp == primary_path || !seen.insert(fp.clone()) {
            continue;
        }
        let name = normalize_non_empty(folder.get("name")).unwrap_or_else(|| path_basename(&fp));
        out.push(json!({
            "path": fp,
            "name": name,
        }));
    }
    out
}

pub(crate) fn project_workspace_entry(raw: &Value, workspace_id: String) -> Option<Value> {
    let ws_path = normalize_non_empty(raw.get("path"))?;
    let name = normalize_non_empty(raw.get("name")).unwrap_or_else(|| path_basename(&ws_path));
    let added_at = raw
        .get("addedAt")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| "1970-01-01T00:00:00.000Z".to_owned());
    let linked = normalize_linked_folders(raw.get("linkedFolders"), &ws_path);
    Some(json!({
        "id": workspace_id,
        "path": ws_path,
        "name": name,
        "addedAt": added_at,
        "linkedFolders": linked,
    }))
}

pub(crate) fn configured_workspaces(
    data_home: &Path,
    settings: &Value,
) -> Result<Vec<Value>, RpcError> {
    let raw_list = settings
        .get("workspaces")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if raw_list.is_empty() {
        return Ok(Vec::new());
    }
    let specs: Vec<(Option<String>, Option<String>, Option<String>)> = raw_list
        .iter()
        .map(|w| {
            (
                w.get("id").and_then(Value::as_str).map(str::to_owned),
                w.get("path").and_then(Value::as_str).map(str::to_owned),
                w.get("addedAt").and_then(Value::as_str).map(str::to_owned),
            )
        })
        .collect();
    let borrowed: Vec<(Option<&str>, Option<&str>, Option<&str>)> = specs
        .iter()
        .map(|(a, b, c)| (a.as_deref(), b.as_deref(), c.as_deref()))
        .collect();
    let registry = ProjectRegistry::new(data_home);
    let entries = registry
        .sync_workspaces(&borrowed)
        .map_err(|e| RpcError::internal_error(format!("Registry sync failed: {}", e.code)))?;

    let mut projected = Vec::with_capacity(raw_list.len());
    for (raw, maybe_entry) in raw_list.iter().zip(entries) {
        let Some(entry) = maybe_entry else {
            continue;
        };
        if let Some(view) = project_workspace_entry(raw, entry.workspace_id) {
            projected.push(view);
        }
    }
    Ok(projected)
}

async fn notify_workspaces_and_settings(
    ctx: &ServerContext,
    applied: Map<String, Value>,
    next_settings: &Value,
    workspaces: &[Value],
    active_workspace: Option<&str>,
) {
    broadcast_settings_changed(ctx, applied, next_settings).await;
    if let Some(rows) = crate::server::event_record(Value::Array(workspaces.to_vec())) {
        let _ = ctx
            .peer
            .emit::<peer_contract::registry::WorkspacesChangedSpec>(
                peer_contract::events::WorkspacesChanged {
                    workspaces: rows,
                    active_workspace: active_workspace.map(str::to_owned),
                },
            )
            .await;
    }
}

fn default_user_workspace_path() -> PathBuf {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join("PeerAgent")
}

// ---------------------------------------------------------------------------
// Project Index & Git Info (2.5s TTL cache)
// ---------------------------------------------------------------------------

struct CacheEntry<T> {
    expires_at: Instant,
    value: T,
}

fn index_cache() -> &'static Mutex<HashMap<String, CacheEntry<Vec<Value>>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CacheEntry<Vec<Value>>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn run_git_command(workspace_root: &Path, args: &[&str]) -> String {
    Command::new("git")
        .args(args)
        .current_dir(workspace_root)
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .unwrap_or_default()
}

fn parse_git_status(status_text: &str) -> (u64, u64, u64, u64, u64, bool) {
    let mut ahead = 0u64;
    let mut behind = 0u64;
    let mut modified_count = 0u64;
    let mut untracked_count = 0u64;
    let mut staged_count = 0u64;
    let mut file_lines = 0u64;

    for line in status_text.lines().filter(|l| !l.is_empty()) {
        if let Some(rest) = line.strip_prefix("## ") {
            if let Some(idx) = rest.find("ahead ") {
                let digits: String = rest[idx + 6..]
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                if let Ok(n) = digits.parse::<u64>() {
                    ahead = n;
                }
            }
            if let Some(idx) = rest.find("behind ") {
                let digits: String = rest[idx + 7..]
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                if let Ok(n) = digits.parse::<u64>() {
                    behind = n;
                }
            }
            continue;
        }
        file_lines += 1;
        if line.starts_with("??") {
            untracked_count += 1;
            continue;
        }
        let bytes = line.as_bytes();
        if !bytes.is_empty() && bytes[0] != b' ' {
            staged_count += 1;
        }
        if bytes.len() >= 2 && bytes[1] != b' ' {
            modified_count += 1;
        }
    }
    (
        ahead,
        behind,
        modified_count,
        untracked_count,
        staged_count,
        file_lines > 0,
    )
}

fn read_git_state(workspace_root: &Path, pathspec: &str) -> Option<Value> {
    if !workspace_root.join(".git").exists() {
        return None;
    }
    let branch = run_git_command(workspace_root, &["branch", "--show-current"]);
    let remote = run_git_command(workspace_root, &["remote", "get-url", "origin"]);
    let status_out = if pathspec == "." {
        run_git_command(workspace_root, &["status", "--porcelain=v1", "--branch"])
    } else {
        run_git_command(
            workspace_root,
            &["status", "--porcelain=v1", "--branch", "--", pathspec],
        )
    };
    let (ahead, behind, modified_count, untracked_count, staged_count, is_dirty) =
        parse_git_status(&status_out);
    let mut obj = Map::new();
    if !branch.is_empty() {
        obj.insert("branch".into(), Value::String(branch));
    }
    if !remote.is_empty() {
        obj.insert("remote".into(), Value::String(remote));
    }
    obj.insert("ahead".into(), json!(ahead));
    obj.insert("behind".into(), json!(behind));
    obj.insert("modifiedCount".into(), json!(modified_count));
    obj.insert("untrackedCount".into(), json!(untracked_count));
    obj.insert("stagedCount".into(), json!(staged_count));
    obj.insert("isDirty".into(), json!(is_dirty));
    Some(Value::Object(obj))
}

fn to_project_id(rel_path: &str) -> String {
    if rel_path == "." {
        return "workspace-root".to_owned();
    }
    let mut out = String::with_capacity(rel_path.len());
    let mut prev_dash = false;
    for ch in rel_path.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_matches('-').to_owned()
}

fn build_project_entry(
    workspace_root: &Path,
    abs_path: &Path,
    kind: &str,
    git: Option<Value>,
) -> Value {
    let pkg_name = fs::read_to_string(abs_path.join("package.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| v.get("name").and_then(Value::as_str).map(str::to_owned));
    let rel_path = abs_path
        .strip_prefix(workspace_root)
        .ok()
        .map(|p| {
            let s = p.to_string_lossy().replace('\\', "/");
            if s.is_empty() { ".".to_owned() } else { s }
        })
        .unwrap_or_else(|| ".".to_owned());
    let abs_str = abs_path.to_string_lossy().into_owned();
    let name = pkg_name.clone().unwrap_or_else(|| path_basename(&abs_str));
    let mut obj = Map::new();
    obj.insert("projectId".into(), Value::String(to_project_id(&rel_path)));
    obj.insert("name".into(), Value::String(name));
    obj.insert("absolutePath".into(), Value::String(abs_str));
    obj.insert("relativePath".into(), Value::String(rel_path));
    obj.insert("kind".into(), Value::String(kind.to_owned()));
    if let Some(pkg) = pkg_name {
        obj.insert("packageName".into(), Value::String(pkg));
    }
    if let Some(g) = git {
        obj.insert("git".into(), g);
    }
    obj.insert("updatedAt".into(), Value::String(Utc::now().to_rfc3339()));
    Value::Object(obj)
}

fn read_project_index_sync(
    workspace_root: &Path,
    include_packages: bool,
    include_git: bool,
) -> Vec<Value> {
    let cache_key = format!(
        "{}\0{}\0{}",
        workspace_root.to_string_lossy(),
        if include_packages { 1 } else { 0 },
        if include_git { 1 } else { 0 }
    );
    let now = Instant::now();
    if let Ok(mut guard) = index_cache().lock() {
        if let Some(entry) = guard.get(&cache_key)
            && entry.expires_at > now
        {
            return entry.value.clone();
        }
        guard.remove(&cache_key);
    }

    let root_git = if include_git {
        read_git_state(workspace_root, ".")
    } else {
        None
    };
    let mut projects = vec![build_project_entry(
        workspace_root,
        workspace_root,
        "workspace_root",
        root_git,
    )];

    if include_packages {
        let mut pkg_dirs = Vec::new();
        for group in ["apps", "packages"] {
            let group_path = workspace_root.join(group);
            let Ok(rd) = fs::read_dir(&group_path) else {
                continue;
            };
            for entry in rd.flatten() {
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if !ft.is_dir() {
                    continue;
                }
                let pkg_path = entry.path();
                if pkg_path.join("package.json").exists() {
                    pkg_dirs.push(pkg_path);
                }
            }
        }
        pkg_dirs.sort();
        for pkg_path in pkg_dirs {
            let rel = pkg_path
                .strip_prefix(workspace_root)
                .ok()
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|| ".".to_owned());
            let git = if include_git {
                read_git_state(workspace_root, &rel)
            } else {
                None
            };
            projects.push(build_project_entry(
                workspace_root,
                &pkg_path,
                "workspace_package",
                git,
            ));
        }
    }

    if let Ok(mut guard) = index_cache().lock() {
        if guard.len() > 128 {
            guard.retain(|_, v| v.expires_at > now);
        }
        guard.insert(
            cache_key,
            CacheEntry {
                expires_at: now + GIT_CACHE_TTL,
                value: projects.clone(),
            },
        );
    }
    projects
}

// ---------------------------------------------------------------------------
// Safe Bounded Workspace File Search
// ---------------------------------------------------------------------------

fn is_finder_placeholder(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_lowercase();
    FINDER_PLACEHOLDERS.iter().any(|p| *p == lower)
}

fn should_skip_dir_name(name: &str) -> bool {
    name.is_empty() || name.starts_with('.') || SKIP_DIR_NAMES.contains(&name)
}

fn should_skip_file_name(name: &str) -> bool {
    name.is_empty()
        || name == "."
        || name == ".."
        || name.starts_with('.')
        || is_finder_placeholder(name)
}

fn score_workspace_file(rel_path: &str, needle: &str) -> i32 {
    let file_name = rel_path.rsplit('/').next().unwrap_or(rel_path);
    if needle.is_empty() {
        let depth = rel_path.split('/').filter(|s| !s.is_empty()).count() as i32;
        return (20 - depth).max(1);
    }
    let lower_path = rel_path.to_lowercase();
    let lower_name = file_name.to_lowercase();
    if lower_name == needle {
        return 100;
    }
    if lower_name.starts_with(needle) {
        return 86;
    }
    if lower_name.contains(needle) {
        return 72;
    }
    if lower_path.split('/').any(|seg| seg.starts_with(needle)) {
        return 58;
    }
    if lower_path.contains(needle) {
        return 44;
    }
    0
}

fn search_workspace_files_sync(
    workspace_path: Option<&str>,
    query: Option<&str>,
    limit_opt: Option<usize>,
    max_visited_opt: Option<usize>,
    empty_depth_opt: Option<usize>,
) -> Value {
    let Some(raw_root) = workspace_path.filter(|s| !s.trim().is_empty()) else {
        return json!({
            "ok": false,
            "status": "invalid_path",
            "files": [],
            "error": "missing_workspace",
        });
    };
    if raw_root.contains('\0') {
        return json!({
            "ok": false,
            "status": "invalid_path",
            "files": [],
            "error": "path_traversal_rejected",
        });
    }
    let query_str = query.unwrap_or("");
    if query_str.len() > MAX_QUERY_LEN || query_str.contains('\0') {
        return json!({
            "ok": false,
            "status": "invalid_path",
            "files": [],
            "error": "invalid_query",
        });
    }

    let root_path = Path::new(raw_root);
    if !root_path.is_absolute() {
        return json!({
            "ok": false,
            "status": "invalid_path",
            "files": [],
            "error": "workspace_must_be_absolute",
        });
    }
    if root_path
        .components()
        .any(|c| matches!(c, Component::ParentDir))
        || raw_root.split(['/', '\\']).any(|seg| seg == "..")
    {
        return json!({
            "ok": false,
            "status": "invalid_path",
            "files": [],
            "error": "path_traversal_rejected",
        });
    }

    let meta = match fs::metadata(root_path) {
        Ok(m) => m,
        Err(err) => {
            let denied = err.kind() == std::io::ErrorKind::PermissionDenied;
            return json!({
                "ok": false,
                "status": if denied { "permission_denied" } else { "not_found" },
                "files": [],
                "error": if denied { "workspace_not_readable" } else { "workspace_not_found" },
            });
        }
    };
    if !meta.is_dir() {
        return json!({
            "ok": false,
            "status": "not_dir",
            "files": [],
            "error": "workspace_not_dir",
        });
    }
    let canonical_root = match fs::canonicalize(root_path) {
        Ok(c) => c,
        Err(err) => {
            return json!({
                "ok": false,
                "status": "error",
                "files": [],
                "error": err.to_string(),
            });
        }
    };

    let limit = limit_opt
        .unwrap_or(DEFAULT_SEARCH_LIMIT)
        .clamp(1, MAX_SEARCH_LIMIT);
    let max_visited = max_visited_opt
        .unwrap_or(DEFAULT_MAX_VISITED)
        .clamp(1, DEFAULT_MAX_VISITED);
    let empty_depth = empty_depth_opt.unwrap_or(DEFAULT_EMPTY_DEPTH);
    let needle = query_str.trim().to_lowercase();

    struct Frame {
        abs_path: PathBuf,
        rel_path: String,
        depth: usize,
    }
    struct Collected {
        rel_path: String,
        kind: &'static str,
    }

    let mut stack = vec![Frame {
        abs_path: canonical_root.clone(),
        rel_path: String::new(),
        depth: 0,
    }];
    let mut collected: Vec<Collected> = Vec::new();
    let mut visited = 0usize;
    let mut truncated = false;

    while let Some(current) = stack.pop() {
        if visited >= max_visited || collected.len() >= max_visited {
            truncated = true;
            break;
        }
        let rd = match fs::read_dir(&current.abs_path) {
            Ok(rd) => rd,
            Err(err) => {
                if current.depth == 0 {
                    let denied = err.kind() == std::io::ErrorKind::PermissionDenied;
                    return json!({
                        "ok": false,
                        "status": if denied { "permission_denied" } else { "error" },
                        "files": [],
                        "error": err.to_string(),
                    });
                }
                truncated = true;
                continue;
            }
        };

        for entry_res in rd {
            if visited >= max_visited {
                truncated = true;
                break;
            }
            let Ok(entry) = entry_res else {
                truncated = true;
                continue;
            };
            visited += 1;
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            // Never follow or expose symlinks (prevents symlink escape).
            if ft.is_symlink() {
                continue;
            }
            let name_os = entry.file_name();
            let Some(name) = name_os.to_str() else {
                continue;
            };
            let child_rel = if current.rel_path.is_empty() {
                name.to_owned()
            } else {
                format!("{}/{name}", current.rel_path)
            };
            let child_abs = entry.path();
            if ft.is_dir() {
                if should_skip_dir_name(name) || is_finder_placeholder(name) {
                    continue;
                }
                // Boundary check: ensure canonical path stays within canonical_root.
                if let Ok(canon_child) = fs::canonicalize(&child_abs)
                    && !canon_child.starts_with(&canonical_root)
                {
                    continue;
                }
                collected.push(Collected {
                    rel_path: child_rel.clone(),
                    kind: "directory",
                });
                if needle.is_empty() && current.depth >= empty_depth {
                    continue;
                }
                if current.depth >= MAX_SEARCH_DEPTH {
                    truncated = true;
                    continue;
                }
                stack.push(Frame {
                    abs_path: child_abs,
                    rel_path: child_rel,
                    depth: current.depth + 1,
                });
                continue;
            }
            if !ft.is_file() || should_skip_file_name(name) {
                continue;
            }
            collected.push(Collected {
                rel_path: child_rel,
                kind: "file",
            });
        }
    }

    let mut scored: Vec<(i32, String, &'static str)> = collected
        .into_iter()
        .filter_map(|item| {
            let score = score_workspace_file(&item.rel_path, &needle);
            (score > 0).then_some((score, item.rel_path, item.kind))
        })
        .collect();
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.len().cmp(&b.1.len()))
            .then_with(|| a.1.cmp(&b.1))
    });
    let total_ranked = scored.len();
    let files: Vec<Value> = scored
        .into_iter()
        .take(limit)
        .map(|(_, rel_path, kind)| {
            let name = rel_path.rsplit('/').next().unwrap_or(&rel_path).to_owned();
            json!({
                "relPath": rel_path,
                "name": name,
                "kind": kind,
            })
        })
        .collect();

    json!({
        "ok": true,
        "status": "ok",
        "files": files,
        "visited": visited,
        "truncated": truncated || !stack.is_empty() || total_ranked > limit,
        "workspacePath": raw_root,
    })
}

// ---------------------------------------------------------------------------
// Public RPC Handlers
// ---------------------------------------------------------------------------

pub(crate) async fn handle_list(ctx: &ServerContext) -> Result<Value, RpcError> {
    let home = ctx.config.data_home.clone();
    tokio::task::spawn_blocking(move || {
        let settings = read_settings(&home)?;
        let workspaces = configured_workspaces(&home, &settings)?;
        let active = settings
            .get("activeWorkspace")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| Value::String(s.to_owned()))
            .unwrap_or(Value::Null);
        Ok(json!({
            "workspaces": workspaces,
            "activeWorkspace": active,
        }))
    })
    .await
    .map_err(|_| RpcError::internal_error("workspace list task failed"))?
}

pub(crate) async fn handle_ensure_default(ctx: &ServerContext) -> Result<Value, RpcError> {
    let home = ctx.config.data_home.clone();
    tokio::task::spawn_blocking(move || {
        let settings = read_settings(&home)?;
        let workspaces = configured_workspaces(&home, &settings)?;
        if let Some(active) = settings
            .get("activeWorkspace")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            && Path::new(active).exists()
        {
            let existing_id = workspaces
                .iter()
                .find(|w| w.get("path").and_then(Value::as_str) == Some(active))
                .and_then(|w| w.get("id").and_then(Value::as_str))
                .map(str::to_owned);
            let id = match existing_id {
                Some(id) => Some(id),
                None => ProjectRegistry::new(&home)
                    .register(active, None)
                    .ok()
                    .map(|e| e.workspace_id),
            };
            return Ok(json!({
                "id": id,
                "path": active,
                "name": path_basename(active),
                "created": false,
            }));
        }
        Ok(json!({
            "id": Value::Null,
            "path": Value::Null,
            "name": "",
            "created": false,
        }))
    })
    .await
    .map_err(|_| RpcError::internal_error("workspace ensure_default task failed"))?
}

pub(crate) async fn handle_preview_default(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let home = ctx.config.data_home.clone();
    let custom_default = params
        .get("defaultPath")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from);
    tokio::task::spawn_blocking(move || {
        let settings = read_settings(&home)?;
        if let Some(active) = settings
            .get("activeWorkspace")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            && Path::new(active).exists()
        {
            return Ok(json!({
                "path": active,
                "name": path_basename(active),
                "exists": true,
            }));
        }
        let default_dir = custom_default.unwrap_or_else(default_user_workspace_path);
        let default_str = default_dir.to_string_lossy().into_owned();
        Ok(json!({
            "path": default_str,
            "name": path_basename(&default_str),
            "exists": default_dir.exists(),
        }))
    })
    .await
    .map_err(|_| RpcError::internal_error("workspace preview_default task failed"))?
}

pub(crate) async fn handle_add(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let Some(dir) = normalize_non_empty(params.get("path")) else {
        return Ok(Value::Null);
    };
    let home = ctx.config.data_home.clone();
    let dir_clone = dir.clone();
    let (reply, applied, next_settings, workspaces) = tokio::task::spawn_blocking(move || {
        let settings = read_settings(&home)?;
        let mut workspaces = configured_workspaces(&home, &settings)?;
        let name = path_basename(&dir_clone);
        if let Some(existing) = workspaces
            .iter()
            .find(|w| w.get("path").and_then(Value::as_str) == Some(dir_clone.as_str()))
        {
            let id = existing["id"].clone();
            let mut patch = Map::new();
            patch.insert("activeWorkspace".into(), Value::String(dir_clone.clone()));
            let (applied, next) = merge_settings_raw(&home, patch)?;
            return Ok((
                json!({
                    "id": id,
                    "path": dir_clone,
                    "name": name,
                    "existing": true,
                }),
                applied,
                next,
                workspaces,
            ));
        }

        let entry = ProjectRegistry::new(&home)
            .register(&dir_clone, None)
            .map_err(|e| RpcError::invalid_params(e.code))?;
        workspaces.push(json!({
            "id": entry.workspace_id,
            "path": dir_clone,
            "name": name,
            "addedAt": Utc::now().to_rfc3339(),
            "linkedFolders": [],
        }));
        let mut patch = Map::new();
        patch.insert("workspaces".into(), Value::Array(workspaces.clone()));
        patch.insert("activeWorkspace".into(), Value::String(dir_clone.clone()));
        let (applied, next) = merge_settings_raw(&home, patch)?;
        Ok((
            json!({
                "id": entry.workspace_id,
                "path": dir_clone,
                "name": name,
                "existing": false,
            }),
            applied,
            next,
            workspaces,
        ))
    })
    .await
    .map_err(|_| RpcError::internal_error("workspace add task failed"))??;

    notify_workspaces_and_settings(ctx, applied, &next_settings, &workspaces, Some(&dir)).await;
    Ok(reply)
}

pub(crate) async fn handle_set_active(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let active = normalize_non_empty(params.get("path"));
    let home = ctx.config.data_home.clone();
    let active_clone = active.clone();
    let (applied, next_settings, workspaces) = tokio::task::spawn_blocking(move || {
        let mut patch = Map::new();
        patch.insert(
            "activeWorkspace".into(),
            active_clone
                .as_ref()
                .map(|s| Value::String(s.clone()))
                .unwrap_or(Value::Null),
        );
        let (applied, next) = merge_settings_raw(&home, patch)?;
        let workspaces = configured_workspaces(&home, &next)?;
        Ok::<_, RpcError>((applied, next, workspaces))
    })
    .await
    .map_err(|_| RpcError::internal_error("workspace set_active task failed"))??;

    notify_workspaces_and_settings(ctx, applied, &next_settings, &workspaces, active.as_deref())
        .await;
    Ok(json!({ "activeWorkspace": active }))
}

pub(crate) async fn handle_remove(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let target = normalize_non_empty(params.get("path")).unwrap_or_default();
    let home = ctx.config.data_home.clone();
    let (workspaces, active, applied, next_settings) = tokio::task::spawn_blocking(move || {
        let settings = read_settings(&home)?;
        let workspaces: Vec<Value> = configured_workspaces(&home, &settings)?
            .into_iter()
            .filter(|w| w.get("path").and_then(Value::as_str) != Some(target.as_str()))
            .collect();
        let current_active = settings
            .get("activeWorkspace")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let next_active = if current_active.as_deref() == Some(target.as_str()) {
            None
        } else {
            current_active
        };
        let mut patch = Map::new();
        patch.insert("workspaces".into(), Value::Array(workspaces.clone()));
        patch.insert(
            "activeWorkspace".into(),
            next_active
                .as_ref()
                .map(|s| Value::String(s.clone()))
                .unwrap_or(Value::Null),
        );
        let (applied, next) = merge_settings_raw(&home, patch)?;
        Ok::<_, RpcError>((workspaces, next_active, applied, next))
    })
    .await
    .map_err(|_| RpcError::internal_error("workspace remove task failed"))??;

    notify_workspaces_and_settings(ctx, applied, &next_settings, &workspaces, active.as_deref())
        .await;
    Ok(json!({
        "workspaces": workspaces,
        "activeWorkspace": active,
    }))
}

pub(crate) async fn handle_update(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let Some(target) = normalize_non_empty(params.get("path")) else {
        return Ok(json!({ "ok": false, "reason": "missing-path" }));
    };
    let next_name_opt = normalize_non_empty(params.get("name"));
    let has_linked = params.get("linkedFolders").is_some();
    let linked_raw = params.get("linkedFolders").cloned();
    let home = ctx.config.data_home.clone();

    let result = tokio::task::spawn_blocking(move || {
        let settings = read_settings(&home)?;
        let mut workspaces = configured_workspaces(&home, &settings)?;
        let Some(idx) = workspaces
            .iter()
            .position(|w| w.get("path").and_then(Value::as_str) == Some(target.as_str()))
        else {
            return Ok::<_, RpcError>(None);
        };
        let mut current = workspaces[idx].as_object().cloned().unwrap_or_default();
        if let Some(name) = next_name_opt {
            current.insert("name".into(), Value::String(name));
        }
        if has_linked {
            let linked = normalize_linked_folders(linked_raw.as_ref(), &target);
            current.insert("linkedFolders".into(), Value::Array(linked));
        }
        current.remove("baseBranch");
        let updated = Value::Object(current);
        workspaces[idx] = updated.clone();
        let mut patch = Map::new();
        patch.insert("workspaces".into(), Value::Array(workspaces.clone()));
        let (applied, next) = merge_settings_raw(&home, patch)?;
        let active = next
            .get("activeWorkspace")
            .and_then(Value::as_str)
            .map(str::to_owned);
        Ok(Some((updated, applied, next, workspaces, active)))
    })
    .await
    .map_err(|_| RpcError::internal_error("workspace update task failed"))??;

    let Some((updated, applied, next_settings, workspaces, active)) = result else {
        return Ok(json!({ "ok": false, "reason": "not-found", "path": params["path"] }));
    };
    notify_workspaces_and_settings(ctx, applied, &next_settings, &workspaces, active.as_deref())
        .await;
    Ok(json!({ "ok": true, "workspace": updated }))
}

pub(crate) async fn handle_add_linked_folder(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let Some(target) = normalize_non_empty(params.get("path")) else {
        return Ok(json!({ "ok": false, "reason": "missing-path" }));
    };
    let dir_opt = normalize_non_empty(params.get("folderPath"));
    let home = ctx.config.data_home.clone();

    enum Outcome {
        Immediate(Value),
        Changed(Value, Map<String, Value>, Value, Vec<Value>, Option<String>),
    }

    let outcome = tokio::task::spawn_blocking(move || {
        let settings = read_settings(&home)?;
        let mut workspaces = configured_workspaces(&home, &settings)?;
        let Some(idx) = workspaces
            .iter()
            .position(|w| w.get("path").and_then(Value::as_str) == Some(target.as_str()))
        else {
            return Ok::<_, RpcError>(Outcome::Immediate(json!({
                "ok": false,
                "reason": "not-found",
                "path": target,
            })));
        };
        let Some(dir) = dir_opt else {
            return Ok(Outcome::Immediate(json!({
                "ok": false,
                "reason": "cancelled",
            })));
        };
        if dir == target {
            return Ok(Outcome::Immediate(json!({
                "ok": false,
                "reason": "is-primary",
                "path": dir,
            })));
        }
        let existing_linked = workspaces[idx]
            .get("linkedFolders")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if existing_linked
            .iter()
            .any(|f| f.get("path").and_then(Value::as_str) == Some(dir.as_str()))
        {
            return Ok(Outcome::Immediate(json!({
                "ok": true,
                "existing": true,
                "workspace": workspaces[idx],
            })));
        }
        if let Some(other) = workspaces
            .iter()
            .find(|w| w.get("path").and_then(Value::as_str) == Some(dir.as_str()))
        {
            return Ok(Outcome::Immediate(json!({
                "ok": false,
                "reason": "other-project-primary",
                "path": dir,
                "name": other.get("name").cloned().unwrap_or_else(|| json!("")),
            })));
        }
        let mut next_linked = existing_linked;
        next_linked.push(json!({
            "path": dir,
            "name": path_basename(&dir),
        }));
        if let Some(obj) = workspaces[idx].as_object_mut() {
            obj.insert("linkedFolders".into(), Value::Array(next_linked));
        }
        let updated = workspaces[idx].clone();
        let mut patch = Map::new();
        patch.insert("workspaces".into(), Value::Array(workspaces.clone()));
        let (applied, next) = merge_settings_raw(&home, patch)?;
        let active = next
            .get("activeWorkspace")
            .and_then(Value::as_str)
            .map(str::to_owned);
        Ok(Outcome::Changed(
            json!({
                "ok": true,
                "existing": false,
                "workspace": updated,
            }),
            applied,
            next,
            workspaces,
            active,
        ))
    })
    .await
    .map_err(|_| RpcError::internal_error("workspace add_linked_folder task failed"))??;

    match outcome {
        Outcome::Immediate(val) => Ok(val),
        Outcome::Changed(val, applied, next, workspaces, active) => {
            notify_workspaces_and_settings(ctx, applied, &next, &workspaces, active.as_deref())
                .await;
            Ok(val)
        }
    }
}

pub(crate) async fn handle_remove_linked_folder(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let Some(target) = normalize_non_empty(params.get("path")) else {
        return Ok(json!({ "ok": false, "reason": "missing-path" }));
    };
    let Some(linked_path) = normalize_non_empty(params.get("folderPath")) else {
        return Ok(json!({ "ok": false, "reason": "missing-path" }));
    };
    let home = ctx.config.data_home.clone();

    let result = tokio::task::spawn_blocking(move || {
        let settings = read_settings(&home)?;
        let mut workspaces = configured_workspaces(&home, &settings)?;
        let Some(idx) = workspaces
            .iter()
            .position(|w| w.get("path").and_then(Value::as_str) == Some(target.as_str()))
        else {
            return Ok::<_, RpcError>(None);
        };
        let next_linked: Vec<Value> = workspaces[idx]
            .get("linkedFolders")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|f| f.get("path").and_then(Value::as_str) != Some(linked_path.as_str()))
            .collect();
        if let Some(obj) = workspaces[idx].as_object_mut() {
            obj.insert("linkedFolders".into(), Value::Array(next_linked));
        }
        let updated = workspaces[idx].clone();
        let mut patch = Map::new();
        patch.insert("workspaces".into(), Value::Array(workspaces.clone()));
        let (applied, next) = merge_settings_raw(&home, patch)?;
        let active = next
            .get("activeWorkspace")
            .and_then(Value::as_str)
            .map(str::to_owned);
        Ok(Some((updated, applied, next, workspaces, active)))
    })
    .await
    .map_err(|_| RpcError::internal_error("workspace remove_linked_folder task failed"))??;

    let Some((updated, applied, next, workspaces, active)) = result else {
        return Ok(json!({ "ok": false, "reason": "not-found", "path": params["path"] }));
    };
    notify_workspaces_and_settings(ctx, applied, &next, &workspaces, active.as_deref()).await;
    Ok(json!({ "ok": true, "workspace": updated }))
}

pub(crate) async fn handle_set_primary(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let Some(target) = normalize_non_empty(params.get("path")) else {
        return Ok(json!({ "ok": false, "reason": "missing-path" }));
    };
    let Some(next_primary) = normalize_non_empty(params.get("folderPath")) else {
        return Ok(json!({ "ok": false, "reason": "missing-path" }));
    };
    let home = ctx.config.data_home.clone();

    enum Outcome {
        Immediate(Value),
        Changed(Value, Map<String, Value>, Value, Vec<Value>, Option<String>),
    }

    let outcome = tokio::task::spawn_blocking(move || {
        let settings = read_settings(&home)?;
        let mut workspaces = configured_workspaces(&home, &settings)?;
        let Some(idx) = workspaces
            .iter()
            .position(|w| w.get("path").and_then(Value::as_str) == Some(target.as_str()))
        else {
            return Ok::<_, RpcError>(Outcome::Immediate(json!({
                "ok": false,
                "reason": "not-found",
                "path": target,
            })));
        };
        if next_primary == target {
            return Ok(Outcome::Immediate(json!({
                "ok": true,
                "workspace": workspaces[idx],
            })));
        }
        let linked_list = workspaces[idx]
            .get("linkedFolders")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if !linked_list
            .iter()
            .any(|f| f.get("path").and_then(Value::as_str) == Some(next_primary.as_str()))
        {
            return Ok(Outcome::Immediate(json!({
                "ok": false,
                "reason": "not-linked",
                "path": next_primary,
            })));
        }
        if workspaces.iter().enumerate().any(|(i, w)| {
            i != idx && w.get("path").and_then(Value::as_str) == Some(next_primary.as_str())
        }) {
            return Ok(Outcome::Immediate(json!({
                "ok": false,
                "reason": "other-project-primary",
                "path": next_primary,
            })));
        }
        let workspace_id = workspaces[idx]
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let registry = ProjectRegistry::new(&home);
        match registry.update_path(&workspace_id, &next_primary) {
            Ok(Some(_)) => {}
            Ok(None) => {
                return Ok(Outcome::Immediate(json!({
                    "ok": false,
                    "reason": "not-found",
                    "path": next_primary,
                })));
            }
            Err(err) => {
                let reason = match err.code {
                    "BUILTIN_GLOBAL_BOT_PROTECTED" => "global-bot-protected",
                    "PROTECTED_PATH" => "protected-path",
                    "PATH_TAKEN" => "taken",
                    _ => "move-failed",
                };
                return Ok(Outcome::Immediate(json!({
                    "ok": false,
                    "reason": reason,
                    "path": next_primary,
                })));
            }
        }

        let mut next_linked = Vec::with_capacity(linked_list.len());
        next_linked.push(json!({
            "path": target,
            "name": path_basename(&target),
        }));
        for f in linked_list {
            if f.get("path").and_then(Value::as_str) != Some(next_primary.as_str()) {
                next_linked.push(f);
            }
        }
        if let Some(obj) = workspaces[idx].as_object_mut() {
            obj.insert("path".into(), Value::String(next_primary.clone()));
            obj.insert("linkedFolders".into(), Value::Array(next_linked));
        }
        let updated = workspaces[idx].clone();
        let current_active = settings
            .get("activeWorkspace")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let next_active = if current_active.as_deref() == Some(target.as_str()) {
            Some(next_primary.clone())
        } else {
            current_active
        };
        let mut patch = Map::new();
        patch.insert("workspaces".into(), Value::Array(workspaces.clone()));
        patch.insert(
            "activeWorkspace".into(),
            next_active
                .as_ref()
                .map(|s| Value::String(s.clone()))
                .unwrap_or(Value::Null),
        );
        let (applied, next) = merge_settings_raw(&home, patch)?;
        Ok(Outcome::Changed(
            json!({ "ok": true, "workspace": updated }),
            applied,
            next,
            workspaces,
            next_active,
        ))
    })
    .await
    .map_err(|_| RpcError::internal_error("workspace set_primary task failed"))??;

    match outcome {
        Outcome::Immediate(val) => Ok(val),
        Outcome::Changed(val, applied, next, workspaces, active) => {
            notify_workspaces_and_settings(ctx, applied, &next, &workspaces, active.as_deref())
                .await;
            Ok(val)
        }
    }
}

pub(crate) async fn handle_info(params: Value) -> Result<Value, RpcError> {
    let Some(ws_path) = normalize_non_empty(params.get("path")) else {
        return Ok(Value::Null);
    };
    tokio::task::spawn_blocking(move || {
        let p = PathBuf::from(&ws_path);
        let entries = read_project_index_sync(&p, false, true);
        entries.into_iter().next().unwrap_or_else(|| {
            json!({
                "name": path_basename(&ws_path),
                "absolutePath": ws_path,
            })
        })
    })
    .await
    .map_err(|_| RpcError::internal_error("workspace info task failed"))
}

pub(crate) async fn handle_search_files(params: Value) -> Result<Value, RpcError> {
    let ws_path = params
        .get("workspacePath")
        .or_else(|| params.get("path"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let query = match params.get("query") {
        None | Some(Value::Null) => Some(String::new()),
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => {
            return Ok(json!({
                "ok": false,
                "status": "invalid_path",
                "files": [],
                "error": "invalid_query",
            }));
        }
    };
    let limit = params
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| n as usize);
    let max_visited = params
        .get("maxVisited")
        .and_then(Value::as_u64)
        .map(|n| n as usize);
    let empty_depth = params
        .get("emptyDepth")
        .and_then(Value::as_u64)
        .map(|n| n as usize);
    tokio::task::spawn_blocking(move || {
        search_workspace_files_sync(
            ws_path.as_deref(),
            query.as_deref(),
            limit,
            max_visited,
            empty_depth,
        )
    })
    .await
    .map_err(|_| RpcError::internal_error("workspace search_files task failed"))
}

pub(crate) async fn handle_projects_list(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let ws_root_param = normalize_non_empty(params.get("workspaceRoot"))
        .or_else(|| normalize_non_empty(params.get("path")));
    let include_packages = params
        .get("includePackages")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let include_git = params
        .get("includeGit")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let home = ctx.config.data_home.clone();

    tokio::task::spawn_blocking(move || {
        let root = if let Some(r) = ws_root_param {
            PathBuf::from(r)
        } else {
            let settings = read_settings(&home).unwrap_or_else(|_| json!({}));
            if let Some(active) = settings
                .get("activeWorkspace")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                PathBuf::from(active)
            } else {
                home
            }
        };
        Value::Array(read_project_index_sync(
            &root,
            include_packages,
            include_git,
        ))
    })
    .await
    .map_err(|_| RpcError::internal_error("projects list task failed"))
}
