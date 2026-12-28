use super::*;
use crate::{NativeProjectHost, test_model::*};
use std::process::Command;
use tempfile::{TempDir, tempdir};

pub(super) struct Fixture {
    _home: TempDir,
    pub(super) workspace: TempDir,
    pub(super) host: NativeProjectHost,
    pub(super) scope: String,
    lease_epoch: String,
    parent: String,
}

impl Fixture {
    pub(super) fn new() -> Self {
        let home = tempdir().unwrap();
        let root = home.path().to_owned();
        Self::at_root(home, &root)
    }

    fn at_root(home: TempDir, root: &std::path::Path) -> Self {
        let workspace = tempdir().unwrap();
        let host = NativeProjectHost::new(root, "test", Some(4)).unwrap();
        let (entry, profile) = host
            .bind_workspace(workspace.path(), Some("Worktrees"))
            .unwrap();
        host.ensure_lease(&entry.workspace_id).unwrap();
        let lease_epoch = host
            .lease_epoch(&entry.workspace_id)
            .expect("fixture host lease epoch");
        let parent = host.logical_main(&profile).unwrap();
        Self {
            _home: home,
            workspace,
            host,
            scope: entry.workspace_id,
            lease_epoch,
            parent,
        }
    }

    pub(super) fn request(
        &self,
        isolation: &str,
        target: Option<&str>,
        base: Option<&str>,
    ) -> SpawnSessionRequest {
        SpawnSessionRequest {
            workspace_id: self.scope.clone(),
            workspace_path: self.workspace.path().to_owned(),
            parent_conversation_id: self.parent.clone(),
            anchor_message_ids: vec!["anchor-1".to_owned()],
            input_id: "input-1".to_owned(),
            surface: "tui".to_owned(),
            title: "Same task title".to_owned(),
            // Text hints must never choose or authorize a target or baseline.
            brief: "Make a change in Peer-Agent at origin/not-a-ref.".to_owned(),
            kind: "code".to_owned(),
            read_only: false,
            resource_tags: Vec::new(),
            required_capabilities: vec!["local.file.write".to_owned()],
            success_criteria: vec![SpawnCriterion {
                id: None,
                kind: "file_exists".to_owned(),
                description: "File exists".to_owned(),
                command: None,
                path: Some("file".to_owned()),
                expect: None,
            }],
            priority: "normal".to_owned(),
            depends_on: vec![],
            supersedes: None,
            objective_id: None,
            isolation: isolation.to_owned(),
            target_repo: target.map(str::to_owned),
            base_ref: base.map(str::to_owned),
            runtime_spec: None,
            worker_model_selection: json!({}),
        }
    }

    pub(super) fn renew_lease(&self) {
        self.host
            .heartbeat_logical_input(&self.scope, &self.lease_epoch)
            .unwrap();
    }

    pub(super) fn spawn(
        &self,
        isolation: &str,
        target: Option<&str>,
        base: Option<&str>,
    ) -> (WorkSessionSummary, Value) {
        self.renew_lease();
        let supervisor = self.host.supervisor();
        let summary = supervisor
            .spawn_session(self.request(isolation, target, base), true)
            .unwrap();
        let plan = supervisor.read_plan(&summary.plan_id).unwrap();
        (summary, plan)
    }

    fn retry(
        &self,
        session: &str,
        revision: u64,
        target: Option<&str>,
    ) -> (WorkSessionSummary, bool) {
        self.renew_lease();
        self.host
            .supervisor()
            .retry_bot_isolation(
                &crate::provider::TurnExecutionState {
                    workspace_id: self.scope.clone(),
                    workspace_path: self.workspace.path().to_owned(),
                    conversation_id: self.parent.clone(),
                    current_input_anchors: vec!["anchor-1".into()],
                    holds_lease: true,
                    ..Default::default()
                },
                session,
                revision,
                target,
                None,
            )
            .unwrap()
    }

    fn blocked(&self, summary: &WorkSessionSummary, plan: &Value, stage: &str, code: &str) {
        let binding = &plan["deliveryBinding"];
        assert_eq!(summary.status, "blocked");
        assert_eq!(summary.phase, "blocked");
        assert_eq!(binding["isolationDiagnostic"]["stage"], stage);
        assert_eq!(binding["isolationDiagnostic"]["reasonCode"], code);
        assert!(binding.get("effectiveIsolation").is_none());
        assert!(binding.get("executionRoot").is_none());
        assert!(plan["targetWorkspacePath"].is_null());
        assert!(plan["delegationOrigin"]["workerConversationId"].is_null());
        let report = self
            .host
            .supervisor()
            .read_report(&self.scope, &summary.session_id)
            .unwrap();
        assert_eq!(
            report.delivery_binding.unwrap()["isolationDiagnostic"],
            binding["isolationDiagnostic"]
        );
    }
}

pub(crate) fn git(repo: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

pub(crate) fn init(repo: &Path) -> String {
    fs::create_dir_all(repo).unwrap();
    git(repo, &["init", "-b", "main"]);
    git(repo, &["config", "user.name", "Isolation Test"]);
    git(repo, &["config", "user.email", "isolation@example.test"]);
    git(repo, &["config", "core.autocrlf", "false"]);
    git(repo, &["config", "core.fsmonitor", "false"]);
    git(repo, &["config", "maintenance.auto", "false"]);
    fs::write(repo.join("file"), "initial").unwrap();
    git(repo, &["add", "file"]);
    commit(repo, "initial")
}

pub(crate) fn commit(repo: &Path, title: &str) -> String {
    git(
        repo,
        &[
            "-c",
            "user.name=Isolation Test",
            "-c",
            "user.email=isolation@example.test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-m",
            title,
        ],
    );
    git(repo, &["rev-parse", "HEAD"])
}

pub(super) fn tree(binding: &Value) -> &Path {
    assert_eq!(binding["effectiveIsolation"], "worktree");
    Path::new(binding["executionRoot"].as_str().unwrap())
}

#[test]
fn adr144_dispatch_adopts_stored_repo_default_without_moving_the_main_checkout() {
    let f = Fixture::new();
    let repo = f.workspace.path();
    let older = init(repo);
    git(repo, &["branch", "baseline"]);
    let head = commit(repo, "moved main");
    assert_ne!(older, head);
    crate::git_baselines::write_repo_default_base(f._home.path(), &f.scope, ".", "baseline")
        .unwrap();
    let (_, plan) = f.spawn("worktree", None, None);
    let binding = &plan["deliveryBinding"];
    assert_eq!(binding["baseRef"], "baseline");
    assert_eq!(binding["baseSha"], older);
    assert_eq!(git(tree(binding), &["rev-parse", "HEAD"]), older);
    assert_eq!(git(repo, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");
    assert_eq!(git(repo, &["rev-parse", "HEAD"]), head);

    let (_, explicit) = f.spawn("worktree", None, Some("main"));
    assert_eq!(explicit["deliveryBinding"]["baseRef"], "main");
    assert_eq!(explicit["deliveryBinding"]["baseSha"], head);
    assert_eq!(git(repo, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");
    assert_eq!(git(repo, &["rev-parse", "HEAD"]), head);
}

#[test]
fn adr144_preparation_waits_on_the_common_dir_without_losing_queue_order() {
    let f = Fixture::new();
    let repo = f.workspace.path();
    let base = init(repo);
    let common = peer_store::git_common_dir(repo).unwrap().unwrap();
    let mut ledger =
        peer_store::ExecutionResourceStore::open_or_initialize(f._home.path()).unwrap();
    let peer_store::ResourceAcquire::Acquired(hold) = ledger
        .acquire_owned(
            peer_protocol::ExecutionResourceOwner::DirectTurn {
                workspace_id: "other-workspace".into(),
                conversation_id: "bot".into(),
                turn_id: "turn".into(),
                tool_call_id: "call".into(),
                host_epoch: "epoch".into(),
            },
            &[peer_protocol::ExecutionResourceScope::GitCommonDir {
                path: common.to_str().unwrap().into(),
            }],
            None,
            &now_iso(),
        )
        .unwrap()
    else {
        panic!("free common-dir");
    };
    let (session, plan) = f.spawn("auto", None, None);
    assert_eq!(plan["delegationOrigin"]["phase"], "queued");
    assert_eq!(
        plan["deliveryBinding"]["isolationDiagnostic"]["reasonCode"],
        "execution_resource_waiting"
    );
    assert!(plan["deliveryBinding"]["executionRoot"].is_null());
    let supervisor = f.host.supervisor();
    let queued = supervisor.scheduler.load_queue(&f.scope);
    assert_eq!(queued.len(), 1);
    assert!(
        supervisor
            .promote_queued(&f.scope, true)
            .unwrap()
            .start
            .is_empty()
    );
    assert_eq!(supervisor.scheduler.load_queue(&f.scope), queued);

    ledger.finish_owned(&hold, &now_iso()).unwrap();
    assert_eq!(
        supervisor.promote_queued(&f.scope, true).unwrap().start,
        [session.session_id]
    );
    let plan = supervisor.read_plan(&session.plan_id).unwrap();
    assert_eq!(
        git(tree(&plan["deliveryBinding"]), &["rev-parse", "HEAD"]),
        base
    );
    assert_eq!(supervisor.scheduler.load_queue(&f.scope), queued);
}

#[test]
fn adr144_auto_clean_and_dirty_workspace_keep_main_head_index_and_files() {
    let f = Fixture::new();
    let repo = f.workspace.path();
    let sha = init(repo);
    let (_, clean) = f.spawn("auto", None, None);
    let clean = &clean["deliveryBinding"];
    assert_eq!(clean["requestedIsolation"], "auto");
    assert_eq!(clean["baseRef"], "HEAD");
    assert_eq!(clean["baseSha"], sha);
    assert_eq!(clean["targetBranch"], "main");
    assert_eq!(clean["mainTreeDirty"], false);
    assert_eq!(git(tree(clean), &["rev-parse", "HEAD"]), sha);

    fs::write(repo.join("file"), "staged").unwrap();
    git(repo, &["add", "file"]);
    fs::write(repo.join("file"), "working copy").unwrap();
    fs::write(repo.join("untracked"), "untouched").unwrap();
    let before = git(repo, &["status", "--porcelain=v1"]);
    let index = fs::read(repo.join(".git").join("index")).unwrap();
    let (_, dirty) = f.spawn("auto", None, None);
    let dirty = &dirty["deliveryBinding"];
    assert_eq!(dirty["mainTreeDirty"], true);
    assert_eq!(git(tree(dirty), &["status", "--porcelain=v1"]), "");
    assert_eq!(
        fs::read_to_string(tree(dirty).join("file")).unwrap(),
        "initial"
    );
    assert_eq!(git(repo, &["status", "--porcelain=v1"]), before);
    assert_eq!(fs::read(repo.join(".git").join("index")).unwrap(), index);
    assert_eq!(git(repo, &["rev-parse", "HEAD"]), sha);
    assert_eq!(
        fs::read_to_string(repo.join("file")).unwrap(),
        "working copy"
    );
    assert_eq!(
        fs::read_to_string(repo.join("untracked")).unwrap(),
        "untouched"
    );
}

#[test]
fn adr144_aggregate_requires_target_and_retry_keeps_session_identity() {
    let f = Fixture::new();
    let selected = f.workspace.path().join("Peer-Agent");
    let sha = init(&selected);
    git(&selected, &["branch", "release"]);
    let head = commit(&selected, "new main tip");
    assert_ne!(sha, head);
    init(&f.workspace.path().join("Peer-Knowledge"));
    for isolation in ["auto", "none"] {
        let (summary, plan) = f.spawn(isolation, None, None);
        assert_eq!(plan["deliveryBinding"]["effectiveIsolation"], "none");
        f.host
            .supervisor()
            .cancel_session_by_agent(&f.scope, &summary.session_id, "release test lease", true)
            .unwrap();
    }
    let (summary, plan) = f.spawn("worktree", None, Some("release"));
    f.blocked(&summary, &plan, "discovery", "needs-target");
    let diagnostic = &plan["deliveryBinding"]["isolationDiagnostic"];
    assert_eq!(
        diagnostic["candidates"],
        json!([{"repoKey":"Peer-Agent"},{"repoKey":"Peer-Knowledge"}])
    );
    let original = summary;
    let fakes = [
        "../outside",
        "/etc",
        "missing",
        "Peer-Agent/../Peer-Knowledge",
    ];
    for target in fakes {
        let (summary, plan) = f.spawn("worktree", Some(target), None);
        f.blocked(&summary, &plan, "discovery", "needs-target");
        assert!(!plan.to_string().contains("../outside"));
    }
    assert!(
        f.host
            .supervisor()
            .promote_queued(&f.scope, true)
            .unwrap()
            .start
            .is_empty()
    );
    let supervisor = f.host.supervisor();
    let revision = supervisor.read_plan(&original.plan_id).unwrap()["version"]
        .as_u64()
        .unwrap();
    let (corrected, queued) = f.retry(&original.session_id, revision, Some("Peer-Agent"));
    assert!(queued);
    let (replay, queued) = f.retry(&original.session_id, revision, Some("Peer-Knowledge"));
    assert!(!queued);
    assert_eq!(replay.plan_id, original.plan_id);
    assert_eq!(corrected.session_id, original.session_id);
    let plan = supervisor.read_plan(&corrected.plan_id).unwrap();
    let binding = &plan["deliveryBinding"];
    assert_eq!(binding["repoRoot"], json!(selected.canonicalize().unwrap()));
    assert_eq!(binding["baseRef"], "release");
    assert_eq!(binding["baseSha"], sha);
    assert_eq!(git(tree(binding), &["rev-parse", "HEAD"]), sha);
    assert_eq!(
        supervisor.promote_queued(&f.scope, true).unwrap().start,
        [original.session_id]
    );
}

#[test]
fn adr144_aggregate_read_only_and_bound_write_return_the_actual_execution_environment() {
    let f = Fixture::new();
    let selected = f.workspace.path().join("repo-a");
    let sha = init(&selected);
    init(&f.workspace.path().join("repo-b"));
    assert!(!f.workspace.path().join(".git").exists());

    let supervisor = f.host.supervisor();
    let mut read_request = f.request("auto", None, None);
    read_request.read_only = true;
    read_request.required_capabilities = vec!["local.file.read".into()];
    let read = supervisor.spawn_session(read_request, true).unwrap();
    let read_plan = supervisor.read_plan(&read.plan_id).unwrap();
    assert_eq!(
        read_plan["deliveryBinding"]["executionRoot"],
        json!(f.workspace.path())
    );
    let read_public =
        crate::get_session_projected(f._home.path(), &read.session_id, Some("report")).unwrap();
    assert_eq!(read_public["deliveryBinding"]["effectiveIsolation"], "none");
    assert!(read_public["deliveryBinding"]["worktreePath"].is_null());
    assert!(read_public["deliveryBinding"]["taskBranch"].is_null());

    let (write, plan) = f.spawn("auto", Some("repo-a"), None);
    let binding = &plan["deliveryBinding"];
    assert_eq!(binding["repoRoot"], json!(selected.canonicalize().unwrap()));
    assert_eq!(binding["baseSha"], sha);
    assert_eq!(git(tree(binding), &["rev-parse", "HEAD"]), sha);
    let task_branch = git(tree(binding), &["branch", "--show-current"]);
    assert!(task_branch.starts_with("PeerAgent/task/"));
    let write_public =
        crate::get_session_projected(f._home.path(), &write.session_id, Some("report")).unwrap();
    let public = &write_public["deliveryBinding"];
    assert_eq!(public["effectiveIsolation"], "worktree");
    assert_eq!(public["worktreePath"], json!(tree(binding)));
    assert_eq!(public["taskBranch"], task_branch);
    assert_eq!(public["baseSha"], sha);
    assert_eq!(public["repoKey"], "repo-a");
    assert_eq!(public["repoRoot"], binding["repoRoot"]);
}

#[test]
fn adr144_linked_candidates_keep_checkout_identity_in_the_same_common_dir() {
    let f = Fixture::new();
    let primary = f.workspace.path().join("primary");
    init(&primary);
    let linked = f.workspace.path().join("linked");
    git(
        &primary,
        &[
            "worktree",
            "add",
            "-b",
            "linked",
            linked.to_str().unwrap(),
            "HEAD",
        ],
    );
    let linked_head = commit(&linked, "linked checkout");
    let (summary, plan) = f.spawn("worktree", None, None);
    f.blocked(&summary, &plan, "discovery", "needs-target");
    let (_, bound) = f.spawn("auto", Some("linked"), None);
    let binding = &bound["deliveryBinding"];
    assert_eq!(binding["repoRoot"], json!(linked.canonicalize().unwrap()));
    assert_eq!(
        binding["repoCommonDir"],
        json!(primary.join(".git").canonicalize().unwrap())
    );
    assert_eq!(binding["targetBranch"], "linked");
    assert_eq!(git(tree(binding), &["rev-parse", "HEAD"]), linked_head);
    #[cfg(unix)]
    {
        let outside = tempdir().unwrap();
        init(outside.path());
        std::os::unix::fs::symlink(outside.path(), f.workspace.path().join("escape")).unwrap();
        let (summary, plan) = f.spawn("auto", Some("escape"), None);
        f.blocked(&summary, &plan, "discovery", "needs-target");
        assert_eq!(
            plan["deliveryBinding"]["isolationDiagnostic"]["candidates"],
            json!([{"repoKey":"linked"},{"repoKey":"primary"}])
        );
    }
}

#[test]
fn adr144_non_git_unborn_detached_and_named_bases() {
    let f = Fixture::new();
    let repo = f.workspace.path();
    let (auto_summary, auto) = f.spawn("auto", None, None);
    assert_eq!(auto["deliveryBinding"]["effectiveIsolation"], "none");
    f.host
        .supervisor()
        .cancel_session_by_agent(
            &f.scope,
            &auto_summary.session_id,
            "release in-place lease",
            true,
        )
        .unwrap();
    let (summary, strict) = f.spawn("worktree", None, None);
    f.blocked(&summary, &strict, "discovery", "git_not_repository");
    git(repo, &["init", "-b", "main"]);
    let (summary, unborn) = f.spawn("auto", None, None);
    f.blocked(&summary, &unborn, "base_ref", "head_unresolved");
    let first = commit(repo, "old");
    git(repo, &["branch", "baseline"]);
    let last = commit(repo, "new");
    let (summary, missing) = f.spawn("auto", None, Some("origin/missing"));
    f.blocked(&summary, &missing, "base_ref", "base_ref_unresolved");
    git(repo, &["switch", "--detach"]);
    let (_, detached) = f.spawn("auto", None, None);
    let detached = &detached["deliveryBinding"];
    assert!(detached.get("targetBranch").is_some_and(Value::is_null));
    assert_eq!(git(tree(detached), &["rev-parse", "HEAD"]), last);
    let (_, frozen) = f.spawn("auto", None, Some("baseline"));
    let frozen = &frozen["deliveryBinding"];
    git(repo, &["branch", "-f", "baseline", &last]);
    assert_eq!(frozen["baseRef"], "baseline");
    assert_eq!(frozen["baseSha"], first);
    assert_eq!(git(tree(frozen), &["rev-parse", "HEAD"]), first);
}

#[tokio::test]
async fn adr144_parallel_same_title_and_invalid_worktree_never_runs_worker() {
    let f = Fixture::new();
    let repo = f.workspace.path();
    init(repo);
    let ((first, one), (second, two)) = std::thread::scope(|scope| {
        let first = scope.spawn(|| f.spawn("auto", None, None));
        let second = scope.spawn(|| f.spawn("auto", None, None));
        (first.join().unwrap(), second.join().unwrap())
    });
    let one = &one["deliveryBinding"];
    let two = &two["deliveryBinding"];
    assert_ne!(tree(one), tree(two));
    let first_branch = one["taskBranch"].as_str().unwrap();
    let second_branch = two["taskBranch"].as_str().unwrap();
    assert_ne!(first_branch, second_branch);
    assert!(first_branch.starts_with("PeerAgent/task/Same-task-title-"));
    assert!(second_branch.starts_with("PeerAgent/task/Same-task-title-"));

    let path = tree(one);
    git(repo, &["worktree", "remove", path.to_str().unwrap()]);
    fs::create_dir_all(path.join(".git")).unwrap();
    let supervisor = f.host.supervisor();
    supervisor.promote_queued(&f.scope, true).unwrap();
    let err = f
        .host
        .run_promoted_session(
            &f.scope,
            &first.session_id,
            &mock_model("http://127.0.0.1:1"),
            None,
            &mut AutoAllowPermission,
            1,
            &CancellationToken::new(),
        )
        .await
        .err()
        .expect("the fake worktree must block execution");
    assert_eq!(err.code, "ISOLATION_BLOCKED");
    let plan = supervisor.read_plan(&first.plan_id).unwrap();
    let summary = supervisor.summarize(&plan);
    f.blocked(&summary, &plan, "verify", "worktree_identity_mismatch");
    assert_eq!(plan["deliveryBinding"]["taskBranch"], first_branch);
    assert_eq!(
        supervisor.read_plan(&second.plan_id).unwrap()["deliveryBinding"]["taskBranch"],
        second_branch
    );

    fs::remove_dir_all(path).unwrap();
    let (blocked, queued) = f.retry(&first.session_id, plan["version"].as_u64().unwrap(), None);
    assert!(!queued);
    assert_eq!(blocked.session_id, first.session_id);
    let plan = supervisor.read_plan(&first.plan_id).unwrap();
    f.blocked(&blocked, &plan, "prepare", "task_branch_conflict");
    assert!(!path.exists());
    git(repo, &["branch", "-D", first_branch]);
    let (resumed, queued) = f.retry(&first.session_id, plan["version"].as_u64().unwrap(), None);
    assert!(queued);
    assert_eq!(resumed.session_id, first.session_id);
    let plan = supervisor.read_plan(&first.plan_id).unwrap();
    assert_eq!(plan["deliveryBinding"]["taskBranch"], first_branch);
    assert_eq!(tree(&plan["deliveryBinding"]), path);
}

#[cfg(feature = "test-fixtures")]
#[tokio::test]
async fn worktree_generation_changes_between_grant_and_dispatch_preserve_the_new_owner() {
    use peer_runtime::conversation_host::execution_fixture;
    use std::{cell::Cell, rc::Rc};
    let f = Fixture::new();
    init(f.workspace.path());
    let (session, plan) = f.spawn("worktree", None, None);
    let path = tree(&plan["deliveryBinding"]).join("owned.txt");
    let supervisor = f.host.supervisor();
    supervisor.promote_queued(&f.scope, true).unwrap();
    let plan_path = supervisor.plan_file(&session.plan_id);
    let hits = Rc::new(Cell::new(0));
    let observed = Rc::clone(&hits);
    let _hook = execution_fixture::install(move |stage, _, _, _| {
        if stage == "grant_source" {
            let mut plan: Value = serde_json::from_slice(&fs::read(&plan_path).unwrap()).unwrap();
            plan["delegationOrigin"]["executionGeneration"] = json!("new-worktree-owner");
            fs::write(&plan_path, plan.to_string()).unwrap();
            observed.set(observed.get() + 1);
        }
        Ok(())
    });
    let server = start_mock_server(vec![Box::new(|_| {
        sse_tool_call(
            "scoped-write",
            "write_file",
            &json!({"path":"owned.txt","content":"attempt"}),
        )
    })]);
    let run = f
        .host
        .run_promoted_session(
            &f.scope,
            &session.session_id,
            &mock_model(&server.endpoint),
            None,
            &mut AutoAllowPermission,
            8,
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(hits.get(), 1);
    assert_eq!(run.err().unwrap().code, "session_state_changed");
    assert!(!path.exists());
    let plan = supervisor.read_plan(&session.plan_id).unwrap();
    assert_eq!(
        plan["delegationOrigin"]["executionGeneration"],
        "new-worktree-owner"
    );
    assert!(plan["delegationOrigin"]["terminalEvent"].is_null());
}

#[test]
fn original_worker_plan_binds_one_catalog_start_before_transport() {
    use peer_runtime::manifest::RuntimeInstanceStore;
    let home = tempdir().unwrap();
    let root = home.path().join("new");
    let store = RuntimeInstanceStore::create_isolated_worker_root(&root).unwrap();
    let f = Fixture::at_root(home, &root);
    init(f.workspace.path());
    let (_, plan) = f.spawn("worktree", None, None);
    let supervisor = f.host.supervisor();
    let episode = supervisor
        .register_episode(&plan, &tokio_util::sync::CancellationToken::new())
        .unwrap();
    let source = &plan["delegationOrigin"];
    let instance = source["workerRuntimeSelection"]["binding"]["instanceId"]
        .as_str()
        .unwrap();
    assert!(source["workerRuntimeSelection"]["origin"].is_object());
    let begin = |plan: &Value| supervisor.begin_worker_start(plan, &episode.0.key, &f.scope);
    let mut missing = plan.clone();
    missing["delegationOrigin"]["workerRuntimeSelection"]
        .as_object_mut()
        .unwrap()
        .remove("origin");
    assert!(begin(&missing).is_err());
    for (field, value) in [
        ("parentConversationId", json!("other")),
        ("executionGeneration", json!("old")),
        ("continueWorkerConversation", json!(true)),
        ("pendingSteerEpoch", json!(0)),
        ("followUpPrompt", json!("legacy")),
    ] {
        let mut stale = plan.clone();
        stale["delegationOrigin"][field] = value;
        assert!(begin(&stale).is_err(), "{field}");
    }
    let start = begin(&plan).unwrap().unwrap();
    supervisor
        .recheck_worker_start(Some(&start), &f.scope, instance)
        .unwrap();
    assert!(begin(&plan).is_err());
    let version = store.list().unwrap().revision;
    store.begin_login(instance, version).unwrap();
    assert!(
        supervisor
            .recheck_worker_start(Some(&start), &f.scope, instance)
            .is_err()
    );
}

#[test]
fn standalone_followup_holds_original_plan_and_index_but_not_a_receiver() {
    use peer_contract::worker_delivery::{WorkerDeliveryTargetKind, WorkerSendRequest};
    use peer_store::matter::{
        v10::actor::send_record::read_current_queue,
        v11::{DeliverySenderKind, DeliveryTargetKind},
    };
    let home = tempdir().unwrap();
    let root = home.path().join("isolated");
    let catalog =
        peer_runtime::manifest::RuntimeInstanceStore::create_isolated_worker_root(&root).unwrap();
    let f = Fixture::at_root(home, &root);
    let supervisor = f.host.supervisor();
    let mut request = f.request("none", None, None);
    request.read_only = true;
    request.kind = "research".into();
    request.required_capabilities = vec!["local.file.read".into()];
    let session = supervisor.spawn_session(request, true).unwrap();
    let plan = supervisor.read_plan(&session.plan_id).unwrap();
    let target = &session.session_id;
    let observe = || supervisor.standalone_followup(&f.scope, target, 0);
    let original = observe().unwrap();
    assert!(supervisor.standalone_followup("other", target, 0).is_none());
    assert!(
        supervisor
            .standalone_followup(&f.scope, target, 1)
            .is_none()
    );
    let episode = supervisor
        .register_episode(&plan, &CancellationToken::new())
        .unwrap();
    assert!(original.matches_episode(&episode.0.key));
    let start = supervisor
        .begin_worker_start(&plan, &episode.0.key, &f.scope)
        .unwrap()
        .unwrap();
    let queue = || {
        read_current_queue(
            &root,
            f.scope.clone(),
            DeliveryTargetKind::StandaloneWorker,
            target.clone(),
        )
        .unwrap()
    };
    let db = rusqlite::Connection::open_with_flags(
        root.join(peer_store::matter::MATTER_DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let tickets = || {
        db.query_row("SELECT count(*) FROM control_operations", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap()
    };
    let before = (queue(), tickets());
    let send = || {
        supervisor
            .deliver_worker_message(
                &WorkerSendRequest {
                    workspace_id: f.scope.clone(),
                    target_id: target.clone(),
                    target_kind: WorkerDeliveryTargetKind::StandaloneWorker,
                    operation_id: "original".into(),
                    text: "  follow up  ".into(),
                    expected_epoch: Some(0),
                    ..Default::default()
                },
                DeliverySenderKind::User,
                "owner:desktop",
                false,
            )
            .unwrap_err()
            .code
    };
    let index = supervisor.index_file();
    {
        let _plan = supervisor.try_hold_standalone(&original).unwrap();
        let _launch = episode.0.try_hold_start(&root, &f.scope).unwrap();
        assert!(supervisor.transitions.try_lock().is_err());
        assert!(DirectoryLock::acquire(&index, Duration::ZERO, None).is_err());
        assert!(supervisor.try_hold_standalone(&original).is_none());
    }
    assert_eq!(send(), "worker_delivery_unconfirmed");
    let goals = peer_store::GoalStore::new(&root);
    let row = goals
        .index_entries()
        .unwrap()
        .into_iter()
        .find(|r| r["planId"] == session.plan_id)
        .unwrap();
    {
        let lock = DirectoryLock::acquire(&index, Duration::ZERO, None).unwrap();
        assert!(supervisor.try_hold_standalone(&original).is_none());
        assert!(supervisor.transitions.try_lock().is_ok());
        let mut other = row.clone();
        other["title"] = json!("changed index");
        goals.publish_index_entry(&other, &lock).unwrap();
    }
    assert!(supervisor.try_hold_standalone(&original).is_none());
    assert!(observe().is_none());
    assert_eq!(send(), "worker_delivery_unconfirmed");
    {
        let lock = DirectoryLock::acquire(&index, Duration::ZERO, None).unwrap();
        goals.publish_index_entry(&row, &lock).unwrap();
    }
    assert!(supervisor.try_hold_standalone(&original).is_none());
    let restored = observe().unwrap();
    assert!(supervisor.try_hold_standalone(&restored).is_some());
    let mut changed = plan.clone();
    changed["goal"] = json!("changed body");
    // Stop at the real publisher's body/index boundary. Index bytes and
    // revision stay unchanged, even though the non-indexed goal changed.
    let index_before = peer_store::SourceRevision::read(&index).unwrap();
    {
        let _transition = supervisor.transitions.try_lock().unwrap();
        let _index = DirectoryLock::acquire(&index, Duration::ZERO, None).unwrap();
        atomic_write(
            &supervisor.plan_file(&session.plan_id),
            &serde_json::to_vec_pretty(&changed).unwrap(),
        )
        .unwrap();
    }
    assert_eq!(
        peer_store::SourceRevision::read(&index).unwrap(),
        index_before
    );
    assert!(supervisor.try_hold_standalone(&restored).is_none());
    supervisor.save_plan_json(&changed).unwrap();
    assert!(supervisor.try_hold_standalone(&restored).is_none());
    let current = observe().unwrap();
    assert!(supervisor.try_hold_standalone(&current).is_some());
    assert_eq!(send(), "worker_delivery_unconfirmed");
    supervisor.profiles.archive(&f.scope).unwrap();
    {
        let _plan = supervisor.try_hold_standalone(&current).unwrap();
        assert!(episode.0.try_hold_start(&root, &f.scope).is_none());
    }
    assert_eq!(send(), "worker_delivery_unconfirmed");
    let instance = plan["delegationOrigin"]["workerRuntimeSelection"]["binding"]["instanceId"]
        .as_str()
        .unwrap();
    catalog
        .begin_login(instance, catalog.list().unwrap().revision)
        .unwrap();
    {
        let _plan = supervisor.try_hold_standalone(&current).unwrap();
        assert!(episode.0.try_hold_start(&root, &f.scope).is_none());
    }
    assert_eq!(send(), "worker_delivery_unconfirmed");
    drop(start);
    assert!(supervisor.followup_episode(target, 0).is_none());
    drop(episode);
    assert_eq!(send(), "worker_delivery_unconfirmed");
    assert_eq!((queue(), tickets()), before);
}

mod peer_receiver;
