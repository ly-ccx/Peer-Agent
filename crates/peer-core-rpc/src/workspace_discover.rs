//! Explicit, read-only local project discovery (`workspace.discover_local_projects`, Item #758).
//!
//! Security & privacy invariants (ADR 37 Item #758 revision):
//! - Never runs automatically on startup or heartbeat; only runs on explicit user click.
//! - Never reads conversation message bodies or credential files (`auth.json`, `.credentials.json`).
//!   Reads only the first 16 KiB (`session_meta.cwd`) of Codex rollout files and `sessions-index.json`
//!   or the first top-level `"cwd"` in Claude project logs.
//! - Never scans macOS TCC-protected directories (`~/Documents`, `~/Desktop`, `~/Downloads`, `~/Library`).
//! - Bounded to depth <= 2, 500 visited entries, 1500 ms wall clock, and <= 20 results.

use crate::{protocol::RpcError, server::ServerContext};
use peer_contract::{
    params::WorkspaceDiscoverParams,
    responses::{DiscoveredLocalProject, WorkspaceDiscoveryResult},
};
use peer_project_agent::ProjectRegistry;
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs::{self, File},
    io::{BufRead, BufReader, Read},
    path::{Component, Path, PathBuf},
    time::{Duration, Instant, UNIX_EPOCH},
};

const MAX_CLI_FILES: usize = 40;
const MAX_CODEX_HEAD_BYTES: u64 = 16 * 1024;
const MAX_CLAUDE_INDEX_BYTES: u64 = 64 * 1024;
const MAX_CLAUDE_LOG_HEAD_BYTES: u64 = 32 * 1024;
const MAX_DEV_ENTRIES: usize = 500;
const SCAN_BUDGET: Duration = Duration::from_millis(1500);
const DEFAULT_LIMIT: usize = 12;
const MAX_LIMIT: usize = 20;

#[derive(Default)]
struct Candidate {
    sources: BTreeSet<&'static str>,
    last_active_ms: Option<u64>,
    is_git_repo: bool,
}

fn modified_ms(path: &Path) -> Option<u64> {
    let m = fs::metadata(path).ok()?.modified().ok()?;
    m.duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis() as u64)
}

fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

fn is_disallowed_path(path: &Path, home: &Path, data_home: &Path) -> bool {
    if path == home || path.starts_with(data_home) {
        return true;
    }
    for internal in [".peer-agent", ".claude", ".codex", "Library"] {
        let p = home.join(internal);
        if path == p || path.starts_with(&p) {
            return true;
        }
    }
    for comp in path.components() {
        if let Component::Normal(seg) = comp
            && let Some(s) = seg.to_str()
            && matches!(s, "node_modules" | ".git" | "target" | "worktrees")
        {
            return true;
        }
    }
    // Always ban OS system/temp directories outside the user's home directory.
    // Checking `!path.starts_with(home)` preserves full `/tmp` & `/var` rejection on
    // real machines (`HOME=/Users/<user>`) while allowing isolated temp-HOME tests.
    if !path.starts_with(home) {
        let tmp = std::env::temp_dir();
        if path == tmp || path.starts_with(&tmp) {
            return true;
        }
        for banned in [
            "/",
            "/tmp",
            "/var",
            "/private/tmp",
            "/private/var",
            "/System",
            "/Library",
            "/Applications",
            "/usr",
            "/bin",
            "/sbin",
            "/etc",
            "/opt",
        ] {
            let bp = Path::new(banned);
            if banned == "/" {
                if path == bp {
                    return true;
                }
            } else if path == bp || path.starts_with(bp) {
                return true;
            }
        }
    }
    false
}

fn clean_candidate_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return None;
    }
    let pb = PathBuf::from(trimmed);
    if !pb.is_absolute() || pb.components().any(|c| matches!(c, Component::ParentDir)) {
        return None;
    }
    Some(pb)
}

fn register_candidate(
    map: &mut HashMap<PathBuf, Candidate>,
    raw_path: &Path,
    source: &'static str,
    last_active_ms: Option<u64>,
    home: &Path,
    data_home: &Path,
    allow_temp_in_tests: bool,
) {
    if !raw_path.is_dir() {
        return;
    }
    let Ok(canon) = fs::canonicalize(raw_path) else {
        return;
    };
    if !allow_temp_in_tests && is_disallowed_path(&canon, home, data_home) {
        return;
    }
    if allow_temp_in_tests {
        if canon == home || canon.starts_with(data_home) {
            return;
        }
        for comp in canon.components() {
            if let Component::Normal(seg) = comp
                && let Some(s) = seg.to_str()
                && matches!(s, "node_modules" | ".git" | "target" | "worktrees")
            {
                return;
            }
        }
    }
    let is_git = canon.join(".git").exists();
    let active = last_active_ms
        .or_else(|| modified_ms(&canon.join(".git/HEAD")))
        .or_else(|| modified_ms(&canon));
    let entry = map.entry(canon).or_default();
    entry.sources.insert(source);
    entry.is_git_repo |= is_git;
    if let Some(ts) = active {
        entry.last_active_ms = Some(entry.last_active_ms.map_or(ts, |old| old.max(ts)));
    }
}

fn collect_recent_codex_rollouts(root: &Path, out: &mut Vec<(u64, PathBuf)>, depth: usize) {
    if depth > 4 || is_symlink(root) {
        return;
    }
    let Ok(rd) = fs::read_dir(root) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if is_symlink(&p) {
            continue;
        }
        if let Ok(ft) = entry.file_type() {
            if ft.is_dir() {
                collect_recent_codex_rollouts(&p, out, depth + 1);
            } else if ft.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("rollout-") && n.ends_with(".jsonl"))
            {
                let mtime = modified_ms(&p).unwrap_or(0);
                out.push((mtime, p));
            }
        }
    }
}

fn scan_codex_sessions(
    codex_sessions_dir: &Path,
    map: &mut HashMap<PathBuf, Candidate>,
    home: &Path,
    data_home: &Path,
    allow_temp: bool,
) {
    if !codex_sessions_dir.is_dir() || is_symlink(codex_sessions_dir) {
        return;
    }
    let mut files = Vec::new();
    collect_recent_codex_rollouts(codex_sessions_dir, &mut files, 0);
    files.sort_by_key(|a| std::cmp::Reverse(a.0));
    for (mtime, path) in files.into_iter().take(MAX_CLI_FILES) {
        let Ok(file) = File::open(&path) else {
            continue;
        };
        let reader = BufReader::new(file.take(MAX_CODEX_HEAD_BYTES));
        for line in reader.lines().take(3).flatten() {
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if v.get("type").and_then(Value::as_str) == Some("session_meta")
                && let Some(cwd) = v
                    .pointer("/payload/cwd")
                    .and_then(Value::as_str)
                    .and_then(clean_candidate_path)
            {
                register_candidate(map, &cwd, "codex", Some(mtime), home, data_home, allow_temp);
                break;
            }
        }
    }
}

fn scan_claude_projects(
    claude_projects_dir: &Path,
    map: &mut HashMap<PathBuf, Candidate>,
    home: &Path,
    data_home: &Path,
    allow_temp: bool,
) {
    if !claude_projects_dir.is_dir() || is_symlink(claude_projects_dir) {
        return;
    }
    let Ok(rd) = fs::read_dir(claude_projects_dir) else {
        return;
    };
    let mut dirs: Vec<(u64, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let name = p.file_name()?.to_str()?;
            if name.starts_with('.') || is_symlink(&p) || !e.file_type().ok()?.is_dir() {
                return None;
            }
            Some((modified_ms(&p).unwrap_or(0), p))
        })
        .collect();
    dirs.sort_by_key(|a| std::cmp::Reverse(a.0));

    for (dir_mtime, dir) in dirs.into_iter().take(MAX_CLI_FILES) {
        // 1. Prefer sessions-index.json (max 64 KiB)
        let idx = dir.join("sessions-index.json");
        let mut found_from_index = false;
        if idx.is_file()
            && !is_symlink(&idx)
            && let Ok(file) = File::open(&idx)
        {
            let mut buf = Vec::new();
            if file
                .take(MAX_CLAUDE_INDEX_BYTES)
                .read_to_end(&mut buf)
                .is_ok()
                && let Ok(v) = serde_json::from_slice::<Value>(&buf)
            {
                if let Some(orig) = v
                    .get("originalPath")
                    .and_then(Value::as_str)
                    .and_then(clean_candidate_path)
                {
                    register_candidate(
                        map,
                        &orig,
                        "claude",
                        Some(dir_mtime),
                        home,
                        data_home,
                        allow_temp,
                    );
                    found_from_index = true;
                }
                if let Some(entries) = v.get("entries").and_then(Value::as_array) {
                    for ent in entries.iter().take(8) {
                        if let Some(pp) = ent
                            .get("projectPath")
                            .and_then(Value::as_str)
                            .and_then(clean_candidate_path)
                        {
                            register_candidate(
                                map,
                                &pp,
                                "claude",
                                Some(dir_mtime),
                                home,
                                data_home,
                                allow_temp,
                            );
                            found_from_index = true;
                        }
                    }
                }
            }
        }
        if found_from_index {
            continue;
        }
        // 2. Fallback: latest single .jsonl file, read only first 32 KiB for top-level `"cwd"`
        let Ok(sub) = fs::read_dir(&dir) else {
            continue;
        };
        let latest_log = sub
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                if is_symlink(&p)
                    || !e.file_type().ok()?.is_file()
                    || p.extension().and_then(|s| s.to_str()) != Some("jsonl")
                {
                    return None;
                }
                Some((modified_ms(&p).unwrap_or(0), p))
            })
            .max_by_key(|(m, _)| *m);
        if let Some((log_mtime, log_path)) = latest_log
            && let Ok(file) = File::open(&log_path)
        {
            let reader = BufReader::new(file.take(MAX_CLAUDE_LOG_HEAD_BYTES));
            for line in reader.lines().take(24).flatten() {
                if !line.contains("\"cwd\"") {
                    continue;
                }
                if let Ok(v) = serde_json::from_str::<Value>(&line)
                    && let Some(cwd) = v
                        .get("cwd")
                        .and_then(Value::as_str)
                        .and_then(clean_candidate_path)
                {
                    register_candidate(
                        map,
                        &cwd,
                        "claude",
                        Some(log_mtime),
                        home,
                        data_home,
                        allow_temp,
                    );
                    break;
                }
            }
        }
    }
}

fn scan_dev_roots(
    dev_roots: &[PathBuf],
    map: &mut HashMap<PathBuf, Candidate>,
    home: &Path,
    data_home: &Path,
    allow_temp: bool,
    started: Instant,
) {
    let mut visited = 0usize;
    for root in dev_roots {
        if visited >= MAX_DEV_ENTRIES || started.elapsed() >= SCAN_BUDGET {
            break;
        }
        if !root.is_dir() || is_symlink(root) {
            continue;
        }
        scan_dev_dir(
            root,
            0,
            &mut visited,
            map,
            home,
            data_home,
            allow_temp,
            started,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn scan_dev_dir(
    dir: &Path,
    depth: usize,
    visited: &mut usize,
    map: &mut HashMap<PathBuf, Candidate>,
    home: &Path,
    data_home: &Path,
    allow_temp: bool,
    started: Instant,
) {
    if depth > 2 || *visited >= MAX_DEV_ENTRIES || started.elapsed() >= SCAN_BUDGET {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        if *visited >= MAX_DEV_ENTRIES || started.elapsed() >= SCAN_BUDGET {
            break;
        }
        *visited += 1;
        let p = entry.path();
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.')
            || matches!(
                name,
                "node_modules" | "target" | "dist" | "build" | "worktrees"
            )
            || is_symlink(&p)
        {
            continue;
        }
        if !entry.file_type().is_ok_and(|ft| ft.is_dir()) {
            continue;
        }
        if p.join(".git").exists() {
            register_candidate(map, &p, "git_root", None, home, data_home, allow_temp);
            // Never recurse inside a detected git repo.
            continue;
        }
        if depth < 2 {
            scan_dev_dir(
                &p,
                depth + 1,
                visited,
                map,
                home,
                data_home,
                allow_temp,
                started,
            );
        }
    }
}

fn format_display_path(path: &Path, home: &Path) -> String {
    if let Ok(rel) = path.strip_prefix(home) {
        let s = rel.to_string_lossy();
        if s.is_empty() {
            "~".to_owned()
        } else {
            format!("~/{s}")
        }
    } else {
        path.to_string_lossy().into_owned()
    }
}

#[allow(clippy::too_many_arguments)]
fn discover_with_roots(
    home: &Path,
    data_home: &Path,
    bound_canonical: &HashSet<PathBuf>,
    limit: usize,
    codex_sessions: &Path,
    claude_projects: &Path,
    dev_roots: &[PathBuf],
    allow_temp_in_tests: bool,
) -> WorkspaceDiscoveryResult {
    let started = Instant::now();
    let home_canon = fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    let data_home_canon = fs::canonicalize(data_home).unwrap_or_else(|_| data_home.to_path_buf());
    let mut map: HashMap<PathBuf, Candidate> = HashMap::new();

    scan_codex_sessions(
        codex_sessions,
        &mut map,
        &home_canon,
        &data_home_canon,
        allow_temp_in_tests,
    );
    if started.elapsed() < SCAN_BUDGET {
        scan_claude_projects(
            claude_projects,
            &mut map,
            &home_canon,
            &data_home_canon,
            allow_temp_in_tests,
        );
    }
    if started.elapsed() < SCAN_BUDGET {
        scan_dev_roots(
            dev_roots,
            &mut map,
            &home_canon,
            &data_home_canon,
            allow_temp_in_tests,
            started,
        );
    }

    let mut skipped_bound: u32 = 0;
    let mut rows: Vec<(bool, u64, DiscoveredLocalProject)> = Vec::new();
    for (canon, cand) in map {
        if bound_canonical.contains(&canon) {
            skipped_bound = skipped_bound.saturating_add(1);
            continue;
        }
        let Some(name) = canon
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let from_cli_history = cand.sources.contains("codex") || cand.sources.contains("claude");
        let last_ms = cand.last_active_ms.unwrap_or(0);
        rows.push((
            from_cli_history,
            last_ms,
            DiscoveredLocalProject {
                path: canon.to_string_lossy().into_owned(),
                display_path: format_display_path(&canon, &home_canon),
                name: name.to_owned(),
                is_git_repo: cand.is_git_repo,
                sources: cand.sources.into_iter().map(str::to_owned).collect(),
                last_active_ms: cand.last_active_ms,
            },
        ));
    }

    rows.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.2.name.cmp(&b.2.name))
    });
    let truncated = rows.len() > limit;
    let items: Vec<DiscoveredLocalProject> = rows
        .into_iter()
        .take(limit)
        .map(|(_, _, item)| item)
        .collect();

    WorkspaceDiscoveryResult {
        ok: true,
        items,
        truncated,
        skipped_bound_count: Some(skipped_bound),
    }
}

fn collect_bound_paths(data_home: &Path) -> HashSet<PathBuf> {
    let mut bound = HashSet::new();
    let mut insert = |raw: &str| {
        if let Some(pb) = clean_candidate_path(raw)
            && let Ok(canon) = fs::canonicalize(&pb)
        {
            bound.insert(canon);
        }
    };
    if let Ok(entries) = ProjectRegistry::new(data_home).list() {
        for e in entries {
            insert(&e.path);
            insert(&e.real_path);
        }
    }
    if let Ok(settings) = crate::settings_rpc::read_settings(data_home)
        && let Some(arr) = settings.get("workspaces").and_then(Value::as_array)
    {
        for ws in arr {
            if let Some(p) = ws.as_str() {
                insert(p);
            } else if let Some(p) = ws.get("path").and_then(Value::as_str) {
                insert(p);
            }
        }
    }
    bound
}

fn default_dev_roots(home: &Path) -> Vec<PathBuf> {
    #[cfg(windows)]
    let names = ["Projects", "source\\repos", "Workspace", "Code", "Dev"];
    #[cfg(not(windows))]
    let names = [
        "Projects",
        "Developer",
        "Workspace",
        "Workspaces",
        "Code",
        "Dev",
        "src",
        "repos",
        "git",
    ];
    names.iter().map(|n| home.join(n)).collect()
}

fn user_home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }
}

pub(crate) async fn handle_discover_local_projects(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let parsed: WorkspaceDiscoverParams = if params.is_null() {
        WorkspaceDiscoverParams::default()
    } else {
        serde_json::from_value(params).unwrap_or_default()
    };
    let limit = parsed
        .limit
        .map(|n| n.clamp(1, MAX_LIMIT as u32) as usize)
        .unwrap_or(DEFAULT_LIMIT);
    let data_home = ctx.config.data_home.clone();
    let result = tokio::task::spawn_blocking(move || {
        let Some(home) = user_home_dir() else {
            return WorkspaceDiscoveryResult {
                ok: true,
                items: Vec::new(),
                truncated: false,
                skipped_bound_count: Some(0),
            };
        };
        let codex_sessions = std::env::var_os("CODEX_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".codex"))
            .join("sessions");
        let claude_projects = std::env::var_os("CLAUDE_CONFIG_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".claude"))
            .join("projects");
        let dev_roots = default_dev_roots(&home);
        let bound = collect_bound_paths(&data_home);
        discover_with_roots(
            &home,
            &data_home,
            &bound,
            limit,
            &codex_sessions,
            &claude_projects,
            &dev_roots,
            false,
        )
    })
    .await
    .map_err(|_| RpcError::internal_error("workspace discovery task failed"))?;

    serde_json::to_value(result)
        .map_err(|e| RpcError::internal_error(format!("serialize discovery result: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn safe_bounded_discovery_extracts_paths_only_and_filters_bound_and_symlinks() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let data_home = home.join(".peer-agent");
        fs::create_dir_all(&data_home).unwrap();

        let repo_a = home.join("Projects/alpha");
        let repo_b = home.join("Projects/beta");
        let repo_bound = home.join("Projects/already-bound");
        let repo_claude = home.join("Code/gamma");
        for r in [&repo_a, &repo_b, &repo_bound, &repo_claude] {
            fs::create_dir_all(r.join(".git")).unwrap();
        }
        // Nested repo inside alpha must NOT be recursed into.
        fs::create_dir_all(repo_a.join("packages/sub/.git")).unwrap();

        // Codex rollout with session_meta.cwd on line 1 and huge private message on line 2.
        let codex_dir = home.join(".codex/sessions/2026/12/25");
        fs::create_dir_all(&codex_dir).unwrap();
        let private_body = "TOP_SECRET_USER_PROMPT_DO_NOT_LEAK".repeat(200);
        let rollout = format!(
            "{}\n{}\n",
            json!({"type": "session_meta", "payload": {"cwd": repo_a.to_string_lossy()}}),
            json!({"type": "response_item", "payload": {"content": private_body}})
        );
        fs::write(codex_dir.join("rollout-2026-12-25.jsonl"), rollout).unwrap();

        // Claude project dir with sessions-index.json + bogus credentials file we never touch.
        let claude_dir = home.join(".claude/projects/gamma-proj");
        fs::create_dir_all(&claude_dir).unwrap();
        fs::write(
            claude_dir.join("sessions-index.json"),
            json!({"originalPath": repo_claude.to_string_lossy()}).to_string(),
        )
        .unwrap();
        fs::write(
            home.join(".claude/.credentials.json"),
            "{\"token\":\"secret\"}",
        )
        .unwrap();

        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            fs::create_dir_all(outside.path().join(".git")).unwrap();
            std::os::unix::fs::symlink(outside.path(), home.join("Projects/sym-repo")).unwrap();
        }

        let mut bound = HashSet::new();
        bound.insert(fs::canonicalize(&repo_bound).unwrap());

        let res = discover_with_roots(
            &home,
            &data_home,
            &bound,
            12,
            &home.join(".codex/sessions"),
            &home.join(".claude/projects"),
            &[home.join("Projects"), home.join("Code")],
            true,
        );
        assert!(res.ok);
        assert_eq!(res.skipped_bound_count, Some(1));
        let serialized = serde_json::to_string(&res).unwrap();
        assert!(!serialized.contains("TOP_SECRET_USER_PROMPT"));
        assert!(!serialized.contains("already-bound"));
        assert!(!serialized.contains("sym-repo"));
        assert!(!serialized.contains("/packages/sub"));

        let names: Vec<&str> = res.items.iter().map(|i| i.name.as_str()).collect();
        assert!(names.contains(&"alpha"));
        assert!(names.contains(&"gamma"));
        assert!(names.contains(&"beta"));
        let alpha = res.items.iter().find(|i| i.name == "alpha").unwrap();
        assert!(alpha.sources.contains(&"codex".to_owned()));
        assert!(alpha.sources.contains(&"git_root".to_owned()));
        assert!(alpha.is_git_repo);
        assert!(alpha.display_path.starts_with("~/"));
    }
}
