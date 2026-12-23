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
            peer_policy::classify_readonly_command(&req.command)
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
    profile.push_str(&format!(
        "(allow file-read* (subpath {}))\n",
        seatbelt_literal(&canon_cwd)?
    ));
    for root in &req.authorized_read_roots {
        if let Ok(canon) = root.canonicalize() {
            profile.push_str(&format!(
                "(allow file-read* (subpath {}))\n",
                seatbelt_literal(&canon)?
            ));
        }
    }
    if let Some(git_common) = &req.git_common_dir
        && let Ok(canon) = git_common.canonicalize()
    {
        profile.push_str(&format!(
            "(allow file-read* (subpath {}))\n",
            seatbelt_literal(&canon)?
        ));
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

    // Explicitly block non-template .env files inside cwd AND every authorized
    // read root (so subdirectory `cwd` cannot bypass root `.env` protection).
    let mut env_roots = vec![canon_cwd.clone()];
    for root in &req.authorized_read_roots {
        if let Ok(canon) = root.canonicalize()
            && !env_roots.contains(&canon)
        {
            env_roots.push(canon);
        }
    }
    for root in &env_roots {
        for name in [".env", ".env.local", ".env.production", ".env.development"] {
            let env_path = root.join(name);
            let lit = seatbelt_literal(&env_path)?;
            profile.push_str(&format!("(deny file-read* file-write* (literal {lit}))\n"));
        }
    }

    // Re-affirm explicit write denial everywhere except /dev/null.
    profile.push_str("(deny file-write* (subpath \"/\"))\n");
    profile.push_str("(allow file-write* (literal \"/dev/null\"))\n");
    Ok(profile)
}

/// Synthesize a sterile, secret-free `GIT_DIR` shim containing a minimal
/// `config` (`repositoryformatversion = 0`) and symlinks ONLY to non-secret
/// Git metadata (`HEAD`, `objects`, `refs`, `packed-refs`, `index`, `info`,
/// `worktrees`, `logs`, `COMMIT_EDITMSG`, `ORIG_HEAD`, `FETCH_HEAD`).
///
/// Real `.git/config`, `.git/hooks`, and `.git/credentials` remain **100%
/// kernel-denied (`EPERM`)** by macOS Seatbelt so no remote credentials,
/// `insteadOf` tokens, or hooks are ever readable or executable.
#[cfg(target_os = "macos")]
fn build_sanitized_git_dir(
    shim_dir: &Path,
    repo_root: &Path,
    git_common_dir: Option<&Path>,
) -> Option<(PathBuf, Vec<PathBuf>)> {
    let real_git = if let Some(common) = git_common_dir {
        common.canonicalize().ok()?
    } else {
        let dot_git = repo_root.join(".git");
        if dot_git.is_dir() {
            dot_git.canonicalize().ok()?
        } else {
            return None;
        }
    };
    let shim_git = shim_dir.join("sanitized-git");
    std::fs::create_dir_all(&shim_git).ok()?;
    std::fs::write(
        shim_git.join("config"),
        "[core]\n\trepositoryformatversion = 0\n\tfilemode = true\n\tbare = false\n",
    )
    .ok()?;
    let mut allowed_meta = vec![shim_dir.to_path_buf()];
    // Copy tiny non-secret control files (`HEAD`, `packed-refs`, `commondir`)
    // and symlink bulky read-only dirs (`objects`, `refs`, `info`, `worktrees`, `logs`, `index`).
    for file_entry in ["HEAD", "packed-refs", "commondir"] {
        let src = real_git.join(file_entry);
        if src.is_file() {
            let _ = std::fs::copy(&src, shim_git.join(file_entry));
        }
    }
    for entry in ["objects", "refs", "index", "info", "worktrees", "logs"] {
        let src = real_git.join(entry);
        if src.exists() {
            let _ = std::os::unix::fs::symlink(&src, shim_git.join(entry));
        }
    }
    allowed_meta.push(real_git);
    Some((shim_git, allowed_meta))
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

    let uses_dash_c = req.command.contains("git -C");
    let sanitized_git = if !bypass_policy_for_red_team && !uses_dash_c {
        build_sanitized_git_dir(&dir_canon, &canon_cwd, req.git_common_dir.as_deref())
    } else {
        None
    };

    let mut profile_text = match build_readonly_seatbelt_profile(req) {
        Ok(p) => p,
        Err(err) => return ReadOnlyExecOutcome::IoError(err.to_string()),
    };
    if let Some((ref shim_git, _)) = sanitized_git
        && let Ok(lit) = seatbelt_literal(shim_git)
        && let Ok(dir_lit) = seatbelt_literal(&dir_canon)
    {
        // Allow read-only access to the sterile sanitized GIT_DIR shim (contains
        // zero real config/hooks/credentials); real .git/{config,hooks,credentials}
        // stay explicitly denied above AND below.
        profile_text.push_str(&format!(
            "(allow file-read-metadata (literal {dir_lit}) (subpath {lit}))\n\
             (allow file-read* (subpath {lit}))\n"
        ));
        // Re-assert deny on real sensitive files + write denial everywhere except /dev/null.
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

    let script = format!("set -o pipefail; {}", req.command);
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
        .env("GIT_PAGER", "cat")
        .env("HOME", &dir_canon)
        .env("TMPDIR", &dir_canon);
    if let Some((shim_git, _)) = sanitized_git {
        command.env("GIT_DIR", shim_git);
        command.env("GIT_WORK_TREE", &canon_cwd);
    }

    match SandboxRunner::run(command, req.timeout, cancel, false).await {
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
}
