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
}
impl PermissionInput for EvidenceFault {
    fn decide<'a>(
        &'a mut self,
        _prompt: Value,
        _cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = LocalPermissionDecision> + 'a>> {
        fs::create_dir_all(&self.ledger).unwrap();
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
    assert!(
        runtime
            .recover(BOT, &cancel)
            .await
            .unwrap()
            .permits_new_run()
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
