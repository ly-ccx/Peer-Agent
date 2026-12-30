use crate::{NativeProjectHost, TurnEndKind, test_model::*};
use peer_runtime::CancellationToken;
use serde_json::json;
use std::{
    fs,
    sync::{Arc, Mutex},
};
use tempfile::tempdir;

fn visible(host: &NativeProjectHost, ws: &str) -> Vec<serde_json::Value> {
    host.directory()
        .read_interactions(ws, 100, None)
        .unwrap()
        .messages
}

fn anchor(host: &NativeProjectHost, id: &str) -> String {
    let db = rusqlite::Connection::open(host.data_home().join(peer_store::matter::MATTER_DATABASE))
        .unwrap();
    db.query_row(
        "SELECT input_ref FROM input_admissions WHERE input_id=?",
        [id],
        |r| r.get(0),
    )
    .unwrap()
}

fn delegated(
    host: &NativeProjectHost,
    ws: &str,
    parent: &str,
    root: &std::path::Path,
    answered: bool,
) -> crate::WorkSessionSummary {
    use peer_store::matter::v10 as db;
    let profile = host.profiles().read(ws).unwrap();
    let bot = profile.registration_id.unwrap();
    host.submit_user_input(ws, "auto-input", "Check the project readme.", None)
        .unwrap();
    let mut k = db::MatterKernelV10::open_live(host.data_home()).unwrap();
    let main = crate::vnext::projection::Main {
        workspace: ws,
        bot: &bot,
        logical: parent,
    };
    let fence = crate::vnext::actions::acquire_fence(host, &mut k, main, None).unwrap();
    let op = |key| db::Operation { key, fence };
    let mut claim = k
        .claim_next_due_input(op("claim"), parent, fence.now + 90000)
        .unwrap()
        .unwrap();
    let child = spawn_readme_at_anchor(
        host,
        ws,
        parent,
        root,
        false,
        claim.input_ref.clone(),
        &claim.input_id,
    );
    if answered {
        k.transition_attempt(
            op("run"),
            &claim.attempt_id,
            claim.version,
            db::Transition::Running("first-turn"),
        )
        .unwrap();
        claim.version += 1;
        k.commit_turn_answer(op("answer"), &bot, parent, &claim, "已安排后台处理。")
            .unwrap();
    } else {
        use peer_protocol::projection::{CauseCode, FailureFacts, FailureStage};
        let failed = crate::host::bind_attempt_failure(
            FailureFacts::new(FailureStage::ModelLoad, CauseCode::PreparationTimeout),
            &claim.attempt_id,
        );
        k.transition_attempt(
            op("failed"),
            &claim.attempt_id,
            claim.version,
            db::Transition::Failed(&failed),
        )
        .unwrap();
    }
    while k
        .commit_next_timeline_item(fence, parent)
        .unwrap()
        .is_some()
    {}
    child
}
#[tokio::test]
async fn natural_user_reply_commits_agent_reply_with_auto_sources_and_interactive_evidence() {
    let home = tempdir().unwrap();
    seed_injected_model(home.path());
    let ws = tempdir().unwrap();
    fs::write(ws.path().join("README.md"), "# Demo").unwrap();
    fs::write(
        home.path().join("settings.json"),
        json!({ "schemaVersion": 3, "projectAgent": { "shell": "bots", "interactiveResults": true } }).to_string(),
    ).unwrap();
    let host = NativeProjectHost::new_for_surface(
        home.path(),
        peer_protocol::HostSurface::Desktop,
        "test",
        Some(1),
    )
    .unwrap();
    host.set_interactive_bridge(Some(Arc::new(StubBridge)));
    let (entry, _) = host.bind_workspace(ws.path(), Some("Natural")).unwrap();
    let id = "natural-with-card";
    host.submit_user_input(
        &entry.workspace_id,
        id,
        "Inspect the README and prepare a card.\nDo not create a Matter.",
        None,
    )
    .unwrap();
    let evidence = Arc::new(Mutex::new(String::new()));
    let issued_evidence = Arc::clone(&evidence);
    let server = start_mock_server(vec![
        Box::new(|_| spawn_readme_for_natural_reply()),
        Box::new(|req| {
            assert!(extract_spawned_session_id(req).is_some());
            sse_tool_call(
                "direct-card",
                "publish_interactive_result",
                &json!({
                    "publication": {"kind": "create"},
                    "title": "Readme overview",
                    "textFallback": "The README is being reviewed.",
                    "program": "$status=\"all\"\nroot=Col([Title(\"Readme overview\")])",
                    "inputs": [{"bindingId": "rows", "source": {"kind": "model-data", "value": [{"id": "a"}]}}]
                }),
            )
        }),
        Box::new(move |req| {
            let result = last_tool_result_json(req).unwrap();
            assert_eq!(result["publicationStatus"], "published");
            *issued_evidence.lock().unwrap() = result["artifactRef"].as_str().unwrap().to_owned();
            sse_text("The overview is below. I’ll share the findings when the review is ready.")
        }),
    ]);
    let tick = host
        .tick_foreground(
            &entry.workspace_id,
            &mock_model(&server.endpoint),
            json!({}),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    let turn = tick.last_turn.unwrap();
    assert!(matches!(turn.end, TurnEndKind::ReplyCommitted { .. }));
    let reply = host
        .find_reply_for_input(&entry.workspace_id, id)
        .unwrap()
        .unwrap();
    assert_eq!(reply["kind"], "agent_reply");
    assert_eq!(reply["replyTo"], json!([anchor(&host, id)]));
    assert_eq!(reply["sources"], json!(turn.spawned_session_ids));
    assert_eq!(
        reply["meta"]["sessionStates"][0]["sessionId"],
        turn.spawned_session_ids[0]
    );
    assert_eq!(reply["meta"]["sessionStates"][0]["status"], "queued");
    let artifact = evidence.lock().unwrap().clone();
    assert!(artifact.starts_with("interactive-result://"));
    assert_eq!(reply["meta"]["evidenceRefs"][0], artifact);
    assert_eq!(turn.tool_calls, 2);
    assert_eq!(server.requests.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn wake_turn_no_reply_settles_quietly_without_persisting_agent_reply() {
    for text in ["NO_REPLY", "**NO_REPLY**."] {
        let home = tempdir().unwrap();
        seed_injected_model(home.path());
        let ws = tempdir().unwrap();
        let host = NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host.bind_workspace(ws.path(), Some("Quiet")).unwrap();
        let workspace = &entry.workspace_id;
        let cursor = host.inbox().read_cursor(workspace).seq;
        host.inbox()
            .append(
                workspace,
                &[json!({"eventId": "quiet", "kind": "objective_signal"})],
            )
            .unwrap();
        let server = start_mock_server(vec![Box::new(move |_| sse_text(text))]);
        let tick = host
            .tick_foreground(
                workspace,
                &mock_model(&server.endpoint),
                json!({}),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(tick.wake_turns_run, 1);
        let turn = tick.last_turn.unwrap();
        assert_eq!(
            turn.end,
            TurnEndKind::QuietSettled {
                reason: "no_reply_marker".into()
            }
        );
        assert_eq!(host.inbox().read_cursor(workspace).seq, cursor + 1);
        let messages = visible(&host, &profile.workspace_id);
        assert!(!messages.iter().any(|msg| msg["kind"] == "agent_reply"));
        assert_eq!(server.requests.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn user_turn_pure_no_reply_without_work_triggers_repair_and_never_drops_user_message() {
    for repaired in [true, false] {
        let home = tempdir().unwrap();
        seed_injected_model(home.path());
        let ws = tempdir().unwrap();
        let host = NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host.bind_workspace(ws.path(), Some("Repair")).unwrap();
        let id = "direct-question";
        host.submit_user_input(&entry.workspace_id, id, "How is the project doing?", None)
            .unwrap();
        let server = start_mock_server(vec![
            Box::new(|_| sse_text("NO_REPLY")),
            Box::new(move |req| {
                assert!(req["messages"].as_array().unwrap().iter().any(|message| {
                    message["content"]
                        .as_str()
                        .is_some_and(|text| text.contains("This is a direct user message"))
                }));
                sse_text(if repaired {
                    "The project is ready."
                } else {
                    "NO_REPLY"
                })
            }),
        ]);
        let tick = host
            .tick_foreground(
                &entry.workspace_id,
                &mock_model(&server.endpoint),
                json!({}),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        let turn = tick.last_turn.unwrap();
        let messages = visible(&host, &profile.workspace_id);
        assert!(messages.iter().any(|msg| msg["id"] == anchor(&host, id)));
        if repaired {
            assert!(matches!(turn.end, TurnEndKind::ReplyCommitted { .. }));
            assert!(messages.iter().any(
                |msg| msg["kind"] == "agent_reply" && msg["content"] == "The project is ready."
            ));
        } else {
            assert_eq!(
                turn.end,
                TurnEndKind::Failed {
                    code: "empty_model_response".into()
                }
            );
            assert!(!messages.iter().any(|msg| msg["kind"] == "agent_reply"));
            let ws = &entry.workspace_id;
            assert!(!host.inputs().has_pending(ws));
            assert_eq!(
                messages.iter().find(|m| m["inputId"] == id).unwrap()["content"],
                "How is the project doing?"
            );
            let retry = start_mock_server(vec![Box::new(|_| sse_text("Recovered answer."))]);
            let model = mock_model(&retry.endpoint);
            let cancel = CancellationToken::new();
            let idle = host
                .tick_foreground(ws, &model, json!({}), &cancel)
                .await
                .unwrap();
            assert_eq!(idle.bot_turns_run, 0);
            assert!(retry.requests.lock().unwrap().is_empty());
            // Both the original dispatch and its one permitted repair reached
            // the model. ADR 177 forbids replay via a generic turn retry.
            assert!(host.holds_lease(ws));
            assert!(host.retry_turn(ws, &turn.turn_id).is_err());
            assert!(!host.inputs().has_pending(ws));
            assert!(retry.requests.lock().unwrap().is_empty());
            let next = "new-question";
            host.submit_user_input(ws, next, "What changed since then?", None)
                .unwrap();
            assert!(host.inputs().has_pending(ws));
            let recovered = host
                .tick_foreground(ws, &model, json!({}), &cancel)
                .await
                .unwrap();
            assert_ne!(recovered.last_turn.unwrap().turn_id, turn.turn_id);
            assert_eq!(
                host.find_reply_for_input(ws, next).unwrap().unwrap()["content"],
                "Recovered answer."
            );
            assert!(host.find_reply_for_input(ws, id).unwrap().is_none());
            assert_eq!(
                visible(&host, ws)
                    .iter()
                    .filter(|m| m["inputId"] == id && m["content"] == "How is the project doing?")
                    .count(),
                1
            );
            assert!(!host.inputs().has_pending(ws));
            assert_eq!(retry.requests.lock().unwrap().len(), 1);
        }
        assert_eq!(server.requests.lock().unwrap().len(), 2);
    }
}

#[tokio::test]
async fn user_turn_no_reply_after_spawn_synthesizes_natural_ack() {
    let home = tempdir().unwrap();
    seed_injected_model(home.path());
    let ws = tempdir().unwrap();
    fs::write(ws.path().join("README.md"), "# Demo").unwrap();
    let host = NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
    let (entry, _) = host.bind_workspace(ws.path(), Some("Ack")).unwrap();
    let id = "quiet-after-spawn";
    host.submit_user_input(
        &entry.workspace_id,
        id,
        "请检查 README 并汇报\n无需立单",
        None,
    )
    .unwrap();
    let server = start_mock_server(vec![
        Box::new(|_| spawn_readme_for_natural_reply()),
        Box::new(|req| {
            assert!(extract_spawned_session_id(req).is_some());
            sse_text("NO_REPLY")
        }),
    ]);
    let tick = host
        .tick_foreground(
            &entry.workspace_id,
            &mock_model(&server.endpoint),
            json!({}),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    let turn = tick.last_turn.unwrap();
    assert!(matches!(turn.end, TurnEndKind::ReplyCommitted { .. }));
    let reply = host
        .find_reply_for_input(&entry.workspace_id, id)
        .unwrap()
        .unwrap();
    assert_eq!(reply["content"], "已安排后台处理，有结果我第一时间告诉你。");
    assert_eq!(reply["sources"], json!(turn.spawned_session_ids));
    assert_eq!(server.requests.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn memory_policy_change_preserves_dispatch_receipt_and_delivers_one_result() {
    let home = tempdir().unwrap();
    seed_injected_model(home.path());
    let ws = tempdir().unwrap();
    fs::write(ws.path().join("README.md"), "# Demo").unwrap();
    let host = NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
    let (entry, profile) = host.bind_workspace(ws.path(), Some("Readme")).unwrap();
    let workspace = &entry.workspace_id;
    assert!(host.logical_main(&profile).is_ok());
    let input = "readme-once";

    host.submit_user_input(
        workspace,
        input,
        "Inspect the README.\nDo not create a Matter.",
        None,
    )
    .unwrap();

    let settings = home.path().join("settings.json");
    let disable_memory = std::sync::Once::new();
    host.runner()
        .set_activity_listener(Some(Arc::new(move |activity, _| {
            if activity
                .segments
                .iter()
                .any(|segment| segment["name"] == "spawn_session" && segment["status"] == "done")
            {
                disable_memory.call_once(|| {
                    fs::write(&settings, r#"{"memory":{"enabled":false}}"#).unwrap();
                });
            }
        })));
    let server = start_mock_server(vec![
        Box::new(|req| {
            assert!(
                req["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|tool| { tool["function"]["name"] == "memory_search" })
            );
            spawn_readme_for_natural_reply()
        }),
        Box::new(|req| {
            if extract_spawned_session_id(req).is_none() {
                return spawn_readme_for_natural_reply();
            }
            sse_text("I’ll share the result when the review is ready.")
        }),
        Box::new(|req| {
            if extract_spawned_session_id(req).is_some() {
                return sse_text("I’ll share the result when the review is ready.");
            }
            sse_text("The README exists.")
        }),
    ]);
    let model = mock_model(&server.endpoint);
    let cancel = CancellationToken::new();
    let tick = host
        .tick_foreground(workspace, &model, json!({}), &cancel)
        .await
        .unwrap();
    assert_eq!(tick.bot_turns_run, 1);
    assert!(!host.inputs().has_pending(workspace));
    let anchor = anchor(&host, input);
    assert!(visible(&host, workspace).iter().any(|m| m["id"] == anchor));
    let sessions = host.supervisor().list_sessions(workspace);
    assert_eq!(sessions.len(), 1, "one child per replayed dispatch");
    let [child] = sessions.as_slice() else {
        unreachable!()
    };
    assert_eq!(child.anchor_message_ids, std::slice::from_ref(&anchor));
    assert_eq!(
        tick.promoted_session_ids,
        std::slice::from_ref(&child.session_id)
    );
    assert_eq!(tick.last_turn.unwrap().tool_calls, 1);
    {
        let requests = server.requests.lock().unwrap();
        let follow_up = &requests[1];
        assert!(
            !follow_up["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| { tool["function"]["name"] == "memory_search" })
        );
        let messages = follow_up["messages"].as_array().unwrap();
        let tail = messages.last().unwrap();
        assert_eq!(tail["role"], "user");
        assert!(
            tail["content"]
                .as_str()
                .unwrap()
                .starts_with("<state-delta>")
        );
        assert_ne!(requests[0]["messages"][0], messages[0]);
        assert_eq!(messages[messages.len() - 2]["role"], "tool");
        assert_eq!(
            messages[messages.len() - 3]["tool_calls"][0]["function"]["arguments"],
            "{}"
        );
        assert_eq!(
            extract_spawned_session_id(follow_up).as_deref(),
            Some(child.session_id.as_str())
        );
        assert!(!follow_up.to_string().contains("Read README.md"));
    }

    let worker = start_mock_server(vec![Box::new(|_| {
        sse_text("I confirmed the README exists.")
    })]);
    host.run_promoted_session(
        workspace,
        &child.session_id,
        &mock_model(&worker.endpoint),
        None,
        &mut AutoAllowPermission,
        8,
        &cancel,
    )
    .await
    .unwrap();
    let terminal = host.inbox().take_batch(workspace, i64::MAX, true).events;
    let ended: Vec<_> = terminal
        .iter()
        .filter(|event| event["kind"] == "session_ended")
        .collect();
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0]["sessionId"], child.session_id);
    let tick = host
        .tick_foreground(workspace, &model, json!({}), &cancel)
        .await
        .unwrap();
    assert_eq!((tick.bot_turns_run, tick.wake_turns_run), (0, 1));
    let tick = host
        .tick_foreground(workspace, &model, json!({}), &cancel)
        .await
        .unwrap();
    assert_eq!((tick.bot_turns_run, tick.wake_turns_run), (0, 0));
    let messages = visible(&host, workspace);
    let deliveries: Vec<_> = messages
        .iter()
        .filter(|row| row["kind"] == "agent_reply" && row["content"] == "The README exists.")
        .collect();
    assert_eq!(deliveries.len(), 1);
    assert_eq!(deliveries[0]["sources"], json!([child.session_id]));
    assert_eq!(server.requests.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn natural_user_retry_auto_cites_unreported_result_ready_session_for_anchor() {
    let home = tempdir().unwrap();
    seed_injected_model(home.path());
    let ws = tempdir().unwrap();
    fs::write(ws.path().join("readme.md"), "# Demo").unwrap();
    let host = NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
    let (entry, profile) = host.bind_workspace(ws.path(), Some("AutoCite")).unwrap();
    let ws_id = entry.workspace_id;
    let parent = host.logical_main(&profile).unwrap();
    host.ensure_lease(&ws_id).unwrap();

    // Create a completed `result_ready` session bound to `input-auto-input`, then requeue the
    // originating user input to simulate a retry turn before any wake reply cited that session.
    let child = delegated(&host, &ws_id, &parent, ws.path(), false);
    host.supervisor().promote_queued(&ws_id, true).unwrap();
    let worker = start_mock_server(vec![Box::new(|_| sse_text("README checked."))]);
    let cancel = CancellationToken::new();
    host.run_promoted_session(
        &ws_id,
        &child.session_id,
        &mock_model(&worker.endpoint),
        None,
        &mut AutoAllowPermission,
        8,
        &cancel,
    )
    .await
    .unwrap();
    assert_eq!(
        host.supervisor().list_sessions(&ws_id)[0].status,
        "result_ready"
    );
    let drained = host.inbox().take_batch(&ws_id, i64::MAX, true);
    let _ = host.inbox().commit_batch(&ws_id, drained.through_seq, true);
    assert!(host.retry_stopped_input(&ws_id, "auto-input").unwrap());

    let bot = start_mock_server(vec![Box::new(|_| {
        sse_text("I checked the README and it is present.")
    })]);
    let tick = host
        .tick_foreground(&ws_id, &mock_model(&bot.endpoint), json!({}), &cancel)
        .await
        .unwrap();
    assert_eq!(tick.bot_turns_run, 1);
    let turn = tick.last_turn.unwrap();
    assert!(matches!(turn.end, TurnEndKind::ReplyCommitted { .. }));
    let reply = host
        .find_reply_for_input(&ws_id, "auto-input")
        .unwrap()
        .unwrap();
    assert_eq!(reply["sources"], json!([child.session_id]));
    assert_eq!(
        host.supervisor().list_sessions(&ws_id)[0].status,
        "accepted"
    );
}

#[tokio::test]
async fn preempting_active_wake_yields_immediately_without_stop_card_or_advancing_inbox() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let home = tempdir().unwrap();
    seed_injected_model(home.path());
    crate::test_model::seed_injected_model(home.path());
    let ws = tempdir().unwrap();
    let host = Arc::new(NativeProjectHost::new(home.path(), "test", Some(1)).unwrap());
    let (entry, profile) = host.bind_workspace(ws.path(), Some("Preempt")).unwrap();
    let ws_id = entry.workspace_id;
    assert!(host.logical_main(&profile).is_ok());
    host.ensure_lease(&ws_id).unwrap();

    let cursor_before = host.inbox().read_cursor(&ws_id).seq;
    host.inbox()
        .append(
            &ws_id,
            &[json!({"eventId": "ev-slow-wake", "kind": "objective_signal"})],
        )
        .unwrap();

    // Start a mock HTTP server whose first connection stalls indefinitely so we can preempt
    // the background wake mid-flight while waiting on the model response.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let slow_endpoint = format!("http://{addr}/v1/chat/completions");
    let wake_started = Arc::new(tokio::sync::Notify::new());
    let wake_started_srv = Arc::clone(&wake_started);
    let release_slow = CancellationToken::new();
    let release_slow_srv = release_slow.clone();
    let srv = tokio::spawn(async move {
        if let Ok((mut socket, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            wake_started_srv.notify_one();
            release_slow_srv.cancelled().await;
            let _ = socket.shutdown().await;
        }
    });

    let cancel = CancellationToken::new();
    let local = tokio::task::LocalSet::new();
    let wake_tick = local
        .run_until(async {
            let host_wake = Arc::clone(&host);
            let ws_wake = ws_id.clone();
            let cancel_wake = cancel.clone();
            let wake_task = tokio::task::spawn_local(async move {
                host_wake
                    .tick_foreground(
                        &ws_wake,
                        &mock_model(&slow_endpoint),
                        json!({}),
                        &cancel_wake,
                    )
                    .await
                    .unwrap()
            });

            // Startup recovery and context assembly run before the request and compete with
            // the rest of the suite. Measure preemption separately after the provider is reached.
            tokio::time::timeout(std::time::Duration::from_secs(15), wake_started.notified())
                .await
                .expect("wake request should reach mock server");

            // Submit fresh user input and preempt the in-flight wake turn.
            host.submit_user_input(&ws_id, "preempt-u1", "立刻回答这个问题", None)
                .unwrap();
            assert!(
                host.preempt_active_wake(&ws_id),
                "active wake turn should be registered and preemptable"
            );

            tokio::time::timeout(std::time::Duration::from_secs(3), wake_task)
                .await
                .expect("preempted wake turn must exit promptly")
                .unwrap()
        })
        .await;
    release_slow.cancel();
    let _ = srv.await;

    assert_eq!(
        wake_tick.last_turn.as_ref().map(|t| &t.end),
        Some(&TurnEndKind::Preempted)
    );
    assert_eq!(
        host.inbox().read_cursor(&ws_id).seq,
        cursor_before,
        "preempted wake must preserve inbox cursor so deferred events run after user input"
    );
    assert!(host.failure_hold(&ws_id).is_none());

    let msgs_after_preempt = visible(&host, &ws_id);
    assert!(
        !msgs_after_preempt
            .iter()
            .any(|m| m["card"] == "agent_stopped"),
        "preempted background wake must never append an agent_stopped card"
    );

    // Next tick answers the fresh user input first, then drains the deferred wake cleanly.
    let fast_server = start_mock_server(vec![
        Box::new(|_| sse_text("马上给你回答。")),
        Box::new(|_| sse_text("NO_REPLY")),
    ]);
    let next_tick = host
        .tick_foreground(
            &ws_id,
            &mock_model(&fast_server.endpoint),
            json!({}),
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(next_tick.bot_turns_run, 1);
    assert_eq!(next_tick.wake_turns_run, 1);
    let reply = host
        .find_reply_for_input(&ws_id, "preempt-u1")
        .unwrap()
        .expect("user input must be replied to");
    assert_eq!(reply["content"], "马上给你回答。");
    assert_eq!(host.inbox().read_cursor(&ws_id).seq, cursor_before + 1);
}

#[tokio::test]
async fn natural_wake_report_for_user_task_is_not_swallowed_into_digest_under_low_proactivity() {
    let home = tempdir().unwrap();
    seed_injected_model(home.path());
    let ws = tempdir().unwrap();
    fs::write(ws.path().join("README.md"), "# Demo").unwrap();
    let host = NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
    let (entry, profile) = host.bind_workspace(ws.path(), Some("LowProact")).unwrap();
    let ws_id = entry.workspace_id;
    let parent = host.logical_main(&profile).unwrap();
    host.ensure_lease(&ws_id).unwrap();
    host.profiles().set_proactivity(&ws_id, "low").unwrap();

    let child = delegated(&host, &ws_id, &parent, ws.path(), true);
    host.supervisor().promote_queued(&ws_id, true).unwrap();
    let worker = start_mock_server(vec![Box::new(|_| sse_text("Task finished cleanly."))]);
    let cancel = CancellationToken::new();
    host.run_promoted_session(
        &ws_id,
        &child.session_id,
        &mock_model(&worker.endpoint),
        None,
        &mut AutoAllowPermission,
        8,
        &cancel,
    )
    .await
    .unwrap();

    let bot = start_mock_server(vec![Box::new(|_| sse_text("后台任务已完成，结果正常。"))]);
    let tick = host
        .tick_foreground(&ws_id, &mock_model(&bot.endpoint), json!({}), &cancel)
        .await
        .unwrap();
    assert_eq!(tick.wake_turns_run, 1);

    let messages = visible(&host, &ws_id);
    let report = messages
        .iter()
        .find(|m| m["kind"] == "agent_reply" && m["content"] == "后台任务已完成，结果正常。")
        .expect("user task wake report must be delivered immediately, not queued into digest");
    assert_eq!(report["meta"]["surfacing"], "message");
    assert_eq!(report["sources"], json!([child.session_id]));
    assert_eq!(host.digests().pending(&ws_id), 0);
}
