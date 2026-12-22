use peer_core_rpc::{CoreServerConfig, PROTOCOL_VERSION, serve_io};
use peer_project_agent::{
    BotProfileStore, CreateBotProfile, CreateObjectiveRequest, MemoryStore, ObjectiveBudget,
    ObjectiveMilestone, ObjectiveStore, ProjectInbox, ProjectRegistry, SubmitInputRequest,
    WriteMemoryRequest, now_iso, sha256_hex,
};
use peer_runtime::CancellationToken;
use peer_store::{
    ApprovalStore, ConversationStore, HostApproval, HostIdentity, HostLeaseStore, HostSurface,
    NewProjectConversation,
};
use serde_json::{Value, json};
use std::{fs, path::Path, time::Duration};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

struct ProjectTestClient {
    reader: BufReader<tokio::io::ReadHalf<DuplexStream>>,
    writer: tokio::io::WriteHalf<DuplexStream>,
    next_id: u64,
    notifications: Vec<Value>,
}

impl ProjectTestClient {
    async fn call(&mut self, method: &str, params: Value) -> Value {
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
            if msg.get("id").is_none() && msg.get("method").is_some() {
                self.notifications.push(msg);
            }
        }
    }
}

fn migrate_profile_history(home: &std::path::Path) {
    peer_store::matter::MatterStore::new(home)
        .create_legacy_fixture()
        .unwrap();
    let guard = peer_store::matter::v10::cutover::OfflineIsolation::acquire(home, true, true, true)
        .unwrap();
    peer_project_agent::vnext::offline::migrate(&guard).unwrap();
}
fn historical_anchor(home: &std::path::Path, w: &str, source: &str, id: &str) -> String {
    use peer_store::matter::v10::{LegacyAnchorResolution, MatterKernelV10};
    let bot = peer_project_agent::BotProfileStore::new(home)
        .read(w)
        .unwrap()
        .registration_id
        .unwrap();
    let k = MatterKernelV10::open_live(home).unwrap();
    let LegacyAnchorResolution::Resolved {
        deterministic_message_id,
        ..
    } = k.resolve_legacy_anchor(w, &bot, source, id, None).unwrap()
    else {
        panic!("missing {id}")
    };
    deterministic_message_id
}
async fn spawn_server(
    data_home: &Path,
) -> (
    ProjectTestClient,
    tokio::task::JoinHandle<std::io::Result<()>>,
) {
    spawn_project_connection(data_home, None).await
}
async fn spawn_project_connection(
    data_home: &Path,
    token: Option<&str>,
) -> (
    ProjectTestClient,
    tokio::task::JoinHandle<std::io::Result<()>>,
) {
    let (client_stream, server_stream) = tokio::io::duplex(512 * 1024);
    let (server_read, server_write) = tokio::io::split(server_stream);
    let (client_read, client_write) = tokio::io::split(client_stream);
    let shutdown = CancellationToken::new();
    let config = CoreServerConfig {
        reverse_request_timeout: Duration::from_secs(5),
        ..CoreServerConfig::new("0.1.0-test", data_home.to_path_buf())
    };
    let handle = if let Some(auth_token) = token {
        let engine = peer_core_rpc::CoreEngine::new(
            config,
            shutdown,
            Some(peer_core_rpc::DaemonRuntimeMeta {
                transport: "local-test".into(),
                endpoint: "isolated-test".into(),
                auth_token: auth_token.into(),
            }),
        )
        .unwrap();
        tokio::spawn(async move {
            let result =
                peer_core_rpc::serve_connection(engine.clone(), server_read, server_write).await;
            engine.shutdown_and_drain().await;
            result
        })
    } else {
        tokio::spawn(serve_io(server_read, server_write, config, shutdown))
    };
    let mut client = ProjectTestClient {
        reader: BufReader::new(client_read),
        writer: client_write,
        next_id: 1,
        notifications: Vec::new(),
    };
    if token.is_some() {
        let rejected = client.call("core.initialize",json!({"protocolVersion":PROTOCOL_VERSION,
            "client":{"name":"project-domain-test","version":"0.1.0"},"authToken":"incorrect-test-token"})).await;
        assert!(rejected["error"].is_object(), "{rejected}");
        let denied = client.call("vault.browserGrants.revoke", json!({})).await;
        assert!(denied["error"].is_object(), "{denied}");
    }
    let init = client
        .call(
            "core.initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "authToken": token,
                "client": { "name": "project-domain-test", "version": "0.1.0" },
            }),
        )
        .await;
    assert!(init["error"].is_null(), "init failed: {init}");
    (client, handle)
}

#[tokio::test]
async fn project_memory_objectives_and_profile_policy_roundtrip() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    fs::create_dir_all(&home).unwrap();

    // Create Bot profile & its canonical conversation in ConversationStore.
    let conv_store = ConversationStore::new(&home);
    let conv_meta = conv_store
        .create_project_conversation(
            &NewProjectConversation {
                id: Some("conv-bot-1"),
                title: "项目助理",
                workspace_id: "ws-1",
                workspace_path: None,
                role: "project_agent",
                parent_conversation_id: None,
                mode: "project_agent",
                created_at: &now_iso(),
            },
            None,
            None,
        )
        .unwrap();
    assert_eq!(conv_meta["id"], "conv-bot-1");

    let profiles = BotProfileStore::new(&home);
    profiles
        .create(&CreateBotProfile {
            workspace_id: "ws-1",
            display_name: "登录助手",
            managed: false,
            agent_conversation_id: "conv-bot-1",
            avatar_salt: "",
        })
        .unwrap();

    // Seed memory items + conflicting pair.
    let mem_store = MemoryStore::new(&home);
    let m1 = mem_store
        .write(&WriteMemoryRequest {
            scope: "project",
            workspace_id: Some("ws-1"),
            kind: "fact",
            text: "登录页在 src/login.tsx",
            trust: "stated",
            source_refs: vec!["m-user".into()],
            pinned: false,
            anchor_message_id: Some("m-user"),
            expires_at: None,
            topic_key: None,
            topic_value: None,
            file_anchors: None,
        })
        .unwrap();
    let p_file = mem_store.project_file("ws-1").unwrap();
    let conf_a = json!({
        "id": "mem-conf-a", "scope": "project", "kind": "fact", "text": "Choice A",
        "trust": "verified", "sourceRefs": ["ev1"], "pinned": false, "status": "conflicted",
        "confirmedCount": 1, "createdAt": "2026-10-01T00:00:00.000Z", "updatedAt": "2026-10-01T00:00:00.000Z",
        "workspaceId": "ws-1", "topicKey": "choice", "topicValue": "a",
        "conflictId": "memory:mem-conf-a", "conflictsWith": ["mem-conf-b"]
    });
    let conf_b = json!({
        "id": "mem-conf-b", "scope": "project", "kind": "fact", "text": "Choice B",
        "trust": "verified", "sourceRefs": ["ev2"], "pinned": false, "status": "conflicted",
        "confirmedCount": 1, "createdAt": "2026-10-01T00:00:00.000Z", "updatedAt": "2026-10-01T00:00:00.000Z",
        "workspaceId": "ws-1", "topicKey": "choice", "topicValue": "b",
        "conflictId": "memory:mem-conf-a", "conflictsWith": ["mem-conf-a"]
    });
    {
        use std::io::Write;
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&p_file)
            .unwrap();
        writeln!(f, "{conf_a}\n{conf_b}").unwrap();
    }

    // Seed an objective + TS watch-state.json runtime overlay.
    let obj_store = ObjectiveStore::new(&home);
    let (obj, _) = obj_store
        .create(&CreateObjectiveRequest {
            workspace_id: "ws-1",
            project_agent_conversation_id: "conv-bot-1",
            origin_message_id: "input-0",
            title: "守护登录测试",
            outcome: "保持 auth 测试全绿",
            autonomy: "propose",
            created_by: "user_request",
            watches: vec![json!({
                "watchId": "w-auth",
                "kind": "schedule",
                "probe": { "type": "deterministic", "check": "file_hash", "spec": { "path": "package.json" } }
            })],
            milestones: vec![ObjectiveMilestone {
                id: "ms-1".into(),
                title: "接入核心".into(),
                status: "active".into(),
                session_ids: vec![],
            }],
            success_signals: vec![],
            budget: Some(ObjectiveBudget::default()),
            deadline: None,
            request_id: None,
        })
        .unwrap();

    let watch_hash = sha256_hex(format!("{}:w-auth", obj.objective_id).as_bytes());
    let today_at = now_iso();
    let watch_state_dir = home.join("project-runtime").join("ws-1").join("objectives");
    fs::create_dir_all(&watch_state_dir).unwrap();
    fs::write(
        watch_state_dir.join("watch-state.json"),
        json!({
            "schemaVersion": 1,
            "watches": {
                watch_hash: { "lastDigest": "abc123", "lastObservationAt": today_at }
            },
            "reservations": {
                "exec-1": { "objectiveId": obj.objective_id, "executionKey": "k-1", "at": today_at, "status": "completed" }
            }
        })
        .to_string(),
    )
    .unwrap();

    let (mut client, server_handle) = spawn_server(&home).await;

    // --- 1. project.memory.* ---
    let listed = client
        .call(
            "project.memory.list",
            json!({ "workspaceId": "ws-1", "ids": [m1.id] }),
        )
        .await["result"]
        .clone();
    assert_eq!(listed["ok"], true);
    assert_eq!(listed["memoryEnabled"], true);
    assert_eq!(listed["items"].as_array().unwrap().len(), 1);

    let pinned = client
        .call(
            "project.memory.pin",
            json!({ "workspaceId": "ws-1", "id": m1.id, "pinned": true }),
        )
        .await["result"]
        .clone();
    assert_eq!(pinned["ok"], true);
    assert_eq!(pinned["item"]["pinned"], true);

    let forgot = client
        .call(
            "project.memory.forget",
            json!({ "workspaceId": "ws-1", "id": m1.id }),
        )
        .await["result"]
        .clone();
    assert_eq!(forgot["ok"], true);
    assert_eq!(forgot["item"]["status"], "forgotten");

    let restored = client
        .call(
            "project.memory.restore",
            json!({ "workspaceId": "ws-1", "id": m1.id }),
        )
        .await["result"]
        .clone();
    assert_eq!(restored["ok"], true);
    assert_eq!(restored["item"]["status"], "active");

    let edited = client
        .call(
            "project.memory.edit",
            json!({ "workspaceId": "ws-1", "id": m1.id, "text": "登录页在 src/auth/login.tsx" }),
        )
        .await["result"]
        .clone();
    assert_eq!(edited["ok"], true);
    assert_eq!(edited["revokedId"], m1.id);
    assert_eq!(edited["item"]["text"], "登录页在 src/auth/login.tsx");

    let conflict_req = client
        .call(
            "project.memory.restore",
            json!({ "workspaceId": "ws-1", "id": "mem-conf-a" }),
        )
        .await["result"]
        .clone();
    assert_eq!(conflict_req["ok"], false);
    assert_eq!(conflict_req["code"], "CONFLICT_CHOICE_REQUIRED");

    let conflict_wrong_ws = client
        .call(
            "project.memory.restore",
            json!({ "workspaceId": "ws-2", "id": "mem-conf-b", "resolveConflict": true }),
        )
        .await["result"]
        .clone();
    assert_eq!(conflict_wrong_ws["ok"], false);
    assert_eq!(conflict_wrong_ws["code"], "NOT_FOUND");

    let resolved = client
        .call(
            "project.memory.restore",
            json!({ "workspaceId": "ws-1", "id": "mem-conf-b", "resolveConflict": true }),
        )
        .await["result"]
        .clone();
    assert_eq!(resolved["ok"], true);
    assert_eq!(resolved["item"]["status"], "active");

    let sw = client
        .call(
            "project.memory.setSwitches",
            json!({ "workspaceId": "ws-1", "memoryEnabled": false }),
        )
        .await["result"]
        .clone();
    assert_eq!(sw["ok"], true);
    assert_eq!(sw["memoryEnabled"], false);

    // --- 2. project.objectives.* ---
    let obj_list = client
        .call("project.objectives.list", json!({ "workspaceId": "ws-1" }))
        .await["result"]
        .clone();
    assert_eq!(obj_list["ok"], true);
    assert_eq!(obj_list["items"].as_array().unwrap().len(), 1);
    assert_eq!(obj_list["items"][0]["watches"][0]["lastDigest"], "abc123");
    assert_eq!(obj_list["items"][0]["usage"]["probes"], 1);

    let update_ok = client
        .call(
            "project.objectives.update",
            json!({
                "workspaceId": "ws-1",
                "objectiveId": obj.objective_id,
                "requestId": "req-upd-1",
                "expectedVersion": 1,
                "patch": {
                    "autonomy": "act",
                    "autoAccept": true,
                    "budget": { "maxAutoSessionsPerDay": 2, "maxProbeRunsPerDay": 120 }
                }
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(update_ok["ok"], true, "update failed: {update_ok}");
    assert_eq!(update_ok["item"]["version"], 2);
    assert_eq!(update_ok["item"]["autonomy"], "act");
    assert_eq!(update_ok["item"]["autoAccept"], true);
    assert_eq!(update_ok["conversationId"], "conv-bot-1");
    assert!(
        update_ok["appendedMessage"]["content"]
            .as_str()
            .unwrap()
            .contains("允许这个目标自动签收任务")
    );

    // Idempotent replay with same requestId returns saved result without bumping version.
    let update_replay = client
        .call(
            "project.objectives.update",
            json!({
                "workspaceId": "ws-1",
                "objectiveId": obj.objective_id,
                "requestId": "req-upd-1",
                "patch": {
                    "autonomy": "act",
                    "autoAccept": true,
                    "budget": { "maxAutoSessionsPerDay": 2, "maxProbeRunsPerDay": 120 }
                }
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(update_replay["ok"], true);
    assert_eq!(update_replay["replayed"], true);
    assert_eq!(update_replay["item"]["version"], 2);

    // Reused requestId with altered payload fails cleanly.
    let reused = client
        .call(
            "project.objectives.update",
            json!({
                "workspaceId": "ws-1",
                "objectiveId": obj.objective_id,
                "requestId": "req-upd-1",
                "patch": { "autonomy": "propose" }
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(reused["ok"], false);
    assert_eq!(reused["code"], "REQUEST_ID_REUSED");

    // Unproven done milestone (empty sessionIds) rejected.
    let unproven = client
        .call(
            "project.objectives.update",
            json!({
                "workspaceId": "ws-1",
                "objectiveId": obj.objective_id,
                "requestId": "req-unproven",
                "patch": {
                    "milestones": [{ "id": "ms-1", "title": "接入核心", "status": "done", "sessionIds": [] }]
                }
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(unproven["ok"], false);
    assert_eq!(unproven["code"], "MILESTONE_UNPROVEN");

    let paused = client
        .call(
            "project.objectives.pause",
            json!({ "workspaceId": "ws-1", "objectiveId": obj.objective_id, "requestId": "req-pause-1" }),
        )
        .await["result"]
        .clone();
    assert_eq!(paused["ok"], true);
    assert_eq!(paused["item"]["status"], "paused");

    let resumed = client
        .call(
            "project.objectives.resume",
            json!({ "workspaceId": "ws-1", "objectiveId": obj.objective_id, "requestId": "req-resume-1" }),
        )
        .await["result"]
        .clone();
    assert_eq!(resumed["ok"], true);
    assert_eq!(resumed["item"]["status"], "active");

    let deleted = client
        .call(
            "project.objectives.delete",
            json!({ "workspaceId": "ws-1", "objectiveId": obj.objective_id, "requestId": "req-del-1" }),
        )
        .await["result"]
        .clone();
    assert_eq!(deleted["ok"], true);
    assert_eq!(deleted["item"]["status"], "abandoned");

    // --- 3. project.profile.* unknownOutcomePolicy ---
    let initial_pol = client
        .call(
            "project.profile.readUnknownOutcomePolicy",
            json!({ "workspaceId": "ws-1" }),
        )
        .await["result"]
        .clone();
    assert_eq!(initial_pol["ok"], true);
    assert_eq!(initial_pol["policy"]["tier"], "ask");

    let delegated_pol = client
        .call(
            "project.profile.setUnknownOutcomePolicy",
            json!({ "workspaceId": "ws-1", "tier": "bot_verified" }),
        )
        .await["result"]
        .clone();
    assert_eq!(delegated_pol["ok"], true);
    assert_eq!(delegated_pol["policy"]["tier"], "bot_verified");
    assert_eq!(delegated_pol["policy"]["revision"], 1);

    let missing_pol = client
        .call(
            "project.profile.readUnknownOutcomePolicy",
            json!({ "workspaceId": "missing" }),
        )
        .await["result"]
        .clone();
    assert_eq!(missing_pol["ok"], false);
    assert_eq!(missing_pol["code"], "workspace_not_found");

    let _ = client.call("core.shutdown", json!({})).await;
    drop(client);
    server_handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn project_bot_profile_access_read_approvals_history_and_search_roundtrip() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let ws_dir = temp.path().join("ws-repo");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws_dir).unwrap();
    let ws_path_str = ws_dir.to_string_lossy().to_string();

    let registry = ProjectRegistry::new(&home);
    let reg_entry = registry.register(&ws_path_str, Some("ws-bot")).unwrap();
    let ws_id = reg_entry.workspace_id.clone();

    let conv_store = ConversationStore::new(&home);
    let root_conv = conv_store
        .create_project_conversation(
            &NewProjectConversation {
                id: Some("conv-bot-root"),
                title: "Bot 助理",
                workspace_id: &ws_id,
                workspace_path: Some(&ws_path_str),
                role: "project_agent",
                parent_conversation_id: None,
                mode: "project_agent",
                created_at: "2026-11-20T00:00:00.000Z",
            },
            None,
            None,
        )
        .unwrap();
    let bot_conv_id = root_conv["id"].as_str().unwrap().to_owned();
    conv_store
        .append_classic_message(
            &bot_conv_id,
            &json!({
                "id": "bot-msg-1",
                "role": "assistant",
                "kind": "agent_reply",
                "content": "Auth login handler is ready in src/auth.ts",
                "createdAt": "2026-11-20T01:00:00.000Z",
            }),
        )
        .unwrap();

    // Child delegated work_session conversation & active plan to test access inheritance & task search.
    let child_conv = conv_store
        .create_project_conversation(
            &NewProjectConversation {
                id: Some("conv-child-session"),
                title: "Auth refactor task",
                workspace_id: &ws_id,
                workspace_path: Some(&ws_path_str),
                role: "work_session",
                parent_conversation_id: Some(&bot_conv_id),
                mode: "goal",
                created_at: "2026-11-20T01:05:00.000Z",
            },
            None,
            None,
        )
        .unwrap();
    let child_conv_id = child_conv["id"].as_str().unwrap().to_owned();

    // Ordinary workspace conversation (active) + ordinary unscoped conversation + archived ordinary conversation.
    let hist_active = conv_store
        .create_classic_conversation(&json!({
            "title": "Workspace classic session",
            "workspacePath": ws_path_str,
        }))
        .unwrap();
    let hist_active_id = hist_active["id"].as_str().unwrap().to_owned();
    let hist_unscoped = conv_store
        .create_classic_conversation(&json!({
            "title": "Global classic session",
        }))
        .unwrap();
    let hist_unscoped_id = hist_unscoped["id"].as_str().unwrap().to_owned();
    let hist_archived = conv_store
        .create_classic_conversation(&json!({
            "title": "Archived workspace session",
            "workspacePath": ws_path_str,
        }))
        .unwrap();
    let hist_archived_id = hist_archived["id"].as_str().unwrap().to_owned();

    let profiles = BotProfileStore::new(&home);
    profiles
        .create(&CreateBotProfile {
            workspace_id: &ws_id,
            display_name: "Initial Bot",
            managed: false,
            agent_conversation_id: &bot_conv_id,
            avatar_salt: "",
        })
        .unwrap();

    // Goal plans: one delegated session (excluded from classic goals, included in task search),
    // one active classic non-delegated goal with waiting_user task, one completed goal (excluded).
    let plans_dir = home.join("goal-plans");
    fs::create_dir_all(&plans_dir).unwrap();
    let delegated_plan = json!({
        "planId": "plan-del-1",
        "conversationId": child_conv_id,
        "title": "Refactor OAuth token refresh",
        "status": "executing",
        "updatedAt": "2026-11-20T01:10:00.000Z",
        "delegationOrigin": {
            "workspaceId": ws_id,
            "sessionId": "sess-del-1",
            "parentConversationId": bot_conv_id,
        }
    });
    let classic_goal = json!({
        "planId": "plan-classic-1",
        "conversationId": hist_active_id,
        "title": "Ship release checklist",
        "status": "executing",
        "workspacePath": ws_path_str,
        "updatedAt": "2026-11-20T01:12:00.000Z",
        "runner": { "status": "idle" },
        "tasks": [{ "id": "t1", "status": "waiting_user" }]
    });
    let completed_goal = json!({
        "planId": "plan-classic-done",
        "conversationId": hist_active_id,
        "title": "Completed classic goal",
        "status": "completed",
        "workspacePath": ws_path_str,
        "updatedAt": "2026-11-20T00:30:00.000Z"
    });
    fs::write(
        plans_dir.join("plan-del-1.json"),
        serde_json::to_string(&delegated_plan).unwrap(),
    )
    .unwrap();
    fs::write(
        plans_dir.join("plan-classic-1.json"),
        serde_json::to_string(&classic_goal).unwrap(),
    )
    .unwrap();
    fs::write(
        plans_dir.join("plan-classic-done.json"),
        serde_json::to_string(&completed_goal).unwrap(),
    )
    .unwrap();
    let index_jsonl = format!(
        "{}\n{}\n{}\n",
        serde_json::to_string(&delegated_plan).unwrap(),
        serde_json::to_string(&classic_goal).unwrap(),
        serde_json::to_string(&completed_goal).unwrap(),
    );
    fs::write(plans_dir.join("index.jsonl"), index_jsonl).unwrap();

    // Seed approvals across scoped & unscoped stores.
    let approvals = ApprovalStore::new(&home);
    approvals
        .open(
            &HostApproval {
                approval_id: "appr-ws-1",
                workspace_id: Some(&ws_id),
                conversation_id: &bot_conv_id,
                stream_id: "stream-1",
                plan_id: None,
                session_id: None,
                capability_id: "local.file.write",
                args_digest: &"a".repeat(64),
                policy_revision: "rev-1",
                created_at: "2026-11-20T01:15:00.000Z",
                deadline_at: None,
            },
            None,
        )
        .unwrap();
    approvals
        .open(
            &HostApproval {
                approval_id: "appr-unscoped-1",
                workspace_id: None,
                conversation_id: &hist_unscoped_id,
                stream_id: "stream-u1",
                plan_id: None,
                session_id: None,
                capability_id: "local.shell.exec",
                args_digest: &"b".repeat(64),
                policy_revision: "rev-0",
                created_at: "2026-11-20T01:16:00.000Z",
                deadline_at: None,
            },
            None,
        )
        .unwrap();

    // Seed an active memory & a forgotten memory for search.
    let mem_store = MemoryStore::new(&home);
    mem_store
        .write(&WriteMemoryRequest {
            scope: "project",
            workspace_id: Some(&ws_id),
            kind: "fact",
            text: "Use strict OAuth PKCE flow for sign-in",
            trust: "stated",
            source_refs: vec!["m-u-1".into()],
            pinned: false,
            anchor_message_id: Some("m-u-1"),
            expires_at: None,
            topic_key: None,
            topic_value: None,
            file_anchors: None,
        })
        .unwrap();
    let forgotten_mem = mem_store
        .write(&WriteMemoryRequest {
            scope: "project",
            workspace_id: Some(&ws_id),
            kind: "fact",
            text: "Forgotten OAuth secret token hint",
            trust: "stated",
            source_refs: vec!["m-u-2".into()],
            pinned: false,
            anchor_message_id: Some("m-u-2"),
            expires_at: None,
            topic_key: None,
            topic_value: None,
            file_anchors: None,
        })
        .unwrap();
    mem_store
        .forget_visible(&ws_id, &forgotten_mem.id, "outdated")
        .unwrap();

    // PNG avatar fixture file.
    let png_path = temp.path().join("custom-avatar.png");
    let png_bytes = vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 42, 43, 44];
    fs::write(&png_path, &png_bytes).unwrap();

    migrate_profile_history(&home);
    let (mut client, server_handle) = spawn_server(&home).await;

    // Archive hist-conv-archived so listHistory skips it.
    let archived_res = client
        .call(
            "classic.conversations.archive",
            json!({ "id": hist_archived_id }),
        )
        .await;
    assert!(archived_res["error"].is_null());

    // 1. project.profile.update + project.profile.readAvatar
    let bad_update = client
        .call(
            "project.profile.update",
            json!({ "workspaceId": ws_id, "autoHandoffOnPolicyAccept": "yes" }),
        )
        .await["result"]
        .clone();
    assert_eq!(bad_update["ok"], false);
    assert_eq!(bad_update["code"], "INVALID_HANDOFF_POLICY");

    let updated_prof = client
        .call(
            "project.profile.update",
            json!({
                "workspaceId": ws_id,
                "displayName": "Security Bot",
                "proactivity": "high",
                "avatarColor": "#61b68c",
                "autoHandoffOnPolicyAccept": true,
                "planApproval": "writes",
                "acceptancePolicy": "confirm",
                "modelPolicy": {
                    "overrides": {
                        "project_agent": { "mode": "tier", "tier": "strong", "reasoningEffort": "high" }
                    }
                }
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(updated_prof["ok"], true);
    assert_eq!(updated_prof["profile"]["displayName"], "Security Bot");
    assert_eq!(updated_prof["profile"]["proactivity"], "high");
    assert_eq!(updated_prof["profile"]["avatar"]["color"], "#61b68c");
    assert_eq!(updated_prof["profile"]["autoHandoffOnPolicyAccept"], true);
    assert_eq!(updated_prof["profile"]["planApproval"], "writes");
    assert_eq!(updated_prof["profile"]["acceptancePolicy"], "confirm");

    // Factory effort ids are stored as declared. Unsafe effort strings stay rejected.
    let default_effort_ok = client
        .call(
            "project.profile.update",
            json!({
                "workspaceId": ws_id,
                "modelPolicy": {
                    "overrides": {
                        "project_agent": {
                            "mode": "fixed",
                            "modelProviderId": "google-ai-gemini",
                            "reasoningEffort": "default"
                        }
                    }
                }
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(default_effort_ok["ok"], true);
    assert_eq!(
        default_effort_ok["profile"]["modelPolicy"]["overrides"]["project_agent"]["reasoningEffort"],
        "default"
    );

    let bad_effort = client
        .call(
            "project.profile.update",
            json!({
                "workspaceId": ws_id,
                "modelPolicy": {
                    "overrides": {
                        "project_agent": {
                            "mode": "fixed",
                            "modelProviderId": "google-ai-gemini",
                            "reasoningEffort": "bad effort"
                        }
                    }
                }
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(bad_effort["ok"], false);
    assert_eq!(bad_effort["code"], "INVALID_REASONING_EFFORT");

    let factory_effort = client
        .call(
            "project.profile.update",
            json!({
                "workspaceId": ws_id,
                "modelPolicy": {
                    "overrides": {
                        "project_agent": {
                            "mode": "fixed",
                            "modelProviderId": "google-ai-gemini",
                            "reasoningEffort": "ultra"
                        }
                    }
                }
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(factory_effort["ok"], true);
    assert_eq!(
        factory_effort["profile"]["modelPolicy"]["overrides"]["project_agent"]["reasoningEffort"],
        "ultra"
    );

    // Modular cat avatar parts update, partial merge preservation, and validation
    let bad_parts = client
        .call(
            "project.profile.update",
            json!({
                "workspaceId": ws_id,
                "avatarParts": { "head": "top_hat" },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(bad_parts["ok"], false);
    assert_eq!(bad_parts["code"], "INVALID_AVATAR_PARTS");

    let custom_parts = client
        .call(
            "project.profile.update",
            json!({
                "workspaceId": ws_id,
                "avatarParts": {
                    "shape": "diamond",
                    "color": "#55bac7",
                    "head": "glasses",
                    "neck": "bowtie",
                    "backdrop": false,
                },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(custom_parts["ok"], true);
    assert_eq!(custom_parts["profile"]["avatar"]["shape"], "diamond");
    assert_eq!(custom_parts["profile"]["avatar"]["color"], "#55bac7");
    assert_eq!(custom_parts["profile"]["avatar"]["head"], "glasses");
    assert_eq!(custom_parts["profile"]["avatar"]["neck"], "bowtie");
    assert_eq!(custom_parts["profile"]["avatar"]["backdrop"], false);

    let recolored_parts = client
        .call(
            "project.profile.update",
            json!({
                "workspaceId": ws_id,
                "avatarParts": { "color": "#f36d63" },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(recolored_parts["ok"], true);
    assert_eq!(recolored_parts["profile"]["avatar"]["shape"], "diamond");
    assert_eq!(recolored_parts["profile"]["avatar"]["color"], "#f36d63");
    assert_eq!(recolored_parts["profile"]["avatar"]["head"], "glasses");
    assert_eq!(recolored_parts["profile"]["avatar"]["neck"], "bowtie");
    assert_eq!(recolored_parts["profile"]["avatar"]["backdrop"], false);

    let shuffled = client
        .call(
            "project.profile.update",
            json!({ "workspaceId": ws_id, "avatarParts": {
                "shape": "pill", "head": "beret", "neck": "scarf",
            }}),
        )
        .await["result"]
        .clone();
    assert_eq!(shuffled["profile"]["avatar"]["shape"], "pill");
    assert_eq!(shuffled["profile"]["avatar"]["color"], "#f36d63");
    assert_eq!(shuffled["profile"]["avatar"]["head"], "beret");
    assert_eq!(shuffled["profile"]["avatar"]["neck"], "scarf");

    let cleared = client
        .call(
            "project.profile.update",
            json!({ "workspaceId": ws_id, "avatarParts": { "head": "none", "neck": "none" } }),
        )
        .await["result"]
        .clone();
    let cleared_avatar = &cleared["profile"]["avatar"];
    assert_eq!(cleared["ok"], true);
    assert_eq!(cleared_avatar["head"], "none");
    assert_eq!(cleared_avatar["neck"], "none");
    assert_eq!(cleared_avatar["shape"], "pill");
    assert_eq!(cleared_avatar["color"], "#f36d63");
    assert_eq!(cleared_avatar["backdrop"], false);
    for patch in [
        json!({ "neck": "chain" }),
        json!({ "neck": "" }),
        json!({ "neck": null }),
        json!({ "neck": false }),
        json!({ "accessory": "cape" }),
    ] {
        let invalid = client
            .call(
                "project.profile.update",
                json!({ "workspaceId": ws_id, "avatarParts": patch }),
            )
            .await["result"]
            .clone();
        assert_eq!(invalid["code"], "INVALID_AVATAR_PARTS");
    }
    let disk: Value = serde_json::from_slice(
        &std::fs::read(home.join("projects").join(&ws_id).join("profile.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(&disk["avatar"], cleared_avatar);

    // Installing raster avatar + reading dataUrl + clearing modelPolicy to null
    let with_img = client
        .call(
            "project.profile.update",
            json!({
                "workspaceId": ws_id,
                "avatarSourcePath": png_path.to_string_lossy(),
                "modelPolicy": null,
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(with_img["ok"], true, "{with_img}");
    assert_eq!(with_img["profile"]["avatar"]["kind"], "image", "{with_img}");
    assert_eq!(
        with_img["profile"]["modelPolicy"],
        Value::Null,
        "{with_img}"
    );

    let bad_cap = client
        .call(
            "project.profile.update",
            json!({
                "workspaceId": ws_id,
                "capabilityPolicy": { "unknownKey": ["x"] },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(bad_cap["ok"], false);
    assert_eq!(bad_cap["code"], "INVALID_CAPABILITY_POLICY");

    let with_cap = client
        .call(
            "project.profile.update",
            json!({
                "workspaceId": ws_id,
                "capabilityPolicy": {
                    "enabledSkillIds": ["beta-skill", "conflict-skill"],
                    "disabledSkillIds": ["alpha-skill", "conflict-skill"],
                    "disabledMcpIds": ["docs-mcp"],
                },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(with_cap["ok"], true);
    assert_eq!(
        with_cap["profile"]["capabilityPolicy"],
        json!({
            "enabledSkillIds": ["beta-skill"],
            "disabledSkillIds": ["alpha-skill", "conflict-skill"],
            "disabledMcpIds": ["docs-mcp"],
        })
    );

    let cleared_cap = client
        .call(
            "project.profile.update",
            json!({
                "workspaceId": ws_id,
                "capabilityPolicy": null,
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(cleared_cap["ok"], true);
    assert!(cleared_cap["profile"].get("capabilityPolicy").is_none());

    let avatar_res = client
        .call(
            "project.profile.readAvatar",
            json!({ "workspaceId": ws_id }),
        )
        .await["result"]
        .clone();
    assert_eq!(avatar_res["ok"], true, "{avatar_res}");
    assert!(
        avatar_res["dataUrl"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,iVBORw0KGgo")
    );
    assert_eq!(
        client
            .call(
                "project.profile.readAvatar",
                json!({ "workspaceId": "missing" })
            )
            .await["result"]["code"],
        "NOT_FOUND"
    );

    // 2. project.access.read & project.access.update
    assert_eq!(
        client
            .call(
                "project.access.read",
                json!({ "workspaceId": ws_id, "conversationId": bot_conv_id })
            )
            .await["result"]["code"],
        "INVALID_INPUT"
    );
    let access_ord = client
        .call(
            "project.access.read",
            json!({ "conversationId": hist_active_id }),
        )
        .await["result"]
        .clone();
    assert_eq!(access_ord["ok"], true);
    assert_eq!(access_ord["policy"], Value::Null);
    assert_eq!(access_ord["inherited"], false);

    let access_ws = client
        .call("project.access.read", json!({ "workspaceId": ws_id }))
        .await["result"]
        .clone();
    assert_eq!(access_ws["ok"], true);
    assert_eq!(access_ws["policy"]["revision"], 1);
    assert_eq!(access_ws["policy"]["accessLevel"], "ask_before_local");
    assert_eq!(access_ws["inherited"], false);
    assert_eq!(access_ws["botName"], "Security Bot");

    let access_child = client
        .call(
            "project.access.read",
            json!({ "conversationId": child_conv_id }),
        )
        .await["result"]
        .clone();
    assert_eq!(access_child["ok"], true);
    assert_eq!(access_child["inherited"], true);
    assert_eq!(access_child["policy"]["workspaceId"], ws_id);

    let access_upd = client
        .call(
            "project.access.update",
            json!({
                "workspaceId": ws_id,
                "expectedRevision": 1,
                "accessLevel": "session_local",
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(access_upd["ok"], true);
    assert_eq!(access_upd["policy"]["revision"], 2);
    assert_eq!(access_upd["policy"]["accessLevel"], "session_local");

    let access_conflict = client
        .call(
            "project.access.update",
            json!({
                "workspaceId": ws_id,
                "expectedRevision": 1,
                "accessLevel": "full_local",
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(access_conflict["ok"], false);
    assert_eq!(access_conflict["code"], "POLICY_CONFLICT");
    assert_eq!(access_conflict["policy"]["revision"], 2);

    // 3. project.bot.markRead (idempotent & advances on new message)
    let mark1 = client
        .call("project.bot.markRead", json!({ "workspaceId": ws_id }))
        .await["result"]
        .clone();
    assert_eq!(mark1["ok"], true);
    assert_eq!(mark1["changed"], true);
    assert_eq!(
        mark1["messageId"],
        historical_anchor(&home, &ws_id, &bot_conv_id, "bot-msg-1")
    );
    assert_eq!(mark1["at"], "2026-11-20T01:00:00.000Z");

    let mark2 = client
        .call("project.bot.markRead", json!({ "workspaceId": ws_id }))
        .await["result"]
        .clone();
    assert_eq!(mark2["ok"], true);
    assert_eq!(mark2["changed"], false);

    let host = peer_project_agent::NativeProjectHost::new(&home, "append", Some(1)).unwrap();
    host.ensure_lease(&ws_id).unwrap();
    let profile = host.profiles().read(&ws_id).unwrap();
    let mut k = peer_store::matter::v10::MatterKernelV10::open_live(&home).unwrap();
    let logical = host.logical_main(&profile).unwrap();
    let writer = k.workspace_writer_state(&ws_id).unwrap().unwrap();
    let fence = peer_store::matter::v10::Fence {
        workspace: &ws_id,
        owner: &writer.owner,
        generation: writer.generation,
        now: chrono::Utc::now().timestamp_millis(),
    };
    let next = k
        .lifecycle_anchor(
            fence,
            profile.registration_id.as_deref().unwrap(),
            &logical,
            peer_store::matter::v10::LifecycleAnchor::Welcome,
            "Follow-up summary",
        )
        .unwrap();
    while k
        .commit_next_timeline_item(fence, &logical)
        .unwrap()
        .is_some()
    {}
    let mark3 = client
        .call("project.bot.markRead", json!({ "workspaceId": ws_id }))
        .await["result"]
        .clone();
    assert_eq!(mark3["ok"], true);
    assert_eq!(mark3["changed"], true);
    assert_eq!(mark3["messageId"], next);

    // 4. project.bot.listApprovals
    let all_approvals = client.call("project.bot.listApprovals", json!({})).await["result"].clone();
    assert_eq!(all_approvals["ok"], true);
    assert_eq!(all_approvals["approvals"].as_array().unwrap().len(), 2);

    let ws_approvals = client
        .call("project.bot.listApprovals", json!({ "workspaceId": ws_id }))
        .await["result"]
        .clone();
    assert_eq!(ws_approvals["approvals"].as_array().unwrap().len(), 1);
    assert_eq!(ws_approvals["approvals"][0]["approvalId"], "appr-ws-1");

    let unscoped_approvals = client
        .call("project.bot.listApprovals", json!({ "workspaceId": null }))
        .await["result"]
        .clone();
    assert_eq!(unscoped_approvals["approvals"].as_array().unwrap().len(), 1);
    assert_eq!(
        unscoped_approvals["approvals"][0]["approvalId"],
        "appr-unscoped-1"
    );

    // 5. project.bot.listHistory
    let scoped_hist = client
        .call("project.bot.listHistory", json!({ "workspaceId": ws_id }))
        .await["result"]
        .clone();
    assert_eq!(scoped_hist["ok"], true);
    let hist_items = scoped_hist["history"].as_array().unwrap();
    assert_eq!(hist_items.len(), 1);
    assert_eq!(hist_items[0]["id"], hist_active_id);
    let goal_items = scoped_hist["goals"].as_array().unwrap();
    assert_eq!(goal_items.len(), 1);
    assert_eq!(goal_items[0]["planId"], "plan-classic-1");
    assert_eq!(goal_items[0]["waitingUser"], true);

    let unscoped_hist = client
        .call("project.bot.listHistory", json!({ "unscoped": true }))
        .await["result"]
        .clone();
    assert_eq!(unscoped_hist["ok"], true);
    assert_eq!(unscoped_hist["history"].as_array().unwrap().len(), 1);
    assert_eq!(unscoped_hist["history"][0]["id"], hist_unscoped_id);
    assert_eq!(unscoped_hist["goals"].as_array().unwrap().len(), 0);

    // 6. project.bot.search (message + delegated task + effective memory; excludes forgotten memory)
    let search_oauth = client
        .call("project.bot.search", json!({ "query": "OAuth" }))
        .await["result"]
        .clone();
    assert_eq!(search_oauth["ok"], true);
    let hits = search_oauth["hits"].as_array().unwrap();
    assert!(
        hits.iter()
            .any(|h| h["kind"] == "task" && h["sessionId"] == "sess-del-1")
    );
    assert!(
        hits.iter()
            .any(|h| h["kind"] == "memory" && h["text"].as_str().unwrap().contains("PKCE"))
    );
    assert!(
        !hits
            .iter()
            .any(|h| h["text"].as_str().unwrap().contains("Forgotten OAuth"))
    );

    let search_bot = client
        .call("project.bot.search", json!({ "query": "Security Bot" }))
        .await["result"]
        .clone();
    assert_eq!(search_bot["ok"], true);
    assert!(
        search_bot["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["kind"] == "bot" && h["workspaceId"] == ws_id)
    );

    let _ = client.call("core.shutdown", json!({})).await;
    drop(client);
    server_handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn project_bot_unscoped_history_excludes_owned_threads() {
    let temp = TempDir::new().unwrap();
    let home = temp.path();
    let conversations = home.join("conversations");
    fs::create_dir_all(&conversations).unwrap();
    // Exercise historical index rows, including ones that retain only one ownership marker.
    let rows = [
        json!({"id": "classic", "title": "Unscoped chat", "updatedAt": "2026-12-06T01:00:00Z"}),
        json!({"id": "parent-only", "parentConversationId": "bot-root"}),
        json!({"id": "role-only", "role": "matter_thread"}),
        json!({"id": "attribution-only", "runtimeExecution": {"attribution": {"role": "matter_thread"}}}),
        json!({"id": "matter", "parentConversationId": "bot-root", "runtimeExecution": {"attribution": {"role": "matter_thread"}}}),
    ];
    let index = rows
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    fs::write(conversations.join("index.jsonl"), index).unwrap();

    let (mut client, server_handle) = spawn_server(home).await;
    let response = client
        .call("project.bot.listHistory", json!({ "unscoped": true }))
        .await;
    assert_eq!(
        response["result"],
        json!({
            "ok": true,
            "history": [{
                "id": "classic",
                "title": "Unscoped chat",
                "workspacePath": null,
                "updatedAt": "2026-12-06T01:00:00Z",
                "status": "active",
            }],
            "goals": [],
        })
    );
    let _ = client.call("core.shutdown", json!({})).await;
    drop(client);
    server_handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn project_bot_diagnostics_history_drafts_and_evidence_roundtrip() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let repo_dir = temp.path().join("repo-ops");
    fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("llm-providers.json"),r#"{"version":2,"channels":[{"id":"openai","provider":"openai","channelId":"openai-compatible","authMethod":"api_key","apiKeyConfigured":true,"baseUrl":"http://127.0.0.1:1/v1"}],"models":[{"id":"mock-entry","model":"mock-e2e-model","groupId":"openai","enabled":true,"apiKeyConfigured":true}]}"#).unwrap();
    fs::create_dir_all(&repo_dir).unwrap();

    let registry = ProjectRegistry::new(&home);
    let reg = registry
        .register(&repo_dir.to_string_lossy(), None)
        .unwrap();
    let ws_id = reg.workspace_id;

    let conv_store = ConversationStore::new(&home);
    let created_at = "2026-11-21T03:00:00.000Z";
    let bot_conv = conv_store
        .create_project_conversation(
            &NewProjectConversation {
                id: None,
                title: "Ops Bot",
                workspace_id: &ws_id,
                workspace_path: Some(&reg.path),
                role: "project_agent",
                parent_conversation_id: None,
                mode: "project_agent",
                created_at,
            },
            None,
            None,
        )
        .unwrap();
    let bot_conv_id = bot_conv["id"].as_str().unwrap().to_owned();

    conv_store
        .append_classic_message(
            &bot_conv_id,
            &json!({
                "id": "turn-ops-1",
                "role": "assistant",
                "kind": "agent_turn",
                "streamId": "turn-ops-1",
                "content": "checked",
                "createdAt": created_at,
                "permissionGrants": [{"grantId":"grant-query-ops","toolCallId":"query-ops",
                    "capabilityId":"local.delegation.get_session","granted":true,"duration":"once","decidedAt":created_at}],
                "segments": [{"type":"tool-call","tool":"get_session","toolCallId":"query-ops",
                    "result":{"toolCallId":"query-ops","capabilityId":"local.delegation.get_session","status":"success",
                        "completedAt":created_at,"outputPreview":{},"evidence":{"evidenceId":"query-evidence",
                            "toolCallId":"query-ops","permissionGrantId":"grant-query-ops","summary":"Completed","artifactRefs":[]}}}],
                "meta": {
                    "diagnosticTiming": {
                        "startedAt": "2026-11-21T03:00:00.000Z",
                        "finishedAt": "2026-11-21T03:00:01.250Z",
                        "durationMs": 1250,
                        "outcome": "done"
                    }
                },
                "rounds": [{
                    "toolCalls": [{
                        "name": "get_session",
                        "result": {
                            "ok": true,
                            "title": "Audit Bearer secret-token-999",
                            "statusLabel": "Completed",
                            "evidenceRefs": ["tool-result://query-ops"]
                        }
                    }]
                }]
            }),
        )
        .unwrap();

    let child_conv = conv_store
        .create_project_conversation(
            &NewProjectConversation {
                id: None,
                title: "Worker Task",
                workspace_id: &ws_id,
                workspace_path: Some(&reg.path),
                role: "work_session",
                parent_conversation_id: Some(&bot_conv_id),
                mode: "goal",
                created_at,
            },
            None,
            None,
        )
        .unwrap();
    let child_conv_id = child_conv["id"].as_str().unwrap().to_owned();

    let hist_conv = conv_store
        .create_classic_conversation(&json!({
            "title": "Legacy Auth Migration",
            "workspacePath": &reg.path,
            "mode": "chat",
        }))
        .unwrap();
    let hist_conv_id = hist_conv["id"].as_str().unwrap().to_owned();
    conv_store
        .append_classic_message(
            &hist_conv_id,
            &json!({ "id": "hm-1", "role": "user", "content": "Review OAuth" }),
        )
        .unwrap();
    conv_store
        .append_classic_message(
            &hist_conv_id,
            &json!({ "id": "hm-2", "role": "assistant", "content": "Checked endpoints" }),
        )
        .unwrap();

    let partial_hist = conv_store
        .create_classic_conversation(&json!({
            "title": "Partial Tool Chat",
            "workspacePath": &reg.path,
            "mode": "chat",
        }))
        .unwrap();
    let partial_hist_id = partial_hist["id"].as_str().unwrap().to_owned();
    conv_store
        .append_classic_message(
            &partial_hist_id,
            &json!({
                "id": "ph-1",
                "role": "assistant",
                "content": "Ran tool",
                "tool_calls": [{ "id": "tc-1" }]
            }),
        )
        .unwrap();

    let archived_hist = conv_store
        .create_classic_conversation(&json!({
            "title": "Archived Thread",
            "workspacePath": &reg.path,
            "mode": "chat",
        }))
        .unwrap();
    let archived_hist_id = archived_hist["id"].as_str().unwrap().to_owned();
    conv_store
        .set_archive_status(&archived_hist_id, true)
        .unwrap();

    BotProfileStore::new(&home)
        .create(&CreateBotProfile {
            workspace_id: &ws_id,
            display_name: "Ops Bot",
            managed: false,
            agent_conversation_id: &bot_conv_id,
            avatar_salt: "",
        })
        .unwrap();

    migrate_profile_history(&home);
    // Seed Lease, InputQueue, Inbox, Approval, Objective + WatchState
    let lease_store = HostLeaseStore::new(&home);
    let host_ident = HostIdentity::new("host-ops-1", HostSurface::Desktop, 4242, "0.1.0").unwrap();
    let _lease = lease_store
        .acquire(&ws_id, &host_ident, 1_700_000_000_000)
        .unwrap();

    let input_host = peer_project_agent::NativeProjectHost::new(&home, "test", Some(1)).unwrap();
    input_host
        .submit_user_input_full(&SubmitInputRequest {
            workspace_id: &ws_id,
            input_id: "in-diag-1",
            surface: "desktop",
            text: "hello",
            anchor_refs: vec![],
            quote_refs: vec![],
            task_refs: vec![],
            attachment_refs: vec![],
            attachments: vec![],
            answer_to: None,
            history_ref: None,
            history_snapshot_id: None,
            history_confirmed: None,
        })
        .unwrap();

    drop(input_host);

    ProjectInbox::new(&home)
        .append(
            &ws_id,
            &[json!({
                "eventId": "ev-diag-1",
                "kind": "needs_user",
                "at": "2026-11-21T03:01:00.000Z"
            })],
        )
        .unwrap();

    ApprovalStore::new(&home)
        .open(
            &HostApproval {
                approval_id: "appr-open-diag",
                workspace_id: Some(&ws_id),
                conversation_id: &child_conv_id,
                stream_id: "s-1",
                plan_id: Some("plan-ops-1"),
                session_id: Some("sess-ops-1"),
                capability_id: "local.file.write",
                args_digest: &"a".repeat(64),
                policy_revision: "rev-1",
                created_at: "2026-11-21T03:00:00.000Z",
                deadline_at: None,
            },
            None,
        )
        .unwrap();

    let obj_store = ObjectiveStore::new(&home);
    let (obj, _) = obj_store
        .create(&CreateObjectiveRequest {
            workspace_id: &ws_id,
            project_agent_conversation_id: &bot_conv_id,
            origin_message_id: "m-obj",
            title: "Watch API",
            outcome: "Healthy",
            autonomy: "propose",
            created_by: "user_request",
            watches: vec![json!({
                "watchId": "w-1",
                "kind": "event",
                "source": {
                    "type": "files",
                    "paths": ["src/main.rs", "token=abcd", "sk-secretkeyvalue123"]
                }
            })],
            milestones: vec![ObjectiveMilestone {
                id: "ms-1".into(),
                title: "Check".into(),
                status: "pending".into(),
                session_ids: vec![],
            }],
            success_signals: vec![],
            budget: Some(ObjectiveBudget::default()),
            deadline: None,
            request_id: None,
        })
        .unwrap();

    let watch_key = sha256_hex(format!("{}:w-1", obj.objective_id).as_bytes());
    let obj_rt_dir = home.join("project-runtime").join(&ws_id).join("objectives");
    fs::create_dir_all(obj_rt_dir.join("probe-evidence")).unwrap();
    fs::write(
        obj_rt_dir.join("watch-state.json"),
        serde_json::to_string(&json!({
            "schemaVersion": 1,
            "watches": {
                watch_key: {
                    "lastObservationAt": "2026-11-21T03:02:00.000Z",
                    "nextRunAt": "2026-11-21T04:02:00.000Z",
                    "pendingExecutionKey": "exec-1"
                }
            },
            "reservations": {}
        }))
        .unwrap(),
    )
    .unwrap();

    let exec_key = "probe-exec-ops-1";
    let exec_hash = sha256_hex(exec_key.as_bytes());
    let watch_ev_ref = format!("objective-probe:{ws_id}:{exec_hash}");
    fs::write(
        obj_rt_dir
            .join("probe-evidence")
            .join(format!("{exec_hash}.json")),
        serde_json::to_string(&json!({
            "workspaceId": ws_id,
            "executionKey": exec_key,
            "evidenceRef": watch_ev_ref,
            "observation": { "summary": "drift detected", "severity": "info", "observedAt": "2026-11-21T03:02:00.000Z" },
            "execution": { "call": { "toolName": "git_status" }, "grant": { "granted": true }, "result": { "status": "success" } }
        }))
        .unwrap(),
    )
    .unwrap();

    // Seed the delegated Plan, its committed tool receipt and local shell artifact.
    let gp_dir = home.join("goal-plans");
    fs::create_dir_all(&gp_dir).unwrap();
    let plan_obj = json!({
        "planId": "plan-ops-1",
        "conversationId": child_conv_id,
        "title": "Audit task",
        "status": "executing",
        "delegationOrigin": {
            "workspaceId": ws_id,
            "sessionId": "sess-ops-1",
            "parentConversationId": bot_conv_id
        }
    });
    fs::write(
        gp_dir.join("plan-ops-1.json"),
        serde_json::to_string(&plan_obj).unwrap(),
    )
    .unwrap();
    fs::write(
        gp_dir.join("index.jsonl"),
        format!("{}\n", serde_json::to_string(&plan_obj).unwrap()),
    )
    .unwrap();

    let shell_art_dir = home.join("shell-artifacts/2026-11-21/art-1");
    fs::create_dir_all(&shell_art_dir).unwrap();
    fs::write(shell_art_dir.join("stdout.txt"), "all checks green\n").unwrap();

    let changed_target = repo_dir.join("src/auth.rs");
    conv_store.append_classic_message(&child_conv_id, &json!({
        "id":"shell-ops-message", "role":"assistant", "content":"", "createdAt":created_at,
        "permissionGrants":[{"grantId":"grant-shell-ops","toolCallId":"shell-ops","capabilityId":"local.shell.exec",
            "granted":true,"duration":"once","decidedAt":created_at}],
        "segments":[{"type":"tool-call","tool":"shell_exec","toolCallId":"shell-ops",
            "result":{"toolCallId":"shell-ops","capabilityId":"local.shell.exec","status":"success",
                "completedAt":created_at,"outputPreview":{},"evidence":{"evidenceId":"shell-ops-evidence",
                    "toolCallId":"shell-ops","permissionGrantId":"grant-shell-ops","hostPlanId":"plan-ops-1",
                    "summary":"Shell output","artifactRefs":["local-shell-artifact://art-1/stdout"],"userArtifacts":[{
                "kind": "code-change",
                "ref": format!("file://{}", changed_target.to_string_lossy()),
                "label": "auth.rs",
                "preview": { "kind": "code", "diffLines": ["-old", "+new"] }
        }]}}}]
    })).unwrap();

    let (mut client, server_handle) = spawn_server(&home).await;

    // 1. project.bot.diagnostics
    let diag_res = client
        .call(
            "project.bot.diagnostics",
            json!({
                "scheduler": {
                    "stats": { "active": 1, "waiting": 0, "limit": 4 },
                    "queue": [],
                    "projects": [{
                        "workspaceId": ws_id,
                        "slots": { "read": 1, "write": 0, "isolated": 0 },
                        "queue": [{ "sessionId": "sess-ops-1", "priority": "high", "enqueuedAt": "2026-11-21T03:00:00.000Z", "reason": null }]
                    }]
                }
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(diag_res["ok"], true);
    let report = &diag_res["report"];
    assert_eq!(report["schemaVersion"], 1);
    assert_eq!(report["errors"], json!([]));
    assert_eq!(report["scheduler"]["stats"]["limit"], 4);
    assert_eq!(report["bots"].as_array().unwrap().len(), 1);
    let bot_diag = &report["bots"][0];
    assert_eq!(bot_diag["lease"]["surface"], "desktop");
    assert_eq!(bot_diag["lease"]["pid"], 4242);
    assert_eq!(bot_diag["input"]["depth"], 1);
    assert_eq!(bot_diag["inbox"]["events"].as_array().unwrap().len(), 1);
    assert_eq!(bot_diag["approvals"].as_array().unwrap().len(), 1);
    assert_eq!(
        bot_diag["objectives"][0]["watches"][0]["paths"],
        json!(["src/main.rs"])
    );
    assert_eq!(bot_diag["objectives"][0]["watches"][0]["pending"], true);
    assert_eq!(bot_diag["turns"].as_array().unwrap().len(), 1);
    assert_eq!(bot_diag["turns"][0]["outcome"], "done");
    assert_eq!(bot_diag["errors"], json!([]));

    // 2. project.bot.continueHistory
    assert_eq!(
        client
            .call(
                "project.bot.continueHistory",
                json!({ "conversationId": bot_conv_id, "workspaceId": ws_id })
            )
            .await["result"]["code"],
        "NOT_HISTORY"
    );
    assert_eq!(
        client
            .call(
                "project.bot.continueHistory",
                json!({ "conversationId": archived_hist_id, "workspaceId": ws_id })
            )
            .await["result"]["code"],
        "ARCHIVED"
    );
    let cont_full = client
        .call(
            "project.bot.continueHistory",
            json!({ "conversationId": hist_conv_id, "workspaceId": ws_id }),
        )
        .await["result"]
        .clone();
    assert_eq!(cont_full["ok"], true);
    assert_eq!(cont_full["input"]["historyRef"], hist_conv_id);
    assert_eq!(
        cont_full["input"]["historySnapshotId"],
        cont_full["snapshot"]["snapshotId"]
    );
    assert_eq!(cont_full["input"]["text"], "继续：Legacy Auth Migration");

    let cont_need_confirm = client
        .call(
            "project.bot.continueHistory",
            json!({ "conversationId": partial_hist_id, "workspaceId": ws_id }),
        )
        .await["result"]
        .clone();
    assert_eq!(cont_need_confirm["ok"], false);
    assert_eq!(
        cont_need_confirm["code"],
        "BACKGROUND_CONFIRMATION_REQUIRED"
    );

    let cont_confirmed = client
        .call(
            "project.bot.continueHistory",
            json!({
                "conversationId": partial_hist_id,
                "workspaceId": ws_id,
                "confirmMissing": true,
                "text": "Continue from tool run",
                "inputId": "hist-in-confirmed"
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(cont_confirmed["ok"], true);
    assert_eq!(cont_confirmed["input"]["historyConfirmed"], true);
    assert_eq!(cont_confirmed["input"]["inputId"], "hist-in-confirmed");

    // 3. project.bot.readInputDraft / writeInputDraft
    assert_eq!(
        client
            .call(
                "project.bot.readInputDraft",
                json!({ "workspaceId": ws_id, "surface": "remote" })
            )
            .await["result"]["code"],
        "NOT_FOUND"
    );
    let draft0 = client
        .call(
            "project.bot.readInputDraft",
            json!({ "workspaceId": ws_id, "surface": "desktop" }),
        )
        .await["result"]
        .clone();
    assert_eq!(draft0["ok"], true);
    assert_eq!(draft0["snapshot"]["revision"], 0);

    let write_ok = client
        .call(
            "project.bot.writeInputDraft",
            json!({
                "workspaceId": ws_id,
                "surface": "desktop",
                "revision": 0,
                "uploads": [{
                    "id": "up-1",
                    "name": "diff.txt",
                    "mimeType": "text/plain",
                    "size": 4,
                    "kind": "text",
                    "text": "diff"
                }],
                "draft": {
                    "text": "Draft follow-up",
                    "quote": null,
                    "attachmentIds": ["up-1"]
                },
                "pending": []
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(write_ok, json!({ "ok": true, "revision": 1 }));

    let draft1 = client
        .call(
            "project.bot.readInputDraft",
            json!({ "workspaceId": ws_id, "surface": "desktop" }),
        )
        .await["result"]
        .clone();
    assert_eq!(draft1["ok"], true);
    assert_eq!(draft1["snapshot"]["revision"], 1);
    assert_eq!(
        draft1["snapshot"]["draft"]["attachments"][0]["text"],
        "diff"
    );

    let conflict = client
        .call(
            "project.bot.writeInputDraft",
            json!({
                "workspaceId": ws_id,
                "surface": "desktop",
                "revision": 0,
                "uploads": [],
                "draft": { "text": "stale", "quote": null, "attachmentIds": [] },
                "pending": []
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(conflict, json!({ "ok": false, "code": "DRAFT_CONFLICT" }));

    // 4. project.bot.readEvidence
    assert_eq!(
        client
            .call(
                "project.bot.readEvidence",
                json!({ "evidenceRef": "../secret" })
            )
            .await["result"]["code"],
        "INVALID_REF"
    );
    assert_eq!(
        client
            .call(
                "project.bot.readEvidence",
                json!({ "evidenceRef": "tool-result://missing" })
            )
            .await["result"]["code"],
        "NOT_FOUND"
    );

    let batch_ev = client
        .call(
            "project.bot.readEvidence",
            json!({
                "context": {"workspaceId": ws_id},
                "evidenceRefs": [
                    "tool-result://query-ops",
                    "tool-result://query-ops",
                    "tool-result://missing"
                ]
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(batch_ev["ok"], true);
    assert_eq!(batch_ev["items"].as_array().unwrap().len(), 2);
    assert_eq!(batch_ev["items"][0]["toolName"], "get_session");

    let query_ev = client
        .call(
            "project.bot.readEvidence",
            json!({ "evidenceRef": "tool-result://query-ops", "context": {"workspaceId": ws_id} }),
        )
        .await["result"]
        .clone();
    assert_eq!(query_ev["ok"], true);
    assert_eq!(query_ev["kind"], "observation");
    assert_eq!(
        query_ev["summary"],
        "Audit Bearer [REDACTED_TOKEN]\nCompleted"
    );

    let shell_scoped = client
        .call(
            "project.bot.readEvidence",
            json!({
                "evidenceRef": "local-shell-artifact://art-1/stdout",
                "context": {
                    "workspaceId": ws_id,
                    "task": { "sessionId": "sess-ops-1", "planId": "plan-ops-1" }
                }
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(shell_scoped["ok"], true);
    assert_eq!(shell_scoped["kind"], "diff");
    assert_eq!(shell_scoped["deliveryStatus"], "available");
    assert_eq!(
        shell_scoped["deliveries"][0]["reference"]["task"]["sessionId"],
        "sess-ops-1"
    );
    assert!(
        shell_scoped["summary"]
            .as_str()
            .unwrap()
            .contains("all checks green")
    );

    let shell_denied = client
        .call(
            "project.bot.readEvidence",
            json!({
                "evidenceRef": "local-shell-artifact://art-1/stdout",
                "context": { "workspaceId": "other-ws" }
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(shell_denied["ok"], false);
    assert_eq!(shell_denied["deliveryStatus"], "scope_denied");
    assert_eq!(shell_denied["code"], "SCOPE_DENIED");

    let watch_ok = client
        .call(
            "project.bot.readEvidence",
            json!({
                "evidenceRef": watch_ev_ref,
                "context": { "workspaceId": ws_id }
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(watch_ok["ok"], true);
    assert_eq!(watch_ok["deliveryStatus"], "available");
    assert!(
        watch_ok["summary"]
            .as_str()
            .unwrap()
            .contains("drift detected")
    );

    let watch_denied = client
        .call(
            "project.bot.readEvidence",
            json!({
                "evidenceRef": watch_ev_ref,
                "context": {
                    "workspaceId": ws_id,
                    "task": { "sessionId": "sess-ops-1", "planId": "plan-ops-1" }
                }
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(watch_denied["code"], "SCOPE_DENIED");

    let _ = client.call("core.shutdown", json!({})).await;
    drop(client);
    server_handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn project_bot_list_attention_get_search_items_and_obligation_grants_roundtrip() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let repo_alpha = temp.path().join("repo-alpha");
    let repo_beta = temp.path().join("repo-beta");
    let repo_arch = temp.path().join("repo-arch");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&repo_alpha).unwrap();
    fs::create_dir_all(&repo_beta).unwrap();
    fs::create_dir_all(&repo_arch).unwrap();

    let registry = ProjectRegistry::new(&home);
    let ws_alpha = registry
        .register(&repo_alpha.to_string_lossy(), None)
        .unwrap()
        .workspace_id;
    let ws_beta = registry
        .register(&repo_beta.to_string_lossy(), None)
        .unwrap()
        .workspace_id;
    let ws_arch = registry
        .register(&repo_arch.to_string_lossy(), None)
        .unwrap()
        .workspace_id;

    let conv_store = ConversationStore::new(&home);
    let profiles = BotProfileStore::new(&home);

    let mut conv_ids = Vec::new();
    for (ws, name, created_at) in [
        (&ws_alpha, "Alpha Bot", "2026-11-22T02:00:00.000Z"),
        (&ws_beta, "Beta Bot", "2026-11-22T02:05:00.000Z"),
        (&ws_arch, "Archived Bot", "2026-11-22T01:50:00.000Z"),
    ] {
        let conv = conv_store
            .create_project_conversation(
                &NewProjectConversation {
                    id: None,
                    title: name,
                    workspace_id: ws,
                    workspace_path: None,
                    role: "project_agent",
                    parent_conversation_id: None,
                    mode: "project_agent",
                    created_at,
                },
                None,
                None,
            )
            .unwrap();
        let conv_id = conv["id"].as_str().unwrap().to_owned();
        profiles
            .create(&CreateBotProfile {
                workspace_id: ws,
                display_name: name,
                managed: false,
                agent_conversation_id: &conv_id,
                avatar_salt: "",
            })
            .unwrap();
        conv_ids.push(conv_id);
    }
    let conv_alpha = conv_ids[0].clone();
    let conv_beta = conv_ids[1].clone();
    profiles.archive(&ws_arch).unwrap();

    // Child delegated session + plan for Alpha with distinctive title "Deploy OAuth Callback"
    let child_alpha = conv_store
        .create_project_conversation(
            &NewProjectConversation {
                id: None,
                title: "Worker OAuth Callback",
                workspace_id: &ws_alpha,
                workspace_path: None,
                role: "work_session",
                parent_conversation_id: Some(&conv_alpha),
                mode: "goal",
                created_at: "2026-11-22T02:10:00.000Z",
            },
            None,
            None,
        )
        .unwrap();
    let child_alpha_id = child_alpha["id"].as_str().unwrap().to_owned();
    conv_store
        .append_classic_message(
            &conv_alpha,
            &json!({
                "id": "msg-alpha-1",
                "role": "assistant",
                "kind": "agent_reply",
                "content": "Preparing OAuth Callback deploy verification",
                "createdAt": "2099-01-01T00:00:00.000Z"
            }),
        )
        .unwrap();
    conv_store
        .append_classic_message(
            &conv_beta,
            &json!({
                "id": "msg-beta-1",
                "role": "assistant",
                "kind": "agent_reply",
                "content": "Routine heartbeat",
                "createdAt": "2026-11-22T02:06:00.000Z"
            }),
        )
        .unwrap();

    let plans_dir = home.join("goal-plans");
    fs::create_dir_all(&plans_dir).unwrap();
    let delegated_plan = json!({
        "planId": "plan-alpha-1",
        "conversationId": child_alpha_id,
        "title": "Migrate SAML Handshake",
        "status": "executing",
        "updatedAt": "2099-01-01T00:00:01.000Z",
        "delegationOrigin": {
            "workspaceId": ws_alpha,
            "sessionId": "sess-alpha-1",
            "parentConversationId": conv_alpha,
        }
    });
    let plan_line = serde_json::to_string(&delegated_plan).unwrap();
    fs::write(plans_dir.join("plan-alpha-1.json"), &plan_line).unwrap();
    fs::write(plans_dir.join("index.jsonl"), format!("{plan_line}\n")).unwrap();

    // Pending approval on ws_alpha so needsYou > 0 and attention item + card are emitted
    ApprovalStore::new(&home)
        .open(
            &HostApproval {
                approval_id: "appr-alpha-1",
                workspace_id: Some(&ws_alpha),
                conversation_id: &conv_alpha,
                stream_id: "stream-alpha-1",
                plan_id: None,
                session_id: None,
                capability_id: "local.file.write",
                args_digest: &"c".repeat(64),
                policy_revision: "rev-alpha",
                created_at: "2026-11-22T02:14:00.000Z",
                deadline_at: None,
            },
            None,
        )
        .unwrap();

    migrate_profile_history(&home);
    let (mut client, server_handle) = spawn_server(&home).await;

    // 1. project.bot.list
    let list_all = client.call("project.bot.list", json!({})).await["result"].clone();
    assert_eq!(list_all["ok"], true);
    let all_items = list_all["items"].as_array().unwrap();
    assert_eq!(all_items.len(), 2);
    assert_eq!(all_items[0]["workspaceId"], ws_alpha);
    assert_eq!(all_items[1]["workspaceId"], ws_beta);

    let list_needs = client
        .call("project.bot.list", json!({ "needsYouOnly": true }))
        .await["result"]
        .clone();
    assert_eq!(list_needs["ok"], true);
    assert_eq!(list_needs["items"].as_array().unwrap().len(), 1);
    assert_eq!(list_needs["items"][0]["workspaceId"], ws_alpha);

    let list_query = client
        .call("project.bot.list", json!({ "query": "SAML Handshake" }))
        .await["result"]
        .clone();
    assert_eq!(list_query["ok"], true);
    assert_eq!(list_query["items"].as_array().unwrap().len(), 1);
    assert_eq!(list_query["items"][0]["workspaceId"], ws_alpha);

    // 2. project.bot.listAttention + card parity + error cases
    let att_all = client.call("project.bot.listAttention", json!({})).await["result"].clone();
    assert_eq!(att_all["ok"], true);
    let att_items = att_all["items"].as_array().unwrap();
    assert!(att_items.iter().any(|item| item["workspaceId"] == ws_alpha
        && item["card"].is_object()
        && item["id"] == item["card"]["cardId"]
        && item.get("approvalId").is_none()));

    let att_scoped = client
        .call(
            "project.bot.listAttention",
            json!({ "workspaceId": ws_alpha }),
        )
        .await["result"]
        .clone();
    assert_eq!(att_scoped["ok"], true);
    assert!(
        att_scoped["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["workspaceId"] == ws_alpha)
    );

    for bad_ws in [json!(123), json!(null), json!("ws-missing"), json!(ws_arch)] {
        let err_res = client
            .call(
                "project.bot.listAttention",
                json!({ "workspaceId": bad_ws }),
            )
            .await["result"]
            .clone();
        assert_eq!(err_res["ok"], false);
        assert_eq!(err_res["code"], "NOT_FOUND");
    }

    // 3. project.bot.get + error cases
    let got_alpha = client
        .call("project.bot.get", json!({ "workspaceId": ws_alpha }))
        .await["result"]
        .clone();
    assert_eq!(got_alpha["ok"], true);
    assert_eq!(got_alpha["item"]["workspaceId"], ws_alpha);
    assert_eq!(got_alpha["profile"]["displayName"], "Alpha Bot");
    assert!(!got_alpha["path"].as_str().unwrap_or("").is_empty());

    assert_eq!(
        client
            .call("project.bot.get", json!({ "workspaceId": "../bad" }))
            .await["result"]["code"],
        "INVALID_WORKSPACE"
    );
    assert_eq!(
        client
            .call("project.bot.get", json!({ "workspaceId": "ws-missing" }))
            .await["result"]["code"],
        "NOT_FOUND"
    );
    assert_eq!(
        client
            .call("project.bot.get", json!({ "workspaceId": ws_arch }))
            .await["result"]["code"],
        "ARCHIVED"
    );

    // 4. Upgraded project.bot.search returns both items (matching session title) and hits
    let search_saml = client
        .call("project.bot.search", json!({ "query": "SAML Handshake" }))
        .await["result"]
        .clone();
    assert_eq!(search_saml["ok"], true);
    let s_items = search_saml["items"].as_array().unwrap();
    assert_eq!(s_items.len(), 1);
    assert_eq!(s_items[0]["workspaceId"], ws_alpha);
    assert!(
        search_saml["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["kind"] == "task" && h["sessionId"] == "sess-alpha-1")
    );

    let search_oauth = client
        .call("project.bot.search", json!({ "query": "OAuth Callback" }))
        .await["result"]
        .clone();
    assert_eq!(search_oauth["ok"], true);
    assert!(
        search_oauth["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["kind"] == "message" && h["workspaceId"] == ws_alpha)
    );

    // 5. project.bot.listObligationGrants (absent -> empty, invalid ws, missing pointer, corrupt pointer)
    let obl_absent = client
        .call(
            "project.bot.listObligationGrants",
            json!({ "workspaceId": ws_alpha }),
        )
        .await["result"]
        .clone();
    assert_eq!(obl_absent["ok"], true);
    assert_eq!(obl_absent["grants"], json!([]));
    assert_eq!(obl_absent["rawCount"], 0);

    let obl_bad = client
        .call(
            "project.bot.listObligationGrants",
            json!({ "workspaceId": "../bad" }),
        )
        .await["result"]
        .clone();
    assert_eq!(obl_bad["ok"], false);
    assert_eq!(obl_bad["code"], "obligation_store_unreadable");
    assert_eq!(obl_bad["cause"], "obligation_store_unreadable");

    let rt_alpha = home.join("project-runtime").join(&ws_alpha);
    fs::create_dir_all(rt_alpha.join("coordination-v2")).unwrap();
    let obl_missing_ptr = client
        .call(
            "project.bot.listObligationGrants",
            json!({ "workspaceId": ws_alpha }),
        )
        .await["result"]
        .clone();
    assert_eq!(obl_missing_ptr["ok"], false);
    assert_eq!(obl_missing_ptr["code"], "obligation_store_unreadable");
    assert_eq!(obl_missing_ptr["cause"], "coordination_index_missing");

    fs::create_dir_all(rt_alpha.join(".read-models")).unwrap();
    fs::write(
        rt_alpha.join(".read-models/coordination-current.json"),
        r#"{"schemaVersion":1,"file":"../evil.sqlite"}"#,
    )
    .unwrap();
    let obl_corrupt_ptr = client
        .call(
            "project.bot.listObligationGrants",
            json!({ "workspaceId": ws_alpha }),
        )
        .await["result"]
        .clone();
    assert_eq!(obl_corrupt_ptr["ok"], false);
    assert_eq!(obl_corrupt_ptr["code"], "obligation_store_unreadable");
    assert_eq!(obl_corrupt_ptr["cause"], "coordination_index_corrupt");

    let _ = client.call("core.shutdown", json!({})).await;
    drop(client);
    server_handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn project_bot_read_conversation_and_sessions_roundtrip() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();

    let registry = ProjectRegistry::new(home);
    let alpha_dir = home.join("repos/alpha");
    fs::create_dir_all(&alpha_dir).unwrap();
    let alpha_entry = registry
        .register(&alpha_dir.to_string_lossy(), None)
        .unwrap();
    let ws_id = alpha_entry.workspace_id.clone();

    let conv_store = peer_store::ConversationStore::new(home);
    let conv = conv_store
        .create_project_conversation(
            &peer_store::NewProjectConversation {
                id: Some("conv-parent-read"),
                title: "Parent",
                workspace_id: &ws_id,
                workspace_path: Some(&alpha_entry.path),
                role: "project_agent",
                parent_conversation_id: None,
                mode: "project_agent",
                created_at: "2026-11-22T01:00:00.000Z",
            },
            None,
            None,
        )
        .unwrap();
    let conv_id = conv["id"].as_str().unwrap().to_owned();

    let child_conv = conv_store
        .create_project_conversation(
            &peer_store::NewProjectConversation {
                id: Some("conv-child-read"),
                title: "Child",
                workspace_id: &ws_id,
                workspace_path: Some(&alpha_entry.path),
                role: "work_session",
                parent_conversation_id: Some(&conv_id),
                mode: "goal",
                created_at: "2026-11-22T01:01:00.000Z",
            },
            None,
            None,
        )
        .unwrap();
    let child_id = child_conv["id"].as_str().unwrap().to_owned();
    conv_store
        .append_classic_message(
            &child_id,
            &json!({
                "id": "c-1",
                "role": "assistant",
                "kind": "agent_reply",
                "content": "Manual check ready",
                "createdAt": "2026-11-22T01:02:00.000Z",
            }),
        )
        .unwrap();

    conv_store
        .append_classic_message(
            &conv_id,
            &json!({
                "id": "u-1",
                "role": "user",
                "kind": "user_input",
                "content": "Please proceed",
                "createdAt": "2026-11-22T01:02:10.000Z",
            }),
        )
        .unwrap();
    conv_store
        .append_classic_message(
            &conv_id,
            &json!({
                "id": "t-1",
                "role": "assistant",
                "kind": "agent_turn",
                "content": "",
                "createdAt": "2026-11-22T01:02:20.000Z",
            }),
        )
        .unwrap();
    conv_store
        .append_classic_message(
            &conv_id,
            &json!({
                "id": "r-1",
                "role": "assistant",
                "kind": "agent_reply",
                "turnId": "t-1",
                "sources": ["sess-rpc-1"],
                "content": "Done!",
                "createdAt": "2026-11-22T01:02:30.000Z",
            }),
        )
        .unwrap();

    let profiles = peer_project_agent::BotProfileStore::new(home);
    let (mut profile, _) = profiles
        .create(&peer_project_agent::CreateBotProfile {
            workspace_id: &ws_id,
            display_name: "AlphaBot",
            managed: false,
            agent_conversation_id: &conv_id,
            avatar_salt: "",
        })
        .unwrap();
    profile.readme_offer = Some(json!({ "offered": true }));
    profiles.save(profile).unwrap();

    let plan_dir = home.join("goal-plans");
    fs::create_dir_all(&plan_dir).unwrap();
    let plan = json!({
        "planId": "plan-rpc-1",
        "conversationId": child_id,
        "title": "RPC Session Task",
        "goal": "Manual verification",
        "status": "executing",
        "createdAt": "2026-11-22T01:01:00.000Z",
        "updatedAt": "2026-11-22T01:03:00.000Z",
        "successCriteria": [{ "id": "c-man", "kind": "manual", "description": "Inspect output" }],
        "runner": { "status": "blocked", "blockedReason": "manual_dod_confirmation_required" },
        "delegationOrigin": {
            "workspaceId": ws_id,
            "sessionId": "sess-rpc-1",
            "workId": "work-rpc-1",
            "parentConversationId": conv_id,
            "phase": "running",
        },
        "tasks": [],
    });
    fs::write(
        plan_dir.join("plan-rpc-1.json"),
        serde_json::to_string(&plan).unwrap(),
    )
    .unwrap();
    fs::write(
        plan_dir.join("index.jsonl"),
        format!("{}\n", serde_json::to_string(&plan).unwrap()),
    )
    .unwrap();

    migrate_profile_history(home);
    let (mut client, server_handle) = spawn_server(home).await;

    // 1. project.bot.listSessions
    let listed = client
        .call(
            "project.bot.listSessions",
            json!({ "workspaceId": ws_id, "workId": "work-rpc-1" }),
        )
        .await["result"]
        .clone();
    assert_eq!(listed["ok"], true);
    assert_eq!(listed["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(listed["sessions"][0]["sessionId"], "sess-rpc-1");

    // 2. project.bot.getSession with detail: "report" and NOT_FOUND
    let sess = client
        .call(
            "project.bot.getSession",
            json!({ "sessionId": "sess-rpc-1", "detail": "report" }),
        )
        .await["result"]
        .clone();
    assert_eq!(sess["ok"], true);
    assert_eq!(sess["session"]["sessionId"], "sess-rpc-1");
    assert_eq!(sess["session"]["completionReviewRequired"], true);
    assert!(sess["session"]["report"].is_object());
    assert_eq!(sess["session"]["report"]["summary"], "Manual check ready");

    let missing_sess = client
        .call(
            "project.bot.getSession",
            json!({ "sessionId": "nonexistent" }),
        )
        .await["result"]
        .clone();
    assert_eq!(missing_sess, json!({ "ok": false, "code": "NOT_FOUND" }));

    // 3. project.bot.readConversation (default, cards, processFor)
    let conv_def = client
        .call(
            "project.bot.readConversation",
            json!({ "workspaceId": ws_id }),
        )
        .await["result"]
        .clone();
    assert_eq!(conv_def["ok"], true);
    let reply_id = historical_anchor(home, &ws_id, &conv_id, "r-1");
    let r1 = conv_def["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == reply_id)
        .unwrap();
    assert_eq!(r1["meta"]["sessionStates"][0]["sessionId"], "sess-rpc-1");

    let conv_cards = client
        .call(
            "project.bot.readConversation",
            json!({ "workspaceId": ws_id, "view": "cards" }),
        )
        .await["result"]
        .clone();
    assert_eq!(conv_cards["ok"], true);
    assert!(
        conv_cards["cards"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["kind"] == "completion_review")
    );
    assert!(
        conv_cards["cards"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["kind"] == "readme_offer")
    );

    let conv_proc = client
        .call(
            "project.bot.readConversation",
            json!({ "workspaceId": ws_id, "processFor": reply_id }),
        )
        .await["result"]
        .clone();
    assert_eq!(conv_proc["ok"], true);
    assert_eq!(conv_proc["processMessageId"], reply_id);
    assert_eq!(conv_proc["messages"].as_array().unwrap().len(), 2);

    // 4. Missing coordination index breaks default/cards, but view: "interactions" stays isolated!
    fs::create_dir_all(
        home.join("project-runtime")
            .join(&ws_id)
            .join("coordination-v2"),
    )
    .unwrap();
    let cards_err = client
        .call(
            "project.bot.readConversation",
            json!({ "workspaceId": ws_id, "view": "cards" }),
        )
        .await["result"]
        .clone();
    assert_eq!(
        cards_err,
        json!({ "ok": false, "cards": [], "code": "coordination_index_missing" })
    );

    let inter_ok = client
        .call(
            "project.bot.readConversation",
            json!({ "workspaceId": ws_id, "view": "interactions" }),
        )
        .await["result"]
        .clone();
    assert_eq!(inter_ok["ok"], true);
    assert!(
        inter_ok["sourceVersion"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    assert_eq!(inter_ok["messages"].as_array().unwrap().len(), 2);

    let _ = client.call("core.shutdown", json!({})).await;
    drop(client);
    server_handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn project_matter_rpc_v1_roundtrips_scope_cas_idempotency_and_read_projection_v1() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let workspace = temp.path().join("workspace");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&workspace).unwrap();
    fs::write(home.join("llm-providers.json"),json!({"version":2,"channels":[{"id":"openai","provider":"openai","channelId":"openai-compatible","authMethod":"api_key","apiKeyConfigured":true,"baseUrl":"http://127.0.0.1:1/v1"}],"models":[{"id":"mock-entry","model":"mock-e2e-model","groupId":"openai","enabled":true,"apiKeyConfigured":true}]}).to_string()).unwrap();
    let seed = peer_project_agent::NativeProjectHost::new(&home, "test", None).unwrap();
    let (entry, _) = seed.bind_workspace(&workspace, Some("Matter Bot")).unwrap();
    let ws = entry.workspace_id;
    drop(seed);
    let (mut client, server) = spawn_server(&home).await;
    let configured = client
        .call("project.bot.hostConfigure", json!({"enabled":true}))
        .await;
    assert_eq!(configured["result"]["ok"], true, "{configured}");
    let brief = json!({"title":"Fix settings","goal":"Preserve settings","doneMeans":"Restart retains settings"});
    let create = json!({"workspaceId":ws,"version":1,"operationId":"create-1","brief":brief});
    let first = client.call("project.matter.create", create.clone()).await;
    assert_eq!(first["result"]["number"], 1, "{first}");
    let id = first["result"]["matterId"].as_str().unwrap();
    let replay = client.call("project.matter.create", create.clone()).await;
    assert_eq!(replay["result"], first["result"]);
    let mut conflict = create;
    conflict["brief"]["title"] = "Other title".into();
    assert_eq!(
        client.call("project.matter.create", conflict).await["result"]["code"],
        "OPERATION_CONFLICT"
    );
    let list = client
        .call("project.matter.list", json!({"workspaceId":ws}))
        .await;
    assert_eq!(list["result"]["active"][0]["matterId"], id);
    let update = client.call("project.matter.update",json!({"workspaceId":ws,"matterId":id,
        "operationId":"ask-1","revision":1,"briefRevision":1,"patch":{"decision":{
        "context":"Two options for old settings","question":"How should old settings be migrated?",
        "options":[{"id":"full","label":"Full migration","recommended":true},{"id":"minimal","label":"Minimal migration"}]}}})).await;
    assert_eq!(update["result"]["status"], "waiting", "{update}");
    let detail = client
        .call(
            "project.matter.get",
            json!({"workspaceId":ws,"matterId":id,"page":{"activityLimit":1}}),
        )
        .await;
    assert_eq!(detail["result"]["nextActivitySeq"], 1);
    let request = detail["result"]["matter"]["needsYouDecision"]["requestId"]
        .as_str()
        .unwrap();
    let answer = json!({"workspaceId":ws,"matterId":id,"operationId":"answer-1","revision":2,
        "answer":{"requestId":request,"text":"Keep defaults and migrate old user values."}});
    let answered = client
        .call("project.matter.answer_decision", answer.clone())
        .await;
    assert_eq!(answered["result"]["status"], "pending", "{answered}");
    assert_eq!(
        client.call("project.matter.answer_decision", answer).await["result"],
        answered["result"]
    );
    let comment = client
        .call(
            "project.matter.comment",
            json!({"workspaceId":ws,"matterId":id,"operationId":"comment-1","body":"A note"}),
        )
        .await;
    assert_eq!(comment["result"]["revision"], 4);
    let stale = client.call("project.matter.update",json!({"workspaceId":ws,"matterId":id,"operationId":"stale","revision":1,"patch":{"status":"pending"}})).await;
    assert_eq!(stale["result"]["code"], "REVISION_CONFLICT");
    assert_eq!(stale["result"]["revision"], 4);
    let exported = client
        .call(
            "project.matter.export_markdown",
            json!({"workspaceId":ws,"matterId":id}),
        )
        .await;
    assert!(
        exported["result"]["markdown"]
            .as_str()
            .unwrap()
            .contains("A note")
    );
    let claim = client.call("project.matter.claim_session",json!({"workspaceId":ws,"operationId":"claim-1","claim":{"sessionId":"unknown","brief":brief}})).await;
    assert_eq!(claim["result"]["code"], "NOT_FOUND");
    let reopen = client.call("project.matter.reopen",json!({"workspaceId":ws,"matterId":id,"operationId":"reopen","revision":4,"reason":"Follow-up"})).await;
    assert_eq!(reopen["result"]["code"], "MATTER_NOT_DELIVERED");
    let input = client
        .call(
            "project.bot.submitInput",
            json!({"workspaceId":ws,"matterId":id,"inputId":"thread-a","text":"One last note"}),
        )
        .await;
    let bound = &input["result"]["input"];
    assert_eq!(bound["matterId"], id, "{input}");
    let logical = bound["logicalConversationId"].as_str().unwrap();
    let replay = client
        .call(
            "project.bot.submitInput",
            json!({"workspaceId":ws,"matterId":id,"inputId":"thread-a","text":"One last note"}),
        )
        .await;
    assert_eq!(replay["result"]["input"], *bound, "{replay}");
    let listed = client.call("project.bot.list", json!({})).await;
    let row = listed["result"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["workspaceId"] == ws)
        .unwrap();
    assert_eq!(row["logicalConversationId"], logical);
    let page = client.call("project.bot.readProjectionV1",json!({"workspaceId":ws,"botId":row["botId"],"logicalConversationId":logical,"locale":"en","limit":50})).await;
    let projection = &page["result"];
    assert_eq!(projection["schemaVersion"], 1, "{page}");
    assert_eq!(projection["logicalConversationId"], logical);
    for key in ["generation", "snapshotSeq", "segmentNo"] {
        assert!(projection[key].is_u64(), "{page}");
    }
    assert_eq!(
        projection["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|v| v["attemptId"] == bound["attemptId"])
            .count(),
        1,
        "{page}"
    );
    let legacy=tokio::time::timeout(std::time::Duration::from_secs(8),async {
        loop{
            let page=client.call("project.bot.readConversation",json!({"workspaceId":ws,"conversationId":logical,"view":"interactions","includeQuietFeed":true})).await;
            assert_eq!(page["result"]["ok"],true,"{page}");
            if page["result"]["messages"].as_array().is_some_and(|rows|rows.iter().any(|m|m["inputId"]=="thread-a")){break page["result"].clone()}
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    }).await.unwrap();
    assert_eq!(legacy["logicalConversationId"], logical);
    assert!(legacy["quietFeed"].is_object());
    let rows = legacy["messages"].as_array().unwrap();
    let original = rows.iter().find(|m| m["inputId"] == "thread-a").unwrap();
    assert_eq!(original["content"], "One last note");
    assert_eq!(original["matterId"], id);
    let history=client.call("project.bot.readConversation",json!({"workspaceId":ws,"conversationId":logical,"view":"interactions","before":original["id"]})).await;
    assert!(
        history["result"]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["id"] != original["id"])
    );
    let detached=client.call("project.bot.readConversation",json!({"workspaceId":ws,"conversationId":logical,"view":"interactions","includeQuietFeed":true,"detached":true})).await;
    assert!(detached["result"].get("quietFeed").is_none());
    let physical = client.call("project.bot.submitInput",json!({"workspaceId":ws,"matterId":id,"conversationId":"physical-m","inputId":"physical","text":"No direct write"})).await;
    assert_eq!(physical["result"]["code"], "UPGRADE_REQUIRED");
    let archived = client
        .call(
            "project.bot.readConversation",
            json!({"workspaceId":ws,"matterId":id}),
        )
        .await;
    assert_eq!(
        archived["result"]["code"], "HistoricalSourceUnavailable",
        "{archived}"
    );
    assert!(!home.join("conversations/physical-m.jsonl").exists());
    let cancel = client.call("project.matter.cancel",json!({"workspaceId":ws,"matterId":id,"operationId":"cancel","revision":4,"reason":"User cancelled"})).await;
    assert_eq!(cancel["result"]["status"], "cancelled");
    let scope = client
        .call(
            "project.matter.get",
            json!({"workspaceId":"wrong-scope","matterId":id}),
        )
        .await;
    assert_eq!(scope["result"]["code"], "NOT_FOUND");
    let rejected = client.call("project.bot.submitInput", json!({
        "workspaceId":ws,"matterId":id,"inputId":"thread-closed","text":"This must not reach a cancelled thread."
    })).await;
    assert_eq!(rejected["result"]["ok"], false, "{rejected}");
    let shutdown = client.call("core.shutdown", json!({})).await;
    assert_eq!(shutdown["result"]["ok"], true);
    drop(client);
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn global_bot_rpc_bootstrap_prefs_and_lifecycle() {
    let home = TempDir::new().unwrap();
    let (mut client, server) = spawn_server(home.path()).await;
    let before = client
        .call("project.bot.globalPreferences.get", json!({}))
        .await;
    assert_eq!(before["result"]["visible"], true);
    assert_eq!(before["result"]["pinned"], true);
    assert!(!home.path().join("settings.json").exists());
    assert!(!home.path().join("global-workspace").exists());

    let listed = client.call("project.bot.list", json!({})).await;
    assert_eq!(listed["result"]["items"], json!([]));
    assert!(!home.path().join("global-workspace").exists());
    let created = client.call("project.bot.ensureGlobal", json!({})).await;
    let workspace = created["result"]["workspaceId"].as_str().unwrap();
    assert_eq!(created["result"]["created"], true);
    assert_eq!(created["result"]["profile"]["kind"], "global");
    let again = client.call("project.bot.ensureGlobal", json!({})).await;
    assert_eq!(again["result"]["workspaceId"], workspace);
    assert_eq!(again["result"]["created"], false);

    let update = json!({"visible":false,"expectedRevision":before["result"]["revision"]});
    let applied = client
        .call("project.bot.globalPreferences.update", update.clone())
        .await;
    assert_eq!(applied["result"]["visible"], false);
    assert_eq!(applied["result"]["pinned"], true);
    let change = client
        .notifications
        .iter()
        .find(|notice| notice["method"] == "project.bot.globalPreferences.changed")
        .expect("notification emitted after commit");
    assert_eq!(change["params"]["revision"], applied["result"]["revision"]);
    assert_eq!(change["params"]["visible"], false);
    let stale = client
        .call("project.bot.globalPreferences.update", update)
        .await;
    assert_eq!(stale["result"]["code"], "SETTINGS_CONFLICT");

    for phase in ["prepare", "finalize", "finalize"] {
        let res = client
            .call(
                "project.bot.delete",
                json!({"workspaceId":workspace,"phase":phase,"confirmManaged":true}),
            )
            .await;
        assert_eq!(res["result"]["code"], "BUILTIN_GLOBAL_BOT_PROTECTED");
    }
    let rebind = client
        .call(
            "project.bot.rebindFolder",
            json!({"workspaceId":workspace,"workspacePath":home.path()}),
        )
        .await;
    assert_eq!(rebind["result"]["code"], "BUILTIN_GLOBAL_BOT_PROTECTED");
    assert!(home.path().join("global-workspace").is_dir());
    let managed_root = home.path().join("managed");
    let canonical_managed_root = home.path().canonicalize().unwrap().join("managed");
    let mut report_ids = Vec::new();
    let mut report_paths = Vec::new();
    for _ in 0..2 {
        let created = client
            .call(
                "project.bot.create",
                json!({
                    "kind":"managed","managedRoot":managed_root,"name":"Reports","startFamiliarize":false
                }),
            )
            .await;
        assert_eq!(created["result"]["ok"], true, "{created}");
        assert_eq!(
            created["result"]["profile"]["displayName"], "Reports",
            "{created}"
        );
        assert!(
            !created["result"]["profile"]
                .as_object()
                .unwrap()
                .contains_key("kind")
        );
        let ws_id = created["result"]["workspaceId"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(peer_project_agent::is_uuid_v4(&ws_id), "{ws_id}");
        let expected_dir = canonical_managed_root.join(format!("bot-{}", &ws_id[..8]));
        assert_eq!(
            created["result"]["path"].as_str().unwrap(),
            expected_dir.to_string_lossy().as_ref()
        );
        assert!(expected_dir.is_dir());
        report_ids.push(ws_id);
        report_paths.push(expected_dir);
    }
    assert_ne!(report_ids[0], report_ids[1]);
    assert_ne!(report_paths[0], report_paths[1]);

    for special_name in ["UI/UX: 客服? <v2>*", "CON", ".."] {
        let created = client
            .call(
                "project.bot.create",
                json!({
                    "kind":"managed","managedRoot":managed_root,"name":special_name,"startFamiliarize":false
                }),
            )
            .await;
        assert_eq!(created["result"]["ok"], true, "{special_name}: {created}");
        assert_eq!(created["result"]["profile"]["displayName"], special_name);
        let ws_id = created["result"]["workspaceId"].as_str().unwrap();
        let expected_dir = canonical_managed_root.join(format!("bot-{}", &ws_id[..8]));
        assert_eq!(
            created["result"]["path"].as_str().unwrap(),
            expected_dir.to_string_lossy().as_ref()
        );
        assert!(expected_dir.is_dir());
    }

    let renamed = client
        .call(
            "project.profile.update",
            json!({"workspaceId": report_ids[0], "displayName": "UI/UX / Rev."}),
        )
        .await;
    assert_eq!(renamed["result"]["ok"], true, "{renamed}");
    assert_eq!(renamed["result"]["profile"]["displayName"], "UI/UX / Rev.");
    assert_eq!(
        ProjectRegistry::new(home.path())
            .get(&report_ids[0])
            .unwrap()
            .unwrap()
            .path,
        report_paths[0].to_string_lossy()
    );
    assert!(report_paths[0].is_dir());
    let shutdown = client.call("core.shutdown", json!({})).await;
    assert_eq!(shutdown["result"]["ok"], true, "{shutdown}");
    drop(client);
    server.await.unwrap().unwrap();
}

#[path = "../../peer-browser/tests/fixture/mod.rs"]
mod browser_fixture;

#[tokio::test]
#[ignore = "requires an installed Chromium executable"]
async fn browser_capsules_recheck_identity_hashes_and_grants_on_single_and_batch_reads() {
    use peer_protocol::LocalAccessLevel;
    use peer_runtime::{
        conversation_host::{ConversationAccess, DirectTurnOptions, NativeConversationRuntime},
        model::ModelToolCall,
        session_host::{LocalPermissionDecision, PermissionInput},
    };
    use peer_store::{PolicyStore, ToolArtifactStore};

    struct Allow;
    impl PermissionInput for Allow {
        fn decide<'a>(
            &'a mut self,
            _: Value,
            _: &'a CancellationToken,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = LocalPermissionDecision> + 'a>>
        {
            Box::pin(async { LocalPermissionDecision::Approve })
        }
    }
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let checkout = temp.path().join("checkout");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir(&checkout).unwrap();
    let origin = browser_fixture::Fixture::start("127.0.0.1", None)
        .await
        .unwrap();
    let at = now_iso();
    let ws = "evidence-workspace";
    let conv = "evidence-bot";
    let turn = "capture-turn";
    let call_id = "observation-call";
    ConversationStore::new(&home)
        .create_project_conversation(
            &NewProjectConversation {
                id: Some(conv),
                title: "Browser evidence",
                workspace_id: ws,
                workspace_path: checkout.to_str(),
                role: "project_agent",
                parent_conversation_id: None,
                mode: "project_agent",
                created_at: &at,
            },
            None,
            None,
        )
        .unwrap();
    BotProfileStore::new(&home)
        .create(&CreateBotProfile {
            workspace_id: ws,
            display_name: "Browser evidence",
            managed: false,
            agent_conversation_id: conv,
            avatar_salt: "",
        })
        .unwrap();
    let policy = PolicyStore::new(&home);
    policy
        .initialize(LocalAccessLevel::AskBeforeLocal, &at, None)
        .unwrap();
    policy.read_or_register(ws, &at).unwrap();
    let runtime =
        NativeConversationRuntime::new(&home, ConversationAccess::for_bot(&home, ws).unwrap());
    let cancel = CancellationToken::new();
    let caps = [
        "local.browser.session".into(),
        "local.browser.navigate".into(),
        "local.browser.observe".into(),
        "local.browser.transfer".into(),
    ];
    let mut allow = Allow;
    let mut direct = runtime
        .begin_direct_turn(
            DirectTurnOptions {
                workspace_id: ws,
                workspace: &checkout,
                conversation_id: conv,
                turn_id: turn,
                host_epoch: "browser-rpc",
                holds_lease: &|| true,
                allowlist: &caps,
            },
            &mut allow,
            None,
            &cancel,
        )
        .await
        .unwrap();
    let call = |name: &str, arguments| ModelToolCall {
        name: name.into(),
        arguments,
        native_chat: None,
    };
    let opened = direct
        .execute(call("browser_session", json!({"action":"open"})))
        .await
        .unwrap()
        .result;
    assert_eq!(opened["status"], "success", "{opened}");
    let profile = &opened["output"]["profileId"];
    let nav = direct.execute(call("browser_navigate",json!({"url":format!("{}/canvas?token=EVIDENCE-PRIVATE-CANARY",origin.origin),"profileId":profile,"localPreview":true}))).await.unwrap().result;
    assert_eq!(nav["status"], "success", "{nav}");
    let captured = direct.execute_with_id(call_id.into(),call("browser_observe",json!({"origin":origin.origin,"profileId":profile,"localPreview":true,"screenshot":true}))).await.unwrap().result;
    assert_eq!(captured["status"], "success", "{captured}");
    let sensitive_page = direct
        .execute(call(
            "browser_navigate",
            json!({"url":origin.origin,"profileId":profile,"localPreview":true}),
        ))
        .await
        .unwrap()
        .result;
    assert_eq!(sensitive_page["status"], "success");
    let secret_call = "private-observation";
    let sensitive = direct.execute_with_id(secret_call.into(),call("browser_observe",json!({"origin":origin.origin,"profileId":profile,"localPreview":true,"screenshot":true}))).await.unwrap().result;
    assert_eq!(sensitive["status"], "success", "{sensitive}");
    let token = uuid::Uuid::new_v4().to_string();
    let (mut client, process) = spawn_project_connection(&home, Some(&token)).await;
    let revoke = "vault.browserGrants.revoke";
    let transfer = direct
        .execute(call(
            "browser_transfer",
            json!({"action":"download","origin":origin.origin,
        "url":format!("{}/transfer-file",origin.origin),"profileId":profile,"localPreview":true}),
        ))
        .await
        .unwrap();
    assert_eq!(transfer.result["status"], "success", "{}", transfer.result);
    let raw_header = &transfer.result["output"];
    assert_eq!(raw_header["sensitivityClass"], "D3");
    let withdrawn = client.call(revoke,json!({"workspaceId":ws,"conversationId":conv,"toolCallId":transfer.tool_call_id,"operationId":"revoke-d3-transfer"})).await;
    assert_eq!(withdrawn["result"]["revoked"], true, "{withdrawn}");
    let attempted = direct.execute(call("browser_transfer",json!({"action":"publish_download","origin":origin.origin,
        "profileId":profile,"localPreview":true,"transferRef":raw_header["transferRef"],"sha256":raw_header["sha256"],
        "captureCallId":transfer.tool_call_id,"confirmExecutable":true}))).await.unwrap();
    assert_ne!(
        attempted.result["status"], "success",
        "{}",
        attempted.result
    );
    assert!(attempted.result["output"]["artifactRef"].is_null());
    direct.finish().await.unwrap();
    assert!(
        origin
            .paths()
            .iter()
            .any(|p| p.ends_with("EVIDENCE-PRIVATE-CANARY"))
    );
    assert!(origin.port > 0);
    origin.close().await;

    let reference = format!("tool-result://{call_id}");
    let ctx = json!({"workspaceId":ws,"turnId":turn});
    let read = "project.bot.readEvidence";
    let secret_ref = format!("tool-result://{secret_call}");
    let secret_open = client
        .call(read, json!({"evidenceRef":secret_ref,"context":ctx}))
        .await;
    let restricted = &secret_open["result"]["browserCapsule"];
    assert_eq!(restricted["sensitivityClass"], "D3", "{secret_open}");
    for field in ["origin", "summary", "modelSha256"] {
        assert!(restricted[field].is_null(), "{field}");
    }
    assert!(!secret_open.to_string().contains("fixture-password-2435"));
    let binding = policy
        .browser_image_gate(ws)
        .unwrap()
        .resolve(ws, conv, secret_call)
        .unwrap();
    let store = ToolArtifactStore::new(&home);
    let access = peer_store::browser_image::ImageAccess {
        owner_bot_id: ws,
        conversation_id: conv,
        tool_call_id: secret_call,
        grant_active: &|id| id == binding.grant_id,
    };
    let header = store
        .browser_image_header(&binding.artifact, &access, &|| false)
        .unwrap();
    assert!(header.raw_digest_only && header.model.is_none());
    assert!(!store.path(conv, &header.raw).unwrap().exists());
    assert!(
        store
            .read_browser_pixels(&binding.artifact, &access, &|| false)
            .is_err()
    );
    for wrong in [
        Value::Null,
        json!({"workspaceId":ws}),
        json!({"workspaceId":ws,"turnId":"old"}),
        json!({"workspaceId":"other","turnId":turn}),
    ] {
        let one = client
            .call(read, json!({"evidenceRef":reference,"context":wrong}))
            .await;
        assert_eq!(one["result"]["code"], "SCOPE_DENIED", "{one}");
        let batch = client
            .call(read, json!({"evidenceRefs":[reference],"context":wrong}))
            .await;
        assert_eq!(
            batch["result"]["items"][0]["code"], "SCOPE_DENIED",
            "{batch}"
        );
    }
    let single = client
        .call(read, json!({"evidenceRef":reference,"context":ctx}))
        .await;
    let first = &single["result"]["browserCapsule"];
    assert_eq!(single["result"]["ok"], true, "{single}");
    assert_eq!(first["identity"]["workspaceId"], ws);
    assert_eq!(first["toolCallId"], call_id);
    assert_eq!(first["sensitivityClass"], "D2");
    assert_eq!(first["modelSha256"].as_str().unwrap().len(), 64);
    let batch = client
        .call(read, json!({"evidenceRefs":[reference],"context":ctx}))
        .await;
    assert_eq!(&batch["result"]["items"][0]["browserCapsule"], first);
    assert!(!batch.to_string().contains("EVIDENCE-PRIVATE-CANARY"));
    let binding = policy
        .browser_image_gate(ws)
        .unwrap()
        .resolve(ws, conv, call_id)
        .unwrap();
    let store = ToolArtifactStore::new(&home);
    let access = peer_store::browser_image::ImageAccess {
        owner_bot_id: ws,
        conversation_id: conv,
        tool_call_id: call_id,
        grant_active: &|id| id == binding.grant_id,
    };
    let header = store
        .browser_image_header(&binding.artifact, &access, &|| false)
        .unwrap();
    let raw = store.path(conv, &header.raw).unwrap();
    let bytes = fs::read(&raw).unwrap();
    fs::write(&raw, vec![0u8; bytes.len()]).unwrap();
    let altered = client
        .call(read, json!({"evidenceRef":reference,"context":ctx}))
        .await;
    assert_eq!(altered["result"]["code"], "SCOPE_DENIED", "{altered}");
    fs::write(raw, bytes).unwrap();
    // A transport failure permits retry. Revocation between attempts must prevent
    // the already prepared body from reaching the HTTP receiver a second time.
    use peer_runtime::model::{
        BrowserHistory, LiveHistory, ModelConfig, NativeModel,
        wire::{GenerationOptions, Wire},
    };
    use tokio::io::AsyncReadExt;
    let http = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/model", http.local_addr().unwrap());
    let model = NativeModel::new(
        ModelConfig {
            model: "fixture".into(),
            provider: "fixture".into(),
            endpoint,
            wire: Wire::Responses,
            generation: GenerationOptions {
                supports_vision: true,
                ..Default::default()
            },
        },
        None,
        Duration::from_secs(5),
    )
    .unwrap();
    let history = json!({"messages":[{"role":"assistant","toolCalls":[{"id":call_id,"name":"browser_observe","arguments":"{}","browserProviderCallId":"provider-call"}]},
        {"role":"tool","toolCallId":call_id,"browserProviderCallId":"provider-call","name":"browser_observe","content":captured["output"].to_string()}]});
    let live = LiveHistory::default();
    let tools = json!([]);
    let make_request = |text_only| {
        model.prepare_browser_history(
            &home,
            conv,
            "",
            &history,
            &tools,
            &live,
            &cancel,
            Some(BrowserHistory {
                workspace: ws,
                text_only,
            }),
        )
    };
    let prepared = make_request(false).await.unwrap();
    let receive = async |status: &str| {
        let (mut socket, _) = http.accept().await.unwrap();
        let mut headers = Vec::new();
        while !headers.ends_with(b"\r\n\r\n") {
            headers.push(socket.read_u8().await.unwrap());
            assert!(headers.len() < 32768);
        }
        let len = std::str::from_utf8(&headers)
            .unwrap()
            .lines()
            .filter_map(|s| s.split_once(':'))
            .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
            .unwrap()
            .1
            .trim()
            .parse::<usize>()
            .unwrap();
        let mut body = vec![0; len];
        socket.read_exact(&mut body).await.unwrap();
        socket
            .write_all(
                format!("HTTP/1.1 {status}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}")
                    .as_bytes(),
            )
            .await
            .unwrap();
        String::from_utf8(body).unwrap()
    };
    let (failed, first) = tokio::join!(prepared.send(&cancel), receive("503 Unavailable"));
    assert!(failed.is_err() && first.contains("input_image"));
    let method = "vault.browserGrants.revoke";
    let request = json!({"workspaceId":ws,"conversationId":conv,"toolCallId":call_id,"operationId":"revoke-capture"});
    let other = client.call("project.bot.ensureGlobal", json!({})).await;
    let other_workspace = other["result"]["workspaceId"].as_str().unwrap();
    for (field, value) in [
        ("workspaceId", other_workspace),
        ("conversationId", "other-conversation"),
        ("toolCallId", "other-call"),
    ] {
        let mut forged = request.clone();
        forged[field] = json!(value);
        assert_eq!(client.call(method, forged).await["result"]["ok"], false);
        assert!(
            policy
                .browser_image_gate(ws)
                .unwrap()
                .resolve(ws, conv, call_id)
                .is_ok()
        );
    }
    let revoked = client.call(method, request.clone()).await;
    assert_eq!(
        revoked["result"],
        json!({"ok":true,"revoked":true,"toolCallId":call_id})
    );
    assert_eq!(
        client.call(method, request.clone()).await["result"],
        revoked["result"]
    );
    assert_eq!(
        prepared.send(&cancel).await.err().unwrap().code,
        "browser_image_admission_changed"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(75), http.accept())
            .await
            .is_err()
    );
    let plain = make_request(true).await.unwrap();
    let (_, second) = tokio::join!(plain.send(&cancel), receive("400 Fixture"));
    assert!(second.contains("VISION_UNSUPPORTED_TEXT_ONLY") && second.contains("provider-call"));
    assert!(!second.contains("input_image") && !second.contains("base64"));
    let mut changed = request;
    changed["toolCallId"] = json!(secret_call);
    let conflict = client.call(method, changed).await;
    assert_eq!(
        conflict["result"]["code"],
        peer_store::vault_rules::RuleError::OperationConflict.code()
    );
    assert!(
        policy
            .browser_image_gate(ws)
            .unwrap()
            .resolve(ws, conv, secret_call)
            .is_ok()
    );
    let one = client
        .call(read, json!({"evidenceRef":reference,"context":ctx}))
        .await;
    let batch = client
        .call(read, json!({"evidenceRefs":[reference],"context":ctx}))
        .await;
    assert_eq!(one["result"]["code"], "SCOPE_DENIED");
    assert_eq!(batch["result"]["items"][0]["code"], "SCOPE_DENIED");
    let shutdown = client.call("core.shutdown", json!({})).await;
    assert_eq!(shutdown["result"]["ok"], true, "{shutdown}");
    drop(client);
    process.await.unwrap().unwrap();
}

#[tokio::test]
async fn separate_thread_is_rejected_without_changing_profile_or_history() {
    let home = TempDir::new().unwrap();
    let checkout = home.path().join("checkout");
    fs::create_dir(&checkout).unwrap();
    // Seed before the subscription starts so a create notification cannot race the rejection.
    let seed = peer_project_agent::NativeProjectHost::new(home.path(), "seed", None).unwrap();
    let workspace = seed
        .bind_workspace(&checkout, Some("peer-dev"))
        .unwrap()
        .0
        .workspace_id;
    drop(seed);
    let (mut client, server) = spawn_server(home.path()).await;
    let home = home.path();
    let profile = home.join("projects").join(&workspace).join("profile.json");
    let snapshot = || {
        let dir = home.join("conversations");
        if !dir.exists() {
            return (fs::read(&profile).unwrap(), Vec::new());
        }
        let mut files = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.is_file())
            .map(|path| (path.clone(), fs::read(path).unwrap()))
            .collect::<Vec<_>>();
        files.sort();
        (fs::read(&profile).unwrap(), files)
    };
    let before = snapshot();
    client.notifications.clear();
    for target in [Value::Null, json!("codex-default")] {
        let thread = client
            .call(
                "project.bot.newConversation",
                json!({
                   "workspaceId":workspace,"separateThread":true,"targetInstanceId":target
                }),
            )
            .await;
        assert_eq!(thread["result"]["code"], "UPGRADE_REQUIRED", "{thread}");
        assert_eq!(thread["result"]["ok"], false);
        assert_eq!(before, snapshot());
    }
    assert!(
        !client
            .notifications
            .iter()
            .any(|n| n["method"] == "project.bot.changed")
    );
    let shutdown = client.call("core.shutdown", json!({})).await;
    assert_eq!(shutdown["result"]["ok"], true);
    drop(client);
    server.await.unwrap().unwrap();
}
