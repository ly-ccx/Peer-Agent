//! Headless projection fixture. No signed service or model is used here.
//! It has no submit endpoint. Reads come from a private Actor or the observed
//! Core. Queue controls use the private writer and its original receipts.
use super::{owner::QueueOwner, *};
use crate::state::worker_queue::stop_regression::view_reader;
use peer_contract::{
    delivery_receipt::{FollowupSender, QUEUE_CHANGE_READ, TrayAction, TrayChange},
    worker_delivery::{QueueListRequest, WorkerDeliveryTargetKind},
};
use serde_json::{Value, json};

fn install(bridge: &RuntimeBridge, rpc: &PeerRpcClient) {
    assert!(rpc.supports_scoped_input());
    bridge.attach_reader(rpc);
    assert!(bridge.current_reader(rpc));
    bridge.update_snapshot(|s| {
        s.generation = 1;
        s.edits.source.attachment = 1;
        s.edits.source = crate::state_wave4::edits::Source::of(rpc, s);
    });
}

async fn reply(wire: &mut BufReader<DuplexStream>, id: Value, result: Value) {
    let response = json!({"jsonrpc":"2.0","id":id,"result":result});
    wire.write_all(format!("{response}\n").as_bytes())
        .await
        .unwrap();
}

impl QueueOwner {
    pub fn view_bridge(&self) -> Arc<RuntimeBridge> {
        let bridge = RuntimeBridge::new_isolated();
        self.attach_view(&bridge);
        bridge
    }

    pub fn attach_view(&self, bridge: &RuntimeBridge) {
        self.attach_queue_controls(bridge, false);
    }

    pub(crate) fn attach_queue_controls(&self, bridge: &RuntimeBridge, all: bool) {
        use peer_store::{AcquireLease, HostIdentity, HostLeaseStore, HostSurface};
        let host = HostIdentity::new(
            "writer",
            HostSurface::Desktop,
            std::process::id(),
            "queue-test",
        )
        .unwrap();
        let acquired = HostLeaseStore::new(&self.root)
            .acquire(
                &self.workspace,
                &host,
                chrono::Utc::now().timestamp_millis(),
            )
            .unwrap();
        let AcquireLease::Acquired {
            token,
            took_over: false,
        } = acquired
        else {
            panic!("test requires an unused private workspace");
        };
        let take = TrayAction::WithdrawToEdit.method();
        // The default client can observe queued input without negotiating
        // tray mutations. Only a build that offers them may get those methods.
        let mut methods = Vec::new();
        if cfg!(any(feature = "local-acceptance", feature = "local-daily")) {
            methods.extend([QUEUE_CHANGE_READ, take]);
            if all {
                methods.extend([TrayAction::Cancel.method(), TrayAction::SendNow.method()]);
            }
        } else {
            assert!(!all);
        }
        let (rpc, mut wire) = self.worker.block_on(view_reader(true, &methods));
        let _entered = self.worker.enter();
        install(bridge, &rpc);
        let (root, ws, reg, logical) = (
            self.root.clone(),
            self.workspace.clone(),
            self.registration.clone(),
            self.logical.clone(),
        );
        let client = rpc.instance().to_string();
        self.worker.spawn(async move {
            let _lease = token;
            let supervisor = peer_project_agent::SessionSupervisor::new(&root, None);
            let policies = peer_store::PolicyStore::new(&root);
            let mut line = String::new();
            while wire.read_line(&mut line).await.unwrap() != 0 {
                let mut frame: Value = serde_json::from_str(&line).unwrap();
                line.clear();
                let params = frame["params"].take();
                let result = match frame["method"].as_str().unwrap() {
                    "worker.queue.list" => {
                        let q: QueueListRequest = serde_json::from_value(params).unwrap();
                        assert_eq!((&q.workspace_id, &q.target_id), (&ws, &logical));
                        assert_eq!(q.target_kind, WorkerDeliveryTargetKind::MainChat);
                        json!(supervisor.list_worker_queue(&q, Some(&reg)).unwrap())
                    }
                    method if method != QUEUE_CHANGE_READ && methods.contains(&method) => {
                        let req: TrayChange = serde_json::from_value(params).unwrap();
                        let key = &req.key;
                        assert!(req.valid());
                        assert_eq!(key.action.method(), method);
                        assert_eq!(key.target_kind, WorkerDeliveryTargetKind::MainChat);
                        assert_eq!(
                            (&key.workspace_id, &key.target_id, &key.registration_id),
                            (&ws, &logical, &reg)
                        );
                        let FollowupSender::Desktop {
                            client: who,
                            access_revision,
                            ..
                        } = &req.sender
                        else {
                            panic!("desktop edit")
                        };
                        assert_eq!(who, &client);
                        let (receipt, claim) = supervisor
                            .submit_tray_change(&req, "epoch", || {
                                let policy = policies.read_existing(&ws).ok()?;
                                (policy.revision.to_string() == *access_revision
                                    && policy.access_level.as_str() == "ask_before_local")
                                    .then_some(policy)
                            })
                            .unwrap();
                        assert!(claim.is_none());
                        assert_eq!(
                            supervisor.read_tray_change(key).unwrap().as_ref(),
                            Some(&receipt)
                        );
                        json!(receipt)
                    }
                    QUEUE_CHANGE_READ => {
                        let key = serde_json::from_value(params).unwrap();
                        json!(supervisor.read_tray_change(&key).unwrap().unwrap())
                    }
                    other => panic!("unexpected UI request {other}"),
                };
                reply(&mut wire, frame["id"].take(), result).await;
            }
        });
    }
}

#[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
impl QueueCore {
    pub fn attach_list_view(&self, bridge: &RuntimeBridge) -> PeerRpcClient {
        let (rpc, mut wire) = self.rt.block_on(view_reader(
            true,
            &[
                QUEUE_CHANGE_READ,
                TrayAction::Cancel.method(),
                TrayAction::ResumeQueue.method(),
            ],
        ));
        let _entered = self.rt.enter();
        install(bridge, &rpc);
        let core = self.rpc.clone();
        self.rt.spawn(async move {
            let mut line = String::new();
            while wire.read_line(&mut line).await.unwrap() != 0 {
                let mut frame: Value = serde_json::from_str(&line).unwrap();
                line.clear();
                // No mutation receipt in this recovery test. A rejected delete
                // and its lookup must preserve the row until Core advances.
                if frame["method"] == TrayAction::Cancel.method() || frame["method"] == QUEUE_CHANGE_READ {
                    let denied = json!({"jsonrpc":"2.0","id":frame["id"],"error":{
                        "code":peer_core_rpc::CODE_UNAUTHORIZED,"message":"rejected in isolated list test"
                    }});
                    wire.write_all(format!("{denied}\n").as_bytes()).await.unwrap();
                    continue;
                }
                assert_eq!(frame["method"], "worker.queue.list");
                let query = serde_json::from_value(frame["params"].take()).unwrap();
                let fresh = core.worker_queue_list(&query).await.unwrap();
                reply(&mut wire, frame["id"].take(), json!(fresh)).await;
            }
        });
        rpc
    }
}

// Production treats deltas as refresh hints. Advance the underlying private
// list independently of any UI action before delivering each notification.
#[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
impl QueueCore {
    pub fn stage_failure(&self, ws: &str) {
        use peer_store::matter::v11::*;
        let actor = peer_store::matter::v10::actor_for(self.home.path()).unwrap();
        let slot = actor
            .set_slot_phase(
                ws.into(),
                DeliveryTargetKind::MainChat,
                self.logical.clone(),
                ExecutionSlotPhase::Idle,
                None,
                Some(false),
                Some(QueueDrainPolicy::PausedAfterFailure),
                Some(Some("failed".into())),
                None,
                DeliveryEngineKind::Acp,
                false,
                1_700_000_000_002,
            )
            .unwrap();
        assert_eq!(slot.state_revision, 12);
    }

    pub fn stage_empty_list(&self, ws: &str) {
        use peer_store::matter::v11::*;
        let actor = peer_store::matter::v10::actor_for(self.home.path()).unwrap();
        let kind = DeliveryTargetKind::MainChat;
        let answer = actor
            .apply_queue_action(QueueActionCmd {
                scope: ws.into(),
                target_kind: kind,
                target_id: self.logical.clone(),
                action: QueueActionKind::Cancel {
                    delivery_id: "q-paused-1".into(),
                    expected_version: 1,
                },
                claim_owner: "main_chat:fixture".into(),
                claim_ttl_ms: 120_000,
                now_ms: 1_700_000_000_003,
            })
            .unwrap();
        assert!(matches!(
            answer,
            QueueActionOutcome::Applied {
                remaining_count: 0,
                ..
            }
        ));
        let next = actor
            .read_projected_slot_snapshot(ws, kind, &self.logical)
            .unwrap();
        assert_eq!(next.slot.state_revision, 13);
        assert_eq!(next.slot.drain_policy, QueueDrainPolicy::Auto);
        assert!(next.items.is_empty());
    }
}
