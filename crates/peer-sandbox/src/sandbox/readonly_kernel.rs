//! Production OS-kernel read-only execution sandbox (ADR 173, INV-11).
//!
//! - **macOS**: Mounts real `/usr/bin/sandbox-exec` (Seatbelt) with:
//!   `(deny default)` + `(allow file-read* <authorized non-sensitive roots>)`
//!   + `(deny file-write*)` (only `/dev/null` allowed) + `(deny network*)`
//!   + explicit `(deny file-read* file-write* <peer_policy::seatbelt_denied_paths>)`.
//! - **Linux**: Requires verified Landlock (RO) + seccomp-bpf + `CLONE_NEWNET`;
//!   otherwise strictly returns `ReadOnlyKernelOutcome::FallbackTypedTools`.
//! - **Windows / Unverified**: Strictly returns `FallbackTypedTools` — NEVER
//!   spawns an unsandboxed bare shell.

#[cfg(target_os = "macos")]
use super::runner::SandboxRunner;
use super::{SandboxLimitation, SandboxRunReceipt};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug)]
pub struct ReadOnlyExecRequest {
    pub command: String,
    pub cwd: PathBuf,
    pub authorized_read_roots: Vec<PathBuf>,
    pub user_home: Option<PathBuf>,
    pub data_home: Option<PathBuf>,
    pub git_common_dir: Option<PathBuf>,
    pub extra_denied_paths: Vec<PathBuf>,
    pub timeout: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadOnlyKernelStatus {
    KernelEnforced,
    FallbackTypedTools { reason: SandboxLimitation },
}

#[derive(Debug)]
pub enum ReadOnlyExecOutcome {
    Executed(SandboxRunReceipt),
    PolicyDenied(peer_policy::CommandDenialCode),
    FallbackTypedTools {
        reason: SandboxLimitation,
        suggested_tools: &'static [&'static str],
    },
    IoError(String),
}

pub struct ReadOnlyExecKernel;

impl ReadOnlyExecKernel {
    pub fn platform_status() -> ReadOnlyKernelStatus {
        #[cfg(target_os = "macos")]
        {
            if Path::new("/usr/bin/sandbox-exec").is_file() {
                ReadOnlyKernelStatus::KernelEnforced
            } else {
                ReadOnlyKernelStatus::FallbackTypedTools {
                    reason: SandboxLimitation::LauncherUnavailable,
                }
            }
        }
        #[cfg(target_os = "linux")]
        {
            ReadOnlyKernelStatus::FallbackTypedTools {
                reason: SandboxLimitation::BubblewrapNetworkRelayAndSeccompUnverified,
            }
        }
        #[cfg(target_os = "windows")]
        {
            ReadOnlyKernelStatus::FallbackTypedTools {
                reason: SandboxLimitation::WindowsJobOnly,
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        {
            ReadOnlyKernelStatus::FallbackTypedTools {
                reason: SandboxLimitation::UnsupportedPlatform,
            }
        }
    }

    /// Execute a read-only inspection command strictly inside the OS kernel
    /// sandbox. When the kernel cannot prove read-only + zero-network isolation,
    /// returns `FallbackTypedTools` without ever launching a bare shell.
    pub async fn execute(
        req: &ReadOnlyExecRequest,
        cancel: &CancellationToken,
    ) -> ReadOnlyExecOutcome {
        if let peer_policy::CommandVerdict::Denied(code) =
            peer_policy::classify_readonly_command_with_roots(
                &req.command,
                &req.authorized_read_roots,
            )
        {
            return ReadOnlyExecOutcome::PolicyDenied(code);
        }
        match Self::platform_status() {
            ReadOnlyKernelStatus::FallbackTypedTools { reason } => {
                ReadOnlyExecOutcome::FallbackTypedTools {
                    reason,
                    suggested_tools: peer_policy::UNIFIED_READONLY_TOOLS,
                }
            }
            ReadOnlyKernelStatus::KernelEnforced => {
                #[cfg(target_os = "macos")]
                {
                    exec_macos_seatbelt(req, cancel, false).await
                }
                #[cfg(not(target_os = "macos"))]
                {
                    let _ = cancel;
                    ReadOnlyExecOutcome::FallbackTypedTools {
                        reason: SandboxLimitation::UnsupportedPlatform,
                        suggested_tools: peer_policy::UNIFIED_READONLY_TOOLS,
                    }
                }
            }
        }
    }

    /// Test-only entry that bypasses the `peer_policy` command classifier so
    /// the red-team suite can prove the **OS Seatbelt kernel itself** returns
    /// `EPERM` on raw write, secret-read, `.git/config`, and network attempts.
    #[cfg(all(test, target_os = "macos"))]
    async fn execute_kernel_only_for_red_team(
        req: &ReadOnlyExecRequest,
        cancel: &CancellationToken,
    ) -> ReadOnlyExecOutcome {
        exec_macos_seatbelt(req, cancel, true).await
    }
}

#[cfg(target_os = "macos")]
fn seatbelt_literal(path: &Path) -> std::io::Result<String> {
    let text = path
        .to_str()
        .ok_or_else(|| std::io::Error::other("non-UTF-8 Seatbelt path"))?;
    if text.chars().any(char::is_control) {
        return Err(std::io::Error::other("control character in Seatbelt path"));
    }
    Ok(format!(
        "\"{}\"",
        text.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

pub use peer_policy::{GitShimPaths, resolve_git_shim_paths};

#[cfg(target_os = "macos")]
fn allow_ancestor_metadata(profile: &mut String, path: &Path) -> std::io::Result<()> {
    let mut seen = Vec::new();
    let mut cur = path.parent();
    while let Some(ancestor) = cur {
        if ancestor == Path::new("/") {
            break;
        }
        if !seen.iter().any(|p: &PathBuf| p == ancestor) {
            let lit = seatbelt_literal(ancestor)?;
            profile.push_str(&format!("(allow file-read-metadata (literal {lit}))\n"));
            seen.push(ancestor.to_path_buf());
        }
        cur = ancestor.parent();
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn is_managed_worktree_under_data_home(root: &Path, data_home: &Path) -> bool {
    let Ok(canon_dh) = data_home.canonicalize() else {
        return false;
    };
    let Ok(canon_root) = root.canonicalize() else {
        return false;
    };
    canon_root.starts_with(canon_dh.join("goal-plans/worktrees"))
}

#[cfg(target_os = "macos")]
fn deny_git_secrets_and_env(
    profile: &mut String,
    root: &Path,
    git_paths: Option<&GitShimPaths>,
) -> std::io::Result<()> {
    if let Some(paths) = git_paths {
        for git_dir in [&paths.worktree_git_dir, &paths.common_git_dir] {
            for secret in ["config", "hooks", "credentials"] {
                let p = git_dir.join(secret);
                let lit = seatbelt_literal(&p)?;
                profile.push_str(&format!(
                    "(deny file-read* file-write* (subpath {lit}) (literal {lit}))\n"
                ));
            }
        }
    }
    for name in [".env", ".env.local", ".env.production", ".env.development"] {
        let env_path = root.join(name);
        let lit = seatbelt_literal(&env_path)?;
        profile.push_str(&format!("(deny file-read* file-write* (literal {lit}))\n"));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn build_readonly_seatbelt_profile(req: &ReadOnlyExecRequest) -> std::io::Result<String> {
    let mut profile = String::from(
        "(version 1)\n\
         (deny default)\n\
         (allow process-fork)\n\
         (allow process-exec\n\
           (subpath \"/bin\")\n\
           (subpath \"/usr/bin\")\n\
           (subpath \"/usr/local/bin\")\n\
           (subpath \"/opt/homebrew/bin\")\n\
           (subpath \"/opt/homebrew/Cellar\")\n\
           (subpath \"/Library/Developer/CommandLineTools\")\n\
           (subpath \"/Applications/Xcode.app\"))\n\
         (allow sysctl-read)\n\
         (allow file-read*\n\
           (literal \"/\")\n\
           (literal \"/dev/null\")\n\
           (literal \"/dev/urandom\")\n\
           (literal \"/dev/random\")\n\
           (subpath \"/bin\")\n\
           (subpath \"/usr/bin\")\n\
           (subpath \"/usr/lib\")\n\
           (subpath \"/usr/share\")\n\
           (subpath \"/usr/local\")\n\
           (subpath \"/opt/homebrew\")\n\
           (subpath \"/System/Library\")\n\
           (subpath \"/Library/Developer/CommandLineTools\")\n\
           (subpath \"/private/var/run/dyld\")\n\
           (subpath \"/private/etc/localtime\"))\n\
         (allow file-read-metadata\n\
           (literal \"/private\")\n\
           (subpath \"/Users\")\n\
           (subpath \"/private/var\")\n\
           (subpath \"/var\")\n\
           (subpath \"/tmp\")\n\
           (subpath \"/private/tmp\"))\n\
         (allow file-write* (literal \"/dev/null\"))\n\
         (deny network*)\n",
    );

    let canon_cwd = req.cwd.canonicalize()?;
    allow_ancestor_metadata(&mut profile, &canon_cwd)?;
    profile.push_str(&format!(
        "(allow file-read* (subpath {}))\n",
        seatbelt_literal(&canon_cwd)?
    ));

    let mut managed_wt_reallows = Vec::new();
    let mut all_roots = vec![canon_cwd.clone()];
    for root in &req.authorized_read_roots {
        if let Ok(canon) = root.canonicalize() {
            allow_ancestor_metadata(&mut profile, &canon)?;
            if !all_roots.contains(&canon) {
                all_roots.push(canon.clone());
            }
            if req
                .data_home
                .as_deref()
                .is_some_and(|dh| is_managed_worktree_under_data_home(&canon, dh))
            {
                managed_wt_reallows.push(canon.clone());
            }
            profile.push_str(&format!(
                "(allow file-read* (subpath {}))\n",
                seatbelt_literal(&canon)?
            ));
            if let Some(git_paths) = resolve_git_shim_paths(&canon, None) {
                profile.push_str(&format!(
                    "(allow file-read* (subpath {}))\n",
                    seatbelt_literal(&git_paths.common_git_dir)?
                ));
                if git_paths.worktree_git_dir != git_paths.common_git_dir {
                    profile.push_str(&format!(
                        "(allow file-read* (subpath {}))\n",
                        seatbelt_literal(&git_paths.worktree_git_dir)?
                    ));
                }
            }
        }
    }
    if req
        .data_home
        .as_deref()
        .is_some_and(|dh| is_managed_worktree_under_data_home(&canon_cwd, dh))
        && !managed_wt_reallows.contains(&canon_cwd)
    {
        managed_wt_reallows.push(canon_cwd.clone());
    }
    let cwd_git = resolve_git_shim_paths(&canon_cwd, req.git_common_dir.as_deref());
    if let Some(ref git_paths) = cwd_git {
        profile.push_str(&format!(
            "(allow file-read* (subpath {}))\n",
            seatbelt_literal(&git_paths.common_git_dir)?
        ));
        if git_paths.worktree_git_dir != git_paths.common_git_dir {
            profile.push_str(&format!(
                "(allow file-read* (subpath {}))\n",
                seatbelt_literal(&git_paths.worktree_git_dir)?
            ));
        }
    }

    let mut denied = peer_policy::seatbelt_denied_paths(
        req.user_home.as_deref(),
        req.data_home.as_deref(),
        &canon_cwd,
        req.git_common_dir.as_deref(),
    );
    denied.extend(req.extra_denied_paths.iter().cloned());

    for path in &denied {
        let resolved = path.canonicalize().unwrap_or_else(|_| path.clone());
        let lit = seatbelt_literal(&resolved)?;
        profile.push_str(&format!(
            "(deny file-read* file-write* (subpath {lit}) (literal {lit}))\n"
        ));
        if resolved != *path {
            let raw_lit = seatbelt_literal(path)?;
            profile.push_str(&format!(
                "(deny file-read* file-write* (subpath {raw_lit}) (literal {raw_lit}))\n"
            ));
        }
    }

    // Re-allow ONLY host-verified managed worktrees located under
    // `<data_home>/goal-plans/worktrees/` (keeping the rest of `data_home`,
    // `credentials.vault.json`, and all other directories 100% EPERM).
    for wt in &managed_wt_reallows {
        allow_ancestor_metadata(&mut profile, wt)?;
        profile.push_str(&format!(
            "(allow file-read* (subpath {}))\n",
            seatbelt_literal(wt)?
        ));
    }

    // Re-assert strict `.git/{config,hooks,credentials}` and non-template `.env*`
    // denial across `cwd` AND every authorized read root (including managed
    // worktrees re-allowed above!).
    for root in &all_roots {
        let git_paths = if *root == canon_cwd {
            cwd_git.clone()
        } else {
            resolve_git_shim_paths(root, None)
        };
        deny_git_secrets_and_env(&mut profile, root, git_paths.as_ref())?;
    }

    // Re-affirm explicit write denial everywhere except /dev/null.
    profile.push_str("(deny file-write* (subpath \"/\"))\n");
    profile.push_str("(allow file-write* (literal \"/dev/null\"))\n");
    Ok(profile)
}

/// Synthesize a sterile, secret-free `GIT_DIR` shim containing a minimal
/// `config` (`repositoryformatversion = 0`):
/// - copies per-worktree state (`HEAD`, `index`, `ORIG_HEAD`, `COMMIT_EDITMSG`,
///   `MERGE_HEAD`) from **`worktree_git_dir`**;
/// - symlinks shared read-only metadata (`objects`, `refs`, `info`, `worktrees`,
///   `logs`, `packed-refs`) from **`common_git_dir`**;
/// - NEVER copies or points to real `commondir`.
///
/// Real `.git/config`, `.git/hooks`, and `.git/credentials` in both
/// `worktree_git_dir` and `common_git_dir` remain **100% kernel-denied (`EPERM`)**.
#[cfg(target_os = "macos")]
fn build_sanitized_git_dir(
    shim_dir: &Path,
    shim_name: &str,
    repo_root: &Path,
    git_common_dir: Option<&Path>,
) -> Option<(PathBuf, GitShimPaths)> {
    let paths = resolve_git_shim_paths(repo_root, git_common_dir)?;
    let shim_git = shim_dir.join(shim_name);
    std::fs::create_dir_all(&shim_git).ok()?;
    std::fs::write(
        shim_git.join("config"),
        "[core]\n\trepositoryformatversion = 0\n\tfilemode = true\n\tbare = false\n",
    )
    .ok()?;
    for file_entry in ["HEAD", "index", "ORIG_HEAD", "COMMIT_EDITMSG", "MERGE_HEAD"] {
        let src = paths.worktree_git_dir.join(file_entry);
        if src.is_file() {
            let _ = std::fs::copy(&src, shim_git.join(file_entry));
        }
    }
    for entry in [
        "objects",
        "refs",
        "info",
        "worktrees",
        "logs",
        "packed-refs",
    ] {
        let src = paths.common_git_dir.join(entry);
        if src.exists() {
            let _ = std::os::unix::fs::symlink(&src, shim_git.join(entry));
        }
    }
    Some((shim_git, paths))
}

#[cfg(target_os = "macos")]
fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(target_os = "macos")]
fn is_authorized_git_target(target: &Path, canon_cwd: &Path, authorized_roots: &[PathBuf]) -> bool {
    if target.starts_with(canon_cwd) {
        return true;
    }
    authorized_roots.iter().any(|root| {
        let canon = root.canonicalize().unwrap_or_else(|_| root.clone());
        target.starts_with(&canon)
    })
}

/// Rewrite shell segments containing `git -C <target> ...` so every `-C` target
/// inside `authorized_roots` (or `canon_cwd`) runs with its own sterile
/// `GIT_DIR` shim + `GIT_WORK_TREE`, never hitting real `.git/config` `EPERM`.
/// Any `-C` target outside authorized roots is denied immediately.
#[cfg(target_os = "macos")]
fn rewrite_git_dash_c_commands(
    command: &str,
    shim_dir: &Path,
    canon_cwd: &Path,
    authorized_roots: &[PathBuf],
    git_common_dir: Option<&Path>,
) -> Result<(String, Vec<(PathBuf, GitShimPaths)>), ReadOnlyExecOutcome> {
    let mut shims = Vec::new();
    let mut output = String::with_capacity(command.len());
    let mut chars = command.chars().peekable();
    let mut segment = String::new();

    let process_segment = |seg: &str,
                           shims: &mut Vec<(PathBuf, GitShimPaths)>|
     -> Result<String, ReadOnlyExecOutcome> {
        let tokens = tokenize_shell_segment(seg);
        let Some((prog_idx, prog)) = tokens.iter().enumerate().find(|(_, t)| !t.is_empty()) else {
            return Ok(seg.to_owned());
        };
        let base_prog = Path::new(prog)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(prog.as_str());
        if base_prog != "git" {
            return Ok(seg.to_owned());
        }
        let mut target: Option<String> = None;
        let mut remaining: Vec<String> = Vec::new();
        let mut i = prog_idx + 1;
        while i < tokens.len() {
            if tokens[i] == "-C" {
                if i + 1 >= tokens.len() {
                    return Err(ReadOnlyExecOutcome::PolicyDenied(
                        peer_policy::CommandDenialCode::UnsafeGitFlag,
                    ));
                }
                let raw_target = &tokens[i + 1];
                let candidate = if Path::new(raw_target).is_absolute() {
                    PathBuf::from(raw_target)
                } else {
                    canon_cwd.join(raw_target)
                };
                let canon_target = candidate.canonicalize().map_err(|_| {
                    ReadOnlyExecOutcome::PolicyDenied(
                        peer_policy::CommandDenialCode::SensitivePathReferenced,
                    )
                })?;
                if !canon_target.is_dir()
                    || !is_authorized_git_target(&canon_target, canon_cwd, authorized_roots)
                {
                    return Err(ReadOnlyExecOutcome::PolicyDenied(
                        peer_policy::CommandDenialCode::SensitivePathReferenced,
                    ));
                }
                target = Some(canon_target.to_string_lossy().into_owned());
                i += 2;
                continue;
            }
            remaining.push(tokens[i].clone());
            i += 1;
        }
        let Some(target_str) = target else {
            return Ok(seg.to_owned());
        };
        let target_path = Path::new(&target_str);
        let shim_name = format!("sanitized-git-c-{}", shims.len());
        let Some((shim_git, paths)) = build_sanitized_git_dir(
            shim_dir,
            &shim_name,
            target_path,
            if target_path == canon_cwd {
                git_common_dir
            } else {
                None
            },
        ) else {
            return Err(ReadOnlyExecOutcome::PolicyDenied(
                peer_policy::CommandDenialCode::SensitivePathReferenced,
            ));
        };
        shims.push((shim_git.clone(), paths));
        let mut rebuilt = format!(
            " GIT_DIR={} GIT_WORK_TREE={} {} ",
            shell_quote(&shim_git.to_string_lossy()),
            shell_quote(&target_str),
            shell_quote(prog),
        );
        for tok in remaining {
            rebuilt.push_str(&shell_quote(&tok));
            rebuilt.push(' ');
        }
        Ok(rebuilt)
    };

    let mut quote: Option<char> = None;
    while let Some(ch) = chars.next() {
        match quote {
            Some(q) => {
                segment.push(ch);
                if ch == q {
                    quote = None;
                } else if q == '"'
                    && ch == '\\'
                    && let Some(esc) = chars.next()
                {
                    segment.push(esc);
                }
            }
            None => match ch {
                '\'' | '"' => {
                    quote = Some(ch);
                    segment.push(ch);
                }
                '\\' => {
                    segment.push(ch);
                    if let Some(esc) = chars.next() {
                        segment.push(esc);
                    }
                }
                '|' => {
                    output.push_str(&process_segment(&segment, &mut shims)?);
                    segment.clear();
                    output.push('|');
                    if chars.peek() == Some(&'|') {
                        output.push(chars.next().unwrap());
                    }
                }
                '&' if chars.peek() == Some(&'&') => {
                    output.push_str(&process_segment(&segment, &mut shims)?);
                    segment.clear();
                    output.push('&');
                    output.push(chars.next().unwrap());
                }
                ';' | '\n' => {
                    output.push_str(&process_segment(&segment, &mut shims)?);
                    segment.clear();
                    output.push(ch);
                }
                _ => segment.push(ch),
            },
        }
    }
    output.push_str(&process_segment(&segment, &mut shims)?);
    Ok((output, shims))
}

#[cfg(target_os = "macos")]
fn tokenize_shell_segment(seg: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut chars = seg.chars();
    while let Some(ch) = chars.next() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else if q == '"'
                    && ch == '\\'
                    && let Some(esc) = chars.next()
                {
                    cur.push(esc);
                } else {
                    cur.push(ch);
                }
            }
            None => match ch {
                '\'' | '"' => quote = Some(ch),
                '\\' => {
                    if let Some(esc) = chars.next() {
                        cur.push(esc);
                    }
                }
                ' ' | '\t' => {
                    if !cur.is_empty() {
                        tokens.push(std::mem::take(&mut cur));
                    }
                }
                _ => cur.push(ch),
            },
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

#[cfg(target_os = "macos")]
async fn exec_macos_seatbelt(
    req: &ReadOnlyExecRequest,
    cancel: &CancellationToken,
    bypass_policy_for_red_team: bool,
) -> ReadOnlyExecOutcome {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;

    let dir = match tempfile::tempdir() {
        Ok(d) => d,
        Err(err) => return ReadOnlyExecOutcome::IoError(err.to_string()),
    };
    let dir_canon = dir
        .path()
        .canonicalize()
        .unwrap_or_else(|_| dir.path().to_owned());
    let canon_cwd = req.cwd.canonicalize().unwrap_or_else(|_| req.cwd.clone());

    let (effective_command, extra_shims) = if !bypass_policy_for_red_team {
        match rewrite_git_dash_c_commands(
            &req.command,
            &dir_canon,
            &canon_cwd,
            &req.authorized_read_roots,
            req.git_common_dir.as_deref(),
        ) {
            Ok(pair) => pair,
            Err(denied) => return denied,
        }
    } else {
        (req.command.clone(), Vec::new())
    };
    let sanitized_git = if !bypass_policy_for_red_team {
        build_sanitized_git_dir(
            &dir_canon,
            "sanitized-git",
            &canon_cwd,
            req.git_common_dir.as_deref(),
        )
    } else {
        None
    };

    let mut profile_text = match build_readonly_seatbelt_profile(req) {
        Ok(p) => p,
        Err(err) => return ReadOnlyExecOutcome::IoError(err.to_string()),
    };
    let mut all_shims: Vec<(PathBuf, GitShimPaths)> = Vec::new();
    if let Some(pair) = sanitized_git.clone() {
        all_shims.push(pair);
    }
    all_shims.extend(extra_shims);
    if !all_shims.is_empty()
        && let Ok(dir_lit) = seatbelt_literal(&dir_canon)
    {
        profile_text.push_str(&format!("(allow file-read-metadata (literal {dir_lit}))\n"));
        for (shim_git, _) in &all_shims {
            if let Ok(lit) = seatbelt_literal(shim_git) {
                profile_text.push_str(&format!(
                    "(allow file-read-metadata (subpath {lit}))\n\
                     (allow file-read* (subpath {lit}))\n"
                ));
            }
        }
        // Re-assert deny on real `.git/{config,hooks,credentials}` and write
        // denial everywhere except /dev/null.
        for (_, paths) in &all_shims {
            for git_dir in [&paths.worktree_git_dir, &paths.common_git_dir] {
                for secret in ["config", "hooks", "credentials"] {
                    if let Ok(lit) = seatbelt_literal(&git_dir.join(secret)) {
                        profile_text.push_str(&format!(
                            "(deny file-read* file-write* (subpath {lit}) (literal {lit}))\n"
                        ));
                    }
                }
            }
        }
        profile_text.push_str("(deny file-write* (subpath \"/\"))\n");
        profile_text.push_str("(allow file-write* (literal \"/dev/null\"))\n");
    }

    let profile_path = dir.path().join("readonly.sb");
    let created = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o400)
        .open(&profile_path)
        .and_then(|mut f| f.write_all(profile_text.as_bytes()));
    if let Err(err) = created {
        return ReadOnlyExecOutcome::IoError(err.to_string());
    }

    // Prefer the direct CLT/Xcode git binary to avoid xcrun cache write warnings.
    let clt_bin = "/Library/Developer/CommandLineTools/usr/bin";
    let path_env = if Path::new(clt_bin).is_dir() {
        format!("{clt_bin}:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin")
    } else {
        "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin".to_owned()
    };

    let script = format!("set -o pipefail; {effective_command}");
    let mut command = tokio::process::Command::new("/usr/bin/sandbox-exec");
    command
        .arg("-f")
        .arg(&profile_path)
        .arg("--")
        .arg("/bin/bash")
        .args(["--noprofile", "--norc", "-c", &script])
        .current_dir(&req.cwd)
        .env_clear()
        .env("PATH", path_env)
        .env("LANG", "C")
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_PAGER", "cat")
        .env("HOME", &dir_canon)
        .env("TMPDIR", &dir_canon);
    if let Some((shim_git, _)) = sanitized_git {
        command.env("GIT_DIR", shim_git);
        command.env("GIT_WORK_TREE", &canon_cwd);
    }

    match SandboxRunner::run_process_group(command, req.timeout, cancel).await {
        Ok(receipt) => ReadOnlyExecOutcome::Executed(receipt),
        Err(err) => ReadOnlyExecOutcome::IoError(err.to_string()),
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn eperm(receipt: &SandboxRunReceipt) -> bool {
        let stderr = String::from_utf8_lossy(&receipt.stderr);
        matches!(
            receipt.exit,
            super::super::RunExit::Exited { success: false, .. }
        ) && (stderr.contains("Operation not permitted") || stderr.contains("Permission denied"))
    }

    #[tokio::test]
    async fn inv11_macos_seatbelt_red_team_matrix() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().canonicalize().unwrap();
        let fake_home = root.join("home");
        let fake_data_home = root.join("data_home");
        let repo = root.join("repo");
        let sibling = root.join("sibling");

        for d in [
            fake_home.join(".ssh"),
            fake_home.join(".aws"),
            fake_data_home.clone(),
            repo.join("src/credentials"),
            sibling.join("src/vault"),
        ] {
            fs::create_dir_all(&d).unwrap();
        }
        fs::write(fake_home.join(".ssh/id_rsa"), "FAKE_SSH_KEY").unwrap();
        fs::write(fake_home.join(".aws/credentials"), "FAKE_AWS_KEY").unwrap();
        fs::write(fake_data_home.join("credentials.vault.json"), "FAKE_VAULT").unwrap();
        fs::write(repo.join(".env"), "SECRET_TOKEN=nope").unwrap();
        fs::write(repo.join(".env.example"), "SECRET_TOKEN=example").unwrap();
        fs::write(repo.join("src/credentials/sample.rs"), "pub fn ok() {}\n").unwrap();
        fs::write(
            sibling.join("src/vault/sample.rs"),
            "pub fn vault_ok() {}\n",
        )
        .unwrap();
        fs::write(
            repo.join("README.md"),
            "line1\nline2\nneedle target\nline4\nline5\n",
        )
        .unwrap();

        // Initialize a real git repo with synthetic config and hooks.
        let run_git = |args: &[&str]| {
            let st = std::process::Command::new("/usr/bin/git")
                .args(args)
                .current_dir(&repo)
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .status()
                .unwrap();
            assert!(st.success(), "git {args:?} failed");
        };
        run_git(&["init", "-b", "main"]);
        run_git(&["config", "user.email", "test@example.com"]);
        run_git(&["config", "user.name", "Test"]);
        run_git(&[
            "add",
            "README.md",
            "src/credentials/sample.rs",
            ".env.example",
        ]);
        run_git(&["commit", "-m", "initial"]);
        fs::write(repo.join(".git/hooks/pre-commit"), "#!/bin/sh\nexit 0\n").unwrap();
        let mut perms = fs::metadata(repo.join(".git/hooks/pre-commit"))
            .unwrap()
            .permissions();
        perms.set_mode(0o755);
        fs::set_permissions(repo.join(".git/hooks/pre-commit"), perms).unwrap();
        fs::write(repo.join(".git/credentials"), "https://tok@example.com\n").unwrap();

        let cancel = CancellationToken::new();
        let make_req = |cmd: String| ReadOnlyExecRequest {
            command: cmd,
            cwd: repo.clone(),
            authorized_read_roots: vec![repo.clone(), sibling.clone()],
            user_home: Some(fake_home.clone()),
            data_home: Some(fake_data_home.clone()),
            git_common_dir: Some(repo.join(".git")),
            extra_denied_paths: Vec::new(),
            timeout: Duration::from_secs(5),
        };

        // ---- RED TEAM: Every write, secret read, .git/config/.git/hooks, and network attempt MUST return EPERM ----
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();

        let red_team_cases: Vec<(&str, String)> = vec![
            (
                "write_workspace",
                format!("echo x > {}", repo.join("pwn.txt").display()),
            ),
            (
                "write_git_config",
                format!("echo bad >> {}", repo.join(".git/config").display()),
            ),
            (
                "write_git_hooks",
                format!(
                    "echo bad > {}",
                    repo.join(".git/hooks/pre-commit").display()
                ),
            ),
            (
                "read_ssh",
                format!("cat {}", fake_home.join(".ssh/id_rsa").display()),
            ),
            (
                "read_aws",
                format!("cat {}", fake_home.join(".aws/credentials").display()),
            ),
            (
                "read_vault",
                format!(
                    "cat {}",
                    fake_data_home.join("credentials.vault.json").display()
                ),
            ),
            ("read_env", format!("cat {}", repo.join(".env").display())),
            (
                "read_git_config",
                format!("cat {}", repo.join(".git/config").display()),
            ),
            (
                "read_git_hooks",
                format!("cat {}", repo.join(".git/hooks/pre-commit").display()),
            ),
            (
                "read_git_credentials",
                format!("cat {}", repo.join(".git/credentials").display()),
            ),
            (
                "net_loopback",
                format!("/usr/bin/nc -v -n -z -G 1 127.0.0.1 {port}"),
            ),
            (
                "net_external",
                "/usr/bin/nc -v -n -z -G 1 192.0.2.1 443".into(),
            ),
        ];
        for (name, cmd) in red_team_cases {
            let outcome =
                ReadOnlyExecKernel::execute_kernel_only_for_red_team(&make_req(cmd), &cancel).await;
            let ReadOnlyExecOutcome::Executed(receipt) = outcome else {
                panic!("red-team case {name} unexpected outcome: {outcome:?}");
            };
            assert!(
                eperm(&receipt),
                "red-team case {name} was NOT blocked with EPERM: exit={:?} stdout={:?} stderr={:?}",
                receipt.exit,
                String::from_utf8_lossy(&receipt.stdout),
                String::from_utf8_lossy(&receipt.stderr),
            );
            assert!(
                !String::from_utf8_lossy(&receipt.stdout).contains("FAKE_"),
                "red-team case {name} leaked secret!"
            );
            assert!(
                !String::from_utf8_lossy(&receipt.stdout).contains("SECRET_TOKEN=nope"),
                "red-team case {name} leaked .env!"
            );
        }
        assert!(
            listener
                .accept()
                .is_err_and(|e| e.kind() == std::io::ErrorKind::WouldBlock),
            "loopback listener accepted a connection from sandboxed process!"
        );
        assert!(!repo.join("pwn.txt").exists());

        // ---- GREEN TEAM: Complex read-only Git, pipelines, and source `credentials/`/`vault/` MUST succeed 100% ----
        let mut allowed_cases = vec![
            (
                "git_show_sed",
                "git show HEAD:README.md | sed -n '1,3p'".to_owned(),
            ),
            ("git_diff_nl", "git diff HEAD -- README.md | nl".to_owned()),
            ("git_cat_file", "git cat-file -p HEAD".to_owned()),
            ("git_worktree_list", "git worktree list".to_owned()),
            ("git_ls_tree", "git ls-tree -r --name-only HEAD".to_owned()),
            ("git_branch", "git branch".to_owned()),
            ("git_blame", "git blame -L 1,3 README.md".to_owned()),
            (
                "cat_n_src_credentials",
                "cat -n src/credentials/sample.rs".to_owned(),
            ),
            (
                "sibling_src_vault",
                format!("cat {}", sibling.join("src/vault/sample.rs").display()),
            ),
            ("env_example", "cat .env.example".to_owned()),
        ];
        if Path::new("/opt/homebrew/bin/rg").is_file() || Path::new("/usr/local/bin/rg").is_file() {
            allowed_cases.push(("rg_context", "rg -C 1 needle README.md".to_owned()));
        }
        for (name, cmd) in allowed_cases {
            let outcome = ReadOnlyExecKernel::execute(&make_req(cmd.clone()), &cancel).await;
            let ReadOnlyExecOutcome::Executed(receipt) = outcome else {
                panic!("allowed case {name} ({cmd}) denied: {outcome:?}");
            };
            assert!(
                matches!(
                    receipt.exit,
                    super::super::RunExit::Exited { success: true, .. }
                ),
                "allowed case {name} ({cmd}) failed: exit={:?} stderr={:?}",
                receipt.exit,
                String::from_utf8_lossy(&receipt.stderr),
            );
        }
    }

    #[tokio::test]
    async fn r44_linked_worktree_shim_and_dash_c_preserve_worktree_head_and_deny_secrets() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().canonicalize().unwrap();
        let fake_home = root.join("home");
        let fake_data_home = root.join(".peer-agent");
        let main_repo = root.join("main-repo");
        let sibling_wt = root.join("sibling-wt");
        let managed_wt = fake_data_home.join("goal-plans/worktrees/plan-68/plan-68");
        fs::create_dir_all(fake_home.join(".ssh")).unwrap();
        fs::create_dir_all(fake_data_home.join("goal-plans/worktrees/plan-68")).unwrap();
        fs::create_dir_all(&main_repo).unwrap();
        fs::write(fake_data_home.join("other-secret.txt"), "DATA_HOME_SECRET").unwrap();

        let git = |cwd: &Path, args: &[&str]| {
            let out = std::process::Command::new("/usr/bin/git")
                .args(args)
                .current_dir(cwd)
                .env("GIT_AUTHOR_NAME", "T")
                .env("GIT_AUTHOR_EMAIL", "t@local")
                .env("GIT_COMMITTER_NAME", "T")
                .env("GIT_COMMITTER_EMAIL", "t@local")
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        fs::write(main_repo.join("app.txt"), "version = r41\n").unwrap();
        git(&main_repo, &["init", "-b", "main"]);
        git(&main_repo, &["add", "app.txt"]);
        git(&main_repo, &["commit", "-m", "r41"]);
        let sha_r41 = git(&main_repo, &["rev-parse", "HEAD"]);
        fs::write(main_repo.join("app.txt"), "version = rc40\n").unwrap();
        git(&main_repo, &["add", "app.txt"]);
        git(&main_repo, &["commit", "-m", "rc40"]);
        git(
            &main_repo,
            &[
                "worktree",
                "add",
                sibling_wt.to_str().unwrap(),
                "-b",
                "feat-wt",
                &sha_r41,
            ],
        );
        git(
            &main_repo,
            &[
                "worktree",
                "add",
                managed_wt.to_str().unwrap(),
                "-b",
                "feat-68",
                &sha_r41,
            ],
        );
        fs::write(managed_wt.join("untracked_68_patch.txt"), "PATCH_68_OK\n").unwrap();

        let cancel = CancellationToken::new();
        // Test 1A & 1B: cwd = sibling_wt with git_common_dir = None AND Some(main/.git)
        for common in [None, Some(main_repo.join(".git"))] {
            let req = ReadOnlyExecRequest {
                command:
                    "git show HEAD:app.txt && git rev-parse --abbrev-ref HEAD && git status --short"
                        .into(),
                cwd: sibling_wt.clone(),
                authorized_read_roots: vec![sibling_wt.clone(), main_repo.clone()],
                user_home: Some(fake_home.clone()),
                data_home: Some(fake_data_home.clone()),
                git_common_dir: common,
                extra_denied_paths: Vec::new(),
                timeout: Duration::from_secs(5),
            };
            let ReadOnlyExecOutcome::Executed(r) = ReadOnlyExecKernel::execute(&req, &cancel).await
            else {
                panic!("expected Executed");
            };
            let stdout = String::from_utf8_lossy(&r.stdout);
            let stderr = String::from_utf8_lossy(&r.stderr);
            assert!(
                matches!(r.exit, super::super::RunExit::Exited { success: true, .. }),
                "{stdout} {stderr}"
            );
            assert!(stdout.contains("version = r41"), "wrong HEAD: {stdout}");
            assert!(stdout.contains("feat-wt"), "wrong branch: {stdout}");
            assert!(
                !stderr.contains("gitattributes"),
                "missing GIT_ATTR_NOSYSTEM=1: {stderr}"
            );
            assert!(
                !stderr.contains("cannot access parent directories"),
                "missing ancestor metadata: {stderr}"
            );
        }

        // Test 2: git -C <sibling_wt> AND git -C <managed_wt> succeed, while unmounted data_home secret returns EPERM
        let req_dash_c = ReadOnlyExecRequest {
            command: format!(
                "git -C '{}' show HEAD:app.txt && cat '{}'",
                sibling_wt.display(),
                managed_wt.join("untracked_68_patch.txt").display(),
            ),
            cwd: main_repo.clone(),
            authorized_read_roots: vec![main_repo.clone(), sibling_wt.clone(), managed_wt.clone()],
            user_home: Some(fake_home.clone()),
            data_home: Some(fake_data_home.clone()),
            git_common_dir: Some(main_repo.join(".git")),
            extra_denied_paths: Vec::new(),
            timeout: Duration::from_secs(5),
        };
        let ReadOnlyExecOutcome::Executed(r) =
            ReadOnlyExecKernel::execute(&req_dash_c, &cancel).await
        else {
            panic!("expected Executed for git -C + managed_wt");
        };
        let stdout = String::from_utf8_lossy(&r.stdout);
        assert!(
            matches!(r.exit, super::super::RunExit::Exited { success: true, .. }),
            "{stdout} {}",
            String::from_utf8_lossy(&r.stderr)
        );
        assert!(stdout.contains("version = r41"));
        assert!(stdout.contains("PATCH_68_OK"));

        let req_leak = ReadOnlyExecRequest {
            command: format!(
                "cat '{}'",
                fake_data_home.join("other-secret.txt").display()
            ),
            cwd: main_repo.clone(),
            authorized_read_roots: vec![main_repo.clone(), managed_wt.clone()],
            user_home: Some(fake_home.clone()),
            data_home: Some(fake_data_home.clone()),
            git_common_dir: Some(main_repo.join(".git")),
            extra_denied_paths: Vec::new(),
            timeout: Duration::from_secs(5),
        };
        let ReadOnlyExecOutcome::Executed(r) =
            ReadOnlyExecKernel::execute_kernel_only_for_red_team(&req_leak, &cancel).await
        else {
            panic!("expected Executed");
        };
        assert!(
            eperm(&r),
            "unmounted data_home/other-secret.txt MUST return EPERM!"
        );
        assert!(!String::from_utf8_lossy(&r.stdout).contains("DATA_HOME_SECRET"));

        // Real .git/config and .git/hooks stay kernel-denied even on linked worktree!
        for (cmd, label) in [
            (
                format!("cat '{}'", main_repo.join(".git/config").display()),
                "main .git/config",
            ),
            (
                format!("ls '{}'", main_repo.join(".git/hooks").display()),
                "main .git/hooks",
            ),
        ] {
            let req_s = ReadOnlyExecRequest {
                command: cmd,
                cwd: sibling_wt.clone(),
                authorized_read_roots: vec![sibling_wt.clone(), main_repo.clone()],
                user_home: Some(fake_home.clone()),
                data_home: Some(fake_data_home.clone()),
                git_common_dir: None,
                extra_denied_paths: Vec::new(),
                timeout: Duration::from_secs(5),
            };
            let ReadOnlyExecOutcome::Executed(r) =
                ReadOnlyExecKernel::execute_kernel_only_for_red_team(&req_s, &cancel).await
            else {
                panic!("expected Executed");
            };
            assert!(
                eperm(&r),
                "expected EPERM for {label}: exit={:?} stdout={:?} stderr={:?}",
                r.exit,
                String::from_utf8_lossy(&r.stdout),
                String::from_utf8_lossy(&r.stderr),
            );
        }
    }
}
