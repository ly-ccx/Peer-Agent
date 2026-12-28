//! Stop and successor fixtures shared by projection and action-response tests.
use super::*;
use crate::{rpc::PeerRpcClient, state::RuntimeBridge};
use peer_core_rpc::{
    CoreCapabilitiesSummary, InitializeResult, LocalCoreClientConfig, LocalCoreError,
    PROTOCOL_VERSION, ServerInfo, TransportMode,
};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

pub(super) fn targets() -> [QueueTargetKey; 3] {
    [
        QueueTargetKey::main_chat("ws", "logical"),
        QueueTargetKey::matter_run("ws", "run"),
        QueueTargetKey::standalone_worker("ws", "session"),
    ]
}

pub(super) fn start_successor(
    store: &WorkerQueueStore,
    key: &QueueTargetKey,
) -> (QueueDeltaNotification, QueueDeltaNotification) {
    let stopped = QueueDeltaNotification {
        workspace_id: key.workspace_id.clone(),
        target_kind: key.target_kind,
        target_id: key.target_id.clone(),
        slot_phase: Some(ExecutionSlotPhaseWire::Idle),
        drain_policy: Some(QueueDrainPolicyWire::PausedAfterStop),
        state_revision: Some(12),
        has_visible_text: Some(false),
        background: Some(Default::default()),
        items: vec![QueuedMessageItem {
            queue_id: "remaining".into(),
            target_kind: key.target_kind,
            target_id: key.target_id.clone(),
            version: 1,
            status: "queued".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    store.apply_delta(stopped.clone());
    let paused = store.get(key);
    assert!(paused.is_paused() && !paused.show_processing_indicator() && !paused.show_stop_button());
    assert_eq!(paused.state_revision, 12);
    assert_eq!(paused.queued_count(), Some(1));
    assert_eq!(paused.items, stopped.items);

    let successor = QueueDeltaNotification {
        slot_phase: Some(ExecutionSlotPhaseWire::Preparing),
        active_turn_id: Some("successor".into()),
        items: vec![],
        state_revision: Some(13),
        drain_policy: Some(QueueDrainPolicyWire::Auto),
        ..stopped.clone()
    };
    store.apply_delta(successor.clone());
    let running = store.get(key);
    assert!(running.show_stop_button() && running.show_processing_indicator());
    assert_eq!(running.active_turn_id.as_deref(), Some("successor"));
    assert_eq!(running.state_revision, 13);
    assert_eq!(running.queued_count(), Some(0));
    assert!(running.items.is_empty() && !running.is_paused());
    (stopped, successor)
}

pub(super) fn apply(store: &WorkerQueueStore, frame: QueueDeltaNotification, full: bool) {
    if full {
        store.apply_list_response(QueueListResponse {
            ok: true,
            workspace_id: frame.workspace_id,
            target_kind: frame.target_kind,
            target_id: frame.target_id,
            state_revision: frame.state_revision,
            items: frame.items,
            slot_phase: frame.slot_phase,
            active_turn_id: frame.active_turn_id,
            drain_policy: frame.drain_policy,
            has_visible_text: frame.has_visible_text,
            background: frame.background,
            ..Default::default()
        });
    } else {
        store.apply_delta(frame);
    }
}

// Answer only initialization. Keep all queue requests observable and unanswered
// so a list response cannot mask a mutation by the action callback.
async fn reader() -> (PeerRpcClient, BufReader<DuplexStream>) {
    let (client, wire) = tokio::io::duplex(65536);
    let (read, write) = tokio::io::split(client);
    let home = tempfile::tempdir().unwrap();
    let config = LocalCoreClientConfig::new(home.path())
        .with_transport(TransportMode::Stdio)
        .with_heartbeat_interval(None);
    let mut wire = BufReader::new(wire);
    let handshake = async {
        let mut line = String::new();
        wire.read_line(&mut line).await.unwrap();
        let req: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(req["method"], "core.initialize");
        let init = InitializeResult {
            bound_cdhash: None,
            protocol_version: PROTOCOL_VERSION,
            server: ServerInfo {
                name: "peer-core".into(),
                version: "0.2.0-test".into(),
            },
            pid: 4242,
            capabilities: CoreCapabilitiesSummary {
                project_session_coordination_version: Some(1),
                domains: vec!["core".into(), "project".into()],
                planned_domains: vec![],
                bidirectional_host_calls: true,
                registered_external_capabilities: vec![],
            },
            memory_writer_guard: None,
        };
        let reply = json!({"jsonrpc":"2.0", "id":req["id"], "result":init});
        wire.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
    };
    let (rpc, ()) = tokio::join!(PeerRpcClient::connect_io(read, write, config), handshake);
    (rpc.unwrap(), wire)
}

async fn no_frame(wire: &mut BufReader<DuplexStream>) {
    let mut line = String::new();
    assert!(
        tokio::time::timeout(Duration::from_millis(20), wire.read_line(&mut line))
            .await
            .is_err(),
        "unexpected frame or disconnect: {line}"
    );
}

#[tokio::test(start_paused = true)]
async fn late_stop_action_only_requests_the_original_target_and_returns_the_reply() {
    for key in targets() {
        for revision in [Some(12), Some(13), None, Some(0)] {
            let (rpc, mut wire) = reader().await;
            let bridge = RuntimeBridge::new_isolated();
            bridge.attach_reader(&rpc);
            let (stopped, _) = start_successor(&bridge.worker_queues, &key);
            let running = bridge.worker_queues.get(&key);
            let response = QueueActionResponse {
                ok: true,
                state_revision: revision,
                items: stopped.items,
                remaining_count: 1,
                drain_policy: stopped.drain_policy,
                ..Default::default()
            };
            let mut replies = Vec::new();
            bridge.finish_queue_action(key.clone(), Some(response.clone()), |value| {
                assert_eq!(bridge.worker_queues.get(&key), running);
                replies.push(value);
            });
            assert_eq!(replies, [Some(response)]);
            let mut line = String::new();
            tokio::time::timeout(Duration::from_secs(1), wire.read_line(&mut line))
                .await.unwrap().unwrap();
            let req: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(req["method"], "worker.queue.list");
            assert_eq!(req["params"], json!(QueueListRequest {
                workspace_id: key.workspace_id.clone(),
                target_kind: key.target_kind,
                target_id: key.target_id.clone(),
            }));
            no_frame(&mut wire).await;
            assert_eq!(bridge.worker_queues.get(&key), running);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn legacy_action_is_rejected_before_write_and_none_does_not_refresh() {
    for key in targets() {
        let (rpc, mut wire) = reader().await;
        let bridge = RuntimeBridge::new_isolated();
        bridge.attach_reader(&rpc);
        let (stopped, _) = start_successor(&bridge.worker_queues, &key);
        let running = bridge.worker_queues.get(&key);
        let row = &stopped.items[0];
        let req = QueueActionRequest {
            workspace_id: key.workspace_id.clone(),
            target_kind: key.target_kind,
            target_id: key.target_id.clone(),
            action: WorkerQueueActionKind::SendNow,
            queue_id: Some(row.queue_id.clone()),
            expected_version: Some(row.version),
            operation_id: Some("old-row-action".into()),
            ..Default::default()
        };
        assert!(matches!(
            rpc.worker_queue_action(&req).await,
            Err(LocalCoreError::Protocol { message }) if message == "UPGRADE_REQUIRED"
        ));
        let response = bridge.worker_queue_action_rpc(req).await;
        assert!(response.is_none());
        let mut replies = Vec::new();
        bridge.finish_queue_action(key.clone(), response, |value| replies.push(value));
        assert_eq!(replies, [None]);
        no_frame(&mut wire).await;
        assert_eq!(bridge.worker_queues.get(&key), running);
    }
}
