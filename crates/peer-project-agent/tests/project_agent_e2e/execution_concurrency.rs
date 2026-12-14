//! Exercise the leased Worker and its actual file provider in an isolated Bot.
use super::*;
use peer_runtime::conversation_host::execution_fixture;
use peer_store::ConversationStore;
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

async fn sixth_read(phase: &'static str, mutation: &'static str) {
    let home = tempdir().unwrap();
    let ws = tempdir().unwrap();
    fs::write(ws.path().join("readme.md"), "fixture").unwrap();
    let host = NativeProjectHost::new(home.path(), "test", Some(2)).unwrap();
    let (entry, profile) = host.bind_workspace(ws.path(), Some("Concurrency")).unwrap();
    let workspace = entry.workspace_id;
    let parent = profile.agent_conversation_id.unwrap();
    let cancel = CancellationToken::new();
    host.ensure_lease(&workspace).unwrap();
    host.recover_workspace_barrier(&workspace, &cancel)
        .await
        .unwrap();
    let session = spawn_autonomy_fixture(&host, &workspace, &parent, ws.path());
    host.supervisor().promote_queued(&workspace, true).unwrap();

    let mut requests: Vec<ScriptHandler> = (1..=6)
        .map(|n| {
            let name = format!("source-{n}.txt");
            fs::write(ws.path().join(&name), format!("content {n}")).unwrap();
            Box::new(move |_: &Value| {
                sse_tool_call(&format!("read-{n}"), "read_file", &json!({"path":name}))
            }) as ScriptHandler
        })
        .collect();
    let completes = matches!(mutation, "display" | "same_result");
    if completes {
        requests.push(Box::new(|_| sse_text("Checked all six sources.")));
    }
    let server = start_mock_server(requests);
    let path = home.path().to_owned();
    let observed = Rc::new(RefCell::new(BTreeMap::<String, Vec<String>>::new()));
    let stages = Rc::clone(&observed);
    let _probe = execution_fixture::install(move |stage, id, call, patch| {
        let mut stages = stages.borrow_mut();
        let calls = stages.entry(stage.to_owned()).or_default();
        calls.push(call.to_owned());
        if stage == phase && calls.len() == 6 {
            if patch.is_some() || mutation == "different_args" {
                let store = ConversationStore::new(&path);
                let snap = store.read_execution_history(id).unwrap();
                let message = snap
                    .history
                    .messages
                    .iter()
                    .find(|row| {
                        row["segments"].as_array().is_some_and(|segments| {
                            segments.iter().any(|segment| segment["toolCallId"] == call)
                        })
                    })
                    .unwrap();
                let mut patch = patch
                    .cloned()
                    .unwrap_or_else(|| json!({"segments":message["segments"]}));
                if matches!(mutation, "different_result" | "different_args") {
                    let segment = patch["segments"]
                        .as_array_mut()
                        .unwrap()
                        .iter_mut()
                        .find(|s| s["toolCallId"] == call)
                        .unwrap();
                    if mutation == "different_args" {
                        segment["args"]["path"] = json!("other.txt");
                    } else {
                        segment["result"]["output"]["content"] = json!("different observation");
                    }
                }
                store
                    .commit_execution_terminal(
                        &snap,
                        message["id"].as_str().unwrap(),
                        &patch,
                        "2026-12-03T00:00:00Z",
                        None,
                    )
                    .unwrap();
            } else if matches!(mutation, "binding" | "old_owner" | "unknown") {
                // Publish a different execution scope between validation and Grant CAS.
                let index = path.join("conversations/index.jsonl");
                let mut rows: Vec<Value> = fs::read_to_string(&index)
                    .unwrap()
                    .lines()
                    .map(|line| serde_json::from_str(line).unwrap())
                    .collect();
                let row = rows.iter_mut().find(|r| r["id"] == id).unwrap();
                match mutation {
                    "binding" => row["workspacePath"] = json!("foreign-scope"),
                    "old_owner" => {
                        row["runtimeExecution"]["owner"]["hostId"] = json!("replacement-owner")
                    }
                    "unknown" => {
                        let pending = row["runtimeExecution"]["pendingTools"]
                            .as_array_mut()
                            .unwrap()
                            .iter_mut()
                            .find(|p| p["toolCallId"] == call)
                            .unwrap();
                        pending["phase"] = json!("outcome_unknown");
                    }
                    _ => unreachable!(),
                }
                let replacement = index.with_extension("fixture");
                fs::write(
                    &replacement,
                    rows.iter()
                        .map(|row| format!("{row}\n"))
                        .collect::<String>(),
                )
                .unwrap();
                fs::rename(replacement, index).unwrap();
            } else {
                let store = ConversationStore::new(&path);
                store
                    .update_title(id, "Pinned Worker", Some("manual"))
                    .unwrap()
                    .unwrap();
                store.pin_conversation(id).unwrap().unwrap();
            }
        }
        Ok(())
    });
    let outcome = host
        .run_promoted_session(
            &workspace,
            &session.session_id,
            &mock_model(&server.endpoint),
            None,
            &mut AutoAllowPermission,
            12,
            &cancel,
        )
        .await
        .unwrap();
    let plan = host.supervisor().read_plan(&session.plan_id).unwrap();
    let cid = plan["delegationOrigin"]["workerConversationId"]
        .as_str()
        .unwrap();
    let stages = observed.borrow();
    assert_eq!(
        stages["grant_source"].len(),
        6,
        "phase={phase} status={} plan={plan}",
        outcome.status
    );
    let effects = &stages["effect_observed"];
    let n = if mutation == "binding" { 5 } else { 6 };
    assert_eq!(effects.len(), n);
    assert_eq!(
        effects
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len(),
        n
    );
    let store = host.conversations();
    let history = store.read_execution_history(cid).unwrap().history;
    let tools: Vec<_> = history
        .messages
        .iter()
        .flat_map(|m| {
            m["segments"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|s| s["type"] == "tool-call")
                .map(move |s| (m, s))
        })
        .collect();
    assert_eq!(tools.len(), 6);
    let evidence = ToolProvenance::new(home.path())
        .list_for_conversation(cid, None)
        .unwrap();
    for (i, (message, tool)) in tools.iter().take(if completes { 6 } else { 5 }).enumerate() {
        let call = tool["toolCallId"].as_str().unwrap();
        assert_eq!(effects[i], call);
        assert_eq!(message["permissionGrants"].as_array().unwrap().len(), 1);
        assert_eq!(message["permissionGrants"][0]["granted"], true);
        assert_eq!(tool["result"]["toolCallId"], call);
        assert_eq!(tool["result"]["status"], "success");
        assert_eq!(
            tool["result"]["output"]["content"],
            format!("content {}", i + 1)
        );
        assert_eq!(
            evidence
                .iter()
                .filter(|e| e["evidenceRef"] == format!("tool-result://{call}")
                    && e["toolCallId"] == call)
                .count(),
            1
        );
    }
    if mutation == "binding" {
        assert_ne!(outcome.status, "completed");
        assert!(
            tools[5].0["permissionGrants"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert!(tools[5].1.get("result").is_none());
    } else if !completes {
        assert_ne!(outcome.status, "completed");
        if mutation == "different_result" {
            assert_eq!(
                tools[5].1["result"]["output"]["content"],
                "different observation"
            );
        } else {
            assert!(tools[5].1.get("result").is_none());
            let run = store.read_conversation_execution(cid).unwrap().unwrap();
            assert!(
                run.pending_tools
                    .iter()
                    .any(|p| tools[5].1["toolCallId"] == p.tool_call_id)
            );
            if mutation == "unknown" {
                assert!(
                    run.pending_tools.iter().any(
                        |p| p.phase == peer_protocol::ConversationDispatchPhase::OutcomeUnknown
                    )
                );
            }
        }
        assert!(
            evidence
                .iter()
                .all(|e| e["toolCallId"] != tools[5].1["toolCallId"])
        );
    } else {
        assert_eq!(outcome.status, "completed", "{plan}");
        assert_eq!(
            plan["delegationOrigin"]["terminalEvent"]["kind"],
            "session_ended"
        );
        assert_ne!(
            plan["delegationOrigin"]["terminalEvent"]["payload"]["status"],
            "failed"
        );
        let row = store.read_metadata(cid).unwrap().metadata.unwrap();
        if mutation == "display" {
            assert_eq!(row["title"], "Pinned Worker");
            assert!(row["pinnedAt"].is_string());
            assert!(row["pinnedOrder"].is_number());
        }
        assert!(
            store
                .read_conversation_execution(cid)
                .unwrap()
                .unwrap()
                .permits_new_run()
        );
    }
    host.close();
}

#[tokio::test]
async fn sixth_grant_accepts_a_real_rename_and_pin_without_replaying_effects() {
    sixth_read("grant_source", "display").await;
}

#[tokio::test]
async fn sixth_observed_result_accepts_real_display_writes_and_settles_once() {
    sixth_read("result_source", "display").await;
}

#[tokio::test]
async fn sixth_grant_rejects_a_changed_execution_scope_before_dispatch() {
    sixth_read("grant_source", "binding").await;
}

#[tokio::test]
async fn only_identical_concurrent_result_settles_after_the_sixth_effect() {
    for mutation in ["same_result", "different_result"] {
        sixth_read("result_patch", mutation).await;
    }
}

#[tokio::test]
async fn a_late_sixth_result_cannot_settle_changed_args_owner_or_unknown_dispatch() {
    for mutation in ["different_args", "old_owner", "unknown"] {
        sixth_read("effect_observed", mutation).await;
    }
}

#[tokio::test]
async fn parent_steer_and_cursor_during_worker_mailbox_cache_miss() {
    use std::cell::Cell;
    use std::sync::mpsc;
    let home = tempdir().unwrap();
    let ws = tempdir().unwrap();
    fs::write(ws.path().join("readme.md"), "readme").unwrap();
    let host = NativeProjectHost::new(home.path(), "test", Some(2)).unwrap();
    let (entry, profile) = host.bind_workspace(ws.path(), Some("Mailbox")).unwrap();
    let workspace = entry.workspace_id;
    let parent = profile.agent_conversation_id.unwrap();
    host.ensure_lease(&workspace).unwrap();
    let cancel = CancellationToken::new();
    host.recover_workspace_barrier(&workspace, &cancel)
        .await
        .unwrap();
    let session = spawn_autonomy_fixture(&host, &workspace, &parent, ws.path());
    host.supervisor().promote_queued(&workspace, true).unwrap();
    let mailbox = session.conversation_id.clone();
    let gate = Rc::new(Cell::new(0));
    let stage = Rc::clone(&gate);
    let path = home.path().to_owned();
    let parent_id = parent.clone();
    let (view, opened) = mpsc::channel();
    let (started, reading) = mpsc::channel();
    let _probe = ConversationStore::fixture_sample_hook(move |id, phase| {
        if id != mailbox {
            return;
        }
        let ordinal = match (stage.get(), phase) {
            (1, "before_index") => 1,
            (2, "index_scan") => 2,
            _ => return,
        };
        stage.set(ordinal + 1);
        let store = ConversationStore::new(&path);
        let snapshot = store
            .read_committed(&parent_id, None, 8 * 1024 * 1024)
            .unwrap();
        store.commit_message(&snapshot, &json!({"id":format!("parent-turn-{ordinal}"),"role":"assistant","kind":"agent_activity","content":"Recorded progress"}), "2026-12-03T00:00:00Z", None).unwrap();
        if ordinal == 2 {
            view.send(()).unwrap();
            reading.recv_timeout(Duration::from_secs(10)).unwrap();
        }
    });
    let path = home.path().to_owned();
    let session_id = session.session_id.clone();
    let bot = workspace.clone();
    let reader = std::thread::spawn(move || {
        opened.recv_timeout(Duration::from_secs(30)).unwrap();
        started.send(()).unwrap();
        let page = peer_project_agent::get_session_projected(&path, &session_id, None).unwrap();
        assert!(page.is_object());
        let directory = peer_project_agent::BotDirectory::new(&path);
        let receipt = directory.mark_read_bot(&bot).unwrap();
        assert_eq!(
            directory.read_cursor_record(&bot),
            Some((receipt.at, receipt.message_id))
        );
    });
    let reached = Arc::new(tokio::sync::Notify::new());
    let waiting = Arc::clone(&reached);
    let (release, resume) = mpsc::channel();
    let mut requests: Vec<ScriptHandler> = (0..4)
        .map(|i| {
            let name = format!("evidence-{i}.txt");
            fs::write(ws.path().join(&name), format!("file {i}")).unwrap();
            Box::new(move |_: &Value| {
                sse_tool_call(&format!("read-{i}"), "read_file", &json!({"path":name}))
            }) as ScriptHandler
        })
        .collect();
    requests.extend([
        Box::new(|_: &Value| sse_tool_call("notice","notify_parent",&json!({"kind":"advisory_blocker","summary":"Check the readme","needsParentAction":true}))) as ScriptHandler,
        Box::new(move |req: &Value| {
            assert!(last_tool_result_json(req).unwrap().to_string().contains("\"ended\":false"));
            waiting.notify_one();
            resume.recv_timeout(Duration::from_secs(15)).unwrap();
            sse_tool_call("last-read","read_file",&json!({"path":"readme.md"}))
        }),
        Box::new(|req: &Value| {
            assert!(req["messages"].to_string().contains("Check the final readme"));
            sse_text("Checked the final readme.")
        }),
    ]);
    let worker = start_mock_server(requests);
    let target = session.session_id.clone();
    let parent_model = start_mock_server(vec![
        Box::new(|_| {
            sse_tool_call(
                "pack",
                "activate_skill_pack",
                &json!({"pack":"session_ops"}),
            )
        }),
        Box::new(move |_| {
            sse_tool_call(
                "steer",
                "message_session",
                &json!({"sessionId":target,"intent":"amend","text":"Check the final readme"}),
            )
        }),
        Box::new(|req| {
            assert!(latest_autonomy_tool_result(req).contains(r#""ok":true"#));
            sse_text("NO_REPLY")
        }),
    ]);
    let worker_model =
        mock_model_with_deadline(&worker.endpoint, Wire::Chat, Duration::from_secs(30));
    let bot_model = mock_model(&parent_model.endpoint);
    let mut permission = AutoAllowPermission;
    let work = host.run_promoted_session(
        &workspace,
        &session.session_id,
        &worker_model,
        None,
        &mut permission,
        12,
        &cancel,
    );
    let steer = async {
        tokio::time::timeout(Duration::from_secs(15), reached.notified())
            .await
            .unwrap();
        let plan = host.supervisor().read_plan(&session.plan_id).unwrap();
        let cid = plan["delegationOrigin"]["workerConversationId"]
            .as_str()
            .unwrap();
        let before = host.conversations().read_execution_history(cid).unwrap();
        peer_project_agent::get_session_projected(home.path(), &session.session_id, None).unwrap();
        host.directory().mark_read_bot(&workspace).unwrap();
        assert_eq!(
            host.conversations()
                .read_execution_history(cid)
                .unwrap()
                .source_revision,
            before.source_revision
        );
        host.tick_foreground(&workspace, &bot_model, json!({}), &cancel)
            .await
            .unwrap();
        gate.set(1);
        release.send(()).unwrap();
    };
    let (done, ()) =
        tokio::time::timeout(Duration::from_secs(19), async { tokio::join!(work, steer) })
            .await
            .expect("six calls and the parent steer must settle within the fixture deadline");
    assert_eq!(done.unwrap().status, "completed");
    assert_eq!(gate.get(), 3);
    reader.join().unwrap();
    let plan = host.supervisor().read_plan(&session.plan_id).unwrap();
    let cid = plan["delegationOrigin"]["workerConversationId"]
        .as_str()
        .unwrap();
    let rows = host
        .conversations()
        .read_execution_history(cid)
        .unwrap()
        .history
        .messages;
    assert_eq!(
        rows.iter()
            .filter(|row| row["followUpEpoch"] == 0 && row["steerSeq"] == 1)
            .count(),
        1
    );
    let tools: Vec<_> = rows
        .iter()
        .flat_map(|m| m["segments"].as_array().into_iter().flatten())
        .filter(|s| s["type"] == "tool-call")
        .collect();
    assert_eq!(tools.len(), 6);
    let evidence = ToolProvenance::new(home.path())
        .list_for_conversation(cid, None)
        .unwrap();
    let page =
        peer_project_agent::get_session_projected(home.path(), &session.session_id, Some("report"))
            .unwrap();
    let refs = page["report"]["evidenceRefs"].as_array().unwrap();
    for segment in tools {
        assert_eq!(segment["result"]["status"], "success");
        let reference = format!("tool-result://{}", segment["toolCallId"].as_str().unwrap());
        assert!(
            refs.iter().any(|r| r == &reference),
            "missing report reference {reference}"
        );
        assert_eq!(
            evidence
                .iter()
                .filter(|row| row["toolCallId"] == segment["toolCallId"]
                    && row["evidenceRef"]
                        == format!("tool-result://{}", segment["toolCallId"].as_str().unwrap()))
                .count(),
            1
        );
    }
    let parent_rows = host
        .conversations()
        .read_execution_history(&parent)
        .unwrap()
        .history
        .messages;
    for i in 1..=2 {
        assert_eq!(
            parent_rows
                .iter()
                .filter(|m| m["id"] == format!("parent-turn-{i}"))
                .count(),
            1
        );
    }
    host.close();
}

#[tokio::test]
async fn loop_and_cleanup_failures_keep_phase_codes_one_bill_and_current_generation() {
    use peer_runtime::capability::CapabilityError;
    for (second, change) in [
        ("permission_denied", "none"),
        ("native_execution_stop_unproven", "none"),
        ("native_execution_stop_unproven", "cancel"),
        ("native_execution_stop_unproven", "generation"),
    ] {
        let home = tempdir().unwrap();
        let ws = tempdir().unwrap();
        fs::write(ws.path().join("readme.md"), "fixture").unwrap();
        let host = Rc::new(NativeProjectHost::new(home.path(), "test", Some(2)).unwrap());
        let (entry, profile) = host.bind_workspace(ws.path(), Some("Billing")).unwrap();
        let workspace = entry.workspace_id;
        let cancel = CancellationToken::new();
        host.ensure_lease(&workspace).unwrap();
        host.recover_workspace_barrier(&workspace, &cancel)
            .await
            .unwrap();
        let session = spawn_autonomy_fixture(
            &host,
            &workspace,
            profile.agent_conversation_id.as_deref().unwrap(),
            ws.path(),
        );
        host.supervisor().promote_queued(&workspace, true).unwrap();
        let server = start_mock_server(vec![Box::new(|_| sse_text("Checked."))]);
        let ws_id = workspace.clone();
        let target = session.session_id.clone();
        let plan_path = home
            .path()
            .join("goal-plans")
            .join(format!("{}.json", session.plan_id));
        let ctl = Rc::clone(&host);
        let _hook = execution_fixture::install(move |stage, _, _, _| {
            if stage == "loop_finished" {
                return Err(CapabilityError("permission_denied"));
            }
            if stage == "cleanup" {
                match change {
                    "cancel" => {
                        ctl.supervisor()
                            .control_session(&ws_id, &target, "cancel", "fixture request", true)
                            .unwrap();
                    }
                    "generation" => {
                        let mut next: Value =
                            serde_json::from_slice(&fs::read(&plan_path).unwrap()).unwrap();
                        next["delegationOrigin"]["followUpEpoch"] = json!(1);
                        next["delegationOrigin"]["executionGeneration"] =
                            json!("replacement-owner");
                        fs::write(&plan_path, next.to_string()).unwrap();
                    }
                    _ => {}
                }
                return Err(CapabilityError(second));
            }
            Ok(())
        });
        let episode = host
            .run_promoted_session(
                &workspace,
                &session.session_id,
                &mock_model(&server.endpoint),
                None,
                &mut AutoAllowPermission,
                8,
                &cancel,
            )
            .await;
        let plan = host.supervisor().read_plan(&session.plan_id).unwrap();
        let cid = plan["delegationOrigin"]["workerConversationId"]
            .as_str()
            .unwrap();
        let row = host
            .conversations()
            .read_metadata(cid)
            .unwrap()
            .metadata
            .unwrap();
        // Facts stay free of accounting writes even when the independent
        // consumer has already published the per-conversation total.
        let facts = host.conversations().read_index_snapshot().unwrap();
        let stored = facts.metadata(cid).unwrap();
        assert!(stored["lifetimeUsage"].is_null());
        assert!(stored["runtimeTurnCount"].is_null());
        if row["runtimeTurnCount"].is_null() {
            assert!(row["lifetimeUsage"].is_null());
        } else {
            assert_eq!(row["runtimeTurnCount"], 1);
            assert_eq!(row["lifetimeUsage"]["inputTokens"], 15);
            assert_eq!(row["lifetimeUsage"]["outputTokens"], 4);
        }
        let ledger: Vec<Value> = pending::pending_rows(home.path())
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(ledger.len(), 1);
        assert_eq!(ledger[0]["totalTokens"], 19);
        assert_eq!(ledger[0]["inputTokens"], 15);
        assert_eq!(ledger[0]["outputTokens"], 4);
        match change {
            "cancel" => assert_eq!(
                plan["delegationOrigin"]["terminalEvent"]["payload"]["status"],
                "cancelled"
            ),
            "generation" => {
                assert_eq!(episode.err().unwrap().code, "session_state_changed");
                assert!(plan["delegationOrigin"]["terminalEvent"].is_null());
                assert_eq!(
                    plan["delegationOrigin"]["executionGeneration"],
                    "replacement-owner"
                );
            }
            _ => {
                let outcome = episode.unwrap();
                assert_eq!(outcome.status, "failed");
                let phases = format!("loop=permission_denied cleanup={second}");
                assert!(outcome.failure_detail.unwrap().contains(&phases));
                assert!(
                    plan["failure"]["message"]
                        .as_str()
                        .unwrap()
                        .contains(&phases)
                );
            }
        }
        host.close();
    }
}

#[tokio::test]
async fn resumed_checkpoint_rebuilds_legacy_handoff_and_consumes_only_current_pending_steer() {
    let home = tempdir().unwrap();
    let ws = tempdir().unwrap();
    fs::write(ws.path().join("readme.md"), "fixture").unwrap();
    let host = NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
    let (entry, profile) = host.bind_workspace(ws.path(), Some("Resume")).unwrap();
    let scope = &entry.workspace_id;
    let cancel = CancellationToken::new();
    host.ensure_lease(scope).unwrap();
    host.recover_workspace_barrier(scope, &cancel)
        .await
        .unwrap();
    let session = spawn_autonomy_fixture(
        &host,
        scope,
        profile.agent_conversation_id.as_deref().unwrap(),
        ws.path(),
    );
    let supervisor = host.supervisor();
    supervisor.promote_queued(scope, true).unwrap();
    let worker = start_mock_server(vec![
        Box::new(|_| sse_text("Initial checkpoint.")),
        Box::new(|req| {
            let messages = req["messages"].as_array().unwrap();
            let system = messages
                .iter()
                .filter(|m| m["role"] == "system")
                .map(|m| m["content"].to_string())
                .collect::<String>();
            for proof in ["tool-result://legacy-proof", "tool-result://pending-proof"] {
                assert_eq!(system.matches(proof).count(), 1);
                assert!(
                    !messages
                        .iter()
                        .filter(|m| m["role"] == "user")
                        .any(|m| m["content"].to_string().contains(proof))
                );
            }
            assert!(!system.contains("obsolete-proof"));
            sse_text("Resumed from the recorded effects.")
        }),
    ]);
    let model = mock_model(&worker.endpoint);
    host.run_promoted_session(
        scope,
        &session.session_id,
        &model,
        None,
        &mut AutoAllowPermission,
        8,
        &cancel,
    )
    .await
    .unwrap();
    let resumed = supervisor
        .message_session_full(peer_project_agent::MessageSessionRequest {
            workspace_id: scope,
            session_id: &session.session_id,
            text: "Finish the review.",
            intent: "followup",
            expected_epoch: Some(0),
            anchor_message_ids: vec![],
            worker_model_selection: Some(
                json!({"providerName":"openai","modelId":"mock-e2e-model"}),
            ),
            holds_lease: true,
        })
        .unwrap();
    assert_eq!(resumed.delivery, "resumed_followup");
    let mailbox = &session.conversation_id;
    let worker_id = &resumed.conversation_id;
    let store = host.conversations();
    let at = "2026-12-03T12:00:00Z";
    let correction = |seq, epoch, content: &str| json!({"id":format!("worker-input-{mailbox}-{seq}"),"role":"user","kind":"user_correction","steerSeq":seq,"followUpEpoch":epoch,"createdAt":at,"content":content});
    let facts = |id| json!({"git":{"repository":false},"settled":[{"tool":"list_files","status":"success","path":".","evidenceRef":format!("tool-result://{id}")}]});
    let consumed = correction(1, 1, "Inspect the recorded checkout.");
    store
        .append_message_idempotent(worker_id, &consumed, at, None)
        .unwrap();
    let mut legacy = consumed.clone();
    legacy["content"] = json!(format!(
        "{}\n\nHost handoff facts from the direct turn. Reference these settled effects and execute only the remaining work. {}",
        consumed["content"].as_str().unwrap(),
        facts("legacy-proof")
    ));
    store
        .append_message_idempotent(mailbox, &legacy, at, None)
        .unwrap();
    let mut pending = correction(2, 1, "Inspect the remaining files.");
    pending["directHandoff"] = facts("pending-proof");
    store
        .append_message_idempotent(mailbox, &pending, at, None)
        .unwrap();
    let mut old = correction(99, 0, "Earlier correction.");
    old["directHandoff"] = facts("obsolete-proof");
    store
        .append_message_idempotent(worker_id, &old, at, None)
        .unwrap();
    let mut plan = supervisor.read_plan(&session.plan_id).unwrap();
    plan["delegationOrigin"]["pendingSteerEpoch"] = json!(1);
    plan["delegationOrigin"]["pendingSteerSeq"] = json!(2);
    supervisor.save_plan_json(&plan).unwrap();
    supervisor.promote_queued(scope, true).unwrap();
    let run = host
        .run_promoted_session(
            scope,
            &session.session_id,
            &model,
            None,
            &mut AutoAllowPermission,
            8,
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(run.status, "completed");
    let rows = store
        .read_execution_history(worker_id)
        .unwrap()
        .history
        .messages;
    for seq in [1, 2] {
        let messages: Vec<_> = rows
            .iter()
            .filter(|r| r["followUpEpoch"] == 1 && r["steerSeq"] == seq)
            .collect();
        assert_eq!(messages.len(), 1);
        assert!(messages[0].get("directHandoff").is_none());
    }
    assert!(
        store
            .read_execution_history(mailbox)
            .unwrap()
            .history
            .messages
            .contains(&legacy)
    );
    host.close();
}

use crate::pending;
