fn main_id(home: &std::path::Path, workspace: &str) -> String {
    let profile = peer_project_agent::BotProfileStore::new(home)
        .read(workspace)
        .unwrap();
    peer_store::matter::v10::MatterKernelV10::open_live(home)
        .unwrap()
        .logical_for_bot(workspace, &profile.registration_id.unwrap())
        .unwrap()
        .unwrap()
}
use super::*;

#[tokio::test]
async fn phase1b_daemon_saves_reviewed_skill_prompt() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    init_committed_task_repo(project.path());
    let model = WorkspaceModel::start().await;
    let mut daemon =
        WorkspaceDaemon::start(home.path(), Some(make_test_loader(model.endpoint.clone()))).await;
    let bot = daemon.create_bot(project.path(), "Prompt Skill Bot").await;
    daemon.start_host().await;
    let input = "save-reviewed-prompt";
    daemon.submit(&bot, input).await;
    daemon
        .wait("presence.changed", |params| {
            params["entityId"] == bot && params["state"] == "done_recent"
        })
        .await;
    let conversation_id = main_id(home.path(), &bot);
    let source = json!({"conversationId": conversation_id, "messageId": crate::logical_fixture::admitted_anchor(home.path(),&conversation_id,input)});

    let mut request = json!({
        "destination": {"scope":"workspace","workspaceId":bot},
        "operationId": "save-reviewed-workspace",
        "name": "Write-Summary",
        "description": "Summarize the work: capture decisions and outcomes.",
        "prompt": "Write a short summary of changes and cite verified evidence.",
        "source": source,
    });
    let receipt = daemon
        .rpc("classic.skills.saveFromPrompt", request.clone())
        .await;
    assert_eq!(receipt["ok"], true, "{receipt}");
    assert_eq!(receipt["skillId"], "write-summary");
    assert_eq!(
        daemon
            .rpc("classic.skills.saveFromPrompt", request.clone())
            .await,
        receipt
    );
    let published =
        fs::read_to_string(project.path().join("skills/write-summary/SKILL.md")).unwrap();
    assert!(published.contains(&conversation_id));
    assert!(published.contains("Write a short summary of changes and cite verified evidence."));
    assert!(!published.contains("Please handle this test request"));
    request["prompt"] = json!("Changed without a fresh operation.");
    assert_eq!(
        daemon
            .rpc("classic.skills.saveFromPrompt", request.clone())
            .await["code"],
        "OPERATION_ID_CONFLICT"
    );

    request["destination"] = json!({"scope":"global"});
    request["operationId"] = json!("save-reviewed-global");
    assert_eq!(
        daemon
            .rpc("classic.skills.saveFromPrompt", request.clone())
            .await["ok"],
        true
    );
    let listed = daemon.rpc("classic.skills.list", json!({})).await;
    assert_eq!(listed[0]["skillId"], "write-summary");
    assert_eq!(listed[0]["source"], "conversation-prompt");
    assert_eq!(listed[0]["scope"], "global");

    request["name"] = json!("../outside");
    assert_eq!(
        daemon
            .rpc("classic.skills.saveFromPrompt", request.clone())
            .await["code"],
        "INVALID_SKILL"
    );
    assert!(!home.path().join("outside").exists());
    request["name"] = json!("secret-rejected");
    let fake_key = ["sk", "-", "SampleKeyOnly00000000000000"].concat();
    request["prompt"] = json!(fake_key);
    let rejected = daemon.rpc("classic.skills.saveFromPrompt", request).await;
    assert_eq!(rejected["code"], "SKILL_SECRET_REJECTED");
    assert_eq!(rejected["field"], "prompt");
    assert!(!rejected.to_string().contains(&fake_key));
    assert_data_home_has_no_secret(home.path(), fake_key.as_bytes());
    assert_data_home_has_no_secret(project.path(), fake_key.as_bytes());
    assert!(!home.path().join("skills/secret-rejected").exists());
    daemon.shutdown().await;
}

#[tokio::test]
async fn phase1b_daemon_routine_runs_and_legacy_cutover() {
    use chrono::{SecondsFormat, TimeDelta, Utc};
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    init_committed_task_repo(project.path());
    let model = WorkspaceModel::start().await;
    let legacy = home.path().join("automations");
    fs::create_dir_all(legacy.join("runs")).unwrap();
    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let missed = (Utc::now() - TimeDelta::minutes(5)).to_rfc3339_opts(SecondsFormat::Millis, true);
    fs::write(legacy.join("definitions.json"), json!({
        "schemaVersion":1,"definitions":[{
            "automationId":"legacy-daily","version":1,"name":"Old daily","prompt":"Legacy report",
            "workspacePath":project.path(),"schedule":{"kind":"daily","hour":9,"minute":30,"timezone":"Asia/Shanghai"},
            "grant":{"preset":"work_in_workspace","allowedCapabilityIds":["local.file.read"],"askCapabilityIds":[],"blockedCapabilityIds":[],
                "workspacePath":project.path(),"confirmedAt":now,"version":1},
            "notifications":{"needsAttention":"badge_only","failed":false,"succeeded":false},
            "budget":{"timeoutMs":60000},"missedRunPolicy":"run_latest","overlapPolicy":"queue_latest","status":"active",
            "consecutiveFailures":0,"createdAt":now,"updatedAt":now,
        },{
            "automationId":"legacy-safe","version":1,"name":"Old safe once","prompt":"LEGACY-SAFE-ONCE",
            "workspacePath":project.path(),"schedule":{"kind":"once","onceAt":missed,"timezone":"Asia/Shanghai"},
            "grant":{"preset":"observe","allowedCapabilityIds":["local.file.read"],"askCapabilityIds":[],"blockedCapabilityIds":[],
                "workspacePath":project.path(),"confirmedAt":now,"version":1},
            "notifications":{"needsAttention":"badge_only","failed":false,"succeeded":false},
            "budget":{"timeoutMs":60000},"missedRunPolicy":"run_latest","overlapPolicy":"queue_latest","status":"active",
            "consecutiveFailures":0,"createdAt":now,"updatedAt":now,
        }],
    }).to_string()).unwrap();
    fs::write(
        legacy.join("runtime.json"),
        json!({
            "schemaVersion":1,"runtime":{"globallyPaused":false,"activeRunIds":[],"updatedAt":now},
        })
        .to_string(),
    )
    .unwrap();
    fs::write(legacy.join("runs/_legacy-run.json"), json!({
        "schemaVersion":1,"run":{"runId":"_legacy-run","automationId":"legacy-daily","idempotencyKey":"legacy:first",
            "status":"succeeded","scheduledAt":now,"createdAt":now,"snapshot":{"definitionVersion":1},"sourceRunId":"predecessor",
            "receipt":{"summary":"Original report"}},
    }).to_string()).unwrap();
    let mut daemon =
        WorkspaceDaemon::start(home.path(), Some(make_test_loader(model.endpoint.clone()))).await;
    let bot = daemon.create_bot(project.path(), "Routine Bot").await;
    let listed = daemon.rpc("routine.list", json!({})).await;
    assert_eq!(
        listed["items"][0]["diagnostic"], "LEGACY_WRITER_CUTOVER_REQUIRED",
        "{listed}"
    );
    assert_eq!(listed["items"][0]["enabled"], false);
    let native = daemon.rpc("routine.create", json!({
        "operationId":"native-before-cutover","definition":{"name":"Native before cutover","prompt":"NATIVE-BEFORE-CUTOVER",
            "trigger":{"kind":"manual"},"targetKind":"bot","targetId":bot,"outputMode":"chat_only",
            "enabled":true,"misfirePolicy":"skip_to_next"},
    })).await;
    let native_id = native["routine"]["id"].as_str().unwrap();
    let started = daemon
        .rpc(
            "routine.run_now",
            json!({
                "routineId":native_id,"operationId":"run-before-cutover","expectedRevision":1,
            }),
        )
        .await;
    assert_eq!(started["ok"], true, "{started}");
    let until = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let runs = daemon
            .rpc("routine.runs", json!({"routineId":native_id}))
            .await;
        if runs["items"][0]["status"] == "succeeded" {
            break;
        }
        assert!(tokio::time::Instant::now() < until, "{runs}");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(model.requests.lock().await.len(), 1);
    assert_eq!(
        daemon
            .rpc(
                "routine.cutover_legacy",
                json!({"mode":"offline","confirmed":false})
            )
            .await["code"],
        "LEGACY_CUTOVER_CONFIRMATION_REQUIRED"
    );
    let cutover = daemon
        .rpc(
            "routine.cutover_legacy",
            json!({"mode":"offline","confirmed":true}),
        )
        .await;
    assert_eq!(cutover["state"], "complete", "{cutover}");
    assert_eq!(cutover["runs"], 1);
    assert_eq!(cutover["globallyPaused"], false);
    let fence: Value =
        serde_json::from_slice(&fs::read(legacy.join("definitions.json")).unwrap()).unwrap();
    assert_eq!(fence["schemaVersion"], 2);
    assert_eq!(fence["minimumWriterVersion"], 2);
    let state: Value =
        serde_json::from_slice(&fs::read(legacy.join("runtime.json")).unwrap()).unwrap();
    assert_eq!(state["runtime"]["globallyPaused"], true);
    let history = daemon
        .rpc("routine.runs", json!({"routineId":"legacy-daily"}))
        .await;
    let exact = daemon
        .rpc("routine.get_run", json!({"runId":"_legacy-run"}))
        .await;
    assert_eq!(exact["ok"], true, "{exact}");
    assert_eq!(exact["item"], history["items"][0]);
    assert_eq!(exact["item"]["snapshot"]["definitionVersion"], 1);
    assert_eq!(
        daemon
            .rpc("routine.get_run", json!({"runId":"missing"}))
            .await["code"],
        "NOT_FOUND"
    );
    assert_eq!(history["items"][0]["summary"], "Original report");
    assert_eq!(history["items"][0]["retryOf"], "predecessor");
    assert_eq!(
        daemon
            .rpc(
                "routine.cutover_legacy",
                json!({"mode":"offline","confirmed":true})
            )
            .await,
        cutover
    );
    let listed = daemon.rpc("routine.list", json!({})).await;
    let mapped = listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "legacy-daily")
        .unwrap();
    assert_eq!(mapped["trigger"]["timezone"], "Asia/Shanghai");
    assert_eq!(mapped["misfirePolicy"], "run_once_coalesced");
    assert_eq!(mapped["diagnostic"], "LEGACY_GRANT_REVIEW_REQUIRED");
    let until = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let runs = daemon
            .rpc("routine.runs", json!({"routineId":"legacy-safe"}))
            .await;
        if runs["items"][0]["status"] == "succeeded" {
            assert_eq!(runs["items"].as_array().unwrap().len(), 1);
            break;
        }
        assert!(tokio::time::Instant::now() < until, "{runs}");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let calls = model.requests.lock().await;
    assert_eq!(calls.len(), 2);
    assert!(calls[1].to_string().contains("LEGACY-SAFE-ONCE"));
    assert!(!calls[1]["tools"].to_string().contains("\"bash\""));
    drop(calls);

    let anchor =
        (Utc::now() + TimeDelta::milliseconds(500)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let create = daemon.rpc("routine.create", json!({
        "operationId":"create-interval","definition":{"name":"Interval report","prompt":"Provide INTERVAL-REPORT",
            "targetKind":"bot","targetId":bot,"trigger":{"kind":"interval_secs","seconds":60,"anchorAt":anchor},
            "outputMode":"chat_only","enabled":true,"misfirePolicy":"run_once_coalesced"},
    })).await;
    assert_eq!(create["ok"], true, "{create}");
    let routine = create["routine"]["id"].as_str().unwrap();
    daemon
        .wait("routine.changed", |params| params["routineId"] == routine)
        .await;
    let until = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let runs = daemon
            .rpc("routine.runs", json!({"routineId":routine}))
            .await;
        if runs["items"][0]["status"] == "succeeded" {
            break;
        }
        assert!(tokio::time::Instant::now() < until, "{runs}");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let run_request =
        json!({"routineId":routine,"operationId":"manual-repeat","expectedRevision":1});
    let manual = daemon.rpc("routine.run_now", run_request.clone()).await;
    assert_eq!(manual["ok"], true, "{manual}");
    assert_eq!(daemon.rpc("routine.run_now", run_request).await, manual);
    let until = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let runs = daemon
            .rpc("routine.runs", json!({"routineId":routine}))
            .await;
        if runs["items"][0]["status"] == "succeeded" {
            assert_eq!(runs["items"].as_array().unwrap().len(), 2);
            assert_eq!(runs["items"][0]["id"], manual["runId"]);
            break;
        }
        assert!(tokio::time::Instant::now() < until, "{runs}");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(
        model
            .requests
            .lock()
            .await
            .iter()
            .any(|request| request.to_string().contains("INTERVAL-REPORT"))
    );
    daemon.shutdown().await;
}

#[tokio::test]
async fn phase1b_daemon_group_conversation_routes_committed_messages() {
    let home = TempDir::new().unwrap();
    let first = TempDir::new().unwrap();
    let second = TempDir::new().unwrap();
    init_committed_task_repo(first.path());
    init_committed_task_repo(second.path());
    let model = WorkspaceModel::start().await;
    let mut daemon =
        WorkspaceDaemon::start(home.path(), Some(make_test_loader(model.endpoint.clone()))).await;
    let first = daemon.create_bot(first.path(), "Group Alpha").await;
    let second = daemon.create_bot(second.path(), "Group Beta").await;
    let invalid = daemon
        .rpc(
            "group.chat.create",
            json!({
                "operationId":"too-few","title":"Small group","memberBotIds":[first],
            }),
        )
        .await;
    assert_eq!(invalid["code"], "GROUP_MEMBER_COUNT");
    let duplicate = daemon
        .rpc(
            "group.chat.create",
            json!({
                "operationId":"duplicate","title":"Same Bot twice","memberBotIds":[first, first],
            }),
        )
        .await;
    assert_eq!(duplicate["code"], "INVALID_GROUP_MEMBERS");
    let group = daemon
        .rpc(
            "group.chat.create",
            json!({
                "operationId":"group-create","title":"Engineering","memberBotIds":[first,second],
            }),
        )
        .await;
    let group_id = group["meta"]["id"].as_str().unwrap();
    model.responses.lock().await.extend([
        sse_text_response("Committed first speaker statement."),
        sse_text_response("Committed second speaker statement."),
    ]);
    let input = json!({
        "groupChatId":group_id,"operationId":"mention-send","inputId":"group-input",
        "text":"@Alpha @Beta Give feedback.",
        "mentions":[{"botId":first,"start":0,"end":6},{"botId":second,"start":7,"end":12}],
    });
    let receipt = daemon.rpc("group.chat.send", input.clone()).await;
    assert_eq!(receipt["status"], "accepted", "{receipt}");
    assert_eq!(daemon.rpc("group.chat.send", input).await, receipt);
    let until = tokio::time::Instant::now() + Duration::from_secs(12);
    let window =
        loop {
            let page = daemon
                .rpc("group.chat.window", json!({"groupChatId":group_id}))
                .await;
            if page["events"].as_array().unwrap().iter().any(|event| {
                event["type"] == "turn_state" && event["payload"]["state"] == "completed"
            }) {
                break page;
            }
            assert!(tokio::time::Instant::now() < until, "{page}");
            tokio::time::sleep(Duration::from_millis(30)).await;
        };
    let speakers = window["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["type"] == "bot_message")
        .map(|event| event["authorBotId"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(speakers, [first.as_str(), second.as_str()]);
    let requests = model.requests.lock().await;
    assert_eq!(requests.len(), 2);
    assert!(
        requests[1]
            .to_string()
            .contains("[Speaker: Group Alpha] Committed first speaker statement.")
    );
    drop(requests);
    let cleared = daemon
        .rpc(
            "group.chat.newConversation",
            json!({
                "groupChatId":group_id,"expectedRevision":1,"operationId":"group-boundary",
            }),
        )
        .await;
    assert!(cleared["boundaryId"].is_string(), "{cleared}");
    let window = daemon
        .rpc("group.chat.window", json!({"groupChatId":group_id}))
        .await;
    assert!(
        window
            .to_string()
            .contains("Committed first speaker statement.")
    );
    daemon.shutdown().await;
}

async fn wait_scoped_approval(
    daemon: &mut WorkspaceDaemon,
    workspace: &str,
    conversation: &str,
) -> Value {
    let until = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        let cards = daemon
            .rpc(
                "project.bot.listApprovals",
                json!({
                    "workspaceId":workspace,"conversationId":conversation,"directTurn":true,
                }),
            )
            .await;
        if let Some(card) = cards["directCards"].as_array().and_then(|cards| {
            cards.iter().find(|card| {
                card["allowedDecisions"]
                    .as_array()
                    .is_some_and(|decisions| {
                        decisions.iter().any(|decision| decision == "allow_once")
                    })
            })
        }) {
            return card.clone();
        }
        assert!(tokio::time::Instant::now() < until, "{cards}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn approve_scoped(
    daemon: &mut WorkspaceDaemon,
    workspace: &str,
    card: &Value,
    operation: &str,
) {
    let result = daemon.rpc("project.bot.decideApproval", json!({
        "workspaceId":workspace,"approvalId":card["refs"]["approvalId"],"decision":"allow_once",
        "operationId":operation,"expectedPolicyRevision":card["policyRevision"],
    })).await;
    assert_eq!(result["ok"], true, "{result}");
}

#[tokio::test]
async fn phase1b_daemon_routine_waits_for_page_and_shell_approval() {
    let home = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_committed_task_repo(repo.path());
    let model = WorkspaceModel::start().await;
    let mut daemon =
        WorkspaceDaemon::start(home.path(), Some(make_test_loader(model.endpoint.clone()))).await;
    let bot = daemon.create_bot(repo.path(), "Approval Routine").await;
    let page = daemon
        .rpc(
            "page.create",
            json!({
                "ownerBotId":bot,"title":"Morning report","content":"Before approved update",
                "format":"markdown","operationId":"routine-report",
            }),
        )
        .await;
    let page_id = page["record"]["id"].as_str().unwrap();
    let pinned = daemon.rpc("page.pin", json!({
        "pageId":page_id,"expectedRevision":0,"operationId":"pin-morning-report","pinned":true,
    })).await;
    assert_eq!(pinned["ok"], true, "{pinned}");
    for (label, mode) in [
        ("page-update", "update_page"),
        ("page-conflict", "update_page"),
        ("shell", "chat_only"),
        ("quiet", "silent_on_no_reply"),
    ] {
        let expected = if label == "page-conflict" { 2 } else { 1 };
        if mode == "update_page" {
            model
                .tool(
                    "refresh-morning",
                    "update_page",
                    json!({
                        "pageId":page_id,"expectedRevision":expected,"patch":{"content":"Approved update"},
                    }),
                )
                .await;
        } else if label == "shell" {
            model
                .tool(
                    "create-sentinel",
                    "bash",
                    json!({
                        "command":"printf 'approved' > authorized-routine-sentinel.txt",
                    }),
                )
                .await;
        } else {
            model
                .responses
                .lock()
                .await
                .push_back(sse_text_response("NO_REPLY"));
        }
        let routine = daemon.rpc("routine.create", json!({
            "operationId":format!("routine-{label}"),"definition":{"name":label,"prompt":"Perform the prescribed approved action.",
                "targetKind":"bot","targetId":bot,"trigger":{"kind":"manual"},"outputMode":mode,
                "targetPageId":if mode == "update_page" { Some(page_id) } else { None },
                "enabled":true,"misfirePolicy":"skip_to_next"},
        })).await;
        assert_eq!(routine["ok"], true, "{routine}");
        let id = routine["routine"]["id"].as_str().unwrap();
        let queued = daemon
            .rpc(
                "routine.run_now",
                json!({
                    "routineId":id,"expectedRevision":1,"operationId":format!("run-{label}"),
                }),
            )
            .await;
        assert_eq!(queued["ok"], true, "{queued}");
        let until = tokio::time::Instant::now() + Duration::from_secs(8);
        if label == "quiet" {
            loop {
                let result = daemon.rpc("routine.runs", json!({"routineId":id})).await;
                if result["items"][0]["status"] == "succeeded" {
                    assert_eq!(result["items"][0]["messageId"], Value::Null);
                    assert_eq!(result["items"][0]["summary"], Value::Null);
                    break;
                }
                assert!(tokio::time::Instant::now() < until, "{result}");
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            continue;
        }
        let run = loop {
            let result = daemon.rpc("routine.runs", json!({"routineId":id})).await;
            if result["items"][0]["status"] == "waiting_permission" {
                break result["items"][0].clone();
            }
            assert!(tokio::time::Instant::now() < until, "{result}");
            tokio::time::sleep(Duration::from_millis(25)).await;
        };
        let card =
            wait_scoped_approval(&mut daemon, &bot, run["conversationId"].as_str().unwrap()).await;
        assert_eq!(card["refs"]["approvalId"], run["approvalId"]);
        if mode == "update_page" {
            assert_eq!(
                daemon.rpc("page.get", json!({"pageId":page_id})).await["record"]["revision"],
                expected
            );
            if label == "page-conflict" {
                let update = daemon.rpc("page.update", json!({
                    "pageId":page_id,"expectedRevision":expected,"operationId":"concurrent-report-edit",
                    "patch":{"content":"Keep the concurrent user edit"},
                })).await;
                assert_eq!(update["record"]["revision"], 3, "{update}");
            }
        } else {
            assert!(!repo.path().join("authorized-routine-sentinel.txt").exists());
            assert_eq!(card["allowedDecisions"], json!(["allow_once", "deny"]));
            let presence = daemon.presence(&bot).await;
            assert_eq!(presence["snapshots"][0]["state"], "needs_you", "{presence}");
        }
        approve_scoped(&mut daemon, &bot, &card, &format!("approval-{label}")).await;
        let until = tokio::time::Instant::now() + Duration::from_secs(8);
        loop {
            let result = daemon.rpc("routine.runs", json!({"routineId":id})).await;
            if label == "page-conflict" && result["items"][0]["status"] == "blocked" {
                assert_eq!(
                    result["items"][0]["reason"],
                    "ROUTINE_PAGE_UPDATE_RETRY_REQUIRED"
                );
                assert_eq!(result["items"][0]["pageId"], Value::Null);
                break;
            }
            if label != "page-conflict" && result["items"][0]["status"] == "succeeded" {
                if mode == "update_page" {
                    assert_eq!(result["items"][0]["pageRevision"], 2);
                    daemon
                        .wait("page.updated", |params| {
                            params["pageId"] == page_id && params["revision"] == 2
                        })
                        .await;
                }
                break;
            }
            assert!(tokio::time::Instant::now() < until, "{result}");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
    assert_eq!(
        wait_page(&mut daemon, page_id, 3).await["content"],
        "Keep the concurrent user edit"
    );
    assert_eq!(
        fs::read_to_string(repo.path().join("authorized-routine-sentinel.txt")).unwrap(),
        "approved"
    );
    daemon.shutdown().await;
}

#[tokio::test]
async fn phase1b_daemon_group_approval_matter_and_pins() {
    let home = TempDir::new().unwrap();
    let first = TempDir::new().unwrap();
    let second = TempDir::new().unwrap();
    init_committed_task_repo(first.path());
    init_committed_task_repo(second.path());
    let model = WorkspaceModel::start().await;
    let mut daemon =
        WorkspaceDaemon::start(home.path(), Some(make_test_loader(model.endpoint.clone()))).await;
    let bot = daemon.create_bot(first.path(), "Group Writer").await;
    let observer = daemon.create_bot(second.path(), "Group Observer").await;
    let group = daemon.rpc("group.chat.create", json!({
        "operationId":"workspace-group","title":"Approval group","memberBotIds":[bot,observer],
    })).await;
    let group_id = group["meta"]["id"].as_str().unwrap();
    let page = daemon
        .rpc(
            "page.create",
            json!({
                "ownerBotId":bot,"title":"Group Page","content":"Unapproved",
                "format":"markdown","operationId":"page-create-group",
            }),
        )
        .await;
    let page_id = page["record"]["id"].as_str().unwrap();
    let pin = daemon.rpc("page.pin", json!({
        "pageId":page_id,"groupChatId":group_id,"expectedRevision":1,"operationId":"group-pin","pinned":true,
    })).await;
    assert_eq!(pin["ok"], true, "{pin}");
    assert_eq!(
        daemon
            .rpc("group.chat.get", json!({"groupChatId":group_id}))
            .await["meta"]["pinnedPageIds"],
        json!([page_id])
    );
    model
        .tool(
            "group-page-update",
            "update_page",
            json!({
                "pageId":page_id,"expectedRevision":1,"patch":{"content":"Approved in group"},
            }),
        )
        .await;
    model
        .tool(
            "group-create-matter",
            "create_matter",
            json!({
                "brief":{"title":"Group investigation","goal":"Record verification work",
                    "constraints":[],"doneMeans":"Verify the report against a committed result."},
            }),
        )
        .await;
    let sent = daemon.rpc("group.chat.send", json!({
        "groupChatId":group_id,"inputId":"group-approval-input","operationId":"group-approval-send",
        "text":"Update the group Page and open a Matter for the verification work.",
    })).await;
    assert_eq!(sent["ok"], true, "{sent}");
    let until = tokio::time::Instant::now() + Duration::from_secs(8);
    let approval_ref = loop {
        let window = daemon
            .rpc("group.chat.window", json!({"groupChatId":group_id}))
            .await;
        if let Some(event) = window["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|event| event["type"] == "approval_ref")
        {
            break event.clone();
        }
        assert!(tokio::time::Instant::now() < until, "{window}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    assert_eq!(approval_ref["authorBotId"], bot);
    assert_eq!(approval_ref["turnId"], sent["turnId"]);
    // The group log and presence publish independently. Only tolerate the
    // preceding working snapshot within the original approval deadline.
    let presence = loop {
        let snapshot = daemon
            .rpc(
                "presence.snapshot",
                json!({"entityKind":"group","entityIds":[group_id]}),
            )
            .await;
        if snapshot["snapshots"][0]["state"] != "working" {
            break snapshot;
        }
        assert!(tokio::time::Instant::now() < until, "{snapshot}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    assert_eq!(presence["snapshots"][0]["state"], "needs_you", "{presence}");
    assert_eq!(presence["snapshots"][0]["pendingApprovalCount"], 1);
    let card = wait_scoped_approval(
        &mut daemon,
        &bot,
        approval_ref["payload"]["conversationId"].as_str().unwrap(),
    )
    .await;
    assert_eq!(
        card["refs"]["approvalId"],
        approval_ref["payload"]["approvalId"]
    );
    assert_eq!(
        daemon.rpc("page.get", json!({"pageId":page_id})).await["record"]["revision"],
        1
    );
    approve_scoped(&mut daemon, &bot, &card, "approve-group-page").await;
    assert_eq!(
        wait_page(&mut daemon, page_id, 2).await["content"],
        "Approved in group"
    );
    let until = tokio::time::Instant::now() + Duration::from_secs(10);
    let matter_id = loop {
        let window = daemon
            .rpc("group.chat.window", json!({"groupChatId":group_id}))
            .await;
        if let Some(event) = window["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|event| event["type"] == "matter_ref")
        {
            break event["payload"]["matterId"].as_str().unwrap().to_owned();
        }
        assert!(tokio::time::Instant::now() < until, "{window}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    let matter = daemon
        .rpc(
            "project.matter.get",
            json!({"workspaceId":bot,"matterId":matter_id}),
        )
        .await;
    assert_eq!(
        matter["matter"]["source"]["originKind"], "group_chat",
        "{matter}"
    );
    assert_eq!(matter["matter"]["source"]["originGroupChatId"], group_id);
    assert_eq!(
        matter["matter"]["source"]["originMessageId"],
        sent["messageId"]
    );
    wait_group_terminal(&mut daemon, group_id, &sent["turnId"]).await;
    daemon.start_host().await;
    model
        .tool(
            "ungrouped-approval",
            "bash",
            json!({"command":"printf test > ungrouped-approval-sentinel.txt"}),
        )
        .await;
    daemon.submit(&observer, "ungrouped-approval-input").await;
    let other_card = daemon.approval(&observer).await;
    assert!(other_card["refs"]["approvalId"].is_string(), "{other_card}");
    let presence = daemon
        .rpc(
            "presence.snapshot",
            json!({"entityKind":"group","entityIds":[group_id]}),
        )
        .await;
    assert_eq!(
        presence["snapshots"][0]["pendingApprovalCount"], 0,
        "{presence}"
    );
    assert_eq!(
        presence["snapshots"][0]["activeMatterCount"], 1,
        "{presence}"
    );
    assert_eq!(presence["snapshots"][0]["activeRunCount"], 0, "{presence}");
    let rejected = daemon.rpc("project.bot.decideApproval", json!({
        "workspaceId":observer,"approvalId":other_card["refs"]["approvalId"],"decision":"deny",
        "operationId":"deny-personal-approval","expectedPolicyRevision":other_card["policyRevision"],
    })).await;
    assert_eq!(rejected["ok"], true, "{rejected}");
    assert!(
        !second
            .path()
            .join("ungrouped-approval-sentinel.txt")
            .exists()
    );
    daemon.shutdown().await;
}

#[tokio::test]
async fn phase1b_daemon_group_loop_guard_and_queued_cancel() {
    let home = TempDir::new().unwrap();
    let first = TempDir::new().unwrap();
    let second = TempDir::new().unwrap();
    init_committed_task_repo(first.path());
    init_committed_task_repo(second.path());
    let model = WorkspaceModel::start().await;
    let mut daemon =
        WorkspaceDaemon::start(home.path(), Some(make_test_loader(model.endpoint.clone()))).await;
    let a = daemon.create_bot(first.path(), "Loop Alpha").await;
    let b = daemon.create_bot(second.path(), "Loop Beta").await;
    let group = daemon
        .rpc(
            "group.chat.create",
            json!({
                "operationId":"loop-group","title":"Loop and queue","memberBotIds":[a,b],
            }),
        )
        .await;
    let id = group["meta"]["id"].as_str().unwrap();
    for (index, target) in [&b, &a, &b, &a].into_iter().enumerate() {
        let reply = format!(
            "Public handoff {}.\n{}",
            index + 1,
            json!({
                "group_handoff":{"targetBotId":target,"reason":"Review the current output"},
            })
        );
        model
            .responses
            .lock()
            .await
            .push_back(sse_text_response(&reply));
    }
    let first = daemon.rpc("group.chat.send", json!({
        "operationId":"loop-start","groupChatId":id,"inputId":"loop-first","text":"Please take turns reporting.",
    })).await;
    assert_eq!(first["ok"], true, "{first}");
    let until = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let window = daemon
            .rpc("group.chat.window", json!({"groupChatId":id}))
            .await;
        if window["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["payload"]["code"] == "GROUP_CHAT_LOOP_GUARD")
        {
            break;
        }
        assert!(tokio::time::Instant::now() < until, "{window}");
        tokio::time::sleep(Duration::from_millis(70)).await;
    }
    assert_eq!(model.requests.lock().await.len(), 4);
    let until = tokio::time::Instant::now() + Duration::from_secs(4);
    while daemon
        .rpc("group.chat.get", json!({"groupChatId":id}))
        .await["turnId"]
        .is_string()
    {
        assert!(tokio::time::Instant::now() < until);
        tokio::time::sleep(Duration::from_millis(70)).await;
    }

    let inflight = daemon.rpc("group.chat.send", json!({
        "operationId":"cancel-start","groupChatId":id,"inputId":"cancel-first","text":"Reply to this active turn.",
    })).await;
    let turn = inflight["turnId"].as_str().unwrap();
    let mut request = json!({"operationId":"queued","groupChatId":id,"inputId":"queued","text":"Handle this independent message."});
    assert_eq!(
        daemon.rpc("group.chat.send", request.clone()).await["code"],
        "GROUP_TURN_IN_FLIGHT"
    );
    request["onBusy"] = json!("queue");
    assert_eq!(
        daemon.rpc("group.chat.send", request.clone()).await["status"],
        "queued"
    );
    request["operationId"] = json!("overflow");
    request["inputId"] = json!("overflow");
    assert_eq!(
        daemon.rpc("group.chat.send", request).await["code"],
        "GROUP_TURN_IN_FLIGHT"
    );
    assert_eq!(
        daemon
            .rpc(
                "group.chat.cancel",
                json!({"groupChatId":id,"turnId":turn,"scope":"turn"})
            )
            .await["ok"],
        true
    );
    let until = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        let page = daemon
            .rpc("group.chat.window", json!({"groupChatId":id}))
            .await;
        let events = page["events"].as_array().unwrap();
        if events.iter().any(|event| {
            event["type"] == "turn_state"
                && event["payload"]["state"] == "completed"
                && event["turnId"] != first["turnId"]
        }) {
            assert!(
                events.iter().any(
                    |event| event["turnId"] == turn && event["payload"]["state"] == "cancelled"
                )
            );
            break;
        }
        assert!(tokio::time::Instant::now() < until, "{page}");
        tokio::time::sleep(Duration::from_millis(70)).await;
    }
    let prior_calls = model.requests.lock().await.len();
    model.responses.lock().await.extend([
        sse_text_response("This cancelled speaker reply must never be published."),
        sse_text_response("The second speaker completed the same turn."),
    ]);
    let next = daemon.rpc("group.chat.send", json!({
        "groupChatId":id,"operationId":"cancel-only-speaker","inputId":"cancel-only-speaker",
        "text":"@A @B please report","mentions":[{"botId":a,"start":0,"end":2},{"botId":b,"start":3,"end":5}],
    })).await;
    assert_eq!(next["ok"], true, "{next}");
    let until = tokio::time::Instant::now() + Duration::from_secs(10);
    while model.requests.lock().await.len() == prior_calls {
        assert!(tokio::time::Instant::now() < until);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let cancelled = daemon
        .rpc(
            "group.chat.cancel",
            json!({
                "groupChatId":id,"turnId":next["turnId"],"scope":"current_speaker",
            }),
        )
        .await;
    assert_eq!(cancelled["ok"], true, "{cancelled}");
    wait_group_terminal(&mut daemon, id, &next["turnId"]).await;
    let window = daemon
        .rpc("group.chat.window", json!({"groupChatId":id}))
        .await;
    let events = window["events"].as_array().unwrap();
    assert!(
        events.iter().any(|event| event["turnId"] == next["turnId"]
            && event["authorBotId"] == b
            && event["payload"]["text"] == "The second speaker completed the same turn."),
        "{window}"
    );
    assert!(
        !events.iter().any(|event| event["turnId"] == next["turnId"]
            && event["type"] == "bot_message"
            && event["authorBotId"] == a),
        "{window}"
    );
    daemon.shutdown().await;
}

#[tokio::test]
async fn phase1b_daemon_group_memory_isolation_and_archived_members() {
    let home = TempDir::new().unwrap();
    let first = TempDir::new().unwrap();
    let second = TempDir::new().unwrap();
    init_committed_task_repo(first.path());
    init_committed_task_repo(second.path());
    let mut daemon = WorkspaceDaemon::start(home.path(), None).await;
    let a = daemon.create_bot(first.path(), "Private Alpha").await;
    let b = daemon.create_bot(second.path(), "Private Beta").await;
    let peer = daemon.rpc("project.bot.ensureGlobal", json!({})).await["workspaceId"]
        .as_str()
        .unwrap()
        .to_owned();
    daemon.shutdown().await;
    let memory = peer_project_agent::MemoryStore::new(home.path());
    for (bot, marker) in [(&a, "orchid-private-group"), (&b, "tulip-private-group")] {
        let text = format!("Project decision is {marker}.");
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
                topic_key: Some(marker),
                topic_value: Some(marker),
                file_anchors: None,
            })
            .unwrap();
    }
    peer_project_agent::memory::migration::migrate_rc46(home.path(), &|_| Ok(())).unwrap();
    for (bot, marker) in [(&a, "orchid-private-group"), (&b, "tulip-private-group")] {
        let path = home
            .path()
            .join("projects")
            .join(bot)
            .join("memory/MEMORY.md");
        assert!(fs::read_to_string(path).unwrap().contains(marker));
    }
    let model = WorkspaceModel::start().await;
    let mut daemon =
        WorkspaceDaemon::start(home.path(), Some(make_test_loader(model.endpoint.clone()))).await;
    assert_eq!(daemon.rpc("vault.global_rules.set", json!({
        "content":"Use HYACINTH-GROUP-PREFERENCE.","expectedRevision":"missing","operationId":"group-rule",
    })).await["ok"], true);
    let workspace = daemon.rpc("group.chat.create", json!({
        "operationId":"private-group","title":"Private boundaries","memberBotIds":[a,b,peer],
    })).await;
    assert_eq!(workspace["meta"]["coordinatorBotId"], peer);
    let id = workspace["meta"]["id"].as_str().unwrap();
    daemon.start_host().await;
    let attachment = daemon.rpc("project.bot.submitInput", json!({
        "workspaceId":a,"surface":"desktop","inputId":"group-attachment-source","text":"Keep this user attachment in its authorized project.",
        "attachments":[{"id":"project-upload","name":"private.txt","kind":"text","mimeType":"text/plain",
            "size":19,"text":"AUTHORIZED-PROJECT-ATTACHMENT"}],
    })).await;
    assert_eq!(attachment["ok"], true, "{attachment}");
    daemon
        .wait("presence.changed", |params| {
            params["entityId"] == a && params["state"] == "done_recent"
        })
        .await;
    model.requests.lock().await.clear();
    model.responses.lock().await.extend([
        sse_text_response("FIRST-GROUP-PUBLIC-REPLY"),
        sse_text_response("SECOND-GROUP-PUBLIC-REPLY"),
    ]);
    let received = daemon
        .rpc(
            "group.chat.send",
            json!({
                "groupChatId":id,"operationId":"initial-private-group","inputId":"private-group-in",
                "text":"@A @B Summarize INITIAL-GROUP-TOPIC",
                "mentions":[{"botId":a,"start":0,"end":2},{"botId":b,"start":3,"end":5}],
                "attachments":[{"workspaceId":a,"messageId":crate::logical_fixture::admitted_anchor(home.path(),&main_id(home.path(),&a),"group-attachment-source"),"attachmentId":"project-upload"}],
            }),
        )
        .await;
    assert_eq!(received["ok"], true, "{received}");
    wait_group_terminal(&mut daemon, id, &received["turnId"]).await;
    let captured = model.requests.lock().await;
    assert_eq!(captured.len(), 2);
    let alpha = captured[0].to_string();
    let beta = captured[1].to_string();
    assert!(alpha.contains("orchid-private-group"));
    assert!(alpha.contains("AUTHORIZED-PROJECT-ATTACHMENT"));
    assert!(!beta.contains("AUTHORIZED-PROJECT-ATTACHMENT"));
    assert!(!alpha.contains("tulip-private-group"));
    assert!(beta.contains("tulip-private-group"));
    assert!(!beta.contains("orchid-private-group"));
    assert!(
        alpha.contains("HYACINTH-GROUP-PREFERENCE") && beta.contains("HYACINTH-GROUP-PREFERENCE")
    );
    drop(captured);

    let preferences = daemon
        .rpc("project.bot.globalPreferences.get", json!({}))
        .await;
    let hidden = daemon
        .rpc(
            "project.bot.globalPreferences.update",
            json!({
                "visible":false,"expectedRevision":preferences["revision"],
            }),
        )
        .await;
    assert_eq!(hidden["ok"], true, "{hidden}");
    let group = daemon
        .rpc("group.chat.get", json!({"groupChatId":id}))
        .await;
    assert_eq!(group["meta"]["memberBotIds"], json!([a, b]));
    assert_eq!(group["meta"]["coordinatorBotId"], a);
    let rejected = daemon
        .rpc(
            "group.chat.create",
            json!({
                "operationId":"hidden-group","title":"Hidden names","memberBotIds":[a,peer],
            }),
        )
        .await;
    assert_eq!(rejected["code"], "INVALID_GROUP_MEMBERS", "{rejected}");
    let archived = daemon
        .rpc("project.bot.delete", json!({"workspaceId":b}))
        .await;
    assert!(
        archived["archived"] == true || archived["ok"] == true,
        "{archived}"
    );
    let group = daemon
        .rpc("group.chat.get", json!({"groupChatId":id}))
        .await;
    assert_eq!(group["meta"]["memberBotIds"], json!([a]));
    let retained = daemon
        .rpc("group.chat.window", json!({"groupChatId":id}))
        .await;
    assert!(
        retained["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["authorBotId"] == b
                && event["payload"]["authorStatus"] == "archived_member"
                && event["payload"]["text"] == "SECOND-GROUP-PUBLIC-REPLY")
    );
    let inactive = daemon.rpc("group.chat.send", json!({
        "groupChatId":id,"operationId":"insufficient","inputId":"insufficient","text":"Try with one member",
    })).await;
    assert_eq!(inactive["code"], "GROUP_MEMBER_COUNT");
    let reenabled = daemon
        .rpc(
            "project.bot.globalPreferences.update",
            json!({
                "visible":true,"expectedRevision":hidden["revision"],
            }),
        )
        .await;
    assert_eq!(reenabled["ok"], true, "{reenabled}");
    let restored = daemon.rpc("group.chat.update", json!({
        "groupChatId":id,"operationId":"restore-group","expectedRevision":group["meta"]["revision"],
        "patch":{"memberBotIds":[a,peer],"coordinatorBotId":a},
    })).await;
    assert_eq!(restored["ok"], true, "{restored}");
    let boundary = daemon.rpc("group.chat.newConversation", json!({
        "groupChatId":id,"operationId":"memory-new-context","expectedRevision":restored["meta"]["revision"],
    })).await;
    assert_eq!(boundary["ok"], true, "{boundary}");
    let next = daemon.rpc("group.chat.send", json!({
        "groupChatId":id,"operationId":"after-boundary","inputId":"after-boundary","text":"AFTER-GROUP-BOUNDARY",
    })).await;
    wait_group_terminal(&mut daemon, id, &next["turnId"]).await;
    let last = model.requests.lock().await.last().unwrap().to_string();
    assert!(last.contains("AFTER-GROUP-BOUNDARY"));
    assert!(!last.contains("INITIAL-GROUP-TOPIC"));
    assert!(!last.contains("FIRST-GROUP-PUBLIC-REPLY"));
    assert!(
        daemon
            .rpc("group.chat.window", json!({"groupChatId":id}))
            .await
            .to_string()
            .contains("INITIAL-GROUP-TOPIC")
    );
    daemon.shutdown().await;
}

async fn wait_group_terminal(daemon: &mut WorkspaceDaemon, group: &str, turn: &Value) {
    let until = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let window = daemon
            .rpc("group.chat.window", json!({"groupChatId":group}))
            .await;
        if window["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["turnId"] == *turn && event["payload"]["state"] == "completed")
        {
            return;
        }
        assert!(tokio::time::Instant::now() < until, "{window}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn phase1b_daemon_coalesces_downtime_and_does_not_replay_on_restart() {
    use chrono::{DateTime, Utc};
    use std::sync::atomic::AtomicI64;
    let home = TempDir::new().unwrap();
    let repo_a = TempDir::new().unwrap();
    let repo_b = TempDir::new().unwrap();
    init_committed_task_repo(repo_a.path());
    init_committed_task_repo(repo_b.path());
    let model = WorkspaceModel::start().await;
    let base: DateTime<Utc> = "2026-03-08T06:58:00Z".parse().unwrap();
    let wall = Arc::new(AtomicI64::new(base.timestamp()));
    let mut config = CoreServerConfig::new("0.1.0-test", home.path().to_owned());
    config.model_loader = Some(make_test_loader(model.endpoint.clone()));
    config.routine_clock = Some(Arc::new({
        let wall = Arc::clone(&wall);
        move || DateTime::from_timestamp(wall.load(Ordering::SeqCst), 0).unwrap()
    }));
    let mut daemon = WorkspaceDaemon::start_config(config.clone()).await;
    let a = daemon.create_bot(repo_a.path(), "Cron Routine").await;
    let b = daemon.create_bot(repo_b.path(), "Skipped Routine").await;
    let create = |op: &str, bot: &str, trigger: Value, misfire: &str| {
        json!({
            "operationId":op,"definition":{"name":op,"prompt":op,"trigger":trigger,"targetKind":"bot","targetId":bot,
                "outputMode":"chat_only","enabled":true,"misfirePolicy":misfire},
        })
    };
    let cron = daemon
        .rpc(
            "routine.create",
            create(
                "CRON-AFTER-DST",
                &a,
                json!({"kind":"cron","expression":"0 3 * * *","timezone":"America/New_York"}),
                "run_once_coalesced",
            ),
        )
        .await;
    let interval = daemon
        .rpc(
            "routine.create",
            create(
                "SKIPPED-DOWNTIME",
                &b,
                json!({"kind":"interval_secs","seconds":60}),
                "skip_to_next",
            ),
        )
        .await;
    assert_eq!(cron["routine"]["nextRunAt"], "2026-03-08T07:00:00.000Z");
    let cron = cron["routine"]["id"].as_str().unwrap();
    let interval = interval["routine"]["id"].as_str().unwrap();
    daemon.shutdown().await;
    wall.fetch_add(3 * 24 * 60 * 60 + 9 * 60, Ordering::SeqCst);
    let mut daemon = WorkspaceDaemon::start_config(config.clone()).await;
    let until = tokio::time::Instant::now() + Duration::from_secs(12);
    loop {
        let runs = daemon.rpc("routine.runs", json!({"routineId":cron})).await;
        if runs["items"][0]["status"] == "succeeded" {
            assert_eq!(runs["items"].as_array().unwrap().len(), 1);
            assert_eq!(runs["items"][0]["scheduledFor"], "2026-03-11T07:00:00.000Z");
            break;
        }
        assert!(tokio::time::Instant::now() < until, "{runs}");
        tokio::time::sleep(Duration::from_millis(45)).await;
    }
    let skipped = daemon
        .rpc("routine.runs", json!({"routineId":interval}))
        .await;
    assert_eq!(skipped["items"].as_array().unwrap().len(), 1);
    assert_eq!(skipped["items"][0]["status"], "skipped");
    assert_eq!(skipped["items"][0]["reason"], "MISFIRE");
    daemon.shutdown().await;

    let mut daemon = WorkspaceDaemon::start_config(config).await;
    let rows = daemon.rpc("routine.runs", json!({"routineId":cron})).await;
    assert_eq!(rows["items"].as_array().unwrap().len(), 1);
    assert_eq!(model.requests.lock().await.len(), 1);
    daemon.shutdown().await;
}

#[tokio::test]
async fn phase1b_daemon_group_capacity_default_coordinator_and_hop_ceiling() {
    let home = TempDir::new().unwrap();
    let repos = (0..6).map(|_| TempDir::new().unwrap()).collect::<Vec<_>>();
    for repo in &repos {
        init_committed_task_repo(repo.path());
    }
    let model = WorkspaceModel::start().await;
    let mut daemon =
        WorkspaceDaemon::start(home.path(), Some(make_test_loader(model.endpoint.clone()))).await;
    let mut bots = Vec::new();
    for (index, repo) in repos.iter().enumerate() {
        bots.push(
            daemon
                .create_bot(repo.path(), &format!("Runner {index}"))
                .await,
        );
    }
    let mut seven = bots.clone();
    seven.push(bots[0].clone());
    let invalid = daemon
        .rpc(
            "group.chat.create",
            json!({
                "operationId":"seven","title":"Too many","memberBotIds":seven,
            }),
        )
        .await;
    assert_eq!(invalid["code"], "GROUP_MEMBER_COUNT");
    let group = daemon
        .rpc(
            "group.chat.create",
            json!({
                "operationId":"six","title":"Six runners","memberBotIds":bots,
            }),
        )
        .await;
    assert_eq!(
        group["meta"]["memberBotIds"].as_array().unwrap().len(),
        6,
        "{group}"
    );
    assert_eq!(group["meta"]["coordinatorBotId"], bots[0]);

    let hops = std::env::var("PEER_MAX_GROUP_AUTONOMOUS_HOPS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .map_or(6, |hops| hops.min(8));
    for index in 0..=hops {
        let handoff = json!({"group_handoff":{"targetBotId":bots[(index + 1) % 3],"reason":"Continue to the next colleague"}});
        model
            .responses
            .lock()
            .await
            .push_back(sse_text_response(&format!("Reply {index}\n{handoff}")));
    }
    let id = group["meta"]["id"].as_str().unwrap();
    let sent = daemon.rpc("group.chat.send", json!({
        "groupChatId":id,"operationId":"hop-ceiling","inputId":"hop-test","text":"Use the normal coordinator and bounded handoff.",
    })).await;
    let until = tokio::time::Instant::now() + Duration::from_secs(45);
    loop {
        let window = daemon
            .rpc("group.chat.window", json!({"groupChatId":id}))
            .await;
        let events = window["events"].as_array().unwrap();
        if events.iter().any(|event| {
            event["turnId"] == sent["turnId"] && event["payload"]["state"] == "completed"
        }) {
            assert!(
                events
                    .iter()
                    .any(|event| event["payload"]["code"] == "GROUP_CHAT_HOP_LIMIT"),
                "{window}"
            );
            let first = events
                .iter()
                .find(|event| event["type"] == "bot_message")
                .unwrap();
            assert_eq!(first["authorBotId"], bots[0]);
            break;
        }
        assert!(tokio::time::Instant::now() < until, "{window}");
        tokio::time::sleep(Duration::from_millis(90)).await;
    }
    assert_eq!(model.requests.lock().await.len(), hops + 1);
    daemon.shutdown().await;
}

#[tokio::test]
async fn phase1b_daemon_watch_is_read_only_in_routine_directory() {
    let home = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_committed_task_repo(repo.path());
    fs::write(repo.path().join("watched.txt"), "deterministic watch hash").unwrap();
    let model = WorkspaceModel::start().await;
    let mut daemon =
        WorkspaceDaemon::start(home.path(), Some(make_test_loader(model.endpoint.clone()))).await;
    let bot = daemon.create_bot(repo.path(), "Watch owner").await;
    daemon.start_host().await;
    model
        .tool(
            "watch-pack",
            "activate_skill_pack",
            json!({"packs":["objectives"]}),
        )
        .await;
    model.tool("watch-setup", "create_objective", json!({
        "title":"Watch local changes","outcome":"Notice changes in the tracked file","autonomy":"report_only","createdBy":"user_request",
        "watches":[{"watchId":"routine-projection-watch","kind":"schedule",
            "probe":{"type":"deterministic","check":"file_hash","spec":{"path":"watched.txt"}}}],
    })).await;
    daemon.submit(&bot, "install-watch").await;
    let until = tokio::time::Instant::now() + Duration::from_secs(12);
    let watch = loop {
        let result = daemon
            .rpc("routine.list", json!({"targetKind":"bot","targetId":bot}))
            .await;
        if let Some(watch) = result["items"].as_array().unwrap().iter().find(|item| {
            item["sourceKind"] == "project_watch" && item["cursor"]["lastDigest"].is_string()
        }) {
            break watch.clone();
        }
        assert!(tokio::time::Instant::now() < until, "{result}");
        tokio::time::sleep(Duration::from_millis(60)).await;
    };
    assert_eq!(watch["readOnly"], true);
    assert_eq!(
        watch["managementRef"]["watchId"],
        "routine-projection-watch"
    );
    let result = daemon.rpc("routine.run_now", json!({
        "routineId":watch["id"],"operationId":"do-not-double-run-watch","expectedRevision":1,
    })).await;
    assert_eq!(result["code"], "NOT_FOUND");
    daemon.shutdown().await;
}

#[tokio::test]
async fn phase1b_daemon_routine_failure_backoff_and_resume() {
    use chrono::{DateTime, Utc};
    use std::sync::atomic::AtomicI64;
    let home = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_committed_task_repo(repo.path());
    let model = WorkspaceModel::start().await;
    let body = r#"{"error":{"message":"Test model rejected this request","type":"invalid_request_error"}}"#;
    let failure = format!(
        "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    model
        .responses
        .lock()
        .await
        .extend([failure.clone(), failure.clone(), failure]);
    let wall = Arc::new(AtomicI64::new(1_800_000_000));
    let mut config = CoreServerConfig::new("0.1.0-test", home.path().to_owned());
    config.model_loader = Some(make_test_loader(model.endpoint.clone()));
    config.routine_clock = Some(Arc::new({
        let wall = Arc::clone(&wall);
        move || DateTime::<Utc>::from_timestamp(wall.load(Ordering::SeqCst), 0).unwrap()
    }));
    let mut daemon = WorkspaceDaemon::start_config(config).await;
    let bot = daemon.create_bot(repo.path(), "Routine Backoff").await;
    let created = daemon.rpc("routine.create", json!({
        "operationId":"backoff-routine","definition":{"name":"Backoff","prompt":"Test model availability.",
            "trigger":{"kind":"manual"},"targetKind":"bot","targetId":bot,"outputMode":"chat_only",
            "misfirePolicy":"skip_to_next","enabled":true},
    })).await;
    let id = created["routine"]["id"].as_str().unwrap();
    let mut revision = 1;
    for (index, backoff) in [60, 120, 240].into_iter().enumerate() {
        let run = daemon.rpc("routine.run_now", json!({
            "routineId":id,"operationId":format!("backoff-run-{index}"),"expectedRevision":revision,
        })).await;
        assert_eq!(run["ok"], true, "{run}");
        let until = tokio::time::Instant::now() + Duration::from_secs(12);
        loop {
            let reply = daemon.rpc("routine.list", json!({"targetId":bot})).await;
            let row = &reply["items"][0];
            if row["consecutiveFailures"] == index + 1 {
                assert_eq!(row["lastRunStatus"], "failed", "{reply}");
                assert_eq!(row["enabled"], index != 2, "{reply}");
                revision = row["revision"].as_u64().unwrap();
                if index == 2 {
                    assert_eq!(
                        row["lastRunSummary"],
                        "ROUTINE_AUTO_PAUSED_CONSECUTIVE_FAILURES"
                    );
                    let resumed = daemon.rpc("routine.toggle", json!({
                        "routineId":id,"operationId":"resume-backoff","expectedRevision":revision,"enabled":true,
                    })).await;
                    revision = resumed["routine"]["revision"].as_u64().unwrap();
                }
                break;
            }
            assert!(tokio::time::Instant::now() < until, "{reply}");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        wall.fetch_add(backoff - 1, Ordering::SeqCst);
        let blocked = daemon.rpc("routine.run_now", json!({
            "routineId":id,"operationId":format!("blocked-backoff-{index}"),"expectedRevision":revision,
        })).await;
        assert_eq!(blocked["code"], "ROUTINE_BACKOFF", "{blocked}");
        wall.fetch_add(1, Ordering::SeqCst);
    }
    let resumed = daemon
        .rpc(
            "routine.run_now",
            json!({
                "routineId":id,"operationId":"backoff-succeeded","expectedRevision":revision,
            }),
        )
        .await;
    assert_eq!(resumed["ok"], true, "{resumed}");
    let until = tokio::time::Instant::now() + Duration::from_secs(12);
    loop {
        let reply = daemon.rpc("routine.list", json!({"targetId":bot})).await;
        if reply["items"][0]["lastRunStatus"] == "succeeded" {
            assert_eq!(reply["items"][0]["consecutiveFailures"], 0);
            break;
        }
        assert!(tokio::time::Instant::now() < until, "{reply}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(model.requests.lock().await.len(), 4);
    daemon.shutdown().await;
}

#[tokio::test]
async fn phase1b_daemon_group_committed_page_progress_allows_next_handoff() {
    let home = TempDir::new().unwrap();
    let first = TempDir::new().unwrap();
    let second = TempDir::new().unwrap();
    init_committed_task_repo(first.path());
    init_committed_task_repo(second.path());
    let model = WorkspaceModel::start().await;
    let mut daemon =
        WorkspaceDaemon::start(home.path(), Some(make_test_loader(model.endpoint.clone()))).await;
    let a = daemon.create_bot(first.path(), "Progress A").await;
    let b = daemon.create_bot(second.path(), "Progress B").await;
    let group = daemon.rpc("group.chat.create", json!({
        "title":"Group with actual progress","memberBotIds":[a,b],"operationId":"actual-progress-group",
    })).await;
    let id = group["meta"]["id"].as_str().unwrap();
    let page = daemon.rpc("page.create", json!({
        "ownerBotId":b,"title":"Group deliverable","content":"Draft","format":"markdown","operationId":"actual-progress-page",
    })).await;
    let page_id = page["record"]["id"].as_str().unwrap();
    for (index, target) in [&b, &a, &b, &a].into_iter().enumerate() {
        if index == 3 {
            model.tool("progress-page", "update_page", json!({
                "pageId":page_id,"expectedRevision":1,"patch":{"content":"Independently verified finding"},
            })).await;
        }
        let line = format!(
            "Handing off review {}.\n{}",
            index + 1,
            json!({"group_handoff":{"targetBotId":target,"reason":"Review this work"}})
        );
        model
            .responses
            .lock()
            .await
            .push_back(sse_text_response(&line));
    }
    model.responses.lock().await.push_back(sse_text_response(
        "Fifth speaker after the committed document change.",
    ));
    let turn = daemon.rpc("group.chat.send", json!({
        "groupChatId":id,"operationId":"progress-turn","inputId":"progress-turn","text":"Review the group's deliverable.",
    })).await;
    let until = tokio::time::Instant::now() + Duration::from_secs(18);
    let scoped = loop {
        let window = daemon
            .rpc("group.chat.window", json!({"groupChatId":id}))
            .await;
        if let Some(row) = window["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["type"] == "approval_ref")
        {
            assert_eq!(row["authorBotId"], b);
            break row["payload"]["conversationId"]
                .as_str()
                .unwrap()
                .to_owned();
        }
        assert!(tokio::time::Instant::now() < until, "{window}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    let card = wait_scoped_approval(&mut daemon, &b, &scoped).await;
    approve_scoped(&mut daemon, &b, &card, "approve-actual-group-progress").await;
    wait_group_terminal(&mut daemon, id, &turn["turnId"]).await;
    let window = daemon
        .rpc("group.chat.window", json!({"groupChatId":id}))
        .await;
    let events = window["events"].as_array().unwrap();
    assert!(
        events.iter().any(|row| row["type"] == "page_ref"
            && row["payload"]["pageId"] == page_id
            && row["payload"]["revision"] == 2),
        "{window}"
    );
    assert!(
        events.iter().any(|row| row["type"] == "bot_message"
            && row["authorBotId"] == a
            && row["payload"]["text"] == "Fifth speaker after the committed document change."),
        "{window}"
    );
    assert!(
        !events
            .iter()
            .any(|row| row["payload"]["code"] == "GROUP_CHAT_LOOP_GUARD"),
        "{window}"
    );
    assert_eq!(model.requests.lock().await.len(), 6);
    daemon.shutdown().await;
}

#[tokio::test]
async fn phase1b_daemon_group_restarts_without_reissuing_inflight_speaker() {
    let home = TempDir::new().unwrap();
    let first = TempDir::new().unwrap();
    let second = TempDir::new().unwrap();
    init_committed_task_repo(first.path());
    init_committed_task_repo(second.path());
    let model = WorkspaceModel::start().await;
    let gate = Arc::new(tokio::sync::Notify::new());
    *model.hold_reply.lock().await = Some(Arc::clone(&gate));
    model.responses.lock().await.push_back(sse_text_response(
        "Late result from the interrupted generation.",
    ));
    let loader = make_test_loader(model.endpoint.clone());
    let mut running = WorkspaceDaemon::start(home.path(), Some(loader.clone())).await;
    let a = running.create_bot(first.path(), "Restart A").await;
    let b = running.create_bot(second.path(), "Restart B").await;
    let group = running.rpc("group.chat.create", json!({
        "title":"Restart reliability","memberBotIds":[a,b],"operationId":"restart-reliability-group",
    })).await;
    let group_id = group["meta"]["id"].as_str().unwrap();
    let request = json!({
        "groupChatId":group_id,"operationId":"restart-reliability-send","inputId":"restart-reliability-send",
        "text":"Preserve the original in-flight input and do not issue it again.",
    });
    let sent = running.rpc("group.chat.send", request.clone()).await;
    let until = tokio::time::Instant::now() + Duration::from_secs(10);
    while model.requests.lock().await.is_empty() {
        assert!(tokio::time::Instant::now() < until);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let connected =
        DaemonClient::connect_data_home(home.path(), "reconnected", "0.1.0-test", Vec::new())
            .await
            .unwrap();
    drop(std::mem::replace(&mut running.client, connected));
    assert_eq!(running.rpc("group.chat.send", request.clone()).await, sent);
    let WorkspaceDaemon { client, handle } = running;
    drop(client);
    handle.abort();
    assert!(handle.await.unwrap_err().is_cancelled());
    let mut restarted = WorkspaceDaemon::start(home.path(), Some(loader)).await;
    assert_eq!(restarted.rpc("group.chat.send", request).await, sent);
    gate.notify_one();
    tokio::time::sleep(Duration::from_millis(350)).await;
    let window = restarted
        .rpc("group.chat.window", json!({"groupChatId":group_id}))
        .await;
    let events = window["events"].as_array().unwrap();
    assert!(
        events.iter().any(
            |event| event["turnId"] == sent["turnId"] && event["payload"]["state"] == "unknown"
        ),
        "{window}"
    );
    assert!(
        !events
            .iter()
            .any(|event| event["turnId"] == sent["turnId"] && event["type"] == "bot_message"),
        "{window}"
    );
    assert_eq!(model.requests.lock().await.len(), 1);
    restarted.shutdown().await;
}

#[tokio::test]
async fn phase1b_daemon_group_routine_waits_for_an_exact_user_answer() {
    let home = TempDir::new().unwrap();
    let first = TempDir::new().unwrap();
    let second = TempDir::new().unwrap();
    init_committed_task_repo(first.path());
    init_committed_task_repo(second.path());
    let model = WorkspaceModel::start().await;
    let mut daemon =
        WorkspaceDaemon::start(home.path(), Some(make_test_loader(model.endpoint.clone()))).await;
    let a = daemon.create_bot(first.path(), "Question A").await;
    let b = daemon.create_bot(second.path(), "Question B").await;
    let group = daemon
        .rpc(
            "group.chat.create",
            json!({
                "title":"Scoped question","memberBotIds":[a,b],"operationId":"scope-question-group",
            }),
        )
        .await;
    let group_id = group["meta"]["id"].as_str().unwrap();
    let routine = daemon.rpc("routine.create", json!({
        "operationId":"question-routine","definition":{"name":"Request confirmation","prompt":"Ask which report is needed.",
            "trigger":{"kind":"manual"},"targetKind":"group_chat","targetId":group_id,"outputMode":"chat_only",
            "enabled":true,"misfirePolicy":"skip_to_next"},
    })).await;
    let routine_id = routine["routine"]["id"].as_str().unwrap();
    model
        .tool(
            "which-report",
            "request_user_input",
            json!({
                "question":"Which report should I write?","options":["Summary","Full report"],
            }),
        )
        .await;
    model
        .responses
        .lock()
        .await
        .push_back(sse_text_response("I will prepare the full report."));
    let run = daemon
        .rpc(
            "routine.run_now",
            json!({
                "routineId":routine_id,"operationId":"run-scoped-question","expectedRevision":1,
            }),
        )
        .await;
    assert_eq!(run["ok"], true, "{run}");
    let until = tokio::time::Instant::now() + Duration::from_secs(12);
    let (turn, question) = loop {
        let window = daemon
            .rpc("group.chat.window", json!({"groupChatId":group_id}))
            .await;
        if let Some(row) = window["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["payload"]["state"] == "waiting_input")
        {
            assert_eq!(row["payload"]["speakerBotId"], a);
            assert_eq!(
                row["payload"]["question"]["text"],
                "Which report should I write?"
            );
            break (
                row["turnId"].clone(),
                row["payload"]["question"]["questionId"].clone(),
            );
        }
        assert!(tokio::time::Instant::now() < until, "{window}");
        tokio::time::sleep(Duration::from_millis(30)).await;
    };
    loop {
        let runs = daemon
            .rpc("routine.runs", json!({"routineId":routine_id}))
            .await;
        if runs["items"][0]["status"] == "waiting_user" {
            break;
        }
        assert!(tokio::time::Instant::now() < until, "{runs}");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(model.requests.lock().await.len(), 1);
    let mut answer = json!({
        "groupChatId":group_id,"operationId":"scope-question-answer","inputId":"scope-question-answer",
        "answerTo":{"turnId":turn,"questionId":"stale-question"},"text":"Full report, please.",
    });
    assert_eq!(
        daemon.rpc("group.chat.send", answer.clone()).await["code"],
        "GROUP_QUESTION_NOT_PENDING"
    );
    answer["answerTo"]["questionId"] = question;
    let reply = daemon.rpc("group.chat.send", answer.clone()).await;
    assert_eq!(reply["turnId"], turn, "{reply}");
    assert_eq!(daemon.rpc("group.chat.send", answer).await, reply);
    wait_group_terminal(&mut daemon, group_id, &turn).await;
    let requests = model.requests.lock().await;
    assert_eq!(requests.len(), 2);
    let continuation = requests[1].to_string();
    assert!(
        continuation.contains("Which report should I write?")
            && continuation.contains("Full report, please.")
    );
    drop(requests);
    daemon.shutdown().await;
}

#[tokio::test]
async fn phase1b_daemon_group_correction_cancels_only_the_bound_approval() {
    let home = TempDir::new().unwrap();
    let first = TempDir::new().unwrap();
    let second = TempDir::new().unwrap();
    init_committed_task_repo(first.path());
    init_committed_task_repo(second.path());
    let model = WorkspaceModel::start().await;
    let mut daemon =
        WorkspaceDaemon::start(home.path(), Some(make_test_loader(model.endpoint.clone()))).await;
    let a = daemon.create_bot(first.path(), "Correction A").await;
    let b = daemon.create_bot(second.path(), "Correction B").await;
    let group = daemon
        .rpc(
            "group.chat.create",
            json!({
                "title":"Correct pending tools","memberBotIds":[a,b],"operationId":"correct-group",
            }),
        )
        .await;
    let group_id = group["meta"]["id"].as_str().unwrap();
    model
        .tool(
            "correct-pending-bash",
            "bash",
            json!({
                "command":"printf test > group-corrected-approval-sentinel.txt",
            }),
        )
        .await;
    let sent = daemon.rpc("group.chat.send", json!({
        "groupChatId":group_id,"operationId":"correct-first","inputId":"correct-first","text":"Propose the pending action.",
    })).await;
    let until = tokio::time::Instant::now() + Duration::from_secs(10);
    let pending = loop {
        let window = daemon
            .rpc("group.chat.window", json!({"groupChatId":group_id}))
            .await;
        if let Some(row) = window["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["type"] == "approval_ref")
        {
            break row["payload"].clone();
        }
        assert!(tokio::time::Instant::now() < until, "{window}");
        tokio::time::sleep(Duration::from_millis(30)).await;
    };
    let card =
        wait_scoped_approval(&mut daemon, &a, pending["conversationId"].as_str().unwrap()).await;
    let mut correction = json!({
        "groupChatId":group_id,"operationId":"group-correction","inputId":"group-correction",
        "text":"Skip that action and report the correction.",
        "correction":{"turnId":sent["turnId"],"approvalId":"wrong-approval","cancelPending":true},
    });
    assert_eq!(
        daemon.rpc("group.chat.send", correction.clone()).await["code"],
        "GROUP_APPROVAL_NOT_PENDING"
    );
    correction["correction"]["approvalId"] = card["refs"]["approvalId"].clone();
    let queued = daemon.rpc("group.chat.send", correction).await;
    assert_eq!(queued["status"], "queued", "{queued}");
    let until = tokio::time::Instant::now() + Duration::from_secs(12);
    loop {
        let window = daemon
            .rpc("group.chat.window", json!({"groupChatId":group_id}))
            .await;
        if window["events"].as_array().unwrap().iter().any(|row| {
            row["type"] == "turn_state"
                && row["turnId"] != sent["turnId"]
                && row["payload"]["state"] == "completed"
        }) {
            break;
        }
        assert!(tokio::time::Instant::now() < until, "{window}");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(
        !first
            .path()
            .join("group-corrected-approval-sentinel.txt")
            .exists()
    );
    assert!(
        model
            .requests
            .lock()
            .await
            .last()
            .unwrap()
            .to_string()
            .contains("Skip that action")
    );
    daemon.shutdown().await;
}

#[tokio::test]
async fn adr152_g05_bot_creates_once_routines_and_delivers_only_nonquiet_result() {
    use chrono::{DateTime, SecondsFormat, Utc};
    use std::sync::atomic::AtomicI64;
    let home = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_committed_task_repo(repo.path());
    let model = WorkspaceModel::start().await;
    let wall = Arc::new(AtomicI64::new(1_800_000_000));
    let mut config = CoreServerConfig::new("0.1.0-test", home.path().to_owned());
    config.model_loader = Some(make_test_loader(model.endpoint.clone()));
    config.routine_clock = Some(Arc::new({
        let wall = Arc::clone(&wall);
        move || DateTime::<Utc>::from_timestamp(wall.load(Ordering::SeqCst), 0).unwrap()
    }));
    let mut daemon = WorkspaceDaemon::start_config(config.clone()).await;
    let bot = daemon.create_bot(repo.path(), "Native Routine Bot").await;
    let conversation = main_id(home.path(), &bot);
    daemon.start_host().await;
    let mut ids = Vec::new();
    for (index, output) in ["NO_REPLY", "A monitored condition changed."]
        .into_iter()
        .enumerate()
    {
        let input = format!("setup-once-{index}");
        let when = DateTime::<Utc>::from_timestamp(wall.load(Ordering::SeqCst) + 3, 0)
            .unwrap()
            .to_rfc3339_opts(SecondsFormat::Millis, true);
        model
            .tool(
                &input,
                "create_routine",
                json!({"definition":{
                    "name":input,"prompt":"Check the monitored condition.",
                    "trigger":{"kind":"once","at":when},"outputMode":"silent_on_no_reply"
                }}),
            )
            .await;
        daemon.submit(&bot, &input).await;
        let approval = wait_scoped_approval(&mut daemon, &bot, &conversation).await;
        let confirmation = format!("Committed routine {index}.");
        model
            .responses
            .lock()
            .await
            .push_back(sse_text_response(&confirmation));
        assert_eq!(
            daemon.rpc("routine.list", json!({"targetId":bot})).await["items"]
                .as_array()
                .unwrap()
                .len(),
            index
        );
        approve_scoped(
            &mut daemon,
            &bot,
            &approval,
            &format!("routine-approved-{index}"),
        )
        .await;
        let changed = daemon
            .wait("routine.changed", |params| {
                params["revision"] == 1
                    && params["routineId"]
                        .as_str()
                        .is_some_and(|id| !ids.iter().any(|previous| previous == id))
            })
            .await;
        let id = changed["routineId"].as_str().unwrap().to_owned();
        let conversation_store = peer_project_agent::BotDirectory::new(home.path());
        let input_anchor =
            crate::logical_fixture::admitted_anchor(home.path(), &conversation, &input);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
        let creation_turn = loop {
            let reply = conversation_store
                .read_interactions(&bot, 100, None)
                .ok()
                .and_then(|snapshot| {
                    snapshot.messages.into_iter().find(|row| {
                        row["kind"] == "agent_reply"
                            && row["content"] == confirmation
                            && row["replyTo"] == json!([input_anchor])
                    })
                });
            if let Some(reply) = reply {
                break reply["turnId"]
                    .as_str()
                    .expect("creation turn ID")
                    .to_owned();
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "creation reply was not committed before its scheduled run"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        };
        // Publishing the reply precedes the durable turn record and release of
        // the foreground workspace. Do not advance the clock while it is busy.
        let completion = format!("turn:{creation_turn}");
        loop {
            daemon
                .wait_until(
                    "presence.changed",
                    deadline.saturating_duration_since(tokio::time::Instant::now()),
                    |params| params["entityId"] == bot && params["state"] == "done_recent",
                )
                .await;
            if daemon.presence(&bot).await["snapshots"][0]["completionId"] == completion {
                break;
            }
        }
        model
            .responses
            .lock()
            .await
            .push_back(sse_text_response(output));
        wall.fetch_add(3, Ordering::SeqCst);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        loop {
            let runs = daemon.rpc("routine.runs", json!({"routineId":id})).await;
            if runs["items"][0]["status"] == "succeeded" {
                assert_eq!(runs["items"].as_array().unwrap().len(), 1);
                assert_eq!(
                    runs["items"][0]["messageId"].is_string(),
                    index == 1,
                    "{runs}"
                );
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "{runs}");
            tokio::time::sleep(Duration::from_millis(35)).await;
        }
        ids.push(id);
    }
    let requests = model.requests.lock().await.clone();
    let first = &requests[0];
    let tools = first["tools"].to_string();
    for name in [
        "list_routines",
        "create_routine",
        "update_routine",
        "toggle_routine",
        "delete_routine",
        "run_routine_now",
    ] {
        assert!(tools.contains(name), "{tools}");
    }
    let prompt = first["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["role"] == "system")
        .filter_map(|row| row["content"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    for snippet in [
        "native Routine scheduling",
        "NO_REPLY",
        "Do not instruct the user to create LaunchAgents or edit crontab",
    ] {
        // General quiet-turn behavior is stable. Scheduling advice is per-turn.
        assert_eq!(prompt.contains(snippet), snippet == "NO_REPLY");
        assert!(turn_overlay(first).contains(snippet), "missing {snippet}");
    }
    let assert_delivery = || {
        let history = peer_project_agent::BotDirectory::new(home.path())
            .read_interactions(&bot, 100, None)
            .unwrap();
        let alerts: Vec<_> = history
            .messages
            .iter()
            .filter(|row| row["meta"]["runId"].is_string())
            .collect();
        assert_eq!(alerts.len(), 1, "{alerts:?}");
        assert_eq!(alerts[0]["content"], "A monitored condition changed.");
        assert_eq!(alerts[0]["memorySourceAdmission"], "blocked");
    };
    assert_delivery();
    daemon.shutdown().await;
    let mut daemon = WorkspaceDaemon::start_config(config).await;
    for id in ids {
        assert_eq!(
            daemon.rpc("routine.runs", json!({"routineId":id})).await["items"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
    assert_delivery();
    assert_eq!(model.requests.lock().await.len(), requests.len());
    daemon.shutdown().await;
}

#[tokio::test]
async fn adr152_g04_routine_timeout_settles_without_delivering_late_output() {
    let home = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_committed_task_repo(repo.path());
    let model = WorkspaceModel::start().await;
    let held = Arc::new(tokio::sync::Notify::new());
    *model.hold_reply.lock().await = Some(Arc::clone(&held));
    let mut config = CoreServerConfig::new("0.1.0-test", home.path().to_owned());
    config.model_loader = Some(make_test_loader(model.endpoint.clone()));
    config.routine_timeout = Duration::from_millis(160);
    let mut daemon = WorkspaceDaemon::start_config(config).await;
    let bot = daemon.create_bot(repo.path(), "Timed Routine").await;
    let definition = daemon.rpc("routine.create",json!({"operationId":"timeout-create","definition":{
        "name":"Timeout","prompt":"Wait for the provider.","targetKind":"bot","targetId":bot,
        "trigger":{"kind":"manual"},"enabled":true,"outputMode":"chat_only","misfirePolicy":"skip_to_next"
    }})).await;
    let id = definition["routine"]["id"].as_str().unwrap();
    let receipt = daemon
        .rpc(
            "routine.run_now",
            json!({
                "operationId":"timeout-run","routineId":id,"expectedRevision":1,
            }),
        )
        .await;
    let run_id = receipt["runId"].as_str().unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let run = daemon.rpc("routine.get_run", json!({"runId":run_id})).await;
        if run["item"]["status"] == "timed_out" {
            assert_eq!(run["item"]["reason"], "ROUTINE_TIMEOUT");
            assert!(run["item"]["messageId"].is_null());
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "{run}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    held.notify_one();
    daemon.shutdown().await;
}

#[tokio::test]
async fn r40_group_direct_approval_commits_bot_opening_and_wakes_once() {
    check_pointed_group(false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn r40_group_external_member_starts_a_fresh_read_only_episode() {
    check_pointed_group(true).await;
}

async fn check_pointed_group(external: bool) {
    let home = TempDir::new().unwrap();
    let a = TempDir::new().unwrap();
    let b = TempDir::new().unwrap();
    init_committed_task_repo(a.path());
    init_committed_task_repo(b.path());
    let model = WorkspaceModel::start().await;
    let mut d =
        WorkspaceDaemon::start(home.path(), Some(make_test_loader(model.endpoint.clone()))).await;
    let actor = d.create_bot(a.path(), "Alpha").await;
    let peer = d.create_bot(b.path(), "Beta").await;
    #[cfg(unix)]
    if external {
        use std::os::unix::fs::PermissionsExt;
        let binary = home.path().join("fixture-codex");
        let fixture = include_str!("../fixtures/codex-direct.py").replace(
            "        prompt = user_prompt(params[\"input\"][0][\"text\"])",
            r#"        prompt = user_prompt(params["input"][0]["text"])
        assert "You are a group speaker" in prompt and "Review this" in prompt
        assert sandbox == "read-only" and control_endpoint is None and saved_id is None
        assert "PEER_CONTROL_MCP_TOKEN" not in os.environ
        prompt = "isolated-codex-reply""#,
        );
        let fixture = fixture.replace(
            r#"params["cwd"] == os.getcwd()"#,
            r#"Path(params["cwd"]).samefile(Path.cwd())"#,
        );
        std::fs::write(&binary, fixture).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        let config = home.path().join("fixture-codex-config");
        std::fs::create_dir(&config).unwrap();
        let saved=d.rpc("runtime.instances.upsert",json!({"instance":{"instanceId":"fixture-codex","manifestId":"codex","displayName":"Fixture","enabled":true,"authMode":"byos","binaryPath":binary,"configDir":config}})).await;
        assert_eq!(saved["instance"]["instanceId"], "fixture-codex", "{saved}");
        let binding = d.rpc("project.profile.update",json!({"workspaceId":peer,"runtimeBinding":{"kind":"codex","instanceId":"fixture-codex","model":"gpt-5.5","effort":"high"}})).await;
        assert_eq!(binding["ok"], true, "{binding}");
    }
    d.start_host().await;
    let mut observer = peer_core_rpc::DaemonClient::connect_data_home(
        home.path(),
        "other-desktop",
        "0.1.0-test",
        Vec::new(),
    )
    .await
    .unwrap();
    model.tool("group-action","group_create",json!({"operation_id":"group-demo","title":"Release","member_bot_ids":[peer],"text":"Review this","reply_to_bot_id":peer})).await;
    model.responses.lock().await.extend([
        sse_text_response("Response one"),
        sse_text_response("Response two"),
    ]);
    d.submit(&actor, "start-review").await;
    let card = wait_scoped_approval(&mut d, &actor, &main_id(home.path(), &actor)).await;
    assert_eq!(card["allowedDecisions"], json!(["allow_once", "deny"]));
    let review = card["approvalReview"]
        .as_str()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .unwrap_or_else(|| card["approvalReview"].clone());
    assert_eq!(review["groupReview"]["text"], "Review this", "{card}");
    let mut decision = json!({"workspaceId":actor,"approvalId":card["refs"]["approvalId"],"decision":"allow_once","operationId":"r40-first","expectedPolicyRevision":card["policyRevision"]});
    assert_eq!(
        d.rpc("project.bot.decideApproval", decision.clone()).await["code"],
        "GROUP_REVIEW_REQUIRED"
    );
    decision["reviewDigest"] = review["groupReview"]["digest"].clone();
    let r = d.rpc("project.bot.decideApproval", decision).await;
    assert_eq!(r["ok"], true, "{r} {card}");
    let first = d
        .wait("group.chat.changed", |p| p["groupChatId"].is_string())
        .await;
    let notified = tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            let (event, value) = observer
                .next_notification(Duration::from_secs(5))
                .await
                .unwrap()
                .unwrap();
            if event == "group.chat.changed" {
                break value;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(first["groupChatId"], notified["groupChatId"]);
    let row = observer
        .request(
            "group.chat.get",
            json!({"groupChatId":notified["groupChatId"]}),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row["meta"]["createdByBotId"], actor, "{row}");
    drop(observer);
    let until = tokio::time::Instant::now() + Duration::from_secs(14);
    loop {
        let list = d.rpc("group.chat.list", json!({})).await;
        if let Some(id) = list["items"][0]["meta"]["id"].as_str() {
            let window = d.rpc("group.chat.window", json!({"groupChatId":id})).await;
            let rows = window["events"].as_array().unwrap();
            if rows.iter().any(|e| e["payload"]["state"] == "failed") {
                panic!("speaker failure {:?}", rows.last());
            }
            if rows.iter().any(|e| e["payload"]["state"] == "completed") {
                assert_eq!(rows[0]["payload"]["meta"]["createdByBotId"], actor);
                let authors = rows
                    .iter()
                    .filter(|e| e["type"] == "bot_message")
                    .map(|e| e["authorBotId"].as_str().unwrap())
                    .collect::<Vec<_>>();
                assert_eq!(authors, [actor.as_str(), peer.as_str()], "{window}");
                assert!(!window.to_string().contains("triggerRef"));
                if external {
                    assert!(
                        window.to_string().contains("isolated-codex-reply"),
                        "{window}"
                    );
                    assert!(!b.path().join("fixture-thread-requests").exists());
                }
                break;
            }
            assert!(tokio::time::Instant::now() < until, "{window}");
        }
        assert!(tokio::time::Instant::now() < until, "{list}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    d.shutdown().await;
}

#[tokio::test]
async fn r40_initial_roster_ignores_empty_directories_and_isolates_damaged_profiles() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let mut d = WorkspaceDaemon::start(root, None).await;
    let global = d.rpc("project.bot.ensureGlobal", json!({})).await;
    assert_eq!(global["ok"], true);
    let other = d
        .rpc(
            "project.bot.create",
            json!({"kind":"managed","displayName":"Healthy"}),
        )
        .await;
    let bad = d
        .rpc(
            "project.bot.create",
            json!({"kind":"managed","displayName":"Missing"}),
        )
        .await;
    let projects = root.join("projects");
    std::fs::create_dir_all(projects.join("orphan")).unwrap();
    let path = projects
        .join(bad["workspaceId"].as_str().unwrap())
        .join("profile.json");
    let saved = std::fs::read(&path).unwrap();
    for fault in [None, Some(b"{broken".as_slice())] {
        if let Some(bytes) = fault {
            std::fs::write(&path, bytes).unwrap()
        } else {
            std::fs::remove_file(&path).unwrap()
        }
        for initial in [true, false] {
            let out = d
                .rpc("project.bot.list", json!({"initialRoster":initial}))
                .await;
            let items = out["items"].as_array().unwrap();
            assert_eq!(items.len(), 2, "{out}");
            assert!(
                items
                    .iter()
                    .any(|b| b["workspaceId"] == other["workspaceId"])
            );
            assert!(
                items
                    .iter()
                    .any(|b| b["workspaceId"] == global["workspaceId"])
            );
            if initial {
                assert_eq!(out["isolatedProjects"], 1)
            }
        }
    }
    std::fs::write(path, saved).unwrap();
    assert_eq!(
        d.rpc("project.bot.list", json!({"initialRoster":true}))
            .await["items"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    d.shutdown().await;
}
