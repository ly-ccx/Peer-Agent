// Shared loopback provider fixtures used by the native project-host integration suite.
#[allow(dead_code)]
#[path = "../../peer-project-agent/tests/support/project_agent_model.rs"]
mod test_model;

use peer_project_agent::NativeProjectHost;
use peer_runtime::CancellationToken;
use peer_store::ToolProvenance;
use serde_json::json;
use tempfile::tempdir;
use test_model::*;

#[tokio::test]
async fn native_host_preserves_raw_spawn_anchor_and_denies_ordinary_wake_spawn() {
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let host = NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
    let (entry, profile) = host
        .bind_workspace(workspace.path(), Some("Anchor fixture"))
        .unwrap();
    let workspace_id = &entry.workspace_id;
    std::fs::write(workspace.path().join("demo.txt"), "fixture").unwrap();
    host.submit_user_input(
        workspace_id,
        "raw",
        "Check demo.txt\nDo not create a Matter.",
        None,
    )
    .unwrap();
    let task = json!({
        "anchorMessageIds":["raw"],"title":"Check demo","brief":"List files","kind":"docs","readOnly":true,
        "requiredCapabilities":["local.file.list"],"isolation":"none",
        "successCriteria":[{"id":"exists","kind":"file-exists","path":"demo.txt","description":"demo exists"}]
    });
    let wake_task = task.clone();
    let session_id = std::sync::Arc::new(std::sync::OnceLock::new());
    let spawned = session_id.clone();
    let server = start_mock_server(vec![
        Box::new(move |_| sse_tool_call("initial-spawn", "spawn_session", &task)),
        Box::new(move |request| {
            let id = extract_spawned_session_id(request).expect("successful spawn");
            spawned.set(id.clone()).unwrap();
            sse_tool_call("wait", "wait_for_sessions", &json!({"sessionIds":[id]}))
        }),
        Box::new(|_| sse_tool_call("list", "list_files", &json!({"path":"."}))),
        Box::new(|_| sse_text("Verified demo.txt.")),
        Box::new(move |_| sse_tool_call("wake-spawn", "spawn_session", &wake_task)),
        Box::new(move |request| {
            let id = session_id.get().unwrap();
            assert_eq!(
                last_tool_result_json(request).unwrap()["error"],
                "current_user_required"
            );
            sse_tool_call(
                "reply",
                "post_reply",
                &json!({"replyTo":["raw"],"text":"Checked demo.", "sources":[id], "statusClaims":[{"sessionId":id,"status":"result_ready"}]}),
            )
        }),
    ]);
    let tick = host
        .tick(
            workspace_id,
            &mock_model(&server.endpoint),
            json!({}),
            &mut AutoAllowPermission,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(tick.wake_turns_run, 1);
    let sessions = host.supervisor().list_sessions(workspace_id);
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].anchor_message_ids, ["input-raw"]);
    let reply = host
        .find_reply_for_input(workspace_id, "raw")
        .unwrap()
        .unwrap();
    assert_eq!(reply["replyTo"], json!(["input-raw"]));
    let cid = profile.agent_conversation_id.unwrap();
    let history = host
        .conversations()
        .read_committed(&cid, None, 1024 * 1024)
        .unwrap();
    let spawn = history
        .history
        .messages
        .iter()
        .flat_map(|m| m["segments"].as_array().into_iter().flatten())
        .find(|s| {
            s["result"]["capabilityId"] == "local.delegation.spawn_session"
                && s["result"]["status"] == "success"
        })
        .expect("successful spawn in canonical history");
    assert_eq!(spawn["args"]["anchorMessageIds"], json!(["raw"]));
    let call = spawn["toolCallId"].as_str().unwrap();
    let evidence = ToolProvenance::new(home.path())
        .find_for_conversation(&cid, &[format!("tool-result://{call}")], None)
        .unwrap();
    assert_eq!(evidence[0]["toolCallId"], call);
    assert_eq!(evidence[0]["conversationId"], cid);
}
