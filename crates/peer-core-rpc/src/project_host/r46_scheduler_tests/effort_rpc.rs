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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worker_effort_roundtrips_through_registered_local_rpc_and_session_detail() {
    use peer_runtime::manifest::RuntimeInstanceStore;
    let (_dir, home, engine, ws, root) = idle_workspace();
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
    let (binding, instance) = RuntimeInstanceStore::new(&home)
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
