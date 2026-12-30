use super::*;
use peer_store::matter::v11::{DeliveryStatus, ProjectedSlotSnapshot, get_delivery_by_id};
use rusqlite::{Connection, OpenFlags};

const KIND: DeliveryTargetKind = DeliveryTargetKind::StandaloneWorker;

fn current_writer(home: &Path) -> Arc<MatterActor> {
    use peer_store::matter::v10::{Fence, MatterKernelV10};
    let now = chrono::Utc::now().timestamp_millis();
    let mut kernel = MatterKernelV10::open_live(home).unwrap();
    kernel
        .initialize_workspace(
            Fence {
                workspace: "u13",
                owner: "owner",
                generation: 1,
                now,
            },
            now + 600_000,
            "bot-u13",
        )
        .unwrap();
    drop(kernel);
    actor_for(home).unwrap()
}

// A ticket already accepted by an earlier writer may still receive an ACK.
// Create that persisted fact at the actor, never via today's unbound send.
fn ticket_command(target: &str, key: &str) -> EnqueueDeliveryCmd {
    EnqueueDeliveryCmd {
        delivery_id: key.into(),
        scope: "u13".into(),
        target_kind: KIND,
        target_id: target.into(),
        matter_id: None,
        run_id: Some(target.into()),
        session_id: Some(target.into()),
        sender_kind: DeliverySenderKind::User,
        sender_ref: "owner:desktop".into(),
        intent: DeliveryIntent::Steer,
        body_text: format!("body-{key}"),
        attachments_json: "[]".into(),
        engine_kind: DeliveryEngineKind::Codex,
        supports_mid_turn_steer: true,
        ack_unknown_risk: false,
        interrupt_requested: false,
        write_mode: false,
        claim_owner: format!("supervisor:{}", std::process::id()),
        claim_ttl_ms: 120_000,
        now_ms: chrono::Utc::now().timestamp_millis(),
    }
}
fn legacy_ticket(actor: &Arc<MatterActor>, target: &str, key: &str) -> WorkerDeliveryRow {
    let EnqueueDeliveryOutcome::SteerLiveTicket {
        row,
        expected_turn_id,
        ..
    } = actor
        .enqueue_or_resume_delivery(ticket_command(target, key))
        .unwrap()
    else {
        panic!("expected a historical live ticket")
    };
    assert_eq!(cold(actor, key), row);
    assert!(!dispatch_steer_ticket(
        actor,
        &row,
        expected_turn_id.clone()
    ));
    let Some(ack) = try_dispatch_live_steer(
        "u13",
        target,
        row.delivery_id.clone(),
        row.body_text.clone(),
    ) else {
        actor
            .settle_steer(
                row,
                expected_turn_id,
                SteerReceipt::NotDispatched,
                chrono::Utc::now().timestamp_millis(),
            )
            .unwrap();
        return cold(actor, key);
    };
    let actor = actor.clone();
    let ticket = row.clone();
    tokio::spawn(async move {
        let receipt = match ack.await {
            Ok(Ok(())) => SteerReceipt::Accepted,
            _ => SteerReceipt::Unknown,
        };
        actor.settle_steer(
            ticket,
            expected_turn_id,
            receipt,
            chrono::Utc::now().timestamp_millis(),
        )
    });
    row
}

fn seed(actor: &MatterActor, target: &str, turn: &str) {
    let now = chrono::Utc::now().timestamp_millis();
    actor
        .sync_delivery_head(SyncHeadCmd {
            scope: "u13".into(),
            target_kind: KIND,
            target_id: target.into(),
            matter_id: None,
            run_id: Some(target.into()),
            session_id: Some(target.into()),
            state: DeliveryHeadState::Running,
            engine_kind: DeliveryEngineKind::Codex,
            supports_mid_turn_steer: true,
            active_turn_id: Some(turn.into()),
            pending_approval: false,
            superseded_by_run_id: None,
            now_ms: now,
        })
        .unwrap();
    actor
        .set_slot_phase(
            "u13".into(),
            KIND,
            target.into(),
            ExecutionSlotPhase::StreamingOrTools,
            Some(turn.into()),
            Some(true),
            Some(QueueDrainPolicy::Auto),
            None,
            Some("owner".into()),
            DeliveryEngineKind::Codex,
            true,
            now,
        )
        .unwrap();
}

fn send(home: &Path, target: &str, key: &str, intent: WorkerDeliveryIntent) -> WorkerSendResponse {
    SessionSupervisor::new(home, None)
        .deliver_worker_message(
            &WorkerSendRequest {
                workspace_id: "u13".into(),
                target_kind: WorkerDeliveryTargetKind::StandaloneWorker,
                target_id: target.into(),
                operation_id: key.into(),
                text: format!("body-{key}"),
                intent: Some(intent),
                ..Default::default()
            },
            DeliverySenderKind::User,
            "owner:desktop",
            false,
        )
        .unwrap()
}

fn cold(actor: &MatterActor, key: &str) -> WorkerDeliveryRow {
    let db =
        Connection::open_with_flags(actor.db_path(), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    get_delivery_by_id(&db, key).unwrap().unwrap()
}

fn view(actor: &MatterActor, target: &str) -> ProjectedSlotSnapshot {
    actor
        .read_projected_slot_snapshot("u13", KIND, target)
        .unwrap()
}

async fn wait_for_reply(actor: &MatterActor, before: &peer_store::matter::v10::ActorStats) {
    // All other commands have returned. Only the original ack waiter can finish a write.
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let after = actor.stats();
            if after.ops_committed != before.ops_committed || after.ops_failed != before.ops_failed
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("original steer settlement did not finish");
}

#[test]
fn rejected_unbound_live_command_preserves_the_independent_followup_and_attachment() {
    let home = tempfile::tempdir().unwrap();
    let actor = actor_for(home.path()).unwrap();
    let supervisor = SessionSupervisor::new(home.path(), None);
    seed(&actor, "ordinary", "turn");
    let (mut channel, _guard) = register_live_steer_channel("u13", "ordinary");
    let mut request = WorkerSendRequest {
        workspace_id: "u13".into(),
        target_kind: WorkerDeliveryTargetKind::StandaloneWorker,
        target_id: "ordinary".into(),
        operation_id: "bare".into(),
        text: " body ".into(),
        intent: Some(WorkerDeliveryIntent::Steer),
        ..Default::default()
    };
    let submit = |r: &WorkerSendRequest| {
        supervisor.deliver_worker_message(r, DeliverySenderKind::User, "owner:desktop", false)
    };
    let before = view(&actor, "ordinary");
    assert!(submit(&request).is_err());
    assert_eq!(view(&actor, "ordinary"), before);
    assert!(channel.try_recv().is_err());
    request.operation_id = "independent".into();
    request.attachments.push(QueuedAttachmentMeta {
        id: "doc".into(),
        name: "doc.txt".into(),
        kind: "file".into(),
        size_bytes: Some(4),
        ..Default::default()
    });
    let first = submit(&request).unwrap();
    assert_eq!(first.outcome, WorkerDeliveryOutcomeKind::QueuedForNextTurn);
    assert_eq!(first.queued_count, 1);
    let row = cold(&actor, "independent");
    assert_eq!(
        row.attachments_json,
        serde_json::to_string(&request.attachments).unwrap()
    );
    assert_eq!(row.body_text, request.text);
    let next = send(
        home.path(),
        "ordinary",
        "successor",
        WorkerDeliveryIntent::Followup,
    );
    assert_eq!(next.queued_count, 2);
    assert_eq!(cold(&actor, "independent"), row);
    assert!(channel.try_recv().is_err());
    peer_store::matter::v10::evict_actor(home.path());
}

#[tokio::test]
async fn item_counts_exclude_live_claim_and_preserve_attachment_and_successor() {
    let home = tempfile::tempdir().unwrap();
    let actor = actor_for(home.path()).unwrap();
    let target = "item-count";
    seed(&actor, target, "turn");
    let (mut rx, _guard) = register_live_steer_channel("u13", target);
    let pending = legacy_ticket(&actor, target, "held-item");
    let cmd = rx.try_recv().unwrap();
    assert_eq!(cmd.delivery_id, pending.delivery_id);
    let claim = cold(&actor, "held-item");
    assert_eq!(claim.delivery_status, DeliveryStatus::Claimed);

    let supervisor = SessionSupervisor::new(home.path(), None);
    let request = WorkerSendRequest {
        workspace_id: "u13".into(),
        target_kind: WorkerDeliveryTargetKind::StandaloneWorker,
        target_id: target.into(),
        operation_id: "with-file".into(),
        text: " keep spaces ".into(),
        intent: Some(WorkerDeliveryIntent::Steer),
        attachments: vec![QueuedAttachmentMeta {
            id: "note".into(),
            name: "note.txt".into(),
            kind: "file".into(),
            size_bytes: Some(4),
            ..Default::default()
        }],
        ..Default::default()
    };
    let submit = |req: &WorkerSendRequest| {
        supervisor
            .deliver_worker_message(req, DeliverySenderKind::User, "owner:desktop", false)
            .unwrap()
    };
    let first = submit(&request);
    assert_eq!(first.outcome, WorkerDeliveryOutcomeKind::QueuedForNextTurn);
    assert_eq!(first.queued_count, 1);
    let source = cold(&actor, "with-file");
    assert_eq!(source.body_text, request.text);
    assert_eq!(
        source.attachments_json,
        serde_json::to_string(&request.attachments).unwrap()
    );
    let baseline = view(&actor, target);
    for _ in 0..2 {
        let mut replay = ticket_command(target, "with-file");
        replay.attachments_json = source.attachments_json.clone();
        replay.body_text = request.text.clone();
        assert!(matches!(actor.enqueue_or_resume_delivery(replay).unwrap(),
                EnqueueDeliveryOutcome::Deduped{row,..} if row==source));
        assert_eq!(
            supervisor
                .deliver_worker_message(&request, DeliverySenderKind::User, "owner:desktop", false)
                .unwrap_err()
                .code,
            "DELIVERY_UNCONFIRMED"
        );
    }
    let mut mismatch = request.clone();
    mismatch.attachments[0].id = "other".into();
    assert_eq!(
        submit(&mismatch).outcome,
        WorkerDeliveryOutcomeKind::OperationConflict
    );
    assert_eq!(view(&actor, target), baseline);
    let cancel = |id: &str| {
        supervisor
            .execute_worker_queue_action(
                &QueueActionRequest {
                    workspace_id: "u13".into(),
                    target_kind: request.target_kind,
                    target_id: target.into(),
                    action: WorkerQueueActionKind::Cancel,
                    operation_id: Some(format!("cancel-{id}")),
                    expected_version: Some(source.version as u64),
                    queue_id: Some(id.into()),
                    ..Default::default()
                },
                "owner:desktop",
            )
            .unwrap()
    };
    let missing = cancel("absent");
    assert_eq!(missing.status, "not_found");
    assert_eq!(missing.items.len(), 2);
    assert_eq!(missing.remaining_count, 1);
    let successor = send(home.path(), target, "after", WorkerDeliveryIntent::Followup);
    assert_eq!(successor.queued_count, 2);
    let removed = cancel("after");
    assert!(removed.ok);
    assert_eq!(removed.remaining_count, 1);
    assert_eq!(
        removed.state_revision,
        Some(baseline.slot.state_revision as u64 + 2)
    );
    assert_eq!(removed.items.len(), 2);
    assert_eq!(removed.items[1].attachments, request.attachments);
    assert_eq!(cold(&actor, "held-item"), claim);
    assert_eq!(cold(&actor, "with-file"), source);
    assert_eq!(first.queued_count, 1);
    assert!(rx.try_recv().is_err());
    let stats = actor.stats();
    cmd.ack_tx.send(Ok(())).unwrap();
    wait_for_reply(&actor, &stats).await;
    assert_eq!(
        cold(&actor, "held-item").delivery_status,
        DeliveryStatus::SteeredLive
    );
    assert_eq!(view(&actor, target).items, [source]);
    assert!(rx.try_recv().is_err());
    peer_store::matter::v10::evict_actor(home.path());
}

#[test]
fn replay_and_payload_conflict_cannot_refresh_the_head_or_advance_the_slot() {
    let home = tempfile::tempdir().unwrap();
    let actor = actor_for(home.path()).unwrap();
    let target = "plan-replay";
    seed(&actor, target, "original-turn");
    let first = send(
        home.path(),
        target,
        "original",
        WorkerDeliveryIntent::Followup,
    );
    let before = view(&actor, target);
    let source = cold(&actor, "original");
    let now_ms = source.updated_at + 1;
    let plan = SyncHeadCmd {
        scope: source.scope.clone(),
        target_kind: KIND,
        target_id: target.into(),
        matter_id: None,
        run_id: Some(target.into()),
        session_id: Some(target.into()),
        state: DeliveryHeadState::Settled,
        engine_kind: DeliveryEngineKind::Codex,
        supports_mid_turn_steer: true,
        active_turn_id: None,
        pending_approval: false,
        superseded_by_run_id: None,
        now_ms,
    };
    let mut cmd = EnqueueDeliveryCmd {
        delivery_id: source.delivery_id.clone(),
        scope: source.scope.clone(),
        target_kind: KIND,
        target_id: target.into(),
        matter_id: None,
        run_id: source.run_id.clone(),
        session_id: Some(target.into()),
        sender_kind: source.sender_kind,
        sender_ref: source.sender_ref.clone(),
        intent: source.intent,
        body_text: source.body_text.clone(),
        attachments_json: source.attachments_json.clone(),
        engine_kind: plan.engine_kind,
        supports_mid_turn_steer: true,
        ack_unknown_risk: false,
        interrupt_requested: false,
        write_mode: false,
        claim_owner: "supervisor:1".into(),
        claim_ttl_ms: 120_000,
        now_ms,
    };
    let submit = |cmd: EnqueueDeliveryCmd| {
        let head = plan.clone();
        actor
            .write(Durability::Strong, move |db| {
                Ok((enqueue_with_count(db, &cmd, Some(&head))?, false))
            })
            .unwrap()
    };
    let (same, count) = submit(cmd.clone());
    assert!(matches!(same, EnqueueDeliveryOutcome::Deduped { .. }));
    assert_eq!(first.queued_count, count);
    cmd.body_text.push('!');
    assert_eq!(submit(cmd).0, EnqueueDeliveryOutcome::OperationConflict);
    assert_eq!(view(&actor, target), before);
    assert_eq!(cold(&actor, "original"), source);
    peer_store::matter::v10::evict_actor(home.path());
}

#[test]
fn item_count_overflow_is_not_zero_or_truncated() {
    assert_eq!(wire_count(u32::MAX as usize).unwrap(), u32::MAX);
    if let Some(overflow) = (u32::MAX as usize).checked_add(1) {
        assert!(wire_count(overflow).is_err());
    }
}

#[tokio::test]
async fn old_guard_and_late_ack_leave_replacement_and_its_ticket_intact() {
    let home = tempfile::tempdir().unwrap();
    let actor = actor_for(home.path()).unwrap();
    let target = "replace";
    seed(&actor, target, "old");
    let (mut old_rx, old_guard) = register_live_steer_channel("u13", target);
    legacy_ticket(&actor, target, "old-key");
    let old = old_rx.try_recv().unwrap();
    assert_eq!(old.delivery_id, "old-key");
    let old_ticket = cold(&actor, "old-key");
    assert_eq!(old_ticket.delivery_status, DeliveryStatus::Claimed);

    seed(&actor, target, "next");
    let (mut next_rx, _next_guard) = register_live_steer_channel("u13", target);
    drop(old_guard);
    legacy_ticket(&actor, target, "next-key");
    let current = next_rx
        .try_recv()
        .expect("old guard removed the replacement");
    assert_eq!(current.delivery_id, "next-key");
    assert!(old_rx.try_recv().is_err());
    let current_ticket = cold(&actor, "next-key");
    assert_eq!(current_ticket.delivery_status, DeliveryStatus::Claimed);
    let before = view(&actor, target);
    assert_eq!(before.slot.active_turn_id.as_deref(), Some("next"));
    let (can_steer, items) = projected_steer_items(&before);
    assert!(can_steer);
    assert_eq!(items.len(), 2);
    assert!(items.iter().all(|item| !item.can_steer_live));
    let stats = actor.stats();
    old.ack_tx.send(Ok(())).unwrap();
    wait_for_reply(&actor, &stats).await;
    assert_eq!(actor.stats().ops_failed, stats.ops_failed + 1);
    assert_eq!(view(&actor, target), before);
    assert_eq!(cold(&actor, "old-key"), old_ticket);
    assert_eq!(cold(&actor, "next-key"), current_ticket);

    let stats = actor.stats();
    current.ack_tx.send(Ok(())).unwrap();
    wait_for_reply(&actor, &stats).await;
    let done = cold(&actor, "next-key");
    assert_eq!(done.delivery_status, DeliveryStatus::SteeredLive);
    assert_eq!(done.acked_turn_id.as_deref(), Some("next"));
    assert_eq!(done.version, current_ticket.version + 1);
    assert_eq!(
        view(&actor, target).slot.state_revision,
        before.slot.state_revision + 1
    );
    assert_eq!(cold(&actor, "old-key"), old_ticket);
    assert!(next_rx.try_recv().is_err());
    peer_store::matter::v10::evict_actor(home.path());
}

#[tokio::test]
async fn earlier_acceptance_survives_later_closed_channel_and_replay() {
    let home = tempfile::tempdir().unwrap();
    let actor = actor_for(home.path()).unwrap();
    let target = "accepted";
    seed(&actor, target, "live");
    let (mut rx, _guard) = register_live_steer_channel("u13", target);
    legacy_ticket(&actor, target, "once");
    let cmd = rx.try_recv().unwrap();
    let ticket = cold(&actor, "once");
    assert_eq!(cmd.delivery_id, ticket.delivery_id);
    assert_eq!(ticket.delivery_status, DeliveryStatus::Claimed);
    let revision = view(&actor, target).slot.state_revision;
    rx.close();
    let stats = actor.stats();
    cmd.ack_tx.send(Ok(())).unwrap();
    // No yield on this current-thread runtime. Acceptance precedes the failed
    // send, but the earlier receipt has not yet reached the actor.
    assert!(
        try_dispatch_live_steer(
            "u13",
            target,
            ticket.delivery_id.clone(),
            ticket.body_text.clone()
        )
        .is_none()
    );
    assert_eq!(cold(&actor, "once"), ticket);
    wait_for_reply(&actor, &stats).await;
    let done = cold(&actor, "once");
    assert_eq!(done.delivery_status, DeliveryStatus::SteeredLive);
    assert_eq!(done.acked_turn_id.as_deref(), Some("live"));
    assert_eq!(done.version, ticket.version + 1);

    let replay = actor
        .enqueue_or_resume_delivery(ticket_command(target, "once"))
        .unwrap();
    assert!(matches!(replay,EnqueueDeliveryOutcome::Deduped{row,..} if row == done));
    assert_eq!(
        SessionSupervisor::new(home.path(), None)
            .deliver_worker_message(
                &WorkerSendRequest {
                    workspace_id: "u13".into(),
                    target_kind: WorkerDeliveryTargetKind::StandaloneWorker,
                    target_id: target.into(),
                    operation_id: "once".into(),
                    text: "body-once".into(),
                    intent: Some(WorkerDeliveryIntent::Steer),
                    ..Default::default()
                },
                DeliverySenderKind::User,
                "owner:desktop",
                false
            )
            .unwrap_err()
            .code,
        "DELIVERY_UNCONFIRMED"
    );
    assert_eq!(cold(&actor, "once"), done);
    assert_eq!(view(&actor, target).slot.state_revision, revision + 1);
    assert!(rx.try_recv().is_err());
    peer_store::matter::v10::evict_actor(home.path());
}

#[tokio::test]
async fn lost_ack_blocks_only_its_target_and_closed_peer_requeues_once() {
    let home = tempfile::tempdir().unwrap();
    let actor = current_writer(home.path());
    seed(&actor, "uncertain", "live-a");
    seed(&actor, "independent", "live-b");
    let (mut rx, _guard) = register_live_steer_channel("u13", "uncertain");
    let (other, _other_guard) = register_live_steer_channel("u13", "independent");
    drop(other);
    legacy_ticket(&actor, "uncertain", "a");
    let original = cold(&actor, "a");
    let cmd = rx.try_recv().unwrap();
    assert_eq!(cmd.delivery_id, original.delivery_id);
    let stats = actor.stats();
    drop(cmd.ack_tx);
    wait_for_reply(&actor, &stats).await;
    let blocked = view(&actor, "uncertain");
    assert_eq!(blocked.slot.slot_phase, ExecutionSlotPhase::RecoveryBlocked);
    assert_eq!(
        blocked.slot.pause_reason.as_deref(),
        Some("delivery_unconfirmed")
    );
    assert_eq!(blocked.items.as_slice(), std::slice::from_ref(&original));
    assert_eq!(original.delivery_status, DeliveryStatus::Claimed);

    let first = send(
        home.path(),
        "independent",
        "b0",
        WorkerDeliveryIntent::Followup,
    );
    assert_eq!(first.queued_count, 1);
    let q0 = cold(&actor, "b0");
    let projection = view(&actor, "independent");
    let revision = projection.slot.state_revision;
    let mut malformed = projection.clone();
    malformed.items[0].attachments_json = "[{}]".into();
    assert!(!projected_steer_items(&malformed).1[0].can_steer_live);
    let mut stale = projection;
    stale.slot.active_turn_id = Some("stale".into());
    let (eligible, items) = projected_steer_items(&stale);
    assert!(!eligible && !items[0].can_steer_live);
    let row = legacy_ticket(&actor, "independent", "b1");
    let after = view(&actor, "independent");
    assert_eq!(row.delivery_status, DeliveryStatus::Queued);
    assert_eq!(row.delivery_mode, Some(DeliveryMode::ResumedInPlace));
    assert_eq!(row.version, 2);
    assert!(row.claim_owner.is_none() && row.claim_lease_until.is_none());
    assert_eq!(after.slot.state_revision, revision + 2);
    assert_eq!(after.items, [row, q0]);
    let reply = SessionSupervisor::new(home.path(), None)
        .list_worker_queue(
            &QueueListRequest {
                workspace_id: "u13".into(),
                target_kind: WorkerDeliveryTargetKind::StandaloneWorker,
                target_id: "independent".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    assert_eq!(reply.items.len(), 2);
    assert!(reply.items.iter().all(|item| item.status == "queued"));
    assert_eq!(cold(&actor, "a"), original);
    assert_eq!(view(&actor, "uncertain"), blocked);
    assert!(rx.try_recv().is_err());
    peer_store::matter::v10::evict_actor(home.path());
}

#[test]
fn isolated_catalog_rejects_both_worker_routes_before_plan_or_queue_creation() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("new");
    let store =
        peer_runtime::manifest::RuntimeInstanceStore::create_isolated_worker_root(&root).unwrap();
    let supervisor = SessionSupervisor::new(&root, None);
    let before = store.list().unwrap().revision;
    let database = root.join(peer_store::matter::MATTER_DATABASE);
    assert!(!database.exists());
    for target_kind in [
        WorkerDeliveryTargetKind::StandaloneWorker,
        WorkerDeliveryTargetKind::MatterRun,
    ] {
        for intent in [WorkerDeliveryIntent::Followup, WorkerDeliveryIntent::Steer] {
            let request = WorkerSendRequest {
                workspace_id: "ws".into(),
                target_id: "missing".into(),
                target_kind,
                operation_id: "same".into(),
                text: "  original  ".into(),
                intent: Some(intent),
                attachments: ["first", "next"]
                    .map(|id| QueuedAttachmentMeta {
                        id: id.into(),
                        name: "same.png".into(),
                        kind: "image".into(),
                        ..Default::default()
                    })
                    .to_vec(),
                ..Default::default()
            };
            for _ in 0..2 {
                let error = supervisor
                    .deliver_worker_message(
                        &request,
                        DeliverySenderKind::User,
                        "owner:desktop",
                        false,
                    )
                    .unwrap_err();
                assert_eq!(error.code, "worker_delivery_unconfirmed");
            }
        }
        use WorkerQueueActionKind::*;
        for action in [SendNow, SendAll, Cancel, Edit, WithdrawToEdit, ResumeQueue] {
            let request = QueueActionRequest {
                workspace_id: "ws".into(),
                target_id: "missing".into(),
                target_kind,
                action,
                queue_id: Some("same".into()),
                operation_id: Some("control".into()),
                expected_version: Some(1),
                ..Default::default()
            };
            assert_eq!(
                supervisor
                    .execute_worker_queue_action(&request, "owner:desktop")
                    .unwrap_err()
                    .code,
                "worker_delivery_unconfirmed"
            );
        }
        assert!(!database.exists());
        assert_eq!(store.list().unwrap().revision, before);
    }
}

#[test]
fn n5_current_writer_claim_requeues_once_and_rejects_late_acceptance() {
    use peer_store::matter::v10::{Fence, MatterKernelV10};
    let home = tempfile::tempdir().unwrap();
    let now = chrono::Utc::now().timestamp_millis();
    {
        let mut kernel = MatterKernelV10::open_live(home.path()).unwrap();
        kernel
            .initialize_workspace(
                Fence {
                    workspace: "u13",
                    owner: "owner",
                    generation: 1,
                    now,
                },
                now + 600_000,
                "bot-u13",
            )
            .unwrap();
    }
    let actor = actor_for(home.path()).unwrap();
    seed(&actor, "active", "original");
    let first = send(
        home.path(),
        "active",
        "first",
        WorkerDeliveryIntent::Followup,
    );
    assert_eq!(first.queued_count, 1);
    let before = cold(&actor, "first");
    let claim = actor
        .apply_queue_action(QueueActionCmd {
            scope: "u13".into(),
            target_kind: KIND,
            target_id: "active".into(),
            claim_owner: format!("supervisor:{}", std::process::id()),
            claim_ttl_ms: 120_000,
            now_ms: chrono::Utc::now().timestamp_millis(),
            action: QueueActionKind::SendNow {
                delivery_id: before.delivery_id.clone(),
                expected_version: before.version,
                interrupt_current: false,
            },
        })
        .unwrap();
    let QueueActionOutcome::Applied {
        affected: Some(ticket),
        steer_live_ticket: true,
        expected_turn_id,
        ..
    } = claim
    else {
        panic!("did not reach original claim")
    };
    assert_eq!(expected_turn_id.as_deref(), Some("original"));
    assert_eq!(ticket.delivery_status, DeliveryStatus::Claimed);
    assert_eq!(ticket.version, before.version + 1);
    assert_eq!(cold(&actor, "first"), ticket);
    let claimed = view(&actor, "active");
    actor
        .settle_steer(
            ticket.clone(),
            expected_turn_id.clone(),
            SteerReceipt::NotDispatched,
            ticket.updated_at,
        )
        .unwrap();
    let queued = cold(&actor, "first");
    assert_eq!(queued.delivery_status, DeliveryStatus::Queued);
    assert_eq!(queued.version, ticket.version + 1);
    assert!(queued.claim_owner.is_none());
    let settled = view(&actor, "active");
    assert_eq!(settled.slot.state_revision, claimed.slot.state_revision + 1);
    for answer in [SteerReceipt::NotDispatched, SteerReceipt::Accepted] {
        assert!(
            actor
                .settle_steer(
                    ticket.clone(),
                    expected_turn_id.clone(),
                    answer,
                    ticket.updated_at + 1
                )
                .is_err()
        );
        assert_eq!(cold(&actor, "first"), queued);
        assert_eq!(view(&actor, "active"), settled);
    }
}

// N5 with the original writer precondition. Keep the original case below
// intact, including the assertion reached when the precondition is absent.
#[test]
fn active_writer_reclaim_rejects_old_receipt_and_expired_claim() {
    let home = tempfile::tempdir().unwrap();
    let actor = current_writer(home.path());
    let target = "reclaim";
    seed(&actor, target, "same");
    let first = send(home.path(), target, "row", WorkerDeliveryIntent::Followup);
    assert_eq!(first.queued_count, 1);
    let claim = |version| {
        let action = QueueActionKind::SendNow {
            delivery_id: "row".into(),
            expected_version: version,
            interrupt_current: false,
        };
        let outcome = actor
            .apply_queue_action(QueueActionCmd {
                scope: "u13".into(),
                target_kind: KIND,
                target_id: target.into(),
                claim_owner: format!("supervisor:{}", std::process::id()),
                claim_ttl_ms: 120_000,
                now_ms: chrono::Utc::now().timestamp_millis(),
                action,
            })
            .unwrap();
        let QueueActionOutcome::Applied {
            affected: Some(row),
            steer_live_ticket: true,
            expected_turn_id,
            ..
        } = outcome
        else {
            panic!("expected fresh claim")
        };
        assert_eq!(expected_turn_id.as_deref(), Some("same"));
        assert_eq!(cold(&actor, "row"), row);
        row
    };
    let old = claim(cold(&actor, "row").version);
    // The fixture owns both calls. There is no dispatch before this settlement.
    actor
        .settle_steer(
            old.clone(),
            Some("same".into()),
            SteerReceipt::NotDispatched,
            old.updated_at,
        )
        .unwrap();
    let queued = cold(&actor, "row");
    assert_eq!(queued.delivery_status, DeliveryStatus::Queued);
    let new = claim(queued.version);
    assert_eq!(new.target_epoch, old.target_epoch);
    assert_eq!(new.claim_owner, old.claim_owner);
    assert_eq!(new.version, old.version + 2);
    let before = view(&actor, target);
    let stats = actor.stats();
    assert!(
        actor
            .settle_steer(
                old,
                Some("same".into()),
                SteerReceipt::Accepted,
                new.updated_at
            )
            .is_err()
    );
    assert_eq!(cold(&actor, "row"), new);
    let expired = actor
        .settle_steer(
            new.clone(),
            Some("same".into()),
            SteerReceipt::NotDispatched,
            new.claim_lease_until.unwrap(),
        )
        .unwrap_err();
    assert_eq!(
        expired.kind,
        peer_store::matter::v10::ActorErrorKind::Fenced
    );
    assert_eq!(actor.stats().ops_failed, stats.ops_failed + 2);
    assert_eq!(cold(&actor, "row"), new);
    assert_eq!(view(&actor, target), before);
    peer_store::matter::v10::evict_actor(home.path());
}

#[test]
fn same_epoch_reclaim_without_current_writer_cannot_requeue() {
    let home = tempfile::tempdir().unwrap();
    let actor = actor_for(home.path()).unwrap();
    let target = "reclaim";
    seed(&actor, target, "same");
    let first = send(home.path(), target, "row", WorkerDeliveryIntent::Followup);
    assert_eq!(first.queued_count, 1);
    let claim = |version| {
        let action = QueueActionKind::SendNow {
            delivery_id: "row".into(),
            expected_version: version,
            interrupt_current: false,
        };
        let outcome = actor
            .apply_queue_action(QueueActionCmd {
                scope: "u13".into(),
                target_kind: KIND,
                target_id: target.into(),
                claim_owner: format!("supervisor:{}", std::process::id()),
                claim_ttl_ms: 120_000,
                now_ms: chrono::Utc::now().timestamp_millis(),
                action,
            })
            .unwrap();
        let QueueActionOutcome::Applied {
            affected: Some(row),
            steer_live_ticket: true,
            expected_turn_id,
            ..
        } = outcome
        else {
            panic!("expected fresh claim")
        };
        assert_eq!(expected_turn_id.as_deref(), Some("same"));
        assert_eq!(cold(&actor, "row"), row);
        row
    };
    let old = claim(cold(&actor, "row").version);
    // The fixture owns both calls. There is no dispatch before this settlement.

    let before = view(&actor, target);
    let denied = actor
        .settle_steer(
            old.clone(),
            Some("same".into()),
            SteerReceipt::NotDispatched,
            old.updated_at,
        )
        .unwrap_err();
    assert_eq!(denied.kind, ActorErrorKind::Fenced);
    assert_eq!(cold(&actor, "row"), old);
    assert_eq!(view(&actor, target), before);
    peer_store::matter::v10::evict_actor(home.path());
}
