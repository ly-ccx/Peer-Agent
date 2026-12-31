//! The macOS picker/drop uses ingest_path. Directly sending a data URL
//! exercises a different input representation, even with the same PNG.
use super::*;
use peer_contract::conversation::ComposerAttachmentPayload;
use std::fs;

async fn stage(engine: &Arc<CoreEngine>, ws: &str, path: &Path, id: &str, mime: &str) -> Value {
    let reply = rpc_call(
        engine,
        "attachments.ingest_path",
        json!({
            "workspaceId":ws, "path":path, "id":id,
            "name":path.file_name().unwrap().to_str().unwrap(), "mimeType":mime
        }),
    )
    .await;
    assert_eq!(reply["result"]["ok"], true, "{reply}");
    let chip: ComposerAttachmentPayload =
        serde_json::from_value(reply["result"]["attachment"].clone()).unwrap();
    assert!(chip.draft_blob_digest.is_some() && chip.blob_digest.is_some());
    assert!(chip.local_path.is_none() && chip.data_url.is_none());
    json!(chip)
}

async fn stage_two_pngs(
    engine: &Arc<CoreEngine>,
    ws: &str,
    root: &Path,
) -> (Vec<Value>, Vec<String>) {
    let mut images = Vec::new();
    let mut parts = Vec::new();
    for (id, size) in [("first", 1_017_065), ("second", 1_087_019)] {
        let img = png(id, size);
        let data = img["dataUrl"].as_str().unwrap();
        let path = root.join(id).join("same.png");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            STANDARD.decode(data.split_once(',').unwrap().1).unwrap(),
        )
        .unwrap();
        parts.push(stage(engine, ws, &path, id, "image/png").await);
        fs::remove_file(path).unwrap(); // no re-opening a chosen path later
        images.push(data.to_owned());
    }
    (parts, images)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn desktop_originals_queue_in_order_and_arrive_intact() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    desktop_queue_home(&home);
    fs::create_dir_all(&project).unwrap();
    let turns = Arc::new(AtomicUsize::new(0));
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let server = start_gated_at(
        2,
        turns.clone(),
        entered.clone(),
        release.clone(),
        seen.clone(),
    )
    .await;
    let engine = start_engine(&home, server.endpoint.clone());
    let (ws, bot, logical) = setup_workspace(&home, &project, &engine);
    let method = "project.bot.submitInput";
    let submit = |id: &str| {
        json!({
            "workspaceId":ws, "registrationId":bot, "conversationId":logical,
            "inputId":id, "text":id, "surface":"desktop"
        })
    };
    let (parts, images) = stage_two_pngs(&engine, &ws, dir.path()).await;
    let before = rpc_call(&engine, method, submit("before-shot")).await;
    assert_eq!(before["result"]["ok"], true, "{before}");
    timeout(Duration::from_secs(12), async {
        loop {
            if engine
                .project_host
                .host()
                .find_reply_for_input(&ws, "before-shot")
                .unwrap()
                .is_some()
                && !engine
                    .project_host
                    .is_main_chat_turn_active(&ws, Some(&logical))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("prior reply");
    let quote = quote_refs(&engine, &ws);
    let first = rpc_call(&engine, method, submit("first-turn")).await;
    assert_eq!(first["result"]["ok"], true, "{first}");
    timeout(Duration::from_secs(5), entered.notified())
        .await
        .unwrap();
    let mut next = submit("pair");
    next["attachments"] = json!(parts);
    next["text"] = json!("  后一条带两张图  \n");
    let mut quoted = submit("quote");
    quoted["quoteRefs"] = quote.clone();
    quoted["text"] = json!("好");
    let mut both = next.clone();
    both["quoteRefs"] = quote.clone();
    both["inputId"] = json!("both");
    let mut media_only = next.clone();
    media_only["inputId"] = json!("media");
    media_only["text"] = json!("");
    let mut inline = submit("inline");
    inline["attachments"] = json!([png("small", 32768)]);
    let mut padded = submit("padded");
    padded["text"] = json!("  好 \n");
    for item in [
        next,
        submit("plain"),
        quoted,
        both,
        padded,
        media_only,
        inline,
    ] {
        let ans = rpc_call(&engine, method, item.clone()).await;
        assert_eq!(ans["result"]["status"], "queued_for_next_turn", "{ans}");
    }
    let target = json!({"workspaceId":ws,"targetId":logical,"targetKind":"main_chat"});
    let list = rpc_call(&engine, "worker.queue.list", target.clone()).await;
    let items = list["result"]["items"].as_array().unwrap();
    let ids = items
        .iter()
        .map(|x| x["queueId"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        ids,
        [
            "pair", "plain", "quote", "both", "padded", "media", "inline"
        ]
    );
    assert_eq!(items[0]["fullText"], "  后一条带两张图  \n");
    assert_eq!(items[0]["attachmentCount"], 2);
    assert_eq!(items[2]["attachmentCount"], 0);
    assert_eq!(items[2]["fullText"], "好");
    assert!(!items[0].to_string().contains("base64"));
    assert!(!items[0].to_string().contains(dir.path().to_str().unwrap()));
    assert!(
        items
            .windows(2)
            .all(|pair| pair[0]["seq"].as_i64().unwrap() < pair[1]["seq"].as_i64().unwrap())
    );
    assert_eq!(turns.load(Ordering::SeqCst), 2);
    release.notify_one();
    timeout(Duration::from_secs(18), async {
        loop {
            if engine
                .project_host
                .host()
                .find_reply_for_input(&ws, "inline")
                .unwrap()
                .is_some()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("drain");
    let drained = rpc_call(&engine, "worker.queue.list", target).await;
    assert_eq!(drained["result"]["items"], json!([]));
    shutdown_engine(&engine).await;
    assert_eq!(turns.load(Ordering::SeqCst), 9);
    let got = seen.lock().unwrap();
    assert_eq!(got.len(), 9);
    for ix in [2, 5, 7] {
        for image in &images {
            assert_eq!(got[ix].matches(image).count(), 1, "turn {ix}");
        }
        assert!(got[ix].find(&images[0]) < got[ix].find(&images[1]));
    }
    assert!(got[2].contains("后一条带两张图"));
    assert!(got[3].contains("plain"));
    assert!(got[4].contains("好"));
    assert!(got[6].contains("好"));
    for ix in [4, 5] {
        assert!(
            got[ix].contains("before-shot"),
            "missing original quoted reply on turn {ix}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn staged_attachment_loss_stops_the_whole_line_until_explicit_resume() {
    change_original(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn identical_folder_name_different_identity_is_not_a_replacement() {
    change_original(true).await;
}

async fn change_original(change_folder: bool) {
    use peer_contract::delivery_receipt::{
        FOLDER_UNAVAILABLE, QUEUE_ATTACHMENT_UNAVAILABLE, QUEUE_QUOTE_UNAVAILABLE,
    };
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    desktop_queue_home(&home);
    fs::create_dir_all(&project).unwrap();
    let turns = Arc::new(AtomicUsize::new(0));
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let server = start_gated_mock_server(
        turns.clone(),
        entered.clone(),
        release.clone(),
        seen.clone(),
    )
    .await;
    let engine = start_engine(&home, server.endpoint.clone());
    let (ws, bot, logical) = setup_workspace(&home, &project, &engine);
    let method = "project.bot.submitInput";
    let submit = |id: &str| {
        json!({
            "workspaceId":ws, "registrationId":bot, "conversationId":logical,
            "inputId":id, "text":id, "surface":"desktop"
        })
    };
    let target = json!({"workspaceId":ws,"targetId":logical,"targetKind":"main_chat"});
    let source = dir.path().join("selected folder");
    let side = dir.path().join("selected sibling");
    for root in [&source, &side] {
        fs::create_dir_all(root.join("nested")).unwrap();
        fs::write(root.join("nested/secret.txt"), "NEVER_AUTO_READ").unwrap();
    }
    let saved = dir.path().join("held");
    let file = dir.path().join("media.bin");
    fs::write(&file, [1, 0, 255, 3, 2]).unwrap();
    let document = dir.path().join("manifest.txt");
    fs::write(&document, "只读文档 🧶").unwrap();
    let first = stage(&engine, &ws, &source, "folder-a", "inode/directory").await;
    let second = stage(&engine, &ws, &side, "folder-b", "inode/directory").await;
    let binary = stage(&engine, &ws, &file, "media", "application/octet-stream").await;
    assert_eq!(binary["kind"], "file");
    let text = stage(&engine, &ws, &document, "manifest", "text/plain").await;
    assert_eq!(text["kind"], "text");
    let blob = home
        .join("project-runtime")
        .join(&ws)
        .join("input-draft-blobs")
        .join(format!(
            "{}.json",
            text["draftBlobDigest"].as_str().unwrap()
        ));
    let mut head = submit("head");
    head["attachments"] = json!([first, text, binary, second, png("img", 32768)]);
    let accepted = rpc_call(&engine, method, submit("before-shot")).await;
    assert_eq!(accepted["result"]["ok"], true, "{accepted}");
    timeout(Duration::from_secs(5), entered.notified())
        .await
        .unwrap();

    let mut absent = submit("missing");
    absent["quoteRefs"] = json!(["no-original", "never promote this excerpt"]);
    let failure = rpc_call(&engine, method, absent).await;
    assert_eq!(
        failure["result"]["code"], QUEUE_QUOTE_UNAVAILABLE,
        "{failure}"
    );
    let mut forged = head.clone();
    forged["inputId"] = json!("forged");
    forged["attachments"][1]["blobDigest"] = json!("0".repeat(64));
    let failure = rpc_call(&engine, method, forged).await;
    assert_eq!(
        failure["result"]["code"], QUEUE_ATTACHMENT_UNAVAILABLE,
        "{failure}"
    );
    for item in [head.clone(), submit("tail")] {
        let ans = rpc_call(&engine, method, item).await;
        assert_eq!(ans["result"]["status"], "queued_for_next_turn", "{ans}");
    }
    let duplicate = rpc_call(&engine, method, head.clone()).await;
    assert_ne!(duplicate["result"]["ok"], true);
    let mut changed = head.clone();
    changed["attachments"].as_array_mut().unwrap().swap(0, 3);
    let conflict = rpc_call(&engine, method, changed).await;
    assert_eq!(
        conflict["result"]["code"], "OPERATION_CONFLICT",
        "{conflict}"
    );
    if change_folder {
        fs::rename(&source, &saved).unwrap();
        fs::create_dir(&source).unwrap();
    } else {
        fs::rename(&blob, &saved).unwrap();
    }
    let stale = rpc_call(&engine, method, head.clone()).await;
    assert_eq!(stale["error"]["message"], "DELIVERY_UNCONFIRMED", "{stale}");
    release.notify_one();
    let paused = timeout(Duration::from_secs(10), async {
        loop {
            let response = rpc_call(&engine, "worker.queue.list", target.clone()).await;
            let state = &response["result"];
            if state["drainPolicy"] == "paused_after_failure" {
                break state.clone();
            }
            assert!(
                turns.load(Ordering::SeqCst) <= 1,
                "missing originals must stop the drain"
            );
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("pause");
    assert_eq!(
        paused["drainPauseReason"],
        if change_folder {
            FOLDER_UNAVAILABLE
        } else {
            QUEUE_ATTACHMENT_UNAVAILABLE
        }
    );
    let rows = paused["items"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["queueId"], "head");
    assert_eq!(rows[0]["version"], 3);
    assert_eq!(rows[0]["mainOriginal"]["attachments"], head["attachments"]);
    assert_eq!(rows[1]["queueId"], "tail");
    assert_eq!(rows[1]["version"], 1);
    let snap = MatterKernelV10::open_live_readonly(&home)
        .unwrap()
        .read_bot_projection_snapshot(&ws, &bot, &logical, None, 32)
        .unwrap();
    assert_eq!(snap.attempts.len(), 1);
    if change_folder {
        fs::remove_dir(&source).unwrap();
        fs::rename(&saved, &source).unwrap();
    } else {
        fs::rename(&saved, &blob).unwrap();
    }
    shutdown_engine(&engine).await;
    drop(engine);
    let engine = start_engine(&home, server.endpoint.clone());
    let rt = &engine.project_host;
    rt.start_due_work(engine.shutdown.child_token());
    rt.reconcile_all_active_bots().await;
    rt.reconcile_startup_slots_once(&ws);
    let reopened = rpc_call(&engine, "worker.queue.list", target.clone()).await;
    assert_eq!(reopened["result"]["items"], paused["items"]);
    assert_eq!(reopened["result"]["drainPolicy"], "paused_after_failure");
    assert_eq!(turns.load(Ordering::SeqCst), 1);
    resume(&engine, &home, &ws, &bot, &logical).await;
    timeout(Duration::from_secs(12), async {
        loop {
            if rt
                .host()
                .find_reply_for_input(&ws, "tail")
                .unwrap()
                .is_some()
            {
                break;
            }
            let list = rpc_call(&engine, "worker.queue.list", target.clone()).await;
            assert_eq!(
                list["result"]["drainPolicy"], "auto",
                "{:?}",
                list["result"]["drainPauseReason"]
            );
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("resume");
    shutdown_engine(&engine).await;
    let got = seen.lock().unwrap();
    assert_eq!(got.len(), 3);
    for needle in [
        "selected folder",
        "selected sibling",
        "media.bin",
        "manifest.txt",
        "data:image/png;base64,",
    ] {
        assert!(got[1].contains(needle), "{needle}");
    }
    assert!(!got[1].contains("NEVER_AUTO_READ"));
    assert!(got[2].contains("tail"));
}

/// Exercise the external desktop route as well as the native HTTP mock. The
/// test peer gates a prompt and records exactly the blocks it receives.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_busy_desktop_preserves_quoted_and_staged_followups() {
    use super::super::selected_folders::{start_acp_fixture, wait_for_answer};
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    desktop_queue_home(&home);
    fs::create_dir_all(&project).unwrap();
    let script = r#"#!/usr/bin/env python3
import json, pathlib, sys, time
if "--version" in sys.argv:
    print("fixture v2.4.5")
    sys.exit(0)
root = pathlib.Path(__file__).parent
def emit(**frame):
    print(json.dumps(dict(jsonrpc="2.0", **frame)), flush=True)
for raw in sys.stdin:
    frame = json.loads(raw)
    method, reply, params = frame.get("method"), frame.get("id"), frame.get("params", {})
    if method == "initialize":
        emit(id=reply,result=dict(protocolVersion=1,agentCapabilities={"loadSession":True,"promptCapabilities":{"image":True},"mcpCapabilities":{"http":True}},agentInfo={"name":"fixture","version":"2.4.5"}))
    elif method in ("session/load","session/new"):
        emit(id=reply,result=dict(sessionId="queued-desktop",models={"currentModelId":"fixture-model","availableModels":[{"modelId":"fixture-model","name":"Fixture"}]}))
    elif method == "session/prompt":
        i = len(list(root.glob("prompt-*.json")))
        (root / ("prompt-%d.json"%i)).write_text(json.dumps(params["prompt"]))
        if i == 1:
            for _ in range(1200):
                if (root / "release").exists():
                    break
                time.sleep(0.02)
            else:
                sys.exit(1)
        emit(method="session/update", params={"sessionId":params["sessionId"], "update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Reply from fixture %d"%i}}})
        emit(id=reply,result=dict(stopReason="end_turn"))
    elif reply is not None:
        emit(id=reply,result={})
"#;
    let (engine, ws, bot, logical) = start_acp_fixture(&home, &project, script);
    let (parts, images) = stage_two_pngs(&engine, &ws, dir.path()).await;
    let method = "project.bot.submitInput";
    let submit = |id: &str| {
        json!({
            "workspaceId":ws,"registrationId":bot,"conversationId":logical,
            "inputId":id,"text":id,"surface":"desktop"
        })
    };
    let before = rpc_call(&engine, method, submit("before-shot")).await;
    assert_eq!(before["result"]["ok"], true, "{before}");
    wait_for_answer(&home, "before-shot").await;
    let quote = quote_refs(&engine, &ws);
    assert!(quote[1].as_str().unwrap().contains("Reply from fixture 0"));
    let active = rpc_call(&engine, method, submit("gated-prompt")).await;
    assert_eq!(active["result"]["ok"], true, "{active}");
    timeout(Duration::from_secs(12), async {
        while !home.join("prompt-1.json").exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("external prompt must start");
    let mut pair = submit("two-images");
    pair["attachments"] = json!(parts);
    let mut reply = submit("quoted-answer");
    reply["quoteRefs"] = quote;
    reply["text"] = json!("好");
    for item in [pair, submit("middle-turn"), reply] {
        let result = rpc_call(&engine, method, item).await;
        assert_eq!(
            result["result"]["status"], "queued_for_next_turn",
            "{result}"
        );
    }
    assert!(!home.join("prompt-2.json").exists());
    fs::write(home.join("release"), []).unwrap();
    wait_for_answer(&home, "quoted-answer").await;
    shutdown_engine(&engine).await;
    assert!(!home.join("prompt-5.json").exists());
    for (i, needle) in [
        "before-shot",
        "gated-prompt",
        "two-images",
        "middle-turn",
        "好",
    ]
    .iter()
    .enumerate()
    {
        let blocks: Vec<Value> =
            serde_json::from_slice(&fs::read(home.join(format!("prompt-{i}.json"))).unwrap())
                .unwrap();
        let text: String = blocks.iter().filter_map(|v| v["text"].as_str()).collect();
        assert!(text.contains(*needle), "turn {i} missing {needle}");
        if i == 4 {
            assert!(
                text.contains("Reply from fixture 0"),
                "missing quoted answer"
            );
        }
        let sent: Vec<_> = blocks.iter().filter(|v| v["type"] == "image").collect();
        assert_eq!(sent.len(), if i == 2 { 2 } else { 0 }, "turn {i}");
        for (part, img) in sent.into_iter().zip(&images) {
            assert_eq!(part["mimeType"], "image/png");
            assert_eq!(
                part["data"].as_str().unwrap().len(),
                img.split_once(',').unwrap().1.len()
            );
            assert!(
                part["data"].as_str() == Some(img.split_once(',').unwrap().1),
                "image mismatch"
            );
        }
    }
}
