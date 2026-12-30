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

#[test]
fn full_local_worktree_isolates_writes_without_downgrading_ordinary_reads() {
    let mut ctx = ApprovalContext::new(AccessTier::FullLocal, false, "/fixture".into());
    ctx.is_worktree_isolated = true;
    let log = "/other/.gemini/antigravity-cli/brain/session/.system_generated/tasks/task-104.log";
    assert!(matches!(
        run(&ctx, &format!("tail -n 40 '{log}'")),
        ApprovalVerdict::Allow { .. }
    ));
    let file = |action| ApprovalKernel.evaluate(&ctx, &ApprovalRequest::new(action));
    assert!(matches!(
        file(ActionKind::ReadFile { path: log.into() }),
        ApprovalVerdict::Allow { .. }
    ));
    for target in [log, "/other/notes.rs"] {
        assert!(matches!(
            file(ActionKind::WriteFile {
                path: target.into(),
                is_delete: false
            }),
            ApprovalVerdict::Deny { .. }
        ));
    }
    assert!(matches!(
        file(ActionKind::WriteFile {
            path: "src/main.rs".into(),
            is_delete: false
        }),
        ApprovalVerdict::Allow { .. }
    ));
    assert!(matches!(
        run(&ctx, "cat ~/.gemini/settings.json"),
        ApprovalVerdict::Deny { .. }
    ));
}

#[test]
fn tier_defaults_match_the_real_target_and_do_not_cancel_review() {
    use AccessTier::*;
    use ApprovalVerdict::*;
    for tier in [RestrictedLocal, AskBeforeLocal, SessionLocal, FullLocal] {
        let ctx = ApprovalContext::new(tier, false, "/fixture".into());
        let decide = |target: &str, write: bool, review: bool| {
            let path = target.into();
            let mut req = ApprovalRequest::new(if write {
                ActionKind::WriteFile {
                    path,
                    is_delete: false,
                }
            } else {
                ActionKind::ReadFile { path }
            });
            req.requires_explicit_review = review;
            match ApprovalKernel.evaluate(&ctx, &req) {
                Allow { .. } => "allow",
                PromptUser { .. } => "prompt",
                Deny { .. } => "deny",
            }
        };
        let inside = "src/main.rs";
        let outside = "/other/note.md";
        assert_eq!(decide(inside, false, false), "allow");
        assert_eq!(decide(inside, false, true), "prompt");
        assert_eq!(
            decide(inside, true, false),
            match tier {
                RestrictedLocal => "deny",
                AskBeforeLocal => "prompt",
                SessionLocal | FullLocal => "allow",
            }
        );
        assert_eq!(
            decide(outside, false, false),
            match tier {
                RestrictedLocal => "deny",
                AskBeforeLocal | SessionLocal => "prompt",
                FullLocal => "allow",
            }
        );
        assert_eq!(
            decide(outside, true, false),
            if tier == FullLocal { "allow" } else { "deny" }
        );
        assert_eq!(
            decide(outside, true, true),
            match tier {
                AskBeforeLocal | SessionLocal => "prompt",
                RestrictedLocal | FullLocal => "deny",
            }
        );
        for write in [true, false] {
            assert_eq!(decide(".env", write, false), "deny");
        }
    }
}

#[test]
fn read_mount_tracks_quoted_checkout_paths_and_complete_variable_names() {
    let root = std::path::Path::new("/some project/task checkout");
    let command = |args: &str| command_mutates_root(args, root);
    assert!(!command(
        r#"git -C "/some project/task checkout" status -sb"#
    ));
    assert!(command(
        r#"git -C "/some project/task checkout" reset --hard"#
    ));
    assert!(command(
        r#"WT="/some project/task checkout"; rm "$WT/file""#
    ));
    assert!(command(
        r#"WT="/some project/task checkout"; rm "${WT}/file""#
    ));
    assert!(!command(
        r#"WT="/some project/task checkout"; touch "$WT_OTHER/file""#
    ));
}
