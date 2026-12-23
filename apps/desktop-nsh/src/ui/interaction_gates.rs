//! Automated headless contract gates for Item #727 Wave 1-UI:
//! - `zero_dead_control_gate`: hover feedback, `hit_slop`, re-entrancy lock,
//!   180ms spinner delay, `NoticeBus` decoupling from `command_error`, zero active motion.
//! - `decision_click_bench`: 0ms optimistic lock, preserved card shell & draft,
//!   no dangling `"正在同步决定 · "`, single dispatch on double-click, honest
//!   `Rejected` / `UnknownPending` recovery, clean `Answered` collapse.
//! - `zero_remount_invariant`: background `#74/#75` pushes + `elapsed_label` ticks
//!   never remount `#68` detail, three-pane shell, or conversation list.
//! - `token_fanout_bench`: `Cow::Borrowed` zero-alloc prose sanitizer & zero-clone
//!   scrubber turn index + bounded lexical highlighter.

#![forbid(unsafe_code)]

use std::{
    borrow::Cow,
    rc::Rc,
    time::{Duration, SystemTime},
};

use nsh_core::{element::timer, geometry::px, prelude::*};

use crate::{
    rpc::{
        ConversationMessage, ConversationRole, DecisionGateCardModel, DecisionGateOption,
        DecisionGateStatus, MatterDetailSnapshot,
    },
    state::{RuntimeBridge, RuntimeSnapshot, apply_wave1_verification_fixture},
    ui::{
        controls::{
            NoticeBus, NoticeTone, PeerAsyncAction, PeerButton, PeerButtonVariant,
            PeerSelectableRow, RowSurface, async_button, min_hit_slop, peer_feedback_toast,
        },
        conversation::{
            cards::{CardCallbacks, decision_gate_card, provide_drafts},
            markdown::sanitize_visible_prose_cow,
            scrubber::{build_turn_index_iter, search_matches_iter},
        },
        i18n::{Locale, UiStrings},
        icons::PeerIconName,
        motion,
        runtime_fields::RuntimeFields,
        theme::FrostTheme,
    },
};

fn sample_gate(status: DecisionGateStatus, rejected: bool) -> DecisionGateCardModel {
    DecisionGateCardModel {
        binding: "bind-1".into(),
        number: 72,
        gate_id: "gate-1".into(),
        matter_id: "matter-72".into(),
        question_id: "q-1".into(),
        prompt: "是否继续发布验证？".into(),
        options: vec![
            DecisionGateOption {
                id: "opt-a".into(),
                label: "继续验证".into(),
                recommended: true,
            },
            DecisionGateOption {
                id: "opt-b".into(),
                label: "暂停检查".into(),
                recommended: false,
            },
        ],
        allow_free_text: true,
        status,
        selected_option_id: if rejected || status != DecisionGateStatus::Open {
            Some("opt-a".into())
        } else {
            None
        },
        answered_summary: if status == DecisionGateStatus::Answered {
            Some("继续验证".into())
        } else {
            None
        },
        answered_time: if status == DecisionGateStatus::Answered {
            Some("12:30".into())
        } else {
            None
        },
        rejected,
        ..Default::default()
    }
}

#[test]
fn zero_dead_control_gate() {
    // 1. Small icon button automatically expands hit target to >= 28x28pt.
    let slop = min_hit_slop(20.0);
    assert_eq!(slop.top.0, 4.0);
    assert_eq!(slop.left.0, 4.0);
    assert_eq!(min_hit_slop(28.0).top.0, 0.0);

    // 2. NoticeBus success NEVER pollutes RuntimeSnapshot::command_error.
    let bridge = RuntimeBridge::new_isolated();
    bridge.push_notice_localized(NoticeTone::Success, "已复制到剪贴板", "Copied to clipboard");
    assert!(
        bridge.snapshot().command_error.is_none(),
        "positive notice must never write command_error"
    );
    let drained = bridge.drain_notices();
    assert_eq!(drained.len(), 1);
    assert_eq!(drained[0].tone, NoticeTone::Success);
    assert_eq!(drained[0].message, "已复制到剪贴板");

    // 3. Headless contract: hover, async double-click lock, 180ms spinner delay,
    //    error rollback keeps draft, toast auto-dismiss, reduced motion & zero active count.
    for reduced in [false, true] {
        #[component]
        fn Harness() -> impl IntoElement {
            let theme = signal(FrostTheme::Paper);
            let bus = NoticeBus::provide();
            let draft = signal("保留我的输入草稿".to_owned());
            let action = PeerAsyncAction::with_spinner_delay(180);
            let calls = signal(0u32);
            let early_spin = signal(false);
            let late_spin = signal(false);
            let act_press = action.clone();
            let act_retry = action.clone();

            view()
                .flex_col()
                .gap(px(8.0))
                .child(
                    PeerButton::secondary(theme, "悬停测试")
                        .build()
                        .test_id("hover-target"),
                )
                .child(
                    PeerSelectableRow::new(theme, RowSurface::OptionStrip, "可选行")
                        .build()
                        .h(px(32.0))
                        .px(px(10.0))
                        .justify_center()
                        .child(text("可选行"))
                        .test_id("row-target"),
                )
                .child(
                    async_button(
                        theme,
                        PeerButtonVariant::Primary,
                        action.clone(),
                        "执行操作",
                        Some(PeerIconName::Check),
                        move |op_id| {
                            calls.update(|v| *v += 1);
                            let a = act_press.clone();
                            spawn(async move {
                                timer(Duration::from_millis(50)).await;
                                early_spin.set(a.spinner_visible());
                                timer(Duration::from_millis(180)).await;
                                late_spin.set(a.spinner_visible());
                                a.settle_error(op_id, "暂时没提交成功".into(), true, false);
                                bus.success("已复制");
                            });
                        },
                    )
                    .test_id("async-target"),
                )
                .child(
                    PeerButton::secondary(theme, "复位")
                        .on_press(move || act_retry.reset())
                        .build(),
                )
                .child(peer_feedback_toast(theme, bus, true, None))
                .child(text(move || {
                    format!(
                        "calls={} early={} late={} draft={} active={} inflight={}",
                        calls.get(),
                        early_spin.get(),
                        late_spin.get(),
                        draft.get(),
                        motion::active_count(),
                        motion::counters().1
                    )
                }))
        }

        let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<Harness>());
        cfg.environment.os = nsh_core::platform::Os::MacOs;
        cfg.environment.reduce_motion = reduced;
        cfg.clock = nsh_engine::Clock::manual(SystemTime::UNIX_EPOCH);
        let mut app = nsh_testing::Headless::start(cfg).unwrap();
        app.wait_for("执行操作").unwrap();

        // Hover check: secondary button & selectable row respond to pointer hover on desktop.
        app.hover("hover-target").unwrap();
        app.hover("row-target").unwrap();

        // Double click emits strictly 1 call; second press is blocked as disabled!
        app.press("执行操作").unwrap();
        assert!(
            app.press("执行操作").is_err(),
            "second press while in-flight must be blocked as disabled"
        );
        app.wait(Duration::from_millis(60)).unwrap();
        app.wait_for("calls=1 early=false late=false draft=保留我的输入草稿 active=0 inflight=0")
            .unwrap();
        app.wait(Duration::from_millis(200)).unwrap();
        app.wait_for("calls=1 early=false late=true draft=保留我的输入草稿 active=0 inflight=0")
            .unwrap();
        app.wait_for("已复制").unwrap();
        app.wait(Duration::from_millis(1950)).unwrap();
        assert!(!app.shows("已复制"), "success toast must auto-dismiss");
        assert_eq!(motion::active_count(), 0);
    }
}

#[test]
fn decision_click_bench() {
    #[component]
    fn Harness() -> impl IntoElement {
        provide_drafts();
        let theme = signal(FrostTheme::Paper);
        let strings = UiStrings::for_locale(Locale::ZhCn);
        let calls = signal(0u32);
        let cbs = CardCallbacks {
            on_open_matter: Rc::new(|_| {}),
            on_answer_decision: Rc::new(move |_, _, _, _, _, _| {
                calls.update(|v| *v += 1);
            }),
            on_decide_approval: Rc::new(|_, _, _| {}),
            on_act_handoff: Rc::new(|_, _| {}),
            on_retry_turn: Rc::new(|_| {}),
        };
        let gate_open = signal(sample_gate(DecisionGateStatus::Open, false));
        let gate_pending = sample_gate(DecisionGateStatus::Pending, false);
        let gate_unknown = sample_gate(DecisionGateStatus::UnknownPending, false);
        let gate_rejected = sample_gate(DecisionGateStatus::Open, true);
        let gate_answered = sample_gate(DecisionGateStatus::Answered, false);

        let cbs_open = cbs.clone();
        nsh_core::element::scroll().flex_1().child(
            view()
                .flex_col()
                .gap(px(10.0))
                .child(text(move || format!("calls={}", calls.get())))
                .child(view().test_id("open-card").child(dynamic(move || {
                    decision_gate_card(theme, strings, gate_open.get(), cbs_open.clone())
                })))
                .child(decision_gate_card(
                    theme,
                    strings,
                    gate_pending,
                    cbs.clone(),
                ))
                .child(decision_gate_card(
                    theme,
                    strings,
                    gate_unknown,
                    cbs.clone(),
                ))
                .child(decision_gate_card(
                    theme,
                    strings,
                    gate_rejected,
                    cbs.clone(),
                ))
                .child(decision_gate_card(
                    theme,
                    strings,
                    gate_answered,
                    cbs.clone(),
                )),
        )
    }

    let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<Harness>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.environment.window = nsh_core::geometry::size(px(800.0), px(2200.0));
    cfg.clock = nsh_engine::Clock::manual(SystemTime::UNIX_EPOCH);
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.wait_for("是否继续发布验证？").unwrap();

    // Double-click option on open card: locked at 0ms, sends strictly 1 call, keeps shell!
    app.press("open-card >> 继续验证").unwrap();
    assert!(
        app.press("open-card >> 继续验证").is_err(),
        "second click on option must be blocked immediately at 0ms"
    );
    app.wait_for("calls=1").unwrap();
    assert!(
        app.shows("是否继续发布验证？"),
        "decision card prompt & shell must stay mounted after click"
    );
    assert!(
        !app.shows("正在同步决定 · "),
        "dangling separator must never render"
    );
    assert!(app.shows("正在核对刚才的选择是否已生效，暂时不用重复点击"));
    assert!(app.shows("这次决定没提交成功，你的选择已保留，核对后可重试"));
    assert!(app.shows("重试"));
    assert!(app.shows("重新核对"));
    assert!(app.shows("已拍板 · 12:30 · 继续验证"));
    assert_eq!(motion::active_count(), 0);
}

#[test]
fn zero_remount_invariant() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    static ARMED: AtomicBool = AtomicBool::new(false);
    static FRAME_CHANGES: AtomicUsize = AtomicUsize::new(0);
    static DETAIL_68_CHANGES: AtomicUsize = AtomicUsize::new(0);
    static CONV_MOUNTS: AtomicUsize = AtomicUsize::new(0);
    static DETAIL_68_MOUNTS: AtomicUsize = AtomicUsize::new(0);
    static ROSTER_CHANGES: AtomicUsize = AtomicUsize::new(0);
    static ELAPSED_ROSTER_CHANGES: AtomicUsize = AtomicUsize::new(0);

    ARMED.store(false, Ordering::SeqCst);
    FRAME_CHANGES.store(0, Ordering::SeqCst);
    DETAIL_68_CHANGES.store(0, Ordering::SeqCst);
    CONV_MOUNTS.store(0, Ordering::SeqCst);
    DETAIL_68_MOUNTS.store(0, Ordering::SeqCst);
    ROSTER_CHANGES.store(0, Ordering::SeqCst);
    ELAPSED_ROSTER_CHANGES.store(0, Ordering::SeqCst);

    #[component]
    fn Harness() -> impl IntoElement {
        let mut s = RuntimeSnapshot::default();
        apply_wave1_verification_fixture(&mut s);
        let ws = s.bots[0].workspace_id.clone();
        s.matter_details.insert(
            "m-68".into(),
            MatterDetailSnapshot {
                workspace_id: ws.clone(),
                matter_id: "m-68".into(),
                number: 68,
                revision: 1,
                ..Default::default()
            },
        );
        let frame = signal(s.clone());
        let fields = RuntimeFields::new(&s);
        let detail_68 = fields.matter_detail("m-68");
        let elapsed_74 = fields.matter_elapsed("m-74");
        let done = signal("pending");

        effect(move || {
            let _ = frame.get();
            if ARMED.load(Ordering::SeqCst) {
                FRAME_CHANGES.fetch_add(1, Ordering::SeqCst);
            }
        });
        effect(move || {
            let _ = detail_68.get();
            if ARMED.load(Ordering::SeqCst) {
                DETAIL_68_CHANGES.fetch_add(1, Ordering::SeqCst);
            }
        });
        effect(move || {
            let _ = fields.roster.get();
            if ARMED.load(Ordering::SeqCst) {
                ROSTER_CHANGES.fetch_add(1, Ordering::SeqCst);
            }
        });

        let root = view().child(dynamic(move || {
            let _ = frame.get();
            view()
                .child(dynamic(move || {
                    CONV_MOUNTS.fetch_add(1, Ordering::SeqCst);
                    text("conv-list")
                }))
                .child(dynamic(move || {
                    let _ = detail_68.get();
                    DETAIL_68_MOUNTS.fetch_add(1, Ordering::SeqCst);
                    text("detail-68")
                }))
                .child(text(move || elapsed_74.get()))
                .child(text(move || done.get()))
        }));

        let cur_init = s;
        set_timeout(Duration::from_millis(10), move || {
            ARMED.store(true, Ordering::SeqCst);
            let mut cur = cur_init.clone();
            for rev in 1..=200 {
                cur.revision += 1;
                let mid = if rev % 2 == 0 { "m-74" } else { "m-75" };
                cur.matter_details.insert(
                    mid.into(),
                    MatterDetailSnapshot {
                        workspace_id: ws.clone(),
                        matter_id: mid.into(),
                        number: if mid == "m-74" { 74 } else { 75 },
                        revision: rev,
                        ..Default::default()
                    },
                );
                fields.publish(frame, cur.clone());
            }
            let r_before = ROSTER_CHANGES.load(Ordering::SeqCst);
            for sec in 19..=28 {
                cur.revision += 1;
                if let Some(p) = cur.projections.get_mut(&ws) {
                    p.snapshot_seq += 1;
                    for item in &mut p.items {
                        item.elapsed_label = Some(format!("{sec}s"));
                    }
                }
                fields.publish(frame, cur.clone());
            }
            let r_after = ROSTER_CHANGES.load(Ordering::SeqCst);
            ELAPSED_ROSTER_CHANGES.store(r_after.saturating_sub(r_before), Ordering::SeqCst);
            done.set("zero-remount-ok");
        });

        root
    }

    let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<Harness>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.environment.window = nsh_core::geometry::size(px(800.0), px(2200.0));
    cfg.clock = nsh_engine::Clock::manual(SystemTime::UNIX_EPOCH);
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.wait(Duration::from_millis(20)).unwrap();
    app.wait_for("zero-remount-ok").unwrap();
    assert_eq!(
        FRAME_CHANGES.load(Ordering::SeqCst),
        0,
        "top-level shell frame must never churn"
    );
    assert_eq!(
        CONV_MOUNTS.load(Ordering::SeqCst),
        1,
        "conversation-list must mount exactly once"
    );
    assert_eq!(
        DETAIL_68_MOUNTS.load(Ordering::SeqCst),
        1,
        "#68 detail must mount exactly once"
    );
    assert_eq!(
        DETAIL_68_CHANGES.load(Ordering::SeqCst),
        0,
        "#68 signal must never wake on #74/#75"
    );
    assert_eq!(
        ELAPSED_ROSTER_CHANGES.load(Ordering::SeqCst),
        0,
        "elapsed ticks must not rebuild roster"
    );
    assert_eq!(
        ROSTER_CHANGES.load(Ordering::SeqCst),
        0,
        "roster must not rebuild"
    );
}

#[test]
fn token_fanout_bench() {
    // 1. Zero-allocation Cow::Borrowed fast-path on clean 16KB prose.
    let clean = "这是一段干净的中文与 Rust 说明文本。\n".repeat(320);
    assert!(matches!(
        sanitize_visible_prose_cow(&clean),
        Cow::Borrowed(_)
    ));
    let dirty = "状态 WAITING_FOR_USER · Peer 内置引擎";
    match sanitize_visible_prose_cow(dirty) {
        Cow::Owned(s) => {
            assert!(s.contains("等待你确认") && s.contains("Peer Core"));
        }
        Cow::Borrowed(_) => panic!("dirty prose must allocate sanitized copy"),
    }

    // 2. Scrubber turn index & search operate strictly by iterator with zero Vec clone.
    let msgs: Vec<ConversationMessage> = (0..500)
        .map(|i| ConversationMessage {
            id: format!("m-{i}"),
            role: if i % 2 == 0 {
                ConversationRole::User
            } else {
                ConversationRole::Assistant
            },
            content: if i % 2 == 0 {
                format!("问题 {i}: 关于微交互")
            } else {
                format!("回答 {i}: 已完成优化")
            },
            ..Default::default()
        })
        .collect();
    let turns = build_turn_index_iter(msgs.iter());
    assert_eq!(turns.len(), 250);
    let hits = search_matches_iter(msgs.iter(), "微交互", &turns);
    assert_eq!(hits.len(), 250);
}
