//! Real NSH delivery of an OS file drop. A controlled duplex reader
//! answers staging and readback; the Core host test covers those owners.
use super::*;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

#[test]
fn selected_folders_drop_send_and_clear_after_canonical_readback() {
    send_folders(false, false);
}

#[test]
fn selected_folders_picker_cancel_then_reference_two_and_send() {
    send_folders(true, false);
}

#[test]
fn selected_folders_one_failed_reference_blocks_all_until_removed() {
    send_folders(false, true);
}

fn send_folders(via_picker: bool, fail_second: bool) {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let (rpc, mut wire) = rt.block_on(crate::state::worker_queue::stop_regression::view_reader(
        true,
        &[],
    ));
    let _context = rt.enter();
    let b = bridge();
    b.attach_reader(&rpc);
    b.update_snapshot(|s| {
        s.edits.source.attachment = 1;
        s.edits.source = crate::state_wave4::edits::Source::of(&rpc, s);
    });
    let mut app = shell(&b);
    let mut inbox = b.test_worker();
    let key = b.drafts.lock().unwrap().active.clone().unwrap().key;
    let temp = std::env::temp_dir().join(crate::ui::shell::next_op_id("drop"));
    let dirs = ["actorcore", "actorcore_motions"].map(|name| {
        let p = temp.join(name);
        std::fs::create_dir_all(&p).unwrap();
        p
    });
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let task=rt.spawn(async move{
        let mut count=0;
        loop {
            let mut line=String::new();
            if wire.read_line(&mut line).await.unwrap()==0 {break}
            let req:Value=serde_json::from_str(&line).unwrap();
            let p=&req["params"];
            let result=match req["method"].as_str().unwrap(){
                "worker.queue.list"=>json!({"ok":true,"items":[],"stateRevision":0}),
                "attachments.ingest_path"=>{
                    assert_eq!(p["mimeType"],"inode/directory");
                    assert_eq!(p["workspaceId"],"w");
                    let index=usize::from(p["name"]=="actorcore_motions");
                    count+=1;
                    if index == 1 && fail_second {
                        json!({"ok":false,"error":"FOLDER_REFERENCE_UNAVAILABLE"})
                    } else {
                    json!({"ok":true,"attachment":{"kind":"folder","id":p["id"],"name":p["name"],"mimeType":"inode/directory",
                         "sizeBytes":0,"blobDigest":(["a","b"][index].repeat(64)),"draftBlobDigest":(["c","d"][index].repeat(64))}})
                    }
                },
                "project.bot.readConversation"=>rx.recv().await.unwrap(),
                _=>panic!("unexpected request {}",req["method"])
            };
            let reply=json!({"jsonrpc":"2.0","id":req["id"],"result":result});
            wire.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
            if req["method"]=="project.bot.readConversation" {break}
        }
        // Keep the negotiated reader live until the editor consumes the receipt.
        (count,wire)
    });
    app.type_text(EDIT, "你看看呢？").unwrap();
    if via_picker {
        let trigger = "id:composer-attach";
        let reference = "引用文件夹（按需只读）";
        app.press(trigger).unwrap();
        app.wait(std::time::Duration::from_millis(50)).unwrap();
        let entries = app.menu().expect("attachment menu");
        for text in ["添加文件或图片", reference] {
            assert!(
                entries
                    .iter()
                    .any(|item| item.label == text && !item.disabled)
            );
        }
        app.close_menu().unwrap();
        app.wait(std::time::Duration::from_millis(50)).unwrap();
        assert!(app.menu().is_none());
        assert!(
            b.drafts
                .lock()
                .unwrap()
                .read(&key)
                .unwrap()
                .files
                .is_empty()
        );
        assert!(drain(&mut inbox).is_empty());
        app.on_open_dialog(dirs.to_vec()).unwrap();
        app.press(trigger).unwrap();
        app.wait(std::time::Duration::from_millis(50)).unwrap();
        app.choose_menu_item(reference).unwrap();
    } else {
        app.drop_files(
            "id:composer-card",
            dirs.map(|p| format!("file://{}", p.display())).to_vec(),
        )
        .unwrap();
    }
    if fail_second {
        let notice = "无法引用此文件夹。请移除后重新选择可读的原目录。";
        app.wait_for(notice).unwrap();
        app.wait_for("按需只读").unwrap();
        app.press(SEND).unwrap();
        assert!(drain(&mut inbox).is_empty());
        assert!(app.shows(notice));
        let draft = b.drafts.lock().unwrap().read(&key).unwrap();
        assert_eq!(draft.text, "你看看呢？");
        assert_eq!(draft.files.len(), 2);
        app.press("id:composer-remove-attachment-1").unwrap();
        app.wait(std::time::Duration::from_millis(50)).unwrap();
        assert!(!app.shows(notice));
    }
    let expected = if fail_second {
        vec!["actorcore"]
    } else {
        vec!["actorcore", "actorcore_motions"]
    };
    for _ in 0..90 {
        app.wait(std::time::Duration::from_millis(16)).unwrap();
        if b.drafts
            .lock()
            .unwrap()
            .read(&key)
            .is_some_and(|d| d.files.len() == expected.len() && !needs_staging(&d.files))
        {
            break;
        }
    }
    std::fs::remove_dir_all(temp).unwrap();
    assert!(app.shows("按需只读"));
    app.press(SEND).unwrap();
    let cmd = one(&mut inbox);
    assert!(send_check::claim(&b, &cmd));
    let AppCommand::SendBotMessage { attachments, .. } = &cmd else {
        unreachable!()
    };
    assert_eq!(
        attachments
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>(),
        expected
    );
    assert!(attachments.iter().all(|a| a.local_path.is_none()));
    let mut input = text_only(&cmd);
    input.attachments = attachments.clone();
    let mut saved = attachments.clone();
    for item in &mut saved {
        item.draft_blob_digest = None;
    }
    let (id, src, text) = parts(&cmd);
    tx.send(json!({"ok":true,"logicalConversationId":"L","messages":[{"id":"persisted","role":"user","kind":"user_input","inputId":id,"content":text,"attachments":saved}]})).unwrap();
    let reply = serde_json::from_value(json!({"ok":true,"inputId":id})).unwrap();
    let _wire = rt.block_on(async {
        let published = send_check::publish(&b, &rpc, src, &input, &reply, true).await;
        let (count, wire) = tokio::time::timeout(std::time::Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(count, 2);
        assert_eq!(published, Some(false));
        wire
    });
    app.wait_for("给 w 发消息，Enter 发送，Shift+Enter 换行…")
        .unwrap();
    assert_eq!(
        b.drafts.lock().unwrap().read(&key).unwrap_or_default(),
        Draft::default()
    );
    app.press(SEND).unwrap();
    assert!(drain(&mut inbox).is_empty());
}
