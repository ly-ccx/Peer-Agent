use super::*;
use peer_core_rpc::{
    CoreEngine, CoreServerConfig, LocalCoreClientConfig, TransportMode, serve_connection,
};
use std::sync::OnceLock;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[derive(Default)]
struct Capture {
    original: OnceLock<Value>,
    received: OnceLock<Value>,
    observed: tokio::sync::Notify,
    release: tokio::sync::Notify,
    hold_reply: bool,
    returned: tokio::sync::Notify,
    adopt: tokio::sync::Notify,
}

tokio::task_local! {
    static ORIGINAL: Arc<Capture>;
}

pub(super) async fn observe_original(data: &Value) {
    if let Ok(slot) = ORIGINAL.try_with(Arc::clone) {
        assert!(slot.original.set(data.clone()).is_ok());
        slot.observed.notify_one();
        slot.release.notified().await;
    }
}

pub(crate) async fn observe_result(value: &Value) {
    if let Ok(slot) = ORIGINAL.try_with(Arc::clone) {
        assert!(slot.received.set(value.clone()).is_ok());
        if slot.hold_reply {
            slot.returned.notify_one();
            slot.adopt.notified().await;
        }
    }
}

// Connect to the real Core. The fault lane cuts the first decision before
// delivery. It never invents a response or forwards an edited request.
async fn link(
    engine: Arc<CoreEngine>,
    home: &std::path::Path,
    cut: bool,
) -> (
    PeerRpcClient,
    tokio::task::JoinHandle<std::io::Result<()>>,
    tokio::task::JoinHandle<Vec<Value>>,
) {
    let (client, server) = tokio::io::duplex(65536);
    let (cr, cw) = tokio::io::split(client);
    let (sr, sw) = tokio::io::split(server);
    let (mut sink, source) = tokio::io::duplex(65536);
    let host = tokio::spawn(serve_connection(engine, source, sw));
    let tap = tokio::spawn(async move {
        let mut stream = BufReader::new(sr);
        let mut frames = Vec::new();
        let mut bytes = Vec::new();
        while stream.read_until(b'\n', &mut bytes).await.unwrap() != 0 {
            let value: Value = serde_json::from_slice(&bytes).unwrap();
            if value["method"] == "project.bot.decideApproval" {
                frames.push(value["params"].clone());
                if cut {
                    break;
                }
            }
            sink.write_all(&bytes).await.unwrap();
            bytes.clear();
        }
        frames
    });
    let rpc = PeerRpcClient::connect_io(
        cr,
        cw,
        LocalCoreClientConfig::new(home)
            .with_transport(TransportMode::Stdio)
            .with_request_timeout(std::time::Duration::from_secs(3))
            .with_heartbeat_interval(None),
    )
    .await
    .unwrap();
    (rpc, host, tap)
}

async fn stale_action(same_body: bool) {
    let home = tempfile::tempdir().unwrap();
    let engine = CoreEngine::new(
        CoreServerConfig::new("0.2.0-test", home.path().into()),
        Default::default(),
        None,
    )
    .unwrap();
    let (rpc, host, tap) = link(engine.clone(), home.path(), false).await;
    let b = RuntimeBridge::new_isolated();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    *b.worker_tx.lock().unwrap() = Some(tx);
    let old = decode(
        &json!({"refs":{"approvalId":"same","conversationId":"c",
        "capabilityId":"local.file.read"},"resolvedState":"open",
        "policyRevision":"bot:w:c:1","allowedDecisions":["allow_once","deny"],
        "approvalReview":{"arguments":{"path":"before"}}}),
        "w",
        "c",
    )
    .unwrap();
    b.update_snapshot(|s| {
        s.connected = true;
        s.generation = 1;
        s.ready = true;
        s.bots.push(BotListItem {
            workspace_id: "w".into(),
            bot_id: "A".into(),
            ..Default::default()
        });
        let t = s.conversations.entry("w".into()).or_default();
        t.logical_conversation_id = "c".into();
        t.pending = Arc::new(vec![old.clone()]);
    });
    for _ in 0..2 {
        b.send_worker_command(AppCommand::ResolveApproval {
            id: "w".into(),
            row: old.clone(),
            action: "allow_once".into(),
            path: None,
        });
    }
    let AppCommand::ResolveApproval {
        id,
        row,
        action,
        path,
    } = rx.try_recv().unwrap()
    else {
        panic!("wrong command")
    };
    assert!(rx.try_recv().is_err());
    for bot in ["B", "A"] {
        b.update_snapshot(|s| s.bots[0].bot_id = bot.into());
    }
    assert!(!b.snapshot().conversations.contains_key("w"));
    let mut fresh = old.clone();
    if !same_body {
        fresh.policy = json!("bot:w:c:2");
    }
    b.update_snapshot(|s| {
        let t = s.conversations.entry("w".into()).or_default();
        t.logical_conversation_id = "c".into();
        t.pending = Arc::new(vec![fresh.clone()]);
    });
    let slot = Arc::new(Capture::default());
    slot.release.notify_one();
    ORIGINAL
        .scope(slot.clone(), decide(&rpc, &b, &id, row, action, path))
        .await;
    rpc.inner().shutdown(false).await.unwrap();
    drop(rpc);
    engine.shutdown_and_drain().await;
    host.await.unwrap().unwrap();
    let frames = tap.await.unwrap();
    assert!(
        frames.is_empty(),
        "a previous binding attempted to send a decision"
    );
    assert!(slot.original.get().is_none());
    assert_eq!(b.snapshot().conversations["w"].pending.as_slice(), &[fresh]);
}

#[tokio::test]
async fn stale_action_different_revision() {
    tokio::time::timeout(std::time::Duration::from_secs(15), stale_action(false))
        .await
        .unwrap();
}

#[tokio::test]
async fn stale_action_identical_after_rebind() {
    tokio::time::timeout(std::time::Duration::from_secs(15), stale_action(true))
        .await
        .unwrap();
}

// Hold a genuine rejection between the RPC return and typed adoption.
// No project exists in this fixture. Both lanes must reject and neither
// can grant, but only the original scope may adopt the error.
async fn delayed(rebind: bool) {
    let home = tempfile::tempdir().unwrap();
    let engine = CoreEngine::new(
        CoreServerConfig::new("0.2.0-test", home.path().into()),
        Default::default(),
        None,
    )
    .unwrap();
    let (rpc, host, tap) = link(engine.clone(), home.path(), false).await;
    let b = RuntimeBridge::new_isolated();
    let row = decode(
        &json!({"refs":{"approvalId":"same","conversationId":"c",
        "capabilityId":"local.file.read"},"resolvedState":"open",
        "policyRevision":"bot:w:c:1","allowedDecisions":["allow_once","deny"],
        "approvalReview":{"arguments":{"path":"note"}}}),
        "w",
        "c",
    )
    .unwrap();
    b.update_snapshot(|s| {
        s.connected = true;
        s.generation = 1;
        s.ready = true;
        s.bots.push(BotListItem {
            workspace_id: "w".into(),
            bot_id: "A".into(),
            ..Default::default()
        });
        let t = s.conversations.entry("w".into()).or_default();
        t.logical_conversation_id = "c".into();
        t.pending = Arc::new(vec![row.clone()]);
    });
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    *b.worker_tx.lock().unwrap() = Some(tx);
    b.send_worker_command(AppCommand::ResolveApproval {
        id: "w".into(),
        row: row.clone(),
        action: "allow_once".into(),
        path: None,
    });
    let AppCommand::ResolveApproval {
        id,
        row: queued,
        action,
        path,
    } = rx.try_recv().unwrap()
    else {
        panic!("wrong command")
    };
    assert!(rx.try_recv().is_err());
    let slot = Arc::new(Capture {
        hold_reply: true,
        ..Default::default()
    });
    slot.release.notify_one();
    let mut send =
        Box::pin(ORIGINAL.scope(slot.clone(), decide(&rpc, &b, &id, queued, action, path)));
    tokio::select! {
        _ = slot.returned.notified() => (),
        _ = &mut send => panic!("expected a real business rejection"),
    }
    assert_eq!(slot.received.get().unwrap()["ok"], false);
    // With no fixture policy the request must reach the host policy lookup, not fail decoding.
    assert_eq!(slot.received.get().unwrap()["code"], "NOT_FOUND");
    if rebind {
        for bot in ["B", "A"] {
            b.update_snapshot(|s| s.bots[0].bot_id = bot.into());
        }
        assert!(!b.snapshot().conversations.contains_key("w"));
        b.update_snapshot(|s| {
            let t = s.conversations.entry("w".into()).or_default();
            t.logical_conversation_id = "c".into();
            t.pending = Arc::new(vec![row.clone()]);
        });
    }
    let scope = delivery::Scope::bot(&b.snapshot(), "w");
    assert!(scope.visible(&b.snapshot()).is_none());
    slot.adopt.notify_one();
    send.await;
    let after = b.snapshot();
    rpc.inner().shutdown(false).await.unwrap();
    drop(rpc);
    engine.shutdown_and_drain().await;
    host.await.unwrap().unwrap();
    assert_eq!(tap.await.unwrap().len(), 1);
    assert_eq!(
        scope.visible(&after).is_some(),
        !rebind,
        "wrong error owner"
    );
    if rebind {
        assert_eq!(after.conversations["w"].pending.as_slice(), &[row]);
    }
}

#[tokio::test]
async fn current_rejection_is_visible() {
    tokio::time::timeout(std::time::Duration::from_secs(15), delayed(false))
        .await
        .unwrap();
}

#[tokio::test]
async fn old_rejection_does_not_follow_rebind() {
    tokio::time::timeout(std::time::Duration::from_secs(15), delayed(true))
        .await
        .unwrap();
}

// Replace only the far end of the in-memory transport. In particular these
// cases cannot pass by rejecting a command before the actual decision frame.
async fn scripted(
    home: &std::path::Path,
    reply: Value,
) -> (PeerRpcClient, tokio::task::JoinHandle<Vec<Value>>) {
    use peer_core_rpc::{CoreCapabilitiesSummary, InitializeResult, PROTOCOL_VERSION, ServerInfo};
    let (client, server) = tokio::io::duplex(65536);
    let (read, write) = tokio::io::split(client);
    let (sr, mut sw) = tokio::io::split(server);
    let server = tokio::spawn(async move {
        let mut frames = Vec::new();
        let mut lines = BufReader::new(sr).lines();
        while let Some(line) = lines.next_line().await.unwrap() {
            let msg: Value = serde_json::from_str(&line).unwrap();
            let method = msg["method"].as_str().unwrap();
            let result = match method {
                "core.initialize" => json!(InitializeResult {
                    bound_cdhash: None,
                    protocol_version: PROTOCOL_VERSION,
                    server: ServerInfo {
                        name: "peer-core".into(),
                        version: "0.2.0-rc.1".into()
                    },
                    pid: 4242,
                    capabilities: CoreCapabilitiesSummary {
                        project_session_coordination_version: Some(1),
                        domains: vec!["core".into(), "project".into()],
                        planned_domains: vec![],
                        bidirectional_host_calls: true,
                        registered_external_capabilities: vec![],
                    },
                    memory_writer_guard: None,
                }),
                "project.bot.decideApproval" => {
                    frames.push(msg["params"].clone());
                    reply.clone()
                }
                "project.bot.listApprovals" => json!({"ok":true,"directCards":[],"approvals":[]}),
                "project.bot.listObligationGrants" => json!({"ok":true,"grants":[]}),
                "core.shutdown" => json!({"ok":true}),
                _ => panic!("unexpected method {method}"),
            };
            let out = json!({"jsonrpc":"2.0","id":msg["id"],"result":result});
            sw.write_all(format!("{out}\n").as_bytes()).await.unwrap();
            if method == "core.shutdown" {
                break;
            }
        }
        frames
    });
    let rpc = PeerRpcClient::connect_io(
        read,
        write,
        LocalCoreClientConfig::new(home)
            .with_transport(TransportMode::Stdio)
            .with_request_timeout(Duration::from_secs(3))
            .with_heartbeat_interval(None),
    )
    .await
    .unwrap();
    (rpc, server)
}

fn expected_frame(decision: &str, revision: u64) -> Value {
    let mut frame = json!({"workspaceId":"w","approvalId":"same","decision":decision,
        "expectedPolicyRevision":format!("bot:w:c:{revision}")});
    frame["operationId"] = json!(format!("nsh-{:x}", Sha256::digest(frame.to_string())));
    frame
}

fn card() -> Pending {
    decode(&json!({"refs":{"approvalId":"same","conversationId":"c","capabilityId":"local.file.read"},
        "resolvedState":"open","policyRevision":"bot:w:c:1","allowedDecisions":["allow_once","deny"]}),"w","c").unwrap()
}

fn approved() -> Value {
    json!({"ok":true,"approval":{"approvalId":"same","workspaceId":"w","capabilityId":"local.file.read",
        "state":"approved","decidedBy":"local_ui","decidedAt":"2026-12-27T00:00:00Z"}})
}

fn mount(b: &RuntimeBridge, row: Pending) {
    b.update_snapshot(|s| {
        s.connected = true;
        s.ready = true;
        s.generation = 1;
        if s.bots.is_empty() {
            s.bots.push(BotListItem {
                workspace_id: "w".into(),
                bot_id: "A".into(),
                ..Default::default()
            });
        }
        let c = s.conversations.entry("w".into()).or_default();
        c.logical_conversation_id = "c".into();
        c.pending = Arc::new(vec![row]);
    });
}

fn click(b: &RuntimeBridge) {
    b.send_worker_command(AppCommand::ResolveApproval {
        id: "w".into(),
        row: b.snapshot().conversations["w"].pending[0].clone(),
        action: "allow_once".into(),
        path: None,
    });
}

async fn dispatch(rpc: &PeerRpcClient, b: &RuntimeBridge, cmd: AppCommand) {
    let AppCommand::ResolveApproval {
        id,
        row,
        action,
        path,
    } = cmd
    else {
        panic!("wrong command")
    };
    decide(rpc, b, &id, row, action, path).await;
}

#[derive(Clone, Copy)]
enum Interleave {
    Current,
    Rebind,
    Remount,
    Revised,
    Disconnect,
}

async fn scenario(reply: Value, step: Interleave, expected: Option<Submission>) {
    tokio::time::timeout(Duration::from_secs(15), async {
        let home = tempfile::tempdir().unwrap();
        let (rpc, server) = scripted(home.path(), reply.clone()).await;
        let b = RuntimeBridge::new_isolated();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        *b.worker_tx.lock().unwrap() = Some(tx);
        mount(&b, card());
        click(&b);
        click(&b);
        let cmd = rx.try_recv().expect("first command");
        assert!(rx.try_recv().is_err());
        let capture = Arc::new(Capture {
            hold_reply: true,
            ..Default::default()
        });
        capture.release.notify_one();
        let mut send = Box::pin(ORIGINAL.scope(capture.clone(), dispatch(&rpc, &b, cmd.clone())));
        tokio::select! {
            _ = capture.returned.notified() => (),
            _ = &mut send => panic!("did not receive the decision frame"),
        }
        assert_eq!(capture.received.get(), Some(&reply));
        assert_eq!(
            capture.original.get().unwrap()["expectedPolicyRevision"],
            "bot:w:c:1"
        );
        let sending = b.snapshot().conversations["w"].pending[0].clone();
        assert!(matches!(sending.submission, Submission::Sending(_)));
        let replaced = matches!(
            step,
            Interleave::Rebind | Interleave::Remount | Interleave::Revised
        );
        if replaced {
            if matches!(step, Interleave::Rebind) {
                for id in ["B", "A"] {
                    b.update_snapshot(|s| s.bots[0].bot_id = id.into());
                }
                assert!(!b.snapshot().conversations.contains_key("w"));
            }
            let mut fresh = card();
            if matches!(step, Interleave::Revised) {
                fresh.policy = json!("bot:w:c:2");
            }
            mount(&b, fresh);
            click(&b);
            assert!(matches!(
                b.snapshot().conversations["w"].pending[0].submission,
                Submission::Queued(_)
            ));
        } else if matches!(step, Interleave::Disconnect) {
            b.update_snapshot(|s| s.connected = false);
            b.update_snapshot(|s| s.connected = true);
        }
        let key = b.drafts.lock().unwrap().bot("w", "A", Some("c".into()));
        let draft = drafts::Draft {
            text: "草稿".into(),
            quote: Some(QuoteReference {
                message_id: "m".into(),
                sender_name: "A".into(),
                excerpt: "original".into(),
            }),
            files: vec![ComposerAttachmentPayload {
                id: "file".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        b.drafts.lock().unwrap().save(key.clone(), draft.clone());
        b.update_snapshot(|s| {
            s.chat_error = Some((delivery::Scope::bot(s, "w"), "independent".into()))
        });
        let before = b.snapshot();
        capture.adopt.notify_one();
        send.await;
        let after = b.snapshot();
        assert_eq!(after.chat_error, before.chat_error);
        assert_eq!(b.drafts.lock().unwrap().read(&key), Some(draft));
        assert_eq!(after.draft_epoch, before.draft_epoch);
        let rows = &after.conversations["w"].pending;
        if replaced {
            assert_eq!(rows, &before.conversations["w"].pending);
            click(&b);
            let successor = rx.try_recv().expect("independent follow-up");
            assert!(rx.try_recv().is_err());
            dispatch(&rpc, &b, successor).await;
            let current = b.snapshot();
            assert_eq!(current.chat_error, before.chat_error);
            // Success retires the chosen card. A conflict must re-read the authoritative
            // pending list, which is empty in this fixture. Neither may unlock stale input.
            assert!(current.conversations["w"].pending.is_empty());
        } else if let Some(state) = expected {
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].submission, state);
            assert!(!state.enabled() && !state.busy());
            click(&b);
            assert!(rx.try_recv().is_err());
            if state == Submission::Unconfirmed {
                refresh(&rpc, &b, "w").await;
                assert_eq!(&b.snapshot().conversations["w"].pending, rows);
            }
        } else {
            assert!(rows.is_empty(), "original success must retire its card");
        }
        let settled = b.snapshot();
        b.update_snapshot(|s| assert!(!adopt(s, "w", &sending, Outcome::Remove)));
        dispatch(&rpc, &b, cmd).await;
        assert_eq!(settled, b.snapshot(), "duplicate result or queued command");
        let ordinary = AppCommand::RequestConversation {
            workspace_id: "w".into(),
            before: None,
        };
        b.send_worker_command(ordinary.clone());
        assert_eq!(rx.try_recv().unwrap(), ordinary);
        assert!(rx.try_recv().is_err());
        rpc.inner().shutdown(false).await.unwrap();
        let frames = server.await.unwrap();
        assert_eq!(frames.len(), if replaced { 2 } else { 1 });
        assert_eq!(&frames[0], capture.original.get().unwrap());
        for (i, frame) in frames.into_iter().enumerate() {
            let revision = if i == 1 && matches!(step, Interleave::Revised) {
                2
            } else {
                1
            };
            assert_eq!(frame, expected_frame("allow_once", revision));
        }
    })
    .await
    .expect("approval adoption did not drain");
}

#[tokio::test]
async fn original_success_retires_only_once() {
    scenario(approved(), Interleave::Current, None).await;
}
#[tokio::test]
async fn late_success_cannot_unlock_identical_rebound_card() {
    scenario(approved(), Interleave::Rebind, None).await;
}
#[tokio::test]
async fn late_success_cannot_remove_identical_remount() {
    scenario(approved(), Interleave::Remount, None).await;
}
#[tokio::test]
async fn late_error_cannot_unlock_new_revision_or_replace_its_error() {
    scenario(
        json!({"ok":false,"code":"REVISION_CONFLICT"}),
        Interleave::Revised,
        None,
    )
    .await;
}
#[tokio::test]
async fn disconnect_then_same_generation_cannot_adopt_success() {
    scenario(
        approved(),
        Interleave::Disconnect,
        Some(Submission::Unconfirmed),
    )
    .await;
}
#[tokio::test]
async fn direct_pending_survives_empty_list_without_replay() {
    scenario(
        json!({"ok":true,"decisionPending":true}),
        Interleave::Current,
        Some(Submission::Unconfirmed),
    )
    .await;
}
#[tokio::test]
async fn commit_pending_survives_empty_list_without_replay() {
    scenario(
        json!({"ok":false,"code":"APPROVAL_COMMIT_PENDING"}),
        Interleave::Current,
        Some(Submission::Unconfirmed),
    )
    .await;
}
#[tokio::test]
async fn ok_with_original_denial_stays_denied() {
    let mut reply = approved();
    reply["approval"]["state"] = json!("denied");
    reply["approval"]["decisionReason"] = json!("local_user_denied");
    scenario(reply, Interleave::Current, Some(Submission::Denied)).await;
}
#[tokio::test]
async fn incomplete_or_foreign_success_is_unconfirmed() {
    let mut different_revision = approved();
    different_revision["approval"]["policyRevision"] = json!("bot:w:c:2");
    let mut different_thread = approved();
    different_thread["approval"]["conversationId"] = json!("other");
    let mut foreign = approved();
    foreign["approval"]["workspaceId"] = json!("other");
    for reply in [
        json!({"ok":true}),
        foreign,
        different_revision,
        different_thread,
        json!({"ok":true,"resumed":{"sessionId":"s"}}),
    ] {
        scenario(reply, Interleave::Current, Some(Submission::Unconfirmed)).await;
    }
}

#[tokio::test]
async fn old_queued_command_cannot_claim_new_click_or_resurrect_a_list() {
    let home = tempfile::tempdir().unwrap();
    let (rpc, server) = scripted(home.path(), approved()).await;
    let b = RuntimeBridge::new_isolated();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    *b.worker_tx.lock().unwrap() = Some(tx);
    mount(&b, card());
    click(&b);
    let read = b.snapshot().revision + 1;
    b.update_snapshot(|s| s.conversations.get_mut("w").unwrap().read.approvals = Some(read));
    for id in ["B", "A"] {
        b.update_snapshot(|s| s.bots[0].bot_id = id.into());
    }
    assert!(!b.snapshot().conversations.contains_key("w"));
    mount(&b, card());
    click(&b);
    let fresh = b.snapshot();
    b.update_snapshot(|s| publish(s.conversations.get_mut("w").unwrap(), read, Vec::new()));
    assert_eq!(fresh, b.snapshot());
    let old = rx.try_recv().expect("old click still queued");
    dispatch(&rpc, &b, old).await;
    assert_eq!(fresh, b.snapshot());
    dispatch(&rpc, &b, rx.try_recv().expect("new click")).await;
    assert!(b.snapshot().conversations["w"].pending.is_empty());
    assert!(rx.try_recv().is_err());
    rpc.inner().shutdown(false).await.unwrap();
    assert_eq!(server.await.unwrap().len(), 1);
}

#[test]
fn pending_approval_does_not_block_new_input_or_change_other_success_checks() {
    let b = RuntimeBridge::new_isolated();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    *b.worker_tx.lock().unwrap() = Some(tx);
    mount(&b, card());
    click(&b);
    let before = b.snapshot();
    let cmd = AppCommand::SendBotMessage {
        source: before.capture_input_source("w"),
        workspace_id: "w".into(),
        input_id: "synthetic".into(),
        text: "independent".into(),
        quote: None,
        attachments: vec![],
        runtime_override: None,
    };
    b.send_worker_command(cmd.clone());
    assert!(matches!(
        rx.try_recv().unwrap(),
        AppCommand::ResolveApproval { .. }
    ));
    assert_eq!(rx.try_recv().unwrap(), cmd);
    assert_eq!(
        b.snapshot().conversations["w"]
            .messages
            .last()
            .unwrap()
            .content,
        "independent"
    );
    let scope = delivery::Scope::bot(&before, "w");
    assert!(
        !scope
            .clone()
            .check(&b, Ok(json!({"ok":false,"code":"NOT_FOUND"})))
    );
    assert!(scope.visible(&b.snapshot()).is_some());
    assert!(scope.clone().check(&b, Ok(json!({"ok":true}))));
    assert!(scope.visible(&b.snapshot()).is_none());
    assert_eq!(
        before.conversations["w"].pending,
        b.snapshot().conversations["w"].pending
    );
}

#[test]
fn stale_picker_and_closed_queue_cannot_lock_a_fresh_card() {
    let b = RuntimeBridge::new_isolated();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    *b.worker_tx.lock().unwrap() = Some(tx);
    let mut upload = card();
    upload.upload = true;
    mount(&b, upload.clone());
    b.update_snapshot(|s| {
        let c = s.conversations.get_mut("w").unwrap();
        c.read.approvals = Some(3);
        publish(c, 3, Vec::new());
        c.read.approvals = Some(4);
        publish(c, 4, vec![upload.clone()]);
    });
    let original = b.snapshot();
    assert_eq!(original.conversations["w"].pending[0].mounted, 4);
    let command = |row| AppCommand::ResolveApproval {
        id: "w".into(),
        row,
        action: "allow_once".into(),
        path: Some("synthetic".into()),
    };
    b.send_worker_command(command(upload));
    assert!(rx.try_recv().is_err());
    drop(rx);
    b.send_worker_command(command(original.conversations["w"].pending[0].clone()));
    assert_eq!(original, b.snapshot());
}

#[tokio::test]
async fn cut_decision_frame_preserves_card_and_does_not_replay() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let home = tempfile::tempdir().unwrap();
        let engine = CoreEngine::new(
            CoreServerConfig::new("0.2.0-test", home.path().into()),
            Default::default(),
            None,
        )
        .unwrap();
        let (rpc, host, tap) = link(engine.clone(), home.path(), true).await;
        let b = RuntimeBridge::new_isolated();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        *b.worker_tx.lock().unwrap() = Some(tx);
        mount(&b, card());
        click(&b);
        dispatch(&rpc, &b, rx.try_recv().unwrap()).await;
        let after = b.snapshot();
        assert_eq!(
            after.conversations["w"].pending[0].submission,
            Submission::Unconfirmed
        );
        click(&b);
        assert!(rx.try_recv().is_err());
        drop(rpc);
        engine.shutdown_and_drain().await;
        host.await.unwrap().unwrap();
        assert_eq!(tap.await.unwrap(), vec![expected_frame("allow_once", 1)]);
    })
    .await
    .expect("frame cut did not drain");
}

#[tokio::test]
async fn persistent_approval_requires_the_original_rule_and_scope() {
    let scope = json!({"kind":"exact_path","path":"/synthetic/note"});
    let mut complete = approved();
    complete["approval"]["decisionReason"] = json!("local_user_allowed_always");
    complete["approval"]["suggestedRuleScope"] = scope.clone();
    complete["ruleId"] = json!("f5681ca7-24af-4bf6-88ec-c252680e82fc");
    complete["revision"] = json!(1);
    complete["scopeConstraint"] = scope.clone();
    let mut missing = complete.clone();
    missing.as_object_mut().unwrap().remove("ruleId");
    let mut other = complete.clone();
    other["scopeConstraint"]["path"] = json!("/synthetic/other");
    for (reply, remove) in [(complete, true), (missing, false), (other, false)] {
        let home = tempfile::tempdir().unwrap();
        let (rpc, server) = scripted(home.path(), reply).await;
        let b = RuntimeBridge::new_isolated();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        *b.worker_tx.lock().unwrap() = Some(tx);
        let row = decode(&json!({"refs":{"approvalId":"same","conversationId":"c","capabilityId":"local.file.read"},
            "resolvedState":"open","policyRevision":"bot:w:c:1","allowedDecisions":["allow_always","deny"],"suggestedRuleScope":scope}),"w","c").unwrap();
        mount(&b, row.clone());
        b.send_worker_command(AppCommand::ResolveApproval {
            id: "w".into(),
            row,
            action: "allow_always".into(),
            path: None,
        });
        dispatch(&rpc, &b, rx.try_recv().unwrap()).await;
        let after = b.snapshot();
        let rows = &after.conversations["w"].pending;
        assert_eq!(rows.is_empty(), remove);
        if !remove {
            assert_eq!(rows[0].submission, Submission::Unconfirmed);
        }
        rpc.inner().shutdown(false).await.unwrap();
        assert_eq!(
            server.await.unwrap(),
            vec![expected_frame("allow_always", 1)]
        );
    }
}

#[test]
fn approval_rejections_identify_the_next_step() {
    for (code, cn, en) in [
        ("APPROVAL_NOT_LIVE", "已失效", "no longer active"),
        ("REVISION_CONFLICT", "权限设置已变更", "have changed"),
        ("INVALID_INPUT", "授权信息", "incomplete"),
        ("SOME_NEW_CODE", "核对当前请求", "Check the request"),
    ] {
        assert!(decision_error(code, true).contains(cn));
        assert!(decision_error(code, false).contains(en));
    }
}

#[tokio::test]
async fn r46_stale_reply_refreshes_the_pending_list_without_replaying() {
    for code in ["APPROVAL_NOT_LIVE", "APPROVAL_STALE", "REVISION_CONFLICT"] {
        scenario(json!({"ok":false,"code":code}), Interleave::Current, None).await;
    }
}
#[test]
fn r46_stale_card_stays_inert_if_refresh_lags_until_a_different_offer() {
    let b = RuntimeBridge::new_isolated();
    let mut row = Pending {
        id: "original".into(),
        actions: vec!["allow_once".into()],
        submission: Submission::Sending(10),
        mounted: 1,
        ..Default::default()
    };
    mount(&b, row.clone());
    let mut rx = b.test_worker();
    b.update_snapshot(|s| {
        assert!(adopt(
            s,
            "w",
            &row,
            Outcome::Keep(Submission::Stale("expired".into()))
        ))
    });
    row.submission = Submission::Ready;
    b.update_snapshot(|s| {
        let c = s.conversations.get_mut("w").unwrap();
        c.read.approvals = Some(11);
        publish(c, 11, vec![row.clone()]);
        assert!(matches!(&c.pending[0].submission, Submission::Stale(_)));
    });
    click(&b);
    assert!(rx.try_recv().is_err());
    row.policy = json!("bot:w:c:2");
    b.update_snapshot(|s| {
        let c = s.conversations.get_mut("w").unwrap();
        c.read.approvals = Some(12);
        publish(c, 12, vec![row]);
        assert_eq!(c.pending[0].submission, Submission::Ready);
        assert_eq!(c.pending[0].mounted, 12);
    });
    assert!(rx.try_recv().is_err());
    click(&b);
    assert!(
        matches!(rx.try_recv().unwrap(),AppCommand::ResolveApproval{row,..} if row.mounted==12)
    );
    assert!(rx.try_recv().is_err());
}
