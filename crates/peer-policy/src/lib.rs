#![forbid(unsafe_code)]
//! Single authoritative path, secret, and read-only command inspection policy
//! shared by `peer-sandbox`, `peer-runtime`, `peer-project-agent`, and `peer-sim`
//! (ADR 173, INV-11).

use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

/// Uniform typed read-only tool set granted equally to built-in and external
/// `read_only` workers (ADR 173 §3).
pub const UNIFIED_READONLY_TOOLS: &[&str] = &[
    "local.file.read",
    "local.file.list",
    "local.file.search",
    "local.git.query",
    "local.image.read",
];

/// Relative sensitive paths inside a user's `$HOME` directory.
pub const HOME_SENSITIVE_REL_PATHS: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".aws",
    ".azure",
    ".kube",
    ".docker",
    ".password-store",
    ".secrets",
    ".config/gh",
    ".claude",
    ".peer-agent",
    ".npmrc",
    ".netrc",
    ".pypirc",
    ".git-credentials",
    ".env",
    "Library/Keychains",
    "Library/Safari",
    "Library/Cookies",
    "Library/Application Support/Google/Chrome",
    "Library/Application Support/Firefox",
    "Library/Application Support/Microsoft Edge",
];

/// System directories always denied in runtime path checks.
pub const SYSTEM_DENIED_PREFIXES: &[&str] = &[
    "/system",
    "/.vol",
    "/volumes",
    "/dev",
    "/proc",
    "/sys",
    "/network",
    "/net",
    "/private/etc",
    "/etc",
    "/private/var/db",
    "/private/var/root",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PathDenialCode {
    GitMetadataRestricted,
    SensitiveCredentialRoot,
    SystemProtectedDirectory,
    DataHomeProtected,
    PathEscapeOrInvalid,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathDenial {
    pub code: PathDenialCode,
    pub message_zh: &'static str,
    pub message_en: &'static str,
    pub suggestion: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathVerdict {
    Allowed,
    Denied(PathDenial),
}

impl PathVerdict {
    pub fn is_allowed(&self) -> bool {
        matches!(self, Self::Allowed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommandDenialCode {
    EmptyCommand,
    OutputRedirection,
    MutatingCommand,
    NetworkCommand,
    SensitivePathReferenced,
    UnsafeGitFlag,
    UnsupportedCommand,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandVerdict {
    AllowedReadOnly,
    Denied(CommandDenialCode),
}

impl CommandVerdict {
    pub fn is_allowed(&self) -> bool {
        matches!(self, Self::AllowedReadOnly)
    }
}

/// Exempt `.env` template files while still denying every real `.env*` file.
pub fn is_env_template_name(lower_name: &str) -> bool {
    matches!(lower_name, ".env.example" | ".env.sample" | ".env.template")
}

/// True when `parts[index]` sits inside a normal source-code subtree (e.g.
/// `crates/peer-runtime/src/credentials/` or `src/vault/`) with NO sensitive
/// ancestor directory above it.
pub fn is_source_dir_context(parts: &[String], index: usize) -> bool {
    let has_sensitive_ancestor = parts[..index].iter().any(|seg| {
        matches!(
            seg.as_str(),
            ".peer-agent"
                | ".claude"
                | ".ssh"
                | ".gnupg"
                | ".aws"
                | ".azure"
                | ".kube"
                | ".docker"
                | ".password-store"
                | ".secrets"
                | "library"
                | "keychains"
                | "keyrings"
                | "appdata"
                | ".config"
                | ".local"
        )
    });
    if has_sensitive_ancestor {
        return false;
    }
    parts[..index].iter().any(|seg| {
        matches!(
            seg.as_str(),
            "src" | "crates" | "packages" | "apps" | "lib" | "modules" | "internal" | "pkg" | "cmd"
        )
    })
}

fn is_git_metadata_denial(parts: &[String]) -> bool {
    parts
        .windows(2)
        .any(|w| w[0] == ".git" && matches!(w[1].as_str(), "config" | "hooks" | "credentials"))
}

fn path_parts(path: &Path) -> Vec<String> {
    path.components()
        .filter_map(|component| match component {
            Component::Normal(name) => Some(name.to_string_lossy().to_lowercase()),
            _ => None,
        })
        .collect()
}

/// Single authoritative path classifier returning structured denial codes and
/// accurate guidance (`.git` metadata denials NEVER lie "已自动跳过系统隐私目录").
pub fn classify_path(path: &Path) -> PathVerdict {
    let raw_lower = path.to_string_lossy().to_lowercase();
    let norm_lower = raw_lower.replace('\\', "/");

    if SYSTEM_DENIED_PREFIXES
        .iter()
        .any(|root| Path::new(&raw_lower).starts_with(root))
    {
        return PathVerdict::Denied(PathDenial {
            code: PathDenialCode::SystemProtectedDirectory,
            message_zh: "已跳过受保护的系统目录",
            message_en: "Skipped protected system directory",
            suggestion: "Target a project or user workspace directory instead.",
        });
    }

    let parts = path_parts(path);

    if is_git_metadata_denial(&parts) {
        return PathVerdict::Denied(PathDenial {
            code: PathDenialCode::GitMetadataRestricted,
            message_zh: "禁止直接读取或修改 .git 配置、钩子或凭据文件",
            message_en: "Direct access to .git config, hooks, or credentials is blocked",
            suggestion: "Use read-only git show, git worktree list, or local.git.query.",
        });
    }

    if norm_lower.ends_with(".config/gh/hosts.yml") {
        return PathVerdict::Denied(PathDenial {
            code: PathDenialCode::SensitiveCredentialRoot,
            message_zh: "已阻止访问凭据文件",
            message_en: "Blocked access to credential file",
            suggestion: "Do not inspect authentication tokens or CLI credential files.",
        });
    }

    for (idx, name) in parts.iter().enumerate() {
        if name == ".peer-agent" {
            return PathVerdict::Denied(PathDenial {
                code: PathDenialCode::DataHomeProtected,
                message_zh: "已阻止访问 Peer 运行态数据目录",
                message_en: "Blocked access to Peer runtime data home",
                suggestion: "Use structured Peer read tools instead of reading data_home directly.",
            });
        }
        if matches!(
            name.as_str(),
            ".ssh"
                | ".gnupg"
                | ".aws"
                | ".azure"
                | ".kube"
                | ".docker"
                | ".password-store"
                | ".secrets"
                | "secrets"
                | ".claude"
                | "keychains"
                | "keyrings"
                | "google chrome"
                | "firefox"
                | "chromium"
                | "microsoft edge"
                | "brave-browser"
                | "safari"
                | "credential manager"
        ) || name.contains(".keychain")
        {
            return PathVerdict::Denied(PathDenial {
                code: PathDenialCode::SensitiveCredentialRoot,
                message_zh: "已阻止访问系统敏感凭据目录",
                message_en: "Blocked access to sensitive credential directory",
                suggestion: "Only inspect non-sensitive source files inside authorized roots.",
            });
        }
        if matches!(
            name.as_str(),
            "credentials.json"
                | "credentials.vault.json"
                | ".git-credentials"
                | ".netrc"
                | ".npmrc"
                | ".pypirc"
                | "webhook-sources.json"
        ) || [
            "id_rsa",
            "id_ed25519",
            "id_ecdsa",
            "id_dsa",
            "cookies",
            "login data",
            "local state",
            "key4.db",
            "key3.db",
            "logins.json",
            "signons.sqlite",
            "web data",
            "cookies.sqlite",
        ]
        .iter()
        .any(|prefix| name.starts_with(prefix))
        {
            return PathVerdict::Denied(PathDenial {
                code: PathDenialCode::SensitiveCredentialRoot,
                message_zh: "已阻止访问凭据或私钥文件",
                message_en: "Blocked access to credential or private key file",
                suggestion: "Keep secrets out of tool reads and inspection pipelines.",
            });
        }
        if name.starts_with(".env") && !is_env_template_name(name) {
            return PathVerdict::Denied(PathDenial {
                code: PathDenialCode::SensitiveCredentialRoot,
                message_zh: "已阻止访问 .env 环境密钥文件",
                message_en: "Blocked access to .env secret file",
                suggestion: "Inspect .env.example / .env.sample / .env.template instead.",
            });
        }
        // Source-tree directories named `credentials/`, `vault/`, or `protect/` are explicitly allowed!
        if matches!(name.as_str(), "credentials" | "vault" | "protect") {
            if is_source_dir_context(&parts, idx) {
                continue;
            }
            return PathVerdict::Denied(PathDenial {
                code: PathDenialCode::SensitiveCredentialRoot,
                message_zh: "已阻止访问凭据或保险箱目录",
                message_en: "Blocked access to credential or vault directory",
                suggestion: "Only source-tree directories (e.g. src/credentials/) are exempt.",
            });
        }
    }

    PathVerdict::Allowed
}

/// Canonicalize `candidate` while allowing resolved sibling/parent paths (`..`)
/// that point to real existing non-sensitive entries (ADR 173 §1).
pub fn classify_canonical_read_path(
    candidate: &Path,
    data_home: Option<&Path>,
) -> Result<PathBuf, PathDenial> {
    let canonical = candidate.canonicalize().map_err(|_| PathDenial {
        code: PathDenialCode::PathEscapeOrInvalid,
        message_zh: "路径不存在或无法解析",
        message_en: "Path does not exist or cannot be resolved",
        suggestion: "Verify the target path exists and is readable.",
    })?;
    if let Some(home) = data_home
        && let Ok(canon_home) = home.canonicalize()
        && canonical.starts_with(&canon_home)
    {
        return Err(PathDenial {
            code: PathDenialCode::DataHomeProtected,
            message_zh: "已阻止访问 Peer 运行态数据目录",
            message_en: "Blocked access to Peer runtime data home",
            suggestion: "Use structured Peer APIs instead of direct data_home reads.",
        });
    }
    match classify_path(&canonical) {
        PathVerdict::Allowed => Ok(canonical),
        PathVerdict::Denied(denial) => Err(denial),
    }
}

/// Boolean helper matching existing `permissions::protected_runtime_path` call sites.
pub fn is_protected_runtime_path(path: &Path) -> bool {
    !classify_path(path).is_allowed()
}

/// Single authoritative list of sensitive paths denied by macOS Seatbelt
/// (`ReadOnlyExecKernel`). Deliberately denies `.git/{config,hooks,credentials}`
/// while permitting read-only access to Git objects/refs/worktrees so `git show`,
/// `git diff`, `git cat-file`, and `git worktree list` succeed 100%!
pub fn seatbelt_denied_paths(
    user_home: Option<&Path>,
    data_home: Option<&Path>,
    workspace_root: &Path,
    git_common_dir: Option<&Path>,
) -> Vec<PathBuf> {
    let mut denied = Vec::new();
    denied.push(PathBuf::from("/Library/Keychains"));
    denied.push(PathBuf::from("/System/Library/Keychains"));

    if let Some(home) = user_home.and_then(|h| h.canonicalize().ok()) {
        for rel in HOME_SENSITIVE_REL_PATHS {
            denied.push(home.join(rel));
        }
    }
    if let Some(dh) = data_home.and_then(|p| p.canonicalize().ok()) {
        denied.push(dh.join("credentials.vault.json"));
        denied.push(dh.join("credentials.json"));
        denied.push(dh);
    }

    for git_root in [
        Some(workspace_root.join(".git")),
        git_common_dir.map(Path::to_path_buf),
    ]
    .into_iter()
    .flatten()
    {
        if git_root.is_dir() {
            denied.push(git_root.join("config"));
            denied.push(git_root.join("hooks"));
            denied.push(git_root.join("credentials"));
        } else if git_root.is_file() {
            // Worktree `.git` pointer file is safe to read, still read-only by Seatbelt.
            if let Ok(content) = std::fs::read_to_string(&git_root)
                && let Some(gitdir) = content.trim().strip_prefix("gitdir:")
            {
                let resolved = PathBuf::from(gitdir.trim());
                let resolved = if resolved.is_absolute() {
                    resolved
                } else {
                    workspace_root.join(resolved)
                };
                if let Ok(canon) = resolved.canonicalize() {
                    denied.push(canon.join("config"));
                    denied.push(canon.join("hooks"));
                    denied.push(canon.join("credentials"));
                    if let Some(parent_git) = canon.parent().and_then(|p| p.parent())
                        && parent_git.file_name().and_then(|n| n.to_str()) == Some(".git")
                    {
                        denied.push(parent_git.join("config"));
                        denied.push(parent_git.join("hooks"));
                        denied.push(parent_git.join("credentials"));
                    }
                }
            }
        }
    }

    denied
}

/// Split a shell pipeline string on unquoted `|`, `&&`, `;` into stages while
/// rejecting file redirections (`>`, `>>`) outside quotes.
fn split_pipeline_stages(input: &str) -> Result<Vec<Vec<String>>, CommandDenialCode> {
    let mut stages = Vec::new();
    let mut cur_stage = Vec::new();
    let mut cur_tok = String::new();
    let mut quote: Option<char> = None;
    let mut chars = input.chars().peekable();

    let flush_tok = |stage: &mut Vec<String>, tok: &mut String| {
        if !tok.is_empty() {
            stage.push(std::mem::take(tok));
        }
    };
    let flush_stage = |stages: &mut Vec<Vec<String>>, stage: &mut Vec<String>| {
        if !stage.is_empty() {
            stages.push(std::mem::take(stage));
        }
    };

    while let Some(ch) = chars.next() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else if q == '"' && ch == '\\' {
                    if let Some(escaped) = chars.next() {
                        cur_tok.push(escaped);
                    }
                } else {
                    cur_tok.push(ch);
                }
            }
            None => match ch {
                '\'' | '"' => quote = Some(ch),
                '\\' => {
                    if let Some(escaped) = chars.next() {
                        cur_tok.push(escaped);
                    }
                }
                ' ' | '\t' | '\n' => flush_tok(&mut cur_stage, &mut cur_tok),
                '|' => {
                    flush_tok(&mut cur_stage, &mut cur_tok);
                    if chars.peek() == Some(&'|') {
                        chars.next();
                    }
                    flush_stage(&mut stages, &mut cur_stage);
                }
                '&' => {
                    flush_tok(&mut cur_stage, &mut cur_tok);
                    if chars.peek() == Some(&'&') {
                        chars.next();
                        flush_stage(&mut stages, &mut cur_stage);
                    } else {
                        return Err(CommandDenialCode::UnsupportedCommand);
                    }
                }
                ';' => {
                    flush_tok(&mut cur_stage, &mut cur_tok);
                    flush_stage(&mut stages, &mut cur_stage);
                }
                '>' => {
                    // Allow safe `2>/dev/null` only.
                    if cur_tok == "2" {
                        let rest: String = chars.clone().take(12).collect();
                        let trimmed = rest.trim_start();
                        if trimmed.starts_with("/dev/null") {
                            cur_tok.clear();
                            while chars.peek() == Some(&' ') {
                                chars.next();
                            }
                            for _ in 0.."/dev/null".len() {
                                chars.next();
                            }
                            continue;
                        }
                    }
                    return Err(CommandDenialCode::OutputRedirection);
                }
                _ => cur_tok.push(ch),
            },
        }
    }
    flush_tok(&mut cur_stage, &mut cur_tok);
    flush_stage(&mut stages, &mut cur_stage);
    Ok(stages)
}

fn is_readonly_git(args: &[String]) -> CommandVerdict {
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--no-pager" => i += 1,
            "-C" => {
                if i + 1 >= args.len() {
                    return CommandVerdict::Denied(CommandDenialCode::UnsafeGitFlag);
                }
                i += 2;
            }
            _ => break,
        }
    }
    let Some(sub) = args.get(i).map(String::as_str) else {
        return CommandVerdict::Denied(CommandDenialCode::UnsafeGitFlag);
    };
    let tail = &args[i..];
    for a in tail {
        if matches!(
            a.as_str(),
            "-c" | "--ext-diff"
                | "--textconv"
                | "--output"
                | "-o"
                | "--exec-path"
                | "--git-dir"
                | "--work-tree"
        ) || a.starts_with("-c=")
            || a.starts_with("--output=")
            || a.starts_with("--exec-path=")
            || a.starts_with("--git-dir=")
            || a.starts_with("--work-tree=")
        {
            return CommandVerdict::Denied(CommandDenialCode::UnsafeGitFlag);
        }
    }
    let ok = match sub {
        "show" | "diff" | "log" | "cat-file" | "ls-tree" | "ls-files" | "grep" | "blame"
        | "status" | "rev-parse" | "rev-list" | "describe" | "shortlog" => true,
        "worktree" => tail.get(1).map(String::as_str) == Some("list"),
        "branch" => !tail[1..].iter().any(|a| {
            matches!(
                a.as_str(),
                "-d" | "-D"
                    | "-m"
                    | "-M"
                    | "-c"
                    | "-C"
                    | "--delete"
                    | "--move"
                    | "--copy"
                    | "--set-upstream-to"
                    | "--unset-upstream"
                    | "--edit-description"
            )
        }),
        "tag" => !tail[1..].iter().any(|a| {
            matches!(
                a.as_str(),
                "-d" | "-a"
                    | "-s"
                    | "-f"
                    | "-u"
                    | "-m"
                    | "-F"
                    | "--delete"
                    | "--annotate"
                    | "--sign"
                    | "--force"
            )
        }),
        _ => false,
    };
    if ok {
        CommandVerdict::AllowedReadOnly
    } else {
        CommandVerdict::Denied(CommandDenialCode::MutatingCommand)
    }
}

/// Single authoritative read-only inspection command classifier shared across
/// `diagnostic.rs`, `codex_approval.rs`, `acp_approval.rs`, `claude/approval.rs`,
/// and `peer-sandbox` (`INV-11`).
///
/// Accepts the full #71 read-only matrix: `git show/diff/log/cat-file/worktree
/// list/ls-tree/grep/branch/blame/tag/describe/status/rev-parse/rev-list`,
/// `rg`/`grep` (incl. `-C`/`-l`/`--glob`), `sed -n`, `awk` (no `system()`),
/// `nl`, `cut`, `uniq`, `cat -n`, `head`, `tail`, `sort`, `wc`, `ls`, `stat`,
/// `pwd`, `find` (no `-exec`/`-delete`), and pipes between them.
pub fn classify_readonly_command(command: &str) -> CommandVerdict {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return CommandVerdict::Denied(CommandDenialCode::EmptyCommand);
    }
    let stages = match split_pipeline_stages(trimmed) {
        Ok(s) if !s.is_empty() => s,
        Ok(_) => return CommandVerdict::Denied(CommandDenialCode::EmptyCommand),
        Err(code) => return CommandVerdict::Denied(code),
    };
    for stage in &stages {
        let prog = stage[0].as_str();
        let args = &stage[1..];
        let base_prog = Path::new(prog)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(prog);
        match base_prog {
            "rm" | "mv" | "cp" | "chmod" | "chown" | "touch" | "mkdir" | "rmdir" | "tee" | "dd"
            | "truncate" | "ln" | "install" => {
                return CommandVerdict::Denied(CommandDenialCode::MutatingCommand);
            }
            "curl" | "wget" | "nc" | "ncat" | "ssh" | "scp" | "sftp" | "rsync" | "ping" => {
                return CommandVerdict::Denied(CommandDenialCode::NetworkCommand);
            }
            "git" => match is_readonly_git(args) {
                CommandVerdict::AllowedReadOnly => {}
                denied => return denied,
            },
            "sed" => {
                // Allow `sed -n ...` read-only printing; forbid `-i` in-place edits.
                if args.iter().any(|a| a == "-i" || a.starts_with("-i"))
                    || !args.iter().any(|a| a == "-n")
                {
                    return CommandVerdict::Denied(CommandDenialCode::MutatingCommand);
                }
            }
            "awk" => {
                if args
                    .iter()
                    .any(|a| a.contains("system(") || a.contains("getline"))
                {
                    return CommandVerdict::Denied(CommandDenialCode::MutatingCommand);
                }
            }
            "find" => {
                if args.iter().any(|a| {
                    matches!(
                        a.as_str(),
                        "-exec" | "-execdir" | "-ok" | "-delete" | "-fprint" | "-fprintf"
                    )
                }) {
                    return CommandVerdict::Denied(CommandDenialCode::MutatingCommand);
                }
            }
            "rg" | "grep" | "nl" | "cut" | "uniq" | "cat" | "head" | "tail" | "sort" | "wc"
            | "ls" | "stat" | "du" | "pwd" | "echo" | "printf" | "dirname" | "basename" => {}
            _ => return CommandVerdict::Denied(CommandDenialCode::UnsupportedCommand),
        }

        // Check every path-like argument against the single secret blacklist.
        for arg in args {
            if arg.starts_with('-') {
                continue;
            }
            if arg.contains(':') && base_prog == "git" {
                // `git show sha:path/to/file`
                if let Some((_, file_part)) = arg.split_once(':')
                    && !classify_path(Path::new(file_part)).is_allowed()
                {
                    return CommandVerdict::Denied(CommandDenialCode::SensitivePathReferenced);
                }
            } else if !classify_path(Path::new(arg)).is_allowed() {
                return CommandVerdict::Denied(CommandDenialCode::SensitivePathReferenced);
            }
        }
    }
    CommandVerdict::AllowedReadOnly
}

/// Single authoritative shell command check for references to protected local
/// secrets or runtime directories (shared across `permissions.rs`,
/// `acp_approval.rs`, `codex_approval.rs`, and `claude/approval.rs`).
pub fn command_references_protected_path(command: &str) -> bool {
    let lower = command.to_ascii_lowercase();
    // Adjacent shell fragments may form one protected path after quote removal.
    let joined = lower.replace(['\'', '"', '\\'], "");
    if joined != lower && command_references_protected_path(&joined) {
        return true;
    }
    if [
        ".ssh",
        "credentials.json",
        "credentials.vault.json",
        ".git-credentials",
        ".aws",
        ".gnupg",
        ".npmrc",
        ".pypirc",
        ".docker/",
        ".docker\\",
        ".kube/",
        ".kube\\",
        "gh/hosts.yml",
        "gh\\hosts.yml",
        "webhook-sources.json",
        ".peer-agent",
        ".netrc",
        "id_rsa",
    ]
    .iter()
    .any(|token| lower.contains(token))
    {
        return true;
    }
    lower
        .split(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '\'' | '"'
                        | ';'
                        | '&'
                        | '|'
                        | '('
                        | ')'
                        | '<'
                        | '>'
                        | '='
                        | ':'
                        | ','
                        | '`'
                        | '/'
                        | '\\'
                )
        })
        .any(|segment| {
            matches!(segment, ".git" | ".claude")
                || (segment.starts_with(".env") && !is_env_template_name(segment))
        })
}

/// Gentle localized Chinese explanation for a read-only sandbox denial.
pub fn readonly_denial_message_zh(code: CommandDenialCode) -> &'static str {
    match code {
        CommandDenialCode::EmptyCommand => "命令为空，未执行任何操作。",
        CommandDenialCode::OutputRedirection => "只读沙箱不允许写入或重定向文件，仅支持只读查询。",
        CommandDenialCode::MutatingCommand => {
            "当前为只读沙箱模式，已阻止修改文件或仓库状态的命令。"
        }
        CommandDenialCode::NetworkCommand => "只读沙箱已禁用网络连接。",
        CommandDenialCode::SensitivePathReferenced => {
            "已阻止读取受保护的凭据、环境密钥（.env）或 .git 配置/钩子文件。"
        }
        CommandDenialCode::UnsafeGitFlag => {
            "该 Git 参数可能改写配置或调用外部程序，已被只读沙箱拒绝。"
        }
        CommandDenialCode::UnsupportedCommand => {
            "当前命令不在只读沙箱安全范围内，建议改用只读检索工具。"
        }
    }
}

/// True when sandbox stderr indicates a kernel-enforced `EPERM`/`EACCES` denial.
pub fn is_kernel_eperm_stderr(stderr: &str) -> bool {
    stderr.contains("Operation not permitted") || stderr.contains("Permission denied")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_source_credentials_and_vault_from_real_secrets() {
        assert!(
            classify_path(Path::new("crates/peer-runtime/src/credentials/sibling.rs")).is_allowed()
        );
        assert!(classify_path(Path::new("crates/peer-core-rpc/src/vault/rules.rs")).is_allowed());
        assert!(classify_path(Path::new(".env.example")).is_allowed());
        assert!(classify_path(Path::new(".env.template")).is_allowed());

        assert_eq!(
            classify_path(Path::new(".git/config")),
            PathVerdict::Denied(PathDenial {
                code: PathDenialCode::GitMetadataRestricted,
                message_zh: "禁止直接读取或修改 .git 配置、钩子或凭据文件",
                message_en: "Direct access to .git config, hooks, or credentials is blocked",
                suggestion: "Use read-only git show, git worktree list, or local.git.query.",
            })
        );
        assert!(!classify_path(Path::new("/Users/me/.ssh/id_rsa")).is_allowed());
        assert!(!classify_path(Path::new("/Users/me/.aws/credentials")).is_allowed());
        assert!(!classify_path(Path::new("/tmp/data/credentials.vault.json")).is_allowed());
        assert!(!classify_path(Path::new(".env")).is_allowed());
        assert!(!classify_path(Path::new(".env.local")).is_allowed());
    }

    #[test]
    fn allows_full_issue_71_readonly_matrix_and_blocks_mutations() {
        let allowed = [
            "git show HEAD:README.md | sed -n '1,40p'",
            "git diff HEAD~1 -- src/ | nl",
            "git cat-file -p HEAD",
            "git worktree list",
            "git ls-tree -r --name-only HEAD | rg -C 2 foo",
            "git branch -a",
            "git blame -L 1,20 src/main.rs",
            "cat -n crates/peer-runtime/src/credentials/sibling.rs | head -n 10",
            "rg -l -C 2 --glob '*.rs' Actor crates/",
            "cut -d: -f1 file.txt | sort | uniq -c",
        ];
        for cmd in allowed {
            assert_eq!(
                classify_readonly_command(cmd),
                CommandVerdict::AllowedReadOnly,
                "should allow: {cmd}"
            );
        }
        let denied = [
            "rm -rf src",
            "echo hi > out.txt",
            "sed -i '' 's/a/b/' file.rs",
            "git branch -D feature",
            "git config user.email a@b.com",
            "curl https://example.com",
            "cat ~/.ssh/id_rsa",
            "cat .env",
            "cat .git/config",
        ];
        for cmd in denied {
            assert!(
                !classify_readonly_command(cmd).is_allowed(),
                "should deny: {cmd}"
            );
        }
    }
}
