use super::*;

#[tokio::test]
async fn adr152_g02_bus_uses_owned_committed_artifacts_and_preserves_recipient_scope() {
    let home = TempDir::new().unwrap();
    let a = TempDir::new().unwrap();
    let b = TempDir::new().unwrap();
    init_committed_task_repo(a.path());
    init_committed_task_repo(b.path());
    fs::create_dir(home.path().join("goal-plans")).unwrap();
    fs::write(
        home.path().join("goal-plans/evidence-index.jsonl"),
        "{\"evidenceRef\":\"tool-result://retired\",\"toolCallId\":\"retired\"}\n",
    )
    .unwrap();
    let model = WorkspaceModel::start().await;
    let mut daemon =
        WorkspaceDaemon::start(home.path(), Some(make_test_loader(model.endpoint.clone()))).await;
    let issuer = daemon.create_bot(a.path(), "Artifact owner").await;
    let recipient = daemon.create_bot(b.path(), "Recipient").await;
    daemon.start_host().await;
    let mut artifacts = Vec::new();
    for (bot, call) in [
        (&issuer, "owned-artifact"),
        (&recipient, "foreign-artifact"),
    ] {
        model
            .tool(call, "bash", json!({"command":"echo scoped-artifact"}))
            .await;
        daemon.submit(bot, call).await;
        let card = daemon.approval(bot).await;
        let decision=daemon.rpc("project.bot.decideApproval",json!({"workspaceId":bot,"approvalId":card["refs"]["approvalId"],"decision":"allow_once","expectedPolicyRevision":card["policyRevision"],"operationId":format!("allow-{call}")})).await;
        assert_eq!(decision["approval"]["state"], "approved", "{decision}");
        let until = tokio::time::Instant::now() + Duration::from_secs(15);
        let db = rusqlite::Connection::open_with_flags(
            home.path().join(peer_store::matter::MATTER_DATABASE),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        loop {
            if let Ok(artifact)=db.query_row("SELECT ref.value FROM foreground_execution_records r JOIN turn_attempts a USING(attempt_id,logical_conversation_id) JOIN logical_conversations l USING(logical_conversation_id), json_each(r.record_json,'$.segments') seg,json_each(seg.value,'$.result.evidence.artifactRefs') ref WHERE l.workspace_id=? AND a.input_id=? AND a.state='answered' AND ref.value LIKE 'local-shell-artifact://%/stdout'",[bot.as_str(),call],|row|row.get::<_,String>(0)){
                artifacts.push(artifact);break
            }
            assert!(
                tokio::time::Instant::now() < until,
                "missing committed shell result for {call}"
            );
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }
    let offset = model.requests.lock().await.len();
    for (call, reference) in [
        ("cross-scope", artifacts[1].as_str()),
        ("old-unknown", "tool-result://retired"),
        ("owned", artifacts[0].as_str()),
    ] {
        model.tool(call,"send_bot_mail",json!({"recipientBotId":recipient,"mailKind":"status","title":"Artifact",
            "summary":"Artifact available from its owner","idempotencyKey":call,"artifactRefs":[reference]})).await;
    }
    daemon.submit(&issuer, "scoped-artifact-mail").await;
    let event = daemon
        .wait("bus.event", |row| {
            row["kind"] == "mail_sent" && row["bot"] == issuer
        })
        .await;
    let sent = daemon
        .rpc("bus.message", json!({"messageId":event["subject"]}))
        .await;
    assert_eq!(
        sent["record"]["request"]["artifactRefs"],
        json!([artifacts[0]])
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let final_request = loop {
        let found = model.requests.lock().await.get(offset + 3).cloned();
        if let Some(request) = found {
            break request;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no tool result continuation"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let errors = final_request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| {
            message["role"] == "tool"
                && message["content"]
                    .to_string()
                    .contains("BUS_UNKNOWN_ARTIFACT")
        })
        .count();
    assert_eq!(errors, 2);
    let owner = daemon
        .rpc(
            "project.bot.readEvidence",
            json!({"evidenceRefs":[artifacts[0]],
        "context":{"workspaceId":issuer}}),
        )
        .await;
    assert_eq!(owner["items"][0]["toolName"], "bash", "{owner}");
    let denied = daemon
        .rpc(
            "project.bot.readEvidence",
            json!({"evidenceRef":artifacts[0],
        "context":{"workspaceId":recipient}}),
        )
        .await;
    assert_ne!(
        denied["ok"], true,
        "mail did not grant recipient access: {denied}"
    );
    assert!(denied["source"].is_null());
    assert!(!home.path().join("goal-plans/evidence-index.jsonl").exists());
    daemon.shutdown().await;
}
