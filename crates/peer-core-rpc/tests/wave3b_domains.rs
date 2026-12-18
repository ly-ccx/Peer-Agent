//! ADR 165 Wave 3B integration tests:
//! - T1 TaskOverview (`task_overview.list`, `task_overview.mark_read`, `task_overview.changed`)
//! - T2 Diagnostics (`diagnostics.prompt_snapshots.*`, `diagnostics.prompt_context_epochs.*`, traversal rejection)
//! - T3 Selection Side-Chat (`selection.{quote,create_child,list_children,read_child,save_draft}`)
//! - T4 Classic Chat Compaction & SetActive & Notifications (`classic.chat.compaction.get`, `classic.conversations.set_active`, `notifications.*` + `host.notification.show`)
//! - T5 Zero-Electron `peer-native core --stdio` end-to-end smoke without reverse host.goal callbacks

use peer_core_rpc::{CoreServerConfig, PROTOCOL_VERSION, serve_io};
use peer_runtime::CancellationToken;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::VecDeque, path::Path, time::Duration};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

struct RpcClient {
    reader: BufReader<tokio::io::ReadHalf<DuplexStream>>,
    writer: tokio::io::WriteHalf<DuplexStream>,
    notifications: VecDeque<Value>,
    host_requests: Vec<Value>,
}

impl RpcClient {
    async fn send(&mut self, value: &Value) {
        let mut line = serde_json::to_vec(value).expect("serialize request");
        line.push(b'\n');
        self.writer.write_all(&line).await.expect("write line");
        self.writer.flush().await.expect("flush line");
    }

    async fn recv_raw(&mut self) -> Option<Value> {
        let mut line = String::new();
        let n = self.reader.read_line(&mut line).await.expect("read line");
        if n == 0 {
            return None;
        }
        Some(serde_json::from_str(&line).expect("parse rpc frame"))
    }

    async fn call(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .await;
        loop {
            let msg = tokio::time::timeout(Duration::from_secs(10), self.recv_raw())
                .await
                .expect("timeout waiting for rpc reply")
                .expect("stream closed waiting for reply");
            if msg.get("method").is_some() && msg.get("id").is_some() {
                self.host_requests.push(msg.clone());
                let rev_id = msg["id"].clone();
                let rev_method = msg["method"].as_str().unwrap_or("");
                self.send(&json!({
                    "jsonrpc": "2.0",
                    "id": rev_id,
                    "error": { "code": -32601, "message": format!("Method not found: {rev_method}") }
                }))
                .await;
                continue;
            }
            if msg.get("id").and_then(Value::as_u64) == Some(id) && msg.get("method").is_none() {
                return msg;
            }
            self.notifications.push_back(msg);
        }
    }

    async fn drain_notifications(&mut self, wait_ms: u64) -> Vec<Value> {
        let mut out = Vec::new();
        while let Some(n) = self.notifications.pop_front() {
            out.push(n);
        }
        let deadline = tokio::time::Instant::now() + Duration::from_millis(wait_ms);
        loop {
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            if rem.is_zero() {
                break;
            }
            match tokio::time::timeout(rem, self.recv_raw()).await {
                Ok(Some(msg)) => out.push(msg),
                _ => break,
            }
        }
        out
    }
}

fn spawn_core(
    home: &Path,
) -> (
    RpcClient,
    CancellationToken,
    tokio::task::JoinHandle<std::io::Result<()>>,
) {
    let (client_stream, server_stream) = tokio::io::duplex(512 * 1024);
    let (server_read, server_write) = tokio::io::split(server_stream);
    let (client_read, client_write) = tokio::io::split(client_stream);
    let shutdown = CancellationToken::new();
    let config = CoreServerConfig::new("0.1.0-wave3b-test", home.to_path_buf());
    let handle = tokio::spawn(serve_io(
        server_read,
        server_write,
        config,
        shutdown.clone(),
    ));
    (
        RpcClient {
            reader: BufReader::new(client_read),
            writer: client_write,
            notifications: VecDeque::new(),
            host_requests: Vec::new(),
        },
        shutdown,
        handle,
    )
}

async fn init_client(client: &mut RpcClient, id: &mut u64) {
    *id += 1;
    let res = client
        .call(
            *id,
            "core.initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "client": { "name": "peer-cli", "version": "0.1.0-wave3b-test" },
                "externalCapabilities": [],
            }),
        )
        .await;
    assert!(res["error"].is_null(), "init failed: {res}");
}

fn sha256_hex(text: &str) -> String {
    let mut h = Sha256::new();
    h.update(text.as_bytes());
    format!("{:x}", h.finalize())
}

#[tokio::test]
async fn t1_task_overview_list_mark_read_persistence_and_live_notification() {
    let home = TempDir::new().unwrap();
    let ws = TempDir::new().unwrap();
    let (mut client, shutdown, core_task) = spawn_core(home.path());
    let mut id = 0;
    init_client(&mut client, &mut id).await;

    // Create a classic conversation and append a message so it appears in TaskOverview
    id += 1;
    let created = client
        .call(
            id,
            "classic.conversations.create",
            json!({
                "title": "Wave 3B Overview Task",
                "workspacePath": ws.path(),
                "mode": "chat",
            }),
        )
        .await;
    let conv_id = created["result"]["id"].as_str().unwrap().to_owned();

    id += 1;
    let _ = client
        .call(
            id,
            "classic.conversations.appendMessage",
            json!({
                "id": conv_id,
                "message": { "id": "msg-1", "role": "user", "content": "Hello overview" },
            }),
        )
        .await;

    // List overview -> item exists
    id += 1;
    let list_res = client
        .call(
            id,
            "task_overview.list",
            json!({ "workspacePath": ws.path(), "includeTerminal": true }),
        )
        .await;
    assert!(list_res["error"].is_null(), "{list_res}");
    let items = list_res["result"].as_array().unwrap();
    let found = items
        .iter()
        .find(|i| i["taskId"] == conv_id)
        .expect("conversation projected in task_overview.list");
    assert_eq!(found["source"], "conversation");
    assert_eq!(found["conversationId"], conv_id);

    // Clear prior notifications then call mark_read
    let _ = client.drain_notifications(20).await;

    id += 1;
    let mark_res = client
        .call(
            id,
            "task_overview.mark_read",
            json!({ "conversationIds": [conv_id, conv_id] }),
        )
        .await;
    assert_eq!(mark_res["result"]["markedCount"], 1);

    let notes = client.drain_notifications(100).await;
    assert!(
        notes
            .iter()
            .any(|n| n["method"] == "task_overview.changed" && n["params"]["reason"] == "mark_read"),
        "expected task_overview.changed notification, got: {notes:?}"
    );

    // Verify persisted read-state JSON exists on disk (no v10/schema.sql touch)
    let read_state_path = home.path().join("task-overview-read-state.json");
    assert!(read_state_path.is_file());
    let read_state: Value =
        serde_json::from_slice(&std::fs::read(&read_state_path).unwrap()).unwrap();
    assert!(read_state["cursors"][&conv_id].is_string());

    // Re-list and confirm isUnread is false
    id += 1;
    let after_list = client
        .call(
            id,
            "task_overview.list",
            json!({ "workspacePath": ws.path(), "includeTerminal": true }),
        )
        .await;
    let after_item = after_list["result"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["taskId"] == conv_id)
        .unwrap();
    assert_eq!(after_item["isUnread"], false);

    id += 1;
    let _ = client.call(id, "core.shutdown", json!({})).await;
    shutdown.cancel();
    core_task.await.unwrap().unwrap();
}

#[tokio::test]
async fn t2_diagnostics_prompt_snapshots_epochs_and_traversal_rejection() {
    let home = TempDir::new().unwrap();
    let (mut client, shutdown, core_task) = spawn_core(home.path());
    let mut id = 0;
    init_client(&mut client, &mut id).await;

    // Trigger 2 baseline records via settings.update (systemInstructions change)
    id += 1;
    let _ = client
        .call(
            id,
            "settings.update",
            json!({ "partial": { "systemInstructions": "Baseline One" } }),
        )
        .await;
    id += 1;
    let _ = client
        .call(
            id,
            "settings.update",
            json!({ "partial": { "systemInstructions": "Baseline Two" } }),
        )
        .await;

    // List snapshots
    id += 1;
    let snaps = client
        .call(
            id,
            "diagnostics.prompt_snapshots.list",
            json!({ "limit": 10 }),
        )
        .await;
    let snap_arr = snaps["result"].as_array().unwrap();
    assert!(snap_arr.len() >= 2, "expected >= 2 snapshots: {snaps}");
    let latest_id = snap_arr[0]["id"].as_str().unwrap().to_owned();

    // Get snapshot by valid ID
    id += 1;
    let detail = client
        .call(
            id,
            "diagnostics.prompt_snapshots.get",
            json!({ "id": latest_id }),
        )
        .await;
    assert_eq!(detail["result"]["id"], latest_id);
    assert_eq!(detail["result"]["baselineReason"], "instruction_change");

    // Path traversal IDs must be rejected with invalid_params
    for bad_id in [
        "../settings",
        "../../etc/passwd",
        "/etc/passwd",
        ".hidden",
        "a/b",
        "",
    ] {
        id += 1;
        let bad = client
            .call(
                id,
                "diagnostics.prompt_snapshots.get",
                json!({ "id": bad_id }),
            )
            .await;
        assert!(
            bad["error"].is_object(),
            "expected traversal rejection for {bad_id:?}, got: {bad}"
        );
    }

    // List context epochs, events, and chain
    id += 1;
    let epochs = client
        .call(
            id,
            "diagnostics.prompt_context_epochs.list",
            json!({ "limit": 10 }),
        )
        .await;
    let epoch_arr = epochs["result"].as_array().unwrap();
    assert!(epoch_arr.len() >= 2);
    let latest_epoch_id = epoch_arr[0]["contextEpochId"].as_str().unwrap().to_owned();

    id += 1;
    let events = client
        .call(
            id,
            "diagnostics.prompt_context_epochs.events",
            json!({ "contextEpochId": latest_epoch_id, "limit": 10 }),
        )
        .await;
    assert_eq!(
        events["result"].as_array().unwrap()[0]["eventType"],
        "epoch_replaced"
    );

    id += 1;
    let chain = client
        .call(
            id,
            "diagnostics.prompt_context_epochs.chain",
            json!({ "contextEpochId": latest_epoch_id, "limit": 10 }),
        )
        .await;
    let chain_arr = chain["result"].as_array().unwrap();
    assert_eq!(chain_arr.len(), 2);
    assert_eq!(
        chain_arr[0]["replacesContextEpochId"],
        chain_arr[1]["contextEpochId"]
    );

    id += 1;
    let _ = client.call(id, "core.shutdown", json!({})).await;
    shutdown.cancel();
    core_task.await.unwrap().unwrap();
}

#[tokio::test]
async fn t3_selection_side_chat_quote_create_list_read_and_save_draft() {
    let home = TempDir::new().unwrap();
    let ws = TempDir::new().unwrap();
    let (mut client, shutdown, core_task) = spawn_core(home.path());
    let mut id = 0;
    init_client(&mut client, &mut id).await;

    id += 1;
    let parent = client
        .call(
            id,
            "classic.conversations.create",
            json!({ "title": "Parent Chat", "workspacePath": ws.path(), "mode": "chat" }),
        )
        .await;
    let parent_id = parent["result"]["id"].as_str().unwrap().to_owned();

    let body_text = "Alpha 🚀 Beta paragraph for selection.";
    id += 1;
    let appended = client
        .call(
            id,
            "classic.conversations.appendMessage",
            json!({
                "id": parent_id,
                "message": { "id": "m-parent-1", "role": "assistant", "content": body_text },
            }),
        )
        .await;
    let rev = appended["result"]["contentRevision"].as_u64().unwrap();
    let source_hash = sha256_hex(body_text);
    // "Alpha " = 6 UTF-16 units, "🚀" = 2 UTF-16 units (6..8), " Beta" = 8..13
    let selection = json!({
        "conversationId": parent_id,
        "messageId": "m-parent-1",
        "blockId": "content",
        "revision": rev,
        "start": 6,
        "end": 13,
        "exactText": "🚀 Beta",
        "sourceTextHash": source_hash,
    });

    // Reject splitting surrogate pair (start = 7)
    id += 1;
    let bad_surrogate = client
        .call(
            id,
            "selection.quote",
            json!({
                "conversationId": parent_id,
                "selection": {
                    "conversationId": parent_id,
                    "messageId": "m-parent-1",
                    "blockId": "content",
                    "revision": rev,
                    "start": 7,
                    "end": 13,
                    "exactText": "Beta",
                    "sourceTextHash": source_hash,
                }
            }),
        )
        .await;
    assert_eq!(
        bad_surrogate["error"]["data"]["code"],
        "INVALID_SELECTION_RANGE"
    );

    // Valid quote
    id += 1;
    let quoted = client
        .call(
            id,
            "selection.quote",
            json!({ "conversationId": parent_id, "selection": selection }),
        )
        .await;
    assert!(quoted["error"].is_null(), "{quoted}");
    assert_eq!(quoted["result"]["exactText"], "🚀 Beta");
    let ref_id = quoted["result"]["id"].as_str().unwrap().to_owned();

    // Create child (idempotent on requestId)
    id += 1;
    let child1 = client
        .call(
            id,
            "selection.create_child",
            json!({
                "conversationId": parent_id,
                "requestId": "req-sel-1",
                "selection": selection,
            }),
        )
        .await;
    assert!(child1["error"].is_null(), "{child1}");
    let child_id = child1["result"]["id"].as_str().unwrap().to_owned();

    // Retry same requestId + same selection -> returns same child id
    id += 1;
    let child_retry = client
        .call(
            id,
            "selection.create_child",
            json!({
                "conversationId": parent_id,
                "requestId": "req-sel-1",
                "selection": selection,
            }),
        )
        .await;
    assert_eq!(child_retry["result"]["id"], child_id);

    // Same requestId + different selection -> conflict
    id += 1;
    let conflict = client
        .call(
            id,
            "selection.create_child",
            json!({
                "conversationId": parent_id,
                "requestId": "req-sel-1",
                "selection": {
                    "conversationId": parent_id,
                    "messageId": "m-parent-1",
                    "blockId": "content",
                    "revision": rev,
                    "start": 0,
                    "end": 5,
                    "exactText": "Alpha",
                    "sourceTextHash": source_hash,
                },
            }),
        )
        .await;
    assert_eq!(conflict["error"]["data"]["code"], "CHILD_REQUEST_CONFLICT");

    // List children
    id += 1;
    let listed = client
        .call(
            id,
            "selection.list_children",
            json!({ "conversationId": parent_id, "offset": 0, "limit": 10 }),
        )
        .await;
    assert_eq!(listed["result"]["total"], 1);
    assert_eq!(listed["result"]["items"][0]["id"], child_id);
    assert_eq!(listed["result"]["items"][0]["hasDraft"], true);

    // Save draft with owned reference id
    id += 1;
    let draft_ok = client
        .call(
            id,
            "selection.save_draft",
            json!({
                "conversationId": child_id,
                "text": "Explain Beta in detail",
                "referenceIds": [ref_id],
            }),
        )
        .await;
    assert!(draft_ok["error"].is_null(), "{draft_ok}");
    assert_eq!(draft_ok["result"]["text"], "Explain Beta in detail");

    // Save draft with foreign reference id -> rejected
    id += 1;
    let draft_bad = client
        .call(
            id,
            "selection.save_draft",
            json!({
                "conversationId": child_id,
                "text": "Bad ref",
                "referenceIds": ["foreign-ref-id"],
            }),
        )
        .await;
    assert_eq!(
        draft_bad["error"]["data"]["code"],
        "CHILD_DRAFT_REFERENCE_INVALID"
    );

    // Append message to child and read child
    id += 1;
    let _ = client
        .call(
            id,
            "classic.conversations.appendMessage",
            json!({
                "id": child_id,
                "message": { "id": "m-child-1", "role": "user", "content": "Follow-up question" },
            }),
        )
        .await;

    id += 1;
    let read_child = client
        .call(
            id,
            "selection.read_child",
            json!({ "conversationId": parent_id, "childId": child_id, "limit": 10 }),
        )
        .await;
    assert!(read_child["error"].is_null(), "{read_child}");
    assert_eq!(read_child["result"]["childId"], child_id);
    assert_eq!(
        read_child["result"]["messages"][0]["content"],
        "Follow-up question"
    );

    id += 1;
    let _ = client.call(id, "core.shutdown", json!({})).await;
    shutdown.cancel();
    core_task.await.unwrap().unwrap();
}

#[tokio::test]
async fn t4_compaction_get_set_active_and_notifications_dedupe_push() {
    let home = TempDir::new().unwrap();
    let ws = TempDir::new().unwrap();
    let (mut client, shutdown, core_task) = spawn_core(home.path());
    let mut id = 0;
    init_client(&mut client, &mut id).await;

    id += 1;
    let created = client
        .call(
            id,
            "classic.conversations.create",
            json!({ "title": "Notif Chat", "workspacePath": ws.path() }),
        )
        .await;
    let conv_id = created["result"]["id"].as_str().unwrap().to_owned();

    // Compaction state initially null
    id += 1;
    let comp = client
        .call(
            id,
            "classic.chat.compaction.get",
            json!({ "conversationId": conv_id }),
        )
        .await;
    assert!(comp["result"].is_null());

    // Set active conversation
    id += 1;
    let set_active = client
        .call(
            id,
            "classic.conversations.set_active",
            json!({ "conversationId": conv_id }),
        )
        .await;
    assert_eq!(set_active["result"]["ok"], true);
    assert_eq!(set_active["result"]["conversationId"], conv_id);

    // When app is foreground and viewing same conversation, notification is suppressed
    id += 1;
    let _ = client
        .call(
            id,
            "notifications.set_foreground",
            json!({ "isAppForeground": true, "activeConversationId": conv_id }),
        )
        .await;
    id += 1;
    let suppressed = client
        .call(
            id,
            "notifications.evaluate",
            json!({
                "taskId": "task-notif-1",
                "status": "completed",
                "title": "Build Release",
                "conversationId": conv_id,
                "locale": "en-US",
            }),
        )
        .await;
    assert_eq!(suppressed["result"]["action"], "skip");
    assert_eq!(
        suppressed["result"]["reason"],
        "foreground_same_conversation"
    );

    // Move app to background -> next status transition emits host.notification.show
    id += 1;
    let _ = client
        .call(
            id,
            "notifications.set_foreground",
            json!({ "isAppForeground": false }),
        )
        .await;
    let _ = client.drain_notifications(20).await;

    id += 1;
    let notified = client
        .call(
            id,
            "notifications.evaluate",
            json!({
                "taskId": "task-notif-2",
                "status": "completed",
                "title": "Nightly Audit",
                "conversationId": conv_id,
                "locale": "en-US",
            }),
        )
        .await;
    assert_eq!(notified["result"]["action"], "notify");
    assert_eq!(notified["result"]["shown"], true);

    let notes = client.drain_notifications(100).await;
    let show = notes
        .iter()
        .find(|n| n["method"] == "host.notification.show")
        .expect("expected host.notification.show push");
    assert_eq!(show["params"]["title"], "Task completed");
    assert_eq!(show["params"]["body"], "Nightly Audit");
    assert_eq!(show["params"]["routePayload"]["conversationId"], conv_id);

    // Same status again is deduplicated
    id += 1;
    let dup = client
        .call(
            id,
            "notifications.evaluate",
            json!({
                "taskId": "task-notif-2",
                "status": "completed",
                "title": "Nightly Audit",
                "conversationId": conv_id,
                "locale": "en-US",
            }),
        )
        .await;
    assert_eq!(dup["result"]["action"], "skip");
    assert_eq!(dup["result"]["reason"], "duplicate");

    // Mark read persists cleanly
    id += 1;
    let mark = client
        .call(
            id,
            "notifications.mark_read",
            json!({ "taskId": "task-notif-2", "attentionVersion": 1 }),
        )
        .await;
    assert_eq!(mark["result"]["ok"], true);
    assert!(
        home.path()
            .join("task-notification-receipts.json")
            .is_file()
    );

    id += 1;
    let _ = client.call(id, "core.shutdown", json!({})).await;
    shutdown.cancel();
    core_task.await.unwrap().unwrap();
}

#[tokio::test]
async fn t5_zero_electron_pure_core_end_to_end_smoke() {
    let home = TempDir::new().unwrap();
    let ws = TempDir::new().unwrap();
    let (mut client, shutdown, core_task) = spawn_core(home.path());
    let mut id = 0;

    // 1. core.initialize (zero externalCapabilities, zero Electron)
    init_client(&mut client, &mut id).await;

    // 2. task_overview.list
    id += 1;
    let overview = client.call(id, "task_overview.list", json!({})).await;
    assert!(overview["error"].is_null(), "{overview}");
    assert!(overview["result"].is_array());

    // 3. Create conversation + message + selection.create_child
    id += 1;
    let conv = client
        .call(
            id,
            "classic.conversations.create",
            json!({ "title": "Zero Electron Smoke", "workspacePath": ws.path() }),
        )
        .await;
    let conv_id = conv["result"]["id"].as_str().unwrap().to_owned();

    let text = "Zero Electron Core Smoke Text";
    id += 1;
    let app = client
        .call(
            id,
            "classic.conversations.appendMessage",
            json!({
                "id": conv_id,
                "message": { "id": "m-smoke-1", "role": "assistant", "content": text },
            }),
        )
        .await;
    let rev = app["result"]["contentRevision"].as_u64().unwrap();

    id += 1;
    let child = client
        .call(
            id,
            "selection.create_child",
            json!({
                "conversationId": conv_id,
                "requestId": "smoke-req-1",
                "selection": {
                    "conversationId": conv_id,
                    "messageId": "m-smoke-1",
                    "blockId": "content",
                    "revision": rev,
                    "start": 0,
                    "end": 13,
                    "exactText": "Zero Electron",
                    "sourceTextHash": sha256_hex(text),
                }
            }),
        )
        .await;
    assert!(child["error"].is_null(), "{child}");
    assert!(child["result"]["id"].is_string());

    // 4. diagnostics.prompt_snapshots.list
    id += 1;
    let snaps = client
        .call(
            id,
            "diagnostics.prompt_snapshots.list",
            json!({ "limit": 20 }),
        )
        .await;
    assert!(snaps["error"].is_null(), "{snaps}");
    assert!(snaps["result"].is_array());

    // 5. classic.conversations.set_active
    id += 1;
    let active = client
        .call(
            id,
            "classic.conversations.set_active",
            json!({ "conversationId": conv_id }),
        )
        .await;
    assert_eq!(active["result"]["ok"], true);

    // 6. core.shutdown
    id += 1;
    let shut = client.call(id, "core.shutdown", json!({})).await;
    assert_eq!(shut["result"]["ok"], true);

    // Zero reverse goal or non-L1 capability host calls occurred!
    assert!(
        client.host_requests.is_empty(),
        "unexpected reverse host calls: {:?}",
        client.host_requests
    );

    shutdown.cancel();
    core_task.await.unwrap().unwrap();
}
