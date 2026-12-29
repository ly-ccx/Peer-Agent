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
