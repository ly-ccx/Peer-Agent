use super::*;
use crate::rpc::{BotListItem, MatterDetailSnapshot, MatterRunItem, WorkspaceAccessLevel};
use crate::state_wave4::edits::Source;

fn ready(matter: bool) -> (Target, RuntimeSnapshot, Draft) {
    let mut s = RuntimeSnapshot {
        connected: true,
        generation: 3,
        ..Default::default()
    };
    s.edits.source = Source {
        client: 1,
        connection: 2,
        generation: 3,
        attachment: 1,
    };
    s.access_policies
        .insert("w".into(), WorkspaceAccessLevel::AskBeforeLocal);
    s.access_revisions.insert("w".into(), 1);
    let mut bot = BotListItem {
        workspace_id: "w".into(),
        logical_conversation_id: "L".into(),
        ..Default::default()
    };
    bot.profile.registration_id = Some("r".into());
    let target = Target {
        workspace: "w".into(),
        session: "s".into(),
        epoch: 0,
        task: matter.then(|| ("m".into(), "s".into())),
    };
    let version = if matter {
        s.matter_details.insert(
            "m".into(),
            MatterDetailSnapshot {
                workspace_id: "w".into(),
                matter_id: "m".into(),
                status: "in_progress".into(),
                revision: 7,
                brief_revision: 5,
                runs: vec![MatterRunItem {
                    run_id: "s".into(),
                    session_id: "s".into(),
                    plan_id: Some("p".into()),
                    attempt_id: Some("a".into()),
                    worker_conversation_id: Some("worker".into()),
                    is_read_only: true,
                    state: "running".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
        );
        FollowupVersion::MatterRun {
            matter_revision: "7".into(),
            brief_revision: "5".into(),
            checkpoint_version: "9".into(),
        }
    } else {
        bot.active_workers
            .push(peer_contract::common::ActiveWorkerRow {
                session_id: "s".into(),
                worker_conversation_id: Some("worker".into()),
                is_standalone: true,
                ..Default::default()
            });
        FollowupVersion::StandaloneWorker {
            plan_sha256: "a".repeat(64),
        }
    };
    s.bots.push(bot);
    let selected = target.selection(&s).unwrap();
    let plan = FollowupPlan {
        subject: selected.subject.clone(),
        conversation_id: "worker".into(),
        plan_id: "p".into(),
        attempt_id: "a".into(),
        execution_generation: "execution".into(),
        version,
    };
    let mut wrong = plan.clone();
    wrong.conversation_id.push('x');
    assert!(selected.bind(wrong).is_none());
    if matter {
        let mut wrong = plan.clone();
        wrong.attempt_id.push('x');
        assert!(selected.bind(wrong).is_none());
    }
    let mut draft = Draft {
        mode: Mode::Worker,
        expanded: true,
        ..Default::default()
    };
    draft.mount();
    draft.observed = Some(selected.bind(plan).unwrap());
    (target, s, draft)
}

fn image(red: u8) -> crate::rpc::ComposerAttachmentPayload {
    let mut ev = nsh_core::PasteEvent::new("");
    ev.files.push(nsh_core::PastedFile::new(
        "same.png",
        "image/png",
        nsh_core::image::rgba_png(1, 1, &[red, 9, 8, 255]),
    ));
    crate::ui::composer::attachments::attachments_from_paste(&ev, "worker")
        .0
        .remove(0)
}

#[test]
fn a_queue_ack_may_follow_its_revision_publication_but_never_a_different_assignment() {
    let (target, mut s, draft) = ready(true);
    let original = draft.observed.unwrap();
    let selected = &original.selected;
    s.matter_details.get_mut("m").unwrap().revision += 1;
    let now = target.selection(&s).unwrap();
    assert!(selected != &now);
    assert!(selected.matches_after_press(now.clone()));
    assert!(now.bind(original.plan.clone()).is_none());
    for n in 0..5 {
        let mut changed = now.clone();
        let task = changed.task.as_mut().unwrap();
        match n {
            0 => task.revision = 1,
            1 => task.brief += 1,
            2 => task.attempt.push('x'),
            3 => task.plan.push('x'),
            _ => changed.conversation.push('x'),
        }
        assert!(!selected.matches_after_press(changed));
    }
}

#[test]
fn both_editors_require_the_whole_first_version_and_never_clear_a_later_edit() {
    for matter in [true, false] {
        for (text, count) in [
            ("  原 文 \n ", 0),
            ("", 1),
            ("  问题\n ", 1),
            ("", 2),
            ("  双图  ", 2),
        ] {
            let (target, s, mut draft) = ready(matter);
            draft.edit(text.into());
            if count > 0 {
                assert!(draft.append_images((0..count).map(image).collect()));
            }
            let original = draft
                .reserve_worker(draft.instance, &target, &s, "op".into(), true)
                .unwrap();
            let (wire, parts, digest) = match original.submission().unwrap() {
                Submission::Matter(req) => {
                    assert!(matter && req.valid());
                    (req.text, req.attachments, req.origin.content_sha256)
                }
                Submission::Standalone(req) => {
                    assert!(!matter && req.origin.valid());
                    (req.text, req.attachments, req.origin.content_sha256)
                }
            };
            assert_eq!(wire, text);
            assert_eq!(parts.len(), count as usize);
            assert_eq!(digest, peer_core_rpc::followup_digest(text, &parts));
            let reply = FollowupDecision::QueuedForNextTurn {
                delivery_id: "op".into(),
                version: "1".into(),
                seq: "2".into(),
                head_version: "3".into(),
                state_revision: "4".into(),
                queued: 2,
            };
            let row = QueuedMessageItem {
                queue_id: "op".into(),
                target_kind: original.request.target_kind,
                target_id: "s".into(),
                seq: 2,
                version: 1,
                full_text: text.into(),
                attachment_count: count.into(),
                attachments: original.request.attachments.clone(),
                status: "queued".into(),
                ..Default::default()
            };
            let check = |r| original.confirmed(&reply, 0, 4, &[r]);
            assert_eq!(check(row.clone()), Some(2));
            assert_eq!(original.confirmed(&reply, 0, 3, &[row.clone()]), None);
            assert_eq!(original.confirmed(&reply, 1, 4, &[row.clone()]), None);
            assert_eq!(
                original.confirmed(&reply, 0, 4, &[row.clone(), row.clone()]),
                None
            );
            for mut other in [
                QueuedMessageItem {
                    seq: 3,
                    ..row.clone()
                },
                QueuedMessageItem {
                    version: 2,
                    ..row.clone()
                },
                QueuedMessageItem {
                    status: "claimed".into(),
                    ..row.clone()
                },
                QueuedMessageItem {
                    full_text: format!("{text} "),
                    ..row.clone()
                },
            ] {
                assert_eq!(check(other.clone()), None);
                other.attachments.clear();
                assert_eq!(check(other), None);
            }
            if count == 2 {
                let mut swapped = row.clone();
                swapped.attachments.reverse();
                assert_eq!(check(swapped), None);
            }
            let mut later = draft.clone();
            later.edit("C".into());
            later.worker_reply(&original, &WorkerReply::Acquired(2), true);
            assert!(later.originals.is_empty() && later.text == "C" && later.files == draft.files);
            let mut no_proof = draft.clone();
            no_proof.worker_reply(&original, &WorkerReply::Queued(2), true);
            assert!(!no_proof.empty() && no_proof.originals.len() == 1);
            draft.worker_reply(&original, &WorkerReply::Acquired(2), true);
            assert!(
                draft.empty()
                    && draft.op.is_empty()
                    && !draft.pending
                    && draft.originals.is_empty()
            );
            draft.edit("C".into());
            draft.worker_reply(&original, &WorkerReply::Acquired(2), true);
            assert_eq!(draft.text, "C");
        }
    }
}

#[test]
fn a_previous_connection_or_a_replaced_target_cannot_send_the_edit() {
    for matter in [true, false] {
        let (target, mut s, mut draft) = ready(matter);
        draft.edit("不可转交".into());
        s.edits.source.attachment += 1;
        let original = draft
            .reserve_worker(draft.instance, &target, &s, "op".into(), true)
            .unwrap();
        assert!(original.submission().is_none());
        s.bots[0].logical_conversation_id = "other".into();
        assert!(target.selection(&s).unwrap() != draft.observed.unwrap().selected);
    }
}
