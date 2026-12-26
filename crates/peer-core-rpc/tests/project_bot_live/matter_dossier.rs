use super::*;
use std::collections::HashMap;

async fn wait_for_worker_review(home: &Path, scope: &str, matter: &str) {
    let db = rusqlite::Connection::open_with_flags(
        home.join(peer_store::matter::MATTER_DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    tokio::time::timeout(Duration::from_secs(20),async {
        loop {
            if db.prepare("SELECT 1 FROM matter_results r JOIN worker_mailbox m ON m.run_id=r.run_id AND m.epoch=r.epoch AND m.kind='settled'
                WHERE r.workspace_id=? AND r.matter_id=? AND m.state='acked' AND r.finalization_status IN ('completed','no_reply') AND r.timeline_delivery_status IN ('none','acked') ORDER BY r.ended_at DESC LIMIT 1").unwrap().exists([scope,matter]).unwrap(){break;}
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }).await.unwrap_or_else(|_|{
        let rows:String=db.query_row("SELECT json_group_array(json_array(r.state,res.verification_status,res.finalization_status,res.timeline_delivery_status,b.kind,b.state)) FROM matter_runs r LEFT JOIN matter_results res USING(run_id) LEFT JOIN worker_mailbox b USING(run_id) WHERE r.matter_id=?",[matter],|r|r.get(0)).unwrap();
        panic!("Missing settled Worker review for {matter}: {rows}")
    });
}

#[cfg(unix)]
fn bound_plan(home: &Path, run: &Value) -> Value {
    let plan_id = run["planId"].as_str().unwrap();
    assert!(
        !home
            .join("goal-plans")
            .join(format!("{plan_id}.json"))
            .exists()
    );
    let plan = peer_project_agent::SessionSupervisor::new(home, None)
        .read_plan(plan_id)
        .unwrap();
    assert_eq!(plan["checkpointRun"], run["runId"]);
    plan
}

#[cfg(unix)]
#[tokio::test]
async fn external_matter_workers_reuse_the_supervisor_verifier_and_ledger() {
    exercise_matter_workers(false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn wave_one_580_rows_four_http_receipts_during_accounting_failure() {
    exercise_matter_workers(true).await;
}

#[cfg(unix)]
fn seed_accounting_failure(home: &Path) -> peer_store::DirectoryLock {
    // Item 475 distribution, counted using the same decoder as production.
    let mut index = String::new();
    let mut nodes = 0;
    for i in 0usize..580 {
        let size = match i {
            0..560 => 116 + usize::from(i < 411),
            560 => 187,
            _ => 58 + usize::from(i < 569),
        };
        let line = json!({"id":format!("history-{i}"),"padding":vec![0;size-3]}).to_string();
        nodes += peer_protocol::decode_json_bounded(
            line.as_bytes(),
            peer_protocol::JsonLimits {
                bytes: 8388608,
                depth: 64,
                nodes: 65536,
                string_bytes: 8388608,
            },
        )
        .unwrap()
        .nodes;
        if i == 559 {
            assert_eq!(nodes, 65371)
        }
        if i == 560 {
            assert_eq!(nodes, 65558)
        }
        index.push_str(&line);
        index.push('\n');
    }
    assert_eq!(nodes, 66668);
    fs::create_dir_all(home.join("conversations")).unwrap();
    fs::write(home.join("conversations/index.jsonl"), index).unwrap();
    let usage = home.join("usage");
    fs::create_dir_all(&usage).unwrap();
    fs::write(usage.join("outbox"), "unwritable directory fixture").unwrap();
    peer_store::DirectoryLock::acquire(
        &usage.join("requests.jsonl"),
        Duration::from_millis(100),
        None,
    )
    .unwrap()
}

#[cfg(unix)]
async fn exercise_matter_workers(large_index: bool) {
    use std::os::unix::fs::PermissionsExt;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let binaries = TempDir::new().unwrap();
    init_committed_task_repo(workspace.path());
    fs::write(
        workspace.path().join("fixture-control.txt"),
        "Core-scoped MCP read\n",
    )
    .unwrap();
    for args in [
        &["add", "fixture-control.txt"][..],
        &[
            "-c",
            "user.name=Peer Test",
            "-c",
            "user.email=peer-test@example.test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-m",
            "Scoped fixture",
        ],
    ] {
        assert!(
            Command::new("git")
                .args(args)
                .current_dir(workspace.path())
                .output()
                .unwrap()
                .status
                .success()
        );
    }

    fs::write(home.path().join("llm-providers.json"), json!({
        "version":2,
        "channels":[{"id":"openai","name":"Fixture","provider":"openai","providerType":"openai",
            "authMethod":"api_key","apiKeyConfigured":true,"enabled":true}],
        "models":[{"id":"fixture-native","groupId":"openai","model":"mock-gpt","isDefault":true,"enabled":true}],
    }).to_string()).unwrap();
    let usage = home.path().join("usage");
    let _blocked = large_index.then(|| seed_accounting_failure(home.path()));
    const REVIEW: &str = r#"{"scope":"baseline","method":"inspect files","evidence":"fixture","counterexamples":"none","uncovered":"none"}"#;
    let workers = [
        ("peer", "peer-builtin", &[][..]),
        (
            "codex",
            "fixture-codex",
            include_bytes!("../fixtures/codex-direct.py").as_slice(),
        ),
        (
            "claude_code",
            "fixture-claude",
            include_bytes!("../../../peer-runtime/tests/fixtures/harness-claude.py").as_slice(),
        ),
        (
            "opencode",
            "fixture-acp",
            include_bytes!("../../../peer-runtime/tests/fixtures/harness-acp.py").as_slice(),
        ),
    ];
    let (endpoint, observed, stop) = dossier_model(|body| {
        if body["model"]=="external-fixture"{return sse_text_response("External worker received the model response.");}
        if let Some(matter) = live_matter_context(body) {
            let task = matter["brief"]["goal"].as_str().or(matter["goal"].as_str()).unwrap_or_default();
            let dispatched = tool_output(body, "dispatch-run-matter");
            if dispatched.is_none()
                && matter["runs"].as_array().is_none_or(Vec::is_empty)
                && let Some(instance) = ["peer-builtin","fixture-codex","fixture-claude","fixture-acp","missing-runtime"].into_iter().find(|id| task.contains(id))
            {
                let runtime = if instance == "peer-builtin" {
                    json!({"instanceId":instance,"model":"mock-gpt"})
                } else if task.contains("invalid model") {
                    json!({"instanceId":instance,"model":"invalid-model"})
                } else {
                    json!({"instanceId":instance})
                };
                let write = instance == "fixture-acp" && task.contains("write the fixture");
                return call("dispatch-run-matter", "matter_start_run", json!({
                    "matterId":matter["target"]["matterId"],"operationId":format!("start-{}",matter["target"]["matterId"].as_str().unwrap()),"expectedRevision":matter["revision"],
                    "run":{"executionMode":if write {"write"} else {"read_only_review"},
                           "instruction":task,"isolation":"worktree","requireIndependentVerifier":true,
                           "requiredCapabilities":if write {vec!["local.file.edit"]} else {Vec::new()},
                           "runtimeSpec":runtime},
                }));
            }
            if dispatched.as_ref().is_some_and(|receipt| receipt["ok"] == false) {
                return sse_text_response("The requested Worker was unavailable.");
            }
            return sse_text_response("NO_REPLY");
        }
        if body["messages"].to_string().contains("Delegated Task: Review with peer-builtin") {
            return sse_text_response(&format!("I inspected the native Worker fixture.\n{REVIEW}"));
        }
        sse_text_response(r#"{"passed":false,"summary":"The independent verifier observed no artifact proving this read-only candidate.","failedCriteria":["Missing artifact proof"],"missingEvidence":[],"risks":[],"evidenceRefs":[]}"#)
    }).await;
    let (mut client, handle) =
        spawn_live_server(home.path(), Some(make_test_loader(endpoint.clone()))).await;
    for (manifest, instance, script) in workers {
        if script.is_empty() {
            continue;
        }
        let binary = binaries.path().join(instance);
        if manifest == "claude_code" {
            let script = std::str::from_utf8(script)
                .unwrap()
                .replace("result=result,", &format!(r#"result=result+'\n{REVIEW}',"#));
            fs::write(binaries.path().join("worker-claude.py"), script).unwrap();
            fs::write(
                &binary,
                br#"#!/bin/sh
if [ "$#" -eq 1 ] && [ "$1" = "--version" ]; then
    printf '%s\n' '2.1.335 (Claude Code)'
    exit 0
fi
exec /usr/bin/env python3 -I -S "${0%/*}/worker-claude.py" "$@"
"#,
            )
            .unwrap();
        } else {
            if manifest == "codex" {
                let script=std::str::from_utf8(script).unwrap().replace("        prompt = user_prompt(params", &format!(r#"        from urllib.request import Request, urlopen
        model_request = dict(model="external-fixture", messages=[dict(role="user",content="Review the isolated baseline.")])
        with urlopen(Request("{endpoint}", json.dumps(model_request).encode()), timeout=5) as response:
            assert b"External worker received" in response.read()
        prompt = user_prompt(params"#));
                let script = script.replace(
                    r#"text_reply("Verified fixture Worker reply")"#,
                    &format!(r#"text_reply('Verified fixture Worker reply\n{REVIEW}')"#),
                );
                fs::write(&binary, script).unwrap();
            } else {
                let script = std::str::from_utf8(script).unwrap().replace(
                    r#"pathlib.Path("fixture-effect.txt").write_text("applied")"#,
                    r#"pathlib.Path("fixture-effect.txt").write_text("applied")
            import subprocess
            subprocess.run(["git", "add", "fixture-effect.txt"], check=True)
            subprocess.run(["git", "-c", "user.name=Fixture", "-c", "user.email=test@example.test", "-c", "commit.gpgsign=false", "commit", "-qm", "fixture"], check=True)
            assert pathlib.Path("fixture-effect.txt").read_text() == "applied""#
                ).replace(r#""text": "Fixture reply""#,&format!(r#""text": "Verified the fixture write." if mode == "allow" else '{REVIEW}'"#));
                fs::write(&binary, script).unwrap();
            }
        }
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        let mut settings = json!({
            "instanceId":instance,"manifestId":manifest,"displayName":instance,
            "enabled":true,"authMode":"byos","binaryPath":binary,
        });
        if matches!(manifest, "codex" | "claude_code" | "opencode") {
            let account = home.path().join(format!("fixture-{instance}-config"));
            fs::create_dir_all(&account).unwrap();
            settings["configDir"] = json!(account);
        }
        let saved = client
            .call("runtime.instances.upsert", json!({"instance":settings}))
            .await;
        assert_eq!(saved["instance"]["instanceId"], instance, "{saved}");
    }
    let bot = client
        .call(
            "project.bot.create",
            json!({
                "path":workspace.path(),"name":"External Workers","startFamiliarize":false,
            }),
        )
        .await;
    let scope = bot["profile"]["workspaceId"].as_str().unwrap();
    client
        .call(
            "project.bot.hostConfigure",
            json!({"enabled":true,"heartbeatIntervalMs":60}),
        )
        .await;
    let mut worktrees = std::collections::HashSet::new();
    let mut codex_source = None;
    for (manifest, instance, _) in workers {
        let goal = if instance == "fixture-acp" {
            format!("Dispatch {instance} and write the fixture.")
        } else {
            format!("Dispatch {instance}.")
        };
        let matter = client
            .call(
                "project.matter.create",
                json!({
                    "workspaceId":scope,"operationId":format!("create-{instance}"),
                    "brief":{"title":format!("Review with {instance}"),"goal":goal,
                        "doneMeans":"Review the isolated baseline."},
                }),
            )
            .await;
        let id = matter["matterId"].as_str().unwrap();
        let submitted = client
            .call(
                "project.bot.submitInput",
                json!({
                    "workspaceId":scope,"matterId":id,"inputId":format!("review-{instance}"),
                    "surface":"desktop","text":format!("Review the baseline with {instance}."),
                }),
            )
            .await;
        assert_eq!(submitted["ok"], true, "{submitted}");
        if instance == "fixture-acp" {
            let waiting = wait_for_matter(&mut client, scope, id, |detail| {
                detail["runs"][0]["hostStatus"] == "awaiting_approval"
            })
            .await;
            let open = &waiting["runs"][0];
            let checkout = Path::new(open["deliveryBinding"]["worktreePath"].as_str().unwrap());
            assert!(!checkout.join("fixture-effect.txt").exists());
            let approval = peer_store::ApprovalStore::new(home.path())
                .list(Some(scope), None)
                .unwrap()
                .into_iter()
                .find(|row| row["approvalId"] == open["approvalId"])
                .unwrap();
            assert_eq!(approval["runtimeWorker"]["runId"], open["planId"]);
            assert_eq!(approval["runtimeWorker"]["attemptId"], open["attemptId"]);
            assert!(
                open["workerEvents"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|event| {
                        event["kind"] == "approval" && event["approvalId"] == open["approvalId"]
                    })
            );
            assert_eq!(
                approval["runtimeWorker"]["paramHash"],
                approval["argsDigest"]
            );
            assert!(approval["runtimeWorker"]["leaseId"].is_string());
            assert!(
                peer_store::ExecutionResourceStore::open_or_initialize(home.path())
                    .unwrap()
                    .inspect_owned_resources(&[peer_store::checkout_write_scope(checkout).unwrap()])
                    .unwrap()
                    .is_some()
            );
            let approved = client.call("project.bot.decideApproval", json!({
                "workspaceId":scope,"approvalId":open["approvalId"],"decision":"approve","duration":"once",
            })).await;
            assert_eq!(approved["ok"], true, "{approved}");
        }
        // Debug builds repeatedly decode the full historical index during this
        // scenario. Keep the ordinary fixture's deadline unchanged.
        let limit = if large_index { 90 } else { 18 };
        let detail = wait_for_matter_with_limit(&mut client, scope, id, limit, |detail| {
            detail["runs"][0]["state"] == "settled"
                && detail["runs"][0]["verificationStatus"] != "pending"
        })
        .await;
        let run = &detail["runs"][0];
        let plan = bound_plan(home.path(), run);
        assert!(
            !run["runtimeIdentity"].is_null(),
            "missing runtime identity: {plan}"
        );
        assert_eq!(
            run["runtimeIdentity"]["runtimeInstanceId"], instance,
            "{run}"
        );
        assert_eq!(run["runtimeIdentity"]["manifestId"], manifest);
        assert_eq!(run["runtimeIdentity"]["attemptId"], run["attemptId"]);
        assert_eq!(run["git"]["isolation"], "worktree");
        assert!(
            worktrees.insert(
                run["deliveryBinding"]["worktreePath"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            )
        );
        assert_eq!(
            run["hostStatus"], "verification_failed",
            "{run}; delivery diagnostic: {}",
            plan["failure"]["diagnostic"]
        );
        assert!(run["acceptance"].is_null(), "{run}");
        if instance != "peer-builtin" {
            assert!(
                run["workerEvents"].as_array().unwrap().iter().any(|event| {
                    event["kind"] == "text"
                        && event["preview"].as_str().is_some_and(|s| !s.is_empty())
                }),
                "{run}"
            );
        }
        if instance == "fixture-acp" {
            assert!(
                run["workerEvents"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|event| { event["kind"] == "tool" && event["state"] == "completed" }),
                "{run}"
            );
            let checkout = Path::new(run["deliveryBinding"]["worktreePath"].as_str().unwrap());
            assert_eq!(
                fs::read_to_string(checkout.join("fixture-effect.txt")).unwrap(),
                "applied"
            );
            assert!(!workspace.path().join("fixture-effect.txt").exists());
        }
        assert_eq!(plan["verificationReport"]["passed"], false, "{plan}");
        assert_eq!(
            plan["verificationV2"]["semantic_verification"]["state"], "rejected",
            "{plan}"
        );
        assert!(
            plan["delegationOrigin"]["verifierConversationId"].is_string(),
            "{plan}"
        );
        assert!(
            plan["delegationOrigin"]["workerTurnLimit"].is_null(),
            "{plan}"
        );
        let rows: Vec<Value> = pending::pending_rows(home.path())
            .lines()
            .map(|row| serde_json::from_str(row).unwrap())
            .collect();
        let billed: Vec<_> = rows
            .iter()
            .filter(|row| {
                row["runtimeInstanceId"] == instance && row["attemptId"] == run["attemptId"]
            })
            .collect();
        assert_eq!(billed.len(), 1, "{rows:?}");
        assert_eq!(billed[0]["matterId"], id);
        assert_eq!(billed[0]["botId"], scope);
        assert_eq!(billed[0]["runId"], run["planId"]);
        // A new foreground input can preempt a queued or running Lead wake.
        // Drain each review before starting the next independent scenario.
        wait_for_worker_review(home.path(), scope, id).await;
        if instance == "fixture-codex" {
            codex_source = Some((id.to_owned(), run["attemptId"].clone()));
            if large_index {
                break;
            }
        }
    }
    {
        let receipts = observed.lock().await;
        assert!(
            receipts
                .iter()
                .any(|body| live_matter_context(body).is_some())
        );
        assert!(receipts.iter().any(|body| {
            body["messages"]
                .to_string()
                .contains("Delegated Task: Review with peer-builtin")
        }));
        assert!(
            receipts
                .iter()
                .any(|body| body["model"] == "external-fixture")
        );
        assert!(receipts.iter().any(|body| {
            live_matter_context(body).is_none()
                && body["model"] != "external-fixture"
                && !body["messages"]
                    .to_string()
                    .contains("Delegated Task: Review with peer-builtin")
        }));
        assert!(!usage.join("requests.jsonl").exists());
    }
    if large_index {
        client.shutdown(handle).await;
        stop.cancel();
        return;
    }
    let (matter, old_attempt) = codex_source.unwrap();
    let preview = client
        .call(
            "project.matter.handoff_runtime_preview",
            json!({
                "workspaceId":scope,"matterId":matter,"targetRuntime":{"instanceId":"fixture-acp"},
            }),
        )
        .await;
    assert_eq!(preview["ok"], true, "{preview}");
    assert_eq!(preview["pack"]["sourceAttemptId"], old_attempt);
    let mut request = json!({
        "workspaceId":scope,"matterId":matter,"operationId":"resume-in-acp","previewToken":"a".repeat(64),

        "targetRuntime":{"instanceId":"fixture-acp"},"instruction":"Continue the independent baseline review.",
    });
    let stale = client
        .call("project.matter.handoff_runtime", request.clone())
        .await;
    assert_eq!(stale["code"], "HANDOFF_PREVIEW_STALE", "{stale}");
    request["previewToken"] = preview["previewToken"].clone();
    let receipt = client
        .call("project.matter.handoff_runtime", request.clone())
        .await;
    assert_eq!(receipt["ok"], true, "{receipt}");
    assert_ne!(receipt["attemptId"], old_attempt);
    assert!(
        receipt["handoffPackBytes"]
            .as_u64()
            .is_some_and(|size| size <= 8192)
    );
    assert_eq!(
        client.call("project.matter.handoff_runtime", request).await,
        receipt
    );
    let detail = wait_for_matter(&mut client, scope, &matter, |detail| {
        detail["runs"][0]["state"] == "settled"
            && detail["runs"][0]["attemptId"] == receipt["attemptId"]
    })
    .await;
    assert!(detail["activities"].as_array().unwrap().iter().any(|row| {
        row["kind"] == "runtime_handoff"
            && row["payload"]["sourceAttemptId"] == old_attempt
            && row["payload"]["attemptId"] == receipt["attemptId"]
    }));
    wait_for_worker_review(home.path(), scope, &matter).await;
    for (goal, expected_state, expected_error) in [
        (
            "Dispatch fixture-codex and wait for stop.",
            "running",
            "HANDOFF_BLOCKED_ACTIVE_RUN",
        ),
        (
            "Dispatch fixture-codex and disconnect the worker.",
            "unknown",
            "HANDOFF_BLOCKED_UNKNOWN_OUTCOME",
        ),
    ] {
        let created = client.call("project.matter.create", json!({
            "workspaceId":scope, "operationId":format!("create-{expected_state}"),
            "brief":{"title":format!("Fixture {expected_state}"),"goal":goal,"doneMeans":"Review the baseline."},
        })).await;
        let id = created["matterId"].as_str().unwrap();
        let submitted = client
            .call(
                "project.bot.submitInput",
                json!({
                    "workspaceId":scope, "matterId":id, "inputId":format!("input-{expected_state}"),
                    "surface":"desktop", "text":goal,
                }),
            )
            .await;
        assert_eq!(submitted["ok"], true, "{submitted}");
        let before = wait_for_matter(&mut client, scope, id, |entry| {
            entry["runs"][0]["state"] == expected_state
                && entry["runs"][0]["runtimeIdentity"].is_object()
        })
        .await;
        let blocked = client
            .call(
                "project.matter.handoff_runtime",
                json!({
                    "workspaceId":scope,"matterId":id,"targetRuntime":{"instanceId":"fixture-acp"},
                }),
            )
            .await;
        assert_eq!(blocked["code"], expected_error, "{blocked}");
        let after = client
            .call(
                "project.matter.get",
                json!({"workspaceId":scope,"matterId":id}),
            )
            .await;
        assert_eq!(after["runs"].as_array().unwrap().len(), 1);
        assert_eq!(
            after["runs"][0]["attemptId"],
            before["runs"][0]["attemptId"]
        );
        let checkout = Path::new(
            after["runs"][0]["deliveryBinding"]["worktreePath"]
                .as_str()
                .unwrap(),
        );
        assert!(checkout.is_dir());
        if expected_state == "unknown" {
            let claim = peer_store::ExecutionResourceStore::open_or_initialize(home.path())
                .unwrap()
                .inspect_owned_resources(&[peer_store::checkout_write_scope(checkout).unwrap()])
                .unwrap()
                .expect("A disconnected Worker without a terminal receipt keeps its claim");
            assert_eq!(claim.workspace_id, scope);
        }
        if expected_state == "running" {
            let cancelled = client.call("project.bot.cancelSession", json!({
                "workspaceId":scope, "sessionId":before["runs"][0]["sessionId"], "reason":"Stop the fixture",
            })).await;
            assert_eq!(cancelled["ok"], true, "{cancelled}");
        }
    }
    for (goal, decision_code) in [
        ("Dispatch missing-runtime.", "RUNTIME_INSTANCE_NOT_FOUND"),
        (
            "Dispatch fixture-codex with an invalid model.",
            "runtime_capability_mismatch",
        ),
    ] {
        let created = client.call("project.matter.create", json!({
            "workspaceId":scope, "operationId":format!("reject-{decision_code}"),
            "brief":{"title":"Rejected selection","goal":goal,"doneMeans":"Review the baseline."},
        })).await;
        let id = created["matterId"].as_str().unwrap();
        let submitted = client
            .call(
                "project.bot.submitInput",
                json!({
                    "workspaceId":scope,"matterId":id,"inputId":format!("reject-{decision_code}"),
                    "surface":"desktop","text":goal,
                }),
            )
            .await;
        assert_eq!(submitted["ok"], true, "{submitted}");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            if observed.lock().await.iter().any(|body| {
                tool_output(body, "dispatch-run-matter")
                    .is_some_and(|receipt| receipt["error"] == decision_code)
            }) {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "Missing {decision_code} denial"
            );
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        let detail = client
            .call(
                "project.matter.get",
                json!({"workspaceId":scope,"matterId":id}),
            )
            .await;
        assert!(detail["runs"].as_array().unwrap().is_empty(), "{detail}");
        assert!(
            !detail["activities"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["kind"] == "run_dispatched")
        );
    }
    client.shutdown(handle).await;
    stop.cancel();
}

#[tokio::test]
async fn matter_ledger_wait_links_close_and_handoff_use_the_core_rpc() {
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let (mut client, handle) = spawn_live_server(home.path(), None).await;
    let bot = client
        .call(
            "project.bot.create",
            json!({
                "path":workspace.path(),"name":"Matter ledger","startFamiliarize":false,
            }),
        )
        .await;
    let scope = &bot["profile"]["workspaceId"];
    client
        .call(
            "project.bot.hostConfigure",
            json!({"enabled":true,"heartbeatIntervalMs":60}),
        )
        .await;
    let created = client.call("project.matter.create", json!({
        "workspaceId":scope,"operationId":"create-ledger",
        "brief":{"title":"Check a report","goal":"Follow the test result","doneMeans":"Test passed"},
    })).await;
    assert_eq!(created["ok"], true, "{created}");
    let id = &created["matterId"];
    let wait = json!({
        "workspaceId":scope,"matterId":id,"operationId":"wait-ledger","revision":created["revision"],
        "waitingOn":{"reason":"Waiting for CI","wakeSource":"ci","externalRef":"checks:42"},
    });
    let waiting = client
        .call("project.matter.set_waiting", wait.clone())
        .await;
    assert_eq!(waiting["status"], "waiting", "{waiting}");
    assert_eq!(
        client.call("project.matter.set_waiting", wait).await,
        waiting
    );
    let linked = client.call("project.matter.link_external", json!({
        "workspaceId":scope,"matterId":id,"operationId":"external-ci","revision":waiting["revision"],
        "link":{"kind":"ci","label":"Test report","url":"https://example.com/check/42","state":"waiting"},
    })).await;
    let details = client
        .call(
            "project.matter.get",
            json!({"workspaceId":scope,"matterId":id}),
        )
        .await;
    assert_eq!(details["matter"]["waitingOn"]["externalRef"], "checks:42");
    assert!(details["matter"]["waitingOn"]["since"].is_string());
    assert_eq!(details["matter"]["externalLinks"][0]["kind"], "ci");
    assert!(details["matter"]["externalLinks"][0]["updatedAt"].is_string());
    let woken = client
        .call(
            "project.matter.set_waiting",
            json!({
                "workspaceId":scope,"matterId":id,"operationId":"wake-ledger",
                "revision":linked["revision"],"waitingOn":null,
            }),
        )
        .await;
    assert_eq!(woken["status"], "in_progress", "{woken}");
    let handoff = client
        .call(
            "project.matter.handoff_runtime",
            json!({
                "workspaceId":scope,"matterId":id,"targetRuntime":{"instanceId":"peer-builtin"},
            }),
        )
        .await;
    assert_eq!(handoff["code"], "HANDOFF_SOURCE_UNAVAILABLE", "{handoff}");
    let decision = client.call("project.matter.update", json!({
        "workspaceId":scope,"matterId":id,"operationId":"decision-ledger",
        "revision":woken["revision"],
        "patch":{"decision":{"question":"Inspect another report?","context":"CI is incomplete","options":[]}},
    })).await;
    assert_eq!(decision["ok"], true, "{decision}");
    let close = json!({
        "workspaceId":scope,"matterId":id,"operationId":"close-ledger","revision":decision["revision"],
    });
    let blocked = client.call("project.matter.close", close.clone()).await;
    assert_eq!(blocked["code"], "MATTER_CLOSING_BLOCKED", "{blocked}");
    let blockers = blocked["closingBlockers"].as_array().unwrap();
    assert!(
        blockers
            .iter()
            .any(|blocker| blocker["kind"] == "pending_decision")
    );
    assert!(
        blockers
            .iter()
            .any(|blocker| blocker["kind"] == "unmet_criterion")
    );
    let close_preview = client
        .call("project.matter.close_preview", close.clone())
        .await;
    assert_eq!(
        close_preview["closingBlockers"], blocked["closingBlockers"],
        "{close_preview}"
    );
    let mut force = close;
    force["forceReason"] = "The CI report belongs to a superseded change.".into();
    let forced = client
        .call("project.matter.force_close", force.clone())
        .await;
    assert_eq!(forced["status"], "cancelled", "{forced}");
    assert_eq!(
        client.call("project.matter.force_close", force).await,
        forced
    );
    let details = client
        .call(
            "project.matter.get",
            json!({"workspaceId":scope,"matterId":id}),
        )
        .await;
    assert_eq!(details["matter"]["needsYou"], false);
    assert!(details["matter"]["needsYouDecision"].is_null());
    let audit = details["activities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["kind"] == "matter_force_closed")
        .unwrap();
    assert_eq!(
        audit["payload"]["closingBlockers"],
        blocked["closingBlockers"]
    );
    assert!(audit["payload"]["forceReason"].is_string());
    drop(client);
    handle.await.unwrap().unwrap();
}

async fn dossier_model(
    responder: impl Fn(&Value) -> String + Send + Sync + 'static,
) -> (String, Arc<Mutex<Vec<Value>>>, CancellationToken) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let observed = Arc::new(Mutex::new(Vec::new()));
    let records = Arc::clone(&observed);
    let stop = CancellationToken::new();
    let stop_server = stop.clone();
    let responder = Arc::new(responder);
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = stop_server.cancelled() => break,
                accepted = listener.accept() => {
                    let (mut socket, _) = accepted.unwrap();
                    let responder = Arc::clone(&responder);
                    let records = Arc::clone(&records);
                    let cancel = stop_server.clone();
                    tokio::spawn(async move {
                        let request = read_http_request(&mut socket).await;
                        let body: Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
                        if reply_to_memory_curator(&mut socket, &body).await {
                            return;
                        }
                        let reply = admit_missing_pack(&body, responder(&body));
                        eprintln!("dossier request {} tool outputs {:?} response {}", live_matter_context(&body).is_some(),
                            body["messages"].as_array().into_iter().flatten().filter(|message| message["role"] == "tool").collect::<Vec<_>>(),
                            reply.lines().next().unwrap_or_default());
                        records.lock().await.push(body);
                        if reply.is_empty() {
                            let mut buffer = [0u8; 1];
                            tokio::select! {
                                _ = cancel.cancelled() => {},
                                _ = socket.read(&mut buffer) => {},
                            }
                        } else {
                            write_sse_reply(&mut socket, &reply).await;
                        }
                    });
                }
            }
        }
    });
    (endpoint, observed, stop)
}

fn tool_output(body: &Value, id: &str) -> Option<Value> {
    let messages = body["messages"].as_array()?;
    let call_id = messages
        .iter()
        .rev()
        .flat_map(|message| message["tool_calls"].as_array().into_iter().flatten())
        .find_map(|call| {
            let name = call["function"]["name"].as_str()?;
            let args: Value = serde_json::from_str(call["function"]["arguments"].as_str()?).ok()?;
            let matches = match id {
                "open-direct-matter" => name == "create_matter",
                "cleanup-433" => name == "matter_cancel",
                "direct-proof" => name == "read_file",
                "worker-write" => name == "write_file",
                "worker-commit" => name == "commit_task_changes",
                "dispatch-run-matter" | "item-381-start" => {
                    matches!(name, "dispatch_matter_run" | "matter_start_run")
                }
                "item-381-handoff" => name == "matter_handoff_run",
                "item-381-accept" => {
                    name == "matter_resolve"
                        && args["operationId"].as_str().is_some_and(|operation| {
                            operation.starts_with("item-381-accept-")
                                || operation == "item-387-accept-in-wake"
                        })
                }
                "item-387-stale-candidate" => {
                    name == "matter_resolve"
                        && args["operationId"] == "item-387-reject-old-candidate"
                }
                "answer-422" | "item-386-stale-reply" => {
                    name == "matter_post" && args["operationId"] == id
                }
                "run-escalate" => name == "escalate_worker_question",
                "run-answer" => name == "message_session",
                "rejected-epoch"
                | "rejected-revision"
                | "rejected-waiver"
                | "rejected-main-proof"
                | "rejected-foreign-proof" => {
                    name == "update_matter"
                        && args["patch"]["review"]["criteria"][0]["summary"] == id
                }

                "direct-forge" => {
                    name == "update_matter"
                        && args["patch"]["review"]["candidate"]["evidenceRefs"][0]
                            == "tool-result://forged"
                }
                "direct-review" => {
                    name == "update_matter"
                        && args["patch"]["review"].is_object()
                        && args["patch"]["review"]["candidate"]["evidenceRefs"][0]
                            != "tool-result://forged"
                        && !args["patch"]["review"]["criteria"][0]["summary"]
                            .as_str()
                            .is_some_and(|text| text.starts_with("rejected-"))
                }
                "direct-deliver" => {
                    name == "update_matter" && args["patch"]["status"] == "delivered"
                }
                _ => false,
            };
            matches.then(|| call["id"].as_str()).flatten()
        })?;
    messages.iter().rev().find_map(|message| {
        if message["role"] == "tool" && message["tool_call_id"] == call_id {
            serde_json::from_str(message["content"].as_str()?).ok()
        } else {
            None
        }
    })
}

fn call(id: &str, tool: &str, args: Value) -> String {
    sse_tool_call_response(id, tool, &args.to_string())
}

fn live_matter_context(body: &Value) -> Option<Value> {
    body["messages"]
        .as_array()?
        .iter()
        .rev()
        .find_map(|message| {
            let content = message["content"].as_str()?;
            let context = content
                .split_once("<matter-data>")?
                .1
                .split_once("</matter-data>")?
                .0;
            let context: Value = serde_json::from_str(context).ok()?;
            context["matter"]
                .is_object()
                .then(|| context["matter"].clone())
        })
}

async fn wait_for_matter(
    client: &mut LiveTestClient,
    scope: &str,
    id: &str,
    predicate: impl Fn(&Value) -> bool,
) -> Value {
    wait_for_matter_with_limit(client, scope, id, 18, predicate).await
}
async fn wait_for_matter_with_limit(
    client: &mut LiveTestClient,
    scope: &str,
    id: &str,
    seconds: u64,
    predicate: impl Fn(&Value) -> bool,
) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(seconds);
    loop {
        let result = client
            .call(
                "project.matter.get",
                json!({"workspaceId":scope,"matterId":id}),
            )
            .await;
        if predicate(&result) {
            return result;
        }
        if tokio::time::Instant::now() >= deadline {
            let status = client
                .call("project.bot.hostStatus", json!({"workspaceId":scope}))
                .await;
            let history = client
                .call(
                    "project.bot.readConversation",
                    json!({
                        "workspaceId":scope,"matterId":result["matter"]["matterId"]
                    }),
                )
                .await;
            panic!(
                "Matter {id} did not reach the expected state: {result}\nstatus: {status}\nthread: {history}"
            );
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn wait_for_answered(home: &Path, main: &str, input: &str) {
    let db = rusqlite::Connection::open_with_flags(
        home.join(peer_store::matter::MATTER_DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let (state,phase):(String,String)=db.query_row("SELECT a.state,s.phase FROM turn_attempts a JOIN foreground_execution_state s USING(attempt_id) WHERE a.input_id=? AND a.logical_conversation_id=?",[input,main],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
        if state == "answered" {
            assert_eq!(phase, "closed");
            break;
        }
        assert!(
            state == "running" && tokio::time::Instant::now() < deadline,
            "{state} {phase}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn adr147_direct_matter_uses_its_own_indexed_evidence_and_rejects_a_forgery() {
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let foreign_workspace = TempDir::new().unwrap();
    init_committed_task_repo(workspace.path());
    init_committed_task_repo(foreign_workspace.path());
    for path in [workspace.path(), foreign_workspace.path()] {
        fs::write(path.join("proof.txt"), "Dossier evidence on disk").unwrap();
    }
    let unowned = Arc::new(std::sync::Mutex::new(HashMap::<String, String>::new()));
    let proofs = Arc::clone(&unowned);
    let (endpoint, observed, stop) = dossier_model(move |body| {
        if let Some(receipt) = tool_output(body, "direct-deliver") {
            assert_eq!(receipt["status"], "delivered", "{receipt}");
            return sse_text_response("Verified proof.txt and recorded its evidence.");
        }
        if let Some(receipt) = tool_output(body, "direct-review") {
            assert_eq!(receipt["ok"], true, "{receipt}");
            return call("direct-deliver", "update_matter", json!({
                "matterId":receipt["matterId"],"revision":receipt["revision"],"briefRevision":receipt["briefRevision"],
                "patch":{"status":"delivered","delivery":{"summary":"Read proof.txt from the Matter thread.","reviewId":receipt["reviewId"]}}
            }));
        }
        if let Some(context) = live_matter_context(body) {
            let proof = tool_output(body, "direct-proof");
            let proof_ref = proof.as_ref().and_then(|output| output["evidenceRef"].as_str());
            let forged = tool_output(body, "direct-forge");
            if let Some(result) = &forged {
                assert_eq!(result["ok"], false, "{result}");
            }
            return match (proof_ref, forged.is_some()) {
                (Some(reference), tried_forge) => {
                    if tried_forge {
                        for id in ["rejected-main-proof", "rejected-foreign-proof"] {
                            if let Some(result) = tool_output(body, id) {
                                assert_eq!(result["ok"], false, "{id}: {result}");
                                continue;
                            }
                            let unowned = proofs.lock().unwrap();
                            return call(id, "update_matter", json!({
                                "matterId":context["target"]["matterId"],"revision":context["revision"],"briefRevision":context["briefRevision"],
                                "patch":{"review":{"candidate":{"kind":"direct","evidenceRefs":[unowned[id]]},"criteria":[{
                                    "criterionId":"matter","status":"met","evidenceRefs":[unowned[id]],"summary":id
                                }]}}
                            }));
                        }
                    }
                    let target = if tried_forge { reference } else { "tool-result://forged" };
                    call(if tried_forge { "direct-review" } else { "direct-forge" }, "update_matter", json!({
                        "matterId": context["target"]["matterId"], "revision":context["revision"],"briefRevision":context["briefRevision"],
                        "patch":{"review":{"candidate":{"kind":"direct","evidenceRefs":[target]},"criteria":[{
                            "criterionId":"matter","status":"met","evidenceRefs":[target],"summary":"Read the exact proof text from disk."
                        }]}}
                    }))
                }
                _ => call("direct-proof", "read_file", json!({"path":"proof.txt"})),
            };
        }
        if tool_output(body, "open-direct-matter").is_some() {
            return sse_text_response("I opened the task dossier.");
        }
        let request = original_user_inputs(body).last().copied().unwrap();
        if request.contains("record the direct proof") {
            return call("open-direct-matter", "create_matter", json!({"brief":{
                "title":"Check proof file","goal":"Read the proof file directly in this Matter",
                "doneMeans":"The proof text has been read from disk."
            }}));
        }
        for id in ["rejected-main-proof", "rejected-foreign-proof"] {
            if request.contains(id) {
                if let Some(proof) = tool_output(body, "direct-proof") {
                    assert!(proof.to_string().contains("Dossier evidence on disk"), "{proof}");
                    return sse_text_response("Read the proof in main chat without opening a Matter.");
                }
                return call("direct-proof", "read_file", json!({"path":"proof.txt"}));
            }
        }
        sse_text_response("A short reply stays in the main chat.")
    }).await;
    let (mut client, handle) =
        spawn_live_server(home.path(), Some(make_test_loader(endpoint.clone()))).await;
    let bot = client
        .call(
            "project.bot.create",
            json!({
                "path":workspace.path(),"name":"ADR 147 direct","startFamiliarize":false
            }),
        )
        .await;
    let scope = bot["profile"]["workspaceId"].as_str().unwrap();
    let db = rusqlite::Connection::open_with_flags(
        home.path().join(peer_store::matter::MATTER_DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let logical = |scope: &str| {
        db.query_row(
            "SELECT logical_conversation_id FROM logical_conversations WHERE workspace_id=?",
            [scope],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    };
    let main = logical(scope);
    client
        .call(
            "project.bot.hostConfigure",
            json!({"enabled":true,"heartbeatIntervalMs":60}),
        )
        .await;
    assert_eq!(
        client
            .call(
                "project.bot.submitInput",
                json!({
                    "workspaceId":scope,"inputId":"short-answer","text":"Please say hello."
                })
            )
            .await["ok"],
        true
    );
    expect_thread_reply(
        &mut client,
        json!({"workspaceId":scope}),
        "A short reply stays in the main chat.",
    )
    .await;
    let foreign_bot = client
        .call(
            "project.bot.create",
            json!({
                "path":foreign_workspace.path(),"name":"ADR 147 foreign","startFamiliarize":false
            }),
        )
        .await;
    let foreign_scope = foreign_bot["profile"]["workspaceId"].as_str().unwrap();
    for (id, source_scope) in [
        ("rejected-main-proof", scope),
        ("rejected-foreign-proof", foreign_scope),
    ] {
        let conversation = logical(source_scope);
        assert_eq!(client.call("project.bot.submitInput", json!({
            "workspaceId":source_scope,"inputId":id,"text":format!("Read proof.txt once in this chat. Test identity: {id}.")
        })).await["ok"], true);
        expect_thread_reply(
            &mut client,
            json!({"workspaceId":source_scope}),
            "Read the proof in main chat without opening a Matter.",
        )
        .await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let reference = loop {
            let read=db.query_row("SELECT seg.value->>'toolCallId' FROM foreground_execution_records r, json_each(r.record_json,'$.segments') seg WHERE r.logical_conversation_id=? AND r.record_json->>'kind'='direct_tool_step' AND seg.value->>'$.result.capabilityId'='local.file.read' AND seg.value->>'$.result.status'='success' AND seg.value->>'$.result.output.path'='proof.txt'",[&conversation],|r|r.get::<_,String>(0));
            match read {
                Ok(call) => break format!("tool-result://{call}"),
                Err(rusqlite::Error::QueryReturnedNoRows) => {}
                Err(e) => panic!("evidence: {e}"),
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "main tool Evidence was absent for {id}"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        };
        assert!(reference.starts_with("tool-result://"));
        unowned.lock().unwrap().insert(id.to_owned(), reference);
        assert_eq!(
            client
                .call("project.matter.list", json!({"workspaceId":source_scope}))
                .await["activeCount"],
            0
        );
    }
    assert_eq!(client.call("project.bot.submitInput", json!({
        "workspaceId":scope,"inputId":"direct-dossier","text":"Please record the direct proof in a Matter."
    })).await["ok"], true);
    let created = wait_for_matter(&mut client, scope, "#1", |r| {
        r["matter"]["matterId"].is_string()
    })
    .await;
    let target = &created["matter"]["matterId"];
    assert_eq!(client.call("project.bot.submitInput",json!({"workspaceId":scope,"matterId":target,"inputId":"direct-check","text":"Read proof.txt, review the evidence and deliver."})).await["ok"],true);
    let result = wait_for_matter_with_limit(&mut client, scope, "#1", 60, |result| {
        result["matter"]["status"] == "delivered"
    })
    .await;
    assert_eq!(result["matter"]["originChatId"], main);
    assert_eq!(
        result["matter"]["originMessageId"],
        db.query_row("SELECT input_ref FROM turn_attempts WHERE logical_conversation_id=? AND input_id='direct-dossier'",[&main],|r|r.get::<_,String>(0)).unwrap()
    );
    assert_eq!(result["matter"]["doneMeans"][0]["status"], "met");
    assert_eq!(result["runs"], json!([]));
    assert_eq!(result["matter"]["delivery"]["acceptance"], Value::Null);
    assert!(
        result["matter"]["delivery"]["evidenceRefs"][0]
            .as_str()
            .is_some_and(|value| value.starts_with("tool-result://"))
    );
    assert!(
        observed
            .lock()
            .await
            .iter()
            .any(|request| tool_output(request, "direct-forge").is_some())
    );
    let id = result["matter"]["matterId"].as_str().unwrap().to_owned();
    assert_eq!(
        result["matter"]["delivery"]["review"]["candidateVersion"]["kind"],
        "direct"
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM memory_delivery_candidates WHERE matter_id=?",
            [&id],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    let cards = || {
        let mut stmt=db.prepare("SELECT payload_json FROM timeline_outbox WHERE target_logical_conversation_id=? AND entity_kind='delivery' AND purpose='card' AND payload_json->>'matterId'=? AND state='acked' AND EXISTS (SELECT 1 FROM message_index i WHERE i.message_id=timeline_outbox.deterministic_message_id AND i.payload_digest=timeline_outbox.payload_digest)").unwrap();
        stmt.query_map([&main, &id], |row| row.get::<_, String>(0))
            .unwrap()
            .map(|r| serde_json::from_str::<Value>(&r.unwrap()).unwrap())
            .collect::<Vec<_>>()
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while cards().is_empty() {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(cards().len(), 1);
    let page = client
        .call("page.get", json!({"pageId":format!("matter:{scope}:{id}")}))
        .await;
    assert_eq!(page["record"]["status"], "delivered", "{page}");
    assert_eq!(page["record"]["verifiedCount"], 1, "{page}");
    assert_eq!(page["record"]["checkCount"], 1, "{page}");
    let card = cards().pop().unwrap();
    assert!(
        result["activityPage"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| {
                row["activityId"] == card["activityId"] && row["kind"] == "matter_delivered"
            })
    );
    wait_for_answered(home.path(), &main, "direct-check").await;
    client.shutdown(handle).await;

    let (mut restarted, handle) =
        spawn_live_server(home.path(), Some(make_test_loader(endpoint))).await;
    restarted
        .call(
            "project.bot.hostConfigure",
            json!({"enabled":true,"heartbeatIntervalMs":60}),
        )
        .await;
    let persisted = wait_for_matter(&mut restarted, scope, &id, |result| {
        result["matter"]["status"] == "delivered"
    })
    .await;
    assert_eq!(
        persisted["matter"]["delivery"],
        result["matter"]["delivery"]
    );
    assert_eq!(cards().len(), 1);
    restarted.shutdown(handle).await;
    // Against this isolated, stopped fixture, verify a stale snapshot cannot
    // authorize even the real tool triplet that just passed review.
    let refs = vec![
        result["matter"]["delivery"]["evidenceRefs"][0]
            .as_str()
            .unwrap()
            .to_owned(),
    ];
    let store = peer_store::matter::MatterStore::new(home.path()).with_registration(|home, w| {
        peer_project_agent::BotProfileStore::new(home)
            .read(w)?
            .registration_id
    });
    let available = || {
        store
            .require(
                scope,
                peer_store::matter::MatterQuery::foreground_steps(Some(&id), &refs),
            )
            .is_ok_and(|v| v.len() == 1)
    };
    assert!(available());
    let fixture =
        rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE)).unwrap();
    fixture
        .execute(
            "UPDATE matters SET brief_revision=brief_revision+1 WHERE matter_id=?",
            [&id],
        )
        .unwrap();
    assert!(!available());
    fixture.execute("UPDATE matters SET brief_revision=brief_revision-1,brief_json=json_set(brief_json,'$.deliveryHistory',json('[{}]')) WHERE matter_id=?",[&id]).unwrap();
    assert!(!available());
    fixture.execute("UPDATE matters SET brief_json=json_set(brief_json,'$.deliveryHistory',json('[]')) WHERE matter_id=?",[&id]).unwrap();
    assert!(available());
    fixture.execute("INSERT INTO foreground_boundaries SELECT ?1,coalesce(max(generation),0)+1,'rotate-test',1,'reset',NULL,'reset-test','test',1 FROM foreground_boundaries WHERE logical_conversation_id=?1",[&main]).unwrap();
    assert!(!available());
    stop.cancel();
}

fn admit_missing_pack(body: &Value, reply: String) -> String {
    const MAP: &[(&str, &str)] = &[
        ("create_matter", "legacy_matter"),
        ("update_matter", "legacy_matter"),
        ("comment_matter", "legacy_matter"),
        ("dispatch_matter_run", "legacy_matter"),
        ("list_matters", "legacy_matter"),
        ("read_matter", "legacy_matter"),
        ("cancel_empty_draft_matter", "legacy_matter"),
        ("spawn_session", "session_ops"),
        ("get_session", "session_ops"),
        ("list_sessions", "session_ops"),
        ("wait_for_sessions", "session_ops"),
    ];
    for (tool, pack) in MAP {
        let needle = format!(
            "\"name\":{tool_json}",
            tool_json = serde_json::to_string(tool).unwrap()
        );
        if reply.contains(&needle)
            && !tool_available(body, tool)
            && tool_available(body, "activate_skill_pack")
        {
            return call(
                &format!("activate-{pack}"),
                "activate_skill_pack",
                json!({"packs":[pack]}),
            );
        }
    }
    reply
}

fn tool_available(body: &Value, name: &str) -> bool {
    body["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|tool| tool["function"]["name"] == name)
}

fn git(workspace: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(workspace)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[tokio::test]
async fn adr147_isolated_run_decision_review_acceptance_delivery() {
    async fn wait_for_matter(
        client: &mut super::persistent_workspace::WorkspaceDaemon,
        scope: &str,
        id: &str,
        predicate: impl Fn(&Value) -> bool,
    ) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let d = client
                .rpc(
                    "project.matter.get",
                    json!({"workspaceId":scope,"matterId":id}),
                )
                .await;
            if predicate(&d) {
                return d;
            }
            assert!(tokio::time::Instant::now() < deadline, "{d}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let remote = TempDir::new().unwrap();
    init_committed_task_repo(workspace.path());
    git(remote.path(), &["init", "--bare", "-b", "main"]);
    git(
        workspace.path(),
        &["remote", "add", "origin", remote.path().to_str().unwrap()],
    );
    git(workspace.path(), &["push", "origin", "main"]);
    let remote_refs = git(remote.path(), &["show-ref"]);
    let head = git(workspace.path(), &["rev-parse", "HEAD"]);
    let index = git(workspace.path(), &["ls-files", "--stage"]);
    let dirty = git(workspace.path(), &["status", "--porcelain"]);
    let (endpoint, observed, stop) = dossier_model(move |body| {
        if tool_available(body, "request_parent_input") {
            let history = body["messages"].to_string();
            if history.contains("Recorded user decision: Choice 5") {
                if let Some(receipt) = tool_output(body, "worker-write") {
                    assert_ne!(receipt["ok"], false, "{receipt}");
                    if let Some(commit) = tool_output(body, "worker-commit") {
                        assert!(commit["output"]["commitSha"].is_string() || commit["commitSha"].is_string(), "{commit}");
                        return sse_text_response("I wrote result.txt with choice 5 and checked the result.");
                    }
                    return call("worker-commit", "commit_task_changes", json!({"paths":["result.txt"],"message":"Record choice"}));
                }
                return call("worker-write", "write_file", json!({
                    "path":"result.txt","content":"Recorded choice 5"
                }));
            }
            return call("worker-question", "request_parent_input", json!({
                "question":"Which of the five choices should be written?",
                "context":"This choice controls the isolated file contents.",
                "kind":"decision",
                "options":(1..=5).map(|n| json!({
                    "id":format!("choice-{n}"),"label":format!("Choice {n}"),"summary":format!("Write choice {n}."),
                })).collect::<Vec<_>>(),
            }));
        }
        if tool_available(body,"emit_decision_gate"){
            assert!(tool_available(body,"answer_worker"));
            return call("escalate","emit_decision_gate",json!({"questions":[{"questionId":"choice","prompt":"Which option should be written?","options":(1..=5).map(|n|json!({"id":format!("choice-{n}"),"label":format!("Choice {n}"),"recommended":n==1})).collect::<Vec<_>>(),"allowFreeText":false}]}))
        }
        if body["messages"].to_string().contains("Summarize the recorded decision") {return sse_text_response("Decision recorded.");}
        if body["messages"].to_string().contains("Write a concise final receipt"){
            assert!(!tool_available(body,"update_matter") && !tool_available(body,"matter_resolve"));
            return sse_text_response("Worker finished. Review the result.");
        }
        if body["messages"]
            .to_string()
            .contains("[Autonomous Progression Wake]")
        {
            assert!(
                tool_available(body, "matter_dispatch") && tool_available(body, "matter_read")
            );
            return sse_text_response("Worker finished. Review the result.");
        }
        if !body["messages"].to_string().contains("Delegate a verifiable isolated file write") && tool_available(body,"read_file") && live_matter_context(body).is_none() && !tool_available(body,"create_matter"){
            if let Some(proof)=tool_output(body,"direct-proof"){
                assert!(proof.to_string().contains("Recorded choice 5"),"{proof}");
                return sse_text_response(&json!({"passed":true,"summary":"Verified recorded choice.","failedCriteria":[],"missingEvidence":[],"risks":[],"evidenceRefs":proof["evidenceRefs"]}).to_string())
            }
            return call("check-result","read_file",json!({"path":"result.txt"}));
        }
        if let Some(ctx) = live_matter_context(body) {
            if let Some(delivered) = tool_output(body, "direct-deliver") {
                assert_eq!(delivered["status"], "delivered", "{delivered}");
                return sse_text_response("The task dossier is closed.");
            }
            if let Some(result) = tool_output(body, "direct-review") {
                assert_eq!(result["ok"], true, "{result}");
                return sse_text_response("The Worker completed the isolated file and I verified its indexed write Evidence.");
            }
            if let Some(run) = ctx["runs"].as_array().and_then(|runs| runs.first()) {
                if run["hostStatus"] == "accepted" {
                    return call("close-run-matter", "update_matter", json!({
                        "matterId":ctx["target"]["matterId"],"revision":ctx["revision"],"briefRevision":ctx["briefRevision"],
                        "patch":{"status":"delivered","delivery":{"summary":"Verified recorded choice 5 in the isolated Run. The Worker mentioned #123 in prose.","reviewId":ctx["review"]["reviewId"]}}
                    }));
                }
                if run["hostStatus"] == "result_ready" {
                    let proof = run["evidenceCatalog"].as_array().into_iter().flatten()
                        .find(|entry| entry["toolName"] == "write_file" && entry["evidenceRef"].as_str().is_some_and(|value| value.starts_with("tool-result://")))
                        .expect("Run exposes its real indexed write evidence");
                    let independent=run["evidenceCatalog"].as_array().unwrap().iter().find(|e|e["toolName"]=="read_file").expect("independent verifier evidence");
                    for probe in ["rejected-epoch", "rejected-revision", "rejected-waiver"] {
                        if let Some(result) = tool_output(body, probe) {
                            assert_eq!(result["ok"], false, "{probe}: {result}");
                            continue;
                        }
                        let mut candidate = json!({"sessionId":run["sessionId"],"followUpEpoch":run["followUpEpoch"],
                            "resultRevision":run["resultRevision"]});
                        let mut criterion = json!({"criterionId":"matter","status":"met",
                            "evidenceRefs":[proof["evidenceRef"]],"summary":probe});
                        match probe {
                            "rejected-epoch" => candidate["followUpEpoch"] = json!(run["followUpEpoch"].as_u64().unwrap() + 1),
                            "rejected-revision" => candidate["resultRevision"] = json!("stale-result"),
                            _ => {
                                criterion["status"] = json!("waived");
                                criterion["waiverReceiptRef"] = json!("forged-user-receipt");
                            }
                        }
                        return call(probe, "update_matter", json!({
                            "matterId":ctx["target"]["matterId"],"revision":ctx["revision"],"briefRevision":ctx["briefRevision"],
                            "patch":{"review":{"candidate":candidate,"criteria":[criterion]}}
                        }));
                    }
                    return call("review-run-matter", "update_matter", json!({
                        "matterId":ctx["target"]["matterId"],"revision":ctx["revision"],"briefRevision":ctx["briefRevision"],
                        "patch":{"review":{"candidate":{"sessionId":run["sessionId"],"followUpEpoch":run["followUpEpoch"],"resultRevision":run["resultRevision"]},
                            "criteria":[{"criterionId":"matter","status":"met","evidenceRefs":[proof["evidenceRef"],independent["evidenceRef"]],"summary":"The isolated file write contains the selected fifth option."}]}}
                    }));
                }
            }
            return sse_text_response("NO_REPLY");
        }
        if let Some(dispatch) = tool_output(body, "dispatch-run-matter") {
            assert_eq!(dispatch["ok"], true, "{dispatch}");
            return sse_text_response("The isolated Worker was dispatched.");
        }
        if let Some(created) = tool_output(body, "open-direct-matter") {
            assert_eq!(created["ok"], true, "{created}");
            return call("dispatch-run-matter", "dispatch_matter_run", json!({
                "matterId":created["matterId"], "revision":created["revision"],
                "run":{"executionMode":"write","instruction":"Ask which of five choices to write, then write result.txt in the isolated checkout.","requiredCapabilities":["local.file.write"],"isolation":"worktree","requireIndependentVerifier":true}
            }));
        }
        call("create-run-matter", "create_matter", json!({"brief":{
            "title":"Write chosen option","goal":"Write the user's chosen option to result.txt in the isolated checkout",
            "doneMeans":"The Worktree contains result.txt with the user's selected option."
        }}))
    }).await;

    let mut client = super::persistent_workspace::WorkspaceDaemon::start(
        home.path(),
        Some(make_test_loader(endpoint.clone())),
    )
    .await;
    let bot = client
        .rpc(
            "project.bot.create",
            json!({
                "path":workspace.path(),"name":"ADR 147 isolated","startFamiliarize":false
            }),
        )
        .await;
    let scope = bot["profile"]["workspaceId"].as_str().unwrap();
    let main = anchor_main(home.path(), scope);
    let policies = PolicyStore::new(home.path());
    let now = peer_project_agent::now_iso();
    policies
        .initialize(LocalAccessLevel::FullLocal, &now, None)
        .unwrap();
    let policy = policies.read_or_register(scope, &now).unwrap();
    policies
        .update_existing(scope, policy.revision, LocalAccessLevel::FullLocal, &now)
        .unwrap();
    let updated = client
        .rpc(
            "project.profile.update",
            json!({
                "workspaceId":scope,"planApproval":"never"
            }),
        )
        .await;
    assert_eq!(updated["ok"], true, "{updated}");
    client
        .rpc(
            "project.bot.hostConfigure",
            json!({"enabled":true,"heartbeatIntervalMs":60}),
        )
        .await;
    assert_eq!(client.rpc("project.bot.submitInput", json!({
        "workspaceId":scope,"inputId":"isolated-dossier","text":"Delegate a verifiable isolated file write. Ask me which of five choices to use."
    })).await["ok"], true);
    let waiting = wait_for_matter(&mut client, scope, "#1", |detail| {
        detail["matter"]["openGate"]["questions"][0]["options"]
            .as_array()
            .is_some_and(|q| q.len() == 5)
    })
    .await;
    let id = waiting["matter"]["matterId"].as_str().unwrap();
    let gate = &waiting["matter"]["openGate"];
    let request = json!({"version":1,"workspaceId":scope,"matterId":id,"operationId":"choice-five","gateId":gate["gateId"],"expectedVersion":gate["version"],"expectedMatterVersion":gate["expectedMatterVersion"],"answers":[{"questionId":"choice","optionId":"choice-5"}]});
    let mut stale = request.clone();
    stale["expectedVersion"] = json!(0);
    assert_eq!(
        client.rpc("project.matter.answer_gate", stale).await["code"],
        "INVALID_INPUT"
    );
    let answer = client
        .rpc("project.matter.answer_gate", request.clone())
        .await;
    assert_eq!(answer["ok"], true, "{answer}");
    let mut replay = answer.clone();
    replay["replayed"] = json!(true);
    assert_eq!(
        client
            .rpc("project.matter.answer_gate", request.clone())
            .await,
        replay
    );
    let mut conflict = request;
    conflict["answers"][0]["optionId"] = json!("choice-4");
    assert_eq!(
        client.rpc("project.matter.answer_gate", conflict).await["code"],
        "IDEMPOTENCY_CONFLICT"
    );
    wait_for_worker_review(home.path(), scope, id).await;
    assert_eq!(client.rpc("project.bot.submitInput",json!({"workspaceId":scope,"matterId":id,"inputId":"review-on-L","text":"Review the isolated result."})).await["ok"],true);
    let accepted = wait_for_matter(&mut client, scope, id, |detail| {
        detail["runs"][0]["acceptance"]["acceptedAt"].is_string()
    })
    .await;
    let acceptance = accepted["runs"][0]["acceptance"].clone();
    assert_eq!(acceptance["acceptedBy"], "policy");
    assert_ne!(accepted["matter"]["status"], "delivered");
    wait_for_answered(home.path(), &main, "review-on-L").await;
    client.shutdown().await;
    let mut client = super::persistent_workspace::WorkspaceDaemon::start(
        home.path(),
        Some(make_test_loader(endpoint)),
    )
    .await;
    client
        .rpc(
            "project.bot.hostConfigure",
            json!({"enabled":true,"heartbeatIntervalMs":60}),
        )
        .await;
    assert_eq!(client.rpc("project.bot.submitInput",json!({"workspaceId":scope,"matterId":id,"inputId":"deliver-on-L","text":"Deliver the verified review."})).await["ok"],true);
    let delivered = wait_for_matter(&mut client, scope, id, |detail| {
        detail["matter"]["status"] == "delivered"
    })
    .await;
    let matter = &delivered["matter"];
    assert_eq!(matter["originChatId"], main);
    assert_eq!(
        matter["originMessageId"],
        anchor(home.path(), scope, "isolated-dossier")
    );
    assert_eq!(matter["doneMeans"][0]["status"], "met");
    assert_eq!(matter["delivery"]["acceptance"], acceptance);
    wait_for_answered(home.path(), &main, "deliver-on-L").await;
    let run = &delivered["runs"][0];
    let session = client
        .rpc(
            "project.bot.getSession",
            json!({
                "sessionId":run["sessionId"],"detail":"report"
            }),
        )
        .await;
    let history = client.rpc("project.bot.listSessions", json!({
        "workspaceId":scope,"scope":"history","query":"Write chosen option","foldMatterOwners":true,"limit":1
    })).await;
    assert_eq!(history["totalCount"], 1, "{history}");
    for owner in [&session["session"], &history["sessions"][0]] {
        assert_eq!(owner["matterId"], id, "{owner}");
        assert_eq!(owner["matterNumber"], matter["number"]);
        assert_eq!(owner["followUpEpoch"], run["followUpEpoch"]);
        assert_eq!(owner["runAvailable"], true);
    }
    let worktree = Path::new(run["deliveryBinding"]["worktreePath"].as_str().unwrap());
    assert_ne!(worktree, workspace.path().canonicalize().unwrap());
    assert_eq!(
        fs::read_to_string(worktree.join("result.txt")).unwrap(),
        "Recorded choice 5"
    );
    assert_eq!(git(workspace.path(), &["rev-parse", "HEAD"]), head);
    assert_eq!(git(workspace.path(), &["ls-files", "--stage"]), index);
    assert_eq!(git(workspace.path(), &["status", "--porcelain"]), dirty);
    let items = delivered["activityPage"]["items"].as_array().unwrap();
    let seq = |kind: &str| {
        items.iter().find(|item| item["kind"] == kind).unwrap()["seq"]
            .as_u64()
            .unwrap()
    };
    assert!(seq("run_dispatched") < seq("decision_asked"));
    assert!(seq("decision_asked") < seq("decision_answered"));
    assert!(seq("run_settled") < seq("matter_reviewed"));
    assert!(seq("matter_reviewed") < seq("run_accepted"));
    assert!(seq("run_accepted") < seq("matter_delivered"));
    assert!(
        items
            .iter()
            .any(|item| item["kind"] == "worker_coordination")
    );
    let answered = items
        .iter()
        .find(|item| item["kind"] == "decision_answered")
        .unwrap();
    assert_eq!(answered["payload"]["gateId"], gate["gateId"]);
    let db = rusqlite::Connection::open_with_flags(
        home.path().join(peer_store::matter::MATTER_DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    assert_eq!(db.query_row("SELECT count(*) FROM worker_question_gates g JOIN worker_mailbox a ON a.run_id=g.run_id AND a.epoch=g.epoch AND a.reply_to_seq=g.question_seq WHERE g.gate_id=? AND a.kind='answer' AND a.state='acked' AND a.payload_json->>'answer'='Choice 5'",[gate["gateId"].as_str().unwrap()],|r|r.get::<_,i64>(0)).unwrap(),1);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        let cards=db.query_row("SELECT count(*) FROM timeline_outbox t JOIN message_index i ON i.message_id=t.deterministic_message_id AND i.payload_digest=t.payload_digest WHERE t.target_logical_conversation_id=? AND t.entity_kind='delivery' AND t.purpose='card' AND t.payload_json->>'matterId'=? AND t.state='acked'",[main.as_str(),id],|r|r.get::<_,i64>(0)).unwrap();
        if cards > 0 {
            assert_eq!(cards, 1);
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    drop(db);
    let mut page = client
        .rpc(
            "project.matter.get",
            json!({
                "workspaceId":scope,"matterId":id,"page":{"activityLimit":1}
            }),
        )
        .await["activityPage"]
        .clone();
    let snapshot = page["snapshotSeq"].clone();
    let watermarks = page["watermarks"].clone();
    let comment = client.rpc("project.matter.comment", json!({
        "workspaceId":scope,"matterId":id,"operationId":"late-comment","body":"After the snapshot"
    })).await;
    assert_eq!(comment["ok"], true, "{comment}");
    let mut visited = Vec::new();
    loop {
        visited.push(page["items"][0]["seq"].as_u64().unwrap());
        let Some(cursor) = page["nextCursor"].as_str() else {
            break;
        };
        let detail = client.rpc("project.matter.get", json!({
            "workspaceId":scope,"matterId":id,"page":{"activityCursor":cursor,"activityLimit":1}
        })).await;
        assert_eq!(detail["ok"], true, "{detail}");
        page = detail["activityPage"].clone();
        assert_eq!(page["snapshotSeq"], snapshot);
        assert_eq!(page["watermarks"], watermarks);
    }
    assert_eq!(
        visited,
        (1..=snapshot.as_u64().unwrap()).rev().collect::<Vec<_>>()
    );

    let resources = matter["delivery"]["deliverables"].as_array().unwrap();
    assert!(!resources.iter().any(|item| item["kind"] == "pr"));
    let worktree_item = resources
        .iter()
        .find(|item| item["kind"] == "worktree")
        .unwrap();
    let branch = resources
        .iter()
        .find(|item| item["kind"] == "branch")
        .unwrap();
    let resolve = |item: &Value| json!({"workspaceId":scope,"matterId":id,"deliverableId":item["deliverableId"]});
    let file = resources
        .iter()
        .find(|item| item["kind"] == "file")
        .unwrap();
    let diff = resources
        .iter()
        .find(|item| item["kind"] == "diff")
        .unwrap();
    let opened = client
        .rpc("project.matter.resolve_deliverable", resolve(file))
        .await;
    assert_eq!(opened["text"], "Recorded choice 5", "{opened}");
    let opened = client
        .rpc("project.matter.resolve_deliverable", resolve(diff))
        .await;
    assert!(
        opened["text"]
            .as_str()
            .is_some_and(|text| text.contains("+Recorded choice 5")),
        "{opened}"
    );
    let available = client
        .rpc("project.matter.resolve_deliverable", resolve(worktree_item))
        .await;
    assert_eq!(available["path"], worktree.to_str().unwrap(), "{available}");
    let result_file = worktree.join("result.txt");
    let original = worktree.join("result-original.txt");
    fs::rename(&result_file, &original).unwrap();
    fs::write(&result_file, "Recorded choice 5").unwrap();
    let replaced = client
        .rpc("project.matter.resolve_deliverable", resolve(file))
        .await;
    assert_eq!(replaced["code"], "FILE_IDENTITY_CHANGED", "{replaced}");
    fs::remove_file(&result_file).unwrap();
    fs::rename(&original, &result_file).unwrap();
    git(
        worktree,
        &[
            "-c",
            "user.name=Peer Test",
            "-c",
            "user.email=peer-test@example.test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-m",
            "Advance the test Worktree branch",
        ],
    );
    let drift = client
        .rpc("project.matter.resolve_deliverable", resolve(branch))
        .await;
    assert_eq!(drift["code"], "GIT_BRANCH_DRIFTED", "{drift}");
    git(
        workspace.path(),
        &["worktree", "remove", "--force", worktree.to_str().unwrap()],
    );
    let unavailable = client
        .rpc("project.matter.resolve_deliverable", resolve(worktree_item))
        .await;
    assert_eq!(unavailable["code"], "WORKTREE_MISSING", "{unavailable}");
    assert_eq!(git(workspace.path(), &["rev-parse", "HEAD"]), head);
    assert_eq!(git(workspace.path(), &["ls-files", "--stage"]), index);
    assert_eq!(git(workspace.path(), &["status", "--porcelain"]), dirty);
    assert_eq!(git(remote.path(), &["show-ref"]), remote_refs);

    assert!(
        observed
            .lock()
            .await
            .iter()
            .any(|body| { body["messages"].to_string().contains("Choice 5") })
    );
    client.shutdown().await;

    // A broken non-task index cannot affect the bound mailbox projection.
    let models = home
        .path()
        .join("project-runtime")
        .join(scope)
        .join(".read-models");
    fs::create_dir_all(&models).unwrap();
    fs::write(models.join("coordination-current.json"), b"corrupt").unwrap();
    let query = peer_protocol::CoordinationLogQuery {
        workspace_id: scope.to_owned(),
        session_id: None,
        follow_up_epoch: None,
        matter_id: Some(id.to_owned()),
        before_cursor: None,
        limit: None,
    };
    peer_project_agent::coordination_log(home.path(), &query).unwrap();
    let detail = peer_project_agent::matter::MatterService::new(home.path())
        .get(scope, id, &Default::default())
        .unwrap();
    let answered = detail["activityPage"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["kind"] == "decision_answered")
        .unwrap();
    assert_eq!(answered["payload"]["gateId"], gate["gateId"]);
    stop.cancel();
}

/// Run first on the RC.51 baseline with PEER_ADR147_UPGRADE_STAGE=seed, then
/// on the candidate with PEER_ADR147_UPGRADE_STAGE=recover and the same
/// PEER_ADR147_UPGRADE_FIXTURE, an empty temp directory dedicated to this test.
#[tokio::test]
#[ignore = "requires the unupgraded RC.51 host and an isolated upgrade fixture"]
async fn adr147_migrates_a_real_accepted_run_without_replacing_acceptance() {
    let stage = std::env::var("PEER_ADR147_UPGRADE_STAGE").unwrap();
    let seed = match stage.as_str() {
        "seed" => true,
        "recover" => false,
        _ => panic!("expected seed or recover"),
    };
    let root = PathBuf::from(std::env::var_os("PEER_ADR147_UPGRADE_FIXTURE").unwrap());
    let home = root.join("data-home");
    let workspace = root.join("git");
    let receipt_path = root.join("upgrade-observations.json");
    if seed {
        fs::create_dir(&home).unwrap();
        fs::create_dir(&workspace).unwrap();
        init_committed_task_repo(&workspace);
    }
    let (endpoint, _, stop) = dossier_model(move |body| {
        if tool_available(body, "request_parent_input") {
            if let Some(write) = tool_output(body, "worker-write") {
                assert_ne!(write["ok"], false, "{write}");
                return sse_text_response("I wrote the original legacy result.");
            }
            return call("worker-write", "write_file", json!({
                "path":"legacy-result.txt","content":"Original accepted candidate"
            }));
        }
        if let Some(ctx) = live_matter_context(body) {
            if seed {
                return sse_text_response("The Worker has written the legacy result.");
            }
            if let Some(delivery) = tool_output(body, "direct-deliver") {
                assert_eq!(delivery["ok"], true, "{delivery}");
                return sse_text_response("I added the missing review and closed the legacy Matter.");
            }
            if let Some(review) = tool_output(body, "direct-review") {
                assert_eq!(review["ok"], true, "{review}");
                return call("close-legacy", "update_matter", json!({
                    "matterId":ctx["target"]["matterId"],"revision":review["revision"],"briefRevision":ctx["briefRevision"],
                    "patch":{"status":"delivered","delivery":{"summary":"Reviewed the original accepted write.","reviewId":review["reviewId"]}}
                }));
            }
            if let Some(run) = ctx["runs"].as_array().and_then(|runs| runs.first())
                && run["hostStatus"] == "accepted"
            {
                let write = run["evidenceCatalog"].as_array().into_iter().flatten()
                    .find(|evidence| evidence["toolName"] == "write_file")
                    .expect("the original indexed write is available for an upgraded review");
                return call("review-legacy", "update_matter", json!({
                    "matterId":ctx["target"]["matterId"],"revision":ctx["revision"],"briefRevision":ctx["briefRevision"],
                    "patch":{"review":{
                        "candidate":{"sessionId":run["sessionId"],"followUpEpoch":run["followUpEpoch"],"resultRevision":run["resultRevision"]},
                        "criteria":[{"criterionId":"matter","status":"met","evidenceRefs":[write["evidenceRef"]],
                            "summary":"Inspected the original successful isolated file write."}]
                    }}
                }));
            }
            return sse_text_response("NO_REPLY");
        }
        if !seed || tool_output(body, "dispatch-run-matter").is_some() {
            return sse_text_response("The legacy Worker was dispatched.");
        }
        if let Some(created) = tool_output(body, "open-direct-matter") {
            assert_eq!(created["ok"], true, "{created}");
            return call("dispatch-run-matter", "dispatch_matter_run", json!({
                "matterId":created["matterId"],"revision":created["revision"],
                "run":{"executionMode":"write","instruction":"Create legacy-result.txt in the isolated workspace.","requiredCapabilities":["local.file.write"],"isolation":"worktree"}
            }));
        }
        call("create-legacy", "create_matter", json!({"brief":{
            "title":"Original legacy work", "goal":"Write the legacy result in isolation",
            "doneMeans":"The isolated checkout contains legacy-result.txt."
        }}))
    }).await;
    let (mut client, handle) = spawn_live_server(&home, Some(make_test_loader(endpoint))).await;
    if seed {
        let bot = client
            .call(
                "project.bot.create",
                json!({
                    "path":workspace,"name":"RC.51 accepted fixture","startFamiliarize":false
                }),
            )
            .await;
        let scope = bot["profile"]["workspaceId"].as_str().unwrap();
        let policy = PolicyStore::new(&home);
        let now = peer_project_agent::now_iso();
        policy
            .initialize(LocalAccessLevel::FullLocal, &now, None)
            .unwrap();
        let snapshot = policy.read_or_register(scope, &now).unwrap();
        policy
            .update_existing(scope, snapshot.revision, LocalAccessLevel::FullLocal, &now)
            .unwrap();
        assert_eq!(
            client
                .call(
                    "project.profile.update",
                    json!({
                        "workspaceId":scope,"planApproval":"never"
                    })
                )
                .await["ok"],
            true
        );
        assert_eq!(
            client
                .call(
                    "project.bot.hostConfigure",
                    json!({
                        "enabled":true,"heartbeatIntervalMs":80
                    })
                )
                .await["ok"],
            true
        );
        assert_eq!(client.call("project.bot.submitInput", json!({
            "workspaceId":scope,"inputId":"legacy-run","text":"Delegate the legacy write in a Matter, and announce the result when ready."
        })).await["ok"], true);
        let result = wait_for_matter(&mut client, scope, "#1", |result| {
            result["runs"][0]["hostStatus"] == "accepted"
        })
        .await;
        assert_ne!(result["matter"]["status"], "delivered");
        assert_eq!(result["matter"]["review"], Value::Null);
        assert_eq!(
            result["activityPage"],
            Value::Null,
            "seed using the unupgraded host"
        );
        let plan = peer_project_agent::SessionSupervisor::new(&home, None)
            .find_plan_by_session(scope, result["runs"][0]["sessionId"].as_str().unwrap())
            .unwrap();
        let acceptance = &plan["resultAcceptance"];
        assert!(acceptance["acceptedAt"].is_string(), "{acceptance}");
        fs::write(
            &receipt_path,
            serde_json::to_vec_pretty(&json!({
                "workspaceId":scope,"matterId":result["matter"]["matterId"],"acceptance":acceptance
            }))
            .unwrap(),
        )
        .unwrap();
    } else {
        let original: Value = serde_json::from_slice(&fs::read(&receipt_path).unwrap()).unwrap();
        let scope = original["workspaceId"].as_str().unwrap();
        let id = original["matterId"].as_str().unwrap();
        let pending = client
            .call(
                "project.matter.get",
                json!({
                    "workspaceId":scope,"matterId":id
                }),
            )
            .await;
        assert!(
            pending["activityPage"].is_object(),
            "recover with the upgraded host"
        );
        assert_eq!(
            client
                .call(
                    "project.bot.hostConfigure",
                    json!({
                        "enabled":true,"heartbeatIntervalMs":80
                    })
                )
                .await["ok"],
            true
        );
        let result = wait_for_matter(&mut client, scope, id, |result| {
            result["matter"]["status"] == "delivered"
        })
        .await;
        assert_eq!(
            result["matter"]["delivery"]["acceptance"],
            original["acceptance"]
        );
        assert_eq!(result["matter"]["doneMeans"][0]["status"], "met");
        let write = result["matter"]["delivery"]["evidenceRefs"][0]
            .as_str()
            .unwrap();
        assert!(write.starts_with("tool-result://"));
        assert_eq!(git(&workspace, &["status", "--porcelain"]), "");
    }
    client.shutdown(handle).await;
    stop.cancel();
}

#[cfg(unix)]
#[tokio::test]
async fn failed_matter_handoff_uses_scoped_acp_spec_delivery_and_waiting() {
    verify_worker_matter_delivery(true, false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn non_git_native_write_matter_closes_with_verified_report() {
    verify_worker_matter_delivery(false, false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn r32_bound_matter_first_worker_uses_bot_roster() {
    verify_worker_matter_delivery(false, true).await;
}

#[cfg(unix)]
async fn verify_worker_matter_delivery(git_workspace: bool, use_roster: bool) {
    use std::os::unix::fs::PermissionsExt;
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let binaries = TempDir::new().unwrap();
    if git_workspace {
        init_committed_task_repo(workspace.path());
        fs::write(
            workspace.path().join("fixture-credential.txt"),
            "-----BEGIN PRIVATE KEY-----\nSYNTHETIC_KEY_MATERIAL\n-----END PRIVATE KEY-----\n",
        )
        .unwrap();
        fs::write(
            workspace.path().join("handoff-canary.txt"),
            "Pending verification\n",
        )
        .unwrap();
        git(
            workspace.path(),
            &["add", "fixture-credential.txt", "handoff-canary.txt"],
        );
        git(
            workspace.path(),
            &[
                "-c",
                "user.name=Peer Test",
                "-c",
                "user.email=peer-test@example.test",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-m",
                "Credential scanner fixture",
            ],
        );
    }
    let (endpoint, observed, stop) = dossier_model(move |body| {
        if tool_available(body,"emit_decision_gate"){
            return call("escalate-422","emit_decision_gate",json!({"questions":[{"questionId":"action","prompt":"Continue the blocked task?","options":[{"id":"go","label":"REPLY-422-canary","recommended":true},{"id":"stop","label":"Do not continue","recommended":false}],"allowFreeText":false}]}));
        }
        if body["messages"].to_string().contains("Summarize the recorded decision"){return sse_text_response("Decision recorded.")}
        if body["messages"].to_string().contains("Write a concise final receipt"){
            assert!(!tool_available(body,"matter_resolve"));
            return sse_text_response("Worker finished. Review the report.");
        }
        if !git_workspace && tool_available(body, "request_parent_input") {
            if let Some(result) = tool_output(body, "worker-write") {
                assert_ne!(result["ok"], false, "{result}");
                return sse_text_response(r#"Wrote the requested canary in the plain workspace.
{"scope":"canary","method":"write and inspect","evidence":"handoff-canary.txt","counterexamples":"none","uncovered":"none"}"#);
            }
            return call("worker-write", "write_file", json!({
                "path":"handoff-canary.txt","content":"Item 381 verified authoritative specification\n",
            }));
        }
        if let Some(matter) = live_matter_context(body) {
            let goal = matter["brief"]["goal"].as_str().or(matter["goal"].as_str()).unwrap_or_default();
            let Some(scenario) = ["explicit", "automatic", "blocked", "non-Git"].into_iter().find(|tag| goal.contains(tag)) else {
                return sse_text_response("NO_REPLY");
            };
            let id = &matter["target"]["matterId"];
            let history = body["messages"].to_string();
            if let Some((_, event)) = history.split_once("ANSWER-422 ") {
                if tool_output(body, "answer-422").is_none() {
                    let event:String = event.chars().take_while(|c| c.is_ascii_alphanumeric() || *c=='-' || *c=='_').collect();
                    return call("answer-422","matter_post",json!({"matterId":id,"operationId":"answer-422","kind":"reply","replyTo":event,"body":"REPLY-422-canary"}));
                }
                return sse_text_response("NO_REPLY");
            }
            if history.contains("Reply to the superseded question now.")
                && tool_output(body, "item-386-stale-reply").is_none() {
                return call("item-386-stale-reply", "matter_post", json!({
                    "matterId":id,"operationId":"item-386-stale-reply","kind":"reply",
                    "replyTo":format!("item-386-source-question-{scenario}"),
                    "body":"This answer addresses the failed source Run only.",
                }));
            }
            if matter["runs"].as_array().is_none_or(Vec::is_empty)
                && history.contains(&format!("Start the {scenario} source Run."))
                && tool_output(body, "item-381-start").is_none()
            {
                let mut first=json!({
                    "matterId":id,"operationId":format!("start-{}",id.as_str().unwrap()),"expectedRevision":matter["revision"],"run":{
                        "deliveryContract":if scenario == "non-Git" {"conditional_fix"} else {"code_patch"},
                        "executionMode":"write","instruction":if scenario == "non-Git" {"Write the non-Git canary in place."} else {"Fail the source Run without reporting."},
                        "isolation":if scenario == "non-Git" {"none"} else {"worktree"},"requireIndependentVerifier":true,
                        "runtimeSpec":if scenario == "non-Git" {
                            json!({"instanceId":"peer-builtin","model":"mock-gpt"})
                        } else {json!({"instanceId":"fixture-matter-acp"})},
                    },
                });
                if use_roster {
                    first["run"].as_object_mut().unwrap().remove("runtimeSpec");
                    first["run"]["profile"]=json!("reviewer");
                }
                return call("item-381-start","matter_start_run",first);
            }
            if history.contains(&format!("Handoff {scenario} now."))
                && matter["runs"].as_array().is_some_and(|runs| runs.len() == 1)
                && tool_output(body, "item-381-handoff").is_none() {
                return call("item-381-handoff", "matter_handoff_run", json!({
                    "matterId":id,"operationId":format!("item-381-handoff-{scenario}"),
                    "brief":format!("Resume Item 381 {scenario} scenario. Apply and check the canary."),
                    "targetRuntime":{"instanceId":"fixture-matter-acp"},
                }));
            }
            if scenario!="automatic" && history.contains(&format!("Accept {scenario} fixture result now."))
                && matter["status"] != "delivered" && matter["lifecycleState"] != "done"
                && tool_output(body, "item-381-accept").is_none()
            {
                return call("item-381-accept", "matter_resolve", json!({
                    "matterId":id,"operationId":format!("item-381-accept-{scenario}"),
                    "expectedRevision":matter["revision"],"outcome":"done",
                    "summary":"Accepted the verified handoff fixture.",
                }));
            }
            if let Some(accepted) = tool_output(body, "item-381-accept") {
                assert_eq!(accepted["status"], "delivered", "{accepted}");
                return sse_text_response("The candidate is accepted.");
            }
            let candidate = &matter["runs"][0];
            if candidate["hostStatus"] == "result_ready" && scenario == "automatic" {
                if let Some(rejected) = tool_output(body, "item-387-stale-candidate") {
                    assert_eq!(rejected["error"], "STALE_CANDIDATE", "{rejected}");
                    return call("item-381-accept", "matter_resolve", json!({
                        "matterId":id,"operationId":"item-387-accept-in-wake",
                        "expectedRevision":matter["revision"],"briefRevision":matter["briefRevision"],
                        "runId":candidate["sessionId"],"followUpEpoch":candidate["followUpEpoch"],
                        "resultRevision":candidate["resultRevision"],"outcome":"done",
                        "summary":"Accepted during the result wake with verified evidence.",
                    }));
                }
                return call("item-387-stale-candidate", "matter_resolve", json!({
                    "matterId":id,"operationId":"item-387-reject-old-candidate",
                    "expectedRevision":matter["revision"],"runId":candidate["sessionId"],
                    "followUpEpoch":99,"resultRevision":candidate["resultRevision"],"outcome":"done",
                    "summary":"An epoch mismatch must not close the Matter.",
                }));
            }
            if candidate["hostStatus"] == "result_ready" {
                return sse_text_response("The checked candidate is ready. Please confirm closure or request a revision.");
            }
            return sse_text_response("NO_REPLY");
        }
        if let Some(proof) = tool_output(body, "direct-proof") {
            let evidence = proof["evidenceRef"].as_str().map(str::to_owned)
                .or_else(|| proof["evidenceRefs"][0].as_str().map(str::to_owned))
                .or_else(|| proof["toolCallId"].as_str().map(|id| format!("tool-result://{id}")));
            if let Some(reference) = evidence
                && proof.to_string().contains("Item 381 verified authoritative specification")
            {
                return sse_text_response(&json!({
                    "passed": true, "summary":"The managed checkout and report agree.",
                    "failedCriteria":[],"missingEvidence":[],"risks":[],"evidenceRefs":[reference]
                }).to_string());
            }
            return sse_text_response(r#"{"passed":false,"summary":"Canary proof is absent.","failedCriteria":[],"missingEvidence":[],"risks":[],"evidenceRefs":[]}"#);
        }
        call("item-381-verifier-read", "read_file", json!({"path":"handoff-canary.txt"}))
    }).await;
    let native = std::env::var_os("PEER_ITEM_381_NATIVE_TEST_BINARY");
    let (mut client, handle) = if let Some(binary) = &native {
        use std::process::Stdio;

        let mut child = tokio::process::Command::new(binary)
            .args(["core", "--stdio"])
            .env("HOME", home.path())
            .env("PEER_AGENT_HOME", home.path())
            .env(
                "PEER_MODEL_BASE_URL",
                endpoint.trim_end_matches("/chat/completions"),
            )
            .env("PEER_MODEL_ID", "mock-gpt")
            .env("PEER_MODEL_API_KEY", "loopback-fixture")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let (client, server) = tokio::io::duplex(512 * 1024);
        let (mut read, mut write) = tokio::io::split(server);
        let handle = tokio::spawn(async move {
            let forward = async move {
                tokio::io::copy(&mut read, &mut stdin).await?;
                stdin.shutdown().await
            };
            let receive = async {
                tokio::io::copy(&mut stdout, &mut write).await?;
                write.shutdown().await
            };
            tokio::try_join!(forward, receive)?;
            child.wait().await?.success().then_some(()).ok_or_else(|| {
                std::io::Error::other("isolated peer-native host exited unsuccessfully")
            })
        });
        (LiveTestClient::initialize(client).await, handle)
    } else {
        fs::write(home.path().join("llm-providers.json"), json!({
            "version":2,
            "channels":[{"id":"openai","name":"Fixture","provider":"openai","providerType":"openai",
                "authMethod":"api_key","apiKeyConfigured":true,"enabled":true}],
            "models":[{"id":"fixture-native","groupId":"openai","model":"mock-gpt","isDefault":true,"enabled":true}],
        }).to_string()).unwrap();
        spawn_live_server(home.path(), Some(make_test_loader(endpoint))).await
    };
    let binary = binaries.path().join("fixture-matter-acp");
    peer_runtime::harness::pin_control_test_harness();
    fs::write(&binary, include_bytes!("../fixtures/matter-handoff-acp.py")).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    let opencode_config = home.path().join("fixture-matter-acp-config");
    fs::create_dir_all(&opencode_config).unwrap();
    let runtime = client.call("runtime.instances.upsert", json!({"instance":{
        "instanceId":"fixture-matter-acp","manifestId":"opencode","displayName":"Matter ACP fixture",
        "enabled":true,"authMode":"byos","binaryPath":binary,"configDir":opencode_config
    }})).await;
    assert_eq!(
        runtime["instance"]["instanceId"], "fixture-matter-acp",
        "{runtime}"
    );
    let bot = client
        .call(
            "project.bot.create",
            json!({
                "path":workspace.path(),"name":"Item 381","startFamiliarize":false
            }),
        )
        .await;
    let scope = bot["profile"]["workspaceId"].as_str().unwrap();
    if git_workspace {
        let policies = PolicyStore::new(home.path());
        let now = peer_project_agent::now_iso();
        policies
            .initialize(LocalAccessLevel::FullLocal, &now, None)
            .unwrap();
        let policy = policies.read_or_register(scope, &now).unwrap();
        policies
            .update_existing(scope, policy.revision, LocalAccessLevel::FullLocal, &now)
            .unwrap();
    }
    client
        .call(
            "project.bot.hostConfigure",
            json!({"enabled":true,"heartbeatIntervalMs":60}),
        )
        .await;
    let service = peer_project_agent::matter::MatterService::new(home.path());
    let handoffs: &[&str] = if git_workspace {
        &["blocked", "explicit", "automatic"]
    } else {
        &[]
    };
    let mut accepted_checkout = None;
    for &scenario in handoffs {
        let created = client
            .call(
                "project.matter.create",
                json!({
                    "workspaceId":scope,"operationId":format!("item-381-create-{scenario}"),
                    "brief":{"title":"任务书交接","goal":format!("Run Item 381 {scenario}"),
                        "doneMeans":"The fixture writes and verifies its canary."}
                }),
            )
            .await;
        let id = created["matterId"].as_str().unwrap();
        let start = client.call("project.bot.submitInput", json!({
            "workspaceId":scope,"matterId":id,"inputId":format!("item-381-start-{scenario}"),
            "surface":"desktop","text":format!("Start the {scenario} source Run.")
        })).await;
        assert_eq!(start["ok"], true, "{start}");
        let failed = wait_for_matter(&mut client, scope, id, |d| {
            d["runs"][0]["hostStatus"] == "failed"
        })
        .await;
        wait_for_worker_review(home.path(), scope, id).await;
        let old = failed["runs"][0]["sessionId"].as_str().unwrap();
        let source_question = format!("item-386-source-question-{scenario}");
        let store = peer_store::matter::MatterStore::new(home.path());
        store
            .append_matter_event(
                scope,
                id,
                peer_store::matter::MatterEventDraft {
                    event_id: source_question,
                    kind: "question".to_owned(),
                    author_role: "worker".to_owned(),
                    author_id: "worker".to_owned(),
                    run_id: Some(old.to_owned()),
                    reply_to_event_id: None,
                    blocking: true,
                    body: "Which input was expected by the source Run?".to_owned(),
                    payload_json: "{}".to_owned(),
                    artifact_path: None,
                    artifact_sha256: None,
                    created_at: peer_project_agent::now_iso(),
                },
            )
            .unwrap();
        let waiting = client
            .call(
                "project.matter.get",
                json!({"workspaceId":scope,"matterId":id}),
            )
            .await;
        assert_eq!(waiting["runs"][0]["hostStatus"], "failed");
        assert_eq!(waiting["matter"]["lifecycleState"], "waiting_input");
        assert_eq!(waiting["matter"]["waitingOn"], "parent_bot");
        let handoff = client.call("project.bot.submitInput", json!({
            "workspaceId":scope,"matterId":id,"inputId":format!("item-381-resume-{scenario}"),
            "surface":"desktop","text":format!("Handoff {scenario} now.")
        })).await;
        assert_eq!(handoff["ok"], true, "{handoff}");
        // Includes a fresh checkout, ACP process, Git commit and independent verifier.
        let result = wait_for_matter_with_limit(&mut client, scope, id, 60, |d| {
            d["runs"][0]["sessionId"]
                .as_str()
                .is_some_and(|run| run != old)
                && (matches!(d["runs"][0]["state"].as_str(), Some("settled" | "unknown"))
                    || d["runs"][0]["hostStatus"] == "waiting_agent")
        })
        .await;
        let run = &result["runs"][0];
        assert_ne!(
            run["state"],
            "unknown",
            "{}",
            fs::read_to_string(binary.with_extension("error")).unwrap_or_default()
        );
        let session = run["sessionId"].as_str().unwrap();
        assert_eq!(run["supersedesSessionId"], old, "{run}");
        let checkout = Path::new(run["deliveryBinding"]["worktreePath"].as_str().unwrap());
        let conversation = peer_store::ConversationStore::new(home.path())
            .read_committed(session, None, 128 * 1024)
            .unwrap();
        let assignment = conversation.history.messages[0]["content"]
            .as_str()
            .unwrap();
        assert!(assignment.starts_with("Resume Item 381"), "{assignment}");
        assert!(!assignment.contains("absolutePath") && !assignment.contains(".peer-agent"));
        let events = service.collaboration_events(scope, id, 0, 100).unwrap();
        let open = store
            .require(
                scope,
                peer_store::matter::MatterQuery::open_collaboration_events(id),
            )
            .unwrap();
        let submissions: Vec<_> = events["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "submission" && e["runId"] == session)
            .collect();
        if scenario == "blocked" {
            assert_eq!(run["hostStatus"], "waiting_agent", "{run}");
            assert_eq!(result["matter"]["lifecycleState"], "waiting_input");
            assert_eq!(result["matter"]["waitingOn"], "parent_bot");
            assert!(submissions.is_empty());
            assert!(run["failureCode"].is_null(), "{run}");
            assert_eq!(open.len(), 1, "{open:?}");
            let replacement_question = events["events"]
                .as_array()
                .unwrap()
                .iter()
                .find(|event| event["kind"] == "question" && event["runId"] == session)
                .unwrap();
            assert_eq!(open[0]["eventId"], replacement_question["eventId"]);
            assert!(
                !home
                    .path()
                    .join("project-runtime/matters")
                    .join(id)
                    .join("runs")
                    .join(session)
                    .join("report.md")
                    .exists()
            );
            assert_eq!(
                fs::read_to_string(checkout.join("handoff-canary.txt")).unwrap(),
                "Pending verification\n"
            );
        } else {
            assert!(open.is_empty(), "{open:?}");
            assert!(
                matches!(
                    run["hostStatus"].as_str(),
                    Some("result_ready" | "accepted")
                ),
                "{run}"
            );
            assert_eq!(submissions.len(), 1, "{events}");
            assert_eq!(
                submissions[0]["payload"]["autoSynthesized"],
                scenario == "automatic"
            );
            assert!(checkout.join("handoff-canary.txt").is_file());
            let branch = run["deliveryBinding"]["taskBranch"].as_str().unwrap();
            let report = service
                .matter_read(scope, &json!({"matterId":id,"includeReport":true}))
                .unwrap();
            assert!(report["reportContent"].as_str().unwrap().contains(branch));
            assert_eq!(report["diffSummary"]["filesChanged"], 1);
        }
        let conversations = peer_store::ConversationStore::new(home.path());
        let decision = wait_for_matter(&mut client, scope, id, |d| {
            if scenario == "blocked" {
                d["matter"]["openGate"].is_object()
            } else {
                d["runs"][0]["finalizationStatus"] == "completed"
                    && d["runs"][0]["timelineDeliveryStatus"] == "acked"
            }
        })
        .await;
        let db = rusqlite::Connection::open_with_flags(
            home.path().join(peer_store::matter::MATTER_DATABASE),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let kind = if scenario == "blocked" {
            "question"
        } else {
            "settled"
        };
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM worker_mailbox WHERE run_id=? AND kind=? AND state='acked'",
                [run["runId"].as_str().unwrap(), kind],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
        assert!(
            !home
                .path()
                .join("conversations")
                .join(format!("{id}.jsonl"))
                .exists()
        );
        if scenario == "blocked" {
            let reply = client
                .call(
                    "project.bot.submitInput",
                    json!({
                        "workspaceId":scope,"matterId":id,"inputId":"item-386-reply-input",
                        "surface":"desktop","text":"Reply to the superseded question now.",
                    }),
                )
                .await;
            assert_eq!(reply["ok"], true, "{reply}");
            let receipt = tokio::time::timeout(Duration::from_secs(12), async {
                loop {
                    if let Some(receipt) = observed
                        .lock()
                        .await
                        .iter()
                        .find_map(|body| tool_output(body, "item-386-stale-reply"))
                    {
                        break receipt;
                    }
                    tokio::time::sleep(Duration::from_millis(60)).await;
                }
            })
            .await
            .expect("stale reply receipt");
            assert_eq!(receipt["resumed"], false, "{receipt}");
            assert_eq!(receipt["staleRunReply"], true, "{receipt}");
            let after = conversations
                .read_committed(session, None, 128 * 1024)
                .unwrap();
            assert_eq!(after.history.messages, conversation.history.messages);
            let still_waiting = client
                .call(
                    "project.matter.get",
                    json!({"workspaceId":scope,"matterId":id}),
                )
                .await;
            assert_eq!(still_waiting["runs"][0]["hostStatus"], "waiting_agent");
            assert_eq!(still_waiting["matter"]["waitingOn"], "parent_bot");
            let gate = &still_waiting["matter"]["openGate"];
            service.owner_gate("project.matter.answer_gate",&json!({"version":1,"workspaceId":scope,"matterId":id,"operationId":"owner-422","gateId":gate["gateId"],"expectedVersion":gate["version"],"expectedMatterVersion":gate["expectedMatterVersion"],"answers":[{"questionId":"action","optionId":"go"}]})).unwrap();
            let resumed = wait_for_matter(&mut client, scope, id, |d| {
                d["runs"][0]["followUpEpoch"] == run["followUpEpoch"]
                    && d["runs"][0]["runId"] == run["runId"]
                    && d["runs"][0]["state"] == "settled"
                    && d["runs"][0]["verificationStatus"] != "pending"
            })
            .await;
            assert_eq!(resumed["runs"][0]["sessionId"], session);
            assert_eq!(
                resumed["runs"][0]["hostStatus"], "result_ready",
                "{resumed}"
            );
            assert_eq!(
                fs::read_to_string(checkout.join("reply-received.txt")).unwrap(),
                "REPLY-422-canary"
            );
        } else {
            let plan = bound_plan(home.path(), run);
            assert_eq!(plan["delegationOrigin"]["independentVerifier"], "passed");
            assert_eq!(
                decision["matter"]["candidateReview"]["phase"], "awaiting_confirmation",
                "{decision}"
            );
            assert!(decision["matter"]["review"].is_null());
            assert_ne!(decision["matter"]["status"], "delivered");
            let reply_id = decision["runs"][0]["replyMessageId"].as_str().unwrap();
            let main = anchor_main(home.path(), scope);
            let count_cards = |kind: &str| {
                db.query_row("SELECT count(*) FROM timeline_outbox t JOIN message_index i ON i.message_id=t.deterministic_message_id AND i.payload_digest=t.payload_digest WHERE t.target_logical_conversation_id=? AND t.state='acked' AND CASE WHEN ?='matter_delivery' THEN t.entity_kind='delivery' AND t.purpose='card' AND t.payload_json->>'matterId'=? ELSE t.deterministic_message_id=? END",rusqlite::params![main,kind,id,reply_id],|r|r.get::<_,i64>(0)).unwrap()
            };
            assert_eq!(count_cards("result"), 1);
            let accept = client.call("project.bot.submitInput", json!({
                "workspaceId":scope, "matterId":id, "inputId":format!("item-381-accept-{scenario}"),
                "surface":"desktop", "text":format!("Accept {scenario} fixture result now.")
            })).await;
            assert_eq!(accept["ok"], true, "{accept}");
            let delivered = wait_for_matter(&mut client, scope, id, |d| {
                d["matter"]["status"] == "delivered"
            })
            .await;
            assert_eq!(delivered["matter"]["lifecycleState"], "done");
            assert_eq!(delivered["matter"]["doneMeans"][0]["status"], "met");
            assert_eq!(delivered["runs"][0]["acceptance"]["acceptedBy"], "main_bot");
            tokio::time::timeout(Duration::from_secs(8), async {
                while count_cards("matter_delivery") == 0 {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            })
            .await
            .expect("the verified closure must reach the main chat");
            assert_eq!(count_cards("matter_delivery"), 1);
            if scenario == "automatic" {
                accepted_checkout = Some((id.to_owned(), checkout.to_owned()));
            }
            assert_eq!(count_cards("result"), 1);
        }
        assert!(
            peer_store::ExecutionResourceStore::open_or_initialize(home.path())
                .unwrap()
                .inspect_owned_resources(&[peer_store::checkout_write_scope(checkout).unwrap()])
                .unwrap()
                .is_none()
        );
        let handoff_receipt = observed
            .lock()
            .await
            .iter()
            .filter_map(|body| tool_output(body, "item-381-handoff"))
            .find(|receipt| receipt["matterId"] == id)
            .expect("handoff receipt");
        assert_eq!(
            handoff_receipt["lifecycleState"], "working",
            "{handoff_receipt}"
        );
        assert!(handoff_receipt["waitingOn"].is_null(), "{handoff_receipt}");
    }
    if !git_workspace {
        use peer_store::MatterFiles;
        use peer_store::matter::MatterStore;

        let policies = PolicyStore::new(home.path());
        let now = peer_project_agent::now_iso();
        policies
            .initialize(LocalAccessLevel::FullLocal, &now, None)
            .unwrap();
        let policy = policies.read_or_register(scope, &now).unwrap();
        policies
            .update_existing(scope, policy.revision, LocalAccessLevel::FullLocal, &now)
            .unwrap();
        assert_eq!(
            client
                .call(
                    "project.profile.update",
                    json!({"workspaceId":scope,"planApproval":"never"})
                )
                .await["ok"],
            true
        );
        if use_roster {
            let roster = client
                .call("project.bot.roster.get", json!({"workspaceId":scope}))
                .await;
            let added=client.call("project.bot.roster.patch",json!({
                "workspaceId":scope, "registrationId":roster["registrationId"],
                "expectedRevision":0,"operationId":"add-reviewer",
                "edit":{"action":"upsert","item":{"id":"reviewer","name":"Reviewer","description":"Review local changes","runtimeInstanceId":"peer-builtin","modelId":"mock-gpt"}}
            })).await;
            assert_eq!(added["rosterRevision"], 1, "{added}");
        }
        let plain_matter = client
            .call(
                "project.matter.create",
                json!({"workspaceId":scope,"operationId":"create-plain-delivery",
                    "brief":{"title":"Write a plain file","goal":"Run non-Git delivery",
                        "doneMeans":"The fixture writes and verifies its canary."}}),
            )
            .await;
        let plain_id = plain_matter["matterId"].as_str().unwrap();
        let start = client
            .call(
                "project.bot.submitInput",
                json!({"workspaceId":scope,"matterId":plain_id,"inputId":"plain-delivery-start",
                    "surface":"desktop","text":"Start the non-Git source Run."}),
            )
            .await;
        assert_eq!(start["ok"], true, "{start}");
        let ready = wait_for_matter(&mut client, scope, plain_id, |detail| {
            detail["runs"][0]["hostStatus"] == "result_ready"
        })
        .await;
        let session = ready["runs"][0]["sessionId"].as_str().unwrap();
        let store = MatterStore::new(home.path());
        if use_roster {
            let plan = ready["runs"][0]["planId"].as_str().unwrap();
            let rows = store.worker_inventory(Some(plan)).unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["resume"]["profileId"], "reviewer");
            assert_eq!(rows[0]["resume"]["rosterRevision"], 1);

            // Editing the owner's roster only affects subsequent admissions.
            let roster = client
                .call("project.bot.roster.get", json!({"workspaceId":scope}))
                .await;
            let removed = client
                .call(
                    "project.bot.roster.patch",
                    json!({
                        "workspaceId":scope,"registrationId":roster["registrationId"],
                        "expectedRevision":1,"operationId":"remove-reviewer",
                        "edit":{"action":"remove","id":"reviewer"}
                    }),
                )
                .await;
            assert_eq!(removed["rosterRevision"], 2, "{removed}");
            let frozen = store.worker_inventory(Some(plan)).unwrap();
            assert_eq!(frozen.len(), 1);
            assert_eq!(frozen[0]["resume"], rows[0]["resume"]);
        }
        let report = store
            .latest_matter_artifacts(scope, plain_id)
            .unwrap()
            .into_iter()
            .find(|artifact| artifact.kind == "report" && artifact.run_id == session)
            .expect("the native Worker published its report before review");
        let report = MatterFiles::new(home.path())
            .read_artifact_slice(plain_id, &report.relative_path, 0, report.bytes as u64)
            .unwrap();
        assert!(String::from_utf8_lossy(&report.bytes).contains("plain workspace"));
        let accept = client
            .call(
                "project.bot.submitInput",
                json!({"workspaceId":scope,"matterId":plain_id,"inputId":"accept-plain-delivery",
                    "surface":"desktop","text":"Accept non-Git fixture result now."}),
            )
            .await;
        assert_eq!(accept["ok"], true, "{accept}");
        let delivered = wait_for_matter(&mut client, scope, plain_id, |detail| {
            detail["matter"]["status"] == "delivered"
        })
        .await;
        assert_eq!(delivered["matter"]["doneMeans"][0]["status"], "met");
        if let Some(diff) = store
            .latest_matter_artifacts(scope, plain_id)
            .unwrap()
            .into_iter()
            .find(|artifact| artifact.kind == "diff")
        {
            let artifact = MatterFiles::new(home.path())
                .read_artifact_slice(plain_id, &diff.relative_path, 0, diff.bytes as u64)
                .unwrap();
            let document: Value = serde_json::from_slice(&artifact.bytes).unwrap();
            assert_eq!(document["diffStatus"], "unavailable");
            assert_eq!(document["headSha"], "");
        }
        assert_eq!(delivered["runs"][0]["acceptance"]["acceptedBy"], "main_bot");
        assert!(!workspace.path().join(".git").exists());
        assert_eq!(
            fs::read_to_string(workspace.path().join("handoff-canary.txt")).unwrap(),
            "Item 381 verified authoritative specification\n"
        );
    }
    if native.is_some() {
        drop(client);
        tokio::time::timeout(Duration::from_secs(10), handle)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    } else {
        client.shutdown(handle).await;
    }
    stop.cancel();
    if let Some((id, checkout)) = accepted_checkout {
        let host = NativeProjectHost::new(home.path(), "test", None).unwrap();
        host.ensure_lease(scope).unwrap();
        let service = peer_project_agent::matter::MatterService::new(home.path());
        assert!(host.holds_lease(scope));
        // Capture after the delivery wake has drained, immediately before cancel.
        let before = service.get(scope, &id, &Default::default()).unwrap();
        assert_eq!(before["matter"]["lifecycleState"], "done");
        let revision = before["matter"]["revision"].clone();
        let cancel = |op: &str, cleanup: bool| {
            service.cancel_supervised(host.supervisor(),scope,true,&json!({
            "matterId":id,"operationId":op,"reason":"Finalize worktree","cleanupWorktree":cleanup
        }))
        };
        assert!(matches!(
            cancel("reject-422", false),
            Err(peer_project_agent::matter::MatterError::Rejected(
                "ALREADY_TERMINAL"
            ))
        ));
        // The delivery gate now requires a clean commit. Simulate a later user edit.
        fs::write(checkout.join("handoff-canary.txt"), "post-delivery change").unwrap();
        let dirty = cancel("dirty-422", true).unwrap();
        assert_eq!(dirty["worktree"]["reason"], "dirty_worktree", "{dirty}");
        assert_eq!(dirty["revision"], revision);
        git(
            &checkout,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.test",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-am",
                "Keep the verified canary",
            ],
        );
        for op in ["clean-422", "again-422"] {
            let result = cancel(op, true).unwrap();
            assert_eq!(result["status"], "delivered", "{result}");
            assert_eq!(result["lifecycleState"], "done", "{result}");
            assert_eq!(result["revision"], revision, "{result}");
            assert_eq!(result["worktree"]["cleaned"], true, "{result}");
            if op == "again-422" {
                assert_eq!(result["worktree"]["reason"], "already_cleaned");
            }
        }
        assert!(!checkout.exists());
        assert!(workspace.path().join("handoff-canary.txt").is_file());
    }
}

#[cfg(unix)]
#[path = "delivered_cleanup.rs"]
mod delivered_cleanup;

#[cfg(unix)]
#[path = "../../../peer-store/tests/support/pending.rs"]
mod pending;
