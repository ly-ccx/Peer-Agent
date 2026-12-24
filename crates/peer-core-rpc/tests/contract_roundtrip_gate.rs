//! Real-handler JSON-RPC round-trip contract gate.
//!
//! Spawns a genuine `peer_core_rpc::serve_io` server inside an isolated `TempDir`,
//! invokes production handlers directly (including dirty legacy config files and
//! a running worker with live `RequestPhase` telemetry), and asserts every raw
//! JSON `result` decodes cleanly into the exact `peer_contract::RpcEndpoint::Response`
//! type consumed by the desktop client.

use peer_contract::{
    RpcEndpoint,
    registry::{
        ClassicChatReattach, ClassicConversationsGet, ClassicLlmCatalog, ClassicLlmProvidersGroups,
        ClassicLlmProvidersList, ClassicMcpListCapabilities, ClassicMcpListInstalled,
        ClassicSkillsList, ModelRoutingGet, ProjectBotGet, ProjectBotGetSession,
        ProjectBotHostStatus, ProjectBotList, ProjectGitBranches, ProjectMatterGet,
        ProjectMatterList, ReadUsageSnapshot, RemoteAccessListDevices, RemoteAccessStatus,
        RoutineList, RoutineRuntimeState, RuntimeInstancesList, RuntimeManifestsList,
        RuntimePoolStatus, SandboxHooksList, SandboxStatus, SettingsGet, VaultGlobalRulesGet,
        VaultRulesList,
    },
    responses::WorkerPhaseOrText,
};
use peer_core_rpc::{
    CoreEngine, CoreServerConfig, DaemonRuntimeMeta, PROTOCOL_VERSION, serve_connection,
};
use peer_project_agent::{
    BotProfileStore, CreateBotProfile, ProjectRegistry, session_projection::WorkerPhase,
};
use peer_runtime::{CancellationToken, model::RequestPhase};
use peer_store::{ConversationStore, NewProjectConversation};
use serde_json::{Value, json};
use std::fs;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

struct ContractClient {
    reader: BufReader<tokio::io::ReadHalf<DuplexStream>>,
    writer: tokio::io::WriteHalf<DuplexStream>,
    next_id: u64,
}

impl ContractClient {
    async fn call_raw(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let mut line = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .expect("serialize request");
        line.push(b'\n');
        self.writer.write_all(&line).await.expect("write line");
        self.writer.flush().await.expect("flush line");

        loop {
            let mut raw = String::new();
            let n = self.reader.read_line(&mut raw).await.expect("read line");
            assert!(n > 0, "unexpected EOF waiting for reply to {method}");
            let msg: Value = serde_json::from_str(&raw).expect("parse rpc frame");
            if msg.get("id").and_then(Value::as_u64) == Some(id) && msg.get("method").is_none() {
                return msg;
            }
        }
    }

    async fn call_typed<E: RpcEndpoint>(&mut self, params: Value) -> E::Response {
        let resp = self.call_raw(E::METHOD, params).await;
        assert!(
            resp.get("error").is_none(),
            "RPC '{}' returned error: {resp}",
            E::METHOD
        );
        let result = resp.get("result").cloned().unwrap_or(Value::Null);
        serde_json::from_value::<E::Response>(result.clone()).unwrap_or_else(|err| {
            panic!(
                "peer-contract decode failed for '{}': {err}\nraw result: {result}",
                E::METHOD
            )
        })
    }
}

fn seed_dirty_legacy_configs(home: &std::path::Path) {
    fs::write(
        home.join("settings.json"),
        serde_json::to_string_pretty(&json!({
            "schemaVersion": 3,
            "locale": "zh-CN",
            "appearance": {
                "mode": "dark",
                "customColors": {
                    "light": {"accent": "#2563EB"},
                    "dark": {"foreground": null}
                }
            },
            "desktopColumnWidths": [249.0, 459.0],
            "desktopRosterPins": ["ws-1", null],
            "notifications": {"enabled": "true", "sound": 1, "showPreview": null},
            "updateAutoCheck": "false"
        }))
        .unwrap(),
    )
    .unwrap();

    fs::write(
        home.join("llm-providers.json"),
        serde_json::to_string_pretty(&json!({
            "version": 2,
            "channels": [
                {
                    "id": "ch-legacy",
                    "groupId": "ch-legacy",
                    "provider": "openai",
                    "channelId": "openai-compatible",
                    "authMethod": "api_key",
                    "name": "Legacy Proxy",
                    "baseUrl": "https://api.example.invalid/v1",
                    "apiKeyConfigured": true,
                    "apiKeyMasked": "sk-••••",
                    "spendBudget": {
                        "enabled": "true",
                        "monthlyLimitUsd": 200,
                        "warnThresholds": [0.5, null, 0.85],
                        "anchor": {
                            "periodKey": "2026-12",
                            "amountUsd": 12.5,
                            "capturedAtUtc": "2026-12-01T00:00:00Z",
                            "source": "manual"
                        }
                    },
                    "customHeaders": {"X-Retry": 3, "X-Flag": true, "X-Empty": null},
                    "lastCheckedAt": 1798102800000.0
                },
                {
                    "id": "ch-empty",
                    "groupId": "ch-empty",
                    "provider": "openai",
                    "authMethod": "api_key",
                    "name": null,
                    "baseUrl": null,
                    "createdAt": null
                },
                {
                    "id": "ch-malformed",
                    "groupId": "ch-malformed",
                    "provider": "openai",
                    "authMethod": "api_key",
                    "name": 42,
                    "customHeaders": "X-Legacy: 1",
                    "reasoningEffortMap": {"high": {"budget_tokens": 8192}, "fast": true}
                }
            ],
            "models": [
                {
                    "id": "m-legacy-1",
                    "groupId": "ch-legacy",
                    "model": "gpt-6.3-astra",
                    "modelLabel": "GPT 6.3 Astra",
                    "enabled": "true",
                    "isDefault": 1,
                    "contextWindow": 128000.0,
                    "maxOutputTokens": "16384",
                    "supportsVision": "true",
                    "supportsReasoning": true,
                    "inputPrice": "1.25",
                    "outputPrice": 5.0,
                    "reasoningEffortLevels": ["low", "medium", null, "high"],
                    "reasoningEffortMap": {"low": 1024, "high": 8192, "max": null},
                    "createdAt": 1798102800000.0
                },
                {
                    "id": "m-malformed-1",
                    "groupId": "ch-malformed",
                    "model": "legacy-model",
                    "modelLabel": 99,
                    "reasoningEffortMap": {"high": {"budget_tokens": 4096}, "fast": true},
                    "customHeaders": "X-Bad: true"
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();
}

#[tokio::test]
async fn real_handlers_roundtrip_into_peer_contract_across_all_settings_and_running_worker() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let repo = tmp.path().join("repo");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&repo).unwrap();
    seed_dirty_legacy_configs(&home);

    let ws = ProjectRegistry::new(&home)
        .register(&repo.to_string_lossy(), None)
        .unwrap()
        .workspace_id;
    let conv_store = ConversationStore::new(&home);
    let root_conv = conv_store
        .create_project_conversation(
            &NewProjectConversation {
                id: Some("root-conv-rt"),
                title: "Root",
                workspace_id: &ws,
                workspace_path: repo.to_str(),
                role: "project_agent",
                parent_conversation_id: None,
                mode: "project_agent",
                created_at: "2026-12-24T12:00:00.000Z",
            },
            None,
            None,
        )
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    BotProfileStore::new(&home)
        .create(&CreateBotProfile {
            workspace_id: &ws,
            display_name: "大皮",
            managed: false,
            agent_conversation_id: &root_conv,
            avatar_salt: "",
        })
        .unwrap();

    let worker_conv = conv_store
        .create_project_conversation(
            &NewProjectConversation {
                id: Some("worker-conv-rt"),
                title: "排查分支菜单",
                workspace_id: &ws,
                workspace_path: repo.to_str(),
                role: "work_session",
                parent_conversation_id: Some(&root_conv),
                mode: "project_agent",
                created_at: "2026-12-24T12:20:00.000Z",
            },
            None,
            None,
        )
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let session_id = "sess-rt-codex-33s";
    let plan_id = "plan-rt-codex-33s";
    let plan = json!({
        "planId": plan_id,
        "conversationId": worker_conv,
        "workspaceId": ws,
        "title": "排查对话输入栏分支菜单读取失败",
        "goal": "定位分支列表读取失败原因",
        "status": "running",
        "createdAt": "2026-12-24T12:20:00.000Z",
        "updatedAt": "2026-12-24T12:20:33.000Z",
        "tasks": [],
        "runner": { "status": "running" },
        "sessionExecution": {
            "startedAt": "2026-12-24T12:20:00.000Z",
            "endedAt": null
        },
        "deliveryBinding": {
            "targetBranch": null,
            "requestedIsolation": "none",
            "effectiveIsolation": "none",
            "mainTreeDirty": false
        },
        "delegationOrigin": {
            "workspaceId": ws,
            "sessionId": session_id,
            "workerConversationId": worker_conv,
            "parentConversationId": root_conv,
            "executionGeneration": "gen-rt-1",
            "followUpEpoch": 0,
            "phase": "running",
            "modelSelection": {
                "worker": {
                    "modelId": "gpt-6.3-astra",
                    "reasoningEffort": "medium"
                }
            }
        }
    });
    let plan_dir = home.join("goal-plans");
    fs::create_dir_all(&plan_dir).unwrap();
    fs::write(plan_dir.join(format!("{plan_id}.json")), plan.to_string()).unwrap();
    fs::write(
        plan_dir.join("index.jsonl"),
        format!("{{\"planId\":\"{plan_id}\"}}\n"),
    )
    .unwrap();

    let (client_io, server_io) = tokio::io::duplex(256 * 1024);
    let (server_rd, server_wr) = tokio::io::split(server_io);
    let shutdown = CancellationToken::new();
    let cfg = CoreServerConfig::new("0.2.0-rc.1-test", home.clone());
    let engine = CoreEngine::new(
        cfg,
        shutdown.clone(),
        Some(DaemonRuntimeMeta {
            transport: "local-test".into(),
            endpoint: "isolated-test".into(),
            auth_token: "contract-test-token".into(),
        }),
    )
    .unwrap();
    let server_engine = engine.clone();
    let server_task = tokio::spawn(async move {
        let result = serve_connection(server_engine.clone(), server_rd, server_wr).await;
        server_engine.shutdown_and_drain().await;
        result
    });

    let (rd, wr) = tokio::io::split(client_io);
    let mut client = ContractClient {
        reader: BufReader::new(rd),
        writer: wr,
        next_id: 1,
    };

    let init = client
        .call_raw(
            "core.initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "authToken": "contract-test-token",
                "client": { "name": "contract-roundtrip-gate", "version": "1.0.0" }
            }),
        )
        .await;
    assert!(init.get("error").is_none(), "initialize failed: {init}");

    // 1. project.bot.getSession while running with ALL 5 live RequestPhase variants!
    let live_phase = WorkerPhase::new(&ws, session_id, &plan);
    for (phase, expected_tag) in [
        (RequestPhase::WaitingHeaders, "waiting_headers"),
        (
            RequestPhase::RetryingBackoff {
                attempt: 2,
                delay_ms: 1500,
                timeout: true,
            },
            "retrying_backoff",
        ),
        (
            RequestPhase::Streaming {
                chars: 2048,
                elapsed_ms: 33_000,
            },
            "streaming",
        ),
        (RequestPhase::ExecutingTool, "executing_tool"),
        (RequestPhase::Settling, "settling"),
    ] {
        live_phase.publish(phase);
        let detail = client
            .call_typed::<ProjectBotGetSession>(json!({
                "sessionId": session_id,
                "detail": "report"
            }))
            .await;
        assert!(detail.ok);
        let sess = detail.session.expect("session must be present");
        assert!(
            matches!(
                sess.worker_phase,
                Some(WorkerPhaseOrText::Object(ref obj)) if obj.phase == expected_tag
            ),
            "expected workerPhase={expected_tag}, got {:?}",
            sess.worker_phase
        );
    }
    drop(live_phase);

    // 1b. Terminal/non-running getSession states (completed / failed / paused / awaiting_outcome).
    for (suffix, status, phase, ended_at) in [
        (
            "completed",
            "completed",
            "completed",
            json!("2026-12-24T12:22:00.000Z"),
        ),
        (
            "failed",
            "failed",
            "failed",
            json!("2026-12-24T12:22:00.000Z"),
        ),
        ("paused", "paused", "paused", Value::Null),
        ("awaiting", "blocked", "awaiting_outcome", Value::Null),
    ] {
        let sid = format!("sess-rt-{suffix}");
        let pid = format!("plan-rt-{suffix}");
        let p = json!({
            "planId": pid,
            "conversationId": worker_conv,
            "workspaceId": ws,
            "title": format!("State {suffix}"),
            "goal": "roundtrip state check",
            "status": status,
            "createdAt": "2026-12-24T12:20:00.000Z",
            "updatedAt": "2026-12-24T12:22:00.000Z",
            "tasks": [],
            "runner": { "status": status },
            "sessionExecution": { "startedAt": "2026-12-24T12:20:00.000Z", "endedAt": ended_at },
            "delegationOrigin": {
                "workspaceId": ws,
                "sessionId": sid,
                "workerConversationId": worker_conv,
                "parentConversationId": root_conv,
                "followUpEpoch": 0,
                "phase": phase,
                "modelSelection": { "worker": { "modelId": "gpt-6.3-astra", "reasoningEffort": "medium" } }
            }
        });
        fs::write(plan_dir.join(format!("{pid}.json")), p.to_string()).unwrap();
        let mut idx = fs::read_to_string(plan_dir.join("index.jsonl")).unwrap_or_default();
        idx.push_str(&format!("{{\"planId\":\"{pid}\"}}\n"));
        fs::write(plan_dir.join("index.jsonl"), idx).unwrap();
        let d = client
            .call_typed::<ProjectBotGetSession>(json!({ "sessionId": sid, "detail": "report" }))
            .await;
        assert!(d.ok && d.session.is_some(), "missing session for {suffix}");
    }

    // 2. classic.conversations.get (with persisted nested tool-call segment shapes) & classic.chat.reattach
    conv_store
        .append_classic_message(
            &worker_conv,
            &json!({
                "id": "msg-rt-seg-1",
                "role": "assistant",
                "createdAt": 1798102800000.0,
                "content": "checking branch list",
                "segments": [
                    {
                        "type": "tool-call",
                        "toolCallId": "tc-nested",
                        "tool": "codex.commandExecution",
                        "args": {"edits": [{"target": "a", "replacement": "b"}], "nested": {"limit": 5}},
                        "result": {"status": "failed", "touchedPaths": ["a.rs", null], "error": {"code": "E1", "message": "err", "recoverable": true}, "output": [{"path": "a.rs"}]}
                    },
                    {
                        "type": "tool-call",
                        "toolCallId": "tc-str",
                        "tool": "read_file",
                        "result": "{\"status\":\"success\",\"summary\":\"ok\"}"
                    }
                ]
            }),
        )
        .unwrap();
    let hist = client
        .call_typed::<ClassicConversationsGet>(json!({ "id": worker_conv, "limit": 48 }))
        .await;
    assert!(hist.is_some(), "expected persisted worker window");
    let _ = client
        .call_typed::<ClassicChatReattach>(json!({ "conversationId": worker_conv }))
        .await;

    // 3. classic.llm.providers.groups & classic.llm.providers.list (dirty legacy JSON!)
    let groups = client
        .call_typed::<ClassicLlmProvidersGroups>(json!({}))
        .await;
    assert!(
        !groups.is_empty(),
        "expected legacy groups to decode non-empty"
    );
    let providers = client
        .call_typed::<ClassicLlmProvidersList>(json!({}))
        .await;
    assert!(
        !providers.is_empty(),
        "expected legacy providers to decode non-empty"
    );

    // 4. project.bot.* & project.matter.*
    let bots = client.call_typed::<ProjectBotList>(json!({})).await;
    assert!(bots.ok);
    let _ = client
        .call_typed::<ProjectBotGet>(json!({ "workspaceId": ws }))
        .await;
    let _ = client
        .call_typed::<ProjectBotHostStatus>(json!({ "workspaceId": ws }))
        .await;
    let matters = client
        .call_typed::<ProjectMatterList>(json!({ "workspaceId": ws }))
        .await;
    assert!(matters.ok);
    // project.matter.get returns structured NOT_FOUND envelope when absent.
    let _ = client
        .call_typed::<ProjectMatterGet>(json!({
            "version": 1,
            "workspaceId": ws,
            "matterId": "missing-matter"
        }))
        .await;

    // 5. All settings hydration RPCs + usage + git branches.
    let _ = client.call_typed::<SettingsGet>(json!({})).await;
    let _ = client.call_typed::<ClassicLlmCatalog>(json!({})).await;
    let _ = client.call_typed::<VaultGlobalRulesGet>(json!({})).await;
    let _ = client.call_typed::<RuntimeInstancesList>(json!({})).await;
    let _ = client.call_typed::<RuntimeManifestsList>(json!({})).await;
    let _ = client.call_typed::<RuntimePoolStatus>(json!({})).await;
    let _ = client.call_typed::<ModelRoutingGet>(json!({})).await;
    let _ = client.call_typed::<SandboxStatus>(json!({})).await;
    let _ = client.call_typed::<SandboxHooksList>(json!({})).await;
    let _ = client.call_typed::<VaultRulesList>(json!({})).await;
    let _ = client.call_typed::<RemoteAccessStatus>(json!({})).await;
    let _ = client
        .call_typed::<RemoteAccessListDevices>(json!({}))
        .await;
    let _ = client.call_typed::<RoutineList>(json!({})).await;
    let _ = client.call_typed::<RoutineRuntimeState>(json!({})).await;
    let _ = client.call_typed::<ClassicSkillsList>(json!({})).await;
    let _ = client
        .call_typed::<ClassicMcpListInstalled>(json!({}))
        .await;
    let _ = client
        .call_typed::<ClassicMcpListCapabilities>(json!({}))
        .await;
    let _ = client.call_typed::<ReadUsageSnapshot>(json!({})).await;
    let _ = client
        .call_typed::<ProjectGitBranches>(json!({ "workspaceId": ws }))
        .await;

    // computerUse.policy.get returns either typed PolicyResult or expected unbound -32005.
    let cu = client.call_raw("computerUse.policy.get", json!({})).await;
    if let Some(err) = cu.get("error") {
        assert_eq!(err["code"], -32005, "unexpected computerUse error: {cu}");
    } else {
        let _: peer_contract::responses::PolicyResult =
            serde_json::from_value(cu["result"].clone()).unwrap();
    }

    shutdown.cancel();
    let _ = server_task.await;
}
