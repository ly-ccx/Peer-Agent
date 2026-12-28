//! The real Actor supplies the decision and the ordinary read-only Core
//! supplies the list. This client has NO bundle binding. Test the owner below
//! that gate separately, without manufacturing a successful RPC response.
use super::*;
use crate::state::worker_queue::{QueueTargetKey, payload_to_queued_meta};
use crate::ui::queue_fixture::QueueCore;
use base64::Engine as _;
use peer_contract::worker_delivery::QueueListRequest;
use peer_store::matter::{
    v10::{
        actor::send_record::{
            QueueAnswer, QueueDecision, read_queue_answer, read_scoped_desktop_queue,
        },
        actor_for,
    },
    v11::*,
};
use std::time::{Duration, Instant};

fn image(id: &str, data: &str) -> ComposerAttachmentPayload {
    ComposerAttachmentPayload {
        kind: AttachmentKind::Image,
        id: id.into(),
        name: "same.png".into(),
        mime_type: "image/png".into(),
        size_bytes: peer_contract::AttachmentByteSize(Some(
            base64::engine::general_purpose::STANDARD
                .decode(data)
                .unwrap()
                .len() as u64,
        )),
        data_url: Some(format!("data:image/png;base64,{data}")),
        ..Default::default()
    }
}

fn scenario(mode: &str) {
    let mut core = QueueCore::new("w", "main");
    let b = bridge();
    let (access, access_revision) = core.read_policy_before_mount("w");
    b.update_snapshot(|s| {
        s.bots[0].profile.registration_id = Some(core.registration.clone());
        s.bots[0].logical_conversation_id = core.logical.clone();
        s.conversations
            .get_mut("w")
            .unwrap()
            .logical_conversation_id = core.logical.clone();
        s.access_policies.insert("w".into(), access);
        s.access_revisions.insert("w".into(), access_revision);
    });
    core.attach(&b);
    core.forward(None);
    let editor = {
        let mut book = b.drafts.lock().unwrap();
        let key = book.bot("w", &core.registration, Some(core.logical.clone()));
        book.mount(&key)
    };
    let mut draft = body("  原稿\n ");
    draft.files = vec![
        image(
            "one",
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=",
        ),
        image(
            "two",
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=",
        ),
    ];
    edit(&b, &editor, draft.clone());
    let mut rx = b.test_worker();
    let operation = crate::ui::shell::next_op_id("inp");
    assert!(b.submit_editor(point(&b, &editor), operation.clone(), draft.clone()));
    let cmd = one(&mut rx);
    assert!(send_check::claim(&b, &cmd));
    let (id, src, text) = parts(&cmd);
    assert_eq!(id, operation);
    eprintln!("case={mode} operation={id}");
    let actor = actor_for(core.home.path()).unwrap();
    let now = chrono::Utc::now().timestamp_millis();
    actor
        .with_kernel(true, |k| {
            k.acquire_or_renew_workspace_lease("w", "writer", Some(1), now, 120000)
        })
        .unwrap();
    let kind = DeliveryTargetKind::MainChat;
    actor
        .set_slot_phase(
            "w".into(),
            kind,
            core.logical.clone(),
            ExecutionSlotPhase::StreamingOrTools,
            Some("turn".into()),
            Some(true),
            Some(QueueDrainPolicy::Auto),
            None,
            Some("epoch".into()),
            DeliveryEngineKind::Peer,
            true,
            now,
        )
        .unwrap();
    let AppCommand::SendBotMessage { attachments, .. } = &cmd else {
        unreachable!()
    };
    assert_eq!(attachments, &draft.files);
    let mut files = attachments
        .iter()
        .map(payload_to_queued_meta)
        .collect::<Vec<_>>();
    match mode {
        "missing" => {
            files.pop();
        }
        "swapped" => files.reverse(),
        "changed" => files[1].data_url = files[0].data_url.clone(),
        _ => {}
    }
    let receipt = actor
        .decide_desktop_queue(
            EnqueueDeliveryCmd {
                delivery_id: id.into(),
                scope: "w".into(),
                target_kind: kind,
                target_id: core.logical.clone(),
                matter_id: None,
                run_id: None,
                session_id: Some(core.logical.clone()),
                sender_kind: DeliverySenderKind::User,
                sender_ref: "owner:desktop".into(),
                intent: DeliveryIntent::Followup,
                body_text: if mode == "trimmed" {
                    text.trim().into()
                } else {
                    text.into()
                },
                attachments_json: serde_json::to_string(&files).unwrap(),
                engine_kind: DeliveryEngineKind::Peer,
                supports_mid_turn_steer: true,
                ack_unknown_risk: false,
                interrupt_requested: false,
                write_mode: false,
                claim_owner: "submit_input".into(),
                claim_ttl_ms: 120000,
                now_ms: now,
            },
            core.registration.clone(),
            "writer".into(),
            "epoch".into(),
            true,
        )
        .unwrap();
    let QueueDecision::Committed(answer @ QueueAnswer::Queued { version: 1, .. }) = receipt else {
        panic!("unexpected admission {receipt:?}")
    };
    assert_eq!(b.drafts.lock().unwrap().receipt(src, id, true), Some(false));
    if mode == "next_version" {
        actor
            .apply_queue_action(QueueActionCmd {
                scope: "w".into(),
                target_kind: kind,
                target_id: core.logical.clone(),
                claim_owner: "writer".into(),
                claim_ttl_ms: 120000,
                now_ms: now + 1,
                action: QueueActionKind::Edit {
                    delivery_id: id.into(),
                    expected_version: 1,
                    new_body_text: text.into(),
                },
            })
            .unwrap();
    }
    assert_eq!(
        read_queue_answer(
            core.home.path(),
            "w".into(),
            core.registration.clone(),
            core.logical.clone(),
            id.into(),
            Instant::now() + Duration::from_secs(5)
        )
        .unwrap(),
        Some(answer)
    );
    let verified = read_scoped_desktop_queue(
        core.home.path(),
        "w".into(),
        core.registration.clone(),
        core.logical.clone(),
    )
    .unwrap();
    assert_eq!(verified.items.len(), 1);
    assert_eq!(verified.items[0].delivery_id, id);
    let key = QueueTargetKey::main_chat("w", &core.logical);
    let list = core
        .rt
        .block_on(core.rpc.worker_queue_list(&QueueListRequest {
            workspace_id: "w".into(),
            target_kind: key.target_kind,
            target_id: core.logical.clone(),
        }))
        .unwrap();
    assert!(list.ok && list.items.len() == 1);
    assert_eq!(list.items[0].queue_id, id);
    assert_eq!(
        list.items[0].version,
        if mode == "next_version" { 2 } else { 1 }
    );
    let revision = list.state_revision.unwrap();
    assert_eq!(verified.slot.state_revision as u64, revision);
    assert_eq!(verified.items[0].seq as u64, list.items[0].seq);
    assert_eq!(verified.items[0].version as u64, list.items[0].version);
    assert_eq!(verified.items[0].body_text, list.items[0].full_text);
    assert_eq!(
        verified.items[0].attachments_json,
        serde_json::to_string(&list.items[0].attachments).unwrap()
    );
    b.worker_queues.apply_list_response(list);
    let state = b.worker_queues.get(&key);
    assert!(state.has_authoritative_projection());
    // Unbound client must remain unable to clear even a byte-identical row.
    b.confirm_queue_custody(&core.rpc, src, id, revision);
    assert_eq!(
        b.drafts.lock().unwrap().read(&editor.key),
        Some(draft.clone())
    );
    let mut book = b.drafts.lock().unwrap();
    assert!(book.submissions.contains_key(id));
    let changed = body("later");
    if mode == "edited" {
        book.save(editor.key.clone(), changed.clone());
    }
    if mode == "remount" {
        book.mount(&editor.key);
    }
    let took = book.queued_receipt(src, id, &state, revision);
    assert_eq!(
        took,
        matches!(mode, "complete" | "edited_after_read"),
        "{mode}"
    );
    if mode == "edited_after_read" {
        book.save(editor.key.clone(), changed.clone());
    }
    assert!(!book.queued_receipt(src, id, &state, revision));
    assert_eq!(book.clear(&editor, &draft, src), mode == "complete");
    if mode == "complete" {
        assert_eq!(book.read(&editor.key), None);
    } else if mode.starts_with("edited") {
        assert_eq!(book.read(&editor.key), Some(changed));
    } else {
        assert_eq!(book.read(&editor.key), Some(draft.clone()));
        assert!(book.blocked(&editor.key, &draft));
    }
    drop(book);
    assert!(drain(&mut rx).is_empty());
}

#[test]
fn queue_takes_one_complete_original_only_once() {
    scenario("complete");
}

#[test]
fn queue_does_not_take_partial_or_substitute_material() {
    for mode in ["missing", "swapped", "changed", "trimmed", "next_version"] {
        scenario(mode);
    }
}

#[test]
fn queue_cannot_clear_later_edits_or_new_editor() {
    for mode in ["edited", "edited_after_read", "remount"] {
        scenario(mode);
    }
}
