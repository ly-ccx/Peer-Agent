use crate::{NativeProjectHost, test_model::*};
use peer_runtime::CancellationToken;
use serde_json::json;
use std::time::Duration;
use tempfile::tempdir;

#[tokio::test]
async fn failure_hold_pauses_wake_drain_on_429_and_releases_on_user_input_or_expiry() {
    for user_trial in [true, false] {
        let home = tempdir().unwrap();
        seed_injected_model(home.path());
        let ws = tempdir().unwrap();
        let host = NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, _) = host.bind_workspace(ws.path(), Some("Limited")).unwrap();
        let ws_id = entry.workspace_id;
        host.inbox()
            .append(
                &ws_id,
                &[json!({"eventId":"quota-event", "kind":"objective_signal"})],
            )
            .unwrap();
        let mut script: Vec<HttpScriptHandler> = vec![Box::new(|_| {
            (
                429,
                "application/json\r\nRetry-After: 10",
                json!({"error":{"type":"rate_limit","message":"Try again later"}}).to_string(),
            )
        })];
        if user_trial {
            script.push(Box::new(|_| {
                (200, "text/event-stream", sse_text("I’m available again."))
            }))
        }
        script.push(Box::new(|_| {
            (200, "text/event-stream", sse_text("NO_REPLY"))
        }));
        let limited = start_http_mock_server(script);
        let cancel = CancellationToken::new();
        let original_seq = host.inbox().read_cursor(&ws_id).seq;
        let tick = host
            .tick_foreground(&ws_id, &mock_model(&limited.endpoint), json!({}), &cancel)
            .await
            .unwrap();
        assert_eq!(tick.wake_turns_run, 1);
        let hold = host.failure_hold(&ws_id).expect("429 activates a hold");
        assert_eq!(hold.reason, "usage_limit");
        assert_eq!(hold.consecutive_holds, 1);
        let now = crate::parse_iso_ms(&crate::now_iso()).unwrap();
        assert!(
            (0..=10_000).contains(&(hold.hold_until_ms - now)),
            "{hold:?}"
        );
        assert_eq!(host.inbox().read_cursor(&ws_id).seq, original_seq);

        let model = mock_model(&limited.endpoint);
        let skipped = host
            .tick_foreground(&ws_id, &model, json!({}), &cancel)
            .await
            .unwrap();
        assert_eq!(skipped.wake_turns_run, 0);
        assert_eq!(limited.requests.lock().unwrap().len(), 1);
        assert_eq!(host.inbox().read_cursor(&ws_id).seq, original_seq);
        if user_trial {
            host.submit_user_input(&ws_id, "recover-quota", "Are you available?", None)
                .unwrap();
        } else {
            let now = crate::parse_iso_ms(&crate::now_iso()).unwrap();
            tokio::time::sleep(Duration::from_millis(
                hold.hold_until_ms.saturating_sub(now).max(0) as u64 + 20,
            ))
            .await;
        }
        let tick = host
            .tick_foreground(&ws_id, &model, json!({}), &cancel)
            .await
            .unwrap();
        assert_eq!(tick.bot_turns_run, usize::from(user_trial));
        assert_eq!(tick.wake_turns_run, 1);
        assert!(host.failure_hold(&ws_id).is_none());
        assert_eq!(host.inbox().read_cursor(&ws_id).seq, original_seq + 1);
        assert_eq!(
            limited.requests.lock().unwrap().len(),
            2 + usize::from(user_trial)
        );
    }
}

#[tokio::test]
async fn circuit_open_activates_failure_hold_and_pauses_subsequent_wake_drain() {
    let home = tempdir().unwrap();
    seed_injected_model(home.path());
    let ws = tempdir().unwrap();
    let host = NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
    host.runner().set_retry_delays_ms(vec![]);
    let (entry, _) = host.bind_workspace(ws.path(), Some("CircuitHold")).unwrap();
    let ws_id = entry.workspace_id;
    host.inbox()
        .append(
            &ws_id,
            &[json!({"eventId":"trip-event", "kind":"objective_signal"})],
        )
        .unwrap();
    let original_seq = host.inbox().read_cursor(&ws_id).seq;
    let failing = start_http_mock_server(
        (0..5)
            .map(|_| {
                let handler: HttpScriptHandler = Box::new(|_: &serde_json::Value| {
                    (
                        503u16,
                        "application/json",
                        json!({"error":{"type":"server_error","code":"server_error","message":"unavailable"}})
                            .to_string(),
                    )
                });
                handler
            })
            .collect(),
    );
    let model = mock_model(&failing.endpoint);
    let cancel = CancellationToken::new();
    for _ in 1..=5 {
        let tick = host
            .tick_foreground(&ws_id, &model, json!({}), &cancel)
            .await
            .unwrap();
        assert_eq!(tick.wake_turns_run, 1);
    }
    let blocked = host
        .tick_foreground(&ws_id, &model, json!({}), &cancel)
        .await
        .unwrap();
    assert_eq!(blocked.wake_turns_run, 1);
    assert_eq!(
        blocked.last_turn.unwrap().end,
        crate::TurnEndKind::CircuitOpen
    );
    let hold = host
        .failure_hold(&ws_id)
        .expect("open circuit should activate circuit_open failure hold");
    assert_eq!(hold.reason, "circuit_open");
    assert_eq!(hold.consecutive_holds, 1);
    assert_eq!(host.inbox().read_cursor(&ws_id).seq, original_seq);

    let skipped = host
        .tick_foreground(&ws_id, &model, json!({}), &cancel)
        .await
        .unwrap();
    assert_eq!(skipped.wake_turns_run, 0);
    assert_eq!(failing.requests.lock().unwrap().len(), 5);
    let scope = crate::CircuitBreakerStore::new(home.path())
        .read(&ws_id)
        .provider_scopes
        .get("provider:openai")
        .cloned();
    assert_eq!(
        scope.expect("503 failures open the provider scope").status,
        "open"
    );
}

#[tokio::test]
async fn deterministic_http_400_does_not_open_the_provider_circuit() {
    let home = tempdir().unwrap();
    seed_injected_model(home.path());
    let ws = tempdir().unwrap();
    let host = NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
    host.runner().set_retry_delays_ms(vec![]);
    let (entry, _) = host.bind_workspace(ws.path(), Some("ClientError")).unwrap();
    let ws_id = entry.workspace_id;
    host.inbox()
        .append(
            &ws_id,
            &[json!({"eventId":"bad-request-event", "kind":"objective_signal"})],
        )
        .unwrap();
    let failing = start_http_mock_server(
        (0..6)
            .map(|_| {
                let handler: HttpScriptHandler = Box::new(|_: &serde_json::Value| {
                    (
                        400u16,
                        "application/json",
                        json!({"error":{
                            "type":"invalid_request_error",
                            "code":"invalid_request_error",
                            "param":"reasoning_effort",
                            "message":"Function tools with reasoning_effort are not supported"
                        }})
                        .to_string(),
                    )
                });
                handler
            })
            .collect(),
    );
    let model = mock_model(&failing.endpoint);
    let cancel = CancellationToken::new();
    for _ in 1..=6 {
        let tick = host
            .tick_foreground(&ws_id, &model, json!({}), &cancel)
            .await
            .unwrap();
        assert_eq!(tick.wake_turns_run, 1);
        assert_ne!(
            tick.last_turn.as_ref().map(|turn| &turn.end),
            Some(&crate::TurnEndKind::CircuitOpen)
        );
    }
    assert_eq!(failing.requests.lock().unwrap().len(), 6);
    let scope = crate::CircuitBreakerStore::new(home.path())
        .read(&ws_id)
        .provider_scopes
        .get("provider:openai")
        .cloned();
    assert!(
        scope.is_none() || scope.is_some_and(|item| item.status == "closed" && item.failures == 0)
    );
    assert!(host.failure_hold(&ws_id).is_none());
}

#[tokio::test]
async fn terminal_400_stops_the_foreground_tick_after_one_request() {
    let home = tempdir().unwrap();
    seed_injected_model(home.path());
    let ws = tempdir().unwrap();
    let host = NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
    host.runner().set_retry_delays_ms(vec![]);
    let (entry, _) = host.bind_workspace(ws.path(), Some("SameTick")).unwrap();
    let ws_id = entry.workspace_id;
    host.inbox()
        .append(
            &ws_id,
            &[json!({"eventId":"should-not-wake", "kind":"objective_signal"})],
        )
        .unwrap();
    host.submit_user_input(&ws_id, "old-input", "earlier question", None)
        .unwrap();
    host.submit_user_input(&ws_id, "new-input", "status", None)
        .unwrap();
    let failing = start_http_mock_server(vec![Box::new(|_| {
        (
            400u16,
            "application/json",
            json!({"error":{"type":"invalid_request_error","code":"invalid_request_error","param":"reasoning_effort"}})
                .to_string(),
        )
    })]);
    let cancel = CancellationToken::new();
    let tick = host
        .tick_foreground(&ws_id, &mock_model(&failing.endpoint), json!({}), &cancel)
        .await
        .unwrap();
    assert_eq!(failing.requests.lock().unwrap().len(), 1);
    assert_eq!(tick.bot_turns_run, 1);
    assert_eq!(tick.wake_turns_run, 0);
    assert!(
        tick.continue_user_inputs,
        "the next input needs a fresh tick"
    );
    assert!(matches!(
        tick.last_turn.unwrap().end,
        crate::TurnEndKind::Failed { .. }
    ));
    let db =
        rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE)).unwrap();
    assert!(db.prepare("SELECT 1 FROM turn_attempts WHERE input_id='new-input' AND attempt_kind='foreground' AND state='queued'").unwrap().exists([]).unwrap());
    assert!(
        host.input_failure_hold(&ws_id, &crate::matter::ConversationThreadTarget::MainChat)
            .is_none_or(|blocker| blocker.error_code != "MODEL_CIRCUIT_OPEN")
    );
    let scope = crate::CircuitBreakerStore::new(home.path())
        .read(&ws_id)
        .provider_scopes
        .get("provider:openai")
        .cloned();
    assert!(scope.is_none() || scope.is_some_and(|item| item.status == "closed"));
}

#[tokio::test]
async fn auth_held_matter_keeps_its_execution_slot_while_main_chat_completes() {
    use crate::{
        SubmitInputRequest,
        matter::{ConversationThreadTarget, MatterService},
    };
    let home = tempdir().unwrap();
    seed_injected_model(home.path());
    let workspace = tempdir().unwrap();
    let host = NativeProjectHost::new(home.path(), "test", None).unwrap();
    let (entry, _) = host
        .bind_workspace(workspace.path(), Some("Threads"))
        .unwrap();
    let ws = &entry.workspace_id;
    host.ensure_lease(ws).unwrap();
    let matter = MatterService::new(home.path()).create_user(
        ws, "create-test-matter",
        serde_json::from_value(json!({"title": "Held Matter", "goal": "Demonstrate scoped admission", "doneMeans": "The thread replies"})).unwrap(),
    ).unwrap();
    let matter_id = matter.receipt["matterId"].as_str().unwrap();
    let first = SubmitInputRequest {
        workspace_id: ws,
        input_id: "matter-first",
        surface: "desktop",
        text: "First Matter input",
        anchor_refs: vec![],
        quote_refs: vec![],
        task_refs: vec![],
        attachment_refs: vec![],
        attachments: vec![],
        answer_to: None,
        history_ref: None,
        history_snapshot_id: None,
        history_confirmed: None,
    };
    host.submit_matter_input(&first, matter_id).unwrap();
    let rejected = start_http_mock_server(vec![
        Box::new(|_| {
            (
                401,
                "application/json",
                json!({"error":{"message":"Wrong credentials"}}).to_string(),
            )
        }),
        Box::new(|_| (200, "text/event-stream", sse_text("Main chat completed"))),
        Box::new(|_| (200, "text/event-stream", sse_text("Matter recovered"))),
    ]);
    let cancel = CancellationToken::new();
    host.tick_foreground(ws, &mock_model(&rejected.endpoint), json!({}), &cancel)
        .await
        .unwrap();
    let db =
        rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE)).unwrap();
    let original = || {
        db.query_row("SELECT attempt_id,state,retryable FROM turn_attempts WHERE input_id='matter-first' AND parent_attempt_id IS NULL",[],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,bool>(2)?))).unwrap()
    };
    let held = original();
    assert_eq!(held.1, "failed");
    assert!(held.2);
    let through = host.inbox().read_cursor(ws).seq;
    host.submit_user_input(ws, "main-next", "?", None).unwrap();
    let model = mock_model(&rejected.endpoint);
    let tick = host
        .tick_foreground(ws, &model, json!({}), &cancel)
        .await
        .unwrap();
    assert_eq!(tick.bot_turns_run, 1);
    assert_eq!(
        host.find_reply_for_input(ws, "main-next").unwrap().unwrap()["content"],
        "Main chat completed"
    );
    assert_eq!(original(), held);
    assert_eq!(host.inbox().read_cursor(ws).seq, through);
    assert_eq!(
        host.retry_input_delivery(ws, &ConversationThreadTarget::Matter(matter_id.into()))
            .unwrap_err()
            .code,
        "UPGRADE_REQUIRED"
    );
    // A 401 is a dispatched request, not proof of non-dispatch. The old
    // generic retry must not create a child. A fresh owner input on that
    // Matter can probe the thread again (ADR 138, 177).
    assert!(host.holds_lease(ws));
    assert!(host.retry_stopped_input(ws, &held.0).is_err());
    assert_eq!(original(), held);
    assert_eq!(rejected.requests.lock().unwrap().len(), 2);
    let next = SubmitInputRequest {
        input_id: "matter-next",
        text: "New Matter input",
        ..first
    };
    host.submit_matter_input(&next, matter_id).unwrap();
    let tick = host
        .tick_foreground(ws, &model, json!({}), &cancel)
        .await
        .unwrap();
    assert_eq!(tick.bot_turns_run, 1);
    assert_eq!(
        host.find_reply_for_input(ws, "matter-next")
            .unwrap()
            .unwrap()["content"],
        "Matter recovered"
    );
    assert!(
        host.find_reply_for_input(ws, "matter-first")
            .unwrap()
            .is_none()
    );
    assert_eq!(original(), held);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM turn_attempts WHERE input_id='matter-first'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    let requests = rejected.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(
        !requests[2]["messages"]
            .to_string()
            .contains("Main chat completed")
    );
    assert_eq!(
        host.inputs()
            .diagnostic_snapshot(ws)
            .unwrap()
            .execution_depth,
        0
    );
}

#[tokio::test]
async fn delivery_requires_a_durable_recovery_barrier_for_the_current_lease() {
    let home = tempdir().unwrap();
    seed_injected_model(home.path());
    let project = tempdir().unwrap();
    let host = NativeProjectHost::new(home.path(), "test", None).unwrap();
    let (entry, _) = host
        .bind_workspace(project.path(), Some("Barrier"))
        .unwrap();
    let ws = &entry.workspace_id;
    host.ensure_lease(ws).unwrap();
    let cancel = CancellationToken::new();
    let diagnostic = host.recovery().diagnostic_file(ws).unwrap();
    std::fs::create_dir(&diagnostic).unwrap();
    assert!(host.recover_workspace_barrier(ws, &cancel).await.is_err());
    assert!(
        matches!(host.prepare_input_delivery(ws), Err(error) if error.code == "RECOVERY_REQUIRED")
    );
    std::fs::remove_dir(diagnostic).unwrap();
    host.recover_workspace_barrier(ws, &cancel).await.unwrap();
    assert!(host.prepare_input_delivery(ws).is_ok());

    let lease = home
        .path()
        .join("project-runtime")
        .join(ws)
        .join("host.lease");
    std::fs::remove_file(lease).unwrap();
    host.ensure_lease(ws).unwrap();
    assert!(
        matches!(host.prepare_input_delivery(ws), Err(error) if error.code == "RECOVERY_REQUIRED")
    );
    host.recover_workspace_barrier(ws, &cancel).await.unwrap();
    assert!(host.prepare_input_delivery(ws).is_ok());
}

#[tokio::test]
async fn account_config_contention_keeps_one_receipt_and_executes_the_saved_input_once() {
    let home = tempdir().unwrap();
    let project = tempdir().unwrap();
    seed_injected_model(home.path());
    let host = NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
    let (entry, profile) = host
        .bind_workspace(project.path(), Some("Contention"))
        .unwrap();
    let workspace = &entry.workspace_id;
    let conversation = host.logical_main(&profile).unwrap();
    host.submit_user_input(workspace, "saved-input", "Check the project", None)
        .unwrap();
    let lock = peer_store::ModelConfigStore::new(home.path())
        .begin(Duration::ZERO, None)
        .unwrap();
    let server = start_mock_server(vec![Box::new(|_| sse_text("The saved input ran."))]);
    let model = mock_model(&server.endpoint);
    let cancel = CancellationToken::new();
    let read_history = || {
        let page = host.directory().read_conversation(
            workspace,
            &crate::ReadConversationOptions {
                conversation_id: Some(conversation.clone()),
                ..Default::default()
            },
        );
        page["messages"].as_array().unwrap().clone()
    };
    for _ in 0..4 {
        let report = host
            .tick_foreground(workspace, &model, json!({}), &cancel)
            .await
            .unwrap();
        assert_eq!(report.bot_turns_run, 0);
    }
    assert!(server.requests.lock().unwrap().is_empty());
    let blocked = read_history();
    assert_eq!(
        blocked
            .iter()
            .filter(|row| row["meta"]["errorCode"] == "config_lock_busy"
                && row["meta"]["inputAdmissionHeld"] == true)
            .count(),
        1,
        "blocked rows: {blocked:?}"
    );
    assert!(!blocked.iter().any(|m| m["kind"] == "agent_turn"));
    lock.finish().unwrap();
    // No execution was claimed while the model configuration was locked.
    // The original queued attempt must resume without creating a retry.
    let db = rusqlite::Connection::open_with_flags(
        home.path().join(peer_store::matter::MATTER_DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let state: String = db
        .query_row(
            "SELECT state FROM turn_attempts WHERE input_id='saved-input'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(state, "queued");
    assert!(host.has_pending_work(workspace));
    let report = host
        .tick_foreground(workspace, &model, json!({}), &cancel)
        .await
        .unwrap();
    assert_eq!(report.bot_turns_run, 1);
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM turn_attempts WHERE input_id='saved-input'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    assert!(!host.has_pending_work(workspace));
    assert_eq!(server.requests.lock().unwrap().len(), 1);
    let history = read_history();
    assert_eq!(
        history
            .iter()
            .filter(|row| row["kind"] == "user_input")
            .count(),
        1
    );
    assert_eq!(
        history
            .iter()
            .filter(|row| row["meta"]["errorCode"] == "config_lock_busy"
                && row["meta"]["inputAdmissionHeld"] == true)
            .count(),
        1
    );
    assert_eq!(
        host.find_reply_for_input(workspace, "saved-input")
            .unwrap()
            .unwrap()["content"],
        "The saved input ran."
    );
}

#[tokio::test]
async fn tick_foreground_promotes_queued_matter_run_even_when_user_turn_halts_foreground() {
    let home = tempdir().unwrap();
    seed_injected_model(home.path());
    let ws = tempdir().unwrap();
    let host = NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
    let (entry, profile) = host.bind_workspace(ws.path(), Some("HaltPromote")).unwrap();
    let ws_id = &entry.workspace_id;
    let conv_id = host.logical_main(&profile).unwrap();
    host.ensure_lease(ws_id).unwrap();

    let service = crate::matter::MatterService::new(home.path());
    let opened = service
        .dispatch_supervised(
            host.supervisor(),
            &crate::matter::LiveDispatch {
                scope: ws_id,
                workspace: ws.path(),
                conversation_id: &conv_id,
                anchors: &["in-seed".into()],
                holds_lease: true,
            },
            &json!({
                "operationId": "op-halt-dispatch",
                "title": "Background work",
                "goal": "Ensure promotion survives halted user turn",
                "doneMeans": "Promoted",
                "deliveryContract":"research_report","specBody": "Spec\n",
                "isolation": "none",
            }),
        )
        .unwrap();
    let run_id = opened["sessionId"].as_str().unwrap().to_owned();

    // User turn hits 429 usage limit -> halt_foreground = true (stopped = true).
    host.submit_user_input(ws_id, "in-429", "Status?", None)
        .unwrap();
    let limited = start_http_mock_server(vec![Box::new(|_| {
        (
            429,
            "application/json\r\nRetry-After: 5",
            json!({"error":{"type":"rate_limit","message":"Rate limited"}}).to_string(),
        )
    })]);
    let cancel = CancellationToken::new();
    let tick = host
        .tick_foreground(ws_id, &mock_model(&limited.endpoint), json!({}), &cancel)
        .await
        .unwrap();
    assert_eq!(tick.bot_turns_run, 1);
    assert!(tick.last_turn.as_ref().unwrap().halt_foreground);
    assert_eq!(tick.promoted_session_ids, vec![run_id.clone()]);
    assert_eq!(
        host.supervisor()
            .find_plan_by_session(ws_id, &run_id)
            .unwrap()["delegationOrigin"]["phase"],
        "running"
    );
}
