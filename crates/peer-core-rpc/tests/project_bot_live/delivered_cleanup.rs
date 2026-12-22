use super::super::persistent_workspace::WorkspaceDaemon;
use super::*;
use std::os::unix::fs::PermissionsExt;

fn respond(body: &Value) -> String {
    let messages = body["messages"].to_string();
    if messages.contains("Write a concise final receipt") {
        assert!(!tool_available(body, "matter_resolve"));
        return sse_text_response("The Worker finished. Review its report.");
    }
    if let Some((_, rest)) = messages.split_once("CLEANUP-433 ") {
        let id = rest.chars().take(36).collect::<String>();
        if tool_output(body, "cleanup-433").is_none() {
            return call(
                "cleanup-433",
                "matter_cancel",
                json!({"matterId":id,"operationId":"cleanup-433","cleanupWorktree":true,"force":false,"reason":"Retire the completed checkout."}),
            );
        }
        return sse_text_response("Done.");
    }
    if let Some(matter) = live_matter_context(body) {
        let id = &matter["target"]["matterId"];
        if matter["runs"].as_array().is_none_or(Vec::is_empty)
            && tool_output(body, "dispatch-run-matter").is_none()
        {
            return call(
                "dispatch-run-matter",
                "matter_start_run",
                json!({"matterId":id,"operationId":format!("start-{}",id.as_str().unwrap()),"expectedRevision":matter["revision"],"run":{
                    "executionMode":"write","instruction":"Resume Item 381 explicit scenario and commit before submission.",
                    "isolation":"worktree","requireIndependentVerifier":true,"runtimeSpec":{"instanceId":"fixture-matter-acp"}
                }}),
            );
        }
        if matter["runs"][0]["hostStatus"] == "result_ready"
            && tool_output(body, "item-381-accept").is_none()
        {
            return call(
                "item-381-accept",
                "matter_resolve",
                json!({"matterId":id,"operationId":"item-381-accept-cleanup","expectedRevision":matter["revision"],"outcome":"done","summary":"Verified checkout"}),
            );
        }
        return sse_text_response("NO_REPLY");
    }
    if let Some(proof) = tool_output(body, "direct-proof") {
        let reference = proof["evidenceRef"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| proof["evidenceRefs"][0].as_str().map(str::to_owned))
            .or_else(|| {
                proof["toolCallId"]
                    .as_str()
                    .map(|id| format!("tool-result://{id}"))
            })
            .unwrap();
        assert!(
            proof
                .to_string()
                .contains("Item 381 verified authoritative specification")
        );
        // Valid completion without optional token accounting.
        return sse_text_response(&json!({"passed":true,"summary":"Verified","failedCriteria":[],"missingEvidence":[],"risks":[],"evidenceRefs":[reference]}).to_string()).replace(r#","usage":{"prompt_tokens":16,"completion_tokens":8,"total_tokens":24}"#, "");
    }
    if tool_available(body, "read_file") {
        return call(
            "direct-proof",
            "read_file",
            json!({"path":"handoff-canary.txt"}),
        );
    }
    sse_text_response("NO_REPLY")
}

#[tokio::test]
async fn delivered_checkout_retires_without_discard() {
    check(false, false).await;
}

#[tokio::test]
async fn delivered_checkout_retires_after_restart() {
    check(true, false).await;
}

#[tokio::test]
async fn delivered_checkout_retires_through_workbench() {
    check(false, true).await;
}

async fn check(restart: bool, workbench: bool) {
    let home = TempDir::new().unwrap();
    let root = TempDir::new().unwrap();
    let repo = root.path();
    init_committed_task_repo(repo);
    fs::write(
        repo.join("fixture-credential.txt"),
        "-----BEGIN PRIVATE KEY-----\nSYNTHETIC_KEY_MATERIAL\n-----END PRIVATE KEY-----\n",
    )
    .unwrap();
    fs::write(repo.join(".gitignore"), "target/\n").unwrap();
    git(repo, &["add", "fixture-credential.txt", ".gitignore"]);
    git(
        repo,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-m",
            "Base",
        ],
    );
    let home = home.path();
    fs::write(home.join("llm-providers.json"), json!({
        "version":2,"channels":[{"id":"openai","name":"Fixture","provider":"openai","providerType":"openai","authMethod":"api_key","apiKeyConfigured":true,"enabled":true}],
        "models":[{"id":"fixture-native","groupId":"openai","model":"mock-gpt","isDefault":true,"enabled":true}],
    }).to_string()).unwrap();
    let binary = home.join("fixture-matter-acp");
    peer_runtime::harness::pin_control_test_harness();
    fs::write(&binary, include_bytes!("../fixtures/matter-handoff-acp.py")).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    let (endpoint, observed, stop) = dossier_model(respond).await;
    let start = || WorkspaceDaemon::start(home, Some(make_test_loader(endpoint.clone())));
    let mut daemon = start().await;
    let opencode_config = home.join("fixture-matter-acp-config");
    fs::create_dir_all(&opencode_config).unwrap();
    let registered = daemon.rpc("runtime.instances.upsert",json!({"instance":{"instanceId":"fixture-matter-acp","manifestId":"opencode","displayName":"Matter ACP fixture","enabled":true,"authMode":"byos","binaryPath":binary,"configDir":opencode_config}})).await;
    assert_eq!(
        registered["instance"]["instanceId"], "fixture-matter-acp",
        "{registered}"
    );
    let ws = daemon.create_bot(repo, "Cleanup").await;
    daemon.start_host().await;
    let opened = daemon.rpc("project.matter.create",json!({"workspaceId":ws,"operationId":"create-433","brief":{"title":"任务书交接","goal":"Commit verified changes","doneMeans":"Verify the canary."}})).await;
    let id = opened["matterId"].as_str().unwrap();
    let sent=daemon.rpc("project.bot.submitInput",json!({"workspaceId":ws,"matterId":id,"inputId":"start-433","surface":"desktop","text":"Start the fixture."})).await;
    assert_eq!(sent["ok"], true, "{sent}");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
    let mut requested = false;
    let detail = loop {
        let d = daemon
            .rpc(
                "project.matter.get",
                json!({"workspaceId":ws,"matterId":id}),
            )
            .await;
        if !requested
            && d["runs"][0]["finalizationStatus"] == "completed"
            && d["runs"][0]["timelineDeliveryStatus"] == "acked"
        {
            assert_ne!(d["matter"]["status"], "delivered");
            let accept=daemon.rpc("project.bot.submitInput",json!({"workspaceId":ws,"matterId":id,"inputId":"accept-433","text":"Review and deliver the verified checkout."})).await;
            assert_eq!(accept["ok"], true, "{accept}");
            requested = true;
        }
        if d["matter"]["lifecycleState"] == "done" {
            break d;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{d} {:?}",
            fs::read_to_string(binary.with_extension("error"))
        );
        tokio::time::sleep(Duration::from_millis(300)).await;
    };
    wait_for_worker_review(home, &ws, id).await;
    // The business receipt can precede the terminal execution record. Do not
    // shut down a still-running foreground attempt during the restart test.
    wait_for_answered(home, &anchor_main(home, &ws), "accept-433").await;
    let run = &detail["runs"][0];
    let checkout = Path::new(run["deliveryBinding"]["worktreePath"].as_str().unwrap());
    let branch = run["deliveryBinding"]["taskBranch"].as_str().unwrap();
    let head = git(checkout, &["rev-parse", "HEAD"]);
    assert!(git(checkout, &["status", "--porcelain"]).is_empty());
    let plan = bound_plan(home, run);
    let verifier = plan["delegationOrigin"]["verifierConversationId"]
        .as_str()
        .unwrap();
    let execution = peer_store::ConversationStore::new(home)
        .read_conversation_execution(verifier)
        .unwrap()
        .unwrap();
    assert!(
        execution.permits_new_run() && execution.unknown_usage,
        "{execution:?}"
    );
    if restart {
        daemon.shutdown().await;
        daemon = start().await;
        daemon.start_host().await;
    }
    let list = daemon
        .rpc(
            "project.worktree.list",
            json!({"workspaceId":ws,"version":1}),
        )
        .await;
    let tree = &list["items"][0]["worktreeId"];
    if workbench {
        // A delivered Matter retains the reviewed branch without merging it.
        fs::create_dir_all(checkout.join("target")).unwrap();
        fs::write(checkout.join("target/build.out"), "build").unwrap();
    }
    let preview = daemon
        .rpc(
            "project.worktree.cleanup_preview",
            json!({"workspaceId":ws,"version":1,"worktreeId":tree}),
        )
        .await;
    let target = &preview["targets"][0];
    assert_eq!(target["head"], head.trim(), "{preview}");
    if workbench {
        assert_eq!(target["ignoredFilesCount"], 1);
        assert_eq!(target["willRemoveIgnoredFiles"], true);
    }
    assert_eq!(target["branchWillBeRetained"], true, "{list} {preview}");
    assert_eq!(target["branchReason"], "branch_has_commits");
    assert_eq!(target["decision"], "remove", "{preview}");
    if workbench {
        let receipt=daemon.rpc("project.worktree.cleanup_run",json!({"workspaceId":ws,"version":1,"worktreeId":tree,"previewId":preview["previewId"],"expectedVersion":target["version"],"operationId":"retire-433"})).await;
        assert_eq!(receipt["targets"][0]["status"], "removed", "{receipt}");
    } else {
        let sent=daemon.rpc("project.bot.submitInput",json!({"workspaceId":ws,"inputId":"cleanup-433","surface":"desktop","text":format!("CLEANUP-433 {id}")})).await;
        assert_eq!(sent["ok"], true, "{sent}");
        let approval = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                if let Some(row) = ApprovalStore::new(home)
                    .list(Some(&ws), None)
                    .unwrap()
                    .into_iter()
                    .find(|a| {
                        a["capabilityId"] == "local.matter.matter_cancel" && a["state"] == "open"
                    })
                {
                    // The store opens the row before the live decision waiter is
                    // registered. Only act once the client can approve this call.
                    let cards = daemon
                        .rpc(
                            "project.bot.listApprovals",
                            json!({"workspaceId":ws,"conversationId":row["conversationId"],"directTurn":true}),
                        )
                        .await;
                    if cards["directCards"].as_array().is_some_and(|cards| {
                        cards.iter().any(|card| {
                            card["refs"]["approvalId"] == row["approvalId"]
                                && card["allowedDecisions"]
                                    .as_array()
                                    .is_some_and(|choices| choices.iter().any(|d| d == "allow_once"))
                        })
                    }) {
                        break row;
                    }
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("open cancellation approval");
        assert!(checkout.exists());
        let decision=daemon.rpc("project.bot.decideApproval",json!({"workspaceId":ws,"approvalId":approval["approvalId"],"decision":"approve","duration":"once"})).await;
        assert_eq!(decision["ok"], true, "{decision}");
        assert_eq!(decision["approval"]["state"], "approved", "{decision}");
        let receipt = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                if let Some(result) = observed
                    .lock()
                    .await
                    .iter()
                    .find_map(|b| tool_output(b, "cleanup-433"))
                {
                    break result;
                }
                tokio::time::sleep(Duration::from_millis(60)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "No cleanup result, checkout exists: {}. Requests: {:?}",
                checkout.exists(),
                observed.try_lock().unwrap().len()
            )
        });
        assert_eq!(receipt["lifecycleState"], "done", "{receipt}");
        assert_eq!(receipt["worktree"]["cleaned"], true, "{receipt}");
    }
    assert!(!checkout.exists());
    assert_eq!(git(repo, &["rev-parse", branch]), head);
    assert!(git(repo, &["branch", "--no-merged"]).contains(branch));
    let after = daemon
        .rpc(
            "project.matter.get",
            json!({"workspaceId":ws,"matterId":id}),
        )
        .await;
    assert_eq!(after["matter"]["lifecycleState"], "done");
    daemon.shutdown().await;
    stop.cancel();
}
