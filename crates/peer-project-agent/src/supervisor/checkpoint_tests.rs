use super::*;
use crate::matter::MatterService;
use peer_store::matter::v10::{
    DispatchPreparation, Evidence, Fence, HostTermination, MatterKernelV10, Operation, Run,
    TerminationKind, WorkerCheckpoint,
};

#[test]
#[ignore = "manual scale comparison against the pre-index inventory path"]
fn worker_read_scale() {
    for (workspaces, total) in [(7, 100), (50, 1000)] {
        let home = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "scale", Some(1)).unwrap();
        let mut roots = vec![];
        let mut ids = vec![];
        for w in 0..workspaces {
            let workspace = tempfile::tempdir().unwrap();

            let (entry, profile) = host
                .bind_workspace(workspace.path(), Some("Timestamp Bot"))
                .unwrap();
            let scope = &entry.workspace_id;
            host.ensure_lease(scope).unwrap();
            let parent = profile.agent_conversation_id.as_deref().unwrap();

            let service = MatterService::new(home.path());
            let create_matter = |op: &str, title: &str| -> String {
                let opened = service
                    .create_user(
                        scope,
                        op,
                        serde_json::from_value(json!({
                            "title": title,
                            "goal": "Verify real v10 timestamps",
                            "doneMeans": "Done",
                        }))
                        .unwrap(),
                    )
                    .unwrap();
                opened.receipt["matterId"].as_str().unwrap().to_owned()
            };

            let store = worker_store(home.path());
            let spawned_at = "2026-12-17T10:40:00.000Z";
            let reserve = |matter: &str, plan_id: &str, session_id: &str, op: &str| -> String {
                let token = store
                    .write(scope, |tx| {
                        tx.begin_worker_preparation(DispatchPreparation {
                            operation: op,
                            matter,
                            session: session_id,
                            epoch: 0,
                            attempt: 1,
                            brief_revision: 1,
                        })
                    })
                    .unwrap();
                let run = json!({
                    "runId": session_id,
                    "sessionId": session_id,
                    "attemptNo": 1,
                    "briefRevision": 1,
                    "planId": plan_id,
                    "executionMode": "read_only_research",
                    "state": "queued",
                    "isolation": "none",
                    "executionContract": {
                        "execution_mode": "read_only_research",
                        "kind": "research",
                        "isolation": "none",
                        "deliveryContract": "research_report"
                    },
                    "deliveryBinding": {
                        "executionIsolation": "none",
                        "executionRoot": workspace.path().display().to_string()
                    }
                });
                let c = WorkerCheckpoint {
                    plan_id: plan_id.to_owned(),
                    version: 0,
                    resume: json!({
                        "createdAt": spawned_at,
                        "parentConversationId": parent,
                        "originWorkspacePath": workspace.path().display().to_string(),
                        "instruction": "x".repeat(32768)
                    }),
                    // Seed stale runner timestamps to prove queued runs never fabricate startedAt/endedAt.
                    progress: json!({
                        "phase": "queued",
                        "updatedAt": spawned_at,
                        "runner": {
                            "status": "queued",
                            "startedAt": "2026-12-17T00:00:00.000Z",
                            "endedAt": "2026-12-17T00:00:05.000Z"
                        },
                        "taskStatus": "pending",
                        "evidenceRefs": []
                    }),
                };
                store
                    .write(scope, |tx| tx.reserve_prepared_worker(token, &run, &c))
                    .unwrap()
            };

            for i in (w..total).step_by(workspaces) {
                let matter = create_matter(&format!("create-{i}"), "Scale");
                reserve(
                    &matter,
                    &format!("plan-matter-scale-{i}"),
                    &format!("session-{i}"),
                    &format!("op-{i}"),
                );
            }
            roots.push(workspace);
            ids.push(scope.clone());
        }
        let scope = &ids[0];
        let store = worker_store(home.path());
        for mode in ["baseline", "candidate"] {
            if std::env::var("PEER_SCALE_PATH").is_ok_and(|v| v != mode) {
                continue;
            }

            println!("BEGIN {workspaces} {total} {mode}");
            let sample = std::env::var_os("PEER_SCALE_HOLD").is_some();
            if sample {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            let start = std::time::Instant::now();
            let old = || host.supervisor().workspace_matter_plans(scope);
            let targets: std::collections::HashMap<String, String> = if mode == "baseline" {
                old()
                    .into_iter()
                    .map(|p| {
                        (
                            p["delegationOrigin"]["sessionId"].as_str().unwrap().into(),
                            p["delegationOrigin"]["matterId"].as_str().unwrap().into(),
                        )
                    })
                    .collect()
            } else {
                store.worker_targets(scope).unwrap()
            };
            let wake = start.elapsed();
            assert_eq!(targets.len(), total.div_ceil(workspaces));
            let begin = std::time::Instant::now();
            let index = (mode == "candidate").then(|| store.worker_operations(scope).unwrap());
            for i in 0..8 {
                let op = format!("unknown-{i}");
                let found = if let Some(index) = &index {
                    index.contains_key(&op)
                } else {
                    old()
                        .iter()
                        .any(|p| p["delegationOrigin"]["matterDispatchOperation"] == op)
                };
                assert!(!found);
            }
            let dispatch = begin.elapsed();
            let begin = std::time::Instant::now();
            let key = if mode == "baseline" {
                host.supervisor()
                    .find_plan_by_session(scope, "session-0")
                    .unwrap()["planId"]
                    .clone()
            } else {
                let id = store
                    .worker_session_plans(scope, "session-0")
                    .unwrap()
                    .pop()
                    .unwrap();
                host.supervisor().read_plan(&id).unwrap()["planId"].clone()
            };
            assert_eq!(key, "plan-matter-scale-0");
            println!(
                "END {workspaces} {total} {mode} wake_us={} dispatch8_us={} session_us={} rows={}",
                wake.as_micros(),
                dispatch.as_micros(),
                begin.elapsed().as_micros(),
                targets.len()
            );
            if sample {
                std::thread::sleep(std::time::Duration::from_secs(61));
            }
        }
    }
}

fn sample_row(state: &str, run: Value, runner: Value) -> Value {
    json!({
        "workspaceId": "ws-1",
        "matterId": "m-1",
        "sessionId": "sess-1",
        "epoch": 0,
        "attempt": 1,
        "operation": "op-1",
        "revision": 1,
        "title": "Sample v10 worker",
        "state": state,
        "runId": "sess-1",
        "planId": "plan-matter-sess-1",
        "version": 1,
        "resume": {
            "parentConversationId": "parent-1",
            "anchorMessageIds": ["msg-1"],
            "createdAt": "2026-12-17T10:40:00.000Z",
            "instruction": "Do work",
            "originWorkspacePath": "/tmp/ws"
        },
        "progress": {
            "phase": "queued",
            "updatedAt": "2026-12-17T10:40:01.000Z",
            "runner": runner,
            "taskStatus": "pending",
            "evidenceRefs": []
        },
        "run": run,
        "binding": {"executionIsolation": "none", "executionRoot": "/tmp/ws"},
        "contract": {"execution_mode": "read_only_research", "isolation": "none", "deliveryContract": "research_report"}
    })
}

#[test]
fn project_normalizes_run_execution_timestamps_across_states_and_formats() {
    let queued = project(sample_row(
        "committed",
        json!({"state": "queued", "executionMode": "read_only_research", "startedAt": 0, "endedAt": -1}),
        json!({"status": "queued", "startedAt": "2026-12-17T00:00:00.000Z", "endedAt": "2026-12-17T00:00:01.000Z"}),
    ));
    assert!(queued["sessionExecution"].is_null());
    assert!(queued["runner"]["startedAt"].is_null());
    assert!(queued["runner"]["endedAt"].is_null());

    let running_ms = project(sample_row(
        "committed",
        json!({"state": "running", "executionMode": "read_only_research", "startedAt": 1_797_504_055_384_i64, "endedAt": null}),
        json!({"status": "running", "endedAt": "2026-12-17T10:41:00.000Z"}),
    ));
    assert_eq!(
        running_ms["sessionExecution"],
        json!({"startedAt": "2026-12-17T10:40:55.384Z"})
    );
    assert_eq!(
        running_ms["runner"]["startedAt"],
        "2026-12-17T10:40:55.384Z"
    );
    assert!(running_ms["runner"]["endedAt"].is_null());

    let settled_ms = project(sample_row(
        "committed",
        json!({"state": "settled", "executionMode": "read_only_research", "executionOutcome": "completed", "startedAt": 1_797_504_055_384_i64, "endedAt": 1_797_504_056_643_i64}),
        json!({"status": "running"}),
    ));
    assert_eq!(
        settled_ms["sessionExecution"],
        json!({"startedAt": "2026-12-17T10:40:55.384Z", "endedAt": "2026-12-17T10:40:56.643Z"})
    );
    assert_eq!(
        settled_ms["runner"]["startedAt"],
        "2026-12-17T10:40:55.384Z"
    );
    assert_eq!(settled_ms["runner"]["endedAt"], "2026-12-17T10:40:56.643Z");

    // Legacy/cancelled-before-start settled run with only endedAt stays honest (no fake startedAt).
    let settled_no_start = project(sample_row(
        "committed",
        json!({"state": "settled", "executionMode": "read_only_research", "hostStatus": "cancelled", "startedAt": null, "endedAt": "2026-12-17T10:40:56.643Z"}),
        json!({"status": "queued"}),
    ));
    assert_eq!(
        settled_no_start["sessionExecution"],
        json!({"endedAt": "2026-12-17T10:40:56.643Z"})
    );
    assert!(settled_no_start["runner"]["startedAt"].is_null());
    assert_eq!(
        settled_no_start["runner"]["endedAt"],
        "2026-12-17T10:40:56.643Z"
    );
}

#[test]
fn v10_sqlite_lifecycle_projects_real_started_and_ended_timestamps_in_list_sessions() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
    let (entry, profile) = host
        .bind_workspace(workspace.path(), Some("Timestamp Bot"))
        .unwrap();
    let scope = &entry.workspace_id;
    host.ensure_lease(scope).unwrap();
    let parent = profile.agent_conversation_id.as_deref().unwrap();

    let service = MatterService::new(home.path());
    let create_matter = |op: &str, title: &str| -> String {
        let opened = service
            .create_user(
                scope,
                op,
                serde_json::from_value(json!({
                    "title": title,
                    "goal": "Verify real v10 timestamps",
                    "doneMeans": "Done",
                }))
                .unwrap(),
            )
            .unwrap();
        opened.receipt["matterId"].as_str().unwrap().to_owned()
    };

    let store = worker_store(home.path());
    let spawned_at = "2026-12-17T10:40:00.000Z";
    let reserve = |matter: &str, plan_id: &str, session_id: &str, op: &str| -> String {
        let token = store
            .write(scope, |tx| {
                tx.begin_worker_preparation(DispatchPreparation {
                    operation: op,
                    matter,
                    session: session_id,
                    epoch: 0,
                    attempt: 1,
                    brief_revision: 1,
                })
            })
            .unwrap();
        let run = json!({
            "runId": session_id,
            "sessionId": session_id,
            "attemptNo": 1,
            "briefRevision": 1,
            "planId": plan_id,
            "executionMode": "read_only_research",
            "state": "queued",
            "isolation": "none",
            "executionContract": {
                "execution_mode": "read_only_research",
                "kind": "research",
                "isolation": "none",
                "deliveryContract": "research_report"
            },
            "deliveryBinding": {
                "executionIsolation": "none",
                "executionRoot": workspace.path().display().to_string()
            }
        });
        let c = WorkerCheckpoint {
            plan_id: plan_id.to_owned(),
            version: 0,
            resume: json!({
                "createdAt": spawned_at,
                "parentConversationId": parent,
                "originWorkspacePath": workspace.path().display().to_string(),
                "instruction": "Check v10 execution timing"
            }),
            // Seed stale runner timestamps to prove queued runs never fabricate startedAt/endedAt.
            progress: json!({
                "phase": "queued",
                "updatedAt": spawned_at,
                "runner": {
                    "status": "queued",
                    "startedAt": "2026-12-17T00:00:00.000Z",
                    "endedAt": "2026-12-17T00:00:05.000Z"
                },
                "taskStatus": "pending",
                "evidenceRefs": []
            }),
        };
        store
            .write(scope, |tx| tx.reserve_prepared_worker(token, &run, &c))
            .unwrap()
    };

    let matter_run = create_matter("create-m1", "Settled timing matter");
    let run_id = reserve(
        &matter_run,
        "plan-matter-v10-timing-1",
        "sess-v10-timing-1",
        "prep-v10-timing-1",
    );

    let expected = store
        .worker_inventory(None)
        .unwrap()
        .into_iter()
        .filter(|r| r["workspaceId"] == *scope)
        .map(|r| {
            (
                r["sessionId"].as_str().unwrap().to_owned(),
                r["matterId"].as_str().unwrap().to_owned(),
            )
        })
        .collect::<std::collections::HashMap<_, _>>();
    assert_eq!(store.worker_targets(scope).unwrap(), expected);
    assert_eq!(
        store
            .worker_session_plans(scope, "sess-v10-timing-1")
            .unwrap(),
        ["plan-matter-v10-timing-1"]
    );
    assert_eq!(
        store.worker_operations(scope).unwrap()["prep-v10-timing-1"].0,
        matter_run
    );
    assert!(store.worker_targets("unregistered").unwrap().is_empty());

    let find_listed = |sid: &str| -> Value {
        crate::session_projection::list_sessions_projected(
            home.path(),
            Some(scope),
            None,
            None,
            None,
            Some(20),
        )
        .into_iter()
        .find(|row| row["sessionId"] == sid)
        .expect("listed session")
    };

    let validate_projection = || {
        let mut expected = store
            .worker_inventory(None)
            .unwrap()
            .into_iter()
            .filter(|row| row["workspaceId"] == *scope)
            .collect::<Vec<_>>();
        let mut scoped = store.workspace_workers(scope).unwrap();
        for rows in [&mut expected, &mut scoped] {
            rows.sort_by_key(|row| row["planId"].as_str().unwrap().to_owned());
        }
        assert_eq!(scoped, expected);
        for row in &scoped {
            assert_eq!(
                store
                    .worker_inventory(row["planId"].as_str())
                    .unwrap()
                    .as_slice(),
                std::slice::from_ref(row)
            );
        }
        assert!(store.workspace_workers("unregistered").unwrap().is_empty());
        let sessions = host.supervisor().list_sessions(scope);
        {
            let _expired = peer_store::ReadDeadline::enter(std::time::Instant::now());
            assert!(host.supervisor().checked_bot_sessions(Some(scope)).is_err());
            assert!(matches!(
                host.supervisor().workspace_presence_sessions(scope),
                Err(peer_store::matter::MatterStoreError::Busy)
            ));
        }
        let projection = host
            .supervisor()
            .workspace_presence_sessions(scope)
            .unwrap();
        assert_eq!(sessions.len(), projection.len());
        assert_eq!(
            host.supervisor().has_queued_worker(scope),
            sessions.iter().any(|s| s.status == "queued")
        );
        for full in sessions {
            let narrow = projection
                .iter()
                .find(|s| s.session_id == full.session_id)
                .unwrap();
            assert_eq!(
                (
                    &narrow.status,
                    &narrow.phase,
                    &narrow.result_accepted_at,
                    narrow.follow_up_epoch
                ),
                (
                    &full.status,
                    &full.phase,
                    &full.result_accepted_at,
                    full.follow_up_epoch
                )
            );
        }
    };
    validate_projection();
    // 1. Queued: spawnedAt is present; startedAt and endedAt must be absent/null.
    let queued = find_listed("sess-v10-timing-1");
    assert_eq!(queued["spawnedAt"], spawned_at);
    assert!(queued.get("startedAt").is_none(), "{queued}");
    assert!(queued.get("endedAt").is_none(), "{queued}");
    let queued_bot = host
        .supervisor()
        .list_bot_sessions(scope)
        .into_iter()
        .find(|s| s.session_id == "sess-v10-timing-1")
        .unwrap();
    assert_eq!(queued_bot.started_at, None);
    assert_eq!(queued_bot.ended_at, None);

    // 2. Running: matter_runs.started_at written by real lease acquisition, ended_at stays NULL.
    let start_ms: i64 = 1_797_504_055_384;
    let expected_start = "2026-12-17T10:40:55.384Z";
    let lease = store
        .acquire_worker_run_lease(scope, &matter_run, "sess-v10-timing-1", 0, start_ms)
        .unwrap();

    // Simulate subsequent checkpoint writes during execution; startedAt must stay intact & monotonic.
    let mut live_plan = host
        .supervisor()
        .read_plan("plan-matter-v10-timing-1")
        .unwrap();
    live_plan["delegationOrigin"]["phase"] = json!("running");
    live_plan["delegationOrigin"]["lastProgressAt"] = json!("2026-12-17T10:40:56.000Z");
    live_plan["updatedAt"] = json!("2026-12-17T10:40:56.000Z");
    live_plan["runner"]["status"] = json!("running");
    host.supervisor().save_plan_json(&live_plan).unwrap();

    let running = find_listed("sess-v10-timing-1");
    assert_eq!(running["startedAt"], expected_start);
    assert!(running.get("endedAt").is_none(), "{running}");
    let running_detail =
        crate::session_projection::get_session_projected(home.path(), "sess-v10-timing-1", None)
            .unwrap();
    assert_eq!(running_detail["startedAt"], expected_start);
    assert!(running_detail.get("endedAt").is_none());
    let running_bot = host
        .supervisor()
        .list_bot_sessions(scope)
        .into_iter()
        .find(|s| s.session_id == "sess-v10-timing-1")
        .unwrap();
    assert_eq!(running_bot.started_at.as_deref(), Some(expected_start));
    assert_eq!(running_bot.ended_at, None);

    let sidebar = |rows: &std::collections::HashMap<_, _>| {
        let (bots, _) = crate::directory::BotDirectory::new(home.path())
            .query_items_checked(rows, None, false)
            .unwrap();
        bots.into_iter()
            .find(|b| b.workspace_id == *scope)
            .unwrap()
            .active_workers
    };
    let mut snapshot = host.supervisor().checked_bot_sessions(Some(scope)).unwrap();
    assert_eq!(sidebar(&snapshot).len(), 1);
    // A mismatched generation of the same session cannot be shown as live.
    snapshot.get_mut(scope).unwrap()[0].follow_up_epoch = Some(1);
    assert!(sidebar(&snapshot).is_empty());
    let before_settle = host.supervisor().checked_bot_sessions(Some(scope)).unwrap();

    // 3. Settled: matter_runs.ended_at written by real kernel settlement.
    let end_ms: i64 = 1_797_504_056_643;
    let expected_end = "2026-12-17T10:40:56.643Z";
    let mut kernel = MatterKernelV10::open_live(home.path()).unwrap();
    let writer_gen = kernel
        .workspace_writer_state(scope)
        .unwrap()
        .unwrap()
        .generation;
    let settle_fence = Fence {
        workspace: scope,
        owner: host.host_id(),
        generation: writer_gen,
        now: end_ms,
    };
    kernel
        .settle_run(
            Operation {
                fence: settle_fence,
                key: "settle-v10-timing-1",
            },
            Run {
                matter: &matter_run,
                run: &run_id,
                epoch: 0,
                version: 2,
            },
            Evidence {
                report_digest: &"a".repeat(64),
                commit: None,
                evidence_refs: vec!["report://v10-timing".into()],
                outcome: "completed",
                lease_token: lease.fencing_token,
            },
        )
        .unwrap();

    // A concurrent terminal write also wins over an in-flight inventory read.
    assert!(sidebar(&before_settle).is_empty());
    assert!(sidebar(&host.supervisor().checked_bot_sessions(Some(scope)).unwrap()).is_empty());
    let settled = find_listed("sess-v10-timing-1");
    assert_eq!(settled["startedAt"], expected_start);
    assert_eq!(settled["endedAt"], expected_end);
    let parsed_start = crate::parse_iso_ms(settled["startedAt"].as_str().unwrap()).unwrap();
    let parsed_end = crate::parse_iso_ms(settled["endedAt"].as_str().unwrap()).unwrap();
    assert_eq!(parsed_end - parsed_start, end_ms - start_ms);
    let settled_bot = host
        .supervisor()
        .list_bot_sessions(scope)
        .into_iter()
        .find(|s| s.session_id == "sess-v10-timing-1")
        .unwrap();
    assert_eq!(settled_bot.started_at.as_deref(), Some(expected_start));
    assert_eq!(settled_bot.ended_at.as_deref(), Some(expected_end));

    // 4. Cancelled while still queued (started_at IS NULL, ended_at > 0): startedAt stays null.
    let matter_cancel = create_matter("create-m2", "Cancelled-before-start matter");
    let cancel_run_id = reserve(
        &matter_cancel,
        "plan-matter-v10-cancel-1",
        "sess-v10-cancel-1",
        "prep-v10-cancel-1",
    );
    let cancel_ms: i64 = 1_797_504_060_125;
    let expected_cancel_end = "2026-12-17T10:41:00.125Z";
    let cancel_fence = Fence {
        workspace: scope,
        owner: host.host_id(),
        generation: writer_gen,
        now: cancel_ms,
    };
    let digest = "b".repeat(64);
    let proof = HostTermination {
        session: "sess-v10-cancel-1",
        attempt: 1,
        kind: TerminationKind::QueueCancelled,
        failure_code: None,
        checkout_failure: None,
        receipt_digest: &digest,
    };
    let cancel_run = Run {
        matter: &matter_cancel,
        run: &cancel_run_id,
        epoch: 0,
        version: 1,
    };
    kernel
        .record_termination(
            Operation {
                fence: cancel_fence,
                key: "term-v10-cancel-1",
            },
            cancel_run,
            proof,
        )
        .unwrap();
    kernel
        .terminate_without_report(
            Operation {
                fence: cancel_fence,
                key: "apply-v10-cancel-1",
            },
            cancel_run,
            "term-v10-cancel-1",
            proof,
        )
        .unwrap();

    validate_projection();
    let cancelled = find_listed("sess-v10-cancel-1");
    assert!(cancelled.get("startedAt").is_none(), "{cancelled}");
    assert_eq!(cancelled["endedAt"], expected_cancel_end);
}
