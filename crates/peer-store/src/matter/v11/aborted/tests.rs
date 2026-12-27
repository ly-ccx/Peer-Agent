use crate::matter::{
    v10::{Fence, MatterActor, MatterKernelV10, actor_for},
    v11::*,
};
use std::sync::Arc;
const MAIN: DeliveryTargetKind = DeliveryTargetKind::MainChat;
const PEER: DeliveryEngineKind = DeliveryEngineKind::Peer;
const PREPARING: ExecutionSlotPhase = ExecutionSlotPhase::Preparing;

struct Fixture {
    dir: tempfile::TempDir,
    actor: Arc<MatterActor>,
    id: String,
}
fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}
impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut k = MatterKernelV10::open_live(dir.path()).unwrap();
        let id = k
            .initialize_workspace(
                Fence {
                    workspace: "ws",
                    owner: "writer",
                    generation: 1,
                    now: now(),
                },
                now() + 600_000,
                "bot",
            )
            .unwrap();
        drop(k);
        let actor = actor_for(dir.path()).unwrap();
        let f = Self { actor, id, dir };
        f.prepare("turn-a");
        f
    }
    fn prepare(&self, turn: &str) {
        self.actor
            .set_slot_phase(
                "ws".into(),
                MAIN,
                self.id.clone(),
                PREPARING,
                Some(turn.into()),
                Some(false),
                None,
                None,
                Some("epoch".into()),
                PEER,
                false,
                now(),
            )
            .unwrap();
    }
    fn queue(&self) {
        let cmd = EnqueueDeliveryCmd {
            delivery_id: "user-q".into(),
            scope: "ws".into(),
            target_kind: MAIN,
            target_id: self.id.clone(),
            session_id: Some(self.id.clone()),
            sender_kind: DeliverySenderKind::User,
            sender_ref: "desktop".into(),
            intent: DeliveryIntent::Followup,
            matter_id: None,
            run_id: None,
            body_text: "second".into(),
            attachments_json: "[]".into(),
            engine_kind: PEER,
            supports_mid_turn_steer: false,
            ack_unknown_risk: false,
            interrupt_requested: false,
            write_mode: false,
            claim_owner: "main_chat:epoch".into(),
            claim_ttl_ms: 60_000,
            now_ms: now(),
        };
        assert!(
            self.actor
                .enqueue_main_chat_if_active(cmd, Some(self.id.clone()), false)
                .unwrap()
                .is_some()
        );
    }
    fn finish(&self, disposition: FinalizeTurnDisposition) -> FinalizeAndAdvanceOutcome {
        self.actor
            .finalize_and_advance(FinalizeAndAdvanceCmd {
                scope: "ws".into(),
                target_kind: MAIN,
                target_id: self.id.clone(),
                engine_kind: PEER,
                supports_mid_turn_steer: false,
                owner_epoch: "epoch".into(),
                claim_owner: "main_chat:epoch".into(),
                claim_ttl_ms: 60_000,
                now_ms: now(),
                max_batch: 1,
                disposition,
            })
            .unwrap()
    }
    fn claim(&self) {
        let FinalizeAndAdvanceOutcome::ClaimedNextUser { claimed, .. } =
            self.finish(FinalizeTurnDisposition::Completed)
        else {
            panic!("expected user claim")
        };
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].delivery_id, "user-q");
        assert_eq!(self.snapshot().slot.slot_phase, PREPARING);
    }
    fn snapshot(&self) -> ProjectedSlotSnapshot {
        self.actor
            .read_projected_slot_snapshot("ws", MAIN, &self.id)
            .unwrap()
    }
    fn observe(&self) -> AbortedPreparation {
        self.actor
            .observe_aborted_preparation("ws", &self.id, "writer", "epoch")
            .unwrap()
            .unwrap()
    }
    fn clear(&self, seen: AbortedPreparation) -> bool {
        self.actor.clear_aborted_preparation(seen).unwrap()
    }
}

#[test]
fn claim_then_stale_cleanup_keeps_claim_head_revision_and_writer_sequence() {
    let f = Fixture::new();
    f.queue();
    let seen = f.observe();
    f.claim();
    let before = f.snapshot();
    assert_eq!(before.items[0].delivery_status.as_str(), "claimed");
    let seq = f.actor.current_seq();
    let changed = f.clear(seen);
    assert_eq!(f.snapshot(), before);
    assert_eq!(f.actor.current_seq(), seq);
    assert!(!changed);
}

#[test]
fn cleanup_before_new_turn_then_claim_advances_once() {
    let f = Fixture::new();
    assert!(f.clear(f.observe()));
    assert_eq!(f.snapshot().slot.slot_phase, ExecutionSlotPhase::Idle);
    f.prepare("turn-b");
    f.queue();
    f.claim();
    assert_eq!(f.snapshot().items.len(), 1);
}

#[test]
fn queued_work_belongs_to_normal_completion_not_speculative_cleanup() {
    let f = Fixture::new();
    f.queue();
    let before = f.snapshot();
    assert!(!f.clear(f.observe()));
    assert_eq!(f.snapshot(), before);
    f.claim();
}

#[test]
fn stop_failure_and_unknown_are_not_cleanup() {
    for disposition in [
        FinalizeTurnDisposition::StoppedByUser,
        FinalizeTurnDisposition::Failed {
            code: "fixture-failure".into(),
        },
        FinalizeTurnDisposition::EffectUnknown {
            code: "fixture-unknown".into(),
        },
    ] {
        let f = Fixture::new();
        f.queue();
        let seen = f.observe();
        f.finish(disposition);
        let before = f.snapshot();
        assert_ne!(before.slot.drain_policy, QueueDrainPolicy::Auto);
        assert!(!f.clear(seen));
        assert_eq!(f.snapshot(), before);
    }
}

#[test]
fn stale_writer_or_replaced_turn_cannot_clear_a_preparation() {
    for statement in [
        "UPDATE workspace_writer SET generation=generation+1",
        "UPDATE workspace_writer SET owner='other'",
        "UPDATE workspace_writer SET lease_until=0",
        "UPDATE workspace_writer SET mode='paused'",
        "UPDATE worker_scheduler_slots SET owner_epoch='other'",
        "UPDATE worker_scheduler_slots SET active_turn_id='new-turn'",
        "UPDATE worker_scheduler_slots SET slot_phase='stopping'",
        "UPDATE worker_scheduler_slots SET state_revision=state_revision+1",
        "UPDATE logical_conversations SET bot_id='other'",
    ] {
        let f = Fixture::new();
        let seen = f.observe();
        f.actor
            .with_kernel(false, |k| {
                assert_eq!(k.db_ref().execute(statement, [])?, 1);
                Ok(())
            })
            .unwrap();
        let before = f.snapshot();
        let seq = f.actor.current_seq();
        assert!(!f.clear(seen), "{statement}");
        assert_eq!(f.actor.current_seq(), seq);
        assert_eq!(f.snapshot(), before);
    }
}

#[test]
fn active_or_unknown_attempt_added_after_observation_blocks_cleanup() {
    use crate::matter::v10::Operation;
    for state in ["queued", "preparing", "running", "effect_unknown"] {
        let f = Fixture::new();
        let seen = f.observe();
        f.actor
            .with_kernel(false, |k| {
                k.enqueue_input(
                    Operation {
                        key: "fresh",
                        fence: Fence {
                            workspace: "ws",
                            owner: "writer",
                            generation: 1,
                            now: now(),
                        },
                    },
                    &f.id,
                    "new-input",
                    "hello",
                )?;
                assert_eq!(
                    k.db_ref().execute(
                        "UPDATE turn_attempts SET state=?1 WHERE input_id='new-input'",
                        [state]
                    )?,
                    1
                );
                Ok(())
            })
            .unwrap();
        let before = f.snapshot();
        assert!(!f.clear(seen), "{state}");
        assert_eq!(f.snapshot(), before);
    }
}

#[test]
fn cleanup_cannot_cross_actor_restart_or_another_logical_target() {
    let mut f = Fixture::new();
    let seen = f.observe();
    assert!(
        f.actor
            .observe_aborted_preparation("ws", "another", "writer", "epoch")
            .unwrap()
            .is_none()
    );
    let before = f.snapshot();
    crate::matter::v10::evict_actor(f.dir.path());
    f.actor = actor_for(f.dir.path()).unwrap();
    assert!(!f.clear(seen));
    assert_eq!(f.snapshot(), before);
}

#[test]
fn malformed_slot_is_a_classified_read_error() {
    let f = Fixture::new();
    // SQL TEXT with invalid UTF-8 simulates damage without disabling constraints.
    f.actor
        .with_kernel(false, |k| {
            k.db_ref().execute(
                "UPDATE worker_scheduler_slots SET active_turn_id=CAST(x'80' AS TEXT)",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let Err(err) = f
        .actor
        .observe_aborted_preparation("ws", &f.id, "writer", "epoch")
    else {
        panic!("expected a classified read failure");
    };
    assert_eq!(err.kind, crate::matter::v10::ActorErrorKind::Store);
}

#[test]
fn even_expired_claim_is_not_evidence_of_no_effect() {
    let f = Fixture::new();
    f.queue();
    f.claim();
    let original = f.snapshot().items.remove(0);
    f.actor.with_kernel(false, |k| {
        let expired = k.db_ref().execute(
            "UPDATE worker_deliveries SET claim_lease_until=1,version=version+1 WHERE delivery_id='user-q'", [],
        )?;
        assert_eq!(expired,1);
        Ok(())
    }).unwrap();
    let before = f.snapshot();
    assert!(!f.clear(f.observe()));
    assert!(
        f.actor
            .with_kernel(true, |k| k.reject_delivery_claim(
                &original,
                "failed_probe",
                now()
            ))
            .is_err()
    );
    assert_eq!(before, f.snapshot());
}

impl Fixture {
    fn prepare_empty(&self) {
        self.actor
            .set_slot_phase(
                "ws".into(),
                MAIN,
                self.id.clone(),
                PREPARING,
                None,
                Some(false),
                None,
                None,
                Some("epoch".into()),
                PEER,
                false,
                now(),
            )
            .unwrap();
        let snap = self.snapshot();
        assert_eq!(snap.slot.slot_phase, PREPARING);
        assert_eq!(snap.slot.active_turn_id, None);
        assert_eq!(snap.head.unwrap().active_turn_id, None);
    }

    fn assert_cold(&self, expected: &ProjectedSlotSnapshot) {
        let db = rusqlite::Connection::open_with_flags(
            self.dir.path().join(crate::matter::MATTER_DATABASE),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        assert_eq!(
            &read_projected_slot_snapshot(&db, "ws", MAIN, &self.id).unwrap(),
            expected
        );
        assert_eq!(&self.snapshot(), expected);
    }
}

#[test]
fn skipped_empty_preparation_retires_once_at_observed_revision() {
    let f = Fixture::new();
    f.prepare_empty();
    let before = f.snapshot();
    let seq = f.actor.current_seq();
    let failed = f.actor.stats().ops_failed;
    let (first, stale) = (f.observe(), f.observe());
    assert_eq!(f.actor.current_seq(), seq);
    assert!(f.clear(first));
    let after = f.snapshot();
    assert_eq!(after.slot.slot_phase, ExecutionSlotPhase::Idle);
    assert_eq!(after.slot.state_revision, before.slot.state_revision + 1);
    assert_eq!(after.head.as_ref().unwrap().active_turn_id, None);
    assert_eq!(f.actor.current_seq(), seq + 1);
    assert_eq!(f.actor.stats().ops_failed, failed);
    assert!(!f.clear(stale));
    assert_eq!(f.actor.current_seq(), seq + 1);
    assert_eq!(f.actor.stats().ops_failed, failed + 1);
    f.assert_cold(&after);
}

#[test]
fn empty_observation_never_cancels_replacement_or_later_claim() {
    for replacement in ["same-phase", "new-turn", "claim"] {
        let f = Fixture::new();
        f.prepare_empty();
        let seen = f.observe();
        match replacement {
            "same-phase" => f.prepare_empty(),
            "new-turn" => f.prepare("turn-b"),
            _ => {
                f.queue();
                f.claim();
            }
        }
        let before = f.snapshot();
        let failed = f.actor.stats().ops_failed;
        let seq = f.actor.current_seq();
        assert!(!f.clear(seen));
        assert_eq!(f.actor.current_seq(), seq);
        assert_eq!(f.actor.stats().ops_failed, failed + 1);
        f.assert_cold(&before);
    }
}

#[test]
fn successor_claim_drops_predecessor_turn_and_vetoes_cleanup_without_write() {
    let f = Fixture::new();
    let seen = f.observe();
    f.queue();
    f.claim();
    let claimed = f.snapshot();
    assert_eq!(claimed.slot.active_turn_id, None);
    assert_eq!(claimed.head.as_ref().unwrap().active_turn_id, None);
    assert_eq!(claimed.items[0].delivery_status, DeliveryStatus::Claimed);
    let seq = f.actor.current_seq();
    let failed = f.actor.stats().ops_failed;
    assert!(!f.clear(f.observe()));
    assert_eq!(f.actor.stats().ops_failed, failed);
    assert!(!f.clear(seen));
    assert_eq!(f.actor.stats().ops_failed, failed + 1);
    assert!(
        f.actor
            .set_slot_phase(
                "ws".into(),
                MAIN,
                f.id.clone(),
                ExecutionSlotPhase::Stopping,
                Some("turn-a".into()),
                None,
                None,
                None,
                Some("epoch".into()),
                PEER,
                false,
                now()
            )
            .is_err()
    );
    assert_eq!(f.actor.stats().ops_failed, failed + 2);
    assert_eq!(f.actor.current_seq(), seq);
    f.assert_cold(&claimed);
}

#[test]
fn live_input_lease_vetoes_empty_slot_cleanup_before_and_after_observation() {
    use crate::matter::v10::Operation;
    let f = Fixture::new();
    f.prepare_empty();
    let seen = f.observe();
    let fence = Fence {
        workspace: "ws",
        owner: "writer",
        generation: 1,
        now: now(),
    };
    let claim = f
        .actor
        .with_kernel(true, |k| {
            k.enqueue_input(
                Operation {
                    key: "fresh",
                    fence,
                },
                &f.id,
                "new-input",
                "hello",
            )?;
            k.claim_next_due_input(
                Operation {
                    key: "claim",
                    fence,
                },
                &f.id,
                fence.now + 60_000,
            )
        })
        .unwrap()
        .unwrap();
    let snap = f.snapshot();
    let failed = f.actor.stats().ops_failed;
    let seq = f.actor.current_seq();
    assert!(!f.clear(seen));
    assert_eq!(f.actor.stats().ops_failed, failed + 1);
    assert!(!f.clear(f.observe()));
    assert_eq!(f.actor.stats().ops_failed, failed + 1);
    assert_eq!(f.actor.current_seq(), seq);
    f.assert_cold(&snap);
    f.actor
        .with_kernel(false, |k| {
            assert!(
                k.db_ref()
                    .prepare(
                        "SELECT 1 FROM turn_attempts WHERE attempt_id=?1 AND state='preparing'
              AND lease_owner='writer' AND lease_generation=?2 AND version=?3"
                    )?
                    .exists(rusqlite::params![
                        claim.attempt_id,
                        claim.lease_generation,
                        claim.version
                    ])?
            );
            Ok(())
        })
        .unwrap();
}
