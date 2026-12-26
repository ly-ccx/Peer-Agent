//! Real-daemon RPC regression tests for `r45h` Pillar 2:
//! 1. MainChat `worker.delivery.send` during an active foreground turn (`running` / `suspended`
//!    mid-turn slice) stays `queued_for_next_turn`, even after repeated `WithdrawToEdit` (`✎`)
//!    with an image attachment and resend.
//! 2. Direct `project.bot.submitInput` during an active foreground turn is atomically diverted
//!    into `v11 worker_deliveries` (`status == "queued_for_next_turn"`), appears in
//!    `worker.queue.list`, produces ZERO premature `排队中` bubbles in `project.bot.readConversation`,
//!    and resumes cleanly once the active turn settles.

use peer_core_rpc::{CoreServerConfig, PROTOCOL_VERSION, serve_io};
use peer_project_agent::NativeProjectHost;
use peer_runtime::CancellationToken;
use peer_store::matter::v10::actor_for;
use rusqlite::params;
use serde_json::{Value, json};
use std::{fs, path::Path, time::Duration};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

struct Client {
    reader: BufReader<tokio::io::ReadHalf<DuplexStream>>,
    writer: tokio::io::WriteHalf<DuplexStream>,
    next_id: u64,
}

impl Client {
    async fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let mut line = serde_json::to_vec(&json!({
            "jsonrpc": "2.0", "id": id, "method": method, "params": params,
        }))
        .expect("serialize");
        line.push(b'\n');
        self.writer.write_all(&line).await.expect("write");
        self.writer.flush().await.expect("flush");
        loop {
            let mut raw = String::new();
            let n = self.reader.read_line(&mut raw).await.expect("read");
            assert!(n > 0, "eof waiting for {method}");
            let msg: Value = serde_json::from_str(&raw).expect("parse");
            if msg.get("id").and_then(Value::as_u64) == Some(id) && msg.get("method").is_none() {
                return msg;
            }
        }
    }
}

async fn spawn_server(data_home: &Path) -> (Client, tokio::task::JoinHandle<std::io::Result<()>>) {
    let (client_stream, server_stream) = tokio::io::duplex(512 * 1024);
    let (server_read, server_write) = tokio::io::split(server_stream);
    let (client_read, client_write) = tokio::io::split(client_stream);
    let config = CoreServerConfig {
        reverse_request_timeout: Duration::from_secs(5),
        ..CoreServerConfig::new("0.2.0-rc.1-test", data_home.to_path_buf())
    };
    let handle = tokio::spawn(serve_io(
        server_read,
        server_write,
        config,
        CancellationToken::new(),
    ));
    let mut client = Client {
        reader: BufReader::new(client_read),
        writer: client_write,
        next_id: 1,
    };
    let init = client
        .call(
            "core.initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "client": { "name": "r45h-queue-diversion-test", "version": "0.2.0-rc.1" },
            }),
        )
        .await;
    assert!(init["error"].is_null(), "init failed: {init}");
    (client, handle)
}

#[tokio::test]
async fn r45h_submit_input_and_edit_resend_during_active_turn_diverts_to_queue_tray() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let ws_dir = temp.path().join("ws");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws_dir).unwrap();
    fs::write(
        home.join("llm-providers.json"),
        json!({
            "version": 2,
            "channels": [{
                "id": "openai",
                "provider": "openai",
                "channelId": "openai-compatible",
                "authMethod": "api_key",
                "apiKeyConfigured": true,
                "baseUrl": "http://127.0.0.1:1/v1"
            }],
            "models": [{
                "id": "mock-entry",
                "model": "mock-e2e-model",
                "groupId": "openai",
                "enabled": true,
                "apiKeyConfigured": true
            }]
        })
        .to_string(),
    )
    .unwrap();

    let host = NativeProjectHost::new(&home, "r45h-test-host", Some(2)).unwrap();
    let (entry, profile) = host.bind_workspace(&ws_dir, Some("大皮")).unwrap();
    let ws = entry.workspace_id.clone();
    let conv_id = host.logical_main(&profile).unwrap();

    // Seed an active foreground attempt (`suspended` = mid-turn multi-step slice where
    // in-memory `active_turns` may momentarily not hold the key).
    let actor = actor_for(&home).unwrap();
    let now_ms = chrono::Utc::now().timestamp_millis();
    actor
        .write(peer_store::matter::v10::Durability::Strong, {
            let conv_id = conv_id.clone();
            move |conn| {
                conn.execute(
                    "INSERT INTO turn_attempts(
                        model_turn_id, attempt_id, logical_conversation_id, attempt_kind,
                        input_id, input_ref, idempotency_key, fingerprint,
                        state, retryable, created_at, updated_at, version
                     ) VALUES('turn-active-54', 'att-active-54', ?1, 'foreground', 'inp-54', 'inp-54', 'idem-54', 'fp-54', 'suspended', 0, ?2, ?2, 1)",
                    params![conv_id, now_ms],
                )
                .map_err(|e| peer_store::matter::v10::ActorError {
                    kind: peer_store::matter::v10::ActorErrorKind::Store,
                    message: e.to_string(),
                })?;
                Ok(((), false))
            }
        })
        .unwrap();
    assert!(
        actor
            .has_active_foreground_attempt(&ws, Some(&conv_id))
            .unwrap()
    );

    let (mut client, server) = spawn_server(&home).await;
    let sample_png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+X2dIAAAAASUVORK5CYII=";

    // 1. Send image + text via `worker.delivery.send` -> MUST queue (`queued_for_next_turn`) even though `active_turns` is empty!
    let send1 = client
        .call(
            "worker.delivery.send",
            json!({
                "workspaceId": ws,
                "targetKind": "main_chat",
                "targetId": conv_id,
                "operationId": "qmsg-r45h-1",
                "text": "这个隐藏吧，或者合并到左侧的机器人的名称那里",
                "intent": "followup",
                "attachments": [{
                    "id": "shot-1",
                    "name": "shot.png",
                    "kind": "image",
                    "mimeType": "image/png",
                    "dataUrl": sample_png,
                    "sizeBytes": 68
                }]
            }),
        )
        .await;
    assert_eq!(send1["result"]["ok"], true, "{send1}");
    assert_eq!(
        send1["result"]["outcome"], "queued_for_next_turn",
        "must queue during suspended foreground slice: {send1}"
    );

    // 2. WithdrawToEdit (`✎`) -> restores text + image attachment; tray becomes empty.
    let withdraw = client
        .call(
            "worker.queue.action",
            json!({
                "workspaceId": ws,
                "targetKind": "main_chat",
                "targetId": conv_id,
                "action": "withdraw_to_edit",
                "queueId": "qmsg-r45h-1",
                "expectedVersion": 1
            }),
        )
        .await;
    assert_eq!(withdraw["result"]["ok"], true, "{withdraw}");
    assert_eq!(
        withdraw["result"]["restoredText"],
        "这个隐藏吧，或者合并到左侧的机器人的名称那里"
    );
    assert_eq!(
        withdraw["result"]["restoredAttachments"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // 3. Re-send restored text + image via `worker.delivery.send` during suspended slice ->
    //    MUST STILL return `queued_for_next_turn` (NEVER `resumed_in_place`)!
    let send2 = client
        .call(
            "worker.delivery.send",
            json!({
                "workspaceId": ws,
                "targetKind": "main_chat",
                "targetId": conv_id,
                "operationId": "qmsg-r45h-2",
                "text": "这个隐藏吧，或者合并到左侧的机器人的名称那里（已编辑）",
                "intent": "followup",
                "attachments": withdraw["result"]["restoredAttachments"]
            }),
        )
        .await;
    assert_eq!(send2["result"]["ok"], true, "{send2}");
    assert_eq!(
        send2["result"]["outcome"], "queued_for_next_turn",
        "resend after ✎ MUST stay in queue tray: {send2}"
    );

    // 4. Direct `project.bot.submitInput` while foreground turn is active ->
    //    MUST atomically divert into `worker_deliveries` (`status == "queued_for_next_turn"`),
    //    NOT create a premature `排队中` bubble in `readConversation`!
    let direct_submit = client
        .call(
            "project.bot.submitInput",
            json!({
                "workspaceId": ws,
                "inputId": "inp-r45h-direct-race",
                "surface": "desktop",
                "text": "竞态直接调用 submitInput 也必须进托盘"
            }),
        )
        .await;
    assert_eq!(direct_submit["result"]["ok"], true, "{direct_submit}");
    assert_eq!(
        direct_submit["result"]["status"], "queued_for_next_turn",
        "submitInput during active turn must divert to queue tray: {direct_submit}"
    );

    // Verify `worker.queue.list` holds BOTH items in FIFO order.
    let list = client
        .call(
            "worker.queue.list",
            json!({
                "workspaceId": ws,
                "targetKind": "main_chat",
                "targetId": conv_id
            }),
        )
        .await;
    let items = list["result"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "expected 2 queued items: {list}");
    assert_eq!(items[0]["queueId"], "qmsg-r45h-2");
    assert_eq!(items[1]["queueId"], "inp-r45h-direct-race");

    // Verify `project.bot.readConversation` has ZERO premature bubbles for either queued message!
    let conv = client
        .call("project.bot.readConversation", json!({ "workspaceId": ws }))
        .await;
    let msgs = conv["result"]["messages"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    for forbidden in ["这个隐藏吧", "竞态直接调用 submitInput"] {
        assert!(
            !msgs
                .iter()
                .any(|m| m["content"].as_str().is_some_and(|c| c.contains(forbidden))),
            "premature bubble leaked into readConversation for `{forbidden}`: {conv}"
        );
    }

    // 5. Mark the foreground turn `answered` -> `has_active_foreground_attempt` becomes false.
    //    Under ADR 176 strict FIFO ordering, while earlier items remain queued in `worker_deliveries`,
    //    a new `submitInput` still appends to the queue instead of leapfrogging them. Once queued
    //    items are cleared and the slot is Idle, a fresh `submitInput` submits directly!
    actor
        .write(peer_store::matter::v10::Durability::Strong, move |conn| {
            conn.execute(
                "UPDATE turn_attempts SET state='answered', updated_at=?1 WHERE attempt_id='att-active-54'",
                params![now_ms + 1000],
            )
            .map_err(|e| peer_store::matter::v10::ActorError {
                kind: peer_store::matter::v10::ActorErrorKind::Store,
                message: e.to_string(),
            })?;
            Ok(((), false))
        })
        .unwrap();
    assert!(
        !actor
            .has_active_foreground_attempt(&ws, Some(&conv_id))
            .unwrap()
    );
    let fifo_while_queued = client
        .call(
            "project.bot.submitInput",
            json!({
                "workspaceId": ws,
                "inputId": "inp-r45h-fifo-behind-queue",
                "surface": "desktop",
                "text": "队列非空时按 FIFO 排在后面"
            }),
        )
        .await;
    assert_eq!(
        fifo_while_queued["result"]["ok"], true,
        "{fifo_while_queued}"
    );
    assert_eq!(
        fifo_while_queued["result"]["status"], "queued_for_next_turn",
        "must not leapfrog existing queued items: {fifo_while_queued}"
    );

    // Clear all queued items and transition the execution slot to Idle.
    let list_all = client
        .call(
            "worker.queue.list",
            json!({
                "workspaceId": ws,
                "targetKind": "main_chat",
                "targetId": conv_id
            }),
        )
        .await;
    for item in list_all["result"]["items"].as_array().unwrap() {
        let del = client
            .call(
                "worker.queue.action",
                json!({
                    "workspaceId": ws,
                    "targetKind": "main_chat",
                    "targetId": conv_id,
                    "action": "cancel",
                    "queueId": item["queueId"],
                    "expectedVersion": item["version"]
                }),
            )
            .await;
        assert_eq!(del["result"]["ok"], true, "{del}");
    }
    actor
        .set_slot_phase(
            ws.clone(),
            peer_store::matter::v11::DeliveryTargetKind::MainChat,
            conv_id.clone(),
            peer_store::matter::v11::ExecutionSlotPhase::Idle,
            None,
            Some(false),
            Some(peer_store::matter::v11::QueueDrainPolicy::Auto),
            Some(None),
            None,
            peer_store::matter::v11::DeliveryEngineKind::Acp,
            false,
            now_ms + 2000,
        )
        .unwrap();

    let after_settle = client
        .call(
            "project.bot.submitInput",
            json!({
                "workspaceId": ws,
                "inputId": "inp-r45h-after-settle",
                "surface": "desktop",
                "text": "回合结束后正常入时间线"
            }),
        )
        .await;
    assert_eq!(after_settle["result"]["ok"], true, "{after_settle}");
    assert_ne!(
        after_settle["result"]["status"], "queued_for_next_turn",
        "idle MainChat with empty queue should submit directly: {after_settle}"
    );

    drop(client);
    let _ = server.await;
}
