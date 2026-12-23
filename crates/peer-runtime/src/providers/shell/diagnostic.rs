//! Closed grammar for built-in diagnostics. No stage can invoke a command interpreter.
use super::*;
use std::{collections::HashSet, time::Instant};

#[derive(Clone, Copy, PartialEq)]
enum Join {
    Always,
    Success,
    Failure,
    Pipe,
}
#[cfg(unix)]
mod occupancy;
enum Op {
    Children(PathBuf, bool),
    File(PathBuf),
    AppendFile(PathBuf),
    Search {
        path: PathBuf,
        pattern: regex::Regex,
        opts: operations::MatchOpts,
        globs: Vec<String>,
        show_path: bool,
    },
    GitRead {
        repo: PathBuf,
        args: Vec<String>,
    },
    Pass,
    Filter(Filter),

    Label(String),
    Date(bool),
    Version,
    Kernel(String),
    Memory,
    Volume(Vec<String>, bool),
    Directory(PathBuf, Option<usize>, bool),
    Names(PathBuf, usize, Listing),
    Occupancy(PathBuf, usize),
}
pub(super) struct PreparedRead {
    discarded: HashSet<usize>,
    steps: Vec<(Join, Op)>,
    home: PathBuf,
}
type Denial = (usize, &'static str);

mod operations;
mod syntax;
use crate::providers::local_access::{local, private as protected};
use operations::{Filter, Listing};
pub(crate) fn commands(input: &str) -> Option<Vec<Vec<String>>> {
    syntax::parse(input)
        .ok()
        .map(|batch| batch.into_iter().map(|c| c.argv).collect())
}

pub(super) fn needs_projection(input: &str) -> bool {
    // Keep directory enumeration on the privacy-filtered path even for write-enabled hosts.
    syntax::parse(input).is_ok_and(|commands| {
        commands.iter().any(|c| {
            matches!(
                c.argv[0].as_str(),
                "ls" | "find" | "stat" | "df" | "du" | "lsof" | "ps" | "vm_stat" | "sw_vers"
            )
        })
    })
}

/// True when a read-only command invokes a macOS system/inventory command that
/// `PreparedRead` projects in-process without spawning a shell.
pub(super) fn uses_host_inventory_projection(input: &str) -> bool {
    syntax::parse(input).is_ok_and(|commands| {
        commands.iter().any(|c| {
            matches!(
                c.argv[0].as_str(),
                "du" | "df" | "diskutil" | "lsof" | "ps" | "vm_stat" | "sw_vers" | "uname" | "date"
            )
        })
    })
}

/// True when a command is a pure read-only disk/stat query safe to retry via
/// OS Seatbelt `ReadOnlyExecKernel` when `PreparedRead` rejects a pipe/flag.
pub(super) fn can_route_du_or_stat_to_kernel(input: &str) -> bool {
    !input.contains("ps")
        && !input.contains("sqlite3")
        && peer_policy::classify_readonly_command(input).is_allowed()
}

pub(crate) fn is_readonly_git_argv(rest: &[&str]) -> bool {
    let mut idx = 0;
    while idx < rest.len() {
        match rest[idx] {
            "--no-pager" => idx += 1,
            "-C" => {
                if rest.get(idx + 1).is_none() {
                    return false;
                }
                idx += 2;
            }
            _ => break,
        }
    }
    let Some(&sub) = rest.get(idx) else {
        return false;
    };
    let tail = &rest[idx..];
    for arg in tail {
        if *arg == "--output"
            || arg.starts_with("--output=")
            || *arg == "-o"
            || *arg == "--ext-diff"
            || *arg == "--textconv"
            || *arg == "--exec-path"
            || arg.starts_with("--exec-path=")
            || *arg == "--git-dir"
            || arg.starts_with("--git-dir=")
            || *arg == "--work-tree"
            || arg.starts_with("--work-tree=")
            || *arg == "-c"
            || arg.starts_with("-c=")
        {
            return false;
        }
    }
    let sub_args = &tail[1..];
    match sub {
        "status" | "log" | "diff" | "show" | "rev-parse" | "ls-files" | "grep" | "ls-tree"
        | "rev-list" | "blame" | "describe" => true,
        "worktree" => matches!(sub_args.first(), Some(&"list")),
        "cat-file" => matches!(sub_args.first(), Some(&"-t" | &"-s" | &"-p" | &"-e")),
        "branch" => {
            let forbidden = sub_args.iter().any(|a| {
                matches!(
                    *a,
                    "-d" | "-D"
                        | "-m"
                        | "-M"
                        | "-c"
                        | "-C"
                        | "-f"
                        | "--force"
                        | "--delete"
                        | "--move"
                        | "--copy"
                        | "--set-upstream-to"
                        | "-u"
                        | "--unset-upstream"
                        | "--edit-description"
                ) || a.starts_with("--set-upstream-to=")
            });
            !forbidden
                && sub_args.iter().all(|a| {
                    a.starts_with('-')
                        || sub_args.iter().any(|f| {
                            matches!(
                                *f,
                                "--list"
                                    | "-l"
                                    | "--contains"
                                    | "--no-contains"
                                    | "--merged"
                                    | "--no-merged"
                                    | "--points-at"
                            )
                        })
                })
        }
        "tag" => {
            let forbidden = sub_args.iter().any(|a| {
                matches!(
                    *a,
                    "-d" | "--delete" | "-a" | "-s" | "-u" | "-f" | "-m" | "-F"
                ) || a.starts_with("-m")
                    || a.starts_with("-F")
            });
            !forbidden
                && (sub_args.is_empty()
                    || sub_args.iter().any(|a| {
                        matches!(
                            *a,
                            "-l" | "--list"
                                | "--contains"
                                | "--no-contains"
                                | "--merged"
                                | "--no-merged"
                                | "--points-at"
                        )
                    }))
        }
        _ => false,
    }
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

impl PreparedRead {
    pub(super) fn owned(&self) -> bool {
        #[cfg(target_os = "macos")]
        return self
            .steps
            .iter()
            .any(|(_, op)| matches!(op,Op::Filter(f) if f.stage().is_some()));
        #[cfg(not(target_os = "macos"))]
        false
    }
    pub(super) fn parse(
        command: &str,
        cwd: &Path,
        _workspace: &Path,
        home: &Path,
    ) -> Result<Self, Denial> {
        let mut steps = vec![];
        let mut discarded = HashSet::new();
        for (i, cmd) in syntax::parse(command)?.into_iter().enumerate() {
            let stage = i + 1;
            let join = cmd.join;
            let a = cmd.argv.iter().map(String::as_str).collect::<Vec<_>>();
            let invalid = (stage, "unsupported_diagnostic");
            let target = |raw: &str| {
                if raw.is_empty()
                    || raw.starts_with(['-', '+'])
                    || raw.starts_with("//")
                    || raw.contains(['*', '=', '\\'])
                {
                    return Err(invalid);
                }
                let has_parent = Path::new(raw)
                    .components()
                    .any(|c| c == std::path::Component::ParentDir);
                let raw_path = if raw == "~" || raw.starts_with("~/") {
                    let tail = raw.strip_prefix("~/").unwrap_or("");
                    if tail.starts_with('/') {
                        return Err(invalid);
                    }
                    local(&std::env::home_dir().ok_or(invalid)?.join(tail))
                } else {
                    local(&cwd.join(raw))
                };
                // Allow `..` only when it resolves to a real non-protected path
                // (e.g. sibling worktree `../thresher`); nonexistent `../foo` or
                // any escape into protected roots remains denied.
                let path = if has_parent {
                    let norm = normalize_lexical(&raw_path);
                    let canon = norm.canonicalize().map_err(|_| invalid)?;
                    local(&canon)
                } else {
                    raw_path.components().collect::<PathBuf>()
                };
                if !path.is_absolute()
                    || matches!(path.to_str(), Some("/" | "/Users" | "/Volumes"))
                    || path.starts_with("/Network")
                    || path.starts_with("/net")
                    || path.starts_with("/System/Volumes/Data")
                    || protected(&path, home)
                {
                    return Err((stage, "path_denied"));
                }
                Ok(path)
            };
            if let Some((filter, n)) = operations::filters(&a) {
                if join == Join::Pipe {
                    if a.len() != n {
                        return Err(invalid);
                    }
                    steps.push((Join::Pipe, Op::Filter(filter)));
                } else if let [raw] = &a[n..] {
                    let path = target(raw)?;
                    if let Filter::Match {
                        pattern,
                        opts,
                        globs,
                    } = filter
                    {
                        if path.is_dir() || opts.files_only {
                            steps.push((
                                join,
                                Op::Search {
                                    path,
                                    pattern,
                                    opts,
                                    globs,
                                    show_path: !opts.no_filename,
                                },
                            ));
                        } else {
                            steps.push((join, Op::File(path)));
                            steps.push((
                                Join::Pipe,
                                Op::Filter(Filter::Match {
                                    pattern,
                                    opts,
                                    globs,
                                }),
                            ));
                        }
                    } else {
                        steps.push((join, Op::File(path)));
                        steps.push((Join::Pipe, Op::Filter(filter)));
                    }
                } else if let Filter::Match {
                    pattern,
                    opts,
                    globs,
                } = filter
                {
                    let targets_raw: Vec<&str> = if n >= a.len() && a[0] == "rg" {
                        vec!["."]
                    } else if n < a.len() {
                        a[n..].to_vec()
                    } else {
                        return Err(invalid);
                    };
                    for (idx, raw) in targets_raw.iter().enumerate() {
                        steps.push((
                            if idx == 0 { join } else { Join::Pipe },
                            Op::Search {
                                path: target(raw)?,
                                pattern: pattern.clone(),
                                opts,
                                globs: globs.clone(),
                                show_path: !opts.no_filename,
                            },
                        ));
                    }
                } else {
                    return Err(invalid);
                }
            } else if join == Join::Pipe {
                if a.as_slice() != ["cat"] {
                    return Err(invalid);
                }
                steps.push((Join::Pipe, Op::Pass));
            } else {
                match a.as_slice() {
                    ["du", rest @ ..] => {
                        let (paths, depth, human) = operations::measure(rest).ok_or(invalid)?;
                        for (idx, p) in paths.iter().enumerate() {
                            let op = if let Some(dir) = p.strip_suffix("/*") {
                                if depth != 0 {
                                    return Err(invalid);
                                }
                                Op::Children(target(dir)?, human)
                            } else {
                                Op::Directory(target(p)?, Some(depth), human)
                            };
                            steps.push((if idx == 0 { join } else { Join::Pipe }, op));
                        }
                    }
                    _ => {
                        let op = match a.as_slice() {
                            ["pwd"] => Op::Label(cwd.display().to_string()),
                            ["cat", rest @ ..]
                                if !rest.is_empty()
                                    && rest.iter().all(|p| !p.starts_with('-') || *p == "-n") =>
                            {
                                let number_lines = rest.contains(&"-n");
                                let files: Vec<&&str> =
                                    rest.iter().filter(|p| **p != "-n").collect();
                                if files.is_empty() {
                                    return Err(invalid);
                                }
                                let mut iter = files.into_iter();
                                let first = target(iter.next().unwrap())?;
                                steps.push((join, Op::File(first)));
                                for extra in iter {
                                    steps.push((Join::Pipe, Op::AppendFile(target(extra)?)));
                                }
                                if number_lines {
                                    steps.push((
                                        Join::Pipe,
                                        Op::Filter(Filter::NumberLines { all: true }),
                                    ));
                                }
                                if cmd
                                    .redirects
                                    .iter()
                                    .any(|r| matches!(r, syntax::Redirect::DiscardOut))
                                {
                                    discarded.insert(steps.len() - 1);
                                }
                                continue;
                            }
                            ["git", rest @ ..] => {
                                let (repo, git_args) = parse_readonly_git(rest, cwd, &target)
                                    .ok_or((stage, "unsupported_git_subcommand"))?;
                                Op::GitRead {
                                    repo,
                                    args: git_args,
                                }
                            }
                            ["stat", p] => {
                                let path = target(p)?;
                                if path == Path::new("/private/tmp") {
                                    return Err(invalid);
                                }
                                Op::Directory(path, None, false)
                            }
                            ["ls" | "find", ..] => {
                                let (raw, depth, listing) =
                                    operations::listing(&a).ok_or(invalid)?;
                                Op::Names(target(raw)?, depth, listing)
                            }
                            ["lsof", rest @ ..] => {
                                let mut args = rest;
                                while matches!(args.first(), Some(&"-n" | &"-P" | &"-nP")) {
                                    args = &args[1..]
                                }
                                match args {
                                    [p] => Op::Occupancy(target(p)?, 0),
                                    ["+d", p] => Op::Occupancy(target(p)?, 1),
                                    ["+D", p] => Op::Occupancy(target(p)?, 48),
                                    _ => return Err((stage, "process_visibility_denied")),
                                }
                            }
                            ["echo", labels @ ..] => Op::Label(labels.join(" ")),
                            ["date"] => Op::Date(false),
                            ["date", "+%Y-%m-%d %H:%M:%S %Z (%z)"] => Op::Date(true),
                            ["sw_vers"] => Op::Version,
                            ["uname"] => Op::Kernel("-s".into()),
                            ["uname", f @ ("-a" | "-m" | "-s" | "-r")] => Op::Kernel(f.to_string()),
                            ["vm_stat"] => Op::Memory,
                            ["df", ..] | ["diskutil", "info" | "list", ..] => {
                                let mut paths = &a[1..];
                                let human = paths.first() != Some(&"-k");
                                if a[0] == "diskutil" {
                                    paths = &paths[1..];
                                    if paths.len() > 1 {
                                        return Err(invalid);
                                    }
                                } else if matches!(paths.first(), Some(&"-k" | &"-h")) {
                                    paths = &paths[1..]
                                }
                                if paths.iter().any(|p| {
                                    !matches!(
                                        *p,
                                        "/" | "/System/Volumes/Data" | "/private/tmp" | "/tmp"
                                    )
                                }) {
                                    return Err((stage, "volume_not_allowed"));
                                }
                                Op::Volume(paths.iter().map(|p| p.to_string()).collect(), human)
                            }

                            ["sqlite3", ..] => return Err((stage, "adapter_unavailable")),
                            ["ps", ..] => return Err((stage, "process_visibility_denied")),
                            _ => return Err(invalid),
                        };
                        steps.push((join, op));
                    }
                }
            }
            if cmd
                .redirects
                .iter()
                .any(|r| matches!(r, syntax::Redirect::DiscardOut))
            {
                discarded.insert(steps.len() - 1);
            }
        }
        Ok(Self {
            steps,
            discarded,
            home: home.into(),
        })
    }
    pub(super) fn facts(&self) -> Value {
        let targets = self
            .steps
            .iter()
            .filter_map(|(_, op)| match op {
                Op::Directory(p, ..)
                | Op::Names(p, ..)
                | Op::File(p)
                | Op::AppendFile(p)
                | Op::Search { path: p, .. }
                | Op::GitRead { repo: p, .. }
                | Op::Occupancy(p, _)
                | Op::Children(p, _) => Some(json!({"directory":p})),
                Op::Volume(v, _) => Some(json!({"localVolumes":v})),
                _ => None,
            })
            .collect::<Vec<_>>();
        json!({"kind":"builtin","targets":targets,"stages":self.steps.len()})
    }
}

#[cfg(unix)]
mod unix;
#[derive(Default)]
struct Rows {
    items: Vec<(u64, String)>,
    partial: bool,
    private: bool,
    plain: bool,
    identities: std::collections::HashMap<(u64, u64), PathBuf>,
    directories: HashSet<String>,
    human: bool,
}
fn parse_readonly_git(
    rest: &[&str],
    cwd: &Path,
    target: &impl Fn(&str) -> Result<PathBuf, Denial>,
) -> Option<(PathBuf, Vec<String>)> {
    if !is_readonly_git_argv(rest) {
        return None;
    }
    let mut repo = cwd.to_path_buf();
    let mut idx = 0;
    while idx < rest.len() {
        match rest[idx] {
            "--no-pager" => idx += 1,
            "-C" => {
                let raw = rest.get(idx + 1)?;
                repo = target(raw).ok()?;
                idx += 2;
            }
            _ => break,
        }
    }
    let tail = &rest[idx..];
    if tail.is_empty() {
        return None;
    }
    let mut args = vec![
        "-c".to_owned(),
        "core.hooksPath=/dev/null".to_owned(),
        "-c".to_owned(),
        "core.pager=cat".to_owned(),
        "-c".to_owned(),
        "core.fsmonitor=false".to_owned(),
        "-c".to_owned(),
        "core.quotePath=false".to_owned(),
    ];
    args.extend(tail.iter().map(|s| (*s).to_owned()));
    Some((repo, args))
}

fn run_readonly_git(
    repo: &Path,
    home: &Path,
    args: &[String],
    deadline: Instant,
) -> Result<(String, Option<String>, i32), &'static str> {
    if Instant::now() >= deadline {
        return Err("diagnostic_interrupted");
    }
    let canonical = repo.canonicalize().map_err(|_| "directory_unavailable")?;
    if !canonical.is_dir() || protected(&canonical, home) {
        return Err("directory_unavailable");
    }
    let mut cmd = std::process::Command::new("git");
    cmd.arg("-C")
        .arg(&canonical)
        .args(args)
        .env_clear()
        .env(
            "PATH",
            "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin",
        )
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().map_err(|_| "adapter_unavailable")?;
    let max_wait = deadline
        .saturating_duration_since(Instant::now())
        .min(Duration::from_secs(15));
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if start.elapsed() < max_wait => {
                std::thread::sleep(Duration::from_millis(15));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("diagnostic_interrupted");
            }
        }
    };
    use std::io::Read;
    let mut buf = Vec::new();
    let mut truncated = false;
    if let Some(out) = child.stdout.take() {
        let _ = out.take(65537).read_to_end(&mut buf);
        if buf.len() > 65536 {
            buf.truncate(65536);
            truncated = true;
        }
    }
    let mut err_buf = Vec::new();
    if let Some(err) = child.stderr.take() {
        let _ = err.take(4096).read_to_end(&mut err_buf);
    }
    let mut stdout = String::from_utf8_lossy(&buf).into_owned();
    if truncated {
        if !stdout.is_empty() && !stdout.ends_with('\n') {
            stdout.push('\n');
        }
        stdout.push_str("[truncated]\n");
    }
    let stderr = if err_buf.is_empty() {
        None
    } else {
        Some(peer_store::memory_markdown::redact_credential_text(
            &String::from_utf8_lossy(&err_buf),
        ))
    };
    Ok((stdout, stderr, status.code().unwrap_or(1)))
}

#[allow(clippy::too_many_arguments)]
fn search_path_readonly(
    root: &Path,
    home: &Path,
    pattern: &regex::Regex,
    opts: operations::MatchOpts,
    globs: &[String],
    show_path: bool,
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<(String, bool), &'static str> {
    let mut out = String::new();
    let mut privacy = false;
    let mut stack = vec![root.to_path_buf()];
    let mut bytes_read = 0usize;
    let mut matches = 0usize;
    const MAX_BYTES: usize = 2 * 1024 * 1024;
    const MAX_MATCHES: usize = 500;
    while let Some(current) = stack.pop() {
        if cancel.is_cancelled() || Instant::now() >= deadline {
            return Err("diagnostic_interrupted");
        }
        if matches >= MAX_MATCHES || bytes_read >= MAX_BYTES {
            break;
        }
        let Ok(meta) = std::fs::symlink_metadata(&current) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if protected(&current, home) {
            privacy = true;
            continue;
        }
        if meta.is_dir() {
            let Ok(entries) = std::fs::read_dir(&current) else {
                continue;
            };
            let mut kids = Vec::new();
            for entry in entries.flatten() {
                let name = entry.file_name();
                if matches!(name.to_str(), Some(".git" | "node_modules" | "target")) {
                    continue;
                }
                kids.push(entry.path());
            }
            kids.sort();
            for kid in kids.into_iter().rev() {
                stack.push(kid);
            }
            continue;
        }
        if !meta.is_file() || meta.len() > 512 * 1024 {
            continue;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.nlink() != 1 {
                continue;
            }
        }
        let rel = current
            .strip_prefix(root)
            .unwrap_or(&current)
            .to_string_lossy();
        if !globs.is_empty() && !globs.iter().any(|g| operations::glob_matches(g, &rel)) {
            continue;
        }
        let label = current.to_string_lossy();
        if opts.files_only {
            out.push_str(&format!("{label}\n"));
            matches += 1;
            continue;
        }
        let Ok(data) = std::fs::read(&current) else {
            continue;
        };
        if data.contains(&0) {
            continue;
        }
        bytes_read = bytes_read.saturating_add(data.len());
        let Ok(text) = std::str::from_utf8(&data) else {
            continue;
        };
        let lines: Vec<&str> = text.lines().collect();
        let mut matched_lines = Vec::<usize>::new();
        for (i, line) in lines.iter().enumerate() {
            if pattern.is_match(line) != opts.invert {
                matched_lines.push(i);
                if opts.max_count.is_some_and(|max| matched_lines.len() >= max)
                    || matches + matched_lines.len() >= MAX_MATCHES
                {
                    break;
                }
            }
        }
        if matched_lines.is_empty() {
            continue;
        }
        if opts.quiet {
            break;
        }
        if opts.list_files {
            out.push_str(&format!("{label}\n"));
            matches += 1;
            continue;
        }
        if opts.count_only {
            out.push_str(&format!("{label}:{}\n", matched_lines.len()));
            matches += matched_lines.len();
            continue;
        }
        if opts.only_matching && !opts.invert {
            for i in matched_lines {
                for m in pattern.find_iter(lines[i]) {
                    matches += 1;
                    if show_path {
                        if opts.number {
                            out.push_str(&format!("{label}:{}:{}\n", i + 1, m.as_str()));
                        } else {
                            out.push_str(&format!("{label}:{}\n", m.as_str()));
                        }
                    } else if opts.number {
                        out.push_str(&format!("{}:{}\n", i + 1, m.as_str()));
                    } else {
                        out.push_str(m.as_str());
                        out.push('\n');
                    }
                }
            }
            continue;
        }
        let matched_set: HashSet<usize> = matched_lines.iter().copied().collect();
        let mut included = vec![false; lines.len()];
        for &i in &matched_lines {
            let lo = i.saturating_sub(opts.before);
            let hi = (i + opts.after + 1).min(lines.len());
            for slot in &mut included[lo..hi] {
                *slot = true;
            }
        }
        for (i, line) in lines.iter().enumerate() {
            if !included[i] {
                continue;
            }
            if matched_set.contains(&i) {
                matches += 1;
            }
            let sep = if matched_set.contains(&i) { ':' } else { '-' };
            if show_path {
                if opts.number {
                    out.push_str(&format!("{label}{sep}{}{sep}{line}\n", i + 1));
                } else {
                    out.push_str(&format!("{label}{sep}{line}\n"));
                }
            } else if opts.number {
                out.push_str(&format!("{}{sep}{line}\n", i + 1));
            } else {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    Ok((out, privacy))
}

fn size(n: u64, human: bool) -> String {
    if !human {
        return format!("{} KiB", n.div_ceil(1024));
    }
    let mut f = n as f64;
    for unit in ["B", "KiB", "MiB", "GiB", "TiB", "PiB"] {
        if f < 1024. {
            return format!("{f:.1} {unit}");
        }
        f /= 1024.;
    }
    format!("{n} B")
}

impl PreparedRead {
    pub(super) async fn run(
        self,
        port: EffectAdmission,
        cancel: CancellationToken,
        timeout: Duration,
    ) -> EffectOutcome {
        let deadline = Instant::now() + timeout.min(Duration::from_secs(15));
        #[cfg(unix)]
        let mut handles = std::collections::HashMap::new();
        let mut skipped = HashSet::<usize>::new();
        #[cfg(unix)]
        for (index, (_, op)) in self.steps.iter().enumerate() {
            if let Op::Directory(path, ..)
            | Op::Names(path, ..)
            | Op::File(path)
            | Op::AppendFile(path)
            | Op::Occupancy(path, _)
            | Op::Children(path, _) = op
            {
                if cancel.is_cancelled() || port.check().await.is_err() {
                    return EffectOutcome::not_dispatched("diagnostic_interrupted");
                }
                if let Err(error) = port.read_scope(path.clone()).await {
                    if error.0 == "directory_unavailable" {
                        skipped.insert(index);
                        continue;
                    }
                    let mut out = EffectOutcome::not_dispatched("read_only_shell_denied");
                    out.output = json!({"code":"read_only_shell_denied","dispatched":false,"stage":index+1,"reason":"path_denied"});
                    return out;
                }
                let fd = match unix::target(path, op) {
                    Ok(fd) => fd,
                    Err(rustix::io::Errno::NOENT | rustix::io::Errno::ACCESS) => {
                        skipped.insert(index);
                        continue;
                    }
                    Err(_) => {
                        let mut out = EffectOutcome::not_dispatched("read_only_shell_denied");
                        out.output = json!({"code":"read_only_shell_denied","dispatched":false,"stage":index+1,"reason":"directory_unavailable"});
                        return out;
                    }
                };
                handles.insert(index, fd);
            }
        }
        #[cfg(unix)]
        if !skipped.is_empty()
            && handles.is_empty()
            && !self.steps.iter().enumerate().skip(1).any(|(i, (j, _))| {
                !skipped.contains(&i) && matches!(j, Join::Failure | Join::Always)
            })
        {
            let mut out = EffectOutcome::not_dispatched("directory_unavailable");
            out.output =
                json!({"code":"directory_unavailable","dispatched":false,"skipped":skipped.len()});
            return out;
        }
        #[cfg(unix)]
        let remaining = Arc::new(std::sync::atomic::AtomicUsize::new(50000));
        let mut stdout = String::new();
        let mut rows = Rows::default();
        let mut statuses = Vec::new();
        let mut failed = false;
        let mut privacy = false;
        let mut occupancy = false;
        let mut unknown = false;
        let mut stream = String::new();
        let mut stderr_out = String::new();
        let mut git_exit_code: Option<i32> = None;
        let mut budget = 2_000_000usize;
        let mut skip_pipeline = false;
        let mut partial = false;
        #[cfg(target_os = "macos")]
        let mut native_stages: Vec<usize> = vec![];
        #[cfg(not(target_os = "macos"))]
        let native_stages: Vec<usize> = vec![];
        for (index, (join, op)) in self.steps.into_iter().enumerate() {
            if cancel.is_cancelled() || Instant::now() >= deadline || port.check().await.is_err() {
                if statuses.is_empty() {
                    return EffectOutcome::not_dispatched("diagnostic_interrupted");
                }
                let mut outcome = EffectOutcome::failed("diagnostic_interrupted");
                outcome.output = json!({"stages":statuses,"cancelled":cancel.is_cancelled(),"timedOut":Instant::now()>=deadline});
                return outcome;
            }
            if join != Join::Pipe {
                flush(&mut rows, &mut stream);
                if stdout.len() < 65536 {
                    stdout.push_str(&stream);
                }
                stream.clear();
                skip_pipeline =
                    (join == Join::Success && failed) || (join == Join::Failure && !failed);
                if skip_pipeline {
                    statuses.push(json!({"stage":index+1,"skipped":true}));
                    continue;
                }
                failed = false;
            } else if skip_pipeline || failed {
                continue;
            }
            if skipped.contains(&index) {
                failed = !matches!(op, Op::Directory(..) | Op::Children(..));
                statuses
                    .push(json!({"stage":index+1,"skipped":true,"reason":"directory_unavailable"}));
                continue;
            }
            let result = match op {
                Op::Label(s) => Ok(s),
                Op::Date(f) => {
                    let t = time::OffsetDateTime::now_utc();
                    Ok(if f {
                        format!(
                            "{} {:02}:{:02}:{:02} UTC (+0000)",
                            t.date(),
                            t.hour(),
                            t.minute(),
                            t.second()
                        )
                    } else {
                        t.to_string()
                    })
                }
                #[cfg(target_os = "macos")]
                Op::Version => sysinfo::System::os_version()
                    .map(|v| format!("macOS {v}"))
                    .ok_or("system_unavailable"),
                #[cfg(target_os = "macos")]
                Op::Memory => {
                    let mut s = sysinfo::System::new();
                    s.refresh_memory();
                    Ok(format!(
                        "total {} available {}",
                        s.total_memory(),
                        s.available_memory()
                    ))
                }
                #[cfg(target_os = "macos")]
                Op::Kernel(flag) => {
                    let arch = std::env::consts::ARCH;
                    let release = sysinfo::System::kernel_version().unwrap_or_default();
                    Ok(match flag.as_str() {
                        "-s" => "Darwin".into(),
                        "-m" => arch.into(),
                        "-r" => release,
                        _ => format!("Darwin {release} {arch}"),
                    })
                }
                #[cfg(target_os = "macos")]
                Op::Volume(paths, human) => unix::volumes(paths, human),
                #[cfg(unix)]
                Op::Directory(ref path, ..)
                | Op::Names(ref path, ..)
                | Op::Children(ref path, _)
                | Op::Occupancy(ref path, _) => {
                    let path = path.clone();
                    let scan_path = path.clone();
                    let mode = match op {
                        Op::Names(_, d, _) | Op::Occupancy(_, d) => (Some(d), false, true, false),
                        Op::Directory(_, depth, human) => (depth, human, false, false),
                        Op::Children(_, human) => (Some(1), human, false, true),
                        _ => unreachable!(),
                    };
                    let remaining = remaining.clone();
                    let Some(fd) = handles.remove(&index) else {
                        return EffectOutcome::not_dispatched("read_only_shell_denied");
                    };
                    let home = self.home.clone();
                    let token = cancel.clone();
                    match tokio::task::spawn_blocking(move || {
                        unix::scan(fd, &scan_path, &home, mode, deadline, &token, remaining)
                    })
                    .await
                    {
                        Ok(Ok(r)) => {
                            privacy |= r.private;
                            rows.partial |= r.partial;
                            rows.human = r.human;
                            if let Op::Names(_, _, ref listing) = op {
                                rows.plain = true;
                                rows.items
                                    .extend(r.items.into_iter().filter_map(|(bytes, p)| {
                                        let name = Path::new(&p).file_name()?.to_str()?;
                                        let dir = r.directories.contains(&p);
                                        if (!listing.hidden && name.starts_with('.'))
                                            || listing.directory.is_some_and(|d| d != dir)
                                            || listing
                                                .pattern
                                                .as_ref()
                                                .is_some_and(|re| !re.is_match(name))
                                        {
                                            return None;
                                        }
                                        let label = if listing.recursive {
                                            p.clone()
                                        } else {
                                            name.to_string()
                                        };
                                        Some((
                                            bytes,
                                            if listing.long {
                                                format!(
                                                    "{}\t{bytes} B\t{label}",
                                                    if dir { "dir" } else { "file" }
                                                )
                                            } else {
                                                label
                                            },
                                        ))
                                    }));
                                rows.items.sort_by(|a, b| a.1.cmp(&b.1));
                                if listing.sort_by_size {
                                    rows.items.sort_by_key(|a| std::cmp::Reverse(a.0));
                                } else if listing.sort_by_mtime {
                                    rows.items.sort_by(|a, b| {
                                        let mt = |label: &str| {
                                            let p = if listing.recursive {
                                                PathBuf::from(
                                                    label.rsplit('\t').next().unwrap_or(label),
                                                )
                                            } else {
                                                path.join(
                                                    label.rsplit('\t').next().unwrap_or(label),
                                                )
                                            };
                                            std::fs::symlink_metadata(p)
                                                .and_then(|m| m.modified())
                                                .ok()
                                        };
                                        mt(&b.1).cmp(&mt(&a.1))
                                    });
                                }
                                if listing.dir_only && rows.items.is_empty() {
                                    rows.items.push((0, path.display().to_string()));
                                }
                            } else if matches!(op, Op::Occupancy(..)) {
                                occupancy = true;
                                rows.plain = true;
                                if let Some(matches) =
                                    occupancy::inspect(&r.identities, deadline, &cancel).await
                                {
                                    rows.items.extend(matches.into_iter().map(|line| (0, line)));
                                } else {
                                    unknown = true;
                                    rows.partial = true;
                                }
                            } else {
                                rows.items.extend(r.items);
                            }
                            Ok(String::new())
                        }
                        _ => Err("directory_unavailable"),
                    }
                }

                Op::Pass => Ok(String::new()),
                #[cfg(unix)]
                Op::File(_) | Op::AppendFile(_) => {
                    use std::io::Read;
                    let append = matches!(op, Op::AppendFile(_));
                    let Some(fd) = handles.remove(&index) else {
                        return EffectOutcome::not_dispatched("read_only_shell_denied");
                    };
                    let mut bytes = Vec::new();
                    if std::fs::File::from(fd)
                        .take(budget as u64 + 1)
                        .read_to_end(&mut bytes)
                        .is_err()
                        || bytes.len() > budget
                        || bytes.contains(&0)
                    {
                        Err("input_unavailable")
                    } else {
                        budget -= bytes.len();
                        String::from_utf8(bytes)
                            .map(|data| {
                                if append {
                                    if !stream.is_empty() && !stream.ends_with('\n') {
                                        stream.push('\n');
                                    }
                                    stream.push_str(&data);
                                } else {
                                    stream = data;
                                }
                                String::new()
                            })
                            .map_err(|_| "input_unavailable")
                    }
                }
                Op::Search {
                    path,
                    pattern,
                    opts,
                    globs,
                    show_path,
                } => {
                    if let Err(error) = port.read_scope(path.clone()).await {
                        if error.0 == "directory_unavailable" {
                            Err("directory_unavailable")
                        } else {
                            let mut out = EffectOutcome::not_dispatched("read_only_shell_denied");
                            out.output = json!({"code":"read_only_shell_denied","dispatched":false,"stage":index+1,"reason":"path_denied"});
                            return out;
                        }
                    } else {
                        let home = self.home.clone();
                        let token = cancel.clone();
                        match tokio::task::spawn_blocking(move || {
                            search_path_readonly(
                                &path, &home, &pattern, opts, &globs, show_path, deadline, &token,
                            )
                        })
                        .await
                        {
                            Ok(Ok((found, hit_privacy))) => {
                                privacy |= hit_privacy;
                                if !stream.is_empty() && !stream.ends_with('\n') {
                                    stream.push('\n');
                                }
                                stream.push_str(&found);
                                Ok(String::new())
                            }
                            Ok(Err(code)) => Err(code),
                            Err(_) => Err("input_unavailable"),
                        }
                    }
                }
                Op::GitRead { repo, args } => {
                    if let Err(error) = port.read_scope(repo.clone()).await {
                        if error.0 == "directory_unavailable" {
                            Err("directory_unavailable")
                        } else {
                            let mut out = EffectOutcome::not_dispatched("read_only_shell_denied");
                            out.output = json!({"code":"read_only_shell_denied","dispatched":false,"stage":index+1,"reason":"path_denied"});
                            return out;
                        }
                    } else {
                        let home = self.home.clone();
                        match tokio::task::spawn_blocking(move || {
                            run_readonly_git(&repo, &home, &args, deadline)
                        })
                        .await
                        {
                            Ok(Ok((output, err_opt, code))) => {
                                stream = output;
                                if let Some(err_text) = err_opt {
                                    stderr_out.push_str(&err_text);
                                }
                                if code != 0 {
                                    git_exit_code = Some(code);
                                    Err("git_command_failed")
                                } else {
                                    Ok(String::new())
                                }
                            }
                            Ok(Err(code)) => Err(code),
                            Err(_) => Err("adapter_unavailable"),
                        }
                    }
                }
                Op::Filter(filter) => {
                    if let Filter::Sort {
                        reverse,
                        numeric: true,
                    } = filter
                        && !rows.plain
                        && !rows.items.is_empty()
                    {
                        rows.items.sort_by_key(|r| r.0);
                        if reverse {
                            rows.items.reverse()
                        }
                    } else {
                        flush(&mut rows, &mut stream);
                        #[cfg(target_os = "macos")]
                        if !unknown
                            && port.execution_owner().is_some()
                            && let Some(stage) = filter.stage()
                        {
                            if port.command_starting().await.is_err() {
                                return EffectOutcome::failed("diagnostic_interrupted");
                            }
                            let Ok(mut running) = stage.start() else {
                                return EffectOutcome::failed("sandbox_unavailable");
                            };
                            let pid = running.pid().unwrap_or(0);
                            if pid == 0 || port.command_started(pid).await.is_err() {
                                let _ = running.stop_and_attest().await;
                                return EffectOutcome::failed(
                                    "native_process_recorder_unavailable",
                                );
                            }
                            match running
                                .finish(stream.as_bytes(), deadline.into(), &cancel)
                                .await
                            {
                                Ok(receipt) if receipt.exit == Some(0) && !receipt.truncated => {
                                    native_stages.push(index + 1);
                                    let data = String::from_utf8_lossy(&receipt.stdout);
                                    stream = if matches!(filter, Filter::Count(_)) {
                                        data.trim_start().to_string()
                                    } else {
                                        data.into_owned()
                                    };
                                }
                                _ => return EffectOutcome::failed("sandbox_stage_failed"),
                            }
                        } else {
                            stream = filter.apply(&stream, unknown);
                        }
                        #[cfg(not(target_os = "macos"))]
                        {
                            stream = filter.apply(&stream, unknown);
                        }
                        if matches!(filter, Filter::Match { .. }) && stream.is_empty() {
                            failed = true
                        }
                    }
                    Ok(String::new())
                }
                #[cfg(not(target_os = "macos"))]
                _ => Err("system_unavailable"),
            };
            match result {
                Ok(s) => {
                    if !s.is_empty() {
                        stream.push_str(&s);
                        stream.push('\n')
                    }
                }
                Err(code) => {
                    failed = true;
                    statuses.push(json!({"stage":index+1,"error":code}));
                    continue;
                }
            }
            partial |= rows.partial;
            if self.discarded.contains(&index) {
                rows = Rows::default();
                stream.clear();
            }
            statuses.push(json!({"stage":index+1,"ok":!failed}));
        }
        flush(&mut rows, &mut stream);
        stdout.push_str(&stream);
        if cancel.is_cancelled() || port.check().await.is_err() {
            let mut outcome = EffectOutcome::failed("diagnostic_interrupted");
            outcome.output = json!({"stages":statuses,"cancelled":cancel.is_cancelled()});
            return outcome;
        }
        if !skipped.is_empty() {
            stdout.push_str(&format!(
                "已跳过 {} 个无法访问的位置，仅显示其余结果。\n",
                skipped.len()
            ));
        }
        if privacy {
            stdout.push_str("已自动跳过系统隐私目录\n");
        }
        if occupancy {
            stdout.push_str("仅检查当前用户进程\n");
            if unknown && !stdout.contains("无法确认占用") {
                stdout.push_str("无法确认占用\n");
            }
        }
        if stdout.len() > 65536 {
            partial = true;
            let mut boundary = 65480;
            while !stdout.is_char_boundary(boundary) {
                boundary -= 1
            }
            stdout.truncate(boundary);
            stdout.push_str("\n[partial output]\n")
        }
        EffectOutcome {
            status: if failed { "failed" } else { "success" },
            output: json!({
                "stdout": stdout,
                "nativeStages": native_stages,
                "partial": privacy || partial || !skipped.is_empty(),
                "stderr": stderr_out,
                "exitCode": if failed { git_exit_code.unwrap_or(1) } else { 0 },
                "stages": statuses,
                "timedOut": false,
                "cancelled": false
            }),
            error: failed.then_some(if git_exit_code.is_some() {
                "git_command_failed"
            } else {
                "diagnostic_failed"
            }),
            artifacts: vec![],
            ended: true,
            materialization: None,
            input_diagnostic: None,
            not_dispatched: false,
        }
    }
}
fn flush(rows: &mut Rows, out: &mut String) {
    for (bytes, name) in rows.items.drain(..) {
        if out.len() > 1_990_000 {
            rows.partial = true;
            break;
        }
        if rows.plain {
            out.push_str(&name);
            out.push('\n');
        } else {
            out.push_str(&format!("{}\t{name}\n", size(bytes, rows.human)))
        }
    }
    rows.plain = false;
    if rows.partial {
        out.push_str("[partial scan]\n");
        rows.partial = false
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    async fn execute(cmd: &str, ws: &Path) -> EffectOutcome {
        let token = CancellationToken::new();
        let (port, _host) = EffectAdmission::spawn_read_only_host(token.clone(), || true);
        let plan = PreparedRead::parse(cmd, ws, ws, &ws.join("private")).unwrap();
        plan.run(port, token, Duration::from_secs(5)).await
    }
    #[test]
    fn temporary_root_only_admits_aggregate_usage() {
        let ws = Path::new("/work");
        let parse = |cmd: &str| PreparedRead::parse(cmd, ws, ws, Path::new("/Users/owner"));
        for alias in ["/tmp", "/private/tmp"] {
            for flag in ["-sh", "-sk"] {
                let plan = parse(&format!("du {flag} {alias}")).unwrap();
                assert!(
                    matches!(&plan.steps[0].1, Op::Directory(path, Some(0), _) if path == Path::new("/private/tmp"))
                );
                assert!(parse(&format!("du {flag} {alias}/safe")).is_ok());
            }
            for cmd in ["stat", "du -d 0", "du -hd 5"] {
                assert!(parse(&format!("{cmd} {alias}/.")).is_err());
            }
            for child in [".ssh", "Keychains", "../etc"] {
                assert!(parse(&format!("du -sh {alias}/{child}")).is_err());
            }
        }
        assert!(parse("du -sh /").is_err());
    }

    #[tokio::test]
    async fn literal_owner_scripts_and_memory_pipeline() {
        let tmp = tempfile::tempdir_in("/private/tmp").unwrap();
        let ws = tmp.path();
        for command in [
            "date '+%Y-%m-%d %H:%M:%S %Z (%z)'; echo '--- sw_vers ---'; sw_vers; echo '--- uname ---'; uname -a",
            "echo '=== df -h (all) ==='; df -h; echo; echo '=== df -k / /System/Volumes/Data /private/tmp ==='; df -k / /System/Volumes/Data /private/tmp",
        ] {
            let result = execute(command, ws).await;
            assert_eq!(result.status, "success", "{}", result.output);
            assert!(
                result.output["stdout"].as_str().unwrap().contains("---")
                    || result.output["stdout"]
                        .as_str()
                        .unwrap()
                        .contains("available")
            );
        }
        std::fs::create_dir(ws.join(".ssh")).unwrap();
        let result = execute(
            &format!("du -sh {} | sort -hr | head -n 10", ws.display()),
            ws,
        )
        .await;
        assert_eq!(result.status, "success");
        assert!(!result.output.to_string().contains(".ssh"));
        std::os::unix::fs::symlink(ws.join(".ssh"), ws.join("linked")).unwrap();
        let result = execute("echo before; du -sh linked", ws).await;
        assert!(result.not_dispatched);
        assert_eq!(result.output["stage"], 2);
    }
    #[tokio::test]
    async fn bounded_disk_inventory_and_current_user_counts() {
        let dir = tempfile::tempdir_in("/private/tmp").unwrap();
        let ws = dir.path();
        for name in [".ssh", "Keychains", ".aws", "private", "ordinary"] {
            std::fs::create_dir(ws.join(name)).unwrap();
            std::fs::write(ws.join(name).join("sentinel"), vec![1u8; 8192]).unwrap();
        }
        for cmd in [
            "du -h -d 1 .",
            "du -d 1 -h .",
            "du --max-depth=2 -h .",
            "du -sh ./* 2>/dev/null | sort -hr | head -n 10",
            "du -sh ./* | sort -hr | head",
            "du -sh ordinary .",
        ] {
            let result = execute(cmd, ws).await;
            assert_eq!(result.status, "success", "{cmd} {}", result.output);
            let text = result.output["stdout"].as_str().unwrap();
            assert!(text.contains("ordinary"), "{text}");
            for forbidden in [".ssh", "Keychains", ".aws", "sentinel", "/private/private"] {
                assert!(!text.contains(forbidden), "{text}");
            }
            assert_eq!(text.matches("已自动跳过系统隐私目录").count(), 1);
        }
        for cmd in [
            "lsof -nP +D . 2>&1 | wc -l",
            "lsof +d .",
            "lsof -n -P ordinary/sentinel",
        ] {
            let result = execute(cmd, ws).await;
            assert_eq!(result.status, "success", "{cmd} {}", result.output);
            let text = result.output["stdout"].as_str().unwrap();
            assert!(text.contains("仅检查当前用户进程"), "{text}");
            assert!(!text.contains("sentinel"));
        }
    }
    #[tokio::test]
    async fn conditional_pipelines_preserve_bytes_and_private_names() {
        let temp = tempfile::tempdir_in("/private/tmp").unwrap();
        let root = temp.path();
        std::fs::write(root.join("visible"), b"alpha beta\ngamma").unwrap();
        for hidden in [".ssh", "Keychains"] {
            std::fs::create_dir(root.join(hidden)).unwrap();
        }
        std::os::unix::fs::symlink(root.join(".ssh"), root.join("secret-alias")).unwrap();
        for (command, expected) in [
            ("du -k -d 1 .", "KiB"),
            ("du -d 1 -k .", "KiB"),
            ("du -sh ./* | sort -hr | head -n 20", "visible"),
            ("ls -la", "visible"),
            ("ls . | wc -c", "8"),
            ("ls . | wc -l", "1"),
            ("stat visible", "visible"),
            ("cat visible | wc -w", "3"),
            ("wc -c visible", "16"),
            ("wc -l visible", "1"),
            ("find . -type f -name 'vis*' | grep visible", "visible"),
            ("rg -n alpha visible", "1:alpha beta"),
            ("cat visible | grep missing || echo recovered", "recovered"),
            (
                "echo ignored >/dev/null; echo ok 2>/dev/null && echo next 2>&1",
                "ok\nnext",
            ),
            ("df -h && date", "available"),
        ] {
            let r = execute(command, root).await;
            assert_eq!(r.status, "success", "{command} {}", r.output);
            let out = r.output["stdout"].as_str().unwrap();
            assert!(out.contains(expected), "{command}: {out}");
            assert!(
                !out.contains("ignored")
                    && !out.contains("secret-alias")
                    && !out.contains(".ssh")
                    && !out.contains("Keychains")
            );
            assert!(out.matches("已自动跳过系统隐私目录").count() <= 1);
        }
    }
    #[tokio::test]
    async fn current_uid_occupancy_identifies_only_authorized_handles() {
        let temp = tempfile::tempdir_in("/private/tmp").unwrap();
        let path = temp.path().join("busy");
        std::fs::write(&path, "data").unwrap();
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("10")
            .stdin(std::fs::File::open(&path).unwrap())
            .spawn()
            .unwrap();
        let r = execute("lsof -n -P +d .", temp.path()).await;
        let _ = child.kill();
        let _ = child.wait();
        let text = r.output["stdout"].as_str().unwrap();
        assert!(
            text.contains(path.to_str().unwrap())
                && text.contains(&child.id().to_string())
                && text.contains("sleep"),
            "{text}"
        );
    }
    #[test]
    fn rejects_every_stage_before_dispatch() {
        let ws = Path::new("/work");
        for command in [
            "git diff --output=x",
            "git log --ext-diff",
            "sqlite3 -readonly db 'SELECT writefile(x,y)'",
            "rg --pre=touch x",
            "find . -exec touch x +",
            "find . -delete",
            "ls | tee out",
            "ls -la /System/Volumes/Data/private/tmp",
            "cat /dev/zero",
            "date || sudo ls",
            "ls && touch nope",
            "date; curl localhost",
            "wc -c visible > /tmp/file",
            "sort -o result visible",
            "du -sh ~/.ssh",
            "du -h -d 5 .",
            "du -sh ./*/*",
            "lsof -i",
            "ps aux",
            "lsof -nP +D . | wc -l input",
            "du -sh ./* 2>/dev/null ; rm x",
            "lsof -nP +D . 2>&1 > file",
            "du -sh .ssh",
            "df -h; rm -rf /tmp/x",
            "df -h > /tmp/out",
            "echo $(whoami)",
            "diskutil eraseDisk x",
            "sudo df",
            "df || rm bad",
            "df &",
            "echo $HOME",
            "echo `id`",
            "du -sh *",
            "du -sh ../foo",
            "sh -c df",
            "python -c x",
            "node -e x",
            "eval df",
            "echo 'x",
            "A=1 df",
            "ps",
            "lsof",
            "du -sh . | sort -h file",
            "du -sh . | head -n 10000",
        ] {
            assert!(
                PreparedRead::parse(command, ws, ws, Path::new("/private/home")).is_err(),
                "{command}"
            );
        }
    }

    #[tokio::test]
    async fn r41_allows_multifile_cat_dir_rg_and_readonly_git() {
        let temp = tempfile::tempdir_in("/private/tmp").unwrap();
        let root = temp.path();
        std::fs::create_dir_all(root.join("crates/demo/src/credentials")).unwrap();
        std::fs::write(
            root.join("crates/demo/src/credentials/mod.rs"),
            "pub const TOKEN_MARKER: &str = \"ok\";\n",
        )
        .unwrap();
        std::fs::write(root.join("crates/demo/src/a.txt"), "first\n").unwrap();
        std::fs::write(root.join("crates/demo/src/b.txt"), "second\n").unwrap();
        std::fs::create_dir_all(root.join(".ssh")).unwrap();
        std::fs::write(root.join(".ssh/id_rsa"), "SECRET_KEY_SENTINEL\n").unwrap();

        let cat_r = execute("cat crates/demo/src/a.txt crates/demo/src/b.txt", root).await;
        assert_eq!(cat_r.status, "success", "{}", cat_r.output);
        let cat_out = cat_r.output["stdout"].as_str().unwrap();
        assert!(
            cat_out.contains("first") && cat_out.contains("second"),
            "{cat_out}"
        );

        let rg_r = execute("rg -n TOKEN_MARKER crates/demo/src", root).await;
        assert_eq!(rg_r.status, "success", "{}", rg_r.output);
        let rg_out = rg_r.output["stdout"].as_str().unwrap();
        assert!(rg_out.contains("TOKEN_MARKER"), "{rg_out}");
        assert!(!rg_out.contains("SECRET_KEY_SENTINEL"));

        let rg_secret = execute("rg -n SECRET_KEY_SENTINEL .", root).await;
        assert_eq!(rg_secret.status, "success", "{}", rg_secret.output);
        assert!(
            !rg_secret.output["stdout"]
                .as_str()
                .unwrap()
                .contains("SECRET_KEY_SENTINEL")
        );

        assert!(
            std::process::Command::new("git")
                .args(["init", "-q"])
                .current_dir(root)
                .status()
                .unwrap()
                .success()
        );
        let git_r = execute("git status --short", root).await;
        assert_eq!(git_r.status, "success", "{}", git_r.output);
        let git_deny =
            PreparedRead::parse("git push origin main", root, root, &root.join("private"));
        assert!(
            git_deny.is_err(),
            "git push must be denied in read-only diagnostic mode"
        );
    }

    #[tokio::test]
    async fn r43_readonly_git_subcommands_pipes_flags_stderr_and_denials() {
        let temp = tempfile::tempdir_in("/private/tmp").unwrap();
        let root = temp.path();
        std::fs::create_dir_all(root.join("src")).unwrap();
        let src_file = root.join("src/demo.rs");
        let lines: Vec<String> = (1..=60).map(|i| format!("line_{i}: alpha_{i}")).collect();
        std::fs::write(&src_file, lines.join("\n") + "\n").unwrap();
        std::fs::write(root.join("src/dup.txt"), "a:1\na:1\nb:2\n").unwrap();
        std::fs::create_dir_all(root.join(".ssh")).unwrap();
        std::fs::write(root.join(".ssh/id_rsa"), "SECRET\n").unwrap();

        let git = |args: &[&str]| {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(root)
                    .status()
                    .unwrap()
                    .success(),
                "git {args:?}"
            );
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.email", "test@local"]);
        git(&["config", "user.name", "Test"]);
        git(&["add", "src/demo.rs", "src/dup.txt"]);
        git(&["commit", "-q", "-m", "initial"]);

        for (cmd, needle) in [
            ("git worktree list", root.to_str().unwrap()),
            ("git cat-file -t HEAD", "commit"),
            ("git cat-file -p HEAD", "initial"),
            ("git branch -a", "main"),
            ("git ls-tree HEAD", "src"),
            ("git grep alpha_10", "line_10"),
            ("git rev-list --count HEAD", "1"),
            ("git blame src/demo.rs | head -n 2", "line_1"),
            ("git tag -l", ""),
            ("git describe --always HEAD", ""),
            ("git show HEAD:src/demo.rs | sed -n '1,5p'", "line_5"),
            ("git show HEAD:src/demo.rs | nl -ba | head -n 3", "line_3"),
            ("rg -n -C 1 -g '*.rs' alpha_10 src", "line_9"),
            ("rg -l alpha_10 src", "demo.rs"),
            ("rg --files src", "demo.rs"),
            ("cat -n src/demo.rs | head -n 3", "line_1"),
            ("cat src/dup.txt | uniq -c | cut -d: -f1", "a"),
            ("ls -t src", "demo.rs"),
            ("ls -S src", "demo.rs"),
            ("ls -R src", "demo.rs"),
            ("ls -d src", "src"),
        ] {
            let r = execute(cmd, root).await;
            assert_eq!(r.status, "success", "{cmd} -> {}", r.output);
            if !needle.is_empty() {
                let out = r.output["stdout"].as_str().unwrap();
                assert!(out.contains(needle), "{cmd}: missing {needle} in {out}");
            }
        }

        // Non-zero git show must preserve stderr and real exitCode instead of adapter_unavailable.
        let bad = execute("git show HEAD:src/missing-file.rs", root).await;
        assert_eq!(bad.status, "failed");
        assert_ne!(bad.error, Some("adapter_unavailable"));
        assert!(bad.output["exitCode"].as_i64().unwrap_or(0) != 0);
        let stderr = bad.output["stderr"].as_str().unwrap_or("");
        assert!(
            !stderr.is_empty(),
            "stderr must be retained: {}",
            bad.output
        );

        // Forbidden writes / flags / protected paths stay 100% denied.
        for denied in [
            "git push origin main",
            "git diff --output=x",
            "git branch -D main",
            "git tag -d v1",
            "git worktree add ../wt",
            "git cat-file --batch",
            "sed -i 's/a/b/' src/demo.rs",
            "sed -n 's/a/b/p' src/demo.rs",
            "rg --pre=cat alpha src",
            "cat .git/config",
            "cat ~/.ssh/id_rsa",
        ] {
            assert!(
                PreparedRead::parse(denied, root, root, &root.join("private")).is_err()
                    || crate::harness::permissions::command_accesses_protected_resource(denied),
                "must deny: {denied}"
            );
        }
    }
}
