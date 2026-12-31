//! Single deterministic permission & approval decision kernel shared by all
//! four runtime engines (Built-in Peer Core, Codex, Claude Code, and ACP)
//! (Layer 2-B, ADR 167 D7/D8, ADR 173 §5).
//!
//! Pure, zero-I/O decision logic (canonicalization against existing files is
//! performed safely inside `peer-policy::approval` via caller-supplied or
//! best-effort lexical/metadata checks without mutating state).

use crate::{
    classify_path, classify_readonly_command_with_roots, command_references_protected_path,
    is_protected_runtime_path, readonly_denial_message_zh,
};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::path::{Component, Path, PathBuf};

/// Unified `peer_control` `thin_read()` tool names across all four engines.
pub const THIN_READ_CONTROL_TOOLS: &[&str] = &[
    "workspace_read",
    "workspace_list",
    "workspace_search",
    "git_query",
    "readonly_exec",
];

/// Supported read-only `local.git.query` operations (ADR 106 r44).
pub const SUPPORTED_READONLY_GIT_OPS: &[&str] = &[
    "snapshot",
    "status",
    "log",
    "rev_parse",
    "cat_file",
    "ls_tree",
    "show",
    "diff",
    "grep",
    "worktree_list",
];

pub fn is_supported_readonly_git_op(op: &str) -> bool {
    SUPPORTED_READONLY_GIT_OPS.contains(&op)
}

/// Mirror of `peer_protocol::LocalAccessLevel` keeping `peer-policy` free of
/// protocol crate dependencies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AccessTier {
    RestrictedLocal,
    AskBeforeLocal,
    SessionLocal,
    FullLocal,
}

impl AccessTier {
    /// Tier defaults after the host has resolved the actual target. These
    /// decisions cannot override a denial, sandbox, hook or explicit review.
    pub fn read_grant(self, in_scope: bool) -> Option<&'static str> {
        if in_scope {
            Some("host_policy_read")
        } else {
            (self == Self::FullLocal).then_some("local_access_level_full")
        }
    }

    pub fn write_grant(self, in_scope: bool) -> Option<&'static str> {
        match self {
            Self::FullLocal => Some("local_access_level_full"),
            Self::SessionLocal if in_scope => Some("local_access_level_session"),
            _ => None,
        }
    }
}

/// Current OS sandbox proof backing read-only shell command execution.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SandboxBackend {
    SeatbeltReadOnly,
    FallbackTypedTools,
    None,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActionKind {
    ReadFile {
        path: PathBuf,
    },
    ListOrSearch {
        path: PathBuf,
    },
    WriteFile {
        path: PathBuf,
        is_delete: bool,
    },
    RunCommand {
        command: String,
        cwd: PathBuf,
        argv: Vec<String>,
    },
    GitQuery {
        op: String,
        repo_root: PathBuf,
        subpath: Option<PathBuf>,
    },
    NetworkAccess {
        target: String,
    },
    ControlTool {
        tool_name: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalContext {
    pub access_level: AccessTier,
    pub is_read_only_worker: bool,
    pub workspace_root: PathBuf,
    pub write_roots: Vec<PathBuf>,
    pub verified_read_roots: Vec<PathBuf>,
    pub is_worktree_isolated: bool,
    pub sandbox_backend: SandboxBackend,
    pub data_home: Option<PathBuf>,
    pub attachment_root: Option<PathBuf>,
    pub managed_bot_sandbox: bool,
    pub external_non_protected_reads: bool,
    pub is_remote: bool,
}

impl ApprovalContext {
    /// A linked checkout constrains writes, not the owning Bot's read tier.
    /// Managed Bot sandboxes and explicitly read-only tasks remain separate.
    pub fn full_local_owner(&self) -> bool {
        self.access_level == AccessTier::FullLocal
            && !self.is_read_only_worker
            && !self.managed_bot_sandbox
            && !self.is_remote
    }

    pub fn new(
        access_level: AccessTier,
        is_read_only_worker: bool,
        workspace_root: PathBuf,
    ) -> Self {
        Self {
            access_level,
            is_read_only_worker,
            workspace_root,
            write_roots: Vec::new(),
            verified_read_roots: Vec::new(),
            is_worktree_isolated: false,
            sandbox_backend: SandboxBackend::None,
            data_home: None,
            attachment_root: None,
            managed_bot_sandbox: false,
            external_non_protected_reads: false,
            is_remote: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalRequest {
    pub action: ActionKind,
    pub has_secret_payload: bool,
    pub is_mcp_read: bool,
    pub is_control_schema_read: bool,
    pub requires_explicit_review: bool,
}

impl ApprovalRequest {
    pub fn new(action: ActionKind) -> Self {
        Self {
            action,
            has_secret_payload: false,
            is_mcp_read: false,
            is_control_schema_read: false,
            requires_explicit_review: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApprovalVerdict {
    Allow {
        reason: &'static str,
        requires_sandbox_kernel: bool,
    },
    PromptUser {
        reason: &'static str,
        scope_key: Option<String>,
    },
    Deny {
        code: &'static str,
        user_message: &'static str,
    },
}

/// Pure, deterministic permission kernel. Every runtime engine translates its
/// protocol frame into `ApprovalRequest` and honors this single verdict.
#[derive(Clone, Copy, Debug, Default)]
pub struct ApprovalKernel;

impl ApprovalKernel {
    pub fn evaluate(&self, ctx: &ApprovalContext, req: &ApprovalRequest) -> ApprovalVerdict {
        if req.has_secret_payload {
            return deny(
                "protected_payload_denied",
                "已阻止包含高置信度密钥或凭据内容的工具参数。",
            );
        }

        match &req.action {
            ActionKind::ControlTool { tool_name } => {
                self.evaluate_control_tool(ctx, req, tool_name)
            }
            ActionKind::GitQuery {
                op,
                repo_root,
                subpath,
            } => self.evaluate_git_query(ctx, op, repo_root, subpath.as_deref()),
            ActionKind::ReadFile { path } | ActionKind::ListOrSearch { path } => {
                self.evaluate_read(ctx, req, path)
            }
            ActionKind::WriteFile { path, .. } => self.evaluate_write(ctx, req, path),
            ActionKind::RunCommand { command, cwd, argv } => {
                self.evaluate_command(ctx, req, command, cwd, argv)
            }
            ActionKind::NetworkAccess { .. } => self.evaluate_network(ctx, req),
        }
    }

    fn evaluate_control_tool(
        &self,
        ctx: &ApprovalContext,
        req: &ApprovalRequest,
        tool_name: &str,
    ) -> ApprovalVerdict {
        let name = tool_name
            .strip_prefix("mcp__peer_control__")
            .unwrap_or(tool_name);
        if name == "readonly_exec" {
            return match ctx.sandbox_backend {
                SandboxBackend::SeatbeltReadOnly => allow("seatbelt_readonly_command", true),
                SandboxBackend::FallbackTypedTools => deny(
                    "read_only_sandbox_unavailable",
                    "当前环境缺少 OS 只读沙箱证明，已降级为结构化只读工具。",
                ),
                SandboxBackend::None => deny(
                    "read_only_shell_denied",
                    "当前环境无只读沙箱保护，拒绝直接执行 readonly_exec。",
                ),
            };
        }
        if matches!(
            name,
            "workspace_read" | "workspace_list" | "workspace_search" | "git_query"
        ) || (req.is_mcp_read && !name.is_empty())
        {
            return allow("host_policy_read", false);
        }
        if name == "commit_task_changes" {
            if ctx.is_read_only_worker || ctx.access_level == AccessTier::RestrictedLocal {
                return deny("read_only_tool_denied", "只读任务禁止提交或修改仓库。");
            }
            if !ctx.is_worktree_isolated {
                return deny(
                    "managed_worktree_write_denied",
                    "仅隔离托管 Worktree 允许通过宿主代理提交变更。",
                );
            }
            if ctx.is_remote {
                return deny("desktop_approval_required", "远程会话需要桌面端审批。");
            }
            return match ctx.access_level {
                AccessTier::FullLocal if !req.requires_explicit_review => {
                    allow("local_access_level_full_task_commit_unboxed", false)
                }
                AccessTier::SessionLocal | AccessTier::AskBeforeLocal | AccessTier::FullLocal => {
                    prompt("local_approval_required", Some(format!("control:{name}")))
                }
                AccessTier::RestrictedLocal => {
                    deny("read_only_scope_denied", "受限只读模式禁止写操作。")
                }
            };
        }
        if ctx.is_read_only_worker {
            return deny("read_only_tool_denied", "只读任务禁止调用非只读控制工具。");
        }
        if ctx.is_remote {
            return deny("desktop_approval_required", "远程会话需要桌面端审批。");
        }
        match ctx.access_level {
            AccessTier::FullLocal if !req.requires_explicit_review => {
                allow("local_access_level_full", false)
            }
            AccessTier::RestrictedLocal => {
                deny("read_only_scope_denied", "受限只读模式禁止该控制操作。")
            }
            AccessTier::SessionLocal | AccessTier::AskBeforeLocal | AccessTier::FullLocal => {
                prompt("local_approval_required", Some(format!("control:{name}")))
            }
        }
    }

    fn evaluate_git_query(
        &self,
        ctx: &ApprovalContext,
        op: &str,
        repo_root: &Path,
        subpath: Option<&Path>,
    ) -> ApprovalVerdict {
        if !is_supported_readonly_git_op(op) {
            return deny("git_query_invalid_input", "不支持的 git_query 只读操作。");
        }
        let Some(repo_scope) = resolve_scope(ctx, repo_root, true) else {
            return deny(
                "protected_tool_target_denied",
                "已阻止访问受保护或越界的仓库路径。",
            );
        };
        if matches!(repo_scope, ResolvedScope::Outside)
            && (ctx.is_read_only_worker || ctx.is_remote)
        {
            return deny(
                "runtime_scope_mismatch",
                "只读或远程上下文禁止查询未授权仓库。",
            );
        }
        if let Some(sub) = subpath {
            let raw = sub.to_string_lossy();
            if raw.chars().any(char::is_control)
                || sub.components().any(|c| matches!(c, Component::ParentDir))
            {
                return deny(
                    "git_query_invalid_input",
                    "git_query 子路径包含非法控制字符或上级遍历。",
                );
            }
            match classify_path(sub) {
                crate::PathVerdict::Allowed => {}
                crate::PathVerdict::Denied(d) => {
                    return deny("protected_tool_target_denied", d.message_zh);
                }
            }
        }
        if matches!(repo_scope, ResolvedScope::InsideAuthorized) {
            allow("host_policy_read", false)
        } else {
            match ctx.access_level {
                AccessTier::FullLocal if !ctx.managed_bot_sandbox => {
                    allow("local_access_level_full", false)
                }
                AccessTier::RestrictedLocal => deny(
                    "read_only_scope_denied",
                    "受限只读模式禁止访问工作区外仓库。",
                ),
                AccessTier::AskBeforeLocal | AccessTier::SessionLocal | AccessTier::FullLocal => {
                    prompt("outside_workspace_read", None)
                }
            }
        }
    }

    fn evaluate_read(
        &self,
        ctx: &ApprovalContext,
        req: &ApprovalRequest,
        path: &Path,
    ) -> ApprovalVerdict {
        if req.is_control_schema_read {
            return allow("control_schema_read", false);
        }
        let raw_str = path.to_string_lossy();
        if raw_str.is_empty() || raw_str.contains(['\r', '\n', '\0']) {
            return deny("protected_tool_target_denied", "路径为空或包含非法字符。");
        }
        if crate::restricted_engine_path(path, ctx.full_local_owner()) {
            return deny(
                "protected_tool_target_denied",
                "已阻止访问受保护的 CLI 配置目录。",
            );
        }
        let Some(scope) = resolve_scope(ctx, path, true) else {
            return deny("protected_tool_target_denied", read_denial_message(path));
        };
        let inside = matches!(scope, ResolvedScope::InsideAuthorized);
        if !req.requires_explicit_review
            && (inside || ctx.full_local_owner())
            && let Some(reason) = ctx.access_level.read_grant(inside)
        {
            return allow(reason, false);
        }
        if inside {
            prompt("local_approval_required", None)
        } else if ctx.is_read_only_worker {
            deny(
                "read_only_tool_denied",
                "只读任务禁止访问未授权工作区外路径。",
            )
        } else if ctx.is_remote {
            deny(
                "desktop_approval_required",
                "远程会话禁止读取工作区外路径。",
            )
        } else if ctx.access_level == AccessTier::RestrictedLocal {
            deny(
                "read_only_scope_denied",
                "受限只读模式禁止读取工作区外路径。",
            )
        } else {
            prompt(
                "outside_workspace_read",
                Some(format!("read:{}", path.display())),
            )
        }
    }

    fn evaluate_write(
        &self,
        ctx: &ApprovalContext,
        req: &ApprovalRequest,
        path: &Path,
    ) -> ApprovalVerdict {
        if ctx.is_read_only_worker {
            return deny("read_only_tool_denied", "只读任务禁止写入或删除文件。");
        }
        if ctx.access_level == AccessTier::RestrictedLocal {
            return deny("read_only_scope_denied", "受限只读模式禁止写入或删除文件。");
        }
        let raw_str = path.to_string_lossy();
        if raw_str.is_empty() || raw_str.contains(['\r', '\n', '\0']) {
            return deny(
                "protected_tool_target_denied",
                "目标路径为空或包含非法字符。",
            );
        }
        if is_managed_worktree_path(&raw_str) && !is_inside_write_roots(ctx, path) {
            return deny(
                "managed_worktree_write_denied",
                "禁止修改未经授权的托管 Worktree 目录。",
            );
        }
        if crate::restricted_engine_path(path, ctx.full_local_owner())
            || has_forbidden_dir_segment(path, ".git")
        {
            return deny(
                "protected_tool_target_denied",
                "禁止直接写入 .git 或受保护配置目录。",
            );
        }
        if let Some(att_root) = ctx.attachment_root.as_deref()
            && is_path_under_canonical(path, att_root, &ctx.workspace_root)
        {
            return deny(
                "protected_tool_target_denied",
                "受管附件目录为只读，禁止修改。",
            );
        }
        let Some(scope) = resolve_scope(ctx, path, false) else {
            return deny("protected_tool_target_denied", read_denial_message(path));
        };
        if ctx.is_remote {
            return deny("desktop_approval_required", "远程会话需要桌面端审批。");
        }
        let inside = matches!(scope, ResolvedScope::InsideAuthorized);
        if !req.requires_explicit_review
            && (inside || (ctx.full_local_owner() && !ctx.is_worktree_isolated))
            && let Some(reason) = ctx.access_level.write_grant(inside)
        {
            return allow(reason, false);
        }
        if inside {
            let reason = if req.requires_explicit_review {
                "local_approval_required"
            } else {
                "ask_before_local"
            };
            prompt(reason, Some(format!("write:{}", path.display())))
        } else if req.requires_explicit_review
            && !ctx.is_worktree_isolated
            && !ctx.managed_bot_sandbox
            && matches!(
                ctx.access_level,
                AccessTier::AskBeforeLocal | AccessTier::SessionLocal
            )
        {
            prompt("outside_workspace_write", None)
        } else {
            deny("runtime_scope_mismatch", "目标路径超出允许的写入作用域。")
        }
    }

    fn evaluate_command(
        &self,
        ctx: &ApprovalContext,
        req: &ApprovalRequest,
        command: &str,
        cwd: &Path,
        argv: &[String],
    ) -> ApprovalVerdict {
        let effective = if !command.trim().is_empty() {
            Cow::Borrowed(command)
        } else if !argv.is_empty() {
            Cow::Owned(argv.join(" "))
        } else {
            return deny("read_only_shell_denied", "命令为空，未执行任何操作。");
        };
        let cmd = effective.as_ref();
        let protected = command_accesses_protected_with_roots(
            cmd,
            ctx.attachment_root.as_deref(),
            &ctx.verified_read_roots,
        );
        if crate::restricted_engine_command(cmd, ctx.full_local_owner())
            || (protected && (!argv.is_empty() || !workspace_pattern_search(ctx, cwd, cmd)))
        {
            return deny(
                "protected_command_denied",
                "已阻止访问受保护凭据、环境密钥（.env）或 .git 配置/钩子的命令。",
            );
        }
        let readonly_mode =
            ctx.is_read_only_worker || ctx.access_level == AccessTier::RestrictedLocal;
        let inspection = classify_readonly_command_with_roots(cmd, &ctx.verified_read_roots);
        let cwd_ok = matches!(
            resolve_scope(ctx, cwd, readonly_mode || inspection.is_allowed()),
            Some(ResolvedScope::InsideAuthorized)
        );
        if !cwd_ok {
            return deny("runtime_scope_mismatch", "命令工作目录超出授权范围。");
        }
        if readonly_mode {
            return match inspection {
                crate::CommandVerdict::AllowedReadOnly => match ctx.sandbox_backend {
                    SandboxBackend::SeatbeltReadOnly => allow("seatbelt_readonly_command", true),
                    SandboxBackend::FallbackTypedTools => deny(
                        "read_only_sandbox_unavailable",
                        "当前环境缺少 OS 只读沙箱证明，已降级为结构化只读工具。",
                    ),
                    SandboxBackend::None => deny(
                        "read_only_shell_denied",
                        "当前环境无只读沙箱保护，拒绝直接执行只读 Shell 命令。",
                    ),
                },
                crate::CommandVerdict::Denied(code) => {
                    deny("read_only_shell_denied", readonly_denial_message_zh(code))
                }
            };
        }
        if ctx.is_remote {
            return deny(
                "desktop_approval_required",
                "远程会话禁止直接执行 Shell 命令。",
            );
        }
        if req.requires_explicit_review {
            return prompt("local_approval_required", None);
        }
        match ctx.access_level {
            AccessTier::FullLocal => allow("local_access_level_full", false),
            AccessTier::SessionLocal | AccessTier::AskBeforeLocal => {
                prompt("ask_before_local", None)
            }
            AccessTier::RestrictedLocal => {
                deny("read_only_scope_denied", "受限只读模式禁止执行写入命令。")
            }
        }
    }

    fn evaluate_network(&self, ctx: &ApprovalContext, req: &ApprovalRequest) -> ApprovalVerdict {
        if ctx.is_read_only_worker || ctx.access_level == AccessTier::RestrictedLocal {
            return deny("read_only_network_denied", "只读模式下禁止网络访问。");
        }
        if ctx.is_remote {
            return deny(
                "desktop_approval_required",
                "远程会话需要桌面端审批网络访问。",
            );
        }
        if req.requires_explicit_review {
            return prompt("external_network_review", None);
        }
        match ctx.access_level {
            AccessTier::FullLocal => allow("local_access_level_full", false),
            AccessTier::SessionLocal | AccessTier::AskBeforeLocal => {
                prompt("external_network_review", None)
            }
            AccessTier::RestrictedLocal => {
                deny("read_only_network_denied", "只读模式下禁止网络访问。")
            }
        }
    }
}

/// Only a simple positional rg/grep pattern is data. Never reconstruct shell
/// words by joining argv or stripping quotes. Unrecognized syntax retains the
/// original protection, and all operands must pass the ordinary workspace checks.
/// This is not a grant: the caller still evaluates the working directory and tier.
fn workspace_pattern_search(ctx: &ApprovalContext, cwd: &Path, command: &str) -> bool {
    if !cfg!(unix)
        || ctx.is_read_only_worker
        || ctx.is_remote
        || ctx.managed_bot_sandbox
        || ctx.access_level == AccessTier::RestrictedLocal
        || !command.is_ascii()
        || command.bytes().any(|b| b.is_ascii_control() && b != b'\t')
    {
        return false;
    }
    let mut words = command.split_ascii_whitespace();
    if !matches!(words.next(), Some("rg" | "grep")) {
        return false;
    }
    let Some(raw) = words.find(|word| {
        !word
            .strip_prefix('-')
            .is_some_and(|flags| !flags.is_empty() && flags.chars().all(|c| "niFlHw".contains(c)))
    }) else {
        return false;
    };
    let Some(raw) = (if raw == "--" { words.next() } else { Some(raw) }) else {
        return false;
    };
    let quoted = raw
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .or_else(|| raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')));
    let pattern = quoted.unwrap_or(raw);
    // Only simple words, escaped dots and quoted alternatives. No shell
    // expansion, options, pattern files, additional patterns or pipelines.
    if pattern.starts_with('-')
        || pattern.is_empty()
        || !pattern.replace("\\.", ".").bytes().all(|b| {
            b.is_ascii_alphanumeric() || b"._-".contains(&b) || (quoted.is_some() && b == b'|')
        })
        || !command_references_protected_path(pattern)
    {
        return false;
    }
    // Bound filesystem work for this narrow exception. Larger searches keep
    // the ordinary conservative decision, without probing each operand.
    if !(1..=64).contains(&words.clone().take(65).count()) {
        return false;
    }
    let Ok(root) = ctx.workspace_root.canonicalize() else {
        return false;
    };
    let Ok(base) = root.join(cwd).canonicalize() else {
        return false;
    };
    base.starts_with(&root)
        && words.all(|word| {
            let name = word.strip_prefix("./").unwrap_or(word);
            if word.starts_with('-')
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-/".contains(&b))
                || name
                    .trim_end_matches('/')
                    .split('/')
                    .any(|s| s.is_empty() || s.starts_with('.'))
                || command_references_protected_path(word)
            {
                return false;
            }
            let path = base.join(word);
            path.canonicalize().is_ok_and(|canonical| {
                canonical == path
                    && matches!(
                        resolve_scope(ctx, &canonical, true),
                        Some(ResolvedScope::InsideAuthorized)
                    )
            })
        })
}

fn allow(reason: &'static str, requires_sandbox_kernel: bool) -> ApprovalVerdict {
    ApprovalVerdict::Allow {
        reason,
        requires_sandbox_kernel,
    }
}

fn prompt(reason: &'static str, scope_key: Option<String>) -> ApprovalVerdict {
    ApprovalVerdict::PromptUser { reason, scope_key }
}

fn deny(code: &'static str, user_message: &'static str) -> ApprovalVerdict {
    ApprovalVerdict::Deny { code, user_message }
}

fn read_denial_message(path: &Path) -> &'static str {
    match classify_path(path) {
        crate::PathVerdict::Denied(d) => d.message_zh,
        crate::PathVerdict::Allowed => "已阻止访问受保护或越界路径。",
    }
}

pub fn has_forbidden_dir_segment(path: &Path, segment: &str) -> bool {
    path.components().any(|component| match component {
        Component::Normal(name) => name.to_string_lossy().eq_ignore_ascii_case(segment),
        _ => false,
    })
}

enum ResolvedScope {
    InsideAuthorized,
    Outside,
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in local_path(path).components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

fn local_path(path: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    for alias in ["/tmp", "/var"] {
        if let Ok(rest) = path.strip_prefix(alias) {
            return Path::new("/private").join(&alias[1..]).join(rest);
        }
    }
    path.to_owned()
}

fn best_effort_canonical(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon;
    }
    let norm = lexical_normalize(path);
    let mut cursor = norm.as_path();
    let mut tail = Vec::new();
    while !cursor.exists() {
        let Some(name) = cursor.file_name() else {
            return norm;
        };
        tail.push(name.to_os_string());
        let Some(parent) = cursor.parent() else {
            return norm;
        };
        cursor = parent;
    }
    let mut resolved = std::fs::canonicalize(cursor).unwrap_or_else(|_| cursor.to_path_buf());
    for seg in tail.into_iter().rev() {
        resolved.push(seg);
    }
    resolved
}

fn is_path_under_canonical(path: &Path, root: &Path, workspace: &Path) -> bool {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        workspace.join(path)
    };
    let canon_target = best_effort_canonical(&joined);
    let canon_root = best_effort_canonical(root);
    canon_target.starts_with(&canon_root)
}

fn is_inside_write_roots(ctx: &ApprovalContext, path: &Path) -> bool {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        ctx.workspace_root.join(path)
    };
    let canon_target = best_effort_canonical(&joined);
    let roots: Vec<PathBuf> = if ctx.write_roots.is_empty() {
        vec![best_effort_canonical(&ctx.workspace_root)]
    } else {
        ctx.write_roots
            .iter()
            .map(|r| best_effort_canonical(r))
            .collect()
    };
    roots.iter().any(|r| canon_target.starts_with(r))
}

fn resolve_scope(ctx: &ApprovalContext, raw: &Path, for_read: bool) -> Option<ResolvedScope> {
    if raw.to_string_lossy().contains('\\') || raw.to_string_lossy().starts_with("//") {
        return None;
    }
    let canon_ws = best_effort_canonical(&ctx.workspace_root);
    let joined = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        canon_ws.join(raw)
    };
    let has_parent = joined
        .components()
        .any(|c| matches!(c, Component::ParentDir));
    let canon_target = best_effort_canonical(&joined);
    if crate::restricted_engine_path(&canon_target, ctx.full_local_owner())
        || crate::engine_files::protected_engine_state(&crate::path_parts(&canon_target))
    {
        return None;
    }
    let canon_home = ctx.data_home.as_deref().map(best_effort_canonical);

    // Check explicit write roots (or workspace root) first.
    let write_roots: Vec<PathBuf> = if ctx.write_roots.is_empty() {
        vec![canon_ws.clone()]
    } else {
        ctx.write_roots
            .iter()
            .map(|r| best_effort_canonical(r))
            .collect()
    };
    if let Some(root) = write_roots.iter().find(|r| canon_target.starts_with(r)) {
        let rel = canon_target.strip_prefix(root).unwrap_or(&canon_target);
        if !rel.as_os_str().is_empty() && !classify_path(rel).is_allowed() {
            return None;
        }
        if let Some(home) = canon_home.as_deref()
            && canon_target.starts_with(home)
        {
            let managed_wt = root.starts_with(home.join("goal-plans/worktrees"))
                || root == &home.join("global-workspace");
            if !managed_wt {
                return None;
            }
        }
        return Some(ResolvedScope::InsideAuthorized);
    }

    if for_read {
        if let Some(att_root) = ctx.attachment_root.as_deref().map(best_effort_canonical)
            && !has_parent
            && canon_target.starts_with(&att_root)
        {
            let rel = canon_target
                .strip_prefix(&att_root)
                .unwrap_or(&canon_target);
            return (rel.as_os_str().is_empty() || classify_path(rel).is_allowed())
                .then_some(ResolvedScope::InsideAuthorized);
        }
        if crate::verified_read_relative(&ctx.verified_read_roots, &canon_target).is_some() {
            return Some(ResolvedScope::InsideAuthorized);
        }
    }
    // A verified mount never conveys write authority, even in a custom home
    // with no reserved directory name.
    if ctx
        .verified_read_roots
        .iter()
        .any(|root| canon_target.starts_with(root) || joined.starts_with(root))
    {
        return None;
    }

    // Outside all authorized roots.
    if has_parent && (!for_read || !ctx.external_non_protected_reads) {
        return None;
    }
    if let Some(home) = canon_home.as_deref()
        && canon_target.starts_with(home)
    {
        return None;
    }
    if !classify_path(&canon_target).is_allowed() {
        return None;
    }
    Some(ResolvedScope::Outside)
}

/// True when `path` targets a Peer-managed worktree under
/// `.peer-agent/goal-plans/worktrees/`.
pub fn is_managed_worktree_path(path: &str) -> bool {
    let mut components = Path::new(path).components().peekable();
    while let Some(component) = components.next() {
        if component
            .as_os_str()
            .eq_ignore_ascii_case(std::ffi::OsStr::new(".peer-agent"))
            && components
                .next_if(|part| {
                    part.as_os_str()
                        .eq_ignore_ascii_case(std::ffi::OsStr::new("goal-plans"))
                })
                .is_some()
            && components
                .next_if(|part| {
                    part.as_os_str()
                        .eq_ignore_ascii_case(std::ffi::OsStr::new("worktrees"))
                })
                .is_some()
        {
            return true;
        }
    }
    false
}

/// Single mutating shell verb table shared across `tool_security.rs` and
/// `ApprovalKernel`.
pub fn is_mutating_command_verb(verb: &str) -> bool {
    matches!(
        verb,
        "rm" | "rmdir"
            | "unlink"
            | "mv"
            | "shred"
            | "truncate"
            | "chmod"
            | "chown"
            | "chgrp"
            | "touch"
            | "tee"
            | "ln"
            | "mkdir"
            | "dd"
            | "install"
    )
}

pub fn command_mutates_root(command: &str, root: &Path) -> bool {
    let Some(prefix) = root
        .to_str()
        .map(|s| s.trim_end_matches(std::path::is_separator))
        .filter(|s| !s.is_empty())
    else {
        return false;
    };
    if !command.contains(prefix) {
        return false;
    }
    if mutates_operand(command, prefix) {
        return true;
    }
    // Inspect literal shell assignments without expanding or executing the script.
    // A mount used as DIR="/.../checkout" retains its read-only identity in
    // subsequent operands such as "$DIR/file" and "${DIR}/file".
    command.match_indices(prefix).any(|(at, _)| {
        let Some(lhs) = command[..at]
            .trim_end_matches(['\'', '"'])
            .strip_suffix('=')
        else {
            return false;
        };
        let name = lhs
            .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .next()
            .unwrap_or("");
        if name.is_empty() || name.as_bytes()[0].is_ascii_digit() {
            return false;
        }
        mutates_operand(command, &format!("${name}"))
            || mutates_operand(command, &format!("${{{name}}}"))
    })
}

fn mutates_operand(command: &str, prefix: &str) -> bool {
    // An unbraced variable ends at the first non-identifier character.
    let unbraced = prefix.starts_with('$') && !prefix.starts_with("${");
    let references = |text: &str| {
        text.strip_prefix(prefix).is_some_and(|rest| {
            !unbraced || !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        })
    };
    let mut rest = command;
    while let Some(pos) = rest.find('>') {
        let after = rest[pos + 1..].trim_start_matches(['>', '&', ' ', '\t', '\'', '"']);
        if references(after) {
            return true;
        }
        rest = &rest[pos + 1..];
    }
    for segment in command
        .split([';', '\n', '|', '(', ')', '`'])
        .flat_map(|s| s.split("&&"))
    {
        if !segment
            .match_indices(prefix)
            .any(|(i, _)| references(&segment[i..]))
        {
            continue;
        }
        // Preserve quoted paths containing spaces for Git's -C argument.
        // Variable references are deliberately not expanded by the lexer.
        let parsed = crate::split_pipeline_stages(segment);
        let tokens: Vec<&str> = match parsed.as_deref() {
            Ok([args]) => args.iter().map(String::as_str).collect(),
            _ => segment
                .split_whitespace()
                .map(|t| t.trim_matches(['\'', '"']))
                .filter(|t| !t.is_empty())
                .collect(),
        };
        let Some(head_idx) = tokens
            .iter()
            .position(|tok| !tok.contains('=') || tok.starts_with('/') || tok.starts_with('.'))
        else {
            continue;
        };
        let head = Path::new(tokens[head_idx])
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(tokens[head_idx])
            .to_ascii_lowercase();
        let head = head.strip_suffix(".exe").unwrap_or(&head);
        if is_mutating_command_verb(head)
            || tokens.iter().any(|arg| {
                arg.strip_prefix(prefix)
                    .is_some_and(|rest| rest.split(['/', '\\']).any(|part| part == ".."))
            })
        {
            return true;
        }
        if head == "git" {
            let args = tokens[head_idx + 1..]
                .iter()
                .map(|s| (*s).to_owned())
                .collect::<Vec<_>>();
            if !crate::is_readonly_git(&args).is_allowed() {
                return true;
            }
        }
        if matches!(
            head,
            "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish" | "env" | "xargs"
        ) && tokens[head_idx + 1..].iter().any(|tok| {
            let name = Path::new(tok)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(tok)
                .to_ascii_lowercase();
            let name = name.strip_suffix(".exe").unwrap_or(&name);
            is_mutating_command_verb(name)
        }) {
            return true;
        }
        if matches!(head, "sed" | "perl")
            && tokens[head_idx + 1..]
                .iter()
                .any(|arg| *arg == "-i" || arg.starts_with("-i"))
        {
            return true;
        }
        if matches!(head, "cp" | "rsync")
            && tokens
                .iter()
                .rev()
                .find(|arg| !arg.starts_with('-'))
                .is_some_and(|dest| references(dest))
        {
            return true;
        }
        if tokens
            .windows(2)
            .any(|pair| matches!(pair[0], "-o" | "--output" | "-O") && references(pair[1]))
        {
            return true;
        }
    }
    false
}

pub fn mask_workspace_root(command: &str, root: &Path) -> Option<String> {
    let prefix = root.to_str()?.trim_end_matches(std::path::is_separator);
    if prefix.is_empty() || !is_protected_runtime_path(root) {
        return None;
    }
    let boundary = |c: char| c.is_whitespace() || matches!(c, '\'' | '"' | ';' | '&' | '|');
    let mut masked = String::new();
    let mut cursor = 0;
    for (start, _) in command.match_indices(prefix) {
        if command[..start]
            .chars()
            .next_back()
            .is_some_and(|c| !boundary(c) && !matches!(c, '=' | '<' | '>' | '('))
        {
            continue;
        }
        let end = start + prefix.len();
        let suffix = &command[end..];
        if let Some(rest) = suffix.strip_prefix(['/', '\\']) {
            let path = rest.split(boundary).next().unwrap_or_default();
            if rest.starts_with("..") || path.split(['/', '\\']).any(|part| part == "..") {
                continue;
            }
        } else if !suffix.is_empty() && !suffix.starts_with(boundary) {
            continue;
        }
        masked.push_str(&command[cursor..start]);
        masked.push('.');
        cursor = end;
    }
    if cursor == 0 {
        return None;
    }
    masked.push_str(&command[cursor..]);
    Some(masked)
}

/// Single authoritative check for whether a shell command touches protected
/// resources while allowing strictly read-only, non-traversal references to
/// `attachment_root` and host-verified `read_roots`.
pub fn command_accesses_protected_with_roots(
    command: &str,
    attachment_root: Option<&Path>,
    read_roots: &[PathBuf],
) -> bool {
    let mut inspected = Cow::Borrowed(command);
    if let Some(att_root) = attachment_root {
        if command_mutates_root(command, att_root) {
            return true;
        }
        if let Some(masked) = mask_workspace_root(&inspected, att_root) {
            inspected = Cow::Owned(masked);
        }
    }
    for root in read_roots {
        if !root.to_str().is_some_and(|path| command.contains(path)) {
            continue;
        }
        if !crate::current_read_root(root) || command_mutates_root(command, root) {
            return true;
        }
        if let Some(masked) = mask_workspace_root(&inspected, root) {
            inspected = Cow::Owned(masked);
        }
    }
    command_references_protected_path(&inspected)
}
