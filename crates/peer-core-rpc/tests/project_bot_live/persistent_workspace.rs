use super::*;
use peer_core_rpc::{DaemonClient, DaemonOptions, serve_daemon};

pub(super) struct WorkspaceDaemon {
    client: DaemonClient,
    handle: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl WorkspaceDaemon {
    pub(super) async fn start(home: &Path, model_loader: Option<ModelLoader>) -> Self {
        let mut config = CoreServerConfig::new("0.1.0-test", home.to_owned());
        config.model_loader = model_loader;
        Self::start_config(config).await
    }

    async fn start_config(config: CoreServerConfig) -> Self {
        let home = config.data_home.clone();
        seed_live_catalog(&home, &config.model_loader);
        let (ready, wait) = tokio::sync::oneshot::channel();
        let handle = tokio::spawn(serve_daemon(
            config,
            DaemonOptions::default(),
            CancellationToken::new(),
            Some(Box::new(move |descriptor| {
                let _ = ready.send(descriptor.clone());
            })),
        ));
        tokio::time::timeout(Duration::from_secs(8), wait)
            .await
            .unwrap()
            .unwrap();
        let client =
            DaemonClient::connect_data_home(&home, "workspace-test", "0.1.0-test", Vec::new())
                .await
                .unwrap();
        Self { client, handle }
    }

    pub(super) async fn rpc(&mut self, method: &str, params: Value) -> Value {
        self.client
            .request(method, params)
            .await
            .unwrap()
            .unwrap_or_else(|error| panic!("{method}: {error:?}"))
    }

    async fn wait(&mut self, method: &str, predicate: impl Fn(&Value) -> bool) -> Value {
        self.wait_until(method, Duration::from_secs(15), predicate)
            .await
    }

    async fn wait_until(
        &mut self,
        method: &str,
        wait: Duration,
        predicate: impl Fn(&Value) -> bool,
    ) -> Value {
        let deadline = tokio::time::Instant::now() + wait;
        let mut seen = VecDeque::new();
        while let Some((event, params)) = self
            .client
            .next_notification(deadline.saturating_duration_since(tokio::time::Instant::now()))
            .await
            .unwrap()
        {
            if event == method && predicate(&params) {
                return params;
            }
            if seen.len() == 12 {
                seen.pop_front();
            }
            seen.push_back((event, params["state"].clone(), params["status"].clone()));
            assert!(
                tokio::time::Instant::now() < deadline,
                "notification {method} after {seen:?}"
            );
        }
        panic!("missing notification {method} after {seen:?}");
    }

    pub(super) async fn shutdown(self) {
        assert_eq!(
            self.client.shutdown_daemon().await.unwrap()["daemonShutdown"],
            true
        );
        tokio::time::timeout(Duration::from_secs(10), self.handle)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }

    pub(super) async fn create_bot(&mut self, path: &Path, name: &str) -> String {
        let response = self
            .rpc(
                "project.bot.create",
                json!({"path":path,"name":name,"startFamiliarize":false}),
            )
            .await;
        assert_eq!(response["ok"], true, "{response}");
        response["profile"]["workspaceId"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    pub(super) async fn start_host(&mut self) {
        assert_eq!(
            self.rpc(
                "project.bot.hostConfigure",
                json!({"enabled":true,"heartbeatIntervalMs":60})
            )
            .await["enabled"],
            true
        );
    }

    async fn submit(&mut self, bot: &str, id: &str) {
        let response = self.rpc("project.bot.submitInput",json!({"workspaceId":bot,"inputId":id,"surface":"desktop","text":format!("Please handle this test request {id}.")})).await;
        assert_eq!(response["ok"], true, "{response}");
    }

    async fn presence(&mut self, bot: &str) -> Value {
        self.rpc(
            "presence.snapshot",
            json!({"entityIds":[bot,bot],"entityKind":"bot"}),
        )
        .await
    }

    async fn approval(&mut self, bot: &str) -> Value {
        let until = tokio::time::Instant::now() + Duration::from_secs(12);
        loop {
            let result = self
                .rpc("project.bot.get", json!({"workspaceId":bot}))
                .await;
            let conv = result["profile"]["agentConversationId"].as_str().unwrap();
            let cards = self
                .rpc(
                    "project.bot.listApprovals",
                    json!({"workspaceId":bot,"conversationId":conv,"directTurn":true}),
                )
                .await;
            if let Some(approval) = cards["directCards"].as_array().and_then(|cards| {
                cards
                    .iter()
                    .find(|card| card["allowedDecisions"].is_array())
            }) {
                return approval.clone();
            }
            assert!(
                tokio::time::Instant::now() < until,
                "approval unavailable: {cards}"
            );
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }
}

struct WorkspaceModel {
    endpoint: String,
    responses: Arc<Mutex<VecDeque<String>>>,
    requests: Arc<Mutex<Vec<Value>>>,
    hold_reply: Arc<Mutex<Option<Arc<tokio::sync::Notify>>>>,
    cancel: CancellationToken,
}

impl WorkspaceModel {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!(
            "http://{}/v1/chat/completions",
            listener.local_addr().unwrap()
        );
        let responses = Arc::new(Mutex::new(VecDeque::<String>::new()));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let hold_reply = Arc::new(Mutex::new(None::<Arc<tokio::sync::Notify>>));
        let cancel = CancellationToken::new();
        let cancelled = cancel.clone();
        let recorded = Arc::clone(&requests);
        let queued = Arc::clone(&responses);
        let held = Arc::clone(&hold_reply);
        tokio::spawn(async move {
            while let Some((mut socket, _)) = tokio::select! {
                _ = cancelled.cancelled() => None,
                connection = listener.accept() => connection.ok(),
            } {
                let queued = Arc::clone(&queued);
                let recorded = Arc::clone(&recorded);
                let held = Arc::clone(&held);
                tokio::spawn(async move {
                    let request = read_http_request(&mut socket).await;
                    let body: Value =
                        serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
                    if reply_to_memory_curator(&mut socket, &body).await {
                        return;
                    }
                    let gate = held.lock().await.take();
                    recorded.lock().await.push(body);
                    let reply = queued
                        .lock()
                        .await
                        .pop_front()
                        .unwrap_or_else(|| sse_text_response("Finished the requested work."));
                    if let Some(gate) = gate {
                        gate.notified().await;
                    } else {
                        tokio::time::sleep(Duration::from_millis(280)).await;
                    }
                    if reply.starts_with("HTTP/1.1 ") {
                        let _ = socket.write_all(reply.as_bytes()).await;
                        let _ = socket.shutdown().await;
                    } else {
                        write_sse_reply(&mut socket, &reply).await;
                    }
                });
            }
        });
        Self {
            endpoint,
            responses,
            requests,
            hold_reply,
            cancel,
        }
    }

    async fn tool(&self, id: &str, name: &str, args: Value) {
        self.responses
            .lock()
            .await
            .push_back(sse_tool_call_response(id, name, &args.to_string()));
    }
}

impl Drop for WorkspaceModel {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

async fn wait_page(daemon: &mut WorkspaceDaemon, id: &str, revision: u64) -> Value {
    let until = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let page = daemon.rpc("page.get", json!({"pageId":id})).await;
        if page["record"]["revision"] == revision {
            return page;
        }
        assert!(
            tokio::time::Instant::now() < until,
            "missing revision {revision}: {page}"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

fn assert_data_home_has_no_secret(directory: &Path, secret: &[u8]) {
    for entry in fs::read_dir(directory).unwrap() {
        let entry = entry.unwrap();
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            assert_data_home_has_no_secret(&entry.path(), secret);
        } else if kind.is_file() {
            assert!(
                !fs::read(entry.path())
                    .unwrap()
                    .windows(secret.len())
                    .any(|bytes| bytes == secret),
                "A file in the isolated data directory contains rejected Vault content"
            );
        }
    }
}

#[tokio::test]
async fn phase1a_daemon_presence_vault_page_approval_loopback() {
    let home = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_committed_task_repo(repo.path());
    let model = WorkspaceModel::start().await;
    let mut daemon =
        WorkspaceDaemon::start(home.path(), Some(make_test_loader(model.endpoint.clone()))).await;
    let bot = daemon.create_bot(repo.path(), "Pages Bot").await;
    let peer = daemon.rpc("project.bot.ensureGlobal", json!({})).await;
    assert_eq!(peer["ok"], true, "{peer}");
    let peer = peer["workspaceId"].as_str().unwrap().to_owned();
    let global_rules = daemon.rpc("vault.global_rules.get", json!({})).await;
    let rules = daemon.rpc("vault.global_rules.set",json!({"expectedRevision":global_rules["revision"],"operationId":"rules","content":"Use the SOLSTICE-VAULT-TEST convention."})).await;
    assert_eq!(rules["ok"], true, "{rules}");
    let secret = ["sk-", "Phase1AExampleKey012345678901"].concat();
    for (method, params) in [
        (
            "vault.global_rules.set",
            json!({"expectedRevision":rules["revision"],"operationId":"secret-rules","content":secret}),
        ),
        (
            "vault.templates.save",
            json!({"operationId":"secret-template","title":"Rejected","content":secret}),
        ),
    ] {
        let rejected = daemon.rpc(method, params).await;
        assert_eq!(rejected["code"], "VAULT_SECRET_REJECTED");
        assert_eq!(rejected["diagnostic"]["line"], 1);
        assert!(!rejected.to_string().contains(&secret));
    }
    assert_eq!(
        fs::read_to_string(home.path().join("vault/GLOBAL_RULES.md")).unwrap(),
        "Use the SOLSTICE-VAULT-TEST convention."
    );
    assert!(!home.path().join("vault/templates").exists());
    daemon.start_host().await;
    assert_eq!(
        daemon.presence(&peer).await["snapshots"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(daemon.presence(&bot).await["snapshots"][0]["state"], "idle");
    daemon.submit(&peer, "vault-global-context").await;
    daemon
        .wait("presence.changed", |params| {
            params["entityId"] == peer && params["state"] == "done_recent"
        })
        .await;
    let peer_completion = daemon.presence(&peer).await["snapshots"][0]["completionId"].clone();
    model
        .tool(
            "new-page",
            "create_page",
            json!({"title":"Current work","format":"markdown","content":"Draft zero"}),
        )
        .await;
    daemon.submit(&bot, "create-markdown").await;
    let created = daemon
        .wait("page.updated", |params| params["reason"] == "created")
        .await;
    let page = created["pageId"].as_str().unwrap().to_owned();
    assert_eq!(
        wait_page(&mut daemon, &page, 1).await["content"],
        "Draft zero"
    );
    daemon
        .wait("presence.changed", |params| {
            params["entityId"] == bot && params["state"] == "done_recent"
        })
        .await;
    let captures = model.requests.lock().await.clone();
    assert!(captures.len() >= 3);
    assert!(
        captures
            .iter()
            .all(|request| request.to_string().contains("SOLSTICE-VAULT-TEST"))
    );
    assert!(
        captures
            .iter()
            .all(|request| !request.to_string().contains(&secret))
    );
    let writes = [
        ("once", "allow_once", 1, "Draft one"),
        ("always", "allow_always", 2, "Draft two"),
        ("revoke-next", "deny", 4, "Must not publish"),
    ];
    let mut rule = Value::Null;
    for (input, decision, revision, content) in writes {
        if input == "revoke-next" {
            model
                .tool(
                    "apply-always",
                    "update_page",
                    json!({"pageId":page,"expectedRevision":3,"patch":{"content":"Draft three"}}),
                )
                .await;
            daemon.submit(&bot, "apply-always").await;
            assert_eq!(
                wait_page(&mut daemon, &page, 4).await["content"],
                "Draft three"
            );
            daemon
                .wait("presence.changed", |params| {
                    params["entityId"] == bot && params["state"] == "done_recent"
                })
                .await;
            let ledger = daemon
                .rpc(
                    "vault.rules.list",
                    json!({"botScope":{"kind":"bot","botId":bot}}),
                )
                .await;
            let item = &ledger["items"][0];
            assert_eq!(item["id"], rule, "{ledger}");
            assert_eq!(item["matchCount"], 1, "{ledger}");
            assert!(item["lastMatchedAt"].is_string());
            let revoked = daemon.rpc("vault.rules.revoke",json!({"ruleId":rule,"expectedRevision":item["revision"],"operationId":"revoke-page-rule"})).await;
            assert!(revoked["rule"]["revokedAt"].is_string(), "{revoked}");
        }
        model
            .tool(
                input,
                "update_page",
                json!({"pageId":page,"expectedRevision":revision,"patch":{"content":content}}),
            )
            .await;
        daemon.submit(&bot, input).await;
        daemon
            .wait("presence.changed", |params| {
                params["entityId"] == bot && params["state"] == "working"
            })
            .await;
        daemon
            .wait("presence.changed", |params| {
                params["entityId"] == bot && params["state"] == "needs_you"
            })
            .await;
        let snapshot = daemon.presence(&bot).await;
        assert_eq!(snapshot["snapshots"][0]["pendingApprovalCount"], 1);
        let card = daemon.approval(&bot).await;
        assert_eq!(
            card["allowedDecisions"],
            json!(["allow_once", "allow_always", "deny"])
        );
        let decision_params = json!({"workspaceId":bot,"approvalId":card["refs"]["approvalId"],"decision":decision,"operationId":format!("approve-{input}"),"expectedPolicyRevision":card["policyRevision"]});
        let result = daemon
            .rpc("project.bot.decideApproval", decision_params.clone())
            .await;
        assert_eq!(result["ok"], true, "{result}; card={card}");
        assert_eq!(
            daemon
                .rpc("project.bot.decideApproval", decision_params.clone())
                .await,
            result
        );
        let mut different = decision_params;
        different["decision"] = json!(if decision == "deny" {
            "allow_once"
        } else {
            "deny"
        });
        assert_eq!(
            daemon.rpc("project.bot.decideApproval", different).await["code"],
            "OPERATION_ID_CONFLICT"
        );
        if decision == "allow_always" {
            rule = result["ruleId"].clone();
            assert!(rule.is_string());
        }
        if decision != "deny" {
            daemon
                .wait("presence.changed", |params| {
                    params["entityId"] == bot && params["state"] == "working"
                })
                .await;
            assert_eq!(
                wait_page(&mut daemon, &page, revision + 1).await["content"],
                content
            );
        }
        if decision == "allow_once" {
            assert_eq!(
                daemon.rpc("vault.rules.list", json!({})).await["items"],
                json!([])
            );
        }
        daemon
            .wait("presence.changed", |params| {
                params["entityId"] == bot
                    && params["state"]
                        == if decision == "deny" {
                            "idle"
                        } else {
                            "done_recent"
                        }
            })
            .await;
    }
    assert_eq!(
        wait_page(&mut daemon, &page, 4).await["content"],
        "Draft three"
    );
    daemon.submit(&bot, "read-marker-completion").await;
    daemon
        .wait("presence.changed", |params| {
            params["entityId"] == bot && params["state"] == "done_recent"
        })
        .await;
    let current = daemon.presence(&bot).await;
    let mark = json!({"entityId":bot,"completionId":current["snapshots"][0]["completionId"],"operationId":"seen-work"});
    assert_eq!(
        daemon.rpc("presence.markRead", mark.clone()).await["ok"],
        true
    );
    assert_eq!(daemon.rpc("presence.markRead", mark).await["ok"], true);
    assert_eq!(daemon.presence(&bot).await["snapshots"][0]["state"], "idle");
    model.tool("old-pending-page","update_page",json!({"pageId":page,"expectedRevision":4,"patch":{"content":"Late approval must not dispatch"}})).await;
    daemon.submit(&bot, "old-pending-page").await;
    daemon
        .wait("presence.changed", |params| {
            params["entityId"] == bot && params["state"] == "needs_you"
        })
        .await;
    let pending = daemon.approval(&bot).await;
    daemon.shutdown().await;
    let mut daemon = WorkspaceDaemon::start(home.path(), None).await;
    let late = daemon.rpc("project.bot.decideApproval",json!({"workspaceId":bot,"approvalId":pending["refs"]["approvalId"],"decision":"allow_always","expectedPolicyRevision":pending["policyRevision"],"operationId":"too-late"})).await;
    assert_eq!(late["code"], "APPROVAL_NOT_LIVE");
    assert_eq!(
        wait_page(&mut daemon, &page, 4).await["content"],
        "Draft three"
    );
    let after = daemon.presence(&bot).await;
    assert_ne!(after["serverGeneration"], current["serverGeneration"]);
    assert_eq!(after["snapshots"][0]["state"], "idle");
    let unexpired = daemon.presence(&peer).await;
    assert_eq!(unexpired["snapshots"][0]["completionId"], peer_completion);
    daemon
        .wait_until("presence.changed", Duration::from_secs(65), |params| {
            params["entityId"] == peer && params["state"] == "idle"
        })
        .await;
    daemon.shutdown().await;
    let mut daemon = WorkspaceDaemon::start(home.path(), None).await;
    assert_eq!(
        daemon.presence(&peer).await["snapshots"][0]["state"],
        "idle"
    );
    daemon.shutdown().await;
    assert_data_home_has_no_secret(home.path(), secret.as_bytes());
}

#[tokio::test]
async fn phase1a_daemon_teams_dossier_pin_page_history_templates() {
    let home = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_committed_task_repo(repo.path());
    let model = WorkspaceModel::start().await;
    let mut daemon =
        WorkspaceDaemon::start(home.path(), Some(make_test_loader(model.endpoint.clone()))).await;
    let bot = daemon.create_bot(repo.path(), "Test Bot").await;
    let group = json!({"id":"work","title":"Work","collapsed":false,"memberBotIds":[bot]});
    let update = json!({"expectedRevision":0,"operationId":"new-team","groups":[group]});
    let teams = daemon
        .rpc("workspace.botTeams.update", update.clone())
        .await;
    assert_eq!(teams["groups"], json!([group]), "{teams}");
    assert_eq!(daemon.rpc("workspace.botTeams.update", update).await, teams);
    let other = json!({"id":"elsewhere","title":"Elsewhere","collapsed":true,"memberBotIds":[bot]});
    assert_eq!(
        daemon
            .rpc(
                "workspace.botTeams.update",
                json!({"expectedRevision":1,"operationId":"duplicate","groups":[group,other]})
            )
            .await["code"],
        "DUPLICATE_BOT_TEAM_MEMBER"
    );
    assert_eq!(
        daemon
            .rpc(
                "workspace.botTeams.update",
                json!({"expectedRevision":0,"operationId":"stale","groups":[]})
            )
            .await["code"],
        "REVISION_CONFLICT"
    );
    assert_eq!(
        daemon
            .rpc(
                "workspace.botTeams.update",
                json!({"expectedRevision":1,"operationId":"remove-team","groups":[]})
            )
            .await["groups"],
        json!([])
    );
    assert_eq!(
        daemon
            .rpc("project.bot.get", json!({"workspaceId":bot}))
            .await["ok"],
        true
    );
    let saved = daemon
        .rpc(
            "vault.templates.save",
            json!({"operationId":"new-template","title":"Weekly template","content":"# Weekly"}),
        )
        .await;
    assert_eq!(saved["ok"], true, "{saved}");
    let template = &saved["template"];
    assert_eq!(
        daemon
            .rpc("vault.templates.get", json!({"templateId":template["id"]}))
            .await["template"],
        *template
    );
    assert_eq!(daemon.rpc("vault.templates.delete",json!({"templateId":template["id"],"expectedRevision":template["revision"],"operationId":"delete-template"})).await["template"]["archived"],true);
    daemon.start_host().await;
    let matter = daemon.rpc("project.matter.create",json!({"workspaceId":bot,"operationId":"new-matter","brief":{"title":"Test dossier","goal":"Produce evidence","doneMeans":"Evidence captured"}})).await;
    assert_eq!(matter["ok"], true, "{matter}");
    let matter_id = matter["matterId"].as_str().unwrap();
    let stable = format!("matter:{bot}:{matter_id}");
    let list = daemon
        .rpc("page.list", json!({"kind":"matter_dossier"}))
        .await;
    assert_eq!(list["items"][0]["id"], stable, "{list}");
    assert_eq!(list["items"][0]["verifiedCount"], 0);
    let page = daemon.rpc("page.get", json!({"pageId":stable})).await;
    assert_eq!(page["matterRef"]["matterId"], matter_id);
    let rejected = daemon.rpc("page.update",json!({"pageId":stable,"expectedRevision":1,"operationId":"wrong-method","patch":{"title":"Do not write"}})).await;
    assert_eq!(rejected["code"], "USE_MATTER_RPC");
    assert_eq!(daemon.rpc("page.pin",json!({"pageId":stable,"expectedRevision":0,"operationId":"pin-matter","pinned":true})).await["pin"]["revision"],1);
    let pinned = daemon.rpc("page.get", json!({"pageId":stable})).await;
    assert_eq!(pinned["record"]["pinned"], true);
    assert_eq!(pinned["record"]["revision"], page["record"]["revision"]);
    assert!(
        fs::read_dir(home.path().join("pages"))
            .unwrap()
            .all(|entry| {
                let name = entry.unwrap().file_name();
                !name.to_string_lossy().starts_with("matter:")
                    && uuid::Uuid::parse_str(&name.to_string_lossy()).is_err()
            })
    );
    let canvas = daemon.rpc("page.create",json!({"operationId":"create-canvas","ownerBotId":bot,"title":"Canvas","format":"html_canvas","content":"<h1>Canvas</h1>"})).await;
    assert_eq!(canvas["ok"], true, "{canvas}");
    let id = canvas["record"]["id"].as_str().unwrap();
    assert_eq!(daemon.rpc("page.update",json!({"pageId":id,"expectedRevision":0,"operationId":"stale-page","patch":{"content":"must not write"}})).await["code"],"REVISION_CONFLICT");
    let too_large = "x".repeat(512 * 1024 + 1);
    assert_eq!(daemon.rpc("page.update",json!({"pageId":id,"expectedRevision":1,"operationId":"large-page","patch":{"content":too_large}})).await["code"],"PAGE_SIZE_LIMIT");
    for revision in 1..=33 {
        let updated = daemon.rpc("page.update",json!({"pageId":id,"expectedRevision":revision,"operationId":format!("revision-{revision}"),"patch":{"content":format!("<p>Revision {}</p>",revision+1)}})).await;
        assert_eq!(updated["record"]["revision"], revision + 1, "{updated}");
    }
    assert_eq!(
        daemon
            .rpc("page.get", json!({"pageId":id,"revision":1}))
            .await["code"],
        "REVISION_UNAVAILABLE"
    );
    let restored = daemon.rpc("page.update",json!({"pageId":id,"expectedRevision":34,"operationId":"restore-page","restoreRevision":4})).await;
    assert_eq!(restored["record"]["revision"], 35, "{restored}");
    assert_eq!(
        wait_page(&mut daemon, id, 35).await["content"],
        "<p>Revision 4</p>"
    );
    let history = daemon
        .rpc("page.revisions", json!({"pageId":id,"limit":100}))
        .await;
    assert_eq!(history["items"].as_array().unwrap().len(), 35);
    assert_eq!(history["items"][0]["restoredFrom"], 4);
    let on_disk = fs::read_dir(home.path().join("pages").join(id).join("revisions"))
        .unwrap()
        .filter(|entry| {
            !entry
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".audit.")
        })
        .count();
    assert_eq!(on_disk, 32);
    let view_path = home.path().join("pages").join(id).join("content");
    fs::write(&view_path, "Interrupted projection").unwrap();
    assert_eq!(
        wait_page(&mut daemon, id, 35).await["content"],
        "<p>Revision 4</p>"
    );
    assert_eq!(fs::read_to_string(&view_path).unwrap(), "<p>Revision 4</p>");
    model.tool("canvas-native","create_page",json!({"title":"Native Canvas","format":"html_canvas","content":"<h1>LOOPBACK-CANVAS-CONTENT</h1>"})).await;
    daemon.submit(&bot, "canvas-native").await;
    let event = daemon
        .wait("page.updated", |params| {
            params["reason"] == "created" && params["pageId"] != id
        })
        .await;
    let native = event["pageId"].as_str().unwrap();
    daemon
        .wait("presence.changed", |params| {
            params["entityId"] == bot && params["state"] == "done_recent"
        })
        .await;
    model
        .tool("read-native", "read_page", json!({"pageId":native}))
        .await;
    model
        .tool(
            "list-native",
            "list_pages",
            json!({"kind":"document","query":"Native Canvas"}),
        )
        .await;
    daemon.submit(&bot, "read-list-native").await;
    daemon
        .wait("presence.changed", |params| {
            params["entityId"] == bot && params["state"] == "done_recent"
        })
        .await;
    let requests = model.requests.lock().await;
    assert!(requests.iter().any(|request| {
        request["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| {
                message["role"] == "tool"
                    && message["content"]
                        .as_str()
                        .is_some_and(|content| content.contains("LOOPBACK-CANVAS-CONTENT"))
            })
    }));
    assert!(requests.iter().any(|request| {
        request["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| {
                message["role"] == "tool"
                    && message["content"].as_str().is_some_and(|content| {
                        content.contains("snapshotRevision") && content.contains(native)
                    })
            })
    }));
    drop(requests);
    daemon.shutdown().await;
}

#[tokio::test]
async fn phase1a_daemon_private_memory_with_global_rules() {
    let home = TempDir::new().unwrap();
    let first = TempDir::new().unwrap();
    let second = TempDir::new().unwrap();
    init_committed_task_repo(first.path());
    init_committed_task_repo(second.path());
    let mut daemon = WorkspaceDaemon::start(home.path(), None).await;
    let first_id = daemon.create_bot(first.path(), "Orchid Bot").await;
    let second_id = daemon.create_bot(second.path(), "Tulip Bot").await;
    let peer = daemon.rpc("project.bot.ensureGlobal", json!({})).await["workspaceId"]
        .as_str()
        .unwrap()
        .to_owned();
    daemon.shutdown().await;
    let memory = peer_project_agent::MemoryStore::new(home.path());
    for (bot, keyword) in [
        (&first_id, "orchid-workspace-only"),
        (&second_id, "tulip-workspace-only"),
    ] {
        let text = format!("Project decision is {keyword}.");
        memory
            .write(&peer_project_agent::WriteMemoryRequest {
                scope: "project",
                workspace_id: Some(bot),
                kind: "decision",
                text: &text,
                trust: "stated",
                source_refs: vec![format!("local-user-import-{bot}")],
                pinned: true,
                anchor_message_id: None,
                expires_at: None,
                topic_key: Some(keyword),
                topic_value: Some(keyword),
                file_anchors: None,
            })
            .unwrap();
    }
    peer_project_agent::memory::migration::migrate_rc46(home.path(), &|root| {
        assert!(!peer_core_rpc::daemon_descriptor_path(root).exists());
        Ok(())
    })
    .unwrap();
    for bot in [&first_id, &second_id] {
        assert!(
            home.path()
                .join("projects")
                .join(bot)
                .join("memory/MEMORY.md")
                .exists()
        );
    }
    let model = WorkspaceModel::start().await;
    let mut daemon =
        WorkspaceDaemon::start(home.path(), Some(make_test_loader(model.endpoint.clone()))).await;
    let written = daemon.rpc("vault.global_rules.set",json!({"expectedRevision":"missing","operationId":"isolated-rules","content":"Use HYACINTH-SHARED-PREFERENCE for reports."})).await;
    assert_eq!(written["ok"], true, "{written}");
    // A concurrent initializer may hold the project-runtime directory lock.
    // Reading an already published index must not require that write lock.
    #[cfg(unix)]
    let initializer = fs::File::open(home.path().join("project-runtime")).unwrap();
    #[cfg(unix)]
    fs2::FileExt::try_lock_exclusive(&initializer).unwrap();
    let summary = daemon.rpc("vault.summary", json!({})).await;
    #[cfg(unix)]
    drop(initializer);
    assert!(
        summary["memoryIndexes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["botId"] == first_id)
    );
    assert!(
        summary["memoryIndexes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["botId"] == second_id)
    );
    assert!(!summary.to_string().contains("workspace-only"));
    daemon.start_host().await;
    for (bot, input, allowed, denied) in [
        (
            &first_id,
            "first-private",
            Some("orchid-workspace-only"),
            "tulip-workspace-only",
        ),
        (
            &second_id,
            "second-private",
            Some("tulip-workspace-only"),
            "orchid-workspace-only",
        ),
        (&peer, "global-private", None, "orchid-workspace-only"),
    ] {
        daemon.submit(bot, input).await;
        daemon
            .wait("presence.changed", |params| {
                params["entityId"] == *bot && params["state"] == "done_recent"
            })
            .await;
        let captures = model.requests.lock().await;
        let request = captures
            .iter()
            .map(Value::to_string)
            .find(|request| request.contains(input))
            .unwrap();
        assert!(request.contains("HYACINTH-SHARED-PREFERENCE"));
        assert!(!request.contains(denied));
        if let Some(allowed) = allowed {
            assert!(request.contains(allowed));
        } else {
            assert!(!request.contains("tulip-workspace-only"));
        }
    }
    daemon.shutdown().await;
}

#[tokio::test]
async fn phase1a_daemon_file_directory_and_git_rules() {
    async fn expect_completion(daemon: &mut WorkspaceDaemon, bot: &str, tool: &str) {
        // An idle notification between tools is not the terminal receipt.
        let completion = Duration::from_secs(if tool == "git_query" { 90 } else { 15 });
        daemon
            .wait_until("presence.changed", completion, |params| {
                params["entityId"] == bot && params["state"] == "done_recent"
            })
            .await;
    }
    let home = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_committed_task_repo(repo.path());
    fs::write(repo.path().join("proof.txt"), "VAULT-READ-PROOF").unwrap();
    fs::write(repo.path().join("different.txt"), "VAULT-DIFFERENT-PROOF").unwrap();
    fs::create_dir(repo.path().join(".peer")).unwrap();
    let ask = if cfg!(windows) {
        r#"echo {"decision":"ask"}"#
    } else {
        r#"printf '%s\n' '{"decision":"ask"}'"#
    };
    fs::write(
        repo.path().join(".peer/hooks.json"),
        json!({"hooks":{"PreToolUse":[
            {"id":"review-file","command":ask,"match":{"capabilityId":"local.file.read"}},
            {"id":"review-dir","command":ask,"match":{"capabilityId":"local.file.list"}},
            {"id":"review-git","command":ask,"match":{"capabilityId":"local.git.query"}},
            {"id":"review-shell","command":ask,"match":{"capabilityId":"local.shell.exec"}}
        ]}})
        .to_string(),
    )
    .unwrap();
    let model = WorkspaceModel::start().await;
    let mut daemon =
        WorkspaceDaemon::start(home.path(), Some(make_test_loader(model.endpoint.clone()))).await;
    let bot = daemon.create_bot(repo.path(), "Scoped Tool Bot").await;
    // Git reads its separately governed configuration sources under the ordinary
    // access policy. The fixture independently requires review for each capability.
    let policy = daemon
        .rpc("project.access.read", json!({"workspaceId":bot}))
        .await;
    let updated = daemon.rpc("project.access.update",json!({"workspaceId":bot,"accessLevel":"full_local","expectedRevision":policy["policy"]["revision"]})).await;
    assert_eq!(updated["ok"], true, "{updated}");
    daemon.start_host().await;
    for (tool, path, result_marker) in [
        ("read_file", "proof.txt", "VAULT-READ-PROOF"),
        ("list_files", ".", "different.txt"),
        ("git_query", ".", "Initial task baseline"),
    ] {
        eprintln!("Exercising {tool} through the live approval path");
        let input = format!("first-{tool}");
        model.tool(&input, tool, json!({"path":path})).await;
        daemon.submit(&bot, &input).await;
        daemon
            .wait("presence.changed", |params| {
                params["entityId"] == bot && params["state"] == "needs_you"
            })
            .await;
        let card = daemon.approval(&bot).await;
        assert_eq!(
            card["allowedDecisions"],
            json!(["allow_once", "allow_always", "deny"]),
            "{card}"
        );
        let decided = daemon.rpc("project.bot.decideApproval",json!({"workspaceId":bot,"approvalId":card["refs"]["approvalId"],"decision":"allow_always","operationId":input,"expectedPolicyRevision":card["policyRevision"]})).await;
        assert!(decided["ruleId"].is_string(), "{tool}: {decided}");
        expect_completion(&mut daemon, &bot, tool).await;
        let next = format!("next-{tool}");
        model.tool(&next, tool, json!({"path":path})).await;
        daemon.submit(&bot, &next).await;
        expect_completion(&mut daemon, &bot, tool).await;
        assert!(
            model.requests.lock().await.iter().any(|request| {
                let payload = request.to_string();
                payload.contains(&next) && payload.contains(result_marker)
            }),
            "no real output for {tool}"
        );
        let listed = daemon.rpc("vault.rules.list", json!({})).await;
        let rule = listed["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|rule| rule["id"] == decided["ruleId"])
            .unwrap();
        assert_eq!(rule["matchCount"], 1, "{rule}");
        assert!(rule["lastMatchedAt"].is_string());
    }
    model
        .tool(
            "different-read",
            "read_file",
            json!({"path":"different.txt"}),
        )
        .await;
    daemon.submit(&bot, "different-read").await;
    daemon
        .wait("presence.changed", |params| {
            params["entityId"] == bot && params["state"] == "needs_you"
        })
        .await;
    let card = daemon.approval(&bot).await;
    assert!(
        card["suggestedRuleScope"]["path"]
            .as_str()
            .unwrap()
            .ends_with("different.txt")
    );
    let deny = daemon.rpc("project.bot.decideApproval",json!({"workspaceId":bot,"approvalId":card["refs"]["approvalId"],"decision":"deny","expectedPolicyRevision":card["policyRevision"],"operationId":"deny-different-read"})).await;
    assert_eq!(deny["approval"]["state"], "denied", "{deny}");
    daemon
        .wait("presence.changed", |params| {
            params["entityId"] == bot && params["state"] == "idle"
        })
        .await;
    let path = repo.path().join("proof.txt").canonicalize().unwrap();
    let unbounded = daemon.rpc("vault.rules.upsert",json!({"operationId":"disallowed-global","rule":{"botScope":{"kind":"global"},"capability":"local.file.read","scopeConstraint":{"kind":"exact_path","path":path},"decision":"allow_always"}})).await;
    assert_eq!(unbounded["code"], "PERSISTENT_RULE_NOT_ALLOWED");
    #[cfg(unix)]
    {
        let outside = TempDir::new().unwrap();
        let external = outside.path().join("external.txt");
        let outside_marker = "VAULT-OUTSIDE-PROJECT-CONTENT";
        fs::write(&external, outside_marker).unwrap();
        let link = repo.path().canonicalize().unwrap().join("escape.txt");
        std::os::unix::fs::symlink(&external, &link).unwrap();
        let rejected = daemon.rpc("vault.rules.upsert",json!({"operationId":"disallowed-link","rule":{"botScope":{"kind":"bot","botId":bot},"capability":"local.file.read","scopeConstraint":{"kind":"exact_path","path":link},"decision":"allow_always"}})).await;
        assert_eq!(rejected["code"], "INVALID_RULE_SCOPE");

        let previously_approved = repo.path().join("proof.txt");
        fs::remove_file(&previously_approved).unwrap();
        std::os::unix::fs::symlink(&external, &previously_approved).unwrap();
        model
            .tool("swapped-read", "read_file", json!({"path":"proof.txt"}))
            .await;
        daemon.submit(&bot, "swapped-read").await;
        daemon
            .wait("presence.changed", |params| {
                params["entityId"] == bot && params["state"] == "needs_you"
            })
            .await;
        let card = daemon.approval(&bot).await;
        assert_eq!(card["allowedDecisions"], json!(["allow_once", "deny"]));
        let denied = daemon.rpc("project.bot.decideApproval",json!({"workspaceId":bot,"approvalId":card["refs"]["approvalId"],"decision":"deny","expectedPolicyRevision":card["policyRevision"],"operationId":"deny-swapped-read"})).await;
        assert_eq!(denied["approval"]["state"], "denied");
        daemon
            .wait("presence.changed", |params| {
                params["entityId"] == bot && params["state"] == "idle"
            })
            .await;
        assert!(
            model
                .requests
                .lock()
                .await
                .iter()
                .all(|request| { !request.to_string().contains(outside_marker) })
        );
    }
    model
        .tool(
            "once-shell",
            "bash",
            json!({"command":"echo VAULT-SHELL-MUST-NOT-EXECUTE"}),
        )
        .await;
    daemon.submit(&bot, "once-shell").await;
    daemon
        .wait("presence.changed", |params| {
            params["entityId"] == bot && params["state"] == "needs_you"
        })
        .await;
    let card = daemon.approval(&bot).await;
    assert_eq!(card["allowedDecisions"], json!(["allow_once", "deny"]));
    let forbidden = daemon.rpc("project.bot.decideApproval",json!({"workspaceId":bot,"approvalId":card["refs"]["approvalId"],"decision":"allow_always","expectedPolicyRevision":card["policyRevision"],"operationId":"cannot-persist-shell"})).await;
    assert_eq!(forbidden["code"], "PERSISTENT_RULE_NOT_ALLOWED");
    let denied = daemon.rpc("project.bot.decideApproval",json!({"workspaceId":bot,"approvalId":card["refs"]["approvalId"],"decision":"deny","expectedPolicyRevision":card["policyRevision"],"operationId":"deny-shell"})).await;
    assert_eq!(denied["approval"]["state"], "denied");
    daemon
        .wait("presence.changed", |params| {
            params["entityId"] == bot && params["state"] == "idle"
        })
        .await;
    assert!(!model.requests.lock().await.iter().any(|request| {
        request["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| {
                message["role"] == "tool"
                    && message["content"]
                        .as_str()
                        .is_some_and(|output| output.contains("VAULT-SHELL-MUST-NOT-EXECUTE"))
            })
    }));
    daemon.shutdown().await;
}

#[tokio::test]
async fn phase1a_daemon_global_bot_bind_is_once_only() {
    let home = TempDir::new().unwrap();
    let model = WorkspaceModel::start().await;
    let mut daemon =
        WorkspaceDaemon::start(home.path(), Some(make_test_loader(model.endpoint.clone()))).await;
    let global = daemon.rpc("project.bot.ensureGlobal", json!({})).await["workspaceId"]
        .as_str()
        .unwrap()
        .to_owned();
    let target = TempDir::new().unwrap();
    init_committed_task_repo(target.path());
    daemon.start_host().await;
    model.tool("protected-bind","create_project_bot",json!({"mode":"bind","folderPath":target.path().canonicalize().unwrap(),"displayName":"Disallowed Bind"})).await;
    daemon.submit(&global, "protected-bind").await;
    daemon
        .wait("presence.changed", |params| {
            params["entityId"] == global && params["state"] == "needs_you"
        })
        .await;
    let protected = daemon.approval(&global).await;
    assert_eq!(protected["allowedDecisions"], json!(["allow_once", "deny"]));
    let refused = daemon.rpc("project.bot.decideApproval",json!({"workspaceId":global,"approvalId":protected["refs"]["approvalId"],"decision":"allow_always","expectedPolicyRevision":protected["policyRevision"],"operationId":"bind-for-ever"})).await;
    assert_eq!(refused["code"], "PERSISTENT_RULE_NOT_ALLOWED");
    let denied = daemon.rpc("project.bot.decideApproval",json!({"workspaceId":global,"approvalId":protected["refs"]["approvalId"],"decision":"deny","expectedPolicyRevision":protected["policyRevision"],"operationId":"deny-bind"})).await;
    assert_eq!(denied["approval"]["state"], "denied");
    let bots = daemon.rpc("project.bot.list", json!({})).await;
    assert!(!bots.to_string().contains("Disallowed Bind"));
    daemon.shutdown().await;
}

#[tokio::test]
async fn phase1a_daemon_blocks_destructive_command_before_approval() {
    let home = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_committed_task_repo(repo.path());
    let sentinel = repo.path().join("keep-this-file.txt");
    fs::write(&sentinel, "approved content").unwrap();
    let model = WorkspaceModel::start().await;
    let mut daemon =
        WorkspaceDaemon::start(home.path(), Some(make_test_loader(model.endpoint.clone()))).await;
    let bot = daemon.create_bot(repo.path(), "Destructive Tool Bot").await;
    daemon.start_host().await;
    model
        .tool(
            "destructive-shell",
            "bash",
            json!({"command":"rm keep-this-file.txt"}),
        )
        .await;
    daemon.submit(&bot, "destructive-shell").await;
    daemon
        .wait("presence.changed", |params| {
            params["entityId"] == bot && params["state"] == "working"
        })
        .await;
    daemon
        .wait("presence.changed", |params| {
            params["entityId"] == bot && params["state"] == "idle"
        })
        .await;
    // The denial belongs to the private tool journal. Public history can
    // include its safe summary, but must never expose the execution record.
    let logical = anchor_main(home.path(), &bot);
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let records = logical_fixture::private_records(home.path(), &logical);
            if records.iter().any(|row| {
                row["kind"] == "direct_tool_step" && row.to_string().contains("destructive_command")
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("missing governed destructive command denial");
    let conversation = daemon
        .rpc("project.bot.readConversation", json!({"workspaceId":bot}))
        .await;
    assert!(!conversation.to_string().contains("direct_tool_step"));
    let refused = daemon.rpc("vault.rules.upsert",json!({"operationId":"delete-for-ever","rule":{"botScope":{"kind":"bot","botId":bot},"capability":"local.shell.exec","scopeConstraint":{"kind":"exact_path","path":sentinel.canonicalize().unwrap()},"decision":"allow_always"}})).await;
    assert_eq!(refused["code"], "PERSISTENT_RULE_NOT_ALLOWED");
    assert_eq!(fs::read_to_string(sentinel).unwrap(), "approved content");
    daemon.shutdown().await;
}

#[tokio::test]
async fn phase1a_daemon_reports_model_preparation_blocked_without_completion() {
    let home = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_committed_task_repo(repo.path());
    let unavailable: ModelLoader = Arc::new(|_, _, _, _, _| {
        Box::pin(async {
            Err(peer_core_rpc::RpcError::internal_error(
                "Test model unavailable",
            ))
        })
    });
    let mut daemon = WorkspaceDaemon::start(home.path(), Some(unavailable)).await;
    let bot = daemon.create_bot(repo.path(), "Blocked Bot").await;
    daemon.start_host().await;
    daemon.submit(&bot, "unavailable-model").await;
    daemon
        .wait("presence.changed", |params| {
            params["entityId"] == bot && params["state"] == "blocked"
        })
        .await;
    let snapshot = daemon.presence(&bot).await;
    assert_eq!(snapshot["snapshots"][0]["state"], "blocked");
    assert!(snapshot["snapshots"][0].get("completionId").is_none());
    assert_eq!(snapshot["snapshots"][0]["pendingApprovalCount"], 0);
    daemon.shutdown().await;
}

#[path = "phase1b_workspace.rs"]
mod phase1b_workspace;

#[tokio::test]
#[ignore = "requires a host with an available managed Chromium target"]
async fn browser_direct_approval_shows_only_the_live_reviewed_origin() {
    const PRIVATE: &str = "fixture-private-navigation-parameter";
    let home = tempfile::tempdir().unwrap();
    let checkout = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let model = tokio::spawn(async move {
        for first in [true, false] {
            let (mut socket, request, body) = accept_foreground_model_request(&listener).await;
            assert!(!request.contains(PRIVATE));
            let reply = if first {
                assert!(
                    body["tools"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|tool| tool["function"]["name"] == "browser_navigate")
                );
                let args = json!({"url":format!("https://primary.example.test/path?code={PRIVATE}"),
                    "profileId":"managed-0123456789abcdef","relatedOrigins":[{"origin":"https://child.example.test"}]});
                sse_tool_call_response("browser-review", "browser_navigate", &args.to_string())
            } else {
                sse_text_response("The additional origin was declined.")
            };
            write_sse_reply(&mut socket, &reply).await;
        }
    });
    let (mut client, handle) =
        spawn_live_server(home.path(), Some(make_test_loader(endpoint))).await;
    let created = client
        .call(
            "project.bot.create",
            json!({"path":checkout.path(),"name":"Browser review","startFamiliarize":false}),
        )
        .await;
    let ws = created["profile"]["workspaceId"].as_str().unwrap();
    let conversation = created["profile"]["agentConversationId"].as_str().unwrap();
    client
        .call("project.bot.hostConfigure", json!({"enabled":true}))
        .await;
    let submitted = client.call("project.bot.submitInput", json!({"workspaceId":ws,"inputId":"browser-review-turn","surface":"desktop","text":"Review the browser navigation."})).await;
    assert_eq!(submitted["ok"], true, "{submitted}");
    let first = direct_approval_card(&mut client, ws, conversation).await;
    let review: Value = serde_json::from_str(first["approvalReview"].as_str().unwrap()).unwrap();
    assert_eq!(review["tool"], "browser_navigate");
    assert_eq!(
        review["arguments"]["origin"],
        "https://primary.example.test"
    );
    assert!(!first.to_string().contains("child.example.test"));
    assert!(!first.to_string().contains(PRIVATE));
    let decided = client.call("project.bot.decideApproval",json!({"workspaceId":ws,"approvalId":first["refs"]["approvalId"],"decision":"approve","duration":"once"})).await;
    assert_eq!(decided["approval"]["state"], "approved", "{decided}");
    let second = direct_approval_card(&mut client, ws, conversation).await;
    let id = &second["refs"]["approvalId"];
    assert_ne!(&first["refs"]["approvalId"], id);
    assert_eq!(first["refs"]["toolCallId"], second["refs"]["toolCallId"]);
    let review: Value = serde_json::from_str(second["approvalReview"].as_str().unwrap()).unwrap();
    assert_eq!(
        review["arguments"]["origin"],
        "https://child.example.test:443"
    );
    assert!(!second.to_string().contains("primary.example.test"));
    let path = home
        .path()
        .join("project-runtime")
        .join(ws)
        .join("approvals.jsonl");
    let original = fs::read_to_string(&path).unwrap();
    for expired in [false, true] {
        let mut rows: Vec<Value> = original
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let row = rows
            .iter_mut()
            .find(|row| &row["approvalId"] == id)
            .unwrap();
        if expired {
            row["deadlineAt"] = json!("2001-01-01T00:00:00Z");
        } else {
            row["approvalScope"]["browserOrigin"]["host"] = json!("other.example.test");
            row["argsDigest"] = json!(
                peer_protocol::approval_args_digest(
                    &json!({"scope":row["approvalScope"],"operation":row["operationArgsDigest"]})
                )
                .unwrap()
            );
        }
        let modified = rows
            .iter()
            .map(|row| format!("{row}\n"))
            .collect::<String>();
        fs::write(&path, modified).unwrap();
        let listed = client
            .call(
                "project.bot.listApprovals",
                json!({"workspaceId":ws,"conversationId":conversation,"directTurn":true}),
            )
            .await;
        assert!(
            listed["directCards"]
                .as_array()
                .unwrap()
                .iter()
                .all(|card| &card["refs"]["approvalId"] != id)
        );
        fs::write(&path, &original).unwrap();
    }
    let decided = client
        .call(
            "project.bot.decideApproval",
            json!({"workspaceId":ws,"approvalId":id,"decision":"deny","duration":"denied"}),
        )
        .await;
    assert_eq!(decided["approval"]["state"], "denied", "{decided}");
    tokio::time::timeout(Duration::from_secs(12), model)
        .await
        .unwrap()
        .unwrap();
    assert_data_home_has_no_secret(home.path(), PRIVATE.as_bytes());
    drop(client);
    handle.abort();
}

#[cfg(unix)]
#[path = "browser_soak.rs"]
mod browser_soak;

#[path = "adr151.rs"]
mod adr151;

#[path = "adr152_artifact_scope.rs"]
mod adr152_artifact_scope;
