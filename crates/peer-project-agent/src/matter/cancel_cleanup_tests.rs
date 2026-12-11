//! Matter cancellation through the native service and real temporary Git repos.
use super::*;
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
        let mut args = json!({
            "operationId":"dispatch", "title":"Cleanup Matter", "goal":"Exercise managed cleanup.",
            "doneMeans":["Check real Git state."], "specBody":"Specification.\n",
            "workspaceMode":mode, "isolation":isolation,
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
        let run = self.run(opened);
        let matter = matter_id(opened).unwrap();
        assert!(
            self.host
                .supervisor()
                .fail_session(
                    &self.scope,
                    &run,
                    "TEST_WORKER_FAILURE",
                    "Worker ended.",
                    true
                )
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
        let receipt = self.service
            .cancel_supervised(self.host.supervisor(), &self.scope, true, &json!({
                "matterId":opened["matterId"], "operationId":operation, "reason":"Discard this Matter.",
                "cleanupWorktree":true, "force":force,
            }))
            .unwrap();
        assert_eq!(receipt["status"], "cancelled", "{receipt}");
        assert_eq!(receipt["worktreeCleanup"], receipt["worktree"], "{receipt}");
        receipt["worktreeCleanup"].clone()
    }

    fn plan(&self, opened: &Value) -> Value {
        self.host
            .supervisor()
            .find_plan_by_session(&self.scope, &self.run(opened))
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

    let cleanup = fixture.cleanup(&opened, "cancel-live", true);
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
    crate::worktree::block_binding(&mut plan["deliveryBinding"], "verify", "worktree_missing");
    fixture.host.supervisor().save_plan_json(&plan).unwrap();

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
    plan["deliveryBinding"]["branch"] = json!(foreign);
    plan["deliveryBinding"]["taskBranch"] = json!(foreign);
    fixture.host.supervisor().save_plan_json(&plan).unwrap();

    let cleanup = fixture.cleanup(&opened, "leave-foreign-branch", true);
    assert_eq!(cleanup["cleaned"], true, "{cleanup}");
    assert_eq!(cleanup["branchDeleted"], false, "{cleanup}");
    assert_eq!(cleanup["branchReason"], "not_managed_branch", "{cleanup}");
    assert!(!git(repo, &["branch", "--list", foreign]).is_empty());
    assert!(!git(repo, &["branch", "--list", &original]).is_empty());
}
