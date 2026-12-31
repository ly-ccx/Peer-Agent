use crate::{
    rpc::{BotActivityNotification, ConversationRole, decode_read_conversation},
    state::{
        ConversationThreadState, RuntimeBridge, apply_wave1_verification_fixture, default_bot,
        merge_bot_activity, merge_conversation_page,
    },
    ui::shell::{ShellProps, peer_shell_with_bridge},
};
use nsh_core::{
    geometry::{Size, px},
    platform::Os,
    prelude::*,
};
use nsh_testing::Headless;
use serde_json::json;
use std::{sync::Arc, time::Duration};

static BRIDGE: std::sync::Mutex<Option<Arc<RuntimeBridge>>> = std::sync::Mutex::new(None);
pub(crate) static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
#[component]
fn ConversationHarness() -> impl IntoElement {
    peer_shell_with_bridge(
        ShellProps {
            initial_work_panel_open: true,
            ..Default::default()
        },
        BRIDGE.lock().unwrap().as_ref().unwrap().clone(),
    )
}
fn mount(raw: serde_json::Value, height: f32) -> (Headless, Arc<RuntimeBridge>, String) {
    mount_with(raw, height, RuntimeBridge::new_isolated())
}
pub(crate) fn mount_with(
    raw: serde_json::Value,
    height: f32,
    b: Arc<RuntimeBridge>,
) -> (Headless, Arc<RuntimeBridge>, String) {
    mount_motion(raw, height, b, true)
}
fn mount_motion(
    raw: serde_json::Value,
    height: f32,
    b: Arc<RuntimeBridge>,
    reduced: bool,
) -> (Headless, Arc<RuntimeBridge>, String) {
    mount_source(raw, height, b, reduced, None, |_| {})
}

fn mount_registered(
    logical: &str,
    raw: serde_json::Value,
    height: f32,
) -> (Headless, Arc<RuntimeBridge>, String) {
    mount_source(
        raw,
        height,
        RuntimeBridge::new_isolated(),
        true,
        Some(logical),
        |_| {},
    )
}

fn mount_source(
    raw: serde_json::Value,
    height: f32,
    b: Arc<RuntimeBridge>,
    reduced: bool,
    logical: Option<&str>,
    prepare: impl FnOnce(&mut crate::state::RuntimeSnapshot),
) -> (Headless, Arc<RuntimeBridge>, String) {
    *BRIDGE.lock().unwrap() = Some(b.clone());
    b.set_embedded_capture(true);
    b.update_snapshot(|s| {
        if logical.is_some() {
            // Wave 2 includes Wave 1's roster and the matching workspace policies.
            crate::state::apply_wave2_verification_fixture(s);
        } else {
            apply_wave1_verification_fixture(s);
        }
        s.ready = true;
        s.connected = true;
        let id = default_bot(&s.bots).unwrap().workspace_id.clone();
        if logical.is_some() {
            let bot = s
                .bots
                .iter_mut()
                .find(|bot| bot.workspace_id == id)
                .unwrap();
            bot.profile.registration_id = Some("fixture-registration".into());
            assert!(s.access_policies.contains_key(&id));
            s.access_revisions.insert(id.clone(), 1);
        }
        s.conversations.insert(
            id,
            ConversationThreadState {
                logical_conversation_id: logical.unwrap_or_default().into(),
                read: crate::state::reads::Window::ready(),
                messages: decode_read_conversation(
                    serde_json::from_value(raw.clone()).unwrap_or_else(|_| {
                        let mut v = raw;
                        v["ok"] = json!(true);
                        serde_json::from_value(v).unwrap()
                    }),
                )
                .messages
                .into(),
                ..Default::default()
            },
        );
        prepare(s);
    });
    let ws = default_bot(&b.snapshot().bots)
        .unwrap()
        .workspace_id
        .clone();
    let mut config = nsh_engine::EngineConfig::new(
        nsh_testing::windowed_root::<ConversationHarness>()
            .capabilities_json(super::canvas::CANVAS_CAPABILITIES_JSON),
    );
    config.environment.os = Os::MacOs;
    config.environment.clipboard_write_result = false;
    config.clock = nsh_engine::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    config.environment.reduce_motion = reduced;
    config.viewport = Size::new(px(1280.), px(height));
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    app.wait_for("id:conversation-list").unwrap();
    if !reduced {
        std::thread::sleep(Duration::from_millis(1300));
        app.wait(Duration::from_millis(80)).unwrap();
    }
    app.wait_for_gone("正在启动…", Duration::from_secs(3))
        .unwrap();
    (app, b, ws)
}
#[test]
fn roster_preserves_blocked_history_and_opens_the_selected_editor_beyond_prefetch() {
    use crate::rpc::{BotListItem, WorkspaceAccessLevel};
    use crate::state::AppCommand;
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let bridge = RuntimeBridge::new_isolated();
    let mut inbox = bridge.test_worker();
    let (mut app, b, ws) = mount_source(
        json!({"messages":[{"id":"r","kind":"agent_reply","content":"Visible reply","createdAt":"2026-12-21T07:16:22Z"}]}),
        860.,
        bridge,
        true,
        Some("logical"),
        |s| {
            let primary = default_bot(&s.bots).unwrap().workspace_id.clone();
            s.access_revisions.remove(&primary);
            s.access_policies.remove(&primary);
            s.bots.sort_by_key(|bot| bot.is_global());
            assert!(s.bots.iter().position(|bot| bot.is_global()).unwrap() >= 2);
        },
    );
    let mut reads = 0;
    while let Ok(cmd) = inbox.try_recv() {
        if let AppCommand::ReadAccess(target) = cmd {
            assert_eq!(target, ws);
            reads += 1;
        }
    }
    assert_eq!(reads, 1);
    assert!(b.snapshot().capture_input_source(&ws).is_none());
    b.update_snapshot(|s| s.revision += 1);
    app.wait(Duration::from_millis(80)).unwrap();
    while let Ok(cmd) = inbox.try_recv() {
        assert!(!matches!(cmd, AppCommand::ReadAccess(_)));
    }
    b.update_snapshot(|s| {
        s.access_policies
            .insert(ws.clone(), WorkspaceAccessLevel::AskBeforeLocal);
        s.access_revisions.insert(ws.clone(), 2);
    });
    app.wait_for("id:message-editor").unwrap();
    let editor = app
        .screen()
        .layout("id:message-editor")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(editor.size.height.0 > 0. && editor.size.width.0 > 0.);
    assert!(b.snapshot().capture_input_source(&ws).is_some());
    app.type_text("id:message-editor", "unsent draft").unwrap();
    b.update_snapshot(|s| {
        let bot = s.bots.iter_mut().find(|b| b.workspace_id == ws).unwrap();
        bot.state.agent_status = Some(BotListItem::HISTORY_UNAVAILABLE.into());
    });
    app.wait_for("这段历史未通过校验，原会话已保留。恢复前暂停发送。")
        .unwrap();
    assert!(b.snapshot().capture_input_source(&ws).is_none());
    let frame = super::runtime_fields::roster_frame(&b.snapshot());
    let guarded = default_bot(&frame.bots).unwrap();
    assert!(guarded.history_unavailable());
    assert_eq!(
        super::roster::bot_preview(
            guarded,
            super::i18n::UiStrings::for_locale(super::i18n::Locale::ZhCn)
        ),
        "历史记录待核对"
    );
    app.wait_for_gone("id:composer-send", Duration::from_secs(1))
        .unwrap();
    b.update_snapshot(|s| {
        s.bots
            .iter_mut()
            .find(|b| b.workspace_id == ws)
            .unwrap()
            .state
            .agent_status = None;
    });
    app.wait_for("id:message-editor").unwrap();
    app.wait_for("unsent draft").unwrap();
    while let Ok(cmd) = inbox.try_recv() {
        assert!(!matches!(cmd, AppCommand::SendBotMessage { .. }));
    }
}

#[test]
fn reply_copy_quote_code_and_details() {
    let body = "示例代码\n\n```rust\nfn answer() {}\n```";
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, ws) = mount_registered(
        "conversation",
        json!({"messages":[{"id":"r","kind":"agent_reply","content":body,"createdAt":"2026-12-21T07:16:22Z","meta":{"modelId":"gpt-6.3-astra","runtimeKind":"codex","effort":"high","usage":{"inputTokens":1234,"outputTokens":36}}}]}),
        860.,
    );
    app.press("复制").unwrap();
    assert_eq!(app.screen().clipboard(), Some(body));
    app.wait(Duration::from_millis(120)).unwrap();
    app.wait_for("id:已复制").unwrap();
    app.wait_for_gone("id:已复制", Duration::from_secs(2))
        .unwrap();
    app.press("引用回复").unwrap();
    app.wait_for("id:已引用").unwrap();
    app.wait_for("移除引用").unwrap();
    assert!(app.shows("正在回复") && app.screen().matches("定位引用来源").unwrap());
    let chip = app.screen().layout("id:composer-quote").unwrap().unwrap();
    assert_eq!(chip.bounds.size.height, px(34.));
    app.press_key("x").unwrap();
    assert_eq!(
        app.screen().input_text("id:message-editor").unwrap(),
        Some("x")
    );
    app.press("移除引用").unwrap();
    assert!(!app.screen().matches("移除引用").unwrap());
    app.press("详情").unwrap();
    app.wait_for("回复详情").unwrap();
    for v in ["gpt-6.3-astra", "1234", "36", "本地时间"] {
        assert!(app.shows(v), "{v}");
    }
    app.press_key("Escape").unwrap();
    assert!(!app.shows("回复详情"));
    app.press("详情").unwrap();
    app.wait_for("回复详情").unwrap();
    app.press("id:details-dismiss").unwrap();
    assert!(!app.shows("回复详情"));
    app.hover("fn answer() {}").unwrap();
    app.press("复制代码").unwrap();
    assert_eq!(app.screen().clipboard(), Some("fn answer() {}"));
    let mut worker = b.test_worker();
    app.wait_for_gone("id:已引用", Duration::from_secs(2))
        .unwrap();
    app.press("引用回复").unwrap();
    app.press("发送消息").unwrap();
    let mut sent = false;
    while let Ok(cmd) = worker.try_recv() {
        if let crate::state::AppCommand::SendBotMessage {
            workspace_id,
            text,
            quote,
            ..
        } = cmd
        {
            assert!(!sent, "quote submitted more than once");
            let quote = quote.unwrap();
            assert_eq!(workspace_id, ws);
            assert_eq!(text, "x");
            assert_eq!(quote.message_id, "r");
            assert!(quote.excerpt.contains("示例代码"));
            sent = true;
        }
    }
    assert!(sent);
}
#[test]
fn user_copy_and_quote() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, _, _) = mount_registered(
        "conversation",
        json!({"messages":[{"id":"u","role":"user","content":"原始消息"}]}),
        860.,
    );
    app.press("复制").unwrap();
    assert_eq!(app.screen().clipboard(), Some("原始消息"));
    app.wait(Duration::from_millis(120)).unwrap();
    app.wait_for("id:已复制").unwrap();
    app.press("引用回复").unwrap();
    app.wait_for("移除引用").unwrap();
}
#[test]
fn streaming_single_reply_has_no_phantom_gap() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let body = "本机模拟回复。";
    let (mut app, _, _) = mount_source(
        json!({"messages":[
            {"id":"done","kind":"agent_reply","content":body},
            {"id":"live","kind":"agent_reply","content":body}
        ]}),
        860.,
        RuntimeBridge::new_isolated(),
        true,
        None,
        |s| {
            let ws = default_bot(&s.bots).unwrap().workspace_id.clone();
            s.conversations.get_mut(&ws).unwrap().messages[1].streaming = true;
        },
    );
    app.wait_for("id:bubble-live >> 复制").unwrap();
    let geometry = |id: &str| {
        let bubble = format!("id:bubble-{id}");
        let row = app.screen().layout(&bubble).unwrap().unwrap().bounds;
        let copy = app
            .screen()
            .layout(&format!("{bubble} >> 复制"))
            .unwrap()
            .unwrap()
            .bounds;
        (row.size.height, copy.origin.y - row.origin.y)
    };
    assert_eq!(geometry("live"), geometry("done"));
}

#[test]
fn streaming_shell_preserves_scroll_and_history() {
    let mut history: Vec<_> = (0..10)
        .map(|i| json!({"id":format!("m{i}"),"role":"assistant","content":format!("历史消息 {i}")}))
        .collect();
    history[2]["content"] = json!("**长段落** 与 `Markdown` 交错。".repeat(24));
    history[4]["role"] = json!("user");
    history[4]["attachments"] = json!([{"kind":"image","id":"image","name":"test.png","mimeType":"image/png","dataUrl":"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="}]);
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, ws) = mount(json!({"messages":history}), 1220.);
    let mut keys: Vec<_> = (0..10).map(|i| format!("bubble-m{i}")).collect();
    keys.extend(["conversation-list", "workspace-roster", "work-panel"].map(String::from));
    let inspect = |a: &Headless| {
        let nodes = a.screen().layout_nodes();
        let row = |k: &str| {
            nodes
                .iter()
                .find(|n| n.test_id.as_deref() == Some(k))
                .unwrap_or_else(|| panic!("missing {k}"))
        };
        let ids = keys.iter().map(|k| row(k).id).collect::<Vec<_>>();
        let y = row("conversation-list").bounds.origin.y.0 - row("bubble-m0").bounds.origin.y.0;
        (ids, y)
    };
    app.wait(Duration::from_millis(120)).unwrap();
    let (ids, mut prev) = inspect(&app);
    let initial = prev;
    let mut live_id = None;
    let mut text = String::new();
    assert_eq!(
        b.snapshot().conversations[&ws].messages[4]
            .attachments
            .len(),
        1
    );
    for i in 1..=70 {
        if i == 51 {
            app.scroll("id:conversation-list", px(-160.)).unwrap();
            app.wait_for("回到底部").unwrap();
            prev = inspect(&app).1;
        }
        text.push_str("新的进展。");
        b.update_snapshot(|s| {
            s.bots[0].preview=format!("预览 {i}");
            if let Some(p)=s.projections.get_mut(&ws){p.wire.snapshot_seq+=1;}
            let activity=|tool|BotActivityNotification::from_params(&json!({"workspaceId":ws,"status":"active","activity":{"turnId":"t","conversationId":"","revision":i*2+i32::from(tool),"phase":if tool{"tool"}else{"responding"},"replyText":if tool{""}else{&text},"replyTo":[],"segments":[{"name":"list_files","status":"done"}]}})).unwrap();
            merge_bot_activity(s,activity(false));
            if i % 5==0 {
                merge_bot_activity(s,activity(true));
                merge_conversation_page(s.conversations.get_mut(&ws).unwrap(),decode_read_conversation(serde_json::from_value(json!({"ok":true,"messages":history})).unwrap()),false);
            }
        });
        app.wait(Duration::from_millis(55)).unwrap();
        let (now, y) = inspect(&app);
        let current = app
            .screen()
            .layout_nodes()
            .into_iter()
            .find(|n| n.test_id.as_deref() == Some("bubble-live:t"))
            .unwrap()
            .id;
        assert_eq!(
            *live_id.get_or_insert(current),
            current,
            "live bubble at {i}"
        );
        if i == 50 {
            assert!(y > initial);
        }
        assert_eq!(
            b.snapshot().conversations[&ws]
                .messages
                .last()
                .unwrap()
                .content,
            text
        );
        assert_eq!(now, ids, "delta {i}");
        assert!(
            app.screen().matches("id:bubble-live:t").unwrap(),
            "delta {i}"
        );
        if i <= 50 {
            assert!(y + 0.5 >= prev, "delta {i} {prev} -> {y}");
        } else {
            assert!((y - prev).abs() < 1., "stole scroll {prev} -> {y}");
        }
        prev = y;
    }
    b.update_snapshot(|s| {
        merge_bot_activity(
            s,
            BotActivityNotification::from_params(
                &json!({"workspaceId":ws,"status":"active","activity":{"turnId":"t","conversationId":"","phase":"turnCompleted","revision":200,"replyText":"","replyTo":[]}}),
            )
            .unwrap(),
        );
        merge_conversation_page(
            s.conversations.get_mut(&ws).unwrap(),
            decode_read_conversation(
                serde_json::from_value(json!({"ok":true,"messages":history})).unwrap(),
            ),
            false,
        );
    });
    app.wait(Duration::from_millis(75)).unwrap();
    assert!(app.screen().matches("id:bubble-live:t").unwrap());
    history.push(json!({"id":"answer","kind":"agent_reply","turnId":"t","content":text}));
    b.update_snapshot(|s| {
        merge_conversation_page(
            s.conversations.get_mut(&ws).unwrap(),
            decode_read_conversation(
                serde_json::from_value(json!({"ok":true,"messages":history})).unwrap(),
            ),
            false,
        )
    });
    app.wait_for("id:bubble-answer").unwrap();
    assert!(!app.screen().matches("id:bubble-live:t").unwrap());
    assert_eq!(inspect(&app).0, ids);
    let rows = &b.snapshot().conversations[&ws].messages;
    assert_eq!(rows.len(), 11);
    assert_eq!(rows[10].content, text);
    assert_eq!(rows[10].role, ConversationRole::Assistant);
}

#[test]
fn expand_uses_the_clicked_canvas() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let svg = "<svg><title>本条消息</title></svg>";
    let (mut app, b, ws) = mount(
        json!({"messages":[{"id":"art","kind":"agent_reply","content":format!("```svg\n{svg}\n```")}]}),
        860.,
    );
    let mut worker = b.test_worker();
    app.press("在工作现场展开").unwrap();
    while let Ok(cmd) = worker.try_recv() {
        if let crate::state::AppCommand::ExpandCanvasInWorkbench {
            workspace_id,
            artifact,
        } = cmd
        {
            assert_eq!(workspace_id, ws);
            assert!(artifact.is_svg);
            assert_eq!(artifact.content, svg);
            return;
        }
    }
    panic!("missing canvas expansion");
}

const PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

async fn image_client(counter: Arc<std::sync::atomic::AtomicUsize>) -> crate::rpc::PeerRpcClient {
    use peer_core_rpc::{
        CoreCapabilitiesSummary, InitializeResult, LocalCoreClientConfig, PROTOCOL_VERSION,
        ServerInfo, TransportMode,
    };
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let tmp = tempfile::tempdir().unwrap();
    let (client, server) = tokio::io::duplex(65536);
    let (reader, mut writer) = tokio::io::split(server);
    tokio::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let req: serde_json::Value = serde_json::from_str(&line).unwrap();
            let result = match req["method"].as_str().unwrap() {
                "core.initialize" => {
                    let init = InitializeResult {
                        bound_cdhash: None,
                        protocol_version: PROTOCOL_VERSION,
                        server: ServerInfo {
                            name: "peer-core".to_owned(),
                            version: "0.1.0-rc.55".to_owned(),
                        },
                        pid: 4242,
                        capabilities: CoreCapabilitiesSummary {
                            project_session_coordination_version: Some(1),
                            domains: vec!["core".to_owned(), "project".to_owned()],
                            planned_domains: vec![],
                            bidirectional_host_calls: true,
                            registered_external_capabilities: vec![],
                        },
                        memory_writer_guard: None,
                    };
                    serde_json::to_value(init).expect("init")
                }

                crate::rpc::READ_INPUT_IMAGE => {
                    counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    json!({"ok":true,"dataUrl":PNG})
                }
                _ => json!({"ok":true}),
            };
            let response = json!({"jsonrpc":"2.0","id":req["id"],"result":result});
            writer
                .write_all(format!("{response}\n").as_bytes())
                .await
                .unwrap();
        }
    });
    let (reader, writer) = tokio::io::split(client);
    crate::rpc::PeerRpcClient::connect_io(
        reader,
        writer,
        LocalCoreClientConfig::new(tmp.path())
            .with_transport(TransportMode::Stdio)
            .with_heartbeat_interval(None),
    )
    .await
    .unwrap()
}

#[test]
fn send_message_never_flashes_above_composer() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let b = RuntimeBridge::new_isolated();
    rt.block_on(async {
        b.attach_reader(&image_client(calls.clone()).await);
    });
    let mut history:Vec<_>=(0..2).map(|i|json!({"id":format!("m{i}"),"role":"user","content":"图片","attachments":[{"id":format!("a{i}"),"name":"image.png","mimeType":"image/png","kind":"image","blobDigest":format!("{i:064x}")}]})).collect();
    let (mut app, b, ws) = mount_with(json!({"messages":history}), 1200., b);
    app.wait_for("id:image-a0").unwrap();
    app.wait_for("id:image-a1").unwrap();
    let ids = |app: &Headless, count: usize| {
        let nodes = app.screen().layout_nodes();
        [
            "conversation-list",
            "bubble-m0",
            "bubble-m1",
            "image-a0",
            "image-a1",
            "bubble-inp",
            "image-send",
        ]
        .into_iter()
        .take(count)
        .map(|id| {
            nodes
                .iter()
                .find(|n| n.test_id.as_deref() == Some(id))
                .unwrap_or_else(|| panic!("missing {id}"))
                .id
        })
        .collect::<Vec<_>>()
    };
    let original = ids(&app, 5);
    let cmd=crate::state::AppCommand::SendBotMessage{source:None,workspace_id:ws.clone(),input_id:"inp".into(),text:"新图片".into(),quote:None,attachments:vec![serde_json::from_value(json!({"id":"send","name":"sent.png","kind":"image","mimeType":"image/png","dataUrl":PNG})).unwrap()],runtime_override:None};
    if let crate::state::AppCommand::SendBotMessage {
        workspace_id,
        input_id,
        text,
        quote,
        attachments,
        ..
    } = cmd
    {
        b.update_snapshot(|s| {
            crate::state::optimistic_input(s, &workspace_id, &input_id, &text, quote, &attachments)
        });
    }
    app.wait_for("id:image-send").unwrap();
    let sent = ids(&app, 7);
    assert_eq!(original, sent[..5]);
    history.push(json!({"id":"msg-1","inputId":"inp","role":"user","content":"新图片","attachments":[{"id":"send","name":"sent.png","kind":"image","mimeType":"image/png","blobDigest":super::composer::attachments::inline_key(PNG)}]}));
    let mut placeholder_edges = vec![];
    for i in 0..=26 {
        b.update_snapshot(|s|{
            if i<=1{
                let c=s.conversations.get_mut(&ws).unwrap();
                if i==1{c.messages[2].delivery_state=crate::rpc::DeliveryReceiptState::Queued;}
                merge_conversation_page(c,decode_read_conversation(serde_json::from_value(json!({"ok":true,"messages":&history[..2]})).unwrap()),false);
            }
            else if i<=5{
                s.bots[0].preview=format!("已更新 {i}");
                let p=s.projections.entry(ws.clone()).or_default();p.wire.snapshot_seq+=1;
                s.last_notification=Some(if i==2{crate::rpc::CONVERSATION_CHANGED}else{crate::rpc::BOT_CHANGED}.into());
                merge_conversation_page(s.conversations.get_mut(&ws).unwrap(),decode_read_conversation(serde_json::from_value(json!({"ok":true,"messages":history})).unwrap()),false);
            }else{
                merge_bot_activity(s,BotActivityNotification::from_params(&json!({"workspaceId":ws,"status":"active","activity":{"turnId":"t","conversationId":"","revision":i,"phase":if i==26{"turnCompleted"}else{"responding"},"replyText":if i<8{String::new()}else{format!("更新 {i}")},"replyTo":[]}})).unwrap());
                if i==26{
                    history.push(json!({"id":"answer","kind":"agent_reply","turnId":"t","content":"完成"}));
                    merge_conversation_page(s.conversations.get_mut(&ws).unwrap(),decode_read_conversation(serde_json::from_value(json!({"ok":true,"messages":history})).unwrap()),false);
                }
            }
        });
        for frame in 0..6 {
            app.wait(Duration::from_millis(16)).unwrap();
            assert_eq!(ids(&app, 7), sent, "tick {i}, frame {frame}");
            // Snapshot notifications are frame-coalesced. Detect every edge
            // from the actual displayed state, including frames before delivery.
            let visible = app.shows("正在处理…");
            if placeholder_edges.last() != Some(&visible) {
                placeholder_edges.push(visible);
            }
            if visible {
                assert!((6..=8).contains(&i), "tick {i}, frame {frame}");
            }
            assert!(
                !app.screen().layout_nodes().iter().any(|n| matches!(
                    n.test_id.as_deref(),
                    Some("delivery-banner" | "back-to-bottom")
                )),
                "tick {i}, frame {frame}"
            );
        }
        let now = ids(&app, 7);
        assert_eq!(now, sent, "frame {i}");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    }
    assert_eq!(placeholder_edges, [false, true, false]);
    let snap = b.snapshot();
    let rows = &snap.conversations[&ws].messages;
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[2].id, "msg-1");
}

#[test]
fn unknown_checks_before_versioned_skip_and_never_retries() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let b = RuntimeBridge::new_isolated();
    let mut worker = b.test_worker();
    let (mut app, b, ws) = mount_with(
        json!({"messages":[{"id":"m","role":"user","inputId":"input","content":"检查记录"}]}),
        860.,
        b,
    );
    b.update_snapshot(|s|{
        let logical=default_bot(&s.bots).unwrap().effective_conversation_id();
        s.conversations.get_mut(&ws).unwrap().logical_conversation_id=logical.clone();
        let p=s.projections.entry(ws.clone()).or_default();
        p.wire.logical_conversation_id=logical;
        p.wire.attempts=vec![serde_json::from_value(json!({"inputId":"input","state":"effect_unknown","attemptId":"turn","version":4,"retryable":false,"actionIds":["reconcile","confirm_skip_unknown"]})).unwrap()];
        p.wire.actions=["reconcile","confirm_skip_unknown"].map(|kind|serde_json::from_value(json!({"actionId":kind,"kind":kind,"subject":{"attemptId":"turn"},"enabled":true,"version":4,"display":{"zh":"","en":""},"target":"","priority":0})).unwrap()).to_vec();
    });
    app.wait_for("核对记录").unwrap();
    assert!(app.shows("还不能确认是否已发送"));
    assert!(!app.shows("核对前序回合"));
    assert!(!app.shows("重试本句") && !app.shows("确认跳过本句"));
    b.update_snapshot(|s| {
        let p = &s.projections[&ws].wire;
        s.checked_turns.insert(
            ws.clone(),
            crate::state::delivery::Recovery::ConfirmSkip {
                retry: false,
                logical: p.logical_conversation_id.clone(),
                generation: p.generation,
                attempt: "turn".into(),
                action: "confirm_skip_unknown".into(),
                version: 4,
            },
        );
    });
    app.wait_for("确认跳过本句").unwrap();
    assert!(!app.shows("检查状态"));
    assert!(
        app.screen()
            .texts()
            .iter()
            .any(|s| s.contains("缺少中断详情，请先核对执行结果"))
    );
    b.update_snapshot(|s|s.projections.get_mut(&ws).unwrap().wire.attempts[0].failure=Some(serde_json::from_value(json!({"subject":{"kind":"attempt","attemptId":"turn"},"failureStage":"codex_turn","causeCode":"STREAM_DISCONNECTED","helperLookupSource":"none","helperExists":null,"helperExitKind":null,"durationMs":98311,"retryable":false,"diagnosticId":"diag-1","userSafeMessage":"连接意外断开"})).unwrap()));
    app.wait(Duration::from_millis(100)).unwrap();
    assert!(
        app.screen()
            .texts()
            .iter()
            .any(|s| s.contains("连接意外断开"))
    );
    assert!(app.screen().texts().iter().any(|s| s.contains("98 秒")));
    for (stage, cause, msg, expected) in [
        (
            "acp_turn",
            "PROCESS_EXITED",
            "执行进程意外退出",
            "外部引擎 回合中断（执行进程意外退出）",
        ),
        (
            "claude_turn",
            "INVALID_FRAME",
            "响应格式异常",
            "Claude Code 回合中断（响应格式异常）",
        ),
        (
            "lease_recovery",
            "LEASE_EXPIRED",
            "后台执行租约已过期，未能确认最终结果",
            "的回合中断（长时间未收到执行状态，暂时无法确认结果）",
        ),
    ] {
        b.update_snapshot(|s|s.projections.get_mut(&ws).unwrap().wire.attempts[0].failure=Some(serde_json::from_value(json!({"subject":{"kind":"attempt","attemptId":"turn"},"failureStage":stage,"causeCode":cause,"helperLookupSource":"none","helperExists":null,"helperExitKind":null,"retryable":false,"diagnosticId":"diag-1","userSafeMessage":msg})).unwrap()));
        app.wait(Duration::from_millis(100)).unwrap();
        assert!(
            app.screen().texts().iter().any(|s| s.contains(expected)),
            "{expected}"
        );
    }
    // The first projection loads the work panel exactly once. Changing the
    // recovery details above must not refetch unrelated checkout candidates.
    assert!(matches!(
        worker.try_recv(),
        Ok(crate::state::AppCommand::RequestCheckouts(id)) if id == ws
    ));
    assert!(worker.try_recv().is_err());
    app.press("确认跳过本句").unwrap();
    let first = worker.try_recv().unwrap();
    assert!(matches!(
        &first,
        crate::state::AppCommand::Recover(
            _,
            crate::state::delivery::Recovery::ConfirmSkip { retry: false, .. }
        )
    ));
    b.send_worker_command(first);
    assert!(worker.try_recv().is_err());
    b.update_snapshot(|s| {
        s.recovering.clear();
    });
    app.wait(Duration::from_millis(100)).unwrap();
    assert!(!app.shows("重试本句"));
    b.update_snapshot(|s| {
        s.recovering.clear();
        s.projections.get_mut(&ws).unwrap().wire.attempts.clear();
    });
    app.wait(Duration::from_millis(100)).unwrap();
    assert!(!app.shows("确认跳过本句"));
}

#[test]
fn pinned_grid_shares_one_plate() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, _) = mount(
        json!({"messages":[{"id":"m","role":"user","content":"hello"}]}),
        1080.,
    );
    for n in 2..=4 {
        b.update_snapshot(|s| {
            s.global_pinned = true;
            s.pin_order = s.bots.iter().take(n).map(|b| b.roster_key()).collect();
        });
        app.wait(Duration::from_millis(125)).unwrap();
        let nodes = app.screen().layout_nodes();
        let find = |key: &str| {
            nodes
                .iter()
                .filter(|n| n.test_id.as_deref() == Some(key))
                .map(|n| n.bounds)
                .collect::<Vec<_>>()
        };
        assert_eq!(find("pinned-plate").len(), 1);
        let cats = find("pinned-cat");
        assert_eq!(cats.len(), n);
        assert!((cats[0].size.width.0 - cats[1].size.width.0).abs() < 1.);
        if n == 4 {
            assert!(cats[3].origin.y > cats[0].origin.y);
        }
    }
}

#[test]
fn engines_add_panel_marks_existing_and_dispatches_real_install() {
    use crate::{
        rpc::SettingsSection,
        state::AppCommand,
        state_wave4::{apply_wave4_verification_fixture, catalog_fixture},
    };
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, _) = mount(
        json!({"messages":[{"id":"m","kind":"agent_reply","content":"核对设置"}]}),
        960.,
    );
    b.update_snapshot(|s| {
        apply_wave4_verification_fixture(s);
        catalog_fixture(&mut s.runtime_directory);
    });
    b.send_ui_command(AppCommand::OpenSettingsSection(SettingsSection::Runtimes));
    app.wait_for("id:engine-tabs").unwrap();
    let width = |app: &Headless, id: &str| {
        app.screen()
            .layout_nodes()
            .into_iter()
            .find(|n| n.test_id.as_deref() == Some(id))
            .unwrap()
            .bounds
            .size
            .width
            .0
    };
    let w = width(&app, "engine-tabs");
    assert!((190.0..420.0).contains(&w), "{w}");
    app.press("添加").unwrap();
    app.wait_for("id:add-cancel").unwrap();
    assert!(width(&app, "add-cancel") < 110.);
    for n in 2..6 {
        b.update_snapshot(|s| {
            s.runtime_directory.active_pool_processes = n;
            s.resync_count += 1;
            s.server_version = n.to_string();
        });
        app.wait(Duration::from_millis(80)).unwrap();
        assert!(has_node(&app, "add-cancel"));
    }
    assert!(has_node(&app, "catalog-tabs"));
    assert!(has_node(&app, "catalog-row-gemini"));
    assert!(has_node(&app, "catalog-row-omp"));
    assert!(!has_node(&app, "guide-omp"));
    assert!(app.shows("Anthropic Claude Code CLI"));
    assert!(app.shows("Google Gemini CLI ACP agent"));
    assert!(app.shows("Oh My Pi · 高性能终端编程引擎"));
    assert!(!app.shows("应用内隔离安装，不修改系统 PATH"));
    assert!(!has_node(&app, "view-codex"));
    assert!(app.press("id:catalog-row-gemini").is_err());
    assert!(has_node(&app, "add-cancel"));
    app.press("已添加 (4)").unwrap();
    app.wait_for("id:view-codex").unwrap();
    assert!(app.shows("已添加"));
    assert!(!has_node(&app, "catalog-row-gemini"));
    for id in ["codex", "cursor", "opencode", "antigravity"] {
        assert!(
            app.screen()
                .layout_nodes()
                .iter()
                .any(|n| n.test_id.as_deref() == Some(&format!("view-{id}")))
        );
        assert!(
            !app.screen()
                .layout_nodes()
                .iter()
                .any(|n| n.test_id.as_deref() == Some(&format!("install-{id}")))
        );
    }
    // Snapshot refresh keeps the active "已添加" tab selected.
    b.update_snapshot(|s| {
        s.runtime_directory.active_pool_processes = 6;
        s.resync_count += 1;
    });
    app.wait(Duration::from_millis(80)).unwrap();
    assert!(has_node(&app, "view-codex"));
    assert!(!has_node(&app, "catalog-row-gemini"));
    app.press("id:view-codex").unwrap();
    app.wait_for("id:engine-tabs").unwrap();
    app.press("权限与目录").unwrap();
    app.wait_for("可执行路径与配置目录").unwrap();
    for i in 0..4 {
        b.update_snapshot(|s| {
            s.runtime_directory.active_pool_processes = i;
            s.server_version = i.to_string();
        });
        app.wait(Duration::from_millis(60)).unwrap();
        assert!(app.shows("可执行路径与配置目录"));
    }

    app.press("添加").unwrap();
    app.wait_for("id:add-cancel").unwrap();
    app.press("id:add-cancel").unwrap();
    app.wait_for("id:engine-tabs").unwrap();
    app.press("添加").unwrap();
    app.wait_for("id:configure-gemini").unwrap();
    app.press("id:configure-gemini").unwrap();
    app.wait_for("引擎配置").unwrap();
    b.update_snapshot(|s| {
        s.runtime_directory.active_pool_processes = 12;
        s.server_version = "next".into();
    });
    app.wait(Duration::from_millis(80)).unwrap();
    assert!(app.shows("引擎配置"));
    app.press("取消").unwrap();
    app.wait_for("id:engine-tabs").unwrap();
    app.press("添加").unwrap();
    app.wait_for("id:install-gemini").unwrap();
    let mut worker = b.test_worker();
    app.press("id:install-gemini").unwrap();
    app.wait_for("npm install -g @google/gemini-cli").unwrap();
    assert!(worker.try_recv().is_err());
    app.press("id:install-claude_code").unwrap();
    app.wait_for("Claude Code · 正在安装").unwrap();
    assert!(
        matches!(worker.try_recv(),Ok(AppCommand::InstallManagedRuntime{manifest_id,instance_id:None,revision:1}) if manifest_id=="claude_code")
    );
    assert!(app.shows("安装中…"));
    let layout = app.screen().layout_nodes();
    let bounds = |id| {
        layout
            .iter()
            .find(|n| n.test_id.as_deref() == Some(id))
            .unwrap()
            .bounds
    };
    let busy = bounds("installing-claude_code");
    let config = bounds("configure-claude_code");
    assert_eq!(busy.size.height.0, 32.);
    assert_eq!(busy.size.height, config.size.height);
    assert_eq!(busy.origin.y, config.origin.y);
    assert!(app.press("id:install-claude_code").is_err());
    assert!(worker.try_recv().is_err());
    use crate::state_wave4::Installation;
    b.update_snapshot(|s| {
        s.installation = Some(Installation::Failed("claude_code".into(), "tool".into()));
        s.runtime_directory.active_pool_processes = 7;
    });
    app.wait_for("Claude Code · 缺少安装工具，请按说明手动安装")
        .unwrap();
    assert!(has_node(&app, "add-cancel"));
    b.update_snapshot(|s| {
        s.installation = Some(Installation::Installed("claude_code".into(), true));
        s.runtime_directory.active_pool_processes = 8;
    });
    app.wait_for("Claude Code · 已安装并就绪").unwrap();
    assert!(has_node(&app, "add-cancel"));
}

#[test]
fn context_ring_tracks_usage_without_remounting_history() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, ws) = mount(
        json!({"messages":[{"id":"m","role":"user","content":"一张图","attachments":[{"id":"a","kind":"image","mimeType":"image/png","name":"a.png","dataUrl":PNG}]},{"id":"r","kind":"agent_reply","content":"已核对","meta":{"durationMs":10000,"runtimeContextUsage":{"used":95780,"size":258400},"usage":{"inputTokens":32000,"cacheReadTokens":68000,"outputTokens":482,"estimatedCost":"0.082","currency":"USD"}}}]}),
        960.,
    );
    app.wait_for("id:context-usage").unwrap();
    let ids = |app: &Headless| {
        ["bubble-m", "image-a", "conversation-list"].map(|key| {
            app.screen()
                .layout_nodes()
                .into_iter()
                .find(|n| n.test_id.as_deref() == Some(key))
                .unwrap()
                .id
        })
    };
    let first = ids(&app);
    app.press("id:context-usage").unwrap();
    app.wait_for("缓存命中率").unwrap();
    for label in [
        "37%",
        "95.8K / 258.4K · 37%",
        "68% · 68.0K",
        "48.2 tok/s",
        "USD 0.082",
    ] {
        assert!(app.shows(label), "{label}");
    }
    app.press_key("Escape").unwrap();
    app.wait_for_gone("缓存命中率", Duration::from_secs(1))
        .unwrap();
    b.update_snapshot(|s|merge_bot_activity(s,BotActivityNotification::from_params(&json!({"workspaceId":ws,"status":"active","activity":{"turnId":"live","conversationId":"","phase":"responding","revision":3,"replyText":"","replyTo":[],"runtimeContextUsage":{"used":80,"size":100}}})).unwrap()));
    app.wait_for("80%").unwrap();
    app.press("id:context-usage").unwrap();
    app.wait_for("本轮尚无缓存数据").unwrap();
    assert!(app.shows("会话合计") && app.shows("68% · 68.0K") && !app.shows("耗时"));
    for (revision, read, label) in [(4, 0, "0% · 0"), (5, 32, "40% · 32")] {
        b.update_snapshot(|s|merge_bot_activity(s,BotActivityNotification::from_params(&json!({"workspaceId":ws,"status":"active","activity":{"turnId":"live","conversationId":"","phase":"responding","revision":revision,"elapsedMs":2000,"replyText":"","replyTo":[],"runtimeContextUsage":{"used":80,"size":100},"usage":{"inputTokens":80-read,"cacheReadTokens":read,"outputTokens":18}}})).unwrap()));
        app.wait_for(label).unwrap();
        for key in ["当前回合", "会话合计", "9.0 tok/s", "500"] {
            assert!(app.shows(key), "{key}")
        }
        assert_eq!(ids(&app), first);
    }
    // A usage update delivered within the first millisecond can be the
    // last live frame for seconds. The open panel keeps its own time.
    b.update_snapshot(|s| {
        merge_bot_activity(
            s,
            BotActivityNotification::from_params(&json!({
                "workspaceId":ws,"status":"active","activity":{
                    "turnId":"live","conversationId":"","phase":"responding","revision":6,
                    "replyText":"","replyTo":[],
                    "startedAtMs":chrono::Utc::now().timestamp_millis()-1500,
                    "elapsedMs":0,"runtimeContextUsage":{"used":17,"size":258400},
                    "usage":{"inputTokens":8,"cacheReadTokens":5,"outputTokens":4}
                }
            }))
            .unwrap(),
        )
    });
    app.wait_for("38% · 5").unwrap();
    assert!(!app.shows("耗时") && app.screen().texts().iter().any(|t| t.contains("tok/s")));
    assert_eq!(ids(&app), first);
}

#[test]
fn quoted_user_reply_stays_right_aligned_with_stripped_preview_and_visible_body() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let body = "请先保留原始记录。";
    let (app, _, _) = mount(
        json!({"messages":[{"id":"q","role":"user","content":body,"quoteRefs":[{"messageId":"r","senderName":"大皮","excerpt":"### 标题 **加粗** `code`"}]}]}),
        860.,
    );
    let bounds = |key: &str| {
        app.screen()
            .layout_nodes()
            .into_iter()
            .find(|n| n.test_id.as_deref() == Some(key))
            .unwrap()
            .bounds
    };
    let q = bounds("user-body-q");
    let c = bounds("conversation-list");
    assert!(
        q.size.width.0 <= 0.78 * c.size.width.0
            && (c.origin.x.0 + c.size.width.0 - q.origin.x.0 - q.size.width.0).abs() < 30.,
        "{q:?} {c:?}"
    );
    assert!((60.0..160.0).contains(&q.size.height.0), "{q:?}");
    assert!(
        app.shows("大皮") && !app.shows("引用 大皮") && app.shows(body),
        "{:?}",
        app.screen().texts()
    );
    assert!(
        app.screen()
            .texts()
            .iter()
            .any(|s| s.contains("标题 加粗 code"))
    );
}
#[test]
fn work_panel_recovers_unresolved_matters_and_keeps_disclosures() {
    use crate::rpc::{
        LocalizedText, MatterPresentationPhase as Phase, MatterPresentationV1, MatterProjectionItem,
    };
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, ws) = mount(
        json!({"messages":[{"id":"draft-anchor","role":"user","content":"查看执行进度"}]}),
        1020.,
    );
    let row = |n: u64, phase, status: &str| MatterProjectionItem {
        matter_id: format!("fixture-{n}"),
        number: Some(n),
        title: format!("分组测试 {n}"),
        archived: matches!(n, 91 | 95),
        presentation: Some(MatterPresentationV1 {
            phase,
            badge_label: LocalizedText::new(status, status),
            ..Default::default()
        }),
        ..Default::default()
    };
    b.update_snapshot(|s| {
        let p = s.projections.entry(ws.clone()).or_default();
        p.wire.archived_total = Some(91);
        p.items = vec![
            row(91, Phase::Cancelled, "已取消"),
            row(92, Phase::NeedsUser, "有未提交改动"),
            row(93, Phase::Settling, "整理汇报中"),
            row(94, Phase::Queued, "未启动"),
            row(95, Phase::Failed, "执行中断"),
        ];
    });
    app.wait_for("4 项未结").unwrap();
    let order = [
        "group-attention",
        "matter-95",
        "matter-92",
        "group-active",
        "matter-93",
        "group-queued",
        "matter-94",
        "group-history",
    ];
    let positions = order.map(|id| {
        app.screen()
            .layout(&format!("id:work-{id}"))
            .unwrap()
            .unwrap()
            .bounds
            .origin
            .y
            .0
    });
    assert!(positions.windows(2).all(|y| y[0] < y[1]), "{positions:?}");
    assert!(app.shows("执行中断") && app.shows("91") && app.shows("已折叠"));
    app.press("id:work-group-history").unwrap();
    app.wait_for("已取消").unwrap();
    app.press("id:work-group-attention").unwrap();
    app.wait_for_gone("执行中断", Duration::from_secs(1))
        .unwrap();
    assert!(app.shows("4 项未结") && app.shows("整理汇报中") && app.shows("已取消"));

    app.press("id:work-matter-93").unwrap();
    b.update_snapshot(|s| {
        use crate::state::reads::matter_detail_key;
        s.matter_detail_errors.insert(
            matter_detail_key("other-workspace", "fixture-93"),
            "其他工作区读取失败".into(),
        );
        s.matter_detail_errors.insert(
            matter_detail_key(&ws, "fixture-93"),
            "原任务书 93 读取失败".into(),
        );
    });
    app.wait_for("原任务书 93 读取失败").unwrap();
    assert!(!app.shows("其他工作区读取失败"));
    app.press("id:matter-detail-error-back").unwrap();
    app.wait_for("4 项未结").unwrap();
    assert!(!app.shows("执行中断") && app.shows("已取消"));

    // Same Matter resumes. A background refresh must not undo the user's disclosure.
    b.update_snapshot(|s| {
        let p = s.projections.get_mut(&ws).unwrap();
        p.items[4] = row(95, Phase::Running, "恢复执行中");
        p.wire.archived_total = Some(92);
    });
    app.wait_for("恢复执行中").unwrap();
    assert!(!app.shows("有未提交改动") && app.shows("已取消") && app.shows("92"));
    b.update_snapshot(|s| s.projections.get_mut(&ws).unwrap().wire.archived_total = Some(93));
    app.wait_for("93").unwrap();
    app.press("id:work-group-attention").unwrap();
    app.wait_for("有未提交改动").unwrap();

    b.update_snapshot(|s| {
        let p = s.projections.get_mut(&ws).unwrap();
        p.items = vec![row(95, Phase::Done, "已完成")];
        p.wire.archived_total = Some(1);
    });
    app.wait_for("当前没有未结任务书").unwrap();
    assert!(app.shows("0 项未结") && app.shows("已完成"));
    for id in ["attention", "active", "queued"] {
        assert!(
            app.screen()
                .layout(&format!("id:work-group-{id}"))
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn process_panel_and_working_matter_keep_history_mounted() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let command =
        "cargo test --locked --manifest-path apps/desktop-nsh/Cargo.toml --lib conversation_tests";
    let steps:Vec<_>=(0..12).map(|i|json!({"toolCallId":format!("t{i}"),"action":"run_command","target":command,"status":"succeeded","durationMs":if i==0{34}else{39}})).collect();
    let (mut app, b, ws) = mount(
        json!({"messages":[{"id":"m","role":"user","content":"一张图","attachments":[{"id":"a","kind":"image","mimeType":"image/png","name":"a.png","dataUrl":PNG}]},{"id":"r","kind":"agent_reply","content":"已核对","directSteps":steps}]}),
        960.,
    );
    let ids = |app: &Headless| {
        ["bubble-m", "image-a", "conversation-list"].map(|key| {
            app.screen()
                .layout_nodes()
                .into_iter()
                .find(|n| n.test_id.as_deref() == Some(key))
                .unwrap()
                .id
        })
    };
    let first = ids(&app);
    assert!(!app.shows("运行命令"));
    app.press("id:inspect-r").unwrap();
    app.wait_for("id:process-panel").unwrap();
    assert!(
        app.shows("34ms") && app.shows("39ms"),
        "{:?}",
        app.screen().texts()
    );
    app.press("id:process-step-0").unwrap();
    app.press("复制参数").unwrap();
    assert_eq!(app.screen().clipboard(), Some(command));
    assert_eq!(ids(&app), first);
    app.press("宽画布").unwrap();
    app.wait_for("查看完整回复过程").unwrap();
    app.press_key("Escape").unwrap();
    app.wait_for_gone("查看完整回复过程", Duration::from_secs(1))
        .unwrap();
    app.press("返回工作现场").unwrap();
    app.wait_for_gone("id:process-panel", Duration::from_secs(1))
        .unwrap();
    assert_eq!(ids(&app), first);
    b.update_snapshot(|s|{
    let p=s.projections.entry(ws.clone()).or_default();
    p.wire.archived_total=Some(65);
    p.items=vec![serde_json::from_value(json!({"matterId":"fresh","title":"新派发的核对任务","presentation":{"phase":"running","badgeLabel":{"zh":"执行中","en":"Running"}}})).unwrap()];
 });
    app.wait_for("新派发的核对任务").unwrap();
    assert!(
        app.shows("执行中") && app.shows("65") && app.shows("1 项未结"),
        "{:?}",
        app.screen().texts()
    );
    assert_eq!(ids(&app), first);
    for i in 1..=2 {
        let segs:Vec<_>=(0..i).map(|j|json!({"id":format!("l{j}"),"toolName":"read_file","status":if j==i-1{"running"}else{"succeeded"}})).collect();
        b.update_snapshot(|s|merge_bot_activity(s,BotActivityNotification::from_params(&json!({"workspaceId":ws,"status":"active","activity":{"turnId":"t","conversationId":"","phase":"responding","revision":i,"replyText":"核对中","replyTo":[],"segments":segs}})).unwrap()));
        if i == 1 {
            app.wait_for("id:inspect-live:t").unwrap();
            app.press("id:inspect-live:t").unwrap();
        }
        app.wait_for(&format!("id:process-step-{}", i - 1)).unwrap();
        assert_eq!(ids(&app), first);
    }
    app.press("关闭过程记录").unwrap();
    app.wait_for_gone("id:process-panel", Duration::from_secs(1))
        .unwrap();
    assert_eq!(ids(&app), first);
}

#[test]
fn projection_only_attempt_reattaches_and_clears() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, ws) = mount(
        json!({"messages":[{"id":"u","role":"user","inputId":"i","content":"好"}]}),
        900.,
    );
    let publish = |state: &str| {
        b.update_snapshot(|s| {
            let c = s.conversations.get_mut(&ws).unwrap();
            c.logical_conversation_id = "logical".into();
            assert!(c.live_turn.is_none());
            let p = s.projections.entry(ws.clone()).or_default();
            p.wire.logical_conversation_id = "logical".into();
            p.wire.attempts = vec![serde_json::from_value(json!({"inputId":"i","attemptId":"a","state":state,"version":1,"retryable":false,"actionIds":[]})).unwrap()];
            let bot = s.bots.iter_mut().find(|b| b.workspace_id == ws).unwrap();
            bot.state.running = 0;
            bot.state.needs_you = 1;
        })
    };
    for end in ["answered", "effect_unknown", "failed", "cancelled"] {
        publish("running");
        app.wait_for("id:composer-stop").unwrap();
        app.wait_for("正在处理…").unwrap();
        let snap = b.presentation_snapshot();
        assert!(
            super::runtime_fields::roster_frame(&snap)
                .bots
                .iter()
                .any(|b| b.workspace_id == ws && b.state.running > 0)
        );
        publish(end);
        app.wait_for("id:composer-send").unwrap();
        app.wait_for_gone("正在处理…", Duration::from_secs(1))
            .unwrap();
    }
    publish("preparing");
    app.wait_for("id:composer-stop").unwrap();
    b.update_snapshot(|s| {
        s.conversations
            .get_mut(&ws)
            .unwrap()
            .messages
            .push(crate::rpc::ConversationMessage {
                id: "reply".into(),
                role: ConversationRole::Assistant,
                content: "完成".into(),
                reply_to: vec!["i".into()],
                ..Default::default()
            })
    });
    app.wait_for("id:composer-send").unwrap();
}

fn trace_harness() -> (Headless, Arc<RuntimeBridge>, String) {
    let steps:Vec<_>=(0..20).map(|i|json!({"toolCallId":format!("s{i}"),"action":if i==2{"MCP Tool worker_start".to_owned()}else if i==1{"rg -n query".into()}else{format!("File ../../../test/step-{i}.rs")},"target":"{}","status":if i==2{"failed"}else{"succeeded"},"offsetMs":100+i*500,"durationMs":25})).collect();
    let (mut app, b, ws) = mount(
        json!({"messages":[{"id":"r","kind":"agent_reply","content":"已核对","meta":{"durationMs":10000},"directSteps":steps}]}),
        860.,
    );
    app.press("id:inspect-r").unwrap();
    app.wait_for("id:trace-waterfall").unwrap();
    (app, b, ws)
}
#[test]
fn frameless_process_header_aligns_with_conversation_across_themes() {
    use crate::{
        state::AppCommand,
        ui::theme::{CARD_HEADER_HEIGHT, FrostTheme},
    };
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, bridge, _) = trace_harness();
    let mut colors = Vec::new();
    for theme in [FrostTheme::Paper, FrostTheme::Obsidian, FrostTheme::Paper] {
        bridge.send_ui_command(AppCommand::SetTheme(theme));
        app.wait(Duration::from_millis(120)).unwrap();
        let bounds = |id: &str| app.screen().layout(id).unwrap().unwrap().bounds;
        let style = |id: &str| app.screen().view_style(id).unwrap().unwrap();
        let line = |id: &str| {
            let rect = bounds(id);
            let header = style(id);
            assert_eq!(rect.size.height, px(CARD_HEADER_HEIGHT));
            assert_eq!(header.border_widths[2], px(0.));
            (
                rect.origin.y.0 + rect.size.height.0 - header.border_widths[2].0,
                style("id:process-panel").background_color,
            )
        };
        let process = line("id:process-header");
        assert_eq!(process, line("id:conversation-header"));
        colors.push(process.1);
        let card = bounds("id:process-panel");
        let header = bounds("id:process-header");
        assert_eq!(header.origin.x.0, card.origin.x.0);
        assert_eq!(header.size.width.0, card.size.width.0);
    }
    assert_ne!(colors[0], colors[1]);
    assert_eq!(colors[0], colors[2]);
}

#[test]
fn trace_panel_switches_theme_and_resizes() {
    use crate::{state::AppCommand, ui::theme::FrostTheme};
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, _) = trace_harness();
    let mut colors = Vec::new();
    for (theme, width) in [
        (FrostTheme::Paper, 330),
        (FrostTheme::Obsidian, 392),
        (FrostTheme::Paper, 355),
    ] {
        b.send_ui_command(AppCommand::SetTheme(theme));
        app.wait(Duration::from_millis(120)).unwrap();
        b.update_snapshot(|s| s.column_widths = Some([240, width]));
        app.wait(Duration::from_millis(160)).unwrap();
        let card = app
            .screen()
            .view_style("id:process-panel")
            .unwrap()
            .unwrap();
        let inner = app
            .screen()
            .view_style("id:trace-overview")
            .unwrap()
            .unwrap();
        let bounds = app
            .screen()
            .layout("id:process-panel")
            .unwrap()
            .unwrap()
            .bounds;
        assert_eq!(bounds.size.width.0, width as f32);
        let bounds_of = |id: &str| app.screen().layout(id).unwrap().unwrap().bounds;
        let left = bounds_of("id:left-header");
        let right = bounds_of("id:process-header");
        assert!(
            (left.origin.y.0 + left.size.height.0 / 2.
                - right.origin.y.0
                - right.size.height.0 / 2.)
                .abs()
                <= 1.
        );
        assert!(
            (bounds_of("id:pinned-plate").origin.y.0 - bounds_of("id:trace-overview").origin.y.0)
                .abs()
                <= 1.
        );
        let chart = bounds_of("id:trace-waterfall");
        assert!(chart.size.height.0 <= 68.);
        for track in ["id:trace-model-track", "id:trace-tool-track"] {
            assert_eq!(bounds_of(track).size.height.0, 8.);
        }
        assert_eq!(card.background_color.unwrap() & 255, 255);
        assert_ne!(card.background_color, inner.background_color);
        assert_eq!(card.corner_radii[0].0, 0.);
        assert!(inner.corner_radii[0].0 > 0.);
        colors.push((card.background_color, inner.background_color));
    }
    assert_ne!(colors[0], colors[1]);
    assert_eq!(colors[0], colors[2]);
}
#[test]
fn trace_bar_clears_filter_and_reveals_grouped_step() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, _, _) = trace_harness();
    assert!(app.shows("0s") && app.shows("5.0s") && app.shows("10.0s"));
    app.press("已查看 2 处文件或代码定义，未作修改").unwrap();
    app.wait_for("id:process-step-1").unwrap();
    app.press("1 处失败").unwrap();
    assert!(!app.screen().matches("id:process-step-1").unwrap());
    app.press("id:trace-bar-19").unwrap();
    app.wait_for("完整工具名").unwrap();
    app.wait(Duration::from_millis(250)).unwrap();
    assert!(app.shows("File ../../../test/step-19.rs"));
    assert!(
        !app.screen()
            .layout("id:process-step-19")
            .unwrap()
            .unwrap()
            .clipped
    );
}

#[test]
fn locale_picker_is_immediate_before_persistence() {
    use crate::{rpc::SettingsSection, state::AppCommand};
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, _) = mount(
        json!({"messages":[{"id":"msg","kind":"agent_reply","content":"test"}]}),
        860.,
    );
    let mut worker = b.test_worker();
    b.send_ui_command(AppCommand::OpenSettingsSection(SettingsSection::General));
    app.wait_for("界面语言").unwrap();
    for (old, new, nav, title, field) in [
        (
            "中文",
            "English",
            "Appearance",
            "General",
            "Interface language",
        ),
        ("English", "中文", "外观", "通用", "界面语言"),
    ] {
        app.press(old).unwrap();
        app.wait(Duration::from_millis(40)).unwrap();
        app.choose_menu_item(new).unwrap();
        app.wait(Duration::from_millis(60)).unwrap();
        assert!(
            app.shows(nav) && app.shows(title) && app.shows(field),
            "{:?}",
            app.screen().texts()
        );
    }
    let mut revisions = Vec::new();
    while let Ok(cmd) = worker.try_recv() {
        if let AppCommand::SetLocale { revision, locale } = cmd {
            revisions.push((revision, locale))
        }
    }
    assert_eq!(
        revisions,
        [(1, "en-US".to_owned()), (2, "zh-CN".to_owned())]
    );
    b.locale_saved(1, "en-US".into(), true);
    assert_eq!(b.snapshot().locale, "zh-CN");
    b.locale_saved(2, "zh-CN".into(), false);
    assert_eq!(b.snapshot().locale, "en-US");
    assert!(b.snapshot().command_error.is_some());
}

#[test]
fn bot_drawer_keeps_brain_during_refresh_and_applies_runtime_before_save() {
    use crate::{
        rpc::{RuntimeBinding, RuntimeEngineOption, RuntimeModelOption},
        state::AppCommand,
    };
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, ws) = mount(
        json!({"messages":[{"id":"msg","kind":"agent_reply","content":"hello"}]}),
        860.,
    );
    let mut worker = b.test_worker();
    b.update_snapshot(|s| {
        let effort = vec!["low".to_owned(), "high".to_owned()];
        s.runtime_catalog.loaded = true;
        s.runtime_catalog.engines = vec![RuntimeEngineOption {
            kind: "codex".into(),
            id: "codex".into(),
            display_name: "Codex".into(),
            admitted: true,
            instance_id: Some("codex-test".into()),
            supported_efforts: effort.clone(),
            models: ["First", "Second"]
                .into_iter()
                .map(|label| RuntimeModelOption {
                    id: label.into(),
                    label: label.into(),
                    is_default: label == "First",
                    supported_efforts: effort.clone(),
                    default_effort: Some("low".into()),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }];
        let bot = s
            .bots
            .iter_mut()
            .find(|bot| bot.workspace_id == ws)
            .unwrap();
        bot.active_runtime_binding = Some(RuntimeBinding {
            kind: "codex".into(),
            instance_id: Some("codex-test".into()),
            model: Some("First".into()),
            effort: Some("low".into()),
            ..Default::default()
        });
        bot.profile.runtime_binding = Some(RuntimeBinding {
            kind: "peer".into(),
            model: Some("Legacy".into()),
            ..Default::default()
        });
    });
    app.wait(Duration::from_millis(40)).unwrap();
    b.send_ui_command(AppCommand::SetBotDrawerOpen(true));
    app.wait_for("随机搭配").unwrap();
    assert!(!app.shows("角标对照 · Peer Core 留白") && !app.shows("保存"));
    app.press("大脑").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    assert!(app.shows("执行引擎与思考力度"));
    app.press("id:bot-drawer >> First · 低").unwrap();
    app.wait_for("Second").unwrap();
    app.press("Second").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    assert!(
        app.screen()
            .texts()
            .windows(2)
            .any(|w| w[0] == "Second" && w[1] == "· 低"),
        "{:?}",
        app.screen().texts()
    );
    app.press("高").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    assert!(
        app.screen()
            .texts()
            .windows(2)
            .any(|w| w[0] == "Second" && w[1] == "· 高")
            && app.shows("执行引擎与思考力度")
    );
    let mut revisions = vec![];
    while let Ok(cmd) = worker.try_recv() {
        if let AppCommand::SwitchConversationRuntime {
            workspace_id,
            binding,
            ..
        } = cmd
        {
            assert_eq!(workspace_id, ws);
            revisions.push(binding);
        }
    }
    assert_eq!(revisions.len(), 2);
    let saved = b.presentation_snapshot();
    let bot = saved.bots.iter().find(|b| b.workspace_id == ws).unwrap();
    assert_eq!(bot.active_runtime_binding.as_ref(), revisions.last());
    assert_eq!(
        saved.conversations[&ws].active_runtime.as_ref(),
        revisions.last()
    );
    assert_eq!(
        bot.profile
            .runtime_binding
            .as_ref()
            .unwrap()
            .model
            .as_deref(),
        Some("Legacy")
    );
    b.send_worker_command(AppCommand::SwitchConversationRuntime {
        selection: None,
        workspace_id: ws.clone(),
        conversation_id: None,
        binding: RuntimeBinding {
            model: Some("First".into()),
            ..revisions[0].clone()
        },
    });
    app.wait_for("id:bot-drawer >> First · 低").unwrap();
    assert!(!app.shows("随机搭配"));
}

#[test]
fn roster_drawer_keeps_drafts_and_scopes_edits_to_the_displayed_revision() {
    use crate::state::AppCommand;
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, bridge, ws) = mount(
        json!({"messages":[{"id":"msg","kind":"agent_reply","content":"hello"}]}),
        980.,
    );
    let mut worker = bridge.test_worker();
    bridge.update_snapshot(|s| {
        s.runtime_catalog
            .engines
            .push(crate::rpc::RuntimeEngineOption {
                id: "acp-opencode".into(),
                kind: "acp".into(),
                instance_id: Some("acp-opencode".into()),
                acp_product_id: Some("opencode".into()),
                admitted: true,
                ..Default::default()
            });
        s.runtime_catalog.loaded = true;
    });
    let update = |rev: u64, id: &str, saved: Option<String>| {
        bridge.update_snapshot(|s| {
            let state = s.subagent_rosters.entry(ws.clone()).or_default();
            state.data = json!({"registrationId":"primary","revision":rev,"allowChatRosterEdit":true,
                "items":[{"id":"photo","name":id,"runtimeInstanceId":"acp-opencode","modelId":"auto",
                          "description":"校对画面","available":true,"state":"ready"}]});
            state.saved = saved;
            s.subagent_rosters.entry("other".into()).or_default().data =
                json!({"registrationId":"other","revision":99,"items":[{"id":"alien","name":"其他专属"}]});
        });
    };
    update(1, "画面核对", None);
    bridge.send_ui_command(AppCommand::SetBotDrawerOpen(true));
    app.wait_for("随机搭配").unwrap();
    app.press("大脑").unwrap();
    app.wait_for("画面核对").unwrap();
    assert!(!app.shows("其他专属"));
    app.press("id:bot-drawer >> 添加").unwrap();
    app.wait_for("保存").unwrap();
    app.press("id:bot-drawer >> 保存").unwrap();
    app.wait_for("请填写完整信息并选择执行引擎和模型。")
        .unwrap();
    app.press("id:bot-drawer >> 取消").unwrap();
    app.press("id:bot-drawer >> 编辑 >> nth=0").unwrap();
    app.wait_for("保存").unwrap();
    bridge.update_snapshot(|s| {
        let state = s.subagent_rosters.get_mut(&ws).unwrap();
        state.data["revision"] = json!(2);
        state.unconfirmed = true;
    });
    app.wait_for("id:bot-drawer >> 重新读取").unwrap();
    assert!(!app.shows("已核对新值，保留草稿"));
    assert!(app.press("id:bot-drawer >> 保存").is_err());
    while let Ok(command) = worker.try_recv() {
        assert!(!matches!(command, AppCommand::BotRoster(_, Some(_))));
    }
    app.press("id:bot-drawer >> 重新读取").unwrap();
    assert!(
        std::iter::from_fn(|| worker.try_recv().ok())
            .any(|cmd| matches!(cmd, AppCommand::BotRoster(target, None) if target == ws))
    );
    bridge.update_snapshot(|s| s.subagent_rosters.get_mut(&ws).unwrap().unconfirmed = false);
    update(2, "更新画面", None);
    app.wait_for("更新画面").unwrap();
    app.wait_for("已核对新值，保留草稿").unwrap();
    assert!(app.shows("保存") && !app.shows("其他专属"));
    app.press("id:bot-drawer >> 保存").unwrap();
    let mut next = || loop {
        match worker.try_recv().unwrap() {
            AppCommand::BotRoster(target, Some(body)) => {
                assert_eq!(target, ws);
                assert_eq!(body["registrationId"], "primary");
                break body;
            }
            AppCommand::SwitchConversationRuntime { .. } => panic!("draft switched main chat"),
            _ => {}
        }
    };
    let edit = next();
    assert_eq!(edit["expectedRevision"], 1);
    assert_eq!(edit["edit"]["item"]["name"], "画面核对");
    assert_eq!(edit["edit"]["item"]["modelId"], "auto");
    bridge.update_snapshot(|s| {
        let state = s.subagent_rosters.get_mut(&ws).unwrap();
        state.error = Some("配置已更新".into());
        state.failed = edit["operationId"].as_str().map(str::to_owned);
    });
    app.wait_for("配置已更新").unwrap();
    assert!(app.shows("保存"));
    app.press("id:bot-drawer >> 取消").unwrap();
    app.press("id:bot-drawer >> 移除").unwrap();
    app.wait_for("确认移除").unwrap();
    app.press("确认移除").unwrap();
    let remove = next();
    assert_eq!(remove["expectedRevision"], 2);
    assert_eq!(remove["edit"], json!({"action":"remove","id":"photo"}));
    bridge.update_snapshot(|s| {
        let state = s.subagent_rosters.get_mut(&ws).unwrap();
        state.saved = remove["operationId"].as_str().map(str::to_owned);
        state.error = None;
        state.data["items"] = json!([]);
        state.data["revision"] = json!(3);
    });
    app.wait_for("暂无专属子 Agent，可点击「添加」或在对话中配置。")
        .unwrap();
    app.press("允许对话修改点名册").unwrap();
    let toggle = next();
    assert_eq!(toggle["expectedRevision"], 3);
    assert_eq!(
        toggle["edit"],
        json!({"action":"setEditAllowed","allowed":false})
    );
}

#[test]
fn dense_waterfall_keeps_a_single_pair_of_tracks() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for count in [3, 29, 100] {
        let steps:Vec<_>=(0..count).map(|i|json!({"toolCallId":format!("dense{i}"),"action":"read_file","status":if i==1{"failed"}else{"succeeded"},"offsetMs":100+i*25,"durationMs":15})).collect();
        let (mut app, _, _) = mount(
            json!({"messages":[{"id":"r","kind":"agent_reply","content":"完成","meta":{"durationMs":196400},"directSteps":steps}]}),
            860.,
        );
        app.press("id:inspect-r").unwrap();
        app.wait_for("id:trace-waterfall").unwrap();
        let bounds = |id: &str| app.screen().layout(id).unwrap().unwrap().bounds;
        let chart = bounds("id:trace-waterfall");
        assert!(
            (52.0..=68.).contains(&chart.size.height.0),
            "{count} steps {chart:?}"
        );
        let models = bounds("id:trace-model-track");
        let tools = bounds("id:trace-tool-track");
        assert_eq!((models.size.height.0, tools.size.height.0), (8., 8.));
        assert_eq!(models.origin.x, tools.origin.x);
        assert!(
            models.origin.y < tools.origin.y && tools.origin.y < bounds("id:trace-axis").origin.y
        );
        for i in 0..count {
            assert_eq!(
                bounds(&format!("id:trace-bar-{i}")).origin.y,
                tools.origin.y
            );
        }
        assert!(app.shows("1m38.2s") && app.shows("3m16.4s") && app.shows("未记录"));
    }
}

#[test]
fn bot_name_debounces_and_flushes_on_tab_change() {
    use crate::state::AppCommand;
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, ws) = mount(
        json!({"messages":[{"id":"msg","kind":"agent_reply","content":"hello"}]}),
        860.,
    );
    let mut worker = b.test_worker();
    b.send_ui_command(AppCommand::SetBotDrawerOpen(true));
    app.wait_for("随机搭配").unwrap();
    let mut names = || {
        let mut names = vec![];
        while let Ok(cmd) = worker.try_recv() {
            if let AppCommand::UpdateBotProfile {
                workspace_id,
                display_name: Some(name),
                avatar: None,
                ..
            } = cmd
            {
                assert_eq!(workspace_id, ws);
                names.push(name);
            }
        }
        names
    };
    app.type_text("bot-display-name", "ABC").unwrap();
    app.wait(Duration::from_millis(100)).unwrap();
    assert!(names().is_empty());
    app.wait(Duration::from_millis(300)).unwrap();
    let saved = names();
    assert_eq!(saved.len(), 1);
    assert!(saved[0].contains("ABC"));
    app.type_text("bot-display-name", "Z").unwrap();
    app.press("大脑").unwrap();
    app.wait(Duration::from_millis(60)).unwrap();
    assert_eq!(names().len(), 1);
    app.wait(Duration::from_millis(400)).unwrap();
    assert!(names().is_empty());
}

fn busy_composer() -> (Headless, Arc<RuntimeBridge>, String) {
    busy_composer_for(RuntimeBridge::new_isolated(), "conversation", |_| {})
}

fn busy_composer_for(
    bridge: Arc<RuntimeBridge>,
    logical: &str,
    prepare: impl FnOnce(&mut crate::state::RuntimeSnapshot),
) -> (Headless, Arc<RuntimeBridge>, String) {
    let (mut app, bridge, ws) = mount_source(
        json!({"messages":[{"id":"first","role":"user","content":"第一条"}]}),
        860.,
        bridge,
        true,
        Some(logical),
        prepare,
    );
    app.wait_for("id:composer-send").unwrap();
    bridge.update_snapshot(|s| {
        s.column_widths = Some([300, 550]);
        merge_bot_activity(
            s,
            BotActivityNotification::from_params(&json!({
                "workspaceId": ws,
                "status": "active",
                "activity": {
                    "turnId": "running",
                    "conversationId": logical,
                    "revision": 1,
                    "phase": "responding",
                    "replyText": "",
                    "replyTo": []
                }
            }))
            .unwrap(),
        );
    });
    app.wait_for("id:composer-stop").unwrap();
    assert!(!app.screen().matches("id:composer-send").unwrap());
    (app, bridge, ws)
}

fn paste_image(app: &mut Headless) {
    let mut ev = nsh_core::PasteEvent::new("");
    ev.files.push(nsh_core::PastedFile::new(
        "clip.png",
        "image/png",
        nsh_core::image::rgba_png(1, 1, &[229, 57, 53, 255]),
    ));
    app.paste("id:message-editor", &ev).unwrap();
    app.wait_for("id:composer-send").unwrap();
    app.wait_for("id:composer-stop").unwrap();
}

#[test]
fn busy_composer_queues_enter_then_click_without_stopping() {
    use crate::state::AppCommand;
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    // Both builds need a real queue receipt before the editor relinquishes its draft.
    let owner = crate::ui::queue_fixture::owner::QueueOwner::global();
    let (mut app, b, ws) = busy_composer_for(owner.view_bridge(), &owner.logical, |s| {
        let ws = default_bot(&s.bots).unwrap().workspace_id.clone();
        let thread = s.conversations.remove(&ws).unwrap();
        s.conversations.insert(owner.workspace.clone(), thread);
        let bot = s.bots.iter_mut().find(|b| b.workspace_id == ws).unwrap();
        bot.workspace_id = owner.workspace.clone();
        bot.bot_id = owner.workspace.clone();
        owner.mount(s);
    });
    let mut worker = b.test_worker();
    let mut ids = Vec::new();
    let mut submitted = std::collections::HashSet::new();
    assert!(b.snapshot().capture_input_source(&ws).is_some());
    for (i, body) in ["第二条", "第三条"].into_iter().enumerate() {
        paste_image(&mut app);
        app.type_text("id:message-editor", body).unwrap();
        let bounds = |id: &str| app.screen().layout(id).unwrap().unwrap().bounds;
        let stop = bounds("id:composer-stop");
        let send = bounds("id:composer-send");
        let editor = bounds("id:message-editor");
        assert!(stop.origin.x.0 + stop.size.width.0 < send.origin.x.0);
        assert!(
            send.origin.x.0 + send.size.width.0 <= editor.origin.x.0 + editor.size.width.0 + 1.
        );
        if i == 0 {
            app.press_key("Enter").unwrap();
        } else {
            app.press("id:composer-send").unwrap();
        }
        while let Ok(cmd) = worker.try_recv() {
            if matches!(cmd, AppCommand::SendBotMessage { .. }) {
                owner.project_command(&b, &cmd, peer_store::matter::v11::DeliveryEngineKind::Peer);
            }
            match cmd {
                AppCommand::SendBotMessage {
                    source,
                    input_id,
                    workspace_id,
                    text,
                    attachments,
                    ..
                } => {
                    assert!(source.is_some());
                    assert!(!input_id.is_empty() && submitted.insert(input_id));
                    assert_eq!(workspace_id, ws);
                    assert_eq!(text, body);
                    assert_eq!(attachments.len(), 1);
                    assert_eq!(attachments[0].name, "clip.png");
                }
                AppCommand::StopBotResponse { .. } => panic!("sending stopped the active reply"),
                _ => {}
            }
        }
        assert_eq!(submitted.len(), i + 1);
        // Keep the original tray and clearing assertions. A command observer
        // alone cannot supply a Core receipt or a projected queue.
        app.wait_for_gone("id:composer-send", Duration::from_secs(1))
            .unwrap();
        app.wait_for("排队消息").unwrap();
        // A client without negotiated queue controls still owns the same
        // admitted item and uses the view-only tray copy.
        let (visible, absent) = if cfg!(any(feature = "local-acceptance", feature = "local-daily"))
        {
            ("智能体完成工作后发送", "当前版本仅支持查看")
        } else {
            ("当前版本仅支持查看", "智能体完成工作后发送")
        };
        app.wait_for(visible).unwrap();
        assert!(!app.screen().matches(absent).unwrap());
        app.wait_for(body).unwrap();
        app.wait_for("id:composer-stop").unwrap();
        while let Ok(cmd) = worker.try_recv() {
            if let AppCommand::StopBotResponse { .. } = cmd {
                panic!("sending stopped the active reply");
            }
        }
        let conv_id = b.snapshot().main_runtime_conversation_id(&ws).unwrap();
        let qkey = crate::state::worker_queue::QueueTargetKey::main_chat(ws.clone(), conv_id);
        let qstate = b.worker_queues.get(&qkey);
        assert_eq!(
            qstate.drain_policy,
            peer_contract::worker_delivery::QueueDrainPolicyWire::Auto
        );
        assert_eq!(qstate.items.len(), i + 1);
        let item = &qstate.items[i];
        assert_eq!(item.full_text, body);
        assert_eq!(item.attachments.len(), 1);
        assert_eq!(item.attachments[0].name, "clip.png");
        ids.push(item.queue_id.clone());
    }
    assert_ne!(ids[0], ids[1]);
    let snap = b.snapshot();
    let thread = &snap.conversations[&ws];
    assert_eq!(thread.live_turn.as_ref().unwrap().turn_id, "running");
    // Anti-reordering rule (ADR 175): queued items stay in the tray and NEVER appear prematurely in upper display_rows!
    for body in ["第二条", "第三条"] {
        assert!(
            !thread.messages.iter().any(|m| m.content == body),
            "queued message `{body}` must not appear prematurely in conversation stream"
        );
    }
}

#[test]
fn busy_composer_stop_targets_active_turn_and_keeps_draft() {
    use crate::state::AppCommand;
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, ws) = busy_composer();
    let mut worker = b.test_worker();
    app.type_text("id:message-editor", "保留草稿").unwrap();
    app.wait_for("id:composer-send").unwrap();
    paste_image(&mut app);
    app.press("停止回复").unwrap();
    let mut stops = vec![];
    while let Ok(cmd) = worker.try_recv() {
        match cmd {
            AppCommand::StopBotResponse {
                workspace_id,
                turn_id,
            } => stops.push((workspace_id, turn_id)),
            AppCommand::SendBotMessage { .. } => panic!("stop submitted the draft"),
            _ => {}
        }
    }
    assert_eq!(stops, [(ws, Some("running".to_owned()))]);
    assert_eq!(
        app.screen().input_text("id:message-editor").unwrap(),
        Some("保留草稿")
    );
    app.wait_for("id:composer-send").unwrap();
}

#[test]
fn busy_composer_respects_newline_composition_and_empty_drafts() {
    use crate::state::AppCommand;
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, _) = busy_composer();
    let mut worker = b.test_worker();
    let editor = "id:message-editor";
    app.type_text(editor, "  ").unwrap();
    app.press_key("Enter").unwrap();
    app.wait_for_gone("id:composer-send", Duration::from_secs(1))
        .unwrap();
    app.type_text(editor, "补充").unwrap();
    app.press_key("Shift+Enter").unwrap();
    assert!(
        app.screen()
            .input_text(editor)
            .unwrap()
            .unwrap()
            .ends_with('\n')
    );
    app.compose(editor, "说明").unwrap();
    app.press_key("Enter").unwrap();
    app.wait_for("id:composer-send").unwrap();
    while let Ok(cmd) = worker.try_recv() {
        assert!(!matches!(
            cmd,
            AppCommand::SendBotMessage { .. } | AppCommand::StopBotResponse { .. }
        ));
    }
}

fn has_node(app: &Headless, id: &str) -> bool {
    app.screen()
        .layout_nodes()
        .iter()
        .any(|n| n.test_id.as_deref() == Some(id))
}

fn local_settings_core(home: &std::path::Path) -> crate::rpc::PeerRpcClient {
    let cfg = peer_core_rpc::LocalCoreClientConfig::new(home)
        .with_transport(peer_core_rpc::TransportMode::Stdio)
        .with_binary_path(std::path::PathBuf::from(
            std::env::var_os("PEER_CORE_BINARY_PATH").unwrap(),
        ))
        .with_client_info("peer-desktop", env!("CARGO_PKG_VERSION"))
        .with_heartbeat_interval(None)
        .with_reverse_host(crate::rpc::build_nsh_reverse_host_handler(
            |_| Ok(()),
            |_| {},
        ));
    tokio::task::block_in_place(|| {
        tokio::runtime::Handle::current().block_on(crate::rpc::PeerRpcClient::connect(cfg))
    })
    .unwrap()
}

fn assert_probe_row(
    app: &mut Headless,
    b: &RuntimeBridge,
    row: &peer_contract::responses::Provider,
) {
    let snap = b.snapshot();
    let entry = snap
        .providers
        .iter()
        .find(|p| Some(&p.group_id) == row.group_id.as_ref())
        .unwrap()
        .model_entries
        .iter()
        .find(|e| e.id == row.id)
        .unwrap();
    assert_eq!(snap.model_feedback[&row.id]["ok"], false);
    assert_eq!(entry.model, row.model.as_deref().unwrap());
    assert_eq!(entry.context_window, row.context_window);
    assert_eq!(
        entry.supports_reasoning,
        row.supports_reasoning == Some(true)
    );
    assert_eq!(entry.supports_vision, row.supports_vision == Some(true));
    let mut parts = vec!["连接失败，请检查密钥和地址", row.model.as_deref().unwrap()];
    if let Some(size) = row.context_window {
        assert_eq!(size, 1_000_000);
        parts.push("1M 上下文");
    }
    if row.supports_reasoning == Some(true) {
        parts.push("深度推理");
    }
    if row.supports_vision == Some(true) {
        parts.push("视觉理解");
    }
    let exact = parts.join(" · ");
    app.wait_for(&exact).unwrap();
    let texts = app.screen().texts();
    assert_eq!(
        texts.iter().filter(|line| **line == exact).count(),
        1,
        "{texts:?}"
    );
}

#[test]
fn r19_capability_lines_follow_each_groups_snapshot() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, _) = mount(
        json!({"messages":[{"id":"settings","role":"user","content":"设置"}]}),
        1280.,
    );
    for (i, patch) in [
        json!({}),
        json!({"supportsReasoning":false,"supportsVision":false}),
        json!({"supportsReasoning":true}),
        json!({"supportsVision":true}),
        json!({"contextWindow":1000000,"supportsVision":true,"supportsReasoning":true}),
        json!({}),
    ]
    .into_iter()
    .enumerate()
    {
        let mut row = json!({"id":"model-2","groupId":"grp-test","name":"Fixture","model":"minimax-m4","modelLabel":"MiniMax M4","enabled":true,"isDefault":true,"channelId":"openai-compatible","provider":"openai","reasoningEffortLevels":["high"]});
        row.as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        let rows: Vec<peer_contract::responses::Provider> =
            serde_json::from_value(json!([row])).unwrap();
        b.update_snapshot(|s| {
            s.providers = crate::rpc::decode_providers_list(&rows);
            s.model_feedback
                .insert("model-2".into(), json!({"ok":false}));
        });
        if i == 0 {
            b.send_ui_command(crate::state::AppCommand::OpenSettingsSection(
                crate::rpc::SettingsSection::Providers,
            ));
        }
        app.settle();
        assert_probe_row(&mut app, &b, &rows[0]);
    }
}

#[test]
fn r19_live_backfill_notification_rereads_current_provider_set() {
    if std::env::var_os("PEER_CORE_BINARY_PATH").is_none() {
        return;
    }
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("cache");
    std::fs::create_dir(&cache).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    std::fs::write(cache.join("models-dev-registry.json"),json!({"schemaVersion":1,"fetchedAt":now,"data":{"openai":{"models":{"r19-local":{"id":"r19-local","reasoning":true,"modalities":{"input":["text","image"]},"limit":{"context":1000000}}}}}}).to_string()).unwrap();
    std::fs::write(dir.path().join("llm-providers.json"),json!({"version":2,
        "channels":[{"id":"grp-test","groupId":"grp-test","name":"Fixture","provider":"openai","channelId":"openai-compatible","authMethod":"api_key","baseUrl":"http://127.0.0.1:1/v1","createdAt":"2026-11-10T08:00:00.000Z"}],
        "models":[{"id":"original","model":"r19-local","modelLabel":"Fixture","groupId":"grp-test","enabled":true,"isDefault":true,"createdAt":"2026-11-10T08:00:00.000Z"}]}).to_string()).unwrap();
    rt.block_on(check_backfill_event(dir.path()));
}

async fn check_backfill_event(home: &std::path::Path) {
    use peer_core_rpc::LocalCoreEvent;
    let rpc = local_settings_core(home);
    let b = RuntimeBridge::new_isolated();
    let mut events = rpc.subscribe_events();
    let before = rpc.llm_providers_groups().await.unwrap();
    assert_eq!(before[0].supports_reasoning, None);
    // Exercise the same connected reader fence as the settings worker.
    let peer_core_rpc::ConnectionState::Connected { generation, .. } = rpc.state() else {
        panic!("backfill requires a connected Core")
    };
    b.update_snapshot(|s| {
        s.connected = true;
        s.generation = generation;
        s.providers = crate::rpc::decode_providers_list(&before);
    });
    // Control the instant of the real Core backfill. No timer or online directory
    // determines which side of the metadata transition this assertion sees.
    let receipt = rpc
        .inner()
        .request("classic.llm.pricing.backfill", json!({}))
        .await
        .unwrap();
    assert_eq!(receipt["updated"], 1);
    let (method, params) = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let LocalCoreEvent::Notification { method, params } = events.recv().await.unwrap()
                && method == peer_contract::registry::LLM_PROVIDERS_CHANGED
                && params["reason"] == "pricing_backfill"
            {
                break (method, params);
            }
        }
    })
    .await
    .expect("missing real backfill event");
    assert!(!b.snapshot().providers[0].model_entries[0].supports_reasoning);
    crate::state::dispatch_test_notification(&rpc, &b, &method, params.clone())
        .await
        .unwrap();
    let snap = b.snapshot();
    let updated = &snap.providers[0].model_entries[0];
    assert_eq!(updated.id, "original");
    assert_eq!(updated.context_window, Some(1_000_000));
    assert!(updated.supports_reasoning && updated.supports_vision);
    // Delay the same notification across deletion and replacement. The
    // consumer must re-read current groups, never restore the old payload.
    rpc.llm_provider_add_model("grp-test", json!({"model":"r19-other"}))
        .await
        .unwrap();
    rpc.llm_provider_remove("original").await.unwrap();
    crate::state::dispatch_test_notification(&rpc, &b, &method, params)
        .await
        .unwrap();
    let snap = b.snapshot();
    let rows = &snap.providers[0].model_entries;
    assert_eq!(rows.len(), 1);
    assert_ne!(rows[0].id, "original");
    assert_eq!(rows[0].model, "r19-other");
    assert!(!rows[0].supports_reasoning);
    rpc.shutdown(true).await.unwrap();
}

#[test]
fn r19_real_model_actions() {
    use crate::{
        rpc::SettingsSection,
        state::AppCommand,
        state_wave4::{handle_wave4_worker_command, refresh_providers_and_catalog},
    };
    if std::env::var_os("PEER_CORE_BINARY_PATH").is_none() {
        return;
    }
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("llm-providers.json");
    let models=["deepseek-chat","qwen4-max","minimax-m4"].into_iter().enumerate().map(|(i,slug)|{
        let mut row=json!({"id":format!("model-{i}"),"model":slug,"modelLabel":(["DeepSeek","Qwen4 Max","MiniMax M4"][i]),"groupId":"grp-test","enabled":true,"isDefault":i==0,"createdAt":"2026-11-10T08:00:00.000Z","metadataSource":"manual","pricingSource":"manual"});
        if i==2 {
            row["supportsReasoning"]=json!(true);
            row["supportsVision"]=json!(true);
            row["contextWindow"]=json!(1_000_000);
        }
        row
    }).collect::<Vec<_>>();
    std::fs::write(&file,json!({"version":2,"channels":[{"id":"grp-test","groupId":"grp-test","name":"Test channel","provider":"openai","channelId":"openai-compatible","authMethod":"api_key","baseUrl":"http://127.0.0.1:1/v1","createdAt":"2026-11-10T08:00:00.000Z"}],"models":models}).to_string()).unwrap();
    let rpc = rt.block_on(async { local_settings_core(dir.path()) });
    let (mut app, b, _) = mount(
        json!({"messages":[{"id":"r","kind":"agent_reply","content":"设置"}]}),
        1280.,
    );
    rt.block_on(refresh_providers_and_catalog(&rpc, &b));
    assert_eq!(b.snapshot().providers[0].model_count, 3);
    b.send_ui_command(AppCommand::OpenSettingsSection(SettingsSection::Providers));
    app.wait_for("Qwen4 Max").unwrap();
    let mut worker = b.test_worker();
    for (key, action) in [
        ("id:remove-model-model-1", "remove"),
        ("id:default-model-model-2", "default"),
        ("id:channel-add-model", "add"),
    ] {
        if action == "add" {
            app.type_text("add-channel-model", "local-extra").unwrap();
        }
        app.press(key).unwrap();
        let cmd = worker.try_recv().unwrap();
        if action == "remove" {
            assert!(
                matches!(&cmd,AppCommand::RemoveProviderModel{provider_id,..} if provider_id=="model-1")
            );
            app.wait_for_gone("Qwen4 Max", Duration::from_secs(2))
                .unwrap();
            assert_eq!(
                b.presentation_snapshot().providers[0].model_entries.len(),
                2
            );
        }
        rt.block_on(handle_wave4_worker_command(&rpc, &b, cmd));
        if action != "add" {
            b.settle_pick();
        }
        let snap = b.snapshot();
        assert_eq!(snap.command_error, None, "{action}");
        rt.block_on(refresh_providers_and_catalog(&rpc, &b));
        let raw = std::fs::read_to_string(&file).unwrap();
        assert!(!raw.contains("qwen4-max"), "{action}");
        let rows = serde_json::from_str::<serde_json::Value>(&raw).unwrap()["models"].clone();
        assert_eq!(
            rows.as_array().unwrap().len(),
            if action == "add" { 3 } else { 2 }
        );
        if action != "remove" {
            assert!(
                rows.as_array()
                    .unwrap()
                    .iter()
                    .any(|v| v["id"] == "model-2" && v["isDefault"] == true)
            );
        }
        let snap = b.snapshot();
        let peer = snap
            .runtime_catalog
            .engines
            .iter()
            .find(|e| e.kind == "peer")
            .unwrap();
        assert!(
            peer.models
                .iter()
                .all(|m| m.model_slug.as_deref() != Some("qwen4-max"))
        );
        assert!(
            snap.providers[0]
                .model_entries
                .iter()
                .all(|m| m.model != "qwen4-max")
        );
        if action == "add" {
            assert!(raw.contains("local-extra"));
            app.wait_for("local-extra").unwrap();
            app.wait_for("渠道可用模型（3）").unwrap();
        } else if action == "remove" {
            app.wait_for("渠道可用模型（2）").unwrap();
        }
    }
    // No vault or credentials are present. Both network actions must report the failure.
    for (button, key) in [
        ("id:test-model-model-2", "model-2"),
        ("拉取目录", "grp-test"),
    ] {
        if key == "grp-test" {
            let groups = rt.block_on(rpc.llm_providers_groups()).unwrap();
            let target = groups.iter().find(|r| r.id == "model-2").unwrap();
            assert_eq!(target.group_id.as_deref(), Some("grp-test"));
            assert_eq!(target.model.as_deref(), Some("minimax-m4"));
            assert_eq!(target.is_default, Some(true));
            assert_eq!(
                (
                    target.context_window,
                    target.supports_reasoning,
                    target.supports_vision
                ),
                (Some(1_000_000), Some(true), Some(true))
            );
            assert_probe_row(&mut app, &b, target);
            // The preceding save toast temporarily overlaps the menu in Headless.
            app.wait_for_gone("已保存", Duration::from_secs(3)).unwrap();
            app.settle();
            app.press("更多操作").unwrap();
            for _ in 0..100 {
                if app.menu().is_some() {
                    break;
                }
                app.wait(Duration::from_millis(16)).unwrap();
            }
            app.choose_menu_item("拉取远端模型目录").unwrap();
        } else {
            app.press(button).unwrap();
        }
        let command = worker.try_recv().unwrap();
        if key == "model-2" {
            assert!(matches!(&command,AppCommand::TestProvider(id) if id==key));
        } else {
            assert!(
                matches!(&command,AppCommand::FetchProviderModels{group_id,..} if group_id==key)
            );
        }
        rt.block_on(handle_wave4_worker_command(&rpc, &b, command));
        assert_eq!(b.snapshot().model_feedback[key]["ok"], false);
    }
    app.wait_for("目录拉取失败，请检查渠道连接").unwrap();
    app.type_text("add-channel-model", "model-by-enter")
        .unwrap();
    app.press_key("Enter").unwrap();
    rt.block_on(handle_wave4_worker_command(
        &rpc,
        &b,
        worker.try_recv().unwrap(),
    ));
    app.wait_for("model-by-enter").unwrap();
    app.press("id:remove-model-model-2").unwrap();
    rt.block_on(handle_wave4_worker_command(
        &rpc,
        &b,
        worker.try_recv().unwrap(),
    ));
    b.settle_pick();
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let after = saved["models"].as_array().unwrap();
    assert!(after.iter().any(|m| m["model"] == "model-by-enter"));
    assert!(
        after
            .iter()
            .all(|m| m["id"] != "model-2" && m["id"] != "model-1")
    );
    assert_eq!(after.iter().filter(|m| m["isDefault"] == true).count(), 1);
    app.press("执行引擎").unwrap();
    app.wait_for("正在读取执行引擎…").unwrap();
    app.press("模型提供商").unwrap();
    app.wait_for("model-by-enter").unwrap();
    assert!(!app.shows("Qwen4 Max"));
    app.press("新增渠道").unwrap();
    for n in 1..4 {
        b.update_snapshot(|s| {
            s.server_version = n.to_string();
            s.providers[0].estimated_spend_usd = Some(n.to_string());
        });
        app.wait(Duration::from_millis(70)).unwrap();
        assert!(app.shows("OpenAI 兼容接口 #2"));
    }
    rt.block_on(rpc.shutdown(true)).unwrap();
}

#[test]
fn r19_real_checkout_actions() {
    use crate::state::{AppCommand, RightPanelRoute};
    let Some(path) = std::env::var_os("PEER_TEST_CHECKOUT_FIXTURE") else {
        return;
    };
    let seed: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let ws = seed["workspaceId"].as_str().unwrap();
    let rpc = rt.block_on(async {
        local_settings_core(std::path::Path::new(seed["home"].as_str().unwrap()))
    });
    rt.block_on(rpc.activate_bot_host()).unwrap();
    let list = rt.block_on(rpc.fenced_checkouts(ws)).unwrap();
    let row = list.candidates.as_deref().unwrap()[0].clone();
    assert_eq!(row.matter_number, Some(61), "{list:?}");
    let mid = row.matter_id.as_deref().unwrap();
    let detail = rt
        .block_on(rpc.matter_get(&crate::rpc::MatterGetRequest {
            workspace_id: ws.into(),
            matter_id: mid.into(),
            after_seq: None,
            activity_limit: 50,
            run_limit: 20,
        }))
        .unwrap()
        .unwrap();
    assert!(detail.is_terminal());
    let (mut app, b, old) = mount(
        json!({"messages":[{"id":"m","role":"user","content":"检查目录"}]}),
        1000.,
    );
    b.update_snapshot(|s| {
        s.bots
            .iter_mut()
            .find(|b| b.workspace_id == old)
            .unwrap()
            .workspace_id = ws.into();
        let thread = s.conversations.remove(&old).unwrap();
        s.conversations.insert(ws.into(), thread);
        s.matter_details.insert(mid.into(), detail);
        let row = serde_json::to_value(&row).unwrap();
        s.fenced_checkouts.insert(ws.into(), vec![row.clone()]);
    });
    b.send_ui_command(AppCommand::SelectWorkspace(ws.into()));
    app.wait_for("id:protected-checkouts").unwrap();
    b.send_ui_command(AppCommand::SetRightPanelRoute(
        RightPanelRoute::MatterDetail(mid.into()),
    ));
    app.wait_for("#61 Cleanup Matter").unwrap();
    assert!(has_node(&app, "protected-checkouts"));
    let node = |app: &Headless| {
        app.screen()
            .layout_nodes()
            .into_iter()
            .find(|n| n.test_id.as_deref() == Some("conversation-list"))
            .unwrap()
            .id
    };
    let before = node(&app);
    let mut worker = b.test_worker();
    app.press("确认删除").unwrap();
    app.wait_for("确认删除工作目录？").unwrap();
    assert!(!has_node(&app, "owner-dirty"));
    let tree = std::path::Path::new(row.worktree_path.as_deref().unwrap());
    std::fs::write(tree.join("draft"), "unsaved").unwrap();
    for dirty in [false, true] {
        if dirty {
            app.wait_for("id:owner-dirty").unwrap();
            let _ = app.press("id:owner-confirm");
            assert!(worker.try_recv().is_err());
            app.press("id:owner-dirty").unwrap();
        }
        app.press("id:owner-confirm").unwrap();
        let AppCommand::OwnerRemoveCheckout(w, id, confirmed, key) = worker
            .try_recv()
            .unwrap_or_else(|e| panic!("{e:?} dirty={dirty} {:?}", b.snapshot().checkout_reply))
        else {
            panic!("expected owner RPC")
        };
        assert_eq!(
            confirmed,
            crate::state::CheckoutAction::RemoveDirectory { allow_dirty: dirty }
        );
        rt.block_on(crate::state::remove_checkout(
            &rpc, &b, &w, &id, confirmed, key,
        ));
        if !dirty {
            assert!(tree.exists());
        }
    }
    assert!(!tree.exists(), "{:?}", b.snapshot().checkout_reply);
    app.wait_for_gone("id:owner-dialog", Duration::from_secs(2))
        .unwrap();
    assert!(!has_node(&app, "protected-checkouts"));
    assert_eq!(node(&app), before);
    b.send_ui_command(AppCommand::SetRightPanelRoute(RightPanelRoute::Overview));
    app.wait_for("工作现场").unwrap();
    assert!(!has_node(&app, "protected-checkouts"));
    rt.block_on(rpc.shutdown(true)).unwrap();
}

#[test]
fn r20_restores_failure_without_sending_or_overwriting() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let raw = json!({"messages":[{"role":"user","id":"u","inputId":"old","content":"原始输入"},{"kind":"system_card","id":"f","card":"agent_unavailable","replyTo":["u"],"meta":{"diagnostic":{"causeCode":"MODEL_MISMATCH","failureStage":"frozen","retryable":false}}}]});
    let raw = std::env::var_os("PEER_TEST_FROZEN_FAILURE").map_or(raw, |path| {
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    });
    let (mut app, b, ws) = mount_registered("", raw, 860.);
    b.update_snapshot(|s|{
        s.conversations.get_mut(&ws).unwrap().logical_conversation_id="conversation".into();
        let p=s.projections.entry(ws.clone()).or_default();
        p.wire.logical_conversation_id="conversation".into();
        p.wire.attempts=vec![serde_json::from_value(json!({"attemptId":"a","inputId":"old","state":"failed","version":1,"retryable":false,"actionIds":[],"failure":{"subject":{"kind":"attempt","attemptId":"a"},"failureStage":"frozen","causeCode":"MODEL_MISMATCH","helperLookupSource":"none","helperExists":null,"helperExitKind":null,"retryable":false,"diagnosticId":"diag-1","userSafeMessage":"模型与绑定不匹配"}})).unwrap()];
    });
    // A logical conversation switch remounts the editor. Let that switch
    // complete before pressing any controls on the new conversation.
    app.wait(Duration::from_millis(100)).unwrap();
    app.wait_for("当前模型已变化，请核对模型设置。").unwrap();
    assert!(!app.shows("已回复"));
    assert!(app.shows("检查引擎设置"));
    app.press("检查引擎设置").unwrap();
    app.wait_for("执行引擎与思考力度").unwrap();
    app.press("关闭抽屉").unwrap();
    app.wait_for_gone("id:bot-drawer", Duration::from_secs(1))
        .unwrap();
    app.press("id:failure-details").unwrap();
    app.wait_for("填回输入框").unwrap();
    let mut worker = b.test_worker();
    // 1. Non-empty draft is protected: restore refuses to overwrite and keeps the failed card.
    app.type_text("id:message-editor", "已有草稿").unwrap();
    app.wait(Duration::from_millis(60)).unwrap();
    app.press("填回输入框").unwrap();
    app.wait_for("请先保存或清空当前草稿。").unwrap();
    assert_eq!(
        app.screen().input_text("id:message-editor").unwrap(),
        Some("已有草稿")
    );
    // 2. Clear draft -> restore fills original text and keeps the original and diagnostics.
    for _ in 0..8 {
        app.press_key("Backspace").unwrap();
    }
    app.wait(Duration::from_millis(60)).unwrap();
    app.press("填回输入框").unwrap();
    app.wait(Duration::from_millis(120)).unwrap();
    assert_eq!(
        app.screen().input_text("id:message-editor").unwrap(),
        Some("原始输入")
    );
    assert!(
        app.shows("填回输入框"),
        "restoring must keep the original message and card"
    );
    while let Ok(cmd) = worker.try_recv() {
        assert!(!matches!(
            cmd,
            crate::state::AppCommand::SendBotMessage { .. }
        ))
    }
    app.press("id:composer-send").unwrap();
    let mut sent = false;
    while let Ok(cmd) = worker.try_recv() {
        if let crate::state::AppCommand::SendBotMessage { input_id, text, .. } = cmd {
            assert_ne!(input_id, "old");
            assert_eq!(text, "原始输入");
            sent = true
        }
    }
    assert!(sent);
}

#[test]
fn r20_damaged_checkout_requires_a_separate_destructive_confirmation() {
    use crate::state::AppCommand;
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, ws) = mount(
        json!({"messages":[{"id":"m","role":"user","content":"检查目录"}]}),
        1000.,
    );
    b.update_snapshot(|s|{
        s.fenced_checkouts.insert(ws.clone(),vec![json!({"worktreeId":"ba648a86","shortId":"ba648a86","matterNumber":11,"worktreePath":"goal-plans/worktrees/legacy","canOwnerManualClear":true,"directoryExists":true,"gitStateUnknown":true,"portScanUnavailable":true})]);
    });
    app.wait_for("无法读取 Git 状态，删除后不可恢复").unwrap();
    let mut worker = b.test_worker();
    app.press("确认删除").unwrap();
    app.wait_for("未能自动扫描本地端口，请确认无残留进程")
        .unwrap();
    app.wait_for("已知晓目录状态无法核验且删除后不可恢复")
        .unwrap();
    let _ = app.press("id:owner-confirm");
    while let Ok(cmd) = worker.try_recv() {
        assert!(!matches!(cmd, AppCommand::OwnerRemoveCheckout(..)))
    }
    app.press("id:owner-dirty").unwrap();
    app.press("id:owner-confirm").unwrap();
    assert!(
        matches!(worker.try_recv(),Ok(AppCommand::OwnerRemoveCheckout(w,i,crate::state::CheckoutAction::RemoveDirectory{allow_dirty:true},_)) if w==ws && i=="ba648a86")
    );
}

#[test]
fn r21_full_width_process_and_overview_restore_the_split() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, _) = trace_harness();
    b.update_snapshot(|s| s.column_widths = Some([240, 392]));
    app.wait(Duration::from_millis(160)).unwrap();
    let bounds = |app: &Headless, id: &str| app.screen().layout(id).unwrap().unwrap().bounds;
    for (id, expand, restore) in [
        ("id:process-panel", "展开过程记录", "关闭宽画布"),
        ("id:process-panel", "宽画布", "关闭宽画布"),
        ("id:work-panel", "展开为全宽", "还原分栏"),
    ] {
        if id == "id:work-panel" {
            app.press("返回工作现场").unwrap();
            app.wait_for(id).unwrap();
            let left = bounds(&app, "id:left-header");
            let work = bounds(&app, "id:work-header");
            assert_eq!(left.size.height, px(48.));
            assert_eq!(left.size.height, work.size.height);
            assert_eq!(left.origin.y, work.origin.y);
            assert!(
                (bounds(&app, "id:pinned-plate").origin.y.0
                    - bounds(&app, "id:work-first-card").origin.y.0)
                    .abs()
                    <= 1.
            );
        }
        let before = bounds(&app, id);
        let center = bounds(&app, "id:conversation-header");
        assert_eq!(before.size.width.0, 392.);
        app.press(expand).unwrap();
        app.wait_for(restore).unwrap();
        let full = bounds(&app, id);
        let gap = (1280. - full.origin.x.0 - full.size.width.0).abs();
        eprintln!("{id} {expand} {before:?} -> {full:?} gap={gap}");
        assert!(
            gap <= 1.
                && full.size.width.0 > 950.
                && (full.origin.x.0 - center.origin.x.0).abs() <= 1.
        );
        app.press(restore).unwrap();
        app.wait_for(expand).unwrap();
        assert_eq!(bounds(&app, id), before);
        assert_eq!(bounds(&app, "id:conversation-header"), center);
    }
}

#[test]
fn r21_usage_cold_cache_and_cleanup() {
    use super::controls::LOADING_ANIMATIONS;
    use crate::state::AppCommand;
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, _) = mount_motion(
        json!({"messages":[{"id":"u","role":"user","content":"核对"}]}),
        860.,
        RuntimeBridge::new_isolated(),
        false,
    );
    b.update_snapshot(|s| {
        s.usage_state = Default::default();
        s.usage_state.channels.push(crate::rpc::QuotaChannelCard {
            id: "ch".into(),
            name: "test".into(),
            summary_line: "暂无官方额度或月度预算".into(),
            ..Default::default()
        });
        s.usage_state.quota_loading = true;
    });
    b.send_ui_command(AppCommand::SetUsageModalOpen(true));
    app.wait_for("正在读取额度…").unwrap();
    for label in ["正在统计…", "正在加载活动趋势…"] {
        assert!(app.shows(label), "{label}");
    }
    assert!(!app.shows("$0.00") && !app.shows("暂无官方额度或月度预算"));
    assert!(has_node(&app, "usage-skeleton") && has_node(&app, "usage-refreshing"));
    assert_eq!(
        LOADING_ANIMATIONS.load(std::sync::atomic::Ordering::SeqCst),
        2
    );
    b.update_snapshot(|s| {
        s.usage_state.quota_loading = false;
        s.usage_state
            .daily_points
            .push(crate::rpc::DailyActivityPoint {
                priced: true,
                cost: crate::rpc::usage::NativeCosts::usd(322),
                total_tokens: 81,
                ..Default::default()
            });
    });
    app.wait_for("暂无官方额度或月度预算").unwrap();
    app.wait_for("$3.22").unwrap();
    assert_eq!(
        LOADING_ANIMATIONS.load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    b.update_snapshot(|s| s.usage_state.quota_loading = true);
    app.wait_for("id:usage-refreshing").unwrap();
    assert!(app.shows("$3.22") && !has_node(&app, "usage-skeleton"));
    assert_eq!(
        LOADING_ANIMATIONS.load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    b.send_ui_command(AppCommand::SetUsageModalOpen(false));
    app.wait_for_gone("id:usage-refreshing", Duration::from_secs(1))
        .unwrap();
    assert_eq!(
        LOADING_ANIMATIONS.load(std::sync::atomic::Ordering::SeqCst),
        0
    );
}
#[test]
fn r21_record_only_dispatch_never_requests_deletion() {
    use crate::state::AppCommand;
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, ws) = mount(
        json!({"messages":[{"id":"u","role":"user","content":"核对"}]}),
        1000.,
    );
    b.update_snapshot(|s|{s.fenced_checkouts.insert(ws.clone(),vec![json!({"worktreeId":"ba648a86","shortId":"ba648a86","matterNumber":11,"worktreePath":"goal-plans/worktrees/legacy","canOwnerManualClear":true,"clearMode":"clear_record_only","directoryExists":true,"gitStateUnknown":true})]);});
    app.wait_for("解除记录").unwrap();
    let mut worker = b.test_worker();
    app.press("解除记录").unwrap();
    app.wait_for("仅解除历史保护记录？").unwrap();
    assert!(!app.shows("确认删除"));
    app.press("id:owner-confirm").unwrap();
    assert!(
        matches!(worker.try_recv(),Ok(AppCommand::OwnerRemoveCheckout(w,i,crate::state::CheckoutAction::ClearRecord,_)) if w==ws && i=="ba648a86")
    );
}

#[test]
fn r21_hover_follows_the_visible_row() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, _) = mount(
        json!({"messages":[{"id":"m","role":"user","content":"核对"}]}),
        860.,
    );
    b.update_snapshot(|s| s.column_widths = Some([285, 352]));
    app.wait(Duration::from_millis(120)).unwrap();
    let rows: Vec<_> = app
        .screen()
        .layout_nodes()
        .into_iter()
        .filter_map(|n| n.test_id.filter(|s| s.starts_with("roster-row-")))
        .collect();
    assert!(rows.len() >= 4, "{rows:?}");
    for key in rows.iter().rev().take(2) {
        let id = format!("id:{key}");
        let row = app.screen().layout(&id).unwrap().unwrap().bounds;
        app.hover(&id).unwrap();
        app.wait(Duration::from_millis(340)).unwrap();
        app.wait_for("id:roster-peek").unwrap();
        let card = app
            .screen()
            .layout("id:roster-peek")
            .unwrap()
            .unwrap()
            .bounds;
        eprintln!("hover {key} row={row:?} card={card:?}");
        assert!((card.origin.x.0 - 293.).abs() < 1.);
        assert!((card.origin.y.0 - row.origin.y.0).abs() <= 6.);
        assert!(card.origin.y.0 + card.size.height.0 <= 844.);
    }
}

#[test]
fn r21_pi_recovery_and_targeted_probe() {
    use crate::{rpc::SettingsSection, state::AppCommand, state_wave4::*};
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, _) = mount(
        json!({"messages":[{"id":"m","role":"user","content":"核对"}]}),
        960.,
    );
    b.update_snapshot(|s| {
        apply_wave4_verification_fixture(s);
        catalog_fixture(&mut s.runtime_directory);
        unready_fixture(&mut s.runtime_directory);
    });
    b.send_ui_command(AppCommand::OpenSettingsSection(SettingsSection::Runtimes));
    app.wait_for("id:engine-tabs").unwrap();
    app.press("Pi").unwrap();
    app.wait_for("需要完成本机登录或配置").unwrap();
    for label in [
        "设为默认引擎",
        "编辑配置",
        "删除实例",
        "本地引擎可用",
        "在终端登录",
    ] {
        assert!(!app.shows(label));
    }
    let mut worker = b.test_worker();
    app.press("id:probe-current").unwrap();
    assert!(matches!(worker.try_recv(),Ok(AppCommand::ProbeInstance(id)) if id=="local:pi"));
    app.press("查看探测诊断").unwrap();
    app.wait_for("思考力度支持档位").unwrap();
    app.press("总览与模型").unwrap();
    app.press("配置引擎路径").unwrap();
    app.wait_for("引擎配置").unwrap();
    app.press("取消").unwrap();
    b.send_worker_command(AppCommand::InstallManagedRuntime {
        manifest_id: "pi".into(),
        instance_id: Some("local:pi".into()),
        revision: 1,
    });
    app.wait_for("正在安装本机执行引擎…").unwrap();
    assert!(!app.shows("设为默认引擎") && !app.shows("本地引擎可用"));
    for installing in [true, false] {
        if !installing {
            b.update_snapshot(|s| {
                s.installation = Some(Installation::Installed("pi".into(), false))
            });
            app.wait_for("需要完成本机登录或配置").unwrap();
        }
        for label in ["0.179.0 · 9 模型", "1.6.1 · 8 模型"] {
            assert!(app.shows(label), "{:?}", app.screen().texts());
        }
    }
}

#[test]
fn r21_committed_reply_fences_late_activity_and_unfinished_tool() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, ws) = mount(
        json!({"messages":[{"id":"u","role":"user","inputId":"i","content":"核对"}]}),
        900.,
    );
    let act = |rev| {
        BotActivityNotification::from_params(&json!({"workspaceId":ws,"status":"active","activity":{"conversationId":"logical","turnId":"t","phase":"running","revision":rev,"replyText":"","replyTo":["u"],"segments":[{"kind":"tool","id":"miss","name":"bash","status":"running"},{"kind":"tool","id":"ok","name":"read","status":"done"}]}})).unwrap()
    };
    b.update_snapshot(|s| {
        s.conversations
            .get_mut(&ws)
            .unwrap()
            .logical_conversation_id = "logical".into();
        let p = s.projections.entry(ws.clone()).or_default();
        // This bot has no independent background Matter in this scenario.
        p.items.clear();
        p.wire.logical_conversation_id = "logical".into();
        p.wire.attempts = vec![serde_json::from_value(json!({"attemptId":"a","inputId":"i","state":"running","version":1,"retryable":false,"actionIds":[]})).unwrap()];
        merge_bot_activity(s, act(1));
    });
    app.wait_for("id:composer-stop").unwrap();
    b.update_snapshot(|s| {
        s.projections.get_mut(&ws).unwrap().wire.attempts[0].state =
            peer_contract::projection::AttemptState::Answered;
    });
    app.wait_for_gone("id:composer-stop", Duration::from_secs(2))
        .unwrap();
    b.update_snapshot(|s|{
        let page=decode_read_conversation(serde_json::from_value(json!({"ok":true,"messages":[{"id":"u","role":"user","inputId":"i","content":"核对"},{"id":"r","role":"assistant","kind":"agent_reply","turnId":"t","content":"已核对","replyTo":["u"],"meta":{"diagnosticTiming":{"durationMs":514300}},"directSteps":[{"toolCallId":"miss","action":"bash","status":"running"},{"toolCallId":"ok","action":"read","status":"done"}]}]})).unwrap());
        merge_conversation_page(s.conversations.get_mut(&ws).unwrap(),page,false);
        merge_bot_activity(s,act(9));
    });
    app.wait_for("id:inspect-r").unwrap();
    app.press("id:inspect-r").unwrap();
    app.wait_for("已完成").unwrap();
    app.wait_for("id:composer-send").unwrap();
    assert!(!has_node(&app, "composer-stop") && !app.shows("运行中"));
    assert!(app.screen().texts().iter().any(|t| t.contains("8m34.3s")));
    let snap = b.presentation_snapshot();
    let c = &snap.conversations[&ws];
    assert!(c.live_turn.as_ref().is_none_or(|t| t.finished));
    assert!(c.messages.iter().all(|m| {
        !m.streaming
            && !m
                .quiet_steps
                .iter()
                .any(|step| step.status == crate::rpc::QuietStepStatus::Running)
    }));
    assert!(
        super::runtime_fields::roster_frame(&snap)
            .bots
            .iter()
            .any(|b| b.workspace_id == ws && b.state.running == 0)
    );
}

#[test]
fn recovery_without_projection_or_duplicate() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for case in ["failed", "needs_recovery", "suspended", "card"] {
        let mut rows = vec![
            json!({"role":"user","id":"u","pending":if case=="card"{"failed"}else{case},"content":"能读到吗","failure":{"causeCode":"CONVERSATION_ATTACHMENT_UNSUPPORTED"}}),
        ];
        if case == "card" {
            rows.push(json!({"kind":"system_card","id":"f","card":"agent_unavailable","replyTo":["u"],"meta":{"diagnostic":{"causeCode":"CONVERSATION_ATTACHMENT_UNSUPPORTED"}}}));
        }
        let (mut app, _, _) = mount(json!({"messages":rows}), 900.);
        app.wait_for("查看详情").unwrap();
        assert!(app.shows("能读到吗"));
        assert!(!app.shows("CONVERSATION_ATTACHMENT_UNSUPPORTED"));
        assert_eq!(
            app.screen()
                .texts()
                .iter()
                .filter(|s| s.contains("无法使用此附件"))
                .count(),
            1,
            "{case}"
        );
        assert!(!app.shows("移除不支持附件并填回草稿"));
        assert!(!app.shows("填回输入框") && !app.shows("原地重试"));
        if case == "suspended" {
            assert!(app.shows("已暂停"));
        }
        app.press("查看详情").unwrap();
        app.wait(Duration::from_millis(100)).unwrap();
        assert!(app.shows("能读到吗"));
        assert!(
            app.screen()
                .input_text("id:message-editor")
                .unwrap()
                .is_none_or(str::is_empty)
        );
    }
}

#[test]
fn seven_quotas_refresh_without_reflow_or_modal_reentry() {
    use super::shell_wave4::QUOTA_PHASE;
    use crate::rpc::merge_usage_snapshot;
    use crate::state::AppCommand;
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, _) = mount_motion(
        json!({"messages":[{"id":"user","role":"user","content":"核对"}]}),
        960.,
        RuntimeBridge::new_isolated(),
        false,
    );
    let channel = |i: usize, reading: Option<usize>| {
        json!({
            "id":format!("c{i}"),"channelId":format!("c{i}"),"name":format!("渠道{i}"),
            "windows":reading.map(|n|vec![json!({"id":"hour","label":format!("窗口{i}"),"remainingPercent":n,"resetCountdown":"1h"})]).unwrap_or_default()
        })
    };
    b.update_snapshot(|s| {
        s.usage_state = Default::default();
        let rows = (0..7).map(|i| channel(i, Some(30 + i))).collect::<Vec<_>>();
        let snap: peer_contract::wire::UsageSnapshot =
            serde_json::from_value(json!({"quotaChannels":rows})).unwrap();
        merge_usage_snapshot(&mut s.usage_state, Some(&snap), None, None);
    });
    b.send_ui_command(AppCommand::SetUsageModalOpen(true));
    app.wait_for("id:quota-toggle-c0").unwrap();
    app.wait(Duration::from_millis(600)).unwrap();
    app.press("id:quota-toggle-c0").unwrap();
    app.wait(Duration::from_millis(100)).unwrap();
    let initial = *QUOTA_PHASE.lock().unwrap();
    assert_eq!(initial.0, super::motion::TransitionPresence::Open);
    let layout = |app: &Headless| {
        let nodes = app.screen().layout_nodes();
        (0..7)
            .map(|i| {
                let id = format!("quota-card-c{i}");
                let r = nodes
                    .iter()
                    .find(|n| n.test_id.as_deref() == Some(id.as_str()))
                    .unwrap()
                    .bounds;
                (r.origin.x.0, r.origin.y.0, r.size.height.0)
            })
            .collect::<Vec<_>>()
    };
    let before = layout(&app);
    assert!(before[0].0 != before[1].0 && before[0].2 < before[1].2);
    for step in 0..=8 {
        b.update_snapshot(|s| {
            s.usage_state.quota_loading = step != 8;
            let rows = match step {
                0 => (0..7).map(|i| channel(i, None)).collect::<Vec<_>>(),
                1..=7 => vec![channel(step - 1, Some(90 - step))],
                _ => vec![],
            };
            let snap: peer_contract::wire::UsageSnapshot =
                serde_json::from_value(json!({"quotaChannels":rows})).unwrap();
            merge_usage_snapshot(&mut s.usage_state, Some(&snap), None, None);
            assert_eq!(s.usage_state.channels.len(), 7);
            assert!(s.usage_state.channels.iter().all(|c| c.windows.len() == 1));
        });
        app.wait(Duration::from_millis(100)).unwrap();
        assert_eq!(layout(&app), before, "step {step}");
        assert_eq!(*QUOTA_PHASE.lock().unwrap(), initial);
        assert!(!app.shows("窗口0") && !app.shows("正在读取额度…"));
        assert_eq!(has_node(&app, "usage-refreshing"), step != 8);
    }
    assert!(app.shows("83%"));
}

#[test]
fn long_source_and_one_character_reply_are_compact_in_both_themes() {
    use crate::{state::AppCommand, ui::theme::FrostTheme};
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let excerpt = "### 1. 桌面端「**待清理工作目录**」\n- 按 __ADR__ 核对工作目录和正在运行的任务，保留所有未提交的修改。";
    let (mut app, bridge, _) = mount(
        json!({"messages":[
            {"id":"source","kind":"agent_reply","content":"原始消息"},
            {"id":"q","role":"user","content":"好","quoteRefs":["source",excerpt]}
        ]}),
        860.,
    );
    let mut colors = Vec::new();
    for theme in [FrostTheme::Paper, FrostTheme::Obsidian] {
        bridge.send_ui_command(AppCommand::SetTheme(theme));
        app.wait(Duration::from_millis(140)).unwrap();
        let bounds = |key: &str| app.screen().layout(key).unwrap().unwrap().bounds;
        let bubble = bounds("id:user-body-q");
        let quote = bounds("id:user-quote");
        let prose = bounds("id:user-prose");
        assert!(
            bubble.size.width.0 <= 293. && prose.size.width.0 < 30.,
            "{bubble:?} {quote:?} {prose:?}"
        );
        assert_eq!(quote.size.height, px(30.));
        assert!((prose.origin.y.0 - quote.origin.y.0 - 40.).abs() < 1.);
        assert!((quote.origin.x.0 - bubble.origin.x.0 - 16.).abs() < 1.);
        assert!(
            app.shows("好")
                && app
                    .screen()
                    .texts()
                    .iter()
                    .any(|s| s.starts_with("桌面端「待清理工作目录」 按 ADR"))
        );
        let style = app.screen().view_style("id:user-quote").unwrap().unwrap();
        assert_eq!(style.corner_radii, [px(8.); 4]);
        assert_eq!(style.border_widths, [px(0.); 4]);
        colors.push(style.background_color.unwrap());
    }
    assert_ne!(colors[0], colors[1]);
}

#[test]
fn queued_users_follow_live_and_persisted_reply() {
    for count in [2, 3] {
        let mut s = crate::state::RuntimeSnapshot::default();
        let mut rows = (1..=count)
            .map(
                |i| json!({"id":format!("u{i}"),"role":"user","content":"text","pending":"queued"}),
            )
            .collect::<Vec<_>>();
        let load = |rows: &[serde_json::Value]| {
            decode_read_conversation(
                serde_json::from_value(json!({"ok":true,"messages":rows})).unwrap(),
            )
        };
        let ids = |c: &ConversationThreadState| {
            c.messages.iter().map(|r| r.id.clone()).collect::<Vec<_>>()
        };
        merge_conversation_page(
            s.conversations.entry("ws".into()).or_default(),
            load(&rows),
            false,
        );
        merge_bot_activity(&mut s,BotActivityNotification::from_params(&json!({"workspaceId":"ws","status":"active","activity":{"turnId":"a","conversationId":"","phase":"responding","replyTo":["u1"],"revision":1,"replyText":"text"}})).unwrap());
        let c = s.conversations.get_mut("ws").unwrap();
        let mut expected = vec!["u1", "live:a", "u2", "u3"];
        expected.truncate(count + 1);
        assert_eq!(ids(c), expected);
        merge_conversation_page(c, load(&rows), false);
        assert_eq!(ids(c), expected);
        rows.push(json!({"id":"final","kind":"agent_reply","role":"assistant","replyTo":["u1"],"turnId":"a","content":"text"}));
        expected[1] = "final";
        for _ in 0..2 {
            merge_conversation_page(c, load(&rows), false);
            assert_eq!(ids(c), expected);
        }
        merge_bot_activity(&mut s,BotActivityNotification::from_params(&json!({"workspaceId":"ws","status":"active","activity":{"turnId":"wake","conversationId":"","phase":"responding","replyTo":[],"revision":1,"replyText":"background"}})).unwrap());
        assert_eq!(ids(&s.conversations["ws"]).last().unwrap(), "live:wake");
    }
}

#[test]
fn new_resource_tab_ids_increase_across_repeated_presses() {
    let seq = || {
        super::shell::next_op_id("tab")
            .rsplit('-')
            .next()
            .unwrap()
            .parse::<u64>()
            .unwrap()
    };
    let (a, b, c) = (seq(), seq(), seq());
    assert!(a < b && b < c);
}

#[test]
fn bottom_clearance_stays_fixed_when_switching_bots_and_picker() {
    use crate::state::AppCommand;
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let rows:Vec<_>=(0..30).map(|i|json!({"id":format!("r{i}"),"kind":"agent_reply","content":"回归测量","createdAt":"2026-12-21T07:16:22Z"})).collect();
    let (mut app, b, ws) = mount(json!({"messages":rows}), 860.);
    let other = "test-other";
    b.update_snapshot(|s| {
        let mut bot = s
            .bots
            .iter()
            .find(|x| x.workspace_id == ws)
            .unwrap()
            .clone();
        bot.workspace_id = other.into();
        s.bots.push(bot);
        let thread = s.conversations[&ws].clone();
        s.conversations.insert(other.into(), thread);
    });
    let gap = |app: &Headless| {
        let screen = app.screen();
        let last = screen.layout("id:bubble-r29").unwrap().unwrap().bounds;
        let card = screen.layout("id:composer-card").unwrap().unwrap().bounds;
        card.origin.y.0 - last.origin.y.0 - last.size.height.0
    };
    app.wait(Duration::from_millis(160)).unwrap();
    let first = gap(&app);
    for i in 0..20 {
        app.press("id:runtime-capsule").unwrap();
        app.wait(Duration::from_millis(120)).unwrap();
        let open = gap(&app);
        app.press_key("Escape").unwrap();
        b.send_ui_command(AppCommand::SelectWorkspace(if i % 2 == 0 {
            other.into()
        } else {
            ws.clone()
        }));
        app.wait(Duration::from_millis(160)).unwrap();
        eprintln!("round {i} first={first} open={open} switched={}", gap(&app));
        assert_eq!(first, open);
        assert_eq!(first, gap(&app));
    }
    assert_eq!(first, 16.);
}

#[test]
fn finder_paste_keeps_draft_and_inserts_only_new_prose() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, _, _) = mount(
        json!({"messages":[{"id":"r","kind":"agent_reply","content":"Hi"}]}),
        860.,
    );
    let name = "girl_tank_90s_refined.mp4";
    let mut event = nsh_core::PasteEvent::new(name);
    event.uris.push(format!("file:///tmp/{name}"));
    app.paste("id:message-editor", &nsh_core::PasteEvent::new("说明"))
        .unwrap();
    app.paste("id:message-editor", &event).unwrap();
    app.wait_for(name).unwrap();
    assert_eq!(
        app.screen().input_text("id:message-editor").unwrap(),
        Some("说明")
    );
    app.paste("id:message-editor", &nsh_core::PasteEvent::new("正文"))
        .unwrap();
    assert_eq!(
        app.screen().input_text("id:message-editor").unwrap(),
        Some("说明正文")
    );
}

#[test]
fn r30_engine_onboarding_actions_are_bound_to_the_displayed_instance() {
    use crate::{rpc::SettingsSection, state::AppCommand, state_wave4::onboarding};
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for (suite, title, button) in [
        (
            "-omp-",
            "OMP 已安装，请在终端输入 /login 绑定模型账号",
            "id:setup-open",
        ),
        (
            "-pi-",
            "Pi 适配器已安装，还缺少 Pi 主程序",
            "id:repair-engine",
        ),
        (
            "-opencode-",
            "已在本机发现此引擎，保存后即可检测账号和模型",
            "id:enable-discovered",
        ),
        ("-cursor-", "引擎内部服务或依赖发生异常", "id:setup-copy"),
        ("-cold-", "正在检测", ""),
    ] {
        let (mut app, b, _) = mount(
            json!({"messages":[{"id":"m","role":"user","content":"核对"}]}),
            960.,
        );
        b.update_snapshot(|s| onboarding::prepare(s, suite));
        b.send_ui_command(AppCommand::OpenSettingsSection(SettingsSection::Runtimes));
        app.wait_for("id:engine-tabs").unwrap();
        app.wait_for(title).unwrap();
        assert!(!app.screen().texts().iter().any(|v| v.contains("0 模型")));
        if button.is_empty() {
            assert!(app.shows("已就绪"));
            continue;
        }
        let mut worker = b.test_worker();
        app.press(button).unwrap();
        match worker.try_recv().unwrap() {
            AppCommand::LoginRuntime {
                id,
                copy,
                revision: 37,
                ..
            } => assert_eq!(
                (id.as_str(), copy),
                if suite == "-omp-" {
                    ("local:omp", false)
                } else {
                    ("local:cursor_agent", true)
                }
            ),
            AppCommand::InstallManagedRuntime {
                instance_id,
                revision: 37,
                ..
            } => assert_eq!(instance_id.as_deref(), Some("local:pi")),
            AppCommand::SaveRuntime {
                instance,
                revision: 37,
            } => {
                assert_eq!(instance["instanceId"], "local:opencode");
                assert_eq!(instance["enabled"], true);
            }
            _ => panic!("unexpected action for {suite}"),
        }
        assert!(worker.try_recv().is_err());
    }
    for source in [
        include_str!("settings/runtimes/recovery.rs"),
        include_str!("matter/timeline.rs"),
    ] {
        assert!(!source.contains(".border_l("));
    }
}

#[test]
fn r35_inline_reminder_locates_and_dispatches_one_versioned_answer() {
    use crate::state::{AppCommand, decisions};
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, ws) = mount(
        json!({"messages":[{"id":"m","role":"user","content":"开始核查"}]}),
        860.,
    );
    let mut worker = b.test_worker();
    b.update_snapshot(|s|{
        let view: peer_contract::responses::MatterView = serde_json::from_value(json!({"ok":true,"matter":{"matterId":"inline","number":7,"revision":9,"needsYouDecision":{"requestId":"r","revision":3,"question":"接着核查吗？","options":[{"id":"keep","label":"继续只读核查"}]}}})).unwrap();
        let d=crate::rpc::matter::decode_matter_detail(&ws,view).unwrap();
        decisions::index::accept(s,d);
    });
    app.wait_for("去拍板").unwrap();
    app.press("去拍板").unwrap();
    app.wait_for("继续只读核查").unwrap();
    app.press("继续只读核查").unwrap();
    let cmd = std::iter::from_fn(|| worker.try_recv().ok())
        .find(|c| matches!(c, AppCommand::AnswerDecisionGate { .. }))
        .unwrap();
    let AppCommand::AnswerDecisionGate {
        binding,
        workspace_id,
        matter_id,
        gate_id,
        question_id,
        option_id,
        text,
    } = cmd
    else {
        unreachable!()
    };
    let req = crate::rpc::AnswerDecisionRequest {
        binding,
        workspace_id,
        matter_id,
        gate_id,
        question_id,
        option_id,
        text,
    };
    b.update_snapshot(|s| {
        let (method, data) = decisions::request(s, &req).unwrap();
        assert_eq!(method, decisions::LEGACY_ANSWER_METHOD);
        assert_eq!(data["answer"]["decisionRevision"], 3);
        assert_eq!(data["answer"]["optionId"], "keep");
        decisions::committed(s, &req);
    });
    app.wait_for("已拍板 · 继续只读核查").unwrap();
    app.wait_for_gone("去拍板", Duration::from_secs(2)).unwrap();
    assert_eq!(b.snapshot().conversations[&ws].messages.len(), 1);
}

#[test]
fn r45f_long_thinking_turn_60s_never_triggers_false_send_receipt_timeout() {
    use crate::rpc::{
        BotActivityNotification, ConversationMessage, ConversationRole, DeliveryReceiptState,
        ReadConversationResponse,
    };
    use crate::state::{
        AppCommand, RuntimeBridge, merge_bot_activity, merge_conversation_page, optimistic_input,
    };

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let bridge = RuntimeBridge::new_isolated();
        let mut worker = bridge.test_worker();
        let ws = "ws-r45f-long-think".to_owned();
        bridge.update_snapshot(|s| {
            s.connected = true;
            s.ready = true;
            s.conversations
                .entry(ws.clone())
                .or_default()
                .logical_conversation_id = "cid-long".into();
        });

        // 1. User sends a message -> SendBotMessage goes straight out (no 12s blind death timer!).
        let input_id = "inp-long-60s".to_owned();
        bridge.send_worker_command(AppCommand::SendBotMessage {
            source: crate::state::send_check::ClickSource::capture(&bridge.snapshot(), &ws),
            workspace_id: ws.clone(),
            input_id: input_id.clone(),
            text: "请用 Codex 6.3 astra high 做深度架构分析".into(),
            quote: None,
            attachments: Vec::new(),
            runtime_override: None,
        });
        assert!(matches!(
            worker.try_recv(),
            Ok(AppCommand::SendBotMessage { ref input_id, .. }) if input_id == "inp-long-60s"
        ));

        // 2. Core admits the message instantaneously (<50ms) and starts a 60s deep-thinking turn.
        bridge.update_snapshot(|s| {
            let conv = s.conversations.get_mut(&ws).unwrap();
            let row = conv
                .messages
                .find_mut(|m| m.id == input_id)
                .expect("optimistic row");
            row.delivery_state = DeliveryReceiptState::Queued;
            row.turn_id = Some("turn-long-60s".into());
        });

        // 3. Simulate 65 seconds of deep thinking (13 × 5s activity heartbeats with zero text yet).
        for step in 1..=13u64 {
            let act = BotActivityNotification::from_params(&json!({
                "workspaceId": ws,
                "status": "active",
                "activity": {
                    "turnId": "turn-long-60s",
                    "conversationId": "cid-long",
                    "phase": "thinking",
                    "revision": step,
                    "replyText": "",
                    "replyTo": [input_id],
                    "timing": {
                        "startedAt": "2026-12-25T10:00:00Z",
                        "elapsedMs": step * 5_000
                    }
                }
            }))
            .unwrap();
            bridge.update_snapshot(|s| merge_bot_activity(s, act));
            let snap = bridge.presentation_snapshot();
            let row = snap.conversations[&ws]
                .messages
                .iter()
                .find(|m| m.id == input_id)
                .unwrap();
            assert_eq!(
                row.delivery_state,
                DeliveryReceiptState::Responding,
                "step {step} ({}s) must stay Responding, never false SUBMIT_TIMEOUT",
                step * 5
            );
            assert!(
                row.cards.is_empty(),
                "no failure card may appear during 65s deep thinking"
            );
        }

        // 4. Final answer arrives after 65s -> converges cleanly to Replied with zero failure cards.
        let page = ReadConversationResponse {
            ok: true,
            logical_conversation_id: Some("cid-long".into()),
            messages: vec![
                ConversationMessage {
                    id: "input-inp-long-60s".into(),
                    input_id: Some("inp-long-60s".into()),
                    role: ConversationRole::User,
                    content: "请用 Codex 6.3 astra high 做深度架构分析".into(),
                    delivery_state: DeliveryReceiptState::Replied,
                    ..Default::default()
                },
                ConversationMessage {
                    id: "reply-long-60s".into(),
                    turn_id: Some("turn-long-60s".into()),
                    role: ConversationRole::Assistant,
                    content: "架构方案已完成。".into(),
                    reply_to: vec!["input-inp-long-60s".into()],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        bridge.update_snapshot(|s| {
            merge_conversation_page(s.conversations.get_mut(&ws).unwrap(), page, false);
        });
        let final_snap = bridge.presentation_snapshot();
        let rows = &final_snap.conversations[&ws].messages;
        assert_eq!(
            rows.iter()
                .filter(|m| m.role == ConversationRole::User)
                .count(),
            1,
            "exactly 1 user bubble"
        );
        assert!(rows.iter().all(|m| m.cards.is_empty()));
        let _ = optimistic_input;
    });
}

#[test]
fn r45f_failed_message_remove_single_and_clear_all_and_fill_back_no_duplicate() {
    use crate::rpc::{
        ConversationCard, ConversationRole, DeliveryReceiptState, FailureCardModel,
        ReadConversationResponse,
    };
    use crate::state::{AppCommand, merge_conversation_page, optimistic_input};

    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, ws) = mount_source(
        json!({"messages":[{"id":"u0","role":"user","content":"正常历史消息"}]}),
        900.,
        RuntimeBridge::new_isolated(),
        true,
        Some("conversation"),
        |s| {
            // Mount the projection for this registered history, not the
            // previous bot placeholder supplied by the generic fixture.
            let ws = &default_bot(&s.bots).unwrap().workspace_id;
            s.projections
                .get_mut(ws)
                .unwrap()
                .wire
                .logical_conversation_id = s.conversations[ws].logical_conversation_id.clone();
        },
    );
    let mut worker = b.test_worker();

    let push_local_failed =
        |b: &std::sync::Arc<crate::state::RuntimeBridge>, id: &str, txt: &str| {
            b.update_snapshot(|s| {
                optimistic_input(s, &ws, id, txt, None, &[]);
                let conv = s.conversations.get_mut(&ws).unwrap();
                let row = conv.messages.find_mut(|m| m.id == id).unwrap();
                row.delivery_state = DeliveryReceiptState::NeedsRecovery;
                row.cards = vec![ConversationCard::Failure(FailureCardModel {
                    cause_code: if id == "unknown" {
                        "SUBMIT_TIMEOUT"
                    } else {
                        "SUBMIT_BACKPRESSURE"
                    }
                    .into(),
                    stage_label: "submit".into(),
                    retryable: true,
                    ..Default::default()
                })];
            });
        };

    push_local_failed(&b, "unknown", "收件情况尚未确认");
    app.wait_for("还不能确认是否已发送。").unwrap();
    assert!(app.shows("查看详情") && !app.shows("核对记录"));
    assert!(!app.shows("原地重试") && !app.shows("填回输入框"));
    b.send_worker_command(AppCommand::RetryInput(ws.clone(), "unknown".into()));
    assert!(worker.try_recv().is_err());
    b.clear_all_failed_inputs(&ws);
    assert!(
        b.snapshot().conversations[&ws]
            .messages
            .iter()
            .any(|m| m.id == "unknown")
    );
    push_local_failed(&b, "fail-1", "第一条失败消息");
    push_local_failed(&b, "fail-2", "第二条失败消息");
    app.wait_for("隐藏未发送项").unwrap();
    app.wait_for("id:bubble-fail-1 >> id:retry-failed-input")
        .unwrap();
    app.press("id:bubble-fail-1 >> id:failure-details").unwrap();
    app.wait_for("收起详情").unwrap();
    assert!(app.shows("填回输入框"));
    assert!(!app.screen().matches("id:bubble-fail-1 >> 隐藏未发送项").unwrap());

    // 1. In-place retry on fail-1 reuses the EXACT same input_id & row slot (ZERO duplicate bubble!).
    app.press("id:bubble-fail-1 >> id:retry-failed-input")
        .unwrap();
    let retried = worker
        .try_recv()
        .expect("in-place retry dispatches SendBotMessage");
    assert!(
        matches!(retried, AppCommand::SendBotMessage { ref input_id, ref text, .. } if input_id == "fail-1" && text == "第一条失败消息")
    );
    {
        let snap = b.snapshot();
        let rows = &snap.conversations[&ws].messages;
        assert_eq!(
            rows.iter().filter(|m| m.id == "fail-1").count(),
            1,
            "in-place retry must NOT duplicate bubble"
        );
        assert_eq!(
            rows.iter()
                .find(|m| m.id == "fail-1")
                .unwrap()
                .delivery_state,
            DeliveryReceiptState::Sending
        );
    }

    // Put fail-1 back into failed state to test [填回输入框] retention.
    // Press the bottom-most visible failed card (`bubble-fail-2`) inside the viewport.
    push_local_failed(&b, "fail-1", "第一条失败消息");
    app.wait_for("隐藏未发送项").unwrap();
    app.press("id:bubble-fail-2 >> 填回输入框").unwrap();
    app.wait(Duration::from_millis(120)).unwrap();
    assert_eq!(
        app.screen().input_text("id:message-editor").unwrap(),
        Some("第二条失败消息")
    );
    assert!(
        b.snapshot().conversations[&ws]
            .messages
            .iter()
            .any(|m| m.id == "fail-2"),
        "restore to input must keep the original"
    );
    app.press("id:bubble-fail-1 >> id:bubble-remove-failed")
        .unwrap();
    app.wait_for_gone("隐藏未发送项", Duration::from_secs(1))
        .unwrap();
    app.wait_for_gone("第一条失败消息", Duration::from_secs(1))
        .unwrap();
    assert!(
        !b.snapshot().conversations[&ws]
            .messages
            .iter()
            .any(|m| m.id == "fail-1")
    );

    // Simulate a server refresh that still has only u0 + a Core-returned failed row matching dismissed fail-1:
    let page = ReadConversationResponse {
        ok: true,
        messages: vec![
            crate::rpc::ConversationMessage {
                id: "u0".into(),
                role: ConversationRole::User,
                content: "正常历史消息".into(),
                ..Default::default()
            },
            crate::rpc::ConversationMessage {
                id: "fail-1".into(),
                input_id: Some("fail-1".into()),
                role: ConversationRole::User,
                content: "第一条失败消息".into(),
                delivery_state: DeliveryReceiptState::NeedsRecovery,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    b.update_snapshot(|s| {
        merge_conversation_page(s.conversations.get_mut(&ws).unwrap(), page, false);
    });
    assert!(
        !b.snapshot().conversations[&ws]
            .display_rows()
            .iter()
            .any(|m| m.id == "fail-1"),
        "removed failed message must NEVER resurrect after refresh"
    );

    // 3. Batch [隐藏未发送项] clears >= 2 failed messages in one click at Frame-0!
    push_local_failed(&b, "fail-3", "第三条失败消息");
    push_local_failed(&b, "fail-4", "第四条失败消息");
    app.wait_for("隐藏未发送项").unwrap();
    app.press("id:clear-all-failed-inputs").unwrap();
    app.wait_for_gone("第三条失败消息", Duration::from_secs(1))
        .unwrap();
    app.wait_for_gone("第四条失败消息", Duration::from_secs(1))
        .unwrap();
    assert_eq!(
        b.snapshot().conversations[&ws]
            .display_rows()
            .iter()
            .filter(|m| m.role == ConversationRole::User)
            .count(),
        2,
        "normal history and unconfirmed delivery remain"
    );
}

#[test]
fn r45f_failed_message_stays_at_original_timeline_position_not_pinned_to_bottom() {
    use crate::rpc::conversation::ReplyDetails;
    use crate::rpc::{
        ConversationCard, ConversationMessage, ConversationRole, DeliveryReceiptState,
        FailureCardModel, ReadConversationResponse,
    };
    use crate::state::{ConversationThreadState, merge_conversation_page};

    let mut conv = ConversationThreadState {
        logical_conversation_id: "cid-anchor".into(),
        ..Default::default()
    };
    let msg = |id: &str, role: ConversationRole, text: &str, ms: i64, reply_to: Vec<&str>| {
        let d = ReplyDetails {
            created_ms: Some(ms),
            ..Default::default()
        };
        ConversationMessage {
            id: id.into(),
            input_id: (role == ConversationRole::User).then(|| id.into()),
            role,
            content: text.into(),
            details: d,
            reply_to: reply_to.into_iter().map(str::to_owned).collect(),
            delivery_state: DeliveryReceiptState::Replied,
            ..Default::default()
        }
    };

    // Initial state at T=1200: Turn 1 (u1, a1) + failed message u_fail anchored right after a1!
    let mut u_fail = msg(
        "u_fail",
        ConversationRole::User,
        "失败的那条",
        1_200,
        vec![],
    );
    u_fail.delivery_state = DeliveryReceiptState::NeedsRecovery;
    u_fail.cards = vec![ConversationCard::Failure(FailureCardModel {
        cause_code: "SUBMIT_TIMEOUT".into(),
        stage_label: "submit".into(),
        retryable: true,
        ..Default::default()
    })];
    conv.messages.replace(vec![
        msg("u1", ConversationRole::User, "第一句", 1_000, vec![]),
        msg(
            "a1",
            ConversationRole::Assistant,
            "第一句回复",
            1_100,
            vec!["u1"],
        ),
        u_fail,
    ]);
    conv.local_failed_anchors
        .insert("u_fail".into(), (1_200, Some("a1".into())));

    // Server later delivers Turn 2 (T=2000..2100) and Turn 3 (T=3000..3100).
    let page = ReadConversationResponse {
        ok: true,
        logical_conversation_id: Some("cid-anchor".into()),
        messages: vec![
            msg("u1", ConversationRole::User, "第一句", 1_000, vec![]),
            msg(
                "a1",
                ConversationRole::Assistant,
                "第一句回复",
                1_100,
                vec!["u1"],
            ),
            msg("u2", ConversationRole::User, "第二句", 2_000, vec![]),
            msg(
                "a2",
                ConversationRole::Assistant,
                "第二句回复",
                2_100,
                vec!["u2"],
            ),
            msg("u3", ConversationRole::User, "第三句", 3_000, vec![]),
            msg(
                "a3",
                ConversationRole::Assistant,
                "第三句回复",
                3_100,
                vec!["u3"],
            ),
        ],
        ..Default::default()
    };

    merge_conversation_page(&mut conv, page, false);
    let displayed = conv.display_rows();
    let ids: Vec<&str> = displayed.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["u1", "a1", "u_fail", "u2", "a2", "u3", "a3"],
        "failed message must stay anchored at T=1200 after a1, NEVER pinned to the bottom below a3"
    );
}

#[test]
fn r45f_late_receipt_auto_reconciles_timed_out_local_send() {
    use crate::rpc::{
        BotActivityNotification, ConversationCard, ConversationRole, DeliveryReceiptState,
        FailureCardModel, ReadConversationResponse,
    };
    use crate::state::{
        RuntimeSnapshot, merge_bot_activity, merge_conversation_page, optimistic_input,
    };

    let ws = "ws-late-reconcile".to_owned();
    let mut snap = RuntimeSnapshot::default();
    snap.conversations
        .entry(ws.clone())
        .or_default()
        .logical_conversation_id = "cid-late".into();

    // Path A: local SUBMIT_TIMEOUT followed by a late streaming activity event for the same input_id.
    optimistic_input(&mut snap, &ws, "inp-late-a", "测试迟到流式回执", None, &[]);
    {
        let row = snap
            .conversations
            .get_mut(&ws)
            .unwrap()
            .messages
            .find_mut(|m| m.id == "inp-late-a")
            .unwrap();
        row.delivery_state = DeliveryReceiptState::NeedsRecovery;
        row.cards = vec![ConversationCard::Failure(FailureCardModel {
            cause_code: "SUBMIT_TIMEOUT".into(),
            stage_label: "submit".into(),
            retryable: true,
            ..Default::default()
        })];
    }
    let act = BotActivityNotification::from_params(&json!({
        "workspaceId": ws,
        "status": "active",
        "activity": {
            "turnId": "turn-late-a",
            "conversationId": "cid-late",
            "phase": "responding",
            "revision": 1,
            "replyText": "已收到并正在处理。",
            "replyTo": ["inp-late-a"],
        }
    }))
    .unwrap();
    merge_bot_activity(&mut snap, act);
    {
        let conv = &snap.conversations[&ws];
        let row = conv.messages.iter().find(|m| m.id == "inp-late-a").unwrap();
        assert_eq!(row.delivery_state, DeliveryReceiptState::Responding);
        assert!(
            row.cards.is_empty(),
            "late stream event must clear stale local SUBMIT_TIMEOUT card"
        );
    }

    // Path B: local SUBMIT_TIMEOUT followed by a late server conversation page persisting the input.
    optimistic_input(&mut snap, &ws, "inp-late-b", "测试迟到落盘回执", None, &[]);
    {
        let row = snap
            .conversations
            .get_mut(&ws)
            .unwrap()
            .messages
            .find_mut(|m| m.id == "inp-late-b")
            .unwrap();
        row.delivery_state = DeliveryReceiptState::NeedsRecovery;
        row.cards = vec![ConversationCard::Failure(FailureCardModel {
            cause_code: "SUBMIT_TIMEOUT".into(),
            stage_label: "submit".into(),
            retryable: true,
            ..Default::default()
        })];
    }
    let page = ReadConversationResponse {
        ok: true,
        logical_conversation_id: Some("cid-late".into()),
        messages: vec![
            crate::rpc::ConversationMessage {
                id: "input-inp-late-b".into(),
                input_id: Some("inp-late-b".into()),
                role: ConversationRole::User,
                content: "测试迟到落盘回执".into(),
                delivery_state: DeliveryReceiptState::Replied,
                ..Default::default()
            },
            crate::rpc::ConversationMessage {
                id: "reply-late-b".into(),
                turn_id: Some("turn-late-b".into()),
                role: ConversationRole::Assistant,
                content: "服务端已落盘并回复。".into(),
                reply_to: vec!["input-inp-late-b".into()],
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    merge_conversation_page(snap.conversations.get_mut(&ws).unwrap(), page, false);
    let conv = &snap.conversations[&ws];
    let matching_b: Vec<_> = conv
        .messages
        .iter()
        .filter(|m| {
            m.role == ConversationRole::User
                && (m.id == "inp-late-b" || m.input_id.as_deref() == Some("inp-late-b"))
        })
        .collect();
    assert_eq!(
        matching_b.len(),
        1,
        "late server persistence must replace local failure with 1 confirmed bubble (zero duplicates)"
    );
    assert_eq!(matching_b[0].id, "input-inp-late-b");
    assert!(matching_b[0].cards.is_empty());
}

#[cfg(unix)]
#[test]
fn roster_core_drawer_edit_commit_and_reload_keep_the_fixed_instance() {
    use crate::{
        rpc::PeerRpcClient,
        state::{AppCommand, subagent_roster::load},
    };
    use peer_core_rpc::{CoreServerConfig, LocalCoreClientConfig, TransportMode, serve_io};
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    // The provider is catalog metadata only. This test never starts a run.
    std::fs::write(home.join("llm-providers.json"),json!([{"id":"peer-main","groupId":"main","provider":"openai","model":"gpt-main","apiKeyConfigured":true,"isDefault":true,"supportsVision":true}]).to_string()).unwrap();
    let (rpc, task, bot) = rt.block_on(async {
        let (client, server) = tokio::io::duplex(65536);
        let (sr, sw) = tokio::io::split(server);
        let task = tokio::spawn(serve_io(
            sr,
            sw,
            CoreServerConfig::new("0.2.0-test", home.clone()),
            Default::default(),
        ));
        let (cr, cw) = tokio::io::split(client);
        let rpc = PeerRpcClient::connect_io(
            cr,
            cw,
            LocalCoreClientConfig::new(&home)
                .with_transport(TransportMode::Stdio)
                .with_heartbeat_interval(None),
        )
        .await
        .unwrap();
        rpc.ensure_global_bot().await.unwrap();
        rpc.activate_bot_host().await.unwrap();
        let bot = rpc
            .list_bots()
            .await
            .unwrap()
            .items
            .into_iter()
            .find(|b| b.is_global())
            .unwrap();
        (rpc, task, bot)
    });
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| s.bots.push(bot.clone()));
    let (mut app, bridge, ws) = mount_with(
        json!({"messages":[{"id":"msg","kind":"agent_reply","content":"fixture"}]}),
        980.,
        bridge,
    );
    assert_eq!(ws, bot.workspace_id);
    let instances = rt.block_on(rpc.runtime_instances_list()).unwrap();
    let manifests = rt.block_on(rpc.runtime_manifests_list()).unwrap();
    let models = rt.block_on(rpc.llm_catalog()).unwrap();
    bridge.update_snapshot(|s| {
        s.bots[0] = bot;
        s.runtime_catalog = crate::rpc::runtime::decode_runtime_catalog_with_llm(
            None,
            Some(&instances),
            Some(&manifests),
            &[],
            Some(&models),
            None,
        );
        assert!(s.runtime_catalog.roster_engine("peer-builtin").is_some());
    });
    let mut worker = bridge.test_worker();
    let initial = rt.block_on(rpc.bot_roster(&ws)).unwrap();
    assert_eq!(initial.revision, Some(0));
    let patch = json!({"workspaceId":ws,"registrationId":initial.registration_id,"operationId":"add-worker","expectedRevision":0,
        "edit":{"action":"upsert","item":{"id":"art","name":"插图校对","description":"检查插图","runtimeInstanceId":"peer-builtin","modelId":"main::gpt-main"}}});
    let apply = |p| rt.block_on(load(&rpc, &bridge, &ws, p, None));
    apply(Some(patch));
    let current = || bridge.snapshot().subagent_rosters[&ws].clone();
    assert_eq!(current().data["revision"], 1, "{:?}", current().error);
    bridge.send_ui_command(AppCommand::SetBotDrawerOpen(true));
    app.wait_for("随机搭配").unwrap();
    app.press("大脑").unwrap();
    app.wait_for("插图校对").unwrap();
    app.press("id:bot-drawer >> 编辑 >> nth=0").unwrap();
    app.wait_for("保存").unwrap();
    app.type_text("子 Agent 名称", "复核").unwrap();
    app.press("id:bot-drawer >> 保存").unwrap();
    let edit = loop {
        match worker.try_recv().unwrap() {
            AppCommand::BotRoster(target, Some(body)) => {
                assert_eq!(target, ws);
                break body;
            }
            AppCommand::SwitchConversationRuntime { .. } => panic!("roster edit changed main chat"),
            _ => {}
        }
    };
    let item = &edit["edit"]["item"];
    assert!(item["name"].as_str().unwrap().contains("复核"));
    assert_eq!(item["runtimeInstanceId"], "peer-builtin");
    assert_eq!(item["modelId"], "main::gpt-main");
    assert!(item.get("reasoningEffort").is_none());
    apply(Some(edit.clone()));
    assert_eq!(current().data["revision"], 2, "{:?}", current().error);
    assert_eq!(current().saved.as_deref(), edit["operationId"].as_str());
    app.wait_for(item["name"].as_str().unwrap()).unwrap();
    let replay = rt
        .block_on(rpc.patch_bot_roster(&serde_json::from_value(edit.clone()).unwrap()))
        .unwrap();
    assert!(
        matches!(replay,peer_contract::responses::RosterPatchResult::Committed(r) if r.replayed)
    );
    let mut stale = edit.clone();
    stale["operationId"] = json!("conflict");
    apply(Some(stale));
    assert_eq!(current().failed.as_deref(), Some("conflict"));
    apply(None);
    let reread = current().data;
    assert_eq!(reread["revision"], 2);
    for key in ["id", "name", "description", "runtimeInstanceId", "modelId"] {
        assert_eq!(reread["items"][0][key], item[key]);
    }
    for (rev, delta) in [
        (2, json!({"action":"setEditAllowed","allowed":false})),
        (3, json!({"action":"setEditAllowed","allowed":true})),
        (4, json!({"action":"remove","id":"art"})),
    ] {
        apply(Some(
            json!({"workspaceId":ws,"registrationId":initial.registration_id,"expectedRevision":rev,"operationId":format!("edit-{rev}"),"edit":delta}),
        ));
        assert_eq!(current().data["revision"], rev + 1);
        assert_eq!(current().data["allowChatRosterEdit"], rev != 2);
    }
    assert_eq!(current().data["items"], json!([]));
    task.abort();
}

#[test]
fn first_read_wait_failure_retry_content_and_empty_keep_editor() {
    use crate::state::{
        AppCommand,
        reads::{Read, Window},
    };
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, ws) = mount(
        json!({"messages":[{"id":"seed","role":"user","content":"initial"}]}),
        860.,
    );
    let mut commands = b.test_worker();
    b.update_snapshot(|s| {
        let c = s.conversations.get_mut(&ws).unwrap();
        c.messages.clear();
        c.read = Window {
            head: Read::Pending(30),
            ..Default::default()
        };
        s.projections.remove(&ws);
    });
    app.wait_for("正在加载会话…").unwrap();
    let editor = |app: &Headless| {
        app.screen()
            .layout_nodes()
            .into_iter()
            .find(|n| n.test_id.as_deref() == Some("message-editor"))
            .unwrap()
            .id
    };
    let mounted = editor(&app);
    app.type_text("id:message-editor", "不应重发").unwrap();
    app.compose("id:message-editor", "组字").unwrap();
    b.update_snapshot(|s| s.conversations.get_mut(&ws).unwrap().read.head = Read::Failed);
    app.wait_for("暂时无法读取会话").unwrap();
    app.press("id:conversation-retry").unwrap();
    let mut reads = 0;
    while let Ok(cmd) = commands.try_recv() {
        match cmd {
            AppCommand::RequestConversation {
                workspace_id,
                before: None,
            } if workspace_id == ws => reads += 1,
            AppCommand::SendBotMessage { .. }
            | AppCommand::RetryInput(..)
            | AppCommand::RetryDelivery(..) => panic!("reload may not send"),
            _ => {}
        }
    }
    assert_eq!(reads, 1);
    b.update_snapshot(|s| {
        let c = s.conversations.get_mut(&ws).unwrap();
        c.read = Window::ready();
        c.messages = decode_read_conversation(
            serde_json::from_value(
                json!({"ok":true,"messages":[{"id":"first","role":"user","content":"可读正文"}]}),
            )
            .unwrap(),
        )
        .messages
        .into();
    });
    app.wait_for("id:bubble-first").unwrap();
    b.update_snapshot(|s| s.conversations.get_mut(&ws).unwrap().read.head = Read::Pending(31));
    app.wait(Duration::from_millis(80)).unwrap();
    assert!(!app.screen().matches("id:conversation-loading").unwrap());
    assert!(app.screen().matches("id:bubble-first").unwrap());
    b.update_snapshot(|s| {
        let c = s.conversations.get_mut(&ws).unwrap();
        c.messages.clear();
        c.read = Window::ready();
    });
    app.wait_for("今天想一起推进什么？").unwrap();
    assert_eq!(editor(&app), mounted);
    assert!(
        app.screen()
            .input_text("id:message-editor")
            .unwrap()
            .unwrap()
            .contains("不应重发")
    );
}

#[test]
fn first_read_switch_back_keeps_draft_and_scopes_late_failure() {
    use crate::state::{AppCommand, reads::Read};
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, ws) = mount(
        json!({"messages":[{"id":"a-first","role":"user","content":"A 已可读"}]}),
        860.,
    );
    b.update_snapshot(|s| {
        let mut other = s
            .bots
            .iter()
            .find(|bot| bot.workspace_id == ws)
            .unwrap()
            .clone();
        other.workspace_id = "other-first-read".into();
        other.bot_id = "other-registration".into();
        other.logical_conversation_id = "other-window".into();
        s.bots.push(other);
        s.conversations
            .entry("other-first-read".into())
            .or_default()
            .read
            .head = Read::Pending(70);
    });
    app.wait(Duration::from_millis(160)).unwrap();
    app.type_text("id:message-editor", "A 的草稿").unwrap();
    b.send_ui_command(AppCommand::SelectWorkspace("other-first-read".into()));
    app.wait_for("正在加载会话…").unwrap();
    assert!(!app.screen().matches("id:bubble-a-first").unwrap());
    app.type_text("id:message-editor", "B 的草稿").unwrap();
    b.send_ui_command(AppCommand::SelectWorkspace(ws));
    app.wait_for("id:bubble-a-first").unwrap();
    b.update_snapshot(|s| {
        s.conversations
            .get_mut("other-first-read")
            .unwrap()
            .read
            .head = Read::Failed
    });
    app.wait(Duration::from_millis(100)).unwrap();
    assert!(!app.screen().matches("id:conversation-retry").unwrap());
    assert_eq!(
        app.screen().input_text("id:message-editor").unwrap(),
        Some("A 的草稿")
    );
    b.send_ui_command(AppCommand::SelectWorkspace("other-first-read".into()));
    app.wait_for("暂时无法读取会话").unwrap();
    assert_eq!(
        app.screen().input_text("id:message-editor").unwrap(),
        Some("B 的草稿")
    );
}

#[cfg(unix)]
mod joint;

mod subscription_login;
#[cfg(all(target_os = "macos", feature = "local-daily", not(feature = "local-acceptance")))]
mod retry_recorded;

mod retry_order;
