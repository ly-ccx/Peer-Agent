use super::*;
use crate::{
    supervisor::isolation_tests::{Fixture, commit, git, init, tree},
    test_model::*,
};
use peer_protocol::LocalAccessLevel;
use peer_store::{ApprovalStore, ExecutionResourceStore, PolicyStore, matter::MatterQuery};

// A named baseline that still targets this checkout even after the local tip advances.
fn frozen_remote(repo: &Path) -> String {
    let branch = git(repo, &["branch", "--show-current"]);
    let reference = format!("refs/remotes/origin/{branch}");
    git(repo, &["update-ref", &reference, "HEAD"]);
    reference
}

fn reviewed(f: &Fixture, plan: &mut Value) {
    let supervisor = f.host.supervisor();
    // Exercise the real criterion Evidence register and diff artifact path.
    plan["successCriteria"] = json!([{
        "id":"scope", "kind":"file-contains", "path":"file", "expect":"worker",
    }]);
    let snapshot = supervisor.observe_delivery_review(plan);
    assert!(snapshot.is_some());
    supervisor.evaluate_deterministic_criteria(plan);
    let mut refs = supervisor.indexed_evidence_refs_for_plan(plan);
    let diff_ref = supervisor
        .finish_delivery_review(plan, snapshot, &refs)
        .expect("review evidence");
    refs.insert(diff_ref);
    SessionSupervisor::complete_worker_plan(plan, refs);
    // Ensure host wall clock strictly advances past `deliveryReview.recordedAt`
    // so immediate `handoff_worktree` calls satisfy strict `recordedAt < approval_at`
    // even on coarse Windows system timers or same-millisecond runs.
    let recorded_at = plan["deliveryReview"]["recordedAt"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    for _ in 0..500 {
        if now_iso().as_str() > recorded_at.as_str() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    plan["resultAcceptance"] = json!({
        "acceptedAt": crate::now_iso_offset_ms(1), "acceptedBy": "user",
    });
    supervisor.save_plan_json(plan).unwrap();
    f.renew_lease();
}

fn is_transient_windows_fs_error(error: &std::io::Error) -> bool {
    cfg!(windows)
        && (matches!(
            error.kind(),
            std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::DirectoryNotEmpty
        ) || matches!(error.raw_os_error(), Some(5 | 32 | 33 | 145)))
}

fn wait_path_removed(path: &Path) {
    let parent = path.parent();
    let name = path.file_name();
    for attempt in 0..80 {
        let meta_gone = match fs::symlink_metadata(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
            Err(error) if is_transient_windows_fs_error(&error) => false,
            Err(error) => {
                panic!("unexpected metadata error waiting for removal of {path:?}: {error}")
            }
            Ok(_) => false,
        };
        let entry_gone = match (parent, name) {
            (Some(dir), Some(target)) if meta_gone => fs::read_dir(dir)
                .map(|entries| entries.flatten().all(|entry| entry.file_name() != target))
                .unwrap_or(true),
            _ => meta_gone,
        };
        if meta_gone && entry_gone {
            return;
        }
        assert!(
            attempt < 79,
            "path did not finish disappearing after removal: {path:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

fn remove_dir_all_settled(path: &Path) {
    for attempt in 0..40 {
        match fs::remove_dir_all(path) {
            Ok(()) => break,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(error) if attempt < 39 && is_transient_windows_fs_error(&error) => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(error) => panic!("failed to remove directory {path:?}: {error}"),
        }
    }
    wait_path_removed(path);
}

fn remove_file_settled(path: &Path) {
    for attempt in 0..40 {
        match fs::remove_file(path) {
            Ok(()) => break,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(error) if attempt < 39 && is_transient_windows_fs_error(&error) => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(error) => panic!("failed to remove file {path:?}: {error}"),
        }
    }
    wait_path_removed(path);
}

fn worker_commit(plan: &Value) -> String {
    let worktree = tree(&plan["deliveryBinding"]);
    fs::write(worktree.join("file"), "worker").unwrap();
    git(worktree, &["add", "file"]);
    commit(worktree, "worker change")
}

fn stopped_reason(outcome: HandoffOutcome) -> &'static str {
    match outcome {
        HandoffOutcome::Stopped { reason, .. } => reason,
        other => panic!("expected handoff to stop, got {other:?}"),
    }
}

#[test]
fn adr144_handoff_requires_prior_review_for_exact_commit_and_preserves_receipts_after_cleanup() {
    let f = Fixture::new();
    let repo = f.workspace.path();
    let base = init(repo);
    let (summary, mut plan) = f.spawn("auto", None, None);
    worker_commit(&plan);
    let supervisor = f.host.supervisor();
    plan["status"] = json!("completed");
    plan["delegationOrigin"]["phase"] = json!("completed");
    plan["resultAcceptance"] = json!({"acceptedAt":now_iso()});
    supervisor.save_plan_json(&plan).unwrap();
    let handoff = || {
        supervisor
            .handoff_worktree(&f.scope, &summary.session_id, true)
            .unwrap()
    };
    assert_eq!(stopped_reason(handoff()), "handoff_evidence_required");
    reviewed(&f, &mut plan);
    let task_head = commit(tree(&plan["deliveryBinding"]), "unreviewed tip");
    assert_eq!(stopped_reason(handoff()), "handoff_evidence_required");
    assert_eq!(git(repo, &["rev-parse", "HEAD"]), base);
    reviewed(&f, &mut plan);
    assert_eq!(
        handoff(),
        HandoffOutcome::Merged {
            commit_sha: task_head.clone()
        }
    );
    assert_eq!(fs::read(repo.join("file")).unwrap(), b"worker");
    let before_cleanup = supervisor.read_plan(&summary.plan_id).unwrap();
    let worktree = tree(&plan["deliveryBinding"]);
    assert!(
        supervisor
            .cleanup_worktree(&f.scope, &summary.session_id, true, false)
            .unwrap()
    );
    assert!(!worktree.exists());
    let after = supervisor.read_plan(&summary.plan_id).unwrap();
    for key in [
        "deliveryBinding",
        "deliveryReview",
        "deliveryHandoff",
        "evidenceRefs",
    ] {
        assert_eq!(before_cleanup[key], after[key], "{key}");
    }
    assert_eq!(after["worktreeCleanup"]["taskHead"], task_head);
    assert_eq!(
        after["worktreeOperationHistory"].as_array().unwrap().len(),
        2
    );
    let report = supervisor
        .read_report(&f.scope, &summary.session_id)
        .unwrap();
    assert_eq!(report.changed_files, ["file"]);
    assert!(
        supervisor
            .cleanup_worktree(&f.scope, &summary.session_id, true, false)
            .unwrap()
    );
    assert_eq!(
        handoff(),
        HandoffOutcome::Merged {
            commit_sha: task_head
        }
    );
}

#[test]
fn adr144_handoff_stops_on_detachment_branch_switch_tip_drift_and_dirt() {
    for scenario in ["detached", "branch", "tip", "dirty"] {
        let f = Fixture::new();
        let repo = f.workspace.path();
        let base = init(repo);
        if scenario == "detached" {
            git(repo, &["switch", "--detach"]);
        }
        let (summary, mut plan) = f.spawn("auto", None, None);
        let incoming = worker_commit(&plan);
        reviewed(&f, &mut plan);
        let (reason, expected) = match scenario {
            "detached" => ("target_branch_unbound", base),
            "branch" => {
                git(repo, &["switch", "-c", "elsewhere"]);
                ("target_branch_changed", base)
            }
            "tip" => ("target_tip_changed", commit(repo, "drift")),
            "dirty" => {
                fs::write(repo.join("file"), "local uncommitted changes").unwrap();
                ("target_workspace_dirty", base)
            }
            _ => unreachable!(),
        };
        let bytes = fs::read(repo.join("file")).unwrap();
        let result = f
            .host
            .supervisor()
            .handoff_worktree(&f.scope, &summary.session_id, true)
            .unwrap();
        assert_eq!(stopped_reason(result), reason);
        assert_eq!(fs::read(repo.join("file")).unwrap(), bytes);
        assert_eq!(git(repo, &["rev-parse", "HEAD"]), expected);
        assert_eq!(
            git(tree(&plan["deliveryBinding"]), &["rev-parse", "HEAD"]),
            incoming
        );
    }
}

#[test]
fn adr144_handoff_conflict_restores_main_and_retains_worktree() {
    let f = Fixture::new();
    let repo = f.workspace.path();
    init(repo);
    let baseline = frozen_remote(repo);
    fs::write(repo.join("file"), "target").unwrap();
    git(repo, &["add", "file"]);
    let before = commit(repo, "target");
    let (summary, mut plan) = f.spawn("auto", None, Some(&baseline));
    assert_eq!(plan["deliveryBinding"]["expectedTargetTip"], before);
    let incoming = worker_commit(&plan);
    reviewed(&f, &mut plan);
    let supervisor = f.host.supervisor();
    assert_eq!(
        stopped_reason(
            supervisor
                .handoff_worktree(&f.scope, &summary.session_id, true)
                .unwrap()
        ),
        "merge_conflict"
    );
    assert!(!repo.join(".git/MERGE_HEAD").exists());
    assert_eq!(git(repo, &["ls-files", "--unmerged"]), "");
    assert_eq!(git(repo, &["status", "--porcelain"]), "");
    assert_eq!(git(repo, &["rev-parse", "HEAD"]), before);
    assert_eq!(fs::read(repo.join("file")).unwrap(), b"target");
    assert_eq!(
        git(tree(&plan["deliveryBinding"]), &["rev-parse", "HEAD"]),
        incoming
    );
    let claims = ExecutionResourceStore::open_existing(&supervisor.data_home)
        .unwrap()
        .snapshot()
        .unwrap();
    assert!(claims.is_empty());
}

#[test]
fn adr144_cleanup_gates_active_dirty_and_unknown_and_supports_explicit_discard() {
    let f = Fixture::new();
    init(f.workspace.path());
    let (summary, mut plan) = f.spawn("auto", None, None);
    let supervisor = f.host.supervisor();
    let cleanup = || supervisor.cleanup_worktree(&f.scope, &summary.session_id, true, false);
    let discard = || supervisor.discard_worktree(&f.scope, &summary.session_id, true);
    assert_eq!(discard().unwrap_err().code, "worktree_cleanup_not_admitted");
    worker_commit(&plan);
    reviewed(&f, &mut plan);
    let worktree = tree(&plan["deliveryBinding"]).to_owned();
    fs::write(worktree.join("unsaved"), "retain").unwrap();
    assert_eq!(
        supervisor.cleanup_snapshot(&plan).unwrap()["decision"],
        "blocked"
    );
    assert_eq!(cleanup().unwrap_err().code, "worktree_cleanup_dirty");
    assert_eq!(fs::read(worktree.join("unsaved")).unwrap(), b"retain");
    fs::remove_file(worktree.join("unsaved")).unwrap();
    plan["runner"]["blockedReason"] = json!("execution_outcome_unknown");
    supervisor.save_plan_json(&plan).unwrap();
    assert_eq!(
        discard().unwrap_err().code,
        "worktree_cleanup_reconciliation_required"
    );
    assert!(worktree.exists());
    plan["runner"]["blockedReason"] = Value::Null;
    plan["deliveryReview"] = Value::Null;
    supervisor.save_plan_json(&plan).unwrap();
    assert!(discard().unwrap());
    let after = supervisor.read_plan(&summary.plan_id).unwrap();
    assert_eq!(after["worktreeCleanup"]["discarded"], true);
    assert_eq!(after["evidenceRefs"], plan["evidenceRefs"]);
}

#[tokio::test]
async fn adr144_restart_reconciles_preparation_and_retains_unknown_write_scope() {
    let f = Fixture::new();
    let repo = f.workspace.path();
    init(repo);
    let (prepared, mut plan) = f.spawn("auto", None, None);
    let original = plan["deliveryBinding"].clone();
    let supervisor = f.host.supervisor();
    worktree::block_binding(
        &mut plan["deliveryBinding"],
        "prepare",
        "preparation_pending",
    );
    supervisor.publish_isolation_result(&mut plan).unwrap();

    let (partial, mut incomplete) = f.spawn("auto", None, None);
    let partial_path = tree(&incomplete["deliveryBinding"]).to_owned();
    git(
        repo,
        &["worktree", "remove", partial_path.to_str().unwrap()],
    );
    fs::create_dir(&partial_path).unwrap();
    fs::write(partial_path.join("partial"), "preserve").unwrap();
    worktree::block_binding(
        &mut incomplete["deliveryBinding"],
        "prepare",
        "preparation_pending",
    );
    supervisor
        .publish_isolation_result(&mut incomplete)
        .unwrap();

    let (writing, mut writer) = f.spawn("auto", None, None);
    fs::write(
        tree(&writer["deliveryBinding"]).join("unsaved"),
        "write was started",
    )
    .unwrap();
    writer["status"] = json!("executing");
    writer["delegationOrigin"]["phase"] = json!("running");
    supervisor.save_plan_json(&writer).unwrap();

    let (legacy, mut old) = f.spawn("none", None, None);
    old.as_object_mut().unwrap().remove("deliveryBinding");
    old["status"] = json!("executing");
    old["delegationOrigin"]["phase"] = json!("running");
    let original_root = old["targetWorkspacePath"].clone();
    supervisor.save_plan_json(&old).unwrap();
    let reopened = SessionSupervisor::new(&supervisor.data_home, None);
    for _ in 0..2 {
        f.renew_lease();
        reopened
            .recover_workspace(&f.scope, &CancellationToken::new(), true)
            .await
            .unwrap();
    }
    assert_eq!(
        reopened.read_plan(&prepared.plan_id).unwrap()["deliveryBinding"],
        original
    );
    assert_eq!(
        reopened.read_plan(&partial.plan_id).unwrap()["deliveryBinding"]["isolationDiagnostic"]["reasonCode"],
        "worktree_identity_mismatch"
    );
    assert_eq!(fs::read(partial_path.join("partial")).unwrap(), b"preserve");
    let writer = reopened.read_plan(&writing.plan_id).unwrap();
    assert_eq!(
        writer["runner"]["blockedReason"],
        "worktree_write_reconciliation_required"
    );
    assert!(tree(&writer["deliveryBinding"]).join("unsaved").exists());
    let legacy = supervisor.read_plan(&legacy.plan_id).unwrap();
    assert_eq!(legacy["delegationOrigin"]["phase"], "queued");
    assert_eq!(legacy["targetWorkspacePath"], original_root);
    assert!(legacy["deliveryBinding"].is_null());
}

#[tokio::test]
async fn adr144_restart_finalizes_applied_merge_and_targeted_partial_cleanup() {
    let f = Fixture::new();
    let repo = f.workspace.path();
    let before = init(repo);
    let (summary, mut plan) = f.spawn("auto", None, None);
    let incoming = worker_commit(&plan);
    reviewed(&f, &mut plan);
    let supervisor = f.host.supervisor();
    let handle = supervisor
        .worktree_handle_from_plan(&plan, true)
        .unwrap()
        .unwrap();
    let common = GoalWorktreeAdapter::canonical_common(&handle).unwrap();
    let merge = MergeIntent {
        before,
        incoming: incoming.clone(),
    };
    supervisor
        .begin_worktree_operation(
            &mut plan,
            common.clone(),
            WorktreeAction::Handoff {
                merge: merge.clone(),
            },
        )
        .unwrap();
    assert!(
        supervisor
            .admit_worktree_operation(&mut plan, &[&handle.worktree_path, &handle.repository_root])
            .unwrap()
    );
    assert_eq!(
        supervisor.worktrees.merge(&handle, &merge),
        HandoffOutcome::Merged {
            commit_sha: incoming.clone()
        }
    );
    supervisor
        .recover_workspace(&f.scope, &CancellationToken::new(), true)
        .await
        .unwrap();
    let mut plan = supervisor.read_plan(&summary.plan_id).unwrap();
    assert_eq!(plan["deliveryHandoff"]["commitSha"], incoming);
    assert!(plan["worktreeOperation"].is_null());

    let cleanup = supervisor
        .worktrees
        .plan_cleanup(&handle, false)
        .unwrap()
        .unwrap();
    supervisor
        .begin_worktree_operation(
            &mut plan,
            common,
            WorktreeAction::Cleanup {
                cleanup,
                changed_files: vec!["file".to_owned()],
            },
        )
        .unwrap();
    assert!(
        supervisor
            .admit_worktree_operation(&mut plan, &[&handle.worktree_path])
            .unwrap()
    );
    fs::remove_dir_all(&handle.worktree_path).unwrap();
    assert!(git(repo, &["worktree", "list", "--porcelain"]).contains("prunable"));
    let reopened = SessionSupervisor::new(&supervisor.data_home, None);
    for _ in 0..2 {
        f.renew_lease();
        reopened
            .recover_workspace(&f.scope, &CancellationToken::new(), true)
            .await
            .unwrap();
    }
    let landed = reopened.read_plan(&summary.plan_id).unwrap();
    assert_eq!(landed["worktreeCleanup"]["status"], "cleaned");
    assert_eq!(
        landed["worktreeOperationHistory"].as_array().unwrap().len(),
        2
    );
    assert_eq!(landed["deliveryHandoff"]["commitSha"], incoming);
    assert!(!git(repo, &["worktree", "list", "--porcelain"]).contains("prunable"));
}

#[derive(Default)]
struct CaptureApproval(Vec<Value>);

impl PermissionInput for CaptureApproval {
    fn decide<'a>(
        &'a mut self,
        prompt: Value,
        _cancel: &'a CancellationToken,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = peer_runtime::session_host::LocalPermissionDecision>
                + 'a,
        >,
    > {
        self.0.push(prompt);
        Box::pin(async { peer_runtime::session_host::LocalPermissionDecision::Approve })
    }
}

#[tokio::test]
async fn adr156_bound_worker_denies_unboxed_shell_and_preserves_structured_work() {
    for level in [
        LocalAccessLevel::AskBeforeLocal,
        LocalAccessLevel::SessionLocal,
        LocalAccessLevel::FullLocal,
    ] {
        check_worktree_shell_policy(level).await;
    }
}

async fn check_worktree_shell_policy(level: LocalAccessLevel) {
    let f = Fixture::new();
    let repo = f.workspace.path().canonicalize().unwrap();
    let head = init(&repo);
    let supervisor = f.host.supervisor();
    crate::verifier::delegated_access(&supervisor.data_home, &f.scope).unwrap();
    let policies = PolicyStore::new(&supervisor.data_home);
    let initial = policies.read_existing(&f.scope).unwrap();
    policies
        .update_existing(&f.scope, initial.revision, level, &now_iso())
        .unwrap();

    let spawn = || {
        let mut request = f.request("auto", None, None);
        request.required_capabilities = vec!["file-write".to_owned(), "shell".to_owned()];
        f.renew_lease();
        let summary = supervisor.spawn_session(request, true).unwrap();
        let plan = supervisor.read_plan(&summary.plan_id).unwrap();
        (summary, plan)
    };
    let (summary, plan) = spawn();
    let worktree = tree(&plan["deliveryBinding"]);
    let (second, other) = spawn();
    let other_tree = tree(&other["deliveryBinding"]);
    supervisor.promote_queued(&f.scope, true).unwrap();

    let mut tools = vec![
        (
            "write_file",
            json!({"path":repo.join("outside"),"content":"forbidden"}),
        ),
        (
            "write_file",
            json!({"path":"../outside","content":"forbidden"}),
        ),
        (
            "edit_file",
            json!({"path":repo.join("file"),"old_string":"initial","new_string":"forbidden"}),
        ),
        ("bash", json!({"command":"touch outside","cwd":repo})),
        ("bash", json!({"command":"git reset --hard"})),
        ("bash", json!({"command":"sudo pwd"})),
        ("bash", json!({"command":"cd ../ && touch outside"})),
        ("bash", json!({"command":"touch ../outside"})),
        ("bash", json!({"command":"npm run dev --port=5173"})),
        (
            "bash",
            json!({"command":"cargo check --target-dir=../shared"}),
        ),
    ];
    let link = {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&repo, worktree.join("escape"))
        }
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_dir(&repo, worktree.join("escape"))
        }
    };
    if let Err(error) = link {
        // Windows requires SeCreateSymbolicLinkPrivilege or Developer Mode.
        #[cfg(windows)]
        assert_eq!(error.raw_os_error(), Some(1314));
        #[cfg(unix)]
        panic!("symlink test fixture failed: {error}");
    } else {
        tools.push((
            "write_file",
            json!({"path":"escape/outside","content":"forbidden"}),
        ));
        tools.push(("bash", json!({"command":"touch outside","cwd":"escape"})));
    }
    let denied = tools.len();
    let temp_file = supervisor
        .data_home
        .canonicalize()
        .unwrap()
        .join("goal-plans")
        .join("worktree-tmp")
        .join(crate::sha256_hex(summary.plan_id.as_bytes()))
        .join("scratch");
    for (name, args) in [
        ("bash", json!({"command":"printenv TMPDIR"})),
        ("bash", json!({"command":"pwd"})),
        ("bash", json!({"command":"echo approved"})),
        (
            "write_file",
            json!({"path":"isolated.txt","content":"worker-only"}),
        ),
        (
            "commit_task_changes",
            json!({"paths":["isolated.txt"],"message":"Task-only commit"}),
        ),
        (
            "write_file",
            json!({"path":temp_file,"content":"task temporary file"}),
        ),
    ] {
        tools.push((name, args));
    }
    let mut steps: Vec<ScriptHandler> = tools
        .into_iter()
        .enumerate()
        .map(|(idx, (name, args))| {
            Box::new(move |_: &Value| sse_tool_call(&format!("scope-{idx}"), name, &args))
                as ScriptHandler
        })
        .collect();
    steps.push(Box::new(|_| sse_text("I completed the in-scope work.")));
    let server = start_mock_server(steps);
    let mut permission = CaptureApproval::default();
    let run = f
        .host
        .run_promoted_session(
            &f.scope,
            &summary.session_id,
            &mock_model(&server.endpoint),
            None,
            &mut permission,
            20,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(run.status, "completed", "{:?}", run.stop);
    assert_eq!(
        fs::read(worktree.join("isolated.txt")).unwrap(),
        b"worker-only"
    );
    let plan = supervisor.read_plan(&summary.plan_id).unwrap();
    let cid = plan["delegationOrigin"]["workerConversationId"]
        .as_str()
        .unwrap();
    let messages = crate::read_full_conversation_messages(f.host.conversations(), cid).unwrap();
    let results: Vec<_> = messages
        .iter()
        .flat_map(|message| message["segments"].as_array().into_iter().flatten())
        .filter(|segment| segment["type"] == "tool-call")
        .map(|segment| &segment["result"])
        .collect();
    assert_eq!(results.len(), denied + 6);
    for result in &results[..denied] {
        assert_eq!(result["status"], "denied");
        assert!(
            matches!(
                result["error"]["code"].as_str(),
                Some("write_scope_denied" | "execution_resource_conflict")
            ),
            "{result}"
        );
        assert_eq!(result["evidence"]["dispatchOutcome"], "not_dispatched");
    }
    assert_eq!(
        results[3]["error"]["reasonCode"],
        "cwd_outside_execution_scope"
    );
    assert_eq!(
        results[4]["error"]["reasonCode"],
        "command_outside_execution_scope"
    );
    assert_eq!(
        results[5]["error"]["reasonCode"],
        "command_outside_execution_scope"
    );
    for result in &results[denied..denied + 2] {
        assert_eq!(result["status"], "denied", "{result}");
        assert_eq!(result["error"]["code"], "runtime_sandbox_unavailable");
        assert_eq!(result["evidence"]["dispatchOutcome"], "not_dispatched");
        assert!(result["evidence"]["nativeProcess"].is_null());
    }
    assert_eq!(results[denied + 2]["status"], "success");
    assert_eq!(results[denied + 2]["output"]["stdout"], "approved\n");
    assert!(results[denied + 2]["evidence"]["nativeProcess"].is_null());
    assert_eq!(
        results[denied + 4]["output"]["commitSha"],
        git(worktree, &["rev-parse", "HEAD"])
    );
    assert_eq!(results[denied + 5]["status"], "success");
    assert_eq!(fs::read(&temp_file).unwrap(), b"task temporary file");
    assert_eq!(git(worktree, &["show", "HEAD:isolated.txt"]), "worker-only");
    let approvals: Vec<_> = permission
        .0
        .iter()
        .filter(|p| p["capabilityId"] == "local.shell.exec")
        .collect();
    assert!(
        approvals
            .iter()
            .all(|p| p["arguments"]["command"] == "echo approved")
    );
    if level == LocalAccessLevel::AskBeforeLocal {
        assert_eq!(approvals.len(), 1);
        assert_eq!(approvals[0]["scopes"][0]["enforcement"], "in_process_echo");
    } else {
        assert!(approvals.is_empty());
    }
    let evidence = peer_store::ToolProvenance::new(&supervisor.data_home)
        .list_for_conversation(cid, None)
        .unwrap();
    assert!(results.iter().all(|result| {
        evidence
            .iter()
            .any(|row| row["toolCallId"] == result["toolCallId"])
    }));
    assert!(!repo.join("outside").exists());
    assert!(!worktree.parent().unwrap().join("outside").exists());
    assert_eq!(fs::read(repo.join("file")).unwrap(), b"initial");
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&repo, &["status", "--porcelain"]), "");

    supervisor.promote_queued(&f.scope, true).unwrap();
    let other_server = start_mock_server(vec![
        Box::new(|_| {
            sse_tool_call(
                "other-temp",
                "bash",
                &json!({"command":"touch shell-sentinel"}),
            )
        }),
        Box::new(|_| sse_text("The host refused to start the command.")),
    ]);
    let mut other_permission = CaptureApproval::default();
    let run = f
        .host
        .run_promoted_session(
            &f.scope,
            &second.session_id,
            &mock_model(&other_server.endpoint),
            None,
            &mut other_permission,
            6,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(run.status, "completed");
    assert!(other_permission.0.is_empty());
    assert!(!other_tree.join("shell-sentinel").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn adr144_full_worktree_shell_does_not_bypass_hook_isolation() {
    let f = Fixture::new();
    init(f.workspace.path());
    let supervisor = f.host.supervisor();
    crate::verifier::delegated_access(&supervisor.data_home, &f.scope).unwrap();
    let policies = PolicyStore::new(&supervisor.data_home);
    let revision = policies.read_existing(&f.scope).unwrap().revision;
    policies
        .update_existing(&f.scope, revision, LocalAccessLevel::FullLocal, &now_iso())
        .unwrap();
    let hooks = supervisor.data_home.join("hooks");
    fs::create_dir_all(&hooks).unwrap();
    fs::write(
        hooks.join("hooks.json"),
        json!({"hooks":{"PreToolUse":[
            {"id":"review-shell", "command":r#"printf '%s\n' '{"decision":"ask"}'"#,
             "match":{"capabilityId":"local.shell.exec"}}
        ]}})
        .to_string(),
    )
    .unwrap();

    let mut request = f.request("auto", None, None);
    request.required_capabilities.push("shell".into());
    let session = supervisor.spawn_session(request, true).unwrap();
    supervisor.promote_queued(&f.scope, true).unwrap();
    let server = start_mock_server(vec![Box::new(|_| {
        sse_tool_call("hook-pwd", "bash", &json!({"command":"pwd"}))
    })]);
    let mut permission = CaptureApproval::default();
    let result = f
        .host
        .run_promoted_session(
            &f.scope,
            &session.session_id,
            &mock_model(&server.endpoint),
            None,
            &mut permission,
            6,
            &CancellationToken::new(),
        )
        .await;
    let Err(error) = result else {
        panic!("The runtime admitted an unconfined hook in a managed worktree");
    };
    assert_eq!(error.code, "unconfined_hooks_require_separate_authority");
    assert!(permission.0.is_empty());
}

#[tokio::test]
async fn adr187_bot_upgrade_does_not_approve_or_invalidate_a_pending_worktree_decision() {
    use peer_runtime::session_host::LocalPermissionDecision;
    struct ChangeAccess<'a> {
        store: PolicyStore,
        scope: &'a str,
        pending: Option<Value>,
    }
    impl PermissionInput for ChangeAccess<'_> {
        fn decide<'a>(
            &'a mut self,
            prompt: Value,
            _cancel: &'a CancellationToken,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = LocalPermissionDecision> + 'a>>
        {
            let revision = self.store.read_existing(self.scope).unwrap().revision;
            self.store
                .update_existing(
                    self.scope,
                    revision,
                    LocalAccessLevel::FullLocal,
                    &now_iso(),
                )
                .unwrap();
            self.pending = Some(prompt["approval"].clone());
            Box::pin(async {
                // Give the live policy watcher time to observe the change.
                tokio::time::sleep(std::time::Duration::from_millis(180)).await;
                LocalPermissionDecision::Deny
            })
        }
    }

    let f = Fixture::new();
    init(f.workspace.path());
    let supervisor = f.host.supervisor();
    let mut request = f.request("auto", None, None);
    request.required_capabilities.push("shell".into());
    let session = supervisor.spawn_session(request, true).unwrap();
    supervisor.promote_queued(&f.scope, true).unwrap();
    let server = start_mock_server(vec![Box::new(|_| {
        sse_tool_call("pending", "bash", &json!({"command":"echo pending"}))
    })]);
    let mut permission = ChangeAccess {
        store: PolicyStore::new(&supervisor.data_home),
        scope: &f.scope,
        pending: None,
    };
    let _ = f
        .host
        .run_promoted_session(
            &f.scope,
            &session.session_id,
            &mock_model(&server.endpoint),
            None,
            &mut permission,
            6,
            &CancellationToken::new(),
        )
        .await;
    let original = permission.pending.expect("Ask policy opened a review");
    let rows = ApprovalStore::new(&supervisor.data_home)
        .list(None, None)
        .unwrap();
    let settled = rows
        .iter()
        .find(|row| row["approvalId"] == original["approvalId"])
        .unwrap();
    assert_eq!(settled["state"], "denied");
    assert_eq!(settled["decisionReason"], "local_user_denied");
    let policy = &settled["policyRevision"];
    assert_eq!(*policy, original["policyRevision"]);
    assert!(policy.as_str().unwrap().starts_with("task:"));
}

#[tokio::test]
async fn adr144_restart_preserves_in_progress_merge_and_claims_until_rollback_is_observed() {
    let f = Fixture::new();
    let repo = f.workspace.path();
    init(repo);
    let baseline = frozen_remote(repo);
    fs::write(repo.join("file"), "target").unwrap();
    git(repo, &["add", "file"]);
    let before = commit(repo, "target");
    let (summary, mut plan) = f.spawn("auto", None, Some(&baseline));
    let incoming = worker_commit(&plan);
    reviewed(&f, &mut plan);
    let supervisor = f.host.supervisor();
    let handle = supervisor
        .worktree_handle_from_plan(&plan, true)
        .unwrap()
        .unwrap();
    let common = GoalWorktreeAdapter::canonical_common(&handle).unwrap();
    supervisor
        .begin_worktree_operation(
            &mut plan,
            common,
            WorktreeAction::Handoff {
                merge: MergeIntent {
                    before: before.clone(),
                    incoming: incoming.clone(),
                },
            },
        )
        .unwrap();
    assert!(
        supervisor
            .admit_worktree_operation(&mut plan, &[&handle.worktree_path, &handle.repository_root])
            .unwrap()
    );
    let merge = std::process::Command::new("git")
        .current_dir(repo)
        .args(["merge", "--no-edit", &incoming])
        .status()
        .unwrap();
    assert!(!merge.success());
    assert!(repo.join(".git/MERGE_HEAD").is_file());

    let reopened = SessionSupervisor::new(&supervisor.data_home, None);
    f.renew_lease();
    reopened
        .recover_workspace(&f.scope, &CancellationToken::new(), true)
        .await
        .unwrap();
    let mut held = reopened.read_plan(&summary.plan_id).unwrap();
    assert_eq!(held["deliveryHandoff"]["status"], "reconciling");
    assert!(handle.worktree_path.exists());
    assert_eq!(git(repo, &["rev-parse", "HEAD"]), before);
    assert!(repo.join(".git/MERGE_HEAD").is_file());
    let store = ExecutionResourceStore::open_existing(&supervisor.data_home).unwrap();
    let claims = store.snapshot().unwrap();
    assert_eq!(claims.len(), 3);
    assert!(claims.iter().all(|claim| claim["state"] == "reconciling"));
    assert_eq!(
        reopened
            .discard_worktree(&f.scope, &summary.session_id, true)
            .unwrap_err()
            .code,
        "worktree_cleanup_reconciliation_required"
    );

    // The host only resolves unchanged once there is a durable proof that
    // the original merge process stopped. This simulates a failed abort that
    // returned to its owner and a later authorized, successful manual abort.
    held["worktreeOperation"]["mergeProcessStopped"] = json!(true);
    reopened.save_plan_json(&held).unwrap();
    git(repo, &["merge", "--abort"]);
    f.renew_lease();
    reopened
        .recover_workspace(&f.scope, &CancellationToken::new(), true)
        .await
        .unwrap();
    let recovered = reopened.read_plan(&summary.plan_id).unwrap();
    assert_eq!(recovered["deliveryHandoff"]["reason"], "merge_rolled_back");
    assert!(recovered["worktreeOperation"].is_null());
    assert!(store.snapshot().unwrap().is_empty());
    assert_eq!(git(repo, &["status", "--porcelain"]), "");
    assert!(handle.worktree_path.exists());
}

#[tokio::test]
async fn adr144_user_controls_reconcile_interrupted_writes_after_git_settles() {
    let f = Fixture::new();
    init(f.workspace.path());
    let supervisor = f.host.supervisor();
    let mut interrupted = Vec::new();
    for dirty in [true, false] {
        let (summary, mut plan) = f.spawn("auto", None, None);
        let root = tree(&plan["deliveryBinding"]).to_owned();
        // A crash can leave a precreated worker conversation without a run.
        let worker = f
            .host
            .conversations()
            .create_with_model(
                &NewConversation {
                    title: "Precreated worker",
                    workspace_path: root.to_str(),
                    mode: "chat",
                    created_at: &now_iso(),
                },
                None,
                None,
            )
            .unwrap();
        plan["delegationOrigin"]["workerConversationId"] = worker["id"].clone();
        plan["status"] = json!("executing");
        plan["delegationOrigin"]["phase"] = json!("running");
        supervisor.save_plan_json(&plan).unwrap();
        if dirty {
            fs::write(root.join("saved-later"), "preserve my work").unwrap();
        }
        interrupted.push((summary, root));
    }
    let reopened = SessionSupervisor::new(&supervisor.data_home, None);
    f.renew_lease();
    reopened
        .recover_workspace(&f.scope, &CancellationToken::new(), true)
        .await
        .unwrap();
    for (summary, _) in &interrupted {
        let plan = reopened.read_plan(&summary.plan_id).unwrap();
        assert_eq!(
            plan["runner"]["blockedReason"],
            WORKTREE_WRITE_RECONCILIATION
        );
        assert_eq!(reopened.summarize(&plan).status, "paused");
    }
    let (writer, root) = &interrupted[0];
    let resume = || {
        f.host
            .resume_session_with_anchor(&f.scope, &writer.session_id, "repair-restart")
    };
    assert_eq!(resume().unwrap_err().code, WORKTREE_WRITE_RECONCILIATION);
    assert_eq!(
        reopened
            .discard_worktree(&f.scope, &writer.session_id, true)
            .unwrap_err()
            .code,
        WORKTREE_WRITE_RECONCILIATION
    );
    assert_eq!(
        fs::read(root.join("saved-later")).unwrap(),
        b"preserve my work"
    );
    assert!(reopened.read_plan(&writer.plan_id).unwrap()["delegationOrigin"]["lastResumeAnchorMessageId"].is_null());

    git(root, &["add", "saved-later"]);
    let saved = commit(root, "Save interrupted work");
    let mut resources = ExecutionResourceStore::open_or_initialize(&supervisor.data_home).unwrap();
    let scope = peer_store::checkout_write_scope(root).unwrap();
    let peer_store::ResourceAcquire::Acquired(claim) = resources
        .acquire_owned(
            peer_protocol::ExecutionResourceOwner::DirectTurn {
                workspace_id: "other-workspace".into(),
                conversation_id: "other-bot".into(),
                turn_id: "active-turn".into(),
                tool_call_id: "active-call".into(),
                host_epoch: "active-host".into(),
            },
            &[scope],
            None,
            &now_iso(),
        )
        .unwrap()
    else {
        panic!("expected an uncontested worktree");
    };
    assert_eq!(resume().unwrap_err().code, WORKTREE_WRITE_RECONCILIATION);
    resources.finish_owned(&claim, &now_iso()).unwrap();
    f.renew_lease();
    assert_eq!(resume().unwrap()["status"], "queued");
    assert_eq!(resume().unwrap()["status"], "queued");
    let mut recovered = reopened.read_plan(&writer.plan_id).unwrap();
    assert_eq!(recovered["worktreeWriteRecovery"]["disposition"], "resume");
    assert_eq!(
        recovered["worktreeWriteRecovery"]["continuedFromCheckpoint"],
        false
    );
    assert!(recovered["runner"]["blockedReason"].is_null());
    assert_ne!(
        recovered["delegationOrigin"]["executionGeneration"],
        recovered["worktreeWriteRecovery"]["priorExecutionGeneration"]
    );
    assert!(reopened.check_execution_isolation(&mut recovered).is_ok());
    assert_eq!(git(root, &["rev-parse", "HEAD"]), saved);

    let (discarded, discarded_root) = &interrupted[1];
    assert!(
        reopened
            .discard_worktree(&f.scope, &discarded.session_id, true)
            .unwrap()
    );
    assert!(!discarded_root.exists());
    let plan = reopened.read_plan(&discarded.plan_id).unwrap();
    assert_eq!(plan["status"], "cancelled");
    assert_eq!(plan["worktreeWriteRecovery"]["disposition"], "discard");
    assert_eq!(plan["worktreeCleanup"]["status"], "cleaned");

    f.renew_lease();
    f.host.supervisor().promote_queued(&f.scope, true).unwrap();
    let promoted = reopened.read_plan(&writer.plan_id).unwrap();
    assert_eq!(promoted["delegationOrigin"]["phase"], "running");
    let model = start_mock_server(vec![
        Box::new(|_| {
            sse_tool_call(
                "write-after-recovery",
                "write_file",
                &json!({"path":"resumed","content":"resumed after recovery"}),
            )
        }),
        Box::new(|_| sse_text("Resumed and wrote to the recovered task worktree.")),
    ]);
    let episode = f
        .host
        .run_promoted_session(
            &f.scope,
            &writer.session_id,
            &mock_model(&model.endpoint),
            None,
            &mut AutoAllowPermission,
            8,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(episode.status, "completed", "{:?}", episode.stop);
    assert_eq!(
        fs::read(root.join("resumed")).unwrap(),
        b"resumed after recovery"
    );
    assert_eq!(git(root, &["rev-parse", "HEAD"]), saved);
}

#[tokio::test]
async fn adr144_repaired_merge_conflict_enters_a_fresh_handoff_card_and_approval() {
    repaired_handoff(false).await;
}

#[tokio::test]
async fn adr144_target_tip_change_cannot_start_conflict_repair() {
    repaired_handoff(true).await;
}

async fn repaired_handoff(tip_changed: bool) {
    let f = Fixture::new();
    let mut profile = f.host.profiles().read(&f.scope).unwrap();
    profile.acceptance_policy = Some("confirm".into());
    profile.auto_handoff_on_policy_accept = tip_changed;
    f.host.profiles().save(profile).unwrap();
    let repo = f.workspace.path();
    init(repo);
    let supervisor = f.host.supervisor();
    let mut request = f.request("auto", None, None);
    if !tip_changed {
        let baseline = frozen_remote(repo);
        fs::write(repo.join("file"), "worker target").unwrap();
        git(repo, &["add", "file"]);
        commit(repo, "target");
        request.base_ref = Some(baseline);
    }
    f.renew_lease();
    let summary = supervisor.spawn_session(request, true).unwrap();
    let mut plan = supervisor.read_plan(&summary.plan_id).unwrap();
    let bound_tip = plan["deliveryBinding"]["expectedTargetTip"].clone();
    let original = worker_commit(&plan);
    reviewed(&f, &mut plan);
    let (target, stopped_reason) = if tip_changed {
        fs::write(repo.join("target-only"), "new target content").unwrap();
        git(repo, &["add", "target-only"]);
        (
            commit(repo, "advance target after review"),
            "target_tip_changed",
        )
    } else {
        (git(repo, &["rev-parse", "HEAD"]), "merge_conflict")
    };
    let answer_id = |plan: &Value, conflict| {
        let handoff = &plan["deliveryHandoff"];
        let question = crate::acceptance::handoff_question_id(
            plan["resultAcceptance"]["acceptedAt"].as_str().unwrap(),
            conflict,
            handoff["updatedAt"].as_str(),
            handoff["commitSha"].as_str(),
            handoff["stoppedReason"].as_str(),
        );
        format!("card:question:{}:{question}", summary.session_id)
    };
    let answer = |id: &str, action: &str| {
        f.renew_lease();
        let request = serde_json::from_value(json!({
            "workspaceId":f.scope,"sessionId":summary.session_id,
            "questionId":id.rsplit(':').next().unwrap(),"cardId":id,
            "action":action,"operationId":uuid::Uuid::new_v4().to_string(),
        }))
        .unwrap();
        f.host.act_handoff_card(&request)
    };
    let first = answer(&answer_id(&plan, false), "merge_now");
    assert_eq!(first["reason"], stopped_reason, "{first}");
    let stopped = supervisor.read_plan(&summary.plan_id).unwrap();
    assert_eq!(stopped["deliveryBinding"]["expectedTargetTip"], bound_tip);
    assert!(stopped["delegationOrigin"]["handoffAuthorizedAt"].is_string());
    let stale = answer_id(&stopped, !tip_changed);
    if tip_changed {
        assert_eq!(
            answer(&stale, "resolve_conflict_in_task")["reason"],
            "HANDOFF_ACTION_NOT_ALLOWED"
        );
        assert_eq!(
            answer(&stale, "recheck_target")["reason"],
            "target_tip_changed"
        );
        assert_eq!(git(repo, &["rev-parse", "HEAD"]), target);
        return;
    }
    assert_eq!(first["conflictFiles"], json!(["file"]));
    assert_eq!(first["conflictFilesTotal"], 1);
    assert_eq!(first["conflictFilesTruncated"], false);
    assert_eq!(
        answer(&stale, "resolve_conflict_in_task")["status"],
        "repairing"
    );
    let repairing = supervisor.read_plan(&summary.plan_id).unwrap();
    assert!(repairing["delegationOrigin"]["handoffAuthorizedAt"].is_null());
    assert!(repairing["deliveryReview"].is_null());
    assert!(repairing["deliveryHandoff"].is_null());
    assert_eq!(
        repairing["handoffRepair"]["priorHandoff"]["stoppedReason"],
        stopped_reason
    );
    assert_eq!(repairing["deliveryBinding"]["expectedTargetTip"], bound_tip);

    let root = tree(&repairing["deliveryBinding"]);
    let mut responses: Vec<ScriptHandler> = Vec::new();
    assert_eq!(repairing["handoffRepair"]["targetTip"], target);
    let target_commit = target.clone();
    fs::write(root.join("file"), "worker target").unwrap();
    responses.push(Box::new(move |req| {
        assert!(req.to_string().contains(&target_commit));
        sse_tool_call(
            "repair-files",
            "write_file",
            &json!({"path":"delivered","content":"resolution"}),
        )
    }));
    responses.push(Box::new(|req| {
        assert!(req.to_string().contains("用户要求解决合回问题"));
        sse_tool_call(
            "repair-commit",
            "commit_task_changes",
            &json!({"paths":["file","delivered"],"message":"Preserve target and finish repair"}),
        )
    }));
    responses.push(Box::new(|_| sse_text("Committed and repaired the merge.")));
    let model = start_mock_server(responses);
    let episode = f
        .host
        .run_promoted_session(
            &f.scope,
            &summary.session_id,
            &mock_model(&model.endpoint),
            None,
            &mut AutoAllowPermission,
            8,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        episode.status, "completed",
        "{:?} {:?}",
        episode.stop, episode.failure_detail
    );
    let repaired = supervisor.read_plan(&summary.plan_id).unwrap();
    assert!(repaired["deliveryHandoff"].is_null());
    assert!(repaired["resultAcceptance"].is_null());
    let new_head = repaired["deliveryReview"]["snapshot"]["taskHead"]
        .as_str()
        .unwrap_or_else(|| panic!("delivery review missing after repair: {repaired}"));
    assert_ne!(new_head, original);
    assert_eq!(git(repo, &["rev-parse", "HEAD"]), target);
    assert_eq!(repaired["deliveryReview"]["snapshot"]["targetTip"], target);
    assert_eq!(repaired["deliveryBinding"]["expectedTargetTip"], target);

    f.renew_lease();
    let decision = f
        .host
        .confirm_session_result(&f.scope, &summary.session_id, Some("passed"))
        .unwrap();
    assert_eq!(decision.accepted_by.as_deref(), Some("user"));
    let awaiting = supervisor.read_plan(&summary.plan_id).unwrap();
    assert!(awaiting["delegationOrigin"]["handoffAuthorizedAt"].is_null());
    assert_eq!(git(repo, &["rev-parse", "HEAD"]), target);
    assert_eq!(answer(&stale, "resolve_conflict_in_task")["handled"], false);
    let handed_off = answer(&answer_id(&awaiting, false), "merge_now");
    assert_eq!(handed_off["status"], "delivered");
    assert_eq!(fs::read(repo.join("delivered")).unwrap(), b"resolution");
    let delivered = supervisor.read_plan(&summary.plan_id).unwrap();
    assert_eq!(
        delivered["delegationOrigin"]["handoffAuthorizedTargetTip"],
        target
    );
    assert_eq!(delivered["deliveryHandoff"]["targetTip"], target);
}

#[tokio::test]
async fn adr156_precommit_rejects_secret_without_changing_index_or_ref() {
    let f = Fixture::new();
    init(f.workspace.path());
    let (summary, plan) = f.spawn("auto", None, None);
    let supervisor = f.host.supervisor();
    let worktree = tree(&plan["deliveryBinding"]);
    let head = git(worktree, &["rev-parse", "HEAD"]);
    let git_dir = git(worktree, &["rev-parse", "--absolute-git-dir"]);
    let index = Path::new(&git_dir).join("index");
    let original_index = fs::read(&index).unwrap();
    let synthetic_secret = "-----BEGIN PRIVATE KEY-----\nfixture\n";
    fs::write(worktree.join("file"), synthetic_secret).unwrap();
    let secret_oid = git(worktree, &["hash-object", "file"]);
    supervisor.promote_queued(&f.scope, true).unwrap();
    let server = start_mock_server(vec![
        Box::new(|_| {
            sse_tool_call(
                "commit-secret",
                "commit_task_changes",
                &json!({"paths":["file"],"message":"fixture commit"}),
            )
        }),
        Box::new(|_| sse_text("The rejected commit left the working tree available for repair.")),
    ]);
    let run = f
        .host
        .run_promoted_session(
            &f.scope,
            &summary.session_id,
            &mock_model(&server.endpoint),
            None,
            &mut AutoAllowPermission,
            6,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(run.status, "completed", "{:?}", run.stop);
    assert_eq!(git(worktree, &["rev-parse", "HEAD"]), head);
    assert_eq!(fs::read(&index).unwrap(), original_index);
    let published = std::process::Command::new("git")
        .current_dir(worktree)
        .args(["cat-file", "-e", &secret_oid])
        .output()
        .unwrap();
    assert!(
        !published.status.success(),
        "rejected secret escaped private Git objects"
    );
    assert!(!index.with_extension("lock").exists());
    assert_eq!(
        fs::read_to_string(worktree.join("file")).unwrap(),
        synthetic_secret
    );
    let worker = supervisor.read_plan(&summary.plan_id).unwrap();
    let cid = worker["delegationOrigin"]["workerConversationId"]
        .as_str()
        .unwrap();
    let messages = crate::read_full_conversation_messages(f.host.conversations(), cid).unwrap();
    let result = messages
        .iter()
        .flat_map(|row| row["segments"].as_array().into_iter().flatten())
        .find(|segment| segment["tool"] == "commit_task_changes")
        .map(|segment| &segment["result"])
        .unwrap();
    assert_eq!(result["error"]["code"], "lifecycle_hook_denied");
    assert_eq!(result["evidence"]["dispatchOutcome"], "not_dispatched");
}

#[test]
fn adr156_prehandoff_denies_reviewed_secret_and_keeps_the_task_worktree() {
    let f = Fixture::new();
    let repo = f.workspace.path();
    let base = init(repo);
    let (summary, mut plan) = f.spawn("auto", None, None);
    let worktree = tree(&plan["deliveryBinding"]).to_owned();
    fs::write(
        worktree.join("file"),
        "worker\n-----BEGIN PRIVATE KEY-----\n",
    )
    .unwrap();
    git(&worktree, &["add", "file"]);
    let task = commit(&worktree, "worker change");
    reviewed(&f, &mut plan);
    let supervisor = f.host.supervisor();
    let outcome = supervisor
        .handoff_worktree(&f.scope, &summary.session_id, true)
        .unwrap();
    assert_eq!(stopped_reason(outcome), "lifecycle_hook_denied");
    assert_eq!(git(repo, &["rev-parse", "HEAD"]), base);
    assert_eq!(git(&worktree, &["rev-parse", "HEAD"]), task);
    assert!(worktree.is_dir());
    let plan = supervisor.read_plan(&summary.plan_id).unwrap();
    assert!(plan["worktreeOperation"].is_null());
    assert_ne!(plan["deliveryHandoff"]["status"], "delivered");
}

#[tokio::test]
async fn adr156_post_tool_blocks_output_and_preserves_observed_result() {
    let f = Fixture::new();
    init(f.workspace.path());
    let (summary, plan) = f.spawn("auto", None, None);
    let supervisor = f.host.supervisor();
    let worktree = tree(&plan["deliveryBinding"]);
    let marker = "-----BEGIN PRIVATE KEY-----";
    fs::write(worktree.join("file"), marker).unwrap();
    supervisor.promote_queued(&f.scope, true).unwrap();
    let server = start_mock_server(vec![Box::new(|_| {
        sse_tool_call("read-secret", "read_file", &json!({"path":"file"}))
    })]);
    let outcome = f
        .host
        .run_promoted_session(
            &f.scope,
            &summary.session_id,
            &mock_model(&server.endpoint),
            None,
            &mut AutoAllowPermission,
            6,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.status, "failed", "{:?}", outcome.stop);
    assert_eq!(outcome.stop["error"], "post_hook_blocked");
    let worker = supervisor.read_plan(&summary.plan_id).unwrap();
    let cid = worker["delegationOrigin"]["workerConversationId"]
        .as_str()
        .unwrap();
    let messages = crate::read_full_conversation_messages(f.host.conversations(), cid).unwrap();
    assert!(!json!(messages).to_string().contains(marker));
    let result = messages
        .iter()
        .flat_map(|row| row["segments"].as_array().into_iter().flatten())
        .find(|segment| segment["tool"] == "read_file")
        .map(|segment| &segment["result"])
        .unwrap();
    assert_eq!(result["status"], "success");
    assert_eq!(result["output"]["kind"], "post_hook_blocked");
    let root = supervisor.data_home.join("runtime-sandbox-receipts");
    let contains_settlement = fs::read_dir(root).unwrap().flatten().any(|run| {
        fs::read_dir(run.path()).unwrap().flatten().any(|file| {
            file.file_name().to_string_lossy().starts_with("settled-")
                && fs::read_to_string(file.path()).unwrap().contains(marker)
        })
    });
    assert!(contains_settlement);
}

#[test]
fn adr160_multi_repo_preview_protects_main_dirty_drift_and_binding() {
    use crate::worktree::workbench::Tree;
    let f = Fixture::new();
    for name in ["app", "lib"] {
        let repo = f.workspace.path().join(name);
        fs::create_dir(&repo).unwrap();
        init(&repo);
    }
    let supervisor = f.host.supervisor();
    let (summary, mut plan) = f.spawn("worktree", Some("app"), None);
    let path = tree(&plan["deliveryBinding"]).to_path_buf();
    let live = supervisor.cleanup_snapshot(&plan).unwrap();
    assert_eq!(live["decision"], "blocked");
    supervisor
        .control_session(&f.scope, &summary.session_id, "cancel", "fixture", true)
        .unwrap();
    plan = supervisor.read_plan(&summary.plan_id).unwrap();
    let clean = supervisor.cleanup_snapshot(&plan).unwrap();
    assert_eq!(clean["decision"], "remove", "{clean}");
    let managed = Tree {
        plan: plan.clone(),
        binding: supervisor.index_binding(&plan).unwrap().unwrap(),
    };
    let preview = supervisor
        .preview_tree(&f.scope, "owner", 1, &managed, "safe")
        .unwrap();
    let request = json!({"worktreeId":managed.binding.id,"previewId":preview["previewId"],"expectedVersion":managed.binding.version});
    let snapshots = supervisor.cleanup_previews.lock().unwrap();
    assert!(snapshots.get(&f.scope, "other", 1, &request).is_err());
    assert!(snapshots.get(&f.scope, "owner", 2, &request).is_err());
    assert_eq!(
        snapshots
            .get(&f.scope, "owner", 1, &request)
            .unwrap()
            .snapshot,
        clean
    );
    drop(snapshots);
    fs::write(path.join("file"), "uncommitted").unwrap();
    let dirty = supervisor.cleanup_snapshot(&plan).unwrap();
    assert_eq!(dirty["decision"], "blocked");
    fs::write(path.join("file"), "changed again").unwrap();
    assert_ne!(dirty, supervisor.cleanup_snapshot(&plan).unwrap());
    let mut protected = plan.clone();
    protected["deliveryBinding"]["targetBranch"] = plan["deliveryBinding"]["branch"].clone();
    assert_eq!(
        supervisor.cleanup_snapshot(&protected).unwrap()["decision"],
        "blocked"
    );
    let mut main = plan.clone();
    main["deliveryBinding"]["worktreePath"] = plan["deliveryBinding"]["repoRoot"].clone();
    assert_eq!(
        supervisor.cleanup_snapshot(&main).unwrap()["decision"],
        "blocked"
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(f.workspace.path(), path.join("unexpected")).unwrap();
        assert_eq!(
            supervisor.cleanup_snapshot(&plan).unwrap()["decision"],
            "blocked"
        );
    }
    assert_eq!(
        fs::read_to_string(f.workspace.path().join("app/file")).unwrap(),
        "initial"
    );
}

#[test]
fn adr160_cleanup_revalidates_under_claim_and_recovers_by_operation_id() {
    use crate::worktree::workbench::Tree;
    for force in [false, true] {
        let f = Fixture::new();
        init(f.workspace.path());
        let sup = f.host.supervisor();
        let ws = &f.scope;
        crate::verifier::delegated_access(&sup.data_home, ws).unwrap();
        let revision = PolicyStore::new(&sup.data_home)
            .read_existing(ws)
            .unwrap()
            .revision;
        let (summary, plan) = f.spawn("worktree", None, None);
        let path = tree(&plan["deliveryBinding"]).to_owned();
        let branch = plan["deliveryBinding"]["branch"].as_str().unwrap();
        sup.control_session(ws, &summary.session_id, "cancel", "fixture", true)
            .unwrap();
        f.renew_lease();
        let mut managed = Tree {
            plan: sup.read_plan(&summary.plan_id).unwrap(),
            binding: sup.index_binding(&plan).unwrap().unwrap(),
        };
        let preview = |t: &Tree| {
            let preview = sup.preview_tree(ws, "owner", revision, t, "safe").unwrap();
            json!({"worktreeId":t.binding.id,"previewId":preview["previewId"],"expectedVersion":t.binding.version,"force":force})
        };
        let clean = |p: &Value, op: &str| sup.clean_tree(ws, "owner", revision, p, op);
        let original = preview(&managed);
        fs::write(path.join("file"), "worker").unwrap();
        assert_eq!(
            clean(&original, "workbench-stale").unwrap_err().code,
            "VERSION_CONFLICT"
        );
        assert!(path.exists());
        if !force {
            let blocked = clean(&preview(&managed), "workbench-dirty").unwrap();
            assert_eq!(blocked["targets"][0]["status"], "blocked");
            git(&path, &["add", "file"]);
            let tip = commit(&path, "work");
            assert_eq!(
                sup.cleanup_snapshot(&managed.plan).unwrap()["reasons"],
                json!(["unmerged_commits"])
            );
            git(
                f.workspace.path(),
                &[
                    "merge",
                    "--no-ff",
                    "-s",
                    "ours",
                    "-m",
                    "retain target",
                    &tip,
                ],
            );
        }
        let request = preview(&managed);
        f.renew_lease();
        managed.edit_ref(&sup.data_home,ws,&json!({"expectedVersion":managed.binding.version,"kind":"url","url":"https://example.org"}),true).unwrap();
        managed.binding = sup.index_binding(&plan).unwrap().unwrap();
        assert_eq!(
            clean(&request, "workbench-version").unwrap_err().code,
            "VERSION_CONFLICT"
        );
        let op = "workbench-replay";
        let result = clean(&preview(&managed), op).unwrap();
        assert_eq!(result["targets"][0]["status"], "removed");
        assert_eq!(result["targets"][0]["branchDeleted"], false);
        assert!(!path.exists());
        assert!(git(f.workspace.path(), &["branch", "--list", branch]).contains(branch));
        assert_eq!(
            fs::read_to_string(f.workspace.path().join("file")).unwrap(),
            "initial"
        );
        let mut interrupted = sup.read_plan(&summary.plan_id).unwrap();
        interrupted["worktreeOperation"] = interrupted["worktreeOperationHistory"]
            .as_array_mut()
            .unwrap()
            .pop()
            .unwrap();
        sup.write_plan(&interrupted).unwrap();
        assert_eq!(
            sup.recover_tree_result(ws, op, &managed.binding.id)
                .unwrap()["targets"][0]["status"],
            "removed"
        );
        assert!(
            sup.recover_tree_result(ws, "workbench-other", &managed.binding.id)
                .is_err()
        );
    }
}

#[test]
fn handoff_dirty_recheck_is_read_only_and_requires_fresh_confirmation() {
    let f = Fixture::new();
    let repo = f.workspace.path();
    let original = init(repo);
    let (summary, mut plan) = f.spawn("auto", None, None);
    let candidate = worker_commit(&plan);
    reviewed(&f, &mut plan);
    let act = |action: &str, id: &str| {
        let plan = f.host.supervisor().read_plan(&summary.plan_id).unwrap();
        let fact = crate::acceptance::build_handoff_fact(&plan, &summary.session_id).unwrap();
        let request=serde_json::from_value(json!({"workspaceId":f.scope,"sessionId":summary.session_id,
           "questionId":fact.question_id,"cardId":format!("card:question:{}:{}",summary.session_id,fact.question_id),"action":action,"operationId":id})).unwrap();
        f.host.act_handoff_card(&request)
    };
    fs::write(repo.join("new"), "local").unwrap();
    let stopped = act("merge_now", "first");
    assert_eq!(stopped["dirtySummary"]["untrackedCount"], 1);
    assert!(stopped["repoId"].is_string());
    assert_eq!(stopped["targetTip"], original);
    assert_eq!(stopped["baseCommit"], original);
    fs::remove_file(repo.join("new")).unwrap();
    let ready = act("recheck_target", "check");
    assert_eq!(ready["status"], "ready", "{ready}");
    let refreshed = f.host.supervisor().read_plan(&summary.plan_id).unwrap();
    assert!(refreshed["delegationOrigin"]["handoffAuthorizedAt"].is_null());
    assert_eq!(git(repo, &["rev-parse", "HEAD"]), original);
    assert_eq!(act("merge_now", "approved")["status"], "delivered");
    assert_eq!(git(repo, &["rev-parse", "HEAD"]), candidate);
}

#[test]
fn adr160_delivered_preview_preserves_head_and_protects_real_edits() {
    for scenario in [
        "build",
        "untracked",
        "tracked",
        "unmerged",
        "detached",
        "missing",
    ] {
        let f = Fixture::new();
        let repo = f.workspace.path();
        init(repo);
        fs::write(repo.join(".gitignore"), "target/\ndist/\n").unwrap();
        git(repo, &["add", ".gitignore"]);
        commit(repo, "ignore build output");
        let (summary, mut plan) = f.spawn("worktree", None, None);
        worker_commit(&plan);
        let sup = f.host.supervisor();
        let ws = &f.scope;
        crate::verifier::delegated_access(&sup.data_home, ws).unwrap();
        let revision = PolicyStore::new(&sup.data_home)
            .read_existing(ws)
            .unwrap()
            .revision;
        reviewed(&f, &mut plan);
        assert!(matches!(
            sup.handoff_worktree(ws, &summary.session_id, true).unwrap(),
            HandoffOutcome::Merged { .. }
        ));
        let path = tree(&plan["deliveryBinding"]);
        for file in ["target/debug/build.out", "dist/bundle.js"] {
            let file = path.join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "built").unwrap();
        }
        let reason = match scenario {
            "tracked" => {
                fs::write(path.join("file"), "changed").unwrap();
                "dirty_tracked"
            }
            "untracked" => {
                fs::write(path.join("scratch-untracked.rs"), "scratch").unwrap();
                "untracked_files"
            }
            "detached" => {
                git(path, &["checkout", "--detach"]);
                "ISOLATION_BLOCKED"
            }
            "unmerged" => {
                commit(path, "new work");
                "unmerged_commits"
            }
            _ => "",
        };
        let head = git(path, &["rev-parse", "HEAD"]);
        if scenario == "missing" {
            remove_dir_all_settled(path);
        }
        f.renew_lease();
        let binding = sup.index_binding(&plan).unwrap().unwrap();
        let call = |method, p: Value| {
            f.host
                .owner_workbench(ws, revision, method, &p)
                .unwrap_or_else(|err| {
                    panic!("scenario={scenario} method={method} params={p} failed: {err}")
                })
        };
        let args = json!({"worktreeId":binding.id});
        let preview = call("project.worktree.cleanup_preview", args.clone());
        let t = &preview["targets"][0];
        assert_eq!(head.len(), 40);
        assert_eq!(t["head"], head, "{preview}");
        assert_eq!(call("project.worktree.get", args)["worktree"]["head"], head);
        if matches!(scenario, "detached" | "missing") {
            assert_eq!(t["decision"], "blocked");
            continue;
        }
        assert_eq!(t["ignoredFilesCount"], 2);
        if !reason.is_empty() {
            assert_eq!(t["decision"], "blocked");
            assert!(
                t["reasons"].as_array().unwrap().contains(&json!(reason)),
                "{preview}"
            );
            assert_eq!(t["willRemoveIgnoredFiles"], false);
            continue;
        }
        assert_eq!(t["decision"], "remove", "{preview}");
        assert_eq!(t["reasons"], json!([]));
        assert_eq!(t["willRemoveIgnoredFiles"], true);
        assert!(uuid::Uuid::parse_str(preview["previewId"].as_str().unwrap()).is_ok());
        assert!(
            chrono::DateTime::parse_from_rfc3339(preview["expiresAt"].as_str().unwrap()).unwrap()
                > chrono::Utc::now()
        );
        let strict = call(
            "project.worktree.cleanup_preview",
            json!({"worktreeId":binding.id,"policy":"strict_no_ignored"}),
        );
        assert_eq!(strict["targets"][0]["suggestedPolicy"], "safe");
        assert_eq!(strict["targets"][0]["decision"], "blocked");
        let changed = path.join("dist/changed.js");
        fs::write(&changed, "added after preview").unwrap();
        let stale = f
            .host
            .owner_workbench(
                ws,
                revision,
                "project.worktree.cleanup_run",
                &json!({"worktreeId":binding.id,"expectedVersion":binding.version,"previewId":preview["previewId"],"operationId":"stale-439"}),
            )
            .unwrap_err();
        assert_eq!(
            stale["code"], "VERSION_CONFLICT",
            "scenario={scenario}: {stale}"
        );
        assert!(changed.exists());
        remove_file_settled(&changed);
        let fresh = call(
            "project.worktree.cleanup_preview",
            json!({"worktreeId":binding.id}),
        );
        assert_eq!(fresh["targets"][0]["ignoredFilesCount"], 2, "{fresh}");
        let result = call(
            "project.worktree.cleanup_run",
            json!({"worktreeId":binding.id,"expectedVersion":binding.version,"previewId":fresh["previewId"],"operationId":"apply-439"}),
        );
        assert_eq!(result["targets"][0]["status"], "removed");
        assert!(!path.exists());
    }
}

#[test]
fn adr160_owner_workbench_refreshes_expired_own_writer_lease_and_rejects_other_owner() {
    let seed_delivered_build = |f: &Fixture| {
        let repo = f.workspace.path();
        init(repo);
        fs::write(repo.join(".gitignore"), "target/\ndist/\n").unwrap();
        git(repo, &["add", ".gitignore"]);
        commit(repo, "ignore build output");
        let (summary, mut plan) = f.spawn("worktree", None, None);
        worker_commit(&plan);
        let sup = f.host.supervisor();
        let ws = f.scope.as_str();
        crate::verifier::delegated_access(&sup.data_home, ws).unwrap();
        let revision = PolicyStore::new(&sup.data_home)
            .read_existing(ws)
            .unwrap()
            .revision;
        reviewed(f, &mut plan);
        assert!(matches!(
            sup.handoff_worktree(ws, &summary.session_id, true).unwrap(),
            HandoffOutcome::Merged { .. }
        ));
        let path = tree(&plan["deliveryBinding"]).to_owned();
        for file in ["target/debug/build.out", "dist/bundle.js"] {
            let file = path.join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "built").unwrap();
        }
        let binding = sup.index_binding(&plan).unwrap().unwrap();
        let preview = f
            .host
            .owner_workbench(
                ws,
                revision,
                "project.worktree.cleanup_preview",
                &json!({"worktreeId": binding.id}),
            )
            .unwrap();
        assert_eq!(preview["targets"][0]["decision"], "remove", "{preview}");
        (revision, path, binding, preview)
    };

    // 1. Simulate the 15s `workspace_writer.lease_until` window expiring on our own
    //    held lease (as happened under heavy Windows CI load in `adr160_delivered_preview`):
    //    - Raw `SessionSupervisor::owner_workbench` MUST stay fail-closed (`OUTCOME_UNKNOWN`),
    //      proving the ADR 160/163 fence is intact.
    //    - `NativeProjectHost::owner_workbench` MUST revalidate the held lease, refresh
    //      `workspace_writer.lease_until`, and cleanly remove the worktree.
    {
        let f = Fixture::new();
        let (revision, path, binding, preview) = seed_delivered_build(&f);
        let sup = f.host.supervisor();
        let ws = &f.scope;
        let db =
            rusqlite::Connection::open(sup.data_home.join(peer_store::matter::MATTER_DATABASE))
                .unwrap();
        db.execute(
            "UPDATE workspace_writer SET lease_until = 1 WHERE workspace_id = ?",
            [ws],
        )
        .unwrap();
        drop(db);

        let params = json!({
            "worktreeId": binding.id,
            "expectedVersion": binding.version,
            "previewId": preview["previewId"],
            "operationId": "apply-expired-raw",
        });
        let raw_err = sup
            .owner_workbench(
                &sup.data_home,
                ws,
                revision,
                "project.worktree.cleanup_run",
                &params,
            )
            .unwrap_err();
        assert_eq!(raw_err["code"], "OUTCOME_UNKNOWN", "{raw_err}");
        assert_eq!(
            raw_err["message"], "Verify the original operation before continuing.",
            "{raw_err}"
        );
        assert_eq!(
            raw_err["details"]["causeCode"], "OUTCOME_UNKNOWN",
            "{raw_err}"
        );
        assert!(path.exists(), "raw fenced call must leave worktree intact");

        let refreshed = f
            .host
            .owner_workbench(
                ws,
                revision,
                "project.worktree.cleanup_run",
                &json!({
                    "worktreeId": binding.id,
                    "expectedVersion": binding.version,
                    "previewId": preview["previewId"],
                    "operationId": "apply-refreshed",
                }),
            )
            .unwrap_or_else(|err| panic!("host owner_workbench should refresh own lease: {err}"));
        assert_eq!(refreshed["targets"][0]["status"], "removed", "{refreshed}");
        assert!(!path.exists());
    }

    // 2. If a different active writer holds `workspace_writer`, `NativeProjectHost::owner_workbench`
    //    MUST fail closed with `PERMISSION_DENIED` (`LEASE_REQUIRED`) and preserve the worktree.
    {
        let f = Fixture::new();
        let (revision, path, binding, preview) = seed_delivered_build(&f);
        let sup = f.host.supervisor();
        let ws = &f.scope;
        let far_future = chrono::Utc::now().timestamp_millis() + 60_000;
        let db =
            rusqlite::Connection::open(sup.data_home.join(peer_store::matter::MATTER_DATABASE))
                .unwrap();
        db.execute(
            "UPDATE workspace_writer SET owner = 'other-host', lease_until = ?1 WHERE workspace_id = ?2",
            rusqlite::params![far_future, ws],
        )
        .unwrap();
        drop(db);

        let denied = f
            .host
            .owner_workbench(
                ws,
                revision,
                "project.worktree.cleanup_run",
                &json!({
                    "worktreeId": binding.id,
                    "expectedVersion": binding.version,
                    "previewId": preview["previewId"],
                    "operationId": "apply-other-owner",
                }),
            )
            .unwrap_err();
        assert_eq!(denied["code"], "PERMISSION_DENIED", "{denied}");
        assert_eq!(denied["details"]["causeCode"], "LEASE_REQUIRED", "{denied}");
        assert!(path.exists(), "other-owner fence must preserve worktree");
    }

    // 3. If the host does not hold the workspace lease at all, `NativeProjectHost::owner_workbench`
    //    MUST fail closed without silently acquiring it.
    {
        let f = Fixture::new();
        let (revision, path, binding, preview) = seed_delivered_build(&f);
        let ws = &f.scope;
        f.host.release_lease(ws).unwrap();
        assert!(!f.host.holds_lease(ws));

        let denied = f
            .host
            .owner_workbench(
                ws,
                revision,
                "project.worktree.cleanup_run",
                &json!({
                    "worktreeId": binding.id,
                    "expectedVersion": binding.version,
                    "previewId": preview["previewId"],
                    "operationId": "apply-unheld",
                }),
            )
            .unwrap_err();
        assert_eq!(denied["code"], "PERMISSION_DENIED", "{denied}");
        assert_eq!(denied["details"]["causeCode"], "LEASE_REQUIRED", "{denied}");
        assert!(!f.host.holds_lease(ws), "must not silently acquire lease");
        assert!(path.exists(), "unheld lease must preserve worktree");
    }
}

fn seed_matter_conflict_plan(
    f: &Fixture,
    matter_state: &str,
    prior_run_state: &str,
) -> (String, WorkSessionSummary, Value) {
    init(f.workspace.path());
    seed_bound_worktree(f, matter_state, prior_run_state, None)
}

fn seed_bound_worktree(
    f: &Fixture,
    matter_state: &str,
    prior_run_state: &str,
    base: Option<&str>,
) -> (String, WorkSessionSummary, Value) {
    let repo = f.workspace.path();
    use peer_store::matter::v10 as db;
    let supervisor = f.host.supervisor();
    let service = crate::matter::MatterService::new(&supervisor.data_home);
    let parent = f.request("worktree", None, None).parent_conversation_id;
    let opened=service.dispatch_supervised(supervisor,&crate::matter::LiveDispatch{
        scope:&f.scope,workspace:repo,conversation_id:&parent,anchors:&["anchor-1".to_owned()],holds_lease:true
    },&json!({"operationId":"dispatch-repair","baseRef":base,"title":"Conflict handoff matter","goal":"Repair merge conflict","doneMeans":"Verify the merge",
        "specBody":"Resolve the reported conflict and verify the worktree.",
        "deliveryContract":"code_patch","workspaceMode":"worktree","isolation":"worktree"})).unwrap();
    let matter_id = opened["matterId"].as_str().unwrap().to_owned();
    let session = opened["runId"].as_str().unwrap();
    let plan = supervisor.find_plan_by_session(&f.scope, session).unwrap();
    let commit_id = worker_commit(&plan);
    f.renew_lease();
    let store = super::super::checkpoint::worker_store(&supervisor.data_home);
    let now = chrono::Utc::now().timestamp_millis();
    let lease = store
        .acquire_worker_run_lease(&f.scope, &matter_id, session, 0, now)
        .unwrap();
    let mut k = db::MatterKernelV10::open_live(&supervisor.data_home).unwrap();
    let writer = k.workspace_writer_state(&f.scope).unwrap().unwrap();
    let fence = db::Fence {
        workspace: &f.scope,
        owner: &writer.owner,
        generation: writer.generation,
        now,
    };
    let op = |key| db::Operation { key, fence };
    let r = db::Run {
        matter: &matter_id,
        run: &lease.run_id,
        epoch: 0,
        version: 2,
    };
    if prior_run_state == "settled" {
        let result = k
            .settle_run(
                op("settle"),
                r,
                db::Evidence {
                    report_digest: "verified-report",
                    commit: Some(&commit_id),
                    evidence_refs: vec!["review".into()],
                    outcome: "completed",
                    lease_token: lease.fencing_token,
                },
            )
            .unwrap();
        let r = db::Run { version: 3, ..r };
        k.record_verification(
            op("verify"),
            r,
            &result,
            1,
            "passed",
            &json!({"commit":commit_id}),
        )
        .unwrap();
        let claim = k
            .claim_finalization(op("finalize"), r, &result, 2, now + 10000)
            .unwrap();
        let [seq, generation, version]: [i64; 3] = serde_json::from_str(&claim).unwrap();
        k.commit_finalization(
            op("closed"),
            r,
            &result,
            3,
            db::Lease {
                owner: &writer.owner,
                seq,
                generation,
                version,
            },
            &db::Conclusion {
                status: "no_reply",
                summary: None,
                error: None,
                action: None,
            },
        )
        .unwrap();
        store
            .write(&f.scope, |tx| {
                tx.accept_worker_result(
                    &lease.run_id,
                    &json!({"acceptedAt":now_iso(),"acceptedBy":"user","resultRevision":result}),
                )
            })
            .unwrap();
    } else if prior_run_state == "unknown" {
        k.retain_unknown_execution(op("unknown"), r).unwrap();
    }
    let mut plan = supervisor.find_plan_by_session(&f.scope, session).unwrap();
    supervisor.load_worktree_state(&mut plan).unwrap();
    if base.is_none() {
        plan["deliveryHandoff"] = json!({"status":"stopped","stoppedReason":"merge_conflict","updatedAt":crate::now_iso_offset_ms(2)});
        supervisor.persist_worktree_state(&mut plan, None).unwrap();
    }
    let summary = supervisor.summarize(&plan);
    store
        .write(
            &f.scope,
            |tx| -> peer_store::matter::MatterStoreResult<()> {
                let mut doc = tx.get(&matter_id)?;
                let versions = peer_store::matter::MatterVersions {
                    revision: doc["revision"].as_u64().unwrap_or_default(),
                    brief_revision: doc["briefRevision"].as_u64(),
                };
                match matter_state {
                    "delivered" => {
                        doc["status"] = json!("delivered");
                        doc["delivery"] =
                            json!({"deliveredAt":now_iso(),"summary":"Conflict reviewed"});
                        doc["lifecycleState"] = json!("done");
                        doc["revision"] = json!(versions.revision + 1);
                        tx.replace(&matter_id, versions, &doc)?;
                    }
                    "cancelled" => {
                        doc["status"] = json!("cancelled");
                        doc["lifecycleState"] = json!("cancelled");
                        doc["revision"] = json!(versions.revision + 1);
                        tx.replace(&matter_id, versions, &doc)?;
                    }
                    _ => {}
                }
                Ok(())
            },
        )
        .unwrap();

    (matter_id, summary, plan)
}

#[test]
fn handoff_resolve_conflict_rejected_on_terminal_matter_without_mutating_plan_or_blocking_other_actions()
 {
    for terminal_state in ["delivered", "cancelled"] {
        let f = Fixture::new();
        let (matter_id, summary, original_plan) =
            seed_matter_conflict_plan(&f, terminal_state, "settled");
        let supervisor = f.host.supervisor();
        let store = peer_store::matter::MatterStore::new(&supervisor.data_home);
        let revision_before = store
            .require(&f.scope, MatterQuery::get(&matter_id))
            .unwrap()["revision"]
            .as_u64()
            .unwrap();

        // Card projection and verification detail must not expose resolve_conflict_in_task
        // on a terminal Matter, while preserving other handoff actions.
        let cards =
            crate::cards::project_workspace_cards(&supervisor.data_home, &f.scope, &[], &now_iso())
                .unwrap();
        let handoff_card = cards
            .iter()
            .find(|c| c["handoff"].is_object() && c["refs"]["sessionId"] == summary.session_id)
            .expect("terminal matter still exposes non-repair handoff card");
        let handoff_actions = handoff_card["handoff"]["actions"].as_array().unwrap();
        assert!(
            !handoff_actions.contains(&json!("resolve_conflict_in_task")),
            "{terminal_state}: {handoff_card}"
        );
        assert!(handoff_actions.contains(&json!("handle_manually")));
        assert!(handoff_actions.contains(&json!("mark_already_landed")));
        assert!(
            !handoff_card["actions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["id"] == "resolve_conflict_in_task")
        );
        let detail = supervisor
            .read_verification_detail(&f.scope, &summary.session_id)
            .unwrap();
        assert!(
            !detail["deliveryHandoff"]["actions"]
                .as_array()
                .unwrap()
                .contains(&json!("resolve_conflict_in_task"))
        );

        // Server-side act_handoff_card must authoritatively reject ResolveConflictInTask
        // before mutating GoalPlan or recording a new epoch.
        let fact =
            crate::acceptance::build_handoff_fact(&original_plan, &summary.session_id).unwrap();
        let request: crate::acceptance::HandoffCardRequest = serde_json::from_value(json!({
            "workspaceId": f.scope,
            "sessionId": summary.session_id,
            "questionId": fact.question_id,
            "cardId": format!("card:question:{}:{}", summary.session_id, fact.question_id),
            "action": "resolve_conflict_in_task",
            "operationId": "reject-terminal-repair",
        }))
        .unwrap();
        let rejected = f.host.act_handoff_card(&request);
        assert_eq!(rejected["ok"], false, "{rejected}");
        assert_eq!(rejected["handled"], false, "{rejected}");
        assert_eq!(rejected["status"], "rejected", "{rejected}");
        assert_eq!(rejected["reason"], "MATTER_NOT_ACTIVE", "{rejected}");

        let after_reject = supervisor.read_plan(&summary.plan_id).unwrap();
        assert_eq!(after_reject["status"], "completed");
        assert_eq!(after_reject["delegationOrigin"]["phase"], "accepted");
        assert_eq!(
            after_reject["delegationOrigin"]["followUpEpoch"]
                .as_u64()
                .unwrap_or(0),
            0
        );
        assert!(after_reject["handoffRepair"].is_null());
        assert!(after_reject["handoffOperations"]["reject-terminal-repair"].is_null());
        let revision_after = store
            .require(&f.scope, MatterQuery::get(&matter_id))
            .unwrap()["revision"]
            .as_u64()
            .unwrap();
        assert_eq!(revision_after, revision_before);

        // Other handoff actions on the terminal Matter must continue working normally.
        let manual_req: crate::acceptance::HandoffCardRequest = serde_json::from_value(json!({
            "workspaceId": f.scope,
            "sessionId": summary.session_id,
            "questionId": fact.question_id,
            "cardId": format!("card:question:{}:{}", summary.session_id, fact.question_id),
            "action": "handle_manually",
            "operationId": "manual-still-works",
        }))
        .unwrap();
        let manual = f.host.act_handoff_card(&manual_req);
        assert_eq!(manual["ok"], true, "{manual}");
        assert_eq!(manual["status"], "deferred", "{manual}");
    }
}

#[test]
fn handoff_resolve_conflict_on_settled_matter_atomically_promotes_once() {
    let f = Fixture::new();
    let (matter_id, summary, plan) = seed_matter_conflict_plan(&f, "active", "settled");
    let supervisor = f.host.supervisor();
    let store = super::super::checkpoint::worker_store(&supervisor.data_home);
    let frozen = || repair_snapshot(supervisor, &summary.session_id);
    let prior_snapshot = frozen();
    // Card projection on an active Matter must include resolve_conflict_in_task.
    let cards =
        crate::cards::project_workspace_cards(&supervisor.data_home, &f.scope, &[], &now_iso())
            .unwrap();
    let handoff_card = cards
        .iter()
        .find(|c| c["handoff"].is_object() && c["refs"]["sessionId"] == summary.session_id)
        .expect("active matter conflict card");
    assert!(
        handoff_card["handoff"]["actions"]
            .as_array()
            .unwrap()
            .contains(&json!("resolve_conflict_in_task"))
    );

    let fact = crate::acceptance::build_handoff_fact(&plan, &summary.session_id).unwrap();
    let request: crate::acceptance::HandoffCardRequest = serde_json::from_value(json!({
        "workspaceId": f.scope,
        "sessionId": summary.session_id,
        "questionId": fact.question_id,
        "cardId": format!("card:question:{}:{}", summary.session_id, fact.question_id),
        "action": "resolve_conflict_in_task",
        "operationId": "active-repair-op",
    }))
    .unwrap();
    let receipt = f.host.act_handoff_card(&request);
    assert_eq!(receipt["ok"], true, "{receipt}");
    assert_eq!(receipt["status"], "repairing", "{receipt}");
    assert_eq!(receipt["promoted"], true, "{receipt}");

    let updated = supervisor.read_plan(&summary.plan_id).unwrap();
    assert_eq!(updated["status"], "executing");
    assert_eq!(updated["delegationOrigin"]["followUpEpoch"], 1);
    assert_eq!(updated["delegationOrigin"]["phase"], "running");
    assert!(SessionSupervisor::is_handoff_repair_epoch(&updated));

    let again = f.host.act_handoff_card(&request);
    assert_eq!(again["replayed"], true, "{again}");
    assert_eq!(again["status"], "repairing");
    assert_eq!(prior_snapshot, frozen());
    let matter_service = crate::matter::MatterService::new(&supervisor.data_home);
    assert!(matter_service.execution_admitted(&f.scope, &updated));
    {
        let run = |epoch| MatterQuery::run(&matter_id, &summary.session_id, epoch);
        let query = run(0).and(run(1)).and(MatterQuery::get(&matter_id));
        let ((prior, next), doc) = store.require(&f.scope, query).unwrap();
        assert_eq!(
            prior["state"], "settled",
            "prior epoch must be settled: {prior}"
        );
        assert!(prior["endedAt"].is_string());
        assert_eq!(next["state"], "queued", "{next}");
        assert_eq!(next["executionMode"], "write", "{next}");
        assert_eq!(next["briefRevision"], 1, "{next}");
        assert_eq!(next["git"]["isolation"], "worktree", "{next}");
        assert_ne!(next["runId"], summary.session_id);
        assert_eq!(doc["activeRunId"], next["runId"]);
        assert_eq!(doc["status"], "in_progress");
    }
    // Acquiring the worker run lease for epoch 1 succeeds because epoch 0's lease was released.
    store
        .acquire_worker_run_lease(
            &f.scope,
            &matter_id,
            &summary.session_id,
            1,
            chrono::Utc::now().timestamp_millis(),
        )
        .expect("epoch 1 lease must be acquirable after epoch 0 lease release");
}

fn repair_snapshot(supervisor: &SessionSupervisor, run: &str) -> String {
    let db = rusqlite::Connection::open(
        supervisor
            .data_home
            .join(peer_store::matter::MATTER_DATABASE),
    )
    .unwrap();
    let mut snapshot = String::new();
    for table in [
        "matter_runs",
        "worker_checkpoints",
        "run_resources",
        "matter_results",
        "matter_run_leases",
    ] {
        let mut q = db
            .prepare(&format!("SELECT * FROM {table} WHERE run_id=?"))
            .unwrap();
        let n = q.column_count();
        let mut rows = q.query([run]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            for i in 0..n {
                snapshot.push_str(&format!("{:?}", row.get_ref(i).unwrap()));
            }
        }
    }
    snapshot
}
#[test]
fn handoff_resolve_conflict_rejects_unsettled_and_unknown_without_mutation() {
    for state in ["running", "unknown"] {
        let f = Fixture::new();
        let (_, summary, plan) = seed_matter_conflict_plan(&f, "active", state);
        let supervisor = f.host.supervisor();
        let before = repair_snapshot(supervisor, &summary.session_id);
        let mut stale = plan.clone();
        stale["status"] = json!("completed");
        stale["resultAcceptance"] = json!({"acceptedAt":now_iso()});
        let fact = crate::acceptance::build_handoff_fact(&stale, &summary.session_id).unwrap();
        let request: crate::acceptance::HandoffCardRequest = serde_json::from_value(json!({
            "workspaceId":f.scope,"sessionId":summary.session_id,"questionId":fact.question_id,
            "cardId":format!("card:question:{}:{}",summary.session_id,fact.question_id),
            "action":"resolve_conflict_in_task","operationId":"fail-ledger-op"
        }))
        .unwrap();
        let receipt = f.host.act_handoff_card(&request);
        assert_eq!(receipt["ok"], false, "{receipt}");
        assert_eq!(before, repair_snapshot(supervisor, &summary.session_id));
        let after = supervisor.read_plan(&summary.plan_id).unwrap();
        assert_eq!(after["delegationOrigin"]["followUpEpoch"], 0);
        assert!(after["handoffRepair"].is_null());
    }
}

fn setup_ignored_target(worktree: &Path, relative_file: &str) -> PathBuf {
    let file = worktree.join("target").join(relative_file);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, "compiled artifact").unwrap();
    file
}

#[test]
fn cleanup_preview_accepts_base_ref_merged_worktree_while_main_is_on_other_branch() {
    for mode in ["local_base_ref", "remote_origin_base_ref"] {
        let f = Fixture::new();
        let repo = f.workspace.path();
        init(repo);
        fs::write(repo.join(".gitignore"), "target/\n").unwrap();
        git(repo, &["add", ".gitignore"]);
        commit(repo, "ignore target");
        git(repo, &["checkout", "-b", "train"]);
        fs::write(repo.join("train.txt"), "train base").unwrap();
        git(repo, &["add", "train.txt"]);
        let train_base = commit(repo, "train base");
        if mode == "remote_origin_base_ref" {
            git(
                repo,
                &["update-ref", "refs/remotes/origin/train", &train_base],
            );
        }
        // Main checkout sits on a completely different branch when the worktree is spawned
        // and later when cleanup_preview/cleanup_run run.
        git(repo, &["checkout", "-b", "feature/other"]);
        fs::write(repo.join("other.txt"), "other work").unwrap();
        git(repo, &["add", "other.txt"]);
        commit(repo, "other branch work");

        let base_ref = if mode == "remote_origin_base_ref" {
            "origin/train"
        } else {
            "train"
        };
        let (_summary, mut plan) = f.spawn("worktree", None, Some(base_ref));
        assert_eq!(plan["deliveryBinding"]["targetBranch"], "feature/other");
        assert_eq!(plan["deliveryBinding"]["baseRef"], base_ref);
        let task_head = worker_commit(&plan);
        let branch = plan["deliveryBinding"]["branch"]
            .as_str()
            .unwrap()
            .to_owned();
        let worktree = tree(&plan["deliveryBinding"]).to_owned();
        reviewed(&f, &mut plan);
        setup_ignored_target(&worktree, "debug/deps/crate.rlib");

        // Land the task commit into `train` (or `origin/train`) while main stays on `feature/other`.
        if mode == "remote_origin_base_ref" {
            git(
                repo,
                &["update-ref", "refs/remotes/origin/train", &task_head],
            );
        } else {
            git(repo, &["branch", "-f", "train", &task_head]);
        }
        assert_eq!(git(repo, &["branch", "--show-current"]), "feature/other");

        let sup = f.host.supervisor();
        let ws = &f.scope;
        crate::verifier::delegated_access(&sup.data_home, ws).unwrap();
        let revision = PolicyStore::new(&sup.data_home)
            .read_existing(ws)
            .unwrap()
            .revision;
        f.renew_lease();
        let binding = sup.index_binding(&plan).unwrap().unwrap();
        let preview = f
            .host
            .owner_workbench(
                ws,
                revision,
                "project.worktree.cleanup_preview",
                &json!({"worktreeId": binding.id, "policy": "safe"}),
            )
            .unwrap();
        let target = &preview["targets"][0];
        assert_eq!(target["decision"], "remove", "{mode}: {preview}");
        assert_eq!(target["reasons"], json!([]), "{mode}: {preview}");
        assert_eq!(target["willRemoveIgnoredFiles"], true);
        assert_eq!(target["branchWillBeRetained"], true);

        let result = f
            .host
            .owner_workbench(
                ws,
                revision,
                "project.worktree.cleanup_run",
                &json!({
                    "worktreeId": binding.id,
                    "expectedVersion": binding.version,
                    "previewId": preview["previewId"],
                    "operationId": format!("clean-{mode}"),
                }),
            )
            .unwrap();
        assert_eq!(
            result["targets"][0]["status"], "removed",
            "{mode}: {result}"
        );
        assert_eq!(result["targets"][0]["branchDeleted"], false);
        assert_eq!(result["targets"][0]["branchReason"], "branch_has_commits");
        assert!(!worktree.exists(), "{mode}: worktree dir must be removed");
        assert_eq!(
            git(repo, &["rev-parse", &format!("refs/heads/{branch}")]),
            task_head,
            "{mode}: task branch must be preserved"
        );
        assert_eq!(git(repo, &["branch", "--show-current"]), "feature/other");
    }
}

#[test]
fn cleanup_preview_accepts_closed_external_already_landed_worktree() {
    for landing_kind in ["ancestor", "patch_equivalent"] {
        let f = Fixture::new();
        let repo = f.workspace.path();
        init(repo);
        fs::write(repo.join(".gitignore"), "target/\n").unwrap();
        git(repo, &["add", ".gitignore"]);
        commit(repo, "ignore target");
        git(repo, &["checkout", "-b", "train"]);
        fs::write(repo.join("train.txt"), "train").unwrap();
        git(repo, &["add", "train.txt"]);
        let train_base = commit(repo, "train base");
        git(
            repo,
            &["update-ref", "refs/remotes/origin/train", &train_base],
        );
        git(repo, &["checkout", "-b", "feature/other"]);
        fs::write(repo.join("other.txt"), "other").unwrap();
        git(repo, &["add", "other.txt"]);
        commit(repo, "other work");

        let (matter_id, summary, plan) =
            seed_bound_worktree(&f, "in_progress", "settled", Some("origin/train"));
        let worktree = tree(&plan["deliveryBinding"]).to_owned();
        let task_head = git(&worktree, &["rev-parse", "HEAD"]);
        setup_ignored_target(&worktree, "debug/build.out");
        let sup = f.host.supervisor();
        let ws = &f.scope;
        crate::verifier::delegated_access(&sup.data_home, ws).unwrap();
        let revision = PolicyStore::new(&sup.data_home)
            .read_existing(ws)
            .unwrap()
            .revision;
        if landing_kind == "ancestor" {
            git(
                repo,
                &["update-ref", "refs/remotes/origin/train", &task_head],
            );
        } else {
            // Simulate a squash/cherry-pick onto an advanced `origin/train` commit so
            // `task_head` is patch-equivalent rather than a git parent ancestor.
            git(repo, &["checkout", "train"]);
            fs::write(repo.join("unrelated.txt"), "upstream commit").unwrap();
            git(repo, &["add", "unrelated.txt"]);
            commit(repo, "upstream advance");
            git(repo, &["cherry-pick", &task_head]);
            let landed_sha = git(repo, &["rev-parse", "HEAD"]);
            git(
                repo,
                &["update-ref", "refs/remotes/origin/train", &landed_sha],
            );
            git(repo, &["checkout", "feature/other"]);
        }

        let resolved = f
            .host
            .owner_workbench(
                ws,
                revision,
                "project.worktree.handoff_resolve",
                &json!({
                    "matterId": matter_id,
                    "action": "mark_already_landed",
                    "operationId": format!("resolve-{landing_kind}"),
                }),
            )
            .unwrap();
        assert_eq!(resolved["status"], "closed_external", "{resolved}");
        assert!(worktree.exists(), "retained until cleanup");

        let updated = sup.read_plan(&summary.plan_id).unwrap();
        assert_eq!(updated["deliveryHandoff"]["status"], "closed_external");
        assert_eq!(updated["deliveryHandoff"]["alreadyLanded"], true);
        assert!(updated["deliveryHandoff"]["landedCommit"].is_string());

        f.renew_lease();
        let binding = sup.index_binding(&updated).unwrap().unwrap();
        let preview = f
            .host
            .owner_workbench(
                ws,
                revision,
                "project.worktree.cleanup_preview",
                &json!({"worktreeId": binding.id, "policy": "safe"}),
            )
            .unwrap();
        assert_eq!(
            preview["targets"][0]["decision"], "remove",
            "{landing_kind}: {preview}"
        );
        assert_eq!(
            preview["targets"][0]["reasons"],
            json!([]),
            "{landing_kind}: {preview}"
        );

        // Legacy persisted `closed_external` receipts that predate explicit `alreadyLanded: true`
        // (only recording `landedCommit`) must also preview as `remove`.
        let mut legacy = updated.clone();
        legacy["deliveryHandoff"]
            .as_object_mut()
            .unwrap()
            .remove("alreadyLanded");
        let legacy_preview = sup.cleanup_snapshot(&legacy).unwrap();
        assert_eq!(
            legacy_preview["decision"], "remove",
            "{landing_kind} legacy: {legacy_preview}"
        );

        // Adding a new unmerged commit after `mark_already_landed` must block again.
        fs::write(worktree.join("extra.rs"), "new work after handoff").unwrap();
        git(&worktree, &["add", "extra.rs"]);
        commit(&worktree, "extra unmerged work");
        let blocked = sup.cleanup_snapshot(&updated).unwrap();
        assert_eq!(blocked["decision"], "blocked", "{landing_kind}: {blocked}");
        assert!(
            blocked["reasons"]
                .as_array()
                .unwrap()
                .contains(&json!("unmerged_commits")),
            "{landing_kind}: {blocked}"
        );
    }
}

#[test]
fn cleanup_preview_unblocks_terminal_failed_while_preserving_unknown_dirty_and_active_guards() {
    use peer_protocol::{ConversationStopObservation, NativeProcessRecorder};
    use peer_store::NewConversationExecution;

    let f = Fixture::new();
    let repo = f.workspace.path();
    init(repo);
    fs::write(repo.join(".gitignore"), "target/\n").unwrap();
    git(repo, &["add", ".gitignore"]);
    commit(repo, "ignore target");
    let sup = f.host.supervisor();
    let ws = &f.scope;
    crate::verifier::delegated_access(&sup.data_home, ws).unwrap();
    let revision = PolicyStore::new(&sup.data_home)
        .read_existing(ws)
        .unwrap()
        .revision;

    // 1. Clean terminal `failed` worktree (no unknown outcome, no new commits, with ignored target/
    //    and a stopped worker conversation whose usage accounting was not yet committed).
    let (failed_summary, mut failed_plan) = f.spawn("worktree", None, None);
    let failed_tree = tree(&failed_plan["deliveryBinding"]).to_owned();
    setup_ignored_target(&failed_tree, "debug/build.o");
    let worker_conv = f
        .host
        .conversations()
        .create_project_conversation(
            &peer_store::NewProjectConversation {
                id: None,
                title: "Failed worker",
                workspace_id: ws,
                workspace_path: repo.to_str(),
                role: "work_session",
                parent_conversation_id: failed_plan["delegationOrigin"]["parentConversationId"]
                    .as_str(),
                mode: "goal",
                created_at: &now_iso(),
            },
            None,
            None,
        )
        .unwrap();
    let worker_cid = worker_conv["id"].as_str().unwrap().to_owned();
    let history = f
        .host
        .conversations()
        .read_committed(&worker_cid, None, 1024 * 1024)
        .unwrap();
    let at = now_iso();
    let owner = NativeProcessRecorder {
        boot_id: "boot-test".into(),
        pid: std::process::id(),
        pid_start: "start-test".into(),
        host_id: "host-test".into(),
        acquired_at: at.clone(),
    };
    let parent_cid = failed_plan["delegationOrigin"]["parentConversationId"]
        .as_str()
        .unwrap()
        .to_owned();
    let (mut token, _) = f
        .host
        .conversations()
        .claim_worker_tool_execution(
            &history,
            &NewConversationExecution {
                stream_id: "failed-stream",
                engine: "peer-native",
                owner: &owner,
                attribution: &json!({
                    "id": "failed-stream",
                    "streamId": "failed-stream",
                    "at": at,
                    "role": "work_session",
                    "workspaceId": ws,
                }),
                selected_model: None,
                at: &at,
            },
            ws,
            &parent_cid,
        )
        .unwrap();
    f.host
        .conversations()
        .stop_conversation_admission(&mut token, &at)
        .unwrap();
    // Finish without acknowledging usage: stop is proven, zero pending tools/handles.
    f.host
        .conversations()
        .finish_conversation_execution(
            &mut token,
            &ConversationStopObservation {
                owner,
                observed_at: at.clone(),
                runner_idle: true,
                admission_closed: true,
                handles_ended: true,
            },
            &at,
        )
        .unwrap();
    failed_plan["delegationOrigin"]["workerConversationId"] = json!(&worker_cid);
    sup.save_plan_json(&failed_plan).unwrap();
    assert!(
        sup.fail_session(
            ws,
            &failed_summary.session_id,
            "WORKER_FAILED",
            "Ended.",
            true
        )
        .unwrap()
    );
    failed_plan = sup.read_plan(&failed_summary.plan_id).unwrap();
    let view = sup.worker_view(&failed_plan).unwrap();
    assert_eq!(view["executionState"], "failed");
    assert_eq!(view["disposition"], "settled");

    f.renew_lease();
    let binding = sup.index_binding(&failed_plan).unwrap().unwrap();
    let preview = f
        .host
        .owner_workbench(
            ws,
            revision,
            "project.worktree.cleanup_preview",
            &json!({"worktreeId": binding.id, "policy": "safe"}),
        )
        .unwrap();
    assert_eq!(preview["targets"][0]["decision"], "remove", "{preview}");
    assert_eq!(preview["targets"][0]["reasons"], json!([]), "{preview}");

    // Missing conversation record on a historical failed plan must not fail preview with NOT_FOUND.
    let mut missing_conv = failed_plan.clone();
    missing_conv["delegationOrigin"]["workerConversationId"] = json!("deleted-legacy-worker-conv");
    assert_eq!(
        sup.cleanup_snapshot(&missing_conv).unwrap()["decision"],
        "remove"
    );

    // 2. Genuine `unknownOutcome` variants must remain strictly blocked as `active_or_unknown`.
    let mut unknown_runtime_outcome = failed_plan.clone();
    unknown_runtime_outcome["delegationOrigin"]["runtimeOutcome"] = json!("unknown");
    let snap = sup.cleanup_snapshot(&unknown_runtime_outcome).unwrap();
    assert_eq!(snap["decision"], "blocked");
    assert!(
        snap["reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("active_or_unknown"))
    );

    let mut awaiting_unknown = failed_plan.clone();
    super::external_worker::mark_unknown(&mut awaiting_unknown);
    let snap = sup.cleanup_snapshot(&awaiting_unknown).unwrap();
    assert_eq!(snap["decision"], "blocked");
    assert!(
        snap["reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("active_or_unknown"))
    );

    let mut write_reconcile = failed_plan.clone();
    write_reconcile["runner"]["blockedReason"] = json!(WORKTREE_WRITE_RECONCILIATION);
    let snap = sup.cleanup_snapshot(&write_reconcile).unwrap();
    assert_eq!(snap["decision"], "blocked");
    assert!(
        snap["reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("active_or_unknown"))
    );

    // 3. Dirty tracked and untracked files on a terminal failed worktree remain strictly blocked.
    fs::write(failed_tree.join("file"), "dirty edit").unwrap();
    let dirty_snap = sup.cleanup_snapshot(&failed_plan).unwrap();
    assert_eq!(dirty_snap["decision"], "blocked");
    assert!(
        dirty_snap["reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("dirty_tracked"))
    );
    git(&failed_tree, &["checkout", "--", "file"]);

    fs::write(failed_tree.join("untracked.rs"), "untracked").unwrap();
    let untracked_snap = sup.cleanup_snapshot(&failed_plan).unwrap();
    assert_eq!(untracked_snap["decision"], "blocked");
    assert!(
        untracked_snap["reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("untracked_files"))
    );
    fs::remove_file(failed_tree.join("untracked.rs")).unwrap();

    // 4. Active running worktree remains strictly blocked as `active_or_unknown`.
    let (_active_summary, mut active_plan) = f.spawn("worktree", None, None);
    active_plan["status"] = json!("executing");
    active_plan["delegationOrigin"]["phase"] = json!("running");
    active_plan["runner"]["status"] = json!("running");
    sup.save_plan_json(&active_plan).unwrap();
    let active_snap = sup.cleanup_snapshot(&active_plan).unwrap();
    assert_eq!(active_snap["decision"], "blocked");
    assert!(
        active_snap["reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("active_or_unknown"))
    );
}

#[test]
fn sweep_reclaimable_worktrees_reclaims_idle_terminal_and_trims_only_ignored_target() {
    let f = Fixture::new();
    let repo = f.workspace.path();
    init(repo);
    fs::write(repo.join(".gitignore"), "target/\n").unwrap();
    git(repo, &["add", ".gitignore"]);
    commit(repo, "ignore target");
    git(repo, &["checkout", "-b", "train"]);
    fs::write(repo.join("train.txt"), "train").unwrap();
    git(repo, &["add", "train.txt"]);
    commit(repo, "train base");
    git(repo, &["checkout", "-b", "feature/other"]);
    fs::write(repo.join("other.txt"), "other").unwrap();
    git(repo, &["add", "other.txt"]);
    commit(repo, "other base");

    let sup = f.host.supervisor();
    let ws = &f.scope;
    let stale_at = crate::now_iso_offset_ms(-2 * 3600 * 1000);
    let fresh_at = now_iso();

    // Lease is strictly required.
    assert_eq!(
        sup.sweep_reclaimable_worktrees(ws, false, 1800)
            .unwrap_err()
            .code,
        "LEASE_REQUIRED"
    );

    // 1. Eligible idle terminal worktree merged into `train` (has commits + ignored target/).
    let (merged_summary, mut merged_plan) = f.spawn("worktree", None, Some("train"));
    let merged_head = worker_commit(&merged_plan);
    let merged_branch = merged_plan["deliveryBinding"]["branch"]
        .as_str()
        .unwrap()
        .to_owned();
    let merged_tree = tree(&merged_plan["deliveryBinding"]).to_owned();
    reviewed(&f, &mut merged_plan);
    git(repo, &["branch", "-f", "train", &merged_head]);
    setup_ignored_target(&merged_tree, "debug/merged.rlib");
    merged_plan["updatedAt"] = json!(&stale_at);
    sup.save_plan_json(&merged_plan).unwrap();

    // 2. Eligible idle zero-commit terminal `failed` worktree (with ignored target/).
    let (failed_summary, mut failed_plan) = f.spawn("worktree", None, Some("train"));
    let failed_branch = failed_plan["deliveryBinding"]["branch"]
        .as_str()
        .unwrap()
        .to_owned();
    let failed_tree = tree(&failed_plan["deliveryBinding"]).to_owned();
    setup_ignored_target(&failed_tree, "debug/failed.o");
    assert!(
        sup.fail_session(
            ws,
            &failed_summary.session_id,
            "WORKER_FAILED",
            "Ended.",
            true
        )
        .unwrap()
    );
    failed_plan = sup.read_plan(&failed_summary.plan_id).unwrap();
    failed_plan["updatedAt"] = json!(&stale_at);
    sup.save_plan_json(&failed_plan).unwrap();

    // 3. Within grace period terminal worktree: must be skipped entirely (dir + target kept).
    let (fresh_summary, mut fresh_plan) = f.spawn("worktree", None, Some("train"));
    let fresh_tree = tree(&fresh_plan["deliveryBinding"]).to_owned();
    let fresh_target_file = setup_ignored_target(&fresh_tree, "debug/fresh.o");
    sup.control_session(ws, &fresh_summary.session_id, "cancel", "done", true)
        .unwrap();
    fresh_plan = sup.read_plan(&fresh_summary.plan_id).unwrap();
    fresh_plan["updatedAt"] = json!(&fresh_at);
    sup.save_plan_json(&fresh_plan).unwrap();

    // 4. Active running worktree (even with old updatedAt): must be skipped entirely.
    let (_active_summary, mut active_plan) = f.spawn("worktree", None, Some("train"));
    let active_tree = tree(&active_plan["deliveryBinding"]).to_owned();
    let active_target_file = setup_ignored_target(&active_tree, "debug/active.o");
    active_plan["status"] = json!("executing");
    active_plan["delegationOrigin"]["phase"] = json!("running");
    active_plan["runner"]["status"] = json!("running");
    active_plan["updatedAt"] = json!(&stale_at);
    sup.save_plan_json(&active_plan).unwrap();

    // 5. Idle terminal dirty worktree: Path A skips (preserves dir/edits/untracked),
    //    Path B removes ONLY git-ignored `target/`.
    let (dirty_summary, mut dirty_plan) = f.spawn("worktree", None, Some("train"));
    let dirty_tree = tree(&dirty_plan["deliveryBinding"]).to_owned();
    fs::write(dirty_tree.join("file"), "unsaved tracked edit").unwrap();
    fs::write(dirty_tree.join("scratch.txt"), "unsaved untracked").unwrap();
    setup_ignored_target(&dirty_tree, "debug/dirty.o");
    sup.control_session(ws, &dirty_summary.session_id, "cancel", "done", true)
        .unwrap();
    dirty_plan = sup.read_plan(&dirty_summary.plan_id).unwrap();
    dirty_plan["updatedAt"] = json!(&stale_at);
    sup.save_plan_json(&dirty_plan).unwrap();

    // 6. Idle terminal unmerged worktree: Path A skips (preserves commits, source & untracked),
    //    Path B deletes ONLY git-ignored `target/` without touching source or untracked files.
    let (unmerged_summary, mut unmerged_plan) = f.spawn("worktree", None, Some("train"));
    let unmerged_head = worker_commit(&unmerged_plan);
    let unmerged_tree = tree(&unmerged_plan["deliveryBinding"]).to_owned();
    fs::write(unmerged_tree.join("notes.txt"), "keep untracked notes").unwrap();
    fs::create_dir_all(unmerged_tree.join("keep_dir")).unwrap();
    fs::write(unmerged_tree.join("keep_dir/data.txt"), "keep non-target").unwrap();
    setup_ignored_target(&unmerged_tree, "debug/unmerged.o");
    sup.control_session(ws, &unmerged_summary.session_id, "cancel", "done", true)
        .unwrap();
    unmerged_plan = sup.read_plan(&unmerged_summary.plan_id).unwrap();
    unmerged_plan["updatedAt"] = json!(&stale_at);
    sup.save_plan_json(&unmerged_plan).unwrap();

    // 7. Idle terminal unmerged worktree with a force-tracked file inside `target/`:
    //    Path B must refuse to delete `target/` because tracked files live inside it!
    let (tracked_target_summary, mut tracked_target_plan) =
        f.spawn("worktree", None, Some("train"));
    let tracked_target_tree = tree(&tracked_target_plan["deliveryBinding"]).to_owned();
    let tracked_in_target = setup_ignored_target(&tracked_target_tree, "keep-tracked.txt");
    git(
        &tracked_target_tree,
        &["add", "-f", "target/keep-tracked.txt"],
    );
    commit(&tracked_target_tree, "force-add file inside target");
    sup.control_session(
        ws,
        &tracked_target_summary.session_id,
        "cancel",
        "done",
        true,
    )
    .unwrap();
    tracked_target_plan = sup.read_plan(&tracked_target_summary.plan_id).unwrap();
    tracked_target_plan["updatedAt"] = json!(&stale_at);
    sup.save_plan_json(&tracked_target_plan).unwrap();

    f.renew_lease();
    let report = sup.sweep_reclaimable_worktrees(ws, true, 30 * 60).unwrap();
    assert_eq!(report.errors, 0, "{report:?}");

    // Path A removed both eligible idle worktrees and stamped `reason: "auto_gc"`.
    assert!(report.removed_worktrees.contains(&merged_summary.plan_id));
    assert!(report.removed_worktrees.contains(&failed_summary.plan_id));
    assert!(!merged_tree.exists());
    assert!(!failed_tree.exists());
    let merged_after = sup.read_plan(&merged_summary.plan_id).unwrap();
    assert_eq!(merged_after["worktreeCleanup"]["status"], "cleaned");
    assert_eq!(merged_after["worktreeCleanup"]["reason"], "auto_gc");
    assert_eq!(
        merged_after["worktreeCleanup"]["branchReason"],
        "branch_has_commits"
    );
    assert_eq!(
        git(repo, &["rev-parse", &format!("refs/heads/{merged_branch}")]),
        merged_head,
        "auto_gc must preserve git branch ref when branchWillBeRetained == true"
    );
    let failed_after = sup.read_plan(&failed_summary.plan_id).unwrap();
    assert_eq!(failed_after["worktreeCleanup"]["status"], "cleaned");
    assert_eq!(failed_after["worktreeCleanup"]["reason"], "auto_gc");
    assert_eq!(
        git(repo, &["branch", "--list", &failed_branch]),
        "",
        "zero-commit branch ref can be cleaned"
    );

    // Grace-period and active worktrees remained completely untouched.
    assert!(fresh_tree.exists());
    assert!(fresh_target_file.is_file());
    assert!(active_tree.exists());
    assert!(active_target_file.is_file());

    // Dirty and unmerged idle worktrees were retained with source/untracked intact,
    // while their git-ignored `target/` caches were safely removed.
    assert!(dirty_tree.exists());
    assert!(!dirty_tree.join("target").exists());
    assert_eq!(
        fs::read_to_string(dirty_tree.join("file")).unwrap(),
        "unsaved tracked edit"
    );
    assert_eq!(
        fs::read_to_string(dirty_tree.join("scratch.txt")).unwrap(),
        "unsaved untracked"
    );
    assert!(report.trimmed_build_caches.contains(&dirty_summary.plan_id));

    assert!(unmerged_tree.exists());
    assert!(!unmerged_tree.join("target").exists());
    assert_eq!(git(&unmerged_tree, &["rev-parse", "HEAD"]), unmerged_head);
    assert_eq!(
        fs::read_to_string(unmerged_tree.join("file")).unwrap(),
        "worker"
    );
    assert_eq!(
        fs::read_to_string(unmerged_tree.join("notes.txt")).unwrap(),
        "keep untracked notes"
    );
    assert_eq!(
        fs::read_to_string(unmerged_tree.join("keep_dir/data.txt")).unwrap(),
        "keep non-target"
    );
    assert!(
        report
            .trimmed_build_caches
            .contains(&unmerged_summary.plan_id)
    );

    // Tracked file inside `target/` prevented Path B from touching `target/`.
    assert!(tracked_target_tree.exists());
    assert!(tracked_in_target.is_file());
    assert!(
        !report
            .trimmed_build_caches
            .contains(&tracked_target_summary.plan_id)
    );
}

#[test]
fn path_b_refuses_non_ignored_and_symlink_target_directories() {
    let f = Fixture::new();
    let repo = f.workspace.path();
    init(repo);
    // Deliberately NO `.gitignore` entry for `target/`!
    let sup = f.host.supervisor();
    let ws = &f.scope;
    let stale_at = crate::now_iso_offset_ms(-2 * 3600 * 1000);

    let (summary, mut plan) = f.spawn("worktree", None, None);
    worker_commit(&plan);
    let wt = tree(&plan["deliveryBinding"]).to_owned();
    let non_ignored_target = setup_ignored_target(&wt, "debug/not-ignored.o");
    sup.control_session(ws, &summary.session_id, "cancel", "done", true)
        .unwrap();
    plan = sup.read_plan(&summary.plan_id).unwrap();
    plan["updatedAt"] = json!(&stale_at);
    sup.save_plan_json(&plan).unwrap();

    let report = sup.sweep_reclaimable_worktrees(ws, true, 30 * 60).unwrap();
    assert!(report.trimmed_build_caches.is_empty(), "{report:?}");
    assert!(non_ignored_target.is_file());

    #[cfg(unix)]
    {
        fs::write(repo.join(".gitignore"), "target/\n").unwrap();
        git(repo, &["add", ".gitignore"]);
        commit(repo, "ignore target");

        let outside = tempfile::tempdir().unwrap();
        let outside_file = outside.path().join("secret.txt");
        fs::write(&outside_file, "do not delete").unwrap();

        let (sym_summary, mut sym_plan) = f.spawn("worktree", None, None);
        worker_commit(&sym_plan);
        let sym_wt = tree(&sym_plan["deliveryBinding"]).to_owned();
        std::os::unix::fs::symlink(outside.path(), sym_wt.join("target")).unwrap();
        sup.control_session(ws, &sym_summary.session_id, "cancel", "done", true)
            .unwrap();
        sym_plan = sup.read_plan(&sym_summary.plan_id).unwrap();
        sym_plan["updatedAt"] = json!(&stale_at);
        sup.save_plan_json(&sym_plan).unwrap();

        let report = sup.sweep_reclaimable_worktrees(ws, true, 30 * 60).unwrap();
        assert!(!report.trimmed_build_caches.contains(&sym_summary.plan_id));
        assert!(outside_file.is_file());
        assert_eq!(fs::read_to_string(&outside_file).unwrap(), "do not delete");
    }
}

#[tokio::test]
async fn background_maintenance_triggers_throttled_worktree_gc() {
    let f = Fixture::new();
    let repo = f.workspace.path();
    init(repo);
    fs::write(repo.join(".gitignore"), "target/\n").unwrap();
    git(repo, &["add", ".gitignore"]);
    commit(repo, "ignore target");

    let sup = f.host.supervisor();
    let ws = &f.scope;
    let stale_at = crate::now_iso_offset_ms(-2 * 3600 * 1000);
    let cancel = CancellationToken::new();

    let (first_summary, mut first_plan) = f.spawn("worktree", None, None);
    let first_tree = tree(&first_plan["deliveryBinding"]).to_owned();
    setup_ignored_target(&first_tree, "debug/first.o");
    assert!(
        sup.fail_session(
            ws,
            &first_summary.session_id,
            "WORKER_FAILED",
            "Ended.",
            true
        )
        .unwrap()
    );
    first_plan = sup.read_plan(&first_summary.plan_id).unwrap();
    first_plan["updatedAt"] = json!(&stale_at);
    sup.save_plan_json(&first_plan).unwrap();

    let t0 = now_iso();
    let rep1 = f
        .host
        .run_background_maintenance(ws, &t0, None, &cancel)
        .await
        .unwrap();
    assert_eq!(rep1.reclaimed_worktrees, 1, "{rep1:?}");
    assert!(!first_tree.exists());

    // Create a second eligible stale worktree; running maintenance 5 minutes later must be throttled.
    let (second_summary, mut second_plan) = f.spawn("worktree", None, None);
    let second_tree = tree(&second_plan["deliveryBinding"]).to_owned();
    setup_ignored_target(&second_tree, "debug/second.o");
    assert!(
        sup.fail_session(
            ws,
            &second_summary.session_id,
            "WORKER_FAILED",
            "Ended.",
            true
        )
        .unwrap()
    );
    second_plan = sup.read_plan(&second_summary.plan_id).unwrap();
    second_plan["updatedAt"] = json!(&stale_at);
    sup.save_plan_json(&second_plan).unwrap();

    let t_5m = crate::now_iso_offset_ms(5 * 60 * 1000);
    let rep2 = f
        .host
        .run_background_maintenance(ws, &t_5m, None, &cancel)
        .await
        .unwrap();
    assert_eq!(rep2.reclaimed_worktrees, 0, "must throttle within 15 min");
    assert!(second_tree.exists());

    // After 16 minutes, the throttle expires and the second stale worktree is reclaimed.
    let t_16m = crate::now_iso_offset_ms(16 * 60 * 1000);
    let rep3 = f
        .host
        .run_background_maintenance(ws, &t_16m, None, &cancel)
        .await
        .unwrap();
    assert_eq!(rep3.reclaimed_worktrees, 1, "{rep3:?}");
    assert!(!second_tree.exists());
}

#[test]
fn merge_to_base_branch_auto_refreshes_advanced_base_tip_without_target_mismatch() {
    let f = Fixture::new();
    let repo = f.workspace.path();
    init(repo);
    git(repo, &["checkout", "-b", "train"]);
    fs::write(repo.join("train.txt"), "base").unwrap();
    git(repo, &["add", "train.txt"]);
    let train_t0 = commit(repo, "train base");
    git(repo, &["checkout", "-b", "feature/other"]);
    fs::write(repo.join("other.txt"), "other").unwrap();
    git(repo, &["add", "other.txt"]);
    let other_t0 = commit(repo, "other base");

    // Two parallel tasks spawned from `train` while main checkout is on `feature/other`.
    let (s1, mut p1) = f.spawn("worktree", None, Some("train"));
    let (s2, mut p2) = f.spawn("worktree", None, Some("train"));

    let wt1 = tree(&p1["deliveryBinding"]).to_owned();
    fs::write(wt1.join("first.txt"), "task-1").unwrap();
    git(&wt1, &["add", "first.txt"]);
    commit(&wt1, "task 1 change");
    p1["successCriteria"] = json!([{
        "id": "c1", "kind": "file-contains", "path": "first.txt", "expect": "task-1",
    }]);
    let sup = f.host.supervisor();
    let snap1 = sup.observe_delivery_review(&p1);
    sup.evaluate_deterministic_criteria(&mut p1);
    let mut refs1 = sup.indexed_evidence_refs_for_plan(&p1);
    refs1.insert(sup.finish_delivery_review(&mut p1, snap1, &refs1).unwrap());
    SessionSupervisor::complete_worker_plan(&mut p1, refs1);
    p1["resultAcceptance"] =
        json!({"acceptedAt": crate::now_iso_offset_ms(1), "acceptedBy": "user"});
    f.renew_lease();
    sup.save_plan_json(&p1).unwrap();

    let wt2 = tree(&p2["deliveryBinding"]).to_owned();
    fs::write(wt2.join("second.txt"), "task-2").unwrap();
    git(&wt2, &["add", "second.txt"]);
    commit(&wt2, "task 2 change");
    p2["successCriteria"] = json!([{
        "id": "c2", "kind": "file-contains", "path": "second.txt", "expect": "task-2",
    }]);
    let snap2 = sup.observe_delivery_review(&p2);
    sup.evaluate_deterministic_criteria(&mut p2);
    let mut refs2 = sup.indexed_evidence_refs_for_plan(&p2);
    refs2.insert(sup.finish_delivery_review(&mut p2, snap2, &refs2).unwrap());
    SessionSupervisor::complete_worker_plan(&mut p2, refs2);
    p2["resultAcceptance"] =
        json!({"acceptedAt": crate::now_iso_offset_ms(2), "acceptedBy": "user"});
    f.renew_lease();
    sup.save_plan_json(&p2).unwrap();

    // Snapshot BOTH cards BEFORE either merges (both carry stale targetTip and baseBranchTip = train_t0).
    let fact1 = crate::acceptance::build_handoff_fact(&p1, &s1.session_id).unwrap();
    let fact2 = crate::acceptance::build_handoff_fact(&p2, &s2.session_id).unwrap();
    assert_eq!(fact1.handoff["baseBranchTip"], train_t0);
    assert_eq!(fact2.handoff["baseBranchTip"], train_t0);
    assert_eq!(fact2.handoff["targetTip"], other_t0);

    // Also advance the main checkout on `feature/other` so `expectedTargetTip` is stale too.
    fs::write(repo.join("other.txt"), "other-updated").unwrap();
    git(repo, &["add", "other.txt"]);
    let other_t1 = commit(repo, "advance main checkout");

    let req1: crate::acceptance::HandoffCardRequest = serde_json::from_value(json!({
        "workspaceId": f.scope,
        "sessionId": s1.session_id,
        "questionId": fact1.question_id,
        "cardId": format!("card:question:{}:{}", s1.session_id, fact1.question_id),
        "action": "merge_to_base_branch",
        "operationId": "merge-parallel-1",
        "expectedTargetBranch": "feature/other",
        "expectedTargetTip": other_t0,
    }))
    .unwrap();
    f.renew_lease();
    let res1 = f.host.act_handoff_card(&req1);
    assert_eq!(res1["ok"], true, "{res1}");
    assert_eq!(res1["status"], "delivered", "{res1}");
    assert_eq!(res1["deliveryMode"], "isolated_base_worktree");
    let train_t1 = git(repo, &["rev-parse", "refs/heads/train"]);
    assert_ne!(train_t1, train_t0);

    // Click MergeToBaseBranch on Task 2 with its stale card snapshot — must auto-refresh `train` HEAD
    // to `train_t1` under `common_lock` and merge cleanly without HANDOFF_TARGET_MISMATCH / target_tip_changed.
    let req2: crate::acceptance::HandoffCardRequest = serde_json::from_value(json!({
        "workspaceId": f.scope,
        "sessionId": s2.session_id,
        "questionId": fact2.question_id,
        "cardId": format!("card:question:{}:{}", s2.session_id, fact2.question_id),
        "action": "merge_to_base_branch",
        "operationId": "merge-parallel-2",
        "expectedTargetBranch": "feature/other",
        "expectedTargetTip": other_t0,
    }))
    .unwrap();
    f.renew_lease();
    let res2 = f.host.act_handoff_card(&req2);
    assert_eq!(res2["ok"], true, "{res2}");
    assert_eq!(res2["status"], "delivered", "{res2}");
    assert_eq!(res2["deliveryMode"], "isolated_base_worktree");
    assert_eq!(res2["deliveredTargetBranch"], "train");
    let train_t2 = git(repo, &["rev-parse", "refs/heads/train"]);
    assert_ne!(train_t2, train_t1);
    assert_eq!(git(repo, &["show", "train:first.txt"]), "task-1");
    assert_eq!(git(repo, &["show", "train:second.txt"]), "task-2");
    assert_eq!(git(repo, &["branch", "--show-current"]), "feature/other");
    assert_eq!(git(repo, &["rev-parse", "HEAD"]), other_t1);
}

#[test]
fn merge_to_base_branch_conflict_preserves_conflict_files_across_projection() {
    let f = Fixture::new();
    let repo = f.workspace.path();
    init(repo);
    git(repo, &["checkout", "-b", "train"]);
    fs::write(repo.join("shared.txt"), "base-line").unwrap();
    git(repo, &["add", "shared.txt"]);
    commit(repo, "train shared base");
    git(repo, &["checkout", "-b", "feature/other"]);
    fs::write(repo.join("other.txt"), "other").unwrap();
    git(repo, &["add", "other.txt"]);
    let other_t0 = commit(repo, "other base");

    let (s1, mut p1) = f.spawn("worktree", None, Some("train"));
    let (s2, mut p2) = f.spawn("worktree", None, Some("train"));
    let sup = f.host.supervisor();

    let wt1 = tree(&p1["deliveryBinding"]).to_owned();
    fs::write(wt1.join("shared.txt"), "task-1-content").unwrap();
    git(&wt1, &["add", "shared.txt"]);
    commit(&wt1, "task 1 edit shared");
    p1["successCriteria"] = json!([{
        "id": "c1", "kind": "file-contains", "path": "shared.txt", "expect": "task-1-content",
    }]);
    let snap1 = sup.observe_delivery_review(&p1);
    sup.evaluate_deterministic_criteria(&mut p1);
    let mut refs1 = sup.indexed_evidence_refs_for_plan(&p1);
    refs1.insert(sup.finish_delivery_review(&mut p1, snap1, &refs1).unwrap());
    SessionSupervisor::complete_worker_plan(&mut p1, refs1);
    p1["resultAcceptance"] =
        json!({"acceptedAt": crate::now_iso_offset_ms(1), "acceptedBy": "user"});
    f.renew_lease();
    sup.save_plan_json(&p1).unwrap();

    let wt2 = tree(&p2["deliveryBinding"]).to_owned();
    fs::write(wt2.join("shared.txt"), "task-2-conflicting-content").unwrap();
    git(&wt2, &["add", "shared.txt"]);
    let task2_head = commit(&wt2, "task 2 conflicting edit");
    p2["successCriteria"] = json!([{
        "id": "c2", "kind": "file-contains", "path": "shared.txt", "expect": "task-2-conflicting-content",
    }]);
    let snap2 = sup.observe_delivery_review(&p2);
    sup.evaluate_deterministic_criteria(&mut p2);
    let mut refs2 = sup.indexed_evidence_refs_for_plan(&p2);
    refs2.insert(sup.finish_delivery_review(&mut p2, snap2, &refs2).unwrap());
    SessionSupervisor::complete_worker_plan(&mut p2, refs2);
    p2["resultAcceptance"] =
        json!({"acceptedAt": crate::now_iso_offset_ms(2), "acceptedBy": "user"});
    f.renew_lease();
    sup.save_plan_json(&p2).unwrap();

    // Land Task 1 onto `train` first so `train` advances.
    let fact1 = crate::acceptance::build_handoff_fact(&p1, &s1.session_id).unwrap();
    let req1: crate::acceptance::HandoffCardRequest = serde_json::from_value(json!({
        "workspaceId": f.scope,
        "sessionId": s1.session_id,
        "questionId": fact1.question_id,
        "cardId": format!("card:question:{}:{}", s1.session_id, fact1.question_id),
        "action": "merge_to_base_branch",
        "operationId": "merge-conflict-1",
        "expectedTargetBranch": "feature/other",
        "expectedTargetTip": other_t0,
    }))
    .unwrap();
    f.renew_lease();
    assert_eq!(f.host.act_handoff_card(&req1)["status"], "delivered");
    let train_t1 = git(repo, &["rev-parse", "refs/heads/train"]);

    // Now click MergeToBaseBranch on Task 2 — must hit real conflict against `train_t1`
    // and record `status: "stopped"`, `reason: "merge_conflict"`, and exact `conflictFiles`.
    let fact2 = crate::acceptance::build_handoff_fact(&p2, &s2.session_id).unwrap();
    let task2_branch = p2["deliveryBinding"]["branch"].as_str().unwrap().to_owned();
    let req2: crate::acceptance::HandoffCardRequest = serde_json::from_value(json!({
        "workspaceId": f.scope,
        "sessionId": s2.session_id,
        "questionId": fact2.question_id,
        "cardId": format!("card:question:{}:{}", s2.session_id, fact2.question_id),
        "action": "merge_to_base_branch",
        "operationId": "merge-conflict-2",
        "expectedTargetBranch": "feature/other",
        "expectedTargetTip": other_t0,
    }))
    .unwrap();
    f.renew_lease();
    let conflict = f.host.act_handoff_card(&req2);
    assert_eq!(conflict["ok"], false, "{conflict}");
    assert_eq!(conflict["handled"], true, "{conflict}");
    assert_eq!(conflict["status"], "stopped", "{conflict}");
    assert_eq!(conflict["reason"], "merge_conflict", "{conflict}");
    assert_eq!(conflict["stoppedReason"], "merge_conflict", "{conflict}");
    assert_eq!(
        conflict["conflictFiles"],
        json!(["shared.txt"]),
        "{conflict}"
    );
    assert_eq!(conflict["conflictFilesTotal"], 1, "{conflict}");
    assert_eq!(conflict["expectedBaseBranch"], "train", "{conflict}");
    assert_eq!(conflict["targetBranch"], "train", "{conflict}");
    assert_eq!(conflict["baseBranchTip"], train_t1, "{conflict}");
    assert_eq!(conflict["taskBranch"], task2_branch, "{conflict}");

    // Dirty the main checkout on `feature/other` and re-project cards:
    // active conflict facts and conflictFiles MUST NOT be overwritten by target_branch_mismatch or target_workspace_dirty.
    fs::write(repo.join("dirty.txt"), "untracked").unwrap();
    let refreshed_plan = sup.read_plan(&s2.plan_id).unwrap();
    let projected_fact =
        crate::acceptance::build_handoff_fact(&refreshed_plan, &s2.session_id).unwrap();
    assert_eq!(projected_fact.handoff["status"], "stopped");
    assert_eq!(projected_fact.handoff["stoppedReason"], "merge_conflict");
    assert_eq!(
        projected_fact.handoff["conflictFiles"],
        json!(["shared.txt"])
    );
    assert_eq!(projected_fact.handoff["expectedBaseBranch"], "train");
    assert_eq!(projected_fact.handoff["targetBranch"], "train");
    assert_eq!(projected_fact.handoff["taskBranch"], task2_branch);
    assert_eq!(projected_fact.handoff["branchMismatch"], true);

    let cards =
        crate::cards::project_workspace_cards(&sup.data_home, &f.scope, &[], &now_iso()).unwrap();
    let card = cards
        .iter()
        .find(|c| c["handoff"].is_object() && c["refs"]["sessionId"] == s2.session_id)
        .expect("conflict card must remain projected");
    assert_eq!(card["handoff"]["status"], "stopped", "{card}");
    assert_eq!(card["handoff"]["stoppedReason"], "merge_conflict", "{card}");
    assert_eq!(
        card["handoff"]["conflictFiles"],
        json!(["shared.txt"]),
        "{card}"
    );
    assert_eq!(card["handoff"]["taskBranch"], task2_branch, "{card}");
    assert!(
        card["handoff"]["actions"]
            .as_array()
            .unwrap()
            .contains(&json!("resolve_conflict_in_task"))
    );

    // Once the task commit actually lands onto `train`, read-only projection clears the conflict to `already_landed`.
    git(repo, &["branch", "-f", "train", &task2_head]);
    let landed_fact =
        crate::acceptance::build_handoff_fact(&refreshed_plan, &s2.session_id).unwrap();
    assert_eq!(landed_fact.handoff["status"], "already_landed");
    assert_eq!(landed_fact.handoff["stoppedReason"], "already_landed");
    assert!(landed_fact.handoff["conflictFiles"].is_null());
}

#[tokio::test]
async fn bound_task_commit_obeys_full_local_and_repository_vault_rules() {
    use peer_protocol::vault::*;
    use peer_store::vault_rules::TASK_COMMIT_CAPABILITY;
    for (level, rule) in [
        (LocalAccessLevel::FullLocal, None),
        (LocalAccessLevel::AskBeforeLocal, None),
        (LocalAccessLevel::SessionLocal, None),
        (
            LocalAccessLevel::FullLocal,
            Some(VaultRuleDecision::AskFirst),
        ),
        (LocalAccessLevel::FullLocal, Some(VaultRuleDecision::Deny)),
    ] {
        let f = Fixture::new();
        let repo = f.workspace.path().canonicalize().unwrap();
        let base = init(&repo);
        let supervisor = f.host.supervisor();
        crate::verifier::delegated_access(&supervisor.data_home, &f.scope).unwrap();
        let store = PolicyStore::new(&supervisor.data_home);
        let initial = store.read_existing(&f.scope).unwrap();
        store
            .update_existing(&f.scope, initial.revision, level, &now_iso())
            .unwrap();
        if let Some(decision) = rule {
            let upsert = |decision| {
                store.upsert_vault_rule(
                    UpsertVaultRule {
                        operation_id: format!("task-commit-{decision:?}"),
                        expected_revision: None,
                        rule: VaultRuleDraft {
                            id: None,
                            bot_scope: VaultBotScope::Bot {
                                bot_id: f.scope.clone(),
                            },
                            capability: TASK_COMMIT_CAPABILITY.into(),
                            scope_constraint: VaultScopeConstraint::RepoIdentity {
                                repository: VaultRepoIdentity {
                                    path: repo.to_str().unwrap().into(),
                                    repository_key: String::new(),
                                },
                            },
                            decision,
                        },
                    },
                    Some(&repo),
                    &now_iso(),
                )
            };
            assert!(upsert(VaultRuleDecision::AllowAlways).is_err());
            upsert(decision).unwrap();
        }
        let (summary, plan) = f.spawn("auto", None, None);
        let worktree = tree(&plan["deliveryBinding"]);
        fs::write(worktree.join("file"), "worker").unwrap();
        fs::write(worktree.join("other"), "unselected").unwrap();
        supervisor.promote_queued(&f.scope, true).unwrap();
        let server = start_mock_server(vec![
            Box::new(|_| {
                sse_tool_call(
                    "commit",
                    "commit_task_changes",
                    &json!({"paths":["file"],"message":"task"}),
                )
            }),
            Box::new(|_| sse_text("Commit attempt finished.")),
        ]);
        let mut prompts = CaptureApproval::default();
        let run = f
            .host
            .run_promoted_session(
                &f.scope,
                &summary.session_id,
                &mock_model(&server.endpoint),
                None,
                &mut prompts,
                6,
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(run.status, "completed", "{:?}", run.stop);
        let automatic = level == LocalAccessLevel::FullLocal && rule.is_none();
        let denied = rule == Some(VaultRuleDecision::Deny);
        let prompted = !automatic && !denied;
        let rows = ApprovalStore::new(&supervisor.data_home)
            .list(None, None)
            .unwrap();
        assert_eq!(
            prompts.0.len(),
            usize::from(prompted),
            "{level:?} {rule:?} {:?}",
            prompts.0
        );
        assert_eq!(rows.len(), usize::from(prompted));
        if prompted {
            let prompt = &prompts.0[0];
            assert_eq!(prompt["approval"]["state"], "open");
            assert_eq!(prompt["capabilityId"], TASK_COMMIT_CAPABILITY);
            assert_eq!(prompt["reasonCode"], "approval_required_no_os_sandbox");
            assert_eq!(prompt["allowedDecisions"], json!(["allow_once", "deny"]));
        }
        let plan = supervisor.read_plan(&summary.plan_id).unwrap();
        let cid = plan["delegationOrigin"]["workerConversationId"]
            .as_str()
            .unwrap();
        let messages = crate::read_full_conversation_messages(f.host.conversations(), cid).unwrap();
        let grant = messages
            .iter()
            .flat_map(|m| m["permissionGrants"].as_array().into_iter().flatten())
            .find(|g| g["capabilityId"] == TASK_COMMIT_CAPABILITY)
            .unwrap();
        assert_eq!(git(&repo, &["rev-parse", "HEAD"]), base);
        let head = git(worktree, &["rev-parse", "HEAD"]);
        if denied {
            assert_eq!(head, base);
            assert_eq!(grant["reason"], "vault_rule_denied");
            continue;
        }
        assert_eq!(grant["duration"], "once");
        assert_eq!(
            grant["reason"],
            if automatic {
                "local_access_level_full_task_commit_unboxed"
            } else {
                "approved_once_in_tui"
            }
        );
        assert_ne!(head, base);
        assert_eq!(
            git(worktree, &["diff", "--name-only", &base, &head]),
            "file"
        );
        let result = messages
            .iter()
            .flat_map(|m| m["segments"].as_array().into_iter().flatten())
            .find(|s| s["tool"] == "commit_task_changes")
            .unwrap();
        assert_eq!(result["result"]["output"]["status"], "committed");
        assert_eq!(result["result"]["output"]["commitSha"], head);
    }
}
