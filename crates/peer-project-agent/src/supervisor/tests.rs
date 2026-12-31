use super::*;
use tempfile::tempdir;

#[test]
fn maintenance_projection_keeps_large_plan_watch_facts_without_loading_goal() {
    let directory = tempdir().unwrap();
    let supervisor = SessionSupervisor::new(directory.path(), None);
    let path = supervisor.plan_file("plan-large");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut plan = json!({
        "planId": "plan-large", "status": "completed", "updatedAt": "2026-12-06T00:01:00Z",
        "goal": "x".repeat(LARGE_PLAN_THRESHOLD as usize + 1),
        "delegationOrigin": { "workspaceId": "w", "sessionId": "s", "phase": "completed",
            "independentVerifier": "failed" },
        "tasks": [{ "taskId": "task", "status": "completed", "updatedAt": "2026-12-06T00:00:00Z" }],
        "runner": { "verifierRuns": [{ "status": "failed", "completedAt": "2026-12-06T00:01:00Z" }] },
        "verificationReport": { "passed": false, "evidenceRefs": ["evidence-ref"] },
    });
    fs::write(&path, plan.to_string()).unwrap();
    let projected = supervisor.read_cached_plan("plan-large", true).unwrap();
    assert!(projected.get("goal").is_none());
    assert_eq!(
        crate::watchdog::watch_facts_from_plan(&projected),
        crate::watchdog::watch_facts_from_plan(&plan)
    );
    assert!(Arc::ptr_eq(
        &projected,
        &supervisor.read_cached_plan("plan-large", true).unwrap()
    ));
    assert_eq!(
        supervisor.read_projection_plan("plan-large").unwrap()["goal"],
        plan["goal"]
    );
    let replacement = path.with_extension("tmp");
    plan["runner"]["status"] = json!("stopped");
    fs::write(&replacement, plan.to_string()).unwrap();
    fs::rename(replacement, path).unwrap();
    assert_eq!(
        supervisor.read_cached_plan("plan-large", true).unwrap()["runner"]["status"],
        "stopped"
    );
}

#[test]
fn shadow_session_dependencies_batch() {
    fn oracle(
        plan: &Value,
        workspace_id: &str,
        summaries: &[WorkSessionSummary],
    ) -> Option<String> {
        let deps = plan["delegationOrigin"]["dependsOn"].as_array()?;
        let mut by_session: HashMap<&str, &WorkSessionSummary> = HashMap::new();
        for s in summaries {
            if s.workspace_id == workspace_id && !s.session_id.is_empty() {
                by_session.insert(s.session_id.as_str(), s);
            }
        }
        let mut has_failed = false;
        for dep in deps {
            let Some(dep_id) = dep.as_str().filter(|s| !s.is_empty()) else {
                continue;
            };
            let Some(found) = by_session.get(dep_id) else {
                return Some("dependency_missing".to_owned());
            };
            if matches!(found.status.as_str(), "failed" | "cancelled") {
                has_failed = true;
            }
        }
        has_failed.then(|| "dependency_failed".to_owned())
    }

    let sup = SessionSupervisor::new(std::path::Path::new("."), None);
    let template = sup.summarize(&json!({}));
    let rows: Vec<_> = (0..2000)
        .map(|i| {
            let mut row = template.clone();
            row.session_id = format!("s{}", i % 401);
            row.workspace_id = format!("ws{}", i % 4);
            row.status = ["running", "failed", "cancelled"][i % 3].into();
            row
        })
        .collect();
    let plans: Vec<_> = (0..200).map(|i| json!({"delegationOrigin":{"dependsOn":[format!("s{i}"), if i % 7 == 0 { "absent" } else { "s12" }]}})).collect();
    let t = std::time::Instant::now();
    let full: Vec<_> = plans.iter().map(|p| oracle(p, "ws0", &rows)).collect();
    let baseline = t.elapsed();
    let t = std::time::Instant::now();
    let index = SessionDependencies::new(&rows);
    assert_eq!(
        index.queue_reason(&json!({"delegationOrigin":{"dependsOn":[null, ""]}}), "ws0"),
        None
    );
    assert!(index.statuses.get().is_none());
    let actual: Vec<_> = plans.iter().map(|p| index.queue_reason(p, "ws0")).collect();
    let elapsed = t.elapsed();
    assert_eq!(actual, full);
    eprintln!("session S=2000 Q=200 full={baseline:?} lazy={elapsed:?}");
}

#[test]
fn browser_review_is_reconstructed_from_committed_worker_results() {
    let home = tempdir().unwrap();
    let at = now_iso();
    let store = ConversationStore::new(home.path());
    let worker = store
        .create(
            &NewConversation {
                title: "Worker",
                workspace_path: None,
                mode: "chat",
                created_at: &at,
            },
            None,
        )
        .unwrap();
    let id = worker["id"].as_str().unwrap();
    let append = |call: &str, capability: &str, status: &str, dispatch: &str, allowed: bool| {
        let grant = format!("grant-{call}");
        store.append_message_idempotent(id, &json!({
                "id":call, "role":"assistant", "content":"local.browser.interact",
                "createdAt":at, "segments":[{"type":"tool-call","toolCallId":call,
                    "result":{"toolCallId":call,"capabilityId":capability,"status":status,
                        "evidence":{"toolCallId":call,"permissionGrantId":grant,"dispatchOutcome":dispatch}}}],
                "permissionGrants":[{"toolCallId":call,"grantId":grant,"granted":allowed}]
            }), &at, None).unwrap();
    };
    let mut plan = json!({"delegationOrigin":{"workerConversationId":id}});
    append("read", "local.web.fetch", "success", "dispatched", true);
    append(
        "denied",
        "local.browser.interact",
        "denied",
        "not_dispatched",
        false,
    );
    append(
        "stale",
        "local.browser.interact",
        "failed",
        "not_dispatched",
        true,
    );
    let reopened = || SessionSupervisor::new(home.path(), None);
    reopened().bind_browser_review(&mut plan, id).unwrap();
    assert!(crate::acceptance::independent_verifier_not_required(&plan));
    append("click", "local.browser.interact", "failed", "unknown", true);
    reopened().bind_browser_review(&mut plan, id).unwrap();
    assert!(!crate::acceptance::independent_verifier_not_required(&plan));
    assert_eq!(
        plan["delegationOrigin"]["browserInteractionCallId"],
        "click"
    );
}

#[test]
fn supervisor_spawns_approves_promotes_and_controls_sessions() {
    let dir = tempdir().unwrap();
    let ws = dir.path().join("workspace");
    fs::create_dir_all(&ws).unwrap();
    let host = crate::NativeProjectHost::new(dir.path(), "test", Some(4)).unwrap();
    let (entry, mut prof) = host.bind_workspace(&ws, Some("Main Bot")).unwrap();
    let scope = &entry.workspace_id;
    let parent_id = host.logical_main(&prof).unwrap();
    let profiles = host.profiles();
    prof.plan_approval = Some("writes".into());
    profiles.save(prof).unwrap();

    let sup = SessionSupervisor::new(dir.path(), Some(4));
    let spawned = sup
        .spawn_session(
            SpawnSessionRequest {
                workspace_id: scope.clone(),
                workspace_path: ws,
                parent_conversation_id: parent_id,
                anchor_message_ids: vec!["input-1".into()],
                input_id: "1".into(),
                surface: "tui".into(),
                title: "Write hello".into(),
                brief: "Create hello.txt".into(),
                kind: "code".into(),
                read_only: false,
                resource_tags: Vec::new(),
                required_capabilities: vec!["local.file.write".into()],
                success_criteria: vec![SpawnCriterion {
                    id: Some("c1".into()),
                    kind: "file-exists".into(),
                    description: "hello.txt exists".into(),
                    command: None,
                    path: Some("hello.txt".into()),
                    expect: None,
                }],
                priority: "high".into(),
                depends_on: vec![],
                supersedes: None,
                objective_id: None,
                isolation: "none".into(),
                target_repo: None,
                base_ref: None,
                runtime_spec: None,
                worker_model_selection: json!({
                    "providerId": "env", "modelProviderId": "worker-config",
                    "modelId": "worker-model", "family": "openai", "reasoningEffort": "high",
                }),
            },
            true,
        )
        .unwrap();
    assert_eq!(spawned.status, "waiting_user");
    let aid = spawned.approval_id.clone().unwrap();

    // Approval and queueing must not start execution timing.
    let approved = sup.decide_plan_approval(scope, &aid, true, true).unwrap();
    assert_eq!(approved.phase, "queued");
    let project = || {
        crate::session_projection::get_session_projected(dir.path(), &spawned.session_id, None)
            .unwrap()
    };
    let queued = project();
    assert!(queued["spawnedAt"].is_string());
    assert!(queued.get("startedAt").is_none());
    assert!(queued.get("endedAt").is_none());
    let frozen_worker = &queued["origin"]["modelSelection"]["worker"];
    assert_eq!(frozen_worker["modelId"], "worker-model");
    assert_eq!(frozen_worker["reasoningEffort"], "high");
    assert_eq!(
        frozen_worker_selection(&queued["origin"]),
        Some(frozen_worker)
    );
    assert_eq!(
        sup.read_plan(&spawned.plan_id).unwrap()["delegationOrigin"]["modelSelection"]["worker"],
        *frozen_worker
    );
    let promoted = sup.promote_queued(scope, true).unwrap();
    assert_eq!(promoted.start, vec![spawned.session_id.clone()]);

    let running = project();
    let started_at = running["startedAt"].as_str().unwrap();
    assert!(running.get("endedAt").is_none());
    let mut saved = sup.read_plan(&spawned.plan_id).unwrap();
    assert_eq!(saved["sessionExecution"]["startedAt"], started_at);
    saved["updatedAt"] = json!("2099-01-01T00:00:00.000Z");
    sup.save_plan_json(&saved).unwrap();
    assert_eq!(project()["startedAt"], started_at);
    let active = sup.to_bot_list_session(
        sup.all_delegated_summaries().into_iter().next().unwrap(),
        None,
        &SessionDependencies::new(&[]),
        &mut HashMap::new(),
        &mut HashMap::new(),
    );
    assert_eq!(active.started_at.as_deref(), Some(started_at));

    let cancelled = sup
        .control_session(scope, &spawned.session_id, "cancel", "user_stop", true)
        .unwrap();
    assert_eq!(cancelled.status, "cancelled");
    let saved = sup.read_plan(&spawned.plan_id).unwrap();
    let origin = &saved["delegationOrigin"];
    assert!(origin.get("retainedForRecovery").is_none());
    assert!(origin["cancellation"].get("preserveArtifacts").is_none());
    assert_eq!(origin["terminalEvent"]["kind"], "session_ended");
    assert_eq!(origin["terminalEvent"]["payload"]["initiatedBy"], "user");
    assert!(
        sup.inbox
            .list_recent(scope, 50)
            .iter()
            .any(|event| event["eventId"] == origin["terminalEvent"]["eventId"])
    );
    let ended = project();
    assert_eq!(ended["startedAt"], started_at);
    let ended_at = ended["endedAt"].as_str().unwrap();
    assert!(ended_at >= started_at);
    let mut saved = sup.read_plan(&spawned.plan_id).unwrap();
    assert_eq!(saved["sessionExecution"]["endedAt"], ended_at);
    saved["updatedAt"] = json!("2099-01-02T00:00:00.000Z");
    saved["delegationOrigin"]["modelSelection"]["worker"]
        .as_object_mut()
        .unwrap()
        .remove("reasoningEffort");
    sup.save_plan_json(&saved).unwrap();
    let legacy = project();
    assert_eq!(legacy["endedAt"], ended_at);
    let legacy_worker = &legacy["origin"]["modelSelection"]["worker"];
    assert_eq!(legacy_worker["modelId"], "worker-model");
    assert!(legacy_worker.get("reasoningEffort").is_none());
    assert_eq!(
        frozen_worker_selection(&legacy["origin"]),
        Some(legacy_worker)
    );
    let unresolved =
        json!({"modelSelection":canonical_model_selection_snapshot(&json!({}), "legacy")});
    assert!(frozen_worker_selection(&unresolved).is_none());
}

#[test]
fn unspecified_peer_worker_persists_the_resolved_role_model() {
    let dir = tempdir().unwrap();
    let home = dir.path();
    fs::write(
        home.join("llm-providers.json"),
        json!({
            "version": 2,
            "channels": [{
                "id": "glm-coding-plan-cn",
                "name": "GLM",
                "provider": "openai",
                "providerType": "openai",
                "authMethod": "api_key",
                "apiKeyConfigured": true,
                "enabled": true
            }],
            "models": [{
                "id": "glm-5-4",
                "groupId": "glm-coding-plan-cn",
                "model": "glm-5.4",
                "isDefault": true,
                "enabled": true,
                "reasoningEffortLevels": ["low", "high"],
                "reasoningDefaultEffort": "high"
            }]
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        home.join("settings.json"),
        json!({
            "modelRouting": {
                "roles": {
                    "session_worker": {
                        "mode": "fixed",
                        "modelProviderId": "glm-5-4",
                        "reasoningEffort": "high"
                    }
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    let ws = home.join("workspace");
    fs::create_dir_all(&ws).unwrap();
    let host = crate::NativeProjectHost::new(home, "test", Some(2)).unwrap();
    let (entry, mut prof) = host.bind_workspace(&ws, Some("Main Bot")).unwrap();
    let parent = host.logical_main(&prof).unwrap();
    let profiles = host.profiles();
    prof.runtime_binding = Some(peer_protocol::runtime_harness::RuntimeBinding::default());
    let registration = prof.registration_id.clone().unwrap();
    profiles.save(prof).unwrap();
    let sup = SessionSupervisor::new(home, Some(2));
    let spawn = |title: &str, selection: Value| {
        sup.spawn_session(
            SpawnSessionRequest {
                workspace_id: entry.workspace_id.clone(),
                workspace_path: ws.clone(),
                parent_conversation_id: parent.clone(),
                anchor_message_ids: vec!["input-1".into()],
                input_id: "1".into(),
                surface: "desktop".into(),
                title: title.into(),
                brief: "Use the real model".into(),
                kind: "code".into(),
                read_only: false,
                resource_tags: Vec::new(),
                required_capabilities: Vec::new(),
                success_criteria: vec![SpawnCriterion {
                    id: Some("c1".into()),
                    kind: "model_review".into(),
                    description: "Done".into(),
                    command: None,
                    path: None,
                    expect: None,
                }],
                priority: "normal".into(),
                depends_on: vec![],
                supersedes: None,
                objective_id: None,
                isolation: "none".into(),
                target_repo: None,
                base_ref: None,
                runtime_spec: None,
                worker_model_selection: selection,
            },
            true,
        )
        .unwrap()
    };
    let unspecified = spawn(
        "placeholder",
        json!({ "modelId": "default", "modelProviderId": "native" }),
    );
    let worker = &sup.read_plan(&unspecified.plan_id).unwrap()["delegationOrigin"]["modelSelection"]
        ["worker"];
    assert_eq!(worker["modelId"], "glm-5.4");
    assert_ne!(worker["modelId"], "default");
    assert_eq!(worker["modelProviderId"], "glm-5-4");
    assert_eq!(worker["providerId"], "glm-coding-plan-cn");
    assert_eq!(worker["reasoningEffort"], "high");
    let projected =
        crate::session_projection::get_session_projected(home, &unspecified.session_id, None)
            .unwrap();
    assert_eq!(
        projected["origin"]["modelSelection"]["worker"]["modelId"],
        "glm-5.4"
    );
    assert!(frozen_worker_selection(&projected["origin"]).is_some());
    sup.cancel_session_by_agent(
        &entry.workspace_id,
        &unspecified.session_id,
        "release in-place test lease",
        true,
    )
    .unwrap();

    use peer_protocol::subagent_roster::{BotSubagentProfile, RosterEdit, RosterPatch};
    let add = |id: &str, expected_revision| {
        crate::subagent_roster::owner_patch(
            home,
            &entry.workspace_id,
            &RosterPatch {
                registration_id: registration.clone(),
                expected_revision,
                operation_id: format!("add-{id}"),
                edit: RosterEdit::Upsert {
                    item: BotSubagentProfile {
                        id: id.into(),
                        name: id.into(),
                        description: "reviewer".into(),
                        runtime_instance_id: "peer-builtin".into(),
                        model_id: "glm-coding-plan-cn::glm-5.4".into(),
                        reasoning_effort: Some("low".into()),
                    },
                },
            },
            || Ok(()),
        )
        .unwrap();
    };
    add("first", 0);
    let single = spawn("new reviewer", json!({}));
    let origin = &sup.read_plan(&single.plan_id).unwrap()["delegationOrigin"];
    assert_eq!(origin["profileId"], "first");
    assert_eq!(origin["rosterRevision"], 1);
    assert_eq!(origin["workerRuntimeSelection"]["binding"]["effort"], "low");
    sup.cancel_session_by_agent(
        &entry.workspace_id,
        &single.session_id,
        "release selected reviewer",
        true,
    )
    .unwrap();
    add("second", 1);
    let explicit = spawn(
        "explicit",
        json!({
            "providerId": "env",
            "modelProviderId": "worker-config",
            "modelId": "worker-model",
            "reasoningEffort": "low",
        }),
    );
    let kept =
        &sup.read_plan(&explicit.plan_id).unwrap()["delegationOrigin"]["modelSelection"]["worker"];
    assert_eq!(kept["modelId"], "worker-model");
    assert_eq!(kept["modelProviderId"], "worker-config");
    assert_eq!(kept["reasoningEffort"], "low");
}

#[test]
fn session_execution_times_freeze_at_result_ready_and_ignore_legacy_snapshots() {
    let running = json!({"status": "executing", "delegationOrigin": {"phase": "running"}});
    let completed = json!({"status": "completed", "delegationOrigin": {"phase": "completed"}});
    for legacy in [&running, &completed] {
        assert_eq!(
            session_execution_times(legacy, &Value::Null, "unknown"),
            json!({})
        );
        assert_eq!(
            session_execution_times(legacy, legacy, "unknown"),
            json!({})
        );
    }
    let mut completed = completed;
    completed["sessionExecution"] = session_execution_times(&completed, &running, "first-end");
    assert_eq!(
        completed["sessionExecution"],
        json!({"endedAt": "first-end"})
    );
    let mut accepted = completed.clone();
    accepted["resultAcceptance"] = json!({"acceptedAt": "later"});
    assert_eq!(
        session_execution_times(&accepted, &completed, "later"),
        completed["sessionExecution"]
    );
}

#[test]
fn contains_bytes_and_delegated_plan_cache_skip_non_delegated_and_track_updates() {
    assert!(contains_bytes(b"hello world", b""));
    assert!(contains_bytes(
        b"abc\"delegationOrigin\"xyz",
        b"\"delegationOrigin\""
    ));
    assert!(contains_bytes(
        b"\"delegationOrigin\"",
        b"\"delegationOrigin\""
    ));
    assert!(contains_bytes(b"aaabaaac", b"aaac"));
    assert!(!contains_bytes(b"short", b"longer-needle"));
    assert!(!contains_bytes(
        b"{\"status\":\"completed\"}",
        b"\"delegationOrigin\""
    ));

    let dir = tempdir().unwrap();
    let sup = SessionSupervisor::new(dir.path(), Some(1));
    let plans_dir = dir.path().join("goal-plans");
    fs::create_dir_all(&plans_dir).unwrap();

    // Seed 20 ordinary/non-delegated plans (one even intentionally unparseable as JSON
    // to prove the byte pre-filter skips JSON decoding completely when marker is absent)
    // plus 2 delegated plans across two workspaces.
    let mut index_lines = String::new();
    for i in 0..20 {
        let pid = format!("ord-{i}");
        let body = if i == 0 {
            "{not-valid-json-without-marker".to_owned()
        } else {
            serde_json::to_string(&json!({
                "planId": pid,
                "title": format!("Ordinary {i}"),
                "status": "completed",
                "updatedAt": "2026-11-20T00:00:00.000Z"
            }))
            .unwrap()
        };
        fs::write(plans_dir.join(format!("{pid}.json")), body).unwrap();
        index_lines.push_str(&format!("{{\"planId\":\"{pid}\"}}\n"));
    }

    let make_delegated = |pid: &str, ws: &str, sid: &str, status: &str, phase: &str, ts: &str| {
        json!({
            "planId": pid,
            "conversationId": format!("conv-{sid}"),
            "title": format!("Task {sid}"),
            "status": status,
            "updatedAt": ts,
            "delegationOrigin": {
                "workspaceId": ws,
                "sessionId": sid,
                "phase": phase,
                "readOnly": true,
                "priority": "normal"
            }
        })
    };

    fs::write(
        plans_dir.join("del-a.json"),
        serde_json::to_string(&make_delegated(
            "del-a",
            "ws-a",
            "sess-a",
            "running",
            "running",
            "2026-11-20T01:00:00.000Z",
        ))
        .unwrap(),
    )
    .unwrap();
    index_lines.push_str("{\"planId\":\"del-a\"}\n");

    fs::write(
        plans_dir.join("del-b.json"),
        serde_json::to_string(&make_delegated(
            "del-b",
            "ws-b",
            "sess-b",
            "completed",
            "completed",
            "2026-11-20T02:00:00.000Z",
        ))
        .unwrap(),
    )
    .unwrap();
    index_lines.push_str("{\"planId\":\"del-b\"}\n");
    fs::write(plans_dir.join("index.jsonl"), &index_lines).unwrap();

    let grouped = sup.list_all_bot_sessions();
    assert_eq!(grouped.len(), 2);
    assert_eq!(grouped["ws-a"].len(), 1);
    assert_eq!(grouped["ws-a"][0].session_id, "sess-a");
    assert_eq!(grouped["ws-a"][0].status, "running");
    assert_eq!(grouped["ws-b"].len(), 1);
    assert_eq!(grouped["ws-b"][0].status, "result_ready");

    // Out-of-process edit to existing delegated plan (even with index.jsonl unchanged and
    // altering byte length so file stamp changes reliably across coarse filesystems) is detected.
    fs::write(
        plans_dir.join("del-a.json"),
        serde_json::to_string_pretty(&make_delegated(
            "del-a",
            "ws-a",
            "sess-a",
            "completed",
            "completed",
            "2026-11-20T03:00:00.000Z",
        ))
        .unwrap(),
    )
    .unwrap();
    let ws_a_after = sup.list_bot_sessions("ws-a");
    assert_eq!(ws_a_after.len(), 1);
    assert_eq!(ws_a_after[0].status, "result_ready");

    // New delegated plan added to index.jsonl is picked up automatically.
    sup.write_plan(&make_delegated(
        "del-a2",
        "ws-a",
        "sess-a2",
        "running",
        "running",
        "2026-11-20T04:00:00.000Z",
    ))
    .unwrap();
    let ws_a_two = sup.list_bot_sessions("ws-a");
    assert_eq!(ws_a_two.len(), 2);
    assert_eq!(ws_a_two[0].session_id, "sess-a2");

    // Large (> 256 KiB) pretty-printed plan uses head+tail fast path and matches summarize(&Value).
    let filler: Vec<String> = (0..600)
        .map(|idx| format!("{idx:04}:{}", "x".repeat(512)))
        .collect();
    let large_pretty_val = json!({
        "planId": "del-large-pretty",
        "conversationId": "conv-large-pretty",
        "deliveryBinding": { "worktreePath": "/tmp/wt-large" },
        "title": "Large pretty task",
        "status": "in_progress",
        "runTrace": filler,
        "delegationOrigin": {
            "workspaceId": "ws-large",
            "sessionId": "sess-large-pretty",
            "phase": "running",
            "readOnly": false,
            "priority": "high",
            "planApprovalId": "appr-1"
        },
        "runner": { "status": "waiting_user" },
        "updatedAt": "2026-11-20T05:00:00.000Z"
    });
    let large_pretty_raw = serde_json::to_string_pretty(&large_pretty_val).unwrap();
    assert!(large_pretty_raw.len() as u64 > LARGE_PLAN_THRESHOLD);
    fs::write(plans_dir.join("del-large-pretty.json"), &large_pretty_raw).unwrap();

    // Large (> 256 KiB) single-line compact plan cleanly falls back to full-file PlanSummaryDoc.
    let large_compact_val = json!({
        "planId": "del-large-compact",
        "conversationId": "conv-large-compact",
        "title": "Large compact task",
        "status": "completed",
        "runTrace": filler,
        "delegationOrigin": {
            "workspaceId": "ws-large",
            "sessionId": "sess-large-compact",
            "phase": "completed",
            "readOnly": true,
            "priority": "normal"
        },
        "resultAcceptance": {
            "acceptedAt": "2026-11-20T06:01:00.000Z",
            "acceptedBy": "policy"
        },
        "updatedAt": "2026-11-20T06:00:00.000Z"
    });
    let large_compact_raw = serde_json::to_string(&large_compact_val).unwrap();
    assert!(large_compact_raw.len() as u64 > LARGE_PLAN_THRESHOLD);
    fs::write(plans_dir.join("del-large-compact.json"), &large_compact_raw).unwrap();

    let mut updated_index = fs::read_to_string(plans_dir.join("index.jsonl")).unwrap();
    updated_index.push_str("{\"planId\":\"del-large-pretty\"}\n");
    updated_index.push_str("{\"planId\":\"del-large-compact\"}\n");
    fs::write(plans_dir.join("index.jsonl"), updated_index).unwrap();

    let ws_large = sup.list_sessions("ws-large");
    assert_eq!(ws_large.len(), 2);
    assert_eq!(ws_large[0], sup.summarize(&large_compact_val));
    assert_eq!(ws_large[1], sup.summarize(&large_pretty_val));
}

#[test]
fn list_bot_sessions_computes_completion_review_and_dependency_queue_reasons() {
    let dir = tempdir().unwrap();
    let plans_dir = dir.path().join("goal-plans");
    fs::create_dir_all(&plans_dir).unwrap();
    let convs = ConversationStore::new(dir.path());
    let child_conv = convs
        .create_project_conversation(
            &NewProjectConversation {
                id: Some("conv-comp"),
                title: "ManualTask",
                workspace_id: "ws-s",
                workspace_path: Some("/tmp/s"),
                role: "work_session",
                parent_conversation_id: Some("parent-s"),
                mode: "goal",
                created_at: "2026-11-22T00:00:00.000Z",
            },
            None,
            None,
        )
        .unwrap();
    let cid = child_conv["id"].as_str().unwrap().to_owned();
    convs
        .append_classic_message(
            &cid,
            &json!({
                "id": "worker-msg",
                "role": "assistant",
                "content": "Manual check ready"
            }),
        )
        .unwrap();

    let dep_failed_plan = json!({
        "planId": "p-dep",
        "conversationId": "conv-dep",
        "title": "Failed Dep",
        "status": "failed",
        "updatedAt": "2026-11-22T00:01:00.000Z",
        "delegationOrigin": {
            "workspaceId": "ws-s",
            "sessionId": "s-dep",
            "phase": "failed"
        }
    });
    let queued_blocked_plan = json!({
        "planId": "p-qblk",
        "conversationId": "conv-qblk",
        "title": "Blocked Child",
        "status": "executing",
        "updatedAt": "2026-11-22T00:02:00.000Z",
        "delegationOrigin": {
            "workspaceId": "ws-s",
            "sessionId": "s-qblk",
            "phase": "queued",
            "dependsOn": ["s-dep"]
        },
        "runner": { "status": "waiting_user", "blockedReason": "dependency_failed" }
    });
    let comp_plan = json!({
        "planId": "p-comp",
        "conversationId": cid,
        "title": "Manual DoD Task",
        "status": "executing",
        "updatedAt": "2026-11-22T00:03:00.000Z",
        "delegationOrigin": {
            "workspaceId": "ws-s",
            "sessionId": "s-comp",
            "phase": "running"
        },
        "runner": {
            "status": "blocked",
            "blockedReason": "manual_dod_confirmation_required"
        },
        "successCriteria": [
            { "id": "m1", "kind": "manual", "description": "Sign off" }
        ],
        "tasks": []
    });

    for p in [&dep_failed_plan, &queued_blocked_plan, &comp_plan] {
        let pid = p["planId"].as_str().unwrap();
        fs::write(
            plans_dir.join(format!("{pid}.json")),
            serde_json::to_string(p).unwrap(),
        )
        .unwrap();
    }
    fs::write(
        plans_dir.join("index.jsonl"),
        "{\"planId\":\"p-dep\"}\n{\"planId\":\"p-qblk\"}\n{\"planId\":\"p-comp\"}\n",
    )
    .unwrap();

    let sup = SessionSupervisor::new(dir.path(), Some(1));
    let rows = sup.list_bot_sessions("ws-s");
    assert_eq!(rows.len(), 3);
    let qblk = rows.iter().find(|r| r.session_id == "s-qblk").unwrap();
    assert_eq!(qblk.status, "waiting_user");
    assert_eq!(qblk.queue_reason.as_deref(), Some("dependency_failed"));
    let comp = rows.iter().find(|r| r.session_id == "s-comp").unwrap();
    assert_eq!(comp.status, "waiting_user");
    assert!(comp.completion_review_required);
}

#[test]
fn list_bot_sessions_computes_completion_review_excludes_matter_owned_runs() {
    let dir = tempdir().unwrap();
    let plans_dir = dir.path().join("goal-plans");
    fs::create_dir_all(&plans_dir).unwrap();

    let profiles = BotProfileStore::new(dir.path());
    let (mut profile, _) = profiles
        .create(&crate::CreateBotProfile {
            workspace_id: "ws-m",
            display_name: "MatterSupBot",
            managed: false,
            agent_conversation_id: "parent-m",
            avatar_salt: "",
        })
        .unwrap();
    profile.acceptance_policy = Some("confirm".into());
    profiles.save(profile).unwrap();

    let convs = ConversationStore::new(dir.path());
    let make_child = |id: &str, body: &str| {
        let child = convs
            .create_project_conversation(
                &NewProjectConversation {
                    id: Some(id),
                    title: id,
                    workspace_id: "ws-m",
                    workspace_path: Some("/tmp/m"),
                    role: "work_session",
                    parent_conversation_id: Some("parent-m"),
                    mode: "goal",
                    created_at: "2026-12-14T00:00:00.000Z",
                },
                None,
                None,
            )
            .unwrap();
        let cid = child["id"].as_str().unwrap().to_owned();
        convs
            .append_classic_message(
                &cid,
                &json!({
                    "id": format!("msg-{id}"),
                    "role": "assistant",
                    "content": body,
                }),
            )
            .unwrap();
        cid
    };
    let matter_dod_cid = make_child("conv-m-dod", "Matter manual review ready");
    let plain_dod_cid = make_child("conv-p-dod", "Plain manual review ready");

    let plans = vec![
        json!({
            "planId": "p-m-ready",
            "conversationId": "conv-m-ready",
            "title": "Matter Ready",
            "status": "completed",
            "updatedAt": "2026-12-14T00:01:00.000Z",
            "delegationOrigin": {
                "workspaceId": "ws-m",
                "sessionId": "s-m-ready",
                "phase": "completed",
                "matterId": "matter-1",
                "matterBriefRevision": 1,
            },
            "runner": { "enabled": true, "status": "completed" },
            "tasks": []
        }),
        json!({
            "planId": "p-m-dod",
            "conversationId": matter_dod_cid,
            "title": "Matter DoD",
            "status": "executing",
            "updatedAt": "2026-12-14T00:02:00.000Z",
            "delegationOrigin": {
                "workspaceId": "ws-m",
                "sessionId": "s-m-dod",
                "phase": "running",
                "matterId": "matter-2",
                "matterBriefRevision": 1,
            },
            "runner": {
                "status": "blocked",
                "blockedReason": "manual_dod_confirmation_required",
            },
            "successCriteria": [
                { "id": "m1", "kind": "manual", "description": "Sign off" }
            ],
            "tasks": []
        }),
        json!({
            "planId": "p-p-ready",
            "conversationId": "conv-p-ready",
            "title": "Plain Ready",
            "status": "completed",
            "updatedAt": "2026-12-14T00:03:00.000Z",
            "delegationOrigin": {
                "workspaceId": "ws-m",
                "sessionId": "s-p-ready",
                "phase": "completed",
            },
            "runner": { "enabled": true, "status": "completed" },
            "tasks": []
        }),
        json!({
            "planId": "p-p-dod",
            "conversationId": plain_dod_cid,
            "title": "Plain DoD",
            "status": "executing",
            "updatedAt": "2026-12-14T00:04:00.000Z",
            "delegationOrigin": {
                "workspaceId": "ws-m",
                "sessionId": "s-p-dod",
                "phase": "running",
            },
            "runner": {
                "status": "blocked",
                "blockedReason": "manual_dod_confirmation_required",
            },
            "successCriteria": [
                { "id": "p1", "kind": "manual", "description": "Sign off" }
            ],
            "tasks": []
        }),
    ];

    let mut index = String::new();
    for p in &plans {
        let pid = p["planId"].as_str().unwrap();
        fs::write(
            plans_dir.join(format!("{pid}.json")),
            serde_json::to_string(p).unwrap(),
        )
        .unwrap();
        index.push_str(&format!("{{\"planId\":\"{pid}\"}}\n"));
    }
    fs::write(plans_dir.join("index.jsonl"), index).unwrap();

    let sup = SessionSupervisor::new(dir.path(), Some(1));
    let rows = sup.list_bot_sessions("ws-m");
    // Neither unregistered bound file can manufacture a session. The real
    // v10 pair is covered by matter_owned_plans_suppress_legacy_confirm_and_completion_review_flags.
    assert_eq!(rows.len(), 2);
    assert!(!rows.iter().any(|r| r.session_id.starts_with("s-m-")));

    let p_ready = rows.iter().find(|r| r.session_id == "s-p-ready").unwrap();
    assert!(p_ready.matter_owner.is_none());
    assert_eq!(p_ready.status, "result_ready");
    assert_eq!(p_ready.result_confirmation_required, Some(true));

    let p_dod = rows.iter().find(|r| r.session_id == "s-p-dod").unwrap();
    assert!(p_dod.matter_owner.is_none());
    assert!(p_dod.completion_review_required);
}

struct DenyAllPermission;
impl PermissionInput for DenyAllPermission {
    fn decide<'a>(
        &'a mut self,
        _prompt: Value,
        _cancel: &'a CancellationToken,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = peer_runtime::session_host::LocalPermissionDecision>
                + 'a,
        >,
    > {
        Box::pin(async { peer_runtime::session_host::LocalPermissionDecision::Deny })
    }
}

#[tokio::test]
async fn missing_target_workspace_fails_session_cleanly_instead_of_hanging() {
    let dir = tempdir().unwrap();
    let ws = dir.path().join("workspace");
    fs::create_dir_all(&ws).unwrap();
    let host = crate::NativeProjectHost::new(dir.path(), "test", Some(1)).unwrap();
    let (entry, profile) = host.bind_workspace(&ws, Some("Recovery")).unwrap();
    let scope = entry.workspace_id;
    host.ensure_lease(&scope).unwrap();
    let sup = host.supervisor();
    let missing_ws = dir.path().join("deleted-workspace");

    let spawned = sup
        .spawn_session(
            SpawnSessionRequest {
                workspace_id: scope.clone(),
                workspace_path: ws.clone(),
                parent_conversation_id: profile.agent_conversation_id.unwrap(),
                anchor_message_ids: vec!["input-1".into()],
                input_id: "1".into(),
                surface: "desktop".into(),
                kind: "ui".into(),
                title: "Missing Workspace Task".into(),
                brief: "Read files".into(),
                success_criteria: vec![SpawnCriterion {
                    id: Some("c1".into()),
                    kind: "model_review".into(),
                    description: "Done".into(),
                    command: None,
                    path: None,
                    expect: None,
                }],
                resource_tags: Vec::new(),
                required_capabilities: vec!["read_file".into()],
                depends_on: vec![],
                priority: "normal".into(),
                read_only: true,
                isolation: "none".into(),
                objective_id: None,
                supersedes: None,
                target_repo: None,
                base_ref: None,
                runtime_spec: None,
                worker_model_selection: json!({ "modelProviderId": "m-1" }),
            },
            true,
        )
        .unwrap();
    sup.promote_queued(&scope, true).unwrap();

    let mut plan = sup.read_plan(&spawned.plan_id).unwrap();
    plan["targetWorkspacePath"] = json!(missing_ws);
    plan["originWorkspacePath"] = json!(missing_ws);
    sup.write_plan(&plan).unwrap();

    let dummy_model = peer_runtime::model::NativeModel::new(
        peer_runtime::model::ModelConfig {
            endpoint: "http://127.0.0.1:9/chat/completions".into(),
            model: "mock".into(),
            provider: "openai".into(),
            wire: peer_runtime::model::wire::Wire::Chat,
            generation: peer_runtime::model::wire::GenerationOptions::default(),
        },
        None,
        std::time::Duration::from_secs(1),
    )
    .unwrap();
    let mut perm = DenyAllPermission;
    let cancel = CancellationToken::new();
    let err = sup
        .run_session_episode_with_verifier(
            &scope,
            &spawned.session_id,
            &dummy_model,
            None,
            &mut perm,
            4,
            &cancel,
            true,
        )
        .await
        .err()
        .expect("missing target workspace should fail session");
    assert_eq!(err.code, "WORKSPACE_NOT_FOUND");

    let updated = sup.read_plan(&spawned.plan_id).unwrap();
    assert_eq!(updated["status"], "failed");
    assert_eq!(updated["delegationOrigin"]["phase"], "failed");
    assert_eq!(updated["failure"]["code"], "WORKSPACE_NOT_FOUND");
    assert_eq!(updated["tasks"][0]["status"], "failed");
    let events = sup.inbox.list_recent(&scope, 50);
    assert!(events.iter().any(|e| {
        e["kind"] == "session_ended"
            && e["sessionId"] == spawned.session_id
            && e["payload"]["status"] == "failed"
            && e["payload"]["failureCode"] == "WORKSPACE_NOT_FOUND"
    }));
}

#[tokio::test]
async fn recover_workspace_requeues_orphaned_non_legacy_executing_session() {
    let dir = tempdir().unwrap();
    let ws = dir.path().join("workspace");
    fs::create_dir_all(&ws).unwrap();
    let host = crate::NativeProjectHost::new(dir.path(), "test", Some(1)).unwrap();
    let (entry, profile) = host.bind_workspace(&ws, Some("Recovery")).unwrap();
    let scope = entry.workspace_id;
    host.ensure_lease(&scope).unwrap();
    let sup = host.supervisor();
    let spawned = sup
        .spawn_session(
            SpawnSessionRequest {
                workspace_id: scope.clone(),
                workspace_path: ws.clone(),
                parent_conversation_id: profile.agent_conversation_id.unwrap(),
                anchor_message_ids: vec!["input-1".into()],
                input_id: "1".into(),
                surface: "desktop".into(),
                kind: "ui".into(),
                title: "Orphaned Worker".into(),
                brief: "Inspect".into(),
                success_criteria: vec![SpawnCriterion {
                    id: Some("c1".into()),
                    kind: "model_review".into(),
                    description: "Done".into(),
                    command: None,
                    path: None,
                    expect: None,
                }],
                resource_tags: Vec::new(),
                required_capabilities: vec!["read_file".into()],
                depends_on: vec![],
                priority: "normal".into(),
                read_only: true,
                isolation: "none".into(),
                objective_id: None,
                supersedes: None,
                target_repo: None,
                base_ref: None,
                runtime_spec: None,
                worker_model_selection: json!({ "modelProviderId": "m-1" }),
            },
            true,
        )
        .unwrap();
    sup.promote_queued(&scope, true).unwrap();
    let running = sup.read_plan(&spawned.plan_id).unwrap();
    assert_eq!(running["status"], "executing");
    assert_eq!(running["delegationOrigin"]["phase"], "running");

    let cancel = CancellationToken::new();
    let recovered = sup.recover_workspace(&scope, &cancel, true).await.unwrap();
    assert_eq!(recovered, 1);

    let requeued = sup.read_plan(&spawned.plan_id).unwrap();
    assert_eq!(requeued["status"], "accepted");
    assert_eq!(requeued["delegationOrigin"]["phase"], "queued");

    let promoted = sup.promote_queued(&scope, true).unwrap();
    assert_eq!(promoted.start, vec![spawned.session_id]);
}

#[test]
fn read_report_surfaces_failure_code_and_detail_for_failed_plan() {
    let dir = tempdir().unwrap();
    let ws = dir.path().join("workspace");
    fs::create_dir_all(&ws).unwrap();
    // Write admission requires a real registered bot even in a report fixture.
    let home = dir.path().join("home");
    let host = crate::NativeProjectHost::new(&home, "report", Some(1)).unwrap();
    let (entry, profile) = host.bind_workspace(&ws, Some("Report")).unwrap();
    host.ensure_lease(&entry.workspace_id).unwrap();
    let scope = entry.workspace_id.as_str();
    let sup = host.supervisor();
    let spawned = sup
        .spawn_session(
            SpawnSessionRequest {
                workspace_id: scope.into(),
                workspace_path: ws,
                parent_conversation_id: host.logical_main(&profile).unwrap(),
                anchor_message_ids: vec!["input-1".into()],
                input_id: "1".into(),
                surface: "desktop".into(),
                kind: "ui".into(),
                title: "Fail Report".into(),
                brief: "Edit CSS".into(),
                success_criteria: vec![SpawnCriterion {
                    id: Some("c1".into()),
                    kind: "manual".into(),
                    description: "Done".into(),
                    command: None,
                    path: None,
                    expect: None,
                }],
                resource_tags: Vec::new(),
                required_capabilities: vec!["local.file.write".into()],
                depends_on: vec![],
                priority: "normal".into(),
                read_only: false,
                isolation: "none".into(),
                objective_id: None,
                supersedes: None,
                target_repo: None,
                base_ref: None,
                runtime_spec: None,
                worker_model_selection: json!({}),
            },
            true,
        )
        .unwrap();
    sup.fail_session(
        scope,
        &spawned.session_id,
        "tool_not_projected",
        "tool_not_projected",
        true,
    )
    .unwrap();
    let report = sup.read_report(scope, &spawned.session_id).unwrap();
    assert_eq!(report.failure_code.as_deref(), Some("tool_not_projected"));
    assert_eq!(report.failure_detail.as_deref(), Some("tool_not_projected"));

    let mut legacy = sup.read_plan(&spawned.plan_id).unwrap();
    legacy["failure"] = json!({
        "code":"invalid_command",
        "at":legacy["failure"]["at"],
    });
    sup.write_plan(&legacy).unwrap();
    let report = sup.read_report(scope, &spawned.session_id).unwrap();
    assert_eq!(report.failure_code.as_deref(), Some("invalid_command"));
    assert!(report.failure_detail.is_none());
}

#[test]
fn accepted_session_normalizes_stale_running_phase_and_settle_is_idempotent() {
    let dir = tempdir().unwrap();
    let plans_dir = dir.path().join("goal-plans");
    fs::create_dir_all(&plans_dir).unwrap();
    let plan = json!({
        "planId": "plan-idem",
        "conversationId": "conv-idem",
        "title": "Already Accepted Legacy",
        "status": "completed",
        "delegationOrigin": {
            "workspaceId": "ws-idem",
            "sessionId": "sess-idem",
            "phase": "running",
            "readOnly": true,
            "priority": "normal"
        },
        "resultAcceptance": {
            "acceptedAt": "2026-10-25T03:41:22.639Z",
            "acceptedBy": "policy",
            "verdictRef": "verdict:sess-idem:passed",
            "mode": "auto"
        },
        "updatedAt": "2026-10-25T03:41:22.639Z"
    });
    fs::write(
        plans_dir.join("plan-idem.json"),
        serde_json::to_string_pretty(&plan).unwrap(),
    )
    .unwrap();
    fs::write(
        plans_dir.join("index.jsonl"),
        "{\"planId\":\"plan-idem\"}\n",
    )
    .unwrap();

    let sup = SessionSupervisor::new(dir.path(), None);
    let summary_direct = sup.summarize(&plan);
    assert_eq!(summary_direct.status, "accepted");
    assert_eq!(summary_direct.phase, "accepted");

    let listed = sup.list_sessions("ws-idem");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].status, "accepted");
    assert_eq!(listed[0].phase, "accepted");

    let _ = sup
        .settle_session("ws-idem", "sess-idem", true, false, None, true)
        .unwrap();
    let after = sup.read_plan("plan-idem").unwrap();
    assert_eq!(
        after["resultAcceptance"]["acceptedAt"],
        "2026-10-25T03:41:22.639Z"
    );
    let inbox_path = dir.path().join("project-runtime/ws-idem/inbox.jsonl");
    let inbox_raw = fs::read_to_string(&inbox_path).unwrap_or_default();
    assert!(
        !inbox_raw.contains("session_verified"),
        "already-accepted plan must not emit duplicate session_verified wake event: {inbox_raw}"
    );
}

#[test]
fn resolve_confined_criterion_path_handles_direct_unique_subrepo_ambiguous_and_escape() {
    let dir = tempdir().unwrap();
    let ws = dir.path().join("peer-dev");
    let repo_a = ws.join("Peer-Agent/apps/desktop");
    let repo_b = ws.join("Peer-Knowledge/docs");
    fs::create_dir_all(&repo_a).unwrap();
    fs::create_dir_all(&repo_b).unwrap();
    fs::write(ws.join("root.txt"), "root").unwrap();
    fs::write(repo_a.join("settings.css"), "padding: 12px;").unwrap();
    fs::write(ws.join("Peer-Agent/shared.md"), "a").unwrap();
    fs::write(ws.join("Peer-Knowledge/shared.md"), "b").unwrap();
    fs::write(dir.path().join("outside.txt"), "secret").unwrap();

    let canon_root = fs::canonicalize(&ws).unwrap();
    assert_eq!(
        resolve_confined_criterion_path(&ws, &canon_root, "root.txt"),
        Some(fs::canonicalize(ws.join("root.txt")).unwrap())
    );
    assert_eq!(
        resolve_confined_criterion_path(&ws, &canon_root, "apps/desktop/settings.css"),
        Some(fs::canonicalize(repo_a.join("settings.css")).unwrap())
    );
    assert_eq!(
        resolve_confined_criterion_path(&ws, &canon_root, "shared.md"),
        None,
        "ambiguous path present in multiple child repos must not guess"
    );
    assert_eq!(
        resolve_confined_criterion_path(&ws, &canon_root, "../outside.txt"),
        None,
        "path escaping workspace root must be rejected"
    );
}
