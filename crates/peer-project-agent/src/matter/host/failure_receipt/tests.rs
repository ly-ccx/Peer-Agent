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
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("data");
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
    .replace(r#""Fixture reply""#,r#"json.dumps({"commit":subprocess.check_output(["git","rev-parse","HEAD"],text=True).strip(),"tests":"test -s fixture-effect.txt","evidence":"edit-1"})"#)
    .replace("fixture v2.4.5", "antigravity 1.5.2")
    .replace("pathlib.Path(params[\"cwd\"]) == pathlib.Path.cwd()", "pathlib.Path(params[\"cwd\"]).resolve() == pathlib.Path.cwd().resolve()")
    .replace("import sys", "import sys\nimport traceback\ndef log_exception(kind, value, trace):\n    pathlib.Path(__file__).with_suffix(\".errors\").write_text(\"\".join(traceback.format_exception(kind, value, trace)))\nsys.excepthook = log_exception")
    .replace("assert \"OPENCODE_CONFIG_CONTENT\" in os.environ", "")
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

    let outside_worktree = service.dispatch_supervised(
        host.supervisor(),
        &crate::matter::LiveDispatch {
            scope,
            workspace: &workspace,
            conversation_id: handoff,
            anchors: &["input-1".into()],
            holds_lease: true,
        },
        &json!({
            "title":"External without a worktree", "goal":"No prompt",
            "doneMeans":["No effects"], "specBody":"Control", "workspaceMode":"worktree",
            "isolation":"none", "operationId":"no-worktree", "runtimeSpec":{"instanceId":"offline-acp"},
        }),
    ).unwrap_err();
    assert!(
        matches!(outside_worktree, MatterError::RuntimeRejected(error)
        if error.code == "runtime_worker_worktree_required")
    );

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
        (
            "expired-lease",
            handoff,
            Some(WorkerCheckoutFailure::LeaseChanged),
        ),
        ("dispatch-success", handoff, None),
        ("same-engine-handoff", handoff, None),
        ("cross-engine-handoff", handoff, None),
    ] {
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
        let session = receipt["runId"].as_str().unwrap();
        let plan = host
            .supervisor()
            .find_plan_by_session(scope, session)
            .unwrap();
        let tree = PathBuf::from(plan["deliveryBinding"]["worktreePath"].as_str().unwrap());
        assert_eq!(git(&tree, &["rev-parse", "HEAD"]), base);
        if failure == Some(WorkerCheckoutFailure::ParentConversationMissing) {
            // Preserve the trusted dispatch provenance on the Plan. A damaged
            // Worker reference must stop checkout without losing the receipt.
            let mut plan = plan;
            plan["delegationOrigin"]["parentConversationId"] = json!(handoff);
            host.supervisor().save_plan_json(&plan).unwrap();
        }
        let db =
            rusqlite::Connection::open(home.join(peer_store::matter::MATTER_DATABASE)).unwrap();
        assert!(service.meta(matter, session)["leaseToken"].is_null());
        let count: u64 = db
            .query_row(
                "SELECT count(*) FROM matter_run_leases WHERE run_id=?1",
                [session],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0, "{operation} queued without a lease");
        let future = crate::parse_iso_ms(&now()).unwrap() + 120_000;
        assert_eq!(
            service
                .reclaim_expired_runs_at(host.supervisor(), scope, future, &now())
                .unwrap(),
            0
        );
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
        let result = host
            .run_promoted_external_worker(
                scope,
                session,
                None,
                &mut Approve,
                &CancellationToken::new(),
            )
            .await;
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
            assert_eq!(run["state"], "settled");
            assert_eq!(run["engine"], "antigravity_acp");
            assert_eq!(run["failureStage"], "preflight");
            assert_eq!(run["failureReasonCode"], json!(failure));
            assert_eq!(detail["matter"]["activeRunId"], Value::Null);
            assert_eq!(service.meta(matter, session)["externalSessionAlive"], false);
            assert!(!tree.join("worker-prompt-observed").exists());

            let lease: String = db
                .query_row(
                    "SELECT state FROM matter_run_leases WHERE run_id=?1",
                    [session],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(lease, "released");
            if home
                .join("project-runtime/execution-resources.sqlite")
                .is_file()
            {
                let resources = peer_store::ExecutionResourceStore::open_existing(&home).unwrap();
                assert!(!resources.has_worker_checkout(scope, session).unwrap());
            }

            assert!(service.wake_events(scope).unwrap().iter().any(|event| {
                event["targetConversationId"] == matter
                    && event["payload"]["failureStage"] == "preflight"
            }));
            let receipts = || {
                host.conversations()
                    .read_execution_history(target)
                    .unwrap()
                    .history
                    .messages
                    .into_iter()
                    .filter(|msg| msg["card"] == "matter_run_failure")
                    .collect::<Vec<_>>()
            };
            let first = receipts();
            assert_eq!(first.len(), 1);
            assert_eq!(first[0]["cards"][0]["matterId"], matter);
            assert_eq!(
                first[0]["cards"][0]["failureCode"],
                "runtime_checkout_unverified"
            );
            host.ensure_matter_thread(scope, matter).unwrap();
            let at = now();
            let reply_id = format!("reply-{session}");
            host.conversations().append_message_idempotent(matter,&json!({
                "id":reply_id,"role":"assistant","kind":"agent_reply","content":"任务受阻，请检查权限。","createdAt":at
            }),&at,None).unwrap();
            let events = service
                .wake_events(scope)
                .unwrap()
                .into_iter()
                .filter(|e| e["sessionId"] == session && e["payload"]["status"] == "failed")
                .collect::<Vec<_>>();
            assert!(!events.is_empty());
            for _ in 0..2 {
                service
                    .publish_failure_reply(scope, target, matter, &events, &reply_id)
                    .unwrap();
            }
            assert_eq!(
                host.conversations()
                    .read_execution_history(target)
                    .unwrap()
                    .history
                    .messages
                    .iter()
                    .filter(|m| m["content"] == "任务受阻，请检查权限。")
                    .count(),
                1
            );
            // Replay the persisted intent after the conversation commit.
            db.execute("UPDATE matter_outbox SET state='pending' WHERE matter_id=?1 AND kind='emit_run_failure_receipt'", [matter]).unwrap();
            host.settle_worker_matter(scope);
            host.settle_worker_matter(scope);
            assert_eq!(receipts(), first);
        } else {
            let result = result.unwrap();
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
            for target in [handoff, successor] {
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

#[test]
fn user_cancellation_does_not_create_a_failure_transition() {
    assert_eq!(
        failure_transition(
            &json!({"state":"settled","hostStatus":"cancelled","failureCode":"CANCELLED"})
        ),
        None,
    );
    assert_eq!(
        failure_transition(&json!({"state":"settled","hostStatus":"result_ready"})),
        None,
    );
}

#[test]
fn failure_card_is_unique_per_run_and_epoch_even_across_transitions_and_replay() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
    let (entry, profile) = host
        .bind_workspace(workspace.path(), Some("Receipts"))
        .unwrap();
    let scope = &entry.workspace_id;
    let main = profile.agent_conversation_id.as_deref().unwrap();
    let service = MatterService::new(home.path());
    let matter = service
        .create_user(
            scope,
            "new",
            Brief {
                title: "Receipt identity".into(),
                goal: "Verify epochs".into(),
                constraints: vec![],
                done_means: DoneMeans::Text("Receipts match".into()),
            },
        )
        .unwrap();
    let matter = matter_id(&matter.receipt).unwrap();
    let plan = json!({"delegationOrigin":{"parentConversationId":main}});
    let at = now();
    service
        .store
        .write(scope, |tx| -> Result<()> {
            let doc = tx.get(matter)?;
            for (sequence, (session, epoch, state, status)) in [
                ("run-a", 0, "unknown", "interrupted"),
                ("run-a", 0, "settled", "failed"),
                ("run-a", 1, "settled", "failed"),
                ("run-b", 0, "settled", "failed"),
                ("run-a", 1, "settled", "failed"),
            ]
            .into_iter()
            .enumerate()
            {
                let id = format!("receipt-activity-{sequence}");
                let run = json!({
                    "sessionId":session,"followUpEpoch":epoch,
                    "state":state,"hostStatus":status,
                });
                let mut activity = Activity {
                    activity_id: id.clone(),
                    seq: 0,
                    kind: "status_changed".into(),
                    actor_kind: "host".into(),
                    body: String::new(),
                    payload: run.clone(),
                    operation_id: id,
                    created_at: at.clone(),
                };
                tx.activity(matter, &mut activity)?;
                service.enqueue_run_failure_receipt(tx, scope, &doc, &activity, &plan, &run)?;
            }
            Ok(())
        })
        .unwrap();
    service.pump(host.supervisor(), scope, main).unwrap();
    service.pump(host.supervisor(), scope, main).unwrap();
    let messages = host
        .conversations()
        .read_execution_history(main)
        .unwrap()
        .history
        .messages;
    let failures: Vec<_> = messages
        .iter()
        .filter(|row| row["card"] == "matter_run_failure")
        .collect();
    assert_eq!(failures.len(), 3);
    assert_eq!(failures[0]["cards"][0]["transition"], "outcome_unknown");
    assert_eq!(failures[1]["cards"][0]["transition"], "failed");
    assert_eq!(failures[2]["cards"][0]["transition"], "failed");
}
