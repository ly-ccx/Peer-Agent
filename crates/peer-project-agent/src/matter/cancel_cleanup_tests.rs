//! Matter cancellation through the native service and real temporary Git repos.
use super::*;
#[path = "legacy_cleanup_fixture.rs"]
mod legacy;
use crate::{
    NativeProjectHost,
    supervisor::isolation_tests::{commit, git, init},
};
use std::{
    fs,
    path::{Path, PathBuf},
};

struct Fixture {
    _home: tempfile::TempDir,
    repo: tempfile::TempDir,
    host: NativeProjectHost,
    service: MatterService,
    scope: String,
    parent: String,
}

impl Fixture {
    fn new(with_git: bool) -> Self {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        if with_git {
            init(repo.path());
        }
        let host = NativeProjectHost::new(home.path(), "test", None).unwrap();
        let (workspace, profile) = host.bind_workspace(repo.path(), None).unwrap();
        host.ensure_lease(&workspace.workspace_id).unwrap();
        let service = MatterService::new(home.path());
        Self {
            _home: home,
            repo,
            host,
            service,
            scope: workspace.workspace_id,
            parent: profile.agent_conversation_id.unwrap(),
        }
    }

    fn refresh_lease(&self) {
        let epoch = self
            .host
            .lease_epoch(&self.scope)
            .expect("fixture must still hold host lease");
        self.host
            .heartbeat_logical_input(&self.scope, &epoch)
            .unwrap();
    }

    fn turn(&self) -> LiveDispatch<'_> {
        LiveDispatch {
            scope: &self.scope,
            workspace: self.repo.path(),
            conversation_id: &self.parent,
            anchors: &[],
            holds_lease: true,
        }
    }

    fn dispatch(&self, mode: &str, isolation: &str, base_ref: Option<&str>) -> Value {
        self.refresh_lease();
        let mut args = json!({
            "operationId":"dispatch", "title":"Cleanup Matter", "goal":"Exercise managed cleanup.",
            "doneMeans":["Check real Git state."], "specBody":"Specification.\n",
            "deliveryContract": if mode == "read_only" {
                "research_report"
            } else if isolation == "shared_workspace" {
                "conditional_fix"
            } else {
                "code_patch"
            },
            "workspaceMode": mode, "isolation": isolation,
        });
        if let Some(base_ref) = base_ref {
            args["baseRef"] = json!(base_ref);
        }
        let receipt = self
            .service
            .dispatch_supervised(self.host.supervisor(), &self.turn(), &args)
            .unwrap();
        assert_eq!(receipt["ok"], true, "{receipt}");
        receipt
    }

    fn run(&self, opened: &Value) -> String {
        opened["runId"].as_str().unwrap().to_owned()
    }

    fn fail(&self, opened: &Value) {
        self.fail_with_code(opened, "TEST_WORKER_FAILURE");
    }

    fn fail_with_code(&self, opened: &Value, code: &str) {
        self.refresh_lease();
        let run = self.run(opened);
        let matter = matter_id(opened).unwrap();
        assert!(
            self.host
                .supervisor()
                .fail_session(&self.scope, &run, code, "Worker ended.", true)
                .unwrap()
        );
        self.service
            .pump(self.host.supervisor(), &self.scope, &self.parent)
            .unwrap();
        // Reproduce the persisted Matter shape where the active pointer has
        // been cleared after settlement. The Run and binding come from the host.
        self.service
            .store
            .write(&self.scope, |tx| {
                let mut doc = tx.get(matter)?;
                let versions = current_versions(&doc);
                doc.as_object_mut().unwrap().remove("activeRunId");
                bump(&mut doc, true);
                tx.replace(matter, versions, &doc)
            })
            .unwrap();
        let read = self.read(matter);
        assert_eq!(read["activeRun"], Value::Null, "{read}");
        assert_eq!(read["latestRun"]["sessionId"], run, "{read}");
        assert_eq!(read["latestRun"]["state"], "settled", "{read}");
        assert_eq!(read["latestRun"]["hostStatus"], "failed", "{read}");
    }

    fn read(&self, matter: &str) -> Value {
        self.service
            .matter_read(&self.scope, &json!({"matterId":matter}))
            .unwrap()
    }

    fn cleanup(&self, opened: &Value, operation: &str, force: bool) -> Value {
        let receipt = self.cancel(opened, operation, true, force);
        assert_eq!(receipt["worktreeCleanup"], receipt["worktree"], "{receipt}");
        receipt["worktreeCleanup"].clone()
    }

    fn cancel(&self, opened: &Value, operation: &str, cleanup: bool, force: bool) -> Value {
        self.refresh_lease();
        let receipt = self.service
            .cancel_supervised(self.host.supervisor(), &self.scope, true, &json!({
                "matterId":opened["matterId"], "operationId":operation, "reason":"Discard this Matter.",
                "cleanupWorktree":cleanup, "force":force,
            }))
            .unwrap();
        assert_eq!(receipt["status"], "cancelled", "{receipt}");
        receipt
    }

    fn plan(&self, opened: &Value) -> Value {
        self.host
            .supervisor()
            .find_plan_by_session(&self.scope, &self.run(opened))
            .or_else(|| {
                self.host
                    .supervisor()
                    .legacy_cleanup_projection(&self.scope, &self.run(opened))
                    .ok()
            })
            .unwrap()
    }

    fn tree(&self, opened: &Value) -> (PathBuf, String) {
        let plan = self.plan(opened);
        let binding = &plan["deliveryBinding"];
        (
            PathBuf::from(binding["worktreePath"].as_str().unwrap()),
            binding["branch"].as_str().unwrap().to_owned(),
        )
    }

    fn assert_removed(&self, tree: &Path, branch: &str) {
        assert!(!tree.exists(), "{}", tree.display());
        assert!(
            !git(self.repo.path(), &["worktree", "list", "--porcelain"])
                .contains(tree.to_str().unwrap())
        );
        assert!(git(self.repo.path(), &["branch", "--list", branch]).is_empty());
    }
}

pub(crate) fn seed_native_scope_failure(host: &NativeProjectHost, plan: &mut Value, stopped: bool) {
    use peer_protocol::{ConversationStopObservation, NativeProcessRecorder};
    use peer_store::{NewConversation, NewConversationExecution};

    let at = "2026-12-11T00:00:00.000Z";
    let store = host.conversations();
    let worker = store
        .create(
            &NewConversation {
                title: "Isolated native worker",
                workspace_path: plan["deliveryBinding"]["executionRoot"].as_str(),
                mode: "chat",
                created_at: at,
            },
            None,
        )
        .unwrap();
    let worker_id = worker["id"].as_str().unwrap();
    let history = store.read_committed(worker_id, None, 1024 * 1024).unwrap();
    let stream = "native-worker-stream";
    let attempt = "native-worker-attempt";
    let owner = NativeProcessRecorder {
        boot_id: "test-boot".into(),
        pid: std::process::id(),
        pid_start: "test-start".into(),
        host_id: "test-host".into(),
        acquired_at: at.into(),
    };
    let (mut token, _) = store
        .claim_conversation_execution(
            &history,
            &NewConversationExecution {
                stream_id: stream,
                engine: "peer-native",
                owner: &owner,
                attribution: &json!({
                    "id":stream, "streamId":stream, "at":at, "modelProviderId":"test::test",
                    "model":"test", "role":"chat", "runId":plan["planId"], "attemptId":attempt,
                    "runtimeKind":"peer", "runtimeInstanceId":"peer-builtin", "source":"peer_provider",
                }),
                selected_model: None,
                at,
            },
            None,
        )
        .unwrap();
    if stopped {
        store.stop_conversation_admission(&mut token, at).unwrap();
        store
            .finish_conversation_execution(
                &mut token,
                &ConversationStopObservation {
                    owner,
                    observed_at: at.into(),
                    runner_idle: true,
                    admission_closed: true,
                    handles_ended: true,
                },
                at,
            )
            .unwrap();
        let usage = store.commit_conversation_usage(&token).unwrap();
        store
            .acknowledge_conversation_usage(&mut token, usage, at)
            .unwrap();
    }
    let plan_id = plan["planId"].clone();
    let origin = &mut plan["delegationOrigin"];
    origin["workerConversationId"] = worker["id"].clone();
    origin["runtimeOutcome"] = json!("unknown");
    origin["runtimeAdmission"] = json!({
        "generation":origin["executionGeneration"], "epoch":0,
        "identity":{"runRuntimeKind":"peer", "runId":plan_id, "attemptId":attempt},
    });
    plan["runner"] = json!({"status":"blocked", "blockedReason":"execution_outcome_unknown"});
    if plan["failure"]["code"] != "write_scope_changed" {
        plan["delegationOrigin"]["runtimeOutcome"] = Value::Null;
        plan["runner"] = json!({"status":"failed"});
    }
}

#[test]
fn matter_cancel_reconciles_legacy_settled_scope_failure_without_active_run() {
    for checkout_present in [true, false] {
        let fixture = Fixture::new(true);
        let opened = fixture.dispatch("worktree", "worktree", None);
        let (tree, branch) = fixture.tree(&opened);
        fixture.fail_with_code(&opened, "write_scope_changed");
        fixture.cancel(&opened, "cancel-without-cleanup", false, false);
        let matter = matter_id(&opened).unwrap();
        let read = fixture.read(matter);
        assert_eq!(read["activeRun"], Value::Null, "{read}");
        assert_eq!(read["matter"]["cancelledRunId"], Value::Null, "{read}");
        assert_eq!(read["latestRun"]["hostStatus"], "failed", "{read}");
        let mut plan = fixture.plan(&opened);
        seed_native_scope_failure(&fixture.host, &mut plan, true);
        let repo = fixture.repo.path();
        let main = git(repo, &["rev-parse", "HEAD"]);
        fs::write(repo.join("main-draft"), "preserve main").unwrap();
        let main_status = git(repo, &["status", "--porcelain"]);
        if !checkout_present {
            git(repo, &["worktree", "remove", tree.to_str().unwrap()]);
            git(repo, &["branch", "-D", &branch]);
        }
        legacy::install(&fixture, &opened, &plan);
        let doc = fixture
            .service
            .store
            .require(&fixture.scope, peer_store::matter::MatterQuery::get(matter))
            .unwrap();
        assert_eq!(doc["status"], "cancelled");
        assert_eq!(doc["cancelSettling"], false);
        for key in ["activeRunId", "cancelledRunId", "cancelCleanupRunId"] {
            assert!(doc[key].is_null(), "{key}");
        }
        fixture
            .host
            .supervisor()
            .legacy_cleanup_projection(&fixture.scope, &fixture.run(&opened))
            .unwrap();
        let kept = fixture.cleanup(&opened, "keep-unresolved", false);
        assert_eq!(
            kept["reason"], "worktree_cleanup_reconciliation_required",
            "{kept}"
        );
        assert!(
            kept["message"].as_str().unwrap().contains("force: true"),
            "{kept}"
        );
        assert_eq!(tree.exists(), checkout_present);
        let forced = fixture.cleanup(&opened, "force-legacy", true);
        assert_eq!(forced["cleaned"], true, "{forced}");
        assert_eq!(forced["forced"], true, "{forced}");
        assert_eq!(forced["branchDeleted"], checkout_present, "{forced}");
        if !checkout_present {
            assert_eq!(forced["branchReason"], "branch_already_absent", "{forced}");
        }
        fixture.assert_removed(&tree, &branch);
        let after = fixture.plan(&opened);
        assert_eq!(after["status"], "failed");
        assert_eq!(after["failure"]["code"], "write_scope_changed");
        assert_eq!(after["worktreeWriteRecovery"]["disposition"], "discard");
        assert_eq!(
            after["worktreeWriteRecovery"]["priorBlockedReason"],
            "execution_outcome_unknown"
        );
        assert_eq!(git(repo, &["rev-parse", "HEAD"]), main);
        assert_eq!(git(repo, &["status", "--porcelain"]), main_status);
        assert_eq!(
            fs::read_to_string(repo.join("main-draft")).unwrap(),
            "preserve main"
        );
        let repeated = fixture.cleanup(&opened, "repeat-legacy", true);
        assert_eq!(repeated["reason"], "already_cleaned", "{repeated}");
    }
}

#[test]
fn matter_cancel_failed_run_preserves_dirty_tree_until_force_retry() {
    let fixture = Fixture::new(true);
    let opened = fixture.dispatch("worktree", "worktree", None);
    let (tree, branch) = fixture.tree(&opened);
    fixture.fail(&opened);
    assert_eq!(
        fixture.read(matter_id(&opened).unwrap())["latestRun"]["worktreePath"],
        json!(tree)
    );
    fs::write(tree.join("untracked"), "keep until approved").unwrap();

    let dirty = fixture.cleanup(&opened, "keep-dirty", false);
    assert_eq!(dirty["cleaned"], false, "{dirty}");
    assert_eq!(dirty["reason"], "dirty_worktree", "{dirty}");
    assert!(tree.join("untracked").is_file());
    assert!(!git(fixture.repo.path(), &["branch", "--list", &branch]).is_empty());

    assert_eq!(
        fixture.cleanup(&opened, "force", true),
        json!({"cleaned":true, "forced":true, "branch":branch, "branchDeleted":true})
    );
    fixture.assert_removed(&tree, &branch);
    let repeated = fixture.cleanup(&opened, "already-cleaned", true);
    assert_eq!(repeated["reason"], "already_cleaned", "{repeated}");
    assert_eq!(repeated["branchDeleted"], false, "{repeated}");
    assert_eq!(
        repeated["branchReason"], "branch_already_absent",
        "{repeated}"
    );
}

#[test]
fn matter_cancel_active_run_deletes_zero_commit_branch_from_unmerged_baseline() {
    let fixture = Fixture::new(true);
    let repo = fixture.repo.path();
    git(repo, &["checkout", "-b", "dev-baseline"]);
    fs::write(repo.join("alternate"), "alternate base").unwrap();
    git(repo, &["add", "alternate"]);
    let baseline = commit(repo, "alternate base");
    git(repo, &["checkout", "main"]);
    let opened = fixture.dispatch("worktree", "worktree", Some("dev-baseline"));
    let (tree, branch) = fixture.tree(&opened);
    assert_eq!(git(&tree, &["rev-parse", "HEAD"]), baseline);
    assert_eq!(
        fixture.read(matter_id(&opened).unwrap())["activeRun"]["sessionId"],
        opened["runId"]
    );
    fs::write(repo.join("new-main"), "main advanced").unwrap();
    git(repo, &["add", "new-main"]);
    let main = commit(repo, "advance main");

    fs::write(tree.join("draft"), "pending user confirmation").unwrap();
    let kept = fixture.cleanup(&opened, "cancel-live", false);
    assert_eq!(kept["reason"], "dirty_worktree", "{kept}");
    assert!(tree.join("draft").exists());
    let cleanup = fixture.cleanup(&opened, "force-live", true);
    assert_eq!(cleanup["cleaned"], true, "{cleanup}");
    assert_eq!(cleanup["branchDeleted"], true, "{cleanup}");
    fixture.assert_removed(&tree, &branch);
    assert_eq!(git(repo, &["rev-parse", "refs/heads/main"]), main);
    assert_eq!(
        git(repo, &["rev-parse", "refs/heads/dev-baseline"]),
        baseline
    );
}

#[test]
fn matter_cancel_retries_interrupted_worktree_write_after_user_confirms_discard() {
    let fixture = Fixture::new(true);
    let opened = fixture.dispatch("worktree", "worktree", None);
    let (tree, branch) = fixture.tree(&opened);
    let mut plan = fixture.plan(&opened);
    plan["status"] = json!("paused");
    plan["delegationOrigin"]["phase"] = json!("blocked");
    plan["runner"] = json!({
        "status":"blocked", "blockedReason":"worktree_write_reconciliation_required",
    });
    fixture.host.supervisor().save_plan_json(&plan).unwrap();
    fs::write(tree.join("draft"), "interrupted change").unwrap();
    let repo = fixture.repo.path();
    let main = git(repo, &["rev-parse", "HEAD"]);

    let kept = fixture.cleanup(&opened, "keep-interrupted", false);
    assert_eq!(
        kept["reason"], "worktree_cleanup_reconciliation_required",
        "{kept}"
    );
    assert!(
        kept["message"].as_str().unwrap().contains("force: true"),
        "{kept}"
    );
    assert_eq!(
        fs::read_to_string(tree.join("draft")).unwrap(),
        "interrupted change"
    );
    let forced = fixture.cleanup(&opened, "force-interrupted", true);
    assert_eq!(
        forced,
        json!({"cleaned":true, "forced":true, "branch":branch, "branchDeleted":true})
    );
    fixture.assert_removed(&tree, &branch);
    let closed = fixture.plan(&opened);
    assert_eq!(
        closed["worktreeWriteRecovery"]["priorBlockedReason"],
        "worktree_write_reconciliation_required"
    );
    assert!(closed["runner"]["blockedReason"].is_null());
    assert_eq!(git(repo, &["rev-parse", "HEAD"]), main);
    assert!(git(repo, &["status", "--porcelain"]).is_empty());
}

#[test]
fn matter_cancel_force_preserves_unsettled_execution_and_invalid_binding() {
    for stopped in [false, true] {
        let fixture = Fixture::new(true);
        let opened = fixture.dispatch("worktree", "worktree", None);
        let (tree, branch) = fixture.tree(&opened);
        fixture.fail_with_code(&opened, "write_scope_changed");
        fixture.cancel(&opened, "cancel-without-cleanup", false, false);
        let mut plan = fixture.plan(&opened);
        seed_native_scope_failure(&fixture.host, &mut plan, stopped);
        if stopped {
            plan["deliveryBinding"]["executionRoot"] = json!(fixture.repo.path());
        }
        legacy::blocked(&fixture, &opened, &plan);
        assert!(tree.is_dir());
        assert!(!git(fixture.repo.path(), &["branch", "--list", &branch]).is_empty());
        assert!(
            fixture
                .host
                .supervisor()
                .legacy_cleanup_projection(&fixture.scope, &fixture.run(&opened))
                .is_err()
        );
    }
}

#[test]
fn matter_cancel_force_preserves_an_unfinished_merge_in_target_checkout() {
    let fixture = Fixture::new(true);
    let opened = fixture.dispatch("worktree", "worktree", None);
    let (tree, branch) = fixture.tree(&opened);
    fixture.fail_with_code(&opened, "write_scope_changed");
    fixture.cancel(&opened, "cancel-without-cleanup", false, false);
    let mut plan = fixture.plan(&opened);
    seed_native_scope_failure(&fixture.host, &mut plan, true);
    legacy::install(&fixture, &opened, &plan);
    let repo = fixture.repo.path();
    fs::write(tree.join("file"), "task change").unwrap();
    git(&tree, &["add", "file"]);
    let task = commit(&tree, "task change");
    fs::write(repo.join("file"), "main change").unwrap();
    git(repo, &["add", "file"]);
    let main = commit(repo, "main change");
    let merge = std::process::Command::new("git")
        .current_dir(repo)
        .args(["merge", "--no-edit", &task])
        .output()
        .unwrap();
    assert!(!merge.status.success());
    let unmerged = git(repo, &["ls-files", "--unmerged"]);
    assert!(!unmerged.is_empty());

    let kept = fixture.cleanup(&opened, "force-during-merge", true);
    assert_eq!(kept["cleaned"], false, "{kept}");
    assert_eq!(
        kept["reason"], "worktree_cleanup_reconciliation_required",
        "{kept}"
    );
    assert!(
        kept["message"]
            .as_str()
            .unwrap()
            .contains("unfinished Git operation")
    );
    assert!(tree.is_dir());
    assert_eq!(git(&tree, &["rev-parse", &branch]), task);
    assert_eq!(git(repo, &["rev-parse", "HEAD"]), main);
    assert_eq!(git(repo, &["ls-files", "--unmerged"]), unmerged);
    assert!(repo.join(".git/MERGE_HEAD").is_file());
    assert!(fixture.plan(&opened)["worktreeWriteRecovery"].is_null());
}

#[test]
fn matter_cancel_force_preserves_claims_inside_a_removed_worktree() {
    use peer_protocol::{ExecutionResourceOwner, ExecutionResourceScope};
    use peer_store::{ExecutionResourceStore, ResourceAcquire};

    let fixture = Fixture::new(true);
    let opened = fixture.dispatch("worktree", "worktree", None);
    let (tree, branch) = fixture.tree(&opened);
    fixture.fail_with_code(&opened, "write_scope_changed");
    fixture.cancel(&opened, "cancel-without-cleanup", false, false);
    let mut plan = fixture.plan(&opened);
    seed_native_scope_failure(&fixture.host, &mut plan, true);
    legacy::install(&fixture, &opened, &plan);
    let file = tree.join("file");
    let mut resources = ExecutionResourceStore::open_or_initialize(fixture._home.path()).unwrap();
    let at = "2026-12-11T00:00:00.000Z";
    let ResourceAcquire::Acquired(claim) = resources
        .acquire_owned(
            ExecutionResourceOwner::DirectTurn {
                workspace_id: fixture.scope.clone(),
                conversation_id: fixture.parent.clone(),
                turn_id: "other-turn".into(),
                tool_call_id: "other-call".into(),
                host_epoch: "test-live-host".into(),
            },
            &[ExecutionResourceScope::File {
                path: file.to_str().unwrap().to_owned(),
            }],
            None,
            at,
        )
        .unwrap()
    else {
        panic!("expected file claim");
    };
    let repo = fixture.repo.path();
    git(repo, &["worktree", "remove", tree.to_str().unwrap()]);
    let kept = fixture.cleanup(&opened, "force-with-resource-claim", true);
    assert_eq!(kept["reason"], "worktree_resource_busy", "{kept}");
    assert!(kept["message"].is_string());
    assert!(!git(repo, &["branch", "--list", &branch]).is_empty());
    assert!(fixture.plan(&opened)["worktreeWriteRecovery"].is_null());
    resources.finish_owned(&claim, at).unwrap();
    let forced = fixture.cleanup(&opened, "force-after-resource-release", true);
    assert_eq!(forced["branchDeleted"], true, "{forced}");
    fixture.assert_removed(&tree, &branch);
}

#[test]
fn matter_cancel_force_reconciles_an_interrupted_plan_with_durable_stop_proof() {
    let fixture = Fixture::new(true);
    let opened = fixture.dispatch("worktree", "worktree", None);
    let (tree, branch) = fixture.tree(&opened);
    fixture.fail_with_code(&opened, "write_scope_changed");
    fixture.cancel(&opened, "cancel-without-cleanup", false, false);
    let mut plan = fixture.plan(&opened);
    seed_native_scope_failure(&fixture.host, &mut plan, true);
    plan["status"] = json!("interrupted");
    plan["delegationOrigin"]["phase"] = json!("interrupted");
    plan["delegationOrigin"]["runtimeOutcome"] = Value::Null;
    plan["runner"] = json!({"status":"paused"});
    legacy::install(&fixture, &opened, &plan);
    fs::write(tree.join("draft"), "interrupted write").unwrap();

    let kept = fixture.cleanup(&opened, "keep-interrupted", false);
    assert_eq!(
        kept["reason"], "worktree_cleanup_reconciliation_required",
        "{kept}"
    );
    assert!(tree.join("draft").exists());
    let forced = fixture.cleanup(&opened, "force-interrupted", true);
    assert_eq!(forced["branchDeleted"], true, "{forced}");
    let closed = fixture.plan(&opened);
    assert_eq!(closed["status"], "failed");
    assert_eq!(closed["worktreeWriteRecovery"]["disposition"], "discard");
    assert_eq!(closed["legacyInterrupted"], false);
    assert_eq!(
        fixture
            .service
            .store
            .require(
                &fixture.scope,
                peer_store::matter::MatterQuery::get(matter_id(&opened).unwrap())
            )
            .unwrap()["status"],
        "cancelled"
    );
    fixture.assert_removed(&tree, &branch);
}

#[test]
fn matter_cancel_legacy_cleanup_receipt_only_retires_branch_at_frozen_base() {
    for committed in [false, true] {
        let fixture = Fixture::new(true);
        let opened = fixture.dispatch("worktree", "worktree", None);
        let (tree, branch) = fixture.tree(&opened);
        let repo = fixture.repo.path();
        if committed {
            fs::write(tree.join("worker"), "commit without a recorded receipt").unwrap();
            git(&tree, &["add", "worker"]);
            commit(&tree, "task commit");
        }
        fixture.fail(&opened);
        fixture.cancel(&opened, "cancel-without-cleanup", false, false);
        git(repo, &["worktree", "remove", tree.to_str().unwrap()]);
        let mut plan = fixture.plan(&opened);
        seed_native_scope_failure(&fixture.host, &mut plan, true);
        plan["worktreeCleanup"] = json!({"status":"cleaned", "discarded":true});
        legacy::install(&fixture, &opened, &plan);
        let cleanup = fixture.cleanup(&opened, "force-old-receipt", true);
        assert_eq!(cleanup["cleaned"], true, "{cleanup}");
        assert_eq!(cleanup["branchDeleted"], !committed, "{cleanup}");
        if committed {
            assert_eq!(
                cleanup["branchReason"], "branch_identity_mismatch",
                "{cleanup}"
            );
            assert!(!git(repo, &["branch", "--list", &branch]).is_empty());
        } else {
            fixture.assert_removed(&tree, &branch);
        }
    }
}

#[test]
fn matter_cancel_preserves_committed_branch_until_force_retry() {
    let fixture = Fixture::new(true);
    let repo = fixture.repo.path();
    let main = git(repo, &["rev-parse", "HEAD"]);
    let opened = fixture.dispatch("worktree", "worktree", None);
    let (tree, branch) = fixture.tree(&opened);
    fs::write(tree.join("worker"), "a task commit").unwrap();
    git(&tree, &["add", "worker"]);
    let tip = commit(&tree, "task result");

    let kept = fixture.cleanup(&opened, "keep-commits", false);
    assert_eq!(kept["cleaned"], true, "{kept}");
    assert_eq!(kept["branchDeleted"], false, "{kept}");
    assert_eq!(kept["branchReason"], "branch_has_commits", "{kept}");
    assert!(!tree.exists());
    assert_eq!(
        git(repo, &["rev-parse", &format!("refs/heads/{branch}")]),
        tip
    );

    let removed = fixture.cleanup(&opened, "discard-commits", true);
    assert_eq!(removed["branchDeleted"], true, "{removed}");
    fixture.assert_removed(&tree, &branch);
    assert_eq!(git(repo, &["rev-parse", "refs/heads/main"]), main);
}

#[test]
fn matter_cancel_retries_all_runs_of_a_matter_after_dirty_stop() {
    let fixture = Fixture::new(true);
    let first = fixture.dispatch("worktree", "worktree", None);
    let (old_tree, old_branch) = fixture.tree(&first);
    fixture.refresh_lease();
    let second = fixture.service.handoff_supervised(
        fixture.host.supervisor(), &fixture.turn(), &json!({
            "matterId":first["matterId"], "operationId":"handoff", "brief":"Continue in a new tree.\n",
        })
    ).unwrap();
    let (latest_tree, latest_branch) = fixture.tree(&second);
    assert_ne!(latest_tree, old_tree);
    assert_ne!(latest_branch, old_branch);
    fixture.fail(&second);
    fs::write(latest_tree.join("draft"), "dirty latest").unwrap();

    let dirty = fixture.cleanup(&first, "dirty-latest", false);
    assert_eq!(dirty["reason"], "dirty_worktree", "{dirty}");
    assert!(old_tree.is_dir() && latest_tree.is_dir());

    let clean = fixture.cleanup(&first, "force-all", true);
    let targets = clean["targets"].as_array().unwrap();
    assert_eq!(targets.len(), 2, "{clean}");
    assert_eq!(targets[0]["branch"], latest_branch, "{clean}");
    assert_eq!(targets[1]["branch"], old_branch, "{clean}");
    assert!(
        targets
            .iter()
            .all(|target| target["cleaned"] == true && target["branchDeleted"] == true)
    );
    fixture.assert_removed(&latest_tree, &latest_branch);
    fixture.assert_removed(&old_tree, &old_branch);
}

#[test]
fn matter_cancel_cleans_missing_tree_and_protects_branch_checked_out_elsewhere() {
    let fixture = Fixture::new(true);
    let repo = fixture.repo.path();
    let opened = fixture.dispatch("worktree", "worktree", None);
    let (tree, branch) = fixture.tree(&opened);
    let elsewhere = tempfile::tempdir().unwrap();
    let checkout = elsewhere.path().join("checkout");
    git(
        repo,
        &[
            "worktree",
            "move",
            tree.to_str().unwrap(),
            checkout.to_str().unwrap(),
        ],
    );
    let kept = fixture.cleanup(&opened, "keep-checkout", true);
    assert_eq!(kept["cleaned"], true, "{kept}");
    assert_eq!(kept["branchDeleted"], false, "{kept}");
    assert_eq!(kept["branchReason"], "branch_checked_out", "{kept}");
    assert_eq!(git(&checkout, &["branch", "--show-current"]), branch);
    git(repo, &["worktree", "remove", checkout.to_str().unwrap()]);
    let cleanup = fixture.cleanup(&opened, "remove-unchecked", false);
    assert_eq!(cleanup["branchDeleted"], true, "{cleanup}");
    fixture.assert_removed(&tree, &branch);

    // A branch created after its cleanup is outside the old Matter's lifetime.
    git(repo, &["branch", &branch]);
    let repeated = fixture.cleanup(&opened, "repeat-after-recreation", true);
    assert_eq!(repeated["reason"], "already_cleaned", "{repeated}");
    assert!(!git(repo, &["branch", "--list", &branch]).is_empty());
}

#[test]
fn matter_cancel_recovers_legacy_prior_worktree_path_after_manual_directory_removal() {
    let fixture = Fixture::new(true);
    let opened = fixture.dispatch("worktree", "worktree", None);
    let (tree, branch) = fixture.tree(&opened);
    fixture.fail(&opened);
    fs::remove_dir_all(&tree).unwrap();
    let mut plan = fixture.plan(&opened);
    seed_native_scope_failure(&fixture.host, &mut plan, true);
    crate::worktree::block_binding(&mut plan["deliveryBinding"], "verify", "worktree_missing");
    legacy::install(&fixture, &opened, &plan);

    let cleanup = fixture.cleanup(&opened, "remove-stale-registration", false);
    assert_eq!(cleanup["branchDeleted"], true, "{cleanup}");
    fixture.assert_removed(&tree, &branch);
}

#[test]
fn matter_cancel_reports_no_worktree_for_shared_and_read_only_runs_and_no_run_for_draft() {
    for (mode, isolation) in [("worktree", "shared_workspace"), ("read_only", "none")] {
        let fixture = Fixture::new(false);
        let opened = fixture.dispatch(mode, isolation, None);
        let cleanup = fixture.cleanup(&opened, "cancel-with-no-tree", false);
        assert_eq!(cleanup, json!({"cleaned":false, "reason":"no_worktree"}));
    }
    let fixture = Fixture::new(false);
    let draft = fixture
        .service
        .create_user(
            &fixture.scope,
            "draft",
            Brief {
                title: "Draft".into(),
                goal: "Never dispatched".into(),
                constraints: vec![],
                done_means: DoneMeans::Text("None.".into()),
            },
        )
        .unwrap();
    let cleanup = fixture.cleanup(&draft.receipt, "cancel-draft", false);
    assert_eq!(cleanup, json!({"cleaned":false, "reason":"no_run"}));
}

#[test]
fn matter_cancel_leaves_a_foreign_branch_with_a_peer_task_prefix() {
    let fixture = Fixture::new(true);
    let repo = fixture.repo.path();
    let opened = fixture.dispatch("worktree", "worktree", None);
    let (tree, original) = fixture.tree(&opened);
    fixture.fail(&opened);
    git(repo, &["worktree", "remove", tree.to_str().unwrap()]);
    // An old binding can outlive a checkout. The task prefix alone grants
    // no authority to remove a different local branch from that repository.
    let foreign = "PeerAgent/task/user-work-0000000000000000";
    git(repo, &["branch", foreign]);
    let mut plan = fixture.plan(&opened);
    seed_native_scope_failure(&fixture.host, &mut plan, true);
    plan["deliveryBinding"]["branch"] = json!(foreign);
    plan["deliveryBinding"]["taskBranch"] = json!(foreign);
    legacy::blocked(&fixture, &opened, &plan);
    assert!(!git(repo, &["branch", "--list", foreign]).is_empty());
    assert!(!git(repo, &["branch", "--list", &original]).is_empty());
}

#[test]
fn owner_legacy_fenced_checkout() {
    use peer_store::matter::worktree_fences::{Stop, WorkerKey};
    for mode in ["clean", "missing", "dirty", "listener", "ahead"] {
        let f = Fixture::new(true);
        if mode == "clean" {
            for n in 0..60 {
                f.refresh_lease();
                let draft = f
                    .service
                    .create_user(
                        &f.scope,
                        &format!("draft-{n}"),
                        Brief {
                            title: format!("History {n}"),
                            goal: "Never dispatched".into(),
                            constraints: vec![],
                            done_means: DoneMeans::Text("None.".into()),
                        },
                    )
                    .unwrap();
                f.cancel(&draft.receipt, &format!("cancel-{n}"), false, false);
            }
        }
        let opened = f.dispatch("worktree", "worktree", None);
        let (tree, branch) = f.tree(&opened);
        f.fail(&opened);
        f.cancel(&opened, "cancel-owner", false, false);
        let supervisor = f.host.supervisor();
        let plan = f.plan(&opened);
        let view = supervisor.worker_view(&plan).unwrap();
        let key: WorkerKey = serde_json::from_value(view.clone()).unwrap();
        let id = key.worktree_id.as_deref().unwrap();
        f.service
            .transition_worker(
                &f.scope,
                &key,
                view["version"].as_u64().unwrap(),
                Stop::Abandon("outcome_unknown"),
            )
            .unwrap();
        if mode == "clean" {
            let list = supervisor.fenced_cleanup_candidates(&f.scope).unwrap();
            assert_eq!(list["candidates"][0]["matterNumber"], 61, "{list}");
            if let Ok(out) = std::env::var("PEER_TEST_EXPORT_CHECKOUT") {
                f.host.release_all_leases();
                let home = f._home.keep();
                let repo = f.repo.keep();
                std::fs::OpenOptions::new().create_new(true).write(true).open(out).and_then(|mut file|std::io::Write::write_all(&mut file,json!({"home":home,"repo":repo,"workspaceId":f.scope,"candidate":list["candidates"][0]}).to_string().as_bytes())).unwrap();
                return;
            }
        }
        if mode == "clean" {
            let target = crate::worktree::workbench::Tree {
                binding: supervisor.index_binding(&plan).unwrap().unwrap(),
                plan: plan.clone(),
            };
            let preview = supervisor
                .preview_tree(
                    &f.scope,
                    "bot",
                    1,
                    &target,
                    peer_protocol::orchestration::SAFE,
                )
                .unwrap();
            let blocked = &preview["targets"][0];
            assert_eq!(blocked["decision"], "blocked", "{preview}");
            assert!(
                blocked["reasons"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("WORKTREE_FENCED")),
                "{preview}"
            );
        }
        let clear = |yes, dirty| supervisor.owner_clear_fence(&f.scope, id, yes, dirty, true);
        assert_eq!(
            supervisor.authorize_plan(&plan).unwrap_err().code,
            "WORKTREE_FENCED"
        );
        assert_eq!(
            clear(false, false).unwrap_err().code,
            "OWNER_CONFIRMATION_REQUIRED"
        );
        assert_eq!(
            supervisor
                .owner_clear_fence(&f.scope, "primary", true, true, true)
                .unwrap_err()
                .code,
            "PRIMARY_WORKTREE_FORBIDDEN"
        );
        match mode {
            "dirty" => fs::write(tree.join("draft"), "keep").unwrap(),
            "missing" => fs::remove_dir_all(&tree).unwrap(),
            "ahead" => {
                git(&tree, &["commit", "--allow-empty", "-m", "ahead"]);
            }
            "listener" => {
                #[cfg(unix)]
                {
                    use std::{
                        io::{BufRead, BufReader},
                        process::{Command, Stdio},
                    };
                    let mut child=Command::new("python3").args(["-c","import socket,time;s=socket.socket();s.bind(('127.0.0.1',0));s.listen();print(s.getsockname()[1],flush=True);time.sleep(15)"]).current_dir(&tree).stdout(Stdio::piped()).spawn().unwrap();
                    let port = BufReader::new(child.stdout.take().unwrap())
                        .lines()
                        .next()
                        .unwrap()
                        .unwrap()
                        .parse::<u16>()
                        .unwrap();
                    let blocked = clear(true, true);
                    let _ = child.kill();
                    let _ = child.wait();
                    let blocked = blocked.unwrap();
                    assert_eq!(blocked["code"], "LIVE_PORT_PROCESS_DETECTED", "{blocked}");
                    assert_eq!(blocked["listeningPorts"], json!([port]));
                }
            }
            _ => {}
        }
        let list = supervisor.fenced_cleanup_candidates(&f.scope).unwrap();
        assert_eq!(list["candidates"][0]["matterStatus"], "cancelled", "{list}");
        assert_eq!(list["candidates"][0]["canOwnerManualClear"], true, "{list}");
        if mode == "dirty" || mode == "ahead" {
            let denied = clear(true, false).unwrap();
            assert_eq!(
                denied["code"], "WORKTREE_DIRTY_CONFIRMATION_REQUIRED",
                "{denied}"
            );
            assert_eq!(denied["candidate"]["canOwnerManualClear"], true);
            assert!(tree.exists());
            assert_eq!(supervisor.worker_view(&plan).unwrap()["fenced"], true);
        }
        let receipt = clear(true, mode == "dirty" || mode == "ahead").unwrap();
        assert_eq!(receipt["directoryRemoved"], true, "{mode} {receipt}");
        f.assert_removed(&tree, &branch);
        assert_eq!(clear(true, false).unwrap()["alreadyCleared"], true);
        let rows = supervisor.fenced_cleanup_candidates(&f.scope).unwrap();
        assert_eq!(rows["candidates"], json!([]), "{rows}");
        let fence = f
            .service
            .store
            .require(
                &f.scope,
                peer_store::matter::MatterQuery::worker_fence(&key),
            )
            .unwrap()
            .unwrap();
        assert!(!fence.fenced);
        assert_eq!(fence.disposition, "abandoned");
        assert!(
            fence
                .proof
                .unwrap()
                .starts_with("owner_manual_attestation:")
        );
    }
}

#[test]
fn r20_owner_reconciles_legacy_checkout_without_reopening_worker_admission() {
    use peer_store::matter::{
        MATTER_DATABASE,
        worktree_fences::{Stop, WorkerKey},
    };
    for case in [
        "settling",
        "missing",
        "broken",
        "orphan",
        "null-index",
        "detached",
        "boundary",
    ] {
        let f = Fixture::new(true);
        let opened = f.dispatch("worktree", "worktree", None);
        let (tree, _) = f.tree(&opened);
        f.fail(&opened);
        f.cancel(&opened, "cancel-legacy", false, false);
        let host = f.host.supervisor();
        let plan = f.plan(&opened);
        let view = host.worker_view(&plan).unwrap();
        let key: WorkerKey = serde_json::from_value(view.clone()).unwrap();
        let db = rusqlite::Connection::open(f._home.path().join(MATTER_DATABASE)).unwrap();
        if case == "settling" {
            db.execute_batch("UPDATE matters SET number=61; INSERT INTO matter_run_leases SELECT run_id,matter_id,1,1,1200,'active','legacy',epoch FROM matter_runs;").unwrap();
        } else {
            db.execute_batch("UPDATE matters SET number=11").unwrap();
        }
        f.service
            .transition_worker(
                &f.scope,
                &key,
                view["version"].as_u64().unwrap(),
                Stop::Abandon("outcome_unknown"),
            )
            .unwrap();
        match case {
            "settling"=>db.execute_batch("UPDATE matter_runs SET state='effect_unknown'; UPDATE matters SET active_run_id=(SELECT run_id FROM matter_runs),status='in_progress',cancel_json=json_set(cancel_json,'$.settling',json('true')),brief_json=json_set(brief_json,'$.cancelSettling',json('true'),'$.status','in_progress');").unwrap(),
            "missing"=>fs::remove_dir_all(&tree).unwrap(),
            "broken"=>fs::write(tree.join(".git"),"gitdir: invalid\n").unwrap(),
            "detached"=>{
                let marker=fs::read_to_string(tree.join(".git")).unwrap();
                let registration=Path::new(marker.trim().strip_prefix("gitdir: ").unwrap());
                assert!(registration.starts_with(f.repo.path().canonicalize().unwrap().join(".git/worktrees")));
                fs::remove_dir_all(registration).unwrap();
            },
            "orphan"|"null-index"=>{
                // Build a pre-index legacy fixture in the disposable database.
                if case=="null-index"{db.execute_batch("UPDATE worker_fences SET worktree_id=NULL").unwrap();}
                db.execute_batch("PRAGMA foreign_keys=OFF; DELETE FROM managed_worktrees; PRAGMA foreign_keys=ON").unwrap();
            },
            "boundary"=>{
                db.execute("UPDATE managed_worktrees SET binding_key=json_set(binding_key,'$.path',?1)",[f.repo.path().to_str().unwrap()]).unwrap();
                assert_eq!(host.fenced_cleanup_candidates(&f.scope).unwrap()["candidates"][0]["canOwnerManualClear"],false);
                assert!(host.owner_clear_fence(&f.scope,key.worktree_id.as_deref().unwrap(),true,true,true).is_err());
                assert!(tree.exists() && f.repo.path().join(".git").exists());
                continue
            },
            _=>unreachable!()
        }
        f.refresh_lease();
        let list = host.fenced_cleanup_candidates(&f.scope).unwrap();
        let c = &list["candidates"][0];
        assert_eq!(
            c["matterNumber"],
            if case == "settling" { 61 } else { 11 },
            "{case} {list}"
        );
        assert_eq!(c["canOwnerManualClear"], true, "{case} {list}");
        let id = c["worktreeId"].as_str().unwrap();
        let dirty = matches!(case, "broken" | "detached");
        if dirty {
            assert_eq!(c["gitStateUnknown"], true);
            assert_eq!(
                host.owner_clear_fence(&f.scope, id, true, false, true)
                    .unwrap()["code"],
                "WORKTREE_DIRTY_CONFIRMATION_REQUIRED"
            );
            assert!(tree.exists());
        }
        let result = host
            .owner_clear_fence(&f.scope, id, true, dirty, true)
            .unwrap();
        assert_eq!(result["directoryRemoved"], true, "{case} {result}");
        assert!(!tree.exists());
        assert_eq!(
            host.fenced_cleanup_candidates(&f.scope).unwrap()["candidates"],
            json!([]),
            "{case}"
        );
        assert_eq!(
            host.owner_clear_fence(&f.scope, id, true, false, true)
                .unwrap()["alreadyCleared"],
            true
        );
        assert!(db.prepare("SELECT 1 FROM worker_fences WHERE disposition='abandoned' AND fenced=0 AND proof_ref LIKE 'owner_manual_attestation:%'").unwrap().exists([]).unwrap());
        assert!(db.prepare("SELECT 1 FROM matters WHERE active_run_id IS NULL AND status='cancelled' AND brief_json->>'cancelSettling'=0").unwrap().exists([]).unwrap());
        if case == "settling" {
            assert!(
                db.prepare("SELECT 1 FROM matter_runs WHERE state='settled'")
                    .unwrap()
                    .exists([])
                    .unwrap()
            );
            assert!(
                db.prepare("SELECT 1 FROM matters WHERE cancel_json->>'previousUnknown'=1")
                    .unwrap()
                    .exists([])
                    .unwrap()
            );
            assert!(
                f.service
                    .store
                    .require(&f.scope, peer_store::matter::MatterQuery::open_matters())
                    .unwrap()
                    .is_empty()
            );
        }
    }
}

#[test]
fn r21_record_only_does_not_authorize_directory_removal() {
    use peer_store::matter::{
        MATTER_DATABASE,
        worktree_fences::{Stop, WorkerKey},
    };
    for case in ["identity", "unowned", "alias", "link", "lease"] {
        let f = Fixture::new(true);
        let opened = f.dispatch("worktree", "worktree", None);
        let (tree, _) = f.tree(&opened);
        f.fail(&opened);
        f.cancel(&opened, "cancel-legacy", false, false);
        let host = f.host.supervisor();
        let plan = f.plan(&opened);
        let view = host.worker_view(&plan).unwrap();
        let key: WorkerKey = serde_json::from_value(view.clone()).unwrap();
        let id = key.worktree_id.as_deref().unwrap();
        f.service
            .transition_worker(
                &f.scope,
                &key,
                view["version"].as_u64().unwrap(),
                Stop::Abandon("outcome_unknown"),
            )
            .unwrap();
        let db = rusqlite::Connection::open(f._home.path().join(MATTER_DATABASE)).unwrap();
        db.execute("UPDATE matters SET number=11", []).unwrap();
        match case {
            "link" => {
                #[cfg(unix)]
                {
                    let other = tree.with_extension("old");
                    fs::rename(&tree, &other).unwrap();
                    std::os::unix::fs::symlink(other, &tree).unwrap();
                }
                #[cfg(not(unix))]
                continue;
            }
            "identity" => {
                fs::rename(&tree, tree.with_extension("original")).unwrap();
                fs::create_dir(&tree).unwrap();
            }
            "alias" => {
                let path = tree.to_string_lossy();
                let alias = format!(
                    "{}/",
                    path.strip_prefix("/private/var/")
                        .map(|v| format!("/var/{v}"))
                        .unwrap_or_else(|| path.to_string())
                );
                db.execute(
                    "UPDATE managed_worktrees SET binding_key=json_set(binding_key,'$.path',?1)",
                    [alias],
                )
                .unwrap();
            }
            "lease" => {
                // Recreate an imported lease that predates the admission trigger.
                db.execute_batch("CREATE TEMP TABLE saved AS SELECT * FROM worker_fences; DELETE FROM worker_fences;").unwrap();
                db.execute("INSERT INTO matter_run_leases SELECT run_id,matter_id,999,?1,180000,'active','leased',epoch FROM matter_runs",[chrono::Utc::now().timestamp_millis()]).unwrap();
                db.execute_batch(
                    "INSERT INTO worker_fences SELECT * FROM saved; DROP TABLE saved;",
                )
                .unwrap();
            }
            _ => {
                db.execute("UPDATE managed_worktrees SET binding_key=json_set(binding_key,'$.branch','unverified')",[]).unwrap();
            }
        }
        fs::write(tree.join("preserve"), "keep").unwrap();
        f.refresh_lease();
        let list = host.fenced_cleanup_candidates(&f.scope).unwrap();
        let card = &list["candidates"][0];
        let clear = |remove| host.owner_clear_fence(&f.scope, id, true, true, remove);
        if case == "lease" {
            assert_eq!(card["clearMode"], "blocked", "{card}");
            assert_eq!(clear(false).unwrap()["code"], "ACTIVE_RUN_PRESENT");
            continue;
        }
        assert_eq!(card["clearMode"], "clear_record_only", "{case} {card}");
        assert!(clear(true).is_err());
        assert!(
            host.owner_clear_fence(&f.scope, id, false, false, false)
                .is_err()
        );
        assert!(db.prepare("SELECT 1 FROM worker_fences WHERE fenced=1 AND disposition='abandoned' AND proof_ref IS NULL").unwrap().exists([]).unwrap());
        let receipt = clear(false).unwrap();
        assert_eq!(receipt["recordCleared"], true, "{case} {receipt}");
        assert_eq!(receipt["directoryRemoved"], false);
        assert_eq!(receipt["branchRemoved"], false);
        assert_eq!(clear(false).unwrap()["alreadyCleared"], true);
        assert!(clear(true).is_err());
        assert_eq!(
            host.fenced_cleanup_candidates(&f.scope).unwrap()["candidates"],
            json!([])
        );
        assert_eq!(fs::read(tree.join("preserve")).unwrap(), b"keep");
        assert!(db.prepare("SELECT 1 FROM worker_fences WHERE disposition='abandoned' AND fenced=0 AND proof_ref GLOB 'owner_manual_attestation:*:record_only'").unwrap().exists([]).unwrap());
    }
}

#[test]
fn r22_missing_plan_and_migrated_legacy_run_allow_record_only_without_deleting_files() {
    use peer_store::matter::{
        MATTER_DATABASE,
        worktree_fences::{Stop, WorkerKey},
    };
    for case in [
        "missing_plan",
        "missing_plan_migrated_run",
        "missing_plan_delivered_superseded_waiting_run",
        "missing_plan_delivered_settled_active_run_followup_fence",
    ] {
        let f = Fixture::new(true);
        let opened = f.dispatch("worktree", "worktree", None);
        let (tree, _) = f.tree(&opened);
        f.fail(&opened);
        f.cancel(&opened, "cancel-missing-plan", false, false);
        let host = f.host.supervisor();
        let plan = f.plan(&opened);
        let plan_id = plan["planId"].as_str().unwrap().to_owned();
        let view = host.worker_view(&plan).unwrap();
        let key: WorkerKey = serde_json::from_value(view.clone()).unwrap();
        let id = key.worktree_id.as_deref().unwrap();
        f.service
            .transition_worker(
                &f.scope,
                &key,
                view["version"].as_u64().unwrap(),
                Stop::Abandon("outcome_unknown"),
            )
            .unwrap();
        let db = rusqlite::Connection::open(f._home.path().join(MATTER_DATABASE)).unwrap();
        db.execute("UPDATE matters SET number=11", []).unwrap();

        // Simulate a legacy pre-v10 plan_id (`plan-<uuid>`) whose plan JSON is missing
        // or rejected with UPGRADE_REQUIRED so `read_plan` fails with PLAN_UNAVAILABLE.
        let legacy_plan_id = format!("plan-legacy-{}", plan_id.trim_start_matches("plan-matter-"));
        db.execute(
            "UPDATE managed_worktrees SET plan_id=?1 WHERE worktree_id=?2",
            rusqlite::params![&legacy_plan_id, id],
        )
        .unwrap();
        assert!(host.read_plan(&legacy_plan_id).is_err());

        if case == "missing_plan_migrated_run" {
            // Simulate a v10-upgraded legacy fence: `worker_fences.run_id` kept legacy session_id
            // while `matter_runs` + `matters.active_run_id` use the migrated v10 run_id in `legacy_map`.
            let v10_run_id: String = db
                .query_row("SELECT run_id FROM matter_runs LIMIT 1", [], |r| r.get(0))
                .unwrap();
            db.execute(
                "UPDATE worker_fences SET run_id=session_id WHERE worktree_id=?1",
                [id],
            )
            .unwrap();
            db.execute(
                "INSERT INTO legacy_map(workspace_id,kind,old_key,new_id,source_digest,proof_json,disposition)
                 VALUES (?1,'run',json_array(?2,?3),?4,'digest','{}','mapped')",
                rusqlite::params![&f.scope, &key.session_id, key.follow_up_epoch, &v10_run_id],
            )
            .unwrap();
            db.execute(
                "UPDATE matter_runs SET state='stopping' WHERE run_id=?1",
                [&v10_run_id],
            )
            .unwrap();
            db.execute(
                "UPDATE matters SET active_run_id=?1,status='in_progress',cancel_json=json_set(coalesce(cancel_json,'{}'),'$.settling',json('true')),brief_json=json_set(brief_json,'$.cancelSettling',json('true'),'$.status','in_progress')",
                [&v10_run_id],
            )
            .unwrap();
        } else if case == "missing_plan_delivered_superseded_waiting_run" {
            // Simulate a delivered legacy Matter (#11) whose earlier pre-handoff run
            // remained in `waiting` while the Matter itself is `delivered` with `active_run_id = NULL`.
            let (matter_id, contract_json, contract_digest): (String, String, String) = db
                .query_row(
                    "SELECT matter_id,contract_json,contract_digest FROM matter_runs LIMIT 1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap();
            db.execute(
                "INSERT INTO matter_session_owners VALUES(?1,'superseded-session-11',?2)",
                rusqlite::params![&f.scope, &matter_id],
            )
            .unwrap();
            db.execute(
                "INSERT INTO matter_runs(run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,execution_mode,isolation,delivery_contract,contract_json,contract_digest,state,version,started_at,ended_at)
                 VALUES('superseded-run-11',?1,?2,1,'superseded-session-11',0,1,'write','worktree','code_patch',?3,?4,'waiting',1,1000,NULL)",
                rusqlite::params![&f.scope, &matter_id, &contract_json, &contract_digest],
            )
            .unwrap();
            // While Matter is still in_progress, another waiting run must keep blocking.
            db.execute(
                "UPDATE matters SET status='in_progress',active_run_id=NULL WHERE matter_id=?1",
                [&matter_id],
            )
            .unwrap();
            f.refresh_lease();
            let blocked = host.fenced_cleanup_candidates(&f.scope).unwrap();
            assert_eq!(
                blocked["candidates"][0]["clearMode"], "blocked",
                "{blocked}"
            );
            assert_eq!(
                blocked["candidates"][0]["blockedReason"], "ACTIVE_RUN_PRESENT",
                "{blocked}"
            );
            // Once Matter is delivered with no active_run_id, the superseded waiting run
            // no longer blocks record-only owner clearance.
            db.execute(
                "UPDATE matters SET status='delivered',active_run_id=NULL,delivery_json='{}' WHERE matter_id=?1",
                [&matter_id],
            )
            .unwrap();
        } else if case == "missing_plan_delivered_settled_active_run_followup_fence" {
            // Simulate a delivered legacy Matter (#11) whose `matters.active_run_id` still points
            // to the settled epoch-0 run while the abandoned fence belongs to follow_up_epoch=1
            // (not present in `matter_runs` or `legacy_map`).
            let (matter_id, settled_run_id, contract_json, contract_digest): (
                String,
                String,
                String,
                String,
            ) = db
                .query_row(
                    "SELECT matter_id,run_id,contract_json,contract_digest FROM matter_runs LIMIT 1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .unwrap();
            db.execute(
                "INSERT INTO legacy_map(workspace_id,kind,old_key,new_id,source_digest,proof_json,disposition)
                 VALUES (?1,'run',json_array(?2,0),?3,'digest','{}','archive')",
                rusqlite::params![&f.scope, &key.session_id, &settled_run_id],
            )
            .unwrap();
            db.execute(
                "UPDATE worker_fences SET follow_up_epoch=1, run_id=?1 WHERE worktree_id=?2",
                rusqlite::params![format!("{}-1-{}", key.session_id, key.attempt_id), id],
            )
            .unwrap();
            db.execute(
                "INSERT INTO matter_session_owners VALUES(?1,'superseded-session-11b',?2)",
                rusqlite::params![&f.scope, &matter_id],
            )
            .unwrap();
            db.execute(
                "INSERT INTO matter_runs(run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,execution_mode,isolation,delivery_contract,contract_json,contract_digest,state,version,started_at,ended_at)
                 VALUES('superseded-run-11b',?1,?2,1,'superseded-session-11b',0,1,'write','worktree','code_patch',?3,?4,'waiting',1,1000,NULL)",
                rusqlite::params![&f.scope, &matter_id, &contract_json, &contract_digest],
            )
            .unwrap();
            // While `active_run_id` still points to a non-settled run, cleanup must remain blocked.
            db.execute(
                "UPDATE matter_runs SET state='running',ended_at=NULL WHERE run_id=?1",
                [&settled_run_id],
            )
            .unwrap();
            db.execute(
                "UPDATE matters SET status='delivered',active_run_id=?2,delivery_json='{}' WHERE matter_id=?1",
                rusqlite::params![&matter_id, &settled_run_id],
            )
            .unwrap();
            f.refresh_lease();
            let blocked = host.fenced_cleanup_candidates(&f.scope).unwrap();
            assert_eq!(
                blocked["candidates"][0]["clearMode"], "blocked",
                "{blocked}"
            );
            assert_eq!(
                blocked["candidates"][0]["blockedReason"], "ACTIVE_RUN_PRESENT",
                "{blocked}"
            );
            // Once that `active_run_id` run is `settled`, keeping `matters.active_run_id`
            // populated on the delivered Matter must no longer block clearance.
            db.execute(
                "UPDATE matter_runs SET state='settled',ended_at=2000 WHERE run_id=?1",
                [&settled_run_id],
            )
            .unwrap();
        }

        fs::write(tree.join("preserve"), "keep").unwrap();
        f.refresh_lease();

        let list = host.fenced_cleanup_candidates(&f.scope).unwrap();
        let card = &list["candidates"][0];

        assert_eq!(card["clearMode"], "clear_record_only", "{case} {card}");
        assert_eq!(card["canOwnerManualClear"], true, "{case} {card}");
        assert_eq!(card["activeRunPresent"], false, "{case} {card}");
        assert_eq!(
            card["directoryBlockedReason"], "PLAN_UNAVAILABLE",
            "{case} {card}"
        );

        // Directory removal must remain strictly blocked when plan is missing.
        assert_eq!(
            host.owner_clear_fence(&f.scope, id, true, true, true)
                .unwrap_err()
                .code,
            "PLAN_UNAVAILABLE"
        );
        // Record-only clearance succeeds without deleting files on disk.
        let receipt = host
            .owner_clear_fence(&f.scope, id, true, false, false)
            .unwrap();
        assert_eq!(receipt["ok"], true, "{case} {receipt}");
        assert_eq!(receipt["recordCleared"], true, "{case} {receipt}");
        assert_eq!(receipt["directoryRemoved"], false, "{case} {receipt}");
        assert_eq!(fs::read(tree.join("preserve")).unwrap(), b"keep");
        assert_eq!(
            host.fenced_cleanup_candidates(&f.scope).unwrap()["candidates"],
            json!([]),
            "{case}"
        );
        if case == "missing_plan_migrated_run" {
            assert!(
                db.prepare("SELECT 1 FROM matter_runs WHERE state='settled'")
                    .unwrap()
                    .exists([])
                    .unwrap()
            );
            assert!(
                db.prepare(
                    "SELECT 1 FROM matters WHERE active_run_id IS NULL AND status='cancelled'"
                )
                .unwrap()
                .exists([])
                .unwrap()
            );
        }
    }
}

#[test]
fn roster_dispatch_freezes_only_ready_member_and_requires_a_choice_before_reserving() {
    use peer_protocol::subagent_roster::{BotSubagentProfile, RosterEdit, RosterPatch};
    let f = Fixture::new(false);
    let home = f._home.path();
    let ws = f.scope.as_str();
    let mut p = f.host.profiles().read_strict(ws).unwrap().unwrap();
    let registration = p.registration_id.clone().unwrap();
    p.runtime_binding = Some(peer_protocol::runtime_harness::RuntimeBinding::default());
    f.host.profiles().save(p).unwrap();
    let catalog = home.join("llm-providers.json");
    fs::write(&catalog, json!([
        {"id":"m1","groupId":"main","provider":"openai","model":"default-chat","apiKeyConfigured":true,"isDefault":true},
        {"id":"m2","groupId":"main","provider":"openai","model":"worker","apiKeyConfigured":true}
    ]).to_string()).unwrap();
    let add = |id: &str, expected_revision| {
        crate::subagent_roster::owner_patch(
            home,
            ws,
            &RosterPatch {
                registration_id: registration.clone(),
                expected_revision,
                operation_id: format!("add-{id}"),
                edit: RosterEdit::Upsert {
                    item: BotSubagentProfile {
                        id: id.to_owned(),
                        name: id.to_owned(),
                        description: "Read-only analysis".into(),
                        runtime_instance_id: "peer-builtin".into(),
                        model_id: "main::worker".into(),
                        reasoning_effort: None,
                    },
                },
            },
            || Ok(()),
        )
        .unwrap();
    };
    let run = |op: &str, profile: Option<&str>| {
        let mut args = json!({
            "operationId":op,"title":"Audit","goal":"Verify the assignment",
            "doneMeans":["Evidence."],"specBody":"Read the assignment.",
            "deliveryContract":"research_report","workspaceMode":"read_only","isolation":"none"
        });
        if let Some(id) = profile {
            args["profile"] = json!(id);
        }
        f.service
            .dispatch_supervised(f.host.supervisor(), &f.turn(), &args)
    };
    assert!(
        crate::subagent_roster::select(home, ws, &json!({}), &mut None)
            .unwrap()
            .is_none()
    );
    add("only", 0);
    let first = run("first", None).unwrap();
    let frozen = &f.plan(&first)["delegationOrigin"];
    assert_eq!(frozen["profileId"], "only");
    assert_eq!(frozen["rosterRevision"], 1);
    assert_eq!(
        frozen["workerRuntimeSelection"]["binding"]["model"],
        "main::worker"
    );
    add("second", 1);
    let replay = run("first", None).unwrap();
    assert_eq!(replay["runId"], first["runId"]);
    let Err(MatterError::RuntimeRejected(error)) = run("next", None) else {
        panic!("multiple profiles must not reserve")
    };
    assert_eq!(error.code, "PROFILE_UNAVAILABLE");
    let details: Value = serde_json::from_str(&error.detail).unwrap();
    assert_eq!(details["causeCode"], "PROFILE_SELECTION_REQUIRED");
    assert_eq!(details["availableProfileIds"].as_array().unwrap().len(), 2);
    assert_eq!(f.host.supervisor().list_sessions(ws).len(), 1);
    let next = run("next", Some("second")).unwrap();
    assert_eq!(f.plan(&next)["delegationOrigin"]["profileId"], "second");
    assert_eq!(f.plan(&first)["delegationOrigin"]["profileId"], "only");
    let mut explicit = Some(peer_protocol::runtime_harness::WorkerRuntimeSpec {
        instance_id: "peer-builtin".into(),
        model: Some("main::default-chat".into()),
        effort: None,
    });
    assert!(
        crate::subagent_roster::select(home, ws, &json!({}), &mut explicit)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        explicit.as_ref().unwrap().model.as_deref(),
        Some("main::default-chat")
    );
    assert!(
        crate::subagent_roster::select(home, ws, &json!({"profile":"only"}), &mut explicit)
            .is_err()
    );
    assert!(crate::subagent_roster::select(home, ws, &json!({"profile":null}), &mut None).is_err());
    fs::write(&catalog, "{").unwrap();
    assert!(crate::subagent_roster::select(home, ws, &json!({}), &mut None).is_err());
    fs::write(&catalog, "[]").unwrap();
    assert!(
        crate::subagent_roster::select(home, ws, &json!({}), &mut None)
            .unwrap()
            .is_none()
    );
    assert!(
        crate::subagent_roster::select(home, ws, &json!({"profile":"only"}), &mut None).is_err()
    );
}
