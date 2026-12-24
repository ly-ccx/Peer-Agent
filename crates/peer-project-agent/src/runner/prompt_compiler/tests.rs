use super::super::*;
use crate::test_model::{mock_model, sse_text, start_http_mock_server};
use peer_protocol::memory::{MemoryErrorCode, MemoryRef, MemoryRevision, MemoryScopeKey};

#[tokio::test]
async fn memory_revoked_between_physical_attempts_rebuilds_history_tools_and_prefix() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
    let (entry, profile) = host
        .bind_workspace(workspace.path(), Some("compiler"))
        .unwrap();
    let bot = entry.workspace_id;
    let turn = profile.agent_conversation_id.unwrap();
    let policy = crate::memory::policy::effective_memory_policy(home.path(), &bot);
    assert!(policy.use_memory);
    let db = crate::memory::migration::open_memory_governance(home.path()).unwrap();
    let reference = MemoryRef {
        scope_key: MemoryScopeKey::project(&bot).unwrap(),
        id: "forgotten".into(),
        revision: MemoryRevision::from_bytes(b"canary"),
    };
    let server = start_http_mock_server(vec![
        Box::new(move |_| {
            db.revoke(&reference, MemoryErrorCode::Revoked, "forget", &|| false)
                .unwrap();
            (503, "application/json", "{}".into())
        }),
        Box::new(|_| (200, "text/event-stream", sse_text("ok"))),
    ]);
    let mut rows: Vec<_> = (0..40)
        .map(
            |n| json!({"role":if n%2==0{"user"}else{"assistant"},"content":format!("history-{n}")}),
        )
        .collect();
    rows.push(json!({"role":"user","content":"current"}));
    rows.push(json!({"role":"assistant","content":null,"toolCalls":[{"name":"memory_search","id":"call","arguments":"{}"}]}));
    rows.push(json!({"role":"tool","name":"memory_search","toolCallId":"call","content":"canary from tool"}));
    let history_before = rows.clone();
    let memory = MemorySendContext {
        bot_id: bot.clone(),
        workspace_path: workspace.path().into(),
        epoch: policy.policy_epoch,
        initially_allowed: true,
        revocations: super::revocations(home.path(), &bot),
        safe_prompt: "stable".into(),
        dynamic: "canary index".into(),
        safe_dynamic: "safe facts".into(),
        matter_context: "<matter-data>{}</matter-data>".into(),
        foreground_hint: Mutex::new(Some(ForegroundCostHint {
            steps: 9,
            elapsed: std::time::Duration::from_secs(47),
            strong: false,
        })),
        ..Default::default()
    };
    let model = mock_model(&server.endpoint);
    host.runner().set_retry_delays_ms(vec![1]);
    let tools = json!([{"type":"function","function":{"name":"memory_search"}},{"type":"function","function":{"name":"read_file"}}]);
    let (result, _) = host
        .runner()
        .call_model_with_retry(
            &model,
            &bot,
            &turn,
            "stable",
            ModelRequestShape::Standard,
            &rows,
            &tools,
            &LiveHistory::default(),
            &mut RuntimeUsageAccounting::default(),
            &mut ModelTrace::default(),
            &CancellationToken::new(),
            (&turn, 0, &SectionFingerprints::default()),
            &memory,
        )
        .await
        .unwrap();
    assert_eq!(result.content, "ok");
    assert_eq!(rows, history_before);
    let requests = server.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let (first, next) = (&requests[0], &requests[1]);
    assert_eq!(&first["messages"].as_array().unwrap()[1..41], &rows[..40]);
    assert!(first.to_string().contains("canary from tool"));
    assert!(first.to_string().contains("canary index"));
    assert_ne!(first["messages"][0], next["messages"][0]);
    assert!(!next.to_string().contains("canary"));
    assert!(!next.to_string().contains("memory_search"));
    assert_eq!(next["tools"][0]["function"]["name"], "read_file");
    for req in requests.iter() {
        let last = req["messages"].as_array().unwrap().last().unwrap();
        assert_eq!(last["role"], "user");
        assert!(
            last["content"]
                .as_str()
                .unwrap()
                .contains("9 direct local tool calls over 47s")
        );
        assert_eq!(req.to_string().matches("<state-delta>").count(), 1);
    }
    assert!(memory.foreground_hint.lock().unwrap().is_none());
}
