//! ADR106 read-only Git observations. The caller supplies live Host authority;
//! no model-selected executable, arguments, environment or shell reaches Git.
use crate::CancellationToken;
use serde_json::{Value, json};
use std::{
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::OnceLock,
    time::Duration,
};
pub(crate) mod command;
#[cfg(all(test, unix))]
mod tests;
fn contract() -> &'static Value {
    static DATA: OnceLock<Value> = OnceLock::new();
    DATA.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../../../packages/protocol/contracts/native-cli/git-query.json"
        ))
        .expect("compiled Git contract")
    })
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Limits {
    execution_ms: u64,
    raw_bytes: usize,
    path_bytes: usize,
    status_entries: usize,
    status_path_bytes: usize,
    config_sources: usize,
    origin_entries: usize,
    filter_keys: usize,
    filter_key_bytes: usize,
    observation_json_bytes: usize,
    preview_units: usize,
}
fn limits() -> &'static Limits {
    static DATA: OnceLock<Limits> = OnceLock::new();
    DATA.get_or_init(|| {
        serde_json::from_value(contract()["limits"].clone()).expect("compiled Git limits")
    })
}
pub(crate) mod text;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitReadError {
    pub code: &'static str,
    /// False means the real owned process group could not be proved stopped.
    pub ended: bool,
    pub candidate_repositories: Vec<String>,
}
impl GitReadError {
    pub(crate) fn new(code: &'static str) -> Self {
        Self {
            code,
            ended: true,
            candidate_repositories: Vec::new(),
        }
    }
}
pub type AuthorityFuture<'a> = Pin<Box<dyn Future<Output = Result<(), GitReadError>> + Send + 'a>>;
pub trait GitReadAuthority: Sync {
    fn check(&self) -> AuthorityFuture<'_>;
    fn authorize<'a>(&'a self, path: &'a Path) -> AuthorityFuture<'a>;
    /// A configuration source of the repository being observed. The Host may
    /// let the read decision already made for this query cover it.
    fn authorize_config_source<'a>(
        &'a self,
        path: &'a Path,
        _repository: &'a Path,
    ) -> AuthorityFuture<'a> {
        self.authorize(path)
    }
    /// The public capability Adapter journals every real command through its
    /// Host port. Private recovery probes retain their existing narrower owner.
    fn starting(&self) -> AuthorityFuture<'_> {
        Box::pin(async { Ok(()) })
    }
    fn spawned(&self, _pid: u32) -> AuthorityFuture<'_> {
        Box::pin(async { Ok(()) })
    }
    /// Host data home used by `worktree_list` to redact unapproved managed
    /// worktree paths under `data_home`.
    fn data_home(&self) -> Option<&Path> {
        None
    }
    /// Host-verified read-only roots (including explicitly mounted same-Bot
    /// Matter managed worktrees) that may be shown unredacted in `worktree_list`.
    fn verified_read_roots(&self) -> &[PathBuf] {
        &[]
    }
}
pub struct GitRead {
    binary: PathBuf,
}
impl Default for GitRead {
    fn default() -> Self {
        Self {
            #[cfg(unix)]
            binary: "/usr/bin/git".into(),
            #[cfg(windows)]
            binary: "git.exe".into(),
        }
    }
}
pub(crate) struct Input {
    pub path: PathBuf,
    pub operation: String,
    pub limit: u64,
    pub rev: Option<String>,
    pub base_rev: Option<String>,
    pub target_rev: Option<String>,
    pub mode: Option<String>,
    pub subpath: Option<String>,
    pub recursive: bool,
    pub start_line: Option<u64>,
    pub end_line: Option<u64>,
    pub paths: Vec<String>,
    pub stat_only: bool,
    pub pattern: Option<String>,
    pub globs: Vec<String>,
    pub ignore_case: bool,
}
struct Output {
    code: i32,
    stdout: String,
    stderr: String,
}

fn validate_rev(raw: &str) -> Result<String, GitReadError> {
    let invalid = || GitReadError::new("git_query_invalid_input");
    if raw.is_empty()
        || raw.len() > 256
        || raw.starts_with('-')
        || raw.contains("..")
        || raw.contains("@{")
        || raw.chars().any(|c| {
            c.is_control()
                || c.is_whitespace()
                || matches!(
                    c,
                    '\0' | ';'
                        | '&'
                        | '|'
                        | '$'
                        | '`'
                        | '<'
                        | '>'
                        | '('
                        | ')'
                        | '*'
                        | '?'
                        | '['
                        | ']'
                        | '\\'
                        | ':'
                )
        })
    {
        return Err(invalid());
    }
    Ok(raw.to_owned())
}

fn validate_subpath(raw: &str) -> Result<String, GitReadError> {
    let invalid = || GitReadError::new("git_query_invalid_input");
    if raw.is_empty()
        || raw.len() > 1024
        || raw.starts_with('/')
        || raw.starts_with('-')
        || raw.contains(['\0', '\n', '\r', '\\'])
        || raw.chars().any(char::is_control)
    {
        return Err(invalid());
    }
    let normalized = raw.strip_prefix("./").unwrap_or(raw);
    if normalized.is_empty()
        || Path::new(normalized).components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir | std::path::Component::RootDir
            )
        })
    {
        return Err(invalid());
    }
    if !peer_policy::classify_path(Path::new(normalized)).is_allowed() {
        return Err(GitReadError::new("protected_tool_target_denied"));
    }
    Ok(normalized.to_owned())
}

fn validate_rev_and_optional_subpath(
    raw_rev: &str,
    explicit_subpath: Option<&str>,
) -> Result<(String, Option<String>), GitReadError> {
    if let Some((rev_part, path_part)) = raw_rev.split_once(':') {
        if explicit_subpath.is_some() {
            return Err(GitReadError::new("git_query_invalid_input"));
        }
        Ok((validate_rev(rev_part)?, Some(validate_subpath(path_part)?)))
    } else {
        let rev = validate_rev(raw_rev)?;
        let subpath = explicit_subpath.map(validate_subpath).transpose()?;
        Ok((rev, subpath))
    }
}

fn validate_glob(raw: &str) -> Result<String, GitReadError> {
    let invalid = || GitReadError::new("git_query_invalid_input");
    if raw.is_empty()
        || raw.len() > 256
        || raw.starts_with('-')
        || raw.contains("..")
        || raw.contains(['\0', '\n', '\r', '\\'])
        || raw.chars().any(char::is_control)
    {
        return Err(invalid());
    }
    Ok(raw.to_owned())
}

fn validate_pattern(raw: &str) -> Result<String, GitReadError> {
    let invalid = || GitReadError::new("git_query_invalid_input");
    if raw.is_empty()
        || raw.len() > 512
        || raw.contains(['\0', '\n', '\r'])
        || raw.chars().any(char::is_control)
    {
        return Err(invalid());
    }
    Ok(raw.to_owned())
}

pub(crate) fn input(value: &Value) -> Result<Input, GitReadError> {
    let invalid = || GitReadError::new("git_query_invalid_input");
    let map = value.as_object().ok_or_else(invalid)?;
    if map.keys().any(|k| {
        !matches!(
            k.as_str(),
            "path"
                | "operation"
                | "limit"
                | "rev"
                | "base_rev"
                | "target_rev"
                | "mode"
                | "subpath"
                | "recursive"
                | "start_line"
                | "end_line"
                | "paths"
                | "stat_only"
                | "pattern"
                | "globs"
                | "ignore_case"
        )
    }) {
        return Err(invalid());
    }
    let path = value["path"].as_str().ok_or_else(invalid)?;
    if peer_protocol::javascript_trim(path).is_empty() || path.contains(['\0', '\n']) {
        return Err(invalid());
    }
    if path.len() > limits().path_bytes {
        return Err(GitReadError::new("git_query_path_limit"));
    }
    let operation = map
        .get("operation")
        .map(|v| v.as_str().ok_or_else(invalid))
        .transpose()?
        .unwrap_or(
            contract()["defaults"]["operation"]
                .as_str()
                .expect("compiled default operation"),
        );
    if !matches!(
        operation,
        "snapshot"
            | "status"
            | "log"
            | "rev_parse"
            | "cat_file"
            | "ls_tree"
            | "show"
            | "diff"
            | "grep"
            | "worktree_list"
    ) {
        return Err(invalid());
    }
    let limit = map
        .get("limit")
        .map(|v| {
            v.as_f64()
                .filter(|v| {
                    v.is_finite()
                        && v.fract() == 0.0
                        && *v
                            >= contract()["manifest"]["inputSchema"]["properties"]["limit"]
                                ["minimum"]
                                .as_f64()
                                .expect("compiled minimum")
                        && *v
                            <= contract()["manifest"]["inputSchema"]["properties"]["limit"]
                                ["maximum"]
                                .as_f64()
                                .expect("compiled maximum")
                })
                .map(|v| v as u64)
                .ok_or_else(invalid)
        })
        .transpose()?
        .unwrap_or(
            contract()["defaults"]["limit"]
                .as_u64()
                .expect("compiled default limit"),
        );
    let opt_str = |key: &str| -> Result<Option<&str>, GitReadError> {
        map.get(key)
            .map(|v| v.as_str().ok_or_else(invalid))
            .transpose()
    };
    let opt_bool = |key: &str| -> Result<bool, GitReadError> {
        Ok(map
            .get(key)
            .map(|v| v.as_bool().ok_or_else(invalid))
            .transpose()?
            .unwrap_or(false))
    };
    let opt_u64 = |key: &str| -> Result<Option<u64>, GitReadError> {
        map.get(key)
            .map(|v| {
                v.as_u64()
                    .filter(|n| *n >= 1 && *n <= 9_007_199_254_740_991)
                    .ok_or_else(invalid)
            })
            .transpose()
    };
    let opt_str_vec = |key: &str, max_items: usize| -> Result<Vec<&str>, GitReadError> {
        let Some(v) = map.get(key) else {
            return Ok(Vec::new());
        };
        let arr = v.as_array().ok_or_else(invalid)?;
        if arr.len() > max_items {
            return Err(invalid());
        }
        arr.iter()
            .map(|item| item.as_str().ok_or_else(invalid))
            .collect()
    };
    let raw_rev = opt_str("rev")?;
    let raw_subpath = opt_str("subpath")?;
    let (rev, subpath) = match operation {
        "rev_parse" => {
            if raw_subpath.is_some() {
                return Err(invalid());
            }
            (Some(validate_rev(raw_rev.ok_or_else(invalid)?)?), None)
        }
        "cat_file" => {
            let (r, p) =
                validate_rev_and_optional_subpath(raw_rev.ok_or_else(invalid)?, raw_subpath)?;
            (Some(r), p)
        }
        "show" => {
            let (r, p) =
                validate_rev_and_optional_subpath(raw_rev.ok_or_else(invalid)?, raw_subpath)?;
            (Some(r), p)
        }
        "ls_tree" | "grep" => {
            let r = raw_rev.map(validate_rev).transpose()?;
            let p = raw_subpath.map(validate_subpath).transpose()?;
            (r, p)
        }
        _ => {
            if raw_rev.is_some() || raw_subpath.is_some() {
                return Err(invalid());
            }
            (None, None)
        }
    };
    let mode = if operation == "cat_file" {
        let m = opt_str("mode")?.ok_or_else(invalid)?;
        if !matches!(m, "type" | "size" | "pretty") {
            return Err(invalid());
        }
        Some(m.to_owned())
    } else if map.contains_key("mode") {
        return Err(invalid());
    } else {
        None
    };
    let base_rev = if operation == "diff" {
        opt_str("base_rev")?.map(validate_rev).transpose()?
    } else if map.contains_key("base_rev") {
        return Err(invalid());
    } else {
        None
    };
    let target_rev = if operation == "diff" {
        opt_str("target_rev")?.map(validate_rev).transpose()?
    } else if map.contains_key("target_rev") {
        return Err(invalid());
    } else {
        None
    };
    if target_rev.is_some() && base_rev.is_none() {
        return Err(invalid());
    }
    let paths = if operation == "diff" {
        opt_str_vec("paths", 32)?
            .into_iter()
            .map(validate_subpath)
            .collect::<Result<Vec<_>, _>>()?
    } else if map.contains_key("paths") {
        return Err(invalid());
    } else {
        Vec::new()
    };
    let stat_only = if operation == "diff" {
        opt_bool("stat_only")?
    } else if map.contains_key("stat_only") {
        return Err(invalid());
    } else {
        false
    };
    let recursive = if operation == "ls_tree" {
        opt_bool("recursive")?
    } else if map.contains_key("recursive") {
        return Err(invalid());
    } else {
        false
    };
    let start_line = if operation == "show" {
        opt_u64("start_line")?
    } else if map.contains_key("start_line") {
        return Err(invalid());
    } else {
        None
    };
    let end_line = if operation == "show" {
        opt_u64("end_line")?
    } else if map.contains_key("end_line") {
        return Err(invalid());
    } else {
        None
    };
    if start_line
        .zip(end_line)
        .is_some_and(|(start, end)| end < start)
    {
        return Err(invalid());
    }
    let pattern = if operation == "grep" {
        Some(validate_pattern(opt_str("pattern")?.ok_or_else(invalid)?)?)
    } else if map.contains_key("pattern") {
        return Err(invalid());
    } else {
        None
    };
    let globs = if operation == "grep" {
        opt_str_vec("globs", 16)?
            .into_iter()
            .map(validate_glob)
            .collect::<Result<Vec<_>, _>>()?
    } else if map.contains_key("globs") {
        return Err(invalid());
    } else {
        Vec::new()
    };
    let ignore_case = if operation == "grep" {
        opt_bool("ignore_case")?
    } else if map.contains_key("ignore_case") {
        return Err(invalid());
    } else {
        false
    };
    Ok(Input {
        path: path.into(),
        operation: operation.into(),
        limit,
        rev,
        base_rev,
        target_rev,
        mode,
        subpath,
        recursive,
        start_line,
        end_line,
        paths,
        stat_only,
        pattern,
        globs,
        ignore_case,
    })
}

fn slice_content_lines(
    raw: &str,
    start_line: Option<u64>,
    end_line: Option<u64>,
) -> (String, Option<u64>, Option<u64>, u64, bool) {
    let lines: Vec<&str> = raw.split('\n').collect();
    let total_lines = if raw.ends_with('\n') && lines.len() > 1 {
        (lines.len() - 1) as u64
    } else {
        lines.len() as u64
    };
    if start_line.is_none() && end_line.is_none() {
        let mut content = raw.to_owned();
        let mut truncated = false;
        const MAX_CONTENT_BYTES: usize = 512 * 1024;
        if content.len() > MAX_CONTENT_BYTES {
            let mut end = MAX_CONTENT_BYTES;
            while !content.is_char_boundary(end) {
                end -= 1;
            }
            content.truncate(end);
            truncated = true;
        }
        return (content, None, None, total_lines, truncated);
    }
    let start = start_line.unwrap_or(1).max(1);
    let end = end_line.unwrap_or(total_lines).min(total_lines);
    if start > total_lines || end < start {
        return (String::new(), Some(start), Some(end), total_lines, false);
    }
    let slice = &lines[(start - 1) as usize..end as usize];
    let mut content = slice.join("\n");
    let mut truncated = false;
    const MAX_CONTENT_BYTES: usize = 512 * 1024;
    if content.len() > MAX_CONTENT_BYTES {
        let mut cut = MAX_CONTENT_BYTES;
        while !content.is_char_boundary(cut) {
            cut -= 1;
        }
        content.truncate(cut);
        truncated = true;
    }
    (content, Some(start), Some(end), total_lines, truncated)
}

fn parse_worktree_porcelain(
    stdout: &str,
    repository: &Path,
    data_home: Option<&Path>,
    verified_read_roots: &[PathBuf],
    limit: u64,
) -> (Vec<Value>, bool) {
    let canon_home = data_home.and_then(|h| h.canonicalize().ok());
    let canon_roots: Vec<PathBuf> = verified_read_roots
        .iter()
        .filter(|r| peer_policy::current_read_root(r))
        .cloned()
        .collect();
    let mut worktrees = Vec::new();
    let mut current: Option<serde_json::Map<String, Value>> = None;
    let flush = |cur: &mut Option<serde_json::Map<String, Value>>, out: &mut Vec<Value>| {
        let Some(mut map) = cur.take() else {
            return;
        };
        let raw_path = map
            .remove("worktree")
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default();
        let wt_path = PathBuf::from(&raw_path);
        let canon_wt = wt_path.canonicalize().unwrap_or_else(|_| wt_path.clone());
        let under_home = canon_home
            .as_deref()
            .is_some_and(|h| canon_wt.starts_with(h));
        let authorized = !under_home
            || canon_wt == repository
            || canon_roots.iter().any(|r| canon_wt.starts_with(r));
        map.insert("managed".into(), json!(under_home));
        map.insert("authorizedRead".into(), json!(authorized));
        map.insert("redacted".into(), json!(under_home && !authorized));
        if authorized {
            map.insert("path".into(), json!(canon_wt));
        } else {
            map.insert("path".into(), Value::Null);
        }
        map.entry("bare").or_insert(json!(false));
        map.entry("detached").or_insert(json!(false));
        map.entry("locked").or_insert(json!(false));
        map.entry("prunable").or_insert(json!(false));
        out.push(Value::Object(map));
    };
    for field in stdout.split('\0') {
        if field.is_empty() {
            flush(&mut current, &mut worktrees);
            continue;
        }
        if let Some(path) = field.strip_prefix("worktree ") {
            flush(&mut current, &mut worktrees);
            let mut m = serde_json::Map::new();
            m.insert("worktree".into(), json!(path));
            current = Some(m);
        } else if let Some(ref mut map) = current {
            if let Some(head) = field.strip_prefix("HEAD ") {
                map.insert("head".into(), json!(head));
            } else if let Some(branch) = field.strip_prefix("branch ") {
                map.insert("branch".into(), json!(branch));
            } else if field == "bare" {
                map.insert("bare".into(), json!(true));
            } else if field == "detached" {
                map.insert("detached".into(), json!(true));
            } else if field == "locked" {
                map.insert("locked".into(), json!(true));
            } else if let Some(reason) = field.strip_prefix("locked ") {
                map.insert("locked".into(), json!(true));
                map.insert("lockedReason".into(), json!(text::redact(reason)));
            } else if field == "prunable" {
                map.insert("prunable".into(), json!(true));
            } else if let Some(reason) = field.strip_prefix("prunable ") {
                map.insert("prunable".into(), json!(true));
                map.insert("prunableReason".into(), json!(text::redact(reason)));
            }
        }
    }
    flush(&mut current, &mut worktrees);
    let total = worktrees.len();
    let truncated = total as u64 > limit;
    worktrees.truncate(limit as usize);
    (worktrees, truncated)
}
struct Query<'a> {
    binary: &'a Path,
    path: PathBuf,
    remaining: usize,
    execution: Duration,
    binding: Vec<String>,
    filters: Vec<String>,
    common: Option<PathBuf>,
    authority: &'a dyn GitReadAuthority,
    cancel: &'a CancellationToken,
}
impl Query<'_> {
    async fn guard(&self) -> Result<(), GitReadError> {
        if self.cancel.is_cancelled() {
            return Err(GitReadError::new("git_query_cancelled"));
        }
        self.authority.check().await
    }
    async fn authorize(&self, path: &Path) -> Result<(), GitReadError> {
        self.admit(path, |authority, path| authority.authorize(path))
            .await
    }
    async fn authorize_config_source(
        &self,
        path: &Path,
        repository: &Path,
    ) -> Result<(), GitReadError> {
        self.admit(path, |authority, path| {
            authority.authorize_config_source(path, repository)
        })
        .await
    }
    async fn admit<'a>(
        &'a self,
        path: &'a Path,
        request: impl FnOnce(&'a dyn GitReadAuthority, &'a Path) -> AuthorityFuture<'a>,
    ) -> Result<(), GitReadError> {
        if path.as_os_str().len() > limits().path_bytes {
            return Err(GitReadError::new("git_query_path_limit"));
        }
        self.guard().await?;
        request(self.authority, path).await?;
        self.guard().await
    }
    async fn run(&mut self, args: &[&str], codes: &[i32]) -> Result<Output, GitReadError> {
        self.guard().await?;
        let wait = Duration::from_millis(limits().execution_ms)
            .checked_sub(self.execution)
            .ok_or_else(|| GitReadError::new("git_query_timeout"))?;
        if wait.is_zero() {
            return Err(GitReadError::new("git_query_timeout"));
        }
        let result = command::run(command::Request {
            binary: self.binary,
            cwd: &self.path,
            binding: &self.binding,
            filters: &self.filters,
            common: self.common.as_deref(),
            args,
            budget: &mut self.remaining,
            deadline: command::Deadline::Execution(wait),
            authority: self.authority,
            cancel: self.cancel,
        })
        .await;
        let raw = result?;
        self.execution += raw.execution_elapsed;
        let output = Output {
            code: raw.code,
            stdout: String::from_utf8_lossy(&raw.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&raw.stderr).into_owned(),
        };
        self.guard().await?;
        if !codes.contains(&output.code) {
            return Err(GitReadError::new(
                if output.stderr.contains("not a git repository") {
                    "git_not_repository"
                } else if output.stderr.contains("must be run in a work tree") {
                    "git_worktree_required"
                } else if output.stderr.contains("dubious ownership") {
                    "git_repository_untrusted"
                } else {
                    "git_query_failed"
                },
            ));
        }
        Ok(output)
    }
    async fn identity(&mut self) -> Result<Value, GitReadError> {
        let head = self
            .run(&["rev-parse", "--verify", "--quiet", "HEAD"], &[0, 1])
            .await?;
        let branch = self
            .run(&["symbolic-ref", "--quiet", "--short", "HEAD"], &[0, 1])
            .await?;
        Ok(
            json!({"head":(head.code==0).then(||peer_protocol::javascript_trim(&head.stdout)),"branch":(branch.code==0).then(||branch.stdout.trim_end_matches(|c:char|{let mut b=[0;4];peer_protocol::javascript_trim(c.encode_utf8(&mut b)).is_empty()}))}),
        )
    }

    async fn repository_metadata(&mut self) -> Result<(PathBuf, PathBuf), GitReadError> {
        let git = self
            .run(&["rev-parse", "--absolute-git-dir"], &[0])
            .await?
            .stdout;
        let git = canonical(line(&git).into()).await?;
        let common = self
            .run(&["rev-parse", "--git-common-dir"], &[0])
            .await?
            .stdout;
        let common = canonical(self.path.join(line(&common))).await?;
        Ok((git, common))
    }

    async fn candidate_repositories(&mut self) -> Result<Vec<String>, GitReadError> {
        let root = self.path.clone();
        let paths = tokio::task::spawn_blocking({
            let root = root.clone();
            move || child_checkouts(&root)
        })
        .await
        .map_err(|_| GitReadError::new("git_query_failed"))?;
        let mut candidates = Vec::new();
        for (key, checkout) in paths {
            self.guard().await?;
            self.path = checkout.clone();
            if self.is_candidate(&root, &checkout).await? {
                candidates.push(key);
            }
        }
        self.guard().await?;
        Ok(candidates)
    }

    async fn is_candidate(&mut self, root: &Path, checkout: &Path) -> Result<bool, GitReadError> {
        if !canonical(checkout.into())
            .await
            .is_ok_and(|path| path == checkout)
        {
            return Ok(false);
        }
        self.authorize(checkout).await?;
        let Some((expected_git, expected_common)) = candidate_metadata(root, checkout) else {
            return Ok(false);
        };
        self.authorize(&expected_git).await?;
        if expected_common != expected_git {
            self.authorize(&expected_common).await?;
        }
        let top = match self.run(&["rev-parse", "--show-toplevel"], &[0]).await {
            Ok(top) => top.stdout,
            Err(error)
                if matches!(
                    error.code,
                    "git_not_repository" | "git_repository_untrusted" | "git_worktree_required"
                ) =>
            {
                return Ok(false);
            }
            Err(error) => return Err(error),
        };
        if !canonical(line(&top).into())
            .await
            .is_ok_and(|path| path == checkout)
        {
            return Ok(false);
        }
        let (git, common) = self.repository_metadata().await?;
        Ok(git == expected_git && common == expected_common)
    }
}

// Validate linked worktree pointers before any Git command can resolve them.
fn candidate_metadata(root: &Path, checkout: &Path) -> Option<(PathBuf, PathBuf)> {
    use peer_store::BoundDirectory;
    fn scoped_dir(root: &Path, path: PathBuf) -> Option<PathBuf> {
        let path = path.canonicalize().ok()?;
        (path.starts_with(root) && path.is_dir()).then_some(path)
    }
    let marker = checkout.join(".git");
    let metadata = std::fs::symlink_metadata(&marker).ok()?;
    let git = if metadata.is_dir() {
        scoped_dir(root, marker)?
    } else if metadata.is_file() {
        let directory = BoundDirectory::open(checkout).ok()?;
        let pointer = directory.read_file(".git", limits().path_bytes).ok()??;
        let path = std::str::from_utf8(&pointer)
            .ok()?
            .strip_prefix("gitdir: ")?;
        scoped_dir(root, checkout.join(path.trim_end_matches(['\r', '\n'])))?
    } else {
        return None;
    };
    let directory = BoundDirectory::open(&git).ok()?;
    let common = match directory.read_file("commondir", limits().path_bytes).ok()? {
        Some(pointer) => {
            let path = std::str::from_utf8(&pointer)
                .ok()?
                .trim_end_matches(['\r', '\n']);
            scoped_dir(root, git.join(path))?
        }
        None => git.clone(),
    };
    Some((git, common))
}

// ADR 144 uses direct children as explicit checkout choices. Bound both the
// directory scan and the number of Git probes for an advisory diagnostic.
fn child_checkouts(root: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    for (index, entry) in entries.enumerate() {
        if index == 4096 || paths.len() > 16 {
            return Vec::new();
        }
        let Ok(entry) = entry else { continue };
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let Some(key) = entry.file_name().into_string().ok().filter(|key| {
            key.len() <= 256
                && !key.starts_with('.')
                && key != "node_modules"
                && !key
                    .chars()
                    .any(|ch| ch.is_control() || matches!(ch, '/' | '\\' | ':'))
                && peer_store::memory_markdown::legacy_memory_secret_reason(key).is_none()
        }) else {
            continue;
        };
        let path = entry.path();
        if std::fs::symlink_metadata(path.join(".git"))
            .is_ok_and(|meta| meta.is_dir() || meta.is_file())
        {
            paths.push((key, path));
        }
    }
    paths.sort_by(|a, b| a.0.cmp(&b.0));
    paths
}
async fn canonical(path: PathBuf) -> Result<PathBuf, GitReadError> {
    tokio::task::spawn_blocking(move || std::fs::canonicalize(path))
        .await
        .map_err(|_| GitReadError::new("read_scope_unavailable"))?
        .map_err(|_| GitReadError::new("git_path_not_found"))
}
fn line(value: &str) -> &str {
    value
        .strip_suffix("\r\n")
        .or_else(|| value.strip_suffix('\n'))
        .unwrap_or(value)
}
impl GitRead {
    pub async fn observe(
        &self,
        value: &Value,
        authority: &dyn GitReadAuthority,
        cancel: &CancellationToken,
    ) -> Result<Value, GitReadError> {
        let input = input(value)?;
        let started = crate::capability::now();
        if cancel.is_cancelled() {
            return Err(GitReadError::new("git_query_cancelled"));
        }
        let path = canonical(input.path).await?;
        let mut q = Query {
            binary: &self.binary,
            path,
            remaining: limits().raw_bytes,
            execution: Duration::ZERO,
            binding: vec![],
            filters: vec![],
            common: None,
            authority,
            cancel,
        };
        q.authorize(&q.path).await?;
        let top = match q.run(&["rev-parse", "--show-toplevel"], &[0]).await {
            Ok(top) => top.stdout,
            Err(mut error) if error.code == "git_not_repository" => {
                error.candidate_repositories = q.candidate_repositories().await?;
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        let repository = canonical(line(&top).into()).await?;
        let (git, common) = q.repository_metadata().await?;
        let mut paths = Vec::new();
        for path in [&repository, &git, &common] {
            if !paths.contains(&path) {
                q.authorize(path).await?;
                paths.push(path);
            }
        }
        q.binding = vec![
            format!(
                "--git-dir={}",
                git.to_str()
                    .ok_or_else(|| GitReadError::new("git_query_encoding_unsupported"))?
            ),
            format!(
                "--work-tree={}",
                repository
                    .to_str()
                    .ok_or_else(|| GitReadError::new("git_query_encoding_unsupported"))?
            ),
        ];
        q.common = Some(common.clone());
        let config = q
            .run(
                &[
                    "config",
                    "--includes",
                    "--show-origin",
                    "--name-only",
                    "--null",
                    "--list",
                ],
                &[0],
            )
            .await?
            .stdout;
        let fields: Vec<_> = config.split('\0').collect();
        let mut sources = Vec::new();
        for pair in fields.as_chunks::<2>().0 {
            if let Some(source) = pair[0].strip_prefix("file:") {
                let source = canonical(q.path.join(source)).await?;
                if !sources.contains(&source) {
                    if sources.len() >= limits().config_sources {
                        return Err(GitReadError::new("git_query_config_limit"));
                    }
                    q.authorize_config_source(&source, &repository).await?;
                    sources.push(source);
                }
            }
        }
        let filters = q
            .run(
                &[
                    "config",
                    "--includes",
                    "--null",
                    "--name-only",
                    "--get-regexp",
                    "^filter\\..*\\.(clean|smudge|process|required)$",
                ],
                &[0, 1],
            )
            .await?
            .stdout;
        let mut keys = Vec::new();
        for key in filters.split('\0').filter(|s| !s.is_empty()) {
            if !keys.contains(&key) {
                if keys.len() >= limits().filter_keys || key.len() > limits().filter_key_bytes {
                    return Err(GitReadError::new("git_query_filter_limit"));
                }
                keys.push(key);
                q.filters.extend([
                    "-c".to_string(),
                    format!(
                        "{key}={}",
                        if key.ends_with(".required") {
                            "false"
                        } else {
                            ""
                        }
                    ),
                ]);
            }
        }
        let before = q.identity().await?;
        if !matches!(input.operation.as_str(), "snapshot" | "status" | "log") {
            let mut result = json!({
                "repositoryPath": repository,
                "gitDirectory": git,
                "commonDirectory": common,
                "configurationSources": sources,
                "operation": input.operation,
                "startedAt": started,
                "head": before["head"],
                "branch": before["branch"],
                "unborn": before["head"].is_null(),
                "atomic": false,
            });
            match input.operation.as_str() {
                "rev_parse" => {
                    let rev = input.rev.as_deref().expect("validated rev");
                    let sha_out = q
                        .run(&["rev-parse", "--verify", "--quiet", rev], &[0, 1])
                        .await?;
                    if sha_out.code != 0 {
                        return Err(GitReadError::new("git_path_not_found"));
                    }
                    let sha = line(&sha_out.stdout).trim().to_owned();
                    let kind_out = q.run(&["cat-file", "-t", "--", &sha], &[0]).await?;
                    result["rev"] = json!(rev);
                    result["sha"] = json!(sha);
                    result["objectType"] = json!(line(&kind_out.stdout).trim());
                }
                "cat_file" => {
                    let rev = input.rev.as_deref().expect("validated rev");
                    let mode = input.mode.as_deref().expect("validated mode");
                    let object = match input.subpath.as_deref() {
                        Some(p) => format!("{rev}:{p}"),
                        None => rev.to_owned(),
                    };
                    let flag = match mode {
                        "type" => "-t",
                        "size" => "-s",
                        _ => "-p",
                    };
                    let out = q.run(&["cat-file", flag, "--", &object], &[0, 128]).await?;
                    if out.code != 0 {
                        return Err(GitReadError::new("git_path_not_found"));
                    }
                    result["rev"] = json!(rev);
                    result["mode"] = json!(mode);
                    if let Some(p) = &input.subpath {
                        result["path"] = json!(p);
                    }
                    if mode == "size" {
                        result["size"] =
                            json!(line(&out.stdout).trim().parse::<u64>().unwrap_or(0));
                    } else if mode == "type" {
                        result["objectType"] = json!(line(&out.stdout).trim());
                    } else {
                        let (content, _, _, _, truncated) =
                            slice_content_lines(&out.stdout, None, None);
                        result["content"] = json!(content);
                        result["truncated"] = json!(truncated);
                    }
                }
                "ls_tree" => {
                    let rev = input.rev.as_deref().unwrap_or("HEAD");
                    let mut args = vec!["ls-tree", "-z"];
                    if input.recursive {
                        args.push("-r");
                    }
                    args.push(rev);
                    args.push("--");
                    if let Some(p) = input.subpath.as_deref() {
                        args.push(p);
                    }
                    let out = q.run(&args, &[0, 128]).await?;
                    if out.code != 0 {
                        return Err(GitReadError::new("git_path_not_found"));
                    }
                    let mut entries = Vec::new();
                    let mut truncated = false;
                    let mut omitted_sensitive = 0usize;
                    for rec in out.stdout.split('\0').filter(|s| !s.is_empty()) {
                        let Some((meta, name)) = rec.split_once('\t') else {
                            continue;
                        };
                        if !peer_policy::classify_path(Path::new(name)).is_allowed() {
                            omitted_sensitive += 1;
                            continue;
                        }
                        if entries.len() as u64 >= input.limit {
                            truncated = true;
                            break;
                        }
                        let mut parts = meta.split_whitespace();
                        entries.push(json!({
                            "mode": parts.next().unwrap_or(""),
                            "type": parts.next().unwrap_or(""),
                            "sha": parts.next().unwrap_or(""),
                            "path": name,
                        }));
                    }
                    result["rev"] = json!(rev);
                    if let Some(p) = &input.subpath {
                        result["subpath"] = json!(p);
                    }
                    result["recursive"] = json!(input.recursive);
                    result["entries"] = json!(entries);
                    result["truncated"] = json!(truncated);
                    if omitted_sensitive > 0 {
                        result["omittedSensitive"] = json!(omitted_sensitive);
                    }
                }
                "show" => {
                    let rev = input.rev.as_deref().expect("validated rev");
                    let out = if let Some(p) = input.subpath.as_deref() {
                        let spec = format!("{rev}:{p}");
                        q.run(
                            &[
                                "show",
                                "--no-textconv",
                                "--no-ext-diff",
                                "--end-of-options",
                                &spec,
                            ],
                            &[0, 128],
                        )
                        .await?
                    } else {
                        q.run(
                            &[
                                "show",
                                "--no-textconv",
                                "--no-ext-diff",
                                "--stat",
                                "--end-of-options",
                                rev,
                            ],
                            &[0, 128],
                        )
                        .await?
                    };
                    if out.code != 0 {
                        return Err(GitReadError::new("git_path_not_found"));
                    }
                    let (content, start_line, end_line, total_lines, truncated) =
                        slice_content_lines(&out.stdout, input.start_line, input.end_line);
                    result["rev"] = json!(rev);
                    if let Some(p) = &input.subpath {
                        result["path"] = json!(p);
                    }
                    result["content"] = json!(content);
                    result["totalLines"] = json!(total_lines);
                    result["truncated"] = json!(truncated);
                    if let Some(s) = start_line {
                        result["startLine"] = json!(s);
                    }
                    if let Some(e) = end_line {
                        result["endLine"] = json!(e);
                    }
                }
                "diff" => {
                    let mut args = vec!["diff", "--no-textconv", "--no-ext-diff"];
                    if input.stat_only {
                        args.push("--stat");
                    }
                    // No revisions means index vs. working tree, exactly as
                    // in git diff. Do not default to HEAD (includes staged changes).
                    if let Some(base) = input.base_rev.as_deref() {
                        args.push(base);
                    }
                    if let Some(target) = input.target_rev.as_deref() {
                        args.push(target);
                    }
                    args.push("--");
                    for p in &input.paths {
                        args.push(p.as_str());
                    }
                    let out = q.run(&args, &[0, 128]).await?;
                    if out.code != 0 {
                        return Err(GitReadError::new("git_path_not_found"));
                    }
                    let (content, _, _, _, truncated) =
                        slice_content_lines(&out.stdout, None, None);
                    result["baseRev"] = json!(input.base_rev);
                    result["targetRev"] = json!(input.target_rev);
                    result["statOnly"] = json!(input.stat_only);
                    result["paths"] = json!(input.paths);
                    result["content"] = json!(content);
                    result["truncated"] = json!(truncated);
                }
                "grep" => {
                    let rev = input.rev.as_deref().unwrap_or("HEAD");
                    let pattern = input.pattern.as_deref().expect("validated pattern");
                    let mut args = vec!["grep", "--no-textconv", "-n", "-I"];
                    if input.ignore_case {
                        args.push("-i");
                    }
                    args.extend(["-e", pattern, rev, "--"]);
                    let mut owned_specs = Vec::new();
                    if let Some(sub) = input.subpath.as_deref() {
                        if input.globs.is_empty() {
                            owned_specs.push(sub.to_owned());
                        } else {
                            for g in &input.globs {
                                let clean_g = g.strip_prefix("./").unwrap_or(g);
                                owned_specs
                                    .push(format!("{}/{clean_g}", sub.trim_end_matches('/')));
                            }
                        }
                    } else {
                        for g in &input.globs {
                            owned_specs.push(g.clone());
                        }
                    }
                    for spec in &owned_specs {
                        args.push(spec.as_str());
                    }
                    let out = q.run(&args, &[0, 1, 128]).await?;
                    if out.code == 128 {
                        return Err(GitReadError::new("git_path_not_found"));
                    }
                    let mut matches = Vec::new();
                    let mut truncated = false;
                    let mut omitted_sensitive = 0usize;
                    if out.code == 0 {
                        let rev_prefix = format!("{rev}:");
                        for row in out.stdout.split('\n').filter(|s| !s.is_empty()) {
                            let body = row.strip_prefix(&rev_prefix).unwrap_or(row);
                            let mut parts = body.splitn(3, ':');
                            let (Some(file), Some(line_str), Some(snippet)) =
                                (parts.next(), parts.next(), parts.next())
                            else {
                                continue;
                            };
                            if !peer_policy::classify_path(Path::new(file)).is_allowed() {
                                omitted_sensitive += 1;
                                continue;
                            }
                            if matches.len() as u64 >= input.limit {
                                truncated = true;
                                break;
                            }
                            let line_no = line_str.parse::<u64>().unwrap_or(0);
                            matches.push(json!({
                                "path": file,
                                "line": line_no,
                                "text": snippet,
                            }));
                        }
                    }
                    result["rev"] = json!(rev);
                    result["pattern"] = json!(pattern);
                    result["matches"] = json!(matches);
                    result["truncated"] = json!(truncated);
                    if omitted_sensitive > 0 {
                        result["omittedSensitive"] = json!(omitted_sensitive);
                    }
                }
                "worktree_list" => {
                    let out = q
                        .run(&["worktree", "list", "--porcelain", "-z"], &[0])
                        .await?;
                    let (worktrees, truncated) = parse_worktree_porcelain(
                        &out.stdout,
                        &repository,
                        q.authority.data_home(),
                        q.authority.verified_read_roots(),
                        input.limit,
                    );
                    result["worktrees"] = json!(worktrees);
                    result["truncated"] = json!(truncated);
                }
                _ => return Err(GitReadError::new("git_query_invalid_input")),
            }
            let after = q.identity().await?;
            result["consistent"] = json!(before == after);
            result["finishedAt"] = json!(crate::capability::now());
            q.guard().await?;
            serde_json::to_writer(text::JsonLimit(0), &result)
                .map_err(|_| GitReadError::new("git_query_output_limit"))?;
            return Ok(result);
        }
        let origins = q
            .run(
                &["config", "--includes", "--get-all", "remote.origin.url"],
                &[0, 1],
            )
            .await?
            .stdout;
        let mut origin = Vec::new();
        let mut fields_truncated = Vec::new();
        for s in origins.split('\n').filter(|s| !s.is_empty()) {
            if origin.len() >= limits().origin_entries {
                return Err(GitReadError::new("git_query_origin_limit"));
            }
            if s.encode_utf16().count() > limits().preview_units
                && !fields_truncated.contains(&"origin")
            {
                fields_truncated.push("origin");
            }
            origin.push(text::origin(s));
        }
        let status_args = [
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=all",
        ];
        let raw = if input.operation != "log" {
            Some(q.run(&status_args, &[0]).await?.stdout)
        } else {
            None
        };
        let mut submodules = 0;
        if raw.is_some() {
            submodules = q
                .run(&["ls-files", "--stage", "-z"], &[0])
                .await?
                .stdout
                .split('\0')
                .filter(|s| s.starts_with("160000 "))
                .count();
        }
        let mut commits = Vec::new();
        if !before["head"].is_null() && input.operation != "status" {
            let count = format!(
                "--max-count={}",
                if input.operation == "log" {
                    input.limit
                } else {
                    1
                }
            );
            let log = q
                .run(
                    &[
                        "log",
                        &count,
                        "--no-decorate",
                        "--format=%H%x00%cI%x00%s%x00",
                    ],
                    &[0],
                )
                .await?
                .stdout;
            let fields: Vec<_> = log.split('\0').collect();
            for f in fields.as_chunks::<3>().0 {
                if commits.len() as u64
                    >= contract()["manifest"]["inputSchema"]["properties"]["limit"]["maximum"]
                        .as_u64()
                        .expect("compiled maximum")
                {
                    return Err(GitReadError::new("git_query_entry_limit"));
                }
                if f[2].encode_utf16().count() > limits().preview_units
                    && !fields_truncated.contains(&"commits.subject")
                {
                    fields_truncated.push("commits.subject");
                }
                commits.push(json!({"hash":peer_protocol::javascript_trim(f[0]),"committedAt":f[1],"subject":text::redact(f[2])}));
            }
        }
        let after = q.identity().await?;
        let mut consistent = before == after;
        if let Some(raw) = &raw {
            consistent = consistent && *raw == q.run(&status_args, &[0]).await?.stdout;
        }
        let mut result = json!({"repositoryPath":repository,"gitDirectory":git,"commonDirectory":common,"configurationSources":sources,"operation":input.operation,"startedAt":started,"finishedAt":crate::capability::now(),"head":before["head"],"branch":before["branch"],"unborn":before["head"].is_null(),"origin":origin,"consistent":consistent,"atomic":false,"commits":commits});
        if let Some(raw) = raw {
            let mut fields = raw.split('\0').filter(|s| !s.is_empty());
            let mut entries = Vec::new();
            let mut path_bytes = 0usize;
            let mut changed = 0;
            let mut untracked = 0;
            while let Some(row) = fields.next() {
                let b = row.as_bytes();
                if b.len() < 3 || b[2] != b' ' || !b[0].is_ascii() || !b[1].is_ascii() {
                    return Err(GitReadError::new("git_query_failed"));
                }
                if entries.len() >= limits().status_entries {
                    return Err(GitReadError::new("git_query_entry_limit"));
                }
                path_bytes = path_bytes.saturating_add(row.len() - 3);
                if path_bytes > limits().status_path_bytes {
                    return Err(GitReadError::new("git_query_path_limit"));
                }
                let mut entry = json!({"index":(b[0] as char).to_string(),"worktree":(b[1] as char).to_string(),"path":&row[3..]});
                if b[..2].iter().any(|c| b"RC".contains(c)) {
                    let from = fields
                        .next()
                        .ok_or_else(|| GitReadError::new("git_query_failed"))?;
                    path_bytes = path_bytes.saturating_add(from.len());
                    if path_bytes > limits().status_path_bytes {
                        return Err(GitReadError::new("git_query_path_limit"));
                    }
                    entry["from"] = json!(from);
                }
                if b[0] == b'?' {
                    untracked += 1;
                } else {
                    changed += 1;
                }
                entries.push(entry);
            }
            let clean = if !consistent || !keys.is_empty() {
                None
            } else if !entries.is_empty() {
                Some(false)
            } else if submodules > 0 {
                None
            } else {
                Some(true)
            };
            result["status"] = json!({"clean":clean,"filtersDisabled":!keys.is_empty(),"submoduleCount":submodules,"submodulesInspected":false,"changed":changed,"untracked":untracked,"entries":entries,"truncated":false});
        }
        if !fields_truncated.is_empty() {
            result["fieldsTruncated"] = json!(fields_truncated);
        }
        q.guard().await?;
        // Check while serializing, before a large observation copy is allocated.
        serde_json::to_writer(text::JsonLimit(0), &result)
            .map_err(|_| GitReadError::new("git_query_output_limit"))?;
        Ok(result)
    }
}
