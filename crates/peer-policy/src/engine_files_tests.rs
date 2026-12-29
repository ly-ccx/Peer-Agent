use super::*;

fn run(ctx: &ApprovalContext, command: &str) -> ApprovalVerdict {
    ApprovalKernel.evaluate(
        ctx,
        &ApprovalRequest::new(ActionKind::RunCommand {
            command: command.to_owned(),
            cwd: ctx.workspace_root.clone(),
            argv: vec![],
        }),
    )
}

#[test]
fn full_local_engine_outputs_are_ordinary_files() {
    let ctx = ApprovalContext::new(AccessTier::FullLocal, false, "/fixture".into());
    let path = "/external/.gemini/antigravity-cli/brain/test/.system_generated/steps/18/output.txt";
    for command in [
        &format!(r#"rg -n "alpha|beta" "{path}" | head -n 60"#)[..],
        "rg '\\.gemini' src",
        "cat my.gemini.txt",
        "echo .gemini",
        "rg 'notes.gemini' src",
        "cat .gemini/tmp/project/settings.json",
        "cat ~/.gemini/antigravity-cli/brain/project/settings.json",
        "cat .gemini/notes/another-result.md",
    ] {
        assert!(
            matches!(run(&ctx, command), ApprovalVerdict::Allow { .. }),
            "{command}"
        );
    }
    for action in [
        ActionKind::ReadFile { path: path.into() },
        ActionKind::ListOrSearch {
            path: ".gemini/tmp".into(),
        },
        ActionKind::WriteFile {
            path: ".gemini/notes.md".into(),
            is_delete: false,
        },
    ] {
        let result = ApprovalKernel.evaluate(&ctx, &ApprovalRequest::new(action));
        assert!(
            matches!(result, ApprovalVerdict::Allow { .. }),
            "{result:?}"
        );
    }
}

#[test]
fn engine_state_is_distinct_from_work_products_in_all_tiers() {
    let ctx = ApprovalContext::new(AccessTier::FullLocal, false, "/fixture".into());
    for path in [
        ".gemini/oauth_creds.json",
        "/other/.Gemini/settings.json",
        "/outside/.gemini/antigravity-cli/antigravity-oauth-token",
        "/outside/.gemini/antigravity-cli/mcp/server/settings.json",
        "/outside/.gemini/tmp/../oauth_creds.json",
        "/outside/.gemini",
    ] {
        let command = format!("cat '{path}'");
        assert!(
            matches!(run(&ctx, &command), ApprovalVerdict::Deny { .. }),
            "{command}"
        );
        for action in [
            ActionKind::ReadFile { path: path.into() },
            ActionKind::WriteFile {
                path: path.into(),
                is_delete: false,
            },
        ] {
            let result = ApprovalKernel.evaluate(&ctx, &ApprovalRequest::new(action));
            assert!(matches!(result, ApprovalVerdict::Deny { .. }), "{path}");
        }
    }
    assert!(matches!(
        run(&ctx, "cat .gemini/tmp/*.md"),
        ApprovalVerdict::Allow { .. }
    ));
    for pattern in ["cat ~/.gemini/*", "cat ~/.gemini/antigravity-cli/*"] {
        assert!(matches!(run(&ctx, pattern), ApprovalVerdict::Deny { .. }));
    }
    for tier in [
        AccessTier::AskBeforeLocal,
        AccessTier::RestrictedLocal,
        AccessTier::SessionLocal,
    ] {
        let limited = ApprovalContext {
            access_level: tier,
            ..ctx.clone()
        };
        assert!(matches!(
            run(&limited, "cat .gemini/tmp/message.txt"),
            ApprovalVerdict::Deny { .. }
        ));
    }
    for limited in [
        ApprovalContext {
            is_remote: true,
            ..ctx.clone()
        },
        ApprovalContext {
            is_read_only_worker: true,
            ..ctx.clone()
        },
        ApprovalContext {
            is_worktree_isolated: true,
            ..ctx.clone()
        },
        ApprovalContext {
            managed_bot_sandbox: true,
            ..ctx.clone()
        },
    ] {
        assert!(matches!(
            run(&limited, "cat .gemini/tmp/message.txt"),
            ApprovalVerdict::Deny { .. }
        ));
        let req = ApprovalRequest::new(ActionKind::ReadFile {
            path: ".gemini/tmp/message.txt".into(),
        });
        assert!(matches!(
            ApprovalKernel.evaluate(&limited, &req),
            ApprovalVerdict::Deny { .. }
        ));
    }
}
