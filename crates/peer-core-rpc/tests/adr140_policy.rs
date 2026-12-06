//! ADR 140 G02 exercises the production consumers with isolated homes and loopback models.
#[allow(dead_code)]
#[path = "../../peer-project-agent/tests/support/project_agent_model.rs"]
mod project_model;

use peer_core_rpc::{CoreServerConfig, PROTOCOL_VERSION, serve_io};
use peer_project_agent::{
    MemoryFilter, NativeProjectHost, RunTurnOptions, WriteMemoryRequest, create_snapshot,
    memory::policy::{CommitStatus, PolicyPatch, PolicyRevisions},
    now_iso, read_snapshots,
};
use peer_runtime::CancellationToken;
use project_model::{
    mock_model, spawn_autonomy_fixture, sse_text, sse_tool_call, start_mock_server,
};
use serde_json::{Value, json};
use std::{fs, path::Path};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

const CANARY: &str = "ADR140 alloy-sentinel project convention";
const GLOBAL_CANARY: &str = "ADR140 explicit personal formatting preference";

struct Fixture {
    root: TempDir,
    host: NativeProjectHost,
    workspace: String,
    conversation: String,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let workspace_path = root.path().join("work");
        fs::create_dir(&workspace_path).unwrap();
        fs::write(workspace_path.join("readme.md"), "Test workspace").unwrap();
        let host = NativeProjectHost::new(root.path().join("home"), "adr140", Some(1)).unwrap();
        let (entry, profile) = host
            .bind_workspace(&workspace_path, Some("Fixture"))
            .unwrap();
        let workspace = entry.workspace_id;
        let conversation = profile.agent_conversation_id.unwrap();
        host.ensure_lease(&workspace).unwrap();
        for (scope, kind, text) in [
            ("project", "fact", CANARY),
            ("user", "user_preference", GLOBAL_CANARY),
        ] {
            host.memory()
                .write(&WriteMemoryRequest {
                    scope,
                    kind,
                    text,
                    workspace_id: (scope == "project").then_some(workspace.as_str()),
                    trust: "stated",
                    source_refs: vec!["fixture:memory".into()],
                    pinned: scope == "user",
                    anchor_message_id: None,
                    expires_at: None,
                    topic_key: None,
                    topic_value: None,
                    file_anchors: None,
                })
                .unwrap();
        }
        Self {
            root,
            host,
            workspace,
            conversation,
        }
    }

    fn home(&self) -> std::path::PathBuf {
        self.root.path().join("home")
    }
    fn project(&self) -> std::path::PathBuf {
        self.root.path().join("work")
    }

    fn opts<'a>(
        &'a self,
        path: &'a Path,
        inputs: &'a [peer_project_agent::ProjectInput],
    ) -> RunTurnOptions<'a> {
        RunTurnOptions {
            workspace_id: &self.workspace,
            workspace_path: path,
            conversation_id: &self.conversation,
            kind: if inputs.is_empty() { "wake" } else { "user" },
            user_inputs: inputs,
            wake_events: &[],
            worker_model_selection: json!({}),
            holds_lease: true,
            manual_trial: true,
        }
    }

    fn patch(
        &self,
        patch: PolicyPatch,
    ) -> peer_project_agent::memory::policy::AppliedPolicyReceipt {
        let policy = self.host.memory_policy(&self.workspace);
        self.host.apply_memory_policy(
            &self.workspace,
            &patch,
            &PolicyRevisions {
                settings_revision: Some(policy.settings_revision),
                profile_revision: Some(policy.profile_revision),
            },
        )
    }

    fn max_projection(&self) {
        self.host
            .runner()
            .set_projection_mode(peer_project_agent::ToolProjectionMode::Full);
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.host.close();
    }
}

struct Rpc {
    reader: BufReader<tokio::io::ReadHalf<DuplexStream>>,
    writer: tokio::io::WriteHalf<DuplexStream>,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
    id: u64,
}

impl Rpc {
    async fn open(home: &Path) -> Self {
        let (client, server) = tokio::io::duplex(256 * 1024);
        let (read, write) = tokio::io::split(server);
        let task = tokio::spawn(serve_io(
            read,
            write,
            CoreServerConfig::new("adr140", home.to_owned()),
            CancellationToken::new(),
        ));
        let (read, writer) = tokio::io::split(client);
        let mut rpc = Self {
            reader: BufReader::new(read),
            writer,
            task,
            id: 0,
        };
        rpc.call("core.initialize", json!({
            "protocolVersion": PROTOCOL_VERSION, "client": {"name": "adr140", "version": "0.1.0"},
        })).await;
        rpc
    }

    async fn call(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        self.writer
            .write_all(
                format!(
                    "{}\n",
                    json!({
                        "jsonrpc": "2.0", "id": self.id, "method": method, "params": params,
                    })
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        loop {
            let mut line = String::new();
            assert_ne!(self.reader.read_line(&mut line).await.unwrap(), 0);
            let frame: Value = serde_json::from_str(&line).unwrap();
            if frame["id"] == self.id && frame["method"].is_null() {
                assert!(frame["error"].is_null(), "{method}: {frame}");
                return frame["result"].clone();
            }
        }
    }
}

impl Drop for Rpc {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn curator_output() -> String {
    json!({"candidates": [
        {"kind": "fact", "trust": "stated", "text": "A project-only candidate"},
        {"kind": "preference", "trust": "inferred", "text": "Prefer tidy diffs"},
    ]})
    .to_string()
}

fn task_event(id: &str, text: &str) -> Value {
    json!({"eventId": id, "memorySourceOrigin":"matter_delivery", "kind": "session_verified", "at": now_iso(),
        "payload": {"summary": text}})
}

#[tokio::test]
async fn adr140_g02_six_surfaces_all_sixteen_combinations() {
    for mask in 0..16 {
        let f = Fixture::new();
        f.max_projection();
        let flag = |bit: u8| (mask & (1 << bit)) != 0;
        let enabled = flag(0) && flag(1);
        let curation = enabled && flag(2);
        let learning = curation && flag(3);

        // A safe pre-existing queued episode is needed to observe whether a real
        // curator request is made, even when new collection is blocked.
        let at = now_iso();
        f.host
            .memory_curator()
            .record_task_events(
                &f.workspace,
                &[task_event("safe", "safe earlier source")],
                &at,
            )
            .unwrap();
        let receipt = f.patch(PolicyPatch {
            global_enabled: Some(flag(0)),
            project_enabled: Some(flag(1)),
            auto_curate: Some(flag(2)),
            learn_preferences: Some(flag(3)),
        });
        assert!(receipt.ok, "{mask}: {receipt:?}");
        let policy = receipt.effective;
        assert_eq!(
            (
                policy.use_memory,
                policy.collect_episodes,
                policy.auto_curate,
                policy.learn_preferences
            ),
            (enabled, curation, curation, learning),
            "{mask}"
        );

        let server = start_mock_server(vec![Box::new(|_| sse_text("NO_REPLY"))]);
        let model = mock_model(&server.endpoint);
        f.host
            .runner()
            .run_turn(
                &f.opts(&f.project(), &[]),
                &model,
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        let requests = server.requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 1, "{mask}");
        let body = &requests[0];
        assert_eq!(
            body["messages"].to_string().contains(CANARY),
            enabled,
            "prompt {mask}"
        );
        assert_eq!(
            body["messages"].to_string().contains(GLOBAL_CANARY),
            enabled,
            "stated preference {mask}"
        );
        let has_tool = body["tools"].as_array().is_some_and(|tools| {
            tools
                .iter()
                .any(|tool| tool["function"]["name"] == "memory_remember")
        });
        assert_eq!(has_tool, enabled, "tool {mask}");

        f.host
            .inbox()
            .append(&f.workspace, &[task_event("new", "new task source")])
            .unwrap();
        let recorded = f.host.memory_curator().record_task_events(
            &f.workspace,
            &f.host.inbox().list_recent(&f.workspace, 1),
            &now_iso(),
        );
        assert_eq!(recorded.is_some(), curation, "collection {mask}");
        assert_eq!(
            f.host
                .memory_curator()
                .episodes()
                .list_episodes(&f.workspace)
                .len(),
            if curation { 2 } else { 1 }
        );

        let curator = start_mock_server(vec![Box::new(|_| sse_text(&curator_output()))]);
        let result = f
            .host
            .memory_curator()
            .extract_due_with_model(
                &f.workspace,
                &f.project(),
                &now_iso(),
                &mock_model(&curator.endpoint),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(
            curator.requests.lock().unwrap().len(),
            usize::from(curation),
            "curator request {mask}"
        );
        assert_eq!(
            result.skipped.is_none(),
            curation,
            "curator commit {mask}: {result:?}"
        );
        let candidates = f
            .host
            .memory_curator()
            .episodes()
            .list_candidates(&f.workspace);
        assert_eq!(
            candidates.iter().any(|row| row.candidate["kind"] == "fact"),
            curation,
            "fact {mask}"
        );
        assert_eq!(
            candidates
                .iter()
                .any(|row| row.candidate["kind"] == "preference"),
            learning,
            "pref {mask}"
        );

        let child = spawn_autonomy_fixture(&f.host, &f.workspace, &f.conversation, &f.project());
        let plan = f.host.supervisor().read_plan(&child.plan_id).unwrap();
        assert_eq!(
            plan["delegationOrigin"]["memorySnapshotId"].is_string(),
            enabled,
            "origin {mask}"
        );
        assert_eq!(
            read_snapshots(&f.home(), &f.workspace).len(),
            usize::from(enabled),
            "snapshot {mask}"
        );
        assert_eq!(
            f.home()
                .join("projects")
                .join(&f.workspace)
                .join("memory/snapshots.jsonl")
                .is_file(),
            enabled
        );

        let hits = f
            .host
            .memory()
            .search(Some(&f.workspace), "alloy-sentinel", 10)
            .unwrap();
        assert_eq!(hits.len(), usize::from(enabled), "store search {mask}");
        let mut rpc = Rpc::open(&f.home()).await;
        let listed = rpc
            .call("project.memory.list", json!({"workspaceId": f.workspace}))
            .await;
        let policy_json = serde_json::to_value(&policy).unwrap();
        assert_eq!(
            listed["policy"], policy_json,
            "native/RPC policy parity {mask}"
        );
        assert_eq!(
            listed["items"].as_array().unwrap().len(),
            if enabled { 2 } else { 0 },
            "list {mask}"
        );
        for (surface, params) in [
            (
                "project palette",
                json!({"query": "alloy-sentinel", "workspaceId": f.workspace}),
            ),
            ("global palette", json!({"query": "alloy-sentinel"})),
        ] {
            let search = rpc.call("project.bot.search", params).await;
            assert_eq!(
                search["hits"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|hit| hit["kind"] == "memory")
                    .count(),
                usize::from(enabled),
                "{surface} {mask}"
            );
        }
    }
}

#[tokio::test]
async fn adr140_g02_defaults_strict_config_and_partial_cas() {
    let f = Fixture::new();
    let home = f.home();
    let mut rpc = Rpc::open(&home).await;
    let default = rpc
        .call("project.memory.policy", json!({"workspaceId": f.workspace}))
        .await;
    for field in [
        "useMemory",
        "collectEpisodes",
        "autoCurate",
        "learnPreferences",
    ] {
        assert_eq!(default["policy"][field], true);
    }
    let old = f.host.memory_policy(&f.workspace);
    let profile_path = home
        .join("projects")
        .join(&f.workspace)
        .join("profile.json");
    let mut profile: Value = serde_json::from_slice(&fs::read(&profile_path).unwrap()).unwrap();
    profile["learnPreferences"] = json!("legacy field is archival");
    profile["extraUnknown"] = json!({"keep": 12});
    fs::write(&profile_path, profile.to_string()).unwrap();
    let partial = f.host.apply_memory_policy(
        &f.workspace,
        &PolicyPatch {
            global_enabled: Some(false),
            project_enabled: Some(false),
            ..Default::default()
        },
        &PolicyRevisions {
            settings_revision: Some(old.settings_revision),
            profile_revision: Some(old.profile_revision),
        },
    );
    assert!(!partial.ok);
    assert_eq!(partial.settings_commit, CommitStatus::Applied);
    assert_eq!(partial.profile_commit, CommitStatus::Conflict);
    assert!(!partial.effective.use_memory);
    assert_eq!(partial.effective.project_enabled, Some(true));
    assert!(partial.policy_epoch > old.policy_epoch);

    let settings = home.join("settings.json");
    for bad in [
        r#"{"memory":{"enabled":"false"}}"#,
        r#"{"memory":{"autoCurate":null}}"#,
        r#"{"memory":{"learnPreferences":1}}"#,
        r#"{"memory":[]}"#,
        "invalid json",
    ] {
        fs::write(&settings, bad).unwrap();
        let closed = f.host.memory_policy(&f.workspace);
        assert!(!closed.use_memory);
        assert!(closed.reason_codes.contains(&"invalid_memory_settings"));
        let receipt = f.patch(PolicyPatch {
            global_enabled: Some(true),
            ..Default::default()
        });
        assert_eq!(receipt.settings_commit, CommitStatus::Invalid);
        assert_eq!(fs::read_to_string(&settings).unwrap(), bad);
        assert!(
            f.host
                .memory()
                .search(Some(&f.workspace), "alloy-sentinel", 10)
                .unwrap()
                .is_empty()
        );
        assert!(create_snapshot(&home, &f.workspace).is_err());
    }
    fs::write(
        &settings,
        r#"{"memory":{"unknown":123},"appearance":{"mode":"dark"}}"#,
    )
    .unwrap();
    assert!(
        f.patch(PolicyPatch {
            project_enabled: Some(false),
            auto_curate: Some(false),
            ..Default::default()
        })
        .ok
    );
    let saved: Value = serde_json::from_slice(&fs::read(&profile_path).unwrap()).unwrap();
    assert_eq!(saved["learnPreferences"], profile["learnPreferences"]);
    assert_eq!(saved["extraUnknown"], profile["extraUnknown"]);
    let saved: Value = serde_json::from_slice(&fs::read(&settings).unwrap()).unwrap();
    assert_eq!(saved["memory"]["unknown"], 123);
    assert_eq!(saved["appearance"]["mode"], "dark");

    profile["memoryEnabled"] = json!(null);
    fs::write(&profile_path, profile.to_string()).unwrap();
    let invalid = f.host.memory_policy(&f.workspace);
    assert!(invalid.reason_codes.contains(&"invalid_memory_profile"));
    assert!(!invalid.use_memory);
    let invalid = rpc
        .call(
            "project.memory.policy",
            json!({"workspaceId": "../outside"}),
        )
        .await;
    assert_eq!(
        invalid["policy"]["reasonCodes"],
        json!(["invalid_memory_scope"])
    );

    let retained = f.host.memory().list(&MemoryFilter {
        workspace_id: Some(&f.workspace),
        ..Default::default()
    });
    assert_eq!(retained.len(), 2);
}

#[tokio::test]
async fn adr140_g02_inflight_curator_cannot_commit_and_blocked_sources_do_not_backfill() {
    let f = Fixture::new();
    let home = f.home();
    let ws = f.workspace.clone();
    let at = now_iso();
    let event = f
        .host
        .memory_curator()
        .record_task_events(&ws, &[task_event("one", "safe queued source")], &at)
        .unwrap();
    let other_home = home.clone();
    let other_ws = ws.clone();
    let delayed = start_mock_server(vec![Box::new(move |_| {
        let other = NativeProjectHost::new(&other_home, "contender", Some(1)).unwrap();
        let current = other.memory_policy(&other_ws);
        let receipt = other.apply_memory_policy(
            &other_ws,
            &PolicyPatch {
                auto_curate: Some(false),
                ..Default::default()
            },
            &PolicyRevisions {
                settings_revision: Some(current.settings_revision),
                profile_revision: None,
            },
        );
        assert!(receipt.ok);
        sse_text(&curator_output())
    })]);
    let result = f
        .host
        .memory_curator()
        .extract_due_with_model(
            &ws,
            &f.project(),
            &now_iso(),
            &mock_model(&delayed.endpoint),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.skipped, Some("memory_disabled"));
    assert!(
        f.host
            .memory_curator()
            .episodes()
            .list_candidates(&ws)
            .is_empty()
    );
    assert_eq!(
        f.host
            .memory_curator()
            .episodes()
            .next_unextracted(&ws)
            .unwrap()
            .id,
        event.id
    );

    let blocked = f
        .host
        .submit_user_input(&ws, "disabled-input", "Not a learning source", None)
        .unwrap();
    f.host
        .inbox()
        .append(&ws, &[task_event("disabled-event", "Do not backfill")])
        .unwrap();
    let queued = f.host.inbox().list_recent(&ws, 1);
    assert_eq!(queued[0]["memorySourceAdmission"], "blocked");
    assert_eq!(
        serde_json::to_value(&blocked).unwrap()["memorySourceAdmission"],
        "blocked"
    );

    let reopened = f.patch(PolicyPatch {
        auto_curate: Some(true),
        ..Default::default()
    });
    assert!(reopened.ok);
    let new_host = NativeProjectHost::new(&home, "takeover", Some(1)).unwrap();
    f.host.release_lease(&ws).unwrap();
    assert!(matches!(
        new_host.ensure_lease(&ws).unwrap(),
        peer_project_agent::LeaseStatus::Acquired { .. }
    ));
    assert_eq!(
        new_host.memory_policy(&ws).policy_epoch,
        reopened.policy_epoch
    );
    assert!(
        new_host
            .memory_curator()
            .record_task_events(&ws, &queued, &now_iso())
            .is_none()
    );
    let response = start_mock_server(vec![Box::new(|_| sse_text("Reply to the user normally."))]);
    new_host
        .runner()
        .run_turn(
            &f.opts(&f.project(), &[blocked]),
            &mock_model(&response.endpoint),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        new_host.memory_curator().episodes().user_input_count(&ws),
        0
    );
    assert_eq!(
        new_host
            .memory_curator()
            .episodes()
            .list_episodes(&ws)
            .len(),
        1
    );
    new_host.close();
}

#[tokio::test]
async fn adr140_g02_old_tool_rejected_and_next_transport_omits_memory() {
    let f = Fixture::new();
    f.max_projection();
    let home = f.home();
    let other_home = home.clone();
    let ws = f.workspace.clone();
    let server = start_mock_server(vec![
        Box::new(move |_| {
            let other = NativeProjectHost::new(&other_home, "contender", Some(1)).unwrap();
            let p = other.memory_policy(&ws);
            assert!(
                other
                    .apply_memory_policy(
                        &ws,
                        &PolicyPatch {
                            global_enabled: Some(false),
                            ..Default::default()
                        },
                        &PolicyRevisions {
                            settings_revision: Some(p.settings_revision),
                            profile_revision: None
                        }
                    )
                    .ok
            );
            sse_tool_call(
                "stale",
                "memory_remember",
                &json!({"kind": "fact", "text": "Forbidden late write"}),
            )
        }),
        Box::new(|_| sse_text("The operation finished.")),
    ]);
    let input = f
        .host
        .submit_user_input(&f.workspace, "tool-turn", "Check project conventions", None)
        .unwrap();
    let outcome = f
        .host
        .runner()
        .run_turn(
            &f.opts(&f.project(), &[input]),
            &mock_model(&server.endpoint),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.tool_calls, 1);
    let req = server.requests.lock().unwrap();
    assert_eq!(req.len(), 2);
    assert!(req[0].to_string().contains(CANARY));
    assert!(!req[1].to_string().contains(CANARY));
    assert!(!req[1].to_string().contains("memory_remember"));
    let history = fs::read_to_string(
        home.join("conversations")
            .join(format!("{}.jsonl", f.conversation)),
    )
    .unwrap();
    let mut turn = history
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|row| row["kind"] == "agent_turn")
        .unwrap();
    peer_project_agent::hydrate_agent_turn_record(&home, &f.workspace, &mut turn);
    assert_eq!(
        turn["rounds"][0]["toolCalls"][0]["result"]["error"], "memory_disabled",
        "{turn}"
    );
    assert_eq!(
        turn["rounds"][0]["toolCalls"][0]["result"]["reasonCodes"],
        json!(["global_memory_disabled"])
    );
    assert!(turn["rounds"][0]["toolCalls"][0]["result"]["policyEpoch"].is_u64());
    assert_eq!(
        f.host
            .memory()
            .list(&MemoryFilter {
                workspace_id: Some(&f.workspace),
                ..Default::default()
            })
            .len(),
        2
    );
}

#[tokio::test]
async fn adr140_g02_hot_close_after_preflight_before_first_physical_send() {
    use project_model::start_http_mock_server;
    let f = Fixture::new();
    f.max_projection();
    let home = f.home();
    let other_home = home.clone();
    let ws = f.workspace.clone();
    let serve = start_http_mock_server(vec![
        // Grok discovers its transport version after canonical bytes are frozen.
        // The fixture closes memory during that real asynchronous metadata fetch.
        Box::new(move |body| {
            assert_eq!(body, &json!({}));
            let other = NativeProjectHost::new(&other_home, "version-request", Some(1)).unwrap();
            let current = other.memory_policy(&ws);
            assert!(
                other
                    .apply_memory_policy(
                        &ws,
                        &PolicyPatch {
                            global_enabled: Some(false),
                            ..Default::default()
                        },
                        &PolicyRevisions {
                            settings_revision: Some(current.settings_revision),
                            profile_revision: None
                        }
                    )
                    .ok
            );
            (200, "text/plain", "1.0.77".to_owned())
        }),
        Box::new(|body| {
            assert!(!body.to_string().contains(CANARY));
            assert!(!body.to_string().contains(GLOBAL_CANARY));
            assert!(!body.to_string().contains("memory_remember"));
            (200, "text/event-stream", sse_text("NO_REPLY"))
        }),
    ]);
    fs::write(home.join(".native-cli-fixture"), "isolated").unwrap();
    fs::write(
        home.join(".native-model-oauth-fixture.json"),
        json!({"versionUrl": serve.endpoint}).to_string(),
    )
    .unwrap();
    let model = mock_model(&serve.endpoint)
        .with_grok_compatibility_fixture(&home)
        .unwrap();
    f.host
        .runner()
        .run_turn(
            &f.opts(&f.project(), &[]),
            &model,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    let req = serve.requests.lock().unwrap();
    assert_eq!(req.len(), 2);
    assert!(!req[1].to_string().contains(CANARY));
    assert!(!req[1].to_string().contains("memory_remember"));
}

#[tokio::test]
async fn adr140_g02_global_receipts_invalidate_other_projects_and_governance_stays_reachable() {
    let f = Fixture::new();
    let second_folder = f.root.path().join("second");
    fs::create_dir(&second_folder).unwrap();
    let (second, _) = f
        .host
        .bind_workspace(&second_folder, Some("Second"))
        .unwrap();
    let previous_first = f.host.memory_policy(&f.workspace);
    let previous_second = f.host.memory_policy(&second.workspace_id);
    let id = f
        .host
        .memory()
        .search(Some(&f.workspace), "alloy-sentinel", 5)
        .unwrap()[0]
        .id
        .clone();
    let snapshot = create_snapshot(&f.home(), &f.workspace).unwrap();
    let closed = f.patch(PolicyPatch {
        global_enabled: Some(false),
        ..Default::default()
    });
    assert!(closed.ok);
    assert!(closed.policy_epoch > previous_first.policy_epoch);
    let current_second = f.host.memory_policy(&second.workspace_id);
    assert!(current_second.policy_epoch > previous_second.policy_epoch);
    assert!(!current_second.use_memory);
    assert_eq!(current_second.settings_revision, closed.settings_revision);
    assert!(
        !read_snapshots(&f.home(), &f.workspace)
            .iter()
            .any(|row| row.snapshot_id == snapshot.snapshot_id)
    );

    let mut rpc = Rpc::open(&f.home()).await;
    let rejected = rpc
        .call(
            "project.memory.forget",
            json!({"workspaceId": f.workspace, "id": id}),
        )
        .await;
    assert_eq!(rejected["code"], "memory_disabled");
    assert_eq!(rejected["policyEpoch"], closed.policy_epoch);
    let governance = rpc
        .call(
            "project.memory.governanceStatus",
            json!({"workspaceId": f.workspace}),
        )
        .await;
    assert_eq!(
        governance["policy"]["reasonCodes"],
        json!(["global_memory_disabled"])
    );
    let cleanup = rpc
        .call(
            "project.memory.forget",
            json!({
                "workspaceId": f.workspace, "id": id, "explicitGovernance": true,
            }),
        )
        .await;
    assert_eq!(cleanup["item"]["status"], "forgotten");

    assert!(
        f.patch(PolicyPatch {
            global_enabled: Some(true),
            ..Default::default()
        })
        .ok
    );
    assert!(read_snapshots(&f.home(), &f.workspace).is_empty());
    assert!(
        f.host
            .memory()
            .search(Some(&f.workspace), "alloy-sentinel", 10)
            .unwrap()
            .is_empty()
    );
    let home = f.home();
    fs::write(
        home.join("project-runtime/memory-format.json"),
        r#"{"writerFloor":17}"#,
    )
    .unwrap();
    let guarded = rpc
        .call("project.memory.list", json!({"workspaceId": f.workspace}))
        .await;
    assert_eq!(
        guarded["policy"]["rootStatus"],
        json!({
            "status": "memory_writer_floor_unsupported", "readOnly": true,
        })
    );
    assert_eq!(guarded["items"], json!([]));
}

#[test]
fn adr140_g02_unreadable_or_oversized_policy_stays_closed() {
    let f = Fixture::new();
    let settings = f.home().join("settings.json");
    let bytes = vec![b' '; 4 * 1024 * 1024 + 1];
    fs::write(&settings, &bytes).unwrap();
    let policy = f.host.memory_policy(&f.workspace);
    assert!(!policy.use_memory);
    assert_eq!(policy.reason_codes, vec!["invalid_memory_settings"]);
    assert_eq!(fs::read(&settings).unwrap(), bytes);
    #[cfg(unix)]
    {
        let outside = f.root.path().join("other-settings.json");
        fs::write(&outside, r#"{"memory":{"enabled":true}}"#).unwrap();
        fs::remove_file(&settings).unwrap();
        std::os::unix::fs::symlink(&outside, &settings).unwrap();
        assert!(!f.host.memory_policy(&f.workspace).use_memory);
        assert_eq!(
            f.patch(PolicyPatch {
                global_enabled: Some(false),
                ..Default::default()
            })
            .settings_commit,
            CommitStatus::Invalid
        );
        assert_eq!(
            fs::read_to_string(&outside).unwrap(),
            r#"{"memory":{"enabled":true}}"#
        );
    }
}

#[tokio::test]
async fn adr140_g02_nonmemory_tools_keep_their_current_turn_results() {
    let f = Fixture::new();
    assert!(
        f.patch(PolicyPatch {
            global_enabled: Some(false),
            ..Default::default()
        })
        .ok
    );
    let server = start_mock_server(vec![
        Box::new(|_| sse_tool_call("read", "read_file", &json!({"path": "readme.md"}))),
        Box::new(|body| {
            let messages = body["messages"].to_string();
            assert!(messages.contains("Test workspace"), "{messages}");
            assert!(!messages.contains(CANARY));
            sse_text("Read the README.")
        }),
    ]);
    let input = f
        .host
        .submit_user_input(&f.workspace, "ordinary-tool", "Read the README.", None)
        .unwrap();
    let result = f
        .host
        .runner()
        .run_turn(
            &f.opts(&f.project(), &[input]),
            &mock_model(&server.endpoint),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(matches!(
        result.end,
        peer_project_agent::TurnEndKind::ReplyCommitted { .. }
    ));
    assert_eq!(server.requests.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn adr140_g02_memory_off_can_compact_user_history_without_replaying_memory() {
    use project_model::start_http_mock_server;
    let f = Fixture::new();
    assert!(
        f.patch(PolicyPatch {
            global_enabled: Some(false),
            ..Default::default()
        })
        .ok
    );
    f.host
        .submit_user_input(
            &f.workspace,
            "old",
            "Earlier safe subject from the user",
            None,
        )
        .unwrap();
    f.host
        .inputs()
        .consume(&f.workspace, &f.conversation, f.host.conversations(), true)
        .unwrap();
    f.host
        .inputs()
        .mark_executed(&f.workspace, &["old".into()], &[], true)
        .unwrap();
    let at = now_iso();
    f.host
        .conversations()
        .append_message_idempotent(
            &f.conversation,
            &json!({"id": "reply-old", "role": "assistant", "kind": "agent_reply",
            "content": "Old assistant text using alloy-sentinel", "createdAt": at}),
            &at,
            None,
        )
        .unwrap();
    let server = start_http_mock_server(vec![
        Box::new(|_| {
            (
                413,
                "application/json",
                json!({"error":{"message":"context_length_exceeded"}}).to_string(),
            )
        }),
        Box::new(|body| {
            let wire = body["messages"].to_string();
            assert!(
                wire.contains("Earlier safe subject from the user"),
                "{wire}"
            );
            assert!(wire.contains("compaction summary"), "{wire}");
            assert!(!wire.contains("alloy-sentinel"));
            (
                200,
                "text/event-stream",
                sse_text("Continued after compaction."),
            )
        }),
    ]);
    let input = f
        .host
        .submit_user_input(&f.workspace, "compact-tool", "Continue now.", None)
        .unwrap();
    let result = f
        .host
        .runner()
        .run_turn(
            &f.opts(&f.project(), &[input]),
            &mock_model(&server.endpoint),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(
        matches!(
            result.end,
            peer_project_agent::TurnEndKind::ReplyCommitted { .. }
        ),
        "{result:?}"
    );
    assert_eq!(server.requests.lock().unwrap().len(), 2);
}
