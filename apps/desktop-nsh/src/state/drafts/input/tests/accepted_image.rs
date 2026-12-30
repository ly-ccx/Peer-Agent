//! Exercise paste -> send -> a scoped history reply -> full image read ->
//! mounted editor. The transport here is synthetic. The corresponding Core
//! test reads a real promoted blob through the very same two RPC methods.
use super::*;
use crate::state::worker_queue::stop_regression::view_reader;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

#[test]
fn direct_photo_leaves_the_editor_after_full_readback_before_the_assistant_replies() {
    photo_readback(false);
}

#[test]
fn direct_quote_and_photo_leave_the_editor_together_before_the_assistant_replies() {
    photo_readback(true);
}

fn photo_readback(quoted: bool) {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let (rpc, mut wire) = rt.block_on(view_reader(true, &[]));
    let b = bridge();
    let _context = rt.enter();
    b.attach_reader(&rpc);
    b.update_snapshot(|s| {
        if quoted {
            s.conversations
                .get_mut("w")
                .unwrap()
                .messages
                .push(ConversationMessage {
                    id: "parent".into(),
                    role: ConversationRole::User,
                    input_id: Some("old".into()),
                    content: "之前的问题".into(),
                    ..Default::default()
                });
        }
        s.edits.source.attachment = 1;
        s.edits.source = crate::state_wave4::edits::Source::of(&rpc, s);
    });
    let mut app = shell(&b);
    let mut inbox = b.test_worker();
    if quoted {
        app.press("引用回复").unwrap();
        app.wait_for("移除引用").unwrap();
    }
    let key = b.drafts.lock().unwrap().active.clone().unwrap().key;
    let mut x = 77u32;
    let pixels: Vec<u8> = (0..320 * 240 * 4)
        .map(|_| {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            (x >> 24) as u8
        })
        .collect();
    let png = nsh_core::image::rgba_png(320, 240, &pixels);
    assert!(png.len() > 32 * 1024);
    let digest = format!("{:x}", Sha256::digest(&png));
    let mut event = nsh_core::PasteEvent::new("");
    event
        .files
        .push(nsh_core::PastedFile::new("scene.png", "image/png", png));
    app.paste(EDIT, &event).unwrap();
    app.type_text(EDIT, "图片收到了吗").unwrap();
    app.wait_for(SEND).unwrap();
    app.press_key("Enter").unwrap();
    let cmd = one(&mut inbox);
    let (id, source, text) = parts(&cmd);
    let AppCommand::SendBotMessage {
        attachments, quote, ..
    } = &cmd
    else {
        unreachable!()
    };
    assert_eq!(text, "图片收到了吗");
    assert_eq!(attachments.len(), 1);
    assert_eq!(quote.is_some(), quoted);
    let refs = quote
        .as_ref()
        .map(|q| {
            assert_eq!(q.message_id, "parent");
            vec![q.message_id.clone(), q.excerpt.clone()]
        })
        .unwrap_or_default();
    assert!(send_check::claim(&b, &cmd));
    let input = SubmitInputRequest {
        input_id: id.into(),
        workspace_id: "w".into(),
        text: text.into(),
        surface: "desktop".into(),
        attachments: attachments.clone(),
        quote_refs: refs.clone(),
        runtime_override: None,
        answer_to: None,
    };
    let file = &attachments[0];
    assert_eq!(file.name, "scene.png");
    let thumb = format!("image-{}", file.id);
    app.wait_for(&format!("id:{thumb}")).unwrap();
    let sizes = |app: &nsh_testing::Headless| {
        app.screen()
            .layout_nodes()
            .iter()
            .filter(|node| node.test_id.as_deref() == Some(&thumb))
            .map(|node| node.bounds.size.width.0)
            .collect::<Vec<_>>()
    };
    assert!(
        sizes(&app).contains(&60.),
        "editable thumbnail required before readback"
    );
    let accepted = serde_json::from_value(json!({"ok":true,"inputId":id})).unwrap();
    rt.block_on(async {
        let replies=async {
            for (method,result) in [
                ("project.bot.readConversation",json!({"ok":true,"logicalConversationId":"L","messages":[]})),
                ("project.bot.readConversation",json!({"ok":true,"logicalConversationId":"L",
                  "messages":[{"id":format!("input-{id}"),"role":"user","kind":"user_input","inputId":id,
                    "content":text,"quoteRefs":refs,"attachments":[{"id":file.id,"name":"scene.png","kind":"image",
                    "mimeType":"image/png","size":file.size_bytes,"sourceKind":"user_upload",
                    "blobDigest":digest,"filePath":"/not-read-by-the-desktop"}]}]})),
                ("project.bot.read_input_image",json!({"ok":true,"dataUrl":file.data_url})),
            ]{
                let q=loop {
                    let mut line=String::new();
                    wire.read_line(&mut line).await.unwrap();
                    let q:Value=serde_json::from_str(&line).unwrap();
                    if q["method"]!="worker.queue.list" {break q}
                    let empty=json!({"jsonrpc":"2.0","id":q["id"],"result":{"ok":true,"items":[],"stateRevision":0}});
                    wire.write_all(format!("{empty}\n").as_bytes()).await.unwrap();
                };
                assert_eq!(q["method"],method);
                assert_eq!(q["params"]["workspaceId"],"w");
                if method.ends_with("Conversation") {
                    assert_eq!(q["params"]["conversationId"],"L");
                } else {
                    assert_eq!(q["params"]["blobDigest"],digest);
                }
                let reply=json!({"jsonrpc":"2.0","id":q["id"],"result":result});
                wire.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
                if reply["result"]["messages"] == json!([]) {
                    // Irrelevant updates must not spend any of the read budget.
                    for (ws, logical) in [("other", "L"), ("w", "sibling"), ("w", "L")] {
                        let event=json!({"jsonrpc":"2.0","method":"project.bot.conversationChanged",
                            "params":{"workspaceId":ws,"conversationId":logical}});
                        wire.write_all(format!("{event}\n").as_bytes()).await.unwrap();
                    }
                }
            }
        };
        let (result,())=tokio::time::timeout(std::time::Duration::from_secs(7),async{
            tokio::join!(send_check::publish(&b,&rpc,source,&input,&accepted,true),replies)
        }).await.unwrap();
        assert_eq!(result,Some(false));
    });
    let epoch = b.snapshot().draft_epoch;
    assert!(epoch > 0, "no new validated receipt");
    // Allow the mounted NSH effect to consume the published epoch.
    for _ in 0..60 {
        app.wait(std::time::Duration::from_millis(16)).unwrap();
        if sizes(&app) == [112.] {
            break;
        }
    }
    app.wait_for("给 w 发消息，Enter 发送，Shift+Enter 换行…")
        .unwrap();
    {
        let book = b.drafts.lock().unwrap();
        let draft = book.read(&key).unwrap_or_default();
        assert!(
            draft.text.is_empty() && draft.files.is_empty(),
            "body {} photos {} accepted {} composing {}",
            !draft.text.is_empty(),
            draft.files.len(),
            book.accepted.contains_key(&key),
            book.composing
        );
    }
    // Both views deliberately share the image identity. Only the larger
    // history thumbnail should remain, with no editable copy. The idle send button must do nothing.
    assert_eq!(sizes(&app), [112.]);
    assert!(!app.shows("移除引用"));
    assert_eq!(
        b.drafts.lock().unwrap().read(&key).unwrap_or_default(),
        Draft::default()
    );
    app.press_key("Enter").unwrap();
    assert!(drain(&mut inbox).is_empty());
    app.type_text(EDIT, "下一条").unwrap();
    assert_eq!(b.drafts.lock().unwrap().read(&key).unwrap().text, "下一条");
}

#[test]
fn direct_busy_is_not_a_queue_receipt_and_only_releases_the_exact_editor_handoff() {
    busy_quote(false, &[]);
}

#[test]
fn direct_busy_paused_queue_explains_the_click_and_keeps_the_quote() {
    busy_quote(true, &[]);
}

#[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
#[test]
fn direct_busy_shows_the_real_continue_action_without_consuming_the_quote() {
    use peer_contract::delivery_receipt::{QUEUE_CHANGE_READ, TrayAction};
    busy_quote(true, &[QUEUE_CHANGE_READ, TrayAction::ResumeQueue.method()]);
}

fn busy_quote(paused: bool, actions: &[&str]) {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let (rpc, mut wire) = rt.block_on(view_reader(true, actions));
    let b = bridge();
    let _context = rt.enter();
    b.attach_reader(&rpc);
    b.update_snapshot(|s| {
        s.conversations
            .get_mut("w")
            .unwrap()
            .messages
            .push(ConversationMessage {
                id: "parent".into(),
                role: ConversationRole::Assistant,
                content: "上轮结论".into(),
                ..Default::default()
            });
        s.edits.source = crate::state_wave4::edits::Source::of(&rpc, s);
    });
    let mut app = shell(&b);
    let mut inbox = b.test_worker();
    let set_queue = |paused: bool| {
        use peer_contract::worker_delivery::{
            ExecutionSlotPhaseWire, QueueDeltaNotification, QueueDrainPolicyWire,
            QueuedMessageItem, WorkerDeliveryTargetKind::MainChat,
        };
        b.worker_queues.apply_delta(QueueDeltaNotification {
            workspace_id: "w".into(),
            target_kind: MainChat,
            target_id: "L".into(),
            slot_phase: Some(ExecutionSlotPhaseWire::Idle),
            drain_policy: Some(if paused {
                QueueDrainPolicyWire::PausedAfterFailure
            } else {
                QueueDrainPolicyWire::Auto
            }),
            drain_pause_reason: paused.then(|| "HANDOFF_SOURCE_CHANGED".into()),
            state_revision: Some(if paused { 12 } else { 13 }),
            has_visible_text: Some(false),
            background: Some(Default::default()),
            items: if paused {
                vec![QueuedMessageItem {
                    queue_id: "older-photo".into(),
                    target_kind: MainChat,
                    target_id: "L".into(),
                    version: 3,
                    seq: 4,
                    status: "queued".into(),
                    ..Default::default()
                }]
            } else {
                vec![]
            },
            ..Default::default()
        });
    };
    if paused {
        set_queue(true);
        app.wait_for("id:queued-messages-header").unwrap();
    } else {
        b.update_snapshot(|s| {
            merge_bot_activity(
                s,
                BotActivityNotification::from_params(&json!({
                    "workspaceId":"w","status":"active","activity":{
                        "turnId":"previous","conversationId":"L","revision":1,
                        "phase":"responding","replyText":"","replyTo":[]}
                }))
                .unwrap(),
            );
        });
        app.wait_for("id:composer-stop").unwrap();
    }
    app.press("引用回复").unwrap();
    app.wait_for("移除引用").unwrap();
    let key = b.drafts.lock().unwrap().active.clone().unwrap().key;
    app.type_text(EDIT, "保留这条引用").unwrap();
    if paused {
        app.press("id:composer-send").unwrap();
    } else {
        app.press_key("Enter").unwrap();
    }
    let cmd = one(&mut inbox);
    let (id, source, _) = parts(&cmd);
    let request = |cmd: &AppCommand| {
        let mut input = text_only(cmd);
        let AppCommand::SendBotMessage { quote: Some(q), .. } = cmd else {
            panic!("lost quote")
        };
        assert_eq!(q.message_id, "parent");
        input.quote_refs = vec![q.message_id.clone(), q.excerpt.clone()];
        input
    };
    let input = request(&cmd);
    assert!(send_check::claim(&b, &cmd));
    app.wait_for("发送中").unwrap();
    assert!(!app.screen().matches("排队中").unwrap());
    let busy = |input_id: &str| {
        serde_json::from_value(json!({
            "ok":false,"inputId":input_id,"code":peer_contract::delivery_receipt::DIRECT_BUSY
        }))
        .unwrap()
    };
    assert_eq!(
        rt.block_on(send_check::publish(
            &b,
            &rpc,
            source,
            &input,
            &busy("other"),
            true
        )),
        None
    );
    assert!(b.drafts.lock().unwrap().awaiting_bot("w", id));
    assert_eq!(
        rt.block_on(send_check::publish(
            &b,
            &rpc,
            source,
            &input,
            &busy(id),
            true
        )),
        Some(false)
    );
    assert!(
        !b.snapshot().conversations["w"]
            .messages
            .iter()
            .any(|m| m.id == id)
    );
    app.wait_for("id:composer-send-refused").unwrap();
    if paused {
        if actions.is_empty() {
            app.wait_for("引用回复没有发出，草稿已保留。队列已暂停，请先处理排队消息再发送。")
                .unwrap();
        } else {
            app.wait_for("id:queued-messages-resume").unwrap();
            app.wait_for("引用回复没有发出，草稿已保留。队列已暂停。“继续发送”只发送排队消息，完成后请再发送草稿。")
                .unwrap();
        }
        assert!(!app.shows("上一轮仍在回复"));
        for width in [1200., 900.] {
            app.set_viewport(Size::new(px(width), px(820.))).unwrap();
            let hint = app
                .screen()
                .layout("id:composer-send-refused")
                .unwrap()
                .unwrap();
            let editor = app.screen().layout(EDIT).unwrap().unwrap();
            assert!(
                !hint.hidden
                    && !hint.clipped
                    && hint.bounds.size.height.0 > 0.
                    && hint.bounds.origin.y.0 + hint.bounds.size.height.0
                        <= editor.bounds.origin.y.0 + 0.5,
                "the refusal must remain readable above the draft at {width}: {hint:?}, {editor:?}"
            );
            if !actions.is_empty() {
                let resume = app
                    .screen()
                    .layout("id:queued-messages-resume")
                    .unwrap()
                    .unwrap();
                assert!(!resume.hidden && !resume.clipped, "{width}: {resume:?}");
            }
        }
        set_queue(false);
    }
    assert!(b.snapshot().chat_error.unwrap().1.contains("没有发出"));
    assert!(!b.drafts.lock().unwrap().awaiting_bot("w", id));
    app.wait_for_gone("发送中", std::time::Duration::from_secs(1))
        .unwrap();
    app.wait_for("移除引用").unwrap();
    assert_eq!(
        b.drafts.lock().unwrap().read(&key).unwrap().text,
        input.text
    );
    assert!(drain(&mut inbox).is_empty());
    // Releasing the previous turn never sends the draft. Only a second click does.
    b.update_snapshot(|s| {
        merge_bot_activity(
            s,
            BotActivityNotification::from_params(&json!({
                "workspaceId":"w","status":"idle","activity":{
                    "turnId":"previous","conversationId":"L","revision":2,
                    "phase":"done","replyText":"","replyTo":[]}
            }))
            .unwrap(),
        );
    });
    app.wait_for_gone("id:composer-stop", std::time::Duration::from_secs(1))
        .unwrap();
    assert!(drain(&mut inbox).is_empty());
    app.press("id:composer-send").unwrap();
    let retry = one(&mut inbox);
    app.wait_for_gone(
        "id:composer-send-refused",
        std::time::Duration::from_secs(1),
    )
    .unwrap();
    let (new_id, new_source, _) = parts(&retry);
    assert_ne!(new_id, id);
    let sent = request(&retry);
    assert_eq!(sent.quote_refs, input.quote_refs);
    assert_eq!(sent.text, input.text);
    assert!(send_check::claim(&b, &retry));
    let accepted = serde_json::from_value(json!({"ok":true,"inputId":new_id})).unwrap();
    rt.block_on(async {
        let replies = async {
            loop {
                let mut line = String::new();
                wire.read_line(&mut line).await.unwrap();
                let q: Value = serde_json::from_str(&line).unwrap();
                let reading = q["method"] == "project.bot.readConversation";
                let answer = if reading {
                    json!({"ok":true,"logicalConversationId":"L","messages":[{"id":"new-input",
                    "inputId":new_id,"role":"user","kind":"user_input","content":sent.text,
                    "quoteRefs":sent.quote_refs,"attachments":[]}]})
                } else {
                    assert_eq!(q["method"], "worker.queue.list");
                    json!({"ok":true,"items":[],"stateRevision":0})
                };
                let reply = json!({"jsonrpc":"2.0","id":q["id"],"result":answer});
                wire.write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
                if reading {
                    break;
                }
            }
        };
        let (outcome, ()) = tokio::time::timeout(std::time::Duration::from_secs(7), async {
            tokio::join!(
                send_check::publish(&b, &rpc, new_source, &sent, &accepted, false),
                replies
            )
        })
        .await
        .unwrap();
        assert_eq!(outcome, Some(false));
    });
    app.wait_for("给 w 发消息，Enter 发送，Shift+Enter 换行…")
        .unwrap();
    assert!(b.snapshot().draft_epoch > 0, "readback not accepted");
    app.wait_for_gone("移除引用", std::time::Duration::from_secs(2))
        .unwrap();
    assert!(
        b.drafts
            .lock()
            .unwrap()
            .read(&key)
            .unwrap_or_default()
            .text
            .is_empty()
    );
    assert!(drain(&mut inbox).is_empty());
}
