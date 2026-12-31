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

#[cfg(unix)]
#[test]
fn source_search_distinguishes_the_pattern_from_targets() {
    let root = std::env::current_dir().unwrap().canonicalize().unwrap();
    let full = ApprovalContext::new(AccessTier::FullLocal, false, root.clone());
    for cmd in [
        "rg -n '.claude' src",
        r"rg -n '\.claude' src/lib.rs",
        r#"rg -ni "claude|\.claude|claude_code" src Cargo.toml"#,
        "grep -nF -- .claude src/lib.rs",
        "rg '.claude' src | head",
    ] {
        assert!(
            matches!(run(&full, cmd), ApprovalVerdict::Allow { .. }),
            "{cmd}"
        );
    }
    for cmd in [
        "rg -n 'provider' .claude",
        "rg '.claude' .claude",
        "rg '.claude' src .env",
        "rg --files .claude src",
        "rg -f .claude src",
        "rg -nf .claude src",
        "rg 'other' .claude src",
        "rg '' .claude src",
        "rg '.claude' src | head .env",
        "rg '.claude' src | sh",
        "rg '.claude' src\nls",
        "rg '.claude' ../other",
        "rg '.claude' src -e other",
        "rg '.claude' src; ls",
        "rg '.claude' src > output",
        "rg '.claude' --hidden src",
        "rg '.claude' $root",
        "rg '.claude'",
        "ls -R ~/.claude",
    ] {
        assert!(
            matches!(run(&full, cmd), ApprovalVerdict::Deny { .. }),
            "{cmd}"
        );
    }
    let too_many = format!("rg '.claude' {}", "src ".repeat(65));
    assert!(matches!(
        run(&full, &too_many),
        ApprovalVerdict::Deny { .. }
    ));
    let cmd = "rg -n '.claude' src";
    let mut request = ApprovalRequest::new(ActionKind::RunCommand {
        command: cmd.into(),
        cwd: root,
        argv: vec![],
    });
    request.has_secret_payload = true;
    assert!(matches!(
        ApprovalKernel.evaluate(&full, &request),
        ApprovalVerdict::Deny {
            code: "protected_payload_denied",
            ..
        }
    ));
    request.has_secret_payload = false;
    request.requires_explicit_review = true;
    assert!(matches!(
        ApprovalKernel.evaluate(&full, &request),
        ApprovalVerdict::PromptUser { .. }
    ));
    for tier in [AccessTier::AskBeforeLocal, AccessTier::SessionLocal] {
        let ctx = ApprovalContext::new(tier, false, full.workspace_root.clone());
        assert!(matches!(run(&ctx, cmd), ApprovalVerdict::PromptUser { .. }));
        assert!(matches!(
            run(&ctx, "rg -n pattern .claude"),
            ApprovalVerdict::Deny { .. }
        ));
    }
    let mut restricted = full.clone();
    restricted.access_level = AccessTier::RestrictedLocal;
    let mut managed = full.clone();
    managed.managed_bot_sandbox = true;
    let mut remote = full.clone();
    remote.is_remote = true;
    let mut readonly = full.clone();
    readonly.is_read_only_worker = true;
    for ctx in [restricted, managed, remote, readonly] {
        assert!(matches!(run(&ctx, cmd), ApprovalVerdict::Deny { .. }));
    }
}

#[test]
fn executable_lookup_and_private_directory_probes_have_distinct_policy() {
    let root = std::env::current_dir().unwrap().canonicalize().unwrap();
    for tier in [AccessTier::AskBeforeLocal, AccessTier::FullLocal] {
        let ctx = ApprovalContext::new(tier, false, root.clone());
        for query in [
            "command -v claude",
            "which -a claude",
            "ls ~/.claude",
            r#"[ -d "$HOME/.claude" ]"#,
            r#"which -a claude; [ -d "$HOME/.claude/local" ]"#,
            r#"command -v claude; ls -la "$HOME/.claude""#,
            r#"echo "found: $(command -v tool 2>&1 || echo missing)"
               if [ -d "$HOME/.claude" ]; then
                 ls -la "$HOME/.claude" | awk '{print $1, $2, $3, $4, $5}'
               fi
               ps aux | grep -iE 'project|draft|Name\.app' | grep -v grep | head -n 5 || true"#,
            r#"which -a app 2>/dev/null || echo absent; for d in "$HOME/.local/bin" /usr/bin "$HOME/.claude/local"; do [ -e "$d/app" ] && ls -la "$d/app"; done; for entry in "$HOME/.versions/runtime"/*/bin/app; do [ -e "$entry" ] && ls -la "$entry"; done; [ -d "$HOME/.claude" ] && echo "HOME/.claude exists" || echo "HOME/.claude missing""#,
        ] {
            let result = run(&ctx, query);
            assert!(matches!(
                (tier, result),
                (AccessTier::FullLocal, ApprovalVerdict::Allow { .. })
                    | (
                        AccessTier::AskBeforeLocal,
                        ApprovalVerdict::PromptUser { .. }
                    )
            ));
        }
        // A shell request is atomic. An ordinary executable lookup cannot
        // grant access to engine-private state later in the same request.
        for query in [
            "cat ~/.claude/settings.json",
            "ls -la ~/.claude/.credentials.json",
            "cat ~/.claude.json",
            "ls -la ~/.claude/projects",
            "cat ~/.claude/local/../.credentials.json",
            r#"which -a claude; [ -d "$HOME/.claude/local" ]; cat ~/.ssh/config"#,
            r#"command -v claude; ls -la "$HOME/.claude" | awk '{system("id")}'"#,
            r#"echo "$(cat ~/.claude/settings.json)""#,
            r#"echo "$(command -v app)"; ls -la ~/.claude > result"#,
            r#"for d in ~/.claude ~/.peer-agent; do ls -la "$d"; done"#,
            r#"ls -la ~/.claude; test -d "$unknown""#,
            "grep -f ~/.claude/.credentials.json src",
            "test -e ~/.claude; ls -la ~/.claude; cat ~/.env",
            "[ -d ~/.claude ] && echo unfinished $(",
        ] {
            assert!(
                matches!(
                    run(&ctx, query),
                    ApprovalVerdict::Deny {
                        code: "protected_command_denied",
                        ..
                    }
                ),
                "{query}"
            );
        }
    }
}

#[test]
fn profile_metadata_does_not_grant_recursive_access_or_reinterpret_an_ambiguous_read() {
    let workspace = std::env::current_dir().unwrap().canonicalize().unwrap();
    let home = workspace.parent().unwrap().to_owned();
    let dir = home.join(".claude");
    let full = ApprovalContext::new(AccessTier::FullLocal, false, workspace.clone());
    let verdict =
        |ctx: &ApprovalContext, action| ApprovalKernel.evaluate(ctx, &ApprovalRequest::new(action));
    let list = ActionKind::ListDirectory { path: dir.clone() };
    assert!(matches!(
        verdict(&full, list.clone()),
        ApprovalVerdict::Allow { .. }
    ));
    for action in [
        ActionKind::ReadFile { path: dir.clone() },
        ActionKind::ListOrSearch { path: dir.clone() },
        ActionKind::ListDirectory {
            path: dir.join("projects"),
        },
        ActionKind::WriteFile {
            path: dir.join("settings.json"),
            is_delete: false,
        },
    ] {
        assert!(matches!(
            verdict(&full, action),
            ApprovalVerdict::Deny { .. }
        ));
    }
    let limited = ApprovalContext::new(AccessTier::AskBeforeLocal, false, workspace);
    assert!(matches!(
        verdict(&limited, list.clone()),
        ApprovalVerdict::PromptUser { .. }
    ));
    assert!(matches!(
        verdict(
            &ApprovalContext {
                is_read_only_worker: true,
                ..full.clone()
            },
            list
        ),
        ApprovalVerdict::Deny { .. }
    ));
    let mut managed = full;
    managed.data_home = Some(home.join(".peer-agent"));
    managed.workspace_root = home.join(".peer-agent/goal-plans/worktrees/review");
    assert!(matches!(
        run(&managed, "cat src/example.rs"),
        ApprovalVerdict::Allow { .. }
    ));
    assert!(matches!(
        run(&managed, "cat src/.env"),
        ApprovalVerdict::Deny { .. }
    ));
}
