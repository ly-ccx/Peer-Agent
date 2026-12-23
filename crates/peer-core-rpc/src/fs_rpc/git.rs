use crate::{
    fs_rpc::{
        DEFAULT_MAX_TEXT_FILE_BYTES, clean_git_command, inside_path, normalize_lexical,
        path_to_slash_string,
        preview::{
            is_protected_path, is_valid_git_commit_oid, lookup_workspace_path, read_preview_bytes,
            read_preview_diff, resolve_bot_document_reference,
        },
        recover_existing_path, sender_key_from_params,
    },
    server::ServerContext,
};
use chrono::Utc;
use serde_json::{Map, Value, json};
use std::{
    collections::HashSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
};

const REPO_LIMIT: usize = 16;
const ENTRY_LIMIT: usize = 50;
const LOCAL_PREFIX: &str = "refs/heads/";
const REMOTE_PREFIX: &str = "refs/remotes/";
const MAX_BASES_BYTES: usize = 65_536;
const MAX_BASES_COUNT: usize = 32;

#[derive(Default)]
pub(crate) struct GitMutationLocks {
    active_common_dirs: Mutex<HashSet<PathBuf>>,
}

struct MutationGuard<'a> {
    locks: &'a GitMutationLocks,
    common_dir: PathBuf,
}

impl Drop for MutationGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.locks.active_common_dirs.lock() {
            guard.remove(&self.common_dir);
        }
    }
}

impl GitMutationLocks {
    fn try_acquire(&self, common_dir: PathBuf) -> Option<MutationGuard<'_>> {
        let mut guard = self
            .active_common_dirs
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard.contains(&common_dir) {
            return None;
        }
        guard.insert(common_dir.clone());
        Some(MutationGuard {
            locks: self,
            common_dir,
        })
    }
}

/// Safe Git ref validation for `git.*` (blocks flag injection, whitespace, `..`, `:`).
pub(crate) fn is_safe_git_ref(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 255 {
        return false;
    }
    if trimmed.starts_with('-')
        || trimmed.chars().any(char::is_whitespace)
        || trimmed.contains("..")
        || trimmed.contains(':')
    {
        return false;
    }
    trimmed.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(b, b'.' | b'_' | b'/' | b'@' | b'~' | b'^' | b'+' | b'-')
    })
}

/// Safe Git ref validation for `project.git.*` (blocks Git flag injection and unsafe ref shapes).
pub(crate) fn is_safe_project_ref(value: &str) -> bool {
    if value.is_empty() || value.len() > 255 {
        return false;
    }
    if value.starts_with('-')
        || value.starts_with('/')
        || value.contains("..")
        || value.contains("@{")
    {
        return false;
    }
    !value.chars().any(|c| {
        c.is_whitespace()
            || (c as u32) <= 0x1f
            || (c as u32) == 0x7f
            || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
    })
}

fn is_scope_key(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value != "."
        && value != ".."
        && !value
            .chars()
            .any(|c| matches!(c, '/' | '\\') || (c as u32) <= 0x1f || (c as u32) == 0x7f)
}

fn is_child_repo_key(value: &str) -> bool {
    is_scope_key(value) && !value.starts_with('.') && value != "node_modules"
}

fn null_device() -> &'static str {
    if cfg!(windows) { "NUL" } else { "/dev/null" }
}

/// Strips Windows verbatim (`\\?\` / `\\?\UNC\`) prefixes before passing paths to
/// `git` CLI arguments or environment variables (`--git-dir`, `--work-tree`,
/// `GIT_COMMON_DIR`, `current_dir`). Git for Windows' `has_dos_drive_prefix()`
/// checks `isalpha(path[0]) && path[1] == ':'`, which fails on `\\?\C:\...`
/// verbatim paths produced by `std::fs::canonicalize`.
pub(crate) fn strip_windows_verbatim_prefix(raw: &str) -> String {
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{unc}");
    }
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        let bytes = rest.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return rest.to_owned();
        }
    }
    raw.to_owned()
}

pub(crate) fn git_cli_path(path: &Path) -> String {
    strip_windows_verbatim_prefix(&path.to_string_lossy())
}

pub(crate) fn git_cwd_path(path: &Path) -> PathBuf {
    let stripped = git_cli_path(path);
    // Keep verbatim prefix only if the normalized Windows path approaches MAX_PATH.
    if cfg!(windows) && stripped.len() >= 248 {
        path.to_path_buf()
    } else {
        PathBuf::from(stripped)
    }
}

struct GitRunOutput {
    code: i32,
    stdout: String,
    stderr: String,
}

fn build_project_git_command(
    cwd: &Path,
    args: &[String],
    git_dir: Option<&Path>,
    common_dir: Option<&Path>,
    writing: bool,
) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(git_cwd_path(cwd));
    for (k, _) in std::env::vars() {
        if k.to_ascii_uppercase().starts_with("GIT_") {
            cmd.env_remove(&k);
        }
    }
    cmd.env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("LC_ALL", "C")
        .env("LANG", "C");
    if let Some(cd) = common_dir {
        cmd.env("GIT_COMMON_DIR", git_cli_path(cd));
    }

    cmd.args([
        "--no-pager",
        "-c",
        "core.fsmonitor=false",
        "-c",
        &format!("core.hooksPath={}", null_device()),
        "-c",
        "gc.auto=0",
        "-c",
        "maintenance.auto=false",
        "-c",
        "submodule.recurse=false",
    ]);
    if !writing {
        cmd.arg("--no-optional-locks");
    }
    if let Some(gd) = git_dir {
        cmd.arg(format!("--git-dir={}", git_cli_path(gd)));
        cmd.arg(format!("--work-tree={}", git_cli_path(cwd)));
    }
    cmd.args(args);
    cmd
}

fn run_project_git(
    cwd: &Path,
    args: &[String],
    git_dir: Option<&Path>,
    common_dir: Option<&Path>,
    writing: bool,
    stdin_bytes: Option<&[u8]>,
) -> Result<GitRunOutput, String> {
    let mut cmd = build_project_git_command(cwd, args, git_dir, common_dir, writing);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    if stdin_bytes.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }

    let mut child = cmd.spawn().map_err(|_| "git_unavailable".to_owned())?;
    if let Some(input) = stdin_bytes
        && let Some(mut stdin) = child.stdin.take()
    {
        let _ = stdin.write_all(input);
    }
    let output = child
        .wait_with_output()
        .map_err(|_| "git_unavailable".to_owned())?;
    let code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout)
        .trim_end_matches(['\r', '\n'])
        .to_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    Ok(GitRunOutput {
        code,
        stdout,
        stderr,
    })
}

fn run_project_git_raw_stdout(
    cwd: &Path,
    args: &[String],
    git_dir: Option<&Path>,
    common_dir: Option<&Path>,
    writing: bool,
) -> Result<(i32, Vec<u8>, String), String> {
    let mut cmd = build_project_git_command(cwd, args, git_dir, common_dir, writing);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = cmd.output().map_err(|_| "git_unavailable".to_owned())?;
    Ok((
        output.status.code().unwrap_or(-1),
        output.stdout,
        String::from_utf8_lossy(&output.stderr).to_string(),
    ))
}

fn optional_project_git(repo: &ProbedRepo, args: &[String]) -> Result<Option<String>, String> {
    let out = run_project_git(
        &repo.directory,
        args,
        Some(&repo.git_dir),
        Some(&repo.common_dir),
        false,
        None,
    )?;
    if out.code == 0 {
        Ok(Some(out.stdout))
    } else if out.code == 1 || out.code == 128 {
        Ok(None)
    } else {
        Err(classify_git_stderr(&out.stderr))
    }
}

fn classify_git_stderr(stderr: &str) -> String {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("would be overwritten")
        || lower.contains("would be removed")
        || lower.contains("local changes")
        || lower.contains("needs merge")
        || lower.contains("resolve your current index")
        || lower.contains("unmerged")
    {
        return "worktree_conflict".to_owned();
    }
    if lower.contains("already checked out") || lower.contains("already used by worktree") {
        return "branch_in_use".to_owned();
    }
    if lower.contains("already exists") {
        return "branch_exists".to_owned();
    }
    "git_unavailable".to_owned()
}

fn resolve_repo_root(workspace_root: &Path) -> Option<PathBuf> {
    if !workspace_root.is_absolute() || !workspace_root.exists() {
        return None;
    }
    let out = clean_git_command(workspace_root)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let root = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if root.is_empty() {
        None
    } else {
        Some(PathBuf::from(root))
    }
}

fn run_git_diff_cmd(
    repo_root: &Path,
    args: &[&str],
    allow_no_index_exit1: bool,
) -> Result<String, String> {
    let mut full_args: Vec<&str> = Vec::with_capacity(args.len() + 4);
    if args.first() == Some(&"diff") {
        full_args.extend(["diff", "--no-ext-diff", "--no-textconv", "--no-color"]);
        full_args.extend(&args[1..]);
    } else {
        full_args.extend(args);
    }
    let out = clean_git_command(repo_root)
        .args(&full_args)
        .output()
        .map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    if out.status.success() {
        return Ok(stdout);
    }
    if allow_no_index_exit1 && out.status.code() == Some(1) && !stdout.is_empty() {
        return Ok(stdout);
    }
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    Err(if stderr.is_empty() {
        format!("git exited with status {:?}", out.status.code())
    } else {
        stderr
    })
}

// ---------------------------------------------------------------------------
// 1. `git.diff`, `git.diff_range`, `git.list_branches`, `git.create_branch`
// ---------------------------------------------------------------------------

pub(crate) fn handle_git_diff(ctx: &ServerContext, params: &Value) -> Value {
    let comparison = match params.get("comparison").filter(|v| !v.is_null()) {
        None => None,
        Some(Value::String(s)) if s == "working" || s == "staged" => Some(s.as_str()),
        _ => {
            return json!({
                "ok": false,
                "status": "invalid_path",
                "diffText": "",
                "error": "invalid_comparison",
            });
        }
    };

    if let Some(doc_ref) = params.get("documentReference").filter(|v| !v.is_null()) {
        if doc_ref.get("revision").is_some_and(|v| !v.is_null()) {
            return json!({
                "ok": false,
                "status": "invalid_path",
                "diffText": "",
                "error": "historical_document_not_live_diff",
            });
        }
        let mut ref_with_kind = doc_ref.clone();
        if let Some(obj) = ref_with_kind.as_object_mut() {
            obj.insert("kind".into(), json!("file"));
        }
        let resolved = if let Some(token) = params.get("previewToken").and_then(Value::as_str) {
            let sender_key = sender_key_from_params(params);
            ctx.fs_service()
                .previews
                .resolve(ctx, &sender_key, &ref_with_kind, token)
        } else {
            resolve_bot_document_reference(ctx, &ref_with_kind)
        };
        let resolved = match resolved {
            Ok(r) => r,
            Err(err) => {
                let mut out = err.to_json();
                out["diffText"] = json!("");
                return out;
            }
        };
        if resolved.preview_source.is_some() {
            let Some(file_id) = resolved.expected_file_id else {
                return json!({ "ok": false, "status": "scope_denied", "diffText": "" });
            };
            let working =
                match read_preview_bytes(&resolved.target, file_id, DEFAULT_MAX_TEXT_FILE_BYTES) {
                    Ok(b) => b,
                    Err(status) => {
                        return json!({ "ok": false, "status": status, "diffText": "" });
                    }
                };
            let mut result = read_preview_diff(
                &resolved.target,
                &working,
                comparison,
                DEFAULT_MAX_TEXT_FILE_BYTES,
            );
            // Re-verify preview token still valid after diff.
            if let Some(token) = params.get("previewToken").and_then(Value::as_str) {
                let sender_key = sender_key_from_params(params);
                if let Err(err) =
                    ctx.fs_service()
                        .previews
                        .resolve(ctx, &sender_key, &ref_with_kind, token)
                {
                    return json!({ "ok": false, "status": err.status, "diffText": "" });
                }
            }
            result["resolvedPath"] = json!(resolved.target.to_string_lossy().to_string());
            return result;
        }
        let target_dir = resolved
            .target
            .parent()
            .unwrap_or(&resolved.root)
            .to_string_lossy()
            .to_string();
        let mut inner = git_diff_direct(
            ctx,
            &resolved.target,
            Some(Path::new(&target_dir)),
            None,
            comparison,
            true,
        );
        inner["resolvedPath"] = json!(resolved.target.to_string_lossy().to_string());
        inner["resolvedFrom"] = json!(resolved.root.to_string_lossy().to_string());
        return inner;
    }

    let Some(abs_str) = params
        .get("absPath")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return json!({
            "ok": false,
            "status": "invalid_path",
            "diffText": "",
            "error": "invalid_path",
        });
    };
    let abs_path = Path::new(abs_str);
    if !abs_path.is_absolute() {
        return json!({
            "ok": false,
            "status": "invalid_path",
            "diffText": "",
            "error": "not_absolute",
        });
    }
    let rel_path = params.get("relPath").and_then(Value::as_str);
    let workspace_root = params
        .get("workspaceRoot")
        .and_then(Value::as_str)
        .map(Path::new);
    let recovered = match recover_existing_path(ctx, abs_path, rel_path, workspace_root, false) {
        Ok(r) => r,
        Err((status, err)) => {
            return json!({
                "ok": false,
                "status": status,
                "diffText": "",
                "error": err,
            });
        }
    };
    git_diff_direct(
        ctx,
        &recovered.target,
        workspace_root,
        recovered.resolved_from.as_deref(),
        comparison,
        false,
    )
}

fn git_diff_direct(
    ctx: &ServerContext,
    target: &Path,
    workspace_root: Option<&Path>,
    resolved_from: Option<&Path>,
    comparison: Option<&str>,
    already_checked: bool,
) -> Value {
    if !already_checked
        && (is_protected_path(target, &ctx.config.data_home, None)
            || fs::canonicalize(target)
                .is_ok_and(|c| is_protected_path(&c, &ctx.config.data_home, None)))
    {
        return json!({ "ok": false, "status": "sensitive_path", "diffText": "" });
    }
    let cwd = resolved_from
        .filter(|p| p.exists())
        .or_else(|| workspace_root.filter(|p| p.exists()))
        .or_else(|| target.parent())
        .unwrap_or(target);

    let Some(repo_root) = resolve_repo_root(cwd) else {
        return json!({
            "ok": false,
            "status": "not_git_repo",
            "diffText": "",
            "error": "not_a_git_repository",
        });
    };
    let canon_repo = fs::canonicalize(&repo_root).unwrap_or_else(|_| repo_root.clone());
    let canon_target = fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    let repo_rel = canon_target
        .strip_prefix(&canon_repo)
        .or_else(|_| target.strip_prefix(&repo_root))
        .map(path_to_slash_string)
        .unwrap_or_else(|_| path_to_slash_string(target));
    let literal_path = format!(":(literal){repo_rel}");

    let tracked = clean_git_command(&repo_root)
        .args(["ls-files", "--error-unmatch", "--", &literal_path])
        .output()
        .is_ok_and(|o| o.status.success());

    let add_resolved_from = |val: &mut Value| {
        if let Some(rf) = resolved_from {
            val["resolvedFrom"] = json!(rf.to_string_lossy().to_string());
        }
    };

    if !tracked {
        if comparison == Some("staged") {
            let mut out = json!({ "ok": true, "status": "no_changes", "diffText": "" });
            add_resolved_from(&mut out);
            return out;
        }
        let target_str = target.to_string_lossy().to_string();
        return match run_git_diff_cmd(
            &repo_root,
            &["diff", "--no-index", "--", null_device(), &target_str],
            true,
        ) {
            Ok(diff_text) => {
                let status = if diff_text.trim().is_empty() {
                    "no_changes"
                } else {
                    "untracked"
                };
                let mut out = json!({ "ok": true, "status": status, "diffText": diff_text });
                add_resolved_from(&mut out);
                out
            }
            Err(err) => json!({ "ok": false, "status": "error", "diffText": "", "error": err }),
        };
    }

    if comparison == Some("staged") {
        return match run_git_diff_cmd(
            &repo_root,
            &["diff", "--staged", "--", &literal_path],
            false,
        ) {
            Ok(diff_text) => {
                let status = if diff_text.trim().is_empty() {
                    "no_changes"
                } else {
                    "staged"
                };
                let mut out = json!({ "ok": true, "status": status, "diffText": diff_text });
                add_resolved_from(&mut out);
                out
            }
            Err(err) => json!({ "ok": false, "status": "error", "diffText": "", "error": err }),
        };
    }

    match run_git_diff_cmd(&repo_root, &["diff", "--", &literal_path], false) {
        Ok(diff_text) if !diff_text.trim().is_empty() => {
            let mut out = json!({ "ok": true, "status": "modified", "diffText": diff_text });
            add_resolved_from(&mut out);
            return out;
        }
        Err(err) => {
            return json!({ "ok": false, "status": "error", "diffText": "", "error": err });
        }
        Ok(_) => {}
    }
    if comparison == Some("working") {
        let mut out = json!({ "ok": true, "status": "no_changes", "diffText": "" });
        add_resolved_from(&mut out);
        return out;
    }

    match run_git_diff_cmd(
        &repo_root,
        &["diff", "--staged", "--", &literal_path],
        false,
    ) {
        Ok(diff_text) if !diff_text.trim().is_empty() => {
            let mut out = json!({ "ok": true, "status": "staged", "diffText": diff_text });
            add_resolved_from(&mut out);
            return out;
        }
        Err(err) => {
            return json!({ "ok": false, "status": "error", "diffText": "", "error": err });
        }
        Ok(_) => {}
    }

    if let Ok(diff_text) = run_git_diff_cmd(
        &repo_root,
        &["diff", "HEAD~1", "HEAD", "--", &literal_path],
        false,
    ) && !diff_text.trim().is_empty()
    {
        let mut out = json!({ "ok": true, "status": "last_commit", "diffText": diff_text });
        add_resolved_from(&mut out);
        return out;
    }

    let mut out = json!({ "ok": true, "status": "no_changes", "diffText": "" });
    add_resolved_from(&mut out);
    out
}

pub(crate) fn handle_git_diff_range(ctx: &ServerContext, params: &Value) -> Value {
    let mut scoped_root: Option<PathBuf> = None;
    let mut workspace_root_buf: Option<PathBuf> = params
        .get("workspaceRoot")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);

    if let Some(doc_ref) = params.get("documentReference").filter(|v| !v.is_null()) {
        let mut ref_with_kind = doc_ref.clone();
        if let Some(obj) = ref_with_kind.as_object_mut() {
            obj.insert("kind".into(), json!("directory"));
        }
        match resolve_bot_document_reference(ctx, &ref_with_kind) {
            Ok(resolved) => {
                scoped_root = Some(resolved.target.clone());
                workspace_root_buf = Some(resolved.target);
            }
            Err(err) => {
                return json!({
                    "ok": false,
                    "status": "error",
                    "diffText": "",
                    "error": err.status,
                });
            }
        }
    }

    let comparison = match params.get("comparison").filter(|v| !v.is_null()) {
        None => None,
        Some(Value::String(s)) if s == "working" || s == "staged" => Some(s.as_str()),
        _ => {
            return json!({
                "ok": false,
                "status": "invalid_ref",
                "diffText": "",
                "error": "invalid_comparison",
            });
        }
    };

    let Some(from_ref_raw) = params.get("fromRef").and_then(Value::as_str) else {
        return json!({
            "ok": false,
            "status": "invalid_ref",
            "diffText": "",
            "error": "invalid_ref",
        });
    };
    if !is_safe_git_ref(from_ref_raw) {
        return json!({
            "ok": false,
            "status": "invalid_ref",
            "diffText": "",
            "error": "invalid_ref",
        });
    }
    let from_ref = from_ref_raw.trim();
    let end_ref = params
        .get("toRef")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(to) = end_ref
        && !is_safe_git_ref(to)
    {
        return json!({
            "ok": false,
            "status": "invalid_ref",
            "diffText": "",
            "error": "invalid_ref",
        });
    }

    let Some(ws_root) = workspace_root_buf.as_deref() else {
        return json!({
            "ok": false,
            "status": "not_git_repo",
            "diffText": "",
            "error": "not_a_git_repository",
        });
    };
    let Some(repo_root) = resolve_repo_root(ws_root) else {
        return json!({
            "ok": false,
            "status": "not_git_repo",
            "diffText": "",
            "error": "not_a_git_repository",
        });
    };
    let canon_repo = fs::canonicalize(&repo_root).unwrap_or_else(|_| repo_root.clone());

    let mut resolved_base = from_ref.to_owned();
    let mut resolved_end = end_ref.map(str::to_owned);
    if scoped_root.is_some() && comparison.is_none() {
        let base_arg = format!("{from_ref}^{{commit}}");
        match clean_git_command(&repo_root)
            .args(["rev-parse", "--verify", &base_arg])
            .output()
        {
            Ok(o) if o.status.success() => {
                resolved_base = String::from_utf8_lossy(&o.stdout).trim().to_owned();
            }
            _ => {
                return json!({
                    "ok": false,
                    "status": "invalid_ref",
                    "diffText": "",
                    "error": "revision_unavailable",
                });
            }
        }
        if let Some(to) = end_ref {
            let end_arg = format!("{to}^{{commit}}");
            match clean_git_command(&repo_root)
                .args(["rev-parse", "--verify", &end_arg])
                .output()
            {
                Ok(o) if o.status.success() => {
                    resolved_end = Some(String::from_utf8_lossy(&o.stdout).trim().to_owned());
                }
                _ => {
                    return json!({
                        "ok": false,
                        "status": "invalid_ref",
                        "diffText": "",
                        "error": "revision_unavailable",
                    });
                }
            }
        }
    }

    let scope_rel = if let Some(ref sroot) = scoped_root {
        if !inside_path(&canon_repo, sroot) {
            return json!({
                "ok": false,
                "status": "error",
                "diffText": "",
                "error": "scope_denied",
            });
        }
        Some(
            sroot
                .strip_prefix(&canon_repo)
                .map(path_to_slash_string)
                .unwrap_or_default(),
        )
    } else {
        None
    };

    let mut args: Vec<String> = vec![
        "diff".into(),
        "--no-ext-diff".into(),
        "--no-textconv".into(),
        "--no-color".into(),
    ];
    if comparison == Some("staged") {
        args.push("--staged".into());
    } else if comparison.is_none() {
        args.push(resolved_base.clone());
        if let Some(ref end) = resolved_end {
            args.push(end.clone());
        }
    }
    if let Some(ref rel) = scope_rel {
        args.push("--".into());
        if rel.is_empty() {
            args.push(".".into());
        } else {
            args.push(format!(":(literal){rel}"));
        }
    }

    let mut untracked: Option<Vec<String>> = None;
    let mut untracked_truncated = false;
    if let Some(ref rel) = scope_rel
        && comparison == Some("working")
    {
        let pathspec = if rel.is_empty() {
            ".".to_owned()
        } else {
            format!(":(literal){rel}")
        };
        if let Ok(listed) = clean_git_command(&repo_root)
            .args([
                "ls-files",
                "--others",
                "--exclude-standard",
                "-z",
                "--",
                &pathspec,
            ])
            .output()
            && listed.status.success()
        {
            let names: Vec<String> = listed
                .stdout
                .split(|b| *b == 0)
                .filter(|s| !s.is_empty())
                .map(|s| String::from_utf8_lossy(s).to_string())
                .collect();
            untracked_truncated = names.len() > 512;
            untracked = Some(
                names
                    .into_iter()
                    .take(512)
                    .map(|name| repo_root.join(name).to_string_lossy().to_string())
                    .collect(),
            );
        }
    }

    let out = match clean_git_command(&repo_root).args(&args).output() {
        Ok(o) if o.status.success() => o,
        Ok(o) => {
            let err = String::from_utf8_lossy(&o.stderr).trim().to_owned();
            return json!({
                "ok": false,
                "status": "error",
                "diffText": "",
                "error": if err.is_empty() { "git_diff_failed".to_owned() } else { err },
                "fromRef": from_ref,
                "toRef": end_ref,
            });
        }
        Err(e) => {
            return json!({
                "ok": false,
                "status": "error",
                "diffText": "",
                "error": e.to_string(),
                "fromRef": from_ref,
                "toRef": end_ref,
            });
        }
    };

    let diff_text = String::from_utf8_lossy(&out.stdout).to_string();
    let status = if diff_text.trim().is_empty() {
        "no_changes"
    } else {
        "ok"
    };
    let mut res = json!({
        "ok": true,
        "status": status,
        "diffText": diff_text,
        "fromRef": resolved_base,
        "toRef": resolved_end,
        "workspaceRoot": repo_root.to_string_lossy().to_string(),
    });
    if let Some(sroot) = scoped_root {
        res["resolvedPath"] = json!(sroot.to_string_lossy().to_string());
    }
    if let Some(list) = untracked {
        res["untracked"] = json!(list);
        res["untrackedTruncated"] = json!(untracked_truncated);
    }
    res
}

fn parse_git_ref_lines(stdout: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
            out.push(trimmed.to_owned());
        }
    }
    out
}

pub(crate) fn handle_git_list_branches(params: &Value) -> Value {
    let Some(ws_str) = params.get("workspaceRoot").and_then(Value::as_str) else {
        return json!({
            "ok": false,
            "branches": [],
            "localBranches": [],
            "remoteBranches": [],
            "current": null,
            "error": "not_a_git_repository",
        });
    };
    let Some(repo_root) = resolve_repo_root(Path::new(ws_str)) else {
        return json!({
            "ok": false,
            "branches": [],
            "localBranches": [],
            "remoteBranches": [],
            "current": null,
            "error": "not_a_git_repository",
        });
    };

    let current_out = match clean_git_command(&repo_root)
        .args(["branch", "--show-current"])
        .output()
    {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_owned(),
        Ok(o) => {
            return json!({
                "ok": false,
                "branches": [],
                "localBranches": [],
                "remoteBranches": [],
                "current": null,
                "error": String::from_utf8_lossy(&o.stderr).trim().to_owned(),
            });
        }
        Err(e) => {
            return json!({
                "ok": false,
                "branches": [],
                "localBranches": [],
                "remoteBranches": [],
                "current": null,
                "error": e.to_string(),
            });
        }
    };
    let local_out = match clean_git_command(&repo_root)
        .args(["for-each-ref", "--format=%(refname:short)", "refs/heads"])
        .output()
    {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).to_string(),
        _ => String::new(),
    };
    let remote_out = match clean_git_command(&repo_root)
        .args(["for-each-ref", "--format=%(refname:short)", "refs/remotes"])
        .output()
    {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).to_string(),
        _ => String::new(),
    };

    let current = if current_out.is_empty() {
        None
    } else {
        Some(current_out)
    };
    let local_branches = parse_git_ref_lines(&local_out);
    let remote_branches: Vec<String> = parse_git_ref_lines(&remote_out)
        .into_iter()
        .filter(|name| !name.ends_with("/HEAD"))
        .collect();
    let mut seen = HashSet::new();
    let mut branches = Vec::new();
    for b in local_branches.iter().chain(remote_branches.iter()) {
        if seen.insert(b.clone()) {
            branches.push(b.clone());
        }
    }

    json!({
        "ok": true,
        "branches": branches,
        "localBranches": local_branches,
        "remoteBranches": remote_branches,
        "current": current,
        "repoRoot": repo_root.to_string_lossy().to_string(),
    })
}

pub(crate) fn handle_git_create_branch(params: &Value) -> Value {
    let branch_name = params
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if !is_safe_git_ref(branch_name) {
        return json!({
            "ok": false,
            "status": "invalid_name",
            "current": null,
            "error": "invalid_branch_name",
        });
    }
    let from_ref = params
        .get("startPoint")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if !from_ref.is_empty() && !is_safe_git_ref(from_ref) {
        return json!({
            "ok": false,
            "status": "invalid_ref",
            "current": null,
            "error": "invalid_ref",
        });
    }

    let push = params.get("push").and_then(Value::as_bool) == Some(true);
    let mut push_remote = String::new();
    let mut push_branch = String::new();
    if push {
        push_remote = params
            .get("upstreamRemote")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        push_branch = params
            .get("upstreamBranch")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        if push_branch.is_empty() {
            push_branch = branch_name.to_owned();
        }
        if !push_remote.is_empty() && !is_safe_git_ref(&push_remote) {
            return json!({
                "ok": false,
                "status": "invalid_name",
                "current": null,
                "error": "invalid_upstream",
            });
        }
        if !is_safe_git_ref(&push_branch) {
            return json!({
                "ok": false,
                "status": "invalid_name",
                "current": null,
                "error": "invalid_upstream",
            });
        }
    }

    let Some(ws_str) = params.get("workspaceRoot").and_then(Value::as_str) else {
        return json!({
            "ok": false,
            "status": "not_git_repo",
            "current": null,
            "error": "not_a_git_repository",
        });
    };
    let Some(repo_root) = resolve_repo_root(Path::new(ws_str)) else {
        return json!({
            "ok": false,
            "status": "not_git_repo",
            "current": null,
            "error": "not_a_git_repository",
        });
    };

    let mut args = vec!["branch", "--", branch_name];
    if !from_ref.is_empty() {
        args.push(from_ref);
    }
    let out = match clean_git_command(&repo_root).args(&args).output() {
        Ok(o) => o,
        Err(e) => {
            return json!({
                "ok": false,
                "status": "error",
                "current": null,
                "error": e.to_string(),
            });
        }
    };
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        let already_exists = msg.to_ascii_lowercase().contains("already exists");
        return json!({
            "ok": false,
            "status": if already_exists { "already_exists" } else { "error" },
            "current": null,
            "error": if already_exists { "branch_already_exists".to_owned() } else { msg },
        });
    }

    let current = clean_git_command(&repo_root)
        .args(["branch", "--show-current"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .filter(|s| !s.is_empty());

    let (pushed, push_error) = if push {
        push_git_branch(&repo_root, branch_name, &push_remote, &push_branch)
    } else {
        (false, None)
    };

    json!({
        "ok": true,
        "status": "created",
        "name": branch_name,
        "current": current,
        "repoRoot": repo_root.to_string_lossy().to_string(),
        "pushed": pushed,
        "pushError": push_error,
    })
}

fn push_git_branch(
    repo_root: &Path,
    local_branch: &str,
    remote_name: &str,
    remote_branch: &str,
) -> (bool, Option<String>) {
    let remote_out = match clean_git_command(repo_root).args(["remote"]).output() {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).to_string(),
        Ok(o) => {
            return (
                false,
                Some(String::from_utf8_lossy(&o.stderr).trim().to_owned()),
            );
        }
        Err(e) => return (false, Some(e.to_string())),
    };
    let remotes: Vec<String> = remote_out
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    let chosen = if !remote_name.is_empty() {
        remotes.iter().find(|r| r.as_str() == remote_name).cloned()
    } else {
        remotes.first().cloned()
    };
    let Some(remote) = chosen else {
        return (false, Some("no_remote".to_owned()));
    };
    let target_branch = if remote_branch.is_empty() {
        local_branch
    } else {
        remote_branch
    };
    let refspec = format!("{local_branch}:{target_branch}");
    match clean_git_command(repo_root)
        .args(["push", "-u", "--", &remote, &refspec])
        .output()
    {
        Ok(o) if o.status.success() => (true, None),
        Ok(o) => (
            false,
            Some(String::from_utf8_lossy(&o.stderr).trim().to_owned()),
        ),
        Err(e) => (false, Some(e.to_string())),
    }
}

// ---------------------------------------------------------------------------
// 2. `project.git.*` (6 channels: status, overview, branches, switch_branch,
//    create_branch, set_default_base) + `contains_document_worktree`
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct ProbedRepo {
    repo_key: String,
    name: String,
    directory: PathBuf,
    git_dir: PathBuf,
    common_dir: PathBuf,
}

fn probe_repo(root: &Path, directory: &Path, repo_key: String, name: String) -> Option<ProbedRepo> {
    let meta = fs::symlink_metadata(directory).ok()?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return None;
    }
    let canon_dir = fs::canonicalize(directory).ok()?;
    if canon_dir != directory || !inside_path(root, &canon_dir) {
        return None;
    }
    let marker = fs::symlink_metadata(canon_dir.join(".git")).ok()?;
    if !marker.is_dir() && !marker.is_file() {
        return None;
    }
    let out = run_project_git(
        &canon_dir,
        &[
            "rev-parse".into(),
            "--path-format=absolute".into(),
            "--show-toplevel".into(),
            "--absolute-git-dir".into(),
            "--git-common-dir".into(),
        ],
        None,
        None,
        false,
        None,
    )
    .ok()?;
    if out.code != 0 {
        return None;
    }
    let lines: Vec<&str> = out.stdout.lines().collect();
    if lines.len() < 3 {
        return None;
    }
    let resolve_abs = |raw: &str| {
        let p = Path::new(raw);
        let joined = if p.is_absolute() {
            p.to_path_buf()
        } else {
            canon_dir.join(p)
        };
        fs::canonicalize(joined).ok()
    };
    let worktree = resolve_abs(lines[0])?;
    let git_dir = resolve_abs(lines[1])?;
    let common_dir = resolve_abs(lines[2])?;
    if worktree != canon_dir || !inside_path(root, &git_dir) || !inside_path(root, &common_dir) {
        return None;
    }
    Some(ProbedRepo {
        repo_key,
        name,
        directory: canon_dir,
        git_dir,
        common_dir,
    })
}

fn discover_repos(root: &Path) -> Vec<ProbedRepo> {
    let root_name = root
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_owned)
        .unwrap_or_else(|| root.to_string_lossy().to_string());
    if let Some(single) = probe_repo(root, root, ".".to_owned(), root_name) {
        return vec![single];
    }
    let Ok(rd) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut children: Vec<String> = rd
        .flatten()
        .filter_map(|entry| {
            let ft = entry.file_type().ok()?;
            if !ft.is_dir() {
                return None;
            }
            let name = entry.file_name().to_str()?.to_owned();
            is_child_repo_key(&name).then_some(name)
        })
        .collect();
    children.sort();
    let mut matches = Vec::new();
    for name in children {
        if matches.len() >= REPO_LIMIT {
            break;
        }
        let child_dir = root.join(&name);
        if let Some(repo) = probe_repo(root, &child_dir, name.clone(), name) {
            matches.push(repo);
        }
    }
    matches
}

fn resolve_project_workspace_root(
    ctx: &ServerContext,
    workspace_id: &str,
) -> Result<PathBuf, &'static str> {
    if !is_scope_key(workspace_id) {
        return Err("invalid_workspace");
    }
    if let Some(profile) = ctx.project_host.host().profiles().read(workspace_id)
        && !profile.is_active()
    {
        return Err("invalid_workspace");
    }
    let ws_path = lookup_workspace_path(ctx, workspace_id).ok_or("invalid_workspace")?;
    let ws_str = ws_path.to_string_lossy();
    if !ws_path.is_absolute() || ws_str.contains(['\0', '\r', '\n']) {
        return Err("invalid_workspace");
    }
    let canon = fs::canonicalize(&ws_path).map_err(|_| "invalid_workspace")?;
    if !canon.is_dir() {
        return Err("invalid_workspace");
    }
    Ok(canon)
}

fn ref_label(full_ref: &str) -> String {
    full_ref
        .strip_prefix(LOCAL_PREFIX)
        .or_else(|| full_ref.strip_prefix(REMOTE_PREFIX))
        .unwrap_or(full_ref)
        .to_owned()
}

struct ListedRef {
    full_ref: String,
    name: String,
    kind: &'static str,
    committer_date: i64,
}

fn list_repo_refs(repo: &ProbedRepo) -> Result<Vec<ListedRef>, String> {
    let out = run_project_git(
        &repo.directory,
        &[
            "for-each-ref".into(),
            "--format=%(refname)\t%(committerdate:unix)\t%(symref)".into(),
            LOCAL_PREFIX.into(),
            REMOTE_PREFIX.into(),
        ],
        Some(&repo.git_dir),
        Some(&repo.common_dir),
        false,
        None,
    )?;
    if out.code != 0 {
        return Err(classify_git_stderr(&out.stderr));
    }
    let mut refs = Vec::new();
    for line in out.stdout.lines() {
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split('\t');
        let full = parts.next().unwrap_or("");
        let date_str = parts.next().unwrap_or("0");
        let symref = parts.next().unwrap_or("");
        if full.is_empty() || !symref.is_empty() {
            continue;
        }
        let kind = if full.starts_with(LOCAL_PREFIX) {
            "local"
        } else if full.starts_with(REMOTE_PREFIX) {
            "remote"
        } else {
            continue;
        };
        let committer_date = date_str.parse::<i64>().unwrap_or(0);
        refs.push(ListedRef {
            name: ref_label(full),
            full_ref: full.to_owned(),
            kind,
            committer_date,
        });
    }
    Ok(refs)
}

fn default_branch_ref(repo: &ProbedRepo) -> Result<Option<String>, String> {
    optional_project_git(
        repo,
        &[
            "symbolic-ref".into(),
            "--quiet".into(),
            format!("{REMOTE_PREFIX}origin/HEAD"),
        ],
    )
}

fn resolve_repo_commit(repo: &ProbedRepo, reference: &str) -> Result<Option<String>, String> {
    let arg = format!("{reference}^{{commit}}");
    let commit = optional_project_git(
        repo,
        &[
            "rev-parse".into(),
            "--verify".into(),
            "--quiet".into(),
            "--end-of-options".into(),
            arg,
        ],
    )?;
    Ok(commit.filter(|c| is_valid_git_commit_oid(c)))
}

fn bases_file_path(data_home: &Path, workspace_id: &str) -> Option<PathBuf> {
    is_scope_key(workspace_id).then(|| {
        data_home
            .join("projects")
            .join(workspace_id)
            .join("git-default-bases.json")
    })
}

fn read_default_bases(data_home: &Path, workspace_id: &str) -> Map<String, Value> {
    let Some(file) = bases_file_path(data_home, workspace_id) else {
        return Map::new();
    };
    let Ok(raw) = fs::read(&file) else {
        return Map::new();
    };
    if raw.len() > MAX_BASES_BYTES {
        return Map::new();
    }
    let Ok(parsed) = serde_json::from_slice::<Value>(&raw) else {
        return Map::new();
    };
    if parsed.get("schemaVersion").and_then(Value::as_u64) != Some(1) {
        return Map::new();
    }
    let Some(obj) = parsed.get("bases").and_then(Value::as_object) else {
        return Map::new();
    };
    let mut out = Map::new();
    for (k, v) in obj {
        if (k == "." || is_child_repo_key(k))
            && let Some(s) = v.as_str()
            && is_safe_project_ref(s)
        {
            out.insert(k.clone(), json!(s));
        }
    }
    out
}

fn write_default_base(
    data_home: &Path,
    workspace_id: &str,
    repo_key: &str,
    base_ref: &str,
) -> Result<(), &'static str> {
    let file = bases_file_path(data_home, workspace_id).ok_or("resource_unavailable")?;
    let mut bases = read_default_bases(data_home, workspace_id);
    if bases.len() >= MAX_BASES_COUNT && !bases.contains_key(repo_key) {
        return Err("git_unavailable");
    }
    bases.insert(repo_key.to_owned(), json!(base_ref));
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent).map_err(|_| "git_unavailable")?;
    }
    let temp = file.with_extension(format!(
        "json.{}.{}.tmp",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let body = format!(
        "{}\n",
        serde_json::to_string(&json!({ "schemaVersion": 1, "bases": bases }))
            .map_err(|_| "git_unavailable")?
    );
    fs::write(&temp, body.as_bytes()).map_err(|_| "git_unavailable")?;
    fs::rename(&temp, &file).map_err(|_| {
        let _ = fs::remove_file(&temp);
        "git_unavailable"
    })?;
    Ok(())
}

fn openable_status_path(
    repo_root: &Path,
    workspace_root: &Path,
    rel_git_path: &str,
) -> Option<String> {
    if rel_git_path
        .chars()
        .any(|c| c == '\\' || (c as u32) <= 0x1f || (c as u32) == 0x7f || c == '\u{fffd}')
    {
        return None;
    }
    if rel_git_path
        .split('/')
        .any(|p| p.is_empty() || p == "." || p == ".." || p.eq_ignore_ascii_case(".git"))
    {
        return None;
    }
    let target = normalize_lexical(&repo_root.join(rel_git_path));
    if !inside_path(workspace_root, &target) {
        return None;
    }
    let canon = fs::canonicalize(&target).ok()?;
    if !inside_path(workspace_root, &canon) {
        return None;
    }
    let meta = fs::symlink_metadata(&target).ok()?;
    if !meta.is_file() {
        return None;
    }
    target
        .strip_prefix(workspace_root)
        .ok()
        .map(path_to_slash_string)
}

struct ObservedRepo {
    status_json: Value,
    overview_json: Value,
}

fn observe_repo(repo: &ProbedRepo, workspace_root: &Path) -> Result<ObservedRepo, String> {
    let (code, raw_stdout, stderr) = run_project_git_raw_stdout(
        &repo.directory,
        &[
            "status".into(),
            "--porcelain=v2".into(),
            "-z".into(),
            "--branch".into(),
            "--untracked-files=all".into(),
            "--no-renames".into(),
        ],
        Some(&repo.git_dir),
        Some(&repo.common_dir),
        false,
    )?;
    if code != 0 {
        return Err(classify_git_stderr(&stderr));
    }

    let records = String::from_utf8_lossy(&raw_stdout);
    let mut branch: Option<String> = None;
    let mut head_short: Option<String> = None;
    let mut unborn = false;
    let mut detached = false;
    let mut upstream: Option<String> = None;
    let mut ab: Option<(u64, u64)> = None;

    let mut staged_count: usize = 0;
    let mut unstaged_count: usize = 0;
    let mut untracked_count: usize = 0;
    let mut total_entries: usize = 0;
    let mut entries: Vec<Value> = Vec::new();

    const CONFLICT_CODES: &[&str] = &["DD", "AU", "UD", "UA", "DU", "AA", "UU"];

    for record in records.split('\0') {
        if record.is_empty() {
            continue;
        }
        if let Some(name) = record.strip_prefix("# branch.head ") {
            detached = name == "(detached)";
            branch = if detached {
                None
            } else {
                Some(name.to_owned())
            };
        } else if let Some(oid) = record.strip_prefix("# branch.oid ") {
            unborn = oid == "(initial)";
            if !unborn {
                head_short = Some(oid.chars().take(8).collect());
            }
        } else if let Some(up) = record.strip_prefix("# branch.upstream ") {
            upstream = Some(up.to_owned());
        } else if let Some(ab_str) = record.strip_prefix("# branch.ab ") {
            let parts: Vec<&str> = ab_str.split_whitespace().collect();
            if parts.len() == 2
                && let (Some(a), Some(b)) = (
                    parts[0]
                        .strip_prefix('+')
                        .and_then(|s| s.parse::<u64>().ok()),
                    parts[1]
                        .strip_prefix('-')
                        .and_then(|s| s.parse::<u64>().ok()),
                )
            {
                ab = Some((a, b));
            }
        } else if let Some(path) = record.strip_prefix("? ") {
            if path.is_empty() {
                continue;
            }
            total_entries += 1;
            untracked_count += 1;
            if entries.len() < ENTRY_LIMIT {
                let mut item = json!({
                    "index": "?",
                    "worktree": "?",
                    "path": path,
                    "conflicted": false,
                });
                if let Some(open_path) = openable_status_path(&repo.directory, workspace_root, path)
                {
                    item["openPath"] = json!(open_path);
                }
                entries.push(item);
            }
        } else if record.starts_with("1 ") || record.starts_with("u ") {
            let is_unmerged = record.starts_with("u ");
            let field_count = if is_unmerged { 10 } else { 8 };
            let mut rest = record;
            let mut xy = "";
            let mut path = "";
            let mut ok = true;
            for i in 0..field_count {
                if let Some((tok, next)) = rest.split_once(' ') {
                    if i == 1 {
                        xy = tok;
                    }
                    rest = next;
                } else {
                    ok = false;
                    break;
                }
            }
            if ok {
                path = rest;
            }
            if !ok || xy.len() != 2 || path.is_empty() {
                continue;
            }
            let idx_char = &xy[0..1];
            let wt_char = &xy[1..2];
            let conflicted = is_unmerged || CONFLICT_CODES.contains(&xy);
            total_entries += 1;
            if !conflicted {
                if idx_char != "." {
                    staged_count += 1;
                }
                if wt_char != "." {
                    unstaged_count += 1;
                }
            }
            if entries.len() < ENTRY_LIMIT {
                let mut item = json!({
                    "index": idx_char,
                    "worktree": wt_char,
                    "path": path,
                    "conflicted": conflicted,
                });
                if let Some(open_path) = openable_status_path(&repo.directory, workspace_root, path)
                {
                    item["openPath"] = json!(open_path);
                }
                entries.push(item);
            }
        }
    }

    let clean: Option<bool> = if total_entries > 0 {
        Some(false)
    } else if head_short.is_none() && !unborn {
        None
    } else {
        Some(true)
    };
    let observed_at = Utc::now().to_rfc3339();
    let default_ref = default_branch_ref(repo)?;

    let mut compare_ref = ab.as_ref().and_then(|_| upstream.clone());
    let mut ahead = ab.map(|(a, _)| a);
    let mut behind = ab.map(|(_, b)| b);
    if ab.is_none()
        && !unborn
        && let Some(ref def) = default_ref
        && def.starts_with("refs/")
        && let Ok(Some(counts)) = optional_project_git(
            repo,
            &[
                "rev-list".into(),
                "--left-right".into(),
                "--count".into(),
                format!("HEAD...{def}"),
                "--".into(),
            ],
        )
    {
        let parts: Vec<&str> = counts.split_whitespace().collect();
        if parts.len() == 2
            && let (Ok(a), Ok(b)) = (parts[0].parse::<u64>(), parts[1].parse::<u64>())
        {
            ahead = Some(a);
            behind = Some(b);
            compare_ref = Some(ref_label(def));
        }
    }

    let status_json = json!({
        "kind": "status",
        "isGitRepo": true,
        "repoRoot": repo.directory.to_string_lossy().to_string(),
        "branch": branch,
        "headShort": head_short,
        "detached": detached,
        "unborn": unborn,
        "clean": clean,
        "filtersDisabled": false,
        "changedCount": total_entries,
        "stagedCount": staged_count,
        "unstagedCount": unstaged_count,
        "untrackedCount": untracked_count,
        "entries": entries,
        "truncated": total_entries > entries.len(),
        "totalEntries": total_entries,
        "observedAt": observed_at,
    });

    let overview_json = json!({
        "repoKey": repo.repo_key,
        "name": repo.name,
        "branch": branch,
        "detached": detached,
        "unborn": unborn,
        "headShort": head_short,
        "upstream": upstream,
        "defaultRef": default_ref.as_deref().map(ref_label),
        "compareRef": compare_ref,
        "ahead": ahead,
        "behind": behind,
        "changedCount": total_entries,
        "stagedCount": staged_count,
        "unstagedCount": unstaged_count,
        "untrackedCount": untracked_count,
        "clean": clean,
    });

    Ok(ObservedRepo {
        status_json,
        overview_json,
    })
}

pub(crate) fn contains_document_worktree(
    ctx: &ServerContext,
    workspace_id: &str,
    target: &Path,
) -> bool {
    !document_worktrees(ctx, workspace_id, target, false).is_empty()
}
pub(super) fn document_worktrees(
    ctx: &ServerContext,
    workspace_id: &str,
    target: &Path,
    links: bool,
) -> Vec<PathBuf> {
    let Ok(root) = resolve_project_workspace_root(ctx, workspace_id) else {
        return vec![];
    };
    let mut roots = Vec::new();
    let repos = discover_repos(&root);
    for repo in repos {
        let Ok((code, raw, _)) = run_project_git_raw_stdout(
            &repo.directory,
            &[
                "worktree".into(),
                "list".into(),
                "--porcelain".into(),
                "-z".into(),
            ],
            Some(&repo.git_dir),
            Some(&repo.common_dir),
            false,
        ) else {
            continue;
        };
        if code != 0 {
            continue;
        }
        let text = String::from_utf8_lossy(&raw);
        for field in text.split('\0') {
            let Some(wt_path) = field.strip_prefix("worktree ") else {
                continue;
            };
            let Ok(candidate) = fs::canonicalize(wt_path) else {
                continue;
            };
            if candidate == repo.directory
                || (target.is_absolute() && !inside_path(&candidate, target))
                || (!target.is_absolute() && !candidate.join(target).is_file())
                || (links && candidate.starts_with(&ctx.config.data_home))
            {
                continue;
            }
            let Ok(marker) = fs::symlink_metadata(candidate.join(".git")) else {
                continue;
            };
            if (!marker.is_file() && !(links && marker.is_dir())) || marker.file_type().is_symlink()
            {
                continue;
            }
            let Ok(out) = run_project_git(
                &candidate,
                &[
                    "rev-parse".into(),
                    "--path-format=absolute".into(),
                    "--show-toplevel".into(),
                    "--absolute-git-dir".into(),
                    "--git-common-dir".into(),
                ],
                None,
                None,
                false,
                None,
            ) else {
                continue;
            };
            if out.code != 0 {
                continue;
            }
            let lines: Vec<&str> = out.stdout.lines().collect();
            if lines.len() >= 3
                && fs::canonicalize(lines[0]).ok().as_deref() == Some(candidate.as_path())
                && fs::canonicalize(lines[2]).ok().as_deref() == Some(repo.common_dir.as_path())
                && fs::canonicalize(lines[1]).ok().is_some_and(|gd| {
                    inside_path(&repo.common_dir.join("worktrees"), &gd)
                        || (links && gd == repo.common_dir)
                })
            {
                roots.push(candidate);
            }
        }
    }
    roots
}

pub(crate) fn handle_project_git_status(ctx: &ServerContext, params: &Value) -> Value {
    let unavailable = |kind: &str| {
        json!({
            "kind": kind,
            "isGitRepo": false,
            "observedAt": Utc::now().to_rfc3339(),
        })
    };
    let Some(ws_id) = params.get("workspaceId").and_then(Value::as_str) else {
        return unavailable("invalid-workspace");
    };
    let root = match resolve_project_workspace_root(ctx, ws_id) {
        Ok(r) => r,
        Err(_) => return unavailable("invalid-workspace"),
    };
    let repos = discover_repos(&root);
    let Some(first) = repos.first() else {
        return unavailable("not-git");
    };
    if first.repo_key != "." {
        return unavailable("not-git");
    }
    match observe_repo(first, &root) {
        Ok(obs) => obs.status_json,
        Err(_) => unavailable("unavailable"),
    }
}

pub(crate) fn handle_project_git_overview(ctx: &ServerContext, params: &Value) -> Value {
    let Some(ws_id) = params.get("workspaceId").and_then(Value::as_str) else {
        return json!({ "ok": false, "code": "invalid_workspace" });
    };
    if let Some(refresh) = params.get("refresh").filter(|v| !v.is_null())
        && refresh.as_bool() != Some(true)
    {
        return json!({ "ok": false, "code": "invalid_workspace" });
    }
    let root = match resolve_project_workspace_root(ctx, ws_id) {
        Ok(r) => r,
        Err(code) => return json!({ "ok": false, "code": code }),
    };
    let repositories = discover_repos(&root);
    let mut repos_json: Vec<Value> = Vec::new();
    for repo in &repositories {
        if let Ok(obs) = observe_repo(repo, &root) {
            repos_json.push(obs.overview_json);
        }
    }
    if !repositories.is_empty() && repos_json.is_empty() {
        return json!({ "ok": false, "code": "git_unavailable" });
    }
    let mode = if repos_json.is_empty() {
        "none"
    } else if repos_json[0]["repoKey"] == "." {
        "single"
    } else {
        "multi"
    };
    let bases = read_default_bases(&ctx.config.data_home, ws_id);
    let mut out = json!({
        "ok": true,
        "mode": mode,
        "repos": repos_json,
    });
    if !bases.is_empty() {
        out["defaultBases"] = Value::Object(bases);
    }
    out
}

pub(crate) fn handle_project_git_branches(ctx: &ServerContext, params: &Value) -> Value {
    let Some(ws_id) = params.get("workspaceId").and_then(Value::as_str) else {
        return json!({ "ok": false, "code": "invalid_workspace" });
    };
    let Some(repo_key) = params.get("repoKey").and_then(Value::as_str) else {
        return json!({ "ok": false, "code": "invalid_repository" });
    };
    if repo_key != "." && !is_child_repo_key(repo_key) {
        return json!({ "ok": false, "code": "invalid_repository" });
    }
    let root = match resolve_project_workspace_root(ctx, ws_id) {
        Ok(r) => r,
        Err(code) => return json!({ "ok": false, "code": code }),
    };
    let Some(repo) = discover_repos(&root)
        .into_iter()
        .find(|r| r.repo_key == repo_key)
    else {
        return json!({ "ok": false, "code": "invalid_repository" });
    };

    let listed = match list_repo_refs(&repo) {
        Ok(l) => l,
        Err(code) => return json!({ "ok": false, "code": code }),
    };
    let current_head = match optional_project_git(
        &repo,
        &["symbolic-ref".into(), "--quiet".into(), "HEAD".into()],
    ) {
        Ok(h) => h,
        Err(code) => return json!({ "ok": false, "code": code }),
    };
    let def_ref = match default_branch_ref(&repo) {
        Ok(d) => d,
        Err(code) => return json!({ "ok": false, "code": code }),
    };

    let local_branches: Vec<String> = listed
        .iter()
        .filter(|r| r.kind == "local")
        .map(|r| r.name.clone())
        .collect();
    let remote_branches: Vec<String> = listed
        .iter()
        .filter(|r| r.kind == "remote")
        .map(|r| r.name.clone())
        .collect();
    let candidates: Vec<Value> = listed
        .iter()
        .map(|r| {
            json!({
                "name": r.name,
                "kind": r.kind,
                "committerDate": r.committer_date,
            })
        })
        .collect();

    json!({
        "ok": true,
        "current": current_head.as_deref().map(ref_label),
        "defaultRef": def_ref.as_deref().map(ref_label),
        "localBranches": local_branches,
        "remoteBranches": remote_branches,
        "candidates": candidates,
    })
}

fn checkout_filter_overrides(repo: &ProbedRepo, destination: &str) -> Result<Vec<String>, String> {
    let configured = optional_project_git(
        repo,
        &[
            "config".into(),
            "--includes".into(),
            "--null".into(),
            "--name-only".into(),
            "--get-regexp".into(),
            "^filter\\..*\\.(clean|smudge|process|required)$".into(),
        ],
    )?;
    let Some(configured) = configured else {
        return Ok(Vec::new());
    };
    let mut drivers: HashSet<String> = HashSet::new();
    for key in configured.split('\0').filter(|s| !s.is_empty()) {
        if let Some(rest) = key.strip_prefix("filter.")
            && let Some(dot) = rest.rfind('.')
        {
            let name = &rest[..dot];
            if name.is_empty()
                || name.len() > 128
                || name
                    .chars()
                    .any(|c| (c as u32) <= 0x1f || (c as u32) == 0x7f || c == '=')
            {
                return Err("external_filter".to_owned());
            }
            drivers.insert(name.to_owned());
        }
    }
    if drivers.len() > 128 {
        return Err("external_filter".to_owned());
    }
    if drivers.is_empty() {
        return Ok(Vec::new());
    }

    let (_, idx_bytes, _) = run_project_git_raw_stdout(
        &repo.directory,
        &[
            "ls-files".into(),
            "--cached".into(),
            "-z".into(),
            "--".into(),
        ],
        Some(&repo.git_dir),
        Some(&repo.common_dir),
        false,
    )?;
    let (_, tree_bytes, _) = run_project_git_raw_stdout(
        &repo.directory,
        &[
            "ls-tree".into(),
            "-r".into(),
            "--name-only".into(),
            "-z".into(),
            destination.into(),
            "--".into(),
        ],
        Some(&repo.git_dir),
        Some(&repo.common_dir),
        false,
    )?;
    let mut path_set: HashSet<Vec<u8>> = HashSet::new();
    let mut input: Vec<u8> = Vec::new();
    for raw in idx_bytes
        .split(|b| *b == 0)
        .chain(tree_bytes.split(|b| *b == 0))
        .filter(|s| !s.is_empty())
    {
        if path_set.insert(raw.to_vec()) {
            input.extend_from_slice(raw);
            input.push(0);
        }
    }
    if !input.is_empty() {
        for mode_args in [
            vec![],
            vec!["--cached".to_owned()],
            vec![format!("--source={destination}")],
        ] {
            let mut args = vec!["check-attr".to_owned()];
            args.extend(mode_args);
            args.extend(["--stdin".to_owned(), "-z".to_owned(), "filter".to_owned()]);
            let out = run_project_git(
                &repo.directory,
                &args,
                Some(&repo.git_dir),
                Some(&repo.common_dir),
                false,
                Some(&input),
            )?;
            if out.code == 0 {
                for (i, field) in out.stdout.split('\0').enumerate() {
                    if i % 3 == 2 && drivers.contains(field) {
                        return Err("external_filter".to_owned());
                    }
                }
            }
        }
    }

    let mut overrides = Vec::new();
    for name in drivers {
        for setting in ["clean", "smudge", "process", "required"] {
            overrides.push("-c".into());
            overrides.push(format!(
                "filter.{name}.{setting}={}",
                if setting == "required" { "true" } else { "" }
            ));
        }
    }
    Ok(overrides)
}

pub(crate) fn handle_project_git_mutate(
    ctx: &ServerContext,
    params: &Value,
    create: bool,
) -> Value {
    let Some(ws_id) = params.get("workspaceId").and_then(Value::as_str) else {
        return json!({ "ok": false, "code": "invalid_workspace" });
    };
    let Some(repo_key) = params.get("repoKey").and_then(Value::as_str) else {
        return json!({ "ok": false, "code": "invalid_repository" });
    };
    if repo_key != "." && !is_child_repo_key(repo_key) {
        return json!({ "ok": false, "code": "invalid_repository" });
    }
    let target_name = if create {
        params.get("name").and_then(Value::as_str).unwrap_or("")
    } else {
        params.get("branch").and_then(Value::as_str).unwrap_or("")
    };
    if !is_safe_project_ref(target_name) || (create && target_name.starts_with("refs/")) {
        return json!({ "ok": false, "code": "invalid_branch" });
    }
    let start_point = if create {
        let sp = params
            .get("startPoint")
            .and_then(Value::as_str)
            .unwrap_or("HEAD");
        if !is_safe_project_ref(sp) {
            return json!({ "ok": false, "code": "invalid_start_point" });
        }
        Some(sp.to_owned())
    } else {
        None
    };

    let root = match resolve_project_workspace_root(ctx, ws_id) {
        Ok(r) => r,
        Err(code) => return json!({ "ok": false, "code": code }),
    };
    let Some(repo) = discover_repos(&root)
        .into_iter()
        .find(|r| r.repo_key == repo_key)
    else {
        return json!({ "ok": false, "code": "invalid_repository" });
    };

    let Some(_guard) = ctx
        .fs_service()
        .git_locks
        .try_acquire(repo.common_dir.clone())
    else {
        return json!({ "ok": false, "code": "repository_busy" });
    };

    let listed = match list_repo_refs(&repo) {
        Ok(l) => l,
        Err(code) => return json!({ "ok": false, "code": code }),
    };
    let full_refs: Vec<String> = listed.iter().map(|r| r.full_ref.clone()).collect();

    let (destination, switch_args, branch): (String, Vec<String>, String) = if create {
        let check_ok = optional_project_git(
            &repo,
            &[
                "check-ref-format".into(),
                "--branch".into(),
                target_name.to_owned(),
            ],
        )
        .ok()
        .flatten()
        .is_some();
        if !check_ok {
            return json!({ "ok": false, "code": "invalid_branch" });
        }
        if full_refs.contains(&format!("{LOCAL_PREFIX}{target_name}")) {
            return json!({ "ok": false, "code": "branch_exists" });
        }
        let start = start_point.as_deref().unwrap_or("HEAD");
        let matched = full_refs
            .iter()
            .find(|v| v.as_str() == start)
            .or_else(|| {
                full_refs
                    .iter()
                    .find(|v| v.as_str() == format!("{LOCAL_PREFIX}{start}"))
            })
            .or_else(|| {
                full_refs
                    .iter()
                    .find(|v| v.as_str() == format!("{REMOTE_PREFIX}{start}"))
            })
            .cloned();
        let dest = if let Some(m) = matched {
            m
        } else if start == "HEAD" || is_valid_git_commit_oid(start) {
            start.to_owned()
        } else {
            return json!({ "ok": false, "code": "invalid_start_point" });
        };
        (dest, Vec::new(), target_name.to_owned())
    } else {
        let exact_local = if target_name.starts_with(LOCAL_PREFIX) {
            target_name.to_owned()
        } else {
            format!("{LOCAL_PREFIX}{target_name}")
        };
        let exact_remote = if target_name.starts_with(REMOTE_PREFIX) {
            target_name.to_owned()
        } else {
            format!("{REMOTE_PREFIX}{target_name}")
        };
        if full_refs.contains(&exact_local) && !target_name.starts_with(REMOTE_PREFIX) {
            let b = ref_label(&exact_local);
            (exact_local, vec!["--".into(), b.clone()], b)
        } else if full_refs.contains(&exact_remote) {
            let after_remote = exact_remote.strip_prefix(REMOTE_PREFIX).unwrap_or("");
            let branch_part = after_remote
                .split_once('/')
                .map(|(_, rest)| rest)
                .unwrap_or("");
            if branch_part.is_empty() || full_refs.contains(&format!("{LOCAL_PREFIX}{branch_part}"))
            {
                return json!({ "ok": false, "code": "branch_exists" });
            }
            let branch_owned = branch_part.to_owned();
            (
                exact_remote.clone(),
                vec!["--track".into(), "--".into(), exact_remote],
                branch_owned,
            )
        } else {
            return json!({ "ok": false, "code": "branch_missing" });
        }
    };

    let commit = match resolve_repo_commit(&repo, &destination) {
        Ok(Some(c)) => c,
        _ => {
            return json!({
                "ok": false,
                "code": if create { "invalid_start_point" } else { "branch_missing" },
            });
        }
    };

    let final_switch_args = if create {
        vec![
            "--no-track".into(),
            "-c".into(),
            target_name.to_owned(),
            "--".into(),
            commit.clone(),
        ]
    } else {
        switch_args
    };

    let filter_overrides = match checkout_filter_overrides(&repo, &commit) {
        Ok(o) => o,
        Err(code) => return json!({ "ok": false, "code": code }),
    };

    // Re-probe to ensure repo identity did not change before writing.
    let re_probed = probe_repo(
        &root,
        &repo.directory,
        repo.repo_key.clone(),
        repo.name.clone(),
    );
    if re_probed
        .as_ref()
        .is_none_or(|p| p.git_dir != repo.git_dir || p.common_dir != repo.common_dir)
    {
        return json!({ "ok": false, "code": "invalid_repository" });
    }

    let mut args = filter_overrides;
    args.extend([
        "switch".into(),
        "--no-guess".into(),
        "--no-recurse-submodules".into(),
        "--no-overwrite-ignore".into(),
    ]);
    args.extend(final_switch_args);

    match run_project_git(
        &repo.directory,
        &args,
        Some(&repo.git_dir),
        Some(&repo.common_dir),
        true,
        None,
    ) {
        Ok(out) if out.code == 0 => json!({ "ok": true, "branch": branch }),
        Ok(out) => json!({ "ok": false, "code": classify_git_stderr(&out.stderr) }),
        Err(code) => json!({ "ok": false, "code": code }),
    }
}

pub(crate) fn handle_project_git_set_default_base(ctx: &ServerContext, params: &Value) -> Value {
    let Some(ws_id) = params.get("workspaceId").and_then(Value::as_str) else {
        return json!({ "ok": false, "code": "invalid_workspace" });
    };
    let Some(repo_key) = params.get("repoKey").and_then(Value::as_str) else {
        return json!({ "ok": false, "code": "invalid_repository" });
    };
    if repo_key != "." && !is_child_repo_key(repo_key) {
        return json!({ "ok": false, "code": "invalid_repository" });
    }
    let Some(base_ref) = params.get("baseRef").and_then(Value::as_str) else {
        return json!({ "ok": false, "code": "invalid_start_point" });
    };
    if !is_safe_project_ref(base_ref) {
        return json!({ "ok": false, "code": "invalid_start_point" });
    }
    let root = match resolve_project_workspace_root(ctx, ws_id) {
        Ok(r) => r,
        Err(code) => return json!({ "ok": false, "code": code }),
    };
    let Some(repo) = discover_repos(&root)
        .into_iter()
        .find(|r| r.repo_key == repo_key)
    else {
        return json!({ "ok": false, "code": "invalid_repository" });
    };
    let listed = match list_repo_refs(&repo) {
        Ok(l) => l,
        Err(code) => return json!({ "ok": false, "code": code }),
    };
    let Some(hit) = listed
        .iter()
        .find(|r| r.name == base_ref || r.full_ref == base_ref)
    else {
        return json!({ "ok": false, "code": "invalid_start_point" });
    };
    if resolve_repo_commit(&repo, &hit.full_ref)
        .ok()
        .flatten()
        .is_none()
    {
        return json!({ "ok": false, "code": "invalid_start_point" });
    }
    match write_default_base(&ctx.config.data_home, ws_id, repo_key, &hit.name) {
        Ok(()) => json!({ "ok": true, "baseRef": hit.name }),
        Err(code) => json!({ "ok": false, "code": code }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn strip_windows_verbatim_prefix_handles_drive_unc_volume_and_posix_paths() {
        assert_eq!(
            strip_windows_verbatim_prefix(
                r"\\?\C:\Users\runneradmin\AppData\Local\Temp\.tmp1\g6-repo\.git"
            ),
            r"C:\Users\runneradmin\AppData\Local\Temp\.tmp1\g6-repo\.git"
        );
        assert_eq!(
            strip_windows_verbatim_prefix(r"\\?\d:\work\repo"),
            r"d:\work\repo"
        );
        assert_eq!(
            strip_windows_verbatim_prefix(r"\\?\UNC\fileserver\share\repo\.git"),
            r"\\fileserver\share\repo\.git"
        );
        assert_eq!(
            strip_windows_verbatim_prefix(r"\\?\Volume{1234-5678}\repo"),
            r"\\?\Volume{1234-5678}\repo"
        );
        assert_eq!(
            strip_windows_verbatim_prefix(r"C:\Users\dev\repo"),
            r"C:\Users\dev\repo"
        );
        assert_eq!(
            strip_windows_verbatim_prefix("/Users/dev/repo/.git"),
            "/Users/dev/repo/.git"
        );
    }

    #[test]
    fn build_project_git_command_strips_windows_verbatim_from_git_dir_work_tree_and_common_dir() {
        let cwd = Path::new(r"\\?\C:\Users\runneradmin\Temp\g6-repo");
        let git_dir = Path::new(r"\\?\C:\Users\runneradmin\Temp\g6-repo\.git");
        let common_dir = Path::new(r"\\?\UNC\host\share\g6-repo\.git");
        let cmd = build_project_git_command(
            cwd,
            &["status".to_owned(), "--porcelain=v2".to_owned()],
            Some(git_dir),
            Some(common_dir),
            false,
        );

        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(
            args.contains(&r"--git-dir=C:\Users\runneradmin\Temp\g6-repo\.git".to_owned()),
            "missing stripped --git-dir in {args:?}"
        );
        assert!(
            args.contains(&r"--work-tree=C:\Users\runneradmin\Temp\g6-repo".to_owned()),
            "missing stripped --work-tree in {args:?}"
        );
        assert!(
            !args.iter().any(|a| a.contains(r"\\?\")),
            "verbatim prefix leaked into git args: {args:?}"
        );

        let common_env = cmd
            .get_envs()
            .find(|(k, _)| *k == OsStr::new("GIT_COMMON_DIR"))
            .and_then(|(_, v)| v)
            .map(|v| v.to_string_lossy().into_owned());
        assert_eq!(
            common_env.as_deref(),
            Some(r"\\host\share\g6-repo\.git"),
            "GIT_COMMON_DIR must strip verbatim UNC prefix"
        );

        assert_eq!(
            cmd.get_current_dir()
                .map(|p| p.to_string_lossy().into_owned()),
            Some(r"C:\Users\runneradmin\Temp\g6-repo".to_owned())
        );
    }
}
