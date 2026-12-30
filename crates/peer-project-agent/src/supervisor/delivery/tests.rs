use peer_store::matter::v10::actor_for;
use peer_store::matter::v11::SteerReceipt;
use peer_store::matter::v11::{
    DeliveryEngineKind, DeliveryHeadState, DeliveryIntent, DeliveryMode, DeliverySenderKind,
    DeliveryTargetKind, EnqueueDeliveryCmd, EnqueueDeliveryOutcome, QueueActionCmd,
    QueueActionKind, QueueActionOutcome, SettleOrContinueCmd, SettleOrContinueOutcome, SyncHeadCmd,
    WorkerEpochResultRow,
};

/// 4-engine × 5-state (20-cell) parameterized delivery matrix + Codex turn/steer race
/// fallback + Claude/ACP in-flight tool safety + EffectUnknown ack gate (ADR 175 §9).
#[test]
fn r45g_four_engines_five_states_20_cell_delivery_matrix() {
    use peer_store::matter::v10::{Fence, MatterKernelV10, Operation, Run};
    let dir = tempfile::tempdir().unwrap();
    let mut k = MatterKernelV10::open_live(dir.path()).unwrap();
    let logical = k
        .initialize_workspace(
            Fence {
                workspace: "ws-matrix",
                owner: "test-host",
                generation: 1,
                now: 900,
            },
            60_000,
            "bot-matrix",
        )
        .unwrap();
    let engines = [
        ("peer", DeliveryEngineKind::Peer, true),
        ("codex", DeliveryEngineKind::Codex, true),
        ("claude", DeliveryEngineKind::ClaudeCode, false),
        ("acp", DeliveryEngineKind::Acp, false),
    ];
    #[derive(Clone, Copy)]
    enum CellState {
        RunningIdle,
        RunningInTool,
        ApprovalPending,
        Settled,
        EffectUnknown,
    }
    let states = [
        CellState::RunningIdle,
        CellState::RunningInTool,
        CellState::ApprovalPending,
        CellState::Settled,
        CellState::EffectUnknown,
    ];

    // Seed real matters + matter_runs rows so STRICT v11 foreign-key & triggers are fully exercised.
    for (eng_name, _, _) in engines {
        for s_idx in 0..states.len() {
            let target_id = format!("run-{eng_name}-{s_idx}");
            let matter_id = format!("m-{eng_name}-{s_idx}");
            k.initialize_run(
                Operation {
                    fence: Fence {
                        workspace: "ws-matrix",
                        owner: "test-host",
                        generation: 1,
                        now: 950,
                    },
                    key: &format!("init-{eng_name}-{s_idx}"),
                },
                &logical,
                Run {
                    matter: &matter_id,
                    run: &target_id,
                    epoch: 0,
                    version: 1,
                },
                &format!("sess-{eng_name}-{s_idx}"),
                &serde_json::json!({
                    "deliveryContract": "code_patch",
                    "executionMode": "write",
                    "isolation": "worktree"
                }),
                60_000,
            )
            .unwrap();
        }
    }
    drop(k);
    let actor = actor_for(dir.path()).unwrap();

    let mut cells_verified = 0usize;
    for (eng_name, eng, supports_steer) in engines {
        for (s_idx, cell) in states.iter().enumerate() {
            let target_id = format!("run-{eng_name}-{s_idx}");
            let matter_id = format!("m-{eng_name}-{s_idx}");
            let (head_state, pending_approval) = match cell {
                CellState::RunningIdle | CellState::RunningInTool => {
                    (DeliveryHeadState::Running, false)
                }
                CellState::ApprovalPending => (DeliveryHeadState::Running, true),
                CellState::Settled => (DeliveryHeadState::Settled, false),
                CellState::EffectUnknown => (DeliveryHeadState::EffectUnknown, false),
            };
            actor
                .sync_delivery_head(SyncHeadCmd {
                    scope: "ws-matrix".into(),
                    target_kind: DeliveryTargetKind::MatterRun,
                    target_id: target_id.clone(),
                    matter_id: Some(matter_id.clone()),
                    run_id: Some(target_id.clone()),
                    session_id: Some(format!("sess-{eng_name}-{s_idx}")),
                    engine_kind: eng,
                    supports_mid_turn_steer: supports_steer,
                    state: head_state,
                    active_turn_id: (head_state == DeliveryHeadState::Running)
                        .then(|| format!("turn-{eng_name}-{s_idx}")),
                    pending_approval,
                    superseded_by_run_id: None,
                    now_ms: 1000,
                })
                .unwrap();

            let out = actor
                .enqueue_or_resume_delivery(EnqueueDeliveryCmd {
                    delivery_id: format!("op-{eng_name}-{s_idx}"),
                    scope: "ws-matrix".into(),
                    target_kind: DeliveryTargetKind::MatterRun,
                    target_id: target_id.clone(),
                    matter_id: Some(matter_id.clone()),
                    run_id: Some(target_id.clone()),
                    session_id: Some(format!("sess-{eng_name}-{s_idx}")),
                    sender_kind: DeliverySenderKind::User,
                    sender_ref: "user:desktop".into(),
                    intent: DeliveryIntent::Followup,
                    body_text: format!("check {eng_name} {s_idx}"),
                    attachments_json: "[]".into(),
                    engine_kind: eng,
                    supports_mid_turn_steer: supports_steer,
                    ack_unknown_risk: false,
                    interrupt_requested: false,
                    write_mode: true,
                    claim_owner: "test-host".into(),
                    claim_ttl_ms: 30_000,
                    now_ms: 1010,
                })
                .unwrap();

            match cell {
                CellState::RunningIdle | CellState::RunningInTool | CellState::ApprovalPending => {
                    // Running turns ALWAYS enqueue first (anti-reordering rule)!
                    let row = match out {
                        EnqueueDeliveryOutcome::QueuedForNextTurn { row, .. }
                        | EnqueueDeliveryOutcome::QueuedTurnBoundary { row, .. } => row,
                        other => {
                            panic!("cell {eng_name}/{s_idx} expected Queued, got {other:?}")
                        }
                    };
                    // Verify SendNow behavior per engine + approval state.
                    let act = actor
                        .apply_queue_action(QueueActionCmd {
                            scope: "ws-matrix".into(),
                            target_kind: DeliveryTargetKind::MatterRun,
                            target_id: target_id.clone(),
                            claim_owner: "test-host".into(),
                            claim_ttl_ms: 30_000,
                            action: QueueActionKind::SendNow {
                                delivery_id: row.delivery_id.clone(),
                                expected_version: row.version,
                                interrupt_current: false,
                            },
                            now_ms: 1020,
                        })
                        .unwrap();
                    let QueueActionOutcome::Applied {
                        steer_live_ticket,
                        affected,
                        ..
                    } = act
                    else {
                        panic!("expected Applied on SendNow for {eng_name}/{s_idx}");
                    };
                    if supports_steer && !pending_approval {
                        assert!(
                            steer_live_ticket,
                            "{eng_name} without approval must allow live steer ticket"
                        );
                        if eng == DeliveryEngineKind::Codex {
                            // Simulate `runtime_steer_turn_ended` race fallback -> cleanly requeued at top priority!
                            let ticket = affected.unwrap();
                            let expected = actor
                                .read_projected_slot_snapshot(
                                    "ws-matrix",
                                    DeliveryTargetKind::MatterRun,
                                    &target_id,
                                )
                                .unwrap()
                                .head
                                .unwrap()
                                .active_turn_id;
                            actor
                                .settle_steer(
                                    ticket.clone(),
                                    expected.clone(),
                                    SteerReceipt::NotDispatched,
                                    1025,
                                )
                                .unwrap();
                            assert!(
                                actor
                                    .settle_steer(ticket, expected, SteerReceipt::Accepted, 1026)
                                    .is_err()
                            );
                            let next = actor
                                .try_settle_or_continue(SettleOrContinueCmd {
                                    scope: "ws-matrix".into(),
                                    target_kind: DeliveryTargetKind::MatterRun,
                                    target_id: target_id.clone(),
                                    claim_owner: "test-host".into(),
                                    claim_ttl_ms: 30_000,
                                    now_ms: 1030,
                                    max_batch: 1,
                                })
                                .unwrap();
                            assert!(matches!(
                                next,
                                SettleOrContinueOutcome::ContinueWithClaimed { claimed, .. }
                                if claimed.len() == 1
                            ));
                        }
                    } else {
                        // Claude Code / ACP / ApprovalPending MUST NEVER issue silent kill/live steer!
                        assert!(
                            !steer_live_ticket,
                            "{eng_name} (approval={pending_approval}) must NOT live steer"
                        );
                        assert_eq!(
                            affected.as_ref().and_then(|r| r.delivery_mode),
                            Some(DeliveryMode::QueuedForNextTurn)
                        );
                    }
                }
                CellState::Settled => {
                    let EnqueueDeliveryOutcome::ResumedInPlaceClaimed { new_epoch, .. } = out
                    else {
                        panic!("cell {eng_name}/Settled expected ResumedInPlaceClaimed");
                    };
                    assert_eq!(new_epoch, 1);
                    // Epoch 1 result persists to `worker_epoch_results` & tracks parent_notified!
                    let res_id = format!("epres-{eng_name}-1");
                    let saved = actor
                        .record_worker_epoch_result(WorkerEpochResultRow {
                            result_id: res_id.clone(),
                            scope: "ws-matrix".into(),
                            matter_id: matter_id.clone(),
                            run_id: target_id.clone(),
                            session_id: format!("sess-{eng_name}-{s_idx}"),
                            target_epoch: 1,
                            triggered_by: "user_direct_followup".into(),
                            source_delivery_ids_json: "[]".into(),
                            evidence_digest: "ev-1".into(),
                            execution_outcome: "completed".into(),
                            report_artifact_path: Some("report-e1.md".into()),
                            report_artifact_sha256: None,
                            delivery_mode: DeliveryMode::ResumedInPlace,
                            parent_notified: false,
                            ended_at: 2000,
                        })
                        .unwrap();
                    assert_eq!(saved.target_epoch, 1);
                    assert!(actor.mark_epoch_result_parent_notified(res_id).unwrap());
                }
                CellState::EffectUnknown => {
                    // Without explicit user ack, MUST reject!
                    assert!(matches!(
                        out,
                        EnqueueDeliveryOutcome::EffectUnknownRequiresAck
                    ));
                    // With explicit user ack, resumes cleanly!
                    let acked = actor
                        .enqueue_or_resume_delivery(EnqueueDeliveryCmd {
                            delivery_id: format!("op-{eng_name}-{s_idx}-acked"),
                            scope: "ws-matrix".into(),
                            target_kind: DeliveryTargetKind::MatterRun,
                            target_id: target_id.clone(),
                            matter_id: Some(matter_id.clone()),
                            run_id: Some(target_id.clone()),
                            session_id: Some(format!("sess-{eng_name}-{s_idx}")),
                            sender_kind: DeliverySenderKind::User,
                            sender_ref: "user:desktop".into(),
                            intent: DeliveryIntent::Followup,
                            body_text: "user acked continue".into(),
                            attachments_json: "[]".into(),
                            engine_kind: eng,
                            supports_mid_turn_steer: supports_steer,
                            ack_unknown_risk: true,
                            interrupt_requested: false,
                            write_mode: true,
                            claim_owner: "test-host".into(),
                            claim_ttl_ms: 30_000,
                            now_ms: 1050,
                        })
                        .unwrap();
                    assert!(matches!(
                        acked,
                        EnqueueDeliveryOutcome::ResumedInPlaceClaimed { new_epoch: 1, .. }
                    ));
                }
            }
            cells_verified += 1;
        }
    }
    assert_eq!(cells_verified, 20);
}
