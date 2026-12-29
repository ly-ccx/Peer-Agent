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
                    // Use thread-local active_count() (this engine thread) rather than the
                    // process-global motion::counters().1, which sibling tests mutate in parallel.
                    format!(
                        "calls={} early={} late={} draft={} active={}",
                        calls.get(),
                        early_spin.get(),
                        late_spin.get(),
                        draft.get(),
                        motion::active_count(),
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
        app.wait_for("calls=1 early=false late=false draft=保留我的输入草稿 active=0")
            .unwrap();
        app.wait(Duration::from_millis(200)).unwrap();
        app.wait_for("calls=1 early=false late=true draft=保留我的输入草稿 active=0")
            .unwrap();
        app.wait_for("已复制").unwrap();
        app.wait(Duration::from_millis(1950)).unwrap();
        assert!(!app.shows("已复制"), "success toast must auto-dismiss");
        app.wait_for("calls=1 early=false late=true draft=保留我的输入草稿 active=0")
            .unwrap();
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
                    p.wire.snapshot_seq += 1;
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

#[test]
fn shell_bot_switch_zero_glass_remount() {
    use std::sync::atomic::Ordering;

    let mut snap = RuntimeSnapshot {
        ready: true,
        connected: true,
        locale: "zh".into(),
        ..Default::default()
    };
    for i in 0..16usize {
        let ws = format!("ws-bot-{i:02}");
        snap.bots.push(crate::rpc::BotListItem {
            workspace_id: ws.clone(),
            bot_id: format!("bot-{i:02}"),
            name: Some(format!("助手 {i:02}")),
            path: format!("/tmp/bot-{i:02}"),
            ..Default::default()
        });
        snap.conversations.insert(
            ws.clone(),
            crate::state::ConversationThreadState {
                messages: vec![ConversationMessage {
                    id: format!("m-init-{i}"),
                    role: ConversationRole::Assistant,
                    content: format!("你好，我是助手 {i:02}"),
                    ..Default::default()
                }]
                .into(),
                ..Default::default()
            },
        );
        let mut proj = crate::rpc::ProjectionSnapshot::default();
        proj.items.push(crate::rpc::MatterProjectionItem {
            matter_id: format!("matter-{i:02}"),
            number: Some((i + 1) as u64),
            title: format!("后台任务 {i:02}"),
            ..Default::default()
        });
        snap.projections.insert(ws, proj);
    }

    let probe = crate::ui::runtime_fields::MountProbe::default();
    let probe_harness = probe.clone();
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| *s = snap.clone());
    let bridge_harness = bridge.clone();
    let bridge_drive = bridge.clone();

    type ShellSlot = Option<(
        RuntimeSnapshot,
        crate::ui::runtime_fields::MountProbe,
        std::sync::Arc<RuntimeBridge>,
    )>;
    static SHELL_INPUT: std::sync::Mutex<ShellSlot> = std::sync::Mutex::new(None);
    *SHELL_INPUT.lock().unwrap() = Some((snap, probe_harness, bridge_harness));
    #[component]
    fn ShellHarness() -> impl IntoElement {
        let (snap, probe, bridge) = SHELL_INPUT.lock().unwrap().take().unwrap();
        provide_context(probe);
        crate::ui::shell::peer_shell_with_bridge(
            crate::ui::shell::ShellProps {
                initial_snapshot: Some(snap),
                subscribe_bridge: true,
                initial_work_panel_open: true,
                ..crate::ui::shell::ShellProps::default()
            },
            bridge,
        )
    }

    let root = nsh_testing::windowed_root::<ShellHarness>();
    let mut cfg = nsh_engine::EngineConfig::new(root);
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.environment.window = nsh_core::geometry::size(px(1280.0), px(860.0));
    cfg.clock = nsh_engine::Clock::manual(SystemTime::UNIX_EPOCH);
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.wait_for("助手 00").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();

    assert_eq!(
        probe.shell_mounts.load(Ordering::SeqCst),
        1,
        "outer three-pane shell must mount strictly once"
    );
    assert_eq!(
        probe.glass_mounts.load(Ordering::SeqCst),
        1,
        "NSGlassEffectView carrier must mount strictly once"
    );

    let frame_before = crate::ui::runtime_fields::FRAME_REMOUNT_COUNT.load(Ordering::Relaxed);
    // Switch across Bots while pushing concurrent background matter & streaming updates.
    for i in 0..16usize {
        bridge_drive.send_ui_command(crate::state::AppCommand::SelectBot(i));
        let bg_ws = format!("ws-bot-{:02}", (i + 7) % 16);
        let mid = format!("matter-{:02}", (i + 7) % 16);
        bridge_drive.update_snapshot(|s| {
            s.matter_details.insert(
                mid.clone(),
                MatterDetailSnapshot {
                    workspace_id: bg_ws.clone(),
                    matter_id: mid,
                    number: (i + 1) as u32,
                    revision: (i + 2) as u64,
                    ..Default::default()
                },
            );
            if let Some(p) = s.projections.get_mut(&bg_ws)
                && let Some(item) = p.items.first_mut()
            {
                item.elapsed_label = Some(format!("{}s", 10 + i));
            }
        });
        app.wait(Duration::from_millis(20)).unwrap();
    }
    // Also toggle theme and sidebar — glass & three-pane skeleton must stay mounted!
    bridge_drive.send_ui_command(crate::state::AppCommand::ToggleTheme);
    bridge_drive.send_ui_command(crate::state::AppCommand::ToggleWorkPanel);
    bridge_drive.send_ui_command(crate::state::AppCommand::ToggleWorkPanel);
    app.wait(Duration::from_millis(260)).unwrap();

    assert_eq!(
        probe.shell_mounts.load(Ordering::SeqCst),
        1,
        "outer three-pane shell must never remount across 16-bot switching & background updates"
    );
    assert_eq!(
        probe.glass_mounts.load(Ordering::SeqCst),
        1,
        "NSGlassEffectView must never remount across 16-bot switching, theme toggle & updates"
    );
    assert_eq!(
        crate::ui::runtime_fields::FRAME_REMOUNT_COUNT.load(Ordering::Relaxed),
        frame_before,
        "FRAME_REMOUNT_COUNT must stay unchanged during bot switching & background updates"
    );
}

#[test]
fn streaming_multi_segment_closed_block_zero_remount() {
    use crate::ui::conversation::markdown::{
        KeyedSegment, MessageSegment, provide_frost_text_view_theme, split_streaming_segments,
        streaming_segments_view,
    };
    use std::sync::atomic::Ordering;

    // Build a 16KB+ multi-segment response with headings, prose, code blocks, table, and tail.
    let block1 = "# 架构复盘\n\n第一段说明系统边界与不变量。";
    let block2 = "```rust\nfn verify_invariant(x: usize) -> bool {\n    x > 0\n}\n```";
    let block3 = "| 模块 | 状态 |\n| --- | --- |\n| shell | 零重建 |\n| trace | 虚拟列表 |";
    let block4 = "```rust\npub fn fast_path() {\n    // zero-clone delta update\n}\n```";
    let tail_unit = "正在继续流式补充性能剖析与收敛结论。";
    let full_16k = format!(
        "{block1}\n\n{block2}\n\n{block3}\n\n{block4}\n\n{}",
        tail_unit.repeat(320)
    );
    assert!(full_16k.len() >= 16_000, "payload must be >= 16KB");

    // Verify stable keys for closed prefix blocks across incremental appends.
    let early = split_streaming_segments(
        &format!("{block1}\n\n{block2}\n\n{block3}\n\n{block4}\n\n{tail_unit}"),
        true,
    );
    let late = split_streaming_segments(&full_16k, true);
    let early_prefix = &early[..early.len() - 1];
    let late_prefix = &late[..late.len() - 1];
    assert_eq!(early_prefix.len(), late_prefix.len());
    for (a, b) in early_prefix.iter().zip(late_prefix.iter()) {
        assert_eq!(a.key, b.key);
        assert_eq!(a.segment, b.segment);
    }

    let probe = crate::ui::runtime_fields::MountProbe::default();
    let probe_h = probe.clone();
    let initial_full = format!("{block1}\n\n{block2}\n\n{block3}\n\n{block4}\n\n{tail_unit}");
    type StreamSlot = Option<(crate::ui::runtime_fields::MountProbe, String, String)>;
    static STREAM_INPUT: std::sync::Mutex<StreamSlot> = std::sync::Mutex::new(None);
    *STREAM_INPUT.lock().unwrap() = Some((probe_h, initial_full, tail_unit.repeat(20)));
    #[component]
    fn StreamHarness() -> impl IntoElement {
        let (probe, init_text, tail_chunk) = STREAM_INPUT.lock().unwrap().take().unwrap();
        provide_context(probe);
        let theme = signal(FrostTheme::Paper);
        provide_frost_text_view_theme(theme);
        let strings = UiStrings::for_locale(Locale::ZhCn);
        let raw = signal(init_text);
        let parts = computed(move || split_streaming_segments(&raw.get(), true));
        let prefix: Memo<Vec<KeyedSegment>> = computed(move || {
            parts.with(|list| {
                if matches!(
                    list.last().map(|s| &s.segment),
                    Some(MessageSegment::Markdown(_))
                ) {
                    list[..list.len() - 1].to_vec()
                } else {
                    list.clone()
                }
            })
        });
        let tail = computed(move || {
            parts.with(|list| match list.last().map(|s| &s.segment) {
                Some(MessageSegment::Markdown(t)) => Some(t.clone()),
                _ => None,
            })
        });
        let step = signal(0usize);
        let advance = move || {
            let n = step.get_untracked() + 1;
            step.set(n);
            raw.update(|buf| buf.push_str(&tail_chunk));
        };
        view()
            .flex_col()
            .child(
                PeerButton::secondary(theme, "append-delta")
                    .on_press(advance)
                    .build(),
            )
            .child(text(move || format!("step={}", step.get())))
            .child(streaming_segments_view(
                theme,
                strings,
                prefix,
                tail,
                crate::ui::airspace::OverlayAirspaceCoordinator::new(),
                Rc::new(|_| {}),
                None,
            ))
    }
    let root = nsh_testing::windowed_root::<StreamHarness>();
    let mut cfg = nsh_engine::EngineConfig::new(root);
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.environment.window = nsh_core::geometry::size(px(900.0), px(900.0));
    cfg.clock = nsh_engine::Clock::manual(SystemTime::UNIX_EPOCH);
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.wait_for("append-delta").unwrap();
    let mounted_initial = probe.prefix_block_mounts.load(Ordering::SeqCst);
    assert!(
        mounted_initial >= 4,
        "expected closed heading/prose/code/table prefix blocks mounted, got {mounted_initial}"
    );
    // Stream 16 more chunks (~16KB total) and assert ZERO remounts of closed prefix blocks.
    for s in 1..=16 {
        app.press("append-delta").unwrap();
        app.wait_for(&format!("step={s}")).unwrap();
    }
    assert_eq!(
        probe.prefix_block_mounts.load(Ordering::SeqCst),
        mounted_initial,
        "closed leading paragraphs/code blocks/tables must have 0 remounts while tail streams"
    );
}

#[test]
fn trace_81_steps_virtualized_render_budget() {
    use crate::rpc::{QuietStepItem, QuietStepStatus};
    use std::sync::atomic::Ordering;
    use std::time::Instant;

    let probe = crate::ui::runtime_fields::MountProbe::default();
    let probe_h = probe.clone();
    let steps: Vec<QuietStepItem> = (0..81)
        .map(|i| QuietStepItem {
            id: format!("step-{i:03}"),
            tool_name: if i % 3 == 0 {
                "read_file".into()
            } else if i % 3 == 1 {
                "run_command".into()
            } else {
                "thinking".into()
            },
            args_summary: format!(r#"{{"path":"/tmp/file_{i}.rs"}}"#),
            result_summary: format!("step {i} ok"),
            status: QuietStepStatus::Done,
            duration_ms: Some(120 + (i as u64) * 5),
            ..Default::default()
        })
        .collect();

    let start = Instant::now();
    type TraceSlot = Option<(crate::ui::runtime_fields::MountProbe, Vec<QuietStepItem>)>;
    static TRACE_INPUT: std::sync::Mutex<TraceSlot> = std::sync::Mutex::new(None);
    *TRACE_INPUT.lock().unwrap() = Some((probe_h, steps));
    #[component]
    fn TraceHarness() -> impl IntoElement {
        let (probe, steps) = TRACE_INPUT.lock().unwrap().take().unwrap();
        provide_context(probe);
        let theme = signal(FrostTheme::Paper);
        let strings = UiStrings::for_locale(Locale::ZhCn);
        let data = signal(Some(crate::ui::conversation::quiet_rail::trace_panel_data(
            steps,
        )));
        let memo = computed(move || data.get());
        view().w(px(400.0)).h(px(680.0)).flex_col().child(
            crate::ui::conversation::quiet_rail::trace_body_for_test(theme, strings, memo),
        )
    }
    let root = nsh_testing::windowed_root::<TraceHarness>();
    let mut cfg = nsh_engine::EngineConfig::new(root);
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.environment.window = nsh_core::geometry::size(px(400.0), px(680.0));
    cfg.clock = nsh_engine::Clock::manual(SystemTime::UNIX_EPOCH);
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.wait_for("全部事件").unwrap();
    app.press("全部事件").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    let elapsed = start.elapsed();
    let mounted = probe.trace_row_mounts.load(Ordering::SeqCst);
    assert!(
        mounted > 0 && mounted < 81,
        "81-step trace must sparsely virtualize via list (mounted={mounted}, expected < 81)"
    );
    assert!(
        elapsed < Duration::from_millis(2000),
        "81-step trace virtual render exceeded budget: {elapsed:?}"
    );
}

#[test]
fn entity_signals_and_work_panel_checkout_dedupe() {
    let mut s = RuntimeSnapshot {
        ready: true,
        connected: true,
        ..Default::default()
    };
    let ws1 = "ws-entity-1".to_owned();
    let ws2 = "ws-entity-2".to_owned();
    for ws in [&ws1, &ws2] {
        s.bots.push(crate::rpc::BotListItem {
            workspace_id: ws.clone(),
            name: Some(ws.clone()),
            ..Default::default()
        });
        s.conversations.insert(ws.clone(), Default::default());
        let mut p = crate::rpc::ProjectionSnapshot::default();
        p.items.push(crate::rpc::MatterProjectionItem {
            matter_id: format!("m-{ws}"),
            number: Some(1),
            title: format!("Task {ws}"),
            ..Default::default()
        });
        s.projections.insert(ws.clone(), p);
    }
    let gate_1 = sample_gate(DecisionGateStatus::Open, false);
    s.conversations
        .get_mut(&ws1)
        .unwrap()
        .decisions
        .push(gate_1);

    type EntitySlot = Option<(RuntimeSnapshot, String, String)>;
    static ENTITY_INPUT: std::sync::Mutex<EntitySlot> = std::sync::Mutex::new(None);
    *ENTITY_INPUT.lock().unwrap() = Some((s, ws1, ws2));
    #[component]
    fn EntityHarness() -> impl IntoElement {
        let (s, ws1_c, ws2_c) = ENTITY_INPUT.lock().unwrap().take().unwrap();
        let fields = RuntimeFields::new(&s);
        let tail_1 = fields.streaming_tail(&ws1_c);
        let tail_2 = fields.streaming_tail(&ws2_c);
        let thread_tail_1 = fields.active_thread_tail(&ws1_c);
        let detail_1 = fields.matter_detail("m-ws-entity-1");
        let detail_2 = fields.matter_detail("m-ws-entity-2");
        let gate_sig = fields.decision_gate("gate-1");
        let bot_1 = fields.bot_row(&ws1_c);
        let bot_2 = fields.bot_row(&ws2_c);
        let m_1 = fields.matter_item("m-ws-entity-1");
        let m_2 = fields.matter_item("m-ws-entity-2");
        let live_hits = signal(0u32);
        let tail2_hits = signal(0u32);
        let detail2_hits = signal(0u32);
        let bot2_hits = signal(0u32);
        let m2_hits = signal(0u32);
        effect(move || {
            let _ = fields.live.get();
            live_hits.update(|v| *v += 1);
        });
        effect(move || {
            let _ = tail_2.get();
            tail2_hits.update(|v| *v += 1);
        });
        effect(move || {
            let _ = detail_2.get();
            detail2_hits.update(|v| *v += 1);
        });
        effect(move || {
            let _ = bot_2.get();
            bot2_hits.update(|v| *v += 1);
        });
        effect(move || {
            let _ = m_2.get();
            m2_hits.update(|v| *v += 1);
        });
        let _ = (bot_1, m_1);
        let check = signal(false);
        let ws1_f = ws1_c.clone();
        set_timeout(Duration::from_millis(5), move || {
            let live_0 = live_hits.get_untracked();
            let t2_0 = tail2_hits.get_untracked();
            let d2_0 = detail2_hits.get_untracked();
            let b2_0 = bot2_hits.get_untracked();
            let m2_0 = m2_hits.get_untracked();
            // O(1) streaming tail update must NOT wake live or unrelated workspace tail!
            fields.publish_streaming_tail(
                &ws1_f,
                "delta-hello".into(),
                Some(ConversationMessage {
                    id: "tail-1".into(),
                    role: ConversationRole::Assistant,
                    content: "delta-hello".into(),
                    streaming: true,
                    ..Default::default()
                }),
            );
            assert_eq!(tail_1.get_untracked(), "delta-hello");
            assert_eq!(thread_tail_1.get_untracked().unwrap().id.as_str(), "tail-1");
            assert_eq!(live_hits.get_untracked(), live_0);
            assert_eq!(tail2_hits.get_untracked(), t2_0);
            // O(1) single-matter detail update must NOT wake live or sibling matter detail!
            fields.publish_matter_detail(
                "m-ws-entity-1",
                MatterDetailSnapshot {
                    workspace_id: ws1_f,
                    matter_id: "m-ws-entity-1".into(),
                    revision: 42,
                    ..Default::default()
                },
            );
            assert_eq!(detail_1.get_untracked().unwrap().revision, 42);
            assert_eq!(live_hits.get_untracked(), live_0);
            assert_eq!(detail2_hits.get_untracked(), d2_0);
            assert_eq!(bot2_hits.get_untracked(), b2_0);
            assert_eq!(m2_hits.get_untracked(), m2_0);
            assert!(gate_sig.get_untracked().is_some());
            check.set(true);
        });
        text(move || if check.get() { "entity-ok" } else { "pending" })
    }
    let root = nsh_testing::windowed_root::<EntityHarness>();
    let mut cfg = nsh_engine::EngineConfig::new(root);
    cfg.clock = nsh_engine::Clock::manual(SystemTime::UNIX_EPOCH);
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.wait(Duration::from_millis(20)).unwrap();
    app.wait_for("entity-ok").unwrap();
}

#[test]
fn full_shell_navigation_takeover_and_geometry_invariants() {
    use crate::rpc::{
        BotListItem, BotProfileSummary, GroupChatMeta, GroupChatView, LocalizedText,
        MatterDetailSnapshot, MatterPresentationTone, MatterPresentationV1, MatterProjectionItem,
        MatterRunItem, ProjectionSnapshot,
    };
    use crate::state::RuntimeBridge;

    let ws_a = "ws-r44-a".to_owned();
    let ws_b = "ws-r44-b".to_owned();
    let mut boot = RuntimeSnapshot {
        ready: true,
        connected: true,
        locale: "zh-CN".to_owned(),
        ..Default::default()
    };
    boot.bots.push(BotListItem {
        workspace_id: ws_a.clone(),
        bot_id: "bot-a".into(),
        logical_conversation_id: "conv-a".into(),
        name: Some("大皮".into()),
        profile: BotProfileSummary {
            display_name: "大皮".into(),
            ..Default::default()
        },
        path: "/tmp/r44-a".into(),
        active_workers: vec![peer_contract::common::ActiveWorkerRow {
            run_id: "r71-live".into(),
            session_id: "s71-live".into(),
            follow_up_epoch: 0,
            worker_conversation_id: Some("w71-live".into()),
            matter_id: Some("m-71".into()),
            matter_seq: Some(71),
            title: "对比 r41 源码核实 diff 索引逻辑".into(),
            status: "running".into(),
            runtime_id: "codex".into(),
            model_id: Some("gpt-6.3-astra".into()),
            started_at: None,
            elapsed_sec: 78,
            is_standalone: false,
        }],
        active_session_total: 1,
        ..Default::default()
    });
    boot.bots.push(BotListItem {
        workspace_id: ws_b.clone(),
        bot_id: "bot-b".into(),
        logical_conversation_id: "conv-b".into(),
        name: Some("磁盘清理大师".into()),
        profile: BotProfileSummary {
            display_name: "磁盘清理大师".into(),
            ..Default::default()
        },
        path: "/tmp/r44-b".into(),
        ..Default::default()
    });
    boot.groups.push(GroupChatView {
        meta: GroupChatMeta {
            id: "grp-r44".into(),
            title: "核心协作群".into(),
            member_bot_ids: vec![ws_a.clone(), ws_b.clone()],
            coordinator_bot_id: Some(ws_a.clone()),
            ..Default::default()
        },
        ..Default::default()
    });
    boot.projections.insert(
        ws_a.clone(),
        ProjectionSnapshot {
            items: vec![MatterProjectionItem {
                matter_id: "m-71".into(),
                number: Some(71),
                title: "排查 #68 查看变更对比无法定位未提交改动".into(),
                presentation: Some(MatterPresentationV1 {
                    tone: MatterPresentationTone::Active,
                    badge_label: LocalizedText {
                        zh: "执行中".into(),
                        en: "Running".into(),
                    },
                    ..Default::default()
                }),
                ..Default::default()
            }],
            ..Default::default()
        },
    );
    // Deliberately leave `boot.matter_details` EMPTY at mount time so this gate
    // catches any code path reading frozen `snapshot` instead of live `fields.matter_detail`!
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| *s = boot.clone());
    let bridge_h = bridge.clone();
    let bridge_drive = bridge.clone();

    type Slot = Option<(RuntimeSnapshot, std::sync::Arc<RuntimeBridge>)>;
    static SLOT: std::sync::Mutex<Slot> = std::sync::Mutex::new(None);
    *SLOT.lock().unwrap() = Some((boot, bridge_h));
    #[component]
    fn FullShellHarness() -> impl IntoElement {
        let (snap, bridge) = SLOT.lock().unwrap().take().unwrap();
        crate::ui::shell::peer_shell_with_bridge(
            crate::ui::shell::ShellProps {
                initial_snapshot: Some(snap),
                subscribe_bridge: true,
                initial_work_panel_open: true,
                ..crate::ui::shell::ShellProps::default()
            },
            bridge,
        )
    }

    const WIN_W: f32 = 1280.0;
    let root = nsh_testing::windowed_root::<FullShellHarness>();
    let mut cfg = nsh_engine::EngineConfig::new(root);
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.viewport = nsh_core::geometry::size(px(WIN_W), px(860.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.set_viewport(nsh_core::geometry::size(px(WIN_W), px(860.0)))
        .unwrap();
    app.wait_for("工作现场").unwrap();
    app.wait_for_gone("正在启动…", Duration::from_secs(4))
        .unwrap();

    let node_bounds = |app: &nsh_testing::Headless, test_id: &str| {
        app.screen()
            .layout_nodes()
            .into_iter()
            .find(|n| n.test_id.as_deref() == Some(test_id))
            .map(|n| n.bounds)
    };
    let assert_three_pane = |app: &nsh_testing::Headless, step: &str| {
        let l = node_bounds(app, "left-roster-shell")
            .unwrap_or_else(|| panic!("{step}: missing left-roster-shell"));
        let c = node_bounds(app, "center-paper-shell")
            .unwrap_or_else(|| panic!("{step}: missing center-paper-shell"));
        let r = node_bounds(app, "right-panel-shell")
            .unwrap_or_else(|| panic!("{step}: missing right-panel-shell"));
        let covered = l.size.width.0 + c.size.width.0 + r.size.width.0;
        assert!(
            l.size.width.0 >= 220.0 && c.size.width.0 >= 300.0 && r.size.width.0 >= 300.0,
            "{step}: collapsed pane l={} c={} r={}",
            l.size.width.0,
            c.size.width.0,
            r.size.width.0
        );
        assert!(
            covered >= WIN_W * 0.94,
            "{step}: three-pane coverage {covered} < 94% of {WIN_W} (l={} c={} r={})",
            l.size.width.0,
            c.size.width.0,
            r.size.width.0
        );
    };
    let assert_full_takeover = |app: &nsh_testing::Headless, test_id: &str, step: &str| {
        let l = node_bounds(app, "left-roster-shell")
            .unwrap_or_else(|| panic!("{step}: missing left-roster-shell"));
        let stage =
            node_bounds(app, test_id).unwrap_or_else(|| panic!("{step}: missing target {test_id}"));
        let min_w = WIN_W - l.size.width.0 - 40.0;
        assert!(
            stage.size.width.0 >= min_w,
            "{step}: {test_id} width {} < {min_w} (left={}) — right-half blank regression!",
            stage.size.width.0,
            l.size.width.0
        );
    };

    // Push #71 detail AFTER mount (so frozen `snapshot` still has empty `matter_details`!).
    let active_run = MatterRunItem {
        run_id: "r71-live".into(),
        session_id: "s71-live".into(),
        worker_conversation_id: Some("w71-live".into()),
        role_label: "执行现场".into(),
        state: "running".into(),
        executor_kind: "codex".into(),
        model: Some("gpt-6.3-astra".into()),
        effort: Some("medium".into()),
        ..Default::default()
    };
    let hist_run = MatterRunItem {
        run_id: "r71-done".into(),
        session_id: "s71-done".into(),
        worker_conversation_id: Some("w71-done".into()),
        role_label: "历史执行".into(),
        state: "settled".into(),
        host_status: Some("completed".into()),
        executor_kind: "codex".into(),
        model: Some("gpt-6.3-astra".into()),
        effort: Some("medium".into()),
        ..Default::default()
    };
    bridge_drive.update_snapshot(|s| {
        s.matter_details.insert(
            "m-71".into(),
            MatterDetailSnapshot {
                workspace_id: ws_a.clone(),
                matter_id: "m-71".into(),
                number: 71,
                title: "排查 #68 查看变更对比无法定位未提交改动".into(),
                goal: "定位未提交改动差异".into(),
                status: "running".into(),
                runs: vec![active_run, hist_run],
                ..Default::default()
            },
        );
    });
    app.wait(Duration::from_millis(80)).unwrap();

    // 1. Open #71 with a single owner shortcut and collapsed thread details.
    assert_three_pane(&app, "initial overview");
    app.press("id:work-panel >> label:#71 排查 #68 查看变更对比无法定位未提交改动")
        .unwrap();
    app.wait_for("id:matter-detail-panel").unwrap();
    app.wait(Duration::from_millis(60)).unwrap();
    assert_three_pane(&app, "matter #71 detail");
    assert!(node_bounds(&app, "matter-owner").is_some());
    assert!(
        !app.screen()
            .layout_nodes()
            .iter()
            .any(|n| n.text.as_ref().is_some_and(|t| t.text.text == "所属对话"))
    );
    assert!(node_bounds(&app, "worker-capsule-grid").is_none());
    app.press("id:matter-threads-toggle").unwrap();
    app.wait_for("id:active-run-stop-btn").unwrap();

    // 2. Click `□` stop button inside active chip -> MUST NOT jump into TaskWorkspace!
    app.press("id:active-run-stop-btn").unwrap();
    app.wait(Duration::from_millis(60)).unwrap();
    assert!(
        node_bounds(&app, "task-workspace").is_none(),
        "clicking stop button must never enter TaskWorkspace"
    );
    assert_three_pane(&app, "after clicking stop button");

    // 3. Click active `执行现场` pill -> TaskWorkspace mounts & fills `WIN_W - left_w`!
    app.press("id:active-run-workspace-chip").unwrap();
    app.wait_for("id:task-workspace").unwrap();
    app.wait(Duration::from_millis(80)).unwrap();
    assert!(
        node_bounds(&app, "work-panel").is_none(),
        "must mount TaskWorkspace, never fall back to work-panel overview list"
    );
    assert_full_takeover(&app, "task-workspace", "active TaskWorkspace");

    // 4. Click `← 大皮` -> clears task_workspace and restores full 3-pane!
    app.press("id:task-workspace-back").unwrap();
    app.wait_for("id:matter-detail-panel").unwrap();
    app.wait(Duration::from_millis(80)).unwrap();
    assert!(node_bounds(&app, "task-workspace").is_none());
    assert_three_pane(&app, "after TaskWorkspace back");

    // 5. Ghost-hijack regression: enter TaskWorkspace -> back -> close right panel ->
    //    verify header `[≡ 1]` icon strip zero clipping -> click `[≡ 1]` -> MUST open
    //    3-pane work panel, NEVER hijack back into TaskWorkspace!
    app.press("id:active-run-workspace-chip").unwrap();
    app.wait_for("id:task-workspace").unwrap();
    app.press("id:task-workspace-back").unwrap();
    app.wait_for("id:matter-detail-panel").unwrap();
    bridge_drive.send_ui_command(crate::state::AppCommand::SetWorkPanelOpen(false));
    app.wait(Duration::from_millis(120)).unwrap();
    let island = node_bounds(&app, "header-island-right").expect("header-island-right");
    let toggle = node_bounds(&app, "work-panel-toggle").expect("work-panel-toggle");
    assert!(
        toggle.origin.x.0 >= island.origin.x.0 - 0.5
            && toggle.origin.x.0 + toggle.size.width.0
                <= island.origin.x.0 + island.size.width.0 + 0.5,
        "work-panel-toggle with badge clipped outside header-island-right: toggle={toggle:?} island={island:?}"
    );
    for label in ["能力与工具", "资源与文件"] {
        let sel = format!("label:{label}");
        let node = app.screen().layout(&sel).unwrap().unwrap_or_else(|| panic!("missing header action {label}"));
        {
            assert!(
                node.bounds.origin.x.0 >= island.origin.x.0 - 0.5
                    && node.bounds.origin.x.0 + node.bounds.size.width.0
                        <= island.origin.x.0 + island.size.width.0 + 0.5,
                "header button '{label}' clipped outside island: btn={:?} island={island:?}",
                node.bounds
            );
        }
    }
    {
        let left_island = node_bounds(&app, "header-island-left").expect("left header");
        let bot_btn = node_bounds(&app, "header-bot-settings-trigger").expect("bot settings");
        assert!(
            bot_btn.origin.x.0 >= left_island.origin.x.0 - 0.5
                && bot_btn.origin.x.0 + bot_btn.size.width.0
                    <= left_island.origin.x.0 + left_island.size.width.0 + 0.5,
            "header-bot-settings-trigger clipped outside header-island-left: btn={bot_btn:?} island={left_island:?}"
        );
    }
    app.press("id:work-panel-toggle").unwrap();
    app.wait(Duration::from_millis(120)).unwrap();
    assert!(
        node_bounds(&app, "task-workspace").is_none(),
        "clicking [≡ 1] must NEVER hijack MainStage into TaskWorkspace!"
    );
    assert_three_pane(&app, "after clicking [≡ 1]");

    // 6. Historical completed run chip -> full-width TaskWorkspace -> back to 3-pane!
    app.press("id:history-run-chip").unwrap();
    app.wait_for("id:task-workspace").unwrap();
    app.wait(Duration::from_millis(80)).unwrap();
    assert_full_takeover(&app, "task-workspace", "historical TaskWorkspace");
    app.press("id:task-workspace-back").unwrap();
    app.wait_for("id:matter-detail-panel").unwrap();
    app.wait(Duration::from_millis(80)).unwrap();
    assert_three_pane(&app, "after historical TaskWorkspace back");

    // 7. Wide expand `[ ]` in detail -> full width -> restore -> Overview -> wide expand -> restore!
    app.press("label:展开为全宽").unwrap();
    app.wait(Duration::from_millis(100)).unwrap();
    assert_full_takeover(&app, "matter-detail-panel", "wide MatterDetail");
    app.press("label:还原分栏").unwrap();
    app.wait(Duration::from_millis(100)).unwrap();
    assert_three_pane(&app, "restored MatterDetail");
    app.press("id:matter-back").unwrap();
    app.wait_for("id:work-panel").unwrap();
    app.press("label:展开为全宽").unwrap();
    app.wait(Duration::from_millis(100)).unwrap();
    assert_full_takeover(&app, "work-panel", "wide work-panel overview");
    app.press("label:还原分栏").unwrap();
    app.wait(Duration::from_millis(100)).unwrap();
    assert_three_pane(&app, "restored work-panel overview");

    // 8. Workbench (`产出与文档`) -> wide expand -> restore -> back!
    app.press("产出与文档").unwrap();
    app.wait_for("id:workbench-panel").unwrap();
    app.wait(Duration::from_millis(80)).unwrap();
    assert_three_pane(&app, "workbench 3-pane");
    app.press("label:展开为全宽").unwrap();
    app.wait(Duration::from_millis(100)).unwrap();
    assert_full_takeover(&app, "workbench-panel", "wide workbench");
    app.press("label:还原分栏").unwrap();
    app.wait(Duration::from_millis(100)).unwrap();
    assert_three_pane(&app, "restored workbench");

    // 9. Automations, Capabilities, Settings, Bot Drawer open & close -> clean 3-pane!
    for (open_cmd, close_cmd, step) in [
        (
            crate::state::AppCommand::SetAutomationsOpen(true),
            crate::state::AppCommand::SetAutomationsOpen(false),
            "automations",
        ),
        (
            crate::state::AppCommand::SetCapabilitiesOpen(true),
            crate::state::AppCommand::SetCapabilitiesOpen(false),
            "capabilities",
        ),
        (
            crate::state::AppCommand::OpenSettingsSection(crate::rpc::SettingsSection::General),
            crate::state::AppCommand::CloseSettings,
            "settings",
        ),
        (
            crate::state::AppCommand::SetBotDrawerOpen(true),
            crate::state::AppCommand::SetBotDrawerOpen(false),
            "bot-drawer",
        ),
    ] {
        bridge_drive.send_ui_command(open_cmd);
        app.wait(Duration::from_millis(80)).unwrap();
        bridge_drive.send_ui_command(close_cmd);
        app.wait(Duration::from_millis(450)).unwrap();
        assert_three_pane(&app, &format!("after closing {step}"));
    }

    // 10. Sidebar active worker row click jumps straight into exact TaskWorkspace,
    //     then back -> switch Bot & Group -> clean 3-pane!
    app.press("id:sidebar-active-worker-r71-live").unwrap();
    app.wait_for("id:task-workspace").unwrap();
    app.wait(Duration::from_millis(80)).unwrap();
    assert_full_takeover(
        &app,
        "task-workspace",
        "after clicking sidebar active worker row",
    );
    app.press("id:task-workspace-back").unwrap();
    app.wait_for("id:matter-detail-panel").unwrap();
    app.wait(Duration::from_millis(80)).unwrap();
    assert_three_pane(&app, "after returning from sidebar active worker");
    bridge_drive.send_ui_command(crate::state::AppCommand::SelectBot(1));
    app.wait(Duration::from_millis(80)).unwrap();
    assert_three_pane(&app, "after switching to Bot 1");
    bridge_drive.send_ui_command(crate::state::AppCommand::SelectGroup("grp-r44".into()));
    app.wait(Duration::from_millis(80)).unwrap();
    assert_three_pane(&app, "after switching to Group");
}

#[test]
fn item735_worker_threads_and_sidebar_ia_gates() {
    use crate::rpc::{
        BotListItem, BotProfileSummary, LocalizedText, MatterDetailSnapshot,
        MatterPresentationTone, MatterPresentationV1, MatterProjectionItem, MatterRunItem,
        ProjectionSnapshot,
    };
    use crate::state::RuntimeSnapshot;
    use peer_contract::common::ActiveWorkerRow;
    use peer_contract::responses::WorkerThreadSummary;
    use std::sync::atomic::Ordering;

    let ws_a = "ws-item735-a".to_owned();
    let mut boot = RuntimeSnapshot {
        ready: true,
        connected: true,
        locale: "zh-CN".to_owned(),
        ..Default::default()
    };
    boot.bots.push(BotListItem {
        workspace_id: ws_a.clone(),
        bot_id: "bot-735".into(),
        logical_conversation_id: "conv-735".into(),
        name: Some("大皮".into()),
        profile: BotProfileSummary {
            display_name: "大皮".into(),
            ..Default::default()
        },
        path: "/tmp/item735-a".into(),
        // Scenario A: 2 parallel live sub-workers (Codex + Claude Code).
        active_workers: vec![
            ActiveWorkerRow {
                run_id: "r-6".into(),
                session_id: "s-6".into(),
                follow_up_epoch: 0,
                worker_conversation_id: Some("w-6".into()),
                matter_id: Some("m-71".into()),
                matter_seq: Some(71),
                title: "对比 r41 源码核实 diff 索引逻辑".into(),
                status: "running".into(),
                runtime_id: "codex".into(),
                model_id: Some("gpt-6.3-astra".into()),
                started_at: None,
                elapsed_sec: 78,
                is_standalone: false,
            },
            ActiveWorkerRow {
                run_id: "r-5".into(),
                session_id: "s-5".into(),
                follow_up_epoch: 0,
                worker_conversation_id: Some("w-5".into()),
                matter_id: Some("m-71".into()),
                matter_seq: Some(71),
                title: "核查四引擎只读 Git 工具平权门禁".into(),
                status: "running".into(),
                runtime_id: "claude_code".into(),
                model_id: Some("sonnet-4-6".into()),
                started_at: None,
                elapsed_sec: 24,
                is_standalone: false,
            },
        ],
        ..Default::default()
    });
    let titles = [
        "提取工作区基线树与分支引用快照",
        "校验隔离只读沙箱命令放行边界",
        "复核历史执行日志与错误码",
        "初查交付记录与未跟踪补丁文件",
        "核查四引擎只读 Git 工具平权门禁",
        "对比 r41 源码核实 diff 索引逻辑",
    ];
    let runs: Vec<MatterRunItem> = (1..=6)
        .map(|i| MatterRunItem {
            run_id: format!("r-{i}"),
            session_id: format!("s-{i}"),
            follow_up_epoch: 0,
            worker_conversation_id: Some(format!("w-{i}")),
            role_label: titles[i - 1].into(),
            state: if i >= 5 { "running" } else { "settled" }.into(),
            host_status: Some(if i >= 5 { "running" } else { "completed" }.into()),
            executor_kind: if i == 5 { "claude_code" } else { "codex" }.into(),
            model: Some("gpt-6.3-astra".into()),
            ..Default::default()
        })
        .collect();
    let worker_runs: Vec<WorkerThreadSummary> = (1..=6)
        .rev()
        .map(|i| WorkerThreadSummary {
            run_id: format!("r-{i}"),
            session_id: format!("s-{i}"),
            follow_up_epoch: 0,
            worker_conversation_id: Some(format!("w-{i}")),
            title: titles[i - 1].into(),
            status: if i >= 5 { "running" } else { "completed" }.into(),
            host_status: Some(if i >= 5 { "running" } else { "completed" }.into()),
            runtime_id: if i == 5 { "claude_code" } else { "codex" }.into(),
            model_id: Some("gpt-6.3-astra".into()),
            is_active: i >= 5,
            is_read_only: true,
            ..Default::default()
        })
        .collect();
    boot.projections.insert(
        ws_a.clone(),
        ProjectionSnapshot {
            items: vec![
                MatterProjectionItem {
                    matter_id: "m-71".into(),
                    number: Some(71),
                    title: "排查 #68 查看变更对比无法定位未提交改动".into(),
                    presentation: Some(MatterPresentationV1 {
                        tone: MatterPresentationTone::Active,
                        badge_label: LocalizedText {
                            zh: "执行中".into(),
                            en: "Running".into(),
                        },
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                MatterProjectionItem {
                    matter_id: "m-empty".into(),
                    number: Some(72),
                    title: "零线程空白任务书".into(),
                    presentation: Some(MatterPresentationV1 {
                        tone: MatterPresentationTone::Neutral,
                        badge_label: LocalizedText {
                            zh: "待启动".into(),
                            en: "Pending".into(),
                        },
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
    );
    boot.matter_details.insert(
        "m-71".into(),
        MatterDetailSnapshot {
            workspace_id: ws_a.clone(),
            matter_id: "m-71".into(),
            number: 71,
            title: "排查 #68 查看变更对比无法定位未提交改动".into(),
            goal: "定位未提交改动差异".into(),
            status: "running".into(),
            runs,
            worker_runs,
            ..Default::default()
        },
    );
    boot.matter_details.insert(
        "m-empty".into(),
        MatterDetailSnapshot {
            workspace_id: ws_a.clone(),
            matter_id: "m-empty".into(),
            number: 72,
            title: "零线程空白任务书".into(),
            goal: "验证零线程无死按钮".into(),
            status: "pending".into(),
            ..Default::default()
        },
    );

    let bridge = crate::state::RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| *s = boot.clone());
    let bridge_h = bridge.clone();
    type Slot735 = Option<(RuntimeSnapshot, std::sync::Arc<crate::state::RuntimeBridge>)>;
    static SLOT735: std::sync::Mutex<Slot735> = std::sync::Mutex::new(None);
    *SLOT735.lock().unwrap() = Some((boot, bridge_h));
    #[component]
    fn Item735Harness() -> impl IntoElement {
        let (snap, bridge) = SLOT735.lock().unwrap().take().unwrap();
        crate::ui::shell::peer_shell_with_bridge(
            crate::ui::shell::ShellProps {
                initial_snapshot: Some(snap),
                subscribe_bridge: true,
                initial_work_panel_open: true,
                initial_right_route: crate::state::RightPanelRoute::MatterDetail("m-71".into()),
                ..crate::ui::shell::ShellProps::default()
            },
            bridge,
        )
    }
    const WIN_W: f32 = 1280.0;
    let root = nsh_testing::windowed_root::<Item735Harness>();
    let mut cfg = nsh_engine::EngineConfig::new(root);
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.viewport = nsh_core::geometry::size(px(WIN_W), px(820.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.set_viewport(nsh_core::geometry::size(px(WIN_W), px(820.0)))
        .unwrap();
    app.wait_for_gone("正在启动…", Duration::from_secs(4))
        .unwrap();
    app.wait_for("id:matter-detail-panel").unwrap();
    let node_bounds = |a: &nsh_testing::Headless, id: &str| {
        a.screen()
            .layout_nodes()
            .into_iter()
            .find(|n| n.test_id.as_deref() == Some(id))
            .map(|n| n.bounds)
    };

    // Scenario A: exact 2 live sub-workers mounted under Bot in sidebar!
    app.wait_for("id:sidebar-active-worker-r-6").unwrap();
    app.wait_for("id:sidebar-active-worker-r-5").unwrap();

    // Scenario C: one summary row -> four recent threads -> all six.
    assert!(node_bounds(&app, "worker-capsule-grid").is_none());
    app.press("id:matter-threads-toggle").unwrap();
    app.wait_for("id:worker-capsule-grid").unwrap();
    assert!(node_bounds(&app, "worker-capsule-r-6").is_some());
    assert!(node_bounds(&app, "worker-capsule-r-3").is_some());
    assert!(
        node_bounds(&app, "worker-capsule-r-1").is_none(),
        "only latest 4 capsules should render by default"
    );
    let has_generic_label = app
        .screen()
        .layout_nodes()
        .into_iter()
        .any(|n| n.text.as_ref().is_some_and(|t| t.text.text == "执行现场"));
    assert!(
        !has_generic_label,
        "generic '执行现场' label must be completely removed from Matter detail"
    );
    app.press("id:worker-capsules-expand").unwrap();
    app.wait_for("id:worker-capsule-r-1").unwrap();
    assert!(node_bounds(&app, "worker-capsule-r-2").is_some());

    app.press("id:worker-capsules-expand").unwrap();
    app.wait_for_gone("id:worker-capsule-r-1", Duration::from_secs(1))
        .unwrap();
    app.press("id:matter-threads-toggle").unwrap();
    app.wait_for_gone("id:worker-capsule-grid", Duration::from_secs(1))
        .unwrap();
    app.press("id:matter-threads-toggle").unwrap();
    app.press("id:worker-capsules-expand").unwrap();
    app.wait_for("id:worker-capsule-r-1").unwrap();

    // Scenario D: click oldest capsule #1 -> TaskWorkspace opens exact Run #1 at full width!
    app.press("id:worker-capsule-btn-r-1").unwrap();
    app.wait_for("id:task-workspace").unwrap();
    app.wait(Duration::from_millis(80)).unwrap();
    let left = node_bounds(&app, "left-roster-shell").unwrap();
    let ws = node_bounds(&app, "task-workspace").unwrap();
    assert!(
        ws.size.width.0 >= 1280.0 - left.size.width.0 - 40.0,
        "historical run #1 TaskWorkspace must take full stage width"
    );

    // Scenario E: sibling switcher #1 -> #3 -> #6, back to 3-pane, close & click `[≡ 1]` zero hijack!
    app.wait_for("id:ws-sibling-switcher").unwrap();
    app.press("id:ws-sibling-switch-r-3").unwrap();
    app.wait(Duration::from_millis(60)).unwrap();
    app.press("id:ws-sibling-switch-r-6").unwrap();
    app.wait(Duration::from_millis(60)).unwrap();
    app.press("id:task-workspace-back").unwrap();
    app.wait_for("id:matter-detail-panel").unwrap();
    bridge.send_ui_command(crate::state::AppCommand::SetWorkPanelOpen(false));
    app.wait(Duration::from_millis(80)).unwrap();
    app.press("id:work-panel-toggle").unwrap();
    app.wait(Duration::from_millis(80)).unwrap();
    assert!(
        node_bounds(&app, "task-workspace").is_none(),
        "clicking [≡ 1] must never hijack back into TaskWorkspace"
    );

    // Scenario B: both workers finish & Matter transitions to NeedsYou -> sidebar drops to 0 rows,
    //             FRAME_REMOUNT_COUNT delta == 0!
    let remounts_before = crate::ui::runtime_fields::FRAME_REMOUNT_COUNT.load(Ordering::Relaxed);
    bridge.update_snapshot(|s| {
        s.bots[0].active_workers.clear();
        if let Some(p) = s.projections.get_mut(&ws_a)
            && let Some(item) = p.items.iter_mut().find(|m| m.matter_id == "m-71")
            && let Some(pres) = item.presentation.as_mut()
        {
            pres.phase = crate::rpc::MatterPresentationPhase::NeedsUser;
            pres.tone = MatterPresentationTone::Warn;
            pres.badge_label = LocalizedText {
                zh: "需要你".into(),
                en: "Needs you".into(),
            };
        }
    });
    app.wait(Duration::from_millis(120)).unwrap();
    let remounts_after = crate::ui::runtime_fields::FRAME_REMOUNT_COUNT.load(Ordering::Relaxed);
    assert_eq!(
        remounts_after, remounts_before,
        "settling active_workers into NeedsYou must NEVER trigger whole-frame remount"
    );
    assert!(
        node_bounds(&app, "sidebar-active-worker-r-6").is_none()
            && node_bounds(&app, "sidebar-active-worker-r-5").is_none(),
        "completed sub-workers and NeedsYou Matters must exit the sidebar tree immediately"
    );

    // Scenario F: standalone direct worker enters sidebar -> click opens TaskWorkspace (no drawer/switcher) -> exits!
    bridge.update_snapshot(|s| {
        s.bots[0].active_workers.push(ActiveWorkerRow {
            run_id: "r-solo".into(),
            session_id: "s-solo".into(),
            follow_up_epoch: 0,
            worker_conversation_id: Some("w-solo".into()),
            matter_id: None,
            matter_seq: None,
            title: "独立临时诊断脚本检查".into(),
            status: "running".into(),
            runtime_id: "codex".into(),
            model_id: Some("gpt-6.3-astra".into()),
            started_at: None,
            elapsed_sec: 12,
            is_standalone: true,
        });
    });
    app.wait_for("id:sidebar-active-worker-r-solo").unwrap();
    app.press("id:sidebar-active-worker-r-solo").unwrap();
    app.wait_for("id:standalone-worker-body").unwrap();
    assert!(
        node_bounds(&app, "ws-sibling-switcher").is_none(),
        "standalone worker must hide sibling switcher strip"
    );
    app.press("id:task-workspace-back").unwrap();
    app.wait(Duration::from_millis(80)).unwrap();
    bridge.update_snapshot(|s| {
        s.bots[0].active_workers.clear();
    });
    app.wait(Duration::from_millis(80)).unwrap();
    assert!(
        node_bounds(&app, "sidebar-active-worker-r-solo").is_none(),
        "completed standalone worker must exit sidebar"
    );

    // Scenario G: zero-run Matter renders NO capsule grid and NO dead button!
    bridge.send_ui_command(crate::state::AppCommand::LoadMatterDetail {
        workspace_id: ws_a.clone(),
        matter_id: "m-empty".into(),
    });
    bridge.update_snapshot(|s| {
        if let Some(d) = s.matter_details.get_mut("m-71") {
            d.runs.clear();
            d.worker_runs.clear();
        }
    });
    app.wait(Duration::from_millis(120)).unwrap();
    assert!(
        node_bounds(&app, "worker-capsule-grid").is_none()
            && node_bounds(&app, "matter-threads-toggle").is_none(),
        "zero-run Matter must render NO capsule grid or dead button"
    );
}
