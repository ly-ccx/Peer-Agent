use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use peer_tui::{
    BotMessageView, BotRowView, BotScreen, BotShellView, ByteBudgetLru, Composer, ModelPickerState,
    ReadingAnchor, ThemeMode, ThemeScheme, TuiLocale,
    coordination::{CoordinationInput, CoordinationPage, CoordinationResponse, CoordinationState},
    frost::{
        DetailTarget, FrostOverlay, FrostPage, FrostView, HostLeaseStatus, MatterActivity,
        MatterDecision, MatterDelivery, MatterDetail, MatterGroup, MatterRun, WorkGroup, WorkRow,
        WorkTarget, WorkView, frost_palette,
    },
    merge_received_inputs, render_bot_shell,
};
use ratatui::{
    Terminal,
    backend::TestBackend,
    buffer::Buffer,
    style::{Color, Modifier},
};

#[derive(Clone, Copy, Debug)]
enum Page {
    Chat,
    PendingReceipt,
    DeliveredReceipt,
    Detail,
    Settled,
    Run,
    Bots,
}

fn render(
    width: u16,
    height: u16,
    scheme: ThemeScheme,
    page: Page,
    sidebar: bool,
    focused: bool,
    lease: Option<&str>,
) -> Buffer {
    render_bus(width, height, scheme, page, sidebar, focused, lease, None)
}

#[allow(clippy::too_many_arguments)]
fn render_bus(
    width: u16,
    height: u16,
    scheme: ThemeScheme,
    page: Page,
    sidebar: bool,
    focused: bool,
    lease: Option<&str>,
    bus: Option<(Option<HostLeaseStatus<'_>>, bool, bool)>,
) -> Buffer {
    let (host_lease, bus_muted, ascii) = bus.unwrap_or((None, false, false));
    let session = "ac03e57c-b2aa-45f3-9527-be6b9146fea0";
    let matter_id = "matter-27";
    let run = MatterRun {
        epoch:0,
        session_id: session.into(), role: "R3 实现".into(), status: "waiting".into(),
        model: "gpt-6.2-sol".into(), effort: "high".into(),
        git: "Peer-Agent · dev/0.1.0@d1448431 → fix/settings (worktree)".into(),
        output: "### Worker 输出\n已复现重启时旧字段丢失。迁移保留显式配置，默认值由读取层补齐。\n\n```rust\nlet settings = Settings::restore(path)?;\n```\n\n↳ crates/peer-store/src/settings.rs".into(),
        plan: Some("2/3  验证重启与旧字段迁移".into()),
        isolation_zh: vec!["请求隔离 auto · 实际隔离 worktree".into()],
        isolation_en: vec!["Requested isolation auto · Effective isolation worktree".into()],
    };
    let mut detail = MatterDetail {
        history_anchor: None,
        source: None,
        deliverables: vec![],
        thread: Vec::new(),
        number: 27,
        title: "修复设置重启后丢失".into(),
        status: "waiting".into(),
        goal: "重启后保留原有设置，兼容此前保存的数据。".into(),
        done_means: vec![
            ("met".into(), "已复现旧版配置丢失".into()),
            ("open".into(), "重启前后配置一致".into()),
            ("waived".into(), "仅迁移仍受支持的实验字段".into()),
        ],
        git: run.git.clone(),
        outputs: vec!["crates/peer-store/src/settings.rs".into()],
        runs: vec![run.clone()],
        decision: Some(MatterDecision {
            context: "旧版本保存了两个已经停用的设置项。".into(),
            question: "这次迁移要保留哪些旧字段？".into(),
            options: vec![
                ("保留并迁移全部旧字段".into(), true),
                ("仅迁移仍在使用的字段".into(), false),
            ],
        }),
        activities: vec![MatterActivity {
            id: String::new(),
            message_id: None,
            decision_record: vec![],
            seq: 1,
            actor: "user".into(),
            kind: "created".into(),
            body: "重启后保留原有设置".into(),
        }],
    };
    if matches!(page, Page::Settled) {
        detail.decision = None;
        detail.status = "pending".into();
        detail.activities.push(MatterActivity {
            id: String::new(),
            message_id: None,
            decision_record: vec![],
            seq: 3,
            actor: "user".into(),
            kind: "decision_answered".into(),
            body: "保留并迁移全部旧字段".into(),
        });
    }
    let row = |id: &str, number, title: &str, status: &str, _reason: &str| WorkRow {
        target: WorkTarget::Matter(id.into()),
        number: Some(number),
        title: title.into(),
        status: status.into(),
        when: "2m".into(),
    };
    let target = WorkTarget::Matter(matter_id.into());
    let needs = !matches!(page, Page::Settled);
    let work = WorkView {
        full_width: false,
        groups: vec![
            WorkGroup {
                kind: MatterGroup::NeedsYou,
                rows: if needs {
                    vec![row(
                        matter_id,
                        27,
                        &detail.title,
                        &detail.status,
                        "确认旧字段迁移",
                    )]
                } else {
                    vec![]
                },
                count: usize::from(needs),
            },
            WorkGroup {
                kind: MatterGroup::Active,
                rows: vec![
                    row("matter-26", 26, "整理发布验证用例", "in_progress", ""),
                    row("matter-23", 23, "核对通道设置", "waiting", "CI"),
                ],
                count: 2,
            },
            WorkGroup {
                kind: MatterGroup::Closed,
                rows: vec![
                    row("matter-24", 24, "验证配置写入", "delivered", ""),
                    WorkRow {
                        target: WorkTarget::Session("failed".into()),
                        number: None,
                        title: "后台核验失败".into(),
                        status: "failed".into(),
                        when: "2h".into(),
                    },
                ],
                count: 2,
            },
        ],
        expanded: vec![],
        collapsed: vec![],
        selected: Some(target),
        focused,
        visible: true,
        outputs: vec![
            "tool-result://call-1645".into(),
            "crates/peer-store/src/settings.rs".into(),
            "测试记录 · 配置重启兼容性".into(),
        ],
        error: None,
    };
    let message = |id: &str, role: &str, content: &str| BotMessageView {
        id: id.into(),
        role: role.into(),
        kind: "message".into(),
        content: content.into(),
        revision: 1,
        created_at: Some("2026-12-01T11:05:00Z".into()),
        reply_to_echo: None,
        marks: vec![],
        card_number: None,
        card_summary: None,
        direct_evidence: Vec::new(),
        open_projects: Vec::new(),
        direct_steps: Vec::new(),
    };
    let mut reply = message(
        "r",
        "assistant",
        "已定位到 `settings.json` 的兼容问题。\n\n- **迁移条件**：只在首次读取旧配置时运行。\n- 验证范围：保留现有显式配置。",
    );
    reply.reply_to_echo = Some("重启后保留之前的设置".into());
    reply.marks = vec!["failed".into(), "passed".into()];
    reply.card_number = Some(2);
    reply.card_summary = Some("确认旧字段迁移".into());
    let mut messages = vec![
        message(
            "u",
            "user",
            "重启后保留之前的设置，并确认旧数据可以正常读取。",
        ),
        message("ghost", "assistant", " \n "),
        reply,
        message("delivery", "assistant", ""),
    ];
    if matches!(page, Page::PendingReceipt | Page::DeliveredReceipt) {
        messages.clear();
        let waiting =
            BotMessageView::received_input("receipt", "?".into(), "2026-12-02T08:00:00Z".into());
        if matches!(page, Page::DeliveredReceipt) {
            messages.push(BotMessageView {
                revision: 1,
                kind: "user_input".into(),
                ..waiting.clone()
            });
        }
        merge_received_inputs(&mut messages, &[waiting]);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].id, "input-receipt");
    }
    let deliveries = vec![(
        "delivery".into(),
        MatterDelivery {
            matter_id: "matter-24".into(),
            number: 24,
            title: "验证配置写入".into(),
            summary: "已核对写入收据，并通过配置保存回归测试。".into(),
            outputs: vec![
                "settings-migration-report.md".into(),
                "tool-result://call-394".into(),
            ],
        },
    )];
    let bots = ["kxt", "灰羽", "雪团"]
        .into_iter()
        .enumerate()
        .map(|(i, name)| BotRowView {
            is_global: false,
            pinned: false,
            workspace_id: format!("ws-{i}"),
            display_name: name.into(),
            last_activity: None,
            needs_you: 2 - i,
            running: 3 - i,
            unread: usize::from(i == 1),
            preview: None,
        })
        .collect::<Vec<_>>();
    let frost = FrostView {
        host_lease,
        bus_muted,
        compose_label: None,
        host_notice: matches!(page, Page::PendingReceipt)
            .then_some("投递暂受阻（MODEL_UNAVAILABLE） · /retry"),
        page: match page {
            Page::Chat | Page::PendingReceipt | Page::DeliveredReceipt | Page::Bots => {
                FrostPage::Chat
            }
            Page::Detail | Page::Settled => FrostPage::Matter(&detail),
            Page::Run => FrostPage::Run(&detail, &run),
        },
        work: &work,
        deliveries: &deliveries,
        branch: "dev/0.1.0",
        live_run: None,
        can_stop_run: false,
        sidebar,
        sidebar_selected: sidebar.then_some(0),
        overlay: matches!(page, Page::Bots).then_some(FrostOverlay::Bots {
            query: "",
            indices: &[0, 1, 2],
            selected: 0,
        }),
        input_focused: matches!(
            page,
            Page::Chat | Page::PendingReceipt | Page::DeliveredReceipt
        ) && !focused,
        detail_target: DetailTarget::Run(0),
        scroll: 0,
    };
    let mut coordination = CoordinationState::<String, ()>::default();
    coordination.select("ws-0", session);
    let key = KeyEvent::new(KeyCode::F(5), KeyModifiers::NONE);
    let CoordinationInput::Load(request) = coordination.handle_key(key, true) else {
        panic!("open coordination")
    };
    coordination.apply(
        &request,
        CoordinationResponse {
            decision: Ok(None),
            page: Some(Ok(CoordinationPage {
                items: vec![
                    ("1".into(), "#1 Worker · 旧字段迁移需要确认".into()),
                    ("2".into(), "#2 主 Bot · 提交兼容性选项".into()),
                ],
                next_cursor: None,
                high_watermark: "2".into(),
            })),
        },
    );
    let coordination = coordination.view(|line| vec![line.clone()], |_, _| vec![]);
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| {
            render_bot_shell(
                frame,
                BotShellView {
                    screen: &BotScreen::Conversation,
                    coordination: coordination.as_ref(),
                    palette: frost_palette(scheme),
                    scheme_id: scheme.cache_id(),
                    current_theme: ThemeMode::Dark,
                    locale: TuiLocale::ZhCn,
                    is_host: lease.is_none(),
                    bots: &bots,
                    selected_bot: 0,
                    ascii,
                    connect_model: false,
                    active_bot_name: Some("kxt"),
                    workspace_path: Some(
                        "/Users/fixture/Documents/本地项目/一个非常长的工作区目录/Peer-Agent",
                    ),
                    model_badge: "GLM-5.4",
                    effort_badge: "high",
                    is_running: false,
                    lease_banner: lease,
                    messages: &messages,
                    process: None,
                    live_activity: None,
                    tasks: &[],
                    memory_policy: &[],
                    memories: &[],
                    objectives: &[],
                    cards: &[],
                    card_focus: false,
                    selected_card: 0,
                    selected_card_option: 0,
                    slash_selected: 0,
                    animation_frame: 0,
                    anchor: &ReadingAnchor::default(),
                    composer: &Composer::default(),
                    draft_warning: None,
                    notice: None,
                    model_picker: &ModelPickerState::default(),
                    approval: None,
                    overlay: None,
                    work_panel: None,
                    frost: Some(&frost),
                    wordmark_elapsed_ms: None,
                    wrap_cache: &mut ByteBudgetLru::new(256 * 1024, 40),
                },
            )
        })
        .unwrap();
    terminal.backend().buffer().clone()
}

fn row(buffer: &Buffer, y: u16) -> String {
    (0..buffer.area.width)
        .map(|x| buffer[(x, y)].symbol())
        .collect()
}

fn adjacent(buffer: &Buffer, y: u16) -> String {
    row(buffer, y).split_whitespace().collect()
}

#[test]
fn frost_restores_pending_receipt_and_replaces_it_with_canonical_content() {
    for theme in [ThemeScheme::Light, ThemeScheme::Dark] {
        let pending = render(108, 30, theme, Page::PendingReceipt, false, false, None);
        let delivered = render(108, 30, theme, Page::DeliveredReceipt, false, false, None);
        let text = |buffer: &Buffer| {
            (0..buffer.area.height)
                .map(|line| adjacent(buffer, line))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let shown = text(&pending);
        assert!(shown.contains("等待处理"), "{shown}");
        assert!(shown.contains("MODEL_UNAVAILABLE"), "{shown}");
        let settled = text(&delivered);
        assert_eq!(
            settled.lines().filter(|line| line.starts_with('?')).count(),
            1,
            "{settled}"
        );
        assert!(!settled.contains("等待处理"));
        assert!(!settled.contains("MODEL_UNAVAILABLE"));
    }
}

#[test]
fn frost_multiwidth_theme_and_page_snapshots() {
    for (width, height) in [(150, 36), (120, 34), (92, 34), (80, 24)] {
        for scheme in [ThemeScheme::Dark, ThemeScheme::Light] {
            let palette = frost_palette(scheme);
            for page in [
                Page::Chat,
                Page::Detail,
                Page::Settled,
                Page::Run,
                Page::Bots,
            ] {
                let frame = render(
                    width,
                    height,
                    scheme,
                    page,
                    width >= 144,
                    false,
                    Some("desktop"),
                );
                let text = (0..height)
                    .map(|y| adjacent(&frame, y))
                    .collect::<Vec<_>>()
                    .join("\n");
                assert!(
                    adjacent(&frame, 0).ends_with("●Desktop托管"),
                    "{width} {scheme:?}/{page:?}\n{text}"
                );
                assert!(!text.contains("tool-result://"), "{text}");
                assert!(!text.contains("✓结果:failed"), "{text}");
                assert!(!text.contains("desktop-f8012d3f"), "{text}");
                assert_eq!(frame[(width - 1, 0)].bg, palette.background);
                assert!(adjacent(&frame, height - 1).ends_with("?快捷键"), "{text}");
                let expected = match page {
                    Page::Chat if width < 104 => "工作现场",
                    Page::Chat | Page::PendingReceipt | Page::DeliveredReceipt => "↳引用「",
                    Page::Detail => "NeedsYou·快捷决策",
                    Page::Settled => "你·已决定",
                    Page::Run => "协同记录",
                    Page::Bots => "切换Bot",
                };
                assert!(
                    text.contains(expected),
                    "{expected} {page:?} {width}\n{text}"
                );
                if matches!(page, Page::Detail | Page::Settled | Page::Run) {
                    assert!(adjacent(&frame, 0).contains("›#27"), "{text}");
                }
                if matches!(page, Page::Run) {
                    assert!(adjacent(&frame, 0).contains("›🐱R3实现"), "{text}");
                    assert!(text.contains("请求隔离auto·实际隔离worktree"), "{text}");
                }
                if matches!(page, Page::Settled) {
                    assert!(!text.contains("NeedsYou·快捷决策"), "{text}");
                }
                if matches!(page, Page::Chat) {
                    assert!(!text.contains("BOT"), "{text}");
                    if width >= 104 {
                        assert_eq!(
                            text.matches("●kxt")
                                .count()
                                .saturating_sub(usize::from(width >= 144)),
                            1,
                            "{text}"
                        );
                        assert!(text.contains("✕结果:failed"), "{text}");
                    }
                    let failures = frame
                        .content
                        .iter()
                        .filter(|cell| cell.symbol() == "✕")
                        .collect::<Vec<_>>();
                    assert!(!failures.is_empty(), "{text}");
                    assert!(failures.iter().all(|cell| cell.fg == palette.danger));
                    if width < 104 {
                        assert_ne!(frame[(width - 1, 2)].bg, palette.background);
                        assert!((0..width).all(|x| frame[(x, height - 1)].bg != palette.panel));
                    }
                }
            }
            for (lease, label) in [(None, "●本机执行"), (Some("remote"), "●他端托管")] {
                let frame = render(width, height, scheme, Page::Chat, false, false, lease);
                assert!(adjacent(&frame, 0).ends_with(label));
            }
        }
    }
}

#[test]
#[ignore = "writes lossless TestBackend cell frames to stdout for capture_tui_frost.py"]
fn capture_frames() {
    for (name, width, height, scheme, page, sidebar, focused) in [
        (
            "01-dark-std-120-chat",
            120,
            34,
            ThemeScheme::Dark,
            Page::Chat,
            false,
            false,
        ),
        (
            "02-dark-std-120-matter-needsyou",
            120,
            34,
            ThemeScheme::Dark,
            Page::Detail,
            false,
            false,
        ),
        (
            "04-dark-std-120-run-breadcrumb",
            120,
            34,
            ThemeScheme::Dark,
            Page::Run,
            false,
            false,
        ),
        (
            "05-dark-wide-150-3col",
            150,
            36,
            ThemeScheme::Dark,
            Page::Chat,
            true,
            false,
        ),
        (
            "06-dark-narrow-92-overlay",
            92,
            34,
            ThemeScheme::Dark,
            Page::Chat,
            false,
            true,
        ),
        (
            "07-light-std-120-paper",
            120,
            34,
            ThemeScheme::Light,
            Page::Chat,
            false,
            false,
        ),
    ] {
        let palette = frost_palette(scheme);
        let frame = render(
            width,
            height,
            scheme,
            page,
            sidebar,
            focused,
            Some("desktop"),
        );
        println!("FRAME\t{name}\t{width}\t{height}");
        for cell in &frame.content {
            let css = |color, default| match if color == Color::Reset {
                default
            } else {
                color
            } {
                Color::Rgb(r, g, b) => format!("{r:02x}{g:02x}{b:02x}"),
                other => panic!("capture requires truecolor, found {other:?}"),
            };
            let value: String = cell.symbol().bytes().map(|b| format!("{b:02x}")).collect();
            println!(
                "CELL\t{}\t{}\t{}\t{value}",
                css(cell.fg, palette.text),
                css(cell.bg, palette.background),
                u8::from(cell.modifier.contains(Modifier::BOLD))
            );
        }
    }
}

#[test]
fn bus_topbar_preserves_default_and_fits_wide_narrow_and_ascii_views() {
    for theme in [ThemeScheme::Dark, ThemeScheme::Light] {
        let badge = || HostLeaseStatus {
            resource: "GPU 独占",
            short_resource: "GPU",
            holder: "落潮",
            remaining_seconds: 402,
            draining: false,
        };
        let baseline = render(108, 30, theme, Page::Chat, false, false, None);
        let empty = render_bus(
            108,
            30,
            theme,
            Page::Chat,
            false,
            false,
            None,
            Some((None, false, false)),
        );
        assert_eq!(baseline, empty);
        for (width, ascii, status, muted) in [
            (108, false, "⚡GPU独占·落潮06:42", "⊘总线已静音"),
            (72, false, "⚡GPU06:42", "[muted]"),
            (72, true, "*GPU06:42", "[muted]"),
        ] {
            let frame = render_bus(
                width,
                30,
                theme,
                Page::Chat,
                false,
                false,
                None,
                Some((Some(badge()), true, ascii)),
            );
            let topbar = adjacent(&frame, 0);
            assert!(topbar.contains(status), "{topbar}");
            assert!(topbar.contains(muted), "{topbar}");
            assert!(topbar.ends_with("●本机执行"), "{topbar}");
            assert!(!adjacent(&frame, 1).contains("06:42"));
        }
        let frame = render_bus(
            72,
            30,
            theme,
            Page::Chat,
            false,
            false,
            None,
            Some((None, true, false)),
        );
        assert!(adjacent(&frame, 0).contains("[muted]"));
    }
}
