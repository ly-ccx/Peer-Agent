use super::*;
use tempfile::tempdir;

#[test]
fn start_familiarize_spawns_readonly_research_session_and_is_idempotent() {
    let data_dir = tempdir().unwrap();
    let ws_dir = tempdir().unwrap();
    fs::write(ws_dir.path().join("README.md"), "# Demo repo\n").unwrap();
    fs::create_dir_all(ws_dir.path().join(".git/refs/heads")).unwrap();
    fs::write(ws_dir.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::write(
        ws_dir.path().join(".git/refs/heads/main"),
        "abcdef1234567890\n",
    )
    .unwrap();

    let host = NativeProjectHost::new(data_dir.path(), "0.1.0-test", None).unwrap();
    let (entry, _) = host.bind_workspace(ws_dir.path(), Some("Demo")).unwrap();

    let page_before = host
        .directory()
        .read_interactions(&entry.workspace_id, 50, None)
        .unwrap();
    assert!(page_before.familiarize_offer.is_some());

    let first = host
        .start_familiarize(&entry.workspace_id, json!({}))
        .unwrap();
    assert!(!first.reused);
    let session_id = match first.kind {
        FamiliarizeKind::Research { session_id } => session_id.expect("session_id"),
        _ => panic!("expected research plan for non-empty repo"),
    };

    let sessions = host.supervisor().list_sessions(&entry.workspace_id);
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].session_id, session_id);
    assert!(sessions[0].read_only);

    let prof = host.profiles().read(&entry.workspace_id).unwrap();
    let l = host.logical_main(&prof).unwrap();
    let worker = host
        .supervisor()
        .find_plan_by_session(&entry.workspace_id, &session_id)
        .unwrap();
    assert_eq!(worker["delegationOrigin"]["parentConversationId"], l);
    assert_ne!(worker["conversationId"], l);
    let fam = prof.familiarize.expect("familiarize persisted");
    assert_eq!(fam["kind"], "research");
    assert_eq!(fam["dispatched"], true);
    assert!(
        fam["plan"]["task"]["brief"]
            .as_str()
            .unwrap()
            .contains("main")
    );

    let page_after = host
        .directory()
        .read_interactions(&entry.workspace_id, 50, None)
        .unwrap();
    assert!(page_after.familiarize_offer.is_none());

    let second = host
        .start_familiarize(&entry.workspace_id, json!({}))
        .unwrap();
    assert!(second.reused);
    assert_eq!(
        host.supervisor().list_sessions(&entry.workspace_id).len(),
        1
    );
}

#[test]
fn start_familiarize_blank_workspace_asks_responsibility_question_without_spawning() {
    let data_dir = tempdir().unwrap();
    let ws_dir = tempdir().unwrap();
    fs::write(ws_dir.path().join(".gitkeep"), "").unwrap();

    let host = NativeProjectHost::new(data_dir.path(), "0.1.0-test", None).unwrap();
    let (entry, _) = host.bind_workspace(ws_dir.path(), Some("Blank")).unwrap();

    let res = host
        .start_familiarize(&entry.workspace_id, json!({}))
        .unwrap();
    assert!(!res.reused);
    assert_eq!(res.kind, FamiliarizeKind::Blank);
    assert_eq!(
        host.supervisor().list_sessions(&entry.workspace_id).len(),
        0
    );

    let page = host
        .directory()
        .read_interactions(&entry.workspace_id, 50, None)
        .unwrap();
    assert!(page.familiarize_offer.is_none());
    assert!(
        page.messages
            .iter()
            .any(|m| m["content"] == RESPONSIBILITY_QUESTION)
    );

    let prof = host.profiles().read(&entry.workspace_id).unwrap();
    let l = host.logical_main(&prof).unwrap();
    assert!(
        host.start_familiarize(&entry.workspace_id, json!({}))
            .unwrap()
            .reused
    );
    for id in [&l, prof.agent_conversation_id.as_ref().unwrap()] {
        assert!(
            !data_dir
                .path()
                .join("conversations")
                .join(format!("{id}.jsonl"))
                .exists()
        );
    }
    assert!(
        host.conversations()
            .list_all_metas_with_counts()
            .unwrap()
            .is_empty()
    );
    let db = rusqlite::Connection::open(data_dir.path().join(peer_store::matter::MATTER_DATABASE))
        .unwrap();
    assert_eq!(db.query_row("SELECT count(*) FROM timeline_outbox WHERE target_logical_conversation_id=? AND entity_kind='lifecycle' AND purpose='welcome'",[&l],|r|r.get::<_,i64>(0)).unwrap(),1);
    assert_eq!(
        db.query_row(
            "SELECT (SELECT count(*) FROM turn_attempts)+(SELECT count(*) FROM input_admissions)",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    assert_eq!(prof.familiarize.unwrap()["kind"], "blank");
}

#[test]
fn desktop_host_lifecycle_readme_delete_and_question_guard() {
    let data_dir = tempdir().unwrap();
    crate::test_model::seed_injected_model(data_dir.path());
    let ws_dir = tempdir().unwrap();
    let host = NativeProjectHost::new_for_surface(
        data_dir.path(),
        HostSurface::Desktop,
        "0.1.0-test",
        None,
    )
    .unwrap();
    assert!(host.host_id().starts_with("desktop-"));
    assert_eq!(host.host_identity().surface(), HostSurface::Desktop);

    let entry = host
        .registry()
        .register(&ws_dir.path().to_string_lossy(), None)
        .unwrap();
    let (prof, created) = host
        .ensure_bot(&entry.workspace_id, true, Some("Managed Bot"))
        .unwrap();
    assert!(created);
    assert!(prof.managed);
    let (_, created_again) = host
        .ensure_bot(&entry.workspace_id, true, Some("Ignored"))
        .unwrap();
    assert!(!created_again);

    // accept_readme requires offer first
    let missing = host.accept_readme(&entry.workspace_id, json!({})).unwrap();
    assert_eq!(missing["ok"], false);
    assert_eq!(missing["code"], "OFFER_MISSING");

    let mut offered = host.profiles().read(&entry.workspace_id).unwrap();
    offered.readme_offer = Some(json!({ "offered": true }));
    host.profiles().save(offered).unwrap();
    let accepted = host.accept_readme(&entry.workspace_id, json!({})).unwrap();
    assert_eq!(accepted["ok"], true);
    let reused = host.accept_readme(&entry.workspace_id, json!({})).unwrap();
    assert_eq!(reused["ok"], true);
    assert_eq!(reused["reused"], true);

    // Question closure guard on submit_user_input_full
    let ws = &entry.workspace_id;
    let mut fg = foreground::Foreground::open(&host, &prof).unwrap();
    let fence = fg.fence(&host, ws).unwrap();
    let question=fg.kernel.enqueue_digest(fence,&fg.bot,&fg.logical,&json!({
            "id":format!("digest:{ws}:2026-11-22"),"meta":{"surfacing":"digest","digestDate":"2026-11-22"},
            "role":"assistant","kind":"agent_reply","content":"Choose?",
            "question":{"prompt":"Choose?","options":["A","B"]},"createdAt":"2026-11-22T01:00:00.000Z"
        })).unwrap();
    while fg
        .kernel
        .commit_next_timeline_item(fence, &fg.logical)
        .unwrap()
        .is_some()
    {}
    let answer = format!("card:question:reply:{}", question["id"].as_str().unwrap());
    drop(fg);
    let ans = host
        .submit_user_input_full(&SubmitInputRequest {
            workspace_id: &entry.workspace_id,
            input_id: "in-ans-1",
            surface: "desktop",
            text: "A",
            anchor_refs: vec![],
            quote_refs: vec![],
            task_refs: vec![],
            attachment_refs: vec![],
            attachments: vec![],
            answer_to: Some(answer.clone()),
            history_ref: None,
            history_snapshot_id: None,
            history_confirmed: None,
        })
        .unwrap();
    assert_eq!(ans.input_id, "in-ans-1");
    // Idempotent repeat of same input_id succeeds
    let replay = host
        .submit_user_input_full(&SubmitInputRequest {
            workspace_id: &entry.workspace_id,
            input_id: "in-ans-1",
            surface: "desktop",
            text: "A",
            anchor_refs: vec![],
            quote_refs: vec![],
            task_refs: vec![],
            attachment_refs: vec![],
            attachments: vec![],
            answer_to: Some(answer.clone()),
            history_ref: None,
            history_snapshot_id: None,
            history_confirmed: None,
        })
        .unwrap();
    assert_eq!(replay.input_id, "in-ans-1");
    // Different input_id for same question rejects
    let closed = host
        .submit_user_input_full(&SubmitInputRequest {
            workspace_id: &entry.workspace_id,
            input_id: "in-ans-2",
            surface: "desktop",
            text: "B",
            anchor_refs: vec![],
            quote_refs: vec![],
            task_refs: vec![],
            attachment_refs: vec![],
            attachments: vec![],
            answer_to: Some(answer.clone()),
            history_ref: None,
            history_snapshot_id: None,
            history_confirmed: None,
        })
        .unwrap_err();
    assert_eq!(closed.code, "QUESTION_CLOSED");

    // Managed delete prepare requires confirm_managed
    let need_confirm = host.delete_bot_prepare(&entry.workspace_id, false).unwrap();
    assert_eq!(need_confirm["ok"], false);
    assert_eq!(need_confirm["code"], "CONFIRM_REQUIRED");
    let prep = host.delete_bot_prepare(&entry.workspace_id, true).unwrap();
    assert_eq!(prep["archived"], true);
    let fin = host
        .delete_bot_finalize_cleanup(&entry.workspace_id, true, None)
        .unwrap();
    assert_eq!(fin["ok"], true);
    assert!(
        host.profiles()
            .read(&entry.workspace_id)
            .unwrap()
            .deletion_cleanup
            .is_none()
    );
}

fn fail_queued(
    host: &NativeProjectHost,
    profile: &BotProfile,
    facts: peer_protocol::projection::FailureFacts,
) -> String {
    use peer_store::matter::v10 as db;
    let mut fg = foreground::Foreground::open(host, profile).unwrap();
    let fence = fg.fence(host, &profile.workspace_id).unwrap();
    let claim = fg
        .kernel
        .claim_queued_attempt(
            db::Operation {
                key: &uuid::Uuid::new_v4().to_string(),
                fence,
            },
            &fg.logical,
            fence.now + 60000,
            None,
        )
        .unwrap()
        .unwrap();
    let failed = bind_attempt_failure(facts, &claim.attempt_id);
    fg.kernel
        .transition_attempt(
            db::Operation {
                key: &uuid::Uuid::new_v4().to_string(),
                fence,
            },
            &claim.attempt_id,
            claim.version,
            db::Transition::Failed(&failed),
        )
        .unwrap();
    while fg
        .kernel
        .commit_next_timeline_item(fence, &fg.logical)
        .unwrap()
        .is_some()
    {}
    claim.attempt_id
}

#[test]
fn retry_failure_card_keeps_safe_attempt_and_cause_retryability() {
    use peer_protocol::projection::{CauseCode as C, FailureFacts, FailureStage as S, FailureV1};
    for (stage, cause, retryable) in [
        (S::Admission, C::AdmissionDenied, false),
        (S::Selection, C::BindingInvalid, false),
        (S::Profile, C::ProfileMissing, false),
        (S::ModelLoad, C::PreparationTimeout, true),
    ] {
        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        crate::test_model::seed_injected_model(home.path());
        let host = NativeProjectHost::new(home.path(), "test", None).unwrap();
        let (entry, profile) = host.bind_workspace(workspace.path(), Some("Test")).unwrap();
        let ws = &entry.workspace_id;
        host.ensure_lease(ws).unwrap();
        let input = host
            .submit_user_input(ws, "retry-input", "Retry", None)
            .unwrap();
        let first = fail_queued(
            &host,
            &profile,
            FailureFacts::new(S::ModelLoad, C::PreparationTimeout),
        );
        assert!(host.retry_stopped_input(ws, &input.input_id).unwrap());
        assert!(!host.retry_stopped_input(ws, &first).unwrap());
        let facts = FailureFacts::new(stage, cause);
        let second = fail_queued(&host, &profile, facts);
        assert_ne!(first, second);
        let page = host.directory().read_interactions(ws, 50, None).unwrap();
        let cards: Vec<_> = page
            .messages
            .iter()
            .filter(|row| row["card"] == "agent_unavailable" && row["meta"]["attemptId"] == second)
            .collect();
        assert_eq!(cards.len(), 1);
        let failure = &cards[0]["meta"]["diagnostic"];
        serde_json::from_value::<FailureV1>(failure.clone()).unwrap();
        assert_eq!(failure["subject"]["attemptId"], second);
        assert_eq!(failure["causeCode"], json!(cause));
        assert_eq!(failure["retryable"], retryable);
        assert_eq!(
            json!(bind_attempt_failure(facts, "attempt-1"))["subject"]["attemptId"],
            "attempt-1"
        );
    }
}

#[test]
fn confirm_completion_review_and_retry_turn_and_resume_anchor() {
    let data_dir = tempdir().unwrap();
    let ws_dir = tempdir().unwrap();
    crate::test_model::seed_injected_model(data_dir.path());
    let host = NativeProjectHost::new(data_dir.path(), "0.1.0-test", None).unwrap();
    let (entry, profile) = host.bind_workspace(ws_dir.path(), Some("Test")).unwrap();
    let ws = &entry.workspace_id;
    assert!(matches!(
        host.ensure_lease(ws).unwrap(),
        LeaseStatus::Acquired { .. }
    ));
    assert!(host.lease_epoch(ws).is_some());
    assert_eq!(host.owned_workspaces(), vec![ws.clone()]);

    // Retry turn test
    let inp = host
        .submit_user_input(ws, "retry-inp-1", "do thing", None)
        .unwrap();
    let conv_id = host.logical_main(&profile).unwrap();
    use peer_protocol::projection::{CauseCode, FailureFacts, FailureStage};
    let attempt = fail_queued(
        &host,
        &profile,
        FailureFacts::new(FailureStage::ModelLoad, CauseCode::PreparationTimeout),
    );
    let ret = host.retry_turn(ws, &attempt).unwrap();
    assert_eq!(ret["ok"], true);
    assert_eq!(ret["requeued"], 1);
    assert!(host.inputs().has_pending(ws));

    // Spawn session for completion review + pause/resume anchor test
    let summary = host
        .supervisor()
        .spawn_session(
            SpawnSessionRequest {
                workspace_id: ws.clone(),
                workspace_path: ws_dir.path().to_path_buf(),
                parent_conversation_id: conv_id.clone(),
                anchor_message_ids: vec![format!("input-{}", inp.input_id)],
                input_id: inp.input_id.clone(),
                surface: "desktop".to_owned(),
                title: "Manual Review Task".to_owned(),
                brief: "Do manual task".to_owned(),
                kind: "implement".to_owned(),
                read_only: false,
                resource_tags: Vec::new(),
                required_capabilities: vec![],
                success_criteria: vec![SpawnCriterion {
                    id: Some("m1".to_owned()),
                    kind: "manual".to_owned(),
                    description: "User approves result".to_owned(),
                    command: None,
                    path: None,
                    expect: None,
                }],
                priority: "normal".to_owned(),
                depends_on: vec![],
                supersedes: None,
                objective_id: None,
                isolation: "none".to_owned(),
                target_repo: None,
                base_ref: None,
                runtime_spec: None,
                worker_model_selection: json!({}),
            },
            true,
        )
        .unwrap();
    host.conversations()
        .append_message_idempotent(
            &summary.session_id,
            &json!({
                "id": "rep-1",
                "role": "assistant",
                "content": "Finished manual work summary",
                "createdAt": "2026-11-22T01:06:00.000Z",
            }),
            "2026-11-22T01:06:00.000Z",
            None,
        )
        .unwrap();
    let mut plan = host.supervisor().read_plan(&summary.plan_id).unwrap();
    plan["delegationOrigin"]["phase"] = json!("running");
    plan["runner"] = json!({
        "enabled": true,
        "status": "blocked",
        "blockedReason": "manual_dod_confirmation_required",
    });
    host.supervisor().save_plan_json(&plan).unwrap();

    let child_msgs = host
        .supervisor()
        .child_conversation_messages(&summary.conversation_id);
    let report = build_session_report(
        &plan,
        &summary.session_id,
        plan["status"].as_str().unwrap_or(""),
        &child_msgs,
    );
    let review = project_completion_review_for_plan(&plan, &report).unwrap();
    let token = review["reviewToken"].as_str().unwrap().to_owned();
    let conf = host
        .confirm_completion_review(ws, &summary.session_id, &token)
        .unwrap();
    assert_eq!(conf["ok"], true);
    let updated_plan = host.supervisor().read_plan(&summary.plan_id).unwrap();
    assert_eq!(updated_plan["delegationOrigin"]["phase"], "queued");
    assert_eq!(updated_plan["runner"]["status"], "running");

    // Pause + resume with anchor
    host.supervisor()
        .control_session(ws, &summary.session_id, "pause", "user_pause", true)
        .unwrap();
    let resumed = host
        .resume_session_with_anchor(ws, &summary.session_id, "req-123")
        .unwrap();
    assert_eq!(resumed["status"], "queued");
    let resumed_idem = host
        .resume_session_with_anchor(ws, &summary.session_id, "req-123")
        .unwrap();
    assert_eq!(resumed_idem["sessionId"], summary.session_id);
}

#[test]
fn routine_host_wake_wait_absorbs_agent_cancelled_events_but_keeps_failures() {
    let cancelled_session = crate::WorkSessionSummary {
        session_id: "sess-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        conversation_id: "sess-1".to_owned(),
        plan_id: "plan-1".to_owned(),
        title: "熟悉项目".to_owned(),
        status: "cancelled".to_owned(),
        phase: "cancelled".to_owned(),
        read_only: true,
        priority: "normal".to_owned(),
        updated_at: "2026-11-24T12:13:16.000Z".to_owned(),
        accepted: false,
        result_accepted_at: None,
        matter_id: None,
        accepted_by: None,
        worktree_path: None,
        approval_id: None,
        handoff_status: None,
        anchor_message_ids: vec![],
        follow_up_epoch: None,
    };
    let agent_cancel = vec![json!({
        "kind": "session_ended",
        "sessionId": "sess-1",
        "payload": { "status": "cancelled", "initiatedBy": "project_agent" }
    })];
    assert!(is_routine_host_wake_wait(
        &agent_cancel,
        std::slice::from_ref(&cancelled_session)
    ));

    let duplicate_cancelled = vec![json!({
        "kind": "cancelled",
        "sessionId": "sess-1",
        "payload": { "status": "cancelled" }
    })];
    assert!(is_routine_host_wake_wait(
        &duplicate_cancelled,
        std::slice::from_ref(&cancelled_session)
    ));

    let failed_event = vec![json!({
        "kind": "session_ended",
        "sessionId": "sess-1",
        "payload": { "status": "failed" }
    })];
    assert!(!is_routine_host_wake_wait(
        &failed_event,
        std::slice::from_ref(&cancelled_session)
    ));

    let external_cancel = vec![json!({
        "kind": "session_ended",
        "sessionId": "sess-1",
        "payload": { "status": "cancelled" }
    })];
    assert!(!is_routine_host_wake_wait(
        &external_cancel,
        std::slice::from_ref(&cancelled_session)
    ));

    // Pure self-initiated cancellation still absorbs even when an unrelated older session is result_ready.
    let unrelated_ready = crate::WorkSessionSummary {
        session_id: "sess-old".to_owned(),
        status: "result_ready".to_owned(),
        phase: "result_ready".to_owned(),
        ..cancelled_session.clone()
    };
    assert!(is_routine_host_wake_wait(
        &agent_cancel,
        &[cancelled_session, unrelated_ready]
    ));
}

#[test]
fn filter_duplicate_watchdog_events_suppresses_echo_after_session_ended() {
    let dir = tempdir().unwrap();
    let host = NativeProjectHost::new(dir.path(), "0.1.0-test", None).unwrap();
    let ws = "ws-dedup";
    host.inbox
        .append(
            ws,
            &[json!({
                "eventId": "ev-ended-1",
                "kind": "session_ended",
                "sessionId": "sess-1",
                "payload": { "status": "failed" }
            })],
        )
        .unwrap();

    let filtered = host.filter_duplicate_watchdog_events(
        ws,
        vec![
            json!({ "kind": "failed", "sessionId": "sess-1" }),
            json!({ "kind": "failed", "sessionId": "sess-2" }),
            json!({ "kind": "result_ready", "sessionId": "sess-1" }),
        ],
    );
    assert_eq!(filtered.len(), 2);
    assert_eq!(filtered[0]["sessionId"], "sess-2");
    assert_eq!(filtered[1]["kind"], "result_ready");
}

#[test]
fn legacy_matter_question_never_selects_a_physical_thread() {
    let f = crate::supervisor::parent_coordination::thread_tests::Fixture::new();
    f.ask();
    let host = &f.host;
    let batch = host.inbox().take_batch(&f.scope, i64::MAX, true);
    host.inbox()
        .commit_batch(&f.scope, batch.through_seq, true)
        .unwrap();
    let profile = host.profiles().read(&f.scope).unwrap();
    let parent = host.logical_main(&profile).unwrap();
    assert!(host.pending_wake_target(&f.scope, Some(&f.id)).is_none());
    let busy = host
        .admit_conversation(&f.scope, &f.id, None)
        .unwrap()
        .unwrap();
    assert_eq!(
        host.pending_wake_target(&f.scope, Some(&parent)),
        Some(parent.clone())
    );
    assert!(!host.supervisor().has_due_coordination_wakes(&f.scope, 100));
    drop(busy);
    assert_eq!(
        host.pending_wake_target(&f.scope, Some(&parent)),
        Some(parent)
    );
    assert!(
        host.conversations()
            .read_metadata(&f.id)
            .unwrap()
            .metadata
            .is_none()
    );
}

#[test]
fn routine_host_wake_wait_absorbs_spawned_for_awaiting_approval_only() {
    let session = crate::WorkSessionSummary {
        session_id: "sess-approval".to_owned(),
        workspace_id: "ws-1".to_owned(),
        conversation_id: "sess-approval".to_owned(),
        plan_id: "plan-approval".to_owned(),
        title: "Plan approval session".to_owned(),
        status: "waiting_user".to_owned(),
        phase: "awaiting_approval".to_owned(),
        read_only: false,
        priority: "normal".to_owned(),
        updated_at: "2026-12-17T00:00:00Z".to_owned(),
        accepted: false,
        result_accepted_at: None,
        matter_id: None,
        accepted_by: None,
        worktree_path: None,
        approval_id: Some("appr-1".to_owned()),
        handoff_status: None,
        anchor_message_ids: Vec::new(),
        follow_up_epoch: Some(0),
    };
    let spawned_and_plan_approval = vec![
        json!({
            "kind": "session_spawned",
            "sessionId": "sess-approval",
            "payload": { "phase": "awaiting_approval" }
        }),
        json!({
            "kind": "needs_user",
            "sessionId": "sess-approval",
            "payload": { "need": "plan_approval" }
        }),
    ];
    assert!(
        is_routine_host_wake_wait(&spawned_and_plan_approval, std::slice::from_ref(&session)),
        "session_spawned + durable plan_approval echo must not trigger a spurious host wake turn"
    );
    let worker_tool_approval = vec![json!({
        "kind": "needs_user",
        "sessionId": "sess-approval",
        "payload": { "need": "approval" }
    })];
    assert!(
        !is_routine_host_wake_wait(&worker_tool_approval, std::slice::from_ref(&session)),
        "runtime tool approval needs_user must still wake host"
    );
    let ended = vec![json!({
        "kind": "session_ended",
        "sessionId": "sess-approval",
        "payload": { "status": "completed" }
    })];
    assert!(
        !is_routine_host_wake_wait(&ended, std::slice::from_ref(&session)),
        "non-routine session_ended must still wake host"
    );
    let question = vec![json!({ "kind": "worker_question", "sessionId": "sess-approval" })];
    assert!(
        !is_routine_host_wake_wait(&question, std::slice::from_ref(&session)),
        "worker_question must still wake host"
    );
    let mut waiting_runner = session.clone();
    waiting_runner.phase = "running".to_owned();
    assert!(
        !is_routine_host_wake_wait(&spawned_and_plan_approval, &[waiting_runner]),
        "non-approval waiting_user session must still prevent routine wake absorption"
    );
}

// Scoped finalization retry/exhaustion and reopen are tested by
// project_host::wake_tests::scoped_failure_exhausts_with_one_result_and_explicit_reopen_delivers_once.
