//! An ordinary desktop message after relaunch must reach the model exactly once.
use super::*;
use peer_store::matter::v10::actor::send_record::read_current_queue;
use peer_store::matter::v11::{ExecutionSlotPhase, QueueDrainPolicy};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn first_message_after_restart_uses_the_idle_conversation_and_preserves_fifo() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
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
    let engine = start_engine(home.path(), server.endpoint.clone());
    let (ws, bot, logical) = setup_workspace(home.path(), work.path(), &engine);
    let kind = DeliveryTargetKind::MainChat;
    let queue = || read_current_queue(home.path(), ws.clone(), kind, logical.clone()).unwrap();
    let previous = actor_for(home.path())
        .unwrap()
        .set_slot_phase(
            ws.clone(),
            kind,
            logical.clone(),
            ExecutionSlotPhase::Idle,
            None,
            Some(false),
            Some(QueueDrainPolicy::Auto),
            None,
            Some("host-prior".into()),
            DeliveryEngineKind::Peer,
            true,
            chrono::Utc::now().timestamp_millis(),
        )
        .unwrap();
    engine.project_host.reconcile_startup_slots_once(&ws);
    assert_eq!(queue().slot, previous);
    let submit = |id: &str, text: &str| {
        rpc_call(
            &engine,
            "project.bot.submitInput",
            json!({
                "workspaceId":ws,"registrationId":bot,"conversationId":logical,
                "inputId":id,"text":text,"surface":"desktop",
            }),
        )
    };
    let first = submit("fresh-one", "？").await;
    assert_eq!(first["result"]["ok"], true, "{first}");
    timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("first request must reach the model");
    let active = queue();
    assert!(active.items.is_empty());
    assert_eq!(
        active.slot.owner_epoch.as_deref(),
        Some(engine.project_host.owner_epoch())
    );
    let second = submit("fresh-two", "next after restart").await;
    assert_eq!(second["result"]["ok"], true, "{second}");
    let pending = queue();
    assert_eq!(pending.items.len(), 1);
    assert_eq!(pending.items[0].delivery_id, "fresh-two");
    release.notify_one();
    // An answered attempt alone does not prove that history exposed its reply.
    let reply = |input: &str| {
        engine
            .project_host
            .host()
            .find_reply_for_input(&ws, input)
            .unwrap()
    };
    let (first, second) = timeout(Duration::from_secs(10), async {
        loop {
            if queue().slot.slot_phase == ExecutionSlotPhase::Idle
                && let (Some(first), Some(second)) = (reply("fresh-one"), reply("fresh-two"))
            {
                break (first, second);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("both replies must reach original conversation history");
    assert!(queue().items.is_empty());
    let requests = seen.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    // The loopback model echoes the entire encoded user message, including the
    // optional host state. Check the human text and both complete replies.
    for (i, (message, reply)) in [("？", first), ("next after restart", second)]
        .into_iter()
        .enumerate()
    {
        let sent = &requests[i];
        assert_eq!(sent.split("\n\n<state-delta>").next(), Some(message));
        assert_eq!(reply["content"], format!("Reply #{}: {sent}", i + 1));
    }
    engine.shutdown_and_drain().await;
}
