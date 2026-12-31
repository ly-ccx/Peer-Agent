use super::{RunTurnOptions, TurnEndKind, external_settlement::TurnContent, logical::LogicalTurn};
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
            control_fingerprint: None,
            fast_mode: None,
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
                command_block: None,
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
                ExternalExit::Unconfirmed(None)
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
        let (state,retryable):(String,bool)=db.query_row("SELECT state,retryable FROM turn_attempts WHERE model_turn_id=? AND timeline_message_id IS NULL",[turn],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
        assert_eq!(
            state,
            if case == "stopped" {
                "cancelled"
            } else {
                "failed"
            }
        );
        assert_eq!(retryable, matches!(case, "timeout" | "denied"));
        assert_eq!(
            k.foreground_retry_target(
                workspace,
                profile.registration_id.as_deref().unwrap(),
                &conversation,
                case
            )
            .unwrap()
            .is_some(),
            retryable
        );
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

#[cfg(unix)]
pub(super) fn assert_external_end(home: &std::path::Path, input: &str, stage: &str, cause: &str) {
    use crate::vnext::projection::{Main, read};
    let db = rusqlite::Connection::open_with_flags(
        home.join(peer_store::matter::MATTER_DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let (workspace,bot,logical,state,count):(String,String,String,String,i64)=db.query_row("SELECT workspace_id,bot_id,logical_conversation_id,state,count(*) FROM turn_attempts JOIN logical_conversations USING(logical_conversation_id) WHERE input_id=?",[input],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).unwrap();
    assert_eq!(count, 1);
    if cause.is_empty() {
        assert_eq!(state, "answered");
        return;
    }
    assert_eq!(state, "effect_unknown");
    assert!(db.prepare("SELECT 1 FROM turn_attempts WHERE input_id=? AND failure_stage=? AND failure_cause_code=? AND user_safe_message IS NOT NULL AND diagnostic_json IS NOT NULL AND retryable=0").unwrap().exists([input,stage,cause]).unwrap(),"{:?}",db.query_row("SELECT diagnostic_json FROM turn_attempts WHERE input_id=?",[input],|r|r.get::<_,String>(0)));
    let k = peer_store::matter::v10::MatterKernelV10::open_live(home).unwrap();
    let q = peer_protocol::projection::ReadProjectionV1Request {
        workspace_id: workspace.clone(),
        bot_id: bot.clone(),
        logical_conversation_id: logical.clone(),
        limit: 32,
        after_seq: None,
        cursor: None,
        locale: "zh".into(),
    };
    let p = read(
        &k,
        Main {
            workspace: &workspace,
            bot: &bot,
            logical: &logical,
        },
        &q,
        vec![],
    )
    .unwrap();
    let a = p
        .attempts
        .into_iter()
        .find(|a| a.input_id == input)
        .unwrap();
    let f = serde_json::json!(a.failure);
    assert_eq!(f["causeCode"], cause);
    assert_eq!(f["failureStage"], stage);
    assert!(f["lastObservationAgeMs"].is_u64(), "{f}");
    assert!(f["stopConfirmed"].is_boolean(), "{f}");
    assert!(!a.retryable && !f.to_string().contains("SECRET"));
}

#[cfg(unix)]
pub(super) async fn with_reclaimer<T>(
    host: &NativeProjectHost,
    w: &str,
    future: impl std::future::Future<Output = T>,
) -> T {
    if !host.short_input_lease {
        return future.await;
    }
    use peer_store::matter::v10::{Fence, Operation};
    let mut k = MatterKernelV10::open_live(host.data_home()).unwrap();
    let generation = k.workspace_writer_state(w).unwrap().unwrap().generation;
    let mut checks = 0;
    let mut first = None;
    let mut last = 0;
    let db = rusqlite::Connection::open_with_flags(
        host.data_home().join(peer_store::matter::MATTER_DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    tokio::pin!(future);
    loop {
        tokio::select! {
            done=&mut future=>{
                assert!(checks>=20 && last-first.unwrap()>6000,"{checks} reclaim passes, {first:?} -> {last}");
                eprintln!("cross-TTL checks={checks} extension={}ms",last-first.unwrap());
                return done
            }
            _=tokio::time::sleep(std::time::Duration::from_millis(120))=>{
                let fence=Fence{workspace:w,owner:host.host_id(),generation,now:chrono::Utc::now().timestamp_millis()};
                let n=k.reclaim_expired_leases_batch(Operation{fence,key:&uuid::Uuid::new_v4().to_string()},32).unwrap();
                assert_eq!(n.inputs,0);
                if let Some(t)=db.query_row("SELECT max(lease_until) FROM turn_attempts WHERE state='running'",[],|r|r.get::<_,Option<i64>>(0)).unwrap(){
                    assert!(t-fence.now<=2300);
                    first.get_or_insert(t);
                    last=t; checks+=1;
                }
            }
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn codex_cross_ttl_zero_steps() {
    use peer_protocol::{
        runtime_harness::RuntimeBinding, runtime_manifest::RuntimeInstanceUpsertInput,
    };
    use peer_runtime::manifest::{ManifestCatalog, RuntimeInstanceStore, preset};
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    let bin = home.path().join("codex-fixture");
    let source=include_str!("../../../peer-core-rpc/tests/fixtures/codex-direct.py").replace("if prompt.startswith(\"interrupt-test-\"):","if True:\n            import time\n            time.sleep(8)\n            text_reply('done')\n            continue\n        if prompt.startswith(\"interrupt-test-\"):");
    std::fs::write(&bin, source).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = RuntimeInstanceStore::new(home.path());
    let mut settings = preset(ManifestCatalog::get("codex").unwrap()).settings;
    settings.binary_path = Some(bin.to_string_lossy().into_owned());
    let binding = RuntimeBinding {
        kind: RuntimeKind::Codex,
        instance_id: Some(settings.instance_id.clone()),
        model: Some("gpt-5.5".into()),
        ..Default::default()
    };
    store
        .upsert(RuntimeInstanceUpsertInput {
            expected_revision: Some(store.list().unwrap().revision),
            instance: settings,
        })
        .unwrap();
    let mut host = NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
    host.short_input_lease = true;
    let (entry, _) = host.bind_workspace(ws.path(), Some("Codex")).unwrap();
    let w = &entry.workspace_id;
    host.ensure_lease(w).unwrap();
    host.set_direct_thread_runtime(w, None, &binding).unwrap();
    host.submit_user_input(w, "codex-quiet", "Inspect project", None)
        .unwrap();
    with_reclaimer(
        &host,
        w,
        host.tick_foreground_after_delivery(
            w,
            (None, None),
            Value::Null,
            &Default::default(),
            None,
        ),
    )
    .await
    .unwrap();
    assert_external_end(home.path(), "codex-quiet", "codex_turn", "");
}
