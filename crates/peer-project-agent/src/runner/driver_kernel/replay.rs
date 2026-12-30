//! Protocol fixtures at the same frame -> envelope -> consumer seam as live
//! dispatch. Host tests below also reopen the v10 database.
use super::*;
use DriverTerminalOutcome as End;
use peer_protocol::{runtime_harness::RuntimeKind, runtime_manifest::RuntimeManifest};
use peer_runtime::model::ModelDelta;
use peer_runtime::{
    harness::{AcpEvent, ClaudeObservation, CodexObservation},
    manifest::ManifestCatalog,
    model::{ModelConfig, wire::Wire},
};

fn freeze(m: &RuntimeManifest, turn: &str) -> FrozenTurn {
    FrozenTurn {
        control_fingerprint: None,
        fast_mode: None,
        run_runtime_kind: m.kind(),
        manifest_id: Some(m.id.clone()),
        runtime_instance_id: "fixture-engine".into(),
        model: Some("fixture-model".into()),
        effort: None,
        profile_revision: None,
        instance_config_fingerprint: None,
        model_provider_id: None,
        account_scope: None,
        account_usage_revision: None,
        worktree_id: None,
        run_id: "run".into(),
        turn_id: turn.into(),
        attempt_id: turn.into(),
    }
}
fn stream(m: &RuntimeManifest, turn: &str, root: &Path) -> (DriverTurnKernel, Vec<DriverEvent>) {
    let f = freeze(m, turn);
    let model = NativeModel::new(
        ModelConfig {
            model: "fixture-model".into(),
            provider: "fixture".into(),
            endpoint: "http://127.0.0.1:1".into(),
            wire: Wire::Chat,
            generation: Default::default(),
        },
        None,
        Duration::from_secs(1),
    )
    .unwrap();
    let prepared = model
        .prepare_request(
            "stable",
            &json!({"messages":[{"role":"user","content":"Inspect project"}]}),
            &json!([]),
            &LiveHistory::default(),
        )
        .unwrap();
    let context = if m.kind() == RuntimeKind::Peer {
        ContextPlan::Native(&prepared)
    } else {
        ContextPlan::External {
            prompt: "Inspect project",
            images: &[],
        }
    };
    let cancel = CancellationToken::new();
    let req = DriverTurnRequest {
        frozen: &f,
        manifest: m,
        workspace: "workspace",
        context,
        projection: &[],
        admitted: &|| true,
        cancel: &cancel,
    };
    let (started, events) = match m.kind() {
        RuntimeKind::Peer => (
            PeerNativeDriver::begin(&req, None, false),
            [
                PeerNativeDriver::translate(&ModelDelta::Thinking("thought")),
                PeerNativeDriver::translate(&ModelDelta::Text("answer")),
            ],
        ),
        RuntimeKind::Codex => (
            CodexDriver::begin(&req, None, false),
            [
                CodexDriver::translate(&CodexObservation::ReasoningSummaryDelta {
                    item_id: "i".into(),
                    summary_index: 0,
                    delta: "thought".into(),
                }),
                CodexDriver::translate(&CodexObservation::Delta("answer".into())),
            ],
        ),
        RuntimeKind::ClaudeCode => (
            ClaudeDriver::begin(&req, None, false),
            [
                ClaudeDriver::translate(&ClaudeObservation::Thinking {
                    index: 0,
                    text: "thought".into(),
                }),
                ClaudeDriver::translate(&ClaudeObservation::Text("answer".into())),
            ],
        ),
        RuntimeKind::Acp => (
            AcpDriver::begin(&req, None, false),
            [
                AcpDriver::translate(&AcpEvent::Thought("thought".into())),
                AcpDriver::translate(&AcpEvent::Text("answer".into())),
            ],
        ),
    };
    if turn == "replacement" {
        let mut invalid = f.clone();
        invalid.manifest_id = Some("wrong-account".into());
        let stale = DriverTurnRequest {
            frozen: &invalid,
            ..req
        };
        let rejected = match m.kind() {
            RuntimeKind::Peer => PeerNativeDriver::begin(&stale, None, true),
            RuntimeKind::Codex => CodexDriver::begin(&stale, None, true),
            RuntimeKind::ClaudeCode => ClaudeDriver::begin(&stale, None, true),
            RuntimeKind::Acp => AcpDriver::begin(&stale, None, true),
        };
        assert_eq!(rejected.unwrap_err(), "frozen_runtime_unavailable");
    }
    let mut k = DriverTurnKernel::new(&f, Some(root));
    assert!(k.emit(started.unwrap()).is_some());
    (k, events.into_iter().map(Option::unwrap).collect())
}
fn artifact(hash: String) -> DriverEvent {
    DriverEvent::ArtifactEmitted {
        artifact_id: "report".into(),
        kind: ArtifactKind::Report,
        path: Some("report.md".into()),
        mime_type: Some("text/markdown".into()),
        bytes: Some(6),
        sha256: Some(hash),
    }
}
fn usage(mode: UsageAccountingMode, cached: bool) -> DriverEvent {
    DriverEvent::UsageReported {
        uncached_input_tokens: Some(if cached && mode == UsageAccountingMode::InclusiveCache {
            100
        } else {
            70
        }),
        cache_read_tokens: Some(if cached { 25 } else { 0 }),
        cache_write_tokens: Some(if cached { 5 } else { 0 }),
        output_tokens: Some(5),
        accounting_mode: mode,
        context_used: None,
        context_window: None,
        is_final: false,
    }
}
async fn matrix(m: &RuntimeManifest) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(root.join("report.md"), "report").unwrap();
    let host = peer_store::HostIdentity::new("replay", peer_store::HostSurface::Desktop, 1, "test")
        .unwrap();
    peer_store::HostLeaseStore::new(&root)
        .acquire(
            "replay",
            &host,
            crate::parse_iso_ms(&crate::now_iso()).unwrap(),
        )
        .unwrap();
    let guard =
        || peer_runtime::harness::AuthorityGuard::subscribe(&root, "replay", &|| true).unwrap();
    for n in 1..=9 {
        let (mut k, events) = stream(m, "attempt", &root);
        let mut text = String::new();
        let mut thinking = String::new();
        for event in events {
            let frame = k.stream.envelope(event);
            let wire = serde_json::to_vec(&frame).unwrap();
            let Some(DriverEvent::ContentDelta {
                channel,
                text: delta,
                ..
            }) = k.consume(serde_json::from_slice(&wire).unwrap())
            else {
                panic!()
            };
            match channel {
                ContentChannel::Text => text += &delta,
                ContentChannel::Reasoning => thinking += &delta,
            }
        }
        assert_eq!((text.as_str(), thinking.as_str()), ("answer", "thought"));
        match n {
            1 => {
                k.close(None).unwrap();
                assert_eq!(k.terminal, Some(End::Completed));
            }
            2 => {
                for (id, allowed) in [("yes", true), ("no", false)] {
                    assert!(k.request(
                        id,
                        "tool",
                        Some(DriverApprovalPrompt {
                            request_id: id.into(),
                            summary: "tool".into()
                        })
                    ));
                    assert!(!k.complete("foreign", "tool", true, &json!({}), 0));
                    assert!(k.complete(
                        id,
                        "tool",
                        allowed,
                        &json!({"status":if allowed{"success"}else{"denied"}}),
                        3
                    ));
                }
                assert_eq!(k.completed["yes"], ToolCallOutcome::Succeeded);
                assert_eq!(k.completed["no"], ToolCallOutcome::Denied);
                k.emit(DriverEvent::Finished {
                    outcome: End::Failed {
                        code: "denied".into(),
                        retryable: true,
                        effect_uncertainty: false,
                    },
                    stop_proof: None,
                    summary: None,
                });
                assert!(matches!(
                    k.terminal,
                    Some(End::Failed {
                        retryable: false,
                        ..
                    })
                ));
            }
            3 => {
                for mode in [
                    UsageAccountingMode::InclusiveCache,
                    UsageAccountingMode::SeparateCache,
                ] {
                    for cached in [false, true] {
                        k.emit(usage(mode, cached)).unwrap();
                        let u = k.usage.as_ref().unwrap();
                        assert_eq!(u["inputTokens"], 70);
                        assert_eq!(u["cacheReadTokens"], if cached { 25 } else { 0 });
                        assert_eq!(u["cacheHitRate"], if cached { 0.25 } else { 0.0 });
                    }
                }
                k.close(None).unwrap();
            }
            4 => {
                assert!(k.emit(artifact("error".into())).is_none());
                assert!(k.artifacts.is_empty());
                let hash = crate::coordination_bridge::sha256_hex(b"report");
                k.emit(artifact(hash.clone())).unwrap();
                assert_eq!(k.artifacts["report"], hash);
                k.close(None).unwrap();
                let (mut failed, _) = stream(m, "error", &root);
                failed.emit(DriverEvent::ContentDelta {
                    channel: ContentChannel::Text,
                    text: "error report.md".into(),
                    item_id: None,
                });
                failed.close(Some("failed")).unwrap();
                assert!(failed.artifacts.is_empty());
            }
            5 => {
                k.close(None).unwrap();
                assert!(k.close(Some("error")).is_err());
                assert!(
                    k.emit(usage(UsageAccountingMode::SeparateCache, true))
                        .is_none()
                );
                assert!(
                    k.emit(DriverEvent::ContentDelta {
                        channel: ContentChannel::Text,
                        text: "late".into(),
                        item_id: None
                    })
                    .is_none()
                );
                assert_eq!(k.terminal, Some(End::Completed));
                assert_eq!(k.diagnostics, 3);
            }
            6 => {
                let frame = k
                    .stream
                    .envelope(usage(UsageAccountingMode::SeparateCache, true));
                k.consume(frame.clone()).unwrap();
                assert!(k.consume(frame.clone()).is_none());
                assert!(
                    k.consume(DriverEventEnvelope {
                        seq: frame.seq + 2,
                        ..frame
                    })
                    .is_none()
                );
                assert!(k.close(None).is_err());
                assert!(matches!(k.terminal, Some(End::OutcomeUnknown { .. })));
                let (mut lost, _) = stream(m, "lost", &root);
                lost.close(Some("runtime_stream_incomplete")).unwrap();
                assert!(matches!(lost.terminal, Some(End::Failed { .. })));
            }
            7 => {
                let token = CancellationToken::new();
                let mut watch = crate::runner::dispatch::TurnWatch::new(
                    guard(),
                    &token,
                    &|| peer_runtime::harness::AuthorityCheck::Valid,
                    None,
                );
                token.cancel();
                let code = watch
                    .drive(std::future::ready(Ok(())), None)
                    .await
                    .unwrap_err();
                assert_eq!(code, "CANCELLED");
                k.proof = Some(DriverStopProof {
                    pid: Some(123),
                    start_identity: Some("fixture".into()),
                    exit_code: Some(0),
                    stopped: true,
                });
                k.close(Some(code)).unwrap();
                assert!(k.proof.as_ref().unwrap().stopped);
                assert_eq!(k.terminal, Some(End::Cancelled));
                assert!(
                    k.consume(DriverEventEnvelope {
                        attempt_id: "attempt".into(),
                        turn_id: None,
                        seq: 5,
                        occurred_at_ms: 0,
                        event: usage(UsageAccountingMode::InclusiveCache, false)
                    })
                    .is_none()
                );
            }
            8 => {
                let token = CancellationToken::new();
                let at = tokio::time::Instant::now() + Duration::from_millis(2);
                let mut watch = crate::runner::dispatch::TurnWatch::new(
                    guard(),
                    &token,
                    &|| peer_runtime::harness::AuthorityCheck::Valid,
                    Some(at),
                );
                let code = watch
                    .drive::<()>(std::future::pending(), watch.deadline)
                    .await
                    .unwrap_err();
                k.close(Some(code)).unwrap();
                assert!(
                    matches!(&k.terminal,Some(End::Failed{code,..}) if code=="runtime_turn_timeout")
                );
                let mut stale = k
                    .stream
                    .envelope(usage(UsageAccountingMode::SeparateCache, false));
                stale.attempt_id = "other".into();
                let (mut replacement, _) = stream(m, "replacement", &root);
                assert!(replacement.consume(stale).is_none());
                replacement
                    .close(Some("frozen_runtime_unavailable"))
                    .unwrap();
                assert!(matches!(
                    replacement.terminal,
                    Some(End::Failed {
                        retryable: false,
                        ..
                    })
                ));
            }
            9 => {
                k.request("pending", "edit", None);
                assert_eq!(
                    k.close(Some("transport_closed")).unwrap_err().code,
                    "runtime_attempt_effect_unknown"
                );
                assert!(matches!(k.terminal, Some(End::OutcomeUnknown { .. })));
                assert!(k.pending.contains("pending"));
            }
            _ => unreachable!(),
        }
        eprintln!("W3 {} scenario {n} passed", m.id);
    }
}
#[tokio::test]
async fn four_driver_fault_matrix() {
    for id in ["peer", "codex", "claude_code", "opencode"] {
        matrix(ManifestCatalog::get(id).unwrap()).await;
    }
}

#[test]
fn declared_acp_and_restart() {
    use crate::runner::{external_settlement::TurnContent, logical::LogicalTurn};
    use peer_store::matter::v10::ExternalExit;
    let mut acme = ManifestCatalog::get("custom_acp").unwrap().clone();
    acme.id = "fixture_acme_acp".into();
    acme.display_name = "Acme".into();
    assert_eq!(acme.kind(), RuntimeKind::Acp);
    for success in [true, false] {
        let home = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let root = ws.path().canonicalize().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", None).unwrap();
        let (entry, profile) = host.bind_workspace(&root, Some("Acme")).unwrap();
        let workspace = &entry.workspace_id;
        let conversation = host.logical_main(&profile).unwrap();
        let ctx = LogicalTurn::fixture_for(&host, workspace, "input", Some(acme.kind()));
        let input=serde_json::from_value(json!({"inputId":"input","workspaceId":workspace,"surface":"desktop","text":"Inspect project","createdAt":crate::now_iso()})).unwrap();
        let opts = RunTurnOptions {
            workspace_id: workspace,
            workspace_path: &root,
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
        let frozen = freeze(&acme, turn);
        ctx.external_launch().unwrap();
        let (kernel, events) = stream(&acme, turn, &root);
        let mut content = TurnContent {
            journal: Some(ctx.clone()),
            kernel: Some(kernel),
            ..Default::default()
        };
        for frame in events {
            runner.project_driver_event(workspace, &mut content, frame);
        }
        assert_eq!(content.streamed, "answer");
        runner.project_acp_event(
            workspace,
            &mut content,
            &mut HashSet::new(),
            AcpEvent::Tool {
                id: "call".into(),
                update: json!({"status":"in_progress","title":"read","kind":"read"}),
            },
        );
        if success {
            runner.project_acp_event(
                workspace,
                &mut content,
                &mut HashSet::from(["call".into()]),
                AcpEvent::Tool {
                    id: "call".into(),
                    update: json!({"status":"completed"}),
                },
            );
            runner.project_driver_event(
                workspace,
                &mut content,
                usage(UsageAccountingMode::SeparateCache, true),
            );
            std::fs::write(root.join("report.md"), "report").unwrap();
            runner.project_driver_event(
                workspace,
                &mut content,
                artifact(crate::coordination_bridge::sha256_hex(b"report")),
            );
            assert_eq!(content.kernel.as_ref().unwrap().artifacts.len(), 1);
        }
        let mut settle = || {
            ctx.clone().scoped(|| {
                runner.settle_external_turn(
                    &opts,
                    &frozen,
                    &prepared,
                    "reply",
                    &mut content,
                    if success {
                        Ok(())
                    } else {
                        Err(ProjectError::code("transport_closed"))
                    },
                )
            })
        };
        if success {
            let out = settle().unwrap();
            assert!(matches!(out.end, TurnEndKind::ReplyCommitted { .. }));
            assert_eq!(out.tool_calls, 1);
            assert!(settle().is_err());
        } else {
            assert_eq!(
                settle().err().unwrap().code,
                "runtime_attempt_effect_unknown"
            );
            ctx.end_external(ExternalExit::Unconfirmed(None)).unwrap();
            let db = rusqlite::Connection::open_with_flags(
                home.path().join(peer_store::matter::MATTER_DATABASE),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            let count:i64=db.query_row("SELECT count(*) FROM turn_attempts WHERE model_turn_id=? AND state='failed' AND retryable=1 AND timeline_message_id IS NULL",[turn],|r|r.get(0)).unwrap();
            assert_eq!(count, 1);
            assert!(host.retry_stopped_input(workspace, "input").unwrap());
        }
    }
}

#[cfg(all(
    feature = "test-fixtures",
    any(target_os = "macos", target_os = "linux")
))]
#[tokio::test]
async fn managed_cancellation_and_timeout() {
    use peer_runtime::harness::{WorkerProcesses, worker_process_identity};
    for id in ["peer", "codex", "claude_code", "opencode"] {
        for timeout in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            let (mut k, frames) = stream(ManifestCatalog::get(id).unwrap(), "physical", &root);
            let token = CancellationToken::new();
            let processes = WorkerProcesses::default();
            let (tx, rx) = tokio::sync::oneshot::channel();
            let child = processes.fixture_worker(&root, tx, token.clone());
            let interrupt = async {
                rx.await.unwrap();
                assert!(processes.receipt().is_none());
                if timeout {
                    assert!(
                        tokio::time::timeout(Duration::from_millis(10), token.cancelled())
                            .await
                            .is_err()
                    );
                }
                token.cancel();
            };
            let (stopped, ()) = tokio::join!(child, interrupt);
            stopped.unwrap();
            let receipt = processes.receipt().unwrap();
            assert_eq!(receipt.len(), 1);
            let (pid, started) = receipt[0];
            assert_ne!(worker_process_identity(pid).map(|x| x.0), Some(started));
            k.proof = Some(DriverStopProof {
                pid: Some(pid),
                start_identity: Some(started.to_string()),
                stopped: true,
                exit_code: None,
            });
            k.close(Some(if timeout {
                "runtime_turn_timeout"
            } else {
                "CANCELLED"
            }))
            .unwrap();
            assert!(matches!(
                (&k.terminal, timeout),
                (Some(End::Cancelled), false) | (Some(End::Failed { .. }), true)
            ));
            assert!(frames.into_iter().all(|late| k.emit(late).is_none()));
            eprintln!("{id} pid={pid} start={started} reaped timeout={timeout}");
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn acme_via_registered_stdio_instance() {
    use peer_protocol::{
        runtime_harness::RuntimeBinding, runtime_manifest::RuntimeInstanceUpsertInput,
    };
    use peer_runtime::manifest::{RuntimeInstanceStore, preset};
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    let binary = home.path().join("acme");
    let acme_script = concat!(
        "#!/usr/bin/env python3\n",
        include_str!("../../../../peer-runtime/tests/fixtures/control-discovery.py"),
        r#"
import sys,json
if '--version' in sys.argv:
    print('acme 2.4.5')
    sys.exit()
def send(**p):
    print(json.dumps(dict(jsonrpc='2.0',**p)),flush=True)
def update(tag,**p):
    send(method='session/update',params=dict(sessionId='acme-1',update=dict(sessionUpdate=tag,**p)))
for line in sys.stdin:
    frame=json.loads(line)
    method=frame.get('method')
    result={}
    if method=='initialize':
        result=dict(protocolVersion=1,agentCapabilities=dict(mcpCapabilities=dict(http=True)),agentInfo=dict(name='Acme',version='2.4.5'))
    elif method=='session/new':
        discover_control(frame['params']['mcpServers'])
        result=dict(sessionId='acme-1')
    elif method=='session/prompt':
        update('agent_thought_chunk',content=dict(type='text',text='private'))
        update('tool_call',kind='read',toolCallId='call',title='read',status='in_progress')
        update('tool_call_update',toolCallId='call',status='completed')
        update('usage_update',used=43,size=1024)
        update('agent_message_chunk',content=dict(type='text',text='Acme fixture answer'))
        result=dict(stopReason='end_turn',_meta=dict(usage=dict(inputTokens=31,outputTokens=12,providerRequestCount=1)))
    if 'id' in frame:
        send(id=frame['id'],result=result)
"#
    );
    std::fs::write(&binary, acme_script).unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = RuntimeInstanceStore::new(home.path());
    let mut instance = preset(ManifestCatalog::get("custom_acp").unwrap()).settings;
    instance.instance_id = "fixture-acme-acp".into();
    instance.display_name = "Acme".into();
    instance.binary_path = Some(binary.display().to_string());
    let binding = RuntimeBinding {
        kind: RuntimeKind::Acp,
        instance_id: Some(instance.instance_id.clone()),
        acp_product_id: Some(instance.manifest_id.clone()),
        ..Default::default()
    };
    store
        .upsert(RuntimeInstanceUpsertInput {
            expected_revision: Some(store.list().unwrap().revision),
            instance,
        })
        .unwrap();
    let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
    let (entry, _) = host.bind_workspace(ws.path(), Some("Acme")).unwrap();
    let workspace = &entry.workspace_id;
    host.profiles()
        .set_runtime_binding(workspace, Some(binding))
        .unwrap();
    host.ensure_lease(workspace).unwrap();
    host.submit_user_input(workspace, "input", "Inspect project", None)
        .unwrap();
    let report = host
        .tick_foreground_after_delivery(
            workspace,
            (None, None),
            Value::Null,
            &CancellationToken::new(),
            None,
        )
        .await
        .unwrap();
    let out = report.last_turn.unwrap();
    assert!(
        matches!(out.end, TurnEndKind::ReplyCommitted { .. }),
        "{:?}",
        out.end
    );
    assert_eq!(out.tool_calls, 1);
    let messages = host
        .directory()
        .read_interactions(workspace, 50, None)
        .unwrap()
        .messages;
    assert!(
        messages
            .iter()
            .any(|m| m["content"] == "Acme fixture answer")
    );
}
