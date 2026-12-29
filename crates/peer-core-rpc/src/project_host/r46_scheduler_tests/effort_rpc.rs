//! Exercise the real desktop RPC routes with an isolated, already admitted Worker.
use super::*;
use peer_contract::{
    registry::{PROJECT_BOT_GET_SESSION, SET_WORKER_EFFORT},
    responses::BotSessionDetailResult,
    worker_delivery::{SetWorkerEffortRequest, WorkerEffortView},
};

async fn read_effort(engine: &Arc<CoreEngine>) -> WorkerEffortView {
    let reply = rpc_call(
        engine,
        PROJECT_BOT_GET_SESSION,
        json!({"sessionId":"effort-session","detail":"report"}),
    )
    .await;
    let result: BotSessionDetailResult = serde_json::from_value(reply["result"].clone()).unwrap();
    assert!(result.ok);
    let session = result.session.unwrap();
    assert_eq!(session.session_id, "effort-session");
    assert_eq!(
        session.conversation_id.as_deref(),
        Some("worker-effort-conversation")
    );
    session
        .worker_effort
        .expect("preference survived typed session projection")
}

fn seed_effort(engine: &Arc<CoreEngine>, home: &Path, ws: &str, root: &str) -> Value {
    use peer_runtime::manifest::RuntimeInstanceStore;
    std::fs::write(home.join("llm-providers.json"),json!({"version":2,
        "channels":[{"id":"openai","channelId":"openai-compatible","provider":"openai",
            "authMethod":"api_key","apiKeyConfigured":true,"baseUrl":"http://127.0.0.1:1/v1"}],
        "models":[{"id":"entry","groupId":"openai","model":"mock-e2e-model","isDefault":true,
          "supportsVision":true,"supportsReasoning":true,"enabled":true,"reasoningEffortLevels":["low","high"],
          "reasoningDefaultEffort":"low"}]}).to_string()).unwrap();
    let spec = peer_protocol::runtime_harness::WorkerRuntimeSpec {
        instance_id: "peer-builtin".into(),
        model: Some("openai::mock-e2e-model".into()),
        effort: Some("low".into()),
    };
    let (binding, instance) = RuntimeInstanceStore::new(home)
        .freeze_worker(Some(&spec), None)
        .unwrap();
    let fp = peer_project_agent::sha256_json(&json!(instance.instance.settings));
    let at = now_iso();
    let plan = json!({"planId":"plan-effort","conversationId":"worker-effort-conversation",
        "title":"Worker effort","status":"completed","createdAt":at,"updatedAt":at,
        "delegationOrigin":{"workspaceId":ws,"sessionId":"effort-session","parentConversationId":root,
            "workerConversationId":"worker-effort-conversation","phase":"completed",
            "executionGeneration":"g1","followUpEpoch":1,"activeAttemptId":"a1",
            "workerRuntimeSelection":{"binding":binding,"fingerprint":fp},
            "modelSelection":{"worker":{"providerId":"openai","family":"openai","modelProviderId":"entry",
                "modelId":"mock-e2e-model","reasoningEffort":"low","fastMode":false}},
            "runtimeAdmission":{"generation":"g1","epoch":1,"identity":{"runRuntimeKind":"peer",
                "runtimeInstanceId":"peer-builtin","instanceConfigFingerprint":fp,"modelProviderId":"entry",
                "model":"mock-e2e-model","effort":"low","runId":"plan-effort","turnId":"a1","attemptId":"a1"}}}});
    let supervisor = engine.project_host.host.supervisor();
    supervisor.save_plan_json(&plan).unwrap();
    plan
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worker_effort_roundtrips_through_registered_local_rpc_and_session_detail() {
    let (_dir, home, engine, ws, root) = idle_workspace();
    let plan = seed_effort(&engine, &home, &ws, &root);
    let supervisor = engine.project_host.host.supervisor();
    let before = read_effort(&engine).await;
    assert_eq!(before.revision, 0);
    assert_eq!(before.current_effort.as_deref(), Some("low"));
    assert!(before.next_effort.is_none());
    let mut req = SetWorkerEffortRequest {
        workspace_id: ws,
        session_id: "effort-session".into(),
        follow_up_epoch: 1,
        expected_key: before.key,
        expected_revision: 0,
        effort: "high".into(),
    };
    let saved = rpc_call(&engine, SET_WORKER_EFFORT, json!(&req)).await;
    let receipt: WorkerEffortView =
        serde_json::from_value(saved["result"].clone()).unwrap_or_else(|e| panic!("{e} {saved}"));
    assert_eq!(receipt.revision, 1);
    assert_eq!(receipt.current_effort.as_deref(), Some("low"));
    assert_eq!(receipt.next_effort.as_deref(), Some("high"));
    assert_eq!(read_effort(&engine).await, receipt);
    req.effort = "low".into();
    let stale = rpc_call(&engine, SET_WORKER_EFFORT, json!(&req)).await;
    assert!(stale["error"].is_object(), "{stale}");
    assert_eq!(read_effort(&engine).await, receipt);
    let after = supervisor
        .find_plan_by_session(&req.workspace_id, &req.session_id)
        .unwrap();
    assert_eq!(
        after["delegationOrigin"]["runtimeAdmission"],
        plan["delegationOrigin"]["runtimeAdmission"]
    );
    engine.shutdown_and_drain().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worker_effort_on_reopen_claims_only_the_idle_writer_and_preserves_recovery() {
    let (_dir, home, owner, ws, root) = idle_workspace();
    seed_effort(&owner, &home, &ws, &root);
    let engine = start_engine(&home, "http://127.0.0.1:1/unreachable".into());
    let rt = &engine.project_host;
    let before = read_effort(&engine).await;
    let request = SetWorkerEffortRequest {
        workspace_id: ws.clone(),
        session_id: "effort-session".into(),
        follow_up_epoch: 1,
        expected_key: before.key.clone(),
        expected_revision: 0,
        effort: "high".into(),
    };
    let change = || rpc_call(&engine, SET_WORKER_EFFORT, json!(&request));
    let assert_refused = |reply: Value| {
        assert_eq!(reply["error"]["message"], "LEASE_REQUIRED", "{reply}");
        assert!(!rt.host.holds_lease(&ws));
    };
    // A second copy of the desktop cannot take the first one's workspace.
    assert_refused(change().await);
    assert!(owner.project_host.host.holds_lease(&ws));
    assert!(!owner.project_host.host.takeover_requested(&ws));
    owner.shutdown_and_drain().await;
    assert!(rt.host.active_lease(&ws).unwrap().is_none());

    rt.enabled.store(false, Ordering::SeqCst);
    assert_refused(change().await);
    rt.enabled.store(true, Ordering::SeqCst);
    rt.mark_yielded(&ws);
    assert_refused(change().await);
    rt.clear_yield_cooldown(&ws);

    let mut stale = request.clone();
    stale.follow_up_epoch += 1;
    let reply = rpc_call(&engine, SET_WORKER_EFFORT, json!(stale)).await;
    assert!(reply["error"].is_object(), "{reply}");
    assert!(!rt.host.holds_lease(&ws));
    assert_eq!(read_effort(&engine).await, before);
    assert!(!rt.is_workspace_ready(&ws));

    // Reopening an idle project doesn't schedule recovery. Changing a
    // preference must work without first sending a message to the project.
    let saved = change().await;
    assert_eq!(saved["result"]["nextEffort"], "high", "{saved}");
    assert!(rt.host.holds_lease(&ws));
    assert!(!rt.is_workspace_ready(&ws));
    let after = read_effort(&engine).await;
    assert_eq!(after.current_effort, before.current_effort);
    assert_eq!(after.next_effort.as_deref(), Some("high"));
    assert_eq!(after.revision, 1);
    assert_eq!(change().await["result"], saved["result"]);
    assert_eq!(read_effort(&engine).await, after);
    engine.shutdown_and_drain().await;
}
