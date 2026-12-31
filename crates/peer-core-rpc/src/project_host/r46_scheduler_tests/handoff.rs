//! Exercise the real desktop receipt, staging, claim and model wire together.
use super::*;
#[cfg(all(feature = "local-daily", not(feature = "local-acceptance")))]
mod staged;
use base64::{Engine as _, engine::general_purpose::STANDARD};

fn png(id: &str, bytes: usize) -> Value {
    // Decode as a real PNG, including at exactly the inline limit.
    let encode = |padding: usize| {
        let (width, height) = if bytes <= 32768 {
            (100, 100)
        } else {
            (610, 459)
        };
        let mut buf = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut buf, width, height);
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_compression(png::Compression::NoCompression);
            encoder
                .add_text_chunk("Comment".into(), "x".repeat(padding))
                .unwrap();
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&vec![42; (width * height * 3) as usize])
                .unwrap();
        }
        buf
    };
    let raw = encode(bytes - encode(0).len());
    assert_eq!(raw.len(), bytes);
    json!({
        "id": id, "kind": "image", "name": format!("{id}.png"), "mimeType":"image/png",
        "sizeBytes":raw.len(), "dataUrl":format!("data:image/png;base64,{}", STANDARD.encode(raw))
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r46_handoff_queued_screenshot_and_next_user_once() {
    through_queue(Handoff::Run, false).await;
}

#[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r46_handoff_damaged_blob_retains_queue_and_explicit_resume_only_sends_originals() {
    through_queue(Handoff::Run, true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r46_handoff_restart_after_answer_before_preparation() {
    through_queue(Handoff::Restart, false).await;
}

#[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r46_handoff_restart_after_explicit_resume_keeps_the_same_message() {
    through_queue(Handoff::Restart, true).await;
}

// The default build lacks the signed daily route. Keep a separate guard
// for a legacy row: a normalized image must never be inferred from labels.
#[cfg(not(any(feature = "local-daily", feature = "local-acceptance")))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_queue_without_original_receipt_keeps_the_image_and_tail() {
    through_queue(Handoff::Unproven, false).await;
}

enum Handoff {
    #[cfg(not(any(feature = "local-daily", feature = "local-acceptance")))]
    Unproven,
    Run,
    Restart,
}

async fn through_queue(handoff: Handoff, damaged: bool) {
    let held_quote = damaged
        && cfg!(all(
            feature = "local-daily",
            not(feature = "local-acceptance")
        ));
    let drained_turns = 3 + usize::from(held_quote);
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    // A positive image handoff requires the original enqueue receipt.
    // Outside the daily desktop, only an exclusively provisioned fixture
    // produces that proof. Never upgrade a legacy directory in place.
    #[cfg(not(any(feature = "local-daily", feature = "local-acceptance")))]
    let scoped = !matches!(handoff, Handoff::Unproven);
    #[cfg(any(feature = "local-daily", feature = "local-acceptance"))]
    let scoped = cfg!(feature = "local-acceptance") || !cfg!(target_os = "macos");
    if scoped {
        peer_runtime::manifest::RuntimeInstanceStore::create_isolated_worker_root(&home).unwrap();
    } else {
        std::fs::create_dir_all(&home).unwrap();
    }
    std::fs::create_dir_all(&project).unwrap();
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
    let submit = |id: &str| {
        json!({"workspaceId":ws, "registrationId":bot, "conversationId":logical,
        "inputId":id, "text":id, "surface":"desktop"})
    };
    let method = "project.bot.submitInput";
    let first = rpc_call(&engine, method, submit("before-shot")).await;
    assert_eq!(first["result"]["ok"], true, "{first}");
    timeout(Duration::from_secs(5), entered.notified())
        .await
        .unwrap();

    let image = png("screenshot", 843_682);
    let path = {
        use sha2::{Digest, Sha256};
        let bytes = STANDARD
            .decode(
                image["dataUrl"]
                    .as_str()
                    .unwrap()
                    .split_once(',')
                    .unwrap()
                    .1,
            )
            .unwrap();
        let digest = Sha256::digest(bytes);
        home.join("project-runtime")
            .join(&ws)
            .join("attachment-blobs")
            .join(format!("{digest:x}.png"))
    };
    if damaged {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"wrong content").unwrap();
    }
    let mut next = submit("with-shot");
    let inline = png("inline", 32 * 1024);
    next["attachments"] = json!([inline, image]);
    for request in [next, submit("after-shot")] {
        let q = rpc_call(&engine, method, request).await;
        assert_eq!(q["result"]["status"], "queued_for_next_turn", "{q}");
    }
    let restart = matches!(handoff, Handoff::Restart);
    if restart && !damaged {
        engine
            .project_host
            .lose_next_handoff
            .store(true, Ordering::SeqCst);
    }
    release.notify_one();
    #[cfg(not(any(feature = "local-daily", feature = "local-acceptance")))]
    if matches!(handoff, Handoff::Unproven) {
        let retained = timeout(Duration::from_secs(8), async {
            loop {
                let list = rpc_call(
                    &engine,
                    "worker.queue.list",
                    json!({
                       "workspaceId":ws,"targetKind":"main_chat","targetId":logical
                    }),
                )
                .await;
                if list["result"]["drainPolicy"] == "paused_after_failure" {
                    break list["result"].clone();
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
        })
        .await
        .expect("unproven legacy image must be retained");
        assert_eq!(retained["drainPauseReason"], "HANDOFF_SOURCE_CHANGED");
        assert_eq!(retained["items"].as_array().unwrap().len(), 2);
        assert_eq!(retained["items"][0]["queueId"], "with-shot");
        assert_eq!(retained["items"][0]["attachmentCount"], 2);
        assert_eq!(retained["items"][1]["queueId"], "after-shot");
        shutdown_engine(&engine).await;
        assert_eq!(turns.load(Ordering::SeqCst), 1);
        return;
    }
    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    if damaged {
        let paused = timeout(Duration::from_secs(8), async {
            loop {
                let list = rpc_call(
                    &engine,
                    "worker.queue.list",
                    json!({
                        "workspaceId":ws,"targetKind":"main_chat","targetId":logical
                    }),
                )
                .await;
                if list["result"]["drainPolicy"] == "paused_after_failure"
                    && engine
                        .project_host
                        .host()
                        .find_reply_for_input(&ws, "before-shot")
                        .unwrap()
                        .is_some()
                {
                    break list["result"].clone();
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
        })
        .await
        .expect("mismatched bytes must not be admitted");
        assert_eq!(paused["drainPauseReason"], "HANDOFF_SOURCE_CHANGED");
        assert_eq!(paused["items"][0]["queueId"], "with-shot");
        assert_eq!(paused["items"][0]["version"], 3);
        let k = MatterKernelV10::open_live_readonly(&home).unwrap();
        let snap = k
            .read_bot_projection_snapshot(&ws, &bot, &logical, None, 32)
            .unwrap();
        assert_eq!(snap.attempts.len(), 1);
        let mut quote = submit("quote-on-hold");
        quote["quoteRefs"] = quote_refs(&engine, &ws);
        let answer = rpc_call(&engine, method, quote).await;
        if held_quote {
            assert_eq!(
                answer["result"]["status"], "queued_for_next_turn",
                "{answer}"
            );
        } else {
            assert_eq!(
                answer["result"],
                json!({"ok":false,"code":peer_contract::delivery_receipt::DIRECT_BUSY,"inputId":"quote-on-hold"}),
                "{answer}"
            );
        }
        assert_eq!(turns.load(Ordering::SeqCst), 1);
        // Remove only the corrupt fixture. Explicit resume re-stages the retained
        // original. Only the negotiated desktop also holds a quote behind it.
        assert_eq!(std::fs::read(&path).unwrap(), b"wrong content");
        std::fs::remove_file(&path).unwrap();
        if restart {
            engine
                .project_host
                .lose_next_handoff
                .store(true, Ordering::SeqCst);
        }
        resume(&engine, &home, &ws, &bot, &logical).await;
    }
    let engine = if restart {
        timeout(Duration::from_secs(8), async {
            while engine.project_host.lose_next_handoff.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the previous answer must commit before shutdown");
        assert_eq!(turns.load(Ordering::SeqCst), 1);
        assert!(!path.exists(), "preparation cannot precede the handoff");
        let previous = engine.project_host.owner_epoch().to_owned();
        shutdown_engine(&engine).await;
        drop(engine);
        let next = start_engine(&home, server.endpoint.clone());
        let rt = &next.project_host;
        assert_ne!(rt.owner_epoch(), previous);
        rt.start_due_work(next.shutdown.child_token());
        rt.reconcile_all_active_bots().await;
        rt.reconcile_startup_slots_once(&ws);
        next
    } else {
        engine
    };
    timeout(Duration::from_secs(12), async {
        loop {
            let list = rpc_call(
                &engine,
                "worker.queue.list",
                json!({
                    "workspaceId":ws,"targetKind":"main_chat","targetId":logical
                }),
            )
            .await;
            let slot = &list["result"];
            assert_eq!(
                slot["drainPolicy"],
                "auto",
                "unexpected pause: {:?}, turns={}",
                slot["drainPauseReason"],
                turns.load(Ordering::SeqCst)
            );
            if slot["slotPhase"] == "idle"
                && slot["items"] == json!([])
                && turns.load(Ordering::SeqCst) >= drained_turns
                && (!held_quote || engine.project_host.host().find_reply_for_input(&ws, "quote-on-hold").unwrap().is_some())
                // Slot completion commits the outbox. Its separate, indexed
                // history receipt may arrive later, especially after restart.
                && engine.project_host.host().find_reply_for_input(&ws, "after-shot").unwrap().is_some()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("both items must auto-drain");
    for id in ["before-shot", "with-shot", "after-shot"] {
        assert!(
            engine
                .project_host
                .host()
                .find_reply_for_input(&ws, id)
                .unwrap()
                .is_some(),
            "{id}"
        );
    }
    assert_eq!(turns.load(Ordering::SeqCst), drained_turns);
    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    if damaged {
        // The same user text and quote under another input ID is a new send.
        let mut retry = submit("quote-by-user");
        retry["text"] = json!("quote-on-hold");
        retry["quoteRefs"] = quote_refs(&engine, &ws);
        let sent = rpc_call(&engine, method, retry).await;
        assert_eq!(sent["result"]["ok"], true, "{sent}");
        timeout(Duration::from_secs(8), async {
            while engine
                .project_host
                .host()
                .find_reply_for_input(&ws, "quote-by-user")
                .unwrap()
                .is_none()
            {
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
        })
        .await
        .expect("an explicit quoted submission after draining must answer");
        let k = MatterKernelV10::open_live_readonly(&home).unwrap();
        let snap = k
            .read_bot_projection_snapshot(&ws, &bot, &logical, None, 32)
            .unwrap();
        assert_eq!(snap.attempts.len(), drained_turns + 1);
        assert_eq!(
            snap.attempts
                .iter()
                .filter(|a| a.input_id == "quote-on-hold")
                .count(),
            usize::from(held_quote)
        );
        assert_eq!(
            snap.attempts
                .iter()
                .filter(|a| a.input_id == "quote-by-user")
                .count(),
            1
        );
    }
    shutdown_engine(&engine).await;
    let requests = seen.lock().unwrap();
    assert_eq!(requests.len(), drained_turns + usize::from(damaged));
    for request in &requests[3..] {
        assert!(request.contains("quote-on-hold"));
        assert!(request.contains("before-shot"));
    }
    assert!(requests[0].contains("before-shot"));
    assert!(requests[1].contains("with-shot"));
    let small = requests[1]
        .find(inline["dataUrl"].as_str().unwrap())
        .unwrap();
    let large = requests[1]
        .find(image["dataUrl"].as_str().unwrap())
        .unwrap();
    assert!(small < large, "the two images changed order");
    assert_eq!(std::fs::metadata(path).unwrap().len(), 843_682);
    assert!(requests[2].contains("after-shot"));
}

#[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
fn quote_refs(engine: &CoreEngine, ws: &str) -> Value {
    let reply = engine
        .project_host
        .host()
        .find_reply_for_input(ws, "before-shot")
        .unwrap()
        .unwrap();
    json!([
        reply["id"].as_str().unwrap(),
        reply["content"].as_str().unwrap()
    ])
}

#[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
pub(super) async fn resume(
    engine: &Arc<CoreEngine>,
    home: &Path,
    ws: &str,
    bot_id: &str,
    logical: &str,
) {
    use peer_contract::{delivery_receipt::*, worker_delivery::QueueListResponse};
    let snapshot = rpc_call(
        engine,
        "worker.queue.list",
        json!({
            "workspaceId":ws,"targetKind":"main_chat","targetId":logical,
        }),
    )
    .await;
    let state: QueueListResponse = serde_json::from_value(snapshot["result"].clone()).unwrap();
    let row = &state.items[0];
    let access = PolicyStore::new(home).read_existing(ws).unwrap();
    let original = TrayChange {
        key: TrayKey {
            workspace_id: ws.to_owned(),
            registration_id: bot_id.to_owned(),
            logical_conversation_id: logical.to_owned(),
            target_id: logical.to_owned(),
            target_kind: state.target_kind,
            action: TrayAction::ResumeQueue,
            operation_id: "r46-resume".into(),
        },
        sender: FollowupSender::Desktop {
            client: "1".into(),
            connection: "1".into(),
            generation: "1".into(),
            attachment: "1".into(),
            access_revision: access.revision.to_string(),
            incarnation: "1".into(),
        },
        state_revision: state.state_revision.unwrap(),
        epoch: state.current_epoch,
        active_turn_id: state.active_turn_id,
        drain_policy: state.drain_policy.unwrap(),
        pause_reason: state.drain_pause_reason,
        queue_id: row.queue_id.clone(),
        version: row.version,
        seq: row.seq,
        priority_rank: row.priority_rank,
        content_sha256: crate::queued_item_digest(row).unwrap(),
        editor: None,
    };
    assert!(original.valid());
    let resumed = rpc_call(engine, QUEUE_CONTINUE, json!(original)).await;
    assert_eq!(resumed["result"]["original"], json!(original), "{resumed}");
}

/// The first RPC has reserved input-<id>, but no model turn exists yet.
/// Failing here must release that exact reservation and keep B for Resume.
#[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r46_handoff_model_load_failure_releases_only_the_original_input() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let turns = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new(Notify::new());
    gate.notify_one();
    let server = start_gated_mock_server(turns.clone(), Arc::default(), gate, Arc::default()).await;
    let success = route_loader(server.endpoint.clone());
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let engine = start_with_loader(home.path(), {
        let entered = entered.clone();
        let release = release.clone();
        let calls = AtomicUsize::new(0);
        Arc::new(move |dir, id, model, force, cancel| {
            if calls.fetch_add(1, Ordering::SeqCst) > 0 {
                return success(dir, id, model, force, cancel);
            }
            let release = release.clone();
            entered.notify_one();
            Box::pin(async move {
                release.notified().await;
                Err(crate::RpcError::internal_error("MODEL_UNAVAILABLE"))
            })
        })
    });
    let (ws, bot, logical) = setup_workspace(home.path(), project.path(), &engine);
    let submit = |id: &str| {
        rpc_call(
            &engine,
            "project.bot.submitInput",
            json!({
                "workspaceId":ws,"registrationId":bot,"conversationId":logical,
                "inputId":id,"text":id,"surface":"desktop"
            }),
        )
    };
    assert_eq!(submit("before-load").await["result"]["ok"], true);
    timeout(Duration::from_secs(5), entered.notified())
        .await
        .unwrap();
    let next = submit("waiting-user").await;
    assert_eq!(next["result"]["status"], "queued_for_next_turn", "{next}");
    release.notify_one();
    let list = || {
        rpc_call(
            &engine,
            "worker.queue.list",
            json!({
                "workspaceId":ws,"targetKind":"main_chat","targetId":logical
            }),
        )
    };
    timeout(Duration::from_secs(8), async {
        loop {
            let snapshot = list().await;
            let state = &snapshot["result"];
            if state["drainPolicy"] == "paused_after_failure" {
                assert_eq!(state["slotPhase"], "idle");
                assert!(state["activeTurnId"].is_null());
                assert_eq!(state["items"][0]["queueId"], "waiting-user");
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("failed model preparation stalled the queue");
    assert_eq!(turns.load(Ordering::SeqCst), 0);
    resume(&engine, home.path(), &ws, &bot, &logical).await;
    timeout(Duration::from_secs(8), async {
        while engine
            .project_host
            .host()
            .find_reply_for_input(&ws, "waiting-user")
            .unwrap()
            .is_none()
        {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("explicit resume did not deliver B");
    let response = list().await;
    assert_eq!(response["result"]["slotPhase"], "idle");
    assert_eq!(response["result"]["items"], json!([]));
    assert_eq!(turns.load(Ordering::SeqCst), 1);
    assert!(
        engine
            .project_host
            .host()
            .find_reply_for_input(&ws, "before-load")
            .unwrap()
            .is_none()
    );
    shutdown_engine(&engine).await;
}
