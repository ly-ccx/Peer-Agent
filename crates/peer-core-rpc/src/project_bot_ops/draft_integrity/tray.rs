//! Real isolated Host and original writer. This is not a signed client.
use super::*;
use peer_contract::delivery_receipt::*;
use peer_protocol::delivery_receipt::{MainChatOriginal, queued_item_digest, tray_digest};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn four_tray_controls_keep_the_original_images_and_only_the_winner_gets_a_claim() {
    let _ = sample(false, false).await;
}

#[cfg(all(feature = "local-daily", not(feature = "local-acceptance")))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn withdrawal_digest_covers_the_quote_and_staged_originals() {
    let _ = sample(false, true).await;
}

async fn sample(keep: bool, rich: bool) -> Option<(std::path::PathBuf, TrayChange)> {
    let (home, engine) = Serving::start("0.1.0-test").await;
    let ctx = engine.context_for_client(0);
    let work = tempfile::tempdir().unwrap();
    let created = crate::project_bot_live::handle_create(
        &ctx,
        json!({"path":work.path(),"displayName":"Queue"}),
    )
    .await
    .unwrap();
    let ws = created["workspaceId"].as_str().unwrap();
    let host = ctx.project_host.host();
    let profile = host.profiles().read(ws).unwrap();
    let logical = host.logical_main(&profile).unwrap();
    let registration = profile.registration_id.unwrap();
    host.ensure_lease(ws).unwrap();
    let epoch = ctx.project_host.owner_epoch();
    let actor = actor_for(home.path()).unwrap();
    let now = || chrono::Utc::now().timestamp_millis();
    let kind = DeliveryTargetKind::MainChat;
    actor
        .set_slot_phase(
            ws.into(),
            kind,
            logical.clone(),
            ExecutionSlotPhase::StreamingOrTools,
            Some("turn".into()),
            Some(true),
            Some(QueueDrainPolicy::Auto),
            None,
            Some(epoch.into()),
            DeliveryEngineKind::Peer,
            true,
            now(),
        )
        .unwrap();
    let supervisor = host.supervisor();
    let req = QueueListRequest {
        workspace_id: ws.into(),
        target_kind: WorkerDeliveryTargetKind::MainChat,
        target_id: logical.clone(),
    };
    let list = || {
        supervisor
            .list_worker_queue(&req, Some(&registration))
            .unwrap()
    };
    let parts = pictures();
    let staged = MainChatOriginal {
        quote_refs: vec!["msg-42".into(), "original quote".into()],
        attachments: parts
            .iter()
            .enumerate()
            .map(|(index, p)| {
                let mut file: peer_contract::conversation::ComposerAttachmentPayload =
                    serde_json::from_value(json!(p)).unwrap();
                file.data_url = None;
                file.blob_digest = Some(format!("{:064x}", index + 1));
                file.draft_blob_digest = Some(format!("{:064x}", index + 3));
                file
            })
            .collect(),
    };
    for id in ["first", "second", "with-images", "last"] {
        let reply = actor
            .decide_desktop_queue(
                EnqueueDeliveryCmd {
                    delivery_id: id.into(),
                    scope: ws.into(),
                    target_kind: kind,
                    target_id: logical.clone(),
                    matter_id: None,
                    run_id: None,
                    session_id: Some(logical.clone()),
                    sender_kind: DeliverySenderKind::User,
                    sender_ref: "owner:desktop".into(),
                    intent: DeliveryIntent::Followup,
                    body_text: format!("{BODY}{id} "),
                    attachments_json: if rich && id == "with-images" {
                        staged.encode().unwrap()
                    } else {
                        serde_json::to_string(&parts).unwrap()
                    },
                    engine_kind: DeliveryEngineKind::Peer,
                    supports_mid_turn_steer: true,
                    ack_unknown_risk: false,
                    interrupt_requested: false,
                    write_mode: false,
                    claim_owner: format!("submit_input:{}", std::process::id()),
                    claim_ttl_ms: 120000,
                    now_ms: now(),
                },
                registration.clone(),
                host.host_id().into(),
                epoch.into(),
                true,
            )
            .unwrap();
        assert!(
            matches!(reply, QueueDecision::Committed(QueueAnswer::Queued { .. })),
            "{reply:?}"
        );
    }
    let press = |action: TrayAction, id: &str, op: &str| {
        let snap = list();
        let row = snap.items.iter().find(|r| r.queue_id == id).unwrap();
        TrayChange {
            key: TrayKey {
                workspace_id: ws.into(),
                registration_id: registration.clone(),
                logical_conversation_id: logical.clone(),
                target_kind: req.target_kind,
                target_id: logical.clone(),
                operation_id: op.into(),
                action,
            },
            sender: FollowupSender::Desktop {
                client: "1".into(),
                connection: "1".into(),
                generation: "1".into(),
                attachment: "1".into(),
                access_revision: "1".into(),
                incarnation: "0".into(),
            },
            epoch: snap.current_epoch,
            state_revision: snap.state_revision.unwrap(),
            active_turn_id: snap.active_turn_id,
            drain_policy: snap.drain_policy.unwrap(),
            pause_reason: snap.drain_pause_reason,
            queue_id: id.into(),
            version: row.version,
            seq: row.seq,
            priority_rank: row.priority_rank,
            content_sha256: queued_item_digest(row).unwrap(),
            editor: (action == TrayAction::WithdrawToEdit).then(|| TrayEditor {
                instance: "mounted".into(),
                revision: 2,
            }),
        }
    };
    let apply = |req: &TrayChange| {
        supervisor.submit_tray_change(req, epoch, || host.holds_lease(ws).then_some(()))
    };
    let promote = press(TrayAction::SendNow, "last", "rank");
    let stale = press(TrayAction::Cancel, "first", "stale");
    assert!(promote.valid());
    assert!(crate::delivery_receipt::tray::prioritize(&ctx, json!(promote)).is_err());
    assert!(
        supervisor
            .submit_tray_change(&promote, epoch, || None::<()>)
            .is_err()
    );
    assert_eq!(supervisor.read_tray_change(&promote.key).unwrap(), None);
    let (top, claim) = apply(&promote).unwrap();
    assert!(claim.is_none() && top.priority_rank >= 1000 && top.version == 2);
    assert_eq!(list().items[0].queue_id, "last");
    assert_eq!(list().items[0].attachments, parts);
    let delta =
        crate::worker_delivery_rpc::build_queue_delta(home.path(), ws, req.target_kind, &logical)
            .unwrap();
    assert_eq!(delta.items.len(), 4);
    let hint = crate::worker_delivery_rpc::queue_hint(delta);
    assert_eq!(hint.state_revision, list().state_revision);
    assert_eq!(hint.target_id, logical);
    assert!(hint.items.is_empty() && hint.background.is_none() && hint.active_turn_id.is_none());
    assert_eq!(apply(&promote).unwrap(), (top.clone(), None));
    assert!(apply(&stale).is_err());
    if rich {
        let snapshot = list();
        let row = snapshot
            .items
            .iter()
            .find(|row| row.queue_id == "with-images")
            .unwrap();
        assert_eq!(row.main_original.as_ref(), Some(&staged));
        let mut incomplete = press(TrayAction::WithdrawToEdit, "with-images", "only-previews");
        incomplete.content_sha256 = tray_digest(&row.full_text, &row.attachments);
        assert!(apply(&incomplete).is_err());
        let mut different = row.clone();
        different.main_original.as_mut().unwrap().quote_refs[0].push('1');
        incomplete.content_sha256 = queued_item_digest(&different).unwrap();
        assert!(apply(&incomplete).is_err());
        let mut different = row.clone();
        different.main_original.as_mut().unwrap().attachments[0].draft_blob_digest =
            Some("b".repeat(64));
        incomplete.content_sha256 = queued_item_digest(&different).unwrap();
        assert!(apply(&incomplete).is_err());
    }
    let mut wrong = press(TrayAction::WithdrawToEdit, "with-images", "retrieve");
    wrong.content_sha256 = "f".repeat(64);
    assert!(apply(&wrong).is_err());
    assert_eq!(list().items.len(), 4);
    let take = press(TrayAction::WithdrawToEdit, "with-images", "retrieve");
    let (back, claim) = apply(&take).unwrap();
    assert!(claim.is_none() && back.remaining == 3);
    assert!(apply(&wrong).is_err());
    assert_eq!(
        supervisor.read_tray_change(&take.key).unwrap(),
        Some(back.clone())
    );
    assert_eq!(apply(&take).unwrap(), (back, None));
    let cancel = press(TrayAction::Cancel, "first", "remove");
    assert_eq!(apply(&cancel).unwrap().0.remaining, 2);
    actor
        .finalize_and_advance(FinalizeAndAdvanceCmd {
            scope: ws.into(),
            target_kind: kind,
            target_id: logical.clone(),
            engine_kind: DeliveryEngineKind::Peer,
            supports_mid_turn_steer: true,
            owner_epoch: epoch.into(),
            claim_owner: format!("main_chat:{epoch}"),
            claim_ttl_ms: 120000,
            now_ms: now(),
            max_batch: 1,
            disposition: FinalizeTurnDisposition::StoppedByUser,
        })
        .unwrap();
    let resume = press(TrayAction::ResumeQueue, "last", "resume");
    let late = press(TrayAction::Cancel, "last", "late");
    assert!(resume.valid(), "{resume:?}");
    let not_front = press(TrayAction::ResumeQueue, "second", "wrong-order");
    assert!(apply(&not_front).is_err());
    let (receipt, claim) = apply(&resume).unwrap();
    let first = claim.unwrap();
    assert_eq!(first.delivery_id, "last");
    assert_eq!(first.body_text, format!("{BODY}last "));
    assert_eq!(
        first.attachments_json,
        serde_json::to_string(&parts).unwrap()
    );
    assert_eq!(receipt.remaining, 1);
    assert!(apply(&late).is_err());
    assert_eq!(apply(&resume).unwrap(), (receipt, None));
    assert_eq!(
        supervisor.read_tray_change(&promote.key).unwrap(),
        Some(top)
    );
    assert_eq!(
        list()
            .items
            .iter()
            .filter(|r| r.status == "claimed")
            .count(),
        1
    );
    assert_eq!(
        list().items.iter().filter(|r| r.status == "queued").count(),
        1
    );
    eprintln!(
        "4 rows, exact take-back and delete, promoted last claimed once, second still queued"
    );
    if !keep {
        // The host may fail to prepare a model after the resume commits.
        // A verified return must leave the original material visible and paused.
        let reject = || {
            actor.with_kernel(true, |k| {
                k.reject_delivery_claim(&first, "runtime_unavailable", now())
            })
        };
        reject().unwrap();
        assert!(reject().is_err());
        let after = list();
        assert_eq!(
            after.drain_policy,
            Some(peer_contract::worker_delivery::QueueDrainPolicyWire::PausedAfterFailure)
        );
        assert_eq!(after.items.len(), 2);
        let row = &after.items[0];
        assert_eq!(row.queue_id, first.delivery_id);
        assert_eq!(row.status, "queued");
        assert_eq!(row.version, first.version as u64 + 1);
        assert_eq!(row.full_text, first.body_text);
        assert_eq!(row.attachments, parts);
        assert!(apply(&resume).unwrap().1.is_none());
        assert_eq!(list(), after);
        // An explicit new press can resume the proven return. Neither the
        // old press nor a late failure of its old claim can affect it.
        let next = press(TrayAction::ResumeQueue, "last", "continue-after-failure");
        let mut changed = next.clone();
        changed.pause_reason = Some("different".into());
        assert!(apply(&changed).is_err());
        assert!(supervisor.read_tray_change(&next.key).unwrap().is_none());
        let (_, second_claim) = apply(&next).unwrap();
        let second_claim = second_claim.unwrap();
        assert_eq!(second_claim.delivery_id, first.delivery_id);
        assert_eq!(second_claim.version, first.version + 2);
        assert_eq!(second_claim.attachments_json, first.attachments_json);
        assert!(apply(&next).unwrap().1.is_none());
        assert!(reject().is_err());
        assert_eq!(list().items[0].status, "claimed");
        // A fresh isolated project has no configured model. Exercise the
        // real host's preparation and return path, not a second mock error.
        let runtime = ctx.project_host.clone();
        let expected = second_claim.version as u64 + 1;
        tokio::task::spawn_blocking(move || runtime.finish_claimed_input(second_claim))
            .await
            .unwrap();
        let returned = list();
        assert_eq!(
            returned.drain_policy,
            Some(peer_contract::worker_delivery::QueueDrainPolicyWire::PausedAfterFailure)
        );
        assert_eq!(returned.items.len(), 2);
        assert_eq!(returned.items[0].status, "queued");
        assert_eq!(returned.items[0].version, expected);
        assert_eq!(returned.items[0].full_text, first.body_text);
        assert_eq!(returned.items[0].attachments, parts);
        assert!(returned.drain_pause_reason.is_some());
        eprintln!(
            "host preparation returned the same unadmitted head at version {expected}, reason {:?}",
            returned.drain_pause_reason
        );
        assert!(apply(&next).unwrap().1.is_none());
        assert_eq!(list(), returned);
        let take_after_failure = press(TrayAction::WithdrawToEdit, "last", "take-after-failure");
        assert_eq!(apply(&take_after_failure).unwrap().0.remaining, 1);
        assert_eq!(list().items[0].queue_id, "second");
    }
    let path = home.path().to_owned();
    let folder = home.drain().await;
    if keep {
        assert_eq!(path.parent(), Some(folder.keep().as_path()));
        Some((path, take))
    } else {
        None
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cold_read_of_the_transfer_requires_the_same_retained_image_order() {
    const SAMPLE: &str = "PEER_TEST_ORIGINAL_TRAY";
    if let Some(path) = std::env::var_os(SAMPLE) {
        let (root, take) = sample(true, false).await.unwrap();
        fs::write(
            path,
            serde_json::to_vec(&(root, take, std::process::id())).unwrap(),
        )
        .unwrap();
        return;
    }
    // A separate test process owns and drains the fresh root. This side
    // opens only its records. It does not obtain a second launch identity.
    let temp = tempfile::tempdir().unwrap();
    let generate = |name: &str| {
        let file = temp.path().join(name);
        let exit = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--test-threads=1",
                "--nocapture",
            ])
            .env(SAMPLE, &file)
            .status()
            .unwrap();
        assert!(exit.success());
        let (root, take, pid): (std::path::PathBuf, TrayChange, u32) =
            serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        assert_ne!(pid, std::process::id());
        let parent = std::env::temp_dir().canonicalize().unwrap();
        assert_eq!(root.parent().unwrap().parent(), Some(parent.as_path()));
        assert_eq!(root.file_name().unwrap(), "h");
        (root, take)
    };
    let (root, take) = generate("original");
    let key = &take.key;
    let path = root.join(peer_store::matter::MATTER_DATABASE);
    let db =
        rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let read = || {
        peer_project_agent::supervisor::SessionSupervisor::new(&root, Some(1)).read_tray_change(key)
    };
    let answer = read().unwrap().unwrap();
    assert_eq!(answer.original, take);
    assert_eq!(read().unwrap(), Some(answer));
    let (content,images,receipt):(String,String,String)=db.query_row(
        "SELECT body_text,attachments_json,receipt_json FROM worker_deliveries d
         JOIN control_operations c ON d.scope=c.scope AND d.target_id=c.subject_id
         WHERE d.scope=? AND d.delivery_status='cancelled' AND d.delivery_id=? AND c.operation_id=?",
        rusqlite::params![key.workspace_id,take.queue_id,key.operation_id],
        |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
    assert_eq!(content, format!("{BODY}with-images "));
    assert_eq!(images, serde_json::to_string(&pictures()).unwrap());
    assert!(
        !receipt.contains("data:image") && !receipt.contains("same.png") && !receipt.contains(BODY)
    );
    drop(db);
    // The second independent fixture must first pass the same read with
    // its own registration. Only its generated image order is damaged.
    let (damaged, change) = generate("damage");
    assert_ne!(damaged, root);
    let broken = damaged.join(peer_store::matter::MATTER_DATABASE);
    let read_damaged = || {
        peer_project_agent::supervisor::SessionSupervisor::new(&damaged, Some(1))
            .read_tray_change(&change.key)
    };
    assert_eq!(read_damaged().unwrap().unwrap().original, change);
    let mut images = pictures();
    images.reverse();
    let changed = rusqlite::Connection::open(&broken).unwrap();
    assert_eq!(
        changed
            .execute(
                "UPDATE worker_deliveries SET attachments_json=? WHERE delivery_id=?",
                rusqlite::params![serde_json::to_string(&images).unwrap(), change.queue_id]
            )
            .unwrap(),
        1
    );
    drop(changed);
    assert!(matches!(
        read_damaged(),
        Err(peer_store::matter::MatterStoreError::Invalid)
    ));
    assert!(read().unwrap().is_some());
    eprintln!(
        "separate-process check confirmed transfer by original key, no content copied into control receipt"
    );
}
