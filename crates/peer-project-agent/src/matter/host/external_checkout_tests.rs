use super::*;
use peer_protocol::{
    project_matter::WorkerCheckoutFailure,
    runtime_harness::{ContextHandoffPack, LockedConversationRuntime, RuntimeBinding, RuntimeKind},
};
use peer_runtime::{
    CancellationToken,
    manifest::RuntimeInstanceStore,
    session_host::{LocalPermissionDecision, PermissionInput},
};
use peer_store::NewProjectConversation;
use std::path::PathBuf;
use std::{future::Future, os::unix::fs::PermissionsExt, pin::Pin, process::Command};

struct Approve;

impl PermissionInput for Approve {
    fn decide<'a>(
        &'a mut self,
        _request: Value,
        _cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = LocalPermissionDecision> + 'a>> {
        Box::pin(async { LocalPermissionDecision::Approve })
    }
}

fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[tokio::test]
async fn offline_acp_handoff_worker_submits_and_preflight_failure_settles_once() {
    exercise_checkout(false, None).await;
}

#[tokio::test]
async fn worker_effort_is_worker_local_and_applies_only_on_the_next_acp_admission() {
    exercise_checkout(true, None).await;
}

mod effort;
#[cfg(all(target_os = "macos", feature = "local-daily"))]
mod redispatch;

async fn exercise_checkout(
    effort_case: bool,
    again: Option<peer_store::matter::v11::DeliverySenderKind>,
) {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("data");
    std::fs::create_dir_all(&home).unwrap();
    crate::test_model::seed_injected_model(&home);
    let workspace = temp.path().join("repo");
    std::fs::create_dir_all(&workspace).unwrap();
    git(&workspace, &["init", "-b", "main"]);
    std::fs::write(workspace.join("base.txt"), "base\n").unwrap();
    git(&workspace, &["add", "base.txt"]);
    git(
        &workspace,
        &[
            "-c",
            "user.email=fixture@example.com",
            "-c",
            "user.name=Fixture",
            "commit",
            "-m",
            "base",
        ],
    );
    let base = git(&workspace, &["rev-parse", "HEAD"]);

    let executable = temp.path().join("agy");
    let fixture = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"), "/../peer-runtime/tests/fixtures/harness-acp.py"
    ))
    .replace(r#"pathlib.Path("fixture-effect.txt").write_text("applied")"#,r#"pathlib.Path("fixture-effect.txt").write_text("applied")
            import subprocess
            subprocess.run(["git","add","fixture-effect.txt","worker-prompt-observed"],check=True)
            subprocess.run(["git","-c","user.name=Test","-c","user.email=fixture@example.com","commit","-qm","fixture delivery"],check=True)
            assert pathlib.Path("fixture-effect.txt").read_text()=="applied""#)
    .replace("fixture v2.4.5", "antigravity 1.5.2")
    .replace("pathlib.Path(params[\"cwd\"]) == pathlib.Path.cwd()", "pathlib.Path(params[\"cwd\"]).resolve() == pathlib.Path.cwd().resolve()")
    .replace("import sys", "import sys\nimport traceback\ndef log_exception(kind, value, trace):\n    pathlib.Path(__file__).with_suffix(\".errors\").write_text(\"\".join(traceback.format_exception(kind, value, trace)))\nsys.excepthook = log_exception")
    .replace("assert \"OPENCODE_CONFIG_CONTENT\" in os.environ", "assert \"OPENCODE_CONFIG_CONTENT\" not in os.environ")
    .replace("assert not params[\"mcpServers\"] and", "assert (worker or not params[\"mcpServers\"]) and")
    .replace("if worker and \"write the fixture\" in mode:", r#"if worker and "independent read-only Verification Reviewer" in mode:
            refs = json.loads(mode.split("Known Worker Evidence Refs: ", 1)[1].splitlines()[0])
            update("agent_message_chunk", content={"type":"text","text":json.dumps({
                "passed": bool(refs), "summary": "Offline verifier reached", "evidenceRefs": refs,
            })})
            finish("end_turn")
            prompt = None
            continue
        if worker and "write the fixture" in mode:
            pathlib.Path("worker-prompt-observed").touch()"#);
    let fixture = if effort_case {
        effort::with_options(fixture)
    } else {
        fixture
    };
    #[cfg(all(target_os = "macos", feature = "local-daily"))]
    let fixture = if again.is_some() {
        redispatch::fixture(fixture)
    } else {
        fixture
    };
    std::fs::write(&executable, fixture).unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    RuntimeInstanceStore::new(&home)
        .upsert(
            serde_json::from_value(json!({
                "instance": {
                    "instanceId":"offline-acp", "manifestId":"antigravity_acp",
                    "displayName":"Offline ACP", "enabled":true, "authMode":"byos",
                    "binaryPath":executable
                }
            }))
            .unwrap(),
        )
        .unwrap();
    let host = crate::NativeProjectHost::new(&home, "test", Some(1)).unwrap();
    let (entry, profile) = host.bind_workspace(&workspace, Some("Test")).unwrap();
    let scope = &entry.workspace_id;
    let root = profile.agent_conversation_id.as_deref().unwrap();
    peer_store::PolicyStore::new(&home)
        .initialize(
            peer_protocol::LocalAccessLevel::AskBeforeLocal,
            &now(),
            None,
        )
        .unwrap();
    host.ensure_lease(scope).unwrap();
    let candidate: RuntimeBinding = serde_json::from_value(json!({
        "kind":"acp","instanceId":"offline-acp","acpProductId":"antigravity_acp"
    }))
    .unwrap();
    crate::supervisor::parent_coordination::fixture_historical_parent(&home, scope, root);
    let handoff = "handoff-test";
    host.conversations()
        .create_direct_conversation(
            &NewProjectConversation {
                id: Some(handoff),
                title: "Handoff",
                workspace_id: scope,
                workspace_path: workspace.to_str(),
                mode: "project_agent",
                role: "project_agent",
                parent_conversation_id: None,
                created_at: &now(),
            },
            root,
            &candidate,
            None,
        )
        .unwrap();
    let service = MatterService::new(&home);
    std::fs::write(home.join("settings.json"), json!({
        "modelRouting":{"roles":{"verifier":{"mode":"fixed","target":{"runtimeId":"offline-acp","modelId":"default"}}}},
    }).to_string()).unwrap();

    if effort_case {
        effort::exercise(&home, &workspace, &host, scope, handoff, &service).await;
        return;
    }

    // ADR 164: external runtimes are admitted for in-place execution without forcing a worktree.
    #[cfg(all(target_os = "macos", feature = "local-daily"))]
    if let Some(sender) = again {
        redispatch::exercise(&home, &workspace, &host, scope, handoff, &service, sender).await;
        return;
    }
    #[cfg(not(all(target_os = "macos", feature = "local-daily")))]
    let _ = again;
    let in_place = service
        .dispatch_supervised(
            host.supervisor(),
            &crate::matter::LiveDispatch {
                scope,
                workspace: &workspace,
                conversation_id: handoff,
                anchors: &["input-1".into()],
                holds_lease: true,
            },
            &json!({
                "title":"External in-place", "goal":"Allow in-place external run",
                "doneMeans":["In-place run admitted"], "specBody":"Control", "workspaceMode":"in_place",
                "isolation":"none", "operationId":"in-place-external", "runtimeSpec":{"instanceId":"offline-acp"},
            }),
        )
        .unwrap();
    assert_eq!(in_place["ok"], true);
    let in_place_run = in_place["runId"].as_str().unwrap();
    let in_place_plan = host
        .supervisor()
        .find_plan_by_session(scope, in_place_run)
        .unwrap();
    assert_eq!(
        in_place_plan["deliveryBinding"]["effectiveIsolation"],
        "none"
    );
    host.supervisor()
        .cancel_session_by_agent(scope, in_place_run, "cleanup test fixture", true)
        .unwrap();

    let successor = "handoff-successor";
    let select_from = |operation| {
        if operation == "cross-engine-handoff" {
            "peer-builtin"
        } else {
            "offline-acp"
        }
    };
    for (operation, parent, failure) in [
        (
            "preflight-failure",
            "missing-dispatch",
            Some(WorkerCheckoutFailure::ParentConversationMissing),
        ),
        ("dispatch-success", handoff, None),
        ("same-engine-handoff", handoff, None),
        ("cross-engine-handoff", handoff, None),
        (
            "expired-lease",
            handoff,
            Some(WorkerCheckoutFailure::LeaseChanged),
        ),
        ("launch-race", handoff, None),
    ] {
        host.ensure_lease(scope).unwrap();
        let receipt = service
            .dispatch_supervised(
                host.supervisor(),
                &crate::matter::LiveDispatch {
                    scope,
                    workspace: &workspace,
                    conversation_id: parent,
                    anchors: &["input-1".into()],
                    holds_lease: true,
                },
                &json!({
                    "title":"Offline ACP case", "goal":"write the fixture",
                    "instruction":"write the fixture", "doneMeans":["Fixture file exists"],
                    "specBody":"Offline worktree test", "workspaceMode":"worktree",
                    "isolation":"worktree", "baseRef":"refs/heads/main",
                    "requireIndependentVerifier":true,
                    "subgoalId":operation,"operationId":operation, "runtimeSpec":{"instanceId":select_from(operation)},
                }),
            )
            .unwrap_or_else(|error| {
                panic!(
                    "dispatch {operation}: {error:?}; {}",
                    std::fs::read_to_string(executable.with_extension("errors"))
                        .unwrap_or_default()
                )
            });
        let receipt = if operation.ends_with("-handoff") {
            let old = receipt["sessionId"].as_str().unwrap();
            let epoch = host.lease_epoch(scope).unwrap();
            host.heartbeat_logical_input(scope, &epoch).unwrap();
            let next = service
                .handoff_supervised(
                    host.supervisor(),
                    &crate::matter::LiveDispatch {
                        scope,
                        workspace: &workspace,
                        conversation_id: handoff,
                        anchors: &["input-1".into()],
                        holds_lease: true,
                    },
                    &json!({
                        "matterId":receipt["matterId"], "operationId":format!("{operation}-next"),
                        "brief":"write the fixture", "targetRuntime":{"instanceId":"offline-acp"},
                    }),
                )
                .unwrap_or_else(|error| panic!("{operation}: {error:?}"));
            assert_ne!(next["sessionId"], old);
            host.settle_worker_matter(scope);
            next
        } else {
            receipt
        };
        let matter = receipt["matterId"].as_str().unwrap();
        let session = receipt["sessionId"].as_str().unwrap();
        let run_id = receipt["runId"].as_str().unwrap();
        let plan = host
            .supervisor()
            .find_plan_by_session(scope, session)
            .unwrap();
        let tree = PathBuf::from(plan["deliveryBinding"]["worktreePath"].as_str().unwrap());
        assert_eq!(git(&tree, &["rev-parse", "HEAD"]), base);
        let logical = host
            .supervisor()
            .matter_parent(scope, matter, parent)
            .unwrap();
        assert_eq!(plan["delegationOrigin"]["parentConversationId"], logical);
        assert_eq!(
            host.conversations()
                .read_metadata(session)
                .unwrap()
                .metadata
                .unwrap()["parentConversationId"],
            logical
        );
        if failure == Some(WorkerCheckoutFailure::ParentConversationMissing) {
            host.conversations()
                .fixture_edit_metadata(session, |m| m["parentConversationId"] = Value::Null)
                .unwrap();
        }
        let db =
            rusqlite::Connection::open(home.join(peer_store::matter::MATTER_DATABASE)).unwrap();
        assert!(service.meta(matter, session)["leaseToken"].is_null());
        let count: u64 = db
            .query_row(
                "SELECT count(*) FROM matter_run_leases WHERE run_id=?1",
                [run_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0, "{operation} queued without a lease");
        assert_eq!(
            service.get(scope, matter, &DetailPage::default()).unwrap()["runs"][0]["state"],
            "queued"
        );
        let target = if failure == Some(WorkerCheckoutFailure::LeaseChanged) {
            // A v3-era eager lease left by an older host.
            service
                .store
                .acquire_run_lease(scope, matter, session, 0)
                .unwrap();
            let source = host
                .conversations()
                .read_execution_history(handoff)
                .unwrap();
            let at = now();
            host.conversations()
                .create_direct_conversation(
                    &NewProjectConversation {
                        id: Some(successor),
                        title: "Successor",
                        workspace_id: scope,
                        workspace_path: workspace.to_str(),
                        mode: "project_agent",
                        role: "project_agent",
                        parent_conversation_id: None,
                        created_at: &at,
                    },
                    root,
                    &candidate,
                    Some((
                        &source,
                        &LockedConversationRuntime {
                            kind: RuntimeKind::Acp,
                            instance_id: "offline-acp".into(),
                            manifest_id: "antigravity_acp".into(),
                            account_scope_fingerprint: "fixture".into(),
                            locked_at: at.clone(),
                            handoff_origin: None,
                        },
                        &ContextHandoffPack {
                            pack_version: 1,
                            source_runtime_instance_id: "offline-acp".into(),
                            source_runtime_kind: Some(RuntimeKind::Acp),
                            source_attempt_id: None,
                            matter_id: None,
                            current_goal: "Test".into(),
                            decisions: vec![],
                            touched_files: vec![],
                            file_revisions: Default::default(),
                            recent_turns_summary: String::new(),
                            open_questions: vec![],
                            source_links: vec![],
                        },
                        "fixture-successor",
                    )),
                )
                .unwrap();
            successor
        } else {
            handoff
        };
        host.supervisor().promote_queued(scope, true).unwrap();
        if operation == "launch-race" {
            let bot = profile.registration_id.as_deref().unwrap();
            let proof = service
                .store
                .require(
                    scope,
                    peer_store::matter::MatterQuery::preflight_worker(
                        bot,
                        matter,
                        plan["planId"].as_str().unwrap(),
                        session,
                        0,
                        1,
                    ),
                )
                .unwrap();
            let barrier = std::sync::Barrier::new(2);
            let now = chrono::Utc::now().timestamp_millis();
            let outcomes = std::thread::scope(|t| {
                let claim = || {
                    let store = MatterService::new(&home);
                    barrier.wait();
                    store.store.claim_preflight_worker(&proof, now)
                };
                let a = t.spawn(claim);
                let b = t.spawn(claim);
                [a.join().unwrap(), b.join().unwrap()]
            });
            assert_eq!(
                outcomes.iter().filter(|r| r.is_ok()).count(),
                1,
                "{outcomes:?}"
            );
            let active: i64 = db
                .query_row(
                    "SELECT count(*) FROM matter_run_leases WHERE run_id=? AND state='active'",
                    [run_id],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(active, 1);
            assert!(
                service
                    .store
                    .claim_preflight_worker(&proof, now + 1)
                    .is_err()
            );
            assert!(!tree.join("worker-prompt-observed").exists());
            continue;
        }
        // This fixture drives the worker directly without the daemon heartbeat.
        let epoch = host.lease_epoch(scope).unwrap();
        if failure != Some(WorkerCheckoutFailure::LeaseChanged) {
            host.heartbeat_logical_input(scope, &epoch).unwrap();
        }
        let result = {
            let cancel = CancellationToken::new();
            let mut approve = Approve;
            let work =
                host.run_promoted_external_worker(scope, session, None, &mut approve, &cancel);
            tokio::pin!(work);
            loop {
                tokio::select! {
                    result=&mut work => break result,
                    _=tokio::time::sleep(std::time::Duration::from_secs(2))=>host.heartbeat_logical_input(scope,&epoch).unwrap(),
                }
            }
        };
        if let Some(failure) = failure {
            let error = result
                .err()
                .expect("preflight must reject invalid dispatch");
            assert_eq!(error.code, "runtime_checkout_unverified");
            assert_eq!(
                error.matter_failure.as_ref().unwrap().failure_reason_code,
                Some(failure)
            );
            assert!(
                host.supervisor()
                    .fail_worker_session(scope, session, &error, true)
                    .unwrap()
            );
            host.submit_user_input(scope, "user-priority", "Existing queued user input", None)
                .unwrap();
            host.settle_worker_matter(scope);
            assert!(matches!(
                host.inputs().pending_probe(scope),
                crate::input_queue::PendingProbe::Pending {
                    count: 1,
                    unread: 1
                },
            ));

            let detail = service.get(scope, matter, &DetailPage::default()).unwrap();
            let run = &detail["runs"][0];
            if failure == WorkerCheckoutFailure::LeaseChanged {
                assert_eq!(run["state"], "unknown", "{run}");
                let effects:i64=db.query_row("SELECT (SELECT count(*) FROM matter_results WHERE matter_id=?1)+(SELECT count(*) FROM worker_mailbox WHERE matter_id=?1 AND kind='settled')",[matter],|r|r.get(0)).unwrap();
                assert_eq!(effects, 0);
                assert!(!tree.join("worker-prompt-observed").exists());
                host.assert_no_physical_task(scope, matter).unwrap();
                continue;
            }
            assert_eq!(run["state"], "settled", "{run}");
            assert_eq!(run["engine"], "antigravity_acp");
            assert_eq!(run["failureStage"], "preflight");
            assert_eq!(run["failureReasonCode"], json!(failure));
            assert_eq!(detail["matter"]["activeRunId"], Value::Null);
            assert_eq!(service.meta(matter, session)["externalSessionAlive"], false);
            assert!(!tree.join("worker-prompt-observed").exists());

            let count: i64 = db
                .query_row(
                    "SELECT count(*) FROM matter_run_leases WHERE matter_id=?",
                    [matter],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(count, 0, "preflight rejection must never mint a lease");
            if home
                .join("project-runtime/execution-resources.sqlite")
                .is_file()
            {
                let resources = peer_store::ExecutionResourceStore::open_existing(&home).unwrap();
                assert!(!resources.has_worker_checkout(scope, session).unwrap());
            }

            let logical: String = db
                .query_row(
                    "SELECT logical_conversation_id FROM matters WHERE scope=? AND matter_id=?",
                    [scope, matter],
                    |r| r.get(0),
                )
                .unwrap();
            let receipts = || {
                db.query_row("SELECT
                (SELECT count(*) FROM matter_results WHERE run_id=?1 AND execution_outcome='failed' AND verification_status='skipped'),
                (SELECT count(*) FROM worker_mailbox WHERE run_id=?1 AND kind='settled'),
                (SELECT count(*) FROM timeline_outbox WHERE entity_id=?1 AND entity_kind='reservation' AND purpose='notice' AND target_logical_conversation_id=?2)",
                [run_id,&logical],|r|Ok((r.get::<_,u64>(0)?,r.get::<_,u64>(1)?,r.get::<_,u64>(2)?))).unwrap()
            };
            let started: bool = db
                .query_row(
                    "SELECT started_at IS NOT NULL FROM matter_runs WHERE run_id=?",
                    [run_id],
                    |r| r.get(0),
                )
                .unwrap();
            let expected = if started { (1, 1, 0) } else { (0, 0, 1) };
            for _ in 0..2 {
                host.settle_worker_matter(scope);
                host.assert_no_physical_task(scope, matter).unwrap();
                assert_eq!(receipts(), expected);
                assert!(
                    !host
                        .conversations()
                        .read_execution_history(target)
                        .unwrap()
                        .history
                        .messages
                        .iter()
                        .any(|msg| msg["cards"][0]["matterId"] == matter)
                );
            }
        } else {
            let result = result.unwrap_or_else(|e|{
                let facts:(String,i64,i64,String)=db.query_row("SELECT r.state,r.version,c.version,c.progress_json->>'phase' FROM matter_runs r JOIN worker_checkpoints c USING(run_id) WHERE r.run_id=?",[run_id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
                panic!("{operation} {e:?}, run/checkpoint={facts:?}, process_started={}",tree.join("worker-prompt-observed").exists())
            });
            assert_eq!(result.status, "completed", "{:?}", result.stop);
            let completed = host
                .supervisor()
                .find_plan_by_session(scope, session)
                .unwrap();
            assert_eq!(
                completed["verificationReport"]["passed"], true,
                "{}",
                completed["verificationReport"]
            );
            assert_eq!(
                completed["verificationReport"]["summary"], "Offline verifier reached",
                "{}",
                completed["verificationReport"],
            );
            assert!(tree.join("worker-prompt-observed").exists());
            assert_eq!(
                std::fs::read_to_string(tree.join("fixture-effect.txt")).unwrap(),
                "applied"
            );
            host.settle_worker_matter(scope);
            for target in [handoff, successor]
                .into_iter()
                .take(if target == successor { 2 } else { 1 })
            {
                assert!(
                    !host
                        .conversations()
                        .read_execution_history(target)
                        .unwrap()
                        .history
                        .messages
                        .iter()
                        .any(|msg| msg["cards"][0]["matterId"] == matter)
                );
            }
            let detail = service.get(scope, matter, &DetailPage::default()).unwrap();
            assert!(
                detail["matter"]["latestReportArtifact"].is_object(),
                "{detail}"
            );
        }
    }
}
