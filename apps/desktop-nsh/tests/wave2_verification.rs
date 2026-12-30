//! Comprehensive Wave 2 L1 verification suite:
//! - Streaming conversation + Markdown/KaTeX/code + high-priority `call_control` Stop
//! - ADR 162 quiet orchestration rail + zero English enum leaks + streaming char fadeout
//! - 10,000-message virtualized list O(1) `Headless::work_counts()` & prepend anchor
//! - Structured interactive cards (Decision Gate, Tool Approval, Obligation, Failure, NeedsYou)
//! - Offline Canvas & Mermaid sandbox + Airspace occlusion + `attacks.js` security matrix
//! - Full-featured Composer (dynamic runtime catalog, narrow 3-pane compaction, attachments,
//!   QuoteChip, ADR 115 ghost prediction, real Headless CJK IME composition guard)
//! - Multi-Bot Group Chat (`@mention` autocomplete, multi-Bot replies, 2–6 member editor)
//! - Real isolated `peer-native --stdio` E2E RPC & priority control lane test

#![forbid(unsafe_code)]

use std::{
    collections::HashMap,
    rc::Rc,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use nsh_core::{
    geometry::{Size, px},
    platform::Os,
    prelude::*,
};
use peer_desktop_nsh::{
    rpc::{
        ApprovalDecisionState, AttachmentKind, BotListItem, BotProfileSummary,
        ComposerAttachmentPayload, ConversationCard, ConversationMessage, ConversationRole,
        DecisionGateCardModel, DecisionGateOption, DecisionGateStatus, FailureCardModel,
        GitOverviewState, GitRepoSummary, GroupChatEventItem, GroupChatMeta, GroupChatView,
        GroupEventAuthorKind, GroupEventKind, GroupMentionSpan, InputPredictionCandidate,
        LiveTurnStreamState, ManagedWorktreeItem, NeedsYouBanner, PeerRpcClient, QuietStepItem,
        QuietStepStatus, QuoteReference, ReadConversationRequest, RuntimeBinding,
        RuntimeCatalogState, RuntimeEngineOption, RuntimeModelOption, ToolApprovalCardModel,
        WorkspaceAccessLevel, build_client_config, build_nsh_reverse_host_handler,
        validate_group_editor_input,
    },
    state::{
        CapturePopoverMode, ConversationThreadState, GroupThreadState, RuntimeSnapshot,
        ShellViewMode, apply_wave2_verification_fixture,
    },
    ui::{
        airspace::{OVERLAY_MENTION_PICKER, OVERLAY_RUNTIME_CAPSULE, OverlayAirspaceCoordinator},
        canvas::{
            ATTACK_MATRIX_SCRIPT, CanvasMessageKind, MAX_CANVAS_HTML_BYTES,
            build_inline_canvas_html, inline_canvas_card_rc, parse_canvas_message,
        },
        composer::{
            ComposerCallbacks, ComposerViewProps,
            attachments::{MAX_ATTACHMENT_BYTES, validate_attachment_size},
            bot_composer_view,
        },
        conversation::{
            BotConversationCallbacks, bot_conversation_view,
            cards::{CardCallbacks, conversation_cards_view, needs_you_bottom_bar},
            markdown::{contains_wide_markdown_blocks, sanitize_visible_prose},
            message_list::virtualized_message_list,
            reply_bubble::MessageRowCallbacks,
        },
        group::{
            group_thread::{GroupThreadCallbacks, group_thread_view},
            mention_picker::{extract_mention_query, filter_mention_candidates, insert_mention},
        },
        i18n::{Locale, UiStrings},
        mermaid::{MermaidRenderCache, build_mermaid_sandbox_html, inline_mermaid_card},
        shell::{ShellProps, peer_shell},
        theme::FrostTheme,
    },
};

fn desktop_config(root: nsh_core::element::Root, os: Os) -> nsh_engine::EngineConfig {
    let mut config = nsh_engine::EngineConfig::new(root);
    config.environment.os = os;
    config.viewport = Size::new(px(1280.0), px(860.0));
    config
}

fn fixture_message(id: String, role: ConversationRole, content: String) -> ConversationMessage {
    let mut message = ConversationMessage::default();
    message.id = id;
    message.role = role;
    message.content = content;
    message
}

fn build_synthetic_messages(count: usize) -> Vec<ConversationMessage> {
    (0..count)
        .map(|i| {
            let role = if i % 2 == 0 {
                ConversationRole::User
            } else {
                ConversationRole::Assistant
            };
            let mut message = fixture_message(
                format!("m-{i:05}"),
                role,
                format!("第 {i} 条消息：验证万级会话列表滚动与局部更新。"),
            );
            message.turn_id = Some(format!("t-{i:05}"));
            message.timestamp_label = format!("{:02}:{:02}", (i / 60) % 24, i % 60);
            message.time_divider = (i % 500 == 0).then(|| format!("时间分段 #{i}"));
            message
        })
        .collect()
}

fn noop_conversation_callbacks() -> BotConversationCallbacks {
    BotConversationCallbacks {
        on_send_message: Rc::new(|_| false),
        on_stop_response: Rc::new(|_| {}),
        on_load_older: Rc::new(|_| {}),
        on_open_matter: Rc::new(|_| {}),
        on_answer_decision: Rc::new(|_, _, _, _, _, _| {}),
        on_decide_approval: Rc::new(|_, _, _| {}),
        on_act_handoff: Rc::new(|_, _| {}),
        on_retry_delivery: Rc::new(|| {}),
        on_check_status: Rc::new(|| {}),
        on_retry_input: Rc::new(|_| {}),
        on_retry_turn: Rc::new(|_| {}),
        on_switch_runtime: Rc::new(|_, _| {}),
        on_set_access: Rc::new(|_| {}),
        on_set_git_base: Rc::new(|_, _| {}),
        on_request_prediction: Rc::new(|_| {}),
        on_cancel_prediction: Rc::new(|_| {}),
        on_open_link: Rc::new(|_| {}),
        on_expand_canvas: None,
    }
}

fn sample_bot(ws: &str, name: &str) -> BotListItem {
    BotListItem {
        workspace_id: ws.to_owned(),
        name: Some(name.to_owned()),
        profile: BotProfileSummary {
            display_name: name.to_owned(),
            role_summary: Some("核心研发助手".to_owned()),
            ..BotProfileSummary::default()
        },
        ..BotListItem::default()
    }
}

#[test]
fn conversation_stream_markdown_katex_code_and_high_priority_control_stop() {
    // 1. Verify high-priority stop methods route through LocalCoreClient's Control lane.
    assert!(
        peer_core_rpc::is_priority_control_method("project.bot.stopResponse"),
        "project.bot.stopResponse MUST ride the priority Control lane"
    );
    assert!(
        peer_core_rpc::is_priority_control_method("project.bot.cancelSession"),
        "project.bot.cancelSession MUST ride the priority Control lane"
    );

    // 2. Render live streaming conversation with Markdown + KaTeX + highlighted Rust code
    //    and click the circular Stop button (`停止回复`).
    static STOPPED_COUNT: AtomicUsize = AtomicUsize::new(0);
    STOPPED_COUNT.store(0, Ordering::SeqCst);

    #[component]
    fn StreamingRoot() -> impl IntoElement {
        let theme = signal(FrostTheme::Paper);
        let strings = UiStrings::for_locale(Locale::ZhCn);
        let bot = sample_bot("ws-stream", "Peer");
        let airspace = OverlayAirspaceCoordinator::new();
        let runtime_pop = signal(false);
        let live_md = "正在流式输出公式 $E = mc^2$ 与 Rust 代码：\n\n```rust\nfn stop() {}\n```";
        let thread = ConversationThreadState {
            logical_conversation_id: "conv-stream".to_owned(),
            read: peer_desktop_nsh::state::reads::Window::ready(),
            live_turn: Some(LiveTurnStreamState {
                reply_to: Vec::new(),
                telemetry: None,
                turn_id: "turn-live-9".to_owned(),
                conversation_id: "conv-stream".to_owned(),
                revision: 2,
                phase: "streaming".to_owned(),
                reply_text: live_md.to_owned(),
                received_placeholder_chars: 180,
                active_steps: Vec::new(),
                elapsed_label: Some("0.4s".to_owned()),
                finished: false,
            }),
            messages: vec![{
                let mut message = fixture_message(
                    "m-live-1".to_owned(),
                    ConversationRole::Assistant,
                    live_md.to_owned(),
                );
                message.turn_id = Some("turn-live-9".to_owned());
                message.streaming = true;
                message
            }]
            .into(),
            ..ConversationThreadState::default()
        };

        // Confirm wide-block detection & placeholder char fadeout while live text is non-empty.
        assert!(contains_wide_markdown_blocks(&thread.messages[0].content));
        assert_eq!(
            thread
                .live_turn
                .as_ref()
                .and_then(LiveTurnStreamState::visible_placeholder_chars),
            None,
            "placeholder char counter must automatically fade out once live streaming text arrives"
        );

        let mut cbs = noop_conversation_callbacks();
        cbs.on_stop_response = Rc::new(|tid| {
            assert_eq!(tid.as_deref(), Some("turn-live-9"));
            STOPPED_COUNT.fetch_add(1, Ordering::SeqCst);
        });

        bot_conversation_view(
            theme,
            strings,
            &bot,
            &thread,
            RuntimeCatalogState::default(),
            WorkspaceAccessLevel::FullAccess,
            None,
            None,
            false,
            runtime_pop,
            airspace,
            cbs,
        )
    }

    let root = nsh_testing::windowed_root::<StreamingRoot>();
    let mut app =
        nsh_testing::Headless::start(desktop_config(root, Os::MacOs)).expect("start headless");
    app.first_render().expect("first render");
    app.wait_for("停止回复")
        .expect("stop CTA visible while generating");
    assert!(
        !app.shows("已接收 180 字"),
        "placeholder char count MUST NOT be shown once real streamed text is present"
    );

    app.press("停止回复")
        .expect("press high-priority stop button");
    assert_eq!(
        STOPPED_COUNT.load(Ordering::SeqCst),
        1,
        "Stop CTA must immediately trigger high-priority control stop"
    );
}

#[test]
fn quiet_rail_opens_inspector_zero_english_enums_and_streaming_char_counter_fadeout() {
    // Verify placeholder char counter state transitions cleanly.
    let mut live = LiveTurnStreamState {
        turn_id: "t-fade".to_owned(),
        reply_text: String::new(),
        received_placeholder_chars: 64,
        finished: false,
        ..LiveTurnStreamState::default()
    };
    assert_eq!(live.visible_placeholder_chars(), Some(64));
    live.reply_text.push_str("正文已到达");
    assert_eq!(live.visible_placeholder_chars(), None);

    // Verify prose sanitizer removes internal terms and raw English status enums.
    let cleaned = sanitize_visible_prose("状态 WAITING_FOR_USER 来自 Peer 内置引擎 AWAITING_OWNER");
    assert!(!cleaned.contains("WAITING_FOR_USER"));
    assert!(!cleaned.contains("AWAITING_OWNER"));
    assert!(!cleaned.contains("Peer 内置引擎"));
    assert!(cleaned.contains("Peer Core"));

    #[component]
    fn QuietRailRoot() -> impl IntoElement {
        let thread = ConversationThreadState {
            read: peer_desktop_nsh::state::reads::Window::ready(),
            live_turn: Some(LiveTurnStreamState {
                telemetry: None,
                turn_id: "t-wait".to_owned(),
                reply_text: String::new(),
                received_placeholder_chars: 42,
                finished: false,
                ..LiveTurnStreamState::default()
            }),
            messages: vec![{
                let mut message = fixture_message(
                    "m-q1".to_owned(),
                    ConversationRole::Assistant,
                    String::new(),
                );
                message.streaming = true;
                message.quiet_steps = vec![
                    QuietStepItem {
                        trace: Default::default(),
                        id: "q-1".to_owned(),
                        tool_name: "读取工作区基线".to_owned(),
                        args_summary: "git.overview".to_owned(),
                        result_summary: "基线 v0.2.0-rc1-train".to_owned(),
                        status: QuietStepStatus::Done,
                        duration_ms: Some(38),
                    },
                    QuietStepItem {
                        trace: Default::default(),
                        id: "q-2".to_owned(),
                        tool_name: "校验离线沙箱边界".to_owned(),
                        args_summary: "CSP nonce".to_owned(),
                        result_summary: "8/8 全部拦截".to_owned(),
                        status: QuietStepStatus::Failed,
                        duration_ms: Some(95),
                    },
                ];
                message.quiet_elapsed_label = Some("0.1s".to_owned());
                message
            }]
            .into(),
            ..ConversationThreadState::default()
        };

        // The process inspector belongs to the shell's shared right column.
        peer_shell(ShellProps {
            initial_theme: FrostTheme::Paper,
            initial_snapshot: Some({
                let mut snap = RuntimeSnapshot::default();
                snap.ready = true;
                snap.connected = true;
                snap.locale = "zh-CN".into();
                snap.bots = vec![sample_bot("ws-quiet", "Peer")];
                snap.conversations = [("ws-quiet".into(), thread)].into_iter().collect();
                snap
            }),
            initial_view_mode: ShellViewMode::Main,
            initial_work_panel_open: false,
            subscribe_bridge: false,
            ..ShellProps::default()
        })
    }

    let root = nsh_testing::windowed_root::<QuietRailRoot>();
    let mut app =
        nsh_testing::Headless::start(desktop_config(root, Os::MacOs)).expect("start headless");
    app.first_render().expect("first render");
    app.wait_for("2 步 · 0.1s · 1 处异常")
        .expect("collapsed quiet rail rendered");
    assert!(app.shows("正在处理…"));
    assert!(
        app.shows("已接收 42 字"),
        "placeholder char count displays before live text starts streaming"
    );
    assert!(
        app.shows("查看过程记录") && !app.shows("git.overview") && !app.shows("CSP nonce"),
        "the chat must contain only the trigger"
    );
    app.wait_for_gone("id:boot-overlay", std::time::Duration::from_secs(4))
        .expect("startup overlay released the controls");
    app.press("id:inspect-m-q1").unwrap();
    app.wait_for("id:process-panel").unwrap();
    app.wait_for("git.overview").unwrap();
    assert!(app.shows("CSP nonce"));
    assert!(app.shows("38ms") && app.shows("95ms"));
    app.press("id:process-step-1").unwrap();
    app.wait_for("8/8 全部拦截").unwrap();
    app.press("关闭过程记录").unwrap();
    app.wait_for_gone("id:process-panel", Duration::from_secs(1))
        .unwrap();
    assert!(!app.shows("git.overview") && !app.shows("CSP nonce"));
}

#[test]
fn virtualized_10k_message_list_maintains_o1_work_counts_and_prepend_anchor() {
    #[component]
    fn TenKListRoot() -> impl IntoElement {
        let theme = signal(FrostTheme::Paper);
        let strings = UiStrings::for_locale(Locale::ZhCn);
        let messages = signal(peer_desktop_nsh::state::History::from(
            build_synthetic_messages(10_000),
        ));
        let has_older = signal(true);
        let placeholder = signal(Option::<usize>::None);
        let highlighted = signal(Option::<String>::None);
        let list_ref = element_ref();
        let airspace = OverlayAirspaceCoordinator::new();

        let row_cbs = MessageRowCallbacks {
            on_retry_delivery: Rc::new(|| {}),
            on_check_status: Rc::new(|| {}),
            on_retry_input: Rc::new(|_| {}),
            on_quote: Rc::new(|_| {}),
            on_jump_message: Rc::new(|_| {}),
            on_open_link: Rc::new(|_| {}),
            on_expand_canvas: None,
            cards: CardCallbacks {
                on_open_matter: Rc::new(|_| {}),
                on_answer_decision: Rc::new(|_, _, _, _, _, _| {}),
                on_decide_approval: Rc::new(|_, _, _| {}),
                on_act_handoff: Rc::new(|_, _| {}),
                on_retry_turn: Rc::new(|_| {}),
            },
        };

        let on_prepend = Rc::new(move || {
            messages.update(|rows| {
                let mut older: Vec<ConversationMessage> = (0..25)
                    .map(|k| {
                        fixture_message(
                            format!("older-{k:02}"),
                            ConversationRole::User,
                            format!("更早历史记录 #{k}"),
                        )
                    })
                    .collect();
                older.append(&mut rows.take_rows());
                rows.replace(older);
            });
            has_older.set(false);
        });

        let append_delta = move || {
            messages.update(|rows| {
                if let Some(last) = rows.iter_mut().next_back() {
                    last.content.push_str(" [增量追加]");
                }
            });
        };

        view()
            .flex_1()
            .w_full()
            .flex_col()
            .child(
                view()
                    .flex_row()
                    .gap(px(8.0))
                    .child(
                        view()
                            .on_press(move || on_prepend())
                            .label("触发分页加载更早消息")
                            .child(text("触发分页加载更早消息")),
                    )
                    .child(
                        view()
                            .on_press(append_delta)
                            .label("触发单条增量流式更新")
                            .child(text("触发单条增量流式更新")),
                    ),
            )
            .child(virtualized_message_list(
                theme,
                "fixture".into(),
                strings,
                "Peer".to_owned(),
                messages,
                computed(|| false),
                computed(|| (Some("peer".to_owned()), None)),
                has_older,
                placeholder,
                highlighted,
                list_ref,
                airspace,
                Rc::new(|| {}),
                Rc::new(|| {}),
                row_cbs,
            ))
    }

    let root = nsh_testing::windowed_root::<TenKListRoot>();
    let mut app =
        nsh_testing::Headless::start(desktop_config(root, Os::MacOs)).expect("start headless");
    app.first_render().expect("first render 10k rows");
    let last_msg = "第 9999 条消息：验证万级会话列表滚动与局部更新。";
    let last_msg_appended = "第 9999 条消息：验证万级会话列表滚动与局部更新。 [增量追加]";

    app.wait_for(last_msg).expect("bottom of 10k list mounted");

    let initial = app.work_counts().expect("initial work_counts");
    assert!(
        initial.list_binds < 200,
        "10,000-row virtualized list MUST bind only viewport + overscan rows, got list_binds={}",
        initial.list_binds
    );

    // Prepend 25 older messages at index 0 -> anchor remains at bottom (row 9999 still visible).
    app.press("触发分页加载更早消息")
        .expect("prepend older page");
    let after_prepend = app.work_counts().expect("after prepend work_counts");
    assert!(
        app.shows(last_msg),
        "prepending older page must preserve bottom reading anchor without jumping"
    );
    let prepend_binds = after_prepend.list_binds.saturating_sub(initial.list_binds);
    assert!(
        prepend_binds < 200,
        "prepend must stay windowed rather than re-binding 10k rows, got prepend_binds={prepend_binds}"
    );

    // Incremental single-message streaming append -> verify O(1) bounded work_counts delta!
    let before_stream = app.work_counts().expect("before stream work_counts");
    app.press("触发单条增量流式更新")
        .expect("single-row incremental stream update");
    app.wait_for(last_msg_appended)
        .expect("streamed delta rendered");
    let after_stream = app.work_counts().expect("after stream work_counts");

    let delta_binds = after_stream
        .list_binds
        .saturating_sub(before_stream.list_binds);
    let delta_mounts = after_stream
        .mount_items
        .saturating_sub(before_stream.mount_items);
    let delta_layouts = after_stream.layouts.saturating_sub(before_stream.layouts);
    let delta_ops = after_stream.ops.saturating_sub(before_stream.ops);

    println!(
        "10k_virtual_list_metrics: initial_list_binds={} prepend_binds={} stream_delta_binds={} stream_delta_mounts={} stream_delta_layouts={} stream_delta_ops={}",
        initial.list_binds, prepend_binds, delta_binds, delta_mounts, delta_layouts, delta_ops
    );

    assert!(
        delta_binds <= 20,
        "single-row stream append must be O(1) binds (<=20), got {delta_binds}"
    );
    assert!(
        delta_mounts <= 300,
        "single-row stream append must be O(1) mount_items (<=300), got {delta_mounts}"
    );
    assert!(
        delta_layouts <= 500,
        "single-row stream append must be O(1) layouts (<=500), got {delta_layouts}"
    );
}

#[test]
fn structured_cards_decision_gate_approval_failure_and_needs_you_bar() {
    static ANSWERED: AtomicUsize = AtomicUsize::new(0);
    static APPROVED: AtomicUsize = AtomicUsize::new(0);
    static RETRIED: AtomicUsize = AtomicUsize::new(0);
    static OPENED_MATTER: AtomicUsize = AtomicUsize::new(0);

    ANSWERED.store(0, Ordering::SeqCst);
    APPROVED.store(0, Ordering::SeqCst);
    RETRIED.store(0, Ordering::SeqCst);
    OPENED_MATTER.store(0, Ordering::SeqCst);

    #[component]
    fn CardsRoot() -> impl IntoElement {
        let theme = signal(FrostTheme::Paper);
        let strings = UiStrings::for_locale(Locale::ZhCn);
        let cards_sig = signal(vec![
            ConversationCard::DecisionGate(DecisionGateCardModel {
                binding: "rendered-v1".into(),
                number: 1,
                created_at: String::new(),
                source_turn: None,
                gate_id: "g-1".to_owned(),
                matter_id: "m-1".to_owned(),
                question_id: "q-1".to_owned(),
                prompt: "发布前是否开启离线缓存？".to_owned(),
                context_md: Some("双键缓存显著降低切页开销。".to_owned()),
                options: vec![
                    DecisionGateOption {
                        id: "opt-yes".to_owned(),
                        label: "启用双键缓存".to_owned(),
                        recommended: true,
                    },
                    DecisionGateOption {
                        id: "opt-no".to_owned(),
                        label: "仅展示源码".to_owned(),
                        recommended: false,
                    },
                ],
                allow_free_text: true,
                status: DecisionGateStatus::Open,
                answered_summary: None,
                answered_time: None,
                selected_option_id: None,
                rejected: false,
            }),
            ConversationCard::ToolApproval(ToolApprovalCardModel {
                approval_id: "apr-1".to_owned(),
                is_obligation: false,
                action_title: "运行仓库静态检查脚本".to_owned(),
                target_summary: "apps/desktop-nsh/lab/check-nsh-ui-conventions.py".to_owned(),
                capability_id: "shell.exec".to_owned(),
                state: ApprovalDecisionState::Pending,
            }),
            ConversationCard::Failure(FailureCardModel {
                turn_id: "t-err".to_owned(),
                friendly_message: "上游模型服务响应超时，可原地重试。".to_owned(),
                stage_label: "stream_response".to_owned(),
                cause_code: "UPSTREAM_TIMEOUT".to_owned(),
                diagnostic_id: "diag-7788".to_owned(),
                duration_label: Some("4.2s".to_owned()),
                retryable: true,
            }),
        ]);

        let banner = NeedsYouBanner {
            matter_id: "m-1".to_owned(),
            action_id: "decision:m-1:g-1:q-1".to_owned(),
            summary: "离线缓存拍板等待确认".to_owned(),
            focus_decision: true,
        };

        let cbs = CardCallbacks {
            on_open_matter: Rc::new(|mid| {
                assert_eq!(mid, "m-1");
                OPENED_MATTER.fetch_add(1, Ordering::SeqCst);
            }),
            on_answer_decision: Rc::new(move |_mid, gid, _qid, opt, _txt, binding| {
                assert_eq!(gid, "g-1");
                assert_eq!(opt.as_deref(), Some("opt-yes"));
                ANSWERED.fetch_add(1, Ordering::SeqCst);
                cards_sig.update(|list| {
                    for c in list.iter_mut() {
                        if let ConversationCard::DecisionGate(g) = c
                            && g.gate_id == gid
                        {
                            g.status = DecisionGateStatus::Answered;
                            assert_eq!(binding, g.binding);
                            g.answered_summary = g
                                .options
                                .iter()
                                .find(|o| Some(&o.id) == opt.as_ref())
                                .map(|o| o.label.clone());
                            g.answered_time = Some("10:05".to_owned());
                        }
                    }
                });
            }),
            on_decide_approval: Rc::new(move |aid, _ob, dec| {
                assert_eq!(aid, "apr-1");
                assert_eq!(dec, "allow_once");
                APPROVED.fetch_add(1, Ordering::SeqCst);
                cards_sig.update(|list| {
                    for c in list.iter_mut() {
                        if let ConversationCard::ToolApproval(a) = c
                            && a.approval_id == aid
                        {
                            a.state = ApprovalDecisionState::ApprovedOnce;
                        }
                    }
                });
            }),
            on_act_handoff: Rc::new(|_, _| {}),
            on_retry_turn: Rc::new(|tid| {
                assert_eq!(tid, "t-err");
                RETRIED.fetch_add(1, Ordering::SeqCst);
            }),
        };

        let cbs_list = cbs.clone();
        view()
            .flex_1()
            .p(px(16.0))
            .flex_col()
            .gap(px(10.0))
            .child(dynamic(move || {
                let list = cards_sig.get();
                conversation_cards_view(theme, strings, &list, &cbs_list)
            }))
            .child(needs_you_bottom_bar(
                theme,
                strings,
                &banner,
                Rc::new(|row| {
                    assert_eq!(row, "decision:m-1:g-1:q-1");
                    OPENED_MATTER.fetch_add(1, Ordering::SeqCst);
                }),
            ))
    }

    let root = nsh_testing::windowed_root::<CardsRoot>();
    let mut app =
        nsh_testing::Headless::start(desktop_config(root, Os::MacOs)).expect("start headless");
    app.first_render().expect("first render");

    // 1. Decision Gate option click -> collapses into single-line `已拍板` bar.
    app.wait_for("需要你拍板 · #1")
        .expect("numbered decision gate rendered");
    app.press("启用双键缓存").expect("click recommended option");
    app.wait_for("已拍板 · 10:05 · 启用双键缓存")
        .expect("decision gate collapsed to answered compact bar");
    assert_eq!(ANSWERED.load(Ordering::SeqCst), 1);

    // 2. Direct Tool Approval -> transitions cleanly to `已批准`.
    app.press("仅本次允许").expect("approve tool once");
    app.wait_for("运行仓库静态检查脚本 · 已批准")
        .expect("approval resolved");
    assert_eq!(APPROVED.load(Ordering::SeqCst), 1);

    // 3. A timeout is ambiguous. Expose diagnostics but never dispatch a retry.
    assert!(!app.shows("diag-7788"), "diagnostics collapsed by default");
    app.press("查看详情").expect("expand diagnostics");
    app.wait_for("复制诊断信息").expect("safe details shown");
    assert!(!app.shows("diag-7788") && !app.shows("UPSTREAM_TIMEOUT") && !app.shows("诊断编号"));
    app.press("复制诊断信息").expect("copy diagnostic");
    assert_eq!(
        app.screen().clipboard(),
        Some("causeCode=upstream_timeout\ndiagnosticId=diag-7788")
    );
    assert!(!app.shows("重试"));
    assert!(app.press("重试").is_err());
    assert_eq!(RETRIED.load(Ordering::SeqCst), 0);

    // The reminder locates the exact rendered decision row.
    app.press("去拍板").expect("locate decision");
    assert_eq!(OPENED_MATTER.load(Ordering::SeqCst), 1);
}

#[test]
fn canvas_and_mermaid_offline_sandbox_airspace_occlusion_and_attack_matrix() {
    // 1. Verify attack matrix probes & strict message schema + 512 KiB budget + 128-bit nonces.
    for probe in [
        "fetchDenied",
        "imageDenied",
        "popupDenied",
        "link.download",
        "navigationDenied",
        "window.open",
        "\"extra\":true",
    ] {
        assert!(
            ATTACK_MATRIX_SCRIPT.contains(probe),
            "attacks.js must probe {probe}"
        );
    }
    assert_eq!(
        parse_canvas_message(r#"{"kind":"downloadDenied"}"#),
        Some(CanvasMessageKind::DownloadDenied)
    );
    assert_eq!(
        parse_canvas_message(r#"{"kind":"navigationDenied"}"#),
        Some(CanvasMessageKind::NavigationDenied)
    );
    assert!(parse_canvas_message(r#"{"kind":"ready","extra":1}"#).is_none());
    assert!(
        parse_canvas_message(&format!(
            "{{\"kind\":\"ready\",\"pad\":\"{}\"}}",
            "x".repeat(140)
        ))
        .is_none()
    );

    let oversize = "a".repeat(MAX_CANVAS_HTML_BYTES + 1);
    assert!(build_inline_canvas_html(&oversize, false).is_err());

    let c1 = build_inline_canvas_html("<div>ok</div>", false).expect("c1");
    let c2 = build_inline_canvas_html("<div>ok</div>", true).expect("c2");
    assert_ne!(c1, c2);
    assert!(c1.contains("default-src 'none'"));

    let mut cache = MermaidRenderCache::default();
    let m1 = cache
        .get_or_render("flowchart LR\nA[输入] --> B[本地核心]", FrostTheme::Paper)
        .expect("m1");
    let m2 = cache
        .get_or_render("flowchart LR\nA[输入] --> B[本地核心]", FrostTheme::Paper)
        .expect("m2");
    assert_eq!(m1, m2);
    assert_eq!(cache.hits, 1);
    let m_html = build_mermaid_sandbox_html("flowchart LR\nA --> B", FrostTheme::Obsidian)
        .expect("mermaid sandbox html");
    assert!(m_html.contains("default-src 'none'"));

    // 2. Verify Airspace coordinator suspends inline Canvas & Mermaid previews whenever
    //    ANY native popover opens, and restores them immediately upon closing.
    #[component]
    fn AirspaceRoot() -> impl IntoElement {
        let theme = signal(FrostTheme::Paper);
        let strings = UiStrings::for_locale(Locale::ZhCn);
        let airspace = OverlayAirspaceCoordinator::new();

        view()
            .flex_1()
            .p(px(16.0))
            .flex_col()
            .gap(px(10.0))
            .child(
                view()
                    .flex_row()
                    .gap(px(8.0))
                    .child(
                        view()
                            .on_press(move || airspace.set_open(OVERLAY_RUNTIME_CAPSULE, true))
                            .label("打开浮层")
                            .child(text("打开浮层")),
                    )
                    .child(
                        view()
                            .on_press(move || airspace.set_open(OVERLAY_RUNTIME_CAPSULE, false))
                            .label("关闭浮层")
                            .child(text("关闭浮层")),
                    ),
            )
            .child(inline_canvas_card_rc(
                theme,
                strings,
                "示例 HTML".to_owned(),
                None,
                "<div>offline</div>".to_owned(),
                false,
                true,
                airspace,
                None,
            ))
            .child(inline_mermaid_card(
                theme,
                strings,
                "flowchart LR\nA[发起] --> B[核验]".to_owned(),
                true,
                airspace,
            ))
    }

    let root = nsh_testing::windowed_root::<AirspaceRoot>();
    let mut app =
        nsh_testing::Headless::start(desktop_config(root, Os::Windows)).expect("start headless");
    app.first_render().expect("first render");
    assert!(
        !app.shows("浮层展开中 · 隔离预览已临时挂起"),
        "preview active while no popover is open"
    );

    app.press("打开浮层").expect("open popover");
    app.wait_for("浮层展开中 · 隔离预览已临时挂起")
        .expect("Airspace MUST suspend inline WebViews when native popover opens");

    app.press("关闭浮层").expect("close popover");
    assert!(
        !app.shows("浮层展开中 · 隔离预览已临时挂起"),
        "preview resumes immediately after native popover closes"
    );
}

#[test]
fn composer_dynamic_runtime_switch_narrow_layout_attachments_quote_and_prediction() {
    static LOCATED: Mutex<Option<String>> = Mutex::new(None);
    assert!(validate_attachment_size(MAX_ATTACHMENT_BYTES));
    assert!(!validate_attachment_size(MAX_ATTACHMENT_BYTES + 1));

    #[component]
    fn ComposerRoot() -> impl IntoElement {
        let theme = signal(FrostTheme::Paper);
        let strings = UiStrings::for_locale(Locale::ZhCn);
        let draft = signal("请帮我分析".to_owned());
        let quote = signal(Some(QuoteReference {
            message_id: "m-1".to_owned(),
            sender_name: "Peer".to_owned(),
            excerpt: "上一条引用内容".to_owned(),
        }));
        let attachments = signal(vec![ComposerAttachmentPayload {
            text: None,
            blob_digest: None,
            draft_blob_digest: None,
            id: "a-1".to_owned(),
            name: "trace.json".to_owned(),
            mime_type: "application/json".to_owned(),
            size_bytes: 4096.into(),
            kind: AttachmentKind::File,
            local_path: None,
            data_url: None,
        }]);
        let runtime_popover_open = signal(false);
        let airspace = OverlayAirspaceCoordinator::new();

        // Completely dynamic catalog proving ZERO hardcoded model or effort lists.
        let catalog = RuntimeCatalogState {
            roster_instances: None,
            loaded: true,
            engines: vec![
                RuntimeEngineOption {
                    diagnostic: None,
                    id: "peer".to_owned(),
                    kind: "peer".to_owned(),
                    display_name: "Peer Core".to_owned(),
                    instance_id: None,
                    acp_product_id: None,
                    admitted: true,
                    supported_efforts: vec!["low".to_owned(), "high".to_owned()],
                    models: vec![RuntimeModelOption {
                        supports_fast_mode: false,
                        id: "dyn-core-v9".to_owned(),
                        entry_id: None,
                        label: "Dynamic Core v9".to_owned(),
                        provider_label: Some("Peer Core".to_owned()),
                        model_slug: Some("dyn-core-v9".to_owned()),
                        supported_efforts: vec!["low".to_owned(), "high".to_owned()],
                        default_effort: Some("low".to_owned()),
                        is_default: true,
                    }],
                },
                RuntimeEngineOption {
                    diagnostic: None,
                    id: "codex".to_owned(),
                    kind: "codex".to_owned(),
                    display_name: "Codex".to_owned(),
                    instance_id: Some("codex-local".to_owned()),
                    acp_product_id: None,
                    admitted: true,
                    supported_efforts: vec![
                        "medium".to_owned(),
                        "xhigh".to_owned(),
                        "max".to_owned(),
                    ],
                    models: vec![RuntimeModelOption {
                        supports_fast_mode: false,
                        id: "dyn-codex-ultra".to_owned(),
                        entry_id: None,
                        label: "Dynamic Codex Ultra".to_owned(),
                        provider_label: Some("Codex".to_owned()),
                        model_slug: Some("dyn-codex-ultra".to_owned()),
                        supported_efforts: vec![
                            "medium".to_owned(),
                            "xhigh".to_owned(),
                            "max".to_owned(),
                        ],
                        default_effort: Some("medium".to_owned()),
                        is_default: true,
                    }],
                },
            ],
        };

        let mut default_bases = HashMap::new();
        default_bases.insert("peer".to_owned(), "PeerAgent/v0.2.0-rc1-train".to_owned());
        let git = GitOverviewState {
            mode: "git".to_owned(),
            repos: vec![GitRepoSummary {
                repo_key: "peer".to_owned(),
                name: "Peer-Agent".to_owned(),
                head_ref: Some("feat/wave2".to_owned()),
                default_base: Some("PeerAgent/v0.2.0-rc1-train".to_owned()),
                dirty: false,
            }],
            default_bases,
            candidate_branches: vec!["PeerAgent/v0.2.0-rc1-train".to_owned(), "main".to_owned()],
            managed_worktrees: vec![ManagedWorktreeItem {
                id: "wt-1".to_owned(),
                branch: "feat/wave2".to_owned(),
                repo_name: "Peer-Agent".to_owned(),
                task_title: Some("Wave 2".to_owned()),
                active: true,
            }],
        };

        let pred = Some(InputPredictionCandidate {
            request_id: "p-1".to_owned(),
            kind: "continuation".to_owned(),
            text: "这一段并发锁的边界".to_owned(),
            draft_version: 0,
        });

        let active_binding = signal(Some(RuntimeBinding {
            kind: "peer".to_owned(),
            model: Some("dyn-core-v9".to_owned()),
            effort: Some("low".to_owned()),
            ..RuntimeBinding::default()
        }));

        view().flex_1().p(px(16.0)).child(dynamic(move || {
            let cur_bind = active_binding.get();
            bot_composer_view(ComposerViewProps {
                theme,
                strings,
                workspace_id: "ws-comp".to_owned(),
                conversation_id: "conv-comp".to_owned(),
                bot_name: "Peer".to_owned(),
                draft,
                quote,
                attachments,
                prediction_from_core: pred.clone(),
                generating: signal(false),
                editor: element_ref(),
                narrow_three_pane: true,
                access_level: WorkspaceAccessLevel::FullAccess,
                git_overview: Some(git.clone()),
                runtime_catalog: catalog.clone(),
                active_runtime: cur_bind,
                runtime_popover_open,
                airspace,
                callbacks: ComposerCallbacks {
                    on_send: Rc::new(|_| false),
                    on_stop: Rc::new(|| {}),
                    on_locate_quote: Rc::new(|id| *LOCATED.lock().unwrap() = Some(id)),
                    on_switch_runtime: Rc::new(move |b, _| {
                        active_binding.set(Some(b));
                    }),
                    on_set_access: Rc::new(|_| {}),
                    on_set_git_base: Rc::new(|_, _| {}),
                    on_request_prediction: Rc::new(|_| {}),
                    on_cancel_prediction: Rc::new(|_| {}),
                },
            })
        }))
    }

    let root = nsh_testing::windowed_root::<ComposerRoot>();
    let mut app =
        nsh_testing::Headless::start(desktop_config(root, Os::MacOs)).expect("start headless");
    app.first_render().expect("first render");

    // Quote chip, attachment chip, ghost prediction hint, and dynamic model capsule all visible.
    app.wait_for("id:composer-quote")
        .expect("quote chip rendered");
    assert!(app.shows("正在回复") && app.shows("Peer") && app.shows("上一条引用内容"));
    app.press("定位引用来源").expect("locate quote");
    assert_eq!(LOCATED.lock().unwrap().take().as_deref(), Some("m-1"));
    assert!(app.shows("上一条引用内容"));
    assert!(app.shows("trace.json"), "attachment chip rendered");
    assert!(app.shows("Dynamic Core v9"), "dynamic model label rendered");
    assert!(
        app.shows("这一段并发锁的边界"),
        "ADR 115 ghost prediction rendered"
    );

    // Open unified runtime+model+effort popover and switch in-place (zero lock icon / split popup).
    app.press("Dynamic Core v9 · 低")
        .expect("open unified runtime capsule popover");
    app.wait_for("Codex").expect("external engine listed");
    app.press("Codex").expect("select external engine Codex");
    app.wait_for("Dynamic Codex Ultra")
        .expect("dynamic external engine models shown");
    app.press("Dynamic Codex Ultra")
        .expect("in-place switch to dynamic Codex model");
    app.wait_for("Dynamic Codex Ultra")
        .expect("capsule updated in-place to Dynamic Codex Ultra");

    assert!(app.shows("执行引擎"));
    for effort in ["极高", "最高"] {
        app.press(effort).unwrap();
        app.wait_for(&format!("Dynamic Codex Ultra · {effort}"))
            .unwrap();
        assert!(
            app.shows(&format!("· {effort}")),
            "selected effort must appear on the resting trigger"
        );
    }
    app.press_key("Escape").unwrap();
    assert!(!app.shows("执行引擎"));
    // Remove quote chip cleanly.
    app.press("移除引用").expect("remove quote chip");
    assert!(!app.shows("上一条引用内容") && !app.shows("正在回复"));
    assert!(!app.screen().matches("id:composer-quote").unwrap());
    assert!(app.shows("trace.json"));
}

#[test]
fn composer_cjk_ime_composition_guard_blocks_enter_during_preedit_in_headless() {
    static SENT_TEXTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
    if let Ok(mut guard) = SENT_TEXTS.lock() {
        guard.clear();
    }

    #[component]
    fn ImeComposerRoot() -> impl IntoElement {
        let theme = signal(FrostTheme::Paper);
        let strings = UiStrings::for_locale(Locale::ZhCn);
        let draft = signal(String::new());
        let quote = signal(None);
        let attachments = signal(Vec::new());
        let runtime_pop = signal(false);
        let airspace = OverlayAirspaceCoordinator::new();

        bot_composer_view(ComposerViewProps {
            theme,
            strings,
            workspace_id: "ws-ime".to_owned(),
            conversation_id: "conv-ime".to_owned(),
            bot_name: "Peer".to_owned(),
            draft,
            quote,
            attachments,
            prediction_from_core: None,
            generating: signal(false),
            editor: element_ref(),
            narrow_three_pane: false,
            access_level: WorkspaceAccessLevel::FullAccess,
            git_overview: None,
            runtime_catalog: RuntimeCatalogState::default(),
            active_runtime: None,
            runtime_popover_open: runtime_pop,
            airspace,
            callbacks: ComposerCallbacks {
                // Observe the editor at the callback. The paired shell test
                // proof744_ime_command_preserves_text checks the private payload.
                on_send: Rc::new(move |_| {
                    SENT_TEXTS.lock().unwrap().push(draft.get_untracked());
                    true
                }),
                on_stop: Rc::new(|| {}),
                on_locate_quote: Rc::new(|_| {}),
                on_switch_runtime: Rc::new(|_, _| {}),
                on_set_access: Rc::new(|_| {}),
                on_set_git_base: Rc::new(|_, _| {}),
                on_request_prediction: Rc::new(|_| {}),
                on_cancel_prediction: Rc::new(|_| {}),
            },
        })
    }

    let root = nsh_testing::windowed_root::<ImeComposerRoot>();
    let mut app =
        nsh_testing::Headless::start(desktop_config(root, Os::MacOs)).expect("start headless");
    app.first_render().expect("first render");

    let sel = "给 Peer 发消息，Enter 发送，Shift+Enter 换行…";
    // Headless commits the current marked text on Return. Supply the IME's selected candidate.
    app.compose(sel, "nihao").expect("start CJK IME preedit");
    app.compose(sel, "你好").expect("select CJK candidate");
    app.submit(sel)
        .expect("Enter during/ending IME composition");
    let count_during_ime = SENT_TEXTS.lock().map(|g| g.len()).unwrap_or(99);
    assert_eq!(
        count_during_ime, 0,
        "Enter during or immediately ending CJK IME composition MUST NEVER submit"
    );

    assert_eq!(app.screen().input_text(sel).unwrap(), Some("你好"));
    // Wait past the NSTextInputClient post-composition guard, then type the suffix.
    std::thread::sleep(Duration::from_millis(80));
    app.type_text(sel, "，验证 IME 护栏")
        .expect("append to committed CJK text");
    app.submit(sel).expect("intentional Enter submits");

    let sent = SENT_TEXTS.lock().map(|g| g.clone()).unwrap_or_default();
    assert_eq!(
        sent,
        vec!["你好，验证 IME 护栏".to_owned()],
        "Intentional Enter after IME composition ends must submit cleanly"
    );
}

#[test]
fn group_chat_thread_mention_picker_airspace_and_editor_2_to_6_validation() {
    // 1. Verify 2..=6 member bounds.
    assert!(validate_group_editor_input("空群", &[]).is_err());
    assert!(validate_group_editor_input("单人群", &["b1".into()]).is_err());
    assert!(validate_group_editor_input("双人群", &["b1".into(), "b2".into()]).is_ok());
    let six: Vec<String> = (1..=6).map(|i| format!("b{i}")).collect();
    assert!(validate_group_editor_input("六人群", &six).is_ok());
    let seven: Vec<String> = (1..=7).map(|i| format!("b{i}")).collect();
    assert!(validate_group_editor_input("七人群", &seven).is_err());

    // 2. Verify `@mention` query + insert + Airspace integration in Headless.
    static SENT_GROUP_MENTIONS: AtomicUsize = AtomicUsize::new(0);
    SENT_GROUP_MENTIONS.store(0, Ordering::SeqCst);

    #[component]
    fn GroupRoot() -> impl IntoElement {
        let theme = signal(FrostTheme::Paper);
        let strings = UiStrings::for_locale(Locale::ZhCn);
        let b1 = sample_bot("ws-peer", "Peer Core 架构师");
        let b2 = sample_bot("ws-visual", "视觉巡检师");
        let group = GroupChatView {
            meta: GroupChatMeta {
                id: "grp-test".to_owned(),
                title: "冲刺协作群".to_owned(),
                description: Some("多 Bot 协作验收".to_owned()),
                member_bot_ids: vec!["ws-peer".to_owned(), "ws-visual".to_owned()],
                coordinator_bot_id: Some("ws-peer".to_owned()),
                revision: 1,
                ..GroupChatMeta::default()
            },
            ..GroupChatView::default()
        };
        let thread = GroupThreadState {
            read: peer_desktop_nsh::state::reads::Window::ready(),
            latest_seq: 1,
            events: vec![GroupChatEventItem {
                group_id: "grp-test".to_owned(),
                seq: 1,
                event_id: "ge-1".to_owned(),
                author_kind: GroupEventAuthorKind::Bot,
                author_bot_id: Some("ws-peer".to_owned()),
                at: "10:00".to_owned(),
                kind: GroupEventKind::BotMessage,
                text: "大家好，请核验群聊流式回复与提及菜单。".to_owned(),
                ..GroupChatEventItem::default()
            }]
            .into(),
            ..GroupThreadState::default()
        };
        let airspace = OverlayAirspaceCoordinator::new();

        // Also assert pure mention helpers inline.
        let members = vec![&b1, &b2];
        let q = extract_mention_query("请 @视觉").expect("query");
        let filtered = filter_mention_candidates(&members, &q.query);
        assert_eq!(filtered.len(), 1);
        let (next, span) = insert_mention("请 @视觉", &q, filtered[0]);
        assert_eq!(next, "请 @视觉巡检师 ");
        assert_eq!(span.bot_id, "ws-visual");

        view()
            .flex_1()
            .flex_col()
            .child(dynamic(move || {
                text(if airspace.is_slot_open(OVERLAY_MENTION_PICKER) {
                    "MENTION_AIRSPACE_ACTIVE"
                } else {
                    "MENTION_AIRSPACE_IDLE"
                })
            }))
            .child(group_thread_view(
                theme,
                strings,
                &group,
                &thread,
                &[b1, b2],
                &HashMap::new(),
                false,
                airspace,
                GroupThreadCallbacks {
                    on_send_message: Rc::new(|txt, spans: Vec<GroupMentionSpan>, _| {
                        if txt.contains("@视觉巡检师") && !spans.is_empty() {
                            SENT_GROUP_MENTIONS.fetch_add(1, Ordering::SeqCst);
                        }
                    }),
                    on_stop_turn: Rc::new(|_| {}),
                    on_load_older: Rc::new(|_| {}),
                    on_open_link: Rc::new(|_| {}),
                    on_expand_canvas: None,
                },
            ))
    }

    let root = nsh_testing::windowed_root::<GroupRoot>();
    let mut app =
        nsh_testing::Headless::start(desktop_config(root, Os::MacOs)).expect("start headless");
    app.first_render().expect("first render");
    app.wait_for("MENTION_AIRSPACE_IDLE")
        .expect("airspace starts idle");

    let sel = "输入 @ 提及群内机器人，Enter 发送，Shift+Enter 换行…";
    app.type_text(sel, "@视觉").expect("type @ query");
    app.wait_for("提及群内机器人")
        .expect("mention picker popover opened");
    app.wait_for("MENTION_AIRSPACE_ACTIVE")
        .expect("Airspace MUST activate while mention picker is open");

    app.press("@视觉巡检师").expect("click mention candidate");
    app.wait_for("MENTION_AIRSPACE_IDLE")
        .expect("Airspace returns to idle after selecting mention");

    app.press("发送消息")
        .expect("send group message with mention");
    assert_eq!(
        SENT_GROUP_MENTIONS.load(Ordering::SeqCst),
        1,
        "Group send must carry structured GroupMentionSpan"
    );
}

#[test]
fn wave2_shell_renders_conversation_decision_card_mermaid_and_composer_in_both_themes() {
    #[component]
    fn Wave2ShellPaper() -> impl IntoElement {
        let mut snap = RuntimeSnapshot::default();
        snap.connected = true;
        snap.generation = 4;
        snap.server_version = "0.2.0-rc.1".to_owned();
        snap.daemon_pid = 4242;
        snap.locale = "zh-CN".to_owned();
        snap.ready = true;
        apply_wave2_verification_fixture(&mut snap);
        peer_shell(ShellProps {
            initial_theme: FrostTheme::Paper,
            initial_snapshot: Some(snap),
            initial_view_mode: ShellViewMode::Main,
            initial_work_panel_open: true,
            initial_capture_popover: CapturePopoverMode::None,
            subscribe_bridge: false,
            ..ShellProps::default()
        })
    }

    for os in [Os::MacOs, Os::Windows, Os::Linux] {
        let root = nsh_testing::windowed_root::<Wave2ShellPaper>();
        let mut app =
            nsh_testing::Headless::start(desktop_config(root, os)).expect("start headless");
        app.first_render().expect("first render");
        app.wait_for("需要你拍板")
            .unwrap_or_else(|e| panic!("Wave 2 shell must render Decision Gate on {os:?}: {e}"));
        assert!(
            app.shows("流程图"),
            "offline Mermaid card rendered on {os:?}"
        );
        assert!(app.shows("工作现场"), "right Work Panel rendered on {os:?}");
        assert!(
            app.shows("3 步 · 0.2s"),
            "quiet rail summary rendered on {os:?}"
        );
        assert!(
            app.shows("查看过程记录"),
            "quiet rail toggle rendered on {os:?}"
        );

        // Zero internal jargon or English enum leaks on production UI.
        for forbidden in [
            "ADR 166",
            "Frost v2",
            "Peer 内置引擎",
            "WAITING_FOR_USER",
            "AWAITING_OWNER",
        ] {
            assert!(
                !app.shows(forbidden),
                "forbidden string '{forbidden}' leaked into Wave 2 shell on {os:?}"
            );
        }

        // Open Group Editor modal via sidebar create-group button (`新建群聊`).
        app.wait_for_gone("id:boot-overlay", std::time::Duration::from_secs(4))
            .expect("startup overlay released the controls");
        app.press("新建群聊").expect("open group editor");
        app.wait_for("新建多人群聊")
            .expect("group editor modal opened");
        app.press("取消").expect("close group editor");
    }
}

#[tokio::test]
async fn real_peer_native_stdio_wave2_rpc_and_priority_control_e2e() {
    // Resolve real compiled `peer-native` binary without touching user `~/.peer-agent`.
    let candidate = std::env::var_os("PEER_CORE_BINARY_PATH")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| {
            let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()?
                .parent()?;
            let bin_name = if cfg!(windows) {
                "peer-native.exe"
            } else {
                "peer-native"
            };
            let debug_bin = repo_root.join("target/debug").join(bin_name);
            if debug_bin.is_file() {
                return Some(debug_bin);
            }
            let release_bin = repo_root.join("target/release").join(bin_name);
            release_bin.is_file().then_some(release_bin)
        });

    let Some(binary_path) = candidate else {
        eprintln!(
            "skipping real_peer_native_stdio_wave2_rpc_and_priority_control_e2e: peer-native binary not built"
        );
        return;
    };

    let isolated = tempfile::tempdir().unwrap();
    let isolated_home = isolated.path().to_owned();
    // Directory reads must not manufacture a missing model configuration.
    std::fs::write(
        isolated_home.join("llm-providers.json"),
        r#"{"version":2,"channels":[],"models":[]}"#,
    )
    .unwrap();
    let handler = build_nsh_reverse_host_handler(|_| Ok(()), |_| {});
    let mut cfg = build_client_config(isolated_home.clone(), handler);
    cfg.binary_path = Some(binary_path);

    let client = PeerRpcClient::connect(cfg)
        .await
        .expect("connect to real isolated peer-native --stdio");

    client
        .ensure_global_bot()
        .await
        .expect("initialize isolated roster before bootstrap");
    let boot = client
        .bootstrap()
        .await
        .expect("bootstrap against real peer-native");
    assert!(
        !boot.server_version.is_empty(),
        "real peer-native returned server version"
    );

    let catalog = client
        .load_runtime_catalog()
        .await
        .expect("load_runtime_catalog against real peer-native");
    assert!(
        catalog.engines.iter().any(|e| e.kind == "peer"),
        "dynamic runtime catalog must include Peer Core"
    );

    if let Some(bot) = boot.bots.first() {
        let ws = bot.workspace_id.clone();
        let conv = client
            .read_conversation(&ReadConversationRequest {
                workspace_id: ws.clone(),
                limit: Some(20),
                ..ReadConversationRequest::default()
            })
            .await
            .expect("project.bot.readConversation against real peer-native");
        assert!(conv.logical_conversation_id.is_some() || conv.messages.is_empty());

        let _access = client
            .read_access_policy(&ws)
            .await
            .expect("project.access.read against real peer-native");

        // Exercise high-priority control lane (`call_control` -> `project.bot.stopResponse`).
        let _stop_res = client.stop_response(&ws).await;
    }

    client.shutdown(true).await.unwrap();
    isolated.close().expect("remove test home");
}
