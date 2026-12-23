//! Translate the host's access policy. A translation never issues a grant.
use peer_protocol::{BotAccessPolicy, LocalAccessLevel};
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RuntimePermissionTranslator {
    ReadOnly,
    #[default]
    Ask,
    AutoWorkspace,
    FullAccess,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeToolAccess {
    Read,
    Write,
    Execute,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimePermissionDecision {
    Deny,
    Ask,
    /// The host must still issue and recheck a grant before returning allow.
    CheckGrant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodexPermissions {
    pub sandbox: &'static str,
    pub approval_policy: &'static str,
    pub approvals_reviewer: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClaudePermissions {
    pub permission_mode: &'static str,
    pub tools: &'static str,
    pub allowed_tools: &'static str,
    pub disallowed_tools: &'static str,
    policy: RuntimePermissionTranslator,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AcpPermissions(RuntimePermissionTranslator);

impl From<LocalAccessLevel> for RuntimePermissionTranslator {
    fn from(value: LocalAccessLevel) -> Self {
        match value {
            LocalAccessLevel::RestrictedLocal => Self::ReadOnly,
            LocalAccessLevel::AskBeforeLocal => Self::Ask,
            LocalAccessLevel::SessionLocal => Self::AutoWorkspace,
            LocalAccessLevel::FullLocal => Self::FullAccess,
        }
    }
}

impl RuntimePermissionTranslator {
    pub fn from_label(label: Option<&str>) -> Self {
        match label {
            Some("readonly" | "restricted_local") => Self::ReadOnly,
            Some("auto_workspace" | "workspace_write" | "session_local") => Self::AutoWorkspace,
            Some("full_access" | "full_local") => Self::FullAccess,
            _ => Self::Ask,
        }
    }

    pub fn from_policy(policy: &BotAccessPolicy) -> Self {
        policy.access_level.into()
    }

    pub fn peer_native(self) -> LocalAccessLevel {
        match self {
            Self::ReadOnly => LocalAccessLevel::RestrictedLocal,
            Self::Ask => LocalAccessLevel::AskBeforeLocal,
            Self::AutoWorkspace => LocalAccessLevel::SessionLocal,
            Self::FullAccess => LocalAccessLevel::FullLocal,
        }
    }

    pub fn codex(self) -> CodexPermissions {
        CodexPermissions {
            sandbox: match self {
                Self::ReadOnly => "read-only",
                Self::Ask | Self::AutoWorkspace | Self::FullAccess => "workspace-write",
            },
            approval_policy: "on-request",
            approvals_reviewer: "user",
        }
    }

    pub(crate) fn claude_shell_denial(
        self,
        observed: &peer_sandbox::claude_shell_gate::ClaudeShellAdmissionInput<'_>,
    ) -> peer_sandbox::claude_shell_gate::DenialReason {
        use peer_sandbox::claude_shell_gate::{
            ClaudeShellAdmission, DenialReason, evaluate_claude_shell_admission,
        };
        if matches!(self, Self::ReadOnly | Self::FullAccess) {
            return DenialReason::PermissionTier;
        }
        match evaluate_claude_shell_admission(observed) {
            ClaudeShellAdmission::Denied(reason) => reason,
            ClaudeShellAdmission::Allowed => DenialReason::LaunchTicketUnverified,
        }
    }

    pub fn claude(self) -> ClaudePermissions {
        ClaudePermissions {
            // A failed or absent hook must not auto-approve a sensitive tool.
            permission_mode: "dontAsk",
            allowed_tools: "",
            tools: match self {
                Self::ReadOnly => "Read,Glob,Grep,LS",
                Self::Ask | Self::AutoWorkspace | Self::FullAccess => {
                    "Read,Glob,Grep,LS,Write,Edit"
                }
            },
            // No verified launch ticket is available for native shell tools.
            disallowed_tools: match self {
                Self::ReadOnly => "Write,Edit,NotebookEdit,Bash,PowerShell",
                Self::Ask | Self::AutoWorkspace | Self::FullAccess => {
                    "NotebookEdit,Bash,PowerShell"
                }
            },
            policy: self,
        }
    }

    pub fn generic_acp(self) -> AcpPermissions {
        AcpPermissions(self)
    }

    fn decide(
        self,
        access: RuntimeToolAccess,
        in_workspace: bool,
        protected: bool,
    ) -> RuntimePermissionDecision {
        use RuntimePermissionDecision::*;
        use RuntimeToolAccess::*;
        if protected {
            return Deny;
        }
        match (self, access, in_workspace) {
            (Self::ReadOnly, Read, true) => CheckGrant,
            (Self::ReadOnly, _, _) => Deny,
            (Self::FullAccess, _, _) => CheckGrant,
            (_, Read, true) => CheckGrant,
            (Self::AutoWorkspace, Write, true) => CheckGrant,
            _ => Ask,
        }
    }
}

impl ClaudePermissions {
    pub fn decide(
        self,
        access: RuntimeToolAccess,
        in_workspace: bool,
        protected: bool,
    ) -> RuntimePermissionDecision {
        self.policy.decide(access, in_workspace, protected)
    }

    pub fn is_read_only(self) -> bool {
        self.policy == RuntimePermissionTranslator::ReadOnly
    }

    /// ADR 156 §5 forbids direct shell approval, including Full.
    pub fn allows_bash_command(self, command: &str) -> bool {
        self.allows_bash_command_with_attachments(command, None)
    }

    pub(crate) fn allows_bash_command_with_attachments(
        self,
        command: &str,
        attachment_root: Option<&Path>,
    ) -> bool {
        let _ = (command, attachment_root);
        false
    }

    /// Bash under `Ask` / `AutoWorkspace` is admitted to the live Core approval
    /// card (`PreToolUse -> ClaudeApprovalBridge -> ExternalPermissionPort`)
    /// only after passing the same non-negotiable secret and protected-path red
    /// line. `ReadOnly` never admits Bash.
    pub fn admits_bash_for_approval(self, command: &str) -> bool {
        self.admits_bash_for_approval_with_attachments(command, None)
    }

    pub(crate) fn admits_bash_for_approval_with_attachments(
        self,
        command: &str,
        attachment_root: Option<&Path>,
    ) -> bool {
        matches!(
            self.policy,
            RuntimePermissionTranslator::Ask | RuntimePermissionTranslator::AutoWorkspace
        ) && !command.trim().is_empty()
            && !crate::providers::tool_security::command_accesses_protected_with_attachments(
                command,
                attachment_root,
            )
    }
}

impl AcpPermissions {
    pub fn translator(self) -> RuntimePermissionTranslator {
        self.0
    }

    pub fn decide(
        self,
        access: RuntimeToolAccess,
        in_workspace: bool,
        protected: bool,
    ) -> RuntimePermissionDecision {
        self.0.decide(access, in_workspace, protected)
    }
}

/// Reject aliases before approval. An absent file is supported when its
/// existing parent has the same canonical spelling.
pub fn runtime_file_target(workspace: &Path, raw: &Path) -> Option<PathBuf> {
    if raw.components().any(|c| matches!(c, Component::ParentDir))
        || raw.to_str()?.contains(['\r', '\n'])
    {
        return None;
    }
    let target = workspace.join(raw);
    #[cfg(windows)]
    if target
        .components()
        .any(|c| matches!(c, Component::Normal(name) if { let name = name.to_string_lossy(); name.contains(':') || name.ends_with(['.', ' ']) }))
    {
        return None;
    }
    let parent = target.parent()?;
    let canonical_parent = parent.canonicalize().ok()?;
    if !same_spelling(&canonical_parent, parent) {
        return None;
    }
    let canonical_target = canonical_parent.join(target.file_name()?);
    match target.symlink_metadata() {
        Ok(meta) if meta.is_file() && target.canonicalize().ok()? == canonical_target => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if meta.nlink() != 1 {
                    return None;
                }
            }
            #[cfg(windows)]
            if !is_single_link(&canonical_target) {
                return None;
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        _ => return None,
    }
    Some(canonical_target)
}

#[cfg(unix)]
fn same_spelling(canonical: &Path, input: &Path) -> bool {
    canonical == input
}

#[cfg(windows)]
fn same_spelling(canonical: &Path, input: &Path) -> bool {
    fn drive_path(path: &Path) -> Option<&str> {
        let text = path.to_str()?;
        let text = text.strip_prefix(r"\\?\").unwrap_or(text);
        // Only local Windows drives are admitted.
        (text.as_bytes().get(1) == Some(&b':')).then_some(text)
    }
    drive_path(canonical)
        .zip(drive_path(input))
        .is_some_and(|(canonical, input)| canonical.eq_ignore_ascii_case(&input.replace('/', "\\")))
}

#[cfg(windows)]
fn is_single_link(path: &Path) -> bool {
    use winsafe::{HFILE, co};
    let Some(path) = path.to_str() else {
        return false;
    };
    HFILE::CreateFile(
        path,
        co::GENERIC::default(),
        Some(co::FILE_SHARE::READ | co::FILE_SHARE::WRITE | co::FILE_SHARE::DELETE),
        None,
        co::DISPOSITION::OPEN_EXISTING,
        co::FILE_ATTRIBUTE::NORMAL,
        Some(co::FILE_FLAG::OPEN_REPARSE_POINT),
        None,
        None,
    )
    .and_then(|(file, _)| file.GetFileInformationByHandle())
    .is_ok_and(|info| {
        info.nNumberOfLinks == 1 && !info.dwFileAttributes.has(co::FILE_ATTRIBUTE::REPARSE_POINT)
    })
}

pub(super) fn is_env_template_name(lower_name: &str) -> bool {
    matches!(lower_name, ".env.example" | ".env.sample" | ".env.template")
}

fn is_source_dir_context(parts: &[String], index: usize) -> bool {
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

pub(crate) fn protected_runtime_path(path: &Path) -> bool {
    let lower = path.to_string_lossy().to_lowercase();
    if [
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
    ]
    .iter()
    .any(|root| Path::new(&lower).starts_with(root))
    {
        return true;
    }
    if path
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase()
        .ends_with(".config/gh/hosts.yml")
    {
        return true;
    }
    let parts: Vec<String> = path
        .components()
        .filter_map(|component| match component {
            Component::Normal(name) => Some(name.to_string_lossy().to_lowercase()),
            _ => None,
        })
        .collect();
    parts.iter().enumerate().any(|(idx, name)| {
        if is_env_template_name(name) {
            return false;
        }
        if matches!(name.as_str(), "credentials" | "vault" | "protect") {
            return !is_source_dir_context(&parts, idx);
        }
        matches!(
            name.as_str(),
            ".git"
                | ".azure"
                | ".password-store"
                | ".secrets"
                | "secrets"
                | "keychains"
                | "keyrings"
                | "credential manager"
                | "firefox"
                | "chromium"
                | "google chrome"
                | "chrome"
                | "microsoft edge"
                | "brave-browser"
                | "safari"
                | ".claude"
                | ".peer-agent"
                | ".ssh"
                | "credentials.json"
                | "credentials.vault.json"
                | ".git-credentials"
                | ".netrc"
                | ".aws"
                | ".gnupg"
                | ".npmrc"
                | ".pypirc"
                | ".docker"
                | ".kube"
                | "webhook-sources.json"
                | "id_rsa"
        ) || name.starts_with(".env")
            || [
                "id_rsa",
                "id_ed25519",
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
            || name.contains(".keychain")
    })
}

pub(crate) fn command_accesses_protected_resource(command: &str) -> bool {
    if crate::manifest::contains_high_confidence_secret(command) {
        return true;
    }
    let lower = command.to_ascii_lowercase();
    // Adjacent shell fragments may form one protected path after quote removal.
    let joined = lower.replace(['\'', '"', '\\'], "");
    if joined != lower && command_accesses_protected_resource(&joined) {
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
                || segment.starts_with(".env") && !is_env_template_name(segment)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_access_levels_for_four_engines() {
        use RuntimePermissionDecision::{Ask as AskDecision, CheckGrant, Deny};
        use RuntimePermissionTranslator::*;
        use RuntimeToolAccess::*;
        for (level, native, sandbox, approval_policy, tools, disallowed, write_in_ws) in [
            (
                ReadOnly,
                LocalAccessLevel::RestrictedLocal,
                "read-only",
                "on-request",
                "Read,Glob,Grep,LS",
                "Write,Edit,NotebookEdit,Bash,PowerShell",
                Deny,
            ),
            (
                Ask,
                LocalAccessLevel::AskBeforeLocal,
                "workspace-write",
                "on-request",
                "Read,Glob,Grep,LS,Write,Edit",
                "NotebookEdit,Bash,PowerShell",
                AskDecision,
            ),
            (
                AutoWorkspace,
                LocalAccessLevel::SessionLocal,
                "workspace-write",
                "on-request",
                "Read,Glob,Grep,LS,Write,Edit",
                "NotebookEdit,Bash,PowerShell",
                CheckGrant,
            ),
            (
                FullAccess,
                LocalAccessLevel::FullLocal,
                "workspace-write",
                "on-request",
                "Read,Glob,Grep,LS,Write,Edit",
                "NotebookEdit,Bash,PowerShell",
                CheckGrant,
            ),
        ] {
            assert_eq!(level.peer_native(), native);
            assert_eq!(RuntimePermissionTranslator::from(native), level);
            assert_eq!(
                level.codex(),
                CodexPermissions {
                    sandbox,
                    approval_policy,
                    approvals_reviewer: "user",
                }
            );
            let claude = level.claude();
            assert_eq!(claude.permission_mode, "dontAsk");
            assert_eq!(claude.tools, tools);
            assert_eq!(claude.disallowed_tools, disallowed);
            for read_tool in ["Read", "Glob", "Grep", "LS"] {
                assert!(
                    claude.tools.split(',').any(|t| t == read_tool),
                    "{level:?} must include {read_tool}"
                );
            }
            assert_eq!(claude.decide(Write, true, false), write_in_ws);
            let acp = level.generic_acp();
            assert_eq!(acp.decide(Write, true, false), write_in_ws);
            for (access, inside, protected) in [
                (Read, true, false),
                (Read, false, false),
                (Write, false, false),
                (Execute, true, false),
                (Execute, false, false),
                (Read, true, true),
                (Write, true, true),
                (Execute, true, true),
            ] {
                assert_eq!(
                    claude.decide(access, inside, protected),
                    acp.decide(access, inside, protected),
                    "{level:?} ({access:?}, inside={inside}, protected={protected})"
                );
            }
            // Protected resources are denied across every tier, including FullAccess.
            assert_eq!(claude.decide(Read, true, true), Deny);
            assert_eq!(claude.decide(Write, true, true), Deny);
            assert_eq!(claude.decide(Execute, true, true), Deny);
            if level == FullAccess {
                assert_eq!(claude.decide(Execute, true, false), CheckGrant);
                assert_eq!(claude.decide(Write, false, false), CheckGrant);
                assert!(!claude.allows_bash_command("git status --short"));
                for blocked in [
                    "cat .env",
                    "cat ~/.ssh/id_rsa",
                    "cat ~/.aws/credentials",
                    "cat ~/.netrc",
                    "cat ~/.peer-agent/credentials.json",
                    "echo sk-1234567890abcdefghijklmnop",
                ] {
                    assert!(
                        !claude.allows_bash_command(blocked),
                        "FullAccess must still refuse protected command: {blocked}"
                    );
                }
            } else {
                assert_ne!(acp.decide(Write, false, false), CheckGrant);
                assert_ne!(acp.decide(Execute, true, false), CheckGrant);
                assert!(!claude.allows_bash_command("git status --short"));
                if matches!(level, Ask | AutoWorkspace) {
                    assert!(claude.admits_bash_for_approval("git status --short"));
                    for blocked in [
                        "cat .env",
                        "cat ~/.ssh/id_rsa",
                        "cat ~/.aws/credentials",
                        "cat ~/.netrc",
                        "cat ~/.peer-agent/credentials.json",
                        "echo sk-1234567890abcdefghijklmnop",
                    ] {
                        assert!(
                            !claude.admits_bash_for_approval(blocked),
                            "{level:?} must still hard-refuse protected command: {blocked}"
                        );
                    }
                } else {
                    assert!(!claude.admits_bash_for_approval("git status --short"));
                }
            }
            if level == ReadOnly {
                assert_eq!(claude.decide(Read, false, false), Deny);
                assert_eq!(claude.decide(Write, true, false), Deny);
                assert_eq!(claude.decide(Execute, true, false), Deny);
            }
        }
        assert_eq!(
            RuntimePermissionTranslator::from_label(Some("full_access ")),
            Ask
        );
        assert_eq!(RuntimePermissionTranslator::from_label(None), Ask);
        assert!(protected_runtime_path(Path::new(".env")));
        assert!(protected_runtime_path(Path::new(".env.local")));
        assert!(protected_runtime_path(Path::new(".ssh/id_rsa")));
        assert!(protected_runtime_path(Path::new(".aws/credentials")));
        assert!(protected_runtime_path(Path::new(".peer-agent/state.json")));
        assert!(protected_runtime_path(Path::new("credentials.json")));
        assert!(!protected_runtime_path(Path::new(".env.example")));
    }

    #[test]
    fn ordinary_read_targets_are_allowed_but_key_arguments_are_protected() {
        for path in crate::manifest::ORDINARY_PATHS {
            assert!(!protected_runtime_path(Path::new(path)));
            assert!(!command_accesses_protected_resource(&format!("cat {path}")));
        }
        for secret in crate::manifest::CREDENTIAL_VALUES {
            assert!(command_accesses_protected_resource(&format!(
                "echo {secret}"
            )));
        }
    }

    #[test]
    fn refuses_traversal_and_links() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let workspace = root.join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        assert_eq!(
            runtime_file_target(&workspace, Path::new("new")),
            Some(workspace.join("new"))
        );
        assert_eq!(runtime_file_target(&workspace, Path::new("../other")), None);
        assert!(
            !runtime_file_target(&workspace, &root.join("other"))
                .unwrap()
                .starts_with(&workspace)
        );
        let outside = root.join("outside");
        std::fs::write(&outside, "").unwrap();
        std::fs::hard_link(&outside, workspace.join("hardlink")).unwrap();
        assert_eq!(runtime_file_target(&workspace, Path::new("hardlink")), None);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, workspace.join("symlink")).unwrap();
            assert_eq!(runtime_file_target(&workspace, Path::new("symlink")), None);
        }
    }

    #[test]
    fn claude_bash_attachment_read_only_guard_allows_inspect_and_blocks_mutations() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let home = root.join(".peer-agent");
        let att_dir = home
            .join("project-runtime/ws-claude/attachment-files")
            .join("a".repeat(64));
        std::fs::create_dir_all(&att_dir).unwrap();
        let video = att_dir.join("wzths.mp4");
        std::fs::write(&video, b"mp4").unwrap();
        let att_root =
            crate::providers::canonical_attachment_files_root(&home, "ws-claude").unwrap();

        let full = RuntimePermissionTranslator::FullAccess.claude();
        let ask = RuntimePermissionTranslator::Ask.claude();
        let auto = RuntimePermissionTranslator::AutoWorkspace.claude();
        let read_only = RuntimePermissionTranslator::ReadOnly.claude();

        let probe = format!("ffprobe '{}'", video.display());
        assert!(!full.allows_bash_command_with_attachments(&probe, Some(&att_root)));
        assert!(!full.allows_bash_command_with_attachments(&probe, None));
        assert!(!ask.allows_bash_command_with_attachments(&probe, Some(&att_root)));
        assert!(ask.admits_bash_for_approval_with_attachments(&probe, Some(&att_root)));
        assert!(auto.admits_bash_for_approval_with_attachments(&probe, Some(&att_root)));
        assert!(!ask.admits_bash_for_approval_with_attachments(&probe, None));
        assert!(!read_only.allows_bash_command_with_attachments(&probe, Some(&att_root)));
        assert!(!read_only.admits_bash_for_approval_with_attachments(&probe, Some(&att_root)));

        for bad in [
            format!("rm '{}'", video.display()),
            format!("echo bad > '{}'", video.display()),
            format!("echo $(rm '{}')", video.display()),
            format!(
                "cat '{}/../../../credentials.vault.json'",
                att_root.display()
            ),
        ] {
            assert!(
                !full.allows_bash_command_with_attachments(&bad, Some(&att_root)),
                "claude bash must reject mutating/traversal attachment command: {bad}"
            );
            assert!(
                !ask.admits_bash_for_approval_with_attachments(&bad, Some(&att_root)),
                "claude ask bash must reject mutating/traversal attachment command: {bad}"
            );
        }
    }

    #[test]
    fn r41_source_dirs_allowed_while_sensitive_stores_stay_blocked() {
        assert!(!protected_runtime_path(Path::new(
            "/repo/crates/peer-runtime/src/credentials/mod.rs"
        )));
        assert!(!protected_runtime_path(Path::new(
            "/repo/crates/peer-core-rpc/src/vault/mod.rs"
        )));
        assert!(!protected_runtime_path(Path::new(
            "/repo/apps/web/src/protect/guard.ts"
        )));
        assert!(!protected_runtime_path(Path::new("/repo/.env.example")));

        assert!(protected_runtime_path(Path::new(
            "/Users/alice/.peer-agent/credentials.vault.json"
        )));
        assert!(protected_runtime_path(Path::new(
            "/Users/alice/.peer-agent/credentials/store"
        )));
        assert!(protected_runtime_path(Path::new(
            "/Users/alice/.ssh/id_rsa"
        )));
        assert!(protected_runtime_path(Path::new("/repo/.env")));
        assert!(protected_runtime_path(Path::new(
            "/repo/src/credentials.json"
        )));
        assert!(protected_runtime_path(Path::new(
            "/repo/src/credentials.vault.json"
        )));
        assert!(protected_runtime_path(Path::new(
            "/Users/alice/Library/Keychains/login.keychain-db"
        )));
        assert!(protected_runtime_path(Path::new(
            "/Users/alice/Library/Application Support/Google/Chrome/Default/Cookies"
        )));
        assert!(protected_runtime_path(Path::new(
            "/Users/alice/vault/secret.txt"
        )));
    }
}
