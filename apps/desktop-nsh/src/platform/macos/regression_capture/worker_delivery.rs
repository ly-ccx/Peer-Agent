//! Captured backlog and unconfirmed claim are observations, never optimistic sends.
use super::*;
use crate::state::{RuntimeBridge, RuntimeSnapshot, worker_queue::QueueTargetKey};
use peer_contract::worker_delivery::{
    ExecutionSlotPhaseWire as Phase, QueueDrainPolicyWire as Drain, QueueListResponse,
    QueuedMessageItem, WorkerDeliveryEngineKind as Engine,
};

pub(super) fn settled(scene: &mut RuntimeSnapshot, dir: &Path) {
    prepare_r28(scene, dir, "r34-task-workspace-completed-delivery");
    scene.locale = "zh".into();
    let detail = scene.matter_details.get_mut("r28").unwrap();
    detail.number = 92;
    detail.title = "核对附件布局和报告".into();
    detail.goal = "复核附件布局，提交检查记录。".into();
    detail.spec_markdown = "核对附件是否溢出，记录编译和布局检查结果。".into();
    detail.status = "in_progress".into();
    let run = &mut detail.runs[0];
    run.run_id = run.session_id.clone();
    run.role_label = "检查附件布局".into();
    run.state = "settled".into();
    run.host_status = Some("completed".into());
    run.follow_up_epoch = 0;
    run.executor_kind = "antigravity_acp".into();
    run.model = Some("gemini-4-neon".into());
    run.effort = Some("high".into());
    run.is_read_only = false;
}

pub(super) fn queue(bridge: &RuntimeBridge, scene: &RuntimeSnapshot, unconfirmed: bool) {
    let detail = &scene.matter_details["r28"];
    let run = &detail.runs[0];
    let key = QueueTargetKey::for_matter_worker(&detail.workspace_id, run);
    let engine = if unconfirmed {
        Engine::Acp
    } else {
        Engine::Codex
    };
    let texts: &[&str] = if unconfirmed {
        &[
            "请先核对上轮尚未完成的编译检查和未提交改动。确认已有结果后，只补齐剩下的验证，再把检查记录和结论交回原任务。",
        ]
    } else {
        &[
            "顺手复核只读隔离下的写需求提示，确认不会越权改文件。",
            "第 2 轮完成后把结构化结论同步回传给主持 Bot。",
        ]
    };
    let items = texts
        .iter()
        .enumerate()
        .map(|(index, text)| QueuedMessageItem {
            queue_id: format!("cap-wk-{}", index + 1),
            target_kind: key.target_kind,
            target_id: key.target_id.clone(),
            engine_kind: engine,
            status: if unconfirmed { "claimed" } else { "queued" }.into(),
            version: 1,
            seq: (index + 1) as u64,
            preview_text: text.to_string(),
            full_text: text.to_string(),
            ..Default::default()
        })
        .collect();
    bridge.worker_queues.apply_list_response(QueueListResponse {
        ok: true,
        workspace_id: key.workspace_id,
        target_id: key.target_id,
        target_kind: key.target_kind,
        current_epoch: run.follow_up_epoch,
        engine_kind: engine,
        head_state: if unconfirmed { "settled" } else { "running" }.into(),
        state_revision: Some(3),
        slot_phase: Some(if unconfirmed {
            Phase::RecoveryBlocked
        } else {
            Phase::StreamingOrTools
        }),
        drain_policy: Some(if unconfirmed {
            Drain::PausedAfterFailure
        } else {
            Drain::Auto
        }),
        drain_pause_reason: unconfirmed.then(|| "worker_delivery_unconfirmed".into()),
        active_turn_id: (!unconfirmed).then(|| "cap-wk-turn".into()),
        background: Some(Default::default()),
        has_visible_text: Some(!unconfirmed),
        items,
        ..Default::default()
    });
}

#[test]
fn captured_queue_belongs_to_the_visible_worker() {
    let dir = tempfile::tempdir().unwrap();
    for (suite, count) in [
        ("r45g-subworker-followup-and-queue", 2),
        ("r46-worker-claim-unconfirmed", 1),
    ] {
        let mut scene = RuntimeSnapshot::default();
        prepare(&mut scene, dir.path(), suite);
        let bridge = RuntimeBridge::new_isolated();
        prepare_queues(&bridge, &scene, suite);
        let detail = &scene.matter_details["r28"];
        let run = &detail.runs[0];
        let key = QueueTargetKey::for_matter_worker(&detail.workspace_id, run);
        let tray = bridge.worker_queues.get(&key);
        assert_eq!(tray.items.len(), count);
        if count == 1 {
            assert_eq!(run.state, "settled");
            assert_eq!(tray.items[0].status, "claimed");
            assert!(tray.is_paused());
            assert_eq!(tray.queued_count(), Some(0));
        } else {
            assert_eq!(tray.queued_count(), Some(2));
            #[cfg(all(feature = "local-daily", not(feature = "local-acceptance")))]
            {
                assert_ne!(run.run_id, run.session_id);
                assert_eq!(key.target_id, run.session_id);
            }
        }
    }
}
