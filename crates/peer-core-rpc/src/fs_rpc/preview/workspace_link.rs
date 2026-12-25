//! Markdown clicks only. Never used to authorize a write, directory listing or external grant.
use super::*;

pub(in crate::fs_rpc) fn resolve(
    ctx: &ServerContext,
    reference: &Value,
) -> Result<ResolvedDocument, ResolveDocFailure> {
    if reference.get("workspaceLink") != Some(&Value::Bool(true)) {
        return resolve_bot_document_reference(ctx, reference);
    }
    let ws = reference["workspaceId"]
        .as_str()
        .filter(|s| is_valid_id_token(s) && !matches!(*s, "." | ".."))
        .ok_or_else(|| ResolveDocFailure::status("workspace_unavailable"))?;
    if ctx
        .project_host
        .host()
        .profiles()
        .read(ws)
        .is_some_and(|p| !p.is_active())
    {
        return Err(ResolveDocFailure::status("workspace_unavailable"));
    }
    let root = lookup_workspace_path(ctx, ws)
        .ok_or_else(|| ResolveDocFailure::status("workspace_unavailable"))?;
    let raw = reference["path"]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 8192 && !has_control_chars(s))
        .ok_or_else(|| ResolveDocFailure::status("invalid_path"))?;
    if reference["kind"] != "file"
        || !reference["revision"].is_null()
        || raw.contains("://")
        || raw.starts_with("//")
        || raw.split(['/', '\\']).any(|p| p == "..")
    {
        return Err(ResolveDocFailure::status("scope_denied"));
    }
    resolve_file(
        &ctx.config.data_home,
        ws,
        &root,
        Path::new(raw),
        &reference["task"],
        Some(ctx),
        || {
            peer_project_agent::SessionSupervisor::new(&ctx.config.data_home, None)
                .list_workspace_plans(ws)
        },
    )
}

fn sensitive(p: &Path) -> bool {
    p.iter().any(|part| {
        let name = part.to_string_lossy().to_ascii_lowercase();
        let n = name.trim_end_matches([' ', '.']);
        is_private_file_name(n)
            || (n != ".peer-agent" && PRIVATE_DIRS.contains(&n))
            || matches!(
                n,
                ".cursor"
                    | ".claude"
                    | ".codex"
                    | "credentials.json"
                    | "auth.json"
                    | "runtimes"
                    | "credential-vault"
            )
            || n.starts_with("matters.sqlite")
            || n.starts_with("execution-resources.sqlite")
            || n.ends_with(".sqlite")
            || n.contains(".sqlite-")
    })
}

fn worktree<'a>(plan: &'a Value, ws: &str) -> Option<&'a Path> {
    let binding = &plan["deliveryBinding"];
    let origin = &plan["delegationOrigin"];
    if origin["workspaceId"] != ws
        || !origin["sessionId"].is_string()
        || plan["worktreeCleanup"]["status"] == "cleaned"
        || binding["executionIsolation"] != "worktree"
        || !is_valid_git_commit_oid(
            binding["baselineCommit"]
                .as_str()
                .or_else(|| binding["baseCommit"].as_str())
                .or_else(|| plan["baseCommit"].as_str())?,
        )
    {
        return None;
    }
    let tree = Path::new(binding["worktreePath"].as_str()?);
    tree.is_absolute().then_some(tree)
}

fn resolve_file(
    home: &Path,
    ws: &str,
    project: &Path,
    path: &Path,
    task: &Value,
    ctx: Option<&ServerContext>,
    plans: impl FnOnce() -> Vec<Value>,
) -> Result<ResolvedDocument, ResolveDocFailure> {
    let denied = || ResolveDocFailure::status("scope_denied");
    let private = || ResolveDocFailure::status("sensitive_path");
    let home = fs::canonicalize(home).map_err(|_| denied())?;
    let project = fs::canonicalize(project)
        .map_err(|_| ResolveDocFailure::status("workspace_unavailable"))?;
    if sensitive(path) {
        return Err(private());
    }
    let absolute = if path.is_absolute() {
        Some(fs::canonicalize(path).map_err(|_| denied())?)
    } else {
        None
    };
    if absolute.as_deref().is_some_and(sensitive) {
        return Err(private());
    }
    let check = |root: &Path| -> Result<Option<ResolvedDocument>, ResolveDocFailure> {
        if !root.is_dir() {
            return Ok(None);
        }
        let Some(root) = fs::canonicalize(root).ok().filter(|p| p == root) else {
            return Ok(None);
        };
        let target = if let Some(full) = &absolute {
            if !full.starts_with(&root) {
                return Ok(None);
            }
            full.clone()
        } else {
            root.join(path)
        };
        if sensitive(&target) {
            return Err(private());
        }
        let canonical = match fs::canonicalize(&target) {
            Ok(p) => p,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(denied()),
        };
        if !canonical.starts_with(&root) {
            return Err(denied());
        }
        if sensitive(&canonical) {
            return Err(private());
        }
        if let Ok(rel) = canonical.strip_prefix(&home) {
            if !root.starts_with(&home) || root == home {
                return Err(denied());
            }
            // Only the registered project, scoped output directories and retained trees.
            let first = rel
                .iter()
                .next()
                .unwrap_or_default()
                .to_string_lossy()
                .to_ascii_lowercase();
            if first == "projects"
                && project.starts_with(home.join("projects/managed"))
                && project != home.join("projects/managed")
                && root == project
            {
                // Registered managed bot project, never its parent or another project.
            } else if matches!(
                first.as_str(),
                "project-runtime" | "goal-plans" | "artifacts" | "attachment-files"
            ) {
                if root == project {
                    return Err(private());
                }
            } else if RUNTIME_DIRS.contains(&first.as_str()) || first.starts_with('.') {
                return Err(private());
            }
        } else if is_protected_path(&canonical, &home, None) {
            return Err(private());
        }
        if !canonical.is_file() {
            return Err(ResolveDocFailure::status("not_file"));
        }
        Ok(Some(ResolvedDocument {
            target: canonical,
            root,
            git_directory: None,
            preview_source: None,
            expected_file_id: None,
        }))
    };
    if task.is_null()
        && let Some(found) = check(&project)?
    {
        return Ok(found);
    }
    let mut matches = Vec::new();
    // Fast O(1) v10 managed worktree lookup from `matters.sqlite` for `ws` before
    // falling back to scanning legacy `goal-plans/`. Still enforces canonical
    // containment, `sensitive()`, and `goal-plans/worktrees` confinement.
    if home.join(peer_store::matter::MATTER_DATABASE).is_file()
        && let Ok(kernel) = peer_store::matter::v10::MatterKernelV10::open_live_readonly(&home)
        && let Ok(trees) = kernel.workspace_managed_worktrees(ws)
    {
        for tree in trees {
            if tree.starts_with(&home) && !tree.starts_with(home.join("goal-plans/worktrees")) {
                continue;
            }
            if let Some(doc) = check(&tree)?
                && !matches
                    .iter()
                    .any(|m: &ResolvedDocument| m.target == doc.target)
            {
                matches.push(doc);
            }
        }
    }
    if matches.is_empty() || !task.is_null() {
        for plan in plans() {
            let Some(tree) = worktree(&plan, ws) else {
                continue;
            };
            if tree.starts_with(&home) && !tree.starts_with(home.join("goal-plans/worktrees")) {
                continue;
            }
            if let Some(doc) = check(tree)? {
                if task["planId"].is_string()
                    && task["planId"] == plan["planId"]
                    && task["sessionId"] == plan["delegationOrigin"]["sessionId"]
                {
                    return Ok(doc);
                }
                if !matches
                    .iter()
                    .any(|m: &ResolvedDocument| m.target == doc.target)
                {
                    matches.push(doc);
                }
            }
        }
    }
    if !task.is_null()
        && let Some(found) = check(&project)?
    {
        return Ok(found);
    }
    if let Some(ctx) = ctx {
        let lookup = absolute.as_deref().unwrap_or(path);
        for root in crate::fs_rpc::git::document_worktrees(ctx, ws, lookup, true) {
            if !root.starts_with(&home)
                && let Some(doc) = check(&root)?
            {
                matches.push(doc);
            }
        }
        use peer_protocol::vault::{VaultBotScope, VaultRuleDecision, VaultScopeConstraint};
        let store = peer_store::PolicyStore::new(&home);
        for rule in store.vault_rules(false).unwrap_or_default() {
            if rule.capability != "local.file.read"
                || rule.decision != VaultRuleDecision::AllowAlways
                || !matches!(rule.bot_scope,VaultBotScope::Bot{bot_id} if bot_id==ws)
            {
                continue;
            }
            if let VaultScopeConstraint::Subtree { path } = rule.scope_constraint
                && Path::new(&path).is_absolute()
                && !Path::new(&path).starts_with(&home)
                && let Some(doc) = check(Path::new(&path))?
                && store
                    .match_vault_rule(
                        ws,
                        "local.file.read",
                        &VaultScopeConstraint::ExactPath {
                            path: doc.target.to_string_lossy().into_owned(),
                        },
                    )
                    .ok()
                    .flatten()
                    .is_some_and(|r| r.decision == VaultRuleDecision::AllowAlways)
            {
                matches.push(doc);
            }
        }
    }
    if matches.is_empty() {
        let runtime = home.join("project-runtime").join(ws);
        for root in [
            runtime.join("artifacts"),
            runtime.join("attachment-files"),
            home.join("artifacts").join(ws),
            home.join("attachment-files").join(ws),
        ] {
            if let Some(doc) = check(&root)? {
                matches.push(doc);
            }
        }
    }
    if let Some(doc) = matches.pop() {
        if matches.iter().any(|m| m.target != doc.target) {
            return Err(ResolveDocFailure::status("ambiguous_path"));
        }
        return Ok(doc);
    }
    Err(if absolute.is_some() {
        denied()
    } else {
        ResolveDocFailure::status("not_found")
    })
}

#[cfg(unix)]
#[test]
fn reports_are_scoped_to_registered_project_outputs_and_retained_trees() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let home = base.join(".peer-agent");
    let project = home.join("projects/managed/ws");
    let tree = home.join("goal-plans/worktrees/plan-a/tree");
    let raw = Path::new("leg-check/comparison.html");
    let plan = json!({"planId":"plan-a","status":"completed","delegationOrigin":{"workspaceId":"ws","sessionId":"s"},"deliveryBinding":{"baselineCommit":"a".repeat(40),"worktreePath":tree,"executionIsolation":"worktree"}});
    fs::create_dir_all(&project).unwrap();
    let read = |p: &Path| {
        resolve_file(&home, "ws", &project, p, &Value::Null, None, || {
            vec![plan.clone()]
        })
    };
    for root in [
        &tree,
        &project,
        &home.join("project-runtime/ws/artifacts"),
        &home.join("project-runtime/ws/attachment-files"),
        &base.join("repo"),
    ] {
        let file = root.join(raw);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "report").unwrap();
        if root.ends_with("repo") {
            assert_eq!(
                resolve_file(&home, "ws", root, raw, &Value::Null, None, Vec::new)
                    .unwrap()
                    .target,
                file
            );
            assert!(read(&file).is_err());
        } else {
            assert_eq!(read(&file).unwrap().target, file);
        }
        if root == &tree {
            assert_eq!(read(raw).unwrap().target, file);
        }
    }
    for file in [
        ".ssh/id_rsa",
        ".env",
        "creds.key",
        "matters.sqlite",
        "execution-resources.sqlite-wal",
        "credentials/a",
        "runtimes/a",
    ] {
        assert_eq!(read(Path::new(file)).unwrap_err().status, "sensitive_path");
    }
    std::os::unix::fs::symlink(base.join("repo"), project.join("escape")).unwrap();
    assert_eq!(
        read(&Path::new("escape").join(raw)).unwrap_err().status,
        "scope_denied"
    );
}
