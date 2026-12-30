use super::*;
use crate::ui::i18n::Locale;
use peer_contract::worker_delivery::{
    ExecutionSlotPhaseWire as Phase, QueueListResponse, WorkerDeliveryTargetKind,
};

#[component]
fn ClaimedTray() -> impl IntoElement {
    let key = QueueTargetKey::matter_run("w", "s");
    let runtime = RuntimeBridge::new_isolated();
    provide_context(runtime.clone());
    let tick = signal(0u64);
    provide_context(WorkerQueueTick(tick));
    let show = move |unconfirmed: bool, revision: u64| {
        let preview = "请核对上轮留下的检查结果和未提交的改动。".repeat(22);
        let target_kind = WorkerDeliveryTargetKind::MatterRun;
        runtime
            .worker_queues
            .apply_list_response(QueueListResponse {
                ok: true,
                workspace_id: "w".into(),
                target_id: "s".into(),
                target_kind,
                engine_kind: WorkerDeliveryEngineKind::Acp,
                current_epoch: if unconfirmed { 0 } else { 1 },
                state_revision: Some(revision),
                slot_phase: Some(if unconfirmed {
                    Phase::RecoveryBlocked
                } else {
                    Phase::Preparing
                }),
                drain_pause_reason: unconfirmed.then(|| "worker_delivery_unconfirmed".into()),
                drain_policy: Some(if unconfirmed {
                    QueueDrainPolicyWire::PausedAfterFailure
                } else {
                    QueueDrainPolicyWire::Auto
                }),
                background: Some(Default::default()),
                has_visible_text: Some(false),
                items: vec![QueuedMessageItem {
                    queue_id: "retained".into(),
                    target_kind,
                    target_id: "s".into(),
                    seq: 1,
                    preview_text: preview.clone(),
                    full_text: preview,
                    status: "claimed".into(),
                    version: 1,
                    ..Default::default()
                }],
                ..Default::default()
            });
        assert_eq!(
            runtime
                .worker_queues
                .get(&QueueTargetKey::matter_run("w", "s"))
                .queued_count(),
            Some(0)
        );
        tick.set(revision);
    };
    show(true, 1);
    let theme = signal(FrostTheme::Paper);
    view()
        .w_full()
        .flex_col()
        .child(queue_strip_slot(
            theme,
            UiStrings::for_locale(Locale::ZhCn),
            key,
            QueueStripCallbacks {
                editor: "s".into(),
                guard: EditorGuard::new(),
                accept: Rc::new(|_| panic!("no transfer")),
            },
        ))
        .child(crate::ui::controls::secondary_button(
            theme,
            "refresh",
            None,
            move || show(false, 2),
        ))
}

#[test]
fn claimed_row_is_counted_but_never_actionable_or_overlapping() {
    for width in [280., 352., 680.] {
        let mut config = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<ClaimedTray>());
        config.viewport = nsh_core::geometry::Size::new(px(width), px(300.));
        let mut app = nsh_testing::Headless::start(config).unwrap();
        app.first_render().unwrap();
        app.wait_for("待核对").unwrap();
        assert!(app.shows("现在 1 条"));
        assert!(!app.shows("现在 0 条"));
        assert!(!app.shows("准备中"));
        for action in ["edit", "send-now", "delete", "interrupt-now"] {
            assert!(!app.shows(&format!("id:queued-row-0-{action}")));
        }
        let bounds = |id: &str| app.screen().layout(id).unwrap().unwrap().bounds;
        let row = bounds("id:queued-row-0");
        let status = bounds("id:queued-row-0-status");
        let text = bounds("id:queued-row-0-preview");
        assert!(text.origin.x.0 >= row.origin.x.0 + 10. && text.size.width.0 > 0.);
        assert!(text.origin.x.0 + text.size.width.0 + 8. <= status.origin.x.0);
        assert!(status.origin.x.0 + status.size.width.0 <= width - 10.);
        app.press("id:queued-messages-header").unwrap();
        assert!(!app.shows("待核对"));
        app.press("id:queued-messages-header").unwrap();
        app.wait_for("待核对").unwrap();
        app.press("refresh").unwrap();
        app.wait_for("准备中").unwrap();
        assert!(app.shows("现在 1 条") && !app.shows("待核对"));
    }
}
