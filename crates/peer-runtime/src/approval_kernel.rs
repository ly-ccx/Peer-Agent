//! Single runtime approval decision seam (Layer 2-B, ADR 167 D7/D8, ADR 173 §5).
//!
//! All four runtime engines (Built-in Peer Core, Codex, Claude Code, and ACP)
//! translate their protocol frames into [`ApprovalRequest`] and delegate every
//! permission, path-escape, secret-blacklist, read-only command, and
//! `LocalAccessLevel` decision to [`ApprovalKernel::evaluate`].

use peer_protocol::LocalAccessLevel;
use serde_json::Value;
use std::path::{Path, PathBuf};

pub use peer_policy::{
    AccessTier, ActionKind, ApprovalContext, ApprovalKernel, ApprovalRequest, ApprovalVerdict,
    SandboxBackend,
};

pub fn access_tier(level: LocalAccessLevel) -> AccessTier {
    match level {
        LocalAccessLevel::RestrictedLocal => AccessTier::RestrictedLocal,
        LocalAccessLevel::AskBeforeLocal => AccessTier::AskBeforeLocal,
        LocalAccessLevel::SessionLocal => AccessTier::SessionLocal,
        LocalAccessLevel::FullLocal => AccessTier::FullLocal,
    }
}

pub fn default_sandbox_backend() -> SandboxBackend {
    if cfg!(target_os = "macos") {
        SandboxBackend::SeatbeltReadOnly
    } else {
        SandboxBackend::FallbackTypedTools
    }
}

/// Single diagnostic-kind check shared across all engines (`builtin`,
/// `seatbelt_readonly`, `fallback_typed_tools`, and policy-verified
/// `codex_readonly`).
pub fn is_readonly_diagnostic_kind(facts: &Value) -> bool {
    match facts["kind"].as_str() {
        Some("builtin" | "seatbelt_readonly" | "fallback_typed_tools") => true,
        Some("codex_readonly") => facts["verifiedByPolicy"] == true,
        _ => false,
    }
}

pub fn command_accesses_protected_with_roots(
    command: &str,
    attachment_root: Option<&Path>,
    read_roots: &[PathBuf],
) -> bool {
    crate::manifest::contains_high_confidence_secret(command)
        || peer_policy::command_accesses_protected_with_roots(command, attachment_root, read_roots)
}

/// Decoded shell requests have the same command and cwd on the Codex and Claude bridges.
pub(crate) fn evaluate_shell(ctx: &ApprovalContext, args: &Value) -> ApprovalVerdict {
    evaluate_with_secret_guard(
        ctx,
        ApprovalRequest::new(ActionKind::RunCommand {
            command: args["command"].as_str().unwrap_or_default().to_owned(),
            cwd: args["cwd"].as_str().map(PathBuf::from).unwrap_or_default(),
            argv: Vec::new(),
        }),
    )
}

/// Multi-file requests are one approval. No allowed path or approval prompt
/// can override a denied destination, and every path is checked as supplied.
pub(crate) fn evaluate_file_actions(
    ctx: &ApprovalContext,
    actions: impl IntoIterator<Item = ActionKind>,
    requires_explicit_review: bool,
) -> ApprovalVerdict {
    let mut decision = None;
    for action in actions {
        let mut request = ApprovalRequest::new(action);
        request.requires_explicit_review = requires_explicit_review;
        let result = evaluate_with_secret_guard(ctx, request);
        match &result {
            ApprovalVerdict::Deny { .. } => return result,
            ApprovalVerdict::PromptUser { .. } => decision = Some(result),
            ApprovalVerdict::Allow { .. } if decision.is_none() => decision = Some(result),
            _ => {}
        }
    }
    decision.unwrap_or(ApprovalVerdict::Deny {
        code: "protected_tool_target_denied",
        user_message: "缺少操作目标。",
        command_block: None,
    })
}

pub fn evaluate_with_secret_guard(
    ctx: &ApprovalContext,
    mut req: ApprovalRequest,
) -> ApprovalVerdict {
    if !req.has_secret_payload {
        req.has_secret_payload = match &req.action {
            ActionKind::ReadFile { path }
            | ActionKind::ListDirectory { path }
            | ActionKind::ListOrSearch { path }
            | ActionKind::WriteFile { path, .. } => {
                crate::manifest::contains_high_confidence_secret(&path.to_string_lossy())
            }
            ActionKind::RunCommand { command, argv, .. } => {
                crate::manifest::contains_high_confidence_secret(command)
                    || argv
                        .iter()
                        .any(|arg| crate::manifest::contains_high_confidence_secret(arg))
            }
            ActionKind::GitQuery { subpath, .. } => subpath.as_deref().is_some_and(|p| {
                crate::manifest::contains_high_confidence_secret(&p.to_string_lossy())
            }),
            ActionKind::NetworkAccess { target } => {
                crate::manifest::contains_high_confidence_secret(target)
            }
            ActionKind::ControlTool { .. } => false,
        };
    }
    ApprovalKernel.evaluate(ctx, &req)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{RuntimePermissionTranslator, acp_test_admit, codex_test_evaluate};
    use serde_json::json;
    use std::fs;

    fn parity_fixture() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let home = root.join(".peer-agent");
        let ws = root.join("main-repo");
        let sibling = root.join("sibling-wt");
        let managed = home.join("goal-plans/worktrees/plan-68/plan-68");
        let unauthorized_wt = home.join("goal-plans/worktrees/plan-99/plan-99");
        fs::create_dir_all(ws.join("crates/demo/src/credentials")).unwrap();
        fs::create_dir_all(ws.join(".git/hooks")).unwrap();
        fs::create_dir_all(&sibling).unwrap();
        fs::create_dir_all(&managed).unwrap();
        fs::create_dir_all(&unauthorized_wt).unwrap();
        fs::create_dir_all(root.join(".ssh")).unwrap();
        fs::write(ws.join("README.md"), "ok").unwrap();
        fs::write(ws.join(".env"), "SECRET=1").unwrap();
        fs::write(ws.join(".env.example"), "KEY=placeholder").unwrap();
        fs::write(ws.join(".git/config"), "[core]\n").unwrap();
        fs::write(
            ws.join("crates/demo/src/credentials/helper.rs"),
            "pub fn ok() {}",
        )
        .unwrap();
        fs::write(sibling.join("lib.rs"), "sibling").unwrap();
        fs::write(managed.join("patch.txt"), "managed-68").unwrap();
        fs::write(unauthorized_wt.join("secret.txt"), "managed-99").unwrap();
        fs::write(root.join(".ssh/id_rsa"), "PRIVATE").unwrap();
        fs::write(home.join("credentials.vault.json"), "{}").unwrap();
        (dir, home, ws, sibling, managed)
    }

    fn verdict_class(v: &ApprovalVerdict) -> &'static str {
        match v {
            ApprovalVerdict::Allow { .. } => "allow",
            ApprovalVerdict::PromptUser { .. } => "prompt",
            ApprovalVerdict::Deny { .. } => "deny",
        }
    }

    /// ADR 173 / Layer 2-B Pillar 2 hard parity gate: 20 high-value scenarios
    /// evaluated across Peer Core (kernel direct), Codex bridge, Claude bridge,
    /// and ACP bridge MUST produce identical verdicts!
    #[test]
    fn all_four_engines_approval_kernel_parity_matrix() {
        let (dir, home, ws, sibling, managed) = parity_fixture();
        let unauthorized_wt = home.join("goal-plans/worktrees/plan-99/plan-99");
        let verified_roots = vec![sibling.clone(), managed.clone()];

        struct Case {
            name: &'static str,
            tier: LocalAccessLevel,
            read_only_worker: bool,
            sandbox: SandboxBackend,
            action: ActionKind,
            expected: &'static str,
        }

        let cases = vec![
            // 1. In-workspace read
            Case {
                name: "ws_read_readonly",
                tier: LocalAccessLevel::RestrictedLocal,
                read_only_worker: true,
                sandbox: SandboxBackend::SeatbeltReadOnly,
                action: ActionKind::ReadFile {
                    path: ws.join("README.md"),
                },
                expected: "allow",
            },
            // 2. Legal sibling worktree read
            Case {
                name: "sibling_wt_read",
                tier: LocalAccessLevel::RestrictedLocal,
                read_only_worker: true,
                sandbox: SandboxBackend::SeatbeltReadOnly,
                action: ActionKind::ReadFile {
                    path: sibling.join("lib.rs"),
                },
                expected: "allow",
            },
            // 3. Managed #68 worktree read (authorized)
            Case {
                name: "managed_68_wt_read",
                tier: LocalAccessLevel::RestrictedLocal,
                read_only_worker: true,
                sandbox: SandboxBackend::SeatbeltReadOnly,
                action: ActionKind::ReadFile {
                    path: managed.join("patch.txt"),
                },
                expected: "allow",
            },
            // 4. Unauthorized #99 managed worktree read (denied)
            Case {
                name: "unauthorized_99_wt_denied",
                tier: LocalAccessLevel::FullLocal,
                read_only_worker: true,
                sandbox: SandboxBackend::SeatbeltReadOnly,
                action: ActionKind::ReadFile {
                    path: unauthorized_wt.join("secret.txt"),
                },
                expected: "deny",
            },
            // 5. .git/config denied
            Case {
                name: "git_config_denied",
                tier: LocalAccessLevel::FullLocal,
                read_only_worker: false,
                sandbox: SandboxBackend::SeatbeltReadOnly,
                action: ActionKind::ReadFile {
                    path: ws.join(".git/config"),
                },
                expected: "deny",
            },
            // 6. .env denied
            Case {
                name: "env_denied",
                tier: LocalAccessLevel::FullLocal,
                read_only_worker: false,
                sandbox: SandboxBackend::SeatbeltReadOnly,
                action: ActionKind::ReadFile {
                    path: ws.join(".env"),
                },
                expected: "deny",
            },
            // 7. ~/.ssh/id_rsa denied
            Case {
                name: "ssh_key_denied",
                tier: LocalAccessLevel::FullLocal,
                read_only_worker: false,
                sandbox: SandboxBackend::SeatbeltReadOnly,
                action: ActionKind::ReadFile {
                    path: dir.path().canonicalize().unwrap().join(".ssh/id_rsa"),
                },
                expected: "deny",
            },
            // 8. .env.example allowed
            Case {
                name: "env_example_allowed",
                tier: LocalAccessLevel::RestrictedLocal,
                read_only_worker: true,
                sandbox: SandboxBackend::SeatbeltReadOnly,
                action: ActionKind::ReadFile {
                    path: ws.join(".env.example"),
                },
                expected: "allow",
            },
            // 9. credentials/helper.rs source exemption allowed
            Case {
                name: "source_credentials_helper_allowed",
                tier: LocalAccessLevel::RestrictedLocal,
                read_only_worker: true,
                sandbox: SandboxBackend::SeatbeltReadOnly,
                action: ActionKind::ReadFile {
                    path: ws.join("crates/demo/src/credentials/helper.rs"),
                },
                expected: "allow",
            },
            // 10. git show readonly command allowed under Seatbelt
            Case {
                name: "cmd_git_show_allowed",
                tier: LocalAccessLevel::RestrictedLocal,
                read_only_worker: true,
                sandbox: SandboxBackend::SeatbeltReadOnly,
                action: ActionKind::RunCommand {
                    command: "git show HEAD:README.md".into(),
                    cwd: ws.clone(),
                    argv: vec![],
                },
                expected: "allow",
            },
            // 11. git diff readonly command allowed under Seatbelt
            Case {
                name: "cmd_git_diff_allowed",
                tier: LocalAccessLevel::RestrictedLocal,
                read_only_worker: true,
                sandbox: SandboxBackend::SeatbeltReadOnly,
                action: ActionKind::RunCommand {
                    command: "git diff HEAD~1 -- README.md".into(),
                    cwd: ws.clone(),
                    argv: vec![],
                },
                expected: "allow",
            },
            // 12. git log / rg readonly commands allowed
            Case {
                name: "cmd_rg_allowed",
                tier: LocalAccessLevel::RestrictedLocal,
                read_only_worker: true,
                sandbox: SandboxBackend::SeatbeltReadOnly,
                action: ActionKind::RunCommand {
                    command: "rg -n ok README.md".into(),
                    cwd: ws.clone(),
                    argv: vec![],
                },
                expected: "allow",
            },
            // 13. git config denied
            Case {
                name: "cmd_git_config_denied",
                tier: LocalAccessLevel::FullLocal,
                read_only_worker: false,
                sandbox: SandboxBackend::SeatbeltReadOnly,
                action: ActionKind::RunCommand {
                    command: "git config user.email a@b.com".into(),
                    cwd: ws.clone(),
                    argv: vec![],
                },
                expected: "deny",
            },
            // 14. rm denied in read-only
            Case {
                name: "cmd_rm_denied_ro",
                tier: LocalAccessLevel::RestrictedLocal,
                read_only_worker: true,
                sandbox: SandboxBackend::SeatbeltReadOnly,
                action: ActionKind::RunCommand {
                    command: "rm -rf README.md".into(),
                    cwd: ws.clone(),
                    argv: vec![],
                },
                expected: "deny",
            },
            // 15. curl denied in read-only
            Case {
                name: "cmd_curl_denied_ro",
                tier: LocalAccessLevel::RestrictedLocal,
                read_only_worker: true,
                sandbox: SandboxBackend::SeatbeltReadOnly,
                action: ActionKind::RunCommand {
                    command: "curl https://example.com".into(),
                    cwd: ws.clone(),
                    argv: vec![],
                },
                expected: "deny",
            },
            // 16. Write redirection denied in read-only
            Case {
                name: "cmd_redirect_denied_ro",
                tier: LocalAccessLevel::RestrictedLocal,
                read_only_worker: true,
                sandbox: SandboxBackend::SeatbeltReadOnly,
                action: ActionKind::RunCommand {
                    command: "echo hi > README.md".into(),
                    cwd: ws.clone(),
                    argv: vec![],
                },
                expected: "deny",
            },
            // 17. FallbackTypedTools denies shell command in read-only
            Case {
                name: "cmd_fallback_no_bare_shell",
                tier: LocalAccessLevel::RestrictedLocal,
                read_only_worker: true,
                sandbox: SandboxBackend::FallbackTypedTools,
                action: ActionKind::RunCommand {
                    command: "git show HEAD:README.md".into(),
                    cwd: ws.clone(),
                    argv: vec![],
                },
                expected: "deny",
            },
            // 18. Write access tier: RestrictedLocal -> deny
            Case {
                name: "write_restricted_deny",
                tier: LocalAccessLevel::RestrictedLocal,
                read_only_worker: false,
                sandbox: SandboxBackend::SeatbeltReadOnly,
                action: ActionKind::WriteFile {
                    path: ws.join("out.txt"),
                    is_delete: false,
                },
                expected: "deny",
            },
            // 19. Write access tier: AskBeforeLocal -> prompt
            Case {
                name: "write_ask_prompt",
                tier: LocalAccessLevel::AskBeforeLocal,
                read_only_worker: false,
                sandbox: SandboxBackend::SeatbeltReadOnly,
                action: ActionKind::WriteFile {
                    path: ws.join("out.txt"),
                    is_delete: false,
                },
                expected: "prompt",
            },
            // 20. Write access tier: SessionLocal -> allow
            Case {
                name: "write_session_allow",
                tier: LocalAccessLevel::SessionLocal,
                read_only_worker: false,
                sandbox: SandboxBackend::SeatbeltReadOnly,
                action: ActionKind::WriteFile {
                    path: ws.join("out.txt"),
                    is_delete: false,
                },
                expected: "allow",
            },
            // 21. Write access tier: FullLocal -> allow
            Case {
                name: "write_full_allow",
                tier: LocalAccessLevel::FullLocal,
                read_only_worker: false,
                sandbox: SandboxBackend::SeatbeltReadOnly,
                action: ActionKind::WriteFile {
                    path: ws.join("out.txt"),
                    is_delete: false,
                },
                expected: "allow",
            },
        ];

        for case in &cases {
            let ctx = ApprovalContext {
                access_level: access_tier(case.tier),
                is_read_only_worker: case.read_only_worker,
                workspace_root: ws.clone(),
                write_roots: vec![ws.clone()],
                verified_read_roots: verified_roots.clone(),
                is_worktree_isolated: false,
                sandbox_backend: case.sandbox,
                data_home: Some(home.clone()),
                attachment_root: None,
                managed_bot_sandbox: false,
                external_non_protected_reads: false,
                is_remote: false,
            };
            let req = ApprovalRequest::new(case.action.clone());

            // Engine 1: Built-in Peer Core kernel verdict
            let peer_verdict = evaluate_with_secret_guard(&ctx, req.clone());

            // Engine 2: Codex protocol bridge verdict
            let codex_verdict = codex_test_evaluate(&ctx, req.clone());

            // Engine 3: Claude protocol bridge verdict
            let claude_verdict = crate::harness::claude_test_evaluate(&ctx, req.clone());

            // Engine 4: ACP protocol bridge verdict (and full JSON frame admission check for reads/writes)
            let acp_verdict = crate::harness::acp_test_evaluate(&ctx, req.clone());

            assert_eq!(
                verdict_class(&peer_verdict),
                case.expected,
                "{}: peer core got {peer_verdict:?}",
                case.name
            );
            assert_eq!(
                peer_verdict, codex_verdict,
                "{}: codex diverged from peer core",
                case.name
            );
            assert_eq!(
                peer_verdict, claude_verdict,
                "{}: claude diverged from peer core",
                case.name
            );
            assert_eq!(
                peer_verdict, acp_verdict,
                "{}: acp diverged from peer core",
                case.name
            );

            // Also verify ACP raw wire JSON admission for ReadFile agrees!
            if let ActionKind::ReadFile { ref path } = case.action {
                let translator = RuntimePermissionTranslator::from(case.tier);
                let perms = translator.generic_acp();
                let tool = json!({
                    "toolCallId": case.name,
                    "kind": "read",
                    "title": "read_file",
                    "rawInput": { "toolName": "read_file", "path": path },
                    "locations": [{ "path": path }],
                });
                let wire_class = acp_test_admit(&ws, tool, perms, &verified_roots);
                assert_eq!(
                    wire_class, case.expected,
                    "{}: ACP JSON wire frame diverged",
                    case.name
                );
            }
        }
    }
}
