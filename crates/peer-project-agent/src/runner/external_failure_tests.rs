use super::{ProjectAgentRunner, RunTurnOptions, TurnEndKind, codex::TurnContent};
use crate::NativeProjectHost;
use peer_protocol::runtime_harness::{RuntimeFrozenIdentity, RuntimeKind};
use peer_runtime::harness::{AcpDeniedTargetCategory, AcpPermissionDenial};
use serde_json::{Value, json};

#[test]
fn persisted_acp_failure_without_a_reply_is_replayed_idempotently() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let host = NativeProjectHost::new(home.path(), "test", None).unwrap();
    let (entry, profile) = host
        .bind_workspace(project.path(), Some("ACP denial"))
        .unwrap();
    let workspace = &entry.workspace_id;
    let conversation = profile.agent_conversation_id.unwrap();
    let input = host
        .submit_user_input(workspace, "fixture-input", "Try the tool", None)
        .unwrap();
    let opts = RunTurnOptions {
        workspace_id: workspace,
        workspace_path: project.path(),
        conversation_id: &conversation,
        kind: "user",
        user_inputs: std::slice::from_ref(&input),
        wake_events: &[],
        holds_lease: true,
        manual_trial: false,
        worker_model_selection: Value::Null,
    };
    let runner = host.runner();
    let prepared = runner.prepare_external_turn_input(&opts, None).unwrap();
    let turn = &prepared.turn_id;
    let identity = RuntimeFrozenIdentity {
        run_runtime_kind: RuntimeKind::Acp,
        runtime_instance_id: "acp-fixture".into(),
        manifest_id: None,
        instance_config_fingerprint: None,
        model_provider_id: None,
        model: None,
        effort: None,
        profile_revision: None,
        account_scope: None,
        account_usage_revision: None,
        worktree_id: None,
        run_id: turn.clone(),
        turn_id: turn.clone(),
        attempt_id: turn.clone(),
    };
    let store = host.conversations();
    let timeout = peer_runtime::harness::AcpTimeout {
        method: "session/load",
        phase: "response",
        budget_ms: 5000,
        elapsed_ms: 5003,
    };
    let mut failed = TurnContent {
        acp_setup_timing: Some((1_800_000_000_000, 5347)),
        acp_timeout: Some(timeout),
        ..Default::default()
    };
    runner
        .settle_external_turn(
            &opts,
            &identity,
            &prepared,
            "never",
            &mut failed,
            Err(crate::ProjectError::code("runtime_protocol_timeout")),
        )
        .unwrap();
    let records = store
        .read_committed(&conversation, None, 1024 * 1024)
        .unwrap()
        .history
        .messages;
    let meta = &records
        .iter()
        .find(|row| row["kind"] == "agent_turn")
        .unwrap()["meta"];
    assert_eq!(
        meta["diagnosticTiming"],
        json!({"outcome":"error","startedAt":super::external_model_trace::wall_time_iso(1_800_000_000_000),"finishedAt":super::external_model_trace::wall_time_iso(1_800_000_005_347),"durationMs":5347,"modelSpans":[]})
    );
    assert_eq!(meta["diagnostic"]["timeout"], json!(timeout));
    assert_eq!(
        records
            .iter()
            .find(|row| row["card"] == "agent_unavailable")
            .unwrap()["content"],
        "runtime_protocol_timeout"
    );
    let prepared = runner
        .prepare_external_turn_input(&opts, Some("denial"))
        .unwrap();
    let turn = &prepared.turn_id;
    let identity = RuntimeFrozenIdentity {
        turn_id: turn.clone(),
        run_id: turn.clone(),
        attempt_id: turn.clone(),
        ..identity
    };
    let at = crate::now_iso();
    store.append_message_idempotent(&conversation, &json!({
        "id": "fixture-terminal-receipt", "kind": "direct_tool_step", "role": "assistant",
        "turnId": turn, "runtimeIdentity": identity, "content": "",
        "runtimeProtocol": {"phase": "terminal", "status": "completed", "sessionId": "fixture-session"},
    }), &at, None).unwrap();
    let mut denied = TurnContent {
        engine_progress: true,
        permission_denied: true,
        acp_rpc_error_code: Some(-32042),
        acp_denial: Some(AcpPermissionDenial {
            denial_reason_code: "managed_worktree_write_denied",
            denied_tool: "file_edit",
            denied_tool_name: Some("write_file".into()),
            denied_target_summary: None,
            denied_target_category: Some(AcpDeniedTargetCategory::ManagedWorktree),
        }),
        ..TurnContent::default()
    };
    let reply_id = format!("{turn}-reply");
    runner
        .settle_external_turn(&opts, &identity, &prepared, &reply_id, &mut denied, Ok(()))
        .unwrap();
    let read = || {
        store
            .read_committed(&conversation, None, 1024 * 1024)
            .unwrap()
            .history
            .messages
    };
    let before = read();
    let card = before
        .iter()
        .find(|row| row["turnId"] == turn.as_str() && row["card"] == "agent_unavailable")
        .unwrap();
    assert_eq!(
        card["meta"]["diagnostic"],
        json!({
            "denialReasonCode": "managed_worktree_write_denied", "deniedTool": "file_edit", "upstreamRpcCode": -32042,
            "deniedToolName": "write_file", "deniedTargetCategory": "managed_worktree",
        })
    );
    assert!(!before.iter().any(|row| row["id"] == reply_id));
    for _ in 0..5 {
        let replay = ProjectAgentRunner::persisted_external_failure(store, &opts, &prepared)
            .unwrap()
            .expect("preserve the already committed failure");
        assert_eq!(replay.turn_id, *turn);
        assert!(
            matches!(replay.end, TurnEndKind::Failed { code } if code == "acp_permission_interrupted")
        );
    }
    assert_eq!(read(), before);
}
