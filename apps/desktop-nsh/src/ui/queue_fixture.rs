//! Isolated Core reader. Its real, unbound handshake is asserted on every use.
//! The separate in-memory UI fixture only observes fresh reads and private Actor results.
use crate::{rpc::PeerRpcClient, state::RuntimeBridge};
use peer_core_rpc::{CoreEngine, CoreServerConfig, LocalCoreClientConfig};
use peer_project_agent::profile::{BotProfileStore, CreateBotProfile};
use std::{sync::Arc, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, duplex};

pub(crate) struct QueueCore {
    pub rt: tokio::runtime::Runtime,
    pub rpc: PeerRpcClient,
    pub home: tempfile::TempDir,
    pub registration: String,
    pub logical: String,
    engine: Arc<CoreEngine>,
    wire: Option<(BufReader<DuplexStream>, DuplexStream)>,
}

impl QueueCore {
    pub fn new(workspace: &str, conversation: &str) -> Self {
        Self::connect(workspace, conversation, false)
    }

    pub fn unbound_desktop(workspace: &str, conversation: &str) -> Self {
        Self::connect(workspace, conversation, true)
    }

    fn connect(workspace: &str, conversation: &str, desktop: bool) -> Self {
        let home = tempfile::tempdir().unwrap();
        let (profile, _) = BotProfileStore::new(home.path())
            .create(&CreateBotProfile {
                workspace_id: workspace,
                display_name: "大皮",
                managed: false,
                agent_conversation_id: conversation,
                avatar_salt: "",
            })
            .unwrap();
        let registration = profile.registration_id.unwrap();
        let logical = peer_store::matter::v10::actor_for(home.path())
            .unwrap()
            .with_kernel(true, |k| k.register_bot(workspace, &registration))
            .unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let (engine, rpc, wire) = rt.block_on(async {
            let engine = CoreEngine::new(
                CoreServerConfig::new(env!("CARGO_PKG_VERSION"), home.path().into()),
                Default::default(),
                None,
            )
            .unwrap();
            let (out, observe) = duplex(256 * 1024);
            let (mut pass, input) = duplex(256 * 1024);
            let (response, incoming) = duplex(256 * 1024);
            tokio::spawn(peer_core_rpc::serve_connection(
                engine.clone(),
                input,
                response,
            ));
            let mut reader = BufReader::new(observe);
            let config = if desktop {
                crate::rpc::build_client_config(
                    home.path().into(),
                    peer_core_rpc::DefaultReverseHostHandler::new(),
                )
            } else {
                LocalCoreClientConfig::new(home.path())
            }
            .with_heartbeat_interval(None);
            let init = async {
                let mut line = String::new();
                reader.read_line(&mut line).await.unwrap();
                assert_eq!(
                    serde_json::from_str::<serde_json::Value>(&line).unwrap()["method"],
                    "core.initialize"
                );
                if desktop {
                    use peer_contract::delivery_receipt::{ADMISSION_QUERY, SCOPED_INPUT};
                    let frame: serde_json::Value = serde_json::from_str(&line).unwrap();
                    let params = &frame["params"];
                    assert_eq!(params["client"]["name"], "peer-desktop");
                    assert_eq!(params["deliveryReceipt"], ADMISSION_QUERY);
                    assert_eq!(params["desktopInput"], SCOPED_INPUT);
                    assert!(params["bundle"].is_null());
                }
                pass.write_all(line.as_bytes()).await.unwrap();
            };
            let (rpc, ()) = tokio::join!(PeerRpcClient::connect_io(incoming, out, config), init);
            (engine, rpc.unwrap(), (reader, pass))
        });
        assert!(!rpc.supports_scoped_input());
        Self {
            rt,
            rpc,
            home,
            registration,
            logical,
            engine,
            wire: Some(wire),
        }
    }

    pub fn register_policy(&self, ws: &str) {
        let policies = peer_store::PolicyStore::new(self.home.path());
        let at = "2026-12-28T00:00:00Z";
        policies
            .initialize(
                serde_json::from_value(serde_json::json!("ask_before_local")).unwrap(),
                at,
                None,
            )
            .unwrap();
        policies.read_or_register(ws, at).unwrap();
    }

    pub fn read_policy_before_mount(
        &mut self,
        ws: &str,
    ) -> (crate::rpc::WorkspaceAccessLevel, u64) {
        self.register_policy(ws);
        let (reader, pass) = self.wire.as_mut().unwrap();
        self.rt.block_on(async {
            let relay = async {
                let mut line = String::new();
                reader.read_line(&mut line).await.unwrap();
                let frame: serde_json::Value = serde_json::from_str(&line).unwrap();
                assert_eq!(frame["method"], "project.access.read");
                assert_eq!(frame["params"]["workspaceId"], ws);
                pass.write_all(line.as_bytes()).await.unwrap();
            };
            let (policy, ()) = tokio::join!(self.rpc.access_revision(ws), relay);
            policy.unwrap()
        })
    }

    pub fn attach(&self, bridge: &RuntimeBridge) {
        let _entered = self.rt.enter();
        bridge.attach_reader(&self.rpc);
        assert!(bridge.has_rpc_client() && bridge.current_reader(&self.rpc));
        bridge.update_snapshot(|s| {
            s.edits.source = crate::state_wave4::edits::Source::of(&self.rpc, s)
        });
    }

    // The client may already have requested its list. Inspect the full outgoing
    // frame before forwarding it unchanged to the same Core as initialization.
    pub fn forward(&mut self, expected: Option<&crate::state::worker_queue::QueueTargetKey>) {
        let (mut reader, mut pass) = self.wire.take().unwrap();
        if let Some(key) = expected {
            self.rt.block_on(async {
                let mut line = String::new();
                tokio::time::timeout(Duration::from_secs(1), reader.read_line(&mut line))
                    .await
                    .unwrap()
                    .unwrap();
                let frame: serde_json::Value = serde_json::from_str(&line).unwrap();
                assert_eq!(frame["method"], "worker.queue.list");
                assert_eq!(
                    frame["params"],
                    serde_json::json!(peer_contract::worker_delivery::QueueListRequest {
                        workspace_id: key.workspace_id.clone(),
                        target_kind: key.target_kind,
                        target_id: key.target_id.clone(),
                    })
                );
                eprintln!("observed {} {}", frame["method"], frame["params"]);
                pass.write_all(line.as_bytes()).await.unwrap();
            });
        }
        self.rt.spawn(async move {
            let mut line = String::new();
            while reader.read_line(&mut line).await.unwrap() != 0 {
                let frame: serde_json::Value = serde_json::from_str(&line).unwrap();
                let method = frame["method"].as_str().unwrap();
                assert!(
                    matches!(
                        method,
                        "project.access.read" | "worker.queue.list" | "core.ping" | "core.shutdown"
                    ),
                    "unexpected request: {method}"
                );
                pass.write_all(line.as_bytes()).await.unwrap();
                line.clear();
            }
        });
    }
}

impl Drop for QueueCore {
    fn drop(&mut self) {
        drop(self.wire.take());
        self.rt.block_on(async {
            let _ = tokio::time::timeout(Duration::from_secs(5), async {
                let _ = self.rpc.inner().shutdown(false).await;
                self.engine.shutdown_and_drain().await;
            })
            .await;
        });
        peer_store::matter::v10::actor::evict_actor(self.home.path());
    }
}

// A separate, already committed state for the list read. Nothing here is driven
// by the Resume click, and no action is issued on the desktop's behalf.
pub(super) fn prepare_list(core: &QueueCore, workspace: &str) {
    use peer_store::matter::v11::{
        DeliveryEngineKind, DeliveryIntent, DeliverySenderKind, DeliveryTargetKind,
        EnqueueDeliveryCmd, EnqueueDeliveryOutcome, ExecutionSlotPhase, QueueDrainPolicy,
    };
    let actor = peer_store::matter::v10::actor_for(core.home.path()).unwrap();
    let kind = DeliveryTargetKind::MainChat;
    let at = 1_700_000_000_000;
    let phase = |policy, now| {
        actor
            .set_slot_phase(
                workspace.into(),
                kind,
                core.logical.clone(),
                ExecutionSlotPhase::Idle,
                None,
                Some(false),
                Some(policy),
                Some((policy == QueueDrainPolicy::PausedAfterStop).then(|| "user_stop".into())),
                None,
                DeliveryEngineKind::Acp,
                false,
                now,
            )
            .unwrap()
            .state_revision
    };
    // Reproduce the old version numbers with the normal slot writer.
    for revision in 1..=9 {
        assert_eq!(
            phase(QueueDrainPolicy::PausedAfterStop, at - 10 + revision),
            revision
        );
    }
    let outcome = actor
        .enqueue_main_chat_if_active(
            EnqueueDeliveryCmd {
                delivery_id: "q-paused-1".into(),
                scope: workspace.into(),
                target_kind: kind,
                target_id: core.logical.clone(),
                matter_id: None,
                run_id: None,
                session_id: Some(core.logical.clone()),
                sender_kind: DeliverySenderKind::User,
                sender_ref: "owner:desktop".into(),
                intent: DeliveryIntent::Followup,
                body_text: "等我确认后再发的追问".into(),
                attachments_json: "[]".into(),
                engine_kind: DeliveryEngineKind::Acp,
                supports_mid_turn_steer: false,
                ack_unknown_risk: false,
                interrupt_requested: false,
                write_mode: false,
                claim_owner: "main_chat:fixture".into(),
                claim_ttl_ms: 120_000,
                now_ms: at,
            },
            Some(core.logical.clone()),
            false,
        )
        .unwrap();
    assert!(matches!(
        outcome,
        Some(EnqueueDeliveryOutcome::QueuedForNextTurn { .. })
    ));
    let paused = actor
        .read_projected_slot_snapshot(workspace, kind, &core.logical)
        .unwrap();
    assert_eq!(paused.slot.state_revision, 10);
    assert_eq!(paused.slot.drain_policy, QueueDrainPolicy::PausedAfterStop);
    assert_eq!(phase(QueueDrainPolicy::Auto, at + 1), 11);
}

#[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
pub(crate) mod owner;
#[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
mod scoped;
