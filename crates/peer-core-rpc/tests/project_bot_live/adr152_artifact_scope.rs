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
    let history = peer_store::ConversationStore::new(home.path());
    for (bot, call) in [
        (&issuer, "owned-artifact"),
        (&recipient, "foreign-artifact"),
    ] {
        let profile = daemon
            .rpc("project.bot.get", json!({"workspaceId":bot}))
            .await;
        let conversation = profile["profile"]["agentConversationId"].as_str().unwrap();
        let at = "2026-12-05T06:00:00.000Z";
        let grant = format!("grant-{call}");
        let reference = format!("local-shell-artifact://{call}/stdout");
        history.append_classic_message(conversation, &json!({"id": format!("message-{call}"),
            "role":"assistant","content":"","createdAt":at,
            "permissionGrants":[{"toolCallId":call,"grantId":grant,"capabilityId":"local.shell.exec",
                "granted":true,"duration":"once","decidedAt":at}],
            "segments":[{"type":"tool-call","tool":"bash","toolCallId":call,"result":{"toolCallId":call,
                "capabilityId":"local.shell.exec","status":"success","completedAt":at,"outputPreview":{},
                "evidence":{"toolCallId":call,"evidenceId":format!("fact-{call}"),"permissionGrantId":grant,
                    "summary":"Committed host observation","artifactRefs":[reference]}}}]
        })).unwrap();
    }
    for (call, reference) in [
        (
            "cross-scope",
            "local-shell-artifact://foreign-artifact/stdout",
        ),
        ("old-unknown", "tool-result://retired"),
        ("owned", "local-shell-artifact://owned-artifact/stdout"),
    ] {
        model.tool(call,"send_bot_mail",json!({"recipientBotId":recipient,"mailKind":"status","title":"Artifact",
            "summary":"Artifact available from its owner","idempotencyKey":call,"artifactRefs":[reference]})).await;
    }
    daemon.start_host().await;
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
        json!(["local-shell-artifact://owned-artifact/stdout"])
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let final_request = loop {
        let found = model.requests.lock().await.get(3).cloned();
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
            json!({"evidenceRefs":["local-shell-artifact://owned-artifact/stdout"],
        "context":{"workspaceId":issuer}}),
        )
        .await;
    assert_eq!(owner["items"][0]["toolName"], "bash", "{owner}");
    let denied = daemon
        .rpc(
            "project.bot.readEvidence",
            json!({"evidenceRef":"local-shell-artifact://owned-artifact/stdout",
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
