use peer_protocol::{ExecutionResourceOwner, LocalAccessLevel};
use peer_runtime::{
    CancellationToken,
    conversation_host::{ConversationAccess, DirectTurnOptions, NativeConversationRuntime},
    model::ModelToolCall,
    session_host::{LocalPermissionDecision, PermissionInput},
};
use peer_store::{
    ApprovalStore, ConversationStore, EvidenceIndexStore, ExecutionResourceStore,
    NewProjectConversation, PolicyStore, ResourceAcquire, checkout_write_scope,
};
use serde_json::{Value, json};
use std::{fs, future::Future, path::Path, pin::Pin};

const AT: &str = "2026-12-02T08:00:00.000Z";
const BOT: &str = "bot";
const WS: &str = "workspace";
const MATTER: &str = "matter";

struct Decision {
    next: LocalPermissionDecision,
    prompts: Vec<Value>,
}
impl PermissionInput for Decision {
    fn decide<'a>(
        &'a mut self,
        prompt: Value,
        _cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = LocalPermissionDecision> + 'a>> {
        self.prompts.push(prompt);
        Box::pin(async move { self.next })
    }
}

fn fixture(home: &Path, cwd: &Path) -> ConversationStore {
    let conversations = ConversationStore::new(home);
    for (id, role, parent, path) in [
        (BOT, "project_agent", None, cwd.to_str()),
        (MATTER, "matter_thread", Some(BOT), None),
    ] {
        conversations
            .create_project_conversation(
                &NewProjectConversation {
                    id: Some(id),
                    title: id,
                    workspace_id: WS,
                    workspace_path: path,
                    role,
                    parent_conversation_id: parent,
                    mode: "project_agent",
                    created_at: AT,
                },
                None,
                None,
            )
            .unwrap();
    }
    let profile = home.join("projects").join(WS);
    fs::create_dir_all(&profile).unwrap();
    fs::write(
        profile.join("profile.json"),
        json!({
            "workspaceId": WS, "agentConversationId": BOT, "displayName": "Bot", "avatar": {}
        })
        .to_string(),
    )
    .unwrap();
    let policies = PolicyStore::new(home);
    policies
        .initialize(LocalAccessLevel::AskBeforeLocal, AT, None)
        .unwrap();
    policies.read_or_register(WS, AT).unwrap();
    conversations
}

fn write(path: &str) -> ModelToolCall {
    ModelToolCall {
        name: "write_file".into(),
        arguments: json!({"path": path, "content": "approved"}),
        native_chat: None,
    }
}

#[tokio::test]
async fn real_project_turns_use_approval_claim_evidence_and_settlement() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let conversations = fixture(home.path(), cwd.path());
    let runtime = NativeConversationRuntime::new(
        home.path(),
        ConversationAccess::for_bot(home.path(), WS).unwrap(),
    );
    let allowed = ["local.file.write".to_owned()];
    let cancel = CancellationToken::new();
    let options = |conversation, turn| DirectTurnOptions {
        workspace_id: WS,
        workspace: cwd.path(),
        conversation_id: conversation,
        turn_id: turn,
        host_epoch: "test-host",
        holds_lease: &|| true,
        allowlist: &allowed,
    };

    let mut denied = Decision {
        next: LocalPermissionDecision::Deny,
        prompts: Vec::new(),
    };
    let mut direct = runtime
        .begin_direct_turn(options(BOT, "turn-denied"), &mut denied, None, &cancel)
        .await
        .unwrap();
    let result = direct.execute(write("denied.txt")).await.unwrap();
    assert_eq!(result.result["status"], "denied");
    assert!(!cwd.path().join("denied.txt").exists());
    direct.finish().await.unwrap();
    assert_eq!(denied.prompts.len(), 1);

    let mut ledger = ExecutionResourceStore::open_or_initialize(home.path()).unwrap();
    let scope = checkout_write_scope(cwd.path()).unwrap();
    let ResourceAcquire::Acquired(worker) = ledger
        .acquire_owned(
            ExecutionResourceOwner::NativeWorker {
                workspace_id: "other-workspace".into(),
                execution: peer_protocol::ConversationExecutionIdentity {
                    conversation_id: "worker-conversation".into(),
                    stream_id: "worker-stream".into(),
                },
                tool_call_id: None,
                host_epoch: "worker-epoch".into(),
            },
            std::slice::from_ref(&scope),
            None,
            AT,
        )
        .unwrap()
    else {
        panic!("expected a worker hold");
    };

    let mut approved = Decision {
        next: LocalPermissionDecision::ApproveSession,
        prompts: Vec::new(),
    };
    let mut direct = runtime
        .begin_direct_turn(options(MATTER, "turn-matter"), &mut approved, None, &cancel)
        .await
        .unwrap();
    conversations
        .update_title(MATTER, "Renamed after claim", Some("manual"))
        .unwrap()
        .unwrap();
    conversations.pin_conversation(MATTER).unwrap().unwrap();
    let blocked = direct.execute(write("blocked.txt")).await.unwrap();
    assert_eq!(
        blocked.result["error"]["code"],
        "execution_resource_conflict"
    );
    assert_eq!(
        blocked.result["output"]["resourceConflict"]["ownerKind"],
        "native_worker"
    );
    assert!(!cwd.path().join("blocked.txt").exists());
    ledger.finish_owned(&worker, AT).unwrap();

    let success = direct.execute(write("approved.txt")).await.unwrap();
    assert_eq!(success.result["status"], "success", "{:?}", success.result);
    assert_eq!(
        fs::read_to_string(cwd.path().join("approved.txt")).unwrap(),
        "approved"
    );
    assert!(ledger.inspect_owned_resources(&[scope]).unwrap().is_none());
    direct.finish().await.unwrap();

    let row = conversations
        .read_metadata(MATTER)
        .unwrap()
        .metadata
        .unwrap();
    assert_eq!(row["title"], "Renamed after claim");
    assert!(row["pinnedAt"].is_string());
    let evidence = EvidenceIndexStore::new(home.path())
        .find(&[success.evidence_ref], None)
        .unwrap();
    assert_eq!(evidence[0]["conversationId"], MATTER);
    assert_eq!(evidence[0]["streamId"], "turn-matter");
    assert!(evidence[0]["planId"].is_null());
    assert_eq!(evidence[0]["toolCallId"], success.tool_call_id);
    let run = conversations
        .read_conversation_execution(MATTER)
        .unwrap()
        .unwrap();
    assert!(run.permits_new_run());
    let history = conversations
        .read_execution_history(MATTER)
        .unwrap()
        .history
        .messages;
    let grant = history
        .iter()
        .flat_map(|row| row["permissionGrants"].as_array().into_iter().flatten())
        .find(|grant| grant["toolCallId"] == success.tool_call_id)
        .unwrap();
    assert_eq!(grant["granted"], true);
    assert_eq!(grant["reason"], "approved_once_in_tui");
    assert_eq!(grant["metadata"]["admission"]["workspaceId"], WS);
    assert_eq!(grant["metadata"]["admission"]["botConversationId"], BOT);
    assert_eq!(
        success.result["evidence"]["permissionGrantId"],
        grant["grantId"]
    );
    assert_eq!(approved.prompts.len(), 2);
    let approvals = ApprovalStore::new(home.path())
        .list(Some(WS), None)
        .unwrap();
    assert_eq!(approvals.len(), 3);
    let approval = approvals
        .iter()
        .find(|row| row["toolCallId"] == success.tool_call_id)
        .unwrap();
    assert_eq!(approval["state"], "approved");
    assert_eq!(approval["turnId"], "turn-matter");
    assert!(approval["planId"].is_null() && approval["sessionId"].is_null());
    assert!(!home.path().join("goal-plans/index.jsonl").exists());
}

struct EvidenceFault {
    ledger: std::path::PathBuf,
    prompt: Option<Value>,
}
impl PermissionInput for EvidenceFault {
    fn decide<'a>(
        &'a mut self,
        prompt: Value,
        _cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = LocalPermissionDecision> + 'a>> {
        fs::create_dir_all(&self.ledger).unwrap();
        self.prompt = Some(prompt);
        Box::pin(async { LocalPermissionDecision::Approve })
    }
}

#[tokio::test]
async fn an_effect_without_registered_evidence_keeps_its_claim_until_reconciled() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let conversations = fixture(home.path(), cwd.path());
    let runtime = NativeConversationRuntime::new(
        home.path(),
        ConversationAccess::for_bot(home.path(), WS).unwrap(),
    );
    let cancel = CancellationToken::new();
    let evidence_path = home.path().join("goal-plans/evidence-index.jsonl");
    let mut input = EvidenceFault {
        ledger: evidence_path.clone(),
        prompt: None,
    };
    let allowed = ["local.file.write".to_owned()];
    let mut direct = runtime
        .begin_direct_turn(
            DirectTurnOptions {
                workspace_id: WS,
                workspace: cwd.path(),
                conversation_id: BOT,
                turn_id: "unknown-turn",
                host_epoch: "test-host",
                holds_lease: &|| true,
                allowlist: &allowed,
            },
            &mut input,
            None,
            &cancel,
        )
        .await
        .unwrap();
    assert!(direct.execute(write("effect.txt")).await.is_err());
    assert_eq!(
        fs::read_to_string(cwd.path().join("effect.txt")).unwrap(),
        "approved"
    );
    direct.finish().await.unwrap();
    assert!(
        !conversations
            .read_conversation_execution(BOT)
            .unwrap()
            .unwrap()
            .permits_new_run()
    );

    let store = ExecutionResourceStore::open_existing(home.path()).unwrap();
    let scope = checkout_write_scope(cwd.path()).unwrap();
    let blocker = store
        .inspect_owned_resources(std::slice::from_ref(&scope))
        .unwrap()
        .unwrap();
    assert_eq!(blocker.code, "execution_outcome_unknown");
    drop(store);
    fs::remove_dir(&evidence_path).unwrap();
    let recovered = runtime.recover(BOT, &cancel).await.unwrap();
    assert!(recovered.permits_new_run());
    let prompt = input.prompt.unwrap();
    assert!(
        runtime
            .inspect_direct_reissue(
                &recovered,
                WS,
                "replacement-host",
                prompt["approval"]["approvalId"].as_str().unwrap(),
                prompt["preparedMessageId"].as_str().unwrap()
            )
            .unwrap()
            .is_none()
    );
    assert!(
        ExecutionResourceStore::open_existing(home.path())
            .unwrap()
            .inspect_owned_resources(&[scope])
            .unwrap()
            .is_none()
    );
    assert_eq!(
        fs::read_to_string(cwd.path().join("effect.txt")).unwrap(),
        "approved"
    );
}

#[derive(Clone, Copy)]
enum WaitInterruption {
    Timeout,
    Revoke,
    AlterArguments,
    LoseLease,
}

struct InterruptedDecision<'a> {
    home: &'a Path,
    valid_lease: &'a std::sync::atomic::AtomicBool,
    interruption: WaitInterruption,
    prompt: Option<Value>,
}

impl PermissionInput for InterruptedDecision<'_> {
    fn decide<'a>(
        &'a mut self,
        prompt: Value,
        _cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = LocalPermissionDecision> + 'a>> {
        self.prompt = Some(prompt.clone());
        Box::pin(async move {
            match self.interruption {
                WaitInterruption::Timeout => {
                    tokio::time::pause();
                    tokio::time::sleep(std::time::Duration::from_secs(310)).await;
                }
                WaitInterruption::Revoke => {
                    let policies = PolicyStore::new(self.home);
                    let current = policies.read_existing(WS).unwrap();
                    policies
                        .update_existing(
                            WS,
                            current.revision,
                            LocalAccessLevel::RestrictedLocal,
                            AT,
                        )
                        .unwrap();
                }
                WaitInterruption::AlterArguments => {
                    let store = ConversationStore::new(self.home);
                    let message_id = prompt["preparedMessageId"].as_str().unwrap();
                    let snapshot = store.read_committed_message(BOT, message_id).unwrap();
                    let mut segments = snapshot.history.messages[0]["segments"].clone();
                    segments[0]["args"]["content"] = json!("unapproved content");
                    store
                        .commit_terminal_message(
                            &snapshot,
                            message_id,
                            &json!({"segments":segments}),
                            AT,
                            None,
                        )
                        .unwrap();
                }
                WaitInterruption::LoseLease => {
                    self.valid_lease
                        .store(false, std::sync::atomic::Ordering::SeqCst);
                }
            }
            LocalPermissionDecision::Approve
        })
    }
}

async fn check_direct_interruption(interruption: WaitInterruption, expected_state: &str) {
    use std::sync::atomic::{AtomicBool, Ordering};
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let conversations = fixture(home.path(), cwd.path());
    let access = ConversationAccess::for_bot(home.path(), WS).unwrap();
    let runtime = NativeConversationRuntime::new(home.path(), access);
    let valid_lease = AtomicBool::new(true);
    let owns_lease = || valid_lease.load(Ordering::SeqCst);
    let cancel = CancellationToken::new();
    let mut permission = InterruptedDecision {
        home: home.path(),
        valid_lease: &valid_lease,
        interruption,
        prompt: None,
    };
    let allowlist = ["local.file.write".to_owned()];
    let mut direct = runtime
        .begin_direct_turn(
            DirectTurnOptions {
                workspace_id: WS,
                workspace: cwd.path(),
                conversation_id: BOT,
                turn_id: "tested-turn",
                host_epoch: "old-host",
                holds_lease: &owns_lease,
                allowlist: &allowlist,
            },
            &mut permission,
            None,
            &cancel,
        )
        .await
        .unwrap();
    let effect = direct.execute(write("blocked-by-currentness.txt")).await;
    assert!(
        !effect
            .as_ref()
            .is_ok_and(|result| result.result["status"] == "success")
    );
    assert!(!cwd.path().join("blocked-by-currentness.txt").exists());
    if matches!(interruption, WaitInterruption::Timeout) {
        tokio::time::resume();
    }
    direct.finish().await.unwrap();
    let prompt = permission.prompt.unwrap();
    let approval_id = prompt["approval"]["approvalId"].as_str().unwrap();
    let approvals = ApprovalStore::new(home.path());
    let rows = approvals.list(Some(WS), None).unwrap();
    assert_eq!(rows[0]["state"], expected_state, "{rows:?}");
    let durable = conversations
        .read_conversation_execution(BOT)
        .unwrap()
        .unwrap();
    if matches!(interruption, WaitInterruption::AlterArguments) {
        assert!(!durable.permits_new_run());
        assert!(runtime.recover(BOT, &cancel).await.is_err());
    }
    if !matches!(interruption, WaitInterruption::LoseLease) {
        return;
    }
    let message_id = prompt["preparedMessageId"].as_str().unwrap();
    let stopped = runtime.recover(BOT, &cancel).await.unwrap();
    let proof = runtime
        .inspect_direct_reissue(&stopped, WS, "new-host", approval_id, message_id)
        .unwrap()
        .expect("unstarted call may be reissued once");
    let call_id = proof.call().0.to_owned();
    let call_name = proof.call().1.name.clone();
    let args = proof.call().1.arguments.clone();
    let mut next = InterruptedDecision {
        home: home.path(),
        valid_lease: &valid_lease,
        interruption: WaitInterruption::LoseLease,
        prompt: None,
    };
    valid_lease.store(true, Ordering::SeqCst);
    let mut reissue = runtime
        .begin_direct_turn_with_recovery(
            DirectTurnOptions {
                workspace_id: WS,
                workspace: cwd.path(),
                conversation_id: BOT,
                turn_id: "tested-turn",
                host_epoch: "new-host",
                holds_lease: &owns_lease,
                allowlist: &allowlist,
            },
            &mut next,
            None,
            &cancel,
            Vec::new(),
            Some(proof),
        )
        .await
        .unwrap();
    let rebound = reissue
        .execute_with_id(
            call_id,
            ModelToolCall {
                name: call_name,
                arguments: args,
                native_chat: None,
            },
        )
        .await;
    assert_eq!(rebound.unwrap_err().0, "project_host_lease_changed");
    reissue.finish().await.unwrap();
    let second = next.prompt.unwrap();
    let retired_again = runtime.recover(BOT, &cancel).await.unwrap();
    assert!(
        runtime
            .inspect_direct_reissue(
                &retired_again,
                WS,
                "third-host",
                second["approval"]["approvalId"].as_str().unwrap(),
                second["preparedMessageId"].as_str().unwrap()
            )
            .unwrap()
            .is_none()
    );
    assert!(!cwd.path().join("blocked-by-currentness.txt").exists());
}

#[tokio::test]
async fn adr145_direct_approval_currentness_matrix() {
    check_direct_interruption(WaitInterruption::Timeout, "expired").await;
    check_direct_interruption(WaitInterruption::Revoke, "stale").await;
    check_direct_interruption(WaitInterruption::AlterArguments, "stale").await;
    check_direct_interruption(WaitInterruption::LoseLease, "open").await;
}

#[tokio::test]
#[ignore = "requires an installed Chromium executable"]
async fn browser_outcomes_keep_raw_arguments_out_of_durable_core_records() {
    for (decision, expected, turn) in [
        (LocalPermissionDecision::Deny, "denied", "browser-denied"),
        (
            LocalPermissionDecision::Cancel,
            "cancelled",
            "browser-cancelled",
        ),
        (
            LocalPermissionDecision::Approve,
            "success",
            "browser-approved",
        ),
    ] {
        let home = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        fixture(home.path(), cwd.path());
        let runtime = NativeConversationRuntime::new(
            home.path(),
            ConversationAccess::for_bot(home.path(), WS).unwrap(),
        );
        let mut allow = Decision {
            next: decision,
            prompts: vec![],
        };
        let ids = ["local.browser.session".to_owned()];
        let options = DirectTurnOptions {
            workspace_id: WS,
            workspace: cwd.path(),
            conversation_id: BOT,
            turn_id: turn,
            host_epoch: "browser-test-host",
            holds_lease: &|| true,
            allowlist: &ids,
        };
        let cancel = CancellationToken::new();
        let mut direct = runtime
            .begin_direct_turn(options, &mut allow, None, &cancel)
            .await
            .unwrap();
        let canary = "ONLY-SYNTHETIC-PRIVATE-OWNER-CANARY";
        let args = json!({"action":"open","targetKey":canary});
        let digest = peer_protocol::approval_args_digest(&args).unwrap();
        let call = |args| ModelToolCall {
            name: "browser_session".into(),
            arguments: args,
            native_chat: None,
        };
        let outcome = direct.execute(call(args)).await.unwrap().result;
        assert_eq!(outcome["status"], expected, "{outcome}");
        if expected == "success" {
            assert!(outcome["output"]["profileId"].as_str().is_some());
            let close = direct
                .execute(call(json!({"action":"close","targetKey":canary})))
                .await
                .unwrap();
            assert_eq!(close.result["status"], "success");
        }
        direct.finish().await.unwrap();
        assert_eq!(allow.prompts[0]["approval"]["argsDigest"], digest);
        assert!(
            !serde_json::to_string(&allow.prompts)
                .unwrap()
                .contains(canary)
        );
        assert_secret_absent(home.path(), canary.as_bytes());
    }
}

fn assert_secret_absent(path: &Path, needle: &[u8]) {
    for entry in fs::read_dir(path).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            assert_secret_absent(&path, needle);
        } else {
            let bytes = fs::read(&path).unwrap();
            assert!(
                !bytes.windows(needle.len()).any(|w| w == needle),
                "{}",
                path.display()
            );
        }
    }
}

#[path = "direct_turn/browser_canvas.rs"]
mod browser_canvas;
