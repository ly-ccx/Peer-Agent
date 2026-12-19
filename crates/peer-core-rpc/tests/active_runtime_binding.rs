//! `project.bot.list` and `project.bot.get` project the live thread's engine.

use peer_core_rpc::{CoreServerConfig, PROTOCOL_VERSION, serve_io};
use peer_project_agent::{BotProfileStore, NativeProjectHost};
use peer_protocol::runtime_harness::{RuntimeBinding, RuntimeKind};
use peer_runtime::CancellationToken;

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

async fn spawn(data_home: &Path) -> (Client, tokio::task::JoinHandle<std::io::Result<()>>) {
    let (client_stream, server_stream) = tokio::io::duplex(512 * 1024);
    let (server_read, server_write) = tokio::io::split(server_stream);
    let (client_read, client_write) = tokio::io::split(client_stream);
    let config = CoreServerConfig {
        reverse_request_timeout: Duration::from_secs(5),
        ..CoreServerConfig::new("0.1.0-test", data_home.to_path_buf())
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
                "client": { "name": "active-runtime-binding", "version": "0.1.0" },
            }),
        )
        .await;
    assert!(init["error"].is_null(), "init failed: {init}");
    (client, handle)
}

#[tokio::test]
async fn project_bot_list_and_get_return_the_live_thread_engine() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let runtime = peer_runtime::manifest::RuntimeInstanceStore::new(&home);
    let mut instance = peer_runtime::manifest::preset(
        peer_runtime::manifest::ManifestCatalog::get("codex").unwrap(),
    )
    .settings;
    instance.instance_id = "codex-default".into();
    runtime
        .upsert(
            peer_protocol::runtime_manifest::RuntimeInstanceUpsertInput {
                expected_revision: Some(runtime.list().unwrap().revision),
                instance,
            },
        )
        .unwrap();
    let profiles = BotProfileStore::new(&home);
    let host = NativeProjectHost::new(&home, "test", Some(1)).unwrap();
    let bind = |name: &str, binding: RuntimeBinding, default: RuntimeBinding| {
        let repo = temp.path().join(name);
        fs::create_dir(&repo).unwrap();
        let (entry, p) = host.bind_workspace(&repo, Some(name)).unwrap();
        let w = entry.workspace_id;
        let l = host.logical_main(&p).unwrap();
        host.ensure_lease(&w).unwrap();
        host.set_direct_thread_runtime(&w, Some(&l), &binding)
            .unwrap();
        profiles.set_runtime_binding(&w, Some(default)).unwrap();
        assert_eq!(host.logical_main(&p).unwrap(), l);
        w
    };
    let external = RuntimeBinding {
        kind: RuntimeKind::Codex,
        instance_id: Some("codex-default".into()),
        ..Default::default()
    };
    let ws_codex = bind("codex", external.clone(), RuntimeBinding::default());
    let ws_peer = bind("peer", RuntimeBinding::default(), external);
    host.close();
    let (mut client, server) = spawn(&home).await;
    let listed = client.call("project.bot.list", json!({})).await["result"].clone();
    assert_eq!(listed["ok"], true, "{listed}");
    let items = listed["items"].as_array().expect("items");
    let item = |id: &str| {
        items
            .iter()
            .find(|item| item["workspaceId"] == id)
            .unwrap_or_else(|| panic!("missing {id}"))
    };

    let codex = item(&ws_codex);
    assert_eq!(codex["profile"]["runtimeBinding"]["kind"], "peer");
    assert_eq!(codex["activeRuntimeBinding"]["kind"], "codex");
    assert_eq!(codex["activeRuntimeBinding"]["instanceId"], "codex-default");
    let got_codex = client
        .call("project.bot.get", json!({ "workspaceId": &ws_codex }))
        .await["result"]
        .clone();
    assert_eq!(
        got_codex["item"]["activeRuntimeBinding"],
        codex["activeRuntimeBinding"]
    );

    let peer = item(&ws_peer);
    assert_eq!(peer["profile"]["runtimeBinding"]["kind"], "codex");
    assert_eq!(peer["activeRuntimeBinding"]["kind"], "peer");
    let got_peer = client
        .call("project.bot.get", json!({ "workspaceId": &ws_peer }))
        .await["result"]
        .clone();
    assert_eq!(got_peer["item"]["activeRuntimeBinding"]["kind"], "peer");

    let _ = client.call("core.shutdown", json!({})).await;
    drop(client);
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn submit_input_preserves_attachment_reasons_and_public_runtime_code() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let ws_path = dir.path().join("ws-att-rpc");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&ws_path).unwrap();

    let rt_store = peer_runtime::manifest::RuntimeInstanceStore::new(&home);
    let mut codex_settings = peer_runtime::manifest::preset(
        peer_runtime::manifest::ManifestCatalog::get("codex").unwrap(),
    )
    .settings;
    codex_settings.instance_id = "codex-default".into();
    let upserted = rt_store
        .upsert(
            peer_protocol::runtime_manifest::RuntimeInstanceUpsertInput {
                expected_revision: Some(rt_store.list().unwrap().revision),
                instance: codex_settings,
            },
        )
        .unwrap();

    let (mut client, server) = spawn(&home).await;
    let configured = client
        .call("project.bot.hostConfigure", json!({ "enabled": true }))
        .await;
    assert_eq!(configured["result"]["enabled"], true, "{configured}");
    let created = client
        .call(
            "project.bot.create",
            json!({
                "workspacePath": ws_path.to_string_lossy(),
                "displayName": "Attachment RPC Bot",
                "startFamiliarize": false,
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(created["ok"], true, "{created}");
    let workspace_id = created["profile"]["workspaceId"]
        .as_str()
        .unwrap()
        .to_owned();
    let conv_id = created["logicalConversationId"]
        .as_str()
        .or_else(|| created["profile"]["logicalConversationId"].as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            let bot = BotProfileStore::new(&home)
                .read(&workspace_id)
                .unwrap()
                .registration_id
                .unwrap();
            peer_store::matter::v10::MatterKernelV10::open_live(&home)
                .unwrap()
                .logical_for_bot(&workspace_id, &bot)
                .unwrap()
                .unwrap()
        });
    let changed=client.call("project.conversation.setRuntime",json!({"workspaceId":workspace_id,"conversationId":conv_id,"runtimeBinding":{"kind":"codex","instanceId":"codex-default"}})).await;
    assert_eq!(changed["result"]["ok"], true, "{changed}");
    // 1. Tampered PNG magic bytes -> CONVERSATION_ATTACHMENT_MIME_UNSUPPORTED (not INVALID_INPUT)
    let bad_mime = client
        .call(
            "project.bot.submitInput",
            json!({
                "workspaceId": workspace_id,
                "conversationId": conv_id,
                "inputId": "rpc-bad-mime",
                "surface": "desktop",
                "text": "?",
                "attachments": [{
                    "id": "a1",
                    "name": "fake.png",
                    "mimeType": "image/png",
                    "size": 10,
                    "kind": "image",
                    "dataUrl": "data:image/png;base64,bm90IGEgcG5nIQ==",
                }],
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(bad_mime["ok"], false, "{bad_mime}");
    assert_eq!(
        bad_mime["code"], "CONVERSATION_ATTACHMENT_MIME_UNSUPPORTED",
        "{bad_mime}"
    );

    // 2. Unsupported binary attachment -> CONVERSATION_ATTACHMENT_UNSUPPORTED (not INVALID_INPUT)
    let bad_bin = client
        .call(
            "project.bot.submitInput",
            json!({
                "workspaceId": workspace_id,
                "conversationId": conv_id,
                "inputId": "rpc-bad-bin",
                "surface": "desktop",
                "text": "?",
                "attachments": [{
                    "id": "a2",
                    "name": "archive.zip",
                    "mimeType": "application/zip",
                    "size": 128,
                    "kind": "unsupported",
                }],
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(bad_bin["ok"], false, "{bad_bin}");
    assert_eq!(
        bad_bin["code"], "CONVERSATION_ATTACHMENT_UNSUPPORTED",
        "{bad_bin}"
    );

    // 3. A cached negative capability maps to the canonical recovery code and retains the precise reason.
    let frozen = peer_runtime::manifest::FrozenRuntimeInstance {
        revision: upserted.revision,
        instance: upserted.instance,
    };
    peer_runtime::harness::record_image_input_support(&frozen, Some(false));
    let no_img = client
        .call(
            "project.bot.submitInput",
            json!({
                "workspaceId": workspace_id,
                "conversationId": conv_id,
                "inputId": "rpc-no-img",
                "surface": "desktop",
                "text": "?",
                "attachments": [{
                    "id": "a3",
                    "name": "ok.png",
                    "mimeType": "image/png",
                    "size": 16,
                    "kind": "image",
                    "dataUrl": "data:image/png;base64,iVBORw0KGgoAAAANSUhEUg==",
                }],
            }),
        )
        .await["result"]
        .clone();
    peer_runtime::harness::record_image_input_support(&frozen, Some(true));
    assert_eq!(no_img["ok"], false, "{no_img}");
    assert_eq!(no_img["code"], "RUNTIME_ATTACHMENT_UNSUPPORTED", "{no_img}");
    assert_eq!(
        no_img["message"], "CONVERSATION_RUNTIME_IMAGE_UNSUPPORTED",
        "{no_img}"
    );

    let _ = client.call("core.shutdown", json!({})).await;
    drop(client);
    server.await.unwrap().unwrap();
}
