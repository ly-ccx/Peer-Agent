use super::{RunTurnOptions, TurnEndKind, codex::TurnContent, logical::LogicalTurn};
use crate::NativeProjectHost;
use peer_protocol::runtime_harness::{RuntimeFrozenIdentity, RuntimeKind};
use peer_runtime::harness::{AcpDeniedTargetCategory, AcpPermissionDenial};
use serde_json::{Value, json};

use peer_store::matter::v10::{ExternalExit, MatterKernelV10};

#[test]
fn persisted_acp_failure_without_a_reply_is_replayed_idempotently() {
    for case in ["timeout", "denied", "rejected", "stopped"] {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let host = NativeProjectHost::new(home.path(), "test", None).unwrap();
        let (entry, profile) = host
            .bind_workspace(project.path(), Some("ACP denial"))
            .unwrap();
        let workspace = &entry.workspace_id;
        let conversation = host.logical_main(&profile).unwrap();
        let ctx = LogicalTurn::fixture_for(&host, workspace, case, Some(RuntimeKind::Acp));
        let input=serde_json::from_value(json!({"inputId":case,"workspaceId":workspace,"surface":"desktop","text":"Inspect project","createdAt":crate::now_iso()})).unwrap();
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
        let prepared = ctx
            .clone()
            .scoped(|| runner.prepare_external_turn_input(&opts, None))
            .unwrap();
        let turn = &prepared.turn_id;
        let identity = RuntimeFrozenIdentity {
            run_runtime_kind: RuntimeKind::Acp,
            runtime_instance_id: "fixture-engine".into(),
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

        let end = match case {
            "rejected" => ExternalExit::RejectedBeforeLaunch,
            "stopped" => ExternalExit::Stopped,
            _ => {
                ctx.external_launch().unwrap();
                for phase in if case == "timeout" {
                    vec!["dispatch"]
                } else {
                    vec!["dispatch", "terminal"]
                } {
                    ctx.transport(&json!({"id":phase,"kind":"direct_tool_step","turnId":turn,"runtimeIdentity":identity,
                        "runtimeProtocol":{"phase":phase,"status":if phase=="terminal"{"completed"}else{"dispatched"},"sessionId":"fixture-session"}})).unwrap();
                }
                let (content, result) = if case == "timeout" {
                    (
                        &mut failed,
                        Err(crate::ProjectError::code("runtime_protocol_timeout")),
                    )
                } else {
                    (&mut denied, Ok(()))
                };
                let out = ctx
                    .clone()
                    .scoped(|| {
                        runner.settle_external_turn(
                            &opts, &identity, &prepared, "never", content, result,
                        )
                    })
                    .unwrap();
                assert_eq!(out.tool_calls, 0);
                assert!(matches!(out.end, TurnEndKind::Failed { .. }));
                ExternalExit::Unconfirmed
            }
        };
        ctx.end_external(end).unwrap();
        let saved = ctx.saved_fixture();
        let meta = &saved["meta"];
        if case == "timeout" {
            assert_eq!(
                meta["diagnosticTiming"],
                json!({"outcome":"error","startedAt":super::external_model_trace::wall_time_iso(1_800_000_000_000),"finishedAt":super::external_model_trace::wall_time_iso(1_800_000_005_347),"durationMs":5347,"modelSpans":[]})
            );
            assert_eq!(meta["diagnostic"]["timeout"], json!(timeout));
            assert_eq!(meta["externalFailureCode"], "runtime_protocol_timeout");
        } else if case == "denied" {
            assert_eq!(meta["externalFailureCode"], "acp_permission_interrupted");
            assert_eq!(
                meta["diagnostic"],
                json!({"denialReasonCode":"managed_worktree_write_denied","deniedTool":"file_edit","upstreamRpcCode":-32042,"deniedToolName":"write_file","deniedTargetCategory":"managed_worktree"})
            );
        }
        let mut k = MatterKernelV10::open_live(home.path()).unwrap();
        let writer = k.workspace_writer_state(workspace).unwrap().unwrap();
        let f = peer_store::matter::v10::Fence {
            workspace,
            owner: host.host_id(),
            generation: writer.generation,
            now: chrono::Utc::now().timestamp_millis(),
        };
        while k
            .commit_next_timeline_item(f, &conversation)
            .unwrap()
            .is_some()
        {}
        let db = rusqlite::Connection::open_with_flags(
            home.path().join(peer_store::matter::MATTER_DATABASE),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let state:String=db.query_row("SELECT state FROM turn_attempts WHERE model_turn_id=? AND retryable=0 AND timeline_message_id IS NULL",[turn],|r|r.get(0)).unwrap();
        assert_eq!(
            state,
            match case {
                "rejected" => "failed",
                "stopped" => "cancelled",
                _ => "effect_unknown",
            }
        );
        assert!(!host.retry_stopped_input(workspace, case).unwrap());
        let read = || {
            host.directory()
                .read_interactions(workspace, 50, None)
                .unwrap()
                .messages
        };
        let before = read();
        assert!(!before.iter().any(|m| m["kind"] == "agent_reply"));
        assert_eq!(
            before
                .iter()
                .filter(|m| m["card"] == "agent_unavailable")
                .count(),
            usize::from(case == "rejected")
        );
        for private in [
            "session/load",
            "managed_worktree_write_denied",
            "fixture-session",
            "upstreamRpcCode",
        ] {
            assert!(!json!(before).to_string().contains(private));
        }
        for _ in 0..5 {
            assert_eq!(read(), before);
            assert_eq!(ctx.saved_fixture(), saved)
        }
    }
}
