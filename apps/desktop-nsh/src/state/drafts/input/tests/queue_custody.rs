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

fn attach(core: &mut QueueCore) -> Arc<RuntimeBridge> {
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
    b
}

#[test]
fn desktop_offer_without_bundle_stops_before_host_and_keeps_pasted_image() {
    use peer_contract::delivery_receipt::{ADMISSION_QUERY, SCOPED_INPUT};
    use peer_core_rpc::local_client::{DEFAULT_MACOS_TEAM_OU, collect_current_bundle_verified};

    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    assert!(
        collect_current_bundle_verified(DEFAULT_MACOS_TEAM_OU, Some(env!("CARGO_PKG_VERSION")))
            .unwrap()
            .is_none()
    );
    let mut core = QueueCore::unbound_desktop("w", "main");
    let init = core.rpc.inner().initialize_result().unwrap();
    assert!(init.bound_cdhash.is_none());
    assert!(
        !init
            .capabilities
            .domains
            .iter()
            .any(|d| d == ADMISSION_QUERY || d == SCOPED_INPUT)
    );
    let b = attach(&mut core);
    let mut app = shell(&b);
    let mut rx = b.test_worker();
    let png = nsh_core::image::rgba_png(1, 1, &[229, 57, 53, 255]);
    let mut paste = nsh_core::PasteEvent::new("");
    paste.files.push(nsh_core::PastedFile::new(
        "clip.png",
        "image/png",
        png.clone(),
    ));
    app.paste(EDIT, &paste).unwrap();
    app.type_text(EDIT, "  原图  ").unwrap();
    app.wait_for(SEND).unwrap();
    app.press_key("Enter").unwrap();
    let cmd = one(&mut rx);
    let (id, src, text) = parts(&cmd);
    assert_eq!(text, "  原图  ");
    let binding = src.binding.as_ref().unwrap();
    let key = &binding.editor.key;
    let draft = b.drafts.lock().unwrap().read(key).unwrap();
    assert_eq!(draft.text, text);
    assert_eq!(draft.files.len(), 1);
    let encoded = base64::engine::general_purpose::STANDARD.encode(png);
    assert_eq!(
        draft.files[0].data_url.as_ref().unwrap(),
        &format!("data:image/png;base64,{encoded}")
    );
    assert!(send_check::claim(&b, &cmd));
    let s = b.snapshot();
    assert!(src.matches(&s, "w") && src.origin.current(&s, &core.rpc));
    assert!(send_check::identity(&s, "w", id).is_some());
    assert!(!s.send_checks.contains_key(id));
    assert!(send_check::preflight(&b, &core.rpc, &s, src, "w", id).is_none());
    assert_eq!(
        b.snapshot().command_error.as_deref(),
        Some(send_check::unsupported(true))
    );
    assert!(!send_check::claim(&b, &cmd));
    assert!(!b.clear_editor(&binding.editor, &draft));
    assert_eq!(app.screen().input_text(EDIT).unwrap(), Some(text));
    assert_eq!(b.drafts.lock().unwrap().read(key), Some(draft));
    assert!(drain(&mut rx).is_empty());
    assert!(
        read_queue_answer(
            core.home.path(),
            "w".into(),
            core.registration.clone(),
            core.logical.clone(),
            id.into(),
            Instant::now() + Duration::from_secs(5)
        )
        .unwrap()
        .is_none()
    );
    eprintln!(
        "operation={id} offered=both bound=false negotiated=none claim=once preflight=withheld retained=inline_png"
    );
}

fn scenario(mode: &str) {
    scenario_with_locator(mode, false);
}

fn scenario_with_locator(mode: &str, locator: bool) {
    #[cfg(not(feature = "local-acceptance"))]
    let mut core = QueueCore::new("w", "main");
    #[cfg(not(feature = "local-acceptance"))]
    let (b, root) = (attach(&mut core), core.home.path());

    // The dedicated daemon refuses all unsigned clients at initialize. Read
    // through the same supervisor behind queue.list, without a client grant.
    #[cfg(feature = "local-acceptance")]
    let core = crate::ui::queue_fixture::owner::QueueOwner::new("w", "main");
    #[cfg(feature = "local-acceptance")]
    let (b, root) = {
        let b = bridge();
        b.update_snapshot(|s| core.mount(s));
        assert!(!b.has_rpc_client());
        (b, core.root.as_path())
    };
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
    if locator {
        for file in &mut draft.files {
            file.local_path = Some(format!("/not-a-source/{}/same.png", file.id));
            let submitted = send_check::submit_attachment(file.clone());
            assert!(submitted.local_path.is_none());
            assert_eq!(
                serde_json::to_value(&submitted).unwrap(),
                serde_json::to_value(payload_to_queued_meta(&submitted)).unwrap()
            );
        }
    }
    edit(&b, &editor, draft.clone());
    let mut rx = b.test_worker();
    let operation = crate::ui::shell::next_op_id("inp");
    assert!(b.submit_editor(point(&b, &editor), operation.clone(), draft.clone()));
    let cmd = one(&mut rx);
    assert!(send_check::claim(&b, &cmd));
    let (id, src, text) = parts(&cmd);
    assert_eq!(id, operation);
    eprintln!("case={mode} operation={id}");
    let now = chrono::Utc::now().timestamp_millis();
    let kind = DeliveryTargetKind::MainChat;
    let actor = actor_for(root).unwrap();
    let AppCommand::SendBotMessage { attachments, .. } = &cmd else {
        unreachable!()
    };
    assert_eq!(attachments, &draft.files);
    let answer = commit(
        root,
        &core.registration,
        &core.logical,
        &cmd,
        "turn",
        DeliveryEngineKind::Peer,
        mode,
        now,
    );
    assert_eq!(b.drafts.lock().unwrap().receipt(src, id, None), Some(false));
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
            root,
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
        root,
        "w".into(),
        core.registration.clone(),
        core.logical.clone(),
    )
    .unwrap();
    assert_eq!(verified.items.len(), 1);
    assert_eq!(verified.items[0].delivery_id, id);
    if mode == "next_version" {
        // A legacy in-place edit remains readable. It is not proof of a
        // desktop tray action and must not authorize a hand-off.
        assert!(peer_store::matter::v10::actor::send_record::read_controlled_desktop_queue(
            root,
            "w".into(),
            core.registration.clone(),
            core.logical.clone(),
        ).is_err());
    }
    let key = QueueTargetKey::main_chat("w", &core.logical);
    let request = QueueListRequest {
        workspace_id: "w".into(),
        target_kind: key.target_kind,
        target_id: core.logical.clone(),
    };
    #[cfg(not(feature = "local-acceptance"))]
    let list = core
        .rt
        .block_on(core.rpc.worker_queue_list(&request))
        .unwrap();
    #[cfg(feature = "local-acceptance")]
    let list = core.list(&request);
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
    #[cfg(not(feature = "local-acceptance"))]
    b.confirm_queue_custody(&core.rpc, src, id, revision);
    assert_eq!(
        b.drafts.lock().unwrap().read(&editor.key),
        Some(draft.clone())
    );
    assert!(!b.clear_editor(&editor, &draft));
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
    if locator && took {
        // Internal custody alone cannot bypass the unbound editor gate.
        drop(book);
        assert!(!b.clear_editor(&editor, &draft));
        book = b.drafts.lock().unwrap();
        assert_eq!(book.read(&editor.key), Some(draft.clone()));
    }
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

#[allow(clippy::too_many_arguments)]
fn commit(
    root: &std::path::Path,
    registration: &str,
    logical: &str,
    cmd: &AppCommand,
    turn: &str,
    engine: DeliveryEngineKind,
    mode: &str,
    now: i64,
) -> QueueAnswer {
    let AppCommand::SendBotMessage {
        workspace_id: ws,
        source: Some(src),
        input_id: id,
        text,
        attachments,
        quote: None,
        runtime_override: None,
    } = cmd
    else {
        panic!("expected ordinary editor command")
    };
    assert_eq!(src.logical, logical);
    assert_eq!(src.origin.registration, registration);
    assert_eq!(&src.binding.as_ref().unwrap().operation, id);
    let actor = actor_for(root).unwrap();

    actor
        .with_kernel(true, |k| {
            let lease = k.workspace_writer_state(ws)?.expect("fixture registration");
            assert!(lease.generation == 1 || lease.owner == "writer");
            k.acquire_or_renew_workspace_lease(ws, "writer", Some(lease.generation), now, 120000)
        })
        .unwrap();
    let kind = DeliveryTargetKind::MainChat;
    actor
        .set_slot_phase(
            ws.clone(),
            kind,
            logical.to_owned(),
            ExecutionSlotPhase::StreamingOrTools,
            Some(turn.into()),
            Some(true),
            Some(QueueDrainPolicy::Auto),
            None,
            Some("epoch".into()),
            engine,
            engine == DeliveryEngineKind::Peer,
            now,
        )
        .unwrap();

    let mut files = attachments
        .iter()
        .cloned()
        .map(send_check::submit_attachment)
        .map(|file| payload_to_queued_meta(&file))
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
                delivery_id: id.clone(),
                scope: ws.clone(),
                target_kind: kind,
                target_id: logical.to_owned(),
                matter_id: None,
                run_id: None,
                session_id: Some(logical.to_owned()),
                sender_kind: DeliverySenderKind::User,
                sender_ref: "owner:desktop".into(),
                intent: DeliveryIntent::Followup,
                body_text: if mode == "trimmed" {
                    text.trim().into()
                } else {
                    text.into()
                },
                attachments_json: serde_json::to_string(&files).unwrap(),
                engine_kind: engine,
                supports_mid_turn_steer: engine == DeliveryEngineKind::Peer,
                ack_unknown_risk: false,
                interrupt_requested: false,
                write_mode: false,
                claim_owner: "submit_input".into(),
                claim_ttl_ms: 120000,
                now_ms: now,
            },
            registration.to_owned(),
            "writer".into(),
            "epoch".into(),
            true,
        )
        .unwrap();
    let QueueDecision::Committed(answer @ QueueAnswer::Queued { version: 1, .. }) = receipt else {
        panic!("unexpected admission {receipt:?}")
    };

    answer
}

impl crate::ui::queue_fixture::owner::QueueOwner {
    // Admission is driven by the real command and the private Actor. Only the
    // current editor can take custody after the corresponding list and receipt.
    pub(crate) fn project_command(
        &self,
        b: &RuntimeBridge,
        cmd: &AppCommand,
        engine: DeliveryEngineKind,
    ) {
        let AppCommand::SendBotMessage {
            workspace_id: ws,
            input_id: id,
            source: Some(src),
            text,
            attachments,
            ..
        } = cmd
        else {
            panic!("expected editor command")
        };
        assert!(send_check::claim(b, cmd));
        let snapshot = b.snapshot();
        let live = snapshot.conversations[ws].live_turn.as_ref().unwrap();
        assert!(!live.finished);
        let answer = commit(
            &self.root,
            &self.registration,
            &self.logical,
            cmd,
            &live.turn_id,
            engine,
            "complete",
            chrono::Utc::now().timestamp_millis(),
        );
        assert_eq!(b.drafts.lock().unwrap().receipt(src, id, None), Some(false));
        let key = QueueTargetKey::main_chat(ws, &self.logical);
        let read = || {
            read_queue_answer(
                &self.root,
                ws.clone(),
                self.registration.clone(),
                self.logical.clone(),
                id.clone(),
                Instant::now() + Duration::from_secs(5),
            )
            .unwrap()
            .unwrap()
        };
        assert_eq!(read(), answer);
        b.update_snapshot(|s| {
            assert!(src.matches(s, ws));
            send_check::remove_local_echo(s.conversations.get_mut(ws).unwrap(), id);
        });
        let list = self.list(&QueueListRequest {
            workspace_id: ws.clone(),
            target_kind: key.target_kind,
            target_id: self.logical.clone(),
        });
        assert_eq!(read(), answer);
        assert!(list.ok);
        let revision = list.state_revision.unwrap();
        assert_eq!(list.active_turn_id.as_ref(), Some(&live.turn_id));
        let mut rows = list.items.iter().filter(|r| r.queue_id == *id);
        let row = rows.next().unwrap();
        assert!(rows.next().is_none());
        assert_eq!(&row.full_text, text);
        assert_eq!(
            row.attachments,
            attachments
                .iter()
                .map(payload_to_queued_meta)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            answer,
            QueueAnswer::Queued {
                seq: row.seq as i64,
                version: 1,
                state_revision: revision as i64,
                queued: list.items.len() as u32
            }
        );
        assert_eq!(row.version, 1);
        b.worker_queues.apply_list_response(list);
        let state = b.worker_queues.get(&key);
        assert!(state.has_authoritative_projection());
        let (reader, _) = b.read_client.get().expect("scoped UI fixture attached");
        assert!(b.current_reader(reader) && src.origin.current(&snapshot, reader));
        b.update_snapshot(|s|{
            assert!(src.matches(s,ws));
            let mut book=b.drafts.lock().unwrap();
            let took=book.queued_receipt(src,id,&state,revision);
            eprintln!("internal operation={id} answer={answer:?} active={} files={} holder={took} actor=true",live.turn_id,attachments.len());
            assert!(!book.queued_receipt(src,id,&state,revision));
            if took { s.draft_epoch=s.draft_epoch.wrapping_add(1); }
        });
        assert!(!send_check::claim(b, cmd));
    }
}

#[test]
fn inline_custody_keeps_local_locator_out_of_submit_and_requires_exact_images() {
    for mode in [
        "complete",
        "missing",
        "changed",
        "swapped",
        "edited_after_read",
    ] {
        scenario_with_locator(mode, true);
    }
}

#[cfg(feature = "local-acceptance")]
mod edited;

#[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
#[test]
fn returned_quote_and_staged_originals_rebind_without_overwriting_the_next_edit() {
    use crate::state::worker_queue::QueueTargetState;
    use peer_contract::worker_delivery::{
        MainChatOriginal, QueuedMessageItem, WorkerDeliveryTargetKind,
    };
    for mode in ["quote", "pair", "both", "next-edit", "locator", "folder"] {
        let b = bridge();
        let e = mounted(&b);
        let source = point(&b, &e).source;
        let mut rx = b.test_worker();
        let mut original = MainChatOriginal::default();
        if mode != "pair" {
            original.quote_refs = vec!["msg-42".into(), "上条消息".into()];
        }
        if mode == "locator" {
            original.attachments = vec![image("a", "AQ=="), image("b", "Ag==")];
        } else if mode != "quote" {
            for (name, digest) in [("a", "1"), ("b", "2")] {
                let folder = mode == "folder";
                original.attachments.push(ComposerAttachmentPayload {
                    id: name.into(),
                    name: "same".into(),
                    kind: if folder {
                        AttachmentKind::Folder
                    } else {
                        AttachmentKind::Image
                    },
                    mime_type: if folder {
                        "inode/directory"
                    } else {
                        "image/png"
                    }
                    .into(),
                    size_bytes: peer_contract::AttachmentByteSize(Some(if folder {
                        0
                    } else {
                        51
                    })),
                    blob_digest: Some(digest.repeat(64)),
                    draft_blob_digest: Some("a".repeat(63) + digest),
                    ..Default::default()
                });
            }
        }
        let text = if mode == "pair" { "" } else { "  好 \n" };
        let mut draft = b.adopt_tray_original(&e, &source, text, &original).unwrap();
        assert_eq!(draft.text, text);
        assert_eq!(draft.files, original.attachments);
        assert!(send_check::original::same_quote(
            draft.quote.as_ref(),
            &original.quote_refs
        ));
        assert!(
            b.adopt_tray_original(&e, &source, "replace", &original)
                .is_none()
        );
        if mode == "locator" {
            draft.files[0].local_path = Some("/not-authority/one".into());
            draft.files[1].local_path = Some("/not-authority/two".into());
            edit(&b, &e, draft.clone());
        }
        let operation = crate::ui::shell::next_op_id("inp");
        assert!(
            b.submit_editor(point(&b, &e), operation, draft.clone()),
            "{mode}"
        );
        let cmd = one(&mut rx);
        assert!(send_check::claim(&b, &cmd));
        let (id, src, _) = parts(&cmd);
        let mut projection = QueueTargetState::default();
        projection.state_revision = 9;
        projection.items.push(QueuedMessageItem {
            seq: 7,
            version: 1,
            status: "queued".into(),
            queue_id: id.into(),
            target_kind: WorkerDeliveryTargetKind::MainChat,
            target_id: src.logical.clone(),
            full_text: text.into(),
            main_original: Some(original.clone()),
            attachment_count: original.attachments.len() as _,
            attachments: original.previews(),
            ..Default::default()
        });
        let mut book = b.drafts.lock().unwrap();
        assert_eq!(book.receipt(src, id, None), Some(false));
        assert!(!book.queued_receipt(src, id, &projection, 8));
        for kind in ["no-quote", "quote-id", "file", "order", "status", "version"] {
            let mut bad = projection.clone();
            let row = &mut bad.items[0];
            let orig = row.main_original.as_mut().unwrap();
            match kind {
                "no-quote" if !orig.quote_refs.is_empty() => orig.quote_refs.clear(),
                "quote-id" if !orig.quote_refs.is_empty() => orig.quote_refs[0].push('2'),
                "file" if !orig.attachments.is_empty() => {
                    orig.attachments[0].blob_digest = Some("f".repeat(64))
                }
                "order" if !orig.attachments.is_empty() => orig.attachments.reverse(),
                "status" => row.status = "claimed".into(),
                "version" => row.version = 3,
                _ => continue,
            }
            row.attachments = orig.previews();
            assert!(!book.queued_receipt(src, id, &bad, 9), "{mode} {kind}");
            assert_eq!(book.read(&e.key).as_ref(), Some(&draft));
        }
        if mode == "next-edit" {
            book.save(e.key.clone(), body("new text"));
            assert!(!book.queued_receipt(src, id, &projection, 9));
            assert_eq!(book.read(&e.key), Some(body("new text")));
        } else {
            assert!(book.queued_receipt(src, id, &projection, 9), "{mode}");
            assert!(!book.queued_receipt(src, id, &projection, 9));
        }
    }
}
