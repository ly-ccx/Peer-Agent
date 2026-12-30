use super::*;
use peer_store::matter::MatterStore;

const SCOPE: &str = "ws-adr159";

fn args(operation: &str, spec: &str) -> Value {
    json!({
        "operationId": operation,
        "title": "Ship the bus",
        "goal": "Hand the full specification to the worker.",
        "constraints": ["Keep the old tools."],
        "doneMeans": ["The report and diff are on disk."],
        "specBody": spec,"deliveryContract":"research_report",
        "workspaceMode": "read_only",
    })
}

fn dispatch(service: &MatterService, operation: &str, spec: &str) -> Value {
    service
        .matter_dispatch(SCOPE, &args(operation, spec))
        .unwrap()
}

#[test]
fn dispatch_replays_the_same_fingerprint_and_conflicts_on_a_different_spec() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::fixture(home.path(), SCOPE);
    let first = dispatch(&service, "op-dispatch", "Full specification.\n");
    let mut changed = args("op-dispatch", "Full specification.\n");
    changed["deliveryContract"] = json!("conditional_fix");
    assert!(matches!(
        service.matter_dispatch(SCOPE, &changed),
        Err(MatterError::Store(MatterStoreError::OperationConflict))
    ));
    let second = dispatch(&service, "op-dispatch", "Full specification.\n");
    assert_eq!(first["matterId"], second["matterId"]);
    assert_eq!(first["runId"], second["runId"]);
    assert_eq!(second["deduped"], true);
    let conflict =
        service.matter_dispatch(SCOPE, &args("op-dispatch", "Different specification.\n"));
    assert!(matches!(
        conflict,
        Err(MatterError::Store(MatterStoreError::OperationConflict))
    ));
}

#[test]
fn legacy_worktree_receipt_does_not_claim_the_workspace_as_a_checkout() {
    let mut receipt = json!({"ok":true,"worktree":"workspace","baseSha":""});
    let plan = json!({"deliveryBinding":{"isolationDiagnostic":{"reasonCode":"needs-target"}}});
    require_worktree_receipt(&mut receipt, Some(&plan));
    assert_eq!(receipt["ok"], false);
    assert_eq!(receipt["blockReason"], "needs-target");
    assert!(receipt["worktree"].is_null() && receipt["baseSha"].is_null());
}

#[test]
fn six_state_cycle_keeps_one_run() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::fixture(home.path(), SCOPE);
    let opened = dispatch(
        &service,
        "op-cycle",
        "Specification body that stays on disk.\n",
    );
    let matter = opened["matterId"].as_str().unwrap();
    let run = opened["runId"].as_str().unwrap().to_owned();
    let state = |service: &MatterService| {
        service
            .matter_read(SCOPE, &json!({"matterId": matter}))
            .unwrap()["lifecycleState"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(state(&service), "working");
    service
            .matter_post(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-progress","kind":"progress","body":"Still working."}),
                "worker",
            )
            .unwrap();
    assert_eq!(state(&service), "working");
    let question = service
            .matter_post(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-question","kind":"question","body":"Which file should I edit?"}),
                "worker",
            )
            .unwrap();
    assert_eq!(question["lifecycleState"], "waiting_input");
    assert_eq!(question["waitingOn"], "parent_bot");
    service
            .matter_post(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-reply","kind":"reply","replyTo":question["eventId"],"body":"Edit the spec consumer."}),
                "parent_bot",
            )
            .unwrap();
    assert_eq!(state(&service), "working");
    let submitted = service
            .matter_submit(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-submit","runId":run,"shortSummary":"First candidate.","reportBody":"Checks passed.\n"}),
                false,
            )
            .unwrap();
    assert_eq!(submitted["lifecycleState"], "in_review");
    let revision = service
        .matter_read(SCOPE, &json!({"matterId": matter}))
        .unwrap();
    service
            .request_revision(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-revise","expectedRevision":revision["revision"],"body":"Cover the empty path.","mustFix":["empty path"]}),
            )
            .unwrap();
    assert_eq!(state(&service), "working");
    service
            .matter_submit(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-submit-2","runId":run,"shortSummary":"Second candidate.","reportBody":"Empty path covered.\n"}),
                false,
            )
            .unwrap();
    assert_eq!(state(&service), "in_review");
    let current = service
        .matter_read(SCOPE, &json!({"matterId": matter}))
        .unwrap();
    let resolved = service
        .matter_resolve(
            SCOPE,
            &json!({
                "matterId": matter,
                "operationId": "op-done",
                "expectedRevision": current["revision"],
                "outcome": "done",
                "summary": "Accepted from the stored report.",
            }),
        )
        .unwrap();
    assert_eq!(resolved["lifecycleState"], "done");
    assert_eq!(resolved["status"], "delivered");
    let delivered = service
        .matter_read(SCOPE, &json!({"matterId":matter}))
        .unwrap();
    assert_eq!(delivered.get("activeRunId"), Some(&Value::Null));
    assert_eq!(delivered.get("activeRun"), Some(&Value::Null));
    assert_eq!(delivered["latestRun"]["runId"], run);
    assert_eq!(delivered["latestRun"]["hostStatus"], "result_ready");
}

#[test]
fn late_submit_during_cancel_settling_does_not_reopen() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::fixture(home.path(), SCOPE);
    let opened = dispatch(&service, "op-late", "Specification.\n");
    let matter = opened["matterId"].as_str().unwrap();
    let before = service
        .matter_read(SCOPE, &json!({"matterId": matter}))
        .unwrap();
    service
        .cancel(
            SCOPE,
            "op-cancel",
            matter,
            peer_store::matter::MatterVersions {
                revision: before["revision"].as_u64().unwrap(),
                brief_revision: before["briefRevision"].as_u64(),
            },
            "Stop this run.",
        )
        .unwrap();
    let resources = home
        .path()
        .join("project-runtime/execution-resources.sqlite");
    std::fs::write(&resources, b"unknownCalls-claim-stays").unwrap();
    let submitted = service
            .matter_submit(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-late-submit","shortSummary":"Late notes.","reportBody":"Archived after cancel.\n"}),
                false,
            )
            .unwrap();
    assert_eq!(submitted["late"], true);
    assert_ne!(submitted["status"], "delivered");
    assert_eq!(
        std::fs::read(&resources).unwrap(),
        b"unknownCalls-claim-stays"
    );
    let detail = service.get(SCOPE, matter, &DetailPage::default()).unwrap();
    assert_eq!(detail["matter"]["cancelSettling"], true);
    assert_ne!(detail["matter"]["status"], "delivered");
}

#[test]
fn resolve_without_a_report_stays_reviewable() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::fixture(home.path(), SCOPE);
    let opened = dispatch(&service, "op-evidence", "Specification.\n");
    let matter = opened["matterId"].as_str().unwrap();
    let current = service
        .matter_read(SCOPE, &json!({"matterId": matter}))
        .unwrap();
    let rejected = service.matter_resolve(
            SCOPE,
            &json!({"matterId":matter,"operationId":"op-too-soon","expectedRevision":current["revision"],"outcome":"done","summary":"No report yet."}),
        );
    assert!(matches!(
        rejected,
        Err(MatterError::Rejected("MATTER_EVIDENCE_REQUIRED"))
    ));
    assert_eq!(
        service
            .matter_read(SCOPE, &json!({"matterId": matter}))
            .unwrap()["lifecycleState"],
        "working"
    );
}

#[test]
fn matter_read_projects_run_scalars_and_retains_full_ui_detail() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::fixture(home.path(), SCOPE);
    let opened=service.create_user(SCOPE,"op-projection",parse(json!({"title":"Project run","goal":"Keep scalar summary","doneMeans":"Detail retained"})).unwrap()).unwrap().receipt;
    let matter = opened["matterId"].as_str().unwrap();
    let session = uuid::Uuid::new_v4().to_string();
    let mut run = run_document("write", "running", "running", &session, &session);
    run["deliveryContract"] = json!("research_report");
    run["deliveryBinding"] = json!({
        "worktreePath": "goal-plans/worktrees/plan/plan",
        "branch": "PeerAgent/task/example",
        "diagnostics": "x".repeat(1800),
    });
    run["runtimeIdentity"] = json!({
        "manifestId": "codex", "model": "test-model", "effort": "high",
        "launchSpec": {"prompt": "x".repeat(1800)},
    });
    run["launchSpec"] = json!({"prompt": "x".repeat(300)});
    service
        .with_doc(SCOPE, matter, |tx, _| {
            tx.link_run(matter, &session, 0, &run)?;
            Ok(())
        })
        .unwrap();

    let read = service
        .matter_read(SCOPE, &json!({"matterId":matter}))
        .unwrap();
    let summary = &read["activeRun"];
    assert_eq!(read["activeRunId"], session);
    assert_eq!(summary, &read["latestRun"]);
    assert_eq!(summary["runId"], session);
    assert_eq!(summary["sessionId"], session);
    assert_eq!(summary["state"], "running");
    assert_eq!(summary["engine"], "codex");
    assert_eq!(summary["model"], "test-model");
    assert_eq!(summary["effort"], "high");
    assert_eq!(
        summary["worktreePath"],
        run["deliveryBinding"]["worktreePath"]
    );
    assert_eq!(summary["branch"], run["deliveryBinding"]["branch"]);
    assert_eq!(summary["startedAt"], run["startedAt"]);
    for field in ["deliveryBinding", "runtimeIdentity", "launchSpec"] {
        assert!(summary.get(field).is_none(), "{summary}");
    }
    assert!(read.to_string().len() < 1800, "{read}");
    let detail = service.get(SCOPE, matter, &DetailPage::default()).unwrap();
    for field in ["deliveryBinding", "runtimeIdentity", "launchSpec"] {
        assert_eq!(detail["runs"][0][field], run[field]);
    }
    // A late rebind cannot replace frozen runtime metadata or fabricate a settled review.
    let mut changed = run.clone();
    changed["runtimeIdentity"]["model"] = json!("other-model");
    service
        .with_doc(SCOPE, matter, |tx, _| {
            tx.link_run(matter, &session, 0, &changed)?;
            Ok(())
        })
        .unwrap();
    let review = "later-review";
    assert!(
        service
            .with_doc(SCOPE, matter, |tx, _| {
                tx.link_run(
                    matter,
                    review,
                    0,
                    &run_document(
                        "read_only_review",
                        "settled",
                        "result_ready",
                        review,
                        review,
                    ),
                )?;
                Ok(())
            })
            .is_err()
    );
    let read = service
        .matter_read(SCOPE, &json!({"matterId":matter}))
        .unwrap();
    assert_eq!(read["activeRunId"], session);
    assert_eq!(&read["activeRun"], summary);
    let mut legacy = run;
    legacy.as_object_mut().unwrap().remove("runId");
    assert_eq!(
        super::super::projection::summarize_run(&legacy)["runId"],
        session
    );
}

#[test]
fn matter_read_keeps_only_the_latest_run_after_cancellation() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let host = crate::NativeProjectHost::new(home.path(), "test", None).unwrap();
    let (entry, profile) = host.bind_workspace(repo.path(), None).unwrap();
    let scope = &entry.workspace_id;
    host.ensure_lease(scope).unwrap();
    let service = MatterService::new(home.path());
    let mut request = args("op-cancel-summary", "Specification.");
    request["isolation"] = json!("none");
    request["workspaceMode"] = json!("read_only");
    let opened = service
        .dispatch_supervised(
            host.supervisor(),
            &LiveDispatch {
                scope,
                workspace: repo.path(),
                conversation_id: &host.logical_main(&profile).unwrap(),
                anchors: &[],
                holds_lease: true,
            },
            &request,
        )
        .unwrap();
    let matter = &opened["matterId"];
    service
        .cancel_supervised(
            host.supervisor(),
            scope,
            true,
            &json!({"matterId":matter,"operationId":"op-cancel-summary-done","reason":"Stop."}),
        )
        .unwrap();
    let read = service
        .matter_read(scope, &json!({"matterId":matter}))
        .unwrap();
    assert_eq!(read.get("activeRunId"), Some(&Value::Null));
    assert_eq!(read.get("activeRun"), Some(&Value::Null));
    assert_eq!(read["latestRun"]["runId"], opened["runId"]);
    assert_eq!(read["latestRun"]["state"], "settled");
    assert_eq!(read["latestRun"]["hostStatus"], "cancelled");
    assert!(read["latestRun"]["endedAt"].is_string());
}

#[test]
fn matter_list_uses_the_stored_update_clock_in_every_group() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::fixture(home.path(), SCOPE);
    for (group, status, needs_you) in [
        ("active", "in_progress", false),
        ("needsYou", "in_progress", true),
        ("cancelled", "cancelled", false),
        ("delivered", "delivered", false),
    ] {
        let opened = dispatch(&service, group, "Spec.\n");
        let matter = opened["matterId"].as_str().unwrap();
        service
            .with_doc(SCOPE, matter, |_, doc| {
                doc["status"] = json!(status);
                if status == "delivered" {
                    doc["delivery"] = json!({"summary":"Clock fixture","deliveredAt":now()});
                }
                doc["needsYou"] = json!(needs_you);
                Ok(())
            })
            .unwrap();
        let listed = service.list(SCOPE, &ListPage::default()).unwrap();
        let row = listed[group]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["matterId"] == matter)
            .unwrap();
        let detail = service.get(SCOPE, matter, &DetailPage::default()).unwrap();
        assert_eq!(row["updatedAt"], detail["matter"]["updatedAt"]);
        assert!(chrono::DateTime::parse_from_rfc3339(row["updatedAt"].as_str().unwrap()).is_ok());
    }
}

#[test]
fn matter_cancel_validates_force_and_can_revisit_a_cancelled_worktree() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(repo.path())
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-b", "main"]);
    std::fs::write(repo.path().join("tracked"), b"base").unwrap();
    git(&["add", "tracked"]);
    git(&[
        "-c",
        "user.name=Peer Test",
        "-c",
        "user.email=peer@example.com",
        "commit",
        "-m",
        "base",
    ]);
    let base = git(&["rev-parse", "HEAD"]);
    let host = crate::NativeProjectHost::new(home.path(), "test", None).unwrap();
    let (workspace, profile) = host.bind_workspace(repo.path(), None).unwrap();
    let scope = &workspace.workspace_id;
    host.ensure_lease(scope).unwrap();
    let lease_epoch = host.lease_epoch(scope).expect("host lease epoch");
    let parent = host.logical_main(&profile).unwrap();
    let supervisor = host.supervisor();
    let service = MatterService::fixture(home.path(), SCOPE);
    for scenario in ["retry", "direct", "orphan", "main", "external", "symlink"] {
        host.ensure_lease(scope).unwrap();
        let mut request = args(scenario, "Specification.\n");
        request["deliveryContract"] = json!("code_patch");
        request["workspaceMode"] = json!("worktree");
        request["isolation"] = json!("worktree");
        let opened = service
            .dispatch_supervised(
                supervisor,
                &LiveDispatch {
                    scope,
                    workspace: repo.path(),
                    conversation_id: &parent,
                    anchors: &[],
                    holds_lease: true,
                },
                &request,
            )
            .unwrap_or_else(|e| panic!("{scenario}: {e:?}"));
        let matter = opened["matterId"].as_str().unwrap();
        let session = opened["runId"].as_str().unwrap();
        let mut plan = supervisor.find_plan_by_session(scope, session).unwrap();
        let tree = Path::new(plan["deliveryBinding"]["worktreePath"].as_str().unwrap()).to_owned();
        std::fs::write(tree.join("tracked"), b"modified").unwrap();
        std::fs::write(tree.join("untracked"), b"unsaved").unwrap();
        let external = tempfile::tempdir().unwrap();
        std::fs::write(external.path().join("keep"), b"keep").unwrap();
        let mut cancel = json!({
            "matterId":matter, "operationId":format!("cancel-{scenario}"),
            "reason":"Discard the worktree.", "cleanupWorktree":true,
        });
        if scenario == "retry" {
            for value in [json!("true"), json!(1), Value::Null] {
                cancel["force"] = value;
                assert!(matches!(
                    service.cancel_supervised(supervisor, scope, true, &cancel),
                    Err(MatterError::Rejected("INVALID_ARGUMENTS"))
                ));
            }
            cancel["force"] = json!(true);
            cancel["cleanupWorktree"] = json!(false);
            assert!(matches!(
                service.cancel_supervised(supervisor, scope, true, &cancel),
                Err(MatterError::Rejected("INVALID_ARGUMENTS"))
            ));
            cancel.as_object_mut().unwrap().remove("force");
            cancel["cleanupWorktree"] = json!(true);
            let kept = service
                .cancel_supervised(supervisor, scope, true, &cancel)
                .unwrap();
            assert_eq!(kept["status"], "cancelled");
            let current_plan = supervisor.find_plan_by_session(scope, session).unwrap();
            assert_eq!(
                kept["worktreeCleanup"]["reason"],
                "dirty_worktree",
                "{kept} plan status: {} phase: {}; repeat stop: {:?}",
                current_plan["status"],
                current_plan["delegationOrigin"]["phase"],
                supervisor
                    .cancel_session_by_agent(scope, session, "test failed", true)
                    .map(|s| s.status),
            );
            assert!(
                kept["worktreeCleanup"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("force: true")
            );
            assert_eq!(std::fs::read(tree.join("untracked")).unwrap(), b"unsaved");
            cancel["operationId"] = json!("retry-without-force");
            let kept_again = service
                .cancel_supervised(supervisor, scope, true, &cancel)
                .unwrap();
            assert_eq!(kept_again["worktreeCleanup"]["reason"], "dirty_worktree");
            // The later review cannot be invented by rebinding a terminal document.
            let review = "later-review";
            assert!(
                service
                    .with_doc(scope, matter, |tx, _| {
                        tx.link_run(
                            matter,
                            review,
                            0,
                            &run_document(
                                "read_only_review",
                                "settled",
                                "result_ready",
                                review,
                                review,
                            ),
                        )?;
                        Ok(())
                    })
                    .is_err()
            );
            cancel["operationId"] = json!("retry-with-force");
        } else if scenario == "orphan" {
            let gitdir = std::fs::read_to_string(tree.join(".git")).unwrap();
            std::fs::remove_dir_all(gitdir.trim().strip_prefix("gitdir: ").unwrap()).unwrap();
        } else if matches!(scenario, "main" | "external") {
            plan["deliveryBinding"]["worktreePath"] = if scenario == "main" {
                json!(repo.path().canonicalize().unwrap())
            } else {
                json!(external.path().canonicalize().unwrap())
            };
            // Simulate storage corruption of the actual binding. A Worker checkpoint
            // cannot replace the frozen worktree path.
            let db =
                rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE))
                    .unwrap();
            assert_eq!(db.execute("UPDATE run_resources SET resource_json=json_set(resource_json,'$.deliveryBinding.worktreePath',?1) WHERE run_id=?2",
                    rusqlite::params![plan["deliveryBinding"]["worktreePath"].as_str().unwrap(),session]).unwrap(),1);
        } else if scenario == "symlink" {
            #[cfg(unix)]
            {
                std::fs::rename(&tree, tree.with_extension("saved")).unwrap();
                std::os::unix::fs::symlink(external.path(), &tree).unwrap();
            }
            #[cfg(not(unix))]
            continue;
        }
        host.heartbeat_logical_input(scope, &lease_epoch).unwrap();
        cancel["force"] = json!(true);
        let result = service
            .cancel_supervised(supervisor, scope, true, &cancel)
            .unwrap();
        assert_eq!(result["status"], "cancelled", "{result}");
        if matches!(scenario, "main" | "external" | "symlink") {
            assert_eq!(
                result["worktreeCleanup"]["reason"], "UNSAFE_WORKTREE_PATH",
                "{result}"
            );
            assert!(tree.exists());
        } else {
            assert_eq!(
                result["worktreeCleanup"],
                json!({"cleaned":true,"forced":true,
                        "branch":plan["deliveryBinding"]["branch"], "branchDeleted":true}),
                "{result}"
            );
            assert!(!tree.exists());
            assert!(!git(&["worktree", "list", "--porcelain"]).contains(tree.to_str().unwrap()));
            if scenario == "orphan" {
                assert!(
                    !git(&[
                        "branch",
                        "--list",
                        plan["deliveryBinding"]["branch"].as_str().unwrap()
                    ])
                    .contains("PeerAgent/task")
                );
            }
            if scenario == "retry" {
                let replay = service
                    .cancel_supervised(supervisor, scope, true, &cancel)
                    .unwrap();
                assert_eq!(replay["deduped"], true);
                assert_eq!(replay["worktreeCleanup"], result["worktreeCleanup"]);
                cancel["force"] = json!(false);
                assert!(matches!(
                    service.cancel_supervised(supervisor, scope, true, &cancel),
                    Err(MatterError::Store(MatterStoreError::OperationConflict))
                ));
                let read = service
                    .matter_read(scope, &json!({"matterId":matter}))
                    .unwrap();
                assert!(
                    read["events"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|event| event["payload"]["worktreeCleanup"]["forced"] == true)
                );
            }
        }
        assert_eq!(git(&["rev-parse", "HEAD"]), base);
        assert_eq!(std::fs::read(repo.path().join("tracked")).unwrap(), b"base");
        assert_eq!(
            std::fs::read(external.path().join("keep")).unwrap(),
            b"keep"
        );
    }
}

#[test]
fn handoff_pack_is_a_pointer_and_the_brief_reads_back() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::fixture(home.path(), SCOPE);
    let opened = dispatch(&service, "op-hand", "Original specification.\n");
    let matter = opened["matterId"].as_str().unwrap();
    let handed = service
            .matter_handoff_run(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-next","brief":"Continue from the stored spec.\n"}),
            )
            .unwrap();
    assert_eq!(
        service.meta(matter, handed["runId"].as_str().unwrap())["leaseToken"],
        handed["leaseToken"]
    );
    let pack = handed["handoff"].to_string();
    assert!(pack.len() <= 8192);
    assert!(handed["handoff"]["runBrief"]["sha256"].is_string());
    let path = handed["handoff"]["runBrief"]["relativePath"]
        .as_str()
        .unwrap();
    let read = service
        .read_collaboration_artifact(SCOPE, matter, path, 0, 4096)
        .unwrap();
    assert_eq!(read["sha256"], handed["handoff"]["runBrief"]["sha256"]);
    assert_eq!(read["text"], "Continue from the stored spec.\n");
    let closed = service.matter_submit(
            SCOPE,
            &json!({"matterId":matter,"operationId":"op-old","runId":opened["runId"],"shortSummary":"Old run.","reportBody":"Too late.\n"}),
            false,
        );
    assert!(matches!(closed, Err(MatterError::Rejected("RUN_CLOSED"))));
}

#[test]
fn external_exit_synthesizes_the_report_and_a_dead_session_degrades() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::fixture(home.path(), SCOPE);
    let opened = dispatch(&service, "op-auto", "Specification.\n");
    let matter = opened["matterId"].as_str().unwrap();
    let run = opened["runId"].as_str().unwrap();
    auto_submit_external(
        home.path(),
        &json!({"workspaceId":SCOPE,"delegationOrigin":{"matterId":matter,"sessionId":run}}),
        "Engine finished.\n",
    )
    .unwrap();
    let read = service
        .matter_read(SCOPE, &json!({"matterId": matter}))
        .unwrap();
    assert_eq!(read["lifecycleState"], "in_review");
    let events = read["events"].as_array().unwrap();
    assert!(events.iter().any(|event| {
        event["kind"] == "submission" && event["payload"]["autoSynthesized"] == true
    }));
    remember_external_session(home.path(), matter, run, "thread-1", Some("current")).unwrap();
    for stale in [None, Some("previous")] {
        assert!(matches!(
            external_resume(home.path(), SCOPE, matter, run, stale).unwrap(),
            ResumeChoice::Degrade { .. }
        ));
    }
    assert!(matches!(
        external_resume(home.path(), SCOPE, matter, run, Some("current")).unwrap(),
        ResumeChoice::Continue(session) if session == "thread-1"
    ));
    let mut meta = service.meta(matter, run);
    meta["externalSessionAlive"] = json!(false);
    MatterFiles::new(home.path())
        .write_run_meta(matter, run, &meta.to_string())
        .unwrap();
    assert!(matches!(
        external_resume(home.path(), SCOPE, matter, run, Some("current")).unwrap(),
        ResumeChoice::Degrade { .. }
    ));
    meta["unknownOutcome"] = json!(true);
    MatterFiles::new(home.path())
        .write_run_meta(matter, run, &meta.to_string())
        .unwrap();
    assert!(matches!(
        external_resume(home.path(), SCOPE, matter, run, Some("current")).unwrap(),
        ResumeChoice::RefuseUnknown
    ));
}

#[test]
fn expired_run_lease_does_not_release_unknown_claims() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::fixture(home.path(), SCOPE);
    let opened = dispatch(&service, "op-lease", "Specification.\n");
    let run = opened["runId"].as_str().unwrap();
    let token = opened["leaseToken"].as_i64().unwrap();
    let store = MatterStore::new(home.path());
    store
        .heartbeat_run_lease(SCOPE, run, token, now_ms())
        .unwrap();
    let resources = home
        .path()
        .join("project-runtime/execution-resources.sqlite");
    std::fs::create_dir_all(resources.parent().unwrap()).unwrap();
    std::fs::write(&resources, br#"{"unknownCalls":["call-1"]}"#).unwrap();
    let before = std::fs::read(&resources).unwrap();
    assert_eq!(
        store.reclaim_expired_run_leases(SCOPE, now_ms() + 60_000).unwrap(),
        1
    );
    assert_eq!(std::fs::read(&resources).unwrap(), before);
    let renewed = store
        .acquire_run_lease(
            SCOPE,
            opened["matterId"].as_str().unwrap(),
            run,
            now_ms() + 60_000,
        )
        .unwrap();
    assert!(renewed.fencing_token > token);
}

fn assert_latest_seq(service: &MatterService, matter: &str, expected: i64) {
    let detail = service.get(SCOPE, matter, &DetailPage::default()).unwrap();
    assert_eq!(detail["matter"]["latestSeq"], expected);
    let list = service.list(SCOPE, &ListPage::default()).unwrap();
    let listed = ["needsYou", "active", "delivered", "cancelled"]
        .into_iter()
        .filter_map(|key| list[key].as_array().cloned())
        .flatten()
        .find(|row| row["matterId"] == matter)
        .unwrap();
    assert_eq!(listed["latestSeq"], expected);
    let events = service.collaboration_events(SCOPE, matter, 0, 50).unwrap();
    assert_eq!(events["latestSeq"], expected);
    let max = events["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|event| event["seq"].as_i64())
        .max()
        .unwrap();
    assert_eq!(max, expected);
}

#[test]
fn latest_seq_matches_the_event_stream_after_every_step() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::fixture(home.path(), SCOPE);
    let opened = dispatch(&service, "op-seq", "Specification.\n");
    let matter = opened["matterId"].as_str().unwrap();
    assert_latest_seq(&service, matter, 1);
    let mailbox = || {
        let db = rusqlite::Connection::open_with_flags(
            home.path().join(peer_store::matter::MATTER_DATABASE),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        db.query_row("SELECT count(*) FROM worker_mailbox", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap()
    };
    let before = mailbox();
    service
            .matter_post(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-seq-progress","kind":"progress","body":"Working."}),
                "worker",
            )
            .unwrap();
    assert_eq!(mailbox(), before);
    assert_latest_seq(&service, matter, 2);
    service
            .matter_post(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-seq-question","kind":"question","body":"Which file?"}),
                "worker",
            )
            .unwrap();
    // No Worker was admitted for this collaboration log. A question
    // remains visible without manufacturing a runnable mailbox entry.
    assert_eq!(mailbox(), before);
    let log = service.collaboration_events(SCOPE, matter, 2, 50).unwrap();
    assert_eq!(log["events"][0]["kind"], "question");
    assert_latest_seq(&service, matter, 3);
    service
            .matter_submit(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-seq-submit","shortSummary":"Ready.","reportBody":"Ready.\n"}),
                false,
            )
            .unwrap();
    assert_latest_seq(&service, matter, 4);
    let current = service
        .matter_read(SCOPE, &json!({"matterId": matter}))
        .unwrap();
    service
            .matter_resolve(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-seq-done","expectedRevision":current["revision"],"outcome":"done","summary":"Accepted."}),
            )
            .unwrap();
    assert_latest_seq(&service, matter, 5);
    let incremental = service.collaboration_events(SCOPE, matter, 3, 50).unwrap();
    let seqs: Vec<_> = incremental["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["seq"].as_i64().unwrap())
        .collect();
    assert_eq!(seqs, vec![4, 5]);
    assert!(
        service.collaboration_events(SCOPE, matter, 5, 50).unwrap()["events"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn report_and_spec_previews_are_opt_in_and_cut_on_utf8_boundaries() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::fixture(home.path(), SCOPE);
    let opened = dispatch(&service, "op-preview", "Specification.\n");
    let matter = opened["matterId"].as_str().unwrap();
    let prefix = "a".repeat(MATTER_PREVIEW_BYTES as usize - 1);
    let report = format!("{prefix}测\n");
    service
            .matter_submit(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-submit-preview","shortSummary":"Ready.","reportBody":report}),
                false,
            )
            .unwrap();
    let without = service
        .matter_read(SCOPE, &json!({"matterId":matter}))
        .unwrap();
    assert!(without.get("reportContent").is_none() && without.get("specContent").is_none());
    let with = service
        .matter_read(
            SCOPE,
            &json!({"matterId":matter,"includeReport":true,"includeSpec":true}),
        )
        .unwrap();
    assert_eq!(with["reportContent"], prefix);
    assert_eq!(with["reportBytes"], report.len());
    assert_eq!(with["reportTruncated"], true);
    assert!(
        with["specContent"]
            .as_str()
            .unwrap()
            .ends_with("Specification.\n")
    );
    assert_eq!(with["specTruncated"], false);
    let mut completed = json!({
        "workspaceId": SCOPE,
        "sessionId": opened["runId"],
        "delegationOrigin": {"matterId": matter},
    });
    super::super::record_worker_delivery(home.path(), &mut completed, "Worker finished.");
    assert_eq!(completed["delegationOrigin"]["reportBytes"], report.len());
    let after_completion = service
        .matter_read(SCOPE, &json!({"matterId":matter,"includeReport":true}))
        .unwrap();
    assert_eq!(after_completion["reportContent"], prefix);
}

#[test]
fn report_and_spec_pages_reassemble_at_utf8_boundaries_and_end_at_eof() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::fixture(home.path(), SCOPE);
    let heading = format!(
        "deliveryContract: \"research_report\"\n{}\n\n# Ship the bus\n\nHand the full specification to the worker.\n\n",
        super::super::contract::REPORT_FORMAT
    );
    let boundary = MATTER_PREVIEW_BYTES as usize - 2;
    let tail = format!("🦀中文{}🦀", "后续".repeat(1300));
    let spec_body = format!("{}{}", "s".repeat(boundary - heading.len()), tail);
    let spec = format!("{heading}{spec_body}");
    let report = format!("{}{tail}", "r".repeat(boundary));
    let opened = dispatch(&service, "op-paged-read", &spec_body);
    let matter = opened["matterId"].as_str().unwrap();
    service
            .matter_submit(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-paged-submit","shortSummary":"Ready.","reportBody":report}),
                false,
            )
            .unwrap();
    let page = |offset| {
        service
            .matter_read(
                SCOPE,
                &json!({"matterId":matter,"includeReport":true,"includeSpec":true,
                        "reportOffset":offset,"specOffset":offset}),
            )
            .unwrap()
    };
    let first = page(0);
    let next = first["reportNextOffset"].as_u64().unwrap();
    assert_eq!(next, boundary as u64);
    assert_eq!(first["specNextOffset"], next);
    let second = page(next);
    let mid_emoji = page(next + 1);
    let mid_chinese = page(next + 5);
    for (kind, original) in [("report", report), ("spec", spec)] {
        let content = format!("{kind}Content");
        let next_offset = format!("{kind}NextOffset");
        let offset = format!("{kind}Offset");
        let truncated = format!("{kind}Truncated");
        assert_eq!(first[&offset], 0);
        assert_eq!(first[&truncated], true);
        assert_eq!(second[&offset], next);
        assert_eq!(second[&truncated], false);
        assert!(second[&next_offset].is_null());
        assert_eq!(
            [
                first[&content].as_str().unwrap(),
                second[&content].as_str().unwrap()
            ]
            .concat()
            .as_bytes(),
            original.as_bytes()
        );
        assert_eq!(mid_emoji[&offset], next + 4);
        assert_eq!(mid_emoji[&content], &original[(next + 4) as usize..]);
        assert_eq!(mid_chinese[&offset], next + 7);
        assert_eq!(mid_chinese[&content], &original[(next + 7) as usize..]);
        let bytes = original.len() as u64;
        for at in [
            bytes - 3,
            bytes - 2,
            bytes - 1,
            bytes,
            bytes + 7,
            999999,
            u64::MAX,
        ] {
            let empty = page(at);
            assert_eq!(empty[&content], "");
            assert_eq!(empty[&offset], bytes);
            assert_eq!(empty[&truncated], false);
            assert!(empty[&next_offset].is_null());
        }
    }
}

#[test]
fn report_versions_stay_immutable_and_the_latest_pointer_follows_the_newest_run() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::fixture(home.path(), SCOPE);
    let opened = dispatch(&service, "op-version", "Specification.\n");
    let matter = opened["matterId"].as_str().unwrap();
    let run = opened["runId"].as_str().unwrap();
    service
            .matter_submit(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-v1","runId":run,"shortSummary":"First.","reportBody":"version one\n"}),
                false,
            )
            .unwrap();
    let first = service
        .read_collaboration_artifact(SCOPE, matter, &format!("runs/{run}/report.v1.md"), 0, 4096)
        .unwrap();
    assert_eq!(first["text"], "version one\n");
    let revision = service
        .matter_read(SCOPE, &json!({"matterId": matter}))
        .unwrap();
    service
            .request_revision(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-v-revise","expectedRevision":revision["revision"],"body":"Need a second pass.","mustFix":["name the check"]}),
            )
            .unwrap();
    let second = service
            .matter_submit(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-v2","runId":run,"shortSummary":"Second.","reportBody":"version two\n"}),
                false,
            )
            .unwrap();
    assert!(
        second["reportArtifact"]["relativePath"]
            .as_str()
            .unwrap()
            .ends_with("report.v2.md")
    );
    let preserved = service
        .read_collaboration_artifact(SCOPE, matter, &format!("runs/{run}/report.v1.md"), 0, 4096)
        .unwrap();
    assert_eq!(preserved["text"], "version one\n");
    let detail = service.get(SCOPE, matter, &DetailPage::default()).unwrap();
    assert_eq!(
        detail["matter"]["latestReportArtifact"]["sha256"],
        second["reportArtifact"]["sha256"]
    );
    assert_eq!(
        detail["matter"]["latestReportArtifact"]["relativePath"],
        second["reportArtifact"]["relativePath"]
    );
    let handed = service
        .matter_handoff_run(
            SCOPE,
            &json!({"matterId":matter,"operationId":"op-v-handoff","brief":"Next engine.\n"}),
        )
        .unwrap();
    let next = handed["runId"].as_str().unwrap();
    let third = service
            .matter_submit(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-v3","runId":next,"shortSummary":"Handoff.","reportBody":"run two report\n"}),
                false,
            )
            .unwrap();
    for reader in [
        service.get(SCOPE, matter, &DetailPage::default()).unwrap()["matter"].clone(),
        service.list(SCOPE, &ListPage::default()).unwrap()["active"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["matterId"] == matter)
            .unwrap()
            .clone(),
        service
            .matter_read(SCOPE, &json!({"matterId": matter}))
            .unwrap(),
    ] {
        assert_eq!(
            reader["latestReportArtifact"]["relativePath"],
            third["reportArtifact"]["relativePath"]
        );
        assert_eq!(
            reader["latestReportArtifact"]["sha256"],
            third["reportArtifact"]["sha256"]
        );
        assert_eq!(
            reader["latestDiffArtifact"]["sha256"],
            third["diffArtifact"]["sha256"]
        );
        assert!(
            reader["latestDiffArtifact"]["relativePath"]
                .as_str()
                .unwrap()
                .contains(next)
        );
    }
}

#[test]
fn guarded_submission_retries_partial_write_and_rejects_stale_authority() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::fixture(home.path(), SCOPE);
    let opened = dispatch(&service, "guarded-submit", "Fixture specification.");
    let matter = opened["matterId"].as_str().unwrap();
    let run = opened["runId"].as_str().unwrap();
    let token = opened["leaseToken"].as_i64().unwrap();
    service
        .store
        .write(SCOPE, |tx| {
            tx.link_run(
                matter,
                run,
                0,
                &run_document("write", "running", "running", run, run),
            )
        })
        .unwrap();
    let files = MatterFiles::new(home.path());
    let args = json!({"matterId":matter,"runId":run,"operationId":"explicit-work",
            "shortSummary":"Fixture done","reportBody":"Complete fixture report.\n"});
    let plan = json!({"conversationId":run,"delegationOrigin":{"workspaceId":SCOPE,"matterId":matter,"sessionId":run}});
    let question = service
        .matter_post_with_authority(
            SCOPE,
            &json!({
                "matterId":matter,"operationId":"bound-question","kind":"question",
                "authorRole":"worker","body":"Which case should we cover?"
            }),
            "worker",
            Some((run, 0, token)),
        )
        .unwrap();
    assert_eq!(
        auto_submit_external_bound(
            home.path(),
            &plan,
            "Waiting for your reply.",
            Some((SCOPE, token))
        )
        .unwrap(),
        ExternalDelivery::WaitingForReply(question["eventId"].as_str().unwrap().to_owned())
    );
    assert_eq!(
        service
            .store
            .max_artifact_version(SCOPE, matter, "report", run)
            .unwrap(),
        0
    );
    assert!(
        service
            .submit_worker_delivery("other-scope", &args, 0, Some(token), false)
            .is_err()
    );
    assert!(
        service
            .submit_worker_delivery(SCOPE, &args, 1, Some(token), false)
            .is_err()
    );
    let diff = files
        .managed_path(matter, &format!("runs/{run}/diff.json"))
        .unwrap();
    std::fs::create_dir(&diff).unwrap();
    assert!(
        service
            .submit_worker_delivery(SCOPE, &args, 0, Some(token), false)
            .is_err()
    );
    assert_eq!(
        service
            .store
            .max_artifact_version(SCOPE, matter, "report", run)
            .unwrap(),
        0
    );
    std::fs::remove_dir(diff).unwrap();
    let first = service
        .submit_worker_delivery(SCOPE, &args, 0, Some(token), false)
        .unwrap();
    assert_eq!(first["reportVersion"], 1);
    assert_eq!(
        first["reportSha256"],
        crate::sha256_hex(b"Complete fixture report.\n")
    );
    assert_eq!(
        service
            .submit_worker_delivery(SCOPE, &args, 0, Some(token), false)
            .unwrap()["deduped"],
        true
    );
    assert_eq!(
        auto_submit_external_bound(home.path(), &plan, "Do not duplicate", Some((SCOPE, token)))
            .unwrap(),
        ExternalDelivery::Submitted
    );
    assert_eq!(
        service
            .store
            .max_artifact_version(SCOPE, matter, "report", run)
            .unwrap(),
        1
    );
    service
        .store
        .release_run_lease(SCOPE, run, token, now_ms())
        .unwrap();
    assert!(
        service
            .submit_worker_delivery(SCOPE, &args, 0, Some(token), false)
            .is_err()
    );
}

#[test]
fn bound_worker_spec_pages_reassemble_the_exact_registered_revision() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::fixture(home.path(), SCOPE);
    let opened = dispatch(&service, "bound-pages", &"设计🙂 fixture\n".repeat(4300));
    let matter = opened["matterId"].as_str().unwrap();
    let spec = crate::matter::spec_files::WorkerSpecification::load(home.path(), SCOPE, matter, 1)
        .unwrap();
    let digest = spec.artifact.sha256.clone();
    assert!(spec.mcp_prompt(true).contains("include_spec"));
    assert!(!spec.mcp_prompt(true).contains("read_file"));
    assert!(matches!(
        spec.inline_prompt(home.path()),
        Err("matter_worker_spec_mcp_required")
    ));
    let mut offset = 0;
    let mut text = String::new();
    let mut pages = 0;
    loop {
        let page = service
            .matter_read_bound(
                SCOPE,
                &json!({"matterId":matter,"includeSpec":true,"specOffset":offset}),
                Some(&(1, digest.clone())),
            )
            .unwrap();
        assert_eq!(page["specOffset"], offset);
        text.push_str(page["specContent"].as_str().unwrap());
        pages += 1;
        let Some(next) = page["specNextOffset"].as_u64() else {
            break;
        };
        assert!(next > offset);
        offset = next;
    }
    assert!(pages > 1);
    assert_eq!(crate::sha256_hex(text.as_bytes()), digest);
    assert!(
        service
            .matter_read_bound(
                SCOPE,
                &json!({"matterId":matter,"includeSpec":true}),
                Some(&(2, digest))
            )
            .is_err()
    );
}

#[test]
fn external_stub_is_quarantined_and_submission_waits_for_protocol_success() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let host = crate::NativeProjectHost::new(home.path(), "owner", Some(1)).unwrap();
    let (entry, profile) = host.bind_workspace(repo.path(), None).unwrap();
    let scope = &entry.workspace_id;
    host.ensure_lease(scope).unwrap();
    let service = MatterService::new(home.path());
    let opened=service.dispatch_supervised(host.supervisor(),&LiveDispatch{
            scope,workspace:repo.path(),conversation_id:&host.logical_main(&profile).unwrap(),anchors:&["input".to_owned()],holds_lease:true
        },&json!({"operationId":"stub-check","title":"Verify external report","goal":"Check the protocol","doneMeans":"Checked",
            "deliveryContract":"research_report","specBody":"Spec.","isolation":"none"})).unwrap();
    let id = opened["matterId"].as_str().unwrap();
    let run = opened["runId"].as_str().unwrap();
    host.supervisor().promote_queued(scope, true).unwrap();
    let plan = host.supervisor().find_plan_by_session(scope, run).unwrap();
    let launch = service
        .store
        .require(
            scope,
            peer_store::matter::MatterQuery::preflight_worker(
                profile.registration_id.as_deref().unwrap(),
                id,
                plan["planId"].as_str().unwrap(),
                run,
                0,
                1,
            ),
        )
        .unwrap();
    let token = admit_external_run(
        home.path(),
        scope,
        id,
        run,
        repo.path(),
        None,
        Some(&launch),
    )
    .unwrap()
    .unwrap();
    let mut stub = String::from("⚠ NOT_FOUND (code 404)");
    stub.push_str(&" ".repeat(59 - stub.len()));
    let publish =
        |body: &str| auto_submit_external_bound(home.path(), &plan, body, Some((scope, token)));
    assert!(matches!(
        publish(&stub),
        Err(MatterError::Rejected("error_stub_rejected"))
    ));
    let other = crate::NativeProjectHost::new(home.path(), "other", Some(1)).unwrap();
    assert!(
        service
            .read_isolated_output(&other, scope, id, run, 0)
            .is_err()
    );
    host.ensure_lease(scope).unwrap();
    assert_eq!(
        service
            .read_isolated_output(&host, scope, id, run, 0)
            .unwrap()["body"],
        stub
    );
    assert!(
        service
            .read_isolated_output(&host, scope, "other", run, 0)
            .is_err()
    );
    assert!(
        service
            .read_isolated_output(&host, scope, id, run, 1)
            .is_err()
    );
    let args = json!({"matterId":id,"runId":run,"operationId":"explicit-report","shortSummary":"Checked","reportBody":"Fixed HTTP 404. Evidence: route test passed."});
    assert_eq!(
        service
            .stage_worker_delivery(scope, &args, 0, token)
            .unwrap()["pending"],
        true
    );
    assert_eq!(
        service
            .stage_worker_delivery(scope, &args, 0, token)
            .unwrap()["deduped"],
        true
    );
    assert_eq!(
        service
            .store
            .max_artifact_version(scope, id, "report", run)
            .unwrap(),
        0
    );
    assert_eq!(
        publish("Late terminal").unwrap(),
        ExternalDelivery::Submitted
    );
    assert_eq!(
        publish("Late duplicate").unwrap(),
        ExternalDelivery::Submitted
    );
    assert_eq!(
        service
            .store
            .max_artifact_version(scope, id, "report", run)
            .unwrap(),
        1
    );
    let file = MatterFiles::new(home.path())
        .read_artifact_slice(id, &format!("runs/{run}/report.md"), 0, 1024)
        .unwrap();
    assert_eq!(file.bytes, args["reportBody"].as_str().unwrap().as_bytes());
}

#[test]
fn auto_submit_uses_supervisor_nested_scope_and_does_not_duplicate() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::fixture(home.path(), SCOPE);
    let opened = dispatch(&service, "op-canonical", "Specification.\n");
    let matter = opened["matterId"].as_str().unwrap();
    let run = opened["runId"].as_str().unwrap();
    let plan = json!({
        "sessionId": run,
        "delegationOrigin": {"matterId": matter, "workspaceId": SCOPE}
    });
    auto_submit_external(home.path(), &plan, "Engine finished.\n").unwrap();
    auto_submit_external(home.path(), &plan, "Engine finished again.\n").unwrap();
    let submissions = |service: &MatterService| {
        service.collaboration_events(SCOPE, matter, 0, 50).unwrap()["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| event["kind"] == "submission")
            .count()
    };
    assert_eq!(submissions(&service), 1);
    let explicit = dispatch(&service, "op-canonical-explicit", "Specification.\n");
    let explicit_matter = explicit["matterId"].as_str().unwrap();
    let explicit_run = explicit["runId"].as_str().unwrap();
    service
            .matter_submit(
                SCOPE,
                &json!({"matterId":explicit_matter,"operationId":"op-already","runId":explicit_run,"shortSummary":"Submitted.","reportBody":"Submitted.\n"}),
                false,
            )
            .unwrap();
    auto_submit_external(
            home.path(),
            &json!({"workspaceId":SCOPE,"sessionId":explicit_run,"delegationOrigin":{"matterId":explicit_matter}}),
            "Should not duplicate.\n",
        )
        .unwrap();
    let report = MatterFiles::new(home.path())
        .managed_path(explicit_matter, &format!("runs/{explicit_run}/report.md"))
        .unwrap();
    let report = std::fs::read_to_string(report).unwrap();
    assert!(report.contains("Submitted."));
    assert!(!report.contains("Should not duplicate"));
    let count = service
        .collaboration_events(SCOPE, explicit_matter, 0, 50)
        .unwrap()["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["kind"] == "submission")
        .count();
    assert_eq!(count, 1);
}

#[test]
fn r46_code_patch_submit_rejects_dirty_worktree_and_succeeds_after_commit_or_allow_uncommitted() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let git_in = |dir: &Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "{:?}", out);
    };
    git_in(repo.path(), &["init", "-q"]);
    git_in(repo.path(), &["config", "user.name", "Peer Test"]);
    git_in(repo.path(), &["config", "user.email", "peer@example.test"]);
    std::fs::write(repo.path().join("lib.rs"), "pub fn v() -> u32 { 1 }\n").unwrap();
    git_in(repo.path(), &["add", "lib.rs"]);
    git_in(repo.path(), &["commit", "-q", "-m", "base"]);

    let host = crate::NativeProjectHost::new(home.path(), "test-r46", None).unwrap();
    let (workspace, profile) = host.bind_workspace(repo.path(), None).unwrap();
    let scope = &workspace.workspace_id;
    host.ensure_lease(scope).unwrap();
    let parent = host.logical_main(&profile).unwrap();
    let supervisor = host.supervisor();
    let service = MatterService::new(home.path());
    let mut request = args("op-r46-code-patch", "Update lib.rs and commit.\n");
    request["deliveryContract"] = json!("code_patch");
    request["workspaceMode"] = json!("worktree");
    request["isolation"] = json!("worktree");
    let opened = service
        .dispatch_supervised(
            supervisor,
            &LiveDispatch {
                scope,
                workspace: repo.path(),
                conversation_id: &parent,
                anchors: &[],
                holds_lease: true,
            },
            &request,
        )
        .unwrap();
    let matter = opened["matterId"].as_str().unwrap();
    let run = opened["runId"].as_str().unwrap();
    let plan = supervisor.find_plan_by_session(scope, run).unwrap();
    let wt_path = Path::new(plan["deliveryBinding"]["worktreePath"].as_str().unwrap()).to_owned();

    // Uncommitted edit in isolated worktree -> explicit submit MUST reject with UNCOMMITTED_WORKTREE_CHANGES.
    std::fs::write(wt_path.join("lib.rs"), "pub fn v() -> u32 { 2 }\n").unwrap();
    let err = service
        .matter_submit(
            scope,
            &json!({
                "matterId": matter,
                "runId": run,
                "operationId": "op-r46-submit-dirty",
                "shortSummary": "Dirty submit",
                "reportBody": "Tried to submit without committing.\n",
            }),
            false,
        )
        .unwrap_err();
    assert!(
        matches!(err, MatterError::Rejected("UNCOMMITTED_WORKTREE_CHANGES")),
        "expected UNCOMMITTED_WORKTREE_CHANGES, got {err:?}"
    );

    // Explicit `allowUncommitted: true` -> allowed.
    let allowed = service
        .matter_submit(
            scope,
            &json!({
                "matterId": matter,
                "runId": run,
                "operationId": "op-r46-submit-allow-dirty",
                "shortSummary": "Explicitly allowed dirty submit",
                "reportBody": "Intentionally leaving worktree dirty.\n",
                "allowUncommitted": true,
            }),
            false,
        )
        .unwrap();
    assert_eq!(allowed["ok"], true);

    // After committing in isolated worktree -> normal submit succeeds without `allowUncommitted`.
    git_in(&wt_path, &["add", "lib.rs"]);
    git_in(&wt_path, &["commit", "-q", "-m", "update lib"]);
    let clean = service
        .matter_submit(
            scope,
            &json!({
                "matterId": matter,
                "runId": run,
                "operationId": "op-r46-submit-clean",
                "shortSummary": "Clean committed submit",
                "reportBody": "Committed lib.rs cleanly.\n",
            }),
            false,
        )
        .unwrap();
    assert_eq!(clean["ok"], true);
}
